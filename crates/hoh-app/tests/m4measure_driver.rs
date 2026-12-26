//! M4-T10 S2-B r6 phase B: the driver half end to end (DC-T10S2B-OBS r6 A1.1 (b), A1.2-A1.4, A1.9, A1.10, B1-B3, B5a,
//! B6, B8, B9, Amendment 3 C1-C3, Amendment 4 C5). Component evidence with a scripted TUI, never gate evidence.
//!
//! Each test runs the plain `m4_measure` example (built once by the cargo running the test, as m4measure_sealed.rs
//! does) in its `tui` role on a real PTY. No user manager is needed: the test's own directory, first on the driver's
//! PATH, holds a `systemd-run` that execs the command after its `--`, and `--hoh` is a scripted TUI ([`TUI`], python)
//! whose mode is the `attach` argument. The driver starts its own proxy on the test's listener at `.hoh/host.sock`;
//! `.hoh/host.json` names a SYNTHETIC token. The test plays the orchestrator: it writes `release` and
//! `tui-registered.json`. No test prints a token value.
//!
//! - A capture replays: `m4_measure replay` re-runs the driver's section over its calls, its journal equals the live
//!   one, the consumer reads the replay's journal (`tui_path.read_driver`).
//! - C5: the named lifecycle and exit edits, the exit status for an exit 0, 1 and 143, and the sweep: EVERY line of
//!   two real journals (a complete run, a failed one) and EVERY JSON field in it, one edit each, only `driver.jsonl`
//!   edited; every edit is refused and nothing edited is published. [`FREE`] is empty.
//! - C2: the raw journal's framing, order, foreign, missing and unreplayed lines.
//! - A1.9, A1.10: the mutation table over the call records, the PTY capture and the plan file.
//! - B1: a hit on the second frame of one chunk; B2, B9: the plan file; B3, C1: the token in the PTY output in five
//!   forms and JSON-escaped in an awaited file, a short host token, a plan that holds it, core dumps off, a kill during
//!   the write-out, an overflow; B8: the write-out's time on a large run.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

mod m4measure_bound;
mod m4measure_sweep;
use m4measure_bound::BOUND;
use m4measure_sweep::{
    Capture, Equivalent, Half, SEEDS, changed, classes, edits, leaves, line_kinds, named,
    path_name, path_of, published, rows, schema, set, shapes, sweep, undeclared, v_fields,
    write_out_bound,
};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const MS: i64 = 1_000_000;
/// The synthetic token of every test here (never a host's).
const TOKEN: &str = "m4t10-synthetic-token-0123456789abcdef";
/// The driver's write-out (the call records last) and the plan file it wrote before the release.
const FILES: [&str; 4] = [
    "driver-plan.json",
    "driver-pty.bin",
    "driver.jsonl",
    "driver-calls.jsonl",
];
/// The proxy's write-out: `m4_measure replay` replays both halves.
const PROXY_FILES: [&str; 4] = [
    "proxy-calls.jsonl",
    "proxy-c2h.bin",
    "proxy-h2c.bin",
    "proxy.jsonl",
];

/// C5.5's allowlist: (journal kind, field path, the reason it may differ from its sealed source). Expected EMPTY: every
/// field of every line is compared byte for byte with the replay's own line (the section's), the `line` record's
/// bytes (a lifecycle line's) or the end record's exit line (the exit line's).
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

/// The scripted TUI (`<hoh> attach <mode>`): the standard layout's top bar, transcript row, editor and status line,
/// each frame ending with `CSI ?25h` and the cursor's CUP; a resize clears (`CSI 2J`) and redraws. Its modes: `echo`;
/// `two` (one write holds a frame of the old line, then one of the new: B1); `deaf` (keys change nothing); `split`
/// (each frame in three writes); `flood` (the key `f` draws FLOOD frames); `raw`, `styled`, `wrapped`, `erased`,
/// `rows` (the key `t` draws the token of `.hoh/host.json`: as it is; an SGR before each character; the same across a
/// row's end; erased before the frame ends; its second half first).
const TUI: &str = r##"#!/usr/bin/env python3
import fcntl, json, os, select, struct, sys, termios, time, tty
mode = sys.argv[2]
tty.setraw(0)
def size():
    return struct.unpack('HHHH', fcntl.ioctl(0, termios.TIOCGWINSZ, b'\0' * 8))[:2]
lines, events, top = [''], 1, 'start'
def frame(line, clear=False, extra=''):
    r, c = size()
    return ((('\x1b[2J' if clear else '') + '\x1b[1;1H\x1b[44mlayout HoH p 模式 build\x1b[0m\x1b[2;1H\x1b[K' + top + extra
            + f'\x1b[{r - 1};1H\x1b[K> {line}\x1b[{r};1H\x1b[K 事件 {events} #{events}\x1b[?25h\x1b[{r - 1};{3 + len(line)}H')
            .encode())
def put(data):
    while data:
        data = data[os.write(1, data):]
def styled(text):
    return ''.join(f'\x1b[3{1 + i % 7}m{ch}' for i, ch in enumerate(text)) + '\x1b[0m'
def token(at):
    tok = json.load(open('.hoh/host.json'))['token']
    r, c = size()
    half = len(tok) // 2
    return {'raw': f'\x1b[5;1H{tok}', 'styled': f'\x1b[5;1H{styled(tok)}', 'wrapped': f'\x1b[5;{c - 9}H{styled(tok)}',
            'erased': f'\x1b[5;1H{styled(tok)}\x1b[5;1H\x1b[K',
            'rows': f'\x1b[5;{1 + half}H{styled(tok[half:])}\x1b[5;1H{styled(tok[:half])}'}[mode]
put(frame(''))
last = size()
while True:
    ready, _, _ = select.select([0], [], [], 0.01)
    if size() != last:
        last, events = size(), events + 1
        put(frame(lines[-1], clear=True))
        continue
    if not ready:
        continue
    data = os.read(0, 64)
    if not data:
        break
    if mode == 'deaf':
        continue
    old = lines[-1]
    for key in data:
        if key == 0x7f:
            if lines[-1]: lines[-1] = lines[-1][:-1]
            elif len(lines) > 1: lines.pop()
        elif key == 0x0a: lines.append('')
        elif key == 0x0d: lines = ['']
        elif 0x20 <= key <= 0x7e: lines[-1] += chr(key)
    events += 1
    line = lines[-1]
    if mode == 'two':
        put(frame(old) + frame(line))
    elif mode == 'split':
        f = frame(line)
        for part in (f[:20], f[20:-3], f[-3:]):
            put(part)
            time.sleep(0.005)
    elif mode == 'flood' and data == b'f':
        for n in range(FLOOD):
            events += 1
            put(frame(line, extra=f'\x1b[{4 + n % 12};1H' + f'{n:08d} ' * 8))
    elif data == b't' and mode in ('raw', 'styled', 'wrapped', 'erased', 'rows'):
        put(frame(line, extra=token(0)))
    else:
        put(frame(line))
"##;

/// The stand-in for `systemd-run`: the command after its `--`, in the same process (the driver's child).
const SYSTEMD_RUN: &str =
    "#!/bin/sh\nwhile [ \"$1\" != \"--\" ]; do shift; done\nshift\nexec \"$@\"\n";

/// A project with a listening host socket, the scripted TUI and the driver's directory.
struct Setup {
    root: tempfile::TempDir,
    _host: UnixListener,
}

fn script(path: &Path, text: &str) -> R {
    std::fs::write(path, text)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

impl Setup {
    fn new(token: &str) -> R<Setup> {
        let root = tempfile::Builder::new().prefix("m4t10s2b-d-").tempdir()?;
        let p = root.path();
        for dir in ["p/.hoh", "d", "bin"] {
            std::fs::create_dir_all(p.join(dir))?;
        }
        std::fs::write(
            p.join("p/.hoh/host.json"),
            json!({ "token": token }).to_string(),
        )?;
        script(&p.join("bin/systemd-run"), SYSTEMD_RUN)?;
        script(
            &p.join("bin/tui"),
            &TUI.replace("FLOOD", &FLOOD.to_string()),
        )?;
        let host = UnixListener::bind(p.join("p/.hoh/host.sock"))?;
        Ok(Setup { root, _host: host })
    }
    fn d(&self) -> PathBuf {
        self.root.path().join("d")
    }
    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    /// The driver in `mode` with the plan `plan` (none: its default one) and `extra` options, this test's own child.
    fn start(&self, mode: &str, plan: Option<&Value>, extra: &[&str]) -> R<Driver> {
        self.start_unit(mode, plan, extra, "m4t10s2b-test")
    }

    /// [`Setup::start`] with the TUI's unit named `unit`.
    fn start_unit(
        &self,
        mode: &str,
        plan: Option<&Value>,
        extra: &[&str],
        unit: &str,
    ) -> R<Driver> {
        let mut c = Command::new(example()?);
        c.arg("tui")
            .args(["--dir", &self.d().to_string_lossy()])
            .args(["--project", &self.path("p").to_string_lossy()])
            .args(["--run", mode, "--tui-unit", unit, "--slice"])
            .arg("m4t10s2b-test.slice")
            .args(["--hoh", &self.path("bin/tui").to_string_lossy()])
            .args(["--settle-ms", "120"]);
        if let Some(plan) = plan {
            std::fs::write(self.path("plan.json"), plan.to_string())?;
            c.args(["--plan", &self.path("plan.json").to_string_lossy()]);
        }
        let child = c
            .args(extra)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.path("bin").display()),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(self.path("driver.stderr"))?)
            .spawn()?;
        Ok(Driver { child, d: self.d() })
    }

    /// The driver's whole run in `mode`: its exit code.
    fn run(&self, mode: &str, plan: Option<&Value>, extra: &[&str]) -> R<i32> {
        let mut driver = self.start(mode, plan, extra)?;
        driver.serve()?;
        driver.exit()
    }

    fn stderr(&self) -> String {
        std::fs::read_to_string(self.path("driver.stderr")).unwrap_or_default()
    }
}

/// The driver, this test's own child.
struct Driver {
    child: Child,
    d: PathBuf,
}

impl Drop for Driver {
    /// A test that failed midway leaves no driver behind (its proxy ends with it, its TUI with the terminal).
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl Driver {
    /// Wait until `name` exists in D, or the driver ended: whether it exists.
    fn wait_file(&mut self, name: &str) -> R<bool> {
        let end = mono_ns() + 60_000 * MS;
        loop {
            if self.d.join(name).exists() {
                return Ok(true);
            }
            if self.child.try_wait()?.is_some() {
                return Ok(self.d.join(name).exists());
            }
            assert!(mono_ns() < end, "{name} did not appear within 60 s");
            std::thread::sleep(Duration::from_millis(3));
        }
    }

    /// The orchestrator's part: the release once the driver is ready, the registration once its TUI is published.
    fn serve(&mut self) -> R {
        self.serve_as(|tui| tui["unit"].clone())
    }

    /// [`Driver::serve`], the registration's unit made of the published TUI.
    fn serve_as(&mut self, unit: impl Fn(&Value) -> Value) -> R {
        self.register(
            &|tui| json!({"unit": unit(tui), "pid": tui["pid"], "start_time": tui["start_time"]}),
        )
    }

    /// [`Driver::serve`], the registration's whole object made of the published TUI.
    fn register(&mut self, object: &dyn Fn(&Value) -> Value) -> R {
        if !self.wait_file("ready.json")? {
            return Ok(());
        }
        std::fs::write(self.d.join("release"), "{}")?;
        if !self.wait_file("tui.json")? {
            return Ok(());
        }
        let tui: Value = serde_json::from_slice(&std::fs::read(self.d.join("tui.json"))?)?;
        let tmp = self.d.join("registered.tmp");
        std::fs::write(&tmp, object(&tui).to_string())?;
        std::fs::rename(tmp, self.d.join("tui-registered.json"))?;
        Ok(())
    }

    fn signal(&self, signal: rustix::process::Signal) -> R {
        rustix::process::kill_process(rustix::process::Pid::from_child(&self.child), signal)?;
        Ok(())
    }

    /// The driver's exit within 120 s: its code (128 + the signal when one ended it).
    fn exit(mut self) -> R<i32> {
        use std::os::unix::process::ExitStatusExt as _;
        let end = mono_ns() + 120_000 * MS;
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status
                    .code()
                    .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)));
            }
            assert!(mono_ns() < end, "the driver did not end within 120 s");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn key(name: &str) -> Value {
    json!({ "key": name })
}

fn typed(text: &str) -> Value {
    json!({"key": "char", "text": text})
}

/// A plan that writes every section line kind of a complete run: characters, Ctrl+J, Backspace, a resize, a held
/// input (the hold files).
fn plan() -> Value {
    json!([
        {"size": "80x24", "steps": [typed("a"), {"key": "char", "text": "b", "hold_ms": 20}, key("ctrl_j"),
                                    key("backspace"), key("backspace"), key("backspace")]},
        {"size": "180x40", "steps": [typed("c"), key("enter")]},
    ])
}

/// The orchestrator's hold service for [`plan`]'s one hold (nothing is suspended: the files only).
fn serve_hold(driver: &mut Driver) -> R {
    let k = "80x24-2";
    if driver.wait_file(&format!("hold-{k}.json"))? {
        std::fs::write(driver.d.join(format!("hold-{k}.on")), "{}")?;
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(
            driver.d.join(format!("hold-{k}.off")),
            json!({"released_mono_ns": mono_ns()}).to_string(),
        )?;
    }
    Ok(())
}

/// A complete run of [`plan`] in `echo`: exit 0.
fn complete() -> R<Setup> {
    complete_with(&[])
}

/// [`complete`] with `extra` options.
fn complete_with(extra: &[&str]) -> R<Setup> {
    let s = Setup::new(TOKEN)?;
    let mut driver = s.start("echo", Some(&plan()), extra)?;
    driver.serve()?;
    serve_hold(&mut driver)?;
    let code = driver.exit()?;
    assert_eq!(code, 0, "the driver's exit: {}", s.stderr());
    Ok(s)
}

/// A run that fails: a key the TUI ignores (`timeout`, its settle, a failed check, `stop`): exit 1.
fn failed() -> R<Setup> {
    let s = Setup::new(TOKEN)?;
    let plan = json!([{"size": "80x24", "steps": [typed("a")]}]);
    let code = s.run("deaf", Some(&plan), &["--bound-ms", "200"])?;
    assert_eq!(code, 1, "the driver's exit: {}", s.stderr());
    Ok(s)
}

/// `m4_measure replay --dir D --seed 4242`: (its exit code, the replay.json it wrote now).
fn replay(dir: &Path) -> R<(i32, Value)> {
    let path = dir.join("replay.json");
    if path.exists() {
        std::fs::remove_file(&path)?;
    }
    let out = Command::new(example()?)
        .args(["replay", "--dir", &dir.to_string_lossy(), "--seed", "4242"])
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

/// The driver's part of replay.json, or the failure naming why there is none.
fn driver_part(rep: &Value) -> R<&Value> {
    if rep["driver"].is_object() {
        Ok(&rep["driver"])
    } else {
        Err("replay.json has no driver part: the replay does not re-run the driver".into())
    }
}

/// A python expression over the write-out in `dir` (`d`) after [`BOUND`] (`exe`: the example): its JSON value.
fn python(expr: &str, dir: &Path) -> R<Value> {
    let out = Command::new("python3")
        .arg("-c")
        .arg(format!(
            "{BOUND}\nd, exe = Path(sys.argv[2]), sys.argv[3]\n{expr}"
        ))
        .arg(repository())
        .arg(dir)
        .arg(example()?)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::null())
        .output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}

/// The consumer's `tui_path.read_driver` over the write-out in `dir`: its problems (empty: it reads the journal).
fn read_driver(dir: &Path) -> R<Vec<String>> {
    Ok(serde_json::from_value(python(
        "print(json.dumps(tui_path.read_driver(d)[1]))",
        dir,
    )?)?)
}

/// The driver's primitive invariants (A1.2, B5a, C3) over the write-out in `dir`.
fn primitive(dir: &Path) -> R<Vec<String>> {
    Ok(serde_json::from_value(python(
        "import driver_checks\nprint(json.dumps(driver_checks.primitive_problems(d)))",
        dir,
    )?)?)
}

fn copy_dir(from: &Path, to: &Path) -> R {
    std::fs::create_dir_all(to)?;
    for name in FILES.iter().chain(&PROXY_FILES) {
        std::fs::copy(from.join(name), to.join(name))
            .map_err(|e| format!("the driver's run left no {name}: {}", e.kind()))?;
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

/// The sealed inputs of the replay (everything but the live journal): name -> sha256.
fn sealed(dir: &Path) -> R<Vec<(String, String)>> {
    FILES
        .iter()
        .chain(&PROXY_FILES)
        .filter(|n| **n != "driver.jsonl" && dir.join(n).exists())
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

fn parsed(lines: &[Vec<u8>]) -> R<Vec<Value>> {
    Ok(lines
        .iter()
        .map(|l| serde_json::from_slice(l))
        .collect::<Result<_, _>>()?)
}

fn int(v: &Value) -> i64 {
    v.as_i64().unwrap_or_else(|| panic!("not an integer: {v}"))
}

/// The journal line of `kind` (the first): its index.
fn index_of(lines: &[Value], kind: &str) -> usize {
    lines
        .iter()
        .position(|l| l["kind"] == kind)
        .unwrap_or_else(|| panic!("no {kind} line"))
}

/// One journal edit's outcome: None when it is refused and nothing at all is published (C7.5), else why not. A replay
/// without a driver part refuses nothing: the consumer then reads the edited live journal.
fn refused(dir: &Path) -> R<(Option<String>, Value)> {
    let (code, rep) = replay(dir)?;
    let why = if !rep["driver"].is_object() {
        Some(format!(
            "the replay (exit {code}) does not cover the driver's journal: the edited line is the consumer's"
        ))
    } else if rep["driver"]["verdict"]["valid"] != false || code == 0 {
        Some(format!(
            "the replay is valid (exit {code}): {}",
            rep["driver"]["verdict"]
        ))
    } else {
        let left = published(&rep);
        (!left.is_empty()).then(|| format!("an INVALID replay publishes {left:?}"))
    };
    Ok((why, rep))
}

/// No file under `dir` holds the token's bytes, raw, as a JSON string's characters or percent-encoded.
fn assert_no_token(dir: &Path) -> R {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_file() {
            let bytes = std::fs::read(&path)?;
            assert!(
                !bytes.windows(TOKEN.len()).any(|w| w == TOKEN.as_bytes()),
                "{} holds the token",
                path.display()
            );
            let printed: Vec<u8> = ground(&bytes);
            assert!(
                !printed.windows(TOKEN.len()).any(|w| w == TOKEN.as_bytes()),
                "{} holds the token between escape sequences",
                path.display()
            );
        }
    }
    Ok(())
}

/// `bytes` without its CSI sequences (raw ESC `[` ... final byte, or the same escaped in a JSON string).
fn ground(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
        let skip = if rest.starts_with(b"\x1b[") {
            2
        } else if rest.starts_with(b"\\u001b[") {
            7
        } else {
            out.push(bytes[i]);
            i += 1;
            continue;
        };
        i += skip;
        while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
            i += 1;
        }
        i += 1;
    }
    out
}

/// The flood mode's frame count (the largest scenario).
const FLOOD: usize = 4000;

// ---- a capture replays ---------------------------------------------------------------------------------------------

/// A1.1 (b), A1.2, A1.4: a complete run: the write-out's files are there, the replay re-runs the driver's section over
/// its calls, its journal is the live one line for line, the primitive invariants hold, the metamorphic check covers
/// the stream with its resize, and the consumer reads the replay's journal.
#[test]
fn t10s2b_r6b_a_driver_capture_replays_to_its_live_journal() -> R {
    for mode in ["echo", "split"] {
        let s = Setup::new(TOKEN)?;
        let mut driver = s.start(mode, Some(&plan()), &[])?;
        driver.serve()?;
        serve_hold(&mut driver)?;
        assert_eq!(driver.exit()?, 0, "{mode}: {}", s.stderr());
        let d = s.d();
        for name in FILES {
            assert!(d.join(name).exists(), "{mode}: the driver wrote no {name}");
        }
        let (code, rep) = replay(&d)?;
        let part = driver_part(&rep)?;
        assert_eq!(
            part["verdict"]["valid"], true,
            "{mode}: {}",
            part["verdict"]
        );
        assert_eq!(code, 0, "{mode}: {}", rep["verdict"]);
        let live = parsed(&raw_lines(&d.join("driver.jsonl"))?)?;
        assert_eq!(part["journal"], json!(live), "{mode}");
        for kind in [
            "release",
            "attach",
            "child",
            "out",
            "frame",
            "outcome",
            "settle",
            "check",
            "tui",
            "registered",
            "input",
            "hangup",
            "tui_exit",
            "proxy_exit",
            "exit",
        ] {
            index_of(&live, kind);
        }
        assert_eq!(primitive(&d)?, Vec::<String>::new(), "{mode}");
        let m = &part["metamorphic"];
        assert_eq!(m["differences"], json!([]), "{mode}: {m}");
        assert_eq!(
            m["resizes"].as_array().map(Vec::len),
            Some(1),
            "{mode}: {m}"
        );
        assert!(int(&m["frames"]) >= 10, "{mode}: {m}");
        assert!(int(&m["consumed"]) > 0, "{mode}: {m}");
        assert_eq!(read_driver(&d)?, Vec::<String>::new(), "{mode}");
    }
    Ok(())
}

/// B9 (R-1004): without `--plan` the generated plan is written as the plan file before the release, and the replay
/// reads its keys from it: the capture replays, and a plan file changed afterwards is refused.
#[test]
fn t10s2b_r6b_a_default_plan_is_the_plan_file_and_bound_by_its_digest() -> R {
    let s = Setup::new(TOKEN)?;
    let code = s.run("echo", None, &["--sizes", "80x24", "--inputs", "8"])?;
    assert_eq!(code, 0, "{}", s.stderr());
    let d = s.d();
    let path = d.join("driver-plan.json");
    assert!(path.exists(), "the driver wrote no plan file");
    let (code, rep) = replay(&d)?;
    assert_eq!(
        driver_part(&rep)?["verdict"]["valid"],
        true,
        "{}",
        rep["driver"]["verdict"]
    );
    assert_eq!(code, 0);
    let text = std::fs::read_to_string(&path)?;
    let edited = text.replacen("\"m\"", "\"n\"", 1);
    assert_ne!(text, edited, "no `m` step in the generated plan: {text}");
    std::fs::write(&path, edited)?;
    let (code, rep) = replay(&d)?;
    let verdict = &driver_part(&rep)?["verdict"];
    assert_eq!((code, &verdict["valid"]), (1, &json!(false)), "{verdict}");
    assert!(verdict.to_string().contains("plan_digest"), "{verdict}");
    Ok(())
}

/// B1: an input's visible time is the stamp of the first `frame` line that satisfies its predicate. One chunk holds two
/// frames, the old line's and then the new line's: the replay's journal equals the live one, the outcome names the
/// second frame line of that chunk, and the derived sample's visible time is that frame's stamp, its read time the
/// chunk's.
#[test]
fn t10s2b_r6b_a_hit_on_the_second_frame_of_one_chunk_takes_that_frames_stamp() -> R {
    let s = Setup::new(TOKEN)?;
    let plan = json!([{"size": "80x24", "steps": [typed("a"), key("backspace")]}]);
    let code = s.run("two", Some(&plan), &[])?;
    assert_eq!(code, 0, "{}", s.stderr());
    let d = s.d();
    let (_, rep) = replay(&d)?;
    let part = driver_part(&rep)?;
    assert_eq!(part["verdict"]["valid"], true, "{}", part["verdict"]);
    let live = parsed(&raw_lines(&d.join("driver.jsonl"))?)?;
    assert_eq!(part["journal"], json!(live));
    let input = &live[index_of(&live, "input")];
    let of = |v: &Value| &live[usize::try_from(int(&v["of"])).unwrap()];
    let outcome = live
        .iter()
        .find(|l| l["kind"] == "outcome" && of(l)["of"] == input["seq"])
        .ok_or("no outcome of the input")?;
    let hit = of(outcome);
    let at = usize::try_from(int(&hit["seq"]))?;
    let (first, out) = (&live[at - 1], &live[at - 2]);
    assert_eq!(
        (&first["kind"], &first["editor"]),
        (&json!("frame"), &json!(">")),
        "{first}"
    );
    assert_eq!(
        (&hit["editor"], &out["kind"]),
        (&json!("> a"), &json!("out")),
        "{hit} {out}"
    );
    let samples = python(
        "m, said = bound(d, exe)\nprint(json.dumps([list(m.invalid) + said, tui_path.input_samples(m)['samples']]))",
        &d,
    )?;
    assert_eq!(samples[0], json!([]), "{samples}");
    let sample = &samples[1][0];
    assert_eq!(sample["visible_mono_ns"], hit["mono_ns"], "{sample}");
    assert_eq!(sample["read_mono_ns"], out["read_ns"], "{sample}");
    assert!(int(&hit["mono_ns"]) > int(&first["mono_ns"]));
    Ok(())
}

// ---- C5: every published line equals a sealed source ---------------------------------------------------------------

/// C5.1, C5.2: only driver.jsonl edited: one field of each lifecycle line outside the replayed section (begin, plan,
/// proxy, tui_exit, proxy_exit) and the exit line: each refused as `unrecorded_line`, never published, the consumer
/// refusing, the sealed files unchanged.
#[test]
fn t10s2b_r6b_lifecycle_and_exit_edits_are_unrecorded() -> R {
    let s = complete()?;
    let d = s.d();
    let lines = raw_lines(&d.join("driver.jsonl"))?;
    let originals = parsed(&lines)?;
    type Edit = fn(&mut Value);
    let rows: [(&str, &str, Edit); 7] = [
        ("begin_pid", "begin", |l| {
            l["pid"] = json!(int(&l["pid"]) - 1)
        }),
        ("plan_bound", "plan", |l| {
            l["bound_ns"] = json!(int(&l["bound_ns"]) + 1)
        }),
        ("proxy_start", "proxy", |l| {
            l["start_time"] = json!(int(&l["start_time"]) + 1)
        }),
        ("tui_killed", "tui_exit", |l| l["killed"] = json!(true)),
        ("proxy_exit_code", "proxy_exit", |l| l["exit"] = json!(7)),
        ("exit_status_7", "exit", |l| l["status"] = json!(7)),
        ("exit_status_1", "exit", |l| l["status"] = json!(1)),
    ];
    let (mut table, mut failed) = (Vec::new(), Vec::new());
    for (name, kind, edit) in rows {
        let dir = s.path(name);
        std::fs::create_dir_all(&dir)?;
        for f in FILES.iter().chain(&PROXY_FILES) {
            if d.join(f).exists() {
                std::fs::copy(d.join(f), dir.join(f))?;
            }
        }
        let seal = sealed(&dir)?;
        let at = index_of(&originals, kind);
        let mut v = originals[at].clone();
        edit(&mut v);
        assert_ne!(v, originals[at], "{name}: no edit");
        let mut raw = lines.clone();
        raw[at] = v.to_string().into_bytes();
        write_raw(&dir.join("driver.jsonl"), &raw)?;
        let (why, rep) = refused(&dir)?;
        let problems = rep["driver"]["verdict"]["journal_problems"].to_string();
        let why = why.or_else(|| {
            (!problems.contains("unrecorded_line"))
                .then(|| format!("refused, but not as unrecorded_line: {problems}"))
        });
        let why = match why {
            Some(why) => Some(why),
            None if read_driver(&dir)?.is_empty() => {
                Some("the consumer reads the edited journal".to_owned())
            }
            None => None,
        };
        assert_eq!(sealed(&dir)?, seal, "{name}: a sealed file changed");
        table.push(json!({"row": name, "refused": why.is_none(),
                          "journal_problems": rep["driver"]["verdict"]["journal_problems"]}));
        if let Some(why) = why {
            failed.push(format!("{name}: {why}"));
        }
    }
    println!("{}", serde_json::to_string_pretty(&table)?);
    assert!(failed.is_empty(), "{}", failed.join("\n"));
    Ok(())
}

/// C5.2: the exit status is computed once: the call records' end record holds the exit line's exact bytes, the
/// journal's last line is that line, the published exit line is it and the real process exit code is its status, for a
/// complete run (0), a failed one (1) and a signalled one (143).
#[test]
fn t10s2b_r6b_the_real_exit_code_is_the_sealed_status() -> R {
    let signalled = || -> R<(Setup, i32)> {
        let s = Setup::new(TOKEN)?;
        let plan =
            json!([{"size": "80x24", "steps": [{"key": "char", "text": "a", "hold_ms": 5000}]}]);
        let mut driver = s.start("echo", Some(&plan), &[])?;
        driver.serve()?;
        assert!(driver.wait_file("hold-80x24-1.json")?, "{}", s.stderr());
        driver.signal(rustix::process::Signal::TERM)?;
        let code = driver.exit()?;
        Ok((s, code))
    };
    let (sig, code) = signalled()?;
    assert_eq!(code, 143, "{}", sig.stderr());
    let mut wrong = Vec::new();
    for (name, s, code) in [
        ("complete", complete()?, 0),
        ("failed", failed()?, 1),
        ("signal", sig, 143),
    ] {
        let d = s.d();
        let lines = raw_lines(&d.join("driver.jsonl"))?;
        let last = lines.last().ok_or("an empty journal")?;
        let Ok(calls) = std::fs::read_to_string(d.join("driver-calls.jsonl")) else {
            wrong.push(format!(
                "{name}: no call records: the exit status is sealed nowhere"
            ));
            continue;
        };
        let end: Value = serde_json::from_str(calls.lines().last().ok_or("no call records")?)?;
        if end["exit"].as_str().map(str::as_bytes) != Some(last.as_slice()) {
            wrong.push(format!(
                "{name}: the end record's exit line is not the journal's last line"
            ));
            continue;
        }
        let (rc, rep) = replay(&d)?;
        let journal = rep["driver"]["journal"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let published = journal.last().cloned().unwrap_or(Value::Null);
        if rc != 0 || published["kind"] != "exit" || published["status"] != json!(code) {
            wrong.push(format!(
                "{name}: exit code {code}, published {published} (replay exit {rc}: {})",
                rep["driver"]["verdict"]
            ));
        }
        let why = journal
            .iter()
            .find(|l| l["kind"] == "stop")
            .map(|l| l["why"].clone());
        match (name, why) {
            ("complete", None) => {}
            ("signal", Some(w)) if w == "signal" => {}
            ("failed", Some(w))
                if w.as_str()
                    .is_some_and(|w| w.starts_with("observation_invalid")) => {}
            (_, why) => wrong.push(format!("{name}: stop {why:?}")),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// C2.3, C5.1: a driver that never got its release (SIGTERM while it waits) has no replayed section: its `stop` and
/// `hangup` are lifecycle lines of the closed list, each sealed by its record's bytes; its journal is published whole,
/// and an edit of either line is `unrecorded_line`.
#[test]
fn t10s2b_r6b_a_run_stopped_before_its_release_has_only_sealed_lifecycle_lines() -> R {
    let s = Setup::new(TOKEN)?;
    let mut driver = s.start("echo", Some(&plan()), &[])?;
    assert!(driver.wait_file("ready.json")?, "{}", s.stderr());
    driver.signal(rustix::process::Signal::TERM)?;
    assert_eq!(driver.exit()?, 143, "{}", s.stderr());
    let d = s.d();
    let lines = raw_lines(&d.join("driver.jsonl"))?;
    let originals = parsed(&lines)?;
    let kinds: Vec<&str> = originals
        .iter()
        .filter_map(|l| l["kind"].as_str())
        .collect();
    assert_eq!(
        kinds,
        [
            "begin",
            "plan",
            "proxy",
            "stop",
            "hangup",
            "proxy_exit",
            "exit"
        ]
    );
    let (code, rep) = replay(&d)?;
    let part = driver_part(&rep)?;
    assert_eq!(
        (code, &part["verdict"]["valid"]),
        (0, &json!(true)),
        "{}",
        part["verdict"]
    );
    assert_eq!(part["journal"], json!(originals));
    assert_eq!(primitive(&d)?, Vec::<String>::new());
    for (kind, field, to) in [
        ("stop", "why", json!("sign\u{0}al")),
        ("hangup", "master_closed", json!(false)),
    ] {
        let dir = s.path(kind);
        copy_dir(&d, &dir)?;
        let at = index_of(&originals, kind);
        let mut v = originals[at].clone();
        assert_ne!(v[field], to);
        v[field] = to;
        let mut raw = lines.clone();
        raw[at] = v.to_string().into_bytes();
        write_raw(&dir.join("driver.jsonl"), &raw)?;
        let (why, rep) = refused(&dir)?;
        assert_eq!(why, None, "{kind}");
        let problems = rep["driver"]["verdict"]["journal_problems"].to_string();
        assert!(problems.contains("unrecorded_line"), "{kind}: {problems}");
    }
    Ok(())
}

/// C5.5 (the class, not the instance): for EVERY line of driver.jsonl of two real runs (a complete one, a failed one:
/// together every line kind the driver writes) and EVERY JSON field in it, the journal with that one edit (only
/// driver.jsonl; every sealed file byte-identical) is refused (not valid, exit non-zero) and publishes nothing edited.
/// An edit the replay accepts fails the test unless [`FREE`] names its (kind, field) with a reason; FREE is empty. The
/// counts go to stdout.
#[test]
fn t10s2b_r6b_every_field_of_every_driver_line_is_sealed() -> R {
    let (mut total, mut fields, mut runs) = (0usize, 0usize, 0usize);
    let mut accepted = Vec::new();
    let mut kinds = std::collections::BTreeSet::new();
    for s in [complete()?, failed()?] {
        let d = s.d();
        let lines = raw_lines(&d.join("driver.jsonl"))?;
        let originals = parsed(&lines)?;
        total += originals.len();
        for (i, (raw, v)) in lines.iter().zip(&originals).enumerate() {
            assert_eq!(
                v.to_string().as_bytes(),
                raw.as_slice(),
                "line {i}: its JSON does not re-serialize to its own bytes"
            );
            kinds.insert(v["kind"].as_str().unwrap_or("?").to_owned());
        }
        let scratch = s.path("sweep");
        std::fs::create_dir_all(&scratch)?;
        for f in FILES.iter().chain(&PROXY_FILES) {
            if d.join(f).exists() {
                std::fs::copy(d.join(f), scratch.join(f))?;
            }
        }
        let seal = sealed(&scratch)?;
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
                    write_raw(&scratch.join("driver.jsonl"), &raw)?;
                    let (why, _) = refused(&scratch)?;
                    if let Some(why) = why
                        && !FREE.iter().any(|(k, p, _)| *k == kind && *p == name)
                    {
                        accepted.push(format!(
                            "line {i} {kind}.{name} {label}: {}",
                            why.chars().take(160).collect::<String>()
                        ));
                    }
                }
            }
        }
        assert_eq!(sealed(&scratch)?, seal, "a sealed file changed");
    }
    println!(
        "sweep: {total} lines, {fields} fields, {runs} edits, {} accepted (FREE has {} entries)",
        accepted.len(),
        FREE.len()
    );
    assert!(
        accepted.is_empty(),
        "{} of {runs} single-field edits of driver.jsonl were not refused:\n{}",
        accepted.len(),
        accepted
            .iter()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    for kind in [
        "begin",
        "plan",
        "proxy",
        "release",
        "phase",
        "attach",
        "child",
        "out",
        "frame",
        "outcome",
        "timeout",
        "settle",
        "check",
        "tui",
        "registered",
        "input",
        "hangup",
        "tui_exit",
        "proxy_exit",
        "stop",
        "exit",
    ] {
        assert!(kinds.contains(kind), "no {kind} line was swept: {kinds:?}");
    }
    Ok(())
}

// ---- C2: the raw journal -------------------------------------------------------------------------------------------

/// Amendment 3 C2 for the driver's journal: raw lines split on `\n` only, every line ending with exactly `\n`; the seq
/// values 0..n-1 in physical order; a line outside the section only of the closed lifecycle kinds at its record; a
/// section line byte-equal to the replay's. Each edit (only driver.jsonl) refused by its named check.
#[test]
fn t10s2b_r6b_the_raw_journal_is_compared_by_framing_order_and_kind() -> R {
    let s = complete()?;
    let d = s.d();
    let lines = raw_lines(&d.join("driver.jsonl"))?;
    let originals = parsed(&lines)?;
    let dir = s.path("c2");
    copy_dir(&d, &dir)?;
    type Edit = Box<dyn Fn() -> Vec<u8>>;
    let join = |lines: &[Vec<u8>]| -> Vec<u8> {
        lines
            .iter()
            .flat_map(|l| [l.as_slice(), b"\n"].concat())
            .collect()
    };
    let with = |f: &dyn Fn(&mut Vec<Vec<u8>>)| -> Edit {
        let mut l = lines.clone();
        f(&mut l);
        let text = join(&l);
        Box::new(move || text.clone())
    };
    let (out, tui_exit, n) = (
        index_of(&originals, "out"),
        index_of(&originals, "tui_exit"),
        lines.len(),
    );
    let renumbered = |l: &mut Vec<Vec<u8>>| {
        for (i, line) in l.iter_mut().enumerate() {
            let mut v: Value = serde_json::from_slice(line).unwrap();
            v["seq"] = json!(i);
            *line = v.to_string().into_bytes();
        }
    };
    let whole = join(&lines);
    let rows: Vec<(&str, Edit, &str)> = vec![
        (
            "no final newline",
            {
                let t = whole[..whole.len() - 1].to_vec();
                Box::new(move || t.clone())
            },
            "journal_framing",
        ),
        (
            "a CR before a newline",
            with(&|l| l[out].push(b'\r')),
            "journal_framing",
        ),
        (
            "an empty line",
            with(&|l| l.insert(out, Vec::new())),
            "journal_framing",
        ),
        (
            "two lines swapped",
            with(&|l| l.swap(out, out + 1)),
            "journal_seq",
        ),
        (
            "a line twice",
            with(&|l| {
                let x = l[out].clone();
                l.insert(out, x);
            }),
            "journal_seq",
        ),
        (
            "a section line dropped, renumbered",
            with(&|l| {
                l.remove(out);
                renumbered(l);
            }),
            "line_differs",
        ),
        (
            "a section line added, renumbered",
            with(&|l| {
                let x = l[out].clone();
                l.insert(out, x);
                renumbered(l);
            }),
            "line_differs",
        ),
        (
            "the journal cut after the hangup",
            with(&|l| l.truncate(tui_exit)),
            "missing_line",
        ),
        (
            "a lifecycle line of another kind",
            with(&|l| {
                let mut v: Value = serde_json::from_slice(&l[tui_exit]).unwrap();
                v["kind"] = json!("note");
                l[tui_exit] = v.to_string().into_bytes();
            }),
            "foreign_line",
        ),
        (
            "a line after the exit line",
            with(&|l| {
                l.push(
                    json!({"seq": n, "mono_ns": 1, "kind": "check", "ok": true})
                        .to_string()
                        .into_bytes(),
                );
            }),
            "foreign_line",
        ),
        (
            "a space in a section line",
            with(&|l| l[out].push(b' ')),
            "line_differs",
        ),
    ];
    let mut failed = Vec::new();
    for (name, edit, want) in &rows {
        std::fs::write(dir.join("driver.jsonl"), edit())?;
        let (why, rep) = refused(&dir)?;
        let problems = rep["driver"]["verdict"]["journal_problems"].to_string();
        println!("{name}: {}", problems.chars().take(200).collect::<String>());
        if let Some(why) = why {
            failed.push(format!("{name}: {why}"));
        } else if !problems.contains(want) {
            failed.push(format!("{name}: refused, but not as {want}: {problems}"));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
    Ok(())
}

// ---- A1.9, A1.10: mutations of the captured layer ------------------------------------------------------------------

fn records(dir: &Path) -> R<Vec<Value>> {
    Ok(std::fs::read_to_string(dir.join("driver-calls.jsonl"))
        .map_err(|e| format!("the driver sealed no call records: {}", e.kind()))?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?)
}

fn write_records(dir: &Path, recs: &[Value]) -> R {
    let text: String = recs.iter().map(|r| format!("{r}\n")).collect();
    std::fs::write(dir.join("driver-calls.jsonl"), text)?;
    Ok(())
}

/// The global seq renumbered (and the end record's count), so the replay decides rather than the contiguity check.
fn renumber(recs: &mut [Value]) {
    let n = recs.len() - 1;
    for (g, r) in recs.iter_mut().enumerate() {
        if g < n {
            r["g"] = json!(g);
        } else {
            r["records"] = json!(n);
        }
    }
}

/// The end record resealed to the mutated PTY capture (its length, digest and place).
fn reseal_pty(dir: &Path) -> R {
    let mut recs = records(dir)?;
    let bytes = std::fs::read(dir.join("driver-pty.bin"))?;
    let end = recs.last_mut().ok_or("no records")?;
    end["pty"] = json!({"len": bytes.len(), "sha256": sha256_hex(&bytes)});
    write_records(dir, &recs)
}

/// The plan's digest and length resealed in the start and plan records.
fn reseal_plan(dir: &Path) -> R {
    let mut recs = records(dir)?;
    let bytes = std::fs::read(dir.join("driver-plan.json"))?;
    for r in &mut recs {
        if r["k"] == "start" || r["k"] == "plan" {
            r["plan_len"] = json!(bytes.len());
            r["plan_sha256"] = json!(sha256_hex(&bytes));
        }
    }
    write_records(dir, &recs)
}

/// The output-equivalent rows of the mutation table (C7.6, R-1506): (the row's name, the published fields that change,
/// each with its reason). Every other field of replay.json is equal under each seed of [`SEEDS`], the capture's account
/// too.
type Row = (&'static str, &'static [(&'static str, &'static str)]);
const EQUIVALENT_ROWS: [Row; 3] = [
    // A background colour: no cell's text, no cursor, no frame end, so no line and no metamorphic digest differs.
    (
        "a PTY colour byte, resealed",
        &[(
            "driver.capture.pty.sha256",
            "the resealed capture's own digest, the mutation itself: replay.json copies the end record",
        )],
    ),
    // The last parse's initial value: the first chunk's `out` line replaces it before the first quiet screen.
    (
        "the first clock read (the last parse's initial value), order kept",
        &[],
    ),
    // The first screen was seen before either limit; no line holds the limit.
    ("the first screen's limit", &[]),
];

/// A1.9 (R-957), A1.10 for the driver's layer: each mutation class of the call records, the PTY capture and the plan
/// file of a real run is refused by a named primitive invariant (`a12`), a replay divergence (`replay`), the journal
/// comparison (`journal`), the metamorphic check or a starting-state problem (`problems`), or is output-equivalent as
/// [`EQUIVALENT_ROWS`] declares it, field by field, under two seeds (C7.6). The table goes to stdout.
#[test]
fn t10s2b_r6b_mutations_of_a_driver_capture_are_refused_or_output_equivalent() -> R {
    let s = complete()?;
    let cap = s.d();
    let base_recs = records(&cap)?;
    let prim = primitive(&cap)?;
    let (code, base) = replay(&cap)?;
    assert!(
        prim.is_empty() && code == 0,
        "{prim:?} {}",
        base["driver"]["verdict"]
    );
    let bases: Vec<Value> = SEEDS
        .iter()
        .map(|seed| replay_with(&cap, Some(*seed)).map(|r| r.1))
        .collect::<R<_>>()?;
    let pty = std::fs::read(cap.join("driver-pty.bin"))?;
    let find = |pred: &dyn Fn(&Value) -> bool| -> usize {
        base_recs
            .iter()
            .position(pred)
            .unwrap_or_else(|| panic!("no such record"))
    };
    let is = |r: &Value, c: u64, k: &str| r["c"] == c && r["k"] == k;
    let a_read = find(&|r| is(r, 1, "read") && r["r"] == "n" && int(&r["n"]) > 1);
    let a_poll = find(&|r| is(r, 1, "poll") && r["r"] == 1);
    let a_stop = find(&|r| is(r, 1, "stop") && r["r"] == false);
    let reader_clock = find(&|r| is(r, 1, "clock"));
    let a_send = find(&|r| is(r, 1, "send") && r["i"] == 1);
    let a_recv = find(&|r| is(r, 0, "recv") && r["r"] == "chunk");
    let a_timeout = find(&|r| is(r, 0, "recv") && r["r"] == "timeout");
    let an_empty = find(&|r| is(r, 0, "try_recv") && r["r"] == "empty");
    let main_clock = find(&|r| is(r, 0, "clock"));
    let a_term = find(&|r| is(r, 0, "term"));
    let a_write = find(&|r| is(r, 0, "write"));
    let a_line = find(&|r| is(r, 0, "line") && r["jk"] == "input");
    let winsize = find(&|r| is(r, 0, "winsize"));
    let start = find(&|r| is(r, 0, "start"));
    let spawn = find(&|r| is(r, 0, "spawn"));
    let identity = find(&|r| is(r, 0, "tui"));
    let registration = find(&|r| is(r, 0, "wait_file") && r["file"] == "tui-registered.json");
    let store = find(&|r| is(r, 0, "stop_store"));
    let join = find(&|r| is(r, 0, "join"));
    let lifecycle = find(&|r| r["c"].is_null() && r["jk"] == "tui_exit");
    let editor = pty
        .windows(4)
        .position(|w| w == b"> ab")
        .ok_or("no `> ab` in the PTY capture")?;
    let colour = pty
        .windows(5)
        .position(|w| w == b"\x1b[44m")
        .ok_or("no colour in the PTY capture")?;
    type Mutate = Box<dyn Fn(&Path) -> R>;
    type Reshape = Box<dyn Fn(&mut Vec<Value>)>;
    let edit = |i: usize, f: fn(&mut Value)| -> Mutate {
        Box::new(move |dir: &Path| {
            let mut recs = records(dir)?;
            let was = recs[i].clone();
            f(&mut recs[i]);
            assert_ne!(recs[i], was, "no edit");
            write_records(dir, &recs)
        })
    };
    let shape = |f: Reshape, number: bool| -> Mutate {
        Box::new(move |dir: &Path| {
            let mut recs = records(dir)?;
            f(&mut recs);
            if number {
                renumber(&mut recs);
            }
            write_records(dir, &recs)
        })
    };
    let byte_at = |at: usize, to: u8, reseal: bool| -> Mutate {
        Box::new(move |dir: &Path| {
            let mut bytes = std::fs::read(dir.join("driver-pty.bin"))?;
            assert_ne!(bytes[at], to);
            bytes[at] = to;
            std::fs::write(dir.join("driver-pty.bin"), bytes)?;
            if reseal { reseal_pty(dir) } else { Ok(()) }
        })
    };
    let cut = |reseal: bool| -> Mutate {
        Box::new(move |dir: &Path| {
            let bytes = std::fs::read(dir.join("driver-pty.bin"))?;
            std::fs::write(dir.join("driver-pty.bin"), &bytes[..bytes.len() - 10])?;
            if reseal { reseal_pty(dir) } else { Ok(()) }
        })
    };
    let plan_edit = |reseal: bool| -> Mutate {
        Box::new(move |dir: &Path| {
            let text = std::fs::read_to_string(dir.join("driver-plan.json"))?;
            let edited = text.replacen("\"b\"", "\"d\"", 1);
            assert_ne!(text, edited, "no edit");
            std::fs::write(dir.join("driver-plan.json"), edited)?;
            if reseal { reseal_plan(dir) } else { Ok(()) }
        })
    };
    let cases: Vec<(&str, &str, Mutate, &str)> = vec![
        (
            "byte",
            "a PTY byte, digest kept",
            byte_at(editor + 3, b'c', false),
            "a12",
        ),
        (
            "byte",
            "a PTY byte of the editor row, resealed",
            byte_at(editor + 3, b'c', true),
            "journal",
        ),
        (
            "byte",
            "a PTY colour byte, resealed",
            byte_at(colour + 3, b'5', true),
            "equivalent",
        ),
        (
            "length",
            "a read's n",
            edit(a_read, |r| r["n"] = json!(int(&r["n"]) - 1)),
            "a12",
        ),
        (
            "length",
            "a send's length",
            edit(a_send, |r| r["n"] = json!(int(&r["n"]) + 1)),
            "replay",
        ),
        (
            "length",
            "a write's offered length",
            edit(a_write, |r| r["len"] = json!(int(&r["len"]) + 1)),
            "replay",
        ),
        (
            "length",
            "a write's accepted count",
            edit(a_write, |r| r["n"] = json!(int(&r["n"]) - 1)),
            "replay",
        ),
        (
            "offset",
            "a read's offset",
            edit(a_read, |r| r["off"] = json!(int(&r["off"]) + 1)),
            "a12",
        ),
        (
            "offset",
            "a write's offset",
            edit(a_write, |r| r["off"] = json!(int(&r["off"]) + 1)),
            "replay",
        ),
        (
            "offset",
            "the resize's offset",
            edit(winsize, |r| r["at"] = json!(int(&r["at"]) + 1)),
            "replay",
        ),
        (
            "argument",
            "the window size",
            edit(winsize, |r| r["size"] = json!("180x41")),
            "replay",
        ),
        (
            "argument",
            "a receive's timeout",
            edit(a_recv, |r| r["wait"] = json!(int(&r["wait"]) - 1)),
            "replay",
        ),
        (
            "clock",
            "a chunk's read time",
            edit(reader_clock, |r| r["ns"] = json!(int(&r["ns"]) - 1)),
            "replay",
        ),
        (
            "clock",
            "a line's stamp",
            edit(a_line, |r| r["ns"] = json!(int(&r["ns"]) + 1)),
            "journal",
        ),
        (
            "clock",
            "the first clock read (the last parse's initial value), order kept",
            edit(main_clock, |r| r["ns"] = json!(int(&r["ns"]) - 1)),
            "equivalent",
        ),
        (
            "clock",
            "a receive's pre-time after its own",
            edit(a_recv, |r| r["pre"] = json!(int(&r["ns"]) + 1)),
            "a12",
        ),
        (
            "receive",
            "a chunk becomes a timeout",
            edit(a_recv, |r| {
                r["r"] = json!("timeout");
                r.as_object_mut().unwrap().remove("i");
            }),
            "replay",
        ),
        // Not a timeout's record (C9.1): refused before the section is re-run.
        (
            "receive",
            "a chunk becomes a timeout, its index null",
            edit(a_recv, |r| {
                r["r"] = json!("timeout");
                r["i"] = Value::Null;
            }),
            "problems",
        ),
        (
            "receive",
            "a timeout becomes the end",
            edit(a_timeout, |r| {
                r["r"] = json!("end");
                r["i"] = json!(0);
            }),
            "replay",
        ),
        (
            "receive",
            "a timeout becomes the end, without its index",
            edit(a_timeout, |r| r["r"] = json!("end")),
            "problems",
        ),
        (
            "receive",
            "an empty receive becomes disconnected",
            edit(an_empty, |r| r["r"] = json!("disconnected")),
            "a12",
        ),
        (
            "receive",
            "a chunk's index",
            edit(a_recv, |r| r["i"] = json!(int(&r["i"]) + 1)),
            "replay",
        ),
        (
            "revents",
            "a poll's revents",
            edit(a_poll, |r| r["rv"] = json!(0)),
            "a12",
        ),
        (
            "flag",
            "a stop load",
            edit(a_stop, |r| r["r"] = json!(true)),
            "a12",
        ),
        (
            "flag",
            "a signal load",
            edit(a_term, |r| r["r"] = json!(true)),
            "replay",
        ),
        (
            "flag",
            "the stop store's pre-time before its thread's clock",
            edit(store, |r| r["pre"] = json!(1)),
            "a12",
        ),
        (
            "coarse",
            "the spawned pid",
            edit(spawn, |r| r["pid"] = json!(int(&r["pid"]) + 1)),
            "replay",
        ),
        (
            "coarse",
            "the published start time",
            edit(identity, |r| {
                r["start_time"] = json!(int(&r["start_time"]) + 1)
            }),
            "journal",
        ),
        (
            "coarse",
            "the registration's object",
            edit(registration, |r| {
                r["v"]["pid"] = json!(int(&r["v"]["pid"]) + 1)
            }),
            "journal",
        ),
        (
            "start",
            "the bound",
            edit(start, |r| r["bound_ns"] = json!(int(&r["bound_ns"]) + 1)),
            "problems",
        ),
        (
            "start",
            "the log seq",
            edit(start, |r| r["j"] = json!(int(&r["j"]) + 1)),
            "problems",
        ),
        (
            "start",
            "the size",
            edit(start, |r| r["size"] = json!("80x25")),
            "replay",
        ),
        (
            "start",
            "the receiver's ownership",
            edit(start, |r| r["rx"] = json!(true)),
            "replay",
        ),
        (
            "start",
            "the first screen's limit",
            edit(start, |r| {
                r["first_screen_ns"] = json!(int(&r["first_screen_ns"]) + 1)
            }),
            "equivalent",
        ),
        (
            "join",
            "the reader panicked",
            edit(join, |r| r["r"] = json!("panic")),
            "replay",
        ),
        (
            "sealed line",
            "a lifecycle line's bytes",
            edit(lifecycle, |r| {
                let t = r["t"]
                    .as_str()
                    .unwrap()
                    .replace("\"killed\":false", "\"killed\":true");
                r["t"] = json!(t);
            }),
            "journal",
        ),
        (
            "sealed line",
            "a stop line written outside the section after the release, its record's bytes and the journal agreeing",
            Box::new(move |dir: &Path| {
                let stop = |t: &str| t.replace("\"kind\":\"tui_exit\"", "\"kind\":\"stop\"");
                let mut recs = records(dir)?;
                let t = stop(recs[lifecycle]["t"].as_str().ok_or("no line bytes")?);
                recs[lifecycle]["jk"] = json!("stop");
                recs[lifecycle]["t"] = json!(t);
                write_records(dir, &recs)?;
                let live = std::fs::read_to_string(dir.join("driver.jsonl"))?;
                assert_ne!(stop(&live), live, "no edit");
                std::fs::write(dir.join("driver.jsonl"), stop(&live))?;
                Ok(())
            }),
            "journal",
        ),
        (
            "record",
            "dropped",
            shape(
                Box::new(move |r| {
                    r.remove(a_recv);
                }),
                false,
            ),
            "a12",
        ),
        (
            "record",
            "dropped, renumbered",
            shape(
                Box::new(move |r| {
                    r.remove(a_recv);
                }),
                true,
            ),
            "replay",
        ),
        (
            "record",
            "duplicated",
            shape(
                Box::new(move |r| {
                    let x = r[a_term].clone();
                    r.insert(a_term, x);
                }),
                false,
            ),
            "a12",
        ),
        (
            "record",
            "duplicated, renumbered",
            shape(
                Box::new(move |r| {
                    let x = r[a_term].clone();
                    r.insert(a_term, x);
                }),
                true,
            ),
            "replay",
        ),
        (
            "record",
            "moved",
            shape(
                Box::new(move |r| {
                    let x = r.remove(a_write);
                    r.insert(a_write + 4, x);
                }),
                false,
            ),
            "a12",
        ),
        (
            "record",
            "moved, renumbered",
            shape(
                Box::new(move |r| {
                    let x = r.remove(a_write);
                    r.insert(a_write + 4, x);
                }),
                true,
            ),
            "problems",
        ),
        // With the stamps of their places (in order, so the section is re-run).
        (
            "record",
            "moved, renumbered and restamped",
            shape(
                Box::new(move |r| {
                    let places = a_write..a_write + 5;
                    let stamps: Vec<Value> =
                        r[places.clone()].iter().map(|x| x["ns"].clone()).collect();
                    let x = r.remove(a_write);
                    r.insert(a_write + 4, x);
                    for (x, ns) in r[places].iter_mut().zip(stamps) {
                        x["ns"] = ns;
                    }
                    // Each clock before a call at the call's own stamp: in order whatever was moved.
                    for x in r.iter_mut().filter(|x| x["pre"].is_u64()) {
                        x["pre"] = x["ns"].clone();
                    }
                }),
                true,
            ),
            "replay",
        ),
        (
            "record",
            "the hangup's line record dropped, renumbered",
            shape(
                Box::new(|r| {
                    let at = r.iter().position(|x| x["jk"] == "hangup").unwrap();
                    r.remove(at);
                }),
                true,
            ),
            "replay",
        ),
        ("capture", "truncated", cut(false), "a12"),
        ("capture", "truncated, resealed", cut(true), "a12"),
        ("plan", "a key, digest kept", plan_edit(false), "problems"),
        ("plan", "a key, resealed", plan_edit(true), "journal"),
    ];
    let (mut table, mut wrong) = (Vec::new(), Vec::new());
    for (i, (class, name, mutate, want)) in cases.iter().enumerate() {
        let dir = s.path(&format!("m{i}"));
        copy_dir(&cap, &dir)?;
        mutate(&dir)?;
        let prim = primitive(&dir)?;
        let (code, rep) = replay(&dir)?;
        let v = &rep["driver"]["verdict"];
        let some = |v: &Value| !v.as_array().is_none_or(Vec::is_empty);
        let refused_by: Vec<&str> = [
            ("a12", !prim.is_empty()),
            ("replay", some(&v["divergences"])),
            ("journal", v["journal_equal"] == false),
            (
                "metamorphic",
                rep["driver"]["metamorphic"]["differences"] != json!([]),
            ),
            ("problems", some(&v["problems"])),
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
        let row = json!({"class": class, "mutation": name, "refused_by": refused_by, "equivalent": equivalent,
                         "apart": row.and(apart),
                         "a12": prim.first(), "divergence": v["divergences"].get(0), "problem": v["problems"].get(0),
                         "journal": v["journal_problems"].get(0), "replay_exit": code});
        if !(refused_by.contains(want) || (*want == "equivalent" && equivalent)) {
            wrong.push(format!("{class}/{name}: expected {want}, got {row}"));
        } else if refused_by.is_empty() && !equivalent {
            wrong.push(format!("{class}/{name}: accepted with another output"));
        }
        table.push(row);
    }
    println!("{}", serde_json::to_string_pretty(&table)?);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

// ---- B3, C1: the token; A1.4: the cap; B8: the write-out -----------------------------------------------------------

/// The driver's outputs that hold content: none may exist after an INVALID token verdict.
fn content(d: &Path) -> Vec<String> {
    ["driver-pty.bin", "driver.jsonl", "driver-calls.jsonl"]
        .iter()
        .filter(|n| d.join(n).exists())
        .map(|n| (*n).to_owned())
        .collect()
}

/// B3 as C1 replaces it, for the driver: the host token in the PTY output, as it is, with an SGR before each
/// character, across a row's end, erased before its frame ends, and drawn second half first: the driver exits 1 and
/// writes token-verdict.json only (counts, reasons, offsets, lengths); no file in D holds the token, raw or between
/// escape sequences.
#[test]
fn t10s2b_r6b_a_token_in_the_pty_output_writes_the_verdict_only() -> R {
    let plan = json!([{"size": "80x24", "steps": [typed("t"), key("backspace")]}]);
    let mut wrong = Vec::new();
    for mode in ["raw", "styled", "wrapped", "erased", "rows"] {
        let s = Setup::new(TOKEN)?;
        let code = s.run(mode, Some(&plan), &[])?;
        let d = s.d();
        let left = content(&d);
        if code != 1 || !left.is_empty() || !d.join("token-verdict.json").exists() {
            wrong.push(format!("{mode}: exit {code}, content written: {left:?}"));
            continue;
        }
        assert_no_token(&d)?;
        let v: Value = serde_json::from_slice(&std::fs::read(d.join("token-verdict.json"))?)?;
        assert_eq!(
            (&v["valid"], &v["producer"]),
            (&json!(false), &json!("driver")),
            "{mode}: {v}"
        );
        let reason = if mode == "raw" {
            "token_elsewhere"
        } else {
            "token_decoded"
        };
        assert!(
            v["reasons"]
                .as_array()
                .is_some_and(|r| r.contains(&json!(reason))),
            "{mode}: {v}"
        );
        assert!(
            !s.stderr().contains(TOKEN),
            "{mode}: the driver's stderr holds the token"
        );
        assert!(
            !read_driver(&d)?.is_empty(),
            "{mode}: the consumer reads it"
        );
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// C1.3: a host token that JSON escapes (a quote, a backslash), in a file the section waited for and logs: no output
/// buffer holds its bytes as they are; the decoders of the awaited files' strings and of the journal lines' find it.
#[test]
fn t10s2b_r6b_a_token_json_escapes_in_an_awaited_file_is_found_decoded() -> R {
    const QUOTED: &str = "m4t10-synthetic\"quoted\\token-0123";
    let s = Setup::new(QUOTED)?;
    let plan = json!([{"size": "80x24", "steps": [typed("a"), key("backspace")]}]);
    let mut driver = s.start("echo", Some(&plan), &[])?;
    driver.serve_as(|_| json!(QUOTED))?;
    let code = driver.exit()?;
    let d = s.d();
    let left = content(&d);
    assert!(
        code == 1 && left.is_empty(),
        "exit {code}, content written: {left:?}"
    );
    let verdict = std::fs::read_to_string(d.join("token-verdict.json"))?;
    assert!(
        !verdict.contains("quoted"),
        "the verdict holds the token's bytes"
    );
    let v: Value = serde_json::from_str(&verdict)?;
    assert_eq!(v["reasons"], json!(["token_decoded"]), "{v}");
    let decoders: Vec<&str> = v["hits"]
        .as_array()
        .map(|h| h.iter().filter_map(|h| h["in"].as_str()).collect())
        .unwrap_or_default();
    for decoder in ["json", "journal strings"] {
        assert!(decoders.contains(&decoder), "{decoder}: {v}");
    }
    assert!(!read_driver(&d)?.is_empty());
    Ok(())
}

/// B3: a host token of 15 bytes, or one with a byte outside printable ASCII, is refused by the driver itself before it
/// measures: exit non-zero, no proxy started, no journal, no capture; the message names the reason, never the value.
#[test]
fn t10s2b_r6b_a_short_or_unprintable_host_token_is_refused_before_measuring() -> R {
    for bad in ["short-token-15b", "unprintable-token-\u{7f}-0123456789"] {
        let s = Setup::new(bad)?;
        let code = s.run("echo", Some(&plan()), &[])?;
        let d = s.d();
        assert_ne!(code, 0);
        let left: Vec<_> = [
            "driver.jsonl",
            "driver-calls.jsonl",
            "driver-pty.bin",
            "ready.json",
            "proxy.stderr",
        ]
        .iter()
        .filter(|n| d.join(n).exists())
        .collect();
        assert!(
            left.is_empty(),
            "the driver measured with an unusable token: {left:?}"
        );
        assert!(s.stderr().contains("token_invalid"), "{}", s.stderr());
        assert!(!s.stderr().contains(bad), "the message holds the value");
    }
    Ok(())
}

/// B3: a plan that types the token is refused before measuring (the plan file is an output: its bytes, its strings and
/// the lines its keys type hold no token).
#[test]
fn t10s2b_r6b_a_plan_that_types_the_token_is_refused() -> R {
    let s = Setup::new(TOKEN)?;
    let mut steps: Vec<Value> = TOKEN.chars().map(|c| typed(&c.to_string())).collect();
    steps.push(key("enter"));
    let code = s.run(
        "echo",
        Some(&json!([{"size": "80x24", "steps": steps}])),
        &[],
    )?;
    let d = s.d();
    assert_ne!(code, 0);
    assert!(
        content(&d).is_empty()
            && !d.join("driver-plan.json").exists()
            && !d.join("ready.json").exists(),
        "the driver measured a plan that types the token"
    );
    assert!(s.stderr().contains("token_in_plan"), "{}", s.stderr());
    Ok(())
}

/// B3: a plan refused for its form whose unusable value is the token (a key, a size, a key spelled with a JSON escape)
/// is refused for the token: the refusal's message, the driver's only output then, never holds the value.
#[test]
fn t10s2b_r6b_a_malformed_plan_never_puts_the_token_in_the_refusal() -> R {
    let escaped = format!("\\u{:04x}{}", TOKEN.as_bytes()[0], &TOKEN[1..]);
    let step = |key: &str| format!(r#"[{{"size":"80x24","steps":[{{"key":"{key}"}}]}}]"#);
    let mut printed = Vec::new();
    for (name, plan) in [
        ("key", step(TOKEN)),
        ("escaped key", step(&escaped)),
        ("size", format!(r#"[{{"size":"{TOKEN}","steps":[]}}]"#)),
    ] {
        let s = Setup::new(TOKEN)?;
        std::fs::write(s.path("raw-plan.json"), plan)?;
        let raw = s.path("raw-plan.json");
        let code = s.run("echo", None, &["--plan", &raw.to_string_lossy()])?;
        let (d, stderr) = (s.d(), s.stderr());
        assert_ne!(code, 0, "{name}");
        assert!(content(&d).is_empty() && !d.join("driver-plan.json").exists());
        if stderr.contains(TOKEN) {
            printed.push(name);
        } else {
            assert!(stderr.contains("token_in_plan"), "{name}: {stderr}");
        }
    }
    assert!(
        printed.is_empty(),
        "the refusal prints the token: {printed:?}"
    );
    Ok(())
}

/// B3: the driver runs with core dumps off (RLIMIT_CORE 0, soft and hard), so an abnormal exit writes no buffer.
#[test]
fn t10s2b_r6b_the_driver_runs_with_core_dumps_off() -> R {
    let s = Setup::new(TOKEN)?;
    let mut driver = s.start("echo", Some(&plan()), &[])?;
    assert!(driver.wait_file("ready.json")?, "{}", s.stderr());
    let limits = std::fs::read_to_string(format!("/proc/{}/limits", driver.child.id()))?;
    let core: Vec<&str> = limits
        .lines()
        .find(|l| l.starts_with("Max core file size"))
        .ok_or("no core limit in /proc/<pid>/limits")?
        .split_whitespace()
        .collect();
    driver.signal(rustix::process::Signal::TERM)?;
    assert_eq!(driver.exit()?, 143);
    assert_eq!(core.get(4..6), Some(&["0", "0"][..]), "{core:?}");
    Ok(())
}

/// A1.4: the capture's cap reached (a test's lower one): the run continues to its end, the observation is INVALID
/// (`capture_overflow`) and no content is written; a cap above the production one is refused.
#[test]
fn t10s2b_r6b_an_overflowing_capture_is_invalid_and_writes_no_content() -> R {
    let s = Setup::new(TOKEN)?;
    let mut driver = s.start("echo", Some(&plan()), &["--capture-cap", "6000"])?;
    driver.serve()?;
    serve_hold(&mut driver)?;
    let code = driver.exit()?;
    let d = s.d();
    assert_eq!(code, 1, "{}", s.stderr());
    assert!(content(&d).is_empty(), "{:?}", content(&d));
    // The run reached its second size after the overflow (its resize's phase asked no hold; the TUI was published).
    assert!(d.join("hold-80x24-2.json").exists());
    let v: Value = serde_json::from_slice(&std::fs::read(d.join("token-verdict.json"))?)?;
    assert_eq!(v["reasons"], json!(["capture_overflow"]), "{v}");
    assert_eq!(
        (&v["capture"]["cap"], &v["capture"]["cap_option"]),
        (&json!(6000), &json!(true)),
        "{v}"
    );
    assert_no_token(&d)?;
    let s = Setup::new(TOKEN)?;
    let above = (256usize << 20) + 1;
    assert_ne!(
        s.run(
            "echo",
            Some(&plan()),
            &["--capture-cap", &above.to_string()]
        )?,
        0
    );
    assert!(s.stderr().contains("--capture-cap"), "{}", s.stderr());
    assert!(!s.d().join("ready.json").exists());
    Ok(())
}

/// A1.4, Amendment 3 C3: a capture taken under the test option replays, and the consumer refuses it: the option is
/// recorded in the begin line and the end record.
#[test]
fn t10s2b_r6b_a_lower_cap_is_recorded_and_refused_by_the_consumer() -> R {
    let s = Setup::new(TOKEN)?;
    let plan = json!([{"size": "80x24", "steps": [typed("a"), key("backspace")]}]);
    let code = s.run("echo", Some(&plan), &["--capture-cap", "50000000"])?;
    assert_eq!(code, 0, "{}", s.stderr());
    let (code, rep) = replay(&s.d())?;
    let part = driver_part(&rep)?;
    assert_eq!(
        (code, &part["verdict"]["valid"]),
        (0, &json!(true)),
        "{}",
        part["verdict"]
    );
    assert_eq!(part["journal"][0]["capture_cap"], 50_000_000);
    assert_eq!(
        (&part["capture"]["cap"], &part["capture"]["cap_option"]),
        (&json!(50_000_000), &json!(true))
    );
    let problems = read_driver(&s.d())?;
    assert!(problems.iter().any(|p| p.contains("cap")), "{problems:?}");
    Ok(())
}

/// B8, B3: the driver killed during its write-out (after its first file): no call records and no journal, so the replay
/// and the consumer refuse; no file holds the token; the proxy had stopped and restored the socket's name.
#[test]
fn t10s2b_r6b_a_kill_during_the_write_out_leaves_no_readable_capture() -> R {
    let s = Setup::new(TOKEN)?;
    let plan = json!([{"size": "80x24", "steps": [typed("a"), key("backspace")]}]);
    let marker = s.d().join("write-out.marker");
    let mut driver = s.start(
        "echo",
        Some(&plan),
        &["--pause-write-out", &marker.to_string_lossy()],
    )?;
    driver.serve()?;
    assert!(
        driver.wait_file("write-out.marker")?,
        "the driver ended without a write-out to pause: {}",
        s.stderr()
    );
    driver.signal(rustix::process::Signal::KILL)?;
    assert_eq!(driver.exit()?, 137);
    let d = s.d();
    assert!(d.join("driver-pty.bin").exists() && !d.join("driver-calls.jsonl").exists());
    let (code, rep) = replay(&d)?;
    assert_eq!(
        (code, &driver_part(&rep)?["verdict"]["valid"]),
        (1, &json!(false)),
        "{}",
        rep["driver"]
    );
    assert!(!read_driver(&d)?.is_empty());
    assert_no_token(&d)?;
    // The replay is INVALID and publishes nothing (C7.5): the socket's name is read from the proxy's own log.
    assert_eq!(published(&rep), Vec::<String>::new());
    let proxy = parsed(&raw_lines(&d.join("proxy.jsonl"))?)?;
    assert_eq!(proxy[index_of(&proxy, "swap_back")]["restored"], true);
    Ok(())
}

/// B8: the stop order (hangup, tui_exit, proxy_exit, the write-out, the exit line) and the write-out's time on the
/// largest run here: FLOOD frames after one key, between that key's write and the next key's; the volume and the time go
/// to stdout. The capture replays.
#[test]
fn t10s2b_r6b_a_large_run_is_written_out_after_the_teardown() -> R {
    let s = Setup::new(TOKEN)?;
    let plan = json!([{"size": "80x24", "steps": [typed("f"), key("backspace")]}]);
    let code = s.run("flood", Some(&plan), &["--bound-ms", "60000"])?;
    assert_eq!(code, 0, "{}", s.stderr());
    let d = s.d();
    let recs = records(&d)?;
    let end = recs.last().ok_or("no end record")?;
    let live = parsed(&raw_lines(&d.join("driver.jsonl"))?)?;
    let order: Vec<usize> = ["hangup", "tui_exit", "proxy_exit", "exit"]
        .iter()
        .map(|k| index_of(&live, k))
        .collect();
    let n = live.len();
    assert_eq!(order, [n - 4, n - 3, n - 2, n - 1], "the stop order");
    let gap = int(&live[n - 1]["mono_ns"]) - int(&live[n - 2]["mono_ns"]);
    let size = |name: &str| {
        std::fs::metadata(d.join(name))
            .map(|m| m.len())
            .unwrap_or(0)
    };
    println!(
        "write-out: {} records, {} lines, pty {} B, calls {} B, journal {} B; the end record's write_out_ns {}; \
         proxy_exit to the exit line {gap} ns (the proof and the dry replay in it)",
        end["records"],
        n,
        size("driver-pty.bin"),
        size("driver-calls.jsonl"),
        size("driver.jsonl"),
        end["write_out_ns"]
    );
    assert!(live.iter().filter(|l| l["kind"] == "frame").count() >= FLOOD);
    let (code, rep) = replay(&d)?;
    assert_eq!(
        (code, &driver_part(&rep)?["verdict"]["valid"]),
        (0, &json!(true)),
        "{}",
        rep["driver"]["verdict"]
    );
    Ok(())
}

// ---- fix 1 (round 1, Amendment 5 C7) -------------------------------------------------------------------------------

/// `m4_measure replay --dir D` with the metamorphic `seed` (none: the default one).
fn replay_with(dir: &Path, seed: Option<u64>) -> R<(i32, Value)> {
    let path = dir.join("replay.json");
    let _ = std::fs::remove_file(&path);
    let mut c = Command::new(example()?);
    c.args(["replay", "--dir", &dir.to_string_lossy()]);
    if let Some(seed) = seed {
        c.args(["--seed", &seed.to_string()]);
    }
    let out = c.stdin(Stdio::null()).output()?;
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

/// R-1500 (C7.3, B1): the stable time is the settle's own value, the stamp of the last `out` line before the quiet
/// window, sealed in the `settle` line and reproduced by the replay; the consumer takes it from there. On a real capture
/// the first screen's `frame` line is stamped after its chunk's `out` line; a second getRun 1 ns after the `out` stamp
/// lies between the two clocks: outside the attach, so `cache_clause` is PASS (with the `frame` stamp it would be
/// ATTACH_READS: the control).
#[test]
fn t10s2b_r6b_fix1_the_stable_time_is_the_sealed_settle_value() -> R {
    let s = complete()?;
    let d = s.d();
    let (code, rep) = replay(&d)?;
    assert_eq!(code, 0, "{}", rep["driver"]["verdict"]);
    let live = parsed(&raw_lines(&d.join("driver.jsonl"))?)?;
    let mut wrong = Vec::new();
    let mut checked = 0;
    for (at, settle) in live
        .iter()
        .enumerate()
        .filter(|(_, l)| l["kind"] == "settle")
    {
        let last = |kind: &str| {
            live[..at]
                .iter()
                .rev()
                .find(|l| l["kind"] == kind)
                .map(|l| int(&l["mono_ns"]))
                .unwrap_or_default()
        };
        checked += 1;
        assert!(
            last("frame") > last("out") + 1,
            "line {at}: one clock value"
        );
        if rep["driver"]["journal"][at]["stable_mono_ns"] != json!(last("out")) {
            wrong.push(format!(
                "settle line {at} publishes stable_mono_ns {}, the last out line's stamp is {}",
                settle["stable_mono_ns"],
                last("out")
            ));
        }
    }
    assert!(checked >= 3, "{checked} settle line(s)");
    let got = python(
        "import tui_judge\nm, said = bound(d, exe)\nassert not m.invalid, (m.invalid, said)\n\
         j = json.loads((d / 'replay.json').read_text())['driver']['journal']\n\
         at = next(i for i, l in enumerate(j) if l['kind'] == 'settle')\n\
         out, frame = [next(l['mono_ns'] for l in reversed(j[:at]) if l['kind'] == k) for k in ('out', 'frame')]\n\
         def verdict(stable):\n\
         \x20   runs = [dict(kind='run', start_mono_ns=t, end_mono_ns=t + 1, bytes=1) for t in (m.attach.start, out + 1)]\n\
         \x20   page = dict(kind='body', range=[0, 0], bytes=1, start_mono_ns=frame + 2, end_mono_ns=frame + 3)\n\
         \x20   attach = dict(start_mono_ns=m.attach.start, stable_mono_ns=stable, head_seq=1)\n\
         \x20   return tui_judge.cache_clause(dict(requests=runs + [page], sse_frames=[], attach=attach))\n\
         print(json.dumps(dict(out=out, frame=frame, stable=m.attach.stable, consumer=verdict(m.attach.stable),\n\
         \x20                     control=verdict(frame))))",
        &d,
    )?;
    assert!(got["control"].to_string().contains("ATTACH_READS"), "{got}");
    if got["stable"] != got["out"] {
        wrong.push(format!(
            "the consumer's stable time is {} ns after the last out line's stamp (the frame line's is {} ns after)",
            int(&got["stable"]) - int(&got["out"]),
            int(&got["frame"]) - int(&got["out"])
        ));
    }
    if !got["consumer"].to_string().contains("PASS") {
        wrong.push(format!("cache_clause: {}", got["consumer"]));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// R-1501 (C7.1): a call-record stream ends at its first `end` record. Codex's case (the end record again with the exit
/// line of status 7, the journal's exit line the same), the end record twice, and another record after it, each in the
/// driver's and in the proxy's records: a DIVERGENCE `after_end`, the replay INVALID, nothing published.
#[test]
fn t10s2b_r6b_fix1_a_record_after_the_end_is_after_end() -> R {
    let s = complete()?;
    let cap = s.d();
    let mut wrong = Vec::new();
    for half in ["driver", "proxy"] {
        for name in ["exit 7", "twice", "a line record"] {
            let dir = s.path(&format!("{half} {name}"));
            copy_dir(&cap, &dir)?;
            let calls = dir.join(format!("{half}-calls.jsonl"));
            let mut text = std::fs::read_to_string(&calls)?;
            let last = text.lines().last().ok_or("no records")?.to_owned();
            let first = text.lines().next().ok_or("no records")?.to_owned();
            let mut end: Value = serde_json::from_str(&last)?;
            let added = match name {
                "exit 7" => {
                    let mut exit: Value =
                        serde_json::from_str(end["exit"].as_str().ok_or("no exit line")?)?;
                    exit["status"] = json!(7);
                    end["exit"] = json!(exit.to_string());
                    let log = dir.join(format!("{half}.jsonl"));
                    let mut raw = raw_lines(&log)?;
                    *raw.last_mut().ok_or("an empty journal")? = exit.to_string().into_bytes();
                    write_raw(&log, &raw)?;
                    end.to_string()
                }
                "twice" => last,
                _ => first,
            };
            text.push_str(&added);
            text.push('\n');
            std::fs::write(&calls, text)?;
            let (code, rep) = replay(&dir)?;
            let part = if half == "driver" {
                &rep["driver"]
            } else {
                &rep
            };
            let verdict = &part["verdict"];
            let status = part["journal"]
                .as_array()
                .and_then(|j| j.last())
                .map(|l| l["status"].clone());
            if code == 0 || verdict["valid"] != false {
                wrong.push(format!(
                    "{half}, {name}: the replay is valid (exit {code}), the published exit status {status:?}"
                ));
            } else if !verdict["divergences"].to_string().contains("after_end") {
                wrong.push(format!("{half}, {name}: no after_end: {verdict}"));
            } else if !published(&rep).is_empty() {
                wrong.push(format!("{half}, {name}: published {:?}", published(&rep)));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// R-1502 (C7.2): the registration (a file of the orchestrator's) contributes exactly its closed list of fields (unit,
/// pid, start_time) to the `registered` line. An object with a base key of the line (Codex's: `mono_ns` 30 ms earlier),
/// another key, a missing one or one of another type is refused: the driver stops, writes no `registered` line, and
/// names no value. No published line's clock is another than its sealed record's, and a 1 ns edit of that record is
/// refused.
#[test]
fn t10s2b_r6b_fix1_a_registration_never_overrides_the_drivers_line() -> R {
    let plan = json!([{"size": "80x24", "steps": [typed("a"), key("backspace")]}]);
    type Change = fn(&mut Value);
    let rows: [(&str, Change); 8] = [
        ("mono_ns", |r| r["mono_ns"] = json!(mono_ns() - 30 * MS)),
        ("seq", |r| r["seq"] = json!(1)),
        ("kind", |r| r["kind"] = json!("registered")),
        ("of", |r| r["of"] = json!(0)),
        ("another key", |r| r["note"] = json!("x-value-0123")),
        ("no pid", |r| {
            r.as_object_mut().unwrap().remove("pid");
        }),
        ("a pid of text", |r| r["pid"] = json!("12")),
        ("a negative start time", |r| r["start_time"] = json!(-1)),
    ];
    let mut wrong = Vec::new();
    for (name, change) in rows {
        let s = Setup::new(TOKEN)?;
        let mut driver = s.start("echo", Some(&plan), &[])?;
        driver.register(&|tui| {
            let mut r =
                json!({"unit": tui["unit"], "pid": tui["pid"], "start_time": tui["start_time"]});
            change(&mut r);
            r
        })?;
        let code = driver.exit()?;
        let d = s.d();
        let live = parsed(&raw_lines(&d.join("driver.jsonl"))?)?;
        let recs = records(&d)?;
        if let Some(line) = live.iter().find(|l| l["kind"] == "registered") {
            let rec = recs
                .iter()
                .position(|r| r["jk"] == "registered")
                .ok_or("no registered record")?;
            let apart = int(&recs[rec]["ns"]) - line["mono_ns"].as_i64().unwrap_or(0);
            let mut edited = recs.clone();
            edited[rec]["ns"] = json!(int(&recs[rec]["ns"]) + 1);
            write_records(&d, &edited)?;
            let (rc, rep) = replay(&d)?;
            wrong.push(format!(
                "{name}: the registered line holds {line}: its clock {apart} ns before its sealed record's; with that \
                 record 1 ns later the replay is valid: {} (exit {rc}); the driver's exit {code}",
                rep["driver"]["verdict"]["valid"]
            ));
            continue;
        }
        let stop = live
            .iter()
            .find(|l| l["kind"] == "stop")
            .map(|l| l["why"].to_string())
            .unwrap_or_default();
        if code == 0 || !stop.contains("registration") || stop.contains("x-value") {
            wrong.push(format!("{name}: exit {code}, stop {stop}"));
        }
        let (rc, rep) = replay(&d)?;
        if rc != 0 {
            wrong.push(format!(
                "{name}: the replay is not valid: {}",
                rep["driver"]["verdict"]
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// C7.6: the replay of `dir` is output-equivalent to `base` (one replay.json a seed of [`SEEDS`]) but for exactly the
/// fields `may` names (each with its reason): the whole replay.json compared leaf by leaf, the capture's account too.
/// None, or why it is not.
fn not_equivalent(dir: &Path, base: &[Value], may: &[(&str, &str)]) -> R<Option<String>> {
    for (seed, base) in SEEDS.into_iter().zip(base) {
        let (code, rep) = replay_with(dir, Some(seed))?;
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

/// C7.2, C9.4, C12.4: the fields of the sealed records whose edit the replay does not refuse, each with why; nothing it
/// publishes changes with them. No field of the end record is refused by the consumer alone (R-1600).
const EQUIVALENT: &[Equivalent] = &[
    // The record's own stamp is no argument or result of the section: no line or wait reads it; its order is kept.
    ("start", "ns", "its own stamp: no line or wait reads it"),
    (
        "start",
        "first_screen_ns",
        "the first screen's limit: the capture's first screen was seen before either value, and no line holds it",
    ),
    (
        "*",
        "ns",
        "the call's own stamp between its neighbours': a line or a wait it decides is the replay's",
    ),
    (
        "*",
        "pre",
        "the clock before the call, between its thread's record before and its own stamp: in no line",
    ),
    (
        "end",
        "write_out_ns",
        "the write-out's own duration, in no line: bounded by the sealed stamps beside it, and not published",
    ),
];

/// The driver's production cap (tui_env.rs CAP), given explicitly: the option used, its number the default's.
const DEFAULT_CAP: &str = "268435456";

/// An edge run (C9.4, R-1600): complete, with an explicit `--capture-cap` equal to the production cap.
fn edge() -> R<Setup> {
    let s = Setup::new(TOKEN)?;
    let plan = json!([{"size": "80x24", "steps": [typed("a"), key("backspace")]}]);
    let code = s.run("echo", Some(&plan), &["--capture-cap", DEFAULT_CAP])?;
    assert_eq!(code, 0, "the driver's exit: {}", s.stderr());
    Ok(s)
}

/// A run stopped before its release (SIGTERM: exit 143): only lifecycle lines, no section record, no PTY-out byte.
fn unreleased() -> R<Setup> {
    let s = Setup::new(TOKEN)?;
    let mut driver = s.start("echo", Some(&plan()), &[])?;
    assert!(driver.wait_file("ready.json")?, "{}", s.stderr());
    driver.signal(rustix::process::Signal::TERM)?;
    let code = driver.exit()?;
    assert_eq!(code, 143, "the driver's exit: {}", s.stderr());
    Ok(s)
}

/// The driver's captures of the sweep and the schema test: an ordinary run, the edge run, the failure, the run without
/// its release.
fn captures() -> R<Vec<(&'static str, Setup)>> {
    Ok(vec![
        ("complete", complete()?),
        ("edge", edge()?),
        ("failed", failed()?),
        ("unreleased", unreleased()?),
    ])
}

fn capture(name: &'static str, s: &Setup) -> R<Capture> {
    let dir = s.path("sweep of the sealed records");
    copy_dir(&s.d(), &dir)?;
    Ok(Capture {
        name,
        dir,
        calls: "driver-calls.jsonl",
        half: Half::Driver,
    })
}

/// R-1502 (C7.2), R-1600, R-1603, R-1604 (C9.4): the sweep on the sealed side: every edit (by value of every `line`,
/// `start` and `end` record; of the schema: a field deleted, of another type, an unknown one; of each bound) of the
/// driver's call records of four real runs (a complete one, the edge run whose option names the production cap, a
/// failed one, one stopped before its release), only driver-calls.jsonl: the replay refuses it and publishes nothing
/// under every seed, or it is listed in [`EQUIVALENT`] and proved output-equivalent field by field under every seed.
/// The counts go to stdout.
#[test]
fn t10s2b_r6b_fix1_every_field_of_every_sealed_record_is_sealed() -> R {
    let runs = captures()?;
    let mut sealed = Vec::new();
    for (name, s) in &runs {
        // The driver knows the host token alone.
        sealed.push((capture(name, s)?, 1));
    }
    sweep(&sealed, EQUIVALENT, &example()?)
}

/// R-1600, R-1603 (C9.4): the round-2 report's edits of the driver's end record as named rows, each refused with nothing
/// published under every seed: the option's flag true -> false on the edge run (the consumer's only refusal of that
/// run); the write-out's duration -1, an object, deleted, past the exit line's stamp; the overflow deleted; a field
/// added; the streams a number and absent.
#[test]
fn t10s2b_r6b_fix2_the_round_2_end_edits_are_refused() -> R {
    let mut open = Vec::new();
    for (name, s) in [("edge", edge()?), ("unreleased", unreleased()?)] {
        let cap = capture(name, &s)?;
        let recs = records(&cap.dir)?;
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
        let mut rows = vec![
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
        ];
        if name == "edge" {
            assert_eq!(end["cap_option"], json!(true), "the option was used");
            replay(&s.d())?;
            assert!(
                read_driver(&s.d())?
                    .iter()
                    .any(|p| p.contains("cap_option")),
                "the consumer refuses the edge run"
            );
            rows.push(("cap_option true -> false", with("cap_option", json!(false))));
        }
        let rows = rows
            .into_iter()
            .map(|(what, e)| (what.to_owned(), last, e))
            .collect();
        open.extend(named(&cap, rows, &example()?)?);
    }
    assert!(open.is_empty(), "{}", open.join("\n"));
    Ok(())
}

/// The rows of the schema these runs do not reach, or only by the timing of a chunk (`try_recv` of one): the unit test of
/// tui_env.rs drives the live Env there.
const UNREACHED: &[&str] = &[
    "section plan err",
    "section wait_file err",
    "section wait_file signal",
    "section write_file err",
    "section reader_start err",
    "section spawn err",
    "section tui err",
    "section publish err",
    "section recv disconnected",
    "section try_recv chunk",
    "section try_recv disconnected",
    "section recv end",
    "section try_recv end",
    "section write again",
    "section write intr",
    "section write err",
    "section winsize err",
    "reader poll err",
    "reader read eof",
    "reader read again",
    "reader read intr",
    "reader read err",
    "reader send closed",
    "reader send end closed",
    // A detach's calls (S3-A R4): m4measure_tui.rs runs one, and tui_env.rs's unit test drives each row.
    "section arm ok",
    "section arm err",
    "section edge edge",
    "section edge timeout",
    "section edge err",
    "section leave ok",
    "section leave timeout",
    "section leave err",
];

/// C9.1: every record, the end record and every journal line the driver writes on each of its paths (a complete run, the
/// option used, a failure, no release) has exactly the key set and the types of its row of the one schema
/// (examples/m4_measure/schema.rs, printed by `m4_measure schema`); the rows no run here reaches are the listed ones.
#[test]
fn t10s2b_r6b_fix2_the_drivers_records_are_the_schemas() -> R {
    let table = schema(&example()?)?;
    let (mut wrong, mut reached) = (Vec::new(), std::collections::BTreeSet::new());
    for (name, s) in captures()? {
        let journal = parsed(&raw_lines(&s.d().join("driver.jsonl"))?)?;
        let (apart, rows) = shapes(&table, Half::Driver, &records(&s.d())?, &journal);
        wrong.extend(apart.into_iter().map(|why| format!("{name}: {why}")));
        reached.extend(rows);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let missed: Vec<String> = rows(&table, Half::Driver)
        .into_iter()
        .filter(|r| !reached.contains(r) && !UNREACHED.contains(&r.as_str()))
        .collect();
    assert!(missed.is_empty(), "rows no run reaches: {missed:?}");
    assert_eq!(line_kinds(&table, Half::Driver), 26);
    Ok(())
}

/// R-1503 (C7.4): every file the driver writes before its write-out is proved in memory first: its exact bytes and every
/// string in it against the host token. Each row's token is a value the file holds: ready.json's size as it is printed,
/// tui.json's unit (Codex's case) as it is and one JSON escapes, a hold file's time as it is printed, the plan's own
/// bytes. A hit: no such file, no content, token-verdict.json only, a non-zero exit, no value in any message.
#[test]
fn t10s2b_r6b_fix1_a_token_in_a_protocol_file_writes_no_such_file() -> R {
    let held = json!([{"size": "80x24", "steps": [{"key": "char", "text": "a", "hold_ms": 5000}]}]);
    let rows = [
        ("ready.json", "  \"size\": \"80x24\"", "m4t10s2b-test"),
        ("tui.json", "m4t10s2b-test.scope", "m4t10s2b-test"),
        ("tui.json", "m4t10s2b-\"test.scope", "m4t10s2b-\"test"),
        ("hold-80x24-1.json", "  \"hold_ms\": 5000", "m4t10s2b-test"),
        ("driver-plan.json", "\"hold_ms\":5000,\"k", "m4t10s2b-test"),
    ];
    let mut wrong = Vec::new();
    for (i, (file, token, unit)) in rows.into_iter().enumerate() {
        let s = Setup::new(token)?;
        let mut driver = s.start_unit("echo", Some(&held), &[], unit)?;
        driver.serve()?;
        let d = s.d();
        // A driver that wrote the file waits for the orchestrator's next step: the write is the finding.
        if driver.wait_file(file)? {
            wrong.push(format!(
                "row {i}: {file} is on disk and holds the token (a value of the file itself)"
            ));
            driver.signal(rustix::process::Signal::TERM)?;
            driver.exit()?;
            continue;
        }
        let code = driver.exit()?;
        let left = content(&d);
        let verdict = std::fs::read(d.join("token-verdict.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .unwrap_or(Value::Null);
        let named = verdict["hits"]
            .as_array()
            .is_some_and(|h| h.iter().any(|h| h["in"] == file));
        if code == 0 || !left.is_empty() || verdict["valid"] != false || !named {
            wrong.push(format!(
                "row {i}: {file}: exit {code}, content written {left:?}, the verdict {verdict}"
            ));
        }
        for entry in std::fs::read_dir(&d)? {
            let path = entry?.path();
            let bytes = std::fs::read(&path)?;
            if bytes.windows(token.len()).any(|w| w == token.as_bytes()) {
                wrong.push(format!("row {i}: {} holds the token", path.display()));
            }
        }
        if s.stderr().contains(token) {
            wrong.push(format!("row {i}: the driver's stderr holds the token"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// Whether `verdict` names the driver's missing `file` (a diagnostic of the closed schema, C11.1).
fn incomplete(verdict: &Value, file: &str) -> bool {
    let problems = verdict["problems"].as_array();
    problems.is_some_and(|all| {
        all.iter()
            .any(|p| p["reason"] == "driver_incomplete" && p["file"] == file)
    })
}

/// R-1504 (C7.5): one driver artifact missing while another is there: INVALID `driver_incomplete` naming it, never a
/// skipped driver replay; nothing published, the proxy's lines neither. Without any driver artifact the proxy's half is
/// replayed alone.
#[test]
fn t10s2b_r6b_fix1_a_missing_driver_artifact_is_driver_incomplete() -> R {
    let s = complete()?;
    let cap = s.d();
    let mut wrong = Vec::new();
    let mut check = |name: &str, keep: &[&str], missing: &[&str]| -> R {
        let dir = s.path(&format!("without {name}"));
        std::fs::create_dir_all(&dir)?;
        for f in PROXY_FILES.iter().chain(keep) {
            std::fs::copy(cap.join(f), dir.join(f))?;
        }
        let (code, rep) = replay(&dir)?;
        let named = missing
            .iter()
            .all(|m| incomplete(&rep["driver"]["verdict"], m));
        if code == 0 || rep["driver"]["verdict"]["valid"] != false || !named {
            wrong.push(format!(
                "without {name}: exit {code}, the driver's verdict {}",
                rep["driver"]["verdict"]
            ));
        } else if !published(&rep).is_empty() {
            wrong.push(format!("without {name}: published {:?}", published(&rep)));
        }
        Ok(())
    };
    for name in FILES {
        let keep: Vec<&str> = FILES.into_iter().filter(|f| *f != name).collect();
        check(name, &keep, &[name])?;
    }
    check("all but ready.json", &["ready.json"], &FILES)?;
    check("all but tui.json", &["tui.json"], &FILES)?;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let dir = s.path("the proxy alone");
    std::fs::create_dir_all(&dir)?;
    for f in PROXY_FILES {
        std::fs::copy(cap.join(f), dir.join(f))?;
    }
    let (code, rep) = replay(&dir)?;
    assert_eq!((code, &rep["driver"]), (0, &Value::Null), "{rep}");
    Ok(())
}

/// The driver's files, one of each name of the one list (tui_env.rs `PROTOCOL`, C9.3): what it writes, what it waits for,
/// the sibling a write that was killed leaves.
const PROTOCOL: [&str; 21] = [
    "driver-plan.json",
    "ready.json",
    "tui.json",
    "hold-80x24-2.json",
    "hold-180x40-1.json",
    "driver-pty.bin",
    "driver.jsonl",
    "driver-calls.jsonl",
    "driver-invalid.json",
    "token-verdict.json",
    "proxy.stdout",
    "release",
    "tui-registered.json",
    "hold-80x24-2.on",
    "hold-80x24-2.off",
    "driver-plan.tmp",
    "ready.tmp",
    "tui.tmp",
    "hold-80x24-2.tmp",
    "hold-1x1-10.json",
    "hold-200x50-300.tmp",
];

/// R-1602 (C9.3): one file of the driver's alone beside a complete, valid capture of the proxy's makes the directory a
/// driver's run: INVALID `driver_incomplete` naming each missing file, exit 1, nothing of either half published, a hold
/// file included. A file of no name of the list leaves the proxy's half alone, and so do the proxy's own two, which a proxy
/// started without the driver has beside its capture too (m4measure_tui.rs starts it so): its ready file, its stderr.
#[test]
fn t10s2b_r6b_fix2_each_protocol_file_alone_makes_a_driver_run() -> R {
    let s = complete()?;
    let cap = s.d();
    let mut wrong = Vec::new();
    let with = |name: &str| -> R<(i32, Value)> {
        let dir = s.path(&format!("beside {name}"));
        std::fs::create_dir_all(&dir)?;
        for f in PROXY_FILES {
            std::fs::copy(cap.join(f), dir.join(f))?;
        }
        std::fs::write(dir.join(name), "{}")?;
        replay(&dir)
    };
    for name in PROTOCOL {
        let (code, rep) = with(name)?;
        let verdict = &rep["driver"]["verdict"];
        let named = FILES
            .iter()
            .filter(|f| **f != name)
            .all(|f| incomplete(verdict, f));
        if code != 1 || verdict["valid"] != json!(false) || !named || !published(&rep).is_empty() {
            let lines = rep["journal"].as_array().map_or(0, Vec::len);
            wrong.push(format!(
                "{name} alone: exit {code}, the driver's verdict {verdict}, {lines} proxy line(s) published"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    for name in [
        "proxy-ready.json",
        "proxy-ready.tmp",
        "proxy.stderr",
        "notes.txt",
        "hold.json",
        "hold-80x24.json",
        "hold-80x-1.json",
        "hold-80x24-.json",
        "hold-80x24-2.txt",
        "hold-80x24-two.json",
        "other.tmp",
        "replay.tmp",
    ] {
        let (code, rep) = with(name)?;
        assert_eq!((code, &rep["driver"]), (0, &Value::Null), "{name}: {rep}");
    }
    Ok(())
}

/// R-1605 (C9.5): the proxy refuses its ready file (it would hold the host's token): the run is INVALID as a whole with
/// no content: the driver, whose write-out comes after the proxy's end, writes token-verdict.json only (its own, naming
/// the proxy's file, the proxy's verdict kept in it), no journal, call records or PTY capture; it exits non-zero, no value
/// in any message; the replay is INVALID and publishes nothing. The tokens: the end of the host's socket path as the file
/// quotes it (the round-2 report's), and a key of the file.
#[test]
fn t10s2b_r6b_fix2_a_refused_proxy_ready_file_leaves_only_the_verdict() -> R {
    let mut wrong = Vec::new();
    for token in ["/.hoh/host.sock\"", "\"started_mono_ns\""] {
        let s = Setup::new(token)?;
        let code = s.run("echo", Some(&plan()), &[])?;
        let d = s.d();
        let mut left: Vec<String> = std::fs::read_dir(&d)?
            .map(|e| Ok(e?.file_name().to_string_lossy().into_owned()))
            .collect::<std::io::Result<_>>()?;
        left.sort();
        // The plan file was written, proved, before the proxy was started; the proxy's two streams are its messages.
        let allowed = [
            "driver-plan.json",
            "proxy.stderr",
            "proxy.stdout",
            "token-verdict.json",
        ];
        if left != allowed {
            wrong.push(format!("{token:?}: the files left {left:?}"));
        }
        let verdict: Value = std::fs::read(d.join("token-verdict.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or(Value::Null);
        let hit = |v: &Value| {
            v["hits"].as_array().is_some_and(|h| {
                h.iter().any(|h| {
                    h["in"] == "proxy-ready.json" && h["reason"] == "token_in_protocol_file"
                })
            })
        };
        let driver = verdict["producer"] == "driver" && verdict["valid"] == json!(false);
        if !driver || !hit(&verdict) || !hit(&verdict["proxy"]) {
            wrong.push(format!("{token:?}: the verdict {verdict}"));
        }
        if code == 0 {
            wrong.push(format!("{token:?}: exit 0"));
        }
        let (rc, rep) = replay(&d)?;
        if rc != 1
            || rep["verdict"]["valid"] != json!(false)
            || rep["driver"]["verdict"]["valid"] != json!(false)
            || !published(&rep).is_empty()
        {
            wrong.push(format!("{token:?}: the replay's exit {rc}: {rep}"));
        }
        let texts = [s.stderr(), std::fs::read_to_string(d.join("proxy.stderr"))?];
        if texts.iter().any(|t| t.contains(token)) {
            wrong.push(format!("{token:?}: a message holds the token"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// R-1505 (C7.5): the call records (with their end record) or the exit line not written after the status was decided: the
/// process exits non-zero, and the failure is recorded in D (`<producer>-invalid.json`), so the replay refuses: no
/// valid replay.json is left, the proxy's own (written before its call records) included, and nothing is published. The
/// failures: a directory at the call records' name (the driver's, the proxy's); the journal made read-only between the
/// call records and the exit line (the call records' name is a FIFO the test reads last).
#[test]
fn t10s2b_r6b_fix1_a_failed_seal_or_exit_line_exits_non_zero() -> R {
    let plan = json!([{"size": "80x24", "steps": [typed("a"), key("backspace")]}]);
    let mut wrong = Vec::new();
    for (name, half) in [
        ("the driver's call records", "driver"),
        ("the driver's exit line", "driver"),
        ("the proxy's call records", "proxy"),
    ] {
        let s = Setup::new(TOKEN)?;
        let d = s.d();
        let calls = d.join(format!("{half}-calls.jsonl"));
        let fifo = name == "the driver's exit line";
        if fifo {
            let made = Command::new("mkfifo").arg(&calls).status()?;
            assert!(made.success());
        } else {
            std::fs::create_dir(&calls)?;
        }
        let mut driver = s.start("echo", Some(&plan), &[])?;
        driver.serve()?;
        let mut sealed = String::new();
        if fifo {
            let journal = d.join("driver.jsonl");
            assert!(driver.wait_file("driver.jsonl")?, "{}", s.stderr());
            // The write of the call records waits for this test's reader: the journal is whole by then.
            let end = mono_ns() + 10_000 * MS;
            while !std::fs::read_to_string(&journal)?.contains("\"proxy_exit\"") {
                assert!(mono_ns() < end, "no whole journal within 10 s");
                std::thread::sleep(Duration::from_millis(2));
            }
            std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o444))?;
            sealed = std::fs::read_to_string(&calls)?;
            assert!(sealed.contains("\"k\":\"end\""), "no end record");
        }
        let code = driver.exit()?;
        if fifo {
            // The records this test read, as the file they were written for: the replay's input.
            std::fs::remove_file(&calls)?;
            std::fs::write(&calls, &sealed)?;
        }
        let failed = if half == "driver" {
            code
        } else {
            let live = parsed(&raw_lines(&d.join("driver.jsonl"))?)?;
            i32::try_from(int(&live[index_of(&live, "proxy_exit")]["exit"]))?
        };
        let path = d.join(format!("{half}-invalid.json"));
        let recorded = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .unwrap_or(Value::Null);
        if failed == 0 || recorded["valid"] != false || recorded["status"] != json!(failed) {
            wrong.push(format!(
                "{name}: the {half} exits {failed}, recorded {recorded}; {}",
                s.stderr()
            ));
        }
        let report = d.join("replay.json");
        let left = |when: &str| -> R<Option<String>> {
            let Ok(bytes) = std::fs::read(&report) else {
                return Ok(None);
            };
            let rep: Value = serde_json::from_slice(&bytes)?;
            let part = if half == "driver" {
                &rep["driver"]
            } else {
                &rep
            };
            let lines = part["journal"].as_array().map_or(0, Vec::len);
            Ok((part["verdict"]["valid"] == true || lines > 0).then(|| {
                format!(
                    "{name}: {when}: replay.json holds the {half}'s half valid with {lines} line(s)"
                )
            }))
        };
        wrong.extend(left("after the run")?);
        let replayed = Command::new(example()?)
            .args(["replay", "--dir", &d.to_string_lossy()])
            .stdin(Stdio::null())
            .output()?;
        if replayed.status.success() || !report.exists() {
            wrong.push(format!(
                "{name}: the replay over it exits {:?}, replay.json written {}",
                replayed.status.code(),
                report.exists()
            ));
        }
        wrong.extend(left("after the replay")?);
        assert_no_token(&d)?;
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// R-1507 (C7.5): an INVALID replay's replay.json holds the verdict, its reasons and the diagnostics only: one edited
/// line of either journal, and no other line of either half is published, no exit line in a capture's account, no
/// metamorphic fact; the consumer reads no line of either half and says why.
#[test]
fn t10s2b_r6b_fix1_an_invalid_replay_publishes_nothing() -> R {
    let s = complete()?;
    let mut wrong = Vec::new();
    for half in ["driver", "proxy"] {
        let dir = s.path(half);
        copy_dir(&s.d(), &dir)?;
        let log = dir.join(format!("{half}.jsonl"));
        let mut raw = raw_lines(&log)?;
        let mut begin: Value = serde_json::from_slice(&raw[0])?;
        begin["pid"] = json!(int(&begin["pid"]) + 1);
        raw[0] = begin.to_string().into_bytes();
        write_raw(&log, &raw)?;
        let (code, rep) = replay(&dir)?;
        assert_eq!(code, 1, "{half}");
        if !published(&rep).is_empty() {
            wrong.push(format!("{half} edited: published {:?}", published(&rep)));
        }
        let read = python(
            "print(json.dumps([[len(j), p] for j, p in (tui_path.read_proxy(d), tui_path.read_driver(d))]))",
            &dir,
        )?;
        for (i, name) in ["proxy", "driver"].iter().enumerate() {
            if read[i][0] != 0 || read[i][1] == json!([]) {
                wrong.push(format!(
                    "{half} edited: the consumer reads {} line(s) of the {name}'s, problems {}",
                    read[i][0], read[i][1]
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

// ---- fix 3 (round 3, Amendment 7 C11-C13) --------------------------------------------------------------------------

/// The names in `dir`, sorted.
fn names(dir: &Path) -> R<Vec<String>> {
    let mut out: Vec<String> = std::fs::read_dir(dir)?
        .map(|e| Ok(e?.file_name().to_string_lossy().into_owned()))
        .collect::<std::io::Result<_>>()?;
    out.sort();
    Ok(out)
}

/// `m4_measure replay --dir D` as a user runs it, whatever replay.json is there: (its exit code, the replay.json left).
fn replay_over(dir: &Path) -> R<(i32, Option<Value>)> {
    let out = Command::new(example()?)
        .args(["replay", "--dir", &dir.to_string_lossy()])
        .stdin(Stdio::null())
        .output()?;
    let rep = std::fs::read(dir.join("replay.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    Ok((out.status.code().unwrap_or(-1), rep))
}

/// What the consumer takes: (the proxy's lines, its problems, the driver's lines, its problems, the problems of the
/// whole run's model).
type Consumed = (usize, Vec<String>, usize, Vec<String>, Vec<String>);

/// What the consumer (`tui_path`) takes from `dir`, the report there bound as it stands.
fn consumer(dir: &Path) -> R<Consumed> {
    Ok(serde_json::from_value(python(
        "p, d2, (m, said) = tui_path.read_proxy(d), tui_path.read_driver(d), bound(d)\n\
         print(json.dumps([len(p[0]), p[1], len(d2[0]), d2[1], [*m.invalid, *said]]))",
        dir,
    )?)?)
}

/// R-1700 (C11): the round-3 report's edits: an undeclared field of a sealed record that holds the journal (its lines as
/// objects, one as text), in the driver's end record, in its token account, in another record: the replay is INVALID and
/// its replay.json holds the DIAGNOSTICS schema only, under every seed: no journal line, no string of a sealed record.
#[test]
fn t10s2b_r6b_fix3_r1700_an_undeclared_field_never_reaches_the_output() -> R {
    let s = complete()?;
    let cap = capture("complete", &s)?;
    let table = schema(&example()?)?;
    let recs = records(&cap.dir)?;
    let journal = parsed(&raw_lines(&cap.dir.join("driver.jsonl"))?)?;
    let text = std::fs::read_to_string(cap.dir.join("driver.jsonl"))?;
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
            if code == 0 || rep["driver"]["verdict"]["valid"] != json!(false) || !held.is_empty() {
                let kept = rep["driver"]["capture"]["journal"]
                    .as_array()
                    .map_or(0, Vec::len);
                wrong.push(format!(
                    "{name}, seed {seed}: exit {code}, {kept} line(s) in capture.journal, {held:?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// The driver's options on its real command that are usage errors (C13.1): a bare single-value option, a repeated one,
/// both, a duration or a count that is no integer from 0, an option it does not have.
const USAGE: [&[&str]; 14] = [
    &["--bound-ms", "-1"],
    &["--bound-ms", "1.5"],
    &["--bound-ms", "9223372036854775807"],
    &["--bound-ms"],
    &["--settle-ms", "120"],
    &["--first-screen-s", "-1"],
    &["--first-screen-s", "x"],
    &["--inputs", "-1"],
    &["--capture-cap"],
    &["--capture-cap", "50000000", "--capture-cap"],
    &["--capture-cap", "50000000", "--capture-cap", "50000000"],
    &["--capture-cap", "--bound-ms", "200"],
    &["--capture-cap", "-1"],
    &["--no-such-option", "1"],
];

/// R-1701, R-1703 (C11.3, C13.1): the driver's real command with each of [`USAGE`]'s options (the first is R-1701's; `--settle-ms 120`
/// is the second one of the command): a usage error: exit 2, its directory left empty: no journal, no run.
#[test]
fn t10s2b_r6b_fix3_r1701_r1703_a_usage_error_measures_nothing() -> R {
    let plan = json!([{"size": "80x24", "steps": [typed("a")]}]);
    let mut wrong = Vec::new();
    for extra in USAGE {
        let s = Setup::new(TOKEN)?;
        let code = s.run("echo", Some(&plan), extra)?;
        let left = names(&s.d())?;
        if code != 2 || !left.is_empty() {
            let journal = std::fs::read_to_string(s.d().join("driver.jsonl")).unwrap_or_default();
            let begin: Value = journal
                .lines()
                .next()
                .and_then(|l| serde_json::from_str(l).ok())
                .unwrap_or(Value::Null);
            wrong.push(format!(
                "{extra:?}: exit {code}, {} file(s), {} line(s) in driver.jsonl, the begin line's cap {} and \
                 cap_option {}",
                left.len(),
                journal.lines().count(),
                begin["capture_cap"],
                begin["cap_option"]
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// A file of the sealed sources changed after the replay: (its name, how).
type Change = (&'static str, fn(&Path) -> R);

/// The bytes of `path` with its last JSON line's `field` one more.
fn one_more(path: &Path, field: &str) -> R {
    let text = std::fs::read_to_string(path)?;
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let last = lines.last_mut().ok_or("an empty file")?;
    let mut v: Value = serde_json::from_str(last)?;
    v[field] = json!(int(&v[field]) + 1);
    *last = v.to_string();
    std::fs::write(path, lines.join("\n") + "\n")?;
    Ok(())
}

/// The last byte of `path` changed.
fn last_byte(path: &Path) -> R {
    let mut bytes = std::fs::read(path)?;
    let last = bytes.last_mut().ok_or("an empty file")?;
    *last ^= 1;
    std::fs::write(path, bytes)?;
    Ok(())
}

/// R-1650, R-1702 (C12.2): a valid replay.json names each sealed file it was made from with its digest, and every consumer
/// refuses the directory once one of them is another, is gone, or is there without being named. Each sealed file of both
/// halves changed, then removed, after a valid replay of the whole run; and the driver's files put beside the proxy's
/// capture after a replay of that alone.
#[test]
fn t10s2b_r6b_fix3_r1650_a_report_binds_to_the_sealed_files_of_the_directory() -> R {
    let s = complete()?;
    let changes: [Change; 8] = [
        ("driver-calls.jsonl", |p| one_more(p, "write_out_ns")),
        ("driver-pty.bin", last_byte),
        ("driver-plan.json", last_byte),
        ("driver.jsonl", |p| one_more(p, "mono_ns")),
        ("proxy-calls.jsonl", |p| one_more(p, "write_out_ns")),
        ("proxy-c2h.bin", |p| {
            Ok(std::fs::write(p, b"GET / HTTP/1.1\r\n")?)
        }),
        ("proxy-h2c.bin", |p| {
            Ok(std::fs::write(p, b"HTTP/1.1 200 OK\r\n")?)
        }),
        ("proxy.jsonl", |p| one_more(p, "mono_ns")),
    ];
    let mut wrong = Vec::new();
    let mut judge = |name: String, dir: &Path, both: bool| -> R {
        let (proxy, of_proxy, driver, of_driver, run) = consumer(dir)?;
        let bound = |problems: &[String]| problems.iter().any(|p| p.contains("sources"));
        let refused = proxy == 0 && bound(&of_proxy) && (!both || driver == 0 && bound(&of_driver));
        if !refused || !bound(&run) {
            wrong.push(format!(
                "{name}: the consumer takes {proxy} proxy line(s) ({of_proxy:?}) and {driver} driver line(s) \
                 ({of_driver:?}); the run's model: {run:?}"
            ));
        }
        Ok(())
    };
    let dir = s.path("bound");
    copy_dir(&s.d(), &dir)?;
    let (code, _) = replay(&dir)?;
    let (proxy, of_proxy, driver, of_driver, _) = consumer(&dir)?;
    assert_eq!(
        (code, of_proxy, of_driver),
        (0, vec![], vec![]),
        "the control"
    );
    assert!(proxy > 0 && driver > 0, "the control: {proxy} {driver}");
    let report = std::fs::read(dir.join("replay.json"))?;
    for (name, change) in changes {
        copy_dir(&s.d(), &dir)?;
        change(&dir.join(name))?;
        judge(format!("{name} changed"), &dir, true)?;
        std::fs::remove_file(dir.join(name))?;
        judge(format!("{name} removed"), &dir, true)?;
        assert_eq!(
            std::fs::read(dir.join("replay.json"))?,
            report,
            "the same report"
        );
    }
    // A report of the proxy's capture alone, the driver's files there since.
    let dir = s.path("unlisted");
    std::fs::create_dir_all(&dir)?;
    for f in PROXY_FILES {
        std::fs::copy(s.d().join(f), dir.join(f))?;
    }
    assert_eq!(replay(&dir)?.0, 0, "the proxy's capture alone");
    for f in FILES {
        std::fs::copy(s.d().join(f), dir.join(f))?;
    }
    judge("the driver's files not listed".to_owned(), &dir, false)?;
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// The refusal artifacts (C12.3): a directory that holds one is refused by every consumer.
const REFUSALS: [&str; 3] = [
    "token-verdict.json",
    "driver-invalid.json",
    "proxy-invalid.json",
];

/// R-1750 (C12.3), the reverse direction: the driver refuses (ready.json, tui.json or a hold file would hold the token) or
/// cannot seal its call records (driver-invalid.json) while its proxy ended well; or it is killed and its proxy writes
/// out alone. The directory then holds no replay.json, and the consumer refuses it. And a run whose replay is valid, one
/// refusal marker put beside it: refused by the consumers and by the replay.
#[test]
fn t10s2b_r6b_fix3_r1750_a_run_that_is_not_whole_leaves_no_report() -> R {
    let held = json!([{"size": "80x24", "steps": [{"key": "char", "text": "a", "hold_ms": 5000}]}]);
    let short = json!([{"size": "80x24", "steps": [typed("a"), key("backspace")]}]);
    let mut wrong = Vec::new();
    let mut check = |name: &str, s: &Setup, marker: Option<&str>| -> R {
        let d = s.d();
        if d.join("replay.json").exists() {
            wrong.push(format!("{name}: the run left a replay.json"));
        }
        let (proxy, problems, driver, _, run) = consumer(&d)?;
        if proxy + driver > 0 || problems.is_empty() || run.is_empty() {
            wrong.push(format!(
                "{name}: read_proxy takes {proxy} line(s), its problems {problems:?}"
            ));
        }
        if let Some(marker) = marker {
            if !d.join(marker).exists() {
                wrong.push(format!("{name}: no {marker}"));
            }
            if !problems.iter().any(|p| p.contains(marker)) {
                wrong.push(format!(
                    "{name}: read_proxy does not name {marker}: {problems:?}"
                ));
            }
        }
        Ok(())
    };
    for (file, token) in [
        ("ready.json", "  \"size\": \"80x24\""),
        ("tui.json", "m4t10s2b-test.scope"),
        ("hold-80x24-1.json", "  \"hold_ms\": 5000"),
    ] {
        let s = Setup::new(token)?;
        let code = s.run("echo", Some(&held), &[])?;
        assert_ne!(code, 0, "{file}");
        check(file, &s, Some("token-verdict.json"))?;
    }
    let s = Setup::new(TOKEN)?;
    std::fs::create_dir(s.d().join("driver-calls.jsonl"))?;
    let code = s.run("echo", Some(&short), &[])?;
    assert_ne!(code, 0, "driver-calls.jsonl is a directory");
    check("driver-invalid.json", &s, Some("driver-invalid.json"))?;
    // SIGKILL: the driver cannot remove anything; its proxy ends with it and writes out.
    let s = Setup::new(TOKEN)?;
    let mut driver = s.start("echo", Some(&short), &[])?;
    assert!(driver.wait_file("ready.json")?, "{}", s.stderr());
    driver.signal(rustix::process::Signal::KILL)?;
    assert_eq!(driver.exit()?, 137);
    let end = mono_ns() + 20_000 * MS;
    let whole = |s: &Setup| {
        std::fs::read_to_string(s.d().join("proxy.jsonl")).is_ok_and(|t| t.contains("\"exit\""))
    };
    while !whole(&s) {
        assert!(mono_ns() < end, "the proxy wrote no exit line within 20 s");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(300));
    check("the driver killed", &s, None)?;
    // A valid replay beside each marker.
    let s = complete()?;
    for marker in REFUSALS {
        let dir = s.path(&format!("beside {marker}"));
        copy_dir(&s.d(), &dir)?;
        assert_eq!(replay(&dir)?.0, 0, "the control");
        std::fs::write(dir.join(marker), "{}")?;
        let (proxy, of_proxy, driver, of_driver, run) = consumer(&dir)?;
        let named = |p: &[String]| p.iter().any(|p| p.contains(marker));
        if proxy + driver > 0 || ![&of_proxy, &of_driver, &run].iter().all(|p| named(p)) {
            wrong.push(format!(
                "{marker} beside a valid report: {proxy} proxy line(s) {of_proxy:?}, {driver} driver line(s) \
                 {of_driver:?}, the run {run:?}"
            ));
        }
        let (code, rep) = replay(&dir)?;
        let halves = [&rep["verdict"]["valid"], &rep["driver"]["verdict"]["valid"]];
        if code != 1 || halves != [&json!(false), &json!(false)] {
            wrong.push(format!(
                "{marker}: the replay over it exits {code}, {halves:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// The call records' text with the record at `at` beginning with `first` (a key it holds again later), in `dir`.
fn repeat_key(dir: &Path, calls: &str, at: usize, first: &str) -> R {
    let path = dir.join(calls);
    let text = std::fs::read_to_string(&path)?;
    let lines: Vec<String> = text
        .lines()
        .enumerate()
        .map(|(i, l)| {
            if i == at {
                format!("{{{first},{}", &l[1..])
            } else {
                l.to_owned()
            }
        })
        .collect();
    std::fs::write(path, lines.join("\n") + "\n")?;
    Ok(())
}

/// R-1702 (C12.1), R-1705 (C13.3), R-1709 (C13.2) for the driver: in a directory that holds a valid report first: each
/// edit of its call records ends the replay with exit 1 (never a panic) and an INVALID report that names
/// `sealed_record`: a write's and a read's count 2^64 - 1; a poll of one descriptor with two ready, with an event the
/// reader did not ask; a repeated key in a call record, in the end record, in a journal line and its record alike.
#[test]
fn t10s2b_r6b_fix3_r1702_r1705_r1709_the_drivers_bounds_are_sealed_records() -> R {
    let s = complete()?;
    let cap = capture("complete", &s)?;
    let recs = records(&cap.dir)?;
    let seen = |k: &str, r: &Value| {
        recs.iter()
            .position(|x| x["k"] == k && (r.is_null() || x["r"] == *r))
            .ok_or(format!("no {k} record"))
    };
    let ready = json!(1);
    let (write, read, poll) = (
        seen("write", &json!("n"))?,
        seen("read", &json!("n"))?,
        seen("poll", &ready)?,
    );
    let number = |at: usize, field: &'static str, to: u64| {
        let mut edited = recs.clone();
        edited[at][field] = json!(to);
        move |dir: &Path| write_records(dir, &edited)
    };
    let events = recs[poll]["rv"].as_u64().ok_or("rv")?;
    let last = recs.len() - 1;
    let begin = recs
        .iter()
        .position(|r| r["jk"] == "begin")
        .ok_or("begin")?;
    type Make<'a> = Box<dyn Fn(&Path) -> R + 'a>;
    let rows: Vec<(&str, Make<'_>)> = vec![
        ("write.n 2^64 - 1", Box::new(number(write, "n", u64::MAX))),
        ("read.n 2^64 - 1", Box::new(number(read, "n", u64::MAX))),
        ("poll.r 2 of 1", Box::new(number(poll, "r", 2))),
        (
            "poll.rv with POLLOUT",
            Box::new(number(poll, "rv", events | 4)),
        ),
        (
            "a call record's k twice",
            Box::new(|d| repeat_key(d, "driver-calls.jsonl", read, "\"k\":\"write\"")),
        ),
        (
            "the end record's cap_option twice",
            Box::new(move |d| repeat_key(d, "driver-calls.jsonl", last, "\"cap_option\":true")),
        ),
        (
            "the begin line's pid twice",
            Box::new(|d| {
                let mut edited = recs.clone();
                let text = recs[begin]["t"].as_str().ok_or("t")?;
                let twice = format!("{{\"pid\":1,{}", &text[1..]);
                edited[begin]["t"] = json!(twice);
                write_records(d, &edited)?;
                let log = d.join("driver.jsonl");
                let mut raw = raw_lines(&log)?;
                raw[0] = twice.into_bytes();
                write_raw(&log, &raw)
            }),
        ),
    ];
    let mut wrong = Vec::new();
    for (name, make) in rows {
        let dir = s.path("over a report");
        let _ = std::fs::remove_dir_all(&dir);
        copy_dir(&s.d(), &dir)?;
        assert_eq!(replay(&dir)?.0, 0, "the control");
        make(&dir)?;
        let (code, rep) = replay_over(&dir)?;
        let rep = rep.unwrap_or(Value::Null);
        let verdict = &rep["driver"]["verdict"];
        let named = verdict.to_string().contains("sealed_record");
        if code != 1 || verdict["valid"] != json!(false) || !named {
            let (proxy, _, driver, problems, _) = consumer(&dir)?;
            wrong.push(format!(
                "{name}: the replay ends with exit {code}, the report there: valid {}, sealed_record {named}; the \
                 consumer takes {proxy} proxy and {driver} driver line(s), {problems:?}",
                verdict["valid"]
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// R-1704 (C12.4): the capture's account of a valid report holds no class V field of the end record: what the replay
/// only holds within bounds is not published.
#[test]
fn t10s2b_r6b_fix3_r1704_a_validated_field_is_not_published() -> R {
    let s = complete()?;
    let (code, rep) = replay(&s.d())?;
    assert_eq!(code, 0, "{}", rep["driver"]["verdict"]);
    let table = schema(&example()?)?;
    let mut held = v_fields(&table, Half::Driver, &rep["driver"]["capture"]);
    held.extend(v_fields(&table, Half::Proxy, &rep["capture"]));
    assert_eq!(held, Vec::<String>::new(), "published class V fields");
    assert_eq!(rep["driver"]["capture"]["cap_option"], json!(false));
    Ok(())
}

/// R-1708 (C13.6): the class of a journal line is the table's for the run it is in: a line of class D is a lifecycle line
/// (its record of the main thread carries its bytes), one of class R the section's; `stop` and `hangup` are D in a run
/// without a release, as the table says.
#[test]
fn t10s2b_r6b_fix3_r1708_the_lines_classes_are_the_tables_in_every_run() -> R {
    let table = schema(&example()?)?;
    let mut wrong = Vec::new();
    for (name, s) in captures()? {
        let apart = classes(&table, Half::Driver, &records(&s.d())?);
        wrong.extend(apart.into_iter().map(|why| format!("{name}: {why}")));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// R-1751 (C13.7): the sibling a killed write of an extension-less file of the list leaves (`release.tmp`) makes the
/// directory a driver's run as every other sibling does.
#[test]
fn t10s2b_r6b_fix3_r1751_the_releases_sibling_makes_a_driver_run() -> R {
    let s = complete()?;
    let dir = s.path("beside release.tmp");
    std::fs::create_dir_all(&dir)?;
    for f in PROXY_FILES {
        std::fs::copy(s.d().join(f), dir.join(f))?;
    }
    std::fs::write(dir.join("release.tmp"), "{}")?;
    let (code, rep) = replay(&dir)?;
    let lines = rep["journal"].as_array().map_or(0, Vec::len);
    assert_eq!(
        (code, &rep["driver"]["verdict"]["valid"], lines),
        (1, &json!(false), 0),
        "release.tmp alone beside a complete proxy capture"
    );
    Ok(())
}

// ---- r6 phase C: the binding in the measure phase (A1.7) and the perturbation arm (B7) -----------------------------

/// A1.7, C12 on a real run: the built m4_measure replays the run and its report is bound with that build's sha256, the
/// report's own and each sealed file's; what stood as replay.json before the replay is no source; the sealed copies
/// replay to the same bytes again (the post-hoc rebuild's check). The run's model is the bound report's alone: the bound
/// report, a sealed copy, the record or the measured build changed afterwards, each makes it OBSERVATION_INVALID.
#[test]
fn t10s2b_r6c_the_measured_builds_replay_is_bound_and_read() -> R {
    let s = complete()?;
    let got = python(
        r##"
import shutil, subprocess
with tempfile.TemporaryDirectory(prefix='m4t10s2b-ev-') as root:
    ev, said, name = evidence(root, exe), [], 'tui-service-1'
    at = ev / 'm4' / name
    (d / 'replay.json').write_text('{"verdict": "another build\'s"}')
    record = tui_bind.bind_run(ev, d, name, Deadline.after(300), said.append)
    m = tui_path.read_run(ev, name)
    unnamed = [k for k in ('executable_sha256', 'replay_sha256', 'captures') if not record.get(k)]
    if unnamed:
        print(json.dumps({'unnamed': unnamed, 'said': said}))
        sys.exit()
    out = {'bound': [record['valid'], said, list(m.invalid)], 'samples': len(tui_path.input_samples(m)['samples']),
           'executable': record['executable_sha256'] == sha256_file(Path(exe)) == m.source.executable_sha256,
           'report': record['replay_sha256'] == sha256_file(at / 'replay.json') == m.source.replay_sha256,
           'captures': sorted(c['name'] for c in record['captures']
                              if c['sha256'] == sha256_file(d / c['name']) == sha256_file(at / c['name']))}
    again = Path(root) / 'again'
    again.mkdir()
    for c in record['captures']:
        shutil.copyfile(at / c['name'], again / c['name'])
    subprocess.run([exe, 'replay', '--dir', str(again)], check=True, stdout=subprocess.DEVNULL)
    out['again'] = (again / 'replay.json').read_bytes() == (at / 'replay.json').read_bytes()
    def read():
        return list(tui_path.read_run(ev, name).invalid)
    def edited(file, old, new):
        kept = file.read_bytes()
        assert kept.count(old) > 0, (file.name, old)
        file.write_bytes(kept.replace(old, new, 1))
        got = read()
        file.write_bytes(kept)
        return got
    other = Path(root) / 'other'
    shutil.copyfile(exe, other)
    with other.open('ab') as f:
        f.write(b'another build')
    out['edited'] = {
        'the bound report': edited(at / 'replay.json', b'"mono_ns":', b'"mono_ns":1'),
        'a sealed copy': edited(at / 'driver-pty.bin', b'\x1b', b'\x1c'),
        'the record': edited(at / 'record.json', record['replay_sha256'].encode(), b'0' * 64),
        'the measured build': edited(ev / 'm4/builds.json', record['executable_sha256'].encode(),
                                     sha256_file(other).encode())}
    out['after'] = read()
print(json.dumps(out))
"##,
        &s.d(),
    )?;
    assert_eq!(
        got.get("unnamed"),
        None,
        "the record does not name them: {got}"
    );
    assert_eq!(got["bound"], json!([true, [], []]), "{got}");
    // Each input of the plan and the second size's resize, every one seen and confirmed.
    assert_eq!(got["samples"], json!(9), "{got}");
    for link in ["executable", "report", "again"] {
        assert_eq!(got[link], json!(true), "{link}: {got}");
    }
    let mut sealed: Vec<&str> = FILES.iter().chain(&PROXY_FILES).copied().collect();
    sealed.sort_unstable();
    assert_eq!(got["captures"], json!(sealed), "{got}");
    for (name, why) in got["edited"].as_object().ok_or("no edits")? {
        assert!(
            why[0]
                .as_str()
                .is_some_and(|w| w.starts_with("replay.json: ")),
            "{name} changed after the binding: read as {why}"
        );
    }
    assert_eq!(got["after"], json!([]), "the files put back");
    Ok(())
}

/// The files of a run that hold its calls or bytes, and what a replay or a refusal writes.
const RECORDED: [&str; 9] = [
    "driver-calls.jsonl",
    "driver-pty.bin",
    "proxy-calls.jsonl",
    "proxy-c2h.bin",
    "proxy-h2c.bin",
    "replay.json",
    "token-verdict.json",
    "driver-invalid.json",
    "proxy-invalid.json",
];

/// B7: `--no-capture`, the perturbation A/B's off arm, is an option of the command: the run ends as the other arm's (exit
/// 0), with the same files but the recorded calls and bytes; `capture` is in both producers' begin lines and ready files
/// in both arms. The live journals have the same kinds of line. Its replay is INVALID and publishes nothing, its binding is INVALID, and
/// every converter refuses it.
#[test]
fn t10s2b_r6c_no_capture_keeps_the_live_journals_alone_and_is_no_observation() -> R {
    let (on, off) = (complete()?, complete_with(&["--no-capture"])?);
    let mut kinds = Vec::new();
    for (arm, s) in [("on", &on), ("off", &off)] {
        let d = s.d();
        let mut mine = std::collections::BTreeSet::new();
        for log in ["driver.jsonl", "proxy.jsonl"] {
            let lines = parsed(&raw_lines(&d.join(log))?)?;
            assert_eq!(lines[0]["capture"], json!(arm), "{log}: {}", lines[0]);
            mine.extend(lines.iter().map(|l| format!("{log} {}", l["kind"])));
        }
        kinds.push(mine);
        for ready in ["ready.json", "proxy-ready.json"] {
            let ready: Value = serde_json::from_slice(&std::fs::read(d.join(ready))?)?;
            assert_eq!(ready["capture"], json!(arm), "{ready}");
        }
    }
    assert_eq!(kinds[0], kinds[1], "the arms' journals");
    let kept: Vec<String> = names(&on.d())?
        .into_iter()
        .filter(|n| !RECORDED.contains(&n.as_str()))
        .collect();
    assert_eq!(names(&off.d())?, kept, "the off arm's files");
    let (code, rep) = replay(&off.d())?;
    assert_eq!(
        (code, published(&rep)),
        (1, Vec::new()),
        "the off arm's replay"
    );
    for half in [&rep, &rep["driver"]] {
        assert_eq!(half["verdict"]["valid"], json!(false), "{half}");
    }
    let got = python(
        r##"
m, said = bound(d, exe)
out = {name: getattr(tui_path, name)(m) for name in ('attach_window', 'cache_facts', 'command_facts', 'detach_sample',
                                                     'input_samples')}
verdicts = [tui_path.cache_verdict(m), tui_path.input_verdict(m), tui_path.detach_verdict((m,))]
print(json.dumps({'said': said, 'model': list(m.invalid), 'invalid': {k: v.get('invalid') for k, v in out.items()},
                  'reasons': [v['reason'] for v in verdicts]}))
"##,
        &off.d(),
    )?;
    assert!(got["said"].to_string().contains("replay_exit"), "{got}");
    for (name, why) in got["invalid"].as_object().ok_or("no converters")? {
        assert!(
            why.as_array().is_some_and(|w| !w.is_empty()),
            "{name}: {got}"
        );
    }
    assert_eq!(
        got["reasons"],
        json!(vec!["OBSERVATION_INVALID"; 3]),
        "{got}"
    );
    Ok(())
}

/// B7: the arm is a fact of the begin line, not of the files that are there: a capture whose sealed begin line says
/// `off` (its record and the live journal edited alike, so nothing else differs) is refused by the replay itself.
#[test]
fn t10s2b_r6c_a_capture_of_the_off_arm_is_refused_by_the_replay() -> R {
    let s = complete()?;
    for half in ["driver", "proxy"] {
        let dir = s.path(&format!("off {half}"));
        copy_dir(&s.d(), &dir)?;
        assert_eq!(replay(&dir)?.0, 0, "the control");
        for (file, on, off) in [
            ("jsonl", r#""capture":"on""#, r#""capture":"off""#),
            (
                "calls.jsonl",
                r#"\"capture\":\"on\""#,
                r#"\"capture\":\"off\""#,
            ),
        ] {
            let sep = if file == "jsonl" { '.' } else { '-' };
            let path = dir.join(format!("{half}{sep}{file}"));
            let text = std::fs::read_to_string(&path)?;
            assert_eq!(text.matches(on).count(), 1, "{}", path.display());
            std::fs::write(&path, text.replace(on, off))?;
        }
        let (code, rep) = replay(&dir)?;
        assert_eq!((code, published(&rep)), (1, Vec::new()), "{half}");
        let part = if half == "driver" {
            &rep["driver"]
        } else {
            &rep
        };
        let why = part["verdict"].to_string();
        assert!(why.contains("capture"), "{half}: {why}");
    }
    Ok(())
}

/// B7 with C1's proof: the off arm's journal is proved before its first byte as the other arm's files are: the host token
/// in a registration, which the `registered` line carries, leaves token-verdict.json alone; it says that no capture was
/// recorded.
#[test]
fn t10s2b_r6c_no_capture_proves_its_journal_before_it_is_written() -> R {
    let s = Setup::new(TOKEN)?;
    let plan = json!([{"size": "80x24", "steps": [typed("a"), key("backspace")]}]);
    let mut driver = s.start("echo", Some(&plan), &["--no-capture"])?;
    driver.serve_as(|_| json!(TOKEN))?;
    let code = driver.exit()?;
    let d = s.d();
    assert_eq!((code, content(&d)), (1, Vec::new()), "{}", s.stderr());
    let text = std::fs::read_to_string(d.join("token-verdict.json"))?;
    assert!(!text.contains(TOKEN), "the verdict holds the token");
    let v: Value = serde_json::from_str(&text)?;
    assert_eq!(v["capture"]["recorded"], json!(false), "{v}");
    assert!(
        v["reasons"]
            .as_array()
            .is_some_and(|r| r.contains(&json!("token_elsewhere"))),
        "{v}"
    );
    Ok(())
}

//! M4-T10 S2-B component tests of the release TUI driver and the counting proxy (plan §4 P1 and P3; docs/adr/ADR-042.md
//! decision 1, the TUI row). Component evidence with the debug `hoh` and a small project, never gate evidence.
//!
//! The integration check (`cargo test --workspace --test '*'`) does not build the `m4_measure` example, and the
//! persistence scan refuses a `#[path]` module or an `include!`, so these tests build the plain example once with the
//! cargo that runs them (`cargo build --workspace --locked --offline --example m4_measure`: the workspace's feature
//! set, so only the example itself compiles) and run it in its roles, `m4_measure tui` and `m4_measure proxy`.
//!
//! - Driver tests: an embedded orchestration (python, the measurement's own `private.Private` manager, the
//!   `tui_path` readbacks and registrations) starts a private user manager and its slice, a small project's host and
//!   Run with the debug `hoh`, then the driver in its literal scope through `Private.launcher` (taskset 0-3). The
//!   driver starts `hoh attach <run>` in `hoh-m4-tui-<exec>-1.scope` with the PTY slave as its controlling terminal.
//!   A plan step with `hold_ms` asks the orchestration to suspend the slave's output (TCOOFF) before the input and
//!   resume it (TCOON) `hold_ms` later, the resume instant recorded on the same CLOCK_MONOTONIC: an input's effect
//!   cannot reach the outer screen before it. No test submits (the Run's pending question would take Enter as an
//!   answer): characters, Ctrl+J, Backspace and the resize only.
//! - Proxy tests: the proxy in front of a scripted Unix-socket upstream at `<dir>/.hoh/host.sock`.
//! - Lifetime: a SIGTERM to the driver and a failed required predicate each end with the TUI, its scope, the proxy and
//!   the driver gone, the socket names restored, the ledger's every duty ended and no process left in the slice.
//!
//! Like `m4_client_identity_read_before_release` they need a user manager to create the private manager's scope (CI
//! runs one).

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use serde_json::{Value, json};
use std::io::{Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const MS: i64 = 1_000_000;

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

// ---- the driver, end to end ----------------------------------------------------------------------------------------

/// One component run at a time: each starts a private manager, a host and a TUI.
static SERIAL: Mutex<()> = Mutex::new(());

/// The orchestration (argv: mode root exe hoh repo plan extra action). It prints one JSON line: the readbacks, the
/// holds it served, the proofs after the driver's exit and after the teardown. The driver's records stay in
/// `<root>/d`.
const COMPONENT: &str = r##"
import json, os, secrets, signal, subprocess, sys, termios, time
from pathlib import Path
mode, root, exe, hoh, repo = sys.argv[1:6]
plan, extra, action = json.loads(sys.argv[6]), json.loads(sys.argv[7]), sys.argv[8]
sys.path.insert(0, os.path.join(repo, 'scripts/product/m4measure'))
import lifecycle, owned, private, tui_path
from private import SetupError
from proc import alive_as, start_time
root = Path(root)
def mono():
    return time.clock_gettime_ns(time.CLOCK_MONOTONIC)
def own_processes(where):
    found = []
    for pid in filter(str.isdigit, os.listdir('/proc')):
        try:
            if os.readlink(f'/proc/{pid}/cwd').startswith(str(where)):
                found.append({'pid': int(pid), 'exe': os.readlink(f'/proc/{pid}/exe')})
        except OSError:
            pass
    return found
def unit_state(p, unit):
    return p.show(unit, 'LoadState,ActiveState,SubState')
def scope_after(p, unit, bound_s=2.0):
    # systemd stops an emptied scope asynchronously (fix 2b, Q3): the scope's state read until it leaves
    # active/deactivating, at most bound_s on CLOCK_MONOTONIC; the caller asserts on the last state read, the wait kept.
    began = time.monotonic()
    while True:
        state = unit_state(p, unit)
        waited = time.monotonic() - began
        if state.get('ActiveState') not in ('active', 'deactivating') or waited >= bound_s:
            return state, round(waited * 1000)
        time.sleep(0.02)
out = {'mode': mode, 'holds': []}
registered = []
project, home = root / 'p', root / 'home'
for x in (project, home / 'agents', home / 'run'):
    x.mkdir(parents=True)
os.chmod(home / 'run', 0o700)
for a in ('codex', 'claude', 'pi'):
    f = home / 'agents' / a
    f.write_text("#!/bin/sh\necho 'stand-in agent 0.0.0 (hoh PTY tests)'\n")
    f.chmod(0o755)
henv = {'HOME': str(home), 'XDG_RUNTIME_DIR': str(home / 'run'), 'PATH': f'{home}/agents:/usr/bin:/bin',
        'LANG': 'C.UTF-8'}
host, p, ledger = None, None, None
try:
    r = subprocess.run([hoh, '-p', 'm4 tui component', '--detach', '--output', 'json'], cwd=project, env=henv,
                       stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=120)
    assert r.returncode == 0, ('hoh -p', r.returncode, r.stderr[-2000:])
    run = json.loads(r.stdout)['run_id']
    hpid = int(json.loads((project / '.hoh/host.json').read_text())['pid'])
    host = (hpid, start_time(hpid))
    sock = project / '.hoh/host.sock'
    host_sock = (sock.stat().st_dev, sock.stat().st_ino)
    p = private.Private(root, 't2b' + secrets.token_hex(3), register=registered.append)
    p.start()
    p.start_slice()
    d = root / 'd'
    d.mkdir()
    (d / 'plan.json').write_text(json.dumps(plan))
    unit = private.tui_unit(p.exec_id, 1)
    argv = tui_path.driver_argv(exe=exe, d=d, project=project, run=run, hoh=hoh, unit=unit, slice_name=p.slice,
                                no_expansion=bool(p.no_expansion()),
                                extra=('--plan', d / 'plan.json', *extra))
    ledger = owned.Owned('t10s2b-' + mode)
    tui_path.scope_duty(p, ledger, unit)
    rec = p.launcher('tui', argv, project, d, owner=ledger)
    exit_file = Path(rec['exit_file'])
    ready = tui_path.ready_readback(p, rec, d, until=exit_file.exists)
    driver = ready['ready']['driver']
    out.update(ready=ready['ready'], driver_readback=ready['driver'], proxy_readback=ready['proxy'],
               tui_unit=unit, slice=p.records['slice'])
    (d / 'release').write_text(json.dumps({'released_mono_ns': mono()}))
    def stop_driver(why, sig=signal.SIGTERM):
        name = 'sigkill' if sig == signal.SIGKILL else 'sigterm'
        if not alive_as(int(driver['pid']), str(driver['start_time'])):
            out[name] = {'why': why, 'skipped': 'the driver read back has ended'}
            return
        os.kill(int(driver['pid']), sig)
        out[name] = {'why': why, 'mono_ns': mono()}
    try:
        tui = tui_path.tui_readback(p, d, hoh, until=exit_file.exists)
        out['tui_readback'] = tui
    except SetupError as exc:
        out['readback_error'] = exc.record()
        tui = None
        stop_driver('readback')
    pts = ready['ready']['pty']['path']
    served = set()
    end = time.monotonic() + 120
    while not exit_file.exists() and time.monotonic() < end:
        for f in sorted(d.glob('hold-*.json')):
            k = f.name[len('hold-'):-len('.json')]
            if k in served:
                continue
            served.add(k)
            info = json.loads(f.read_text())
            fd = os.open(pts, os.O_RDWR | os.O_NOCTTY)
            try:
                termios.tcflow(fd, termios.TCOOFF)
                on = mono()
                (d / f'hold-{k}.on').write_text('{}')
                if action in ('sigterm', 'sigkill'):
                    time.sleep(0.3)
                    stop_driver('test', signal.SIGKILL if action == 'sigkill' else signal.SIGTERM)
                    while not exit_file.exists() and time.monotonic() < end:
                        time.sleep(0.02)
                else:
                    time.sleep(info['hold_ms'] / 1000)
                released = mono()
                try:
                    termios.tcflow(fd, termios.TCOON)
                except termios.error as exc:
                    # After the driver's hangup the slave answers EIO: the hold ended with the terminal.
                    if action not in ('sigterm', 'sigkill'):
                        raise
                    out['tcoon_after_hangup'] = str(exc)
            finally:
                os.close(fd)
            (d / f'hold-{k}.off').write_text(json.dumps({'released_mono_ns': released}))
            out['holds'].append({'k': k, 'id': info['id'], 'on_mono_ns': on, 'released_mono_ns': released})
        time.sleep(0.02)
    out['driver_exit'] = exit_file.read_text().strip() if exit_file.exists() else None
    proxy = ready['proxy']
    if action == 'sigkill':
        # No teardown of the driver's own: the proxy ends by PR_SET_PDEATHSIG, the TUI by the master's close.
        end = time.monotonic() + 15
        while time.monotonic() < end and (alive_as(proxy['pid'], proxy['start_time']) or (
                tui is not None and alive_as(int(tui['tui']['pid']), str(tui['tui']['start_time'])))):
            time.sleep(0.02)
    scope, scope_wait_ms = scope_after(p, unit + '.scope')
    after = {'driver_alive': alive_as(int(driver['pid']), str(driver['start_time'])),
             'proxy_alive': alive_as(proxy['pid'], proxy['start_time']),
             'tui_scope': scope, 'tui_scope_wait_ms': scope_wait_ms,
             'host_sock_restored': (sock.stat().st_dev, sock.stat().st_ino) == host_sock,
             'side_sock_exists': (project / '.hoh/m4px.sock').exists()}
    if tui is not None:
        after['tui_alive'] = alive_as(int(tui['tui']['pid']), str(tui['tui']['start_time']))
    out['after_driver'] = after
finally:
    if ledger is not None:
        out['ledger'] = ledger.close()
    if p is not None:
        cg = p.records.get('slice', {}).get('ControlGroup')
        out['slice_procs'] = private.subtree_pids(cg) if cg and lifecycle.cgroup_id(cg) else []
        out['closed'] = p.close()
    if host is not None and alive_as(*host):
        os.kill(host[0], signal.SIGTERM)
        end = time.monotonic() + 10
        while alive_as(*host) and time.monotonic() < end:
            time.sleep(0.02)
        if alive_as(*host):
            os.kill(host[0], signal.SIGKILL)
    out['host_alive'] = host is not None and alive_as(*host)
    out['left'] = own_processes(root)
    print(json.dumps(out, default=str))
"##;

struct Run {
    out: Value,
    dir: PathBuf,
    _root: tempfile::TempDir,
}

impl Run {
    fn result(&self) -> R<Value> {
        Ok(serde_json::from_slice(&std::fs::read(
            self.dir.join("result.json"),
        )?)?)
    }
    fn samples(&self, size: &str) -> Vec<Value> {
        lines(&self.dir.join(format!("samples/tui_input-{size}.jsonl")))
    }
    fn frames(&self, size: &str) -> Vec<Value> {
        lines(&self.dir.join(format!("samples/tui_screen-{size}.jsonl")))
    }
    fn hold(&self, id: &str) -> Value {
        self.out["holds"]
            .as_array()
            .and_then(|h| h.iter().find(|h| h["id"] == id))
            .cloned()
            .unwrap_or_else(|| panic!("no hold served for {id}: {}", self.out["holds"]))
    }
}

fn lines(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{}: {e}", path.display())))
        .collect()
}

fn component(mode: &str, plan: &Value, extra: &[&str], action: &str) -> R<Run> {
    let _one = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::Builder::new().prefix("m4t10s2b-").tempdir()?;
    let output = Command::new("python3")
        .args(["-c", COMPONENT, mode])
        .arg(root.path())
        .arg(example()?)
        .arg(env!("CARGO_BIN_EXE_hoh"))
        .arg(repository())
        .arg(plan.to_string())
        .arg(serde_json::to_string(extra)?)
        .arg(action)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env_remove("HOH_M4_LOCKS")
        .env_remove("HOH_M4_GUARDIAN")
        .env_remove("HOH_M4_EXEC_ID")
        .env_remove("HOH_M4_OUT")
        .env_remove("HOH_EVIDENCE_DIR")
        .stdin(Stdio::null())
        .output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    println!("{stdout}");
    let out: Value = stdout
        .lines()
        .rev()
        .find_map(|l| serde_json::from_str(l).ok())
        .ok_or_else(|| {
            format!(
                "{mode}: no record (exit {:?})\n{}",
                output.status.code(),
                String::from_utf8_lossy(&output.stderr)
            )
        })?;
    assert!(
        output.status.success(),
        "{mode}: the orchestration failed: {}\n{}",
        out,
        String::from_utf8_lossy(&output.stderr)
    );
    let dir = root.path().join("d");
    Ok(Run {
        out,
        dir,
        _root: root,
    })
}

fn step(key: &str, text: Option<&str>) -> Value {
    let mut s = json!({"key": key});
    if let Some(text) = text {
        s["text"] = json!(text);
    }
    s
}

fn int(value: &Value) -> i64 {
    value
        .as_i64()
        .unwrap_or_else(|| panic!("not an integer: {value}"))
}

/// Every process the run started has ended and every unit is gone: the TUI, its scope (read until it left
/// active/deactivating, at most 2 s: systemd stops an emptied scope asynchronously), the proxy, the driver; the
/// socket names are restored, the ledger proved each duty ended, nothing is left in the slice or the run's root.
fn assert_all_ended(run: &Run) {
    let out = &run.out;
    let after = &out["after_driver"];
    assert_eq!(after["driver_alive"], false, "{after}");
    assert_eq!(after["proxy_alive"], false, "{after}");
    assert_ne!(after["tui_alive"], true, "{after}");
    let scope = &after["tui_scope"];
    assert!(
        scope["LoadState"] == "not-found"
            || scope["ActiveState"] == "inactive"
            || scope["ActiveState"] == "failed",
        "the TUI's scope outlived the driver: {scope}"
    );
    assert_eq!(after["host_sock_restored"], true, "{after}");
    assert_eq!(after["side_sock_exists"], false, "{after}");
    let rows = out["ledger"]
        .as_array()
        .unwrap_or_else(|| panic!("no ledger rows: {out}"));
    assert!(!rows.is_empty(), "{out}");
    for row in rows {
        assert_eq!(row["ended"], true, "a duty not proven ended: {row}");
    }
    assert_eq!(out["slice_procs"], json!([]), "{out}");
    assert_eq!(out["closed"]["ok"], true, "{}", out["closed"]);
    assert_eq!(out["host_alive"], false);
    assert_eq!(out["left"], json!([]), "a process of the run is left");
}

/// The teardown the driver recorded: the TUI hung up and reaped, the proxy stopped by its SIGTERM (exit 0) after
/// exchanging the socket names back.
fn assert_driver_teardown(run: &Run, result: &Value) {
    let teardown = &result["teardown"];
    assert_eq!(teardown["master_closed"], true, "{teardown}");
    assert!(teardown["tui"]["pid"].is_u64(), "{teardown}");
    assert_eq!(teardown["tui"]["killed"], false, "{teardown}");
    assert_eq!(teardown["proxy"]["exit"], 0, "{teardown}");
    let proxy = lines(&run.dir.join("proxy.jsonl"));
    let last = proxy.last().unwrap_or_else(|| panic!("an empty proxy log"));
    assert_eq!(last["type"], "final", "{last}");
    assert_eq!(last["swap"]["restored"], true, "{last}");
    assert!(
        int(&last["mono_ns"]) <= int(&teardown["proxy"]["ended_mono_ns"]),
        "the proxy's final line after its reaped end"
    );
}

/// tui_judge.start_identity on the driver's recorded input samples (R-114): the timer is the driver, the renderer the
/// TUI, no load agent; the clocks the driver's and the proxy's (the lock poller's, S3-A's, stands in as the driver's).
fn start_identity(run: &Run, result: &Value, size: &str) -> R<Value> {
    let script = r#"
import json, sys
sys.path.insert(0, sys.argv[1] + '/scripts/product/m4measure')
import tui_judge
samples = [json.loads(l) for l in open(sys.argv[2]) if l.strip()]
readers, clocks = json.loads(sys.argv[3]), json.loads(sys.argv[4])
print(json.dumps(tui_judge.start_identity('input', samples, readers, clocks)))
"#;
    let clocks = &result["clocks"];
    let out = Command::new("python3")
        .args(["-c", script])
        .arg(repository())
        .arg(run.dir.join(format!("samples/tui_input-{size}.jsonl")))
        .arg(json!({"timer": result["driver"], "renderer": result["tui"], "agent": null}).to_string())
        .arg(json!({"driver": clocks["driver"], "proxy": clocks["proxy"], "lock_poller": clocks["driver"]}).to_string())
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

/// DR1: an input's visible time is the stamp taken after the parse of the first chunk, read after the write, after
/// which the outer screen shows the expected draft with the cursor after it (DC-T10S2B-OBS O1, O2): never the write's
/// return, a sleep or the chunk's read time. Output held back for 800 ms makes the effect reach the PTY master only
/// after its TCOON instant.
#[test]
fn t10s2_driver_input_sample_is_closed_loop_on_the_outer_clock() -> R {
    let plan = json!([{"size": "80x24", "steps": [{"key": "char", "text": "q", "hold_ms": 800}]}]);
    let run = component("dr1", &plan, &[], "none")?;
    let result = run.result()?;
    assert_eq!(result["ended_by"], "done", "{result}");
    let samples = run.samples("80x24");
    assert_eq!(samples.len(), 1, "{samples:?}");
    let s = &samples[0];
    let hold = run.hold("80x24/1");
    assert_eq!(s["id"], "80x24/1");
    assert_eq!(s["kind"], "input");
    assert_eq!(s["clock"], "outer_pty");
    assert_eq!(s["expected"], "> q");
    assert!(
        int(&s["start_mono_ns"]) >= int(&hold["on_mono_ns"]),
        "{s} {hold}"
    );
    assert!(
        int(&s["visible_mono_ns"]) >= int(&hold["released_mono_ns"]),
        "visible before the output could reach the outer terminal: {s} {hold}"
    );
    // O1: the qualifying chunk was read after the resume and parsed before the visible stamp.
    assert!(
        int(&s["read_mono_ns"]) >= int(&hold["released_mono_ns"])
            && int(&s["visible_mono_ns"]) >= int(&s["read_mono_ns"]),
        "{s} {hold}"
    );
    assert_eq!(
        int(&s["latency_ns"]),
        int(&s["visible_mono_ns"]) - int(&s["start_mono_ns"])
    );
    assert!(int(&s["latency_ns"]) >= 700 * MS, "{s}");
    // The timer is the driver (pid, integer start time), never the renderer.
    let driver = &run.out["ready"]["driver"];
    assert_eq!(s["timer"], *driver);
    assert!(driver["start_time"].is_u64());
    assert_ne!(s["timer"]["pid"], run.out["tui_readback"]["tui"]["pid"]);
    // The screen record has the frame of this input parsed at the visible instant, read at the sample's read time
    // (O1: the record's read and parse stamps are separate; the round-1 record had one `mono_ns`, the read time).
    let frames = run.frames("80x24");
    assert!(
        frames
            .iter()
            .any(|f| f["parsed_mono_ns"] == s["visible_mono_ns"]
                && f["read_mono_ns"] == s["read_mono_ns"]
                && f["input"] == "80x24/1"
                && f["cursor"] == json!([22, 3])),
        "no frame at the visible instant: {frames:?}"
    );
    // R-114: the recorded sample names its start reader, the timer: start_identity accepts it.
    assert_eq!(s["start_reader"], *driver);
    let verdict = start_identity(&run, &result, "80x24")?;
    assert_eq!(verdict["status"], "PASS", "{verdict}");
    assert_eq!(result["sent"]["80x24"], json!(["80x24/1"]));
    assert_eq!(result["seen"]["80x24"], json!(["80x24/1"]));
    for name in ["driver", "proxy"] {
        let c = &result["clocks"][name];
        assert!(
            c["boot_id"].is_string() && c["time_ns"].is_string(),
            "{name}: {c}"
        );
    }
    assert_all_ended(&run);
    Ok(())
}

/// DR2: a resize sample starts just before the TIOCSWINSZ and ends at the first completed frame of the new size read
/// from the master (DC-T10S2B-OBS O3: the top bar's and the status line's fixed text, the editor row, the cursor after
/// the prompt, in one parsed state), never at the ioctl's return or at a chunk that only starts the frame.
#[test]
fn t10s2_driver_resize_sample_ends_at_the_first_frame_of_the_new_size() -> R {
    let plan = json!([{"size": "80x24", "steps": []},
                      {"size": "180x40", "resize_hold_ms": 800, "steps": [step("char", Some("r"))]}]);
    let run = component("dr2", &plan, &[], "none")?;
    let result = run.result()?;
    assert_eq!(result["ended_by"], "done", "{result}");
    let samples = run.samples("180x40");
    let resize = samples
        .iter()
        .find(|s| s["id"] == "180x40/1")
        .unwrap_or_else(|| panic!("no resize sample: {result}"));
    assert_eq!(resize["input"], "resize");
    let hold = run.hold("180x40/1");
    assert!(
        int(&resize["visible_mono_ns"]) >= int(&hold["released_mono_ns"]),
        "the resize sample ended before the new size's frame could be read: {resize} {hold}"
    );
    // O3: the sample is the first state of the new size whose cursor is back on the new editor row after the
    // resume, parsed at its visible instant; no earlier state after the resume had it.
    let frames = run.frames("180x40");
    let first = frames
        .iter()
        .find(|f| {
            int(&f["read_mono_ns"]) >= int(&hold["released_mono_ns"])
                && f["cursor"] == json!([38, 2])
        })
        .unwrap_or_else(|| panic!("no completed 180x40 frame after the resume: {frames:?}"));
    assert_eq!(
        first["parsed_mono_ns"], resize["visible_mono_ns"],
        "{resize} {frames:?}"
    );
    assert_eq!(first["read_mono_ns"], resize["read_mono_ns"]);
    // The key after the resize is drawn at the new size's editor row.
    assert!(
        samples
            .iter()
            .any(|s| s["id"] == "180x40/2" && s["expected"] == "> r"),
        "{samples:?}"
    );
    assert_eq!(result["final_editor"], "> r");
    assert_all_ended(&run);
    Ok(())
}

/// DR3: an input whose effect does not show within its bound is sent, not seen, and never sent again: the next input
/// starts from the draft the screen shows.
#[test]
fn t10s2_driver_an_input_whose_effect_never_shows_is_sent_not_seen() -> R {
    let plan = json!([{"size": "80x24", "steps": [{"key": "char", "text": "a", "hold_ms": 2500}, step("char", Some("b"))]}]);
    let run = component("dr3", &plan, &["--bound-ms", "1000"], "none")?;
    let result = run.result()?;
    assert_eq!(result["ended_by"], "done", "{result}");
    assert_eq!(result["sent"]["80x24"], json!(["80x24/1", "80x24/2"]));
    assert_eq!(result["seen"]["80x24"], json!(["80x24/2"]));
    let unseen = result["unseen"].as_array().expect("unseen");
    assert_eq!(unseen.len(), 1, "{result}");
    assert_eq!(unseen[0]["id"], "80x24/1");
    let samples = run.samples("80x24");
    assert!(
        samples.iter().all(|s| s["id"] != "80x24/1"),
        "an unseen input has no sample"
    );
    assert!(
        samples
            .iter()
            .any(|s| s["id"] == "80x24/2" && s["expected"] == "> ab"),
        "{samples:?}"
    );
    assert_eq!(result["final_editor"], "> ab", "the key was typed once");
    assert_all_ended(&run);
    Ok(())
}

/// DR4: the editor row must EQUAL the expected draft: a key the TUI took twice shows `> abb`, which contains the
/// expected `> ab` but is a mismatch, so the input is never counted seen. DC-T10S2B-OBS O2 changed the outcome: the
/// chain check after the input (whether its first chunk showed `> ab` or not) finds `> abb`, the size's run is
/// OBSERVATION_INVALID and the driver stops (round 1: `done` with the input unseen).
#[test]
fn t10s2_driver_a_doubled_key_is_seen_as_a_mismatch_not_a_pass() -> R {
    let plan = json!([{"size": "80x24", "steps": [step("char", Some("a")),
                                                  {"key": "char", "text": "b", "double": true}]}]);
    let run = component("dr4", &plan, &["--bound-ms", "1500"], "none")?;
    let result = run.result()?;
    assert_eq!(run.out["driver_exit"], "1", "{}", run.out);
    assert!(
        result["ended_by"]
            .as_str()
            .is_some_and(|e| e.starts_with("observation_invalid")),
        "{result}"
    );
    assert_eq!(result["seen"]["80x24"], json!(["80x24/1"]));
    let invalid = &result["observation"];
    assert_eq!(invalid["status"], "OBSERVATION_INVALID", "{result}");
    assert_eq!(invalid["after"], "80x24/2");
    assert_eq!(invalid["expected"], "> ab");
    assert_eq!(invalid["shown"]["editor"], "> abb");
    assert_eq!(result["final_editor"], "> abb");
    assert_all_ended(&run);
    Ok(())
}

/// DR5: the TUI runs in its own literal scope `hoh-m4-tui-<exec>-1.scope` in the slice, never in the driver's scope,
/// as a session leader whose controlling terminal and stdio are the PTY slave, its affinity within 0-3.
#[test]
fn t10s2_tui_runs_in_its_own_scope_with_the_pty_as_its_ctty() -> R {
    let plan = json!([{"size": "80x24", "steps": [step("char", Some("a")), step("char", Some("b")), step("backspace", None)]}]);
    let run = component("dr5", &plan, &[], "none")?;
    let out = &run.out;
    assert!(
        out.get("readback_error").is_none(),
        "{}",
        out["readback_error"]
    );
    let read = &out["tui_readback"];
    let unit = out["tui_unit"].as_str().expect("unit");
    assert!(
        unit.starts_with("hoh-m4-tui-t2b") && unit.ends_with("-1"),
        "{unit}"
    );
    let scope = read["scope"]["ControlGroup"]
        .as_str()
        .expect("scope cgroup");
    let process = &read["process"];
    assert_eq!(read["scope"]["Id"], format!("{unit}.scope"));
    assert!(scope.ends_with(&format!("/{unit}.scope")), "{scope}");
    assert_eq!(process["cgroup"], scope);
    let slice = out["slice"]["ControlGroup"].as_str().expect("slice");
    assert!(scope.starts_with(&format!("{slice}/")), "{scope} {slice}");
    let driver = out["driver_readback"]["driver"]["cgroup"]
        .as_str()
        .expect("driver cgroup");
    assert_ne!(
        process["cgroup"], driver,
        "the TUI stayed in the driver's scope"
    );
    assert!(driver.ends_with("-tui-run.scope"), "{driver}");
    let pid = int(&read["tui"]["pid"]);
    assert_eq!(int(&process["session"]), pid);
    assert_eq!(int(&process["pgrp"]), pid);
    assert_eq!(process["tpgid"], process["pgrp"]);
    let rdev = read["tui"]["pty"]["rdev"].as_u64().expect("rdev");
    let tty = process["tty_nr"].as_u64().expect("tty_nr");
    // stat(5)'s tty_nr: minor in bits 31-20 and 7-0, major in bits 15-8; glibc's dev_t: minor in 7-0 and 19-12+.
    let (major, minor) = ((tty >> 8) & 0xfff, (tty & 0xff) | ((tty >> 12) & 0xfff00));
    let (rmajor, rminor) = (
        ((rdev >> 8) & 0xfff) | ((rdev >> 32) & !0xfff),
        (rdev & 0xff) | ((rdev >> 12) & !0xff),
    );
    assert_eq!(
        (major, minor),
        (rmajor, rminor),
        "the TUI's controlling terminal is not the slave"
    );
    let path = read["tui"]["pty"]["path"].clone();
    assert_eq!(process["fds"], json!([path, path, path]));
    assert_eq!(read["checks"]["cpus"], true, "{process}");
    assert_eq!(process["Cpus_allowed_list"], "0-3");
    assert_eq!(read["tui"]["master_foreground"], read["tui"]["pid"]);
    let result = run.result()?;
    assert_eq!(result["ended_by"], "done", "{result}");
    assert_eq!(
        result["seen"]["80x24"],
        json!(["80x24/1", "80x24/2", "80x24/3"])
    );
    assert_eq!(result["final_editor"], "> a");
    assert_driver_teardown(&run, &result);
    assert_all_ended(&run);
    Ok(())
}

/// Lifetime: a SIGTERM to the driver while an input is held ends the run the same way: the TUI hung up, the proxy
/// stopped, result.json written, exit 143; then nothing is left.
#[test]
fn t10s2_driver_sigterm_leaves_no_scope_and_no_process() -> R {
    let plan = json!([{"size": "80x24", "steps": [{"key": "char", "text": "a", "hold_ms": 5000}]}]);
    let run = component("sigterm", &plan, &[], "sigterm")?;
    assert_eq!(run.out["driver_exit"], "143", "{}", run.out);
    // The slave was hung up by the driver before it exited: the test's TCOON after the exit answers EIO.
    assert!(run.out["tcoon_after_hangup"].is_string(), "{}", run.out);
    let result = run.result()?;
    assert_eq!(result["ended_by"], "signal", "{result}");
    // R-108: the input written before the signal is sent (and interrupted), not lost.
    assert_eq!(result["sent"]["80x24"], json!(["80x24/1"]), "{result}");
    assert_eq!(result["interrupted"][0]["id"], "80x24/1", "{result}");
    assert_driver_teardown(&run, &result);
    assert_all_ended(&run);
    Ok(())
}

/// Lifetime: a required input that is not seen fails the driver (exit 1) after the same teardown. Its output is held
/// past the bound (DC-T10S2B-OBS O2: a doubled key, round 1's way to miss it, may now end as OBSERVATION_INVALID).
#[test]
fn t10s2_driver_a_failed_predicate_leaves_no_scope_and_no_process() -> R {
    let plan = json!([{"size": "80x24", "steps": [{"key": "char", "text": "a", "hold_ms": 2500, "require": true}]}]);
    let run = component("predicate", &plan, &["--bound-ms", "1000"], "none")?;
    assert_eq!(run.out["driver_exit"], "1", "{}", run.out);
    let result = run.result()?;
    assert!(
        result["ended_by"]
            .as_str()
            .is_some_and(|e| e.starts_with("predicate")),
        "{result}"
    );
    assert_driver_teardown(&run, &result);
    assert_all_ended(&run);
    Ok(())
}

/// Lifetime on the driver's own deadline: the TUI draws no first screen within `--first-screen-s 0`, so the driver
/// hangs it up, reaps it, stops its proxy, writes `result.json` and exits 1, before the TUI was ever published or
/// registered (the orchestration's TUI readback ends unread with the driver).
#[test]
fn t10s2_driver_a_first_screen_timeout_leaves_no_scope_and_no_process() -> R {
    let plan = json!([{"size": "80x24", "steps": [{"key": "char", "text": "a"}]}]);
    let run = component("timeout", &plan, &["--first-screen-s", "0"], "none")?;
    assert_eq!(run.out["driver_exit"], "1", "{}", run.out);
    assert_eq!(
        run.out["readback_error"]["reason"], "DRIVER_IDENTITY_UNREAD",
        "{}",
        run.out
    );
    let result = run.result()?;
    assert_eq!(
        result["ended_by"], "error: the TUI drew no first screen",
        "{result}"
    );
    assert_eq!(result["tui"], Value::Null, "{result}");
    assert_eq!(result["sent"], json!({}), "{result}");
    assert_driver_teardown(&run, &result);
    assert_all_ended(&run);
    Ok(())
}

/// O2 (R-101) on the real TUI: a Ctrl+J the TUI took twice adds an empty line the editor row cannot show; the
/// rejoining Backspace (the next input) shows `>` instead of `> ka`, the chain check after it retracts the Ctrl+J's
/// sample and the size's run is OBSERVATION_INVALID: at the next input, not at a later Backspace.
#[test]
fn t10s2b_driver_a_doubled_ctrl_j_is_retracted_at_the_next_input() -> R {
    let plan = json!([{"size": "80x24", "steps": [step("char", Some("k")), step("char", Some("a")),
                                                  {"key": "ctrl_j", "double": true}, step("backspace", None)]}]);
    let run = component("ctrlj", &plan, &["--bound-ms", "1000"], "none")?;
    let result = run.result()?;
    assert_eq!(run.out["driver_exit"], "1", "{}", run.out);
    assert!(
        result["ended_by"]
            .as_str()
            .is_some_and(|e| e.starts_with("observation_invalid")),
        "{result}"
    );
    assert_eq!(
        result["sent"]["80x24"],
        json!(["80x24/1", "80x24/2", "80x24/3", "80x24/4"])
    );
    assert_eq!(
        result["seen"]["80x24"],
        json!(["80x24/1", "80x24/2"]),
        "{result}"
    );
    let retracted = result["retracted"].as_array().expect("retracted");
    assert_eq!(retracted.len(), 1, "{result}");
    assert_eq!(retracted[0]["id"], "80x24/3");
    assert_eq!(retracted[0]["failed"]["after"], "80x24/4");
    assert_eq!(retracted[0]["failed"]["expected"], "> ka");
    assert_eq!(retracted[0]["failed"]["shown"]["editor"], ">");
    assert_eq!(result["observation"]["status"], "OBSERVATION_INVALID");
    assert!(
        run.samples("80x24").iter().all(|s| s["id"] != "80x24/3"),
        "a retracted sample is in the samples file"
    );
    assert_driver_teardown(&run, &result);
    assert_all_ended(&run);
    Ok(())
}

/// R-200: the driver keeps no slave descriptor after the TUI's spawn, so a TUI that ends before its first screen
/// reaches the master as EIO at once: the driver ends then, not at its first-screen deadline (20 s here).
#[test]
fn t10s2b_driver_a_tui_that_ends_early_ends_the_driver_at_once() -> R {
    let plan = json!([{"size": "80x24", "steps": [step("char", Some("a"))]}]);
    let run = component(
        "early",
        &plan,
        &["--first-screen-s", "20", "--hoh", "/bin/false"],
        "none",
    )?;
    assert_eq!(run.out["driver_exit"], "1", "{}", run.out);
    let result = run.result()?;
    assert_eq!(
        result["ended_by"], "error: the TUI ended before its first screen",
        "{result}"
    );
    let waited =
        int(&result["teardown"]["hangup_mono_ns"]) - int(&result["attach"]["start_mono_ns"]);
    assert!(
        waited < 10_000 * MS,
        "the driver waited {waited} ns: {result}"
    );
    assert_eq!(result["teardown"]["tui"]["exit"], 1, "{result}");
    assert_eq!(result["sent"], json!({}), "{result}");
    assert_driver_teardown(&run, &result);
    assert_all_ended(&run);
    Ok(())
}

/// R-202: SIGKILL to the driver: no teardown of its own runs; the kernel closes the master (the TUI hangs up) and
/// PR_SET_PDEATHSIG stops the proxy, which exchanges the socket names back, writes its final line and ends; then
/// nothing is left.
#[test]
fn t10s2b_driver_sigkill_leaves_the_host_socket_restored_and_no_process() -> R {
    let plan = json!([{"size": "80x24", "steps": [{"key": "char", "text": "a", "hold_ms": 5000}]}]);
    let run = component("sigkill", &plan, &[], "sigkill")?;
    assert_eq!(run.out["driver_exit"], "137", "{}", run.out);
    assert!(run.out["sigkill"]["mono_ns"].is_i64(), "{}", run.out);
    assert!(run.out["tcoon_after_hangup"].is_string(), "{}", run.out);
    assert!(
        !run.dir.join("result.json").exists(),
        "a SIGKILLed driver wrote its result"
    );
    let proxy = lines(&run.dir.join("proxy.jsonl"));
    let last = proxy.last().unwrap_or_else(|| panic!("an empty proxy log"));
    assert_eq!(last["type"], "final", "{last}");
    assert_eq!(last["swap"]["restored"], true, "{last}");
    assert!(
        int(&last["mono_ns"]) > int(&run.out["sigkill"]["mono_ns"]),
        "{last}"
    );
    assert_all_ended(&run);
    Ok(())
}

// ---- the counting proxy --------------------------------------------------------------------------------------------

/// What the scripted upstream did, on the shared CLOCK_MONOTONIC.
#[derive(Default)]
struct Upstream {
    /// Every byte each connection received, in order.
    received: Vec<Vec<u8>>,
    /// Every byte each connection sent.
    sent: Vec<Vec<u8>>,
    /// Before the last write of /slow's body (a lower bound of its forwarding, R-115).
    body_sent_before: Option<i64>,
}

struct Fake {
    dir: tempfile::TempDir,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<Upstream>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// A chunked body of `n` bytes in uneven chunks, as wire bytes.
fn chunked(n: usize) -> (Vec<u8>, Vec<u8>) {
    let body: Vec<u8> = (0..n)
        .map(|i| u8::try_from((i * 7 + i / 255) % 251).unwrap_or(0))
        .collect();
    let mut wire = Vec::new();
    let mut at = 0;
    let mut size = 1;
    while at < body.len() {
        let end = (at + size).min(body.len());
        wire.extend_from_slice(format!("{:x}\r\n", end - at).as_bytes());
        wire.extend_from_slice(&body[at..end]);
        wire.extend_from_slice(b"\r\n");
        at = end;
        size = size * 3 + 17;
    }
    wire.extend_from_slice(b"0\r\n\r\n");
    (body, wire)
}

fn serve(mut s: UnixStream, state: &Mutex<Upstream>) {
    let mut got = Vec::new();
    let mut buf = [0u8; 65536];
    let head_end = loop {
        if let Some(at) = got.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        match s.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => got.extend_from_slice(&buf[..n]),
        }
    };
    let head = String::from_utf8_lossy(&got[..head_end]).into_owned();
    let length: usize = head
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse().unwrap_or(0))
        })
        .unwrap_or(0);
    while got.len() < head_end + length {
        match s.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => got.extend_from_slice(&buf[..n]),
        }
    }
    let path = head.split_whitespace().nth(1).unwrap_or("").to_owned();
    let mut sent = Vec::new();
    let mut send = |s: &mut UnixStream, bytes: &[u8]| {
        let _ = s.write_all(bytes);
        sent.extend_from_slice(bytes);
    };
    if path.starts_with("/slow") {
        send(&mut s, b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 13\r\nConnection: close\r\n\r\n");
        std::thread::sleep(Duration::from_millis(400));
        let before = mono_ns();
        send(&mut s, br#"{"items":[1]}"#);
        state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .body_sent_before = Some(before);
    } else if path.starts_with("/page") {
        send(&mut s, b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 100000\r\n\r\n");
        send(&mut s, &[7u8; 1000]);
        // Until the client abandons the page.
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = s.read(&mut buf);
    } else if path.starts_with("/chunked") {
        let (_, wire) = chunked(300_000);
        send(&mut s, b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n");
        for piece in wire.chunks(7_001) {
            send(&mut s, piece);
        }
    } else {
        send(&mut s, b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\n\r\n{\"ok\":true}");
    }
    let mut st = state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    st.received.push(got);
    st.sent.push(sent);
}

impl Fake {
    fn start() -> R<Fake> {
        let dir = tempfile::Builder::new().prefix("m4t10s2b-px-").tempdir()?;
        std::fs::create_dir(dir.path().join(".hoh"))?;
        let listener = UnixListener::bind(dir.path().join(".hoh/host.sock"))?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new(Upstream::default()));
        let (st, sp) = (Arc::clone(&state), Arc::clone(&stop));
        let thread = std::thread::spawn(move || {
            let mut handlers = Vec::new();
            while !sp.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((s, _)) => {
                        let _ = s.set_nonblocking(false);
                        let st = Arc::clone(&st);
                        handlers.push(std::thread::spawn(move || serve(s, &st)));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            for h in handlers {
                let _ = h.join();
            }
        });
        Ok(Fake {
            dir,
            stop,
            state,
            thread: Some(thread),
        })
    }
    fn project(&self) -> &Path {
        self.dir.path()
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Proxy {
    child: Child,
    log: PathBuf,
}

impl Proxy {
    fn start(project: &Path) -> R<Proxy> {
        Proxy::start_with_log(project, &project.join("proxy.jsonl"))
    }

    fn start_with_log(project: &Path, log: &Path) -> R<Proxy> {
        let log = log.to_path_buf();
        let ready = project.join("proxy-ready.json");
        let args: Vec<String> = vec![
            "--project".into(),
            project.to_string_lossy().into_owned(),
            "--log".into(),
            log.to_string_lossy().into_owned(),
            "--ready".into(),
            ready.to_string_lossy().into_owned(),
            "--parent".into(),
            std::process::id().to_string(),
        ];
        let mut child = Command::new(example()?)
            .arg("proxy")
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(project.join("proxy.stderr"))?)
            .spawn()?;
        let end = mono_ns() + 20_000 * MS;
        while !ready.exists() {
            if let Some(status) = child.try_wait()? {
                return Err(format!("the proxy ended before it was ready: {status}").into());
            }
            assert!(mono_ns() < end, "the proxy was not ready within 20 s");
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(Proxy { child, log })
    }

    /// SIGTERM to the proxy (this test's own child), its exit, its log.
    fn stop(mut self) -> R<Vec<Value>> {
        rustix::process::kill_process(
            rustix::process::Pid::from_child(&self.child),
            rustix::process::Signal::TERM,
        )?;
        let status = self.child.wait()?;
        assert!(status.success(), "the proxy's exit: {status}");
        Ok(lines(&self.log))
    }
}

fn request(project: &Path, raw: &[u8]) -> R<UnixStream> {
    let mut s = UnixStream::connect(project.join(".hoh/host.sock"))?;
    s.write_all(raw)?;
    Ok(s)
}

fn read_all(mut s: UnixStream) -> R<Vec<u8>> {
    let mut out = Vec::new();
    s.read_to_end(&mut out)?;
    Ok(out)
}

fn requests(log: &[Value]) -> Vec<&Value> {
    log.iter().filter(|l| l["type"] == "request").collect()
}

/// A page is in flight from its request's first byte to its body's last byte forwarded to the client, never only to
/// its response head (the CB2 mutant): the upstream holds the body 400 ms after the head.
#[test]
fn t10s2_proxy_a_page_is_in_flight_from_its_request_start_to_its_body_end() -> R {
    let fake = Fake::start()?;
    let proxy = Proxy::start(fake.project())?;
    let before = mono_ns();
    let s = request(
        fake.project(),
        b"GET /slow?limit=5&after=0 HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nRange: bytes=0-12\r\n\r\n",
    )?;
    let body = read_all(s)?;
    let got = mono_ns();
    assert!(body.ends_with(br#"{"items":[1]}"#));
    let log = proxy.stop()?;
    let r = requests(&log);
    assert_eq!(r.len(), 1, "{log:?}");
    let r = r[0];
    assert_eq!(r["path"], "/slow");
    assert_eq!(r["query"], json!({"limit": "5", "after": "0"}));
    assert_eq!(r["range"], json!([0, 12]));
    assert_eq!(r["status"], 200);
    assert_eq!(r["ended_by"], "body");
    assert_eq!(r["bytes"], 13);
    assert_eq!(r["items"], 1);
    let (start, head, end) = (
        int(&r["start_mono_ns"]),
        int(&r["headers_mono_ns"]),
        int(&r["end_mono_ns"]),
    );
    // R-115: the lower bound is the instant before the body's write (a stamp after it may come after the forwarding).
    let sent_before = fake
        .state
        .lock()
        .unwrap()
        .body_sent_before
        .expect("body sent");
    assert!(before <= start && start <= head, "{r}");
    assert!(end - head >= 300 * MS, "the page ended at its head: {r}");
    assert!(
        end >= sent_before && end <= got,
        "the end is the body's last byte forwarded: {r} {sent_before} {got}"
    );
    Ok(())
}

/// A page the client abandons ends at the client's close: recorded with that end, its status and the bytes forwarded.
#[test]
fn t10s2_proxy_records_the_end_of_a_page_the_client_abandoned() -> R {
    let fake = Fake::start()?;
    let proxy = Proxy::start(fake.project())?;
    let mut s = request(
        fake.project(),
        b"GET /page HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )?;
    let mut got = Vec::new();
    let mut buf = [0u8; 4096];
    while got
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .is_none_or(|at| got.len() < at + 4 + 1000)
    {
        let n = s.read(&mut buf)?;
        assert!(n > 0, "the upstream closed early");
        got.extend_from_slice(&buf[..n]);
    }
    let closed = mono_ns();
    drop(s);
    // R-115: a barrier, not a sleep: the record the client's close completes.
    wait_log(&proxy.log, 10, |l| l.iter().any(|v| v["type"] == "request"))
        .unwrap_or_else(|| panic!("no record after the client's close"));
    let log = proxy.stop()?;
    let r = requests(&log);
    assert_eq!(r.len(), 1, "{log:?}");
    let r = r[0];
    assert_eq!(r["status"], 200, "{r}");
    assert_eq!(r["ended_by"], "client_close", "{r}");
    assert_eq!(r["bytes"], 1000, "{r}");
    let end = r["end_mono_ns"]
        .as_i64()
        .unwrap_or_else(|| panic!("no end recorded: {r}"));
    assert!(
        end >= closed && end > int(&r["headers_mono_ns"]),
        "{r} {closed}"
    );
    Ok(())
}

/// Byte transparency: the client receives exactly the upstream's bytes and the upstream exactly the client's.
#[test]
fn t10s2_proxy_passes_every_byte_unchanged() -> R {
    let fake = Fake::start()?;
    let proxy = Proxy::start(fake.project())?;
    let body = br#"{"kind":"SendInput","command_id":"m4-c1","payload":{"text":"x"}}"#;
    let mut raw = format!(
        "POST /chunked HTTP/1.1\r\nHost: localhost\r\nX-Mixed-Case: Value\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    raw.extend_from_slice(body);
    let got = read_all(request(fake.project(), &raw)?)?;
    let log = proxy.stop()?;
    let state = fake.state.lock().unwrap();
    assert_eq!(
        state.received,
        vec![raw],
        "the upstream received other bytes"
    );
    assert_eq!(state.sent.len(), 1);
    assert!(
        got == state.sent[0],
        "the client received other bytes ({} vs {})",
        got.len(),
        state.sent[0].len()
    );
    let r = requests(&log);
    let (decoded, _) = chunked(300_000);
    assert_eq!(r[0]["bytes"], decoded.len(), "{}", r[0]);
    assert_eq!(r[0]["ended_by"], "body");
    Ok(())
}

/// Each command's id is the one its body carried: a transport retry of one id is recorded with that id (two
/// attempts of one command), another command with its own.
#[test]
fn t10s2_proxy_records_each_command_id_as_sent() -> R {
    let fake = Fake::start()?;
    let proxy = Proxy::start(fake.project())?;
    for id in ["m4-send-1", "m4-send-1", "m4-send-2"] {
        let body = format!(
            r#"{{"kind":"SendInput","command_id":"{id}","run_id":"r","payload":{{"text":"m4in:1"}}}}"#
        );
        let raw = format!(
            "POST /v1/commands HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let got = read_all(request(fake.project(), raw.as_bytes())?)?;
        assert!(got.ends_with(b"{\"ok\":true}"));
    }
    let log = proxy.stop()?;
    let commands: Vec<Value> = requests(&log)
        .iter()
        .map(|r| r["command"].clone())
        .collect();
    assert_eq!(
        commands,
        vec![
            json!({"name": "SendInput", "command_id": "m4-send-1"}),
            json!({"name": "SendInput", "command_id": "m4-send-1"}),
            json!({"name": "SendInput", "command_id": "m4-send-2"}),
        ]
    );
    Ok(())
}

// ---- the proxy's evidence, complete or invalid (DC-T10S2B-OBS O6, O8) ----------------------------------------------

/// A host socket whose connections the test serves itself: `pair` connects a client through the proxy, sends its
/// bytes and returns the client with the host's side of that connection (both blocking, 10 s timeouts).
struct Host {
    dir: tempfile::TempDir,
    listener: UnixListener,
}

impl Host {
    fn start() -> R<Host> {
        let dir = tempfile::Builder::new()
            .prefix("m4t10s2b-host-")
            .tempdir()?;
        std::fs::create_dir(dir.path().join(".hoh"))?;
        let listener = UnixListener::bind(dir.path().join(".hoh/host.sock"))?;
        listener.set_nonblocking(true)?;
        Ok(Host { dir, listener })
    }

    fn project(&self) -> &Path {
        self.dir.path()
    }

    fn pair(&self, raw: &[u8]) -> R<(UnixStream, UnixStream)> {
        let mut client = UnixStream::connect(self.project().join(".hoh/host.sock"))?;
        client.set_read_timeout(Some(Duration::from_secs(10)))?;
        client.write_all(raw)?;
        let end = mono_ns() + 10_000 * MS;
        loop {
            match self.listener.accept() {
                Ok((host, _)) => {
                    host.set_nonblocking(false)?;
                    host.set_read_timeout(Some(Duration::from_secs(10)))?;
                    return Ok((client, host));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(mono_ns() < end, "the proxy did not connect within 10 s");
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
}

impl Host {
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
}

/// Exactly `n` bytes from `s` (its read timeout bounds the wait).
fn take(s: &mut UnixStream, n: usize) -> R<Vec<u8>> {
    let mut got = vec![0u8; n];
    s.read_exact(&mut got)?;
    Ok(got)
}

/// The log's complete lines once `done` holds for them (a barrier: polled up to `seconds`), else None.
fn wait_log(log: &Path, seconds: i64, done: impl Fn(&[Value]) -> bool) -> Option<Vec<Value>> {
    let end = mono_ns() + seconds * 1000 * MS;
    loop {
        let text = std::fs::read_to_string(log).unwrap_or_default();
        let complete = text.rfind('\n').map_or("", |at| &text[..at]);
        let got: Vec<Value> = complete
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        if done(&got) {
            return Some(got);
        }
        if mono_ns() >= end {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn get(path: &str) -> Vec<u8> {
    format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").into_bytes()
}

/// A response with a Content-Length body.
fn response(body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

/// One chunk of a chunked body.
fn chunk(data: &[u8]) -> Vec<u8> {
    let mut out = format!("{:x}\r\n", data.len()).into_bytes();
    out.extend_from_slice(data);
    out.extend_from_slice(b"\r\n");
    out
}

const SSE_HEAD: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n";

impl Proxy {
    /// SIGTERM to the proxy: its exit status, its log, how long it took to end.
    fn stop_status(mut self) -> R<(std::process::ExitStatus, Vec<Value>, i64)> {
        let at = mono_ns();
        rustix::process::kill_process(
            rustix::process::Pid::from_child(&self.child),
            rustix::process::Signal::TERM,
        )?;
        let status = self.child.wait()?;
        let took = mono_ns() - at;
        Ok((status, lines_lenient(&self.log), took))
    }
}

/// A log's lines, any line that does not parse skipped (a log that could not be written may hold a partial one).
fn lines_lenient(path: &Path) -> Vec<Value> {
    if !std::fs::metadata(path).is_ok_and(|m| m.is_file()) {
        return Vec::new();
    }
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn last_final(log: &[Value]) -> &Value {
    log.iter()
        .rev()
        .find(|l| l["type"] == "final")
        .unwrap_or_else(|| panic!("no final line: {log:?}"))
}

/// R-104: a client that stops reading holds its relay in back-pressure; the stop still ends the relay within a tick,
/// the request in flight is recorded (ended by the stop, its body truncated, the bytes forwarded so far), and the
/// final line accounts for every request started and every relay.
#[test]
fn t10s2b_proxy_a_relay_blocked_by_back_pressure_ends_at_stop_with_its_record() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let (mut client, mut server) = host.pair(&get("/v1/artifacts/a"))?;
    let head = b"GET /v1/artifacts/a HTTP/1.1\r\nHost: localhost\r\n\r\n".len();
    take(&mut server, head)?;
    server.set_write_timeout(Some(Duration::from_millis(500)))?;
    let page = response(&vec![b'x'; 4 << 20]);
    let mut written = 0;
    while written < page.len() {
        match server.write(&page[written..]) {
            Ok(n) => written += n,
            Err(_) => break,
        }
    }
    assert!(
        written < page.len(),
        "the client's back-pressure did not stop the host"
    );
    let mut one = [0u8; 1];
    client.read_exact(&mut one)?;
    let (status, log, took) = proxy.stop_status()?;
    let r = requests(&log);
    assert_eq!(
        r.len(),
        1,
        "the blocked relay's request has no record: {log:?}"
    );
    assert_eq!(r[0]["ended_by"], "proxy_stop", "{}", r[0]);
    assert_eq!(r[0]["body_state"], "truncated", "{}", r[0]);
    assert!(int(&r[0]["bytes"]) > 0, "{}", r[0]);
    assert!(took < 2_000 * MS, "the proxy took {took} ns to stop");
    let last = last_final(&log);
    assert_eq!(last["unjoined_relays"], 0, "{last}");
    assert_eq!(last["requests_started"], 1, "{last}");
    assert_eq!(last["requests_ended"], 1, "{last}");
    assert_eq!(last["ok"], true, "{last}");
    assert!(status.success(), "{status}");
    drop((client, server));
    Ok(())
}

/// R-104: a log line that cannot be written (or flushed) is not swallowed: the proxy exits non-zero.
#[test]
fn t10s2b_proxy_a_log_that_cannot_be_written_makes_the_exit_non_zero() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start_with_log(host.project(), Path::new("/dev/full"))?;
    let (mut client, mut server) = host.pair(&get("/v1/runs/r"))?;
    take(&mut server, get("/v1/runs/r").len())?;
    server.write_all(&response(b"{}"))?;
    drop(server);
    let mut got = Vec::new();
    client.read_to_end(&mut got)?;
    assert!(got.ends_with(b"{}"));
    let (status, _, _) = proxy.stop_status()?;
    let stderr = std::fs::read_to_string(host.project().join("proxy.stderr"))?;
    assert_eq!(
        status.code(),
        Some(1),
        "the proxy's exit with its log unwritten: {status}; stderr {stderr:?}"
    );
    // The summary the log could not take is on stderr: it counts the log errors and is not ok.
    let summary: Value = stderr
        .lines()
        .find_map(|l| {
            l.split_once("incomplete evidence: ")
                .and_then(|(_, s)| serde_json::from_str(s).ok())
        })
        .unwrap_or_else(|| panic!("no summary on the proxy's stderr: {stderr:?}"));
    assert!(int(&summary["log_errors"]) > 0, "{summary}");
    assert_eq!(summary["ok"], false, "{summary}");
    Ok(())
}

/// O6: a request's start is logged when its line is parsed, before its bytes are forwarded: when the host has the
/// request, the log has its start.
#[test]
fn t10s2b_proxy_logs_a_request_start_before_forwarding_it() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let before = mono_ns();
    let raw = get("/v1/timeline?limit=7");
    let (client, mut server) = host.pair(&raw)?;
    assert_eq!(take(&mut server, raw.len())?, raw);
    let log = lines_lenient(&proxy.log);
    let start = log
        .iter()
        .find(|l| l["type"] == "start")
        .unwrap_or_else(|| panic!("the host has the request but the log has no start: {log:?}"));
    assert_eq!(start["conn"], 1, "{start}");
    assert_eq!(start["seq"], 1, "{start}");
    assert_eq!(start["path"], "/v1/timeline", "{start}");
    assert!(int(&start["start_mono_ns"]) >= before, "{start}");
    drop((client, server));
    let (status, log, _) = proxy.stop_status()?;
    assert!(status.success(), "{status}");
    let r = requests(&log);
    assert_eq!(r.len(), 1, "{log:?}");
    assert_eq!(r[0]["start_mono_ns"], start["start_mono_ns"]);
    Ok(())
}

/// R-109: a client's half close still waits for the response, and its full close afterwards ends the request at that
/// close (not at the proxy's stop).
#[test]
fn t10s2b_proxy_a_full_close_after_a_half_close_ends_the_request_at_that_close() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let raw = get("/v1/artifacts/b");
    let (client, mut server) = host.pair(&raw)?;
    take(&mut server, raw.len())?;
    client.shutdown(std::net::Shutdown::Write)?;
    let mut rest = Vec::new();
    server.read_to_end(&mut rest)?;
    assert!(rest.is_empty(), "the half close was not passed on");
    // R-309: the close time's lower bound is read before the close; the record is waited for below (the barrier).
    let closed = mono_ns();
    drop(client);
    let log = wait_log(&proxy.log, 3, |l| l.iter().any(|v| v["type"] == "request"));
    let log = log.unwrap_or_else(|| panic!("the client's full close did not end its request"));
    let r = requests(&log);
    assert_eq!(r[0]["ended_by"], "client_close", "{}", r[0]);
    assert_eq!(r[0]["body_state"], "cancelled", "{}", r[0]);
    assert!(int(&r[0]["end_mono_ns"]) >= closed, "{} {closed}", r[0]);
    drop(server);
    let (status, _, _) = proxy.stop_status()?;
    assert!(status.success(), "{status}");
    Ok(())
}

/// R-109: the host's half close (its response done) never cuts the rest of the client's upload.
#[test]
fn t10s2b_proxy_a_host_half_close_does_not_cut_the_upload() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let raw = b"POST /v1/upload HTTP/1.1\r\nHost: localhost\r\nContent-Length: 6\r\n\r\nabc";
    let (mut client, mut server) = host.pair(raw)?;
    take(&mut server, raw.len())?;
    let answer = response(b"ok");
    server.write_all(&answer)?;
    server.shutdown(std::net::Shutdown::Write)?;
    assert_eq!(take(&mut client, answer.len())?, answer);
    let mut end = [0u8; 1];
    assert_eq!(
        client.read(&mut end)?,
        0,
        "the host's half close was not passed on"
    );
    let sent = client.write_all(b"def");
    assert!(
        sent.is_ok(),
        "the host's half close closed the client: {sent:?}"
    );
    let mut rest = [0u8; 3];
    let got = server.read(&mut rest)?;
    assert_eq!(&rest[..got], b"def", "the host's half close cut the upload");
    drop((client, server));
    let (status, log, _) = proxy.stop_status()?;
    assert!(status.success(), "{status}");
    assert_eq!(requests(&log)[0]["bytes"], 2, "{log:?}");
    Ok(())
}

/// R-110: two pipelined responses whose heads arrive in one read: each response's bytes are counted.
#[test]
fn t10s2b_proxy_parses_pipelined_responses_in_one_read() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let raw = [get("/v1/artifacts/a"), get("/v1/artifacts/b")].concat();
    let (mut client, mut server) = host.pair(&raw)?;
    take(&mut server, raw.len())?;
    let wire = [response(b"abc"), response(&vec![b'B'; 262_145])].concat();
    server.write_all(&wire[..4096])?;
    assert_eq!(take(&mut client, 4096)?, wire[..4096]);
    for part in wire[4096..].chunks(16_384) {
        server.write_all(part)?;
        assert_eq!(take(&mut client, part.len())?, part);
    }
    drop(server);
    let mut end = Vec::new();
    client.read_to_end(&mut end)?;
    assert!(end.is_empty());
    drop(client);
    let (status, log, _) = proxy.stop_status()?;
    assert!(status.success(), "{status}");
    let bytes: Vec<Value> = requests(&log)
        .into_iter()
        .map(|r| r["bytes"].clone())
        .collect();
    assert_eq!(bytes, vec![json!(3), json!(262_145)], "{log:?}");
    for r in requests(&log) {
        assert_eq!(r["body_state"], "complete", "{r}");
    }
    Ok(())
}

/// R-111: the body bytes a client received before cancelling in the middle of a chunk are counted.
#[test]
fn t10s2b_proxy_counts_the_bytes_of_a_chunk_cancelled_midway() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let raw = get("/v1/artifacts/c");
    let (mut client, mut server) = host.pair(&raw)?;
    take(&mut server, raw.len())?;
    let mut wire =
        b"HTTP/1.1 206 Partial Content\r\nTransfer-Encoding: chunked\r\n\r\n1000\r\n".to_vec();
    wire.extend_from_slice(&[b'a'; 1000]);
    server.write_all(&wire)?;
    assert_eq!(take(&mut client, wire.len())?, wire);
    drop(client);
    let log = wait_log(&proxy.log, 5, |l| l.iter().any(|v| v["type"] == "request"))
        .unwrap_or_else(|| panic!("no record after the client's close"));
    let r = requests(&log);
    assert_eq!(r[0]["bytes"], 1000, "{}", r[0]);
    assert_eq!(r[0]["ended_by"], "client_close", "{}", r[0]);
    assert_eq!(r[0]["body_state"], "cancelled", "{}", r[0]);
    drop(server);
    let (status, _, _) = proxy.stop_status()?;
    assert!(status.success(), "{status}");
    Ok(())
}

/// R-111: a chunked body ends after its trailer section, which is not body: the end is the trailer's last byte
/// forwarded and the wire count holds the trailers.
#[test]
fn t10s2b_proxy_ends_a_chunked_body_after_its_trailers() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let raw = get("/v1/artifacts/d");
    let (mut client, mut server) = host.pair(&raw)?;
    take(&mut server, raw.len())?;
    let mut wire =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: X-Count\r\n\r\n".to_vec();
    wire.extend_from_slice(&chunk(b"xyz"));
    wire.extend_from_slice(b"0\r\n");
    server.write_all(&wire)?;
    assert_eq!(take(&mut client, wire.len())?, wire);
    let before = mono_ns();
    let trailer = b"X-Count: 3\r\n\r\n";
    server.write_all(trailer)?;
    assert_eq!(take(&mut client, trailer.len())?, trailer);
    let log = wait_log(&proxy.log, 5, |l| l.iter().any(|v| v["type"] == "request"))
        .unwrap_or_else(|| panic!("no record after the trailers"));
    let r = requests(&log);
    assert!(
        int(&r[0]["end_mono_ns"]) >= before,
        "the body ended before its trailers: {}",
        r[0]
    );
    assert_eq!(r[0]["wire_out"], wire.len() + trailer.len(), "{}", r[0]);
    assert_eq!(r[0]["bytes"], 3, "{}", r[0]);
    assert_eq!(r[0]["body_state"], "complete", "{}", r[0]);
    drop((client, server));
    let (status, _, _) = proxy.stop_status()?;
    assert!(status.success(), "{status}");
    Ok(())
}

/// R-111: an event completed inside a chunk that never finishes is recorded when its bytes were forwarded.
#[test]
fn t10s2b_proxy_records_an_event_inside_an_unfinished_chunk() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let raw = get("/v1/events");
    let (mut client, mut server) = host.pair(&raw)?;
    take(&mut server, raw.len())?;
    let event = b"id: 6\ndata: {\"payload\":{\"text\":\"replayed\"}}\n\n";
    let wire = [SSE_HEAD, b"1000\r\n", event].concat();
    server.write_all(&wire)?;
    assert_eq!(take(&mut client, wire.len())?, wire);
    let log = wait_log(&proxy.log, 5, |l| l.iter().any(|v| v["type"] == "sse"));
    let log = log.unwrap_or_else(|| panic!("the forwarded event has no sse line"));
    let sse: Vec<&Value> = log.iter().filter(|l| l["type"] == "sse").collect();
    assert_eq!(sse[0]["seq"], 6, "{sse:?}");
    assert_eq!(sse[0]["text_bytes"], 8, "{sse:?}");
    drop((client, server));
    let (status, _, _) = proxy.stop_status()?;
    assert!(status.success(), "{status}");
    Ok(())
}

/// R-116 (N04): events split byte by byte (comments, CRLF and LF lines, multi-line data, an event across two chunks)
/// are each recorded once with their own seq and text bytes.
#[test]
fn t10s2b_proxy_reads_each_event_once_across_byte_splits() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let raw = get("/v1/events");
    let (mut client, mut server) = host.pair(&raw)?;
    take(&mut server, raw.len())?;
    let data = ": upto 40\r\n\r\nid: 41\r\ndata: {\"payload\":\r\ndata: {\"text\":\"中a\"}}\r\n\r\nid: 42\ndata: {\"payload\":{\"text\":\"x\"}}\n\n"
        .as_bytes();
    let wire = [
        SSE_HEAD,
        &chunk(&data[..26]),
        &chunk(&data[26..]),
        b"0\r\n\r\n",
    ]
    .concat();
    for b in &wire {
        server.write_all(std::slice::from_ref(b))?;
        assert_eq!(take(&mut client, 1)?, [*b]);
    }
    let log = wait_log(&proxy.log, 5, |l| l.iter().any(|v| v["type"] == "request"))
        .unwrap_or_else(|| panic!("no record after the last chunk"));
    let seq: Vec<(Value, Value)> = log
        .iter()
        .filter(|l| l["type"] == "sse")
        .map(|l| (l["seq"].clone(), l["text_bytes"].clone()))
        .collect();
    assert_eq!(seq, [(json!(41), json!(4)), (json!(42), json!(1))]);
    drop((client, server));
    let (status, _, _) = proxy.stop_status()?;
    assert!(status.success(), "{status}");
    Ok(())
}

// ---- DC-T10S2B-OBS r2 E2, E1: bytes written to the peer, a connect that observes the stop, readable facts ---------

fn command_post(id: &str) -> Vec<u8> {
    let body = format!(r#"{{"kind":"SendInput","command_id":"{id}","payload":{{"text":"x"}}}}"#);
    format!(
        "POST /v1/commands HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// E2 (R-301): a client that writes its request and closes at once: the proxy drains the upload it accepted to the
/// host before it ends the connection, and records the bytes written to the host (10 requests; the round-2
/// candidate's relay ended at the close and the host received 0 bytes of each, the log 126).
#[test]
fn t10s2b_fix2_proxy_an_upload_before_a_full_close_reaches_the_host() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let mut sent = Vec::new();
    for k in 0..10 {
        let raw = command_post(&format!("m4-close-{k}"));
        let mut client = UnixStream::connect(host.project().join(".hoh/host.sock"))?;
        client.write_all(&raw)?;
        drop(client);
        let mut server = host.accept()?;
        let mut got = Vec::new();
        server.read_to_end(&mut got)?;
        assert!(
            got == raw,
            "request {k}: the host received {} of the {} bytes the client wrote",
            got.len(),
            raw.len()
        );
        sent.push(raw.len());
    }
    let (status, log, _) = proxy.stop_status()?;
    let r = requests(&log);
    assert_eq!(r.len(), 10, "{log:?}");
    for (r, len) in r.iter().zip(&sent) {
        assert_eq!(r["wire_in"], *len, "{r}");
        assert_eq!(r["upload_bytes"], *len, "{r}");
        assert_eq!(r["upload_state"], "delivered", "{r}");
    }
    assert!(status.success(), "{status}");
    Ok(())
}

/// E2 (R-301): an upload the proxy accepted but could not write to the host (the host never reads; the client wrote
/// 400 kB and closed) is not delivered: the drain observes the stop, the request ends with its upload truncated (the
/// bytes written to the host fewer than those accepted), the final line is not ok and the exit is non-zero.
#[test]
fn t10s2b_fix2_proxy_an_upload_it_could_not_deliver_is_truncated() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let mut raw =
        b"POST /v1/upload HTTP/1.1\r\nHost: localhost\r\nContent-Length: 400000\r\n\r\n".to_vec();
    raw.extend_from_slice(&vec![b'u'; 400_000]);
    let mut client = UnixStream::connect(host.project().join(".hoh/host.sock"))?;
    client.set_write_timeout(Some(Duration::from_secs(10)))?;
    client.write_all(&raw)?;
    drop(client);
    // Accepted, never read: the host's socket takes what its buffer holds.
    let server = host.accept()?;
    wait_log(&proxy.log, 5, |l| l.iter().any(|v| v["type"] == "start"))
        .unwrap_or_else(|| panic!("no request start"));
    let (status, log, took) = proxy.stop_status()?;
    let r = requests(&log);
    assert_eq!(r.len(), 1, "{log:?}");
    assert_eq!(r[0]["upload_state"], "truncated", "{}", r[0]);
    // The bytes the proxy accepted (read from the client) by the stop: at most what the client wrote (the stop may come
    // while the rest still waits in the socket), more than the host took.
    let accepted = int(&r[0]["upload_bytes"]);
    assert!(
        accepted <= i64::try_from(raw.len())? && int(&r[0]["wire_in"]) < accepted,
        "{}",
        r[0]
    );
    let last = last_final(&log);
    assert_eq!(last["uploads_truncated"], 1, "{last}");
    assert_eq!(last["ok"], false, "{last}");
    assert_eq!(status.code(), Some(1), "{status}");
    assert!(took < 2_000 * MS, "the proxy took {took} ns to stop");
    drop(server);
    Ok(())
}

/// E2 (R-307): the proxy's connect to its upstream does not block: with the host's listen queue full (backlog 0, one
/// connection queued), the relays waiting to connect end at the stop within a tick (the round-2 candidate's blocking
/// connect held them past the 5 s bound, unjoined); each logs its failed connect and the exit is non-zero.
#[test]
fn t10s2b_fix2_proxy_a_connect_to_a_full_listen_queue_ends_at_stop() -> R {
    use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType};
    let dir = tempfile::Builder::new().prefix("t10s2bf-q-").tempdir()?;
    std::fs::create_dir(dir.path().join(".hoh"))?;
    let sock = dir.path().join(".hoh/host.sock");
    let listener = rustix::net::socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC,
        None,
    )?;
    rustix::net::bind(&listener, &SocketAddrUnix::new(&sock)?)?;
    rustix::net::listen(&listener, 0)?;
    let proxy = Proxy::start(dir.path())?;
    let clients: Vec<UnixStream> = (0..3)
        .map(|_| UnixStream::connect(&sock))
        .collect::<Result<_, _>>()?;
    // A barrier: the proxy runs one relay thread per accepted client.
    let tasks = format!("/proc/{}/task", proxy.child.id());
    let end = mono_ns() + 10_000 * MS;
    while std::fs::read_dir(&tasks)?.count() < 4 {
        assert!(
            mono_ns() < end,
            "the proxy did not accept the three clients"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(100));
    let (status, log, took) = proxy.stop_status()?;
    assert!(
        took < 2_000 * MS,
        "the proxy took {took} ns to stop: {log:?}"
    );
    let last = last_final(&log);
    assert_eq!(last["unjoined_relays"], 0, "{last}");
    assert_eq!(last["connections"], 3, "{last}");
    assert_eq!(last["connect_failed"], 2, "{last}");
    let failed: Vec<&Value> = log
        .iter()
        .filter(|l| l["type"] == "connect_failed")
        .collect();
    assert_eq!(failed.len(), 2, "{log:?}");
    assert!(
        failed.iter().all(|f| f["why"] == "proxy_stop"),
        "{failed:?}"
    );
    assert_eq!(status.code(), Some(1), "{status}");
    drop((clients, listener));
    Ok(())
}

/// R-313, E1: an event whose data is not JSON is recorded as such and makes its request's facts unreadable
/// (`invalid`, never zero text); each connection's line and the final summary count the events recorded.
#[test]
fn t10s2b_fix2_proxy_an_event_that_is_not_json_makes_its_request_invalid() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let raw = get("/v1/events");
    let (mut client, mut server) = host.pair(&raw)?;
    take(&mut server, raw.len())?;
    let events = b"id: 6\ndata: {\"payload\":{\"text\":\"ok\"}}\n\nid: 7\ndata: {not json\n\n";
    let wire = [SSE_HEAD, &chunk(events), b"0\r\n\r\n"].concat();
    server.write_all(&wire)?;
    assert_eq!(take(&mut client, wire.len())?, wire);
    let log = wait_log(&proxy.log, 5, |l| l.iter().any(|v| v["type"] == "request"))
        .unwrap_or_else(|| panic!("no record after the last chunk"));
    let sse: Vec<&Value> = log.iter().filter(|l| l["type"] == "sse").collect();
    assert_eq!(sse.len(), 2, "{sse:?}");
    assert_eq!(
        (&sse[0]["json"], &sse[1]["json"]),
        (&json!(true), &json!(false)),
        "{sse:?}"
    );
    let r = requests(&log);
    assert!(
        r[0]["invalid"]
            .as_str()
            .is_some_and(|why| why.contains("not JSON")),
        "{}",
        r[0]
    );
    drop((client, server));
    let (status, log, _) = proxy.stop_status()?;
    let conn = log
        .iter()
        .find(|l| l["type"] == "connection")
        .unwrap_or_else(|| panic!("no connection line: {log:?}"));
    assert_eq!(conn["sse_frames"], 2, "{conn}");
    assert_eq!(last_final(&log)["sse_frames"], 2, "{log:?}");
    assert!(status.success(), "{status}");
    Ok(())
}

/// R-310 (O9 additive): a chunk framing error keeps the round-1 flag `framing_error` beside `invalid`.
#[test]
fn t10s2b_fix2_proxy_a_chunk_framing_error_keeps_framing_error() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let raw = get("/v1/artifacts/e");
    let (mut client, mut server) = host.pair(&raw)?;
    take(&mut server, raw.len())?;
    let wire = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n";
    server.write_all(wire)?;
    assert_eq!(take(&mut client, wire.len())?, wire);
    drop((client, server));
    let (status, log, _) = proxy.stop_status()?;
    let r = requests(&log);
    assert_eq!(r.len(), 1, "{log:?}");
    assert!(
        r[0]["invalid"]
            .as_str()
            .is_some_and(|why| why.starts_with("chunk framing")),
        "{}",
        r[0]
    );
    assert_eq!(r[0]["framing_error"], true, "{}", r[0]);
    assert!(status.success(), "{status}");
    Ok(())
}

/// Q5 (fix 2b): the host refuses a repeated query key (crates/hoh-app/src/host/query.rs:54-75, `Duplicate`, after
/// percent-decoding the key) while the proxy's decoded query keeps one value per key: the record names every repeated
/// decoded key once, in the order it repeated, and an empty list when no key repeats.
#[test]
fn t10s2b_fix2b_proxy_records_the_repeated_query_keys() -> R {
    let fake = Fake::start()?;
    let proxy = Proxy::start(fake.project())?;
    for target in [
        "/v1/timeline?limit=5&after=0",
        "/v1/runs/r1/events?limit=5&after=0&%6Cimit=200&limit=7",
        // R-412: keys repeated only after percent-decoding (`%6C` is `l`, `%61` is `a`).
        "/v1/project/events?limit=5&%6Cimit=200",
        "/v1/runs/r2/timeline?after=0&%61fter=1",
    ] {
        let raw = format!("GET {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        let body = read_all(request(fake.project(), raw.as_bytes())?)?;
        assert!(body.ends_with(br#"{"ok":true}"#), "{target}");
    }
    let log = proxy.stop()?;
    let r = requests(&log);
    assert_eq!(r.len(), 4, "{log:?}");
    let of = |path: &str| {
        *r.iter()
            .find(|r| r["path"] == path)
            .unwrap_or_else(|| panic!("no record of {path}: {log:?}"))
    };
    assert_eq!(of("/v1/timeline")["query_repeated"], json!([]), "{log:?}");
    assert_eq!(
        of("/v1/runs/r1/events")["query_repeated"],
        json!(["limit"]),
        "{log:?}"
    );
    assert_eq!(
        of("/v1/project/events")["query_repeated"],
        json!(["limit"]),
        "{log:?}"
    );
    assert_eq!(
        of("/v1/runs/r2/timeline")["query_repeated"],
        json!(["after"]),
        "{log:?}"
    );
    Ok(())
}

// ---- DC-T10S2B-OBS r3 E3: request timing on a full close, unattributed bytes, a command body after its response ---

/// A `POST /v1/commands` of `n` body bytes (a SendInput whose text pads it).
fn big_command(id: &str, n: usize) -> Vec<u8> {
    let head = format!(r#"{{"kind":"SendInput","command_id":"{id}","payload":{{"text":""#);
    let tail = r#""}}"#;
    let pad = "x".repeat(n.saturating_sub(head.len() + tail.len()));
    let body = format!("{head}{pad}{tail}");
    let mut out = format!(
        "POST /v1/commands HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body.as_bytes());
    out
}

/// E3 (R-403; the reviewer's detach.log and drain.log cases): a client writes a 300 kB SendInput, half closes, closes
/// and the host takes the upload only 300 ms later. The request ends at the client's close (when the client stopped),
/// never after the drain: a detach sample's Enter between the two finds no SendInput in flight. The drain's
/// completion is its own field, at or after the host's read, and every accepted byte is still delivered (E2).
#[test]
fn t10s2b_fix3_proxy_a_full_close_ends_its_request_at_the_close_not_the_drain() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let mut marks = Vec::new();
    for k in 0..5 {
        let raw = big_command(&format!("m4-drain-{k}"), 300_000);
        let mut client = UnixStream::connect(host.project().join(".hoh/host.sock"))?;
        client.set_write_timeout(Some(Duration::from_secs(10)))?;
        let mut server = host.accept()?;
        client.write_all(&raw)?;
        client.shutdown(std::net::Shutdown::Write)?;
        drop(client);
        let closed = mono_ns();
        std::thread::sleep(Duration::from_millis(300));
        let drain = mono_ns();
        let mut got = Vec::new();
        server.read_to_end(&mut got)?;
        assert!(
            got == raw,
            "request {k}: the host received {} of the {} bytes",
            got.len(),
            raw.len()
        );
        marks.push((closed, drain, raw.len()));
    }
    let (status, log, _) = proxy.stop_status()?;
    let r = requests(&log);
    assert_eq!(r.len(), 5, "{log:?}");
    for (r, (closed, drain, len)) in r.iter().zip(&marks) {
        assert!(
            int(&r["end_mono_ns"]) < *drain,
            "the request ended after the drain began ({drain}), not at the client's close (by {closed}): {r}"
        );
        assert_eq!(r["ended_by"], "client_close", "{r}");
        assert!(
            r["upload_done_mono_ns"]
                .as_i64()
                .is_some_and(|at| at >= *drain),
            "the drain's completion is not its own field at or after the host's read ({drain}): {r}"
        );
        assert_eq!(r["upload_state"], "delivered", "{r}");
        assert_eq!(r["wire_in"], *len, "{r}");
    }
    assert!(status.success(), "{status}");
    Ok(())
}

/// E3 (R-403) under back pressure: the client's close comes while its last bytes still wait in the proxy's socket. The
/// client writes a 4 MB SendInput without blocking until it has been stuck for 300 ms (the proxy's pending buffer and
/// the host's socket are full: the host reads only 300 ms after the close), then closes. The proxy still sees the close
/// by its hang-up and the request ends there, not after the drain; every byte the client wrote reaches the host and the
/// upload is truncated (the body was cut). The case is checked to be this one: the proxy read the client's end of file
/// only after the host began to read.
#[test]
fn t10s2b_fix3_proxy_a_close_under_back_pressure_ends_its_request_at_the_close() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let mut marks = Vec::new();
    for k in 0..3 {
        let raw = big_command(&format!("m4-pressed-{k}"), 4_000_000);
        let mut client = UnixStream::connect(host.project().join(".hoh/host.sock"))?;
        let mut server = host.accept()?;
        client.set_nonblocking(true)?;
        let (mut wrote, mut stuck) = (0, mono_ns());
        while wrote < raw.len() && mono_ns() - stuck < 300 * MS {
            match client.write(&raw[wrote..]) {
                Ok(n) => {
                    wrote += n;
                    stuck = mono_ns();
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => return Err(e.into()),
            }
        }
        assert!(
            wrote < raw.len(),
            "request {k}: no back pressure: all {wrote} bytes written"
        );
        drop(client);
        let closed = mono_ns();
        std::thread::sleep(Duration::from_millis(300));
        let drain = mono_ns();
        let mut got = Vec::new();
        server.read_to_end(&mut got)?;
        assert!(
            got[..] == raw[..wrote],
            "request {k}: the host received {} of the {wrote} bytes written",
            got.len()
        );
        marks.push((closed, drain, wrote));
    }
    let (_, log, _) = proxy.stop_status()?;
    let r = requests(&log);
    assert_eq!(r.len(), 3, "{log:?}");
    for (k, (r, (closed, drain, wrote))) in r.iter().zip(&marks).enumerate() {
        let conn = log
            .iter()
            .find(|l| l["type"] == "connection" && l["conn"] == r["conn"])
            .unwrap_or_else(|| panic!("no connection line for {r}"));
        assert!(
            int(&conn["client_eof_mono_ns"]) >= *drain,
            "request {k}: the proxy read the client's end before the drain: no back pressure at the close: {conn}"
        );
        assert!(
            int(&r["end_mono_ns"]) < *drain,
            "request {k}: ended after the drain began ({drain}), not at the client's close (by {closed}): {r}"
        );
        assert_eq!(r["ended_by"], "client_close", "{r}");
        assert_eq!(
            (&r["upload_bytes"], &r["wire_in"], &r["upload_state"]),
            (&json!(wrote), &json!(wrote), &json!("truncated")),
            "{r}"
        );
    }
    Ok(())
}

/// E3 (R-406; the reviewer's preline case): bytes the proxy accepted that no recorded request accounts for (a request
/// line the client cut before its CRLF and closed) make the upload truncated: one `unattributed` line with the count
/// (never the bytes), the summary not ok, the exit non-zero. An idle connection (no byte) still ends cleanly.
#[test]
fn t10s2b_fix3_proxy_accepted_bytes_without_a_request_are_truncated() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let sock = host.project().join(".hoh/host.sock");
    let idle = UnixStream::connect(&sock)?;
    let mut server = host.accept()?;
    drop(idle);
    let mut nothing = Vec::new();
    server.read_to_end(&mut nothing)?;
    assert!(nothing.is_empty(), "{nothing:?}");
    drop(server);
    wait_log(&proxy.log, 5, |l| {
        l.iter().any(|v| v["type"] == "connection")
    })
    .unwrap_or_else(|| panic!("the idle connection did not end"));
    let partial = b"POST /v1/commands HTTP/1.";
    let mut client = UnixStream::connect(&sock)?;
    let mut server = host.accept()?;
    client.write_all(partial)?;
    drop(client);
    let mut got = Vec::new();
    server.read_to_end(&mut got)?;
    assert_eq!(got, partial, "the accepted bytes were not passed on");
    drop(server);
    let (status, log, _) = proxy.stop_status()?;
    let last = last_final(&log);
    assert_eq!(
        last["uploads_truncated"], 1,
        "accepted bytes no request accounts for are not truncated: {log:?}"
    );
    let lost: Vec<&Value> = log.iter().filter(|l| l["type"] == "unattributed").collect();
    assert_eq!(lost.len(), 1, "{log:?}");
    assert_eq!(
        (&lost[0]["conn"], &lost[0]["bytes"]),
        (&json!(2), &json!(partial.len())),
        "{log:?}"
    );
    assert!(
        !log.iter().any(|l| l.to_string().contains("/v1/commands")),
        "a line carries the unattributed bytes: {log:?}"
    );
    assert_eq!(last["ok"], false, "{last}");
    assert_eq!(status.code(), Some(1), "{status}");
    Ok(())
}

/// E3 (R-410; the reviewer's early-response case): the host answers before the client sent the last bytes of a
/// command's body; the body is still read to its end and the record names the command.
#[test]
fn t10s2b_fix3_proxy_a_command_body_after_an_early_response_is_read() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let raw = command_post("m4-early");
    let cut = raw.len() - 20;
    let (mut client, mut server) = host.pair(&raw[..cut])?;
    take(&mut server, cut)?;
    let answer = response(b"{}");
    server.write_all(&answer)?;
    assert_eq!(take(&mut client, answer.len())?, answer);
    client.write_all(&raw[cut..])?;
    assert_eq!(take(&mut server, raw.len() - cut)?, raw[cut..].to_vec());
    drop((client, server));
    let (status, log, _) = proxy.stop_status()?;
    let r = requests(&log);
    assert_eq!(r.len(), 1, "{log:?}");
    assert_eq!(
        r[0]["command"],
        json!({"name": "SendInput", "command_id": "m4-early"}),
        "the body's end after the response was not read: {}",
        r[0]
    );
    assert_eq!(r[0]["upload_state"], "delivered", "{}", r[0]);
    assert!(status.success(), "{status}");
    Ok(())
}

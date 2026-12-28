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
//! - Evidence (DC-T10S2B-OBS r4): the driver and the proxy each keep one log of primitive observations; every assertion
//!   on a run reads those lines or the model of the run's bound replay (`tui_bind.bind_run`, `tui_path.read_run`: r6 phase
//!   C, the one way the measurement uses), and each
//!   valid run's logs carry the grammar's generated corruptions (every one OBSERVATION_INVALID). r6 (A1.1, A1.4): each
//!   producer writes its journal and its capture only at its exit; each test replays the captures (`m4_measure replay`)
//!   and reads the facts from the replay's journals (`tui_path.read_proxy`, `read_driver`, which refuse a capture that
//!   does not replay); the barriers read processes (the proxy's relay threads), the hold files or the peers' sockets,
//!   never a journal. With `HOH_M4T10_RECORD` set (a directory), each run's sealed files, its report and its
//!   view are copied there (the real baselines' record).
//! - r6 phase C (A1.9, item 7): every field of a real run's bound report and of its record edited, by the sweep of
//!   tests/bundle/test_m4measure_bound.py.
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
use std::time::{Duration, Instant};

mod m4measure_bound;
use m4measure_bound::BOUND;
#[allow(clippy::unwrap_used, clippy::expect_used)] // as its two other users allow it
mod m4measure_sweep;
use m4measure_sweep::{Capture, Half, Verdict, all_edits, verdicts};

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
                .args((!cfg!(debug_assertions)).then_some("--release"))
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
/// `<root>/d`. The plan null: the driver's default one. The action `watch` is an arm of the perturbation A/B: the run
/// watched (tui_perturb.Watch), its time bound longer. The action `unsealed`: the driver cannot write its call records
/// (a directory has their name), so it ends as FLAKE-81's did, 1 with no journal.
const COMPONENT: &str = r##"
import json, os, secrets, signal, subprocess, sys, termios, time
from pathlib import Path
mode, root, exe, hoh, repo = sys.argv[1:6]
plan, extra, action = json.loads(sys.argv[6]), json.loads(sys.argv[7]), sys.argv[8]
sys.path.insert(0, os.path.join(repo, 'scripts/product/m4measure'))
import lifecycle, owned, private, tui_path, tui_perturb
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
def scope_readback(p, unit, tui):
    # Q3-PAR (lead ruling): right after the driver, the TUI scope's cgroup holds no process (cgroup.procs of the unit's
    # ControlGroup, the subtree included; a removed cgroup holds none), read once, no time bound; the unit's end is
    # proven by the ledger's scope duty at close; the unit's state at this instant is recorded, not asserted.
    cg = p.records['slice']['ControlGroup'].rstrip('/') + '/' + unit
    read = tui['scope'].get('ControlGroup') if tui is not None else None
    return {'cgroup': cg, 'readback_cgroup': read, 'procs': private.subtree_pids(cg), 'state': unit_state(p, unit)}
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
    if action == 'unsealed':
        (d / 'driver-calls.jsonl').mkdir()
    if plan is not None:
        (d / 'plan.json').write_text(json.dumps(plan))
        extra = ['--plan', str(d / 'plan.json'), *extra]
    unit = private.tui_unit(p.exec_id, 1)
    # The driver refuses a repeated option (C13.1): a test's own --hoh is given in the place of the measured one.
    launched, extra = hoh, list(extra)
    if '--hoh' in extra:
        at = extra.index('--hoh')
        _, launched = extra[at:at + 2]
        del extra[at:at + 2]
    argv = tui_path.driver_argv(exe=exe, d=d, project=project, run=run, hoh=launched, unit=unit, slice_name=p.slice,
                                no_expansion=bool(p.no_expansion()),
                                extra=extra)
    ledger = owned.Owned('t10s2b-' + mode)
    tui_path.scope_duty(p, ledger, unit)
    rec = p.launcher('tui', argv, project, d, owner=ledger)
    exit_file = Path(rec['exit_file'])
    ready = tui_path.ready_readback(p, rec, d, until=exit_file.exists)
    driver = ready['ready']['driver']
    out.update(ready=ready['ready'], driver_readback=ready['driver'], proxy_readback=ready['proxy'],
               tui_unit=unit, slice=p.records['slice'])
    watch = None
    if action == 'watch':
        watch = tui_perturb.Watch(Path('/sys/fs/cgroup' + p.records['slice']['ControlGroup']),
                                  {k: (v['pid'], v['start_time']) for k, v in (('driver', driver), ('proxy', ready['proxy']))})
        watch.start()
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
    end = time.monotonic() + (600 if watch else 120)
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
    if watch:
        out['watch'] = watch.result()
    proxy = ready['proxy']
    if action == 'sigkill':
        # No teardown of the driver's own: the proxy ends by PR_SET_PDEATHSIG, the TUI by the master's close.
        end = time.monotonic() + 15
        while time.monotonic() < end and (alive_as(proxy['pid'], proxy['start_time']) or (
                tui is not None and alive_as(int(tui['tui']['pid']), str(tui['tui']['start_time'])))):
            time.sleep(0.02)
    after = {'tui_scope': scope_readback(p, unit + '.scope', tui),
             'driver_alive': alive_as(int(driver['pid']), str(driver['start_time'])),
             'proxy_alive': alive_as(proxy['pid'], proxy['start_time']),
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

/// Every sealed file of a run (tui_path.SEALED).
const SEALED: [&str; 8] = [
    "proxy-calls.jsonl",
    "proxy-c2h.bin",
    "proxy-h2c.bin",
    "proxy.jsonl",
    "driver-calls.jsonl",
    "driver-pty.bin",
    "driver-plan.json",
    "driver.jsonl",
];

struct Run {
    out: Value,
    dir: PathBuf,
    _root: tempfile::TempDir,
}

impl Run {
    /// `D/replay.json` (DC-T10S2B-OBS r6 A1.1), else null.
    fn replay(&self) -> Value {
        std::fs::read(self.dir.join("replay.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .unwrap_or(Value::Null)
    }
    /// The driver's journal as its replay wrote it (A1.1 (b)), else none.
    fn driver(&self) -> Vec<Value> {
        let journal = self.replay()["driver"]["journal"].as_array().cloned();
        journal.unwrap_or_default()
    }
    /// The proxy's journal as its replay wrote it, else none.
    fn proxy(&self) -> Vec<Value> {
        let journal = self.replay()["journal"].as_array().cloned();
        journal.unwrap_or_default()
    }
    /// The run through `tui_path` (VIEW): the model, every converter's output, with `corrupt` the generated
    /// corruptions of both logs; recorded under `HOH_M4T10_RECORD` when it is set.
    fn view(&self, mode: &str, corrupt: bool) -> R<Value> {
        let out = Command::new("python3")
            .arg("-c")
            .arg(format!("{BOUND}{VIEW}"))
            .arg(repository())
            .arg(&self.dir)
            .arg(if corrupt { "1" } else { "0" })
            .arg(example()?)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .stdin(Stdio::null())
            .output()?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let view: Value = serde_json::from_slice(&out.stdout)?;
        if let Some(record) = std::env::var_os("HOH_M4T10_RECORD") {
            let to = Path::new(&record).join(mode);
            std::fs::create_dir_all(&to)?;
            for name in SEALED.iter().chain(&["replay.json"]) {
                if self.dir.join(name).exists() {
                    std::fs::copy(self.dir.join(name), to.join(name))?;
                }
            }
            std::fs::write(to.join("view.json"), serde_json::to_vec_pretty(&view)?)?;
            std::fs::write(to.join("out.json"), serde_json::to_vec_pretty(&self.out)?)?;
        }
        if corrupt {
            let c = &view["corruptions"];
            assert_eq!(
                c["survived"],
                json!([]),
                "a generated corruption of a real log derived a valid model: {c}"
            );
            assert!(int(&c["total"]) > 0, "{c}");
        }
        Ok(view)
    }
    fn hold(&self, id: &str) -> Value {
        self.out["holds"]
            .as_array()
            .and_then(|h| h.iter().find(|h| h["id"] == id))
            .cloned()
            .unwrap_or_else(|| panic!("no hold served for {id}: {}", self.out["holds"]))
    }
}

/// A run's view through the measurement's own chain (after [`BOUND`]; argv: repo dir corrupt exe): the run replayed by the
/// built m4_measure and bound, the model the bound report gives, every converter's output,
/// start_identity on the input samples, and with `corrupt` the grammar's generated corruptions of both logs (P5),
/// each derived with the other log unchanged: counts per producer and kind, and the labels of any that derived valid.
const VIEW: &str = r##"
import dataclasses
import tui_judge
d, corrupt, exe = Path(sys.argv[2]), sys.argv[3] == '1', sys.argv[4]
m, said = bound(d, exe)
proxy, driver = tui_path.read_proxy(d)[0], tui_path.read_driver(d)[0]
out = {'model': dataclasses.asdict(m), 'said': said, 'attach': tui_path.attach_window(m), 'cache': tui_path.cache_verdict(m),
       'commands': tui_path.command_facts(m), 'detach': tui_path.detach_sample(m),
       'input': tui_path.input_samples(m), 'input_verdict': tui_path.input_verdict(m)}
if not m.invalid:
    facts, clock = out['input'], {'boot_id': m.boot[0], 'time_ns': m.boot[1]}
    out['start_identity'] = tui_judge.start_identity(
        'input', facts['samples'], {'timer': facts['timer'], 'renderer': facts['renderer'], 'agent': None},
        {'driver': clock, 'proxy': clock, 'lock_poller': clock})
if corrupt:
    counts, survived = {}, []
    for producer, log in (('proxy', proxy), ('driver', driver)):
        for label, kind, bad in tui_path.corruptions(log, producer):
            logs = (bad, driver) if producer == 'proxy' else (proxy, bad)
            c = tui_path.derive(*logs)
            counts[f'{producer}:{kind}'] = counts.get(f'{producer}:{kind}', 0) + 1
            # Refused: with a reason, and with no fact beside it (R-2052).
            if not c.get('invalid') or set(c) != {'invalid'}:
                survived.append(label)
    out['corruptions'] = {'total': sum(counts.values()), 'counts': counts, 'survived': survived[:20],
                          'lines': {'proxy': len(proxy), 'driver': len(driver)}}
print(json.dumps(out))
"##;

/// The lines of `log` of `kind`.
fn kind<'a>(log: &'a [Value], kind: &str) -> Vec<&'a Value> {
    log.iter().filter(|l| l["kind"] == kind).collect()
}

/// The one line of `log` of `kind`.
fn one<'a>(log: &'a [Value], k: &str) -> &'a Value {
    let found = kind(log, k);
    assert_eq!(found.len(), 1, "{k}: {found:?}");
    found[0]
}

/// The line `line` refers to by its `of`.
fn of<'a>(log: &'a [Value], line: &Value) -> &'a Value {
    &log[usize::try_from(int(&line["of"])).unwrap_or(usize::MAX)]
}

/// The lines whose `of` is `line`'s seq, of `k`.
fn under<'a>(log: &'a [Value], line: &Value, k: &str) -> Vec<&'a Value> {
    log.iter()
        .filter(|l| l["kind"] == k && l["of"] == line["seq"])
        .collect()
}

/// The driver's `stop` reason and its `exit` status (none: the line is missing).
fn ended(log: &[Value]) -> (Option<String>, Option<i64>) {
    let why = kind(log, "stop")
        .first()
        .and_then(|l| l["why"].as_str().map(str::to_owned));
    let status = log
        .last()
        .filter(|l| l["kind"] == "exit")
        .map(|l| int(&l["status"]));
    (why, status)
}

/// The driver of `run` ended by itself with 0: `driver`, its journal, holds no stop and that exit.
#[track_caller]
fn assert_ended_well(run: &Run, driver: &[Value]) {
    assert_eq!(
        ended(driver),
        (None, Some(0)),
        "{driver:?}\n{}",
        driver_said(&run.out, &run.dir)
    );
}

/// What the driver left for the failure of a run that should have ended well (FLAKE-81): its exit, and the last 2000
/// characters at most of its stderr and of its refused write-out's record, which go with the run's directory; then of
/// each half of `replay.json` why the offline replay refused it, its first 2000 characters. A refused half leaves the
/// other without a journal too (C7.5), so a driver that exited 0 may be without one for the proxy's sake. Every value of
/// an environment variable of 8 characters or more in it is replaced by its variable's name; a shorter one is said as it
/// is ([`without_env_values`]).
fn driver_said(out: &Value, dir: &Path) -> String {
    let mut said = format!("driver exit: {}", out["driver_exit"]);
    for name in ["driver.stderr", "driver-invalid.json"] {
        let text = match std::fs::read(dir.join(name)) {
            Err(_) => "(absent)".to_owned(),
            Ok(bytes) if bytes.is_empty() => "(empty)".to_owned(),
            Ok(bytes) => without_env_values(&String::from_utf8_lossy(&bytes)),
        };
        let skip = text.chars().count().saturating_sub(2000);
        let tail: String = text.chars().skip(skip).collect();
        said.push_str(&format!("\n--- {name}, its end: {tail}"));
    }
    let replay = std::fs::read(dir.join("replay.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    let Some(replay) = replay else {
        return said + "\n--- replay.json: (absent or no JSON)";
    };
    for (half, report) in [("driver", &replay["driver"]), ("proxy", &replay)] {
        let verdict = &report["verdict"];
        let text = without_env_values(&format!(
            "reasons {}, verdict {verdict}, differences {}",
            verdict["reasons"], report["metamorphic"]["differences"]
        ));
        let start: String = text.chars().take(2000).collect();
        said.push_str(&format!("\n--- replay.json, the {half}'s half: {start}"));
    }
    said
}

/// `text` with the value of every environment variable (8 characters or more) replaced by the variable's name, the
/// longest first.
fn without_env_values(text: &str) -> String {
    let mut vars: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(_, value)| value.len() >= 8)
        .collect();
    vars.sort_by_key(|(_, value)| std::cmp::Reverse(value.len()));
    vars.iter().fold(text.to_owned(), |text, (name, value)| {
        text.replace(value.as_str(), &format!("<${name}>"))
    })
}

/// FLAKE-81: the driver exited 1 and left no journal, so `ended` was (None, None) and nothing else was said: why was
/// in its stderr and in driver-invalid.json, gone with the run's directory. The same end forced (the action
/// `unsealed`): the failed assertion says the driver's exit and both files.
#[test]
fn flake81_a_driver_that_left_no_journal_is_said_with_its_own_files() -> R {
    let plan =
        json!([{"size": "80x24", "steps": [step("char", Some("a")), step("backspace", None)]}]);
    let run = component("unsealed", &plan, &[], "unsealed")?;
    let driver = run.driver();
    assert_eq!(ended(&driver), (None, None), "the premise: {driver:?}");
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        assert_ended_well(&run, &driver)
    }));
    let Err(panic) = failed else {
        return Err("a driver without a journal ended well".into());
    };
    let said = panic
        .downcast_ref::<String>()
        .ok_or("the panic says no text")?;
    for want in [
        "left: (None, None)",
        "driver exit: \"1\"",
        "--- driver.stderr",
        "m4_measure tui: incomplete evidence: exit status 1",
        "--- driver-invalid.json",
        "m4_measure.write_out_invalid/1",
    ] {
        assert!(said.contains(want), "no {want:?} in:\n{said}");
    }
    assert_all_ended(&run);
    Ok(())
}

/// FLAKE-81: the driver's files are said by their end only, an absent one as absent, an environment variable's value by
/// the variable's name.
#[test]
fn flake81_the_drivers_files_are_said_by_their_end_without_environment_values() -> R {
    let dir = tempfile::tempdir()?;
    let (name, value) = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .find(|(_, value)| value.len() >= 8)
        .ok_or("no environment variable to look for")?;
    std::fs::write(
        dir.path().join("driver.stderr"),
        format!(
            "the first line\n{}\n{value}\nthe last line\n",
            "x".repeat(5000)
        ),
    )?;
    let said = driver_said(&json!({"driver_exit": "1"}), dir.path());
    for want in [
        "driver exit: \"1\"",
        "the last line",
        "--- driver-invalid.json, its end: (absent)",
    ] {
        assert!(said.contains(want), "no {want:?}");
    }
    assert!(!said.contains("the first line"), "the whole file is said");
    assert!(said.chars().count() < 2200, "{}", said.chars().count());
    // Not the value in the message: it names the variable.
    assert!(!said.contains(&value), "the value of {name} is said");
    Ok(())
}

/// The input samples of `size` the derivation gave (tui_path.input_samples).
fn samples_of<'a>(view: &'a Value, size: &str) -> Vec<&'a Value> {
    view["input"]["samples"]
        .as_array()
        .map(|a| a.iter().filter(|s| s["size"] == size).collect())
        .unwrap_or_default()
}

/// The editor row of the last frame the driver logged.
fn final_editor(log: &[Value]) -> Value {
    kind(log, "frame")
        .last()
        .map(|f| f["editor"].clone())
        .unwrap_or(Value::Null)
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
    // The run's captures replayed (A1.1): the journals of the view and the assertions (read_proxy, read_driver).
    if dir.join("proxy-calls.jsonl").exists() {
        replay(&dir, &dir.join("proxy.jsonl"))?;
    }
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

/// Every process the run started has ended and every unit is gone: the TUI, the proxy, the driver; the TUI scope's
/// cgroup holds no process right after the driver (Q3-PAR: read once, no time bound; a removed cgroup holds none) and
/// the scope is proven ended by the ledger's scope duty at close (its state at the driver's end is recorded only); the
/// socket names are restored, the ledger proved each duty ended, nothing is left in the slice or the run's root.
fn assert_all_ended(run: &Run) {
    let out = &run.out;
    let after = &out["after_driver"];
    assert_eq!(after["driver_alive"], false, "{after}");
    assert_eq!(after["proxy_alive"], false, "{after}");
    assert_ne!(after["tui_alive"], true, "{after}");
    let scope = &after["tui_scope"];
    assert_eq!(
        scope["procs"],
        json!([]),
        "the TUI's scope holds a process after the driver: {scope}"
    );
    if !scope["readback_cgroup"].is_null() {
        assert_eq!(scope["readback_cgroup"], scope["cgroup"], "{scope}");
    }
    assert_eq!(after["host_sock_restored"], true, "{after}");
    assert_eq!(after["side_sock_exists"], false, "{after}");
    let rows = out["ledger"]
        .as_array()
        .unwrap_or_else(|| panic!("no ledger rows: {out}"));
    assert!(!rows.is_empty(), "{out}");
    for row in rows {
        assert_eq!(row["ended"], true, "a duty not proven ended: {row}");
    }
    let unit = format!("{}.scope", out["tui_unit"].as_str().unwrap_or_default());
    assert!(
        rows.iter()
            .any(|r| r["kind"] == "scope" && r["identity"] == unit.as_str()),
        "no scope duty for {unit}: {rows:?}"
    );
    assert_eq!(out["slice_procs"], json!([]), "{out}");
    assert_eq!(out["closed"]["ok"], true, "{}", out["closed"]);
    assert_eq!(out["host_alive"], false);
    assert_eq!(out["left"], json!([]), "a process of the run is left");
}

/// The teardown the driver logged: the master closed (the TUI hung up), the TUI reaped (not killed), the proxy stopped
/// by its SIGTERM (exit 0) after exchanging the socket names back; the proxy's log ends before its reaped end.
fn assert_driver_teardown(run: &Run) {
    // r6 phase B: the run's own capture replays, its journal the live one (every run that reached its write-out).
    let replay = run.replay();
    let verdict = &replay["driver"]["verdict"];
    assert_eq!(verdict["valid"], true, "{verdict}");
    let driver = run.driver();
    assert_eq!(driver, lines(&run.dir.join("driver.jsonl")));
    assert_eq!(one(&driver, "hangup")["master_closed"], true, "{driver:?}");
    let tui = one(&driver, "tui_exit");
    assert!(of(&driver, tui)["pid"].is_u64(), "{tui}");
    assert_eq!(tui["killed"], false, "{tui}");
    let proxy_exit = one(&driver, "proxy_exit");
    assert_eq!(proxy_exit["exit"], 0, "{proxy_exit}");
    let proxy = run.proxy();
    assert_eq!(one(&proxy, "swap_back")["restored"], true, "{proxy:?}");
    let last = proxy.last().unwrap_or_else(|| panic!("an empty proxy log"));
    assert_eq!(
        (&last["kind"], &last["status"]),
        (&json!("exit"), &json!(0)),
        "{last}"
    );
    assert!(
        int(&last["mono_ns"]) <= int(&proxy_exit["mono_ns"]),
        "the proxy's last line after its reaped end"
    );
}

/// The frame line at a sample's visible instant: a frame of the sample's input line whose chunk (the `out` line just
/// before it) was read at the sample's read time.
fn frame_at<'a>(driver: &'a [Value], s: &Value) -> &'a Value {
    let found: Vec<&Value> = kind(driver, "frame")
        .into_iter()
        .filter(|f| f["mono_ns"] == s["visible_mono_ns"])
        .collect();
    assert_eq!(
        found.len(),
        1,
        "no single frame at the visible instant: {s} {found:?}"
    );
    let f = found[0];
    let chunk = driver[..usize::try_from(int(&f["seq"])).unwrap_or(0)]
        .iter()
        .rev()
        .find(|l| l["kind"] == "out")
        .unwrap_or_else(|| panic!("a frame with no chunk: {f}"));
    assert_eq!(chunk["read_ns"], s["read_mono_ns"], "{f} {chunk} {s}");
    f
}

/// The input line of the `k`-th input (1-based) of `size`'s phase.
fn input<'a>(driver: &'a [Value], size: &str, k: usize) -> &'a Value {
    let phase = kind(driver, "phase")
        .into_iter()
        .find(|p| p["size"] == size)
        .unwrap_or_else(|| panic!("no phase {size}"));
    under(driver, phase, "input")[k - 1]
}

/// DR1: an input's visible time is the stamp taken after the parse of the first chunk, read after the write, after
/// which the outer screen shows the expected draft with the cursor after it (DC-T10S2B-OBS O1, O2): never the write's
/// return, a sleep or the chunk's read time. Output held back for 800 ms makes the effect reach the PTY master only
/// after its TCOON instant. One size only: the input verdict is OBSERVATION_INVALID (a size's sent ids missing).
#[test]
fn t10s2_driver_input_sample_is_closed_loop_on_the_outer_clock() -> R {
    let plan = json!([{"size": "80x24", "steps": [{"key": "char", "text": "q", "hold_ms": 800}]}]);
    let run = component("dr1", &plan, &[], "none")?;
    let driver = run.driver();
    assert_ended_well(&run, &driver);
    let view = run.view("dr1", true)?;
    assert_eq!(view["model"]["invalid"], json!([]), "{}", view["model"]);
    let samples = samples_of(&view, "80x24");
    assert_eq!(samples.len(), 1, "{samples:?}");
    let s = samples[0];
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
    // The timer is the driver (pid, integer start time), never the renderer; it is the log's first line.
    let ready = &run.out["ready"]["driver"];
    assert_eq!(s["timer"], *ready);
    assert!(ready["start_time"].is_u64());
    let begin = &driver[0];
    assert_eq!(
        (&begin["kind"], &begin["pid"], &begin["start_time"]),
        (&json!("begin"), &ready["pid"], &ready["start_time"])
    );
    assert_ne!(s["timer"]["pid"], run.out["tui_readback"]["tui"]["pid"]);
    // The frame line at the visible instant is this input's, read at the sample's read time (O1: the chunk's read
    // and parse stamps are separate lines' facts), its cursor after the draft.
    let f = frame_at(&driver, s);
    assert_eq!(of(&driver, f), input(&driver, "80x24", 1), "{f}");
    assert_eq!(f["cursor"], json!([22, 3]), "{f}");
    // R-114: the sample names its start reader, the timer: start_identity accepts it.
    assert_eq!(s["start_reader"], *ready);
    assert_eq!(view["start_identity"]["status"], "PASS", "{view}");
    assert_eq!(view["input"]["sent"], json!({"80x24": ["80x24/1"]}));
    // R-508: the real run's input verdict, consuming the converter's sent and samples.
    assert_eq!(
        (
            &view["input_verdict"]["status"],
            &view["input_verdict"]["reason"]
        ),
        (&json!("FAIL"), &json!("OBSERVATION_INVALID")),
        "{}",
        view["input_verdict"]
    );
    for log in [&driver, &run.proxy()] {
        let c = &log[0];
        assert!(c["boot_id"].is_string() && c["time_ns"].is_string(), "{c}");
    }
    assert_eq!(
        view["model"]["boot"],
        json!([driver[0]["boot_id"], driver[0]["time_ns"]])
    );
    assert_all_ended(&run);
    Ok(())
}

/// DR2: a resize sample starts just before the TIOCSWINSZ and ends at the first completed frame of the new size read
/// from the master (DC-T10S2B-OBS O3: the top bar's and the status line's fixed text, the editor row, the cursor after
/// the prompt, in one parsed state), never at the ioctl's return or at a chunk that only starts the frame. R-508: the
/// complete real run (every sent id seen at both sizes) is SAMPLE_COUNT, never a PASS below 1000 samples a size.
#[test]
fn t10s2_driver_resize_sample_ends_at_the_first_frame_of_the_new_size() -> R {
    let plan = json!([{"size": "80x24", "steps": []},
                      {"size": "180x40", "resize_hold_ms": 800, "steps": [step("char", Some("r"))]}]);
    let run = component("dr2", &plan, &[], "none")?;
    let driver = run.driver();
    assert_ended_well(&run, &driver);
    let view = run.view("dr2", true)?;
    let samples = samples_of(&view, "180x40");
    let resize = *samples
        .iter()
        .find(|s| s["id"] == "180x40/1")
        .unwrap_or_else(|| panic!("no resize sample: {view}"));
    assert_eq!(resize["input"], "resize");
    let hold = run.hold("180x40/1");
    assert!(
        int(&resize["visible_mono_ns"]) >= int(&hold["released_mono_ns"]),
        "the resize sample ended before the new size's frame could be read: {resize} {hold}"
    );
    // O3: the sample is the first frame of the new size whose cursor is back on the new editor row after the resume,
    // at its visible instant; no earlier frame after the resume had it.
    let frames = kind(&driver, "frame");
    let first = frames
        .iter()
        .find(|f| {
            f["size"] == "180x40"
                && f["cursor"] == json!([38, 2])
                && int(&f["mono_ns"]) >= int(&hold["released_mono_ns"])
        })
        .unwrap_or_else(|| panic!("no completed 180x40 frame after the resume: {frames:?}"));
    assert_eq!(*first, frame_at(&driver, resize), "{resize}");
    // The key after the resize is drawn at the new size's editor row.
    assert!(
        samples
            .iter()
            .any(|s| s["id"] == "180x40/2" && s["expected"] == "> r"),
        "{samples:?}"
    );
    assert_eq!(final_editor(&driver), "> r");
    // R-504: frames are indexed over the whole round: the samples' frame indices increase across both sizes.
    let index: Vec<i64> = view["input"]["samples"]
        .as_array()
        .map(|a| a.iter().map(|s| int(&s["frame_index"])).collect())
        .unwrap_or_default();
    assert!(
        index.windows(2).all(|w| w[0] < w[1]) && index[0] > 1,
        "{index:?}"
    );
    assert_eq!(
        view["input"]["sent"],
        json!({"80x24": [], "180x40": ["180x40/1", "180x40/2"]})
    );
    assert_eq!(
        view["input_verdict"]["reason"], "SAMPLE_COUNT",
        "{}",
        view["input_verdict"]
    );
    // R-508: the real run's cache verdict: the small project's TUI reads no body page (CACHE_UNOBSERVED, never PASS).
    assert_eq!(
        (&view["cache"]["reason"], &view["cache"]["what"]),
        (&json!("CACHE_UNOBSERVED"), &json!("no body page")),
        "{}",
        view["cache"]
    );
    assert_all_ended(&run);
    Ok(())
}

/// DR3: an input whose effect does not show within its bound is sent, not seen, and never sent again: the next input
/// starts from the draft the screen shows. R-508: the real run with this lost sample is SAMPLE_LOST at its size (the
/// plan measures both sizes, the first ending with an empty draft as a resize needs, so the verdict reaches the
/// comparison of sent and seen ids).
#[test]
fn t10s2_driver_an_input_whose_effect_never_shows_is_sent_not_seen() -> R {
    let plan = json!([{"size": "80x24", "steps": [{"key": "char", "text": "a", "hold_ms": 2500}, step("char", Some("b")),
                                                  step("backspace", None), step("backspace", None)]},
                      {"size": "180x40", "steps": []}]);
    let run = component("dr3", &plan, &["--bound-ms", "1000"], "none")?;
    let driver = run.driver();
    assert_ended_well(&run, &driver);
    let view = run.view("dr3", true)?;
    assert_eq!(
        view["input"]["sent"]["80x24"],
        json!(["80x24/1", "80x24/2", "80x24/3", "80x24/4"])
    );
    let first = input(&driver, "80x24", 1);
    assert_eq!(under(&driver, first, "timeout").len(), 1, "{driver:?}");
    let samples = samples_of(&view, "80x24");
    assert!(
        samples.iter().all(|s| s["id"] != "80x24/1"),
        "an unseen input has no sample"
    );
    let second = samples
        .iter()
        .find(|s| s["id"] == "80x24/2" && s["expected"] == "> ab")
        .unwrap_or_else(|| panic!("{samples:?}"));
    assert_eq!(
        frame_at(&driver, second)["editor"],
        "> ab",
        "the key was typed once"
    );
    let verdict = &view["input_verdict"];
    assert_eq!(
        (&verdict["reason"], &verdict["size"], &verdict["missing"]),
        (&json!("SAMPLE_LOST"), &json!("80x24"), &json!(1)),
        "{verdict}"
    );
    assert_all_ended(&run);
    Ok(())
}

/// DR4: the editor row must EQUAL the expected draft: a key the TUI took twice shows `> abb`, which contains the
/// expected `> ab` but is a mismatch, so the input is never counted seen. DC-T10S2B-OBS O2: the chain check after the
/// input (whether its first chunk showed `> ab` or not) finds `> abb`, the run is OBSERVATION_INVALID (the model names
/// the failed check's line) and the driver stops.
#[test]
fn t10s2_driver_a_doubled_key_is_seen_as_a_mismatch_not_a_pass() -> R {
    let plan = json!([{"size": "80x24", "steps": [step("char", Some("a")),
                                                  {"key": "char", "text": "b", "double": true}]}]);
    let run = component("dr4", &plan, &["--bound-ms", "1500"], "none")?;
    assert_eq!(run.out["driver_exit"], "1", "{}", run.out);
    let driver = run.driver();
    let (why, status) = ended(&driver);
    assert!(
        why.as_deref()
            .is_some_and(|e| e.starts_with("observation_invalid")),
        "{why:?}"
    );
    assert_eq!(status, Some(1));
    let one_ = input(&driver, "80x24", 1);
    let outcome = kind(&driver, "outcome")
        .into_iter()
        .find(|o| of(&driver, of(&driver, o)) == one_)
        .unwrap_or_else(|| panic!("no outcome of 80x24/1"));
    assert_eq!(outcome["status"], "seen");
    let failed: Vec<&Value> = kind(&driver, "check")
        .into_iter()
        .filter(|c| c["ok"] == false)
        .collect();
    assert_eq!(failed.len(), 1, "{driver:?}");
    let after = of(&driver, failed[0]);
    assert_eq!(after, input(&driver, "80x24", 2), "{}", failed[0]);
    assert_eq!(after["expected"], "> ab");
    assert_eq!(final_editor(&driver), "> abb");
    let view = run.view("dr4", false)?;
    let invalid = view["model"]["invalid"].to_string();
    assert!(
        invalid.contains(&format!("driver line {} (check)", failed[0]["seq"])),
        "{invalid}"
    );
    assert_eq!(view["input_verdict"]["reason"], "OBSERVATION_INVALID");
    assert_all_ended(&run);
    Ok(())
}

/// The t10-block scenario over a real chain (after [`BOUND`]; argv: repo root hoh exe; m4measure_t10), by the code of the
/// million-event round (tui_setup.py, tui_round.py `drive`, the scripted agents): a debug host on a small prepared project
/// with one 5 MiB Tool block, the driver's reaches in Focus and Workspace, a burst of events with 40 paced inputs at each
/// size and an idle window of 1 s.
const BLOCK: &str = include_str!("m4measure_t10/component.py");

/// What [`BLOCK`] says of one session with `inputs` a size on a block of `bytes`, its idle window `idle_s` seconds.
fn block(inputs: u32, bytes: u64, idle_s: &str) -> R<Value> {
    small_project(BLOCK, &[&inputs.to_string(), &bytes.to_string(), idle_s])
}

/// What `script` (after [`BOUND`]; argv: repo root hoh exe and `args`; m4measure_t10) says of its session on a small project.
fn small_project(script: &str, args: &[&str]) -> R<Value> {
    small_project_in(&std::env::temp_dir(), script, args)
}

/// [`small_project`] on the target's disk, as the round's is: a commit's flush is most of the time the host holds its writer
/// (in the block a median of 19 ms of the holds from 3 ms on; on a tmpfs about 3 ms).
fn small_project_on_disk(script: &str, args: &[&str]) -> R<Value> {
    small_project_in(Path::new(env!("CARGO_TARGET_TMPDIR")), script, args)
}

fn small_project_in(dir: &Path, script: &str, args: &[&str]) -> R<Value> {
    let _one = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::Builder::new()
        .prefix("m4t10s2c-")
        .tempdir_in(dir)?;
    let output = Command::new("python3")
        .arg("-c")
        .arg(format!("{BOUND}{script}"))
        .arg(repository())
        .arg(root.path())
        .arg(env!("CARGO_BIN_EXE_hoh"))
        .arg(example()?)
        .args(args)
        .env(
            "PYTHONPATH",
            repository().join("crates/hoh-app/tests/m4measure_t10"),
        )
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::null())
        .output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    println!("{stdout}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{}", without_env_values(&stderr));
    Ok(serde_json::from_str(
        stdout.lines().last().ok_or("no record")?,
    )?)
}

/// S2-C C1 (plan 5.2): over one attach to a real host on a real PTY, every marker is reached in both views by search, the
/// first and the last by Home and End too; a round trip of pages and an edit under committed events keep the place; the
/// inputs of a size run inside its bounded burst on their schedule, and the run's bound replay gives the same lines. The
/// time of the 5 MiB block says nothing of the 100 MiB one.
#[test]
fn t10s2c_reaches_in_workspace_and_focus_on_a_real_pty() -> R {
    let out = block(40, 5 << 20, "1.0")?;
    // The run: complete, bound, and nothing of it left.
    for (key, want) in [
        ("said", json!([])),
        ("errors", json!([])),
        ("stops", json!([])),
        ("problems", json!([])),
        ("exit", json!(0)),
    ] {
        assert_eq!(out[key], want, "{key}: {out}");
    }
    let resources = out["resources"].as_array().ok_or("no resources")?;
    for kind in ["host", "events", "unit", "run", "scope", "rss-sampler"] {
        assert!(resources.iter().any(|r| r["kind"] == kind), "{kind}: {out}");
    }
    assert!(resources.iter().all(|r| r["ended"] == true), "{out}");
    let run = out["facts"]["run"]["run_id"].as_str().ok_or("no Run")?;
    assert_eq!(out["states"][run], "CANCELLED", "{out}");
    // Nothing of the round is left where all of it lived; its cancellation went cleanly; the driver put the socket back.
    assert_eq!(out["slice"], json!(["empty", "empty"]), "{out}");
    // The private manager is the one child of the round's process, before it and after: no command of its own is left.
    let children = out["children"].as_array().ok_or("no children")?;
    assert_eq!(children.len(), 2, "{out}");
    assert_eq!(children[0].as_array().map(Vec::len), Some(1), "{out}");
    assert_eq!(children[0], children[1], "{out}");
    // Every answer of its stops (a client that ended late has it stopped again), and no error of one.
    let cancelled = json!({"ok": true, "errors": 0, "states": {run: "CANCELLED"}});
    let cancel = out["cancel"].as_array().ok_or("no cancellation")?;
    assert_eq!(cancel.len(), 1, "{out}");
    let stops = cancel[0].as_object().ok_or("no stop")?;
    assert!(stops.contains_key("stop"), "{out}");
    for (stop, said) in stops {
        assert!(["stop", "restop"].contains(&stop.as_str()), "{stop}: {out}");
        assert_eq!(*said, cancelled, "{stop}: {out}");
    }
    // The real host's stop says that it ended, each time it was asked: the round fails without it.
    let hosts = out["host_stops"].as_array().ok_or("no host")?;
    assert_eq!(hosts.len(), 1, "{out}");
    let said = hosts[0].as_object().ok_or("no stop")?;
    assert!(
        said.contains_key("stop") && said.values().all(|ok| *ok == true),
        "{out}"
    );
    assert!(out["socket"]["host.sock"].is_array(), "{out}");
    assert_eq!(out["socket"]["m4px.sock"], Value::Null, "{out}");
    // Both clauses on the converters' facts, every view and way named.
    assert_eq!(
        out["marker_clause"],
        json!({"status": "PASS", "early": 0, "foreign": 0, "reached": [
            "first/focus/page", "first/focus/search", "first/workspace/page", "first/workspace/search",
            "last/focus/page", "last/focus/search", "last/workspace/page", "last/workspace/search",
            "middle/focus/search", "middle/workspace/search"]}),
    );
    assert_eq!(out["anchor_clause"]["status"], "PASS", "{out}");
    // The searches at the second size have their own hits (Q6: per size).
    let wide: Vec<&Value> = out["markers"]["reaches"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["size"] == "180x40" && r["via"] == "search")
        .map(|r| &r["marker"])
        .collect();
    assert_eq!(wide, ["middle", "last"]);
    // The paced inputs: all sent, each at or after its slot, inside the load; a reach is no sample.
    for (k, size) in ["80x24", "180x40"].into_iter().enumerate() {
        let pace = &out["pace"]["sizes"][k];
        assert_eq!(pace["size"], size, "{pace}");
        assert_eq!(pace["inputs"], 40, "{pace}");
        let late = pace["late_ns"].as_array().ok_or("no lateness")?;
        assert!(late.iter().all(|ns| int(ns) >= 0), "{pace}");
        assert!(int(&pace["events"]) >= 20, "{pace}");
        // The load as the proxy forwarded it: from before the first one until after the last one's answer, its longest hole
        // measured. How long a hole may be is the clause's to judge in a formal run, not a loaded debug build's.
        let (before, after) = (int(&pace["before_mono_ns"]), int(&pace["after_mono_ns"]));
        assert!(
            0 < before && before + int(&pace["span_ns"]) <= after,
            "{pace}"
        );
        assert!(int(&pace["max_gap_ns"]) > 0, "{pace}");
    }
    assert_ne!(out["pace_clause"]["reason"], "LOAD_NOT_COVERING", "{out}");
    assert_ne!(out["pace_clause"]["reason"], "OBSERVATION_INVALID", "{out}");
    assert_eq!(
        out["sampled"],
        json!([
            "ask",
            "find",
            "paced_erase",
            "paced_page",
            "paced_scope",
            "paced_type",
            "query",
            "resize"
        ])
    );
    assert_eq!(out["corruptions"]["survived"], json!([]), "{out}");
    assert!(int(&out["corruptions"]["total"]) > 0, "{out}");
    // Each burst came whole and was signalled from its third event on; its run of the load is its own.
    for (k, n) in [(0, 1), (1, 2)] {
        let burst = &out["bursts"][k];
        assert_eq!(burst["events"], burst["asked"]["events"], "{burst}");
        assert!(
            int(&burst["first_mono_ns"]) < int(&burst["last_mono_ns"]),
            "{burst}"
        );
        assert_eq!(out["load_runs"][k]["ident"]["burst"], n, "{out}");
    }
    // T10S3P1-R-102: the raw side files of the event clause, each bound before it was judged.
    let bound = out["events"]["bytes"].as_object().ok_or("no side files")?;
    let names: Vec<&String> = bound.keys().collect();
    assert_eq!(
        names,
        [
            "event-proc.jsonl",
            "event-stream.jsonl",
            "record.json",
            "t10-load-1.json",
            "t10-load-2.json",
            "t10-load.jsonl"
        ]
    );
    assert!(bound.values().all(|bytes| int(bytes) > 0), "{out}");
    // The idle window (plan 3.6): the load's Attempt ended, then no input between two reads of the ready index; the sampler
    // read both processes on the driver's clock until its stop. 1 s is no idle window of the formal round, and the clause
    // says so: that is all it says against this one.
    let windows = &out["windows"];
    assert_eq!(windows["status"], "PASS", "{windows} {}", out["idle"]);
    assert_eq!(windows["windows"][0]["phase"], "active");
    let (from, to) = (
        int(&windows["windows"][1]["start_mono_ns"]),
        int(&windows["windows"][1]["end_mono_ns"]),
    );
    assert!(to - from >= 1_000_000_000, "{windows}");
    assert!(int(&out["ticks"]) > 10, "{out}");
    assert_eq!(out["sampled_by"]["ended_by"], "stop", "{out}");
    assert_eq!(out["sampled_by"]["errors"], json!([]), "{out}");
    assert_eq!(out["judged"]["rss"]["reason"], "RSS_WINDOW", "{out}");
    assert_eq!(out["judged"]["markers"], out["marker_clause"]);
    assert_eq!(out["judged"]["anchors"], out["anchor_clause"]);
    assert!(int(&out["judged"]["cache"]["search"]["requests"]) > 0);
    let paced = &out["judged"]["input"]["paced"]["180x40"];
    assert_eq!(paced["inputs"], 40, "{paced}");
    // S3-A R1, R2: the stream, the status field and the two agents are in order, and every event of both loads was seen on a
    // frame of its size. 400 events are no 1000, and that is all the clause says against them.
    let event = &out["judged"]["event"];
    assert_eq!(event["reason"], "SAMPLE_COUNT", "{event}");
    events_shown(event, &out["event_states"])?;
    Ok(())
}

/// What the component row has to have shown of its events (`states`: component.py `states`), or what it has not: every line
/// of each size's load on a frame of that size, and the status field going on with the load: its first line, and the one at
/// each quarter, on a frame that was read before the line a quarter later was made, 2.5 s after it. A field that stands still
/// for longer fails; how many frames a second a busy machine draws is no state (FLAKE-123), and what a slow one costs is the
/// event p95's to judge.
fn events_shown(event: &Value, states: &Value) -> Result<(), String> {
    for size in ["80x24", "180x40"] {
        let measured = &event["measured"][size];
        if measured["sent"] != 400
            || event["counts"][size] != 400
            || int(&measured["read_p95_ns"]) <= 0
        {
            return Err(format!("{size}: not every event was shown: {event}"));
        }
        let rows: Vec<[Option<i64>; 3]> = serde_json::from_value(states[size].clone())
            .map_err(|error| format!("{size}: no states: {error}"))?;
        let ks: Vec<Option<i64>> = rows.iter().map(|row| row[0]).collect();
        if ks != [1, 100, 200, 300, 400].map(Some) {
            return Err(format!("{size}: not the load's own lines: {states}"));
        }
        for (i, [k, emit, read]) in rows.iter().enumerate() {
            let next = rows.get(i + 1).and_then(|row| row[1]);
            if read.is_none() || read <= emit || next.is_some_and(|next| *read >= Some(next)) {
                return Err(format!(
                    "{size}: line {k:?} was not shown in time: {states}"
                ));
            }
        }
    }
    Ok(())
}

/// FLAKE-123: on a busy machine the row had every one of its 400 events a size on 83 and 100 frames, and failed for the
/// number of frames alone (the record of 2026-12-26, s3a-p1fix1/slot1.reach.log). What must have been shown decides.
#[test]
fn t10s3a_f2_the_events_shown_are_judged_by_their_states_not_by_a_count_of_frames() {
    let event = |shown: i64, frames: [i64; 2]| {
        json!({"counts": {"80x24": 400, "180x40": shown}, "measured": {
            "80x24": {"sent": 400, "late_at_source_ns": 9_034_125, "frames": frames[0], "read_p95_ns": 373_766_205},
            "180x40": {"sent": 400, "late_at_source_ns": 7_435_046, "frames": frames[1], "read_p95_ns": 130_388_421}}})
    };
    // [k, its emit, when the first frame that names line k or a later one was read]: `held` lines waited until `until`.
    let states = |held: &[i64], until: i64| {
        let rows = |held: &[i64]| -> Vec<Value> {
            [1, 100, 200, 300, 400]
                .map(|k| {
                    let emit = 1_000_000_000 + (k - 1) * 25_000_000;
                    let read = if held.contains(&k) {
                        until
                    } else {
                        emit + 130_000_000
                    };
                    json!([k, emit, read])
                })
                .to_vec()
        };
        json!({"80x24": rows(&[]), "180x40": rows(held)})
    };
    let said = events_shown(&event(400, [83, 100]), &states(&[], 0));
    assert_eq!(said, Ok(()), "every event was shown, in time and in order");
    // The field that stood still for the whole burst, or from its first line on, and then named the last one.
    let end = 1_000_000_000 + 400 * 25_000_000;
    for held in [&[1, 100, 200, 300, 400][..], &[100, 200, 300], &[300]] {
        let said = events_shown(&event(400, [120, 120]), &states(held, end));
        assert!(said.is_err(), "a field that stood still over {held:?}");
    }
    assert!(events_shown(&event(399, [120, 120]), &states(&[], 0)).is_err());
    let mut last = states(&[], 0);
    last["180x40"][4][2] = Value::Null;
    assert!(events_shown(&event(400, [120, 120]), &last).is_err());
    last["180x40"] = json!([]);
    assert!(events_shown(&event(400, [120, 120]), &last).is_err());
}

/// S2C1-R2, a record and no verdict: the round's session at its own sizes (100 MiB, 1000 inputs a size, 10.5 s idle) on a small
/// project, to see before the formal run whether the inputs' lateness fits the 2.5 s the burst outlasts them by. Written
/// under `HOH_M4T10_RECORD` when it is set.
#[test]
#[ignore = "the lead's record-only probe of the round's sizes (S2C1-R2): release build, alone on the machine, some minutes"]
fn t10s2c_the_rounds_sizes_on_a_small_project_are_recorded() -> R {
    let out = block(1000, 100 << 20, "10.5")?;
    if let Some(record) = std::env::var_os("HOH_M4T10_RECORD") {
        std::fs::write(
            Path::new(&record).join("t10-block-1000.json"),
            serde_json::to_vec_pretty(&out)?,
        )?;
    }
    let judged = &out["judged"];
    println!("paced: {}", judged["input"]["paced"]);
    println!("pace: {}", judged["input"]["pace"]);
    println!("event: {}", judged["event"]);
    println!("rss: {}", judged["rss"]);
    println!("cache: {}", judged["cache"]);
    assert_eq!(out["exit"], 0, "the driver's exit");
    assert_eq!(out["invalid"], "()", "the run is not bound");
    assert_eq!(out["problems"], json!([]));
    for size in ["80x24", "180x40"] {
        assert_eq!(judged["input"]["paced"][size]["inputs"], 1000, "{size}");
    }
    for size in ["80x24", "180x40"] {
        assert_eq!(judged["event"]["sizes"][size]["count"], 1300, "{size}");
        assert_eq!(judged["event"]["measured"][size]["sent"], 1300, "{size}");
    }
    assert_eq!(judged["event"]["resize"]["messages"], 40);
    assert_eq!(judged["event"]["resize"]["status"], "PASS");
    assert!(int(&judged["anchors"]["scroll_ns"]) >= 60_000_000_000);
    assert_eq!(judged["input"]["commands"], 0);
    assert_eq!(out["facts"]["block"]["verified_bytes"], 100 << 20);
    Ok(())
}

/// The eight detaches of S3-A R4 (after [`BOUND`]; argv: repo root hoh exe bytes keep).
const DETACH: &str = include_str!("m4measure_t10/detach.py");

/// S3-A R4, a record and no verdict: the eight detaches inside the round's own block (100 MiB) on a small project. Written
/// under `HOH_M4T10_RECORD` when it is set.
#[test]
#[ignore = "the lead's record-only probe of the eight detaches (S3-A R4): release build, some minutes"]
fn t10s3a_the_eight_detaches_on_a_small_project_are_recorded() -> R {
    let own = tempfile::Builder::new().prefix("m4t10s3a-").tempdir()?;
    let keep = std::env::var_os("HOH_M4T10_RECORD").map_or(own.path().to_owned(), PathBuf::from);
    let at = keep.to_str().ok_or("a path")?;
    let out = small_project_on_disk(DETACH, &[&(100u64 << 20).to_string(), at])?;
    std::fs::write(keep.join("detach.json"), serde_json::to_vec_pretty(&out)?)?;
    println!("detach: {out}");
    assert_eq!(out["failure"], Value::Null, "{}", out["said"]);
    detach_records_are_sealed(&keep.join("detach/1"))
}

/// Every edit (m4measure_sweep) of what only a detach writes, its three calls and its four lines, on one real run: the
/// replay refuses it, or it is the call's own stamps, which no line has.
fn detach_records_are_sealed(dir: &Path) -> R {
    const STAMPS: &[m4measure_sweep::Equivalent] = &[
        ("*", "ns", "the call's own stamp between its neighbours'"),
        ("*", "pre", "the clock before the call: in no line"),
    ];
    const KINDS: [&str; 7] = [
        "arm", "edge", "leave", "enter", "entered", "restore", "left",
    ];
    let cap = Capture {
        name: "a detach",
        dir: dir.to_owned(),
        calls: "driver-calls.jsonl",
        half: Half::Driver,
    };
    let recs = lines(&dir.join(cap.calls));
    let kind = |r: &Value| {
        let name = if r["k"] == "line" { "jk" } else { "k" };
        r[name].as_str().unwrap_or_default().to_owned()
    };
    let (mut edits, _) = all_edits(&recs, STAMPS, 1)?;
    edits.retain(|e| KINDS.contains(&kind(&recs[e.at]).as_str()));
    for k in KINDS {
        assert!(edits.iter().any(|e| kind(&recs[e.at]) == k), "no {k}");
    }
    let found = verdicts(&cap, &edits, &example()?)?;
    let refused = found.iter().filter(|v| **v == Verdict::Refused).count();
    println!(
        "a detach's records: {} edits, {refused} refused",
        edits.len()
    );
    let open: Vec<String> = edits
        .iter()
        .zip(&found)
        .filter_map(|(e, v)| match v {
            Verdict::Open(why) => Some(format!("{}: {why}", e.what)),
            _ => None,
        })
        .collect();
    assert!(open.is_empty(), "{}", open.join("\n"));
    Ok(())
}

/// The rows of tests/m4measure_t10 that are Rust.
mod m4measure_t10 {
    mod slow;
}

/// The round's own session and record (tui_round.py) on a small project, the eight detaches in it (after [`BOUND`]; argv: repo
/// root hoh exe bytes inputs, then what is done to the eight).
const ROUND: &str = include_str!("m4measure_t10/round.py");

/// What [`ROUND`] says of one round with 40 inputs a size on the 100 MiB block, written under `HOH_M4T10_RECORD` when it is set.
fn round(eight: &str) -> R<Value> {
    let inputs = if matches!(eight, "keys" | "control") {
        "1000"
    } else {
        "40"
    };
    let out = small_project_on_disk(ROUND, &[&(100u64 << 20).to_string(), inputs, eight])?;
    if let Some(record) = std::env::var_os("HOH_M4T10_RECORD") {
        let to = Path::new(&record).join(format!("round-{eight}.json"));
        std::fs::write(to, serde_json::to_vec_pretty(&out)?)?;
    }
    assert_eq!(out["problems"], json!([]), "{out}");
    assert_eq!(out["slice"], "empty", "{out}");
    let resources = out["resources"].as_array().ok_or("no resources")?;
    assert!(resources.iter().all(|r| r["ended"] == true), "{out}");
    // Whatever became of the eight, the main attach finds nothing of them, and the names of the socket as they were.
    let before = &out["before_main"];
    for nothing in ["alive", "units", "left"] {
        assert_eq!(before[nothing], json!([]), "{nothing}: {before}");
    }
    assert_eq!(before["socket"]["m4px.sock"], Value::Null, "{before}");
    if eight != "without" {
        assert_eq!(before["socket"], before["of_host"], "{before}");
    }
    // It then runs to its end, and the sampler of the host and its TUI takes its first tick in its first slot.
    assert_eq!(out["rss"]["first"]["slot"], 0, "{out}");
    let record = &out["record"];
    assert_eq!(record["failures"], json!([]), "{record}");
    for clause in ["markers", "anchors", "cache"] {
        assert_eq!(record["clauses"][clause]["status"], "PASS", "{record}");
    }
    // The record's decision is on published bytes, each named by its digest.
    for (name, sha256) in out["published"].as_object().ok_or("no files")? {
        assert_eq!(out["files"][name], *sha256, "{name}");
    }
    Ok(out)
}

/// S3-A R5. The same release round on a small approved project, including R4's eight. A control keeps
/// the previous reader plan. Neither run is a measurement of the million-event fixture.
#[test]
#[ignore = "release component with two full bursts, in the test slot"]
fn t10s3a_key_boundaries_on_the_small_project() -> R {
    let out = round("keys")?;
    assert_eq!(out["held"], false);
    assert_eq!(out["focus"].as_array().map(Vec::len), Some(7));
    let clauses = &out["record"]["clauses"];
    let keys = &clauses["keys"];
    assert_eq!(keys["status"], "PASS", "{keys}");
    assert_eq!(keys["joins"], 1);
    for size in ["80x24", "180x40"] {
        let row = &keys["sizes"][size];
        assert_eq!(row["tools"], json!({"started":434, "completed":433}));
        assert_eq!(row["decisions"], 1);
        assert_eq!(clauses["input"]["paced"][size]["inputs"], 1000);
        assert_eq!(clauses["input"]["paced"][size]["timeouts"], 0);
    }
    Ok(())
}

#[test]
#[ignore = "control for the R5 release component, in the test slot"]
fn t10s3a_small_project_without_key_stimuli() -> R {
    let out = round("control")?;
    assert_eq!(out["focus"].as_array().map(Vec::len), Some(7));
    for size in ["80x24", "180x40"] {
        let paced = &out["record"]["clauses"]["input"]["paced"][size];
        assert_eq!(paced["inputs"], 1000);
        assert_eq!(paced["timeouts"], 0);
    }
    Ok(())
}

/// S3-A R4, the whole chain: the round's eight detaches inside its block, judged with the round's other clauses.
#[test]
#[ignore = "the lead's round on a small project (S3-A R4): release build, some minutes"]
fn t10s3a_the_round_judges_its_eight_detaches_on_a_small_project() -> R {
    let out = round("all")?;
    let detach = &out["record"]["detach"];
    println!("detach: {detach}");
    println!("seconds: {}", out["record"]["seconds"]);
    assert_eq!(detach["status"], "PASS", "{detach}");
    assert_eq!(detach["samples"], 8, "{detach}");
    assert!(out["record"]["clocks"]["lock_poller"].is_object(), "{out}");
    // T10S3P3-R-110: the lock poller lives for the eight alone: its end was read before the main attach started.
    assert_eq!(out["before_main"]["poller"], json!([true]), "{out}");
    let poller = int(&out["detach"]["poller_ended_mono_ns"]);
    let main = int(&out["main_attach_mono_ns"]);
    assert!(0 < poller && poller < main, "{poller} {main}");
    // T10S3P3-R-111, R-200, R-301: the block's author waited for the eight and went on once the round let it go, 5 s or more
    // before it would have by itself.
    let author = out["detach"]["author"].as_array().ok_or("no author")?;
    assert!(!author.is_empty(), "{out}");
    let let_go = int(&out["detach"]["let_go_mono_ns"]);
    for wait in author {
        let margin = int(&wait["end_mono_ns"]) - let_go;
        println!("the author's margin: {margin} ns");
        assert_eq!(wait["how"], "released", "{out}");
        assert!(let_go <= int(&wait["let_go_mono_ns"]), "{out}");
        assert!(margin >= 5_000_000_000, "{out}");
    }
    Ok(())
}

/// S3-A R4: one attach of the eight that fails fails that decision alone; nothing of the other seven is left, and the main
/// attach is as it is without them.
#[test]
#[ignore = "the lead's round on a small project (S3-A R4): release build, some minutes"]
fn t10s3a_one_failed_attach_of_the_eight_fails_their_decision_alone() -> R {
    let out = round("fifth")?;
    let detach = &out["record"]["detach"];
    println!("detach: {detach}");
    println!("seconds: {}", out["record"]["seconds"]);
    assert_eq!(detach["status"], "FAIL", "{detach}");
    assert_eq!(detach["reason"], "DETACH_NOT_MADE", "{detach}");
    Ok(())
}

/// The same round with none of the eight: what the main attach and the host's memory are without them.
#[test]
#[ignore = "the lead's round on a small project (S3-A R4): release build, some minutes"]
fn t10s3a_the_round_without_the_eight_is_the_measure_of_them() -> R {
    let out = round("without")?;
    println!("seconds: {}", out["record"]["seconds"]);
    println!("rss: {}", out["rss"]);
    Ok(())
}

/// S2C1-R1: the product takes a repeated native id once, so every run of the load has its own: `--load-id`'s. Without it a
/// line is the SSE load's, as before.
#[test]
fn t10s2c_a_load_run_has_the_message_ids_of_its_argument() -> R {
    let dir = tempfile::Builder::new().prefix("m4t10s2c-").tempdir()?;
    let load = |id: Option<&str>| -> R<Vec<Value>> {
        let mut run = Command::new(example()?);
        run.args(["agent", "--mode", "load", "--rate", "200", "--count", "3"])
            .args(["--bytes", "64", "--session", "s1", "--ident", "{}"])
            .arg("--record")
            .arg(dir.path().join("load.jsonl"));
        if let Some(id) = id {
            run.args(["--load-id", id]);
        }
        let out = run.stdin(Stdio::null()).output()?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
        }
        let lines = String::from_utf8(out.stdout)?;
        Ok(lines
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?)
    };
    // The native ids of the three lines of a run: a tool call, its result, a text.
    let ids = |lines: &[Value]| {
        json!([
            lines[0]["uuid"],
            lines[0]["message"]["id"],
            lines[0]["message"]["content"][0]["id"],
            lines[1]["uuid"],
            lines[1]["message"]["content"][0]["tool_use_id"],
            lines[2]["uuid"],
            lines[2]["message"]["id"],
        ])
    };
    let want = |uuid: &str, id: &str| {
        json!([
            format!("{uuid}-4000-8000-000000000001"),
            format!("msg_m4_{id}1"),
            format!("toolu_m4_{id}1"),
            format!("{uuid}-4000-8000-000000000002"),
            format!("toolu_m4_{id}1"),
            format!("{uuid}-4000-8000-000000000003"),
            format!("msg_m4_{id}3"),
        ])
    };
    assert_eq!(ids(&load(None)?), want("00000000-0000", ""));
    assert_eq!(ids(&load(Some("1"))?), want("00000000-0001", "1_"));
    assert_eq!(ids(&load(Some("2"))?), want("00000000-0002", "2_"));
    // Not the default's own id, and no other word for one.
    for refused in ["0", "10000", "-1", "two", ""] {
        assert!(load(Some(refused)).is_err(), "--load-id {refused:?}");
    }
    Ok(())
}

/// A run of the load waiting for its release, five lines at 200 a second: the process and its own record.
fn waiting_load(dir: &Path) -> R<(std::process::Child, Value)> {
    let at = |name: &str| dir.join(name);
    let run = Command::new(example()?)
        .args(["agent", "--mode", "load", "--rate", "200", "--count", "5"])
        .args(["--bytes", "64", "--session", "s1", "--load-id", "1"])
        .args(["--ident", "{\"burst\": 1}", "--record"])
        .arg(at("load.jsonl"))
        .arg("--release")
        .arg(at("release"))
        .arg("--ledger")
        .arg(at("ledger"))
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(at("out"))?)
        .stderr(std::fs::File::create(at("err"))?)
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let text = std::fs::read_to_string(at("load.jsonl")).unwrap_or_default();
        if text.ends_with('\n') {
            return Ok((run, serde_json::from_str(&text)?));
        }
        assert!(Instant::now() < deadline, "no record");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The orchestrator's word to the process of `record` (tui_setup.CloneChain.ask_burst).
fn release_of(record: &Value) -> Value {
    json!({"run": "r1", "attempt": "a1", "burst": 1, "pid": record["process"]["pid"],
           "start_time": record["process"]["start_time"]})
}

/// S3-A R2: a run of the load says who it is and writes no line until its release file is there; its ledger has each line's
/// deadline, the emit its marker names and the time after its flush, on one absolute schedule.
#[test]
fn t10s3a_a_load_waits_for_its_release_and_leaves_its_ledger() -> R {
    let dir = tempfile::Builder::new().prefix("m4t10s3a-").tempdir()?;
    let at = |name: &str| dir.path().join(name);
    let (mut run, record) = waiting_load(dir.path())?;
    assert_eq!(record["process"]["pid"], run.id());
    std::thread::sleep(Duration::from_millis(200));
    assert!(run.try_wait()?.is_none());
    assert_eq!(
        std::fs::metadata(at("out"))?.len(),
        0,
        "a line before the release"
    );
    let released = mono_ns();
    std::fs::write(at("release"), release_of(&record).to_string())?;
    assert!(run.wait()?.success());
    let ledger: Vec<[i64; 4]> = serde_json::from_slice(&std::fs::read(at("ledger"))?)?;
    let lines = std::fs::read_to_string(at("out"))?;
    assert_eq!((ledger.len(), lines.lines().count()), (5, 5));
    let mut last = released;
    for (n, (row, line)) in ledger.iter().zip(lines.lines()).enumerate() {
        let [k, deadline_ns, emit, flushed] = *row;
        assert_eq!(k, i64::try_from(n)? + 1);
        assert_eq!(deadline_ns, ledger[0][1] + (k - 1) * 5_000_000);
        assert!(
            last < emit && deadline_ns <= emit && emit <= flushed,
            "{ledger:?}"
        );
        assert!(line.contains(&format!("m4s:{k}:{emit} ")), "{line}");
        last = flushed;
    }
    Ok(())
}

/// T10S3P1-R-104: a release is one process's. One that names another burst, pid or start time, or nothing, ends the load with an
/// error: no line, no ledger.
#[test]
fn t10s3a_f1_a_load_takes_no_other_release() -> R {
    for (place, other) in [
        ("burst", json!(2)),
        ("pid", json!(1)),
        ("start_time", json!("1")),
        ("burst", Value::Null),
        ("pid", Value::Null),
        ("start_time", Value::Null),
    ] {
        let dir = tempfile::Builder::new().prefix("m4t10s3a-").tempdir()?;
        let at = |name: &str| dir.path().join(name);
        let (mut run, record) = waiting_load(dir.path())?;
        let mut release = release_of(&record);
        release[place] = other.clone();
        std::fs::write(at("release"), release.to_string())?;
        let ended = run.wait()?;
        let lines = std::fs::metadata(at("out"))?.len();
        assert!(
            !ended.success() && lines == 0 && !at("ledger").exists(),
            "{place} {other}: {ended}, {lines} byte(s) written"
        );
        let said = std::fs::read_to_string(at("err"))?;
        assert!(said.contains("another process's release"), "{said}");
    }
    Ok(())
}

/// The sweep of tests/bundle/test_m4measure_bound.py over a real run (argv: repo dir): its counts.
const SWEEP: &str = r##"
import json, sys, unittest
from pathlib import Path
sys.path.insert(0, sys.argv[1] + '/tests/bundle')
from test_m4measure_bound import Run, sweeps
class Sweep(unittest.TestCase):
    def runTest(self):
        print(json.dumps(sweeps(self, Run(self, real=Path(sys.argv[2])))))
result = unittest.TextTestRunner(stream=sys.stderr).run(Sweep())
sys.exit(0 if result.wasSuccessful() else 1)
"##;

/// Item (7), A1.9 on a real run (the TUI, its host, the driver and the proxy): every field of the report between its
/// replay and its binding, of the bound report, and of its record file, edited: each edit refused, or every converter's
/// output the same bytes (the metamorphic facts and the record's wall-clock note only, which no converter reads).
#[test]
fn t10s2b_r6c_every_field_of_a_real_runs_report_and_record_is_held() -> R {
    let plan =
        json!([{"size": "80x24", "steps": [step("char", Some("a")), step("backspace", None)]}]);
    let run = component("sweep", &plan, &[], "none")?;
    let view = run.view("sweep", false)?;
    // FLAKE-104: the view names `replay_exit` only; the driver's own reasons say which check refused the run.
    assert_eq!(
        view["model"]["invalid"],
        json!([]),
        "{}\n{}",
        view["model"],
        driver_said(&run.out, &run.dir)
    );
    let out = Command::new("python3")
        .args(["-c", SWEEP])
        .arg(repository())
        .arg(&run.dir)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::null())
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let got: Value = serde_json::from_slice(&out.stdout)?;
    println!("sweep: {got}");
    let (report, bound) = (&got["report"], &got["bound"]);
    assert!(
        int(&report["edits"]) > 1000 && int(&got["record"]["edits"]) > 50,
        "{got}"
    );
    assert_eq!(
        (&bound["edits"], &bound["refused"]),
        (&report["edits"], &report["edits"]),
        "{got}"
    );
    Ok(())
}

fn write_perturbation(record: &Path, name: &str, inputs: usize, got: &Value) -> R {
    let Some(design @ ("judge" | "study")) = got["design"].as_str() else {
        return Err("invalid perturbation design".into());
    };
    let path = record.join(format!("{name}-{design}-{inputs}.json"));
    std::fs::File::create_new(path)?.write_all(&serde_json::to_vec_pretty(got)?)?;
    Ok(())
}

#[test]
fn t10_b7_records_cannot_be_overwritten() -> R {
    let dir = tempfile::Builder::new()
        .prefix("m4t10-b7-record-")
        .tempdir()?;
    for name in ["perturbation", "perturbation-loaded"] {
        for design in ["study", "judge"] {
            let first = json!({"design": design, "arms": [1]});
            let second = json!({"design": design, "arms": [2]});
            write_perturbation(dir.path(), name, 1000, &first)?;
            assert!(write_perturbation(dir.path(), name, 1000, &second).is_err());
            let path = dir.path().join(format!("{name}-{design}-1000.json"));
            assert_eq!(std::fs::read(path)?, serde_json::to_vec_pretty(&first)?);
        }
    }
    Ok(())
}

/// The perturbation A/B's reading (after [`BOUND`]; argv: repo arms inputs exe design): the facts of each arm (tui_perturb.facts),
/// the verdict over them; for each on arm the model of its bound replay, whose converter must give the same p95 from the
/// same samples, and for each off arm the refusals of its binding.
const PERTURB: &str = r##"
import judge, tui_perturb
arms, inputs, exe = json.loads(sys.argv[2]), int(sys.argv[3]), sys.argv[4]
facts, wrong, failed, verdict = [], [], None, None
for k, arm in enumerate(arms, 1):
    d = Path(arm['dir'])
    try:
        f = tui_perturb.facts(d, arm['capture'], arm['watch'], inputs, design=arm['design'])
    except tui_perturb.Unusable as error:        # the arms so far and the reason are the record, as in loaded.py (R-107)
        failed = k
        wrong.append(f'arm {k}: {error}')
        break
    m, said = bound(d, exe)
    converted = tui_path.input_samples(m)
    if arm['capture'] == 'off':
        if not (m.invalid and converted['invalid'] and tui_path.input_verdict(m)['reason'] == 'OBSERVATION_INVALID'):
            wrong.append(f'arm {k}: capture=off was taken as an observation')
    else:
        if m.invalid:
            wrong.append(f'arm {k}: {list(m.invalid)} {said}')
        for size, mine in f['sizes'].items():
            p95 = judge.p95([s['latency_ns'] for s in converted['samples'] if s['size'] == size] or [0])
            if p95 != mine['p95_ns']:
                wrong.append(f'arm {k}: {size}: the converter gives {p95}, the live journal {mine["p95_ns"]}')
        ends = {p: json.loads((d / f'{p}-calls.jsonl').read_bytes().splitlines()[-1]) for p in ('proxy', 'driver')}
        f['recorded_write_out_ns'] = {p: end['write_out_ns'] for p, end in ends.items()}
        f['records'] = {p: end['records'] for p, end in ends.items()}
    facts.append(f)
    if wrong:                                    # a model that differs is a failed arm too (R-150)
        failed = k
        break
if sys.argv[5] == 'judge' and not wrong:
    try:
        verdict = tui_perturb.verdict(facts)
    except tui_perturb.Unusable as error:
        wrong.append(str(error))
print(json.dumps(dict(design=sys.argv[5], arms=facts, wrong=wrong, failed_arm=failed, verdict=verdict)))
"##;

/// A numeric design collects facts only (short harness or variance study). Only "judge" uses the fixed B7 design.
fn perturbation(design: &str, inputs: usize) -> R<Value> {
    let plan = Command::new("python3")
        .arg("-c")
        .arg(format!("{BOUND}\nimport tui_perturb as ab\nprint(json.dumps(ab.order(ab.QUIET_PAIRS if sys.argv[2] == 'judge' else int(sys.argv[2]))))"))
        .arg(repository())
        .arg(design)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::null())
        .output()?;
    assert!(
        plan.status.success(),
        "{}",
        without_env_values(&String::from_utf8_lossy(&plan.stderr))
    );
    let order: Vec<String> = serde_json::from_slice(&plan.stdout)?;
    let design = if design == "judge" { "judge" } else { "study" };
    let count = inputs.to_string();
    let mut runs = Vec::new();
    for (k, capture) in order.iter().enumerate() {
        let mut extra = vec!["--inputs", count.as_str()];
        extra.extend((capture == "off").then_some("--no-capture"));
        let mode = format!("ab{}{capture}", k / 2 + 1);
        let run = component(&mode, &Value::Null, &extra, "watch")?;
        assert_eq!(run.out["driver_exit"], "0", "{mode}: {}", run.out);
        assert_all_ended(&run);
        runs.push((capture, run));
    }
    let arms: Vec<Value> = runs
        .iter()
        .map(|(capture, run)| {
            json!({"dir": run.dir, "design": design, "capture": capture, "watch": run.out["watch"]})
        })
        .collect();
    let out = Command::new("python3")
        .arg("-c")
        .arg(format!("{BOUND}{PERTURB}"))
        .arg(repository())
        .arg(json!(arms).to_string())
        .arg(&count)
        .arg(example()?)
        .arg(design)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::null())
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        without_env_values(&String::from_utf8_lossy(&out.stderr))
    );
    let got: Value = serde_json::from_slice(&out.stdout)?;
    println!("perturbation: {got}");
    if let Some(record) = std::env::var_os("HOH_M4T10_RECORD") {
        write_perturbation(Path::new(&record), "perturbation", inputs, &got)?;
    }
    assert_eq!(got["wrong"], json!([]), "{got}");
    Ok(got)
}

/// B7's harness on one short pair: both arms end whole and are read by one reader, the on arm's numbers are its
/// converter's, the off arm is refused as an observation. Its numbers are no A/B (20 inputs a size): no bound is held.
#[test]
fn t10s2b_r6c_both_arms_of_the_perturbation_run_and_only_one_is_an_observation() -> R {
    let got = perturbation("1", 20)?;
    assert_eq!(got["design"], "study");
    assert!(got["verdict"].is_null());
    let mut last = 0;
    for arm in [&got["arms"][0], &got["arms"][1]] {
        assert_eq!(arm["design"], got["design"]);
        let begin = int(&arm["begin_mono_ns"]);
        assert!(begin > last);
        for producer in ["driver", "proxy"] {
            let end = int(&arm["ended_mono_ns"][producer]);
            assert!(end > begin);
            last = last.max(end);
        }
        for size in ["80x24", "180x40"] {
            assert!(int(&arm["sizes"][size]["inputs"]) >= 20, "{arm}");
        }
        for producer in ["driver", "proxy"] {
            assert!(int(&arm["write_out_ns"][producer]) > 0, "{arm}");
            assert!(int(&arm["rss_peak_bytes"][producer]) > 0, "{arm}");
        }
        assert!(int(&arm["memory_peak_bytes"]) > 0, "{arm}");
    }
    Ok(())
}

/// DC-B7-RATE B3. Design data only, never the judging row.
#[test]
#[ignore = "quiet variance study, once before choosing n"]
fn t10s2b_b7_quiet_variance_study() -> R {
    let got = perturbation("12", 1000)?;
    assert_eq!(got["arms"].as_array().map(Vec::len), Some(24));
    assert!(got["verdict"].is_null());
    Ok(())
}

/// B7: the fixed alternating quiet design. Only WITHIN passes, no retry.
#[test]
#[ignore = "the perturbation A/B of the instrument (B7): alone on the machine, once"]
fn t10s2b_r6c_b7_the_capture_is_within_its_perturbation_bounds() -> R {
    let got = perturbation("judge", 1000)?;
    assert_eq!(got["verdict"]["status"], "WITHIN", "{}", got["verdict"]);
    Ok(())
}

/// The loaded perturbation A/B (after [`BOUND`]; argv: repo root hoh exe pairs inputs design).
const LOADED: &str = include_str!("m4measure_t10/loaded.py");

/// B7 for S2-C (plan section 6): `pairs` pairs of arms in alternating order, each arm the paced inputs under their load, the
/// unpaced pairs on that same host, and the attach with its paging, `inputs` inputs a size; written under `HOH_M4T10_RECORD`
/// when it is set.
fn loaded(pairs: usize, inputs: usize, design: &str) -> R<Value> {
    let _one = SERIAL
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let root = tempfile::Builder::new().prefix("m4t10s2c-").tempdir()?;
    let out = Command::new("python3")
        .arg("-c")
        .arg(format!("{BOUND}{LOADED}"))
        .arg(repository())
        .arg(root.path())
        .arg(env!("CARGO_BIN_EXE_hoh"))
        .arg(example()?)
        .args([pairs.to_string(), inputs.to_string()])
        .arg(design)
        .env(
            "PYTHONPATH",
            repository().join("crates/hoh-app/tests/m4measure_t10"),
        )
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::null())
        .output()?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{}", without_env_values(&stderr));
    let stdout = String::from_utf8(out.stdout)?;
    let got: Value = serde_json::from_str(stdout.lines().last().ok_or("no record")?)?;
    println!("loaded perturbation: {got}");
    if let Some(record) = std::env::var_os("HOH_M4T10_RECORD") {
        write_perturbation(Path::new(&record), "perturbation-loaded", inputs, &got)?;
    }
    // The record names a refused step; what it saw is on the runner's stderr.
    let detail = without_env_values(&stderr);
    assert_eq!(got["wrong"], json!([]), "{got} {detail}");
    Ok(got)
}

/// The loaded A/B's harness on one short pair: both arms end whole, and one reader has every scenario of each. Its numbers
/// are no A/B: no bound is held.
#[test]
#[ignore = "the loaded A/B's harness, one short pair (some two minutes): run by hand when it changes"]
fn t10s2c_both_arms_of_the_loaded_perturbation_run() -> R {
    let got = loaded(1, 40, "1")?;
    assert_eq!(got["design"], "study");
    assert!(got["verdict"].is_null());
    assert!(got["study"].is_null());
    for (i, order) in [["on", "off"], ["off", "on"]].iter().enumerate() {
        let arm = &got["arms"][i];
        assert_eq!(arm["design"], got["design"]);
        assert_eq!(arm["capture"], order[0]);
        let halves = arm["unpaced"].as_array().ok_or("no unpaced pair")?;
        assert_eq!(halves.len(), 2);
        let mut previous = &arm["watched"];
        for (half, &capture) in halves.iter().zip(order) {
            assert_eq!(half["arm"], i + 1);
            assert_eq!(half["repetition"], 1);
            let watch = &half["watched"];
            assert_eq!(watch["capture"], capture);
            for producer in ["driver", "proxy"] {
                assert!(
                    int(&previous["ended_mono_ns"][producer]) < int(&watch["begin_mono_ns"]),
                    "overlapping producers: {previous}, {watch}"
                );
            }
            for size in ["80x24", "180x40"] {
                assert!(int(&half["sizes"][size]["inputs"]) >= 40, "{half}");
                assert_eq!(arm["paced"][size]["inputs"], 40, "{arm}");
            }
            previous = watch;
        }
        assert!(int(&arm["paging"]["pages"]) >= 16, "{arm}");
        // The session's events, each line of both loads, by the round's own reader.
        for size in ["80x24", "180x40"] {
            let event = &arm["event_p95"][size];
            assert_eq!(event["count"], 400, "{arm}");
            assert!(int(&event["p95_ns"]) > 0, "{arm}");
        }
        assert_eq!(
            arm["merge_windows"],
            json!({"status": "NOT_RUN", "reason": "S3-A"})
        );
    }
    Ok(())
}

/// DC-B7-RATE B3/B5. Compare variation across processes to variation within each process, without judging.
#[test]
#[ignore = "loaded variance study, once before choosing k"]
fn t10s2c_b7_loaded_variance_study() -> R {
    let got = loaded(3, 1000, "8")?;
    let arms = got["arms"].as_array().ok_or("no arms")?;
    assert_eq!(arms.len(), 6);
    for arm in arms {
        assert_eq!(arm["unpaced"].as_array().map(Vec::len), Some(16));
    }
    assert!(got["verdict"].is_null());
    for size in ["80x24", "180x40"] {
        let stats = &got["study"]["variance"][size];
        assert_eq!(stats["means"].as_array().map(Vec::len), Some(6));
        assert!(stats["within"].is_number() && stats["between"].is_number());
        assert!(stats["clustered"].is_boolean());
    }
    Ok(())
}

/// B7 under load: three alternating pairs, fixed unpaced repetitions. Run once by the lead, alone, in the
/// release profile; outside a bound it fails with the numbers, and they are the lead's to rule on.
#[test]
#[ignore = "the perturbation A/B of the instrument under the event load (B7): six arms, alone on the machine, once"]
fn t10s2c_b7_the_capture_is_within_its_perturbation_bounds_under_the_event_load() -> R {
    let got = loaded(3, 1000, "judge")?;
    assert_eq!(got["verdict"]["status"], "WITHIN", "{}", got["verdict"]);
    Ok(())
}

/// DR5: the TUI runs in its own literal scope `hoh-m4-tui-<exec>-1.scope` in the slice, never in the driver's scope,
/// as a session leader whose controlling terminal and stdio are the PTY slave, its affinity within 0-3. The real run's
/// converters (R-508): the attach window has the getRun watermark, no command was sent, the detach sample has no
/// Enter (the S3-A step), the input verdict is OBSERVATION_INVALID (one size).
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
    let driver_cg = out["driver_readback"]["driver"]["cgroup"]
        .as_str()
        .expect("driver cgroup");
    assert_ne!(
        process["cgroup"], driver_cg,
        "the TUI stayed in the driver's scope"
    );
    assert!(driver_cg.ends_with("-tui-run.scope"), "{driver_cg}");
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
    let driver = run.driver();
    assert_ended_well(&run, &driver);
    // R-503, R-509: the registered TUI is the one published and the child spawned.
    let registered = one(&driver, "registered");
    assert_eq!(
        (
            &registered["unit"],
            &registered["pid"],
            &registered["start_time"]
        ),
        (
            &json!(format!("{unit}.scope")),
            &read["tui"]["pid"],
            &read["tui"]["start_time"]
        )
    );
    assert_eq!(one(&driver, "child")["pid"], read["tui"]["pid"]);
    let view = run.view("dr5", true)?;
    let ids: Vec<&Value> = samples_of(&view, "80x24")
        .iter()
        .map(|s| &s["id"])
        .collect();
    assert_eq!(
        ids,
        [&json!("80x24/1"), &json!("80x24/2"), &json!("80x24/3")]
    );
    assert_eq!(final_editor(&driver), "> a");
    assert_eq!(
        view["model"]["tui"],
        json!([read["tui"]["pid"], read["tui"]["start_time"]])
    );
    assert_eq!(view["model"]["attach"]["child_pid"], read["tui"]["pid"]);
    // B1 (C7.3): the stable time is the attach settle line's: the last chunk's parse before its quiet window, the first
    // screen's chunk or a later one (that chunk's own frame lines are stamped after its parse).
    let attach = &view["attach"];
    let settle = kind(&driver, "settle")[0];
    let before = &driver[..usize::try_from(int(&settle["seq"]))?];
    let parsed = before.iter().rev().find(|l| l["kind"] == "out");
    assert!(attach["head_seq"].is_u64(), "{attach}");
    assert_eq!(
        (
            &attach["stable_mono_ns"],
            parsed.map(|l| &l["mono_ns"]),
            &of(&driver, settle)["kind"]
        ),
        (
            &settle["stable_mono_ns"],
            Some(&settle["stable_mono_ns"]),
            &json!("attach")
        ),
        "{attach}"
    );
    assert_eq!(
        view["commands"]["commands"],
        json!([]),
        "{}",
        view["commands"]
    );
    assert!(view["detach"]["id"].is_null(), "{}", view["detach"]);
    assert_eq!(
        view["cache"]["reason"], "CACHE_UNOBSERVED",
        "{}",
        view["cache"]
    );
    assert_eq!(view["input_verdict"]["reason"], "OBSERVATION_INVALID");
    assert_driver_teardown(&run);
    assert_all_ended(&run);
    Ok(())
}

/// Lifetime: a SIGTERM to the driver while an input is held ends the run the same way: the TUI hung up, the proxy
/// stopped, the driver's log ended (`stop` signal, exit 143); then nothing is left.
#[test]
fn t10s2_driver_sigterm_leaves_no_scope_and_no_process() -> R {
    let plan = json!([{"size": "80x24", "steps": [{"key": "char", "text": "a", "hold_ms": 5000}]}]);
    let run = component("sigterm", &plan, &[], "sigterm")?;
    assert_eq!(run.out["driver_exit"], "143", "{}", run.out);
    // The slave was hung up by the driver before it exited: the test's TCOON after the exit answers EIO.
    assert!(run.out["tcoon_after_hangup"].is_string(), "{}", run.out);
    let driver = run.driver();
    assert_eq!(ended(&driver), (Some("signal".to_owned()), Some(143)));
    // R-108: the input written before the signal is sent (its line) and interrupted (no outcome, no timeout), not lost.
    let sent = input(&driver, "80x24", 1);
    assert_eq!(sent["expected"], "> a");
    assert!(
        under(&driver, sent, "timeout").is_empty()
            && !kind(&driver, "outcome")
                .iter()
                .any(|o| of(&driver, of(&driver, o)) == sent),
        "{driver:?}"
    );
    assert_driver_teardown(&run);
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
    let (why, status) = ended(&run.driver());
    assert!(
        why.as_deref().is_some_and(|e| e.starts_with("predicate")),
        "{why:?}"
    );
    assert_eq!(status, Some(1));
    assert_driver_teardown(&run);
    assert_all_ended(&run);
    Ok(())
}

/// Lifetime on the driver's own deadline: the TUI draws no first screen within `--first-screen-s 0`, so the driver
/// hangs it up, reaps it, stops its proxy, logs its stop and exits 1, before the TUI was ever published or registered
/// (the orchestration's TUI readback ends unread with the driver).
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
    let driver = run.driver();
    assert_eq!(
        ended(&driver),
        (
            Some("error: the TUI drew no first screen".to_owned()),
            Some(1)
        )
    );
    for k in ["tui", "registered", "input"] {
        assert!(kind(&driver, k).is_empty(), "{k}: {driver:?}");
    }
    assert_driver_teardown(&run);
    assert_all_ended(&run);
    Ok(())
}

/// O2 (R-101) on the real TUI: a Ctrl+J the TUI took twice adds an empty line the editor row cannot show; the
/// rejoining Backspace (the next input) shows `>` instead of `> ka`, the chain check after it fails: the Ctrl+J's seen
/// outcome was never confirmed (it is no single-line state) and the run is OBSERVATION_INVALID at the next input, not
/// at a later Backspace.
#[test]
fn t10s2b_driver_a_doubled_ctrl_j_is_retracted_at_the_next_input() -> R {
    let plan = json!([{"size": "80x24", "steps": [step("char", Some("k")), step("char", Some("a")),
                                                  {"key": "ctrl_j", "double": true}, step("backspace", None)]}]);
    let run = component("ctrlj", &plan, &["--bound-ms", "1000"], "none")?;
    assert_eq!(run.out["driver_exit"], "1", "{}", run.out);
    let driver = run.driver();
    let (why, _) = ended(&driver);
    assert!(
        why.as_deref()
            .is_some_and(|e| e.starts_with("observation_invalid")),
        "{why:?}"
    );
    let phase = one(&driver, "phase");
    assert_eq!(under(&driver, phase, "input").len(), 4, "{driver:?}");
    let ctrl_j = input(&driver, "80x24", 3);
    assert_eq!(
        (&ctrl_j["key"], &ctrl_j["single_line"]),
        (&json!("ctrl_j"), &json!(false))
    );
    let failed: Vec<&Value> = kind(&driver, "check")
        .into_iter()
        .filter(|c| c["ok"] == false)
        .collect();
    assert_eq!(failed.len(), 1, "{driver:?}");
    let after = of(&driver, failed[0]);
    assert_eq!(after, input(&driver, "80x24", 4));
    assert_eq!(after["expected"], "> ka");
    assert_eq!(final_editor(&driver), ">");
    let view = run.view("ctrlj", false)?;
    assert!(
        view["model"]["invalid"]
            .to_string()
            .contains(&format!("driver line {} (check)", failed[0]["seq"])),
        "{}",
        view["model"]
    );
    assert_eq!(
        view["input"]["samples"],
        json!([]),
        "a retracted run yields no sample"
    );
    assert_driver_teardown(&run);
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
    let driver = run.driver();
    assert_eq!(
        ended(&driver),
        (
            Some("error: the TUI ended before its first screen".to_owned()),
            Some(1)
        )
    );
    let waited = int(&one(&driver, "hangup")["mono_ns"]) - int(&one(&driver, "attach")["mono_ns"]);
    assert!(waited < 10_000 * MS, "the driver waited {waited} ns");
    assert_eq!(one(&driver, "tui_exit")["exit"], 1, "{driver:?}");
    assert!(kind(&driver, "input").is_empty(), "{driver:?}");
    assert_driver_teardown(&run);
    assert_all_ended(&run);
    Ok(())
}

/// R-202: SIGKILL to the driver: no teardown of its own runs (r6 A1.4: its journal and its capture are written only
/// after the teardown, so none exists and the replay, which then publishes nothing, and the consumer refuse the run);
/// the kernel closes the master (the TUI hangs up) and PR_SET_PDEATHSIG stops the proxy, which exchanges the socket
/// names back, logs its exit and ends; then nothing is left.
#[test]
fn t10s2b_driver_sigkill_leaves_the_host_socket_restored_and_no_process() -> R {
    let plan = json!([{"size": "80x24", "steps": [{"key": "char", "text": "a", "hold_ms": 5000}]}]);
    let run = component("sigkill", &plan, &[], "sigkill")?;
    assert_eq!(run.out["driver_exit"], "137", "{}", run.out);
    assert!(run.out["sigkill"]["mono_ns"].is_i64(), "{}", run.out);
    assert!(run.out["tcoon_after_hangup"].is_string(), "{}", run.out);
    assert!(run.driver().is_empty(), "{:?}", run.driver());
    for name in ["driver.jsonl", "driver-calls.jsonl", "driver-pty.bin"] {
        assert!(
            !run.dir.join(name).exists(),
            "a SIGKILLed driver wrote {name}"
        );
    }
    assert_eq!(run.replay()["driver"]["verdict"]["valid"], false);
    // Amendment 5 C7.5: the replay is INVALID (the driver's files are missing), so it publishes no line of the proxy's
    // either; what the proxy did after the kill is read from its own log.
    assert!(run.proxy().is_empty(), "{:?}", run.proxy());
    let proxy: Vec<Value> = std::fs::read_to_string(run.dir.join("proxy.jsonl"))?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert_eq!(one(&proxy, "swap_back")["restored"], true, "{proxy:?}");
    let last = proxy.last().unwrap_or_else(|| panic!("an empty proxy log"));
    assert_eq!(
        (&last["kind"], &last["status"]),
        (&json!("exit"), &json!(0)),
        "{last}"
    );
    assert!(
        int(&last["mono_ns"]) > int(&run.out["sigkill"]["mono_ns"]),
        "{last}"
    );
    assert!(
        run.view("sigkill", false)?["model"]["invalid"]
            .as_array()
            .is_some_and(|i| !i.is_empty())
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
    /// Its capture directory (DC-T10S2B-OBS r6 A1.4: the calls, the two read streams), the replay's input and output.
    cap: PathBuf,
}

/// The measured host's token in these tests (B3): synthetic, never a real host's.
const TOKEN: &str = "m4t10-synthetic-token-0123456789abcdef";

impl Proxy {
    fn start(project: &Path) -> R<Proxy> {
        Proxy::start_with_log(project, &project.join("proxy.jsonl"), project)
    }

    /// The proxy with its journal at `log` and its capture in `cap`; the token file is the project's
    /// `.hoh/host.json` (HostInfo's source, B3), written with the synthetic token when the test's host has none.
    fn start_with_log(project: &Path, log: &Path, cap: &Path) -> R<Proxy> {
        let log = log.to_path_buf();
        let ready = project.join("proxy-ready.json");
        let token_file = project.join(".hoh/host.json");
        if !token_file.exists() {
            std::fs::write(&token_file, json!({ "token": TOKEN }).to_string())?;
        }
        let args: Vec<String> = vec![
            "--project".into(),
            project.to_string_lossy().into_owned(),
            "--log".into(),
            log.to_string_lossy().into_owned(),
            "--capture".into(),
            cap.to_string_lossy().into_owned(),
            "--token-file".into(),
            token_file.to_string_lossy().into_owned(),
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
        Ok(Proxy {
            child,
            log,
            cap: cap.to_path_buf(),
        })
    }

    /// SIGTERM to the proxy (this test's own child), its exit (0), its replay, its journal through PVIEW.
    fn stop(mut self) -> R<Value> {
        rustix::process::kill_process(
            rustix::process::Pid::from_child(&self.child),
            rustix::process::Signal::TERM,
        )?;
        let status = self.child.wait()?;
        assert!(status.success(), "the proxy's exit: {status}");
        replay(&self.cap, &self.log)?;
        pview(&self.cap)
    }

    /// A barrier, not a sleep: polls (up to `seconds`) until the proxy runs `relays` relay threads (its threads are
    /// the main thread and one relay per open connection; a relay's thread ends after its `relay_end`). The journal
    /// is written only at the proxy's exit (A1.4), so the barriers read the process, never the log.
    fn wait_relays(&self, relays: usize, seconds: i64) -> bool {
        let tasks = PathBuf::from(format!("/proc/{}/task", self.child.id()));
        let end = mono_ns() + seconds * 1000 * MS;
        loop {
            let n = std::fs::read_dir(&tasks).map_or(0, Iterator::count);
            if n == relays + 1 {
                return true;
            }
            if mono_ns() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// `m4_measure replay` over the proxy's capture in `cap` (its journal at `log`): D/replay.json, which PVIEW and VIEW
/// read (tui_path.read_proxy). Its exit status is the replay's verdict; the view reports a refused replay.
fn replay(cap: &Path, log: &Path) -> R<()> {
    let out = Command::new(example()?)
        .args(["replay", "--dir", &cap.to_string_lossy()])
        .args(["--log", &log.to_string_lossy()])
        .stdin(Stdio::null())
        .output()?;
    assert!(
        cap.join("replay.json").exists(),
        "replay wrote no replay.json (exit {:?}): {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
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

/// A proxy's journal through tui_path (argv: repo capture-dir): the replay's journal and what `read_proxy` refused
/// (the replay's verdict, the write-out's primitive invariants; DC-T10S2B-OBS r6 A1.1, A1.2), `load`'s generic
/// invariants, R4's rows of a proxy log alone (tui_rules.protocol) and the proxy log's one pass
/// (connections, requests with their P4 ends and upload completion, responses, events), the raw lines, and for a log
/// that derives the grammar's generated corruptions of it (P5), each through the same pass.
const PVIEW: &str = r##"
import dataclasses, json, sys
from pathlib import Path
sys.path.insert(0, sys.argv[1] + '/scripts/product/m4measure')
import tui_path, tui_rules
def one_pass(raw):
    lines, problems = tui_path.load(raw, 'proxy')
    if problems:
        return list(problems), (), ()
    broken = tui_rules.protocol(tui_rules.Logs(lines, ()), of=('proxy',))
    found, requests, events = [broken] if broken else [], (), ()
    p = tui_path._Proxy(lines)
    try:
        p.run()
        requests, events = p.model()
    except tui_path.Unplaced as exc:
        found.append(str(exc))
    except (TypeError, ValueError, KeyError, AttributeError, IndexError) as exc:
        found.append(f'the log did not derive: {type(exc).__name__}')
    return (found, (), ()) if found else ([], requests, events)
raw, refused = tui_path.read_proxy(Path(sys.argv[2]))
invalid, requests, events = one_pass(raw)
out = {'invalid': list(refused) + invalid, 'refused': list(refused),
       'requests': [dataclasses.asdict(r) for r in requests],
       'events': [dataclasses.asdict(e) for e in events], 'lines': raw}
if not invalid:
    counts, survived = {}, []
    for label, kind, bad in tui_path.corruptions(raw, 'proxy'):
        counts[kind] = counts.get(kind, 0) + 1
        if not one_pass(bad)[0]:
            survived.append(label)
    out['corruptions'] = {'total': sum(counts.values()), 'counts': counts, 'survived': survived[:20]}
print(json.dumps(out))
"##;

/// The proxy's replayed journal in `cap` through PVIEW: every real capture replays (nothing refused); a journal that
/// derives also proves every generated corruption of it invalid.
fn pview(cap: &Path) -> R<Value> {
    let out = Command::new("python3")
        .args(["-c", PVIEW])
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
    let view: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(
        view["refused"],
        json!([]),
        "the proxy's capture did not replay to its journal"
    );
    if let Some(c) = view.get("corruptions") {
        assert_eq!(
            c["survived"],
            json!([]),
            "a generated corruption of a real proxy log derived: {c}"
        );
        assert!(int(&c["total"]) > 0, "{c}");
    }
    Ok(view)
}

/// The requests the proxy log's pass derived (tui_path.Request as JSON: conn, seq, kind, method, path, start, head,
/// status, end, ended_by, bytes, limit, items, watermark, range, command, upload_done).
fn requests(view: &Value) -> Vec<&Value> {
    view["requests"]
        .as_array()
        .map(|a| a.iter().collect())
        .unwrap_or_default()
}

/// The raw lines of `k` in the view.
fn lines_of<'a>(view: &'a Value, k: &str) -> Vec<&'a Value> {
    view["lines"]
        .as_array()
        .map(|a| a.iter().filter(|l| l["kind"] == k).collect())
        .unwrap_or_default()
}

/// The view derived: no problem named.
fn assert_derived(view: &Value) {
    assert_eq!(view["invalid"], json!([]), "{}", view["invalid"]);
}

/// The view is OBSERVATION_INVALID with a problem containing `word`.
fn assert_invalid(view: &Value, word: &str) {
    let why = view["invalid"].to_string();
    assert!(
        view["invalid"].as_array().is_some_and(|a| !a.is_empty()) && why.contains(word),
        "not invalid for {word:?}: {why}"
    );
}

/// A page request (a body page carries its Range, else the derivation refuses it).
fn page(path: &str) -> Vec<u8> {
    format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nRange: bytes=0-262143\r\n\r\n").into_bytes()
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
    let view = proxy.stop()?;
    assert_derived(&view);
    let r = requests(&view);
    assert_eq!(r.len(), 1, "{view}");
    let r = r[0];
    assert_eq!(r["path"], "/slow");
    assert_eq!(
        lines_of(&view, "request")[0]["query"],
        json!({"limit": "5", "after": "0"})
    );
    assert_eq!(r["range"], json!([0, 12]));
    assert_eq!(r["status"], 200);
    assert_eq!(r["ended_by"], "body");
    assert_eq!(r["bytes"], 13);
    assert_eq!(r["items"], 1);
    let (start, head, end) = (int(&r["start"]), int(&r["head"]), int(&r["end"]));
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
    // R-115: a barrier, not a sleep: the client's full close seen (its relay ended at it).
    assert!(
        proxy.wait_relays(0, 10),
        "the relay did not end after the client's close"
    );
    let view = proxy.stop()?;
    assert_derived(&view);
    let r = requests(&view);
    assert_eq!(r.len(), 1, "{view}");
    let r = r[0];
    assert_eq!(r["status"], 200, "{r}");
    assert_eq!(r["ended_by"], "client_close", "{r}");
    assert_eq!(r["bytes"], 1000, "{r}");
    let end = int(&r["end"]);
    assert!(end >= closed && end > int(&r["head"]), "{r} {closed}");
    assert_eq!(end, int(&lines_of(&view, "client_close")[0]["mono_ns"]));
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
    let view = proxy.stop()?;
    assert_derived(&view);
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
    let r = requests(&view);
    let (decoded, _) = chunked(300_000);
    assert_eq!(r[0]["bytes"], decoded.len(), "{}", r[0]);
    assert_eq!(r[0]["ended_by"], "body");
    // The client's bytes as cumulative offsets, the first and the last included: all accepted, all written.
    let len = json!(state.received[0].len());
    assert_eq!(
        lines_of(&view, "client_read").last().map(|l| &l["offset"]),
        Some(&len)
    );
    assert_eq!(
        lines_of(&view, "host_write").last().map(|l| &l["offset"]),
        Some(&len)
    );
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
    let view = proxy.stop()?;
    assert_derived(&view);
    let commands: Vec<Value> = requests(&view)
        .iter()
        .map(|r| r["command"].clone())
        .collect();
    assert_eq!(
        commands,
        vec![
            json!(["SendInput", "m4-send-1"]),
            json!(["SendInput", "m4-send-1"]),
            json!(["SendInput", "m4-send-2"]),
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

/// Whether `s` has bytes to read within `seconds` (a barrier: polled, nothing consumed).
fn readable(s: &UnixStream, seconds: i64) -> bool {
    let end = mono_ns() + seconds * 1000 * MS;
    while mono_ns() < end {
        let mut fds = [rustix::event::PollFd::new(s, rustix::event::PollFlags::IN)];
        let t = rustix::time::Timespec {
            tv_sec: 0,
            tv_nsec: 20_000_000,
        };
        if rustix::event::poll(&mut fds, Some(&t)).is_ok()
            && fds[0].revents().contains(rustix::event::PollFlags::IN)
        {
            return true;
        }
    }
    false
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
    /// SIGTERM to the proxy: its exit status, its log through PVIEW, how long it took to end.
    fn stop_status(mut self) -> R<(std::process::ExitStatus, Value, i64)> {
        let at = mono_ns();
        rustix::process::kill_process(
            rustix::process::Pid::from_child(&self.child),
            rustix::process::Signal::TERM,
        )?;
        let status = self.child.wait()?;
        let took = mono_ns() - at;
        // A journal that is not a regular file (/dev/full reads as endless zeros) has no replay and no view.
        let view = if std::fs::metadata(&self.log).is_ok_and(|m| m.is_file()) {
            replay(&self.cap, &self.log)?;
            pview(&self.cap)?
        } else {
            Value::Null
        };
        Ok((status, view, took))
    }
}

/// The line `line` refers to by its `of`, in the view's raw lines.
fn of_line<'a>(view: &'a Value, line: &Value) -> &'a Value {
    &view["lines"][usize::try_from(int(&line["of"])).unwrap_or(usize::MAX)]
}

/// The proxy log's terminator: its exit status.
fn exit_status(view: &Value) -> Value {
    lines_of(view, "exit")
        .last()
        .map(|l| l["status"].clone())
        .unwrap_or(Value::Null)
}

/// R-104: a client that stops reading holds its relay in back-pressure; the stop still ends the relay within a tick,
/// the request in flight is derived (ended by the stop, no body end, the bytes forwarded so far), and every accepted
/// connection's relay ended after the stop (joined).
#[test]
fn t10s2b_proxy_a_relay_blocked_by_back_pressure_ends_at_stop_with_its_record() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let (mut client, mut server) = host.pair(&page("/v1/artifacts/a"))?;
    take(&mut server, page("/v1/artifacts/a").len())?;
    server.set_write_timeout(Some(Duration::from_millis(500)))?;
    let body = response(&vec![b'x'; 4 << 20]);
    let mut written = 0;
    while written < body.len() {
        match server.write(&body[written..]) {
            Ok(n) => written += n,
            Err(_) => break,
        }
    }
    assert!(
        written < body.len(),
        "the client's back-pressure did not stop the host"
    );
    let mut one_byte = [0u8; 1];
    client.read_exact(&mut one_byte)?;
    let (status, view, took) = proxy.stop_status()?;
    assert_derived(&view);
    let r = requests(&view);
    assert_eq!(
        r.len(),
        1,
        "the blocked relay's request was not derived: {view}"
    );
    assert_eq!(r[0]["ended_by"], "proxy_stop", "{}", r[0]);
    assert!(lines_of(&view, "body_end").is_empty(), "{view}");
    assert!(int(&r[0]["bytes"]) > 0, "{}", r[0]);
    assert!(took < 2_000 * MS, "the proxy took {took} ns to stop");
    // Every relay joined: each accepted connection's relay ended, after the stop.
    let stop = int(&lines_of(&view, "stop")[0]["seq"]);
    let ends = lines_of(&view, "relay_end");
    assert_eq!(ends.len(), lines_of(&view, "accept").len(), "{view}");
    assert!(ends.iter().all(|e| int(&e["seq"]) > stop), "{view}");
    assert_eq!(exit_status(&view), 0);
    assert!(status.success(), "{status}");
    drop((client, server));
    Ok(())
}

/// R-104: a journal that cannot be written (or flushed) at the write-out (A1.4) is not swallowed: the proxy exits
/// non-zero.
#[test]
fn t10s2b_proxy_a_log_that_cannot_be_written_makes_the_exit_non_zero() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start_with_log(host.project(), Path::new("/dev/full"), host.project())?;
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
    // The exit status's reason is on stderr (the journal holds observations only): the write-out's errors named.
    let errors = stderr
        .split_once("write-out errors ")
        .map(|(_, rest)| rest.trim_start())
        .unwrap_or_else(|| panic!("no write-out errors on the proxy's stderr: {stderr:?}"));
    assert!(
        errors.starts_with('[') && !errors.starts_with("[]"),
        "{stderr}"
    );
    Ok(())
}

/// O6: a request's start is logged when its line is parsed, before its bytes are forwarded: its line's instant is at
/// or before the host has the request (r6: the journal is written at the exit, so the order is read from the
/// replayed journal's instants on the shared CLOCK_MONOTONIC).
#[test]
fn t10s2b_proxy_logs_a_request_start_before_forwarding_it() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let before = mono_ns();
    let raw_request = get("/v1/timeline?limit=7");
    let (client, mut server) = host.pair(&raw_request)?;
    assert_eq!(take(&mut server, raw_request.len())?, raw_request);
    let received = mono_ns();
    drop((client, server));
    let (status, view, _) = proxy.stop_status()?;
    assert!(status.success(), "{status}");
    let log = view["lines"].as_array().cloned().unwrap_or_default();
    let start = log
        .iter()
        .find(|l| l["kind"] == "request")
        .unwrap_or_else(|| panic!("no request line: {log:?}"));
    let accept = &log[usize::try_from(int(&start["of"]))?];
    assert_eq!(accept["kind"], "accept", "{start}");
    assert_eq!(start["path"], "/v1/timeline", "{start}");
    assert!(int(&start["mono_ns"]) >= before, "{start}");
    assert!(
        int(&start["mono_ns"]) <= received,
        "the request's start was recorded after the host had it: {start} {received}"
    );
    // The bytes written to the host follow the request line.
    let written = log
        .iter()
        .find(|l| l["kind"] == "host_write")
        .unwrap_or_else(|| panic!("no host_write line: {log:?}"));
    assert!(int(&written["seq"]) > int(&start["seq"]), "{log:?}");
    assert_derived(&view);
    let r = requests(&view);
    assert_eq!(r.len(), 1, "{view}");
    assert_eq!(r[0]["start"], start["mono_ns"]);
    assert_eq!(r[0]["limit"], 7);
    Ok(())
}

/// R-109: a client's half close still waits for the response, and its full close afterwards ends the request at that
/// close (not at the proxy's stop).
#[test]
fn t10s2b_proxy_a_full_close_after_a_half_close_ends_the_request_at_that_close() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let raw_request = page("/v1/artifacts/b");
    let (client, mut server) = host.pair(&raw_request)?;
    take(&mut server, raw_request.len())?;
    client.shutdown(std::net::Shutdown::Write)?;
    let mut rest = Vec::new();
    server.read_to_end(&mut rest)?;
    assert!(rest.is_empty(), "the half close was not passed on");
    // R-309: the close time's lower bound is read before the close; its line is waited for below (the barrier).
    let closed = mono_ns();
    drop(client);
    assert!(
        proxy.wait_relays(0, 3),
        "the relay did not end at the client's full close"
    );
    drop(server);
    let (status, view, _) = proxy.stop_status()?;
    assert!(status.success(), "{status}");
    assert_derived(&view);
    let r = requests(&view);
    assert_eq!(r[0]["ended_by"], "client_close", "{}", r[0]);
    assert_eq!(r[0]["head"], Value::Null, "{}", r[0]);
    assert!(int(&r[0]["end"]) >= closed, "{} {closed}", r[0]);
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
    let (status, view, _) = proxy.stop_status()?;
    assert!(status.success(), "{status}");
    assert_derived(&view);
    assert_eq!(requests(&view)[0]["bytes"], 2, "{view}");
    // The upload's rest reached the host after the host's half close: its completion is the last write's instant.
    let last = lines_of(&view, "host_write");
    assert_eq!(
        requests(&view)[0]["upload_done"],
        last[last.len() - 1]["mono_ns"]
    );
    Ok(())
}

/// R-110: two pipelined responses whose heads arrive in one read: each response's bytes are counted.
#[test]
fn t10s2b_proxy_parses_pipelined_responses_in_one_read() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let raw = [page("/v1/artifacts/a"), page("/v1/artifacts/b")].concat();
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
    let (status, view, _) = proxy.stop_status()?;
    assert!(status.success(), "{status}");
    assert_derived(&view);
    let bytes: Vec<Value> = requests(&view)
        .into_iter()
        .map(|r| r["bytes"].clone())
        .collect();
    assert_eq!(bytes, vec![json!(3), json!(262_145)], "{view}");
    for r in requests(&view) {
        assert_eq!(r["ended_by"], "body", "{r}");
    }
    Ok(())
}

/// R-111: the body bytes a client received before cancelling in the middle of a chunk are counted.
#[test]
fn t10s2b_proxy_counts_the_bytes_of_a_chunk_cancelled_midway() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let raw_request = page("/v1/artifacts/c");
    let (mut client, mut server) = host.pair(&raw_request)?;
    take(&mut server, raw_request.len())?;
    let mut wire =
        b"HTTP/1.1 206 Partial Content\r\nTransfer-Encoding: chunked\r\n\r\n1000\r\n".to_vec();
    wire.extend_from_slice(&[b'a'; 1000]);
    server.write_all(&wire)?;
    assert_eq!(take(&mut client, wire.len())?, wire);
    drop(client);
    assert!(
        proxy.wait_relays(0, 5),
        "the relay did not end after the client's close"
    );
    drop(server);
    let (status, view, _) = proxy.stop_status()?;
    assert!(status.success(), "{status}");
    assert_derived(&view);
    let r = requests(&view);
    assert_eq!(r[0]["bytes"], 1000, "{}", r[0]);
    assert_eq!(r[0]["ended_by"], "client_close", "{}", r[0]);
    assert!(lines_of(&view, "body_end").is_empty(), "{view}");
    Ok(())
}

/// R-111: a chunked body ends after its trailer section, which is not body: the end is the trailer's last byte
/// forwarded (its `body_end` line).
#[test]
fn t10s2b_proxy_ends_a_chunked_body_after_its_trailers() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let raw_request = page("/v1/artifacts/d");
    let (mut client, mut server) = host.pair(&raw_request)?;
    take(&mut server, raw_request.len())?;
    let mut wire =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTrailer: X-Count\r\n\r\n".to_vec();
    wire.extend_from_slice(&chunk(b"xyz"));
    wire.extend_from_slice(b"0\r\n");
    server.write_all(&wire)?;
    assert_eq!(take(&mut client, wire.len())?, wire);
    let before = mono_ns();
    let trailer = b"X-Count: 3\r\n\r\n";
    server.write_all(trailer)?;
    // The barrier is the client's receipt: a relay records a write's facts right after the write, before it reads
    // the stop flag again, and the stop joins it.
    assert_eq!(take(&mut client, trailer.len())?, trailer);
    drop((client, server));
    let (status, view, _) = proxy.stop_status()?;
    assert!(status.success(), "{status}");
    assert_derived(&view);
    let r = requests(&view);
    assert!(
        int(&r[0]["end"]) >= before,
        "the body ended before its trailers: {}",
        r[0]
    );
    assert_eq!(r[0]["bytes"], 3, "{}", r[0]);
    assert_eq!(r[0]["ended_by"], "body", "{}", r[0]);
    Ok(())
}

/// R-111: an event completed inside a chunk that never finishes is recorded when its bytes were forwarded.
#[test]
fn t10s2b_proxy_records_an_event_inside_an_unfinished_chunk() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let raw_request = get("/v1/events");
    let (mut client, mut server) = host.pair(&raw_request)?;
    take(&mut server, raw_request.len())?;
    let event = b"id: 6\ndata: {\"seq\":6,\"payload\":{\"text\":\"replayed\"}}\n\n";
    let wire = [SSE_HEAD, b"1000\r\n", event].concat();
    server.write_all(&wire)?;
    // The barrier is the client's receipt (the event's facts are recorded right after its write).
    assert_eq!(take(&mut client, wire.len())?, wire);
    drop((client, server));
    let (status, view, _) = proxy.stop_status()?;
    assert!(status.success(), "{status}");
    assert_derived(&view);
    let e = lines_of(&view, "event");
    let request = &requests(&view)[0];
    // E7: its write lies after the line before it in the response (here the request's) and not after its `body` line.
    assert_eq!(
        view["events"],
        json!([{"request": request["seq"], "seq": 6, "text_bytes": 8, "at": e[0]["mono_ns"],
                "since": request["start"], "by": lines_of(&view, "body")[0]["mono_ns"],
                "run": null, "attempt": null, "kind": null, "native": null, "marker": null,
                "boundary": null, "data_bytes": 39,
                "data_sha256": "3113e20afc9b33874265894a1340f2e6ee484e8b475a0018c8523f1df6c1dffb"}])
    );
    assert_eq!(
        (&e[0]["id"], &e[0]["json"]),
        (&json!("6"), &json!(true)),
        "{e:?}"
    );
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
    let data = ": upto 40\r\n\r\nid: 41\r\ndata: {\"seq\":41,\"payload\":\r\ndata: {\"text\":\"中a\"}}\r\n\r\nid: 42\ndata: {\"seq\":42,\"payload\":{\"text\":\"x\"}}\n\n"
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
    // The barrier is the client's receipt of the last chunk (its facts are recorded right after its write).
    drop((client, server));
    let (status, view, _) = proxy.stop_status()?;
    assert!(status.success(), "{status}");
    assert_derived(&view);
    let seq: Vec<(Value, Value)> = view["events"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|e| (e["seq"].clone(), e["text_bytes"].clone()))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(seq, [(json!(41), json!(4)), (json!(42), json!(1))]);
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
        let raw_request = command_post(&format!("m4-close-{k}"));
        let mut client = UnixStream::connect(host.project().join(".hoh/host.sock"))?;
        client.write_all(&raw_request)?;
        drop(client);
        let mut server = host.accept()?;
        let mut got = Vec::new();
        server.read_to_end(&mut got)?;
        assert!(
            got == raw_request,
            "request {k}: the host received {} of the {} bytes the client wrote",
            got.len(),
            raw_request.len()
        );
        sent.push(raw_request.len());
    }
    let (status, view, _) = proxy.stop_status()?;
    assert_derived(&view);
    let r = requests(&view);
    assert_eq!(r.len(), 10, "{view}");
    for (r, len) in r.iter().zip(&sent) {
        // Each connection's bytes accepted and written to the host, as its last offsets; the upload's completion.
        let conn = &r["conn"];
        let last = |k: &str| {
            lines_of(&view, k)
                .into_iter()
                .rfind(|l| l["of"] == *conn)
                .map(|l| l["offset"].clone())
        };
        assert_eq!(
            (last("client_read"), last("host_write")),
            (Some(json!(len)), Some(json!(len))),
            "{r}"
        );
        assert!(int(&r["upload_done"]) >= int(&r["start"]), "{r}");
    }
    assert!(status.success(), "{status}");
    Ok(())
}

/// E2 (R-301): an upload the proxy accepted but could not write to the host (the host never reads; the client wrote
/// 400 kB and closed) is not delivered: the drain observes the stop, the request ends with its upload truncated (the
/// bytes written to the host fewer than those accepted), the exit line is 1 and the log does not derive.
#[test]
fn t10s2b_fix2_proxy_an_upload_it_could_not_deliver_is_truncated() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let mut raw_request =
        b"POST /v1/upload HTTP/1.1\r\nHost: localhost\r\nContent-Length: 400000\r\n\r\n".to_vec();
    raw_request.extend_from_slice(&vec![b'u'; 400_000]);
    let mut client = UnixStream::connect(host.project().join(".hoh/host.sock"))?;
    client.set_write_timeout(Some(Duration::from_secs(10)))?;
    client.write_all(&raw_request)?;
    drop(client);
    // Accepted, never read: the host's socket takes what its buffer holds.
    let server = host.accept()?;
    // The barrier: the host holds forwarded bytes (a read's bytes are parsed right after it, before they are
    // forwarded: the request line is recorded).
    assert!(readable(&server, 5), "nothing forwarded to the host");
    let (status, view, took) = proxy.stop_status()?;
    assert_eq!(lines_of(&view, "request").len(), 1, "{view}");
    // The bytes the proxy accepted (read from the client) by the stop: at most what the client wrote (the stop may come
    // while the rest still waits in the socket), more than the host took: an upload not delivered, never derived.
    let accepted = lines_of(&view, "client_read")
        .last()
        .map_or(0, |l| int(&l["offset"]));
    let written = lines_of(&view, "host_write")
        .last()
        .map_or(0, |l| int(&l["offset"]));
    assert!(
        accepted <= i64::try_from(raw_request.len())? && written < accepted,
        "{accepted} {written}"
    );
    assert_invalid(&view, "exited 1");
    assert_eq!(exit_status(&view), 1);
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
    let (status, view, took) = proxy.stop_status()?;
    assert!(
        took < 2_000 * MS,
        "the proxy took {took} ns to stop: {view}"
    );
    // Every relay joined (each accept has its relay_end), three accepted, two failed connects at the stop.
    assert_eq!(lines_of(&view, "accept").len(), 3, "{view}");
    assert_eq!(lines_of(&view, "relay_end").len(), 3, "{view}");
    let failed = lines_of(&view, "connect_failed");
    assert_eq!(failed.len(), 2, "{view}");
    assert!(
        failed.iter().all(|f| f["why"] == "proxy_stop"),
        "{failed:?}"
    );
    assert_invalid(&view, "connect to the host failed");
    assert_eq!(exit_status(&view), 1);
    assert_eq!(status.code(), Some(1), "{status}");
    drop((clients, listener));
    Ok(())
}

/// R-313, E1: an event whose data is not JSON is logged as such (`json: false`) and makes the log OBSERVATION_INVALID at
/// that line, never zero text.
#[test]
fn t10s2b_fix2_proxy_an_event_that_is_not_json_makes_its_request_invalid() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let raw_request = get("/v1/events");
    let (mut client, mut server) = host.pair(&raw_request)?;
    take(&mut server, raw_request.len())?;
    let events =
        b"id: 6\ndata: {\"seq\":6,\"payload\":{\"text\":\"ok\"}}\n\nid: 7\ndata: {not json\n\n";
    let wire = [SSE_HEAD, &chunk(events), b"0\r\n\r\n"].concat();
    server.write_all(&wire)?;
    // The barrier is the client's receipt of the last chunk (its facts are recorded right after its write).
    assert_eq!(take(&mut client, wire.len())?, wire);
    drop((client, server));
    let (status, view, _) = proxy.stop_status()?;
    let e = lines_of(&view, "event");
    assert_eq!(e.len(), 2, "{e:?}");
    assert_eq!(
        (&e[0]["json"], &e[1]["json"]),
        (&json!(true), &json!(false)),
        "{e:?}"
    );
    // An event whose data is not JSON makes the log OBSERVATION_INVALID at that line, never zero text.
    assert_invalid(&view, &format!("proxy line {} (event)", e[1]["seq"]));
    assert!(status.success(), "{status}");
    Ok(())
}

/// R-310: a chunk framing error is an `invalid` line of its response (the round-1 flag `framing_error` lapses with the
/// summary record, DC-T10S2B-OBS r4 P1); the log does not derive.
#[test]
fn t10s2b_fix2_proxy_a_chunk_framing_error_keeps_framing_error() -> R {
    let host = Host::start()?;
    let proxy = Proxy::start(host.project())?;
    let raw_request = page("/v1/artifacts/e");
    let (mut client, mut server) = host.pair(&raw_request)?;
    take(&mut server, raw_request.len())?;
    let wire = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n";
    server.write_all(wire)?;
    assert_eq!(take(&mut client, wire.len())?, wire);
    drop((client, server));
    let (status, view, _) = proxy.stop_status()?;
    assert_eq!(lines_of(&view, "request").len(), 1, "{view}");
    let invalid = lines_of(&view, "invalid");
    assert_eq!(invalid.len(), 1, "{view}");
    assert!(
        invalid[0]["why"]
            .as_str()
            .is_some_and(|why| why.starts_with("chunk framing")),
        "{}",
        invalid[0]
    );
    assert_eq!(of_line(&view, invalid[0])["kind"], "response");
    assert_invalid(&view, "chunk framing");
    assert!(status.success(), "{status}");
    Ok(())
}

/// Q5 (fix 2b): the host refuses a repeated query key (crates/hoh-app/src/host/query.rs:54-75, `Duplicate`, after
/// percent-decoding the key) while the proxy's decoded query keeps one value per key: the request line names every
/// repeated decoded key once, in the order it repeated, and an empty list when no key repeats; the log does not derive.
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
    let view = proxy.stop()?;
    let r = lines_of(&view, "request");
    assert_eq!(r.len(), 4, "{view}");
    let line = |path: &str| {
        *r.iter()
            .find(|r| r["path"] == path)
            .unwrap_or_else(|| panic!("no request line of {path}: {view}"))
    };
    assert_eq!(line("/v1/timeline")["query_repeated"], json!([]), "{view}");
    assert_eq!(
        line("/v1/runs/r1/events")["query_repeated"],
        json!(["limit"]),
        "{view}"
    );
    assert_eq!(
        line("/v1/project/events")["query_repeated"],
        json!(["limit"]),
        "{view}"
    );
    assert_eq!(
        line("/v1/runs/r2/timeline")["query_repeated"],
        json!(["after"]),
        "{view}"
    );
    // The host refuses a repeated key: the derivation refuses it too (Q5).
    assert_invalid(&view, "repeated");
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
    let (status, view, _) = proxy.stop_status()?;
    assert_derived(&view);
    let r = requests(&view);
    assert_eq!(r.len(), 5, "{view}");
    for (r, (closed, drain, len)) in r.iter().zip(&marks) {
        assert!(
            int(&r["end"]) < *drain,
            "the request ended after the drain began ({drain}), not at the client's close (by {closed}): {r}"
        );
        assert_eq!(r["ended_by"], "client_close", "{r}");
        assert!(
            int(&r["upload_done"]) >= *drain,
            "the drain's completion is not its own line at or after the host's read ({drain}): {r}"
        );
        let conn = &r["conn"];
        let read = lines_of(&view, "client_read")
            .into_iter()
            .rfind(|l| l["of"] == *conn)
            .map(|l| l["offset"].clone());
        assert_eq!(read, Some(json!(len)), "{r}");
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
    let (status, view, _) = proxy.stop_status()?;
    let r = lines_of(&view, "request");
    assert_eq!(r.len(), 3, "{view}");
    for (k, (r, (closed, drain, wrote))) in r.iter().zip(&marks).enumerate() {
        let conn = &r["of"];
        let line = |kind: &str| {
            *lines_of(&view, kind)
                .iter()
                .find(|l| l["of"] == *conn)
                .unwrap_or_else(|| panic!("request {k}: no {kind} line: {view}"))
        };
        assert!(
            int(&line("client_eof")["mono_ns"]) >= *drain,
            "request {k}: the proxy read the client's end before the drain: no back pressure at the close"
        );
        // P4: the request's end is the client's full close (its hang-up), before the drain began, never the drain.
        let close = line("client_close");
        assert!(
            int(&close["mono_ns"]) < *drain && int(&close["mono_ns"]) >= *closed - 1_000 * MS,
            "request {k}: the full close logged at {close} after the drain began ({drain}), not at the close ({closed})"
        );
        let last = |kind: &str| {
            lines_of(&view, kind)
                .into_iter()
                .rfind(|l| l["of"] == *conn)
                .map(|l| l["offset"].clone())
        };
        assert_eq!(
            (last("client_read"), last("host_write")),
            (Some(json!(wrote)), Some(json!(wrote))),
            "{k}"
        );
    }
    // The bodies were cut: uploads not delivered (R-406), the exit non-zero, the log OBSERVATION_INVALID.
    assert_eq!(status.code(), Some(1), "{status}");
    assert_invalid(&view, "exited 1");
    Ok(())
}

/// E3 (R-406; the reviewer's preline case): bytes the proxy accepted that no request line accounts for (a request
/// line the client cut before its CRLF and closed): their offset on a `client_read` line (never the bytes), no request,
/// the exit non-zero and the log OBSERVATION_INVALID. An idle connection (no byte) still ends cleanly.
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
    assert!(proxy.wait_relays(0, 5), "the idle connection did not end");
    let partial = b"POST /v1/commands HTTP/1.";
    let mut client = UnixStream::connect(&sock)?;
    let mut server = host.accept()?;
    client.write_all(partial)?;
    drop(client);
    let mut got = Vec::new();
    server.read_to_end(&mut got)?;
    assert_eq!(got, partial, "the accepted bytes were not passed on");
    drop(server);
    let (status, view, _) = proxy.stop_status()?;
    // The second connection accepted the partial line's bytes, no request line accounts for them: an upload not
    // delivered (R-406), the exit non-zero, the derivation names the connection.
    let accepts = lines_of(&view, "accept");
    assert_eq!(accepts.len(), 2, "{view}");
    let second = &accepts[1]["seq"];
    let read: Vec<&Value> = lines_of(&view, "client_read")
        .into_iter()
        .filter(|l| l["of"] == *second)
        .collect();
    assert_eq!(
        read.last().map(|l| &l["offset"]),
        Some(&json!(partial.len())),
        "{view}"
    );
    assert!(lines_of(&view, "request").is_empty(), "{view}");
    assert!(
        !view["lines"].to_string().contains("/v1/commands"),
        "a line carries the accepted bytes: {view}"
    );
    assert_invalid(&view, "exited 1");
    assert_eq!(exit_status(&view), 1);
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
    let (status, view, _) = proxy.stop_status()?;
    assert_derived(&view);
    let r = requests(&view);
    assert_eq!(r.len(), 1, "{view}");
    assert_eq!(
        r[0]["command"],
        json!(["SendInput", "m4-early"]),
        "the body's end after the response was not read: {}",
        r[0]
    );
    assert!(int(&r[0]["upload_done"]) > int(&r[0]["head"]), "{}", r[0]);
    assert!(status.success(), "{status}");
    Ok(())
}

// ---- DC-T10S2B-OBS r4: P4 and the real baselines of the detach and cache verdicts (R-500, R-508) -----------------

/// A run's driver log built around a REAL proxy log (argv: repo spec), written here by the grammar around the proxy's own lines:
/// its begin at the proxy's, the proxy line naming the real proxy, the attach just before the first accept, the first screen and
/// the stable instant at `stable`, and with `enter` the detach's lines (the Enter, the restore read 3 ms and the TUI's own end 4 ms
/// after it). Each run has its own driver and TUI identity (k); `tui`: the pid of its TUI instead, the process whose
/// connections are its own. The spec: {runs: [{proxy, k, enter, stable, tui}]}; out: every run's model (invalid), cache verdict,
/// detach sample and commands.
/// A model is read_run's alone (Amendment 8 C15), so the two logs are placed in a bound directory, as every synthetic log of
/// tests/bundle is (test_m4measure_rebound.placed): no run wrote these driver logs, and these models are no evidence.
const SYNTH: &str = r##"
import json, sys
from pathlib import Path
sys.path[:0] = [sys.argv[1] + '/scripts/product/m4measure', sys.argv[1] + '/tests/bundle']
import tui_path
from test_m4measure_rebound import placed
MS = 1_000_000
def driver(proxy, k, enter, stable, pid):
    p0 = proxy[0]
    accepts = [l['mono_ns'] for l in proxy if l['kind'] == 'accept']
    lines = []
    def add(kind, at, of=None, **fields):
        line = {'seq': len(lines), 'mono_ns': max(at, lines[-1]['mono_ns'] if lines else at), 'kind': kind}
        if of is not None:
            line['of'] = of
        line.update(fields)
        lines.append(line)
        return line['seq']
    t0 = p0['mono_ns']
    attach_at = min(accepts) - 1 if accepts else t0
    tui = {'unit': f'hoh-m4-tui-synth-{k}.scope', 'pid': pid or 2_100_000 + k, 'start_time': 1 + k}
    add('begin', t0, pid=2_000_000 + k, start_time=1 + k, boot_id=p0['boot_id'], time_ns=p0['time_ns'],
        capture_cap=tui_path.DRIVER_CAPTURE_CAP, cap_option=False, capture='on')
    add('plan', t0, of=0, bound_ns=2000 * MS, settle_ns=300 * MS)
    proxy_line = add('proxy', t0, of=0, pid=p0['pid'], start_time=p0['start_time'])
    release = add('release', t0, of=0)
    phase = add('phase', t0, of=0, size='80x24')
    attach = add('attach', attach_at, of=release)
    child = add('child', attach_at, of=attach, pid=tui['pid'])
    parsed = lines[add('out', stable, read_ns=stable, offset=1)]['mono_ns']
    frame = add('frame', stable, of=phase, end='show_cup', size='80x24', cursor=[22, 2], editor='>', event_seq=None)
    add('outcome', stable, of=frame, status='seen')
    add('settle', stable, of=attach, outcome='quiet', stable_mono_ns=parsed)
    published = add('tui', stable, of=child, **tui)
    add('registered', stable, of=published, **tui)
    add('check', stable, of=attach, ok=True)
    add('settle', stable, of=phase, outcome='quiet', stable_mono_ns=parsed)
    end = stable
    if enter is not None:
        add('entered', enter, of=add('enter', enter, of=frame, choice='脱离', poll=0))
        add('out', enter + 3 * MS, read_ns=enter + 3 * MS, offset=2)
        add('restore', enter + 3 * MS, of=child)
        end = enter + 4 * MS
        add('left', end, of=child, exit=0, signal=None, start_time=tui['start_time'])
    add('hangup', end - 1, of=0, master_closed=True)
    add('tui_exit', end, of=child, exit=0, signal=None, killed=False)
    add('proxy_exit', max(end + 50 * MS, proxy[-1]['mono_ns']), of=proxy_line, exit=0, signal=None, killed=False)
    add('exit', 0, status=0)
    return lines
spec = json.loads(sys.argv[2])
out = {'runs': []}
for r in spec['runs']:
    proxy, refused = tui_path.read_proxy(Path(r['proxy']).parent)
    if refused:
        sys.exit(f'{r["proxy"]}: {refused}')
    m = placed(proxy, driver(proxy, r['k'], r['enter'], r['stable'], r['tui']))
    out['runs'].append({'invalid': list(m.invalid), 'cache': tui_path.cache_verdict(m),
                        'detach': tui_path.detach_sample(m), 'commands': tui_path.command_facts(m)})
print(json.dumps(out))
"##;

/// The SYNTH view of the runs (each: its proxy log, k, the Enter or none, the stable instant, its TUI's pid or none).
type Synth = (PathBuf, i64, Option<i64>, i64, Option<u32>);
fn synth(runs: &[Synth]) -> R<Value> {
    let spec = json!({"runs": runs.iter().map(|(p, k, enter, stable, tui)| json!({
        "proxy": p, "k": k, "enter": enter, "stable": stable, "tui": tui})).collect::<Vec<_>>()});
    let out = Command::new("python3")
        .args(["-c", SYNTH])
        .arg(repository())
        .arg(spec.to_string())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::null())
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let view: Value = serde_json::from_slice(&out.stdout)?;
    if let Some(record) = std::env::var_os("HOH_M4T10_RECORD") {
        let to = Path::new(&record).join("synth");
        std::fs::create_dir_all(&to)?;
        for (p, k, ..) in runs {
            let name = format!(
                "{}-{k}.jsonl",
                p.parent()
                    .and_then(Path::file_name)
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            );
            std::fs::copy(p, to.join(name))?;
        }
    }
    Ok(view)
}

/// One command on a real proxy (scripted host): a SendInput's client, with the host's ends in `shape`: `answered` or `fin`
/// (round 4's fin.py: the host reads one byte and shuts its write side, the client sees the end and closes, an instant, then the
/// host drains the rest). The proxy log's path (kept in `keep`) and an instant on the shared CLOCK_MONOTONIC: after the answer,
/// or between the client's close and the drain.
fn command_run(shape: &str, keep: &Path) -> R<(PathBuf, i64)> {
    let host = Host::start()?;
    let log = keep.join(shape).join("proxy.jsonl");
    std::fs::create_dir_all(log.parent().unwrap_or(keep))?;
    let proxy = Proxy::start_with_log(host.project(), &log, log.parent().unwrap_or(keep))?;
    let raw_request = big_command(
        &format!("m4-{shape}"),
        if shape == "fin" { 300_000 } else { 200 },
    );
    let mut client = UnixStream::connect(host.project().join(".hoh/host.sock"))?;
    client.set_read_timeout(Some(Duration::from_secs(10)))?;
    client.set_write_timeout(Some(Duration::from_secs(10)))?;
    let mut server = host.accept()?;
    let at;
    if shape == "fin" {
        client.write_all(&raw_request)?;
        assert_eq!(take(&mut server, 1)?, raw_request[..1]);
        server.shutdown(std::net::Shutdown::Write)?;
        let mut end = [0u8; 1];
        assert_eq!(
            client.read(&mut end)?,
            0,
            "the host's end was not passed on"
        );
        drop(client);
        std::thread::sleep(Duration::from_millis(100));
        at = mono_ns();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(take(&mut server, raw_request.len() - 1)?, raw_request[1..]);
    } else {
        client.write_all(&raw_request)?;
        assert_eq!(take(&mut server, raw_request.len())?, raw_request);
        let answer = response(b"{}");
        server.write_all(&answer)?;
        assert_eq!(take(&mut client, answer.len())?, answer);
        at = mono_ns();
        drop(client);
    }
    drop(server);
    // The driver stops its proxy after the TUI's exit (B8, R4 `run.stop_order`): here that exit is SYNTH's `tui_exit`, 4 ms
    // after the instant.
    while mono_ns() <= at + 5 * MS {
        std::thread::sleep(Duration::from_millis(1));
    }
    let view = proxy.stop()?;
    assert_derived(&view);
    Ok((log, at))
}

/// The instant one millisecond after a proxy log's first connection.
fn settled(log: &Path) -> i64 {
    let first = lines(log).into_iter().find(|l| l["kind"] == "accept");
    first.map_or(0, |l| int(&l["mono_ns"])) + MS
}

/// S3-A R4: the proxy names the process at the other end of each connection (SO_PEERCRED), and a detach's sample has every
/// command of its own TUI and no other one's: the same real log, read for the process that sent the command and for another.
#[test]
fn t10s3a_a_command_is_the_tuis_whose_connection_sent_it() -> R {
    let keep = tempfile::Builder::new().prefix("m4t10s3a-dt-").tempdir()?;
    let (log, at) = command_run("answered", keep.path())?;
    let stable = settled(&log);
    let me = std::process::id();
    let view = synth(&[
        (log.clone(), 0, Some(at), stable, Some(me)),
        (log, 1, Some(at), stable, None),
    ])?;
    let own = json!([{"name": "SendInput", "command_id": "m4-answered"}]);
    for (k, commands) in [(0, own), (1, json!([]))] {
        let r = &view["runs"][k];
        assert_eq!(r["invalid"], json!([]), "{r}");
        assert_eq!(r["detach"]["commands"], commands, "{r}");
        assert_eq!(r["detach"]["choice"], "脱离", "{r}");
        // The host's answer as it came: its head read, its body the end of the request.
        let answered = &r["commands"]["attempts"][0];
        assert!(answered["response_mono_ns"].is_i64(), "{r}");
        assert_eq!(answered["ended_by"], "body", "{r}");
    }
    Ok(())
}

/// P4 (R-500, round 4's fin.py): the host's FIN first, passed on to the client, then the client's full close, then the
/// drain: no response can still come after the FIN passed on, so the request ends there (`host_close`) and the drain is
/// only its upload's completion (the round-4 candidate ended the request at the drain).
#[test]
fn t10s2b_fix4_p4_a_command_nobody_can_await_ends_at_the_hosts_fin() -> R {
    let keep = tempfile::Builder::new().prefix("m4t10s2b-dt-").tempdir()?;
    let (log, at) = command_run("fin", keep.path())?;
    let stable = settled(&log);
    let view = synth(&[(log, 0, Some(at), stable, None)])?;
    let r = &view["runs"][0];
    assert_eq!(r["invalid"], json!([]), "{r}");
    let a = &r["commands"]["attempts"][0];
    assert_eq!(a["ended_by"], "host_close", "{r}");
    assert!(int(&a["end_mono_ns"]) < at, "{r}");
    assert!(int(&a["upload_done_mono_ns"]) > at, "{r}");
    Ok(())
}

/// One cache run on a real proxy (scripted host): the getRun (watermark 5), a body page (bytes=0-1023), a descriptor
/// page (limit 200, 3 items), then the event stream: `drop` false gives events 6 and 7 after=5; `drop` true is the SSE
/// drop: the stream after=5 delivers event 6 and is cut by the host mid-chunk, the client reconnects after=0 and gets
/// events 1-3 again, each with its text (a replay of bodies the getRun's watermark already covers). The proxy log, the
/// instant after the body page (the stable screen), and the proxy's view.
fn cache_run(drop_stream: bool, keep: &Path) -> R<(PathBuf, i64)> {
    let host = Host::start()?;
    let log = keep
        .join(if drop_stream { "ssedrop" } else { "cache" })
        .join("proxy.jsonl");
    std::fs::create_dir_all(log.parent().unwrap_or(keep))?;
    let proxy = Proxy::start_with_log(host.project(), &log, log.parent().unwrap_or(keep))?;
    let json_response = |body: &str| {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    };
    let exchange = |raw_request: &[u8], answer: &[u8]| -> R {
        let (mut client, mut server) = host.pair(raw_request)?;
        take(&mut server, raw_request.len())?;
        server.write_all(answer)?;
        assert_eq!(take(&mut client, answer.len())?, answer);
        drop((client, server));
        Ok(())
    };
    exchange(
        &get("/v1/runs/r1"),
        &json_response(r#"{"run_id":"r1","watermark":5}"#),
    )?;
    let mut body_page =
        b"HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\nContent-Length: 1024\r\n\r\n"
            .to_vec();
    body_page.extend_from_slice(&[b'b'; 1024]);
    exchange(
        b"GET /v1/artifacts/a1 HTTP/1.1\r\nHost: localhost\r\nRange: bytes=0-1023\r\n\r\n",
        &body_page,
    )?;
    let stable = mono_ns();
    exchange(
        &get("/v1/runs/r1/timeline?limit=200"),
        &json_response(r#"{"items":[1,2,3]}"#),
    )?;
    let event = |id: u32| {
        format!("id: {id}\ndata: {{\"seq\":{id},\"payload\":{{\"text\":\"t{id}\"}}}}\n\n")
            .into_bytes()
    };
    let (mut client, mut server) = host.pair(&get("/v1/events?after=5"))?;
    take(&mut server, get("/v1/events?after=5").len())?;
    let wire = [SSE_HEAD, &chunk(&event(6))].concat();
    server.write_all(&wire)?;
    assert_eq!(take(&mut client, wire.len())?, wire);
    if drop_stream {
        // The host cuts the stream inside the next chunk; the client sees the end and reconnects from the start.
        server.write_all(b"40\r\nid: 7")?;
        assert_eq!(take(&mut client, 9)?, b"40\r\nid: 7");
        drop(server);
        let mut rest = Vec::new();
        client.read_to_end(&mut rest)?;
        drop(client);
        let (mut client, mut server) = host.pair(&get("/v1/events?after=0"))?;
        take(&mut server, get("/v1/events?after=0").len())?;
        let replay = [SSE_HEAD, &chunk(&[event(1), event(2), event(3)].concat())].concat();
        server.write_all(&replay)?;
        assert_eq!(take(&mut client, replay.len())?, replay);
        drop((client, server));
    } else {
        let more = chunk(&event(7));
        server.write_all(&more)?;
        assert_eq!(take(&mut client, more.len())?, more);
        drop((client, server));
    }
    let view = proxy.stop()?;
    assert_derived(&view);
    Ok((log, stable))
}

/// R-508 (real baselines of the cache verdict): a real proxy run whose attach window holds one getRun (watermark 5),
/// a body page and only events after the watermark is PASS; the SSE drop (the stream cut, the client reconnecting from
/// the start and receiving events 1-3 with their text again) is INITIAL_REPLAY. Each consumes the converter's facts.
#[test]
fn t10s2b_fix4_cache_baselines_pass_and_an_sse_drop_replays() -> R {
    let keep = tempfile::Builder::new()
        .prefix("m4t10s2b-cache-")
        .tempdir()?;
    let (log, stable) = cache_run(false, keep.path())?;
    let (drop_log, drop_stable) = cache_run(true, keep.path())?;
    let view = synth(&[
        (log, 0, None, stable, None),
        (drop_log, 1, None, drop_stable, None),
    ])?;
    let runs = view["runs"].as_array().cloned().unwrap_or_default();
    assert_eq!(runs.len(), 2, "{view}");
    for r in &runs {
        assert_eq!(r["invalid"], json!([]), "{r}");
    }
    assert_eq!(runs[0]["cache"]["status"], "PASS", "{}", runs[0]["cache"]);
    let replay = &runs[1]["cache"];
    assert_eq!(
        (&replay["status"], &replay["reason"], &replay["frames"]),
        (&json!("FAIL"), &json!("INITIAL_REPLAY"), &json!(3)),
        "{replay}"
    );
    Ok(())
}

//! TEST-064-01's in-check negative subcases of the M4 measurement (docs/cr/CR-028-m4-detailed-spec.md §5.1
//! 测量负例的检查内证据, M4A-1502; M4-T03 CTO decision Q1 = inventory §2.2). Each drives the one measurement
//! implementation, `scripts/product/m4measure` (wrapper, guardian, admission/merge, cleanup), as a subprocess:
//!
//! - `test_064_01_busy`: an independent wrapper, inherited lock descriptors closed and HOH_M4_LOCKS removed, contends
//!   for the two locks; its workload is a start marker. Gate mode (a verified exclusive parent context on the machine
//!   locks) contends for the parent check's real locks with the production 30 s budget; component mode (CI, pre-pr, a
//!   developer's cargo: no context) contends for a fixture pair this test holds, with a 3 s fixture budget. A context
//!   that is present but does not verify FAILS: never a fallback. No test here takes the machine locks itself.
//! - `test_064_01_noise`: synthetic windows of the three noise classes, an existing FAIL and a product overrun go
//!   through the same admission/merge component (`m4measure admit`); labelled synthetic.
//! - `test_064_01_cleanup`: a dummy runner under the same wrapper/guardian lifecycle code on a fixture lock pair (its
//!   own inodes, never the machine locks) is cancelled; then only the wrapper is SIGKILLed (the guardian ends the rest);
//!   then only the guardian is SIGKILLed (the wrapper cleans up itself). A competing wrapper cannot start until the
//!   registered tree is proven empty and both locks are released; every registered process has ended by then.
//!
//! With HOH_EVIDENCE_DIR set each writes its raw outputs under `$HOH_EVIDENCE_DIR/m4/<subcase>/` and a subrecord with
//! relative paths and sha256 (`m4measure subrecord`); the check's EXIT collector merges them. The children's expected
//! SKIPPED/78 results are values inside those records, never test-result rows of the parent check.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use serde_json::{Value, json};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn package() -> PathBuf {
    repository().join("scripts/product/m4measure")
}

/// `python3 scripts/product/m4measure <args>`, started through a python that closes every inherited descriptor above 2
/// and then execs it (the same process, so a signal to the child reaches the wrapper itself): no lock descriptor of an
/// ancestor reaches it, and it has no inherited measurement context.
fn m4(args: &[&str]) -> Command {
    let mut c = Command::new("python3");
    c.args([
        "-c",
        "import os, sys; os.closerange(3, os.sysconf('SC_OPEN_MAX')); os.execvp(sys.argv[1], sys.argv[1:])",
        "python3",
    ])
    .arg(package())
    .args(args)
    .env("PYTHONDONTWRITEBYTECODE", "1")
    .env_remove("HOH_M4_LOCKS")
    .env_remove("HOH_M4_GUARDIAN")
    .env_remove("HOH_M4_EXEC_ID")
    .env_remove("HOH_M4_OUT");
    c
}

/// Where a subcase keeps its raw files: `$HOH_EVIDENCE_DIR/m4/<name>/`, else a temporary directory.
struct Place {
    dir: PathBuf,
    evidence: Option<PathBuf>,
    _temp: Option<tempfile::TempDir>,
}

fn place(name: &str) -> R<Place> {
    if let Some(ev) = std::env::var_os("HOH_EVIDENCE_DIR") {
        let ev = PathBuf::from(ev);
        let dir = ev.join("m4").join(name);
        std::fs::create_dir_all(&dir)?;
        return Ok(Place {
            dir,
            evidence: Some(ev),
            _temp: None,
        });
    }
    let temp = tempfile::Builder::new()
        .prefix(&format!("m4t03-{name}-"))
        .tempdir()?;
    Ok(Place {
        dir: temp.path().to_path_buf(),
        evidence: None,
        _temp: Some(temp),
    })
}

impl Place {
    /// Keep a child's stdout/stderr as raw files; return their paths.
    fn keep(&self, stem: &str, out: &Output) -> R<Vec<PathBuf>> {
        let o = self.dir.join(format!("{stem}.stdout"));
        let e = self.dir.join(format!("{stem}.stderr"));
        std::fs::write(&o, &out.stdout)?;
        std::fs::write(&e, &out.stderr)?;
        Ok(vec![o, e])
    }

    /// Write the subrecord (input, assertions, sub-results, raw files by relative path and sha256) when in a check.
    fn record(&self, name: &str, record: &Value, raw: &[PathBuf]) -> R {
        let Some(ev) = &self.evidence else {
            return Ok(());
        };
        let input = self.dir.join("record-input.json");
        std::fs::write(&input, serde_json::to_vec_pretty(record)?)?;
        let mut c = m4(&["subrecord", "--name", name, "--record"]);
        c.arg(&input).env("HOH_EVIDENCE_DIR", ev);
        for f in raw {
            c.arg("--raw").arg(f);
        }
        let out = c.output()?;
        assert!(
            out.status.success(),
            "subrecord: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    }
}

fn read_json(path: &Path) -> R<Value> {
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

/// The test's own exclusive hold of a fixture lock pair, by a python holding both until its stdin closes.
struct FixtureHold(std::process::Child);

impl FixtureHold {
    fn take(dir: &Path) -> R<FixtureHold> {
        let code = "import sys; sys.path.insert(0, sys.argv[1]); import locks, pathlib\n\
                    ls = locks.LockSet.fixture(pathlib.Path(sys.argv[2])); locks.fixture_init(ls)\n\
                    h = locks.acquire_exclusive(ls, cap=5.0); print('held', flush=True); sys.stdin.read()";
        let mut child = Command::new("python3")
            .args(["-c", code])
            .arg(package())
            .arg(dir)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut line = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(child.stdout.take().ok_or("stdout")?),
            &mut line,
        )?;
        if line.trim() != "held" {
            let _ = child.kill();
            return Err(format!("fixture locks not held: {line:?}").into());
        }
        Ok(FixtureHold(child))
    }
}

impl Drop for FixtureHold {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

/// The inherited measurement context, verified by the kernel (`m4measure verify-inherited` in this process's
/// environment): None without HOH_M4_LOCKS; a context that is present but does not verify is an error (fail closed).
fn inherited() -> R<Option<Value>> {
    if std::env::var_os("HOH_M4_LOCKS").is_none() {
        return Ok(None);
    }
    let out = Command::new("python3")
        .arg(package())
        .arg("verify-inherited")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()?;
    if !out.status.success() {
        return Err(format!(
            "HOH_M4_LOCKS is set but does not verify (fail closed): {}",
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(Some(serde_json::from_slice(&out.stdout)?))
}

#[test]
fn test_064_01_busy() -> R {
    let context = inherited()?;
    let gate = context.as_ref().is_some_and(|c| c["gate"] == true);
    let place = place("busy")?;
    let marker = place.dir.join("load-started");
    let out_dir = place.dir.join("wrapper");
    let fixture = place.dir.join("locks");
    let _hold = if gate {
        None
    } else {
        Some(FixtureHold::take(&fixture)?)
    };
    let mut args: Vec<String> = vec![
        "exclusive".into(),
        "--out".into(),
        out_dir.display().to_string(),
    ];
    let cap = if gate {
        30.0
    } else {
        args.extend([
            "--fixture-locks".into(),
            fixture.display().to_string(),
            "--wait-cap".into(),
            "3".into(),
        ]);
        3.0
    };
    args.extend(["--".into(), "touch".into(), marker.display().to_string()]);
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let t0 = Instant::now();
    let out = m4(&argv).output()?;
    let elapsed = t0.elapsed();
    let mut raw = place.keep("wrapper", &out)?;
    let record = read_json(&out_dir.join("wrapper.json"))?;
    raw.push(out_dir.join("wrapper.json"));
    raw.push(out_dir.join("busy.json"));
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let checks = json!({
        "exit_78": out.status.code() == Some(78),
        "reason_busy": record["reason"] == "MEASUREMENT_BUSY" && stderr.contains("MEASUREMENT_BUSY"),
        "load_started_0": record["load_started"] == 0 && !marker.exists(),
        "waited_within_cap": record["waited_s"].as_f64().is_some_and(|w| w <= cap + 0.5),
        "elapsed_within_cap": elapsed <= Duration::from_secs_f64(cap + 10.0),
        "gate_flag": record["gate"] == gate,
        "inherited_context_still_verifies": !gate || inherited()?.is_some(),
    });
    place.record(
        "busy",
        &json!({
            "mode": if gate { "gate" } else { "component" }, "gate": gate, "label": if gate { "gate" } else { "component" },
            "argv": args, "context": context, "wait_cap_s": cap, "elapsed_s": elapsed.as_secs_f64(),
            "child": {"exit": out.status.code(), "result": record["result"], "reason": record["reason"],
                      "admission": record["admission"], "waited_s": record["waited_s"],
                      "fds_at_start": record["fds_at_start"]},
            "assertions": checks,
        }),
        &raw,
    )?;
    for (name, ok) in checks.as_object().ok_or("checks")? {
        assert_eq!(ok, &json!(true), "{name}: {record}\n{stderr}");
    }
    Ok(())
}

/// One synthetic noise case through `m4measure admit`: its verdict, merged rows and exit.
fn admit(
    place: &Place,
    case: &str,
    windows: &[Value],
    tree: &Value,
    rows: &[Value],
) -> R<(Value, Vec<Value>, i32, Vec<PathBuf>)> {
    let dir = place.dir.join(case);
    std::fs::create_dir_all(&dir)?;
    let w = dir.join("windows.jsonl");
    std::fs::write(
        &w,
        windows.iter().map(|v| format!("{v}\n")).collect::<String>(),
    )?;
    let t = dir.join("tree.json");
    std::fs::write(&t, tree.to_string())?;
    let r = dir.join("rows.in.jsonl");
    std::fs::write(
        &r,
        rows.iter().map(|v| format!("{v}\n")).collect::<String>(),
    )?;
    let o = dir.join("out");
    let out = m4(&["admit", "--windows"])
        .arg(&w)
        .args(["--start", "0.5", "--end", "3.5", "--tree"])
        .arg(&t)
        .arg("--rows")
        .arg(&r)
        .args(["--affected", "TEST-064-01,TEST-064-02", "--out"])
        .arg(&o)
        .output()?;
    let mut raw = place.keep(&format!("{case}/admit"), &out)?;
    let verdict = read_json(&o.join("verdict.json"))?;
    let merged = std::fs::read_to_string(o.join("rows.jsonl"))?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<Vec<Value>, _>>()?;
    raw.extend([w, t, r, o.join("verdict.json"), o.join("rows.jsonl")]);
    Ok((verdict, merged, out.status.code().unwrap_or(-1), raw))
}

/// A synthetic noise case: name, windows, rows, the expected verdict status, noise class and exit.
type NoiseCase<'a> = (
    &'a str,
    Vec<Value>,
    Vec<Value>,
    &'a str,
    Option<&'a str>,
    i32,
);

#[test]
fn test_064_01_noise() -> R {
    let place = place("noise")?;
    let tree =
        json!({"tree_cgroups": ["/user.slice/hoh-m4-manager-x.scope"], "declared_cgroups": []});
    let ours = json!({"pid": 10, "tid": 10, "start": "5", "comm": "hoh", "cgroup": "/user.slice/hoh-m4-manager-x.scope/h",
                      "kthread": false, "runner_descendant": false});
    let stranger = json!({"pid": 99, "tid": 99, "start": "7", "comm": "rustc", "cgroup": "/user.slice/other.scope",
                          "kthread": false, "runner_descendant": false});
    let w = |mono: f64, tasks: Vec<Value>, cover: bool| json!({"mono": mono, "wall": mono, "lock_coverage": cover, "tasks": tasks});
    let pass = |id: &str| json!({"schema_version": "1.0", "test_id": id, "name": format!("synthetic::{id}"), "status": "PASS"});
    let fail = |id: &str| json!({"schema_version": "1.0", "test_id": id, "name": format!("synthetic::{id}"), "status": "FAIL"});
    let quiet = vec![
        w(1.0, vec![ours.clone()], true),
        w(2.0, vec![], true),
        w(3.0, vec![], true),
    ];
    let cases: Vec<NoiseCase> = vec![
        (
            "unregistered_workload",
            vec![
                w(1.0, vec![stranger], true),
                w(2.0, vec![], true),
                w(3.0, vec![], true),
            ],
            vec![pass("TEST-064-01")],
            "NOISE",
            Some("unregistered_workload"),
            78,
        ),
        (
            "observation_gap",
            vec![w(1.0, vec![], true), w(3.2, vec![], true)],
            vec![pass("TEST-064-01")],
            "NOISE",
            Some("observation_gap"),
            78,
        ),
        (
            "lock_coverage_unverifiable",
            vec![
                w(1.0, vec![], true),
                w(2.0, vec![], false),
                w(3.0, vec![], true),
            ],
            vec![pass("TEST-064-01")],
            "NOISE",
            Some("lock_coverage_unverifiable"),
            78,
        ),
        (
            "existing_fail_kept",
            vec![w(1.0, vec![], true), w(3.2, vec![], true)],
            vec![pass("TEST-064-01"), fail("TEST-064-02")],
            "NOISE",
            Some("observation_gap"),
            1,
        ),
        (
            "product_overrun_stays_fail",
            quiet,
            vec![fail("TEST-064-02")],
            "OK",
            None,
            1,
        ),
    ];
    let mut results = serde_json::Map::new();
    let mut raw = Vec::new();
    let mut failures = Vec::new();
    for (case, windows, rows, status, class, code) in cases {
        let (verdict, merged, exit, files) = admit(&place, case, &windows, &tree, &rows)?;
        raw.extend(files);
        let by = |id: &str| {
            merged
                .iter()
                .find(|r| r["test_id"] == id)
                .cloned()
                .unwrap_or(Value::Null)
        };
        let mut ok = verdict["status"] == status && exit == code;
        if let Some(class) = class {
            ok &= verdict["classes"] == json!([class]);
            let row = by("TEST-064-01");
            ok &= row["status"] == "SKIPPED"
                && serde_json::from_str::<Value>(row["detail"].as_str().unwrap_or("{}"))?["reason"]
                    == "MEASUREMENT_NOISE";
        }
        if rows.iter().any(|r| r["status"] == "FAIL") {
            ok &= by("TEST-064-02")["status"] == "FAIL";
        }
        if !ok {
            failures.push(case);
        }
        results.insert(case.into(), json!({"input": {"windows": windows, "rows": rows}, "verdict": verdict,
            "merged": merged, "exit": exit, "expected": {"status": status, "class": class, "exit": code}, "ok": ok}));
    }
    place.record(
        "noise",
        &json!({"label": "synthetic", "mode": "component", "gate": false, "component": "scripts/product/m4measure/admission.py (evaluate, merge)",
                "release_statistics": false, "cases": results, "failures": failures}),
        &raw,
    )?;
    assert!(failures.is_empty(), "{failures:?}: {results:?}");
    Ok(())
}

/// The start time (field 22 of /proc/<pid>/stat) of a live process, or None.
fn start_time(pid: i64) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    Some(
        stat.rsplit_once(')')?
            .1
            .split_whitespace()
            .nth(19)?
            .to_owned(),
    )
}

/// Whether the process `pid` started at `start` is still alive.
fn alive_as(pid: i64, start: &str) -> bool {
    start_time(pid).is_some_and(|s| s == start)
}

/// SIGKILL to one process through a pidfd opened for it and checked against its start time afterwards (never a pid or
/// a process group alone: either may name another process by then).
fn kill_identity(pid: i64, start: &str) {
    let Some(p) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return;
    };
    if let Ok(fd) = rustix::process::pidfd_open(p, rustix::process::PidfdFlags::empty())
        && alive_as(pid, start)
    {
        let _ = rustix::process::pidfd_send_signal(&fd, rustix::process::Signal::KILL);
    }
}

/// Every process identity a dummy run's manifest names (its registered processes).
fn manifest_identities(manifest: &Value) -> Vec<(i64, String)> {
    manifest["manifest"]["processes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p["pid"].as_i64()?, p["start"].as_str()?.to_owned())))
        .collect()
}

/// What a failed dummy run must not leave behind: the barrier is opened (so its cleanup can finish) and every process
/// this test started, or the run registered, still alive as itself gets SIGKILL by pidfd. Only those processes.
struct Leftovers {
    wrapper: (i64, String),
    barrier: PathBuf,
    manifest: PathBuf,
}

impl Drop for Leftovers {
    fn drop(&mut self) {
        let _ = std::fs::write(&self.barrier, b"");
        kill_identity(self.wrapper.0, &self.wrapper.1);
        if let Ok(m) = read_json(&self.manifest) {
            for (pid, start) in manifest_identities(&m) {
                kill_identity(pid, &start);
            }
        }
    }
}

/// How a dummy run ends: the wrapper's child handle, its exec id (unit names) and its records directory.
type Ending<'a> = &'a dyn Fn(&std::process::Child, &str) -> R;

/// One dummy-runner lifecycle under the fixture locks, ended by `end` once its tree is up.
fn dummy_run(place: &Place, variant: &str, end: Ending) -> R<Value> {
    let dir = place.dir.join(variant);
    std::fs::create_dir_all(&dir)?;
    let locks = dir.join("locks");
    std::fs::create_dir_all(&locks)?;
    let init = Command::new("python3")
        .args(["-c", "import sys; sys.path.insert(0, sys.argv[1]); import locks, pathlib; locks.fixture_init(locks.LockSet.fixture(pathlib.Path(sys.argv[2])))"])
        .arg(package())
        .arg(&locks)
        .status()?;
    assert!(init.success());
    let barrier = dir.join("barrier");
    let ready = dir.join("ready");
    let tree = dir.join("tree.json");
    let pkg = package();
    let exec_id = format!(
        "t064c-{variant}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis()
    );
    // The dummy runner: an outer scope with a setsid descendant, every process in it registered by pid and start time.
    let script = format!(
        "set -e; py() {{ python3 {pkg} \"$@\"; }}\n\
         py outer-scope --name hoh-m4-manager-$HOH_M4_EXEC_ID --ready {tree} -- bash -c 'setsid sleep 600 & exec sleep 600' &\n\
         while [ ! -s {tree} ]; do sleep 0.05; done\n\
         cg=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))[\"cgroup\"])' {tree})\n\
         while [ $(wc -l < /sys/fs/cgroup$cg/cgroup.procs) -lt 2 ]; do sleep 0.05; done\n\
         for p in $(cat /sys/fs/cgroup$cg/cgroup.procs); do\n\
           s=$(python3 -c 'import sys; print(open(f\"/proc/{{sys.argv[1]}}/stat\").read().rsplit(\")\",1)[1].split()[19])' $p)\n\
           py register \"{{\\\"kind\\\":\\\"process\\\",\\\"pid\\\":$p,\\\"start\\\":\\\"$s\\\",\\\"role\\\":\\\"descendant\\\"}}\" >/dev/null\n\
         done\n\
         touch {ready}; wait\n",
        pkg = pkg.display(),
        tree = tree.display(),
        ready = ready.display()
    );
    let out_dir = dir.join("wrapper");
    let mut wrapper = m4(&["exclusive", "--fixture-locks"]);
    wrapper
        .arg(&locks)
        .args(["--exec-id", &exec_id])
        .args(["--wait-cap", "3", "--cleanup-s", "120", "--barrier"])
        .arg(&barrier)
        .arg("--out")
        .arg(&out_dir)
        .args(["--", "bash", "-c", &script])
        .stdout(std::fs::File::create(dir.join("wrapper.stdout"))?)
        .stderr(std::fs::File::create(dir.join("wrapper.stderr"))?)
        .process_group(0);
    let mut child = wrapper.spawn()?;
    let wrapper_id = i64::from(child.id());
    let _guard = Leftovers {
        wrapper: (wrapper_id, start_time(wrapper_id).unwrap_or_default()),
        barrier: barrier.clone(),
        manifest: out_dir.join("guardian/manifest.json"),
    };
    let limit = Instant::now() + Duration::from_secs(60);
    while !ready.exists() {
        if Instant::now() > limit || child.try_wait()?.is_some() {
            return Err(format!(
                "{variant}: the dummy runner never got ready: {}",
                std::fs::read_to_string(dir.join("wrapper.stderr")).unwrap_or_default()
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let manifest = read_json(&out_dir.join("guardian/manifest.json"))?;
    let registered = manifest_identities(&manifest);
    let scope_cgroup = read_json(&tree)?["cgroup"]
        .as_str()
        .ok_or("cgroup")?
        .to_owned();
    let tree_dir = PathBuf::from(format!("/sys/fs/cgroup{scope_cgroup}"));
    end(&child, &exec_id)?;
    let ended_at = Instant::now();
    // Cleanup is held at the barrier: the tree is still there and a competing load cannot start.
    let blocked_marker = dir.join("competitor-blocked-started");
    let blocked = m4(&["exclusive", "--fixture-locks"])
        .arg(&locks)
        .args(["--wait-cap", "2", "--out"])
        .arg(dir.join("competitor-blocked"))
        .args(["--", "touch"])
        .arg(&blocked_marker)
        .output()?;
    let tree_alive_at_barrier = tree_dir.exists();
    std::fs::write(&barrier, b"")?;
    let released_by_barrier = Instant::now();
    // The wrapper ends only after the cleanup proof (its guardian's, or its own when the guardian is gone), which the
    // barrier held back until now; a SIGKILLed wrapper has ended already, so wait for the guardian's release instead.
    let wrapper_status =
        wait_bounded(&mut child, Duration::from_secs(90)).map_err(|e| format!("{variant}: {e}"))?;
    let released_path = out_dir.join("guardian/released.json");
    let own_path = out_dir.join("wrapper-cleanup.json");
    let limit = Instant::now() + Duration::from_secs(60);
    while !released_path.exists() && !own_path.exists() {
        if Instant::now() > limit {
            return Err(format!("{variant}: no release within 60 s of the barrier").into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let after_marker = dir.join("competitor-after-started");
    let after = m4(&["exclusive", "--fixture-locks"])
        .arg(&locks)
        .args(["--wait-cap", "30", "--out"])
        .arg(dir.join("competitor-after"))
        .args(["--", "touch"])
        .arg(&after_marker)
        .output()?;
    let alive_after: Vec<&(i64, String)> = registered
        .iter()
        .filter(|(pid, start)| alive_as(*pid, start))
        .collect();
    let by_wrapper = own_path.exists();
    let cleanup_path = if by_wrapper {
        own_path.clone()
    } else {
        out_dir.join("guardian/cleanup.json")
    };
    let cleanup = read_json(&cleanup_path)?;
    let wrapper_json = out_dir.join("wrapper.json");
    let wrapper_rec = read_json(&wrapper_json).unwrap_or(Value::Null);
    let released_mono = if by_wrapper {
        wrapper_rec["released"]["closed_mono"].as_f64()
    } else {
        read_json(&released_path)?["released"]["mono"].as_f64()
    };
    let competitor = read_json(&dir.join("competitor-after/wrapper.json"))?;
    let acquired = competitor["admission"][1]["acquired_mono"]
        .as_f64()
        .unwrap_or(f64::NAN);
    let competitor_noise = competitor["cleanup"]["verdict"]["status"] == "NOISE";
    let proc_ended = cleanup["steps"]["processes"]
        .as_array()
        .is_some_and(|ps| ps.len() >= 3 && ps.iter().all(|p| p["result"] == "ended"));
    let mut checks = json!({
        "competitor_blocked_78": blocked.status.code() == Some(78) && !blocked_marker.exists(),
        "tree_alive_until_barrier": tree_alive_at_barrier,
        "cleanup_proved": cleanup["ok"] == true && proc_ended,
        "registered_processes_ended": alive_after.is_empty(),
        "scope_gone": !tree_dir.exists()
            && cleanup["steps"]["scopes"].as_array().is_some_and(|rows| {
                rows.iter().any(|r| r["role"] == "outer")
                    && rows.iter().any(|r| r["role"] == "work")
                    && rows.iter().all(|r| r["result"] == "removed" || r["result"] == "empty")
            }),
        "release_after_proof": cleanup["finished"]["mono"].as_f64().zip(released_mono).is_some_and(|(f, r)| f <= r),
        // A NOISE verdict (another load on this shared machine's measured CPUs) makes the competitor 78, not 0.
        "competitor_after_release": (after.status.code() == Some(0) || (after.status.code() == Some(78) && competitor_noise))
            && after_marker.exists() && released_mono.is_some_and(|r| r <= acquired),
        "proof_within_30s_of_barrier": cleanup["proof_s"].as_f64().is_some_and(|p| p <= 30.0 + released_by_barrier.duration_since(ended_at).as_secs_f64()),
    });
    let facts = match variant {
        "wrapper-sigkill" => {
            checks["guardian_cleaned_up_after_runner_died"] =
                json!(!by_wrapper && cleanup["trigger"]["reason"] == "runner_died");
            checks["wrapper_killed"] = json!(wrapper_status.code().is_none());
            json!({"wrapper_json": if wrapper_json.exists() { "present" } else { "absent: the runner was SIGKILLed before it could write one" }})
        }
        "guardian-sigkill" => {
            checks["wrapper_cleaned_up_after_guardian_died"] = json!(
                by_wrapper
                    && wrapper_rec["reason"] == "guardian_died"
                    && wrapper_rec["cleanup"]["by"] == "wrapper"
                    && wrapper_status.code() == Some(1)
            );
            json!({"guardian_released_json": released_path.exists()})
        }
        _ => {
            checks["guardian_cleaned_up"] = json!(!by_wrapper);
            json!({})
        }
    };
    let mut raw: Vec<PathBuf> = [
        wrapper_json,
        out_dir.join("guardian/cleanup.json"),
        released_path,
        own_path,
        out_dir.join("guardian/manifest.json"),
        out_dir.join("guardian/guardian.jsonl"),
        dir.join("competitor-blocked/wrapper.json"),
        dir.join("competitor-after/wrapper.json"),
        dir.join("wrapper.stdout"),
        dir.join("wrapper.stderr"),
    ]
    .into_iter()
    .filter(|p| p.is_file())
    .collect();
    raw.extend(place.keep(&format!("{variant}/competitor-blocked"), &blocked)?);
    raw.extend(place.keep(&format!("{variant}/competitor-after"), &after)?);
    Ok(
        json!({"variant": variant, "exec_id": exec_id, "manifest": manifest["manifest"], "cleanup_by": if by_wrapper { "wrapper" } else { "guardian" },
              "cleanup_trigger": cleanup["trigger"], "cleanup_steps": cleanup["steps"], "released_mono": released_mono,
              "wrapper_exit": wrapper_status.code(), "facts": facts, "alive_after_release": alive_after,
              "competitor_acquired_mono": acquired, "competitor_workload": competitor["workload"]["start"].clone(),
              "assertions": checks, "raw": raw.iter().map(|p| p.display().to_string()).collect::<Vec<_>>()}),
    )
}

/// The wrapper's exit within `limit`, or an error (the caller's Leftovers guard then ends what is left): a wrapper that
/// never ends after its proof fails the test instead of hanging it (M4T03A-207).
fn wait_bounded(child: &mut std::process::Child, limit: Duration) -> R<std::process::ExitStatus> {
    let end = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() > end {
            return Err(format!(
                "the wrapper did not end within {} s of the barrier",
                limit.as_secs()
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn test_064_01_cleanup() -> R {
    let context = inherited()?;
    let place = place("cleanup")?;
    let cancel = dummy_run(&place, "cancel", &|child, _| {
        // A cancel reaches the wrapper (the runner) as SIGTERM, as run_check's timeout sends it.
        let pid = rustix::process::Pid::from_raw(i32::try_from(child.id())?).ok_or("pid")?;
        rustix::process::kill_process(pid, rustix::process::Signal::TERM)?;
        Ok(())
    })?;
    let wrapper_killed = dummy_run(&place, "wrapper-sigkill", &|child, _| {
        // SIGKILL to the dummy runner only (the wrapper, an unreaped child of this test): the guardian must end the
        // workload, its scope and the setsid descendant itself (M4T03A-101). Nothing else is signalled here.
        let pid = rustix::process::Pid::from_raw(i32::try_from(child.id())?).ok_or("pid")?;
        rustix::process::kill_process(pid, rustix::process::Signal::KILL)?;
        Ok(())
    })?;
    let guardian_killed = dummy_run(&place, "guardian-sigkill", &|_, exec_id| {
        // SIGKILL to the guardian service only: the wrapper must clean up itself before releasing (M4T03A-100).
        let out = Command::new("systemctl")
            .args(["--user", "kill", "-s", "KILL"])
            .arg(format!("hoh-m4-guardian-{exec_id}.service"))
            .output()?;
        if !out.status.success() {
            return Err(format!("systemctl kill: {}", String::from_utf8_lossy(&out.stderr)).into());
        }
        Ok(())
    })?;
    let parent_locks_kept = context.is_none() || inherited()?.is_some();
    let runs = [&cancel, &wrapper_killed, &guardian_killed];
    let mut raw = Vec::new();
    for run in runs {
        for p in run["raw"].as_array().ok_or("raw")? {
            raw.push(PathBuf::from(p.as_str().ok_or("path")?));
        }
    }
    let ok = |run: &Value| {
        run["assertions"]
            .as_object()
            .is_some_and(|m| m.values().all(|v| v == true))
    };
    place.record(
        "cleanup",
        &json!({"label": "component", "mode": "component", "gate": false, "fixture_locks": true, "context": context,
                "parent_locks_kept": parent_locks_kept, "cancel": cancel, "wrapper_sigkill": wrapper_killed,
                "guardian_sigkill": guardian_killed}),
        &raw,
    )?;
    for run in runs {
        assert!(ok(run), "{}: {run}", run["variant"]);
    }
    assert!(parent_locks_kept);
    Ok(())
}

mod installed;

/// `m4measure register <item>` with this process's measurement context (HOH_M4_GUARDIAN).
fn register(item: &Value) -> R<Value> {
    let out = Command::new("python3")
        .arg(package())
        .arg("register")
        .arg(item.to_string())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()?;
    if !out.status.success() {
        return Err(format!("register {item}: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}

fn start_of(pid: u32) -> R<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    Ok(stat
        .rsplit_once(')')
        .ok_or("stat")?
        .1
        .split_whitespace()
        .nth(19)
        .ok_or("starttime")?
        .to_owned())
}

fn cgroup_of(pid: u32) -> R<String> {
    Ok(std::fs::read_to_string(format!("/proc/{pid}/cgroup"))?
        .lines()
        .find_map(|l| l.strip_prefix("0::"))
        .ok_or("no cgroup v2 line")?
        .to_owned())
}

/// The identity of a live process and its cgroup: pid, start time, pgid, cgroup and the inode of each cgroup directory
/// from the root down, with the limits each one sets (per-sample attribution, CR-028 section 5.1 item 5).
fn identity(pid: u32) -> R<Value> {
    use std::os::unix::fs::MetadataExt as _;
    let cgroup = cgroup_of(pid)?;
    let mut chain = Vec::new();
    let mut dir = PathBuf::from("/sys/fs/cgroup");
    for part in cgroup.split('/').filter(|p| !p.is_empty()) {
        dir.push(part);
        let read = |f: &str| {
            std::fs::read_to_string(dir.join(f))
                .map(|t| t.trim().to_owned())
                .ok()
        };
        chain.push(json!({"dir": part, "ino": std::fs::metadata(&dir)?.ino(), "memory.max": read("memory.max"),
                          "memory.swap.max": read("memory.swap.max"), "cpu.max": read("cpu.max")}));
    }
    let pgid = rustix::process::getpgid(rustix::process::Pid::from_raw(i32::try_from(pid)?))
        .map(|p| p.as_raw_nonzero().get())
        .ok();
    Ok(
        json!({"pid": pid, "start": start_of(pid)?, "pgid": pgid, "cgroup": cgroup, "chain": chain,
              "boot_id": std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?.trim()}),
    )
}

/// The fake claude of the lifecycle experiment (2.1.318 by its recorded probe answers): a turn of the developer Task T1
/// leaves a setsid descendant (its own session, so no process group reaches it) and then never ends; any other turn
/// (the Commander's) replays the recorded `success` turn.
fn hanging_claude(bin: &Path) -> R {
    let protocol = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/protocol");
    std::fs::create_dir_all(bin.join("claude.d"))?;
    installed::script(
        &bin.join("claude"),
        &format!(
            "#!/bin/bash\nf='{protocol}/claude/2.1.318'; d='{bin}/claude.d'\n\
             case \"$1\" in --version) echo '2.1.318 (Claude Code)'; exit 0;; --help) cat \"$f/help.txt\"; exit 0;; esac\n\
             cat > \"$d/stdin.$$\"\n\
             case \"$HOH_ATTEMPT_ID\" in\n\
              *T1/attempt*)\n\
               setsid sleep 3600 < /dev/null > /dev/null 2>&1 &\n\
               echo $! > \"$d/descendant.part\"; echo $$ > \"$d/agent.pid\"; mv \"$d/descendant.part\" \"$d/descendant.pid\"\n\
               head -n 1 \"$f/success/stdout.jsonl\"\n\
               while [ ! -e \"$d/never\" ]; do sleep 0.1; done;;\n\
             esac\n\
             cat \"$f/success/stdout.jsonl\"\n",
            bin = bin.display()
        ),
    )
}

/// M4-T03 lifecycle delivery experiment (CR-028 section 5.1 检查进程生命周期; M4A-1502: delivery evidence, not
/// TEST-064-01 gate evidence; no TEST id). Run only under the measurement wrapper by
/// scripts/dev/m4_lifecycle_experiment.py, which then ends it normally, by failure, by its phase limit, by a cancel or
/// by SIGKILL. It starts the private manager in the outer scope hoh-m4-manager-<execution> (RuntimeMaxSec=3600, root
/// on the project disk), the product host on the service path (installed hoh, hoh-host@ unit) or the scope path (this
/// build's hoh, not the installed one: client::delegated_scope), and a Commander Attempt whose fake agent leaves a
/// setsid descendant in the Attempt cgroup; registers every object with the guardian before ending as told.
/// A RuntimeMaxSec of at most `secs` that also ends no later than the measurement's work scope
/// (HOH_M4_WORK_SCOPE_END, epoch seconds), as scripts/product/m4measure bounds the scopes it starts (DC-M4T03B 4).
fn work_scope_bound(secs: u32) -> u32 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    std::env::var("HOH_M4_WORK_SCOPE_END")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .map_or(secs, |end| {
            let left = (end - now).clamp(1.0, f64::from(secs));
            // In [1, secs]: the cast neither truncates a sign nor overflows.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let left = left as u32;
            left
        })
}

#[test]
#[ignore = "M4-T03 lifecycle experiment: only under scripts/dev/m4_lifecycle_experiment.py"]
fn m4_lifecycle_driver() -> R {
    let path = std::env::var("M4_DRIVER_PATH")?;
    let mode = std::env::var("M4_DRIVER_MODE")?;
    let exec = std::env::var("HOH_M4_EXEC_ID")?;
    let out = PathBuf::from(std::env::var("M4_DRIVER_OUT")?);
    std::fs::create_dir_all(&out)?;
    let scope = format!("hoh-m4-manager-{exec}");
    register(&json!({"kind": "scope", "name": format!("{scope}.scope"), "role": "outer"}))?;
    let manager = installed::Manager::start_with(installed::Options {
        scope: Some(scope.clone()),
        runtime_max_sec: work_scope_bound(3600),
        // The project disk (never a tmpfs), given by the experiment (CR28D-302).
        root_in: Some(PathBuf::from(std::env::var("M4_ROOT_PARENT")?)),
        prefix: "m4spec-",
    })?;
    let cgroup = manager
        .cgroup()
        .strip_prefix("/sys/fs/cgroup")?
        .display()
        .to_string();
    let cgroup = format!("/{cgroup}");
    register(
        &json!({"kind": "scope", "name": format!("{scope}.scope"), "cgroup": cgroup, "role": "outer"}),
    )?;
    register(&json!({"kind": "root", "path": manager.root()}))?;
    let manager_pid = manager.pid().ok_or("no manager")?;
    register(
        &json!({"kind": "process", "pid": manager_pid, "start": start_of(manager_pid)?, "role": "private-manager"}),
    )?;
    let root = manager.root().to_path_buf();
    let project = root.join("p");
    std::fs::create_dir(&project)?;
    let git = manager
        .command("git")
        .args(["init", "-q"])
        .current_dir(&project)
        .output()?;
    assert!(git.status.success());
    let project = std::fs::canonicalize(project)?;
    let hoh = if path == "service" {
        let bundle = installed::stage_bundle(&root.join("bundle"), b"")?;
        let installed_out =
            manager.install(&bundle, &["--project", project.to_str().ok_or("path")?])?;
        assert_eq!(
            installed_out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&installed_out.stderr)
        );
        manager.home().join(".local/bin/hoh")
    } else {
        PathBuf::from(env!("CARGO_BIN_EXE_hoh"))
    };
    hanging_claude(&manager.bin())?;
    {
        use std::io::Write as _;
        std::fs::create_dir_all(project.join(".hoh"))?;
        let mut text = "config_version = \"1.0\"\n".to_owned();
        for (role, binding) in hoh_core::config::Config::default().team {
            if binding.agent.as_str() != "claude" {
                text.push_str(&format!("[team.{role}]\nagent = \"claude\"\n"));
            }
        }
        std::fs::File::create(project.join(".hoh/config.toml"))?.write_all(text.as_bytes())?;
    }
    let tools = root.join("tools");
    std::fs::create_dir(&tools)?;
    for tool in [
        "cat",
        "head",
        "sleep",
        "python3",
        "systemctl",
        "systemd-run",
        "setsid",
        "mv",
    ] {
        let found = ["/usr/bin", "/bin"]
            .iter()
            .map(|d| Path::new(d).join(tool))
            .find(|p| p.exists())
            .ok_or(format!("no {tool}"))?;
        std::os::unix::fs::symlink(found, tools.join(tool))?;
    }
    let search = format!(
        "{}:{}:{}",
        manager.bin().display(),
        tools.display(),
        manager.home().join(".local/bin").display()
    );
    let calls = std::cell::Cell::new(0u32);
    let run_hoh = |goal: &str| -> R<Output> {
        if path == "service" {
            return Ok(manager
                .command(&hoh)
                .env("PATH", &search)
                .args(["-p", goal, "--detach", "--output", "json"])
                .current_dir(&project)
                .stdin(Stdio::null())
                .output()?);
        }
        // The scope path: the client runs as a transient service of the private manager, inside its delegated tree, so
        // the scope systemd-run asks for can take the host in. From outside that tree the private manager cannot move
        // the client's child ("Job failed") and the client starts its host directly, outside the measurement.
        calls.set(calls.get() + 1);
        let n = calls.get();
        let (o, e, x) = (
            root.join(format!("client-{n}.out")),
            root.join(format!("client-{n}.err")),
            root.join(format!("client-{n}.exit")),
        );
        let mut c = manager.command("systemd-run");
        c.args(["--user", "--quiet", "--collect"])
            .arg(format!("--unit=hoh-m4-client-{n}"))
            .arg("-p")
            .arg(format!("WorkingDirectory={}", project.display()))
            .arg("-p")
            .arg(format!("StandardOutput=file:{}", o.display()))
            .arg("-p")
            .arg(format!("StandardError=file:{}", e.display()));
        for (key, value) in manager.vars() {
            c.arg(format!("--setenv={key}={}", value.to_string_lossy()));
        }
        let started = c
            .arg(format!("--setenv=PATH={search}"))
            .arg(format!("--setenv=EXIT_FILE={}", x.display()))
            .args([
                "--",
                "/bin/sh",
                "-c",
                "\"$0\" \"$@\"; echo $? > \"$EXIT_FILE\"",
            ])
            .arg(&hoh)
            .args(["-p", goal, "--detach", "--output", "json"])
            .output()?;
        if !started.status.success() {
            return Err(
                format!("client unit: {}", String::from_utf8_lossy(&started.stderr)).into(),
            );
        }
        let limit = Instant::now() + Duration::from_secs(120);
        while !x.exists() {
            if Instant::now() > limit {
                return Err("the client unit did not end within 120 s".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let code: i32 = std::fs::read_to_string(&x)?.trim().parse()?;
        Ok(Output {
            status: std::os::unix::process::ExitStatusExt::from_raw(code << 8),
            stdout: std::fs::read(&o)?,
            stderr: std::fs::read(&e)?,
        })
    };
    // A first run creates the host's database (BLOCKED on no_spec); the approved spec then lets R wake its Commander.
    let first = run_hoh("规格之前")?;
    assert_eq!(
        first.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let db = project.join(".hoh/state.db");
    let seed = Command::new("python3")
        .args(["-c", "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.execute(\"INSERT INTO specs(spec_id, project_id, sha256, revision) SELECT 's1', project_id, printf('%064d', 1), 1 FROM projects\"); c.commit()"])
        .arg(&db)
        .output()?;
    assert!(
        seed.status.success(),
        "{}",
        String::from_utf8_lossy(&seed.stderr)
    );
    let second = run_hoh("x")?;
    assert_eq!(
        second.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let run_id = serde_json::from_slice::<Value>(&second.stdout)?["run_id"]
        .as_str()
        .ok_or("no run_id")?
        .to_owned();
    // A developer Task T1 READY on the spec, the run RUNNING: its Attempt runs in an Attempt cgroup of its own (the
    // Commander's turn does not). Fixture rows, as TEST-005-04 seeds them (product+synthetic, not live).
    let task = Command::new("python3")
        .args(["-c", "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); r=sys.argv[2]; c.executescript(f\"UPDATE runs SET state='RUNNING', spec_id='s1' WHERE run_id='{r}'; INSERT INTO tasks(task_id, run_id, spec_id, state, revision, role, writer, created_seq, cost_estimate) VALUES ('T1', '{r}', 's1', 'READY', 1, 'developer', 0, 1, 1);\"); c.commit()"])
        .arg(&db)
        .arg(&run_id)
        .output()?;
    assert!(
        task.status.success(),
        "{}",
        String::from_utf8_lossy(&task.stderr)
    );
    let d = manager.bin().join("claude.d");
    let limit = Instant::now() + Duration::from_secs(120);
    while !d.join("descendant.pid").exists() {
        if Instant::now() > limit {
            return Err(format!("no Attempt reached the agent: {}", manager.log()).into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let info: Value =
        serde_json::from_str(&std::fs::read_to_string(project.join(".hoh/host.json"))?)?;
    let host = u32::try_from(info["pid"].as_u64().ok_or("host pid")?)?;
    let agent: u32 = std::fs::read_to_string(d.join("agent.pid"))?
        .trim()
        .parse()?;
    let descendant: u32 = std::fs::read_to_string(d.join("descendant.pid"))?
        .trim()
        .parse()?;
    let host_id = identity(host)?;
    let agent_id = identity(agent)?;
    let descendant_id = identity(descendant)?;
    // The host's unit in the private manager: the service, or the scope client::delegated_scope started.
    // What the client and the host said, kept before any assertion on where they run.
    std::fs::write(
        out.join("launch.json"),
        serde_json::to_vec_pretty(
            &json!({"host_json": info, "client_stderr": String::from_utf8_lossy(&second.stderr),
            "first_client_stderr": String::from_utf8_lossy(&first.stderr),
            "host_log": std::fs::read_to_string(project.join(".hoh/host.log")).unwrap_or_default(),
            "manager_log": manager.log(),
            "host": host_id, "agent": agent_id, "setsid_descendant": descendant_id}),
        )?,
    )?;
    let host_unit = host_id["cgroup"]
        .as_str()
        .and_then(|c| {
            c.split('/')
                .rev()
                .find(|p| p.ends_with(".service") || p.ends_with(".scope"))
        })
        .ok_or("host unit")?
        .to_owned();
    let unit_show = manager.show(
        &host_unit,
        "Id,MainPID,ControlGroup,InvocationID,ActiveState",
    )?;
    let attempt_cgroup = agent_id["cgroup"].as_str().ok_or("cgroup")?.to_owned();
    assert!(
        attempt_cgroup.contains("/attempt-"),
        "the agent is not in an Attempt cgroup: {attempt_cgroup}"
    );
    assert_eq!(
        descendant_id["cgroup"], agent_id["cgroup"],
        "the setsid descendant left the Attempt cgroup"
    );
    assert!(
        attempt_cgroup.starts_with(&format!("{cgroup}/")),
        "the Attempt cgroup {attempt_cgroup} is not under the outer scope {cgroup}"
    );
    register(
        &json!({"kind": "unit", "name": host_unit, "runtime_dir": manager.runtime(), "role": "host"}),
    )?;
    register(&json!({"kind": "cgroup", "path": attempt_cgroup, "role": "attempt"}))?;
    for (pid, id, role) in [
        (host, &host_id, "host"),
        (agent, &agent_id, "agent"),
        (descendant, &descendant_id, "setsid-descendant"),
    ] {
        register(&json!({"kind": "process", "pid": pid, "start": id["start"], "role": role}))?;
    }
    let tracking = Command::new("python3")
        .args(["-c", "import json,sqlite3,sys; c=sqlite3.connect('file:'+sys.argv[1]+'?mode=ro',uri=True); print(json.dumps([json.loads(r[0]) for r in c.execute(\"SELECT payload_json FROM events WHERE kind='attempt.tracking'\")]))"])
        .arg(&db)
        .output()?;
    // forkexit and setsid: one more process nobody registers, forked off (and, for setsid, in a session of its own) so
    // that no process group or session reaches it: only its scope's cgroup contains it (M4T03A-300/301).
    let unregistered = match mode.as_str() {
        "forkexit" | "setsid" => {
            let line = if mode == "setsid" {
                "setsid sleep 600 </dev/null >/dev/null 2>&1 & echo $!"
            } else {
                "sleep 600 </dev/null >/dev/null 2>&1 & echo $!"
            };
            let forked = Command::new("sh").args(["-c", line]).output()?;
            let pid: u32 = String::from_utf8_lossy(&forked.stdout).trim().parse()?;
            // `$!` is known before setsid(2) has run in the child: record it once it leads its own session.
            let limit = Instant::now() + Duration::from_secs(5);
            loop {
                let id = identity(pid)?;
                if mode != "setsid" || id["pgid"] == json!(pid) || Instant::now() > limit {
                    break id;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        _ => Value::Null,
    };
    let identities = json!({
        "path": path, "mode": mode, "exec_id": exec, "unregistered_child": unregistered,
        "outer_scope": {"name": format!("{scope}.scope"), "cgroup": cgroup},
        "private_manager": {"pid": manager_pid, "start": start_of(manager_pid)?, "root": manager.root()},
        "host_json": info, "host_unit": host_unit, "unit_show": unit_show,
        "host": host_id, "agent": agent_id, "setsid_descendant": descendant_id,
        "attempt_tracking_events": serde_json::from_slice::<Value>(&tracking.stdout).unwrap_or(Value::Null),
    });
    std::fs::write(
        out.join("identities.json"),
        serde_json::to_vec_pretty(&identities)?,
    )?;
    std::fs::write(out.join("ready"), b"")?;
    match mode.as_str() {
        "normal" | "forkexit" => Ok(()),
        "fail" => Err("the driver fails on purpose (lifecycle experiment)".into()),
        _ => loop {
            std::thread::sleep(Duration::from_secs(1));
        },
    }
}

// ---- M4-T03 slice F1: the fixture preparation wrapper (docs/adr/ADR-042.md decision 3 "锁、信号与回收"). ----
//
// Component tests, no TEST id: the wrapper's core function (`prepare_wrap.component`, never the CLI, which runs only
// the fixed preparation command) runs a stub command (a python process with a grandchild, and with `setsid` a session
// leader that ignores SIGTERM) on a fixture lock pair of the test's own (never the machine's D4 lock) in a real
// transient scope of the user manager. The scope names carry the fixture lock directory's tag, so `exclusive` on that
// fixture pair sees exactly these scopes. Labelled component.

/// The stub command: `stub.py <W> <mode> command|grandchild`. Each process appends its identity (pid, ppid, pgid, sid,
/// cgroup, open descriptors) and every SIGTERM it receives to `<W>/stub-events.jsonl`. The command starts a grandchild
/// (and with mode `setsid` a session of its own running `sleep` that ignores SIGTERM), waits for `<W>/go`, then exits
/// 3 (mode `manifest`: writes `<R>/manifest.json` and exits 0).
const PREPARE_STUB: &str = r#"import json, os, signal, subprocess, sys, time
w, mode, role = sys.argv[1:4]
def note(kind, **kw):
    line = json.dumps({'kind': kind, 'role': role, 'pid': os.getpid(), 'mono': time.monotonic(), **kw})
    fd = os.open(os.path.join(w, 'stub-events.jsonl'), os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o644)
    os.write(fd, (line + '\n').encode())
    os.close(fd)
def term(sig, _frame):
    note('signal', signal=signal.Signals(sig).name)
    os._exit(143)
signal.signal(signal.SIGTERM, term)
fds = {}
for fd in os.listdir('/proc/self/fd'):
    try:
        fds[fd] = os.readlink(f'/proc/self/fd/{fd}')
    except OSError:
        pass
note('start', ppid=os.getppid(), pgid=os.getpgid(0), sid=os.getsid(0),
     cgroup=open('/proc/self/cgroup').read().strip(), fds=fds)
if role == 'command':
    subprocess.Popen([sys.executable, __file__, w, mode, 'grandchild'])
    if mode == 'setsid':
        p = subprocess.Popen(['setsid', 'sh', '-c', 'trap "" TERM; exec sleep 1000'])
        note('setsid', child=p.pid)
    while not os.path.exists(os.path.join(w, 'go')):
        time.sleep(0.05)
    if mode == 'manifest':
        open(os.path.join(sys.argv[4], 'manifest.json'), 'w').write('{}')
        sys.exit(0)
    sys.exit(3)
while True:
    time.sleep(1)
"#;

/// One preparation-wrapper run of the stub under a fixture lock pair: `<T>/w` (the wrapper's --out), `<T>/locks`,
/// `<T>/stub.py`, `<T>/root` (never created by the stub unless mode `manifest`). `<T>` is on the project disk (the
/// repository's parent directory), as the wrapper requires of its --out.
struct Prep {
    t: tempfile::TempDir,
    child: std::process::Child,
    done: bool,
}

impl Prep {
    fn start(name: &str, mode: &str, kill_grace: &str) -> R<Prep> {
        Prep::launch(Prep::dir(name)?, mode, kill_grace)
    }

    /// `<T>` for a test that prepares `<T>/locks` or starts something else before the preparation.
    fn dir(name: &str) -> R<tempfile::TempDir> {
        let disk = std::fs::canonicalize(repository())?;
        Ok(tempfile::Builder::new()
            .prefix(&format!("m4t03-f1-{name}-"))
            .tempdir_in(disk.parent().ok_or("the repository has no parent")?)?)
    }

    fn launch(t: tempfile::TempDir, mode: &str, kill_grace: &str) -> R<Prep> {
        let (w, locks, stub, root) = (
            t.path().join("w"),
            t.path().join("locks"),
            t.path().join("stub.py"),
            t.path().join("root"),
        );
        std::fs::create_dir(&w)?;
        std::fs::write(&stub, PREPARE_STUB)?;
        if mode == "manifest" {
            std::fs::create_dir(&root)?;
        }
        let code = "import os, sys; os.closerange(3, os.sysconf('SC_OPEN_MAX')); sys.path.insert(0, sys.argv[1]); \
                    import prepare_wrap; sys.exit(prepare_wrap.component(sys.argv[2:]))";
        let child = Command::new("python3")
            .args(["-c", code])
            .arg(package())
            .arg("--out")
            .arg(&w)
            .arg("--fixture-locks")
            .arg(&locks)
            .arg("--root")
            .arg(&root)
            .args(["--forward-grace", "10", "--kill-grace", kill_grace, "--"])
            .arg("python3")
            .arg(&stub)
            .arg(&w)
            .args([mode, "command"])
            .arg(&root)
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .env_remove("HOH_M4_LOCKS")
            .env_remove("HOH_M4_GUARDIAN")
            .env_remove("HOH_M4_EXEC_ID")
            .env_remove("HOH_M4_OUT")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(t.path().join("wrapper.stderr"))?)
            .spawn()?;
        Ok(Prep {
            t,
            child,
            done: false,
        })
    }

    fn w(&self) -> PathBuf {
        self.t.path().join("w")
    }

    fn locks(&self) -> PathBuf {
        self.t.path().join("locks")
    }

    fn record(&self) -> R<Value> {
        read_json(&self.w().join("wrapper.json"))
    }

    fn events(&self) -> Vec<Value> {
        jsonl(&self.w().join("stub-events.jsonl"))
    }

    fn descendants(&self) -> Vec<Value> {
        jsonl(&self.w().join("descendants.jsonl"))
    }

    /// The stub's processes up (each `start` event of `roles`) and seen by the wrapper (descendants.jsonl), within 30 s.
    fn wait_up(&self, roles: &[&str], setsid: bool) -> R {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            let ev = self.events();
            let started = roles
                .iter()
                .all(|r| ev.iter().any(|e| e["kind"] == "start" && e["role"] == *r));
            let setsid_up = !setsid || ev.iter().any(|e| e["kind"] == "setsid");
            let want = roles.len() + usize::from(setsid);
            if started && setsid_up && self.descendants().len() >= want {
                return Ok(());
            }
            if Instant::now() > end {
                return Err(format!(
                    "the stub tree did not come up: {ev:?} {:?} {}",
                    self.descendants(),
                    std::fs::read_to_string(self.t.path().join("wrapper.stderr"))
                        .unwrap_or_default()
                )
                .into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn pid_of(&self, role: &str) -> R<i64> {
        self.events()
            .iter()
            .find(|e| e["kind"] == "start" && e["role"] == role)
            .and_then(|e| e["pid"].as_i64())
            .ok_or_else(|| format!("no {role} started").into())
    }

    fn signal(&self, pid: i64, sig: rustix::process::Signal) -> R {
        let p = rustix::process::Pid::from_raw(i32::try_from(pid)?).ok_or("pid")?;
        rustix::process::kill_process(p, sig)?;
        Ok(())
    }

    fn wait(&mut self, limit: u64) -> R<std::process::ExitStatus> {
        let status = wait_bounded(&mut self.child, Duration::from_secs(limit))?;
        Ok(status)
    }

    fn unit(&self) -> R<String> {
        Ok(self.record()?["scope"]["name"]
            .as_str()
            .ok_or("no scope name")?
            .to_owned())
    }
}

impl Drop for Prep {
    /// A failed test leaves nothing running: the wrapper (our child) is killed, then `fixture-prepare --reap` ends
    /// what its records name.
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        let w = self.w();
        if w.join("wrapper.json").exists() {
            let _ = m4(&["fixture-prepare", "--reap"]).arg(&w).output();
        }
    }
}

fn jsonl(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// Whether an exclusive flock on `path` is free now (taken and released at once).
fn exclusive_free(path: &Path) -> R<bool> {
    let f = std::fs::File::open(path)?;
    match rustix::fs::flock(&f, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => {
            rustix::fs::flock(&f, rustix::fs::FlockOperation::Unlock)?;
            Ok(true)
        }
        Err(e) if e == rustix::io::Errno::WOULDBLOCK => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// `exclusive` on the fixture pair with a 3 s wait cap and a marker as its load: (exit, wrapper.json, elapsed, marker).
fn exclusive_try(prep: &Prep, name: &str) -> R<(Option<i32>, Value, Duration, bool)> {
    exclusive_within(prep, name, Duration::from_secs(120))
}

/// `exclusive_try` ended (SIGKILL) after `limit`: then no exit, and wrapper.json as far as it was written (or null).
fn exclusive_within(
    prep: &Prep,
    name: &str,
    limit: Duration,
) -> R<(Option<i32>, Value, Duration, bool)> {
    let out = prep.t.path().join(format!("exclusive-{name}"));
    let marker = prep.t.path().join(format!("exclusive-{name}.started"));
    let t0 = Instant::now();
    let mut child = m4(&["exclusive", "--out"])
        .arg(&out)
        .arg("--fixture-locks")
        .arg(prep.locks())
        .args(["--wait-cap", "3", "--", "touch"])
        .arg(&marker)
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(
            prep.t.path().join(format!("exclusive-{name}.stderr")),
        )?)
        .spawn()?;
    let code = match wait_bounded(&mut child, limit) {
        Ok(status) => status.code(),
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    };
    let elapsed = t0.elapsed();
    Ok((
        code,
        read_json(&out.join("wrapper.json")).unwrap_or(Value::Null),
        elapsed,
        marker.exists(),
    ))
}

/// A unit's LoadState in the real user manager.
fn load_state(unit: &str) -> R<String> {
    let out = Command::new("systemctl")
        .args(["--user", "show", unit, "-p", "LoadState", "--value"])
        .output()?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Every recorded descendant (descendants.jsonl) is gone or another process now.
fn descendants_gone(prep: &Prep) -> bool {
    prep.descendants().iter().all(|d| {
        let (Some(pid), Some(start)) = (d["pid"].as_i64(), d["start"].as_str()) else {
            return false;
        };
        !alive_as(pid, start)
    })
}

/// The children of `pid`, all its threads' (/proc/<pid>/task/*/children).
fn children_of(pid: u32) -> Vec<i64> {
    let mut out = Vec::new();
    if let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) {
        for t in tasks.flatten() {
            if let Ok(text) = std::fs::read_to_string(t.path().join("children")) {
                out.extend(
                    text.split_whitespace()
                        .filter_map(|x| x.parse::<i64>().ok()),
                );
            }
        }
    }
    out
}

fn assert_all(checks: &Value, context: &str) -> R {
    for (name, ok) in checks.as_object().ok_or("checks")? {
        assert_eq!(ok, &json!(true), "{name}: {context}");
    }
    Ok(())
}

/// M4T03F1-004: a reaping pass's recorded steps (`steps.order`, each with its monotonic time): SIGTERM, then
/// `cgroup.kill` written beneath the inode-checked cgroup ("killed", not "replaced" or "removed") and the cgroup drained
/// by it, then the scope's stop through the manager (issued, or the unit read back already unloaded), in that order.
fn reap_order(steps: &Value) -> bool {
    let Some(order) = steps["order"].as_array() else {
        return false;
    };
    let names: Vec<&str> = order.iter().filter_map(|s| s["step"].as_str()).collect();
    let monos: Vec<f64> = order.iter().filter_map(|s| s["mono"].as_f64()).collect();
    names == ["sigterm", "cgroup.kill", "stop"]
        && monos.len() == 3
        && monos.windows(2).all(|w| w[0] <= w[1])
        && order[1]["result"] == "killed"
        && matches!(order[1]["drained"].as_str(), Some("empty" | "removed"))
        && (order[2]["issued"] == true || order[2]["unit"]["LoadState"] == "not-found")
}

#[test]
fn m4_fixture_prepare_lock_not_inherited() -> R {
    let mut prep = Prep::start("lock", "plain", "5")?;
    prep.wait_up(&["command", "grandchild"], false)?;
    let rec = prep.record()?;
    let lock = PathBuf::from(rec["lock"]["path"].as_str().ok_or("lock path")?);
    // Every descendant the wrapper saw, read here while it runs: no descriptor names the lock file.
    let mut fds = Vec::new();
    for d in prep.descendants() {
        let pid = d["pid"].as_i64().ok_or("pid")?;
        for fd in std::fs::read_dir(format!("/proc/{pid}/fd"))?.flatten() {
            if let Ok(target) = std::fs::read_link(fd.path()) {
                fds.push((pid, target));
            }
        }
    }
    let stub_fds: Vec<String> = prep
        .events()
        .iter()
        .filter(|e| e["kind"] == "start")
        .flat_map(|e| {
            e["fds"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(_, v)| v.as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .collect();
    let lock_text = lock.display().to_string();
    let ex_refused = !exclusive_free(&lock)?;
    let command = prep
        .events()
        .into_iter()
        .find(|e| e["kind"] == "start" && e["role"] == "command")
        .ok_or("command")?;
    let cgroup = command["cgroup"]
        .as_str()
        .ok_or("cgroup")?
        .trim_start_matches("0::")
        .to_owned();
    let ino = {
        use std::os::unix::fs::MetadataExt as _;
        std::fs::metadata(format!("/sys/fs/cgroup{cgroup}"))?.ino()
    };
    let leader = rec["leader"]["pid"].as_i64().ok_or("leader pid")?;
    let tree = json!({"wrapper": prep.child.id(), "wrapper_children": children_of(prep.child.id()),
        "leader": rec["leader"], "command": {"pid": command["pid"], "ppid": command["ppid"], "pgid": command["pgid"],
        "sid": command["sid"], "cgroup": cgroup}});
    std::fs::write(prep.w().join("../tree.json"), tree.to_string())?;
    std::fs::write(prep.w().join("go"), b"")?;
    let status = prep.wait(60)?;
    let end = prep.record()?;
    let checks = json!({
        "no_descendant_fd_names_the_lock": fds.iter().all(|(_, t)| t != &lock),
        "no_stub_fd_names_the_lock": stub_fds.iter().all(|t| t != &lock_text),
        "exclusive_refused_while_running": ex_refused,
        "command_in_the_registered_scope": cgroup == rec["scope"]["cgroup"].as_str().unwrap_or_default()
            && json!(ino) == rec["scope"]["ino"],
        "leader_is_the_wrappers_child": children_of_recorded(&tree, leader),
        "exit_3_passed_through": status.code() == Some(3) && end["exit"] == 3,
        "proof_ok": end["proof_ok"] == true,
        "lock_free_after": exclusive_free(&lock)?,
    });
    prep.done = descendants_gone(&prep);
    assert_all(&checks, &format!("{tree} {end}"))?;
    assert!(
        prep.done,
        "a descendant outlived the wrapper: {:?}",
        prep.descendants()
    );
    Ok(())
}

/// Whether the recorded tree lists `leader` among the wrapper's children (Popen.pid is its child).
fn children_of_recorded(tree: &Value, leader: i64) -> bool {
    tree["wrapper_children"]
        .as_array()
        .is_some_and(|c| c.iter().any(|p| p.as_i64() == Some(leader)))
}

#[test]
fn m4_fixture_prepare_wrapper_forwards_sigterm() -> R {
    let mut prep = Prep::start("sigterm", "manifest", "5")?;
    prep.wait_up(&["command", "grandchild"], false)?;
    let rec = prep.record()?;
    let lock = PathBuf::from(rec["lock"]["path"].as_str().ok_or("lock path")?);
    let unit = prep.unit()?;
    prep.signal(i64::from(prep.child.id()), rustix::process::Signal::TERM)?;
    // Independently of the wrapper's records: whenever the lock is free, no recorded descendant is alive.
    let end = Instant::now() + Duration::from_secs(60);
    let mut free_while_alive = false;
    while prep.child.try_wait()?.is_none() && Instant::now() < end {
        if exclusive_free(&lock)? && !descendants_gone(&prep) {
            free_while_alive = true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let status = prep.wait(5)?;
    let rec = prep.record()?;
    let ev = prep.events();
    let termed = |role: &str| {
        ev.iter()
            .any(|e| e["kind"] == "signal" && e["role"] == role && e["signal"] == "SIGTERM")
    };
    let last_end = rec["reap"]["processes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["ended_mono"].as_f64())
        .fold(f64::MIN, f64::max);
    let last_signal = ev
        .iter()
        .filter(|e| e["kind"] == "signal")
        .filter_map(|e| e["mono"].as_f64())
        .fold(f64::MIN, f64::max);
    let closed = rec["released"]["closed_mono"].as_f64().unwrap_or(f64::MIN);
    let forwarded = rec["signals"].as_array().is_some_and(|s| {
        s.iter()
            .any(|x| x["signal"] == "SIGTERM" && x["forwarded"] == true)
    });
    let checks = json!({
        "command_got_sigterm": termed("command"),
        "grandchild_got_sigterm": termed("grandchild"),
        "forwarded_by_cgroup": forwarded,
        "no_manifest": !prep.t.path().join("root/manifest.json").exists(),
        "wrapper_nonzero": status.code().is_some_and(|c| c != 0),
        "proof_ok": rec["proof_ok"] == true,
        "lock_closed_after_last_descendant": closed > last_end && closed > last_signal,
        "never_free_while_a_descendant_lived": !free_while_alive,
        "scope_unloaded": load_state(&unit)? == "not-found",
        "descendants_gone": descendants_gone(&prep),
    });
    prep.done = descendants_gone(&prep);
    assert_all(&checks, &rec.to_string())
}

#[test]
fn m4_fixture_prepare_wrapper_reaps_after_command_sigkill() -> R {
    let mut prep = Prep::start("cmdkill", "setsid", "6")?;
    prep.wait_up(&["command", "grandchild"], true)?;
    let rec = prep.record()?;
    let lock = PathBuf::from(rec["lock"]["path"].as_str().ok_or("lock path")?);
    let unit = prep.unit()?;
    let command = prep.pid_of("command")?;
    let setsid = prep
        .events()
        .iter()
        .find(|e| e["kind"] == "setsid")
        .and_then(|e| e["child"].as_i64())
        .ok_or("setsid child")?;
    let setsid_start = start_time(setsid).ok_or("setsid start")?;
    prep.signal(command, rustix::process::Signal::KILL)?;
    let end = Instant::now() + Duration::from_secs(10);
    while start_time(command).is_some() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    // The wrapper now reaps: the session leader ignores SIGTERM, so it lives until the kill grace ends.
    let still_alive = alive_as(setsid, &setsid_start);
    let (code, busy, elapsed, marker) = exclusive_try(&prep, "during-reap")?;
    let status = prep.wait(60)?;
    let rec = prep.record()?;
    let started = busy["started"]["mono"].as_f64().unwrap_or(f64::MAX);
    let closed = rec["released"]["closed_mono"].as_f64().unwrap_or(f64::MIN);
    let setsid_end = rec["reap"]["processes"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["pid"].as_i64() == Some(setsid))
        .and_then(|p| p["ended_mono"].as_f64())
        .unwrap_or(f64::MAX);
    let checks = json!({
        "setsid_alive_when_exclusive_tried": still_alive,
        "exclusive_busy_78": code == Some(78) && busy["reason"] == "MEASUREMENT_BUSY",
        "exclusive_prepare_residue": busy["classes"] == json!(["prepare_residue"])
            && busy["scopes"].as_array().is_some_and(|s| s.iter().any(|x| x.as_str() == Some(unit.as_str()))),
        "exclusive_waited_0": busy["waited_s"] == 0 && elapsed < Duration::from_secs(3),
        "exclusive_load_not_started": !marker,
        "exclusive_before_release": started < closed,
        "setsid_reaped": !alive_as(setsid, &setsid_start),
        "reaped_sigterm_then_cgroup_kill_then_stop": reap_order(&rec["reap"]["steps"]),
        "released_after_setsid_end": closed > setsid_end,
        "wrapper_nonzero": status.code().is_some_and(|c| c != 0),
        "proof_ok": rec["proof_ok"] == true,
        "lock_free_after": exclusive_free(&lock)?,
        "scope_unloaded": load_state(&unit)? == "not-found",
    });
    prep.done = descendants_gone(&prep);
    assert_all(&checks, &format!("{rec} {busy}"))
}

#[test]
fn m4_fixture_prepare_wrapper_sigkill_residue_busy() -> R {
    let mut prep = Prep::start("wrapkill", "setsid", "5")?;
    prep.wait_up(&["command", "grandchild"], true)?;
    let rec = prep.record()?;
    let lock = PathBuf::from(rec["lock"]["path"].as_str().ok_or("lock path")?);
    let unit = prep.unit()?;
    prep.child.kill()?;
    prep.child.wait()?;
    let lock_freed = exclusive_free(&lock)?;
    let loaded = load_state(&unit)? == "loaded";
    let (code, busy, elapsed, marker) = exclusive_try(&prep, "residue")?;
    // M4T03F1-002: the residue check comes before any registry lock: with the fixture registry held by this test, the
    // refusal is as immediate.
    let registry = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(prep.locks().join("registry.jsonl"))?;
    rustix::fs::flock(&registry, rustix::fs::FlockOperation::LockExclusive)?;
    let (reg_code, reg_busy, reg_elapsed, reg_marker) =
        exclusive_within(&prep, "residue-registry-held", Duration::from_secs(15))?;
    drop(registry);
    let reap = m4(&["fixture-prepare", "--reap"]).arg(prep.w()).output()?;
    std::fs::write(prep.t.path().join("reap.stderr"), &reap.stderr)?;
    let reaped = read_json(&prep.w().join("reap.json"))?;
    let gone = descendants_gone(&prep);
    let (after_code, after, _, after_marker) = exclusive_try(&prep, "after-reap")?;
    let checks = json!({
        "lock_released_with_the_wrapper": lock_freed,
        "scope_loaded_after_wrapper_sigkill": loaded,
        "exclusive_busy_78": code == Some(78) && busy["reason"] == "MEASUREMENT_BUSY",
        "exclusive_prepare_residue": busy["classes"] == json!(["prepare_residue"]),
        "exclusive_waited_0": busy["waited_s"] == 0 && elapsed < Duration::from_secs(3),
        "exclusive_load_not_started": !marker,
        "exclusive_busy_78_with_the_registry_held": reg_code == Some(78) && reg_busy["reason"] == "MEASUREMENT_BUSY"
            && reg_busy["classes"] == json!(["prepare_residue"]),
        "exclusive_waited_0_with_the_registry_held": reg_busy["waited_s"] == 0
            && reg_elapsed < Duration::from_secs(3) && !reg_marker,
        "reap_exit_0": reap.status.success() && reaped["ok"] == true,
        "reaped_sigterm_then_cgroup_kill_then_stop": reap_order(&reaped["steps"]),
        "scope_unloaded_after_reap": load_state(&unit)? == "not-found",
        "recorded_descendants_gone": gone,
        // It starts: its load runs (on a busy VM its verdict may still be MEASUREMENT_NOISE, 78: a start, not a refusal).
        "exclusive_starts_after_reap": after_marker && after["reason"] != "MEASUREMENT_BUSY"
            && matches!(after_code, Some(0 | 78)),
    });
    prep.done = gone;
    assert_all(
        &checks,
        &format!(
            "{busy} {reg_busy} {reaped} {after} {}",
            String::from_utf8_lossy(&reap.stderr)
        ),
    )
}

/// ADR-042 R1 fixtures execute the production collector/phase/guardian components with isolated locks and units.
fn r1_fixture(mode: &str) -> R {
    let root = tempfile::Builder::new().prefix("m4t03-r1-").tempdir()?;
    let out = Command::new("python3")
        .arg(repository().join("crates/hoh-app/tests/m4measure/r1.py"))
        .arg(mode)
        .arg(root.path())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env_remove("HOH_M4_LOCKS")
        .env_remove("HOH_M4_GUARDIAN")
        .env_remove("HOH_M4_EXEC_ID")
        .env_remove("HOH_M4_OUT")
        .env_remove("HOH_EVIDENCE_DIR")
        .output()?;
    assert!(
        out.status.success(),
        "R1 {mode}: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

#[test]
fn m4_collector_early_failure_writes_empty_samples() -> R {
    r1_fixture("collector")
}

#[test]
fn m4_phase_timeout_stops_the_next_phase() -> R {
    r1_fixture("phase")
}

#[test]
fn m4_teardown_group_spares_the_work_scope() -> R {
    r1_fixture("teardown")
}

#[test]
fn test_064_05_env_mismatch_skipped_78() -> R {
    r1_fixture("mismatch")
}

/// M4T03R-600: missing fixture ends work before either later workload starts; teardown still seals the failure.
#[test]
fn m4_fixture_verify_fail_ends_the_work() -> R {
    let output = Command::new("python3")
        .args([
            "-m",
            "unittest",
            "-v",
            "test_m4measure.IntegrationDispatch.test_fixture_verify_fail_ends_the_work",
        ])
        .env("PYTHONPATH", repository().join("tests/bundle"))
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env_remove("HOH_M4_LOCKS")
        .env_remove("HOH_M4_GUARDIAN")
        .env_remove("HOH_M4_EXEC_ID")
        .env_remove("HOH_M4_OUT")
        .env_remove("HOH_EVIDENCE_DIR")
        .output()?;
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

/// Whether process `pid` has a descriptor open on `path`.
fn has_open(pid: u32, path: &Path) -> bool {
    std::fs::read_dir(format!("/proc/{pid}/fd")).is_ok_and(|fds| {
        fds.flatten()
            .any(|fd| std::fs::read_link(fd.path()).is_ok_and(|t| t == path))
    })
}

/// M4T03F1-001: a preparation that starts while `exclusive` waits for the slot (its first residue check passed), and
/// whose wrapper is SIGKILLed before the slot is free (its shared lock goes, its scope and command stay). Once
/// `exclusive` holds both locks it finds the residue, closes the two locks it took and refuses: MEASUREMENT_BUSY,
/// prepare_residue, its real wait; no guardian, no load.
#[test]
fn m4_fixture_prepare_residue_during_the_lock_wait_busy() -> R {
    let t = Prep::dir("lockwait")?;
    let locks = t.path().join("locks");
    let init = Command::new("python3")
        .args([
            "-c",
            "import sys; from pathlib import Path; sys.path.insert(0, sys.argv[1]); import locks; \
             locks.fixture_init(locks.LockSet.fixture(Path(sys.argv[2])))",
        ])
        .arg(package())
        .arg(&locks)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()?;
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let (slot_path, measure_path) = (locks.join("slot.lock"), locks.join("measure.lock"));
    let slot = std::fs::File::open(&slot_path)?;
    rustix::fs::flock(&slot, rustix::fs::FlockOperation::LockExclusive)?;
    let out = t.path().join("exclusive-lockwait");
    let marker = t.path().join("exclusive-lockwait.started");
    let mut ex = m4(&["exclusive", "--out"])
        .arg(&out)
        .arg("--fixture-locks")
        .arg(&locks)
        .args(["--wait-cap", "30", "--", "touch"])
        .arg(&marker)
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(
            t.path().join("exclusive-lockwait.stderr"),
        )?)
        .spawn()?;
    let end = Instant::now() + Duration::from_secs(20);
    while !has_open(ex.id(), &slot_path) {
        assert!(
            Instant::now() < end && ex.try_wait()?.is_none(),
            "exclusive did not come to wait for the slot"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut prep = Prep::launch(t, "plain", "5")?;
    prep.wait_up(&["command", "grandchild"], false)?;
    let unit = prep.unit()?;
    let rec = prep.record()?;
    let leader = (
        rec["leader"]["pid"].as_i64().ok_or("leader pid")?,
        rec["leader"]["start"]
            .as_str()
            .ok_or("leader start")?
            .to_owned(),
    );
    prep.child.kill()?;
    prep.child.wait()?;
    let waited_before_release = Instant::now();
    drop(slot);
    let status = wait_bounded(&mut ex, Duration::from_secs(60));
    if status.is_err() {
        let _ = ex.kill();
        let _ = ex.wait();
    }
    let code = status?.code();
    let held_s = waited_before_release.elapsed();
    let ex_rec = read_json(&out.join("wrapper.json"))?;
    let busy = read_json(&out.join("busy.json")).unwrap_or(Value::Null);
    let residue_live = load_state(&unit)? == "loaded" && alive_as(leader.0, &leader.1);
    let checks = json!({
        "exclusive_busy_78": code == Some(78) && ex_rec["reason"] == "MEASUREMENT_BUSY",
        "exclusive_prepare_residue": ex_rec["classes"] == json!(["prepare_residue"])
            && busy["scopes"].as_array().is_some_and(|s| s.iter().any(|x| x.as_str() == Some(unit.as_str()))),
        "found_with_both_locks_held": busy["checked"] == "both_locks_held"
            && busy["admission"].as_array().is_some_and(|a| a.len() == 2),
        "waited_s_is_the_real_wait": busy["waited_s"].as_f64().is_some_and(|w| w > 0.0)
            && ex_rec["waited_s"] == busy["waited_s"],
        "exclusive_load_not_started": !marker.exists(),
        "no_guardian": ex_rec.get("guardian").is_none() && !out.join("guardian").exists(),
        "locks_closed_again": ex_rec["released"].is_object() && exclusive_free(&slot_path)?
            && exclusive_free(&measure_path)?,
        "the_residue_was_live": residue_live,
    });
    let reap = m4(&["fixture-prepare", "--reap"]).arg(prep.w()).output()?;
    let reaped = read_json(&prep.w().join("reap.json")).unwrap_or(Value::Null);
    prep.done = reap.status.success() && descendants_gone(&prep);
    assert_all(
        &checks,
        &format!("held {held_s:?} {ex_rec} {busy} {reaped}"),
    )?;
    assert!(
        prep.done,
        "--reap: {} {reaped}",
        String::from_utf8_lossy(&reap.stderr)
    );
    Ok(())
}

// ---- M4-T03 slice R2 (docs/adr/ADR-042.md decision 1): the private manager, slice and barrier client. ----
//
// Component tests, no TEST id: the production private.py starts a private manager in an outer scope of the real user
// manager under this test's TempDir; nothing of the measurement locks or the guardian is involved.

/// ADR-042 R2 fixtures execute the production private manager components with their own units and roots.
fn r2_fixture(mode: &str) -> R {
    let root = tempfile::Builder::new().prefix("m4t03-r2-").tempdir()?;
    let out = Command::new("python3")
        .arg(repository().join("crates/hoh-app/tests/m4measure/r2.py"))
        .arg(mode)
        .arg(root.path())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env_remove("HOH_M4_LOCKS")
        .env_remove("HOH_M4_GUARDIAN")
        .env_remove("HOH_M4_EXEC_ID")
        .env_remove("HOH_M4_OUT")
        .env_remove("HOH_EVIDENCE_DIR")
        .output()?;
    // The fixture's readbacks, for a run with --nocapture (the test's record).
    println!("{}", String::from_utf8_lossy(&out.stdout));
    assert!(
        out.status.success(),
        "R2 {mode}: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

/// ADR-042 decision 1 (M4T03R-307): a client that exits at once, observed only 2 s after its release, still reads back
/// the identity its start barrier recorded and ExecMainStatus=0 (RemainAfterExit=yes, no --collect).
#[test]
fn m4_client_identity_read_before_release() -> R {
    r2_fixture("client-identity")
}

/// ADR-042 decision 1 (R2): the release form of the product preparation chain. Under the measurement wrapper on a
/// fixture lock pair, the production `release_build` builds the release candidate and the helper, then the measure
/// phase takes the service path and the scope path each through steps 1-13 (release `hoh`, private manager, test
/// installation, slice, barrier clients, step 8 at the sudo boundary), cancels L without load, and decision 4's group
/// teardown proves every object gone. Needs `sudo -n` like the debug approval tests; ignored because it builds release.
#[test]
#[ignore = "R2 release form: builds the release candidate and helper and needs sudo -n; run explicitly"]
fn m4_setup_release_paths() -> R {
    r2_fixture("setup-release-paths")
}

// ---- M4-T03 slice R2, second session (docs/adr/ADR-042.md decision 2): the load's pure parts. ----
//
// The example `m4_measure` (agent and drive) and these tests share one source file, included here by path, so the
// line format, marker, pacing, chunked and SSE decoding and the driver's self-report are tested in this target.

#[path = "../examples/m4measure/parts.rs"]
#[allow(dead_code)]
mod parts;

/// ADR-042 decision 1 负载生产者 and decision 2: line k cycles tool call, tool result (of line k-1's call) and
/// assistant text in native stream-json; its public text is exactly 8192 bytes with `m4s:<k>:<emit>` in its first 64.
#[test]
fn m4_agent_lines_carry_the_marker_in_8192_public_bytes() -> R {
    let mut calls = Vec::new();
    for k in 1..=6u64 {
        let emit = 1_000_000_000_000 + i64::try_from(k)? * 10_000_000;
        let line: Value = serde_json::from_str(&parts::agent_line(k, emit, 8192, "sess-1"))?;
        assert_eq!(line["session_id"], "sess-1");
        let text = parts::public_text(&line).ok_or("no public text")?;
        assert_eq!(text.len(), 8192, "line {k}");
        assert!(
            !text.contains('\n'),
            "one line, so no line-wise redaction can cut it"
        );
        assert_eq!(parts::parse_marker(&text), Some((k, emit)), "line {k}");
        let kind = line["message"]["content"][0]["type"]
            .as_str()
            .ok_or("type")?
            .to_owned();
        if kind == "tool_use" {
            calls.push(line["message"]["content"][0]["id"].clone());
        }
        if kind == "tool_result" {
            assert_eq!(
                Some(&line["message"]["content"][0]["tool_use_id"]),
                calls.last()
            );
        }
        assert_eq!(
            kind,
            ["tool_use", "tool_result", "text"][usize::try_from((k - 1) % 3)?]
        );
    }
    // A marker cut by the window is no marker; text without one has none.
    assert_eq!(
        parts::parse_marker(&format!("{}m4s:7:123", "x".repeat(60))),
        None
    );
    assert_eq!(parts::parse_marker("nothing here"), None);
    Ok(())
}

/// ADR-042 decision 2 (节拍): absolute CLOCK_MONOTONIC deadlines, every 10 ms at 100/s; each emit time is read after its
/// deadline and before its line, so the schedule does not drift and no line is skipped.
#[test]
fn m4_agent_paces_on_absolute_monotonic_deadlines() -> R {
    let mut out = Vec::new();
    let before = parts::mono_ns();
    let emitted = parts::emit_load(&mut out, 100, 30, 256, "sess-2")?;
    let after = parts::mono_ns();
    let lines: Vec<&str> = std::str::from_utf8(&out)?.lines().collect();
    assert_eq!(lines.len(), 30);
    let start = emitted[0].deadline_ns - 10_000_000;
    assert!(start >= before);
    for (i, e) in emitted.iter().enumerate() {
        assert_eq!(e.k, u64::try_from(i)? + 1);
        assert_eq!(
            e.deadline_ns,
            start + i64::try_from(e.k)? * 10_000_000,
            "absolute, not relative, deadlines"
        );
        assert!(
            e.emit_ns >= e.deadline_ns,
            "line {} emitted before its deadline",
            e.k
        );
        let line: Value = serde_json::from_str(lines[i])?;
        let text = parts::public_text(&line).ok_or("text")?;
        assert_eq!(parts::parse_marker(&text), Some((e.k, e.emit_ns)));
    }
    // 30 lines at 100/s take 300 ms from the start, not 30 x (10 ms + the work of a line).
    assert!(
        after - start >= 300_000_000 && after - start < 600_000_000,
        "{} ns",
        after - start
    );
    Ok(())
}

/// The driver's transport (ADR-042 decision 2 传输): chunked transfer decoding and text/event-stream frames, fed in
/// pieces of any size; keep-alive comments are no frames.
#[test]
fn m4_driver_decodes_chunked_sse_in_any_pieces() -> R {
    let body = "id: 5\ndata: {\"seq\":5}\n\n: keep-alive\n\nid: 6\ndata: {\"seq\":6}\n\n";
    let mut wire = Vec::new();
    for piece in body.as_bytes().chunks(7) {
        wire.extend_from_slice(format!("{:x};ext=1\r\n", piece.len()).as_bytes());
        wire.extend_from_slice(piece);
        wire.extend_from_slice(b"\r\n");
    }
    wire.extend_from_slice(b"0\r\n\r\n");
    for split in [1, 3, 64, wire.len()] {
        let (mut chunked, mut sse, mut frames) = (
            parts::Chunked::default(),
            parts::SseParser::default(),
            Vec::new(),
        );
        for piece in wire.chunks(split) {
            let mut decoded = Vec::new();
            chunked.feed(piece, &mut decoded)?;
            frames.extend(sse.feed(&decoded)?);
        }
        assert!(chunked.done, "split {split}");
        let got: Vec<(Option<&str>, &str)> = frames
            .iter()
            .map(|f| (f.id.as_deref(), f.data.as_str()))
            .collect();
        assert_eq!(
            got,
            [(Some("5"), "{\"seq\":5}"), (Some("6"), "{\"seq\":6}")],
            "split {split}"
        );
    }
    assert!(
        parts::Chunked::default()
            .feed(b"zz\r\n", &mut Vec::new())
            .is_err()
    );
    Ok(())
}

/// ADR-042 decision 2 (sse_slow): the host.log line of one ended stream is read whole; other lines are none.
#[test]
fn m4_driver_reads_stream_ended_lines() {
    let line = "2026-11-29T10:00:00Z hoh host: sse.stream_ended max_pending_items=500 max_pending_bytes=1048576 \
                events_sent=10234 oversized_events=0";
    assert_eq!(
        parts::stream_ended(line),
        Some(
            json!({"max_pending_items": 500, "max_pending_bytes": 1_048_576, "events_sent": 10234,
                    "oversized_events": 0})
        )
    );
    assert_eq!(
        parts::stream_ended("sse.stream_ended max_pending_items=1"),
        None
    );
    assert_eq!(parts::stream_ended("host started"), None);
}

fn sse_facts(n: i64) -> (Value, Vec<Value>) {
    let seqs: Vec<i64> = (101..=100 + n).collect();
    let samples: Vec<Value> = (1..=10_000i64)
        .map(|k| json!({"seq": 100 + k, "marker": k, "emit_mono_ns": k * 10, "receive_mono_ns": k * 10 + 400_000_000}))
        .collect();
    let inputs: Vec<Value> = (0..100i64)
        .map(|i| json!({"accepted_seq": 20_000 + 3 * i, "queued_seq": 20_001 + 3 * i, "rejected_seq": 20_002 + 3 * i}))
        .collect();
    let facts = json!({"auth": {"valid": 200, "missing": 403, "wrong": 403, "host": 403},
        "clock": {"agent_boot_id": "b", "driver_boot_id": "b", "agent_time_ns": "time:[1]", "driver_time_ns": "time:[1]"},
        "committed_seqs": seqs, "received_seqs": seqs, "inputs": inputs,
        "kinds": {"tool": 10_000, "decision": 3, "acceptance": 1}});
    (facts, samples)
}

/// The driver's self-report (ADR-042 decision 2, M4T03R-209) never passes what the collector fails: the latency
/// bound, completeness against the replay, the inputs' three events, the kinds, the clock and the auth shape.
#[test]
fn m4_driver_self_report_fails_closed() {
    let (facts, samples) = sse_facts(20_300);
    assert_eq!(
        parts::self_verdict("sse_fast", &facts, &samples),
        ("PASS", None)
    );
    let fail = |facts: &Value, samples: &[Value]| parts::self_verdict("sse_fast", facts, samples).1;
    let mut slow = samples.clone();
    for s in slow.iter_mut().take(600) {
        s["receive_mono_ns"] = json!(s["emit_mono_ns"].as_i64().unwrap_or(0) + 600_000_000);
    }
    assert_eq!(fail(&facts, &slow).as_deref(), Some("LATENCY"));
    let mut order = samples.clone();
    order[0]["receive_mono_ns"] = json!(0);
    assert_eq!(fail(&facts, &order).as_deref(), Some("CLOCK_ORDER"));
    let mut gap = facts.clone();
    gap["received_seqs"].as_array_mut().map(Vec::pop);
    assert_eq!(fail(&gap, &samples).as_deref(), Some("INCOMPLETE_SEQS"));
    let mut lost = facts.clone();
    lost["inputs"][7]["rejected_seq"] = Value::Null;
    assert_eq!(
        fail(&lost, &samples).as_deref(),
        Some("INPUT_EVENTS_MISSING")
    );
    let mut kinds = facts.clone();
    kinds["kinds"]["acceptance"] = json!(0);
    assert_eq!(fail(&kinds, &samples).as_deref(), Some("KIND_COVERAGE"));
    let mut clock = facts.clone();
    clock["clock"]["agent_time_ns"] = json!("time:[2]");
    assert_eq!(fail(&clock, &samples).as_deref(), Some("CLOCK_IDENTITY"));
    let mut auth = facts.clone();
    auth["auth"]["host"] = json!(200);
    assert_eq!(fail(&auth, &samples).as_deref(), Some("AUTH_SHAPE"));
    assert_eq!(
        fail(&facts, &samples[..9_999]).as_deref(),
        Some("SAMPLE_COUNT")
    );
    let conflict = json!({"auth": facts["auth"], "after": 7, "last_event_id": 9, "http_status": 409, "code": "CONFLICT"});
    assert_eq!(
        parts::self_verdict("sse_conflict", &conflict, &[]),
        ("PASS", None)
    );
    assert_eq!(parts::p95(&(1..=20).collect::<Vec<i64>>()), Some(19));
}

//! DC-FLAKE35 (docs/adr/ADR-021.md decision 8d): the reaper against starts in flight on the process's main thread.
//!
//! libtest runs a test body on a thread of its own, so the tests that need a start in flight on the main thread are
//! here, with no harness: `main` runs on the main thread. Each scenario runs in a child process of its own (becoming a
//! subreaper cannot be undone), started as `reaper --scenario <name>`; the parent prints only a libtest block
//! (`running N tests`, one `test <name> ... ok|FAILED` line each, the `test result:` summary), which
//! `scripts/product/test_results.py` checks, and the children's output is captured, shown only under a failure. It
//! accepts and ignores libtest's arguments, filters by name, and exits non-zero when any test failed. No `unwrap` or
//! `expect`: clippy's allowance for tests does not reach a binary without the harness.

// No SQLite outside hoh-core::persistence (AC-062-05; see clippy.toml), and no unsafe code (no FFI way around it).
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use hoh_core::spawn::{Direct, Pass, REAPER_WAIT, become_subreaper, hold, reap};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

type R<T = ()> = Result<T, String>;

const TESTS: &[(&str, &[&str])] = &[
    (
        "the_reaper_skips_while_a_main_thread_start_is_in_flight_and_never_takes_its_child",
        &["skips_unregistered"],
    ),
    (
        "a_start_held_in_flight_5_s_holds_up_no_other_start_and_no_observation",
        &["held_on_main", "held_elsewhere"],
    ),
    (
        "a_process_with_a_start_or_a_child_does_not_become_a_subreaper",
        &["refused_with_a_child", "refused_after_a_start"],
    ),
];

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(at) = args.iter().position(|a| a == "--scenario") {
        let name = args.get(at + 1).map(String::as_str).unwrap_or("");
        return match scenario(name) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("{name}: {e}");
                ExitCode::FAILURE
            }
        };
    }
    harness(&args)
}

/// libtest's arguments: flags (and the values of those that take one) are ignored; the rest are name filters.
fn selected(args: &[String]) -> (Vec<&'static str>, bool) {
    let mut filters = Vec::new();
    let mut exact = false;
    let mut list = false;
    let mut ignored_only = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--exact" => exact = true,
            "--list" => list = true,
            "--ignored" => ignored_only = true,
            "--skip" | "--color" | "--format" | "--test-threads" | "--logfile" | "-Z"
            | "--report-time" => {
                let _ = iter.next();
            }
            flag if flag.starts_with('-') => {}
            filter => filters.push(filter.to_owned()),
        }
    }
    let chosen = TESTS
        .iter()
        .map(|(name, _)| *name)
        .filter(|_| !ignored_only)
        .filter(|name| {
            filters.is_empty()
                || filters.iter().any(|f| {
                    if exact {
                        f == name
                    } else {
                        name.contains(f.as_str())
                    }
                })
        })
        .collect();
    (chosen, list)
}

fn harness(args: &[String]) -> ExitCode {
    let (chosen, list) = selected(args);
    if list {
        for name in &chosen {
            println!("{name}: test");
        }
        println!();
        println!("{} tests, 0 benchmarks", chosen.len());
        return ExitCode::SUCCESS;
    }
    let started = Instant::now();
    println!();
    println!(
        "running {} test{}",
        chosen.len(),
        if chosen.len() == 1 { "" } else { "s" }
    );
    let mut failures = Vec::new();
    for name in &chosen {
        let scenarios = TESTS
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, s)| *s)
            .unwrap_or(&[]);
        let mut failed = None;
        for scenario in scenarios {
            if let Err(e) = in_a_child(scenario) {
                failed = Some(e);
                break;
            }
        }
        match failed {
            None => println!("test {name} ... ok"),
            Some(e) => {
                println!("test {name} ... FAILED");
                failures.push((*name, e));
            }
        }
    }
    if !failures.is_empty() {
        println!();
        println!("failures:");
        for (name, e) in &failures {
            println!();
            println!("---- {name} stdout ----");
            for line in e.lines() {
                println!("{line}");
            }
        }
    }
    println!();
    println!(
        "test result: {}. {} passed; {} failed; 0 ignored; 0 measured; {} filtered out; finished in {:.2}s",
        if failures.is_empty() { "ok" } else { "FAILED" },
        chosen.len() - failures.len(),
        failures.len(),
        TESTS.len() - chosen.len(),
        started.elapsed().as_secs_f64()
    );
    println!();
    if failures.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Run `scenario` in a child process of this binary, its output captured through pipes; at most 60 s.
fn in_a_child(scenario: &str) -> R {
    use std::io::Read as _;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = Command::new(exe)
        .args(["--scenario", scenario])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let drain = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_string(&mut text);
            }
            text
        })
    };
    let out = drain(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
    );
    let err = drain(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
    );
    let end = Instant::now() + Duration::from_secs(60);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let text = format!(
        "{}{}",
        out.join().unwrap_or_default(),
        err.join().unwrap_or_default()
    );
    match status {
        Some(status) if status.success() => Ok(()),
        other => Err(format!("scenario {scenario}: {other:?}\n{text}")),
    }
}

fn scenario(name: &str) -> R {
    match name {
        "skips_unregistered" => skips_unregistered(),
        "held_on_main" => held(true),
        "held_elsewhere" => held(false),
        "refused_with_a_child" => refused_with_a_child(),
        "refused_after_a_start" => refused_after_a_start(),
        other => Err(format!("no scenario {other}")),
    }
}

fn check(ok: bool, what: &str) -> R {
    if ok { Ok(()) } else { Err(what.to_owned()) }
}

fn on_main_thread() -> bool {
    rustix::thread::gettid() == rustix::process::getpid()
}

fn main_list() -> Vec<u32> {
    let me = std::process::id();
    std::fs::read_to_string(format!("/proc/self/task/{me}/children"))
        .unwrap_or_default()
        .split_whitespace()
        .filter_map(|p| p.parse().ok())
        .collect()
}

fn is_zombie(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|s| s.rsplit_once(") ").map(|(_, rest)| rest.starts_with('Z')))
        .unwrap_or(false)
}

/// A point held from another thread: reached, then held until released (at most 30 s).
#[derive(Default)]
struct Gate {
    state: Mutex<(bool, bool)>,
    changed: Condvar,
}

impl Gate {
    fn reach_and_hold(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.0 = true;
        self.changed.notify_all();
        let end = Instant::now() + Duration::from_secs(30);
        while !state.1 && Instant::now() < end {
            state = self
                .changed
                .wait_timeout(state, Duration::from_millis(20))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn reached(&self) -> bool {
        let end = Instant::now() + Duration::from_secs(10);
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        while !state.0 && Instant::now() < end {
            state = self
                .changed
                .wait_timeout(state, Duration::from_millis(20))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        state.0
    }

    fn release(&self) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).1 = true;
        self.changed.notify_all();
    }
}

/// G3: a start on the main thread held after `spawn` returned and before its registration, its child already a zombie
/// on the main thread's list; a pass on another thread skips it, and the owner gets its status after.
fn skips_unregistered() -> R {
    become_subreaper().map_err(|e| e.to_string())?;
    let gate = Arc::new(Gate::default());
    let at = gate.clone();
    let armed = Arc::new(AtomicBool::new(true));
    let once = armed.clone();
    hold::set(Some(Arc::new(move |point| {
        if point == hold::Point::Unregistered
            && on_main_thread()
            && once.swap(false, Ordering::SeqCst)
        {
            at.reach_and_hold();
        }
    })));
    let passer = {
        let gate = gate.clone();
        std::thread::spawn(move || -> R<(Pass, u32, bool)> {
            check(
                gate.reached(),
                "the main thread's start never reached its hold",
            )?;
            // Its child: the one zombie on the main thread's list, not yet registered.
            let end = Instant::now() + Duration::from_secs(10);
            let pid = loop {
                if let Some(pid) = main_list().into_iter().find(|p| is_zombie(*p)) {
                    break pid;
                }
                if Instant::now() > end {
                    gate.release();
                    return Err("premise: no zombie child on the main thread's list".to_owned());
                }
                std::thread::sleep(Duration::from_millis(5));
            };
            let unregistered = !hoh_core::spawn::registrations()
                .iter()
                .any(|r| r.pid == pid);
            let pass = reap();
            let still = is_zombie(pid);
            gate.release();
            check(
                unregistered,
                "premise: the child was registered before its start returned",
            )?;
            Ok((pass, pid, still))
        })
    };
    let mut child = Direct::plain()
        .child(
            Command::new("sh")
                .args(["-c", "exit 4"])
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        )
        .map_err(|e| e.to_string())?;
    let (pass, pid, still) = passer
        .join()
        .map_err(|_| "the passing thread panicked".to_owned())??;
    hold::set(None);
    check(
        pid == child.id(),
        "the zombie seen was not the held start's child",
    )?;
    check(
        pass == Pass::Skipped,
        &format!("the pass did not skip: {pass:?}"),
    )?;
    check(
        still,
        "the pass reaped the main thread's unregistered child",
    )?;
    let status = child.wait().map_err(|e| format!("the owner's wait: {e}"))?;
    check(
        status.code() == Some(4),
        &format!("the owner got {status:?}"),
    )
}

/// An adopted zombie: a shell backgrounds `true` and exits, the orphan is adopted by this subreaper and ends.
fn adopted_zombie() -> R<u32> {
    let before = main_list();
    let mut sh = Direct::plain()
        .child(
            Command::new("sh")
                .args(["-c", "true & exit 0"])
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        )
        .map_err(|e| e.to_string())?;
    let sh_pid = sh.id();
    sh.wait().map_err(|e| e.to_string())?;
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(pid) = main_list()
            .into_iter()
            .find(|p| *p != sh_pid && !before.contains(p) && is_zombie(*p))
        {
            return Ok(pid);
        }
        if Instant::now() > end {
            return Err("premise: no adopted zombie on the main thread's list".to_owned());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// G2, G4: a start held 5 s in flight before its spawn, on the main thread (`on_main`) or another; meanwhile an
/// adopted zombie waits to be reaped.
fn held(on_main: bool) -> R {
    become_subreaper().map_err(|e| e.to_string())?;
    let zombie = adopted_zombie()?;
    let gate = Arc::new(Gate::default());
    let at = gate.clone();
    let armed = Arc::new(AtomicBool::new(true));
    let once = armed.clone();
    hold::set(Some(Arc::new(move |point| {
        if point == hold::Point::Counted
            && on_main_thread() == on_main
            && once.swap(false, Ordering::SeqCst)
        {
            // Reached at once; held 5 s.
            let state = at.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(5));
                state.release();
            });
            at.reach_and_hold();
        }
    })));
    let observer = {
        let gate = gate.clone();
        std::thread::spawn(move || -> R<Vec<(String, Duration, String)>> {
            check(gate.reached(), "the held start never reached its hold")?;
            let mut seen = Vec::new();
            let at = Instant::now();
            let pass = reap();
            seen.push(("a pass".to_owned(), at.elapsed(), format!("{pass:?}")));
            let at = Instant::now();
            let other = std::thread::spawn(|| {
                Direct::plain()
                    .child(Command::new("true").stdout(Stdio::null()))
                    .and_then(|mut c| c.wait())
                    .map(|s| s.success())
            })
            .join();
            seen.push((
                "another thread's start".to_owned(),
                at.elapsed(),
                format!("{other:?}"),
            ));
            let at = Instant::now();
            let observation = reap();
            seen.push((
                "an observation's call".to_owned(),
                at.elapsed(),
                format!("{observation:?}"),
            ));
            Ok(seen)
        })
    };
    if on_main {
        let mut held = Direct::plain()
            .child(Command::new("true").stdout(Stdio::null()))
            .map_err(|e| e.to_string())?;
        held.wait().map_err(|e| e.to_string())?;
    } else {
        let _ = std::thread::spawn(|| {
            Direct::plain()
                .child(Command::new("true").stdout(Stdio::null()))
                .and_then(|mut c| c.wait())
        })
        .join();
    }
    let seen = observer
        .join()
        .map_err(|_| "the observer panicked".to_owned())??;
    hold::set(None);
    let report = format!("{seen:?}");
    let bound = REAPER_WAIT + Duration::from_millis(50);
    if on_main {
        check(
            seen[0].1 <= bound && seen[0].2 == "Skipped",
            &format!("the pass was held up: {report}"),
        )?;
        check(
            seen[1].1 <= Duration::from_millis(200),
            &format!("another thread's start was held up: {report}"),
        )?;
        check(
            seen[2].1 <= bound * 2,
            &format!("an observation's call was held up: {report}"),
        )?;
        // That start is over: the next pass reaps the zombie.
        let next = reap();
        check(
            next == Pass::Reaped(1),
            &format!("the next pass: {next:?} ({report})"),
        )?;
    } else {
        check(
            seen[0].1 <= Duration::from_millis(50) && seen[0].2 == "Reaped(1)",
            &format!("a start held on another thread held up the pass: {report}"),
        )?;
    }
    check(!is_zombie(zombie), "the adopted zombie stayed")
}

fn subreaper_flag() -> R<bool> {
    rustix::process::child_subreaper()
        .map(|p| p.is_some())
        .map_err(|e| e.to_string())
}

/// G5: an unregistered child (a test's own std start) refuses it, the flag untouched; with none, it is set and reads 1.
fn refused_with_a_child() -> R {
    let mut child = Command::new("sleep")
        .arg("30")
        .stdout(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let refused = become_subreaper().is_err();
    let flag = subreaper_flag()?;
    let _ = child.kill();
    let _ = child.wait();
    check(refused, "a process with a child became a subreaper")?;
    check(!flag, "refused, yet PR_GET_CHILD_SUBREAPER reads 1")?;
    become_subreaper().map_err(|e| format!("no start, no child: {e}"))?;
    check(subreaper_flag()?, "set, yet PR_GET_CHILD_SUBREAPER reads 0")
}

/// G5: after one registered start (waited for), it is refused, the flag untouched.
fn refused_after_a_start() -> R {
    let mut child = Direct::plain()
        .child(Command::new("true").stdout(Stdio::null()))
        .map_err(|e| e.to_string())?;
    child.wait().map_err(|e| e.to_string())?;
    let refused = become_subreaper().is_err();
    check(
        refused,
        "a process that started a process became a subreaper",
    )?;
    check(
        !subreaper_flag()?,
        "refused, yet PR_GET_CHILD_SUBREAPER reads 1",
    )
}

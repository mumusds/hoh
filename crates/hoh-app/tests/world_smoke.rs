//! The M2-T13 test world on its own (docs/adr/ADR-031.md decision 14, slice S5): the fixtures the eleven TESTs of
//! M2-T13 share, checked before any TEST uses them. These are tests of the fixtures, not of an acceptance criterion:
//! the vt100 screen snapshot and its erase counter-example, the PTY and plain-child helpers, the fake CLIs' compat
//! suites, the pinned fake Commander on codex and on claude (and its create_tasks submitted again once refused), the
//! fake Developer and verifiers through the product executor, a codex turn that fails unauthorized, a host the world's
//! own `hoh` starts, and the scripted Team's Commander on an in-process host.

// No SQLite outside hoh-core::persistence (AC-062-05; see clippy.toml), and no unsafe code (no FFI way around it).
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod pty;
mod world;

use hoh_app::host::Host;
use pty::R;
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::time::{Duration, Instant};
use world::World;

/// How long a smoke test waits for the product to get where it looks.
const WAIT: Duration = Duration::from_secs(120);

#[tokio::test]
async fn test_047_01_world_hosts_use_the_world_global_root() -> R {
    const CHILD: &str = "HOH_M3LC_WORLD_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let dir = tempfile::Builder::new()
            .prefix("m3lc-100-world-home-")
            .tempdir()?;
        let global = dir.path().join(".config/hoh/prompts");
        std::fs::create_dir_all(&global)?;
        std::fs::write(global.join("commander.md"), "PROCESS_GLOBAL_SENTINEL\n")?;
        // The two children run at the same time: each makes worlds of its own and only reads `dir`. Nothing returns
        // before every started one is waited for, a failed start of the other included.
        let this = std::env::current_exe()?;
        let mut children = Vec::new();
        for xdg in [false, true] {
            let mut child = std::process::Command::new(&this);
            child
                .args([
                    "--exact",
                    "test_047_01_world_hosts_use_the_world_global_root",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("HOME", dir.path())
                .env_remove("XDG_CONFIG_HOME");
            if xdg {
                child.env("XDG_CONFIG_HOME", dir.path().join(".config"));
            }
            child
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            children.push((xdg, child.spawn()));
        }
        let ended: Vec<_> = children
            .into_iter()
            .map(|(xdg, child)| (xdg, child.and_then(std::process::Child::wait_with_output)))
            .collect();
        for (xdg, output) in ended {
            let output = output.map_err(|e| format!("XDG={xdg}: {e}"))?;
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success(),
                "XDG={xdg}: {stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(stdout.contains("1 passed"), "child ran no test: {stdout}");
        }
        return Ok(());
    }
    for constructor in ["default", "registry", "preparing"] {
        let world = World::new()?;
        let global = world.home().join(".config/hoh/prompts/commander.md");
        std::fs::create_dir_all(global.parent().unwrap())?;
        std::fs::write(&global, "WORLD_GLOBAL_SENTINEL\n")?;
        world.commit_project(&world::fixture_spec())?;
        world.register()?;
        let config = match constructor {
            "default" => world.host_config()?,
            "registry" => world.host_config_with(std::sync::Arc::new(world.registry()), None)?,
            _ => world.host_config_with(
                std::sync::Arc::new(world.registry()),
                Some(std::sync::Arc::new(|_, _| {})),
            )?,
        };
        let host = world.start_host_with(config).await?;
        let outcome: R<String> = async {
            world.seed_spec()?;
            world::start_run(&host, "global-isolation", "fixture goal").await?;
            world
                .until("SELECT count(*) > 0 FROM prompt_revisions", "1", WAIT)
                .await?;
            world.query("SELECT DISTINCT path FROM prompt_revisions WHERE layer = 'global'")
        }
        .await;
        host.shutdown().await;
        assert_eq!(
            outcome?,
            global.to_string_lossy(),
            "{constructor} used the process global instead of the world"
        );
    }
    Ok(())
}

/// The test `name` of this binary in a process of its own, with `env` over this one's: it passes there.
fn passes_in_a_child(name: &str, env: &[(&str, &OsStr)]) -> R {
    let output = std::process::Command::new(std::env::current_exe()?)
        .args(["--exact", name, "--nocapture"])
        .envs(env.iter().copied())
        .stdin(std::process::Stdio::null())
        .output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

/// INTSPD2-R-105, R-150: the waiting interpreter is the one a world's tools are, whatever PATH names.
#[test]
fn a_worlds_scripts_run_on_its_own_python3_not_on_the_one_of_path() -> R {
    const CHILD: &str = "HOH_WORLD_PYTHON_DECOY";
    let Some(decoy) = std::env::var_os(CHILD) else {
        let dir = tempfile::tempdir()?;
        let python3 = dir.path().join("python3");
        std::fs::write(&python3, "#!/bin/sh\nexit 3\n")?;
        std::fs::set_permissions(
            &python3,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )?;
        let dir = dir.path().as_os_str();
        return passes_in_a_child(
            "a_worlds_scripts_run_on_its_own_python3_not_on_the_one_of_path",
            &[(CHILD, dir), ("PATH", dir)],
        );
    };
    let out = world::python::run("import sys; print(sys.executable)", &[], "")?;
    assert!(out.status.success(), "{out:?}");
    let ran = String::from_utf8(out.stdout)?;
    let ran = std::path::Path::new(ran.trim());
    assert!(
        ran.ends_with("python3") && !ran.starts_with(decoy),
        "{ran:?}"
    );
    Ok(())
}

/// INTSPD2-R-201, R-300: an interpreter that ends under a script leaves no process behind, not the script's either, and
/// the next script has another one.
#[test]
fn an_interpreter_that_ends_under_a_script_ends_the_script_and_is_waited_for() -> R {
    let dir = tempfile::tempdir()?;
    let (named, after) = (dir.path().join("named"), dir.path().join("after"));
    // The signal goes by a descriptor of the parent, which is still the parent once that is open.
    let ended = world::python::run(
        "import os, signal, sys, time
parent = os.getppid()
its = os.pidfd_open(parent)
assert os.getppid() == parent
open(sys.argv[1], 'w').write(f'{parent} {os.getpid()}')
signal.pidfd_send_signal(its, signal.SIGKILL)
time.sleep(1)
open(sys.argv[2], 'w').close()",
        &[named.as_os_str(), after.as_os_str()],
        "",
    );
    assert!(ended.is_err(), "{ended:?}");
    let pids = std::fs::read_to_string(&named)?;
    let (interpreter, _script) = pids.split_once(' ').ok_or("two pids")?;
    let stat = std::fs::read_to_string(format!("/proc/{interpreter}/stat"));
    assert!(stat.is_err(), "still there: {stat:?}");
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert!(!after.exists(), "the script went on after its error");
    let next = world::python::run("print('NEXT')", &[], "")?;
    assert_eq!(next.stdout, b"NEXT\n", "{next:?}");
    Ok(())
}

/// INTSPD2-R-153, R-250, R-251, R-301 to R-303: whatever an `import` does (it raises, ends the process, writes, moves
/// it), of a module of any name, it does in the script's own process, as with a started `python3 -c`, and the next script
/// knows nothing of it nor of the script before.
#[test]
fn an_exception_of_a_scripts_import_is_the_scripts_own_end() -> R {
    const CHILD: &str = "HOH_WORLD_PYTHON_IMPORTS";
    if std::env::var_os(CHILD).is_none() {
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("raises.py"),
            "raise RuntimeError('of the import')\n",
        )?;
        std::fs::write(dir.path().join("ends.py"), "raise SystemExit(7)\n")?;
        std::fs::write(dir.path().join("dies.py"), "import os; os._exit(4)\n")?;
        // The name of a standard module.
        std::fs::write(dir.path().join("statistics.py"), "import dies\n")?;
        std::fs::write(dir.path().join("moves.py"), "import os; os.chdir('/')\n")?;
        std::fs::write(
            dir.path().join("says.py"),
            "import warnings; print('of the import'); warnings.warn('a warning')\n",
        )?;
        return passes_in_a_child(
            "an_exception_of_a_scripts_import_is_the_scripts_own_end",
            &[
                (CHILD, OsStr::new("1")),
                ("PYTHONPATH", dir.path().as_os_str()),
            ],
        );
    }
    let python3 = world::python::run("import sys; print(sys.executable, end='')", &[], "")?;
    let python3 = String::from_utf8(python3.stdout)?;
    for (script, code, said) in [
        ("import raises", 1, "RuntimeError: of the import"),
        ("import ends", 7, ""),
        ("import dies", 4, ""),
        ("import says; print('NEXT')", 0, "UserWarning: a warning"),
        ("import moves, os; print(os.getcwd())", 0, ""),
        ("import os; print(os.getcwd())", 0, ""),
        ("import statistics", 4, ""),
        ("import this", 0, ""),
        ("import sys; print('NEXT', 'this' in sys.modules)", 0, ""),
        (
            "import __main__; print([n for n in vars(__main__) if n[:2] != '__'])",
            0,
            "",
        ),
        ("raise SystemExit('bye')", 1, "bye"),
        ("1 +", 1, "SyntaxError: invalid syntax"),
    ] {
        let out = world::python::run(script, &[], "").map_err(|e| format!("{script}: {e}"))?;
        assert_eq!(out.status.code(), Some(code), "{script}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(said),
            "{script}: {out:?}"
        );
        let started = std::process::Command::new(&python3)
            .args(["-c", script])
            .stdin(std::process::Stdio::null())
            .output()?;
        assert_eq!(out.status, started.status, "{script}: {started:?}");
        assert_eq!(out.stdout, started.stdout, "{script}: {started:?}");
        assert_eq!(
            out.stderr.is_empty(),
            started.stderr.is_empty(),
            "{script}: {started:?}"
        );
    }
    let out = world::python::run("print(input())", &[], "after")?;
    assert_eq!(out.stdout, b"after\n", "{out:?}");
    Ok(())
}

#[test]
fn the_screen_snapshot_shows_only_what_erases_and_overwrites_left() -> R {
    // Decision 14: the snapshot executes cursor moves, erases and overwrites, so text that is no longer on the screen
    // never satisfies an assertion. The helper passes its own counter-examples ...
    pty::erase_check(&pty::screen)?;
    // ... which a helper that only strips control sequences and joins the text (pty::squash) fails.
    let squash_like = |bytes: &[u8], _: u16, _: u16| -> R<String> { Ok(pty::squash(bytes)) };
    assert!(pty::erase_check(&squash_like).is_err());
    // A screen as a TUI draws it: a frame, then a redraw in place.
    let drawn = b"\x1b[?1049h\x1b[2J\x1b[1;1Hhoh  demo  PAUSED\x1b[2;1Hrun 0123456789\x1b[1;11HRUNNING\x1b[K";
    assert_eq!(
        pty::snapshot(drawn, 5, 40)?,
        "hoh  demo RUNNING\nrun 0123456789"
    );
    Ok(())
}

/// The scroll-step test programs' prelude (DC-LOW21-OWN-FRAME F1): a raw-mode Python program in the terminal's
/// foreground that prints `ready` and holds its screen in `state`. It keeps `pty::scroll_step_checked`'s contract: it
/// reads input and waits for it in `poll` on its main thread (`queued`, `read_key`, `wait_for`, `idle`), and
/// `on_winch(write)` has it run `write` on SIGWINCH; `draw` writes `state` as one complete frame (the screen cleared,
/// the text, `SHOW_CURSOR`). A wait that SIGWINCH interrupts goes on after its handler (PEP 475).
const SCROLL_PRELUDE: &str = r"import os, select, signal, time, tty
tty.setraw(0)
os.write(1, b'ready')
state = b'ready'
poller = select.poll()
poller.register(0, select.POLLIN)
def frame(text):
    return b'\x1b[H\x1b[2J' + text + b'\x1b[?25h'
def draw():
    os.write(1, frame(state))
def on_winch(write):
    signal.signal(signal.SIGWINCH, lambda *_: write())
def queued():
    assert poller.poll(30000)
def read_key():
    queued()
    assert os.read(0, 3) == b'\x1b[B'
def wait_for(seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        poller.poll(max(1, int((end - time.monotonic()) * 1000)))
def idle():
    while True:
        poller.poll()
";

/// What one [`scroll_case`] saw.
struct ScrollCase {
    /// The step's answer.
    step: R<(String, bool)>,
    /// The screen before the step.
    prev: String,
    /// How long the step took.
    took: Duration,
    /// Whether the key was still in the terminal's input queue after it.
    queued: bool,
    /// How many times the reader paused (the `pause` of [`scroll_case_with`]); 0 without one.
    pauses: usize,
    /// What the step asked of the fence (`pty::watch_fences`: its calls made, each recorded; LOW21-R-500).
    fences: pty::FenceAsked,
    /// The terminal's output once the program was killed.
    output: Vec<u8>,
}

/// [`SCROLL_PRELUDE`] followed by the Python lines `then` (top level: `state = ...` sets what `draw` writes).
fn scroll_script(then: &[&str]) -> String {
    format!("{SCROLL_PRELUDE}{}\n", then.join("\n"))
}

/// The `check` of a step that never refuses.
fn no_check(_: &pty::Pty) -> Box<dyn Fn() -> R> {
    Box::new(|| Ok(()))
}

/// One `pty::scroll_step_checked` (key Down, `timeout`) in a 10x60 terminal against [`SCROLL_PRELUDE`] followed by
/// the Python lines `then` (top level: `state = ...` sets what `draw` writes).
fn scroll_case(world: &World, then: &[&str], timeout: Duration) -> R<ScrollCase> {
    scroll_case_with(world, &scroll_script(then), timeout, None, &no_check)
}

/// [`scroll_case`] of the Python program `script`, which writes `ready` first. With `pause` (`after`, `wait`) the
/// terminal's reader pauses for `wait` after every `after` it reads from just before the step on
/// ([`pty::Pty::pause_after_every`]); the step's `check` is made by `check` from the terminal just before the step.
fn scroll_case_with(
    world: &World,
    script: &str,
    timeout: Duration,
    pause: Option<(&[u8], Duration)>,
    check: &dyn Fn(&pty::Pty) -> Box<dyn Fn() -> R>,
) -> R<ScrollCase> {
    scroll_case_sized(world, script, timeout, pause, check, (10, 60))
}

/// [`scroll_case_with`] whose step judges the screen as a terminal of `size` (rows, columns) shows it; the terminal
/// itself is 10x60 (LOW21-R-505: a size of zero rows or columns).
fn scroll_case_sized(
    world: &World,
    script: &str,
    timeout: Duration,
    pause: Option<(&[u8], Duration)>,
    check: &dyn Fn(&pty::Pty) -> Box<dyn Fn() -> R>,
    (rows, cols): (u16, u16),
) -> R<ScrollCase> {
    let mut pty = pty::Pty::new(10, 60)?;
    let mut child = world.spawn_pty(&pty, OsStr::new("/usr/bin/python3"), &["-c", script], true)?;
    let prev = pty::screen_until(&pty, 10, 60, Duration::from_secs(10), |s| {
        s.contains("ready")
    });
    let mut pauses = 0;
    let mut fences = Vec::new();
    let step = prev.as_ref().map_err(|_| ()).map(|prev| {
        let armed = pause.map(|(after, wait)| pty.pause_after_every(after, wait));
        let check = check(&pty);
        let watched = pty::watch_fences();
        let started = Instant::now();
        let step = pty::scroll_step_checked(&mut pty, rows, cols, b"\x1b[B", prev, timeout, &check);
        let took = started.elapsed();
        fences = watched.asked();
        pauses = armed.map_or(0, |armed| armed.hits());
        (step, took)
    });
    let queued = pty.wait_for_queued(3, Duration::from_millis(200)).is_ok();
    child.0.kill()?;
    child.0.wait()?;
    let output = pty.output();
    let prev = prev?;
    let (step, took) = step.map_err(|()| "no step")?;
    Ok(ScrollCase {
        step,
        prev,
        took,
        queued,
        pauses,
        fences,
        output,
    })
}

/// The key every scroll step of these tests types (Down).
const DOWN: &[u8] = b"\x1b[B";

/// The screen the scroll tests' 10x60 terminal shows for `bytes`.
fn scroll_screen(bytes: &[u8]) -> R<String> {
    pty::snapshot(bytes, 10, 60)
}

/// The [`pty::ScrollStepError`] an answer of [`scroll_case`] is, else what it is instead.
fn scroll_error(case: &str, step: R<(String, bool)>) -> R<pty::ScrollStepError> {
    match step {
        Ok((screen, changed)) => Err(format!("{case}: Ok(changed={changed}):\n{screen}").into()),
        Err(e) => match e.downcast::<pty::ScrollStepError>() {
            Ok(kind) => Ok(*kind),
            Err(other) => Err(format!("{case}: no ScrollStepError: {other}").into()),
        },
    }
}

/// The answer of `step` when it is `(want, changed)`, else what it is instead (`case` names it).
fn scroll_answer(case: &str, step: R<(String, bool)>, want: &[u8], changed: bool) -> R {
    let want = scroll_screen(want)?;
    match step {
        Ok((screen, got)) if screen == want && got == changed => Ok(()),
        Ok((screen, got)) => Err(format!(
            "{case}: Ok(changed={got}):\n{screen}\n--- wanted (changed={changed}):\n{want}"
        )
        .into()),
        Err(e) => Err(format!("{case}: {e}").into()),
    }
}

/// LOW21-R-304: a key handler blocked on a pipe has not returned to its terminal wait.
/// Its resize handler would happily draw the premature fence.
#[test]
fn low21_r_304_polling_another_fd_does_not_finish_the_key() -> R {
    let world = World::new()?;
    let timeout = Duration::from_millis(500);
    let case = scroll_case(
        &world,
        &[
            "on_winch(draw)",
            "read_key()",
            "r, w = os.pipe()",
            "other = select.poll()",
            "other.register(r, select.POLLIN)",
            "os.write(1, b'handling')",
            "other.poll()",
        ],
        timeout,
    )?;
    assert!(pty::find(&case.output, b"handling", 0).is_some());
    assert!(matches!(scroll_error("pipe poll", case.step)?,
            pty::ScrollStepError::NotWaiting { key, timeout: limit }
                if key == DOWN && limit == timeout));
    assert!(case.fences.is_empty(), "fenced a pipe wait");
    Ok(())
}

/// LOW21-R-305: move a known complete frame across the observation deadline by
/// holding the check before the first look, or only the check after that look.
#[test]
fn low21_r_305_the_first_look_dates_the_frame() -> R {
    let world = World::new()?;
    let timeout = Duration::from_millis(500);
    let script = scroll_script(&["on_winch(draw)", "read_key()", "state = b'next'", "idle()"]);
    for slow in [3, 2] {
        let case = scroll_case_with(&world, &script, timeout, None, &|pty| {
            let len = pty.len_probe();
            let complete = pty.output().len() + b"\x1b[H\x1b[2Jnext\x1b[?25h".len();
            let calls = std::cell::Cell::new(0);
            Box::new(move || {
                calls.set(calls.get() + 1);
                if calls.get() == 2 {
                    let end = Instant::now() + Duration::from_secs(5);
                    while len.load(std::sync::atomic::Ordering::SeqCst) < complete {
                        if Instant::now() >= end {
                            return Err("no complete fence frame".into());
                        }
                        std::thread::sleep(Duration::from_millis(2));
                    }
                }
                if calls.get() == slow {
                    std::thread::sleep(timeout);
                }
                Ok(())
            })
        })?;
        assert!(case.took >= timeout);
        if slow == 3 {
            scroll_answer("slow final check", case.step, b"next", true)?;
        } else {
            assert!(matches!(
                scroll_error("late first observation", case.step)?,
                pty::ScrollStepError::NoFrame { key, timeout: limit, screen }
                    if key == DOWN && limit == timeout && screen == "next"
            ));
        }
    }
    Ok(())
}

/// FLAKE-89: after reading exactly one PageUp, the program answers the fence with
/// complete frames in a fixed order, even if the PTY reader gets them in one read.
/// Only the middle frame has the next page. At the top only the event hint moves.
#[test]
fn flake_89_page_up_waits_for_the_body_after_the_event_count() -> R {
    let world = World::new()?;
    for turn in [true, false] {
        let mut pty = pty::Pty::new(10, 60)?;
        let script = scroll_script(&[
            r"def page(body, count):",
            r"    return frame((body + '\r\n>\r\n已载入事件 ' + count + ' · #355').encode())",
            "frames = page('current', '355')",
            if turn {
                "frames += page('older', '355') + page('later', '355')"
            } else {
                "frames += page('current', '356')"
            },
            "os.write(1, page('current', '285'))",
            "queued()",
            r"assert os.read(0, 4) == b'\x1b[5~'",
            "on_winch(lambda: os.write(1, frames))",
            "idle()",
        ]);
        let _child =
            world.spawn_pty(&pty, OsStr::new("/usr/bin/python3"), &["-c", &script], true)?;
        let prev = pty::screen_until(&pty, 10, 60, WAIT, |s| s.ends_with("285 · #355"))?;
        let fences = pty::watch_fences();
        let (screen, moved) =
            pty::workspace_page_up(&mut pty, 10, 60, &prev, Duration::from_secs(1), |s| {
                s.lines().take(1).map(str::to_owned).collect()
            })?;
        assert_eq!(fences.asked().len(), 1);
        assert_eq!(moved, turn, "{screen}");
        assert_eq!(
            screen.lines().next(),
            Some(if turn { "older" } else { "current" }),
            "{screen}"
        );
        assert!(!screen.contains("285"), "{screen}");
        if !turn {
            assert!(screen.ends_with("356 · #355"), "{screen}");
        }
    }
    Ok(())
}

/// T06S4-F8-L1, LOW21-R-105. `pty::scroll_step_checked` answers only from a complete frame drawn after the key was
/// read, and each way it gives no answer is told apart: a program that never reads the key ends the step with
/// `NotRead` (the key still queued, no fence asked: LOW21-R-500); one that reads it, waits for input again and draws
/// nothing (it does not redraw on SIGWINCH either) with `NoFrame` carrying the whole screen (`ready`), after its one
/// fence; both within the timeout, never "unchanged".
#[test]
fn t06s4_f8_l1_a_scroll_step_without_a_frame_after_the_read_is_an_error() -> R {
    let world = World::new()?;
    let timeout = Duration::from_secs(1);
    let ScrollCase {
        step,
        took,
        queued,
        fences,
        ..
    } = scroll_case(&world, &["time.sleep(30)"], timeout)?;
    match scroll_error("never reads", step)? {
        pty::ScrollStepError::NotRead {
            key,
            queued: 3,
            timeout: t,
        } if key == DOWN && t == timeout => {}
        other => return Err(format!("never reads: {other:?}").into()),
    }
    assert!(queued, "never reads: the key is still queued");
    assert!(
        fences.is_empty(),
        "never reads: a fence was asked: {fences:?}"
    );
    assert!(took < timeout * 5, "never reads: {took:?}");
    let ScrollCase {
        step,
        took,
        queued,
        fences,
        ..
    } = scroll_case(&world, &["read_key()", "idle()"], timeout)?;
    match scroll_error("reads, never draws", step)? {
        pty::ScrollStepError::NoFrame {
            key,
            timeout: t,
            screen,
        } if key == DOWN && t == timeout && screen == "ready" => {}
        other => return Err(format!("reads, never draws: {other:?}").into()),
    }
    assert_eq!(fences.len(), 1, "reads, never draws: one fence: {fences:?}");
    assert!(!queued, "reads, never draws: the key was read");
    assert!(took < timeout * 5, "reads, never draws: {took:?}");
    Ok(())
}

/// LOW21-R-201 (DC-LOW21-OWN-FRAME F1 step 2). A program that reads the key, draws, and never waits for input again
/// (it sleeps) gives no answer: the step ends with `NotWaiting` once its timeout is out, never with that frame, and no
/// later step runs: no fence is asked (LOW21-R-500).
#[test]
fn low21_r_201_a_key_read_without_a_return_to_the_input_wait_is_not_waiting() -> R {
    let world = World::new()?;
    let timeout = Duration::from_secs(1);
    let ScrollCase {
        step,
        took,
        queued,
        fences,
        ..
    } = scroll_case(
        &world,
        &[
            "on_winch(draw)",
            "read_key()",
            r"state = b'ready\r\nnext'",
            "draw()",
            "time.sleep(30)",
        ],
        timeout,
    )?;
    match scroll_error("reads, never waits", step)? {
        pty::ScrollStepError::NotWaiting { key, timeout: t } if key == DOWN && t == timeout => {}
        other => return Err(format!("reads, never waits: {other:?}").into()),
    }
    assert!(
        fences.is_empty(),
        "reads, never waits: a fence was asked after the wait failed: {fences:?}"
    );
    assert!(!queued, "reads, never waits: the key was read");
    assert!(
        took >= timeout && took < timeout * 5,
        "reads, never waits: {took:?}"
    );
    Ok(())
}

/// LOW21-R-104. A program that reads the key and writes part of a frame (visible text, no `SHOW_CURSOR`), and on
/// SIGWINCH again only part of one, has drawn no complete frame: the step ends with `NoFrame` when its timeout is out,
/// never "changed" on that half frame; `NoFrame` carries the whole screen, both its rows (LOW21-R-501).
#[test]
fn low21_r_104_a_half_frame_after_the_read_is_a_frame_timeout() -> R {
    let world = World::new()?;
    let timeout = Duration::from_millis(550);
    let ScrollCase {
        step, took, queued, ..
    } = scroll_case(
        &world,
        &[
            r"on_winch(lambda: os.write(1, b'\x1b[H\x1b[2Jready\r\npartial'))",
            "read_key()",
            "time.sleep(0.1)",
            r"os.write(1, b'\r\npartial')",
            "idle()",
        ],
        timeout,
    )?;
    match scroll_error("half frame", step)? {
        pty::ScrollStepError::NoFrame {
            key,
            timeout: t,
            screen,
        } if key == DOWN && t == timeout => {
            assert_eq!(
                screen, "ready\npartial",
                "the whole screen of the half frame"
            );
        }
        other => return Err(format!("half frame: {other:?}").into()),
    }
    assert!(!queued, "half frame: the key was read");
    assert!(
        took >= timeout && took < timeout * 5,
        "half frame: {took:?}"
    );
    Ok(())
}

/// LOW21-R-105. With a complete frame drawn after the key is read (and on SIGWINCH, the first time only after 100 ms),
/// the step answers from such a frame: "changed" with the new text when it differs from the screen before,
/// "unchanged" (that same screen) when it does not.
#[test]
fn low21_r_105_a_scroll_step_with_a_complete_frame_after_the_read_tells_changed_and_unchanged() -> R
{
    let world = World::new()?;
    let timeout = Duration::from_secs(5);
    let ScrollCase {
        step, prev, queued, ..
    } = scroll_case(
        &world,
        &[
            "on_winch(lambda: (time.sleep(0.1), draw()))",
            "read_key()",
            r"state = b'ready\r\nnext'",
            "draw()",
            "idle()",
        ],
        timeout,
    )?;
    scroll_answer("changed", step, b"ready\r\nnext", true)?;
    assert_ne!(scroll_screen(b"ready\r\nnext")?, prev, "changed");
    assert!(!queued, "changed: the key was read");
    let ScrollCase {
        step, prev, queued, ..
    } = scroll_case(
        &world,
        &["on_winch(draw)", "read_key()", "draw()", "idle()"],
        timeout,
    )?;
    scroll_answer("unchanged", step, b"ready", false)?;
    assert_eq!(scroll_screen(b"ready")?, prev, "unchanged");
    assert!(!queued, "unchanged: the key was read");
    Ok(())
}

/// LOW21-R-201, the reviewer's first counterexample. A program that sees the key queued, finishes a CHANGED frame
/// (`readyold`) and only then reads the key (its state then `ready / next`, drawn on SIGWINCH) is answered from its
/// state after the read, never from the frame finished before it.
#[test]
fn low21_r_201_a_changed_frame_finished_before_the_read_is_not_the_answer() -> R {
    let world = World::new()?;
    let ScrollCase { step, queued, .. } = scroll_case(
        &world,
        &[
            "on_winch(draw)",
            "queued()",
            "os.write(1, frame(b'readyold'))",
            "time.sleep(0.08)",
            "read_key()",
            r"state = b'ready\r\nnext'",
            "idle()",
        ],
        Duration::from_secs(5),
    )?;
    scroll_answer(
        "a changed frame before the read",
        step,
        b"ready\r\nnext",
        true,
    )?;
    assert!(!queued, "the key was read");
    Ok(())
}

/// LOW21-R-201, the reviewer's second counterexample: as the first, with the frame finished before the read UNCHANGED
/// (`ready` again). The answer is the state after the read, "changed", never "unchanged" from that frame.
#[test]
fn low21_r_201_an_unchanged_frame_finished_before_the_read_is_not_the_answer() -> R {
    let world = World::new()?;
    let ScrollCase { step, queued, .. } = scroll_case(
        &world,
        &[
            "on_winch(draw)",
            "queued()",
            "draw()",
            "time.sleep(0.08)",
            "read_key()",
            r"state = b'ready\r\nnext'",
            "idle()",
        ],
        Duration::from_secs(5),
    )?;
    scroll_answer(
        "an unchanged frame before the read",
        step,
        b"ready\r\nnext",
        true,
    )?;
    assert!(!queued, "the key was read");
    Ok(())
}

/// LOW21-R-201, the reviewer's third counterexample: as the second, the state after the read `ready / mid` (drawn on
/// SIGWINCH), and 320 ms after the read a real frame `ready / next`. The answer is whichever of the two comes first
/// after the program was back in its input wait (the SIGWINCH frame, or the 320 ms frame on a slow machine), never
/// the unchanged frame finished before the read.
#[test]
fn low21_r_201_a_frame_before_the_read_and_a_later_real_frame_answer_after_the_read() -> R {
    let world = World::new()?;
    let ScrollCase { step, queued, .. } = scroll_case(
        &world,
        &[
            "on_winch(draw)",
            "queued()",
            "draw()",
            "time.sleep(0.08)",
            "read_key()",
            r"state = b'ready\r\nmid'",
            "wait_for(0.32)",
            r"state = b'ready\r\nnext'",
            "draw()",
            "idle()",
        ],
        Duration::from_secs(5),
    )?;
    let fence = scroll_screen(b"ready\r\nmid")?;
    let later = scroll_screen(b"ready\r\nnext")?;
    match step {
        Ok((screen, true)) if screen == fence || screen == later => {}
        other => {
            return Err(format!(
                "a frame before the read, a real one 320 ms after it: {:?}",
                other.map_err(|e| e.to_string())
            )
            .into());
        }
    }
    assert!(!queued, "the key was read");
    Ok(())
}

/// LOW21-R-202, the stale frame. A complete frame already in the output before the key is never the answer: a program
/// that reads the key, waits and never redraws ends the step with `NoFrame`; one that redraws on SIGWINCH is answered
/// from that redraw (its state after the read).
#[test]
fn low21_r_202_a_frame_from_before_the_key_is_never_the_answer() -> R {
    let world = World::new()?;
    let timeout = Duration::from_secs(1);
    let ScrollCase {
        step, took, queued, ..
    } = scroll_case(
        &world,
        &[r"os.write(1, b'\x1b[?25h')", "read_key()", "idle()"],
        timeout,
    )?;
    match scroll_error("an old frame, no redraw", step)? {
        pty::ScrollStepError::NoFrame { .. } => {}
        other => return Err(format!("an old frame, no redraw: {other:?}").into()),
    }
    assert!(!queued, "an old frame, no redraw: the key was read");
    assert!(took < timeout * 5, "an old frame, no redraw: {took:?}");
    let ScrollCase { step, queued, .. } = scroll_case(
        &world,
        &[
            "on_winch(draw)",
            r"os.write(1, b'\x1b[?25h')",
            "read_key()",
            r"state = b'ready\r\nnext'",
            "idle()",
        ],
        Duration::from_secs(5),
    )?;
    scroll_answer(
        "an old frame, a redraw on SIGWINCH",
        step,
        b"ready\r\nnext",
        true,
    )?;
    assert!(!queued, "an old frame, a redraw: the key was read");
    Ok(())
}

/// LOW21-R-202, the tail. A program whose every draw is one write of a complete frame followed by part of the next
/// (the screen cleared, `tail`, no `SHOW_CURSOR`) is answered from that frame alone, never with the tail on it.
#[test]
fn low21_r_202_a_frame_and_part_of_the_next_in_one_write_answer_without_the_tail() -> R {
    let world = World::new()?;
    let ScrollCase { step, queued, .. } = scroll_case(
        &world,
        &[
            "def draw_tail():",
            r"    os.write(1, frame(state) + b'\x1b[H\x1b[2Jtail')",
            "on_winch(draw_tail)",
            "read_key()",
            r"state = b'ready\r\nnext'",
            "draw_tail()",
            "idle()",
        ],
        Duration::from_secs(5),
    )?;
    scroll_answer("a frame and part of the next", step, b"ready\r\nnext", true)?;
    assert!(!queued, "the key was read");
    Ok(())
}

/// LOW21-R-202, a later frame. A program whose every draw is one write of a frame (`ready / mid`) followed by another
/// complete frame (`late`) is answered from the first complete frame after the point the step waited from, never
/// from the one after it.
#[test]
fn low21_r_202_a_frame_after_the_first_one_is_not_taken_over_it() -> R {
    let world = World::new()?;
    let ScrollCase { step, queued, .. } = scroll_case(
        &world,
        &[
            "def draw_two():",
            "    os.write(1, frame(state) + frame(b'late'))",
            "on_winch(draw_two)",
            "read_key()",
            r"state = b'ready\r\nmid'",
            "draw_two()",
            "idle()",
        ],
        Duration::from_secs(5),
    )?;
    scroll_answer("two frames in one write", step, b"ready\r\nmid", true)?;
    assert!(!queued, "the key was read");
    Ok(())
}

/// LOW21-R-201 (DC-LOW21-OWN-FRAME F1 step 2). A program that handles the key for half a second before it draws (and
/// redraws on SIGWINCH what its state is at the time) is answered from its state once that handling is done, never
/// from a redraw in the middle of it.
#[test]
fn low21_r_201_a_key_handled_for_half_a_second_is_answered_after_the_handling() -> R {
    let world = World::new()?;
    let ScrollCase { step, queued, .. } = scroll_case(
        &world,
        &[
            "on_winch(draw)",
            "read_key()",
            "time.sleep(0.5)",
            r"state = b'ready\r\nnext'",
            "draw()",
            "idle()",
        ],
        Duration::from_secs(5),
    )?;
    scroll_answer("a slow handling", step, b"ready\r\nnext", true)?;
    assert!(!queued, "the key was read");
    Ok(())
}

/// LOW21-R-300 (DC-LOW21-OWN-FRAME F1 step 3). A frame the program finished before it was back in its input wait, whose
/// `SHOW_CURSOR` the terminal's reader had not delivered yet when the program was seen waiting (the reader paused
/// between that frame's text, `holdold`, and its marker), is never the answer: the output is drained before `from` is
/// taken, so the answer is the fence frame (the program's state, drawn on SIGWINCH). The pause happened once and the
/// key was read.
#[test]
fn low21_r_300_a_frame_the_reader_delivers_late_is_not_taken_for_the_fence_frame() -> R {
    let world = World::new()?;
    let case = scroll_case_with(
        &world,
        &scroll_script(&[
            "on_winch(draw)",
            "read_key()",
            r"state = b'ready\r\nnext'",
            "os.write(1, frame(b'holdold'))",
            "idle()",
        ]),
        Duration::from_secs(5),
        Some((b"holdold", Duration::from_millis(600))),
        &no_check,
    )?;
    assert_eq!(
        case.pauses, 1,
        "the reader paused once, between holdold and its SHOW_CURSOR"
    );
    assert!(!case.queued, "the key was read");
    if let Ok((screen, _)) = &case.step {
        assert_ne!(
            *screen,
            scroll_screen(b"holdold")?,
            "the frame delivered late was taken"
        );
    }
    scroll_answer(
        "a frame the reader delivers late",
        case.step,
        b"ready\r\nnext",
        true,
    )
}

/// LOW21-R-301 (F1 step 5). A frame counts when its end is after `from` (the output's length once drained), wherever
/// its `SHOW_CURSOR` starts: a frame whose marker straddles `from` (its first five bytes written after the read, the
/// last one only on SIGWINCH) is the answer; a complete frame drawn after the read that ends exactly at `from`
/// (`atfrom`) is never taken over the fence frame after it.
#[test]
fn low21_r_301_a_marker_straddling_from_counts_and_a_frame_ending_at_from_does_not() -> R {
    let world = World::new()?;
    let straddle = scroll_case(
        &world,
        &[
            r"on_winch(lambda: os.write(1, b'h'))",
            "read_key()",
            r"os.write(1, b'\x1b[H\x1b[2Jready\r\nnext\x1b[?25')",
            "idle()",
        ],
        Duration::from_secs(5),
    )?;
    assert!(
        !straddle.queued,
        "a marker straddling from: the key was read"
    );
    scroll_answer(
        "a marker straddling from",
        straddle.step,
        b"ready\r\nnext",
        true,
    )?;
    let at = scroll_case(
        &world,
        &[
            "on_winch(draw)",
            "read_key()",
            r"state = b'ready\r\nnext'",
            "os.write(1, frame(b'atfrom'))",
            "idle()",
        ],
        Duration::from_secs(5),
    )?;
    assert!(!at.queued, "a frame ending at from: the key was read");
    scroll_answer("a frame ending at from", at.step, b"ready\r\nnext", true)
}

/// DC-LOW21-MUT, the step's `check` (DC-T06S4-HOLD): a step ends with the check's own error where the check refuses,
/// and never answers past it. The check refuses with EIO (an `io::Error`), and the step's error is that `io::Error`,
/// its errno 5 (LOW21-R-501: never a rendering of it), the check called no more after it. Refused before the key, the
/// key is never typed (the program never writes `KEYREAD`, nothing queued) and no fence is asked (LOW21-R-500);
/// refused at the first look for a frame of a program that never draws, the error is the check's, at once, never
/// `NoFrame`; refused only once the fence frame is in the output (the second call waits for it), that frame is no
/// answer.
#[test]
fn low21_mut_a_refused_check_ends_the_step_where_it_is_refused() -> R {
    use std::cell::Cell;
    use std::rc::Rc;
    let world = World::new()?;
    let refuse_from = |first: u32, wait_for_frame: bool, calls: Rc<Cell<u32>>| {
        move |pty: &pty::Pty| -> Box<dyn Fn() -> R> {
            let len = pty.len_probe();
            let before = pty.output().len();
            let calls = calls.clone();
            Box::new(move || {
                calls.set(calls.get() + 1);
                if wait_for_frame && calls.get() == 2 {
                    // The fence frame `ready / next` is 24 bytes, the only output after the step began.
                    let end = Instant::now() + Duration::from_secs(5);
                    while len.load(std::sync::atomic::Ordering::SeqCst) < before + 24 {
                        if Instant::now() > end {
                            return Err("the fence frame never came".into());
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                if calls.get() >= first {
                    return Err(std::io::Error::from_raw_os_error(5).into());
                }
                Ok(())
            })
        }
    };
    // The step's error is the check's EIO, typed, from call `first`, the check not called after it.
    let refused = |case: &str, step: R<(String, bool)>, calls: &Cell<u32>, first: u32| -> R {
        match step {
            Err(e)
                if e.downcast_ref::<std::io::Error>()
                    .and_then(std::io::Error::raw_os_error)
                    == Some(5)
                    && calls.get() == first =>
            {
                Ok(())
            }
            other => Err(format!(
                "{case}: {:?} after {} calls of the check",
                other.map_err(|e| format!("{e:?}")),
                calls.get()
            )
            .into()),
        }
    };
    let calls = Rc::new(Cell::new(0));
    let before_key = scroll_case_with(
        &world,
        &scroll_script(&[
            "on_winch(draw)",
            "read_key()",
            "os.write(1, b'KEYREAD')",
            "idle()",
        ]),
        Duration::from_secs(1),
        None,
        &refuse_from(1, false, calls.clone()),
    )?;
    refused("refused before the key", before_key.step, &calls, 1)?;
    assert!(
        !String::from_utf8_lossy(&before_key.output).contains("KEYREAD") && !before_key.queued,
        "refused before the key: the key was typed"
    );
    assert!(
        before_key.fences.is_empty(),
        "refused before the key: a fence was asked: {:?}",
        before_key.fences
    );
    let calls = Rc::new(Cell::new(0));
    let no_frame = scroll_case_with(
        &world,
        &scroll_script(&["read_key()", "idle()"]),
        Duration::from_secs(1),
        None,
        &refuse_from(2, false, calls.clone()),
    )?;
    refused("refused at the first look", no_frame.step, &calls, 2)?;
    assert!(
        no_frame.took < Duration::from_secs(1),
        "refused at the first look: {:?}",
        no_frame.took
    );
    let calls = Rc::new(Cell::new(0));
    let over_frame = scroll_case_with(
        &world,
        &scroll_script(&[
            "on_winch(draw)",
            "read_key()",
            r"state = b'ready\r\nnext'",
            "idle()",
        ]),
        Duration::from_secs(5),
        None,
        &refuse_from(3, true, calls.clone()),
    )?;
    refused("refused over the frame", over_frame.step, &calls, 3)
}

/// DC-LOW21-MUT, F1 step 1: the key is proven read only once it was seen queued. A program whose terminal is in
/// canonical mode (not raw) never shows the key queued (the line discipline holds it as an unfinished line), so the
/// step fails at step 1, never answering from the redraw of a program that never saw the key: the error gives the
/// count queued, the count wanted and the timeout (LOW21-R-501), and no fence is asked (LOW21-R-500).
#[test]
fn low21_mut_a_key_never_seen_queued_is_no_answer() -> R {
    let world = World::new()?;
    let script = r"import os, select, signal
os.write(1, b'ready')
signal.signal(signal.SIGWINCH, lambda *_: os.write(1, b'\x1b[H\x1b[2Jready\x1b[?25h'))
poller = select.poll()
poller.register(0, select.POLLIN)
while True:
    poller.poll()
";
    let case = scroll_case_with(&world, script, Duration::from_secs(1), None, &no_check)?;
    assert!(
        case.fences.is_empty(),
        "a key never seen queued: a fence was asked: {:?}",
        case.fences
    );
    match case.step {
        Err(e) if e.to_string() == "0 bytes queued, not 3, after 1s" => Ok(()),
        other => Err(format!(
            "a key never seen queued: {:?}",
            other.map_err(|e| e.to_string())
        )
        .into()),
    }
}

/// DC-LOW21-MUT, F1 steps 2 and 3 in that order: a frame the program draws while it is still handling the key (`mid`,
/// 0.4 s after the read, then 0.4 s more of work before its final frame) is never the answer: `from` is taken only once
/// the program is back in its input wait, so the answer is its state after the handling.
#[test]
fn low21_mut_a_frame_drawn_while_the_key_is_handled_is_not_the_answer() -> R {
    let world = World::new()?;
    let case = scroll_case(
        &world,
        &[
            "on_winch(draw)",
            "read_key()",
            "time.sleep(0.4)",
            r"os.write(1, frame(b'ready\r\nmid'))",
            "time.sleep(0.4)",
            r"state = b'ready\r\nnext'",
            "draw()",
            "idle()",
        ],
        Duration::from_secs(5),
    )?;
    assert!(!case.queued, "the key was read");
    scroll_answer(
        "a frame drawn while handling",
        case.step,
        b"ready\r\nnext",
        true,
    )
}

/// DC-LOW21-MUT, F1 step 5: the screen is judged up to the last byte of the frame's `SHOW_CURSOR`, not one byte more: a
/// program whose every draw is a frame followed at once by a visible `Z` is answered without the `Z`.
#[test]
fn low21_mut_the_answer_ends_at_the_last_byte_of_its_frame() -> R {
    let world = World::new()?;
    let case = scroll_case(
        &world,
        &[
            "def draw_z():",
            "    os.write(1, frame(state) + b'Z')",
            "on_winch(draw_z)",
            "read_key()",
            r"state = b'ready\r\nnext'",
            "idle()",
        ],
        Duration::from_secs(5),
    )?;
    assert!(!case.queued, "the key was read");
    scroll_answer(
        "a frame and a byte after it",
        case.step,
        b"ready\r\nnext",
        true,
    )
}

/// DC-LOW21-MUT, F1 step 2's identity: a program that reads the key and ends (reaped at once by a thread of this test)
/// is named as ended after the read, never `NotWaiting`; no fence is asked (LOW21-R-500).
#[test]
fn low21_mut_a_program_that_ends_after_the_read_is_named_ended_not_waiting() -> R {
    let world = World::new()?;
    let mut pty = pty::Pty::new(10, 60)?;
    let script = scroll_script(&["read_key()"]);
    let child = world.spawn_pty(&pty, OsStr::new("/usr/bin/python3"), &["-c", &script], true)?;
    let prev = pty::screen_until(&pty, 10, 60, Duration::from_secs(10), |s| {
        s.contains("ready")
    })?;
    let reaper = std::thread::spawn(move || {
        let mut child = child;
        child.0.wait()
    });
    let watched = pty::watch_fences();
    let step = pty::scroll_step_checked(
        &mut pty,
        10,
        60,
        b"\x1b[B",
        &prev,
        Duration::from_secs(2),
        &|| Ok(()),
    );
    let fences = watched.asked();
    drop(watched);
    let status = reaper.join().map_err(|_| "the reaper panicked")??;
    assert!(fences.is_empty(), "a fence was asked: {fences:?}");
    assert!(
        status.success(),
        "the program read the key and ended: {status}"
    );
    match step {
        Err(e)
            if e.downcast_ref::<pty::ScrollStepError>().is_none()
                && e.to_string().contains("ended after it read the key") =>
        {
            Ok(())
        }
        other => Err(format!(
            "ended after the read: {:?}",
            other.map_err(|e| format!("{e:?}"))
        )
        .into()),
    }
}

/// PK6A1-R-100. Keep the child unreaped throughout the step. Even a zombie
/// still has its original start time. Only reap after observing Z ourselves.
#[test]
fn pk6a1_r_100_a_program_reaped_late_ended_after_it_read_the_key() -> R {
    let world = World::new()?;
    let mut pty = pty::Pty::new(10, 60)?;
    let script = scroll_script(&["read_key()"]);
    let mut child =
        world.spawn_pty(&pty, OsStr::new("/usr/bin/python3"), &["-c", &script], true)?;
    let prev = pty::screen_until(&pty, 10, 60, WAIT, |s| s.contains("ready"))?;
    let pid = child.0.id();
    let fences = pty::watch_fences();
    let timeout = Duration::from_secs(5);
    let step = pty::scroll_step_checked(&mut pty, 10, 60, DOWN, &prev, timeout, &|| Ok(()));
    let end = Instant::now() + timeout;
    while pty::proc_state(pid)? != Some('Z') {
        assert!(Instant::now() < end, "child {pid} never reached Z");
        std::thread::yield_now();
    }
    assert!(child.0.wait()?.success());
    assert!(fences.asked().is_empty());
    let error = step.expect_err("the child exited without drawing another frame");
    assert!(
        error.downcast_ref::<pty::ScrollStepError>().is_none()
            && error.to_string().contains("ended after it read the key"),
        "{error:?}"
    );
    Ok(())
}

/// DC-LOW21-MUT, F1 step 2's foreground re-check: once the key is read, the terminal's foreground program must still
/// be the one that read it (pid and start time). A program that reads the key, lets the terminal go (TIOCNOTTY, its
/// SIGHUP ignored) and waits for input again while another session leader this test started takes the terminal
/// (TIOCSCTTY) is no answer, and no fence is asked (LOW21-R-500). The two are started in the same clock tick (tried
/// again until they are), so their start times are equal and only the pid tells them apart.
#[test]
fn low21_mut_another_program_in_the_foreground_after_the_read_is_an_error() -> R {
    use std::process::{Command, Stdio};
    let world = World::new()?;
    let let_go = world.root().join("let-go");
    let taken = world.root().join("taken");
    let first = format!(
        r"{SCROLL_PRELUDE}import fcntl, sys, termios
signal.signal(signal.SIGHUP, signal.SIG_IGN)
on_winch(draw)
read_key()
state = b'ready\r\nnext'
fcntl.ioctl(0, termios.TIOCNOTTY)
open(sys.argv[1], 'w').close()
end = time.monotonic() + 10
while not os.path.exists(sys.argv[2]) and time.monotonic() < end:
    time.sleep(0.01)
idle()
"
    );
    let second = r"import fcntl, os, sys, termios, time
os.setsid()
end = time.monotonic() + 20
while not os.path.exists(sys.argv[1]) and time.monotonic() < end:
    time.sleep(0.01)
fcntl.ioctl(0, termios.TIOCSCTTY, 0)
open(sys.argv[2], 'w').close()
time.sleep(30)
";
    for _ in 0..40 {
        let mut pty = pty::Pty::new(10, 60)?;
        let mut other = pty::Hoh(
            Command::new("/usr/bin/python3")
                .args(["-c", second])
                .arg(&let_go)
                .arg(&taken)
                .current_dir(world.project())
                .stdin(pty.stdio()?)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        );
        let args = [
            "-c",
            first.as_str(),
            let_go.to_str().ok_or("a UTF-8 world")?,
            taken.to_str().ok_or("a UTF-8 world")?,
        ];
        let mut program = world.spawn_pty(&pty, OsStr::new("/usr/bin/python3"), &args, true)?;
        let starts = (
            hoh_agents::identity::start_id(program.0.id())?,
            hoh_agents::identity::start_id(other.0.id())?,
        );
        if starts.0.is_none() || starts.0 != starts.1 {
            continue;
        }
        let prev = pty::screen_until(&pty, 10, 60, Duration::from_secs(10), |s| {
            s.contains("ready")
        })?;
        let watched = pty::watch_fences();
        let step = pty::scroll_step_checked(
            &mut pty,
            10,
            60,
            b"\x1b[B",
            &prev,
            Duration::from_secs(5),
            &|| Ok(()),
        );
        let fences = watched.asked();
        drop(watched);
        let took_over = taken.exists();
        program.0.kill()?;
        program.0.wait()?;
        other.0.kill()?;
        other.0.wait()?;
        assert!(took_over, "the second program took the terminal");
        assert!(fences.is_empty(), "a fence was asked: {fences:?}");
        return match step {
            Err(e) if e.to_string().contains("changed after it read the key") => Ok(()),
            other => Err(format!(
                "another program in the foreground: {:?}",
                other.map_err(|e| e.to_string())
            )
            .into()),
        };
    }
    Err("no two programs started in the same clock tick in 40 tries".into())
}

/// DC-LOW21-MUT, `pty::foreground_child`: a program in the terminal's foreground that this test did not start itself
/// (`setsid --fork` started it; its parent is gone) is never stopped, typed to or signalled: the step fails at once,
/// the program never reads the key and no fence is asked (LOW21-R-500).
#[test]
fn low21_mut_a_foreground_program_this_test_did_not_start_is_never_signalled() -> R {
    use std::process::{Command, Stdio};
    let world = World::new()?;
    let mut pty = pty::Pty::new(10, 60)?;
    let script = scroll_script(&[
        "on_winch(draw)",
        "read_key()",
        r"state = b'ready\r\nnext'",
        "os.write(1, b'KEYREAD')",
        "wait_for(20)",
    ]);
    let mut setsid = Command::new("/usr/bin/setsid")
        .args(["--fork", "--ctty", "/usr/bin/python3", "-c", &script])
        .current_dir(world.project())
        .stdin(pty.stdio()?)
        .stdout(pty.stdio()?)
        .stderr(Stdio::null())
        .spawn()?;
    let forked = setsid.wait()?;
    let prev = pty::screen_until(&pty, 10, 60, Duration::from_secs(10), |s| {
        s.contains("ready")
    });
    let program = pty.foreground()?;
    let start = hoh_agents::identity::start_id(program)?;
    let watched = pty::watch_fences();
    let step = prev.as_ref().map_err(|e| e.to_string()).map(|prev| {
        pty::scroll_step_checked(
            &mut pty,
            10,
            60,
            b"\x1b[B",
            prev,
            Duration::from_secs(2),
            &|| Ok(()),
        )
        .map_err(|e| e.to_string())
    });
    let fences = watched.asked();
    drop(watched);
    std::thread::sleep(Duration::from_millis(300));
    let read = String::from_utf8_lossy(&pty.output()).contains("KEYREAD");
    if let Some(start) = &start {
        hoh_agents::identity::signal_if_same(program, start, rustix::process::Signal::KILL)?;
    }
    assert!(forked.success(), "setsid --fork: {forked}");
    assert!(!read, "the program this test did not start read the key");
    assert!(fences.is_empty(), "a fence was asked: {fences:?}");
    match step? {
        Err(e) if e.contains("is not a session leader this test started") => Ok(()),
        other => Err(format!("a foreground program this test did not start: {other:?}").into()),
    }
}

/// DC-LOW21-MUT, `pty::in_input_wait`: a program waiting for input in `poll` or in `ppoll` is seen waiting; one that is
/// sleeping is not, and that is an error once the timeout is out. A program this test cannot read the system call of
/// (not its descendant: yama) can prove only a pane poll by wchan, never a direct input wait.
#[test]
fn low21_mut_in_input_wait_sees_poll_and_ppoll_and_never_a_sleep() -> R {
    use std::process::{Command, Stdio};
    let waits = [
        (
            "poll",
            "import select\np = select.poll()\np.register(0, select.POLLIN)\np.poll(20000)\n",
            true,
        ),
        (
            "ppoll",
            "import ctypes\nclass P(ctypes.Structure):\n    _fields_ = [('fd', ctypes.c_int), ('events', ctypes.c_short), ('revents', ctypes.c_short)]\np = P(0, 1, 0)\nctypes.CDLL(None).ppoll(ctypes.byref(p), 1, None, None)\n",
            true,
        ),
        ("sleep", "import time\ntime.sleep(20)\n", false),
    ];
    let mut children = OwnChildren(Vec::new());
    let mut wrong = Vec::new();
    for (name, script, waiting) in waits {
        children.0.push(
            Command::new("/usr/bin/python3")
                .args(["-c", script])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()?,
        );
        let pid = children
            .0
            .last()
            .map(std::process::Child::id)
            .ok_or("spawned")?;
        let started = Instant::now();
        let seen = pty::in_input_wait(pid, Duration::from_secs(3));
        let took = started.elapsed();
        if seen.is_ok() != waiting || (!waiting && took < Duration::from_secs(3)) {
            wrong.push(format!("{name}: {seen:?} after {took:?}"));
        }
    }
    // Not this test's descendant: `setsid --fork` starts it and ends; it says its pid on its stdout.
    let out = Command::new("/usr/bin/setsid")
        .args([
            "--fork",
            "/usr/bin/python3",
            "-c",
            "import os, select\nr, w = os.pipe()\nprint(os.getpid(), flush=True)\nos.close(1)\np = select.poll()\np.register(r, select.POLLIN)\np.poll(20000)\n",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()?;
    let orphan: u32 = String::from_utf8(out.stdout)?.trim().parse()?;
    let start = hoh_agents::identity::start_id(orphan)?;
    let unreadable = std::fs::read_to_string(format!("/proc/{orphan}/syscall")).is_err();
    let seen = pty::in_pane_wait(orphan, Duration::from_secs(3));
    let direct = pty::in_input_wait(orphan, Duration::from_secs(1));
    if let Some(start) = &start {
        hoh_agents::identity::signal_if_same(orphan, start, rustix::process::Signal::KILL)?;
    }
    if direct.is_ok() {
        wrong.push("wchan alone satisfied the direct input wait".to_owned());
    }
    if !unreadable {
        wrong.push("the orphan's system call can be read: no wchan case".to_owned());
    }
    if let Err(e) = seen {
        wrong.push(format!("an orphan in poll: {e}"));
    }
    drop(children);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// LOW21-R-303 (F1 step 4). The fence's signal that cannot be sent is an error that names SIGWINCH and the pid and
/// keeps the failed call as its cause; one not delivered (the process gone) names SIGWINCH and the pid too; one sent is
/// no error. The call is stubbed: SIGWINCH to `4242` started at `100` is what it is asked.
#[test]
fn low21_r_303_a_fence_signal_that_fails_names_sigwinch_and_the_pid_and_keeps_its_cause() -> R {
    let asked = std::cell::RefCell::new(Vec::new());
    let failed = pty::send_fence(4242, "100", |pid, start, signal| {
        asked.borrow_mut().push((pid, start.to_owned(), signal));
        Err(std::io::Error::from_raw_os_error(1))
    })
    .err()
    .ok_or("a failed call is an error")?;
    assert_eq!(
        *asked.borrow(),
        [(4242, "100".to_owned(), rustix::process::Signal::WINCH)]
    );
    let text = failed.to_string();
    assert!(
        text.contains("SIGWINCH") && text.contains("4242"),
        "the error names SIGWINCH and the pid: {text}"
    );
    let cause = failed
        .source()
        .and_then(|cause| cause.downcast_ref::<std::io::Error>())
        .ok_or_else(|| format!("the failed call is kept as the cause: {failed:?}"))?;
    assert_eq!(cause.raw_os_error(), Some(1));
    let gone = pty::send_fence(4242, "100", |_, _, _| Ok(false))
        .err()
        .ok_or("a signal not delivered is an error")?
        .to_string();
    assert!(
        gone.contains("SIGWINCH") && gone.contains("4242"),
        "not delivered: {gone}"
    );
    pty::send_fence(4242, "100", |_, _, _| Ok(true))
}

/// Python lines for a scroll program that notes in the file `log` of its working directory (the project) each signal
/// it handles: `winch` on SIGWINCH (then it draws, `draw`), `io` on SIGIO ([`noted_after_sigio`]).
fn noting(log: &str) -> Vec<String> {
    vec![
        "def note(what):".to_owned(),
        format!("    with open('{log}', 'a') as f: f.write(what + '\\n')"),
        "signal.signal(signal.SIGIO, lambda *_: note('io'))".to_owned(),
        "on_winch(lambda: (note('winch'), draw()))".to_owned(),
    ]
}

/// [`scroll_script`] of [`noting`]`(log)` followed by `then`.
fn noting_script(log: &str, then: &[&str]) -> String {
    let mut lines = noting(log);
    lines.extend(then.iter().map(|line| (*line).to_owned()));
    scroll_script(&lines.iter().map(String::as_str).collect::<Vec<_>>())
}

/// What the [`noting`] program `pid` (started at `start`, a child of this test) noted in `log` up to the SIGIO this sends
/// it once a step is over. Corroboration only (LOW21-R-508): a SIGWINCH sent before that SIGIO is not always noted
/// before it (a handler runs between the bytecodes of another: `io` was seen noted before `winch`), so a test counts the
/// fences at their call (`pty::watch_fences`, `pty::fail_fences`) and reads this log beside that count.
fn noted_after_sigio(world: &World, log: &str, pid: u32, start: &str) -> R<String> {
    if !hoh_agents::identity::signal_if_same(pid, start, rustix::process::Signal::IO)? {
        return Err("the program ended before its SIGIO".into());
    }
    let path = world.project().join(log);
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let noted = std::fs::read_to_string(&path).unwrap_or_default();
        if noted.lines().any(|line| line == "io") {
            return Ok(noted);
        }
        if Instant::now() > end {
            return Err(format!("no SIGIO noted within 10 s: {noted:?}").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// LOW21-R-400 (DC-LOW21-OUTCOMES C2, C3). A frame ends only at the exact `SHOW_CURSOR` (`ESC [ ? 2 5 h`): on SIGWINCH the
/// program writes a sequence one byte off it, then its real frame `ready / next`, and the answer is that real frame,
/// never one ending at the near miss: the cursor hidden (`ESC [ ? 2 5 l`, the last byte other; a frame ending there
/// would be the unchanged `ready`) and `[?25h` written after a visible `early` (the first byte, ESC, other: `y`; a frame
/// ending there would be `readyearly[?25h`).
#[test]
fn low21_r_400_a_marker_one_byte_off_before_the_real_frame_never_ends_it() -> R {
    let world = World::new()?;
    for (case, near) in [
        ("last byte", r"b'\x1b[?25l'"),
        ("first byte", "b'early[?25h'"),
    ] {
        let on_winch = format!("on_winch(lambda: os.write(1, {near} + frame(state)))");
        let run = scroll_case(
            &world,
            &[
                &on_winch,
                "read_key()",
                r"state = b'ready\r\nnext'",
                "idle()",
            ],
            Duration::from_secs(5),
        )?;
        assert!(!run.queued, "{case}: the key was read");
        let near = match case {
            "last byte" => &b"\x1b[?25l"[..],
            _ => &b"early[?25h"[..],
        };
        assert!(
            pty::find(&run.output, near, 0).is_some(),
            "{case}: the near miss was written"
        );
        scroll_answer(case, run.step, b"ready\r\nnext", true)?;
    }
    Ok(())
}

/// LOW21-R-401 (C2). The drain's failure is the step's answer, unchanged: the terminal's reader paused for 3 s after
/// `holdold` (a frame the program writes once it read the key, its `SHOW_CURSOR` held back), the drain of a step with a
/// 1 s timeout gives up and the step returns that `NotDrained` carrying its 1 s, once the 1 s is out and before the
/// pause is; no fence follows (LOW21-R-508: none asked at its call, `pty::watch_fences`; and the program notes no
/// SIGWINCH before the SIGIO sent after the step) and no frame is an answer.
#[test]
fn low21_r_401_a_drain_past_its_deadline_is_the_answer_unchanged_and_no_fence_follows() -> R {
    let world = World::new()?;
    let timeout = Duration::from_secs(1);
    let script = noting_script(
        "signals",
        &[
            "read_key()",
            r"state = b'ready\r\nnext'",
            "os.write(1, frame(b'holdold'))",
            "idle()",
        ],
    );
    let mut pty = pty::Pty::new(10, 60)?;
    let mut child =
        world.spawn_pty(&pty, OsStr::new("/usr/bin/python3"), &["-c", &script], true)?;
    let pid = child.0.id();
    let start = hoh_agents::identity::start_id(pid)?.ok_or("the program is running")?;
    let prev = pty::screen_until(&pty, 10, 60, Duration::from_secs(10), |s| {
        s.contains("ready")
    })?;
    let pause = pty.pause_after_every(b"holdold", Duration::from_secs(3));
    let watched = pty::watch_fences();
    let started = Instant::now();
    let step = pty::scroll_step_checked(&mut pty, 10, 60, DOWN, &prev, timeout, &|| Ok(()));
    let took = started.elapsed();
    let fences = watched.asked();
    drop(watched);
    let pauses = pause.hits();
    let noted = noted_after_sigio(&world, "signals", pid, &start);
    drop(pause);
    child.0.kill()?;
    child.0.wait()?;
    let noted = noted?;
    assert!(
        fences.is_empty(),
        "a fence was asked after the drain's failure: {fences:?}"
    );
    assert_eq!(pauses, 1, "the reader paused once, after holdold");
    match &step {
        Err(e) => match e.downcast_ref::<pty::NotDrained>() {
            Some(not) => assert_eq!(*not, pty::NotDrained { timeout }),
            None => return Err(format!("the drain's failure: not NotDrained: {e}").into()),
        },
        Ok((screen, changed)) => {
            return Err(format!("the drain's failure: Ok(changed={changed}):\n{screen}").into());
        }
    }
    assert!(
        took >= timeout && took < Duration::from_secs(3),
        "the step took {took:?}"
    );
    assert!(
        !noted.lines().any(|line| line == "winch"),
        "a fence followed the drain's failure: {noted:?}"
    );
    Ok(())
}

/// LOW21-R-402 (C2). A fence whose call fails is the step's answer, a `SignalFailed` through `scroll_step_checked`: the
/// call failing with EMFILE, and again with ESRCH (injected at the call boundary, `pty::fail_fences`), the step returns
/// `SignalFailed` naming SIGWINCH and the program's pid with the injected errno as its cause (`source`); the call was
/// asked once, for that pid, its start time and SIGWINCH; no frame was looked for (the step's check ran once, before
/// the key) and no signal reached the program. A call answering "not delivered" is the error naming SIGWINCH and the pid
/// as gone.
#[test]
fn low21_r_402_a_fence_that_fails_is_the_steps_signal_failed_with_its_errno() -> R {
    use pty::FenceFault;
    let world = World::new()?;
    for (case, fault) in [
        ("EMFILE", FenceFault::Errno(24)),
        ("ESRCH", FenceFault::Errno(3)),
        ("not delivered", FenceFault::NotDelivered),
    ] {
        let log = format!("signals-{}", case.replace(' ', "-"));
        let script = noting_script(&log, &["read_key()", r"state = b'ready\r\nnext'", "idle()"]);
        let mut pty = pty::Pty::new(10, 60)?;
        let mut child =
            world.spawn_pty(&pty, OsStr::new("/usr/bin/python3"), &["-c", &script], true)?;
        let pid = child.0.id();
        let start = hoh_agents::identity::start_id(pid)?.ok_or("the program is running")?;
        let prev = pty::screen_until(&pty, 10, 60, Duration::from_secs(10), |s| {
            s.contains("ready")
        })?;
        let looks = std::cell::Cell::new(0u32);
        let armed = pty::fail_fences(fault);
        let step = pty::scroll_step_checked(
            &mut pty,
            10,
            60,
            DOWN,
            &prev,
            Duration::from_secs(2),
            &|| {
                looks.set(looks.get() + 1);
                Ok(())
            },
        );
        let asked = armed.asked();
        drop(armed);
        let noted = noted_after_sigio(&world, &log, pid, &start);
        child.0.kill()?;
        child.0.wait()?;
        let noted = noted?;
        assert_eq!(
            asked,
            [(pid, start.clone(), rustix::process::Signal::WINCH)],
            "{case}: what the fence's call was asked"
        );
        assert_eq!(looks.get(), 1, "{case}: the check ran before the key only");
        assert!(
            !noted.lines().any(|line| line == "winch"),
            "{case}: a signal reached the program: {noted:?}"
        );
        let e = match step {
            Err(e) => e,
            Ok((screen, changed)) => {
                return Err(format!("{case}: Ok(changed={changed}):\n{screen}").into());
            }
        };
        match fault {
            FenceFault::Errno(errno) => {
                let failed = e
                    .downcast_ref::<pty::SignalFailed>()
                    .ok_or_else(|| format!("{case}: not SignalFailed: {e:?}"))?;
                assert_eq!(
                    (failed.signal, failed.pid),
                    ("SIGWINCH", pid),
                    "{case}: the signal and the pid"
                );
                let cause = e
                    .source()
                    .and_then(|cause| cause.downcast_ref::<std::io::Error>())
                    .and_then(std::io::Error::raw_os_error);
                assert_eq!(cause, Some(errno), "{case}: the failed call's errno");
            }
            FenceFault::NotDelivered => assert_eq!(
                e.to_string(),
                format!(
                    "SIGWINCH was not delivered: the terminal's foreground program {pid} is gone"
                ),
                "{case}"
            ),
        }
    }
    Ok(())
}

/// Set, to the name of the `#[ignore]` test to run, in a child process [`in_own_process`] starts: a test that changes
/// state of the whole process (its descriptor table, its working directory) runs in a process of its own.
const LOW21_CHILD: &str = "HOH_LOW21_CHILD_TEST";

/// Run this binary's `#[ignore]` test `name` in a child process of its own; an error unless it ran (it says
/// `<name>: ran`) and passed.
fn in_own_process(name: &str) -> R {
    own_process_output(name).map(drop)
}

/// [`in_own_process`]: what the child said (its stdout, then its stderr) once it ran and passed.
fn own_process_output(name: &str) -> R<String> {
    let out = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            name,
            "--ignored",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(LOW21_CHILD, name)
        .stdin(std::process::Stdio::null())
        .output()?;
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if out.status.success()
        && said.contains("test result: ok. 1 passed")
        && said.contains(&format!("{name}: ran"))
    {
        Ok(said)
    } else {
        Err(format!("{name} in a process of its own ({}):\n{said}", out.status).into())
    }
}

/// Whether this process is the one [`in_own_process`] started for `name`.
fn own_process_of(name: &str) -> bool {
    std::env::var_os(LOW21_CHILD).is_some_and(|value| value == name)
}

/// The system call numbers of a thread asleep in `std::thread::sleep` (nanosleep, clock_nanosleep).
#[cfg(target_arch = "x86_64")]
const SLEEPS: &[&str] = &["35", "230"];
#[cfg(target_arch = "aarch64")]
const SLEEPS: &[&str] = &["101", "115"];

/// LOW21-R-403 (C4, inventory SC-18). The fence goes by pid and start time (`signal_if_same`, whose call holds a pidfd and
/// reads the stat file: two descriptors), never by pid alone (which needs none): run in a process of its own
/// ([`child_low21_r_403_a_fence_short_of_descriptors`]), with one descriptor left the fence fails with EMFILE and the
/// step returns that `SignalFailed`.
#[test]
fn low21_r_403_a_fence_short_of_descriptors_fails_by_its_call_never_by_pid_alone() -> R {
    in_own_process("child_low21_r_403_a_fence_short_of_descriptors")
}

/// [`low21_r_403_a_fence_short_of_descriptors_fails_by_its_call_never_by_pid_alone`] in its own process. The program
/// waits for a file `go` before it reads the key. Once the key is typed (3 bytes queued) and the program resumed (not
/// stopped), this thread is asleep in its wait for the key to be read (its only sleep from the resume to the read), so
/// it holds no descriptor of its own: another thread then lowers the soft descriptor limit to just above the highest
/// open one, opens `/dev/null` until EMFILE, closes one and makes `go` (with that one, closed again). Every step before
/// the fence opens one file at a time; the fence's call needs a second, so it fails with EMFILE: the step's answer is
/// `SignalFailed` (SIGWINCH, the pid, errno 24), its check run only before the key, the fence's call made once (counted
/// at the call, `pty::watch_fences`; LOW21-R-508) and no SIGWINCH noted by the program.
#[test]
#[ignore = "run in a process of its own by low21_r_403_a_fence_short_of_descriptors_fails_by_its_call_never_by_pid_alone"]
fn child_low21_r_403_a_fence_short_of_descriptors() -> R {
    use rustix::fs::{Mode, OFlags};
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    const NAME: &str = "child_low21_r_403_a_fence_short_of_descriptors";
    if !own_process_of(NAME) {
        return Ok(());
    }
    eprintln!("{NAME}: ran");
    let world = World::new()?;
    let mut pty = pty::Pty::new(10, 60)?;
    let script = noting_script(
        "signals",
        &[
            "while not os.path.exists('go'):",
            "    time.sleep(0.005)",
            "read_key()",
            r"state = b'ready\r\nnext'",
            "idle()",
        ],
    );
    let mut child =
        world.spawn_pty(&pty, OsStr::new("/usr/bin/python3"), &["-c", &script], true)?;
    let program = child.0.id();
    let start = hoh_agents::identity::start_id(program)?.ok_or("the program is running")?;
    let prev = pty::screen_until(&pty, 10, 60, Duration::from_secs(10), |s| {
        s.contains("ready")
    })?;
    let slave = pty.raw_slave()?;
    let stepper = rustix::thread::gettid().as_raw_nonzero().get();
    let go = world.project().join("go");
    let limit = getrlimit(Resource::Nofile);
    let soft = limit;
    let filler = std::thread::spawn(move || {
        (move || -> R<(Vec<rustix::fd::OwnedFd>, bool, std::fs::File)> {
            let end = Instant::now() + Duration::from_secs(10);
            let until = |what: &str, done: &mut dyn FnMut() -> R<bool>| -> R {
                while !done()? {
                    if Instant::now() > end {
                        return Err(format!("{what}: not within 10 s").into());
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok(())
            };
            until("the key typed and the program resumed", &mut || {
                Ok(rustix::io::ioctl_fionread(&slave)? == 3
                    && pty::proc_state(program)? != Some('T'))
            })?;
            until("the step's thread asleep", &mut || {
                let call = std::fs::read_to_string(format!("/proc/self/task/{stepper}/syscall"))?;
                Ok(SLEEPS.contains(&call.split(' ').next().unwrap_or("")))
            })?;
            let highest = std::fs::read_dir("/proc/self/fd")?
                .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u64>().ok())
                .max()
                .ok_or("no open descriptor")?;
            setrlimit(
                Resource::Nofile,
                Rlimit {
                    current: Some(highest + 16),
                    maximum: soft.maximum,
                },
            )?;
            let mut held = Vec::new();
            let full = loop {
                match rustix::fs::open("/dev/null", OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty())
                {
                    Ok(fd) => held.push(fd),
                    Err(rustix::io::Errno::MFILE) => break true,
                    Err(e) => return Err(e.into()),
                }
                if held.len() > 4096 {
                    break false;
                }
            };
            held.pop();
            std::fs::write(&go, b"")?;
            // The slave's descriptor goes back with the others: closed here, it would leave the fence a second one.
            Ok((held, full, slave))
        })()
        .map_err(|e| e.to_string())
    });
    let looks = std::cell::Cell::new(0u32);
    let watched = pty::watch_fences();
    let step = pty::scroll_step_checked(
        &mut pty,
        10,
        60,
        DOWN,
        &prev,
        Duration::from_secs(5),
        &|| {
            looks.set(looks.get() + 1);
            Ok(())
        },
    );
    let fences = watched.asked();
    drop(watched);
    let filled = filler
        .join()
        .map_err(|_| "the filler panicked")?
        .map(|(held, full, slave)| {
            drop((held, slave));
            full
        });
    setrlimit(Resource::Nofile, limit)?;
    let noted = noted_after_sigio(&world, "signals", program, &start);
    child.0.kill()?;
    child.0.wait()?;
    assert!(filled?, "the descriptor table was filled up to its limit");
    let noted = noted?;
    let e = match step {
        Err(e) => e,
        Ok((screen, changed)) => {
            return Err(format!("one descriptor left: Ok(changed={changed}):\n{screen}").into());
        }
    };
    let failed = e
        .downcast_ref::<pty::SignalFailed>()
        .ok_or_else(|| format!("one descriptor left: not SignalFailed: {e:?}"))?;
    assert_eq!((failed.signal, failed.pid), ("SIGWINCH", program));
    let cause = e
        .source()
        .and_then(|cause| cause.downcast_ref::<std::io::Error>())
        .and_then(std::io::Error::raw_os_error);
    assert_eq!(cause, Some(24), "the fence's call failed with EMFILE");
    assert_eq!(
        fences,
        [(program, start.clone(), rustix::process::Signal::WINCH)],
        "the fence's call was made once"
    );
    assert_eq!(looks.get(), 1, "the check ran before the key only");
    assert!(
        !noted.lines().any(|line| line == "winch"),
        "a signal reached the program: {noted:?}"
    );
    Ok(())
}

/// LOW21-R-404 (C4, inventory FC-02). The terminal's foreground program must lead its session, not only be this test's
/// child: a session leader this test started clones a sibling with CLONE_PARENT (whose parent is then this test too), the
/// sibling makes a process group of its own in that session and the leader gives it the terminal. A step fails at once
/// naming it as not a session leader this test started; nothing is typed and no fence is asked (LOW21-R-500).
#[test]
fn low21_r_404_a_foreground_group_that_does_not_lead_its_session_is_never_typed_to() -> R {
    let world = World::new()?;
    let mut pty = pty::Pty::new(10, 60)?;
    let script = r"import ctypes, os, signal, time
clone = {'x86_64': 56, 'aarch64': 220}[os.uname().machine]
r, w = os.pipe()
pid = ctypes.CDLL(None).syscall(clone, 0x8000 | signal.SIGCHLD, 0, 0, 0, 0)
assert pid >= 0
if pid == 0:
    os.close(r)
    os.setpgid(0, 0)
    os.write(w, b'G')
    time.sleep(30)
    os._exit(0)
os.close(w)
assert os.read(r, 1) == b'G'
os.tcsetpgrp(0, pid)
os.write(1, b'fg %d\n' % pid)
time.sleep(30)
";
    let mut leader =
        world.spawn_pty(&pty, OsStr::new("/usr/bin/python3"), &["-c", script], true)?;
    let shown = pty::screen_until(&pty, 10, 60, Duration::from_secs(10), |s| {
        s.starts_with("fg ")
    });
    let sibling: Option<u32> = shown
        .as_ref()
        .ok()
        .and_then(|s| s.trim().strip_prefix("fg ")?.parse().ok());
    let sibling_start = sibling
        .map(hoh_agents::identity::start_id)
        .transpose()?
        .flatten();
    /// What the step gave, how long it took, and which program had the terminal.
    struct Seen {
        step: R<(String, bool)>,
        took: Duration,
        sibling: u32,
        foreground: u32,
    }
    let watched = pty::watch_fences();
    let outcome = (|| -> R<Seen> {
        let sibling = sibling.ok_or("the sibling's pid was shown")?;
        let prev = shown.as_ref().map_err(|e| e.to_string())?.clone();
        let foreground = pty.foreground()?;
        let started = Instant::now();
        let step = pty::scroll_step_checked(
            &mut pty,
            10,
            60,
            DOWN,
            &prev,
            Duration::from_secs(2),
            &|| Ok(()),
        );
        Ok(Seen {
            step,
            took: started.elapsed(),
            sibling,
            foreground,
        })
    })();
    let fences = watched.asked();
    drop(watched);
    let queued = pty.wait_for_queued(0, Duration::from_millis(200));
    let mut premise = Vec::new();
    if let (Some(pid), Some(start)) = (sibling, &sibling_start) {
        // (ppid, session) of the sibling, then it is killed by pid and start time and reaped (it is this test's child).
        let stat = std::fs::read(format!("/proc/{pid}/stat"))?;
        let fields: Vec<String> = hoh_agents::identity::after_command_name(&stat)
            .unwrap_or("")
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        premise.push((fields.get(1).cloned(), fields.get(3).cloned()));
        hoh_agents::identity::signal_if_same(pid, start, rustix::process::Signal::KILL)?;
        let raw = rustix::process::Pid::from_raw(i32::try_from(pid)?).ok_or("a pid")?;
        rustix::process::waitpid(Some(raw), rustix::process::WaitOptions::empty())?;
    }
    leader.0.kill()?;
    leader.0.wait()?;
    let Seen {
        step,
        took,
        sibling,
        foreground,
    } = outcome?;
    let leader_pid = leader.0.id().to_string();
    assert_eq!(
        premise,
        [(Some(std::process::id().to_string()), Some(leader_pid))],
        "the sibling is this test's child in the leader's session"
    );
    assert_eq!(foreground, sibling, "the sibling has the terminal");
    queued.map_err(|e| format!("something was typed: {e}"))?;
    assert!(fences.is_empty(), "a fence was asked: {fences:?}");
    assert!(took < Duration::from_secs(1), "the step took {took:?}");
    match step {
        Err(e)
            if e.downcast_ref::<pty::ScrollStepError>().is_none()
                && e.to_string().contains(&format!(
                    "the terminal's foreground program {sibling} is not a session leader this test started"
                )) =>
        {
            Ok(())
        }
        other => Err(format!(
            "a foreground group that does not lead its session: {:?}",
            other.map_err(|e| e.to_string())
        )
        .into()),
    }
}

/// LOW21-R-405 (C4, inventory SC-28). While it waits for a frame the step looks (its check, then the output) at most
/// every 20 ms: a program that reads the key and never draws keeps a 300 ms step looking until `NoFrame`, each look at
/// least 20 ms after the one before it, never in a busy loop.
#[test]
fn low21_r_405_a_step_waiting_for_a_frame_looks_at_most_every_20_ms() -> R {
    use std::cell::RefCell;
    use std::rc::Rc;
    let world = World::new()?;
    let looks: Rc<RefCell<Vec<Instant>>> = Rc::new(RefCell::new(Vec::new()));
    let seen = looks.clone();
    let check = move |_: &pty::Pty| -> Box<dyn Fn() -> R> {
        let seen = seen.clone();
        Box::new(move || {
            seen.borrow_mut().push(Instant::now());
            Ok(())
        })
    };
    let case = scroll_case_with(
        &world,
        &scroll_script(&["read_key()", "idle()"]),
        Duration::from_millis(300),
        None,
        &check,
    )?;
    match scroll_error("never draws", case.step)? {
        pty::ScrollStepError::NoFrame { .. } => {}
        other => return Err(format!("never draws: {other:?}").into()),
    }
    let looks = looks.borrow();
    let waits: Vec<Duration> = looks
        .get(1..)
        .unwrap_or_default()
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .collect();
    assert!(
        waits.len() >= 3,
        "the step looked for its frame {} times",
        waits.len() + 1
    );
    assert!(
        waits.iter().all(|wait| *wait >= Duration::from_millis(20)),
        "looks closer than 20 ms: {waits:?}"
    );
    Ok(())
}

/// The number `/proc/<pid>/syscall` gives a thread in poll(2).
#[cfg(target_arch = "x86_64")]
const POLL_CALL: &str = "7";
#[cfg(target_arch = "aarch64")]
const POLL_CALL: &str = "73";

/// One injected pollfd for the sampling tests: stdin with POLLIN.
fn stdin_pollfd(address: u64, fds: &mut [u8]) -> std::io::Result<()> {
    assert_eq!(address, 0x10);
    assert_eq!(fds.len(), 8);
    fds[4..6].copy_from_slice(&1_i16.to_ne_bytes());
    Ok(())
}

/// P6A-R1. Fail each of the three reads in a sample. A stale pollfd
/// address can fail even for a live program about to re-enter poll.
#[test]
fn pk6a1_r_100_input_wait_retries_live_reads_and_names_ended_processes() {
    use std::cell::Cell;
    use std::io::Error;
    let mut wrong = Vec::new();
    for site in ["syscall", "pollfd", "recheck"] {
        for state in ["transient", "persistent", "gone", "released", "Z", "X"] {
            let faults = Cell::new(0);
            let fail = || {
                if state == "transient" && faults.get() != 0 {
                    return Ok(());
                }
                faults.set(faults.get() + 1);
                Err(Error::other(format!("{site} failure {}", faults.get())))
            };
            let mut second = false;
            let mut states = 0;
            let timeout = Duration::from_millis(100);
            let started = Instant::now();
            let answer = pty::input_wait_by(
                4242,
                timeout,
                false,
                |address, fds| {
                    if site == "pollfd" {
                        fail()?;
                    }
                    stdin_pollfd(address, fds)
                },
                &mut |path| {
                    if path == "/proc/4242/stat" {
                        states += 1;
                        return match state {
                            "gone" => Err(std::io::ErrorKind::NotFound.into()),
                            "released" => Err(rustix::io::Errno::SRCH.into()),
                            "Z" | "X" => Ok(format!("4242 (a ) b) {state} 1 2 3")),
                            _ => Ok("4242 (live) S 1 2 3".into()),
                        };
                    }
                    assert_eq!(path, "/proc/4242/syscall");
                    if site == "syscall" || (site == "recheck" && second) {
                        second = false;
                        fail()?;
                    } else {
                        second = true;
                    }
                    Ok(format!("{POLL_CALL} 0x10 0x1\n"))
                },
            );
            let elapsed = started.elapsed();
            let count = faults.get();
            let good = match state {
                "transient" => answer.is_ok() && count == 1 && elapsed >= Duration::from_millis(2),
                "persistent" => {
                    count > 1
                        && elapsed >= timeout
                        && answer.as_ref().is_err_and(|e| {
                            e.to_string().contains(&format!("{site} failure {count}"))
                        })
                }
                _ => {
                    count == 1
                        && elapsed < timeout
                        && answer
                            .as_ref()
                            .is_err_and(|e| e.to_string().contains("ended"))
                }
            };
            if !good || states != count {
                wrong.push(format!("{site}/{state}: {answer:?} after {elapsed:?}, {count} failures, {states} state reads"));
            }
        }
    }

    // P6A-R1-c. Require POLLIN and the same call across the pollfd read.
    for out_only in [true, false] {
        let mut reads = 0u32;
        let answer = pty::input_wait_by(
            4242,
            Duration::from_millis(30),
            false,
            |address, fds| {
                stdin_pollfd(address, fds)?;
                if out_only {
                    fds[4..6].copy_from_slice(&rustix::event::PollFlags::OUT.bits().to_ne_bytes());
                }
                Ok(())
            },
            &mut |path| {
                assert_eq!(path, "/proc/4242/syscall");
                reads += 1;
                Ok(if !out_only && reads.is_multiple_of(2) {
                    "35 0x0 0x0\n".into()
                } else {
                    format!("{POLL_CALL} 0x10 0x1\n")
                })
            },
        );
        assert!(
            answer.is_err() && reads >= 2,
            "POLLOUT only={out_only}: {answer:?}"
        );
    }
    // A failed start-time read on either side of the claim is not absence.
    for failing in [1, 2] {
        let mut reads = 0;
        let claim = world::bound_claim(
            4242,
            &mut |_| {
                reads += 1;
                if reads == failing {
                    Err(std::io::Error::from_raw_os_error(5))
                } else {
                    Ok(Some("123".into()))
                }
            },
            &mut |_| true,
        );
        assert_eq!(claim.unwrap_err().raw_os_error(), Some(5), "read {failing}");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// LOW21-R-405 (C4, inventory IW-06). `pty::in_input_wait` reads the program's system call at most every 2 ms and never
/// after its deadline (its reads through `pty::input_wait_by`): a program never seen in poll is read at most 51 times in
/// 100 ms; one in poll only from the second read on is not seen within 1 ms (the pause after the first read outlasts
/// it).
#[test]
fn low21_r_405_input_wait_reads_at_most_every_2_ms() -> R {
    let mut reads = 0u32;
    let never = pty::input_wait_by(
        4242,
        Duration::from_millis(100),
        false,
        stdin_pollfd,
        &mut |path| {
            assert_eq!(path, "/proc/4242/syscall");
            reads += 1;
            Ok("35 0x0 0x0\n".to_owned())
        },
    );
    assert!(
        never.is_err() && (1..=51).contains(&reads),
        "never in poll: {never:?} after {reads} reads"
    );
    let mut reads = 0u32;
    let second = pty::input_wait_by(
        4242,
        Duration::from_millis(1),
        false,
        stdin_pollfd,
        &mut |_| {
            reads += 1;
            Ok(if reads == 1 {
                "35 0x0\n".to_owned()
            } else {
                format!("{POLL_CALL} 0x10 0x1\n")
            })
        },
    );
    assert!(
        second.is_err() && reads == 1,
        "in poll from the second read: {second:?} after {reads} reads"
    );
    Ok(())
}

/// LOW21-R-407 (C4, inventory SW-02). Step 1 waits to see the program stopped (state `T`) before it types: a foreground
/// program whose `/proc/<pid>/stat` cannot be read as text (its command name holds a byte that is not UTF-8) ends the
/// step there with that read's error (InvalidData); the key is never typed and never read, and no fence is asked
/// (LOW21-R-500).
#[test]
fn low21_r_407_a_program_whose_state_cannot_be_read_is_never_typed_to() -> R {
    let world = World::new()?;
    let script = format!(
        "import ctypes\nassert ctypes.CDLL(None).prctl(15, b'low21-\\xff', 0, 0, 0) == 0\n{}",
        scroll_script(&[
            "on_winch(draw)",
            "read_key()",
            r"state = b'ready\r\nnext'",
            "os.write(1, b'KEYREAD')",
            "idle()",
        ])
    );
    let case = scroll_case_with(&world, &script, Duration::from_secs(2), None, &no_check)?;
    match &case.step {
        Err(e)
            if e.downcast_ref::<std::io::Error>().map(std::io::Error::kind)
                == Some(std::io::ErrorKind::InvalidData) => {}
        other => {
            return Err(format!(
                "a state that cannot be read: {:?}",
                other.as_ref().map_err(|e| format!("{e:?}"))
            )
            .into());
        }
    }
    assert!(!case.queued, "the key was never typed");
    assert!(
        !String::from_utf8_lossy(&case.output).contains("KEYREAD"),
        "the key was read"
    );
    assert!(
        case.fences.is_empty(),
        "a fence was asked: {:?}",
        case.fences
    );
    Ok(())
}

/// LOW21-R-407 (C4, inventory SW-05). A program that ends while step 1 holds it stopped is named so, never `NotRead`: a
/// byte typed before the step keeps the queue one longer than the key; once the key is queued behind it (4 bytes, the
/// program stopped), a thread of this test kills its child by pid and start time, reaps it and reads that one byte, so
/// the step sees its key queued, resumes a program that is gone and says it ended while stopped; no fence is asked
/// (LOW21-R-500).
#[test]
fn low21_r_407_a_program_that_ends_while_stopped_is_named_so_never_not_read() -> R {
    use std::io::Read as _;
    use std::os::unix::process::ExitStatusExt as _;
    let world = World::new()?;
    let mut pty = pty::Pty::new(10, 60)?;
    let mut slave = pty.raw_slave()?;
    let child = world.spawn_pty(
        &pty,
        OsStr::new("/usr/bin/python3"),
        &["-c", &scroll_script(&["time.sleep(30)"])],
        true,
    )?;
    let pid = child.0.id();
    let start = hoh_agents::identity::start_id(pid)?.ok_or("the program is running")?;
    let prev = pty::screen_until(&pty, 10, 60, Duration::from_secs(10), |s| s == "ready")?;
    pty.send(b"x")?;
    pty.wait_for_queued(1, Duration::from_secs(5))?;
    let worker = std::thread::spawn(move || {
        (move || -> R<std::process::ExitStatus> {
            let mut child = child;
            let end = Instant::now() + Duration::from_secs(10);
            while rustix::io::ioctl_fionread(&slave)? != 4 {
                if Instant::now() > end {
                    return Err("the key was not queued behind the byte within 10 s".into());
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            if pty::proc_state(pid)? != Some('T') {
                return Err("the program is not stopped with the key queued".into());
            }
            if !hoh_agents::identity::signal_if_same(pid, &start, rustix::process::Signal::KILL)? {
                return Err("the program was gone before its SIGKILL".into());
            }
            let status = child.0.wait()?;
            let mut byte = [0u8];
            slave.read_exact(&mut byte)?;
            if byte != *b"x" {
                return Err(format!("read {byte:?}, not the byte typed before the step").into());
            }
            Ok(status)
        })()
        .map_err(|e| e.to_string())
    });
    let watched = pty::watch_fences();
    let step = pty::scroll_step_checked(
        &mut pty,
        10,
        60,
        DOWN,
        &prev,
        Duration::from_secs(5),
        &|| Ok(()),
    );
    let fences = watched.asked();
    drop(watched);
    let status = worker.join().map_err(|_| "the worker panicked")??;
    assert_eq!(status.signal(), Some(9), "the program was killed");
    assert!(fences.is_empty(), "a fence was asked: {fences:?}");
    match step {
        Err(e)
            if e.downcast_ref::<pty::ScrollStepError>().is_none()
                && e.to_string()
                    == format!("the terminal's foreground program {pid} ended while stopped") =>
        {
            Ok(())
        }
        other => Err(format!(
            "ended while stopped: {:?}",
            other.map_err(|e| format!("{e:?}"))
        )
        .into()),
    }
}

/// LOW21-R-412 (C4). The wchan fallback of `pty::in_pane_wait` (the system call unreadable) takes only a wait in poll:
/// with `PermissionDenied` for the system call (through `pty::input_wait_by`) and a wchan naming a sleep elsewhere, the
/// program is not seen waiting (an error once 100 ms are out); with a wchan in poll it is; a wchan that cannot be read
/// is that error at once. A real one too: a sleeping program this test cannot read the system call of (not its
/// descendant: yama) is not seen waiting within 1 s.
#[test]
fn low21_r_412_the_wchan_fallback_never_takes_a_sleep_elsewhere() -> R {
    use std::io::ErrorKind;
    use std::process::{Command, Stdio};
    let by_wchan = |wchan: Result<&'static str, ErrorKind>| {
        let started = Instant::now();
        let seen = pty::input_wait_by(
            4242,
            Duration::from_millis(100),
            true,
            stdin_pollfd,
            &mut |path| {
                if path == "/proc/4242/stat" {
                    return Ok("4242 (pane) S 1 2 3".into());
                }
                if path.ends_with("/syscall") {
                    Err(std::io::Error::from(ErrorKind::PermissionDenied))
                } else {
                    assert_eq!(path, "/proc/4242/wchan");
                    wchan.map(str::to_owned).map_err(std::io::Error::from)
                }
            },
        );
        (seen, started.elapsed())
    };
    let (asleep, took) = by_wchan(Ok("do_nanosleep"));
    assert!(
        asleep.is_err() && took >= Duration::from_millis(100),
        "asleep elsewhere: {asleep:?} after {took:?}"
    );
    let (in_poll, _) = by_wchan(Ok("poll_schedule_timeout.constprop.0"));
    assert!(in_poll.is_ok(), "in poll: {in_poll:?}");
    let (unreadable, took) = by_wchan(Err(ErrorKind::NotFound));
    let kind = unreadable
        .as_ref()
        .err()
        .and_then(|e| e.downcast_ref::<std::io::Error>())
        .map(std::io::Error::kind);
    assert!(
        kind == Some(ErrorKind::NotFound) && took < Duration::from_millis(100),
        "a wchan that cannot be read: {unreadable:?} after {took:?}"
    );
    let out = Command::new("/usr/bin/setsid")
        .args([
            "--fork",
            "/usr/bin/python3",
            "-c",
            "import os, time\nprint(os.getpid(), flush=True)\nos.close(1)\ntime.sleep(20)\n",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()?;
    let orphan: u32 = String::from_utf8(out.stdout)?.trim().parse()?;
    let start = hoh_agents::identity::start_id(orphan)?;
    let unreadable = std::fs::read_to_string(format!("/proc/{orphan}/syscall")).is_err();
    let started = Instant::now();
    let seen = pty::in_pane_wait(orphan, Duration::from_secs(1));
    let took = started.elapsed();
    if let Some(start) = &start {
        hoh_agents::identity::signal_if_same(orphan, start, rustix::process::Signal::KILL)?;
    }
    assert!(unreadable, "the orphan's system call cannot be read");
    assert!(
        seen.is_err() && took >= Duration::from_secs(1),
        "an orphan asleep: {seen:?} after {took:?}"
    );
    Ok(())
}

/// LOW21-R-501 (C2). `NotRead` gives how many bytes of the key are still queued, not the key's length: a program that
/// reads one byte of the three-byte key (then writes `ONE` and sleeps) leaves two, and the step's `NotRead` says 2, with
/// the key and the timeout; no fence is asked (LOW21-R-500).
#[test]
fn low21_r_501_a_key_read_in_part_is_not_read_with_the_bytes_left() -> R {
    let world = World::new()?;
    let timeout = Duration::from_secs(1);
    let case = scroll_case(
        &world,
        &[
            "queued()",
            r"assert os.read(0, 1) == b'\x1b'",
            "os.write(1, b'ONE')",
            "time.sleep(30)",
        ],
        timeout,
    )?;
    assert!(
        pty::find(&case.output, b"ONE", 0).is_some(),
        "the program read one byte of the key"
    );
    assert!(
        case.fences.is_empty(),
        "read in part: a fence was asked: {:?}",
        case.fences
    );
    match scroll_error("read in part", case.step)? {
        pty::ScrollStepError::NotRead {
            key,
            queued: 2,
            timeout: t,
        } if key == DOWN && t == timeout => Ok(()),
        other => Err(format!("read in part: {other:?}").into()),
    }
}

/// LOW21-R-502 (C1, C2). A SIGSTOP or SIGCONT call of step 1 that fails is the step's answer, a `SignalFailed` naming
/// that signal and the program's pid with the call's errno as its cause (`source`), each told apart by its signal and by
/// what was done before it: run in a process of its own
/// ([`child_low21_r_502_a_stop_or_cont_call_short_of_descriptors`]), with one descriptor left (the call opens a pidfd
/// and reads the stat file: two) the SIGSTOP call fails with EMFILE before anything is typed, and the SIGCONT call fails
/// with EMFILE once the key is typed and queued, the program left stopped; no fence is asked after either. An error while
/// the program is stopped (the key not seen queued) comes before a SIGCONT call that fails too: the step's answer is that
/// error, the program left stopped.
#[test]
fn low21_r_502_a_stop_or_cont_call_that_fails_is_signal_failed_with_its_errno() -> R {
    in_own_process("child_low21_r_502_a_stop_or_cont_call_short_of_descriptors")
}

/// Lower this process's soft descriptor limit to just above its highest open descriptor, open `/dev/null` until EMFILE
/// and close `free` of them again: the descriptors held (closed when dropped). The caller restores the limit.
fn fill_descriptors(free: usize) -> R<Vec<rustix::fd::OwnedFd>> {
    use rustix::fs::{Mode, OFlags};
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    let highest = std::fs::read_dir("/proc/self/fd")?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u64>().ok())
        .max()
        .ok_or("no open descriptor")?;
    setrlimit(
        Resource::Nofile,
        Rlimit {
            current: Some(highest + 16),
            maximum: getrlimit(Resource::Nofile).maximum,
        },
    )?;
    let mut held = Vec::new();
    loop {
        match rustix::fs::open("/dev/null", OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty()) {
            Ok(fd) => held.push(fd),
            Err(rustix::io::Errno::MFILE) => break,
            Err(e) => return Err(e.into()),
        }
        if held.len() > 4096 {
            return Err("the descriptor table did not fill".into());
        }
    }
    held.truncate(held.len().saturating_sub(free));
    Ok(held)
}

/// What is wrong with `step` as the failed call of `signal` to `pid` with EMFILE: a `SignalFailed` naming them, errno 24
/// its cause.
fn failed_with_emfile(case: &str, step: &R<(String, bool)>, signal: &str, pid: u32) -> R {
    let e = match step {
        Err(e) => e,
        Ok((screen, changed)) => {
            return Err(format!("{case}: Ok(changed={changed}):\n{screen}").into());
        }
    };
    let failed = e
        .downcast_ref::<pty::SignalFailed>()
        .ok_or_else(|| format!("{case}: not SignalFailed: {e:?}"))?;
    assert_eq!(
        (failed.signal, failed.pid),
        (signal, pid),
        "{case}: the signal and the pid"
    );
    let cause = e
        .source()
        .and_then(|cause| cause.downcast_ref::<std::io::Error>())
        .and_then(std::io::Error::raw_os_error);
    assert_eq!(cause, Some(24), "{case}: the failed call's errno");
    Ok(())
}

/// [`low21_r_502_a_stop_or_cont_call_that_fails_is_signal_failed_with_its_errno`] in its own process. SIGSTOP: the
/// step's check (its first call, before step 1) fills the descriptor table up to one free; `foreground_child` reads the
/// stat file with that one, the SIGSTOP call needs two and fails: nothing typed, the program never stopped. SIGCONT: a
/// byte typed before the step keeps the queue one longer than the key; once the key is queued behind it (4 bytes, the
/// program stopped) a thread of this test fills the table up to one free and reads that byte, so the step sees its key
/// queued and its SIGCONT call fails: the key stays queued and the program stopped ([`stopped_short_of_descriptors`]);
/// that byte not read, the step's wait for its key queued times out and the SIGCONT call fails too: the answer is the
/// queue's error. The check runs once in each, and no fence is asked.
#[test]
#[ignore = "run in a process of its own by low21_r_502_a_stop_or_cont_call_that_fails_is_signal_failed_with_its_errno"]
fn child_low21_r_502_a_stop_or_cont_call_short_of_descriptors() -> R {
    use rustix::process::{Resource, Signal, getrlimit, setrlimit};
    use std::cell::{Cell, RefCell};
    const NAME: &str = "child_low21_r_502_a_stop_or_cont_call_short_of_descriptors";
    if !own_process_of(NAME) {
        return Ok(());
    }
    eprintln!("{NAME}: ran");
    let world = World::new()?;
    let limit = getrlimit(Resource::Nofile);
    // SIGSTOP.
    let mut pty = pty::Pty::new(10, 60)?;
    let script = scroll_script(&[
        "on_winch(draw)",
        "read_key()",
        "os.write(1, b'KEYREAD')",
        "idle()",
    ]);
    let mut child =
        world.spawn_pty(&pty, OsStr::new("/usr/bin/python3"), &["-c", &script], true)?;
    let program = child.0.id();
    let start = hoh_agents::identity::start_id(program)?.ok_or("the program is running")?;
    let prev = pty::screen_until(&pty, 10, 60, Duration::from_secs(10), |s| s == "ready")?;
    let held = RefCell::new(Vec::new());
    let looks = Cell::new(0u32);
    let watched = pty::watch_fences();
    let step = pty::scroll_step_checked(
        &mut pty,
        10,
        60,
        DOWN,
        &prev,
        Duration::from_secs(2),
        &|| {
            looks.set(looks.get() + 1);
            *held.borrow_mut() = fill_descriptors(1)?;
            Ok(())
        },
    );
    let fences = watched.asked();
    drop(watched);
    drop(held);
    setrlimit(Resource::Nofile, limit)?;
    let state = pty::proc_state(program)?;
    let queued = pty.wait_for_queued(0, Duration::from_millis(200));
    std::thread::sleep(Duration::from_millis(200));
    let read = String::from_utf8_lossy(&pty.output()).contains("KEYREAD");
    hoh_agents::identity::signal_if_same(program, &start, Signal::KILL)?;
    child.0.wait()?;
    failed_with_emfile("SIGSTOP", &step, "SIGSTOP", program)?;
    assert_eq!(looks.get(), 1, "SIGSTOP: the check ran before the key only");
    assert!(fences.is_empty(), "SIGSTOP: a fence was asked: {fences:?}");
    assert_ne!(state, Some('T'), "SIGSTOP: the program was stopped");
    queued.map_err(|e| format!("SIGSTOP: something was typed: {e}"))?;
    assert!(!read, "SIGSTOP: the key was read");
    // SIGCONT, then SIGCONT failing too after an error while the program is stopped.
    for read_byte in [true, false] {
        let case = if read_byte {
            "SIGCONT"
        } else {
            "the queue's error before a failed SIGCONT"
        };
        let held = stopped_short_of_descriptors(&world, read_byte, Duration::from_secs(2));
        setrlimit(Resource::Nofile, limit)?;
        let held = held?;
        if read_byte {
            failed_with_emfile(case, &held.step, "SIGCONT", held.program)?;
            assert_eq!(held.queued, 3, "{case}: the key stays queued");
        } else {
            match &held.step {
                Err(e) if e.to_string() == "4 bytes queued, not 3, after 2s" => {}
                other => {
                    return Err(format!(
                        "{case}: {:?}",
                        other.as_ref().map_err(|e| format!("{e:?}"))
                    )
                    .into());
                }
            }
            assert_eq!(held.queued, 4, "{case}: the byte and the key stay queued");
        }
        assert_eq!(held.looks, 1, "{case}: the check ran before the key only");
        assert!(
            held.fences.is_empty(),
            "{case}: a fence was asked: {:?}",
            held.fences
        );
        assert_eq!(
            held.state,
            Some('T'),
            "{case}: the program was left stopped"
        );
    }
    Ok(())
}

/// What one [`stopped_short_of_descriptors`] saw.
struct StoppedShort {
    step: R<(String, bool)>,
    program: u32,
    /// The program's state once the step was over.
    state: Option<char>,
    /// Bytes in the terminal's input queue once the step was over.
    queued: u64,
    looks: u32,
    fences: pty::FenceAsked,
}

/// A step (key Down, `timeout`) against a program that never reads, with a byte `x` typed before it, so the queue holds
/// one byte more than the key: once the key is queued behind it (4 bytes, the program stopped) a thread of this test
/// fills the descriptor table up to one free ([`fill_descriptors`]) and, with `read_byte`, reads the `x` (the step then
/// sees its key queued and its SIGCONT call fails); without, the step's wait for 3 bytes queued times out and its SIGCONT
/// call fails too. The program is SIGKILLed and reaped once the step is over. The caller restores the descriptor limit.
fn stopped_short_of_descriptors(
    world: &World,
    read_byte: bool,
    timeout: Duration,
) -> R<StoppedShort> {
    use std::io::Read as _;
    let mut pty = pty::Pty::new(10, 60)?;
    let mut slave = pty.raw_slave()?;
    let mut child = world.spawn_pty(
        &pty,
        OsStr::new("/usr/bin/python3"),
        &["-c", &scroll_script(&["time.sleep(30)"])],
        true,
    )?;
    let program = child.0.id();
    let start = hoh_agents::identity::start_id(program)?.ok_or("the program is running")?;
    let prev = pty::screen_until(&pty, 10, 60, Duration::from_secs(10), |s| s == "ready")?;
    pty.send(b"x")?;
    pty.wait_for_queued(1, Duration::from_secs(5))?;
    let filler = std::thread::spawn(move || {
        (move || -> R<(Vec<rustix::fd::OwnedFd>, std::fs::File)> {
            let end = Instant::now() + Duration::from_secs(10);
            while rustix::io::ioctl_fionread(&slave)? != 4 || pty::proc_state(program)? != Some('T')
            {
                if Instant::now() > end {
                    return Err("the key was not queued behind the byte within 10 s".into());
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            let held = fill_descriptors(1)?;
            if read_byte {
                let mut byte = [0u8];
                slave.read_exact(&mut byte)?;
                if byte != *b"x" {
                    return Err(format!("read {byte:?}, not the byte typed before the step").into());
                }
            }
            Ok((held, slave))
        })()
        .map_err(|e| e.to_string())
    });
    let looks = std::cell::Cell::new(0u32);
    let watched = pty::watch_fences();
    let step = pty::scroll_step_checked(&mut pty, 10, 60, DOWN, &prev, timeout, &|| {
        looks.set(looks.get() + 1);
        Ok(())
    });
    let fences = watched.asked();
    drop(watched);
    let filled = filler.join().map_err(|_| "the filler panicked")?;
    let (held, slave) = filled?;
    drop(held);
    let queued = rustix::io::ioctl_fionread(&slave)?;
    let state = pty::proc_state(program)?;
    hoh_agents::identity::signal_if_same(program, &start, rustix::process::Signal::KILL)?;
    child.0.wait()?;
    Ok(StoppedShort {
        step,
        program,
        state,
        queued,
        looks: looks.get(),
        fences,
    })
}

/// LOW21-R-505 (C1, C2). A terminal of zero rows or zero columns has no screen: a step whose `rows` or `cols` is 0
/// answers with the snapshot's error "a terminal has at least one row and one column" (not a `ScrollStepError`), after
/// the key was read and its one fence asked, where a frame came (in place of its screen) and where none did (in place of
/// `NoFrame`). A terminal that was hung up (its master closed) fails the step at once with "the terminal was hung up",
/// its check run once and no fence asked.
#[test]
fn low21_r_505_zero_rows_or_columns_and_a_hung_up_terminal_end_the_step_with_their_errors() -> R {
    let world = World::new()?;
    let frame: &[&str] = &[
        "on_winch(draw)",
        "read_key()",
        r"state = b'ready\r\nnext'",
        "idle()",
    ];
    let none: &[&str] = &["read_key()", "idle()"];
    for size in [(0, 60), (10, 0)] {
        for (case, then) in [("a frame", frame), ("no frame", none)] {
            let run = scroll_case_sized(
                &world,
                &scroll_script(then),
                Duration::from_millis(500),
                None,
                &no_check,
                size,
            )?;
            let case = format!("{size:?}, {case}");
            match &run.step {
                Err(e)
                    if e.downcast_ref::<pty::ScrollStepError>().is_none()
                        && e.to_string() == "a terminal has at least one row and one column" => {}
                other => {
                    return Err(format!(
                        "{case}: {:?}",
                        other.as_ref().map_err(|e| format!("{e:?}"))
                    )
                    .into());
                }
            }
            assert!(!run.queued, "{case}: the key was read");
            assert_eq!(run.fences.len(), 1, "{case}: one fence: {:?}", run.fences);
        }
    }
    let mut pty = pty::Pty::new(10, 60)?;
    pty.hang_up()?;
    let looks = std::cell::Cell::new(0u32);
    let watched = pty::watch_fences();
    let step =
        pty::scroll_step_checked(&mut pty, 10, 60, DOWN, "", Duration::from_secs(1), &|| {
            looks.set(looks.get() + 1);
            Ok(())
        });
    let fences = watched.asked();
    drop(watched);
    assert_eq!(looks.get(), 1, "hung up: the check ran once");
    assert!(fences.is_empty(), "hung up: a fence was asked: {fences:?}");
    match step {
        Err(e)
            if e.downcast_ref::<pty::ScrollStepError>().is_none()
                && e.to_string() == "the terminal was hung up" =>
        {
            Ok(())
        }
        other => Err(format!("hung up: {:?}", other.map_err(|e| format!("{e:?}"))).into()),
    }
}

/// LOW21-R-506 (C3). The direct and pane waits' text matches, through `pty::input_wait_by` with each answer given: the
/// system call (the first field of `/proc/<pid>/syscall`) is taken only as exactly the number of poll or ppoll, never one
/// byte off at its first or at its last byte, never that number with a digit appended or its last digit cut; the wchan
/// (the system call refused) only when it holds `poll`, as `poll` and with a legal suffix
/// (`poll_schedule_timeout.constprop.0`), never one byte off at its first or its last byte, never cut short (`pol`).
#[test]
fn low21_r_506_input_wait_matches_the_poll_numbers_and_the_wchan_by_their_bytes() -> R {
    #[cfg(target_arch = "x86_64")]
    const POLL_CALLS: &[&str] = &["7", "271"];
    #[cfg(target_arch = "aarch64")]
    const POLL_CALLS: &[&str] = &["73"];
    let by = |syscall: Option<&str>, wchan: &str| {
        pty::input_wait_by(
            4242,
            Duration::from_millis(12),
            true,
            stdin_pollfd,
            &mut |path| {
                if path == "/proc/4242/stat" {
                    return Ok("4242 (pane) S 1 2 3".into());
                }
                if path.ends_with("/syscall") {
                    syscall
                        .map(|n| format!("{n} 0x10 0x1\n"))
                        .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::PermissionDenied))
                } else {
                    Ok(wchan.to_owned())
                }
            },
        )
    };
    let not_seen = "pid 4242 was not seen waiting for input within 12ms";
    // `text` with its byte at `at` replaced by the next digit.
    let digit_off = |text: &str, at: usize| -> String {
        let mut bytes = text.as_bytes().to_vec();
        bytes[at] = if bytes[at] == b'9' {
            b'0'
        } else {
            bytes[at] + 1
        };
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let mut wrong = Vec::new();
    for call in POLL_CALLS {
        if let Err(e) = by(Some(call), "") {
            wrong.push(format!("system call {call}: not taken: {e}"));
        }
        let mut near = vec![
            digit_off(call, 0),
            digit_off(call, call.len() - 1),
            format!("{call}0"),
        ];
        if call.len() > 1 {
            near.push(call[..call.len() - 1].to_owned());
        }
        for n in near.iter().filter(|n| !POLL_CALLS.contains(&n.as_str())) {
            match by(Some(n), "") {
                Err(e) if e.to_string() == not_seen => {}
                other => wrong.push(format!("system call {n} (near {call}): {other:?}")),
            }
        }
    }
    for wchan in ["poll", "poll_schedule_timeout.constprop.0"] {
        if let Err(e) = by(None, wchan) {
            wrong.push(format!("wchan {wchan}: not taken: {e}"));
        }
    }
    for wchan in ["xoll", "polx", "pol"] {
        match by(None, wchan) {
            Err(e) if e.to_string() == not_seen => {}
            other => wrong.push(format!("wchan {wchan}: {other:?}")),
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn a_world_directory_that_was_not_removed_is_reported_with_what_is_left_and_who_holds_it() -> R {
    // World::drop removes its directory itself and, when that fails, writes this report to stderr: the error, every
    // entry left with its size and last write, and every process with a file open there or working in it.
    let dir = tempfile::tempdir()?;
    let kept = dir.path().join("kept");
    std::fs::create_dir(&kept)?;
    std::fs::write(kept.join("file"), b"abc")?;
    let held = std::fs::File::open(kept.join("file"))?;
    let mut sleeper = pty::Hoh(
        std::process::Command::new("sleep")
            .arg("30")
            .current_dir(&kept)
            .spawn()?,
    );
    // Its working directory set once it runs (before that the forked copy works where this process does).
    let end = Instant::now() + Duration::from_secs(10);
    while std::fs::read_link(format!("/proc/{}/cwd", sleeper.0.id())).ok() != Some(kept.clone()) {
        if Instant::now() > end {
            return Err("sleep never worked in the directory".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let report = world::leftover(dir.path(), &std::io::Error::other("Directory not empty"));
    sleeper.0.kill()?;
    sleeper.0.wait()?;
    drop(held);
    let line = |needle: &str| {
        report
            .lines()
            .find(|l| l.contains(needle))
            .unwrap_or_default()
            .to_owned()
    };
    assert!(
        line("was not removed").contains("Directory not empty"),
        "{report}"
    );
    let file = line(&format!("{} ", kept.join("file").display()));
    assert_eq!(file.split_whitespace().nth(1), Some("3"), "{report}");
    let me = line(&format!("pid {} ", std::process::id()));
    assert!(
        me.contains(&format!("-> {}", kept.join("file").display())),
        "{report}"
    );
    let sleeping = line(&format!("pid {} ", sleeper.0.id()));
    assert!(
        sleeping.contains(&format!("cwd {}", kept.display())),
        "{report}"
    );
    Ok(())
}

#[test]
fn a_world_cleanup_failure_fails_the_test_without_replacing_an_existing_panic() -> R {
    use std::os::unix::fs::PermissionsExt as _;
    for unwinding in [false, true] {
        let world = World::new()?;
        let root = world.root().to_path_buf();
        let closed = root.join("closed");
        std::fs::create_dir(&closed)?;
        std::fs::write(closed.join("kept"), b"leftover")?;
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000))?;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _world = world;
            if unwinding {
                panic!("the original test failure");
            }
        }));
        // Restore this test's own directory before asserting, even on the old, non-failing Drop.
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o700))?;
        std::fs::remove_dir_all(&root)?;
        let error = result.expect_err("a failed World cleanup must fail a passing test");
        if unwinding {
            assert_eq!(
                error.downcast_ref::<&str>(),
                Some(&"the original test failure")
            );
        } else {
            let text = error
                .downcast_ref::<String>()
                .ok_or("cleanup diagnostic missing")?;
            assert!(text.contains(&root.display().to_string()), "{text}");
            assert!(text.contains("was not removed"), "{text}");
        }
    }
    Ok(())
}

#[test]
fn a_world_directory_made_again_just_after_its_removal_is_reported_too() -> R {
    // World::drop removes its directory (world::removed) and, when that succeeded, looks once more a moment later: a
    // directory something made again meanwhile (a late writer's create_dir_all) is reported as a failed removal is.
    let dir = tempfile::tempdir()?;
    let root = dir.path().join("w");
    std::fs::create_dir_all(root.join("p/.hoh"))?;
    let again = root.join("p/.hoh/attempts");
    let late = {
        let again = again.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            std::fs::create_dir_all(&again)
        })
    };
    let report = world::removed(&root).ok_or("nothing reported")?;
    late.join().map_err(|_| "the late writer panicked")??;
    assert!(report.contains("made again"), "{report}");
    assert!(
        report.contains(&format!("{} ", again.display())),
        "{report}"
    );
    // A removal nothing undoes reports nothing.
    std::fs::create_dir_all(root.join("p"))?;
    std::fs::remove_dir_all(&again)?;
    assert_eq!(world::removed(&root), None);
    assert!(!root.exists());
    Ok(())
}

#[test]
fn the_pty_helper_runs_a_program_of_the_world_and_snapshots_its_screen() -> R {
    let world = World::new()?;
    let pty = pty::Pty::new(10, 60)?;
    let mut child = world.spawn_pty(
        &pty,
        OsStr::new("sh"),
        &[
            "-c",
            "printf 'erased\\033[2J\\033[1;1Hshown %s %s %s\\n' \"$HOME\" \"$TERM\" \"$(tty)\"",
        ],
        true,
    )?;
    let status = pty::exit_within(&mut child, Duration::from_secs(10))?;
    assert_eq!(status.code(), Some(0));
    pty.drained(Duration::from_secs(5))?;
    let screen = pty::snapshot(&pty.output(), 10, 60)?;
    assert!(!screen.contains("erased"), "{screen:?}");
    let shown = screen.lines().next().ok_or("an empty screen")?;
    let mut words = shown.split(' ');
    assert_eq!(words.next(), Some("shown"));
    assert_eq!(words.next(), Some(world.home().to_str().ok_or("home")?));
    assert_eq!(words.next(), Some("xterm-256color"));
    assert!(
        words.next().is_some_and(|t| t.starts_with("/dev/pts/")),
        "its controlling terminal is the PTY: {shown:?}"
    );
    // A shell in the terminal, its session's leader, runs the `hoh` the world's PATH has (TEST-005-01's way).
    let mut pty = pty::Pty::new(10, 80)?;
    let mut shell = world.spawn_pty(&pty, OsStr::new("bash"), &["--noprofile", "--norc"], true)?;
    let (sid, tty) = world::session_and_tty(shell.0.id())?;
    assert_eq!(sid, shell.0.id());
    assert_ne!(tty, 0);
    pty.send(b"hoh --version > version.txt; exit 7\n")?;
    assert_eq!(
        pty::exit_within(&mut shell, Duration::from_secs(10))?.code(),
        Some(7)
    );
    assert!(std::fs::read_to_string(world.project().join("version.txt"))?.starts_with("hoh 0.0.0"));
    // hoh itself, as the TUI tests start it.
    let pty = pty::Pty::new(30, 100)?;
    let mut hoh = world.hoh_pty(&pty, &["--version"])?;
    assert_eq!(
        pty::exit_within(&mut hoh, Duration::from_secs(10))?.code(),
        Some(0)
    );
    pty.drained(Duration::from_secs(5))?;
    assert!(pty::snapshot(&pty.output(), 30, 100)?.starts_with("hoh 0.0.0"));
    Ok(())
}

#[test]
fn a_plain_hoh_command_runs_in_the_project_with_its_output_captured() -> R {
    let world = World::new()?;
    let out = world.hoh(&["--version"])?;
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8(out.stdout)?.starts_with("hoh 0.0.0"));
    let out = world.hoh(&["-p"])?;
    assert_eq!(out.status.code(), Some(64), "a usage error");
    assert!(out.stdout.is_empty() && !out.stderr.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_worlds_hoh_is_a_client_of_its_in_process_host() -> R {
    // `hoh` with the world's environment only finds the host this process runs for the project (attach.rs's way): its
    // detached run is the host's, and no host of its own is started.
    let world = World::new()?;
    let clock = std::sync::Arc::new(world::FakeClock::default());
    let host = world.start_plain_host(Some(clock)).await?;
    let outcome = async {
        let out = tokio::task::block_in_place(|| {
            world.hoh(&["-p", "x", "--detach", "--output", "json"])
        })?;
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let accepted: Value = serde_json::from_slice(&out.stdout)?;
        let run = accepted["run_id"].as_str().ok_or("no run_id")?;
        assert_eq!(
            world.query(&format!("SELECT count(*) FROM runs WHERE run_id = '{run}'"))?,
            "1"
        );
        assert!(world.hosts()?.is_empty(), "the in-process host was used");
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    outcome
}

#[test]
fn the_worlds_fake_agents_pass_the_compat_suite_and_are_the_only_agents_on_its_path() -> R {
    let world = World::new()?;
    let started = Instant::now();
    world.register()?;
    let manifest: Value = serde_json::from_slice(&std::fs::read(
        world.project().join(".hoh/compat-manifest.json"),
    )?)?;
    for agent in ["codex", "claude", "pi"] {
        assert!(
            manifest.to_string().contains(&format!("\"{agent}\"")),
            "{agent} is not in {manifest}"
        );
        assert!(world.bin().join(agent).is_file());
        assert!(!world.tools().join(agent).exists());
    }
    eprintln!("registered in {:?}", started.elapsed());
    Ok(())
}

/// `world`'s committed project with its specification's rows, its agents registered and its in-process product host
/// started; a run started on it, which adopted the specification in StartRun's commit (docs/adr/ADR-031.md decision
/// 1): the host and the run's id.
async fn adopted_run(world: &World, key: &str) -> R<(Host, String)> {
    world.commit_project(&world::fixture_spec())?;
    world.register()?;
    let host = world.start_host().await?;
    let started = async {
        let spec = world.seed_spec()?;
        let run = world::start_run(&host, key, "完成fixture目标").await?;
        assert_eq!(
            world.query(&format!("SELECT spec_id FROM runs WHERE run_id = '{run}'"))?,
            spec
        );
        R::Ok(run)
    }
    .await;
    match started {
        Ok(run) => Ok((host, run)),
        Err(e) => {
            host.shutdown().await;
            Err(e)
        }
    }
}

/// Once the pinned Commander moved `run` to RUNNING: the developer task its create_tasks planned and the product
/// applied (`<run>-develop`, READY, for every requirement of the specification).
async fn planned(world: &World, run: &str) -> R<String> {
    world
        .until(
            &format!("SELECT state FROM runs WHERE run_id = '{run}'"),
            "RUNNING",
            WAIT,
        )
        .await?;
    let task = format!("{run}-develop");
    assert_eq!(
        world.query(&format!(
            "SELECT t.role || ':' || group_concat(q.requirement_id) FROM tasks t \
             JOIN task_requirements q ON q.task_id = t.task_id WHERE t.task_id = '{task}'"
        ))?,
        "developer:REQ-901"
    );
    Ok(task)
}

/// The pinned fake Commander (M2T13D-52) on `agent`: a run with the committed specification and a wake moves to
/// RUNNING by its decisions; its first batch is the whole script at consecutive revisions, every message valid; its
/// record_assumption is applied with its statement byte for byte; no decision of it moves a run past RUNNING.
async fn the_pinned_commander_moves_a_run_to_running_on(agent: &str) -> R {
    let world = World::new()?;
    let mut team = world::TEAM.to_vec();
    team[0] = ("commander", agent);
    world.configure(&team, "")?;
    let statement = "默认采用 fixture 规格 👩\u{200d}👩\u{200d}👧\u{2028}第二段\u{2029}第三段\n第四行 \"引号\" \\ 反斜杠";
    world.commander(&world::Commander {
        statement: statement.to_owned(),
        ..world::Commander::default()
    })?;
    let started = Instant::now();
    let (host, run) = adopted_run(&world, "s1").await?;
    let outcome = async {
        world
            .until(
                &format!("SELECT state FROM runs WHERE run_id = '{run}'"),
                "RUNNING",
                WAIT,
            )
            .await?;
        let sha = world.query(&format!(
            "SELECT s.sha256 FROM specs s JOIN runs r ON r.spec_id = s.spec_id WHERE r.run_id = '{run}'"
        ))?;
        let batches = world.log("commander.jsonl")?;
        let first = batches.first().ok_or("no batch")?;
        assert_eq!(first["agent"].as_str().map(|a| a.starts_with(agent)), Some(true), "{first}");
        assert_eq!(first["state"], "CREATED");
        let revision = first["revision"].as_i64().ok_or("no revision")?;
        let messages = first["messages"].as_array().ok_or("no messages")?;
        let steps: Vec<String> = messages
            .iter()
            .map(|m| {
                let p = &m["payload"];
                match p["to_state"].as_str() {
                    Some(to) => format!("{}:{to}", p["kind"].as_str().unwrap_or("?")),
                    None => p["kind"].as_str().unwrap_or("?").to_owned(),
                }
            })
            .collect();
        assert_eq!(
            steps,
            [
                "record_assumption",
                "transition_run:DISCOVERING",
                "transition_run:SPECIFYING",
                "create_tasks",
                "transition_run:READY",
                "transition_run:RUNNING"
            ]
        );
        for (i, m) in messages.iter().enumerate() {
            assert_eq!(m["expected_revision"].as_i64(), Some(revision + i64::try_from(i)?));
            assert_eq!(m["run_id"], json!(run));
            assert_eq!(m["spec_sha256"], json!(sha));
            let valid = hoh_core::schema::protocol().validate_def("Message", m)?;
            assert!(valid.is_ok(), "{m}: {valid:?}");
        }
        let plan = &messages[3]["payload"]["plan"]["tasks"];
        assert_eq!(plan[0]["task_id"], json!(format!("{run}-develop")));
        assert_eq!(plan[0]["requirement_ids"], json!(["REQ-901"]));
        // Applied as written: the assumption, and the first two steps (what follows depends on create_tasks).
        let applied = world.rows(&format!(
            "SELECT decision_id, json_extract(payload_json, '$.kind') AS kind, json_extract(payload_json, '$.statement') \
             AS statement, json_extract(payload_json, '$.to_state') AS to_state, state FROM decisions \
             WHERE run_id = '{run}' ORDER BY rowid"
        ))?;
        // A decision's id is its message's under the turn's attempt.
        let state_of = |id: &Value| {
            let id = id.as_str().unwrap_or_default();
            applied
                .iter()
                .find(|d| {
                    d["decision_id"]
                        .as_str()
                        .is_some_and(|d| d == id || d.ends_with(&format!("/{id}")))
                })
                .map(|d| d["state"].clone())
        };
        for m in &messages[..3] {
            assert_eq!(state_of(&m["message_id"]), Some(json!("APPLIED")), "{applied:?}");
        }
        assert_eq!(
            applied
                .iter()
                .filter(|d| d["kind"] == "record_assumption" && d["state"] == "APPLIED")
                .map(|d| d["statement"].clone())
                .collect::<Vec<_>>(),
            [json!(statement)]
        );
        // Never past RUNNING, in any batch.
        for batch in &batches {
            for m in batch["messages"].as_array().into_iter().flatten() {
                let to = m["payload"]["to_state"].as_str().unwrap_or("CREATED");
                assert!(
                    ["CREATED", "DISCOVERING", "SPECIFYING", "READY", "RUNNING"].contains(&to),
                    "{m}"
                );
            }
        }
        let turns = world.log("turns.jsonl")?;
        assert!(
            turns
                .iter()
                .filter(|t| t["role"] == "commander" && t["event"] == "end")
                .all(|t| t["failure"].is_null()),
            "{turns:?}"
        );
        // Each codex App Server was asked for one turn on a new thread or its session's thread again.
        let mut asked: std::collections::BTreeMap<i64, Vec<String>> = Default::default();
        for r in world.log("codex-requests.jsonl")? {
            if !r["id"].is_null() {
                asked
                    .entry(r["pid"].as_i64().ok_or("no pid")?)
                    .or_default()
                    .push(r["method"].as_str().unwrap_or("?").to_owned());
            }
        }
        for methods in asked.values() {
            assert!(
                methods == &["initialize", "thread/start", "turn/start"]
                    || methods == &["initialize", "thread/resume", "turn/start"],
                "{asked:?}"
            );
        }
        if agent == "codex" {
            assert!(!asked.is_empty());
        }
        eprintln!(
            "{agent}: RUNNING after {:?}, codex App Servers {asked:?}, {} batches: {}",
            started.elapsed(),
            batches.len(),
            batches
                .iter()
                .map(|b| format!("{}@{} x{}", b["state"], b["revision"], b["messages"].as_array().map_or(0, Vec::len)))
                .collect::<Vec<_>>()
                .join(", ")
        );
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    outcome
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_pinned_commander_moves_a_run_to_running_on_codex() -> R {
    the_pinned_commander_moves_a_run_to_running_on("codex").await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_pinned_commander_moves_a_run_to_running_on_claude() -> R {
    the_pinned_commander_moves_a_run_to_running_on("claude").await
}

/// Each message of `batches` (the fake Commander's log) as (kind, its decision's state and reason code, or none),
/// in the order written; `decisions` are the run's rows (a decision's id is its message's under the turn's attempt).
fn verdicts(batches: &[Value], decisions: &[Value]) -> Vec<(String, Option<(Value, Value)>)> {
    batches
        .iter()
        .flat_map(|b| b["messages"].as_array().cloned().unwrap_or_default())
        .map(|m| {
            let id = format!("/{}", m["message_id"].as_str().unwrap_or("?"));
            let verdict = decisions
                .iter()
                .find(|d| d["decision_id"].as_str().is_some_and(|d| d.ends_with(&id)))
                .map(|d| (d["state"].clone(), d["reason_code"].clone()));
            (
                m["payload"]["kind"].as_str().unwrap_or("?").to_owned(),
                verdict,
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_pinned_commander_submits_a_refused_create_tasks_again_and_an_applied_assumption_never()
-> R {
    // The pinned Commander's "once" is by what became of a decision, not by its writing: its first create_tasks names a
    // stale revision (stale_once) and is REJECTED, so it is submitted again on the run's next turn; its
    // record_assumption, APPLIED in the first batch, is never submitted again. The second create_tasks is APPLIED and
    // the run reaches RUNNING.
    let world = World::new()?;
    world.commander(&world::Commander {
        stale_once: vec!["create_tasks".to_owned()],
        ..world::Commander::default()
    })?;
    let started = Instant::now();
    let (host, run) = adopted_run(&world, "s1").await?;
    let outcome = async {
        world
            .until(
                &format!("SELECT state FROM runs WHERE run_id = '{run}'"),
                "RUNNING",
                WAIT,
            )
            .await?;
        let batches = world.log("commander.jsonl")?;
        let decisions = world.rows(&format!(
            "SELECT decision_id, state, reason_code FROM decisions WHERE run_id = '{run}'"
        ))?;
        let all = verdicts(&batches, &decisions);
        let of = |kind: &str| -> Vec<Option<(Value, Value)>> {
            all.iter()
                .filter(|(k, _)| k == kind)
                .map(|(_, v)| v.clone())
                .collect()
        };
        let create = of("create_tasks");
        assert_eq!(create.len(), 2, "{all:?}");
        assert_eq!(
            create[0],
            Some((json!("REJECTED"), json!("STALE_REVISION"))),
            "{all:?}"
        );
        assert_eq!(create[1], Some((json!("APPLIED"), Value::Null)), "{all:?}");
        // Submitted again in a later batch than the refused one.
        let batch_of = |kind: &str, nth: usize| {
            batches
                .iter()
                .enumerate()
                .filter(|(_, b)| {
                    b["messages"]
                        .as_array()
                        .is_some_and(|m| m.iter().any(|m| m["payload"]["kind"] == kind))
                })
                .map(|(i, _)| i)
                .nth(nth)
        };
        assert!(
            batch_of("create_tasks", 0) < batch_of("create_tasks", 1),
            "{batches:?}"
        );
        assert_eq!(
            of("record_assumption"),
            [Some((json!("APPLIED"), Value::Null))],
            "{all:?}"
        );
        eprintln!(
            "RUNNING after {:?}, {} batches: {all:?}",
            started.elapsed(),
            batches.len()
        );
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    outcome
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_scripted_teams_commander_moves_a_run_and_asks_a_person() -> R {
    // The scripted Team on an in-process host: the run, started, staffed and given the committed specification, wakes
    // its Commander; the script's first turn (at CREATED) moves it to SPECIFYING and asks a person, its messages valid
    // and at consecutive revisions from the turn's. The moves are APPLIED, the question is the run's decision of
    // request_user_decision, and the run waits BLOCKED (NEED_DECISION) for the answer; no work is taken.
    let world = World::new()?;
    world.commit_project(&world::fixture_spec())?;
    let question = "登录要支持哪些方式？\"OAuth\" 还是 密码\\短信";
    let team = world::Team::new(move |turn| {
        if turn.state == "CREATED" {
            let mut decided = world::steps("CREATED", "SPECIFYING");
            decided.push(world::ask("q-login", question));
            decided
        } else {
            Vec::new()
        }
    });
    let host = world.team_host(team.clone(), None).await?;
    let outcome = async {
        world.seed_spec()?;
        let run = world::start_run(&host, "s1", "实现登录功能").await?;
        world.staff(&run)?;
        world
            .until(
                &format!("SELECT state || '/' || blocked_reason FROM runs WHERE run_id = '{run}'"),
                "BLOCKED/NEED_DECISION",
                WAIT,
            )
            .await?;
        let turns = team.turns();
        let (first, messages) = turns.first().ok_or("no turn")?;
        assert_eq!((first.run_id.as_str(), first.state.as_str()), (run.as_str(), "CREATED"));
        let kinds: Vec<String> = messages
            .iter()
            .map(|m| {
                let p = &m["payload"];
                format!("{}:{}", p["kind"].as_str().unwrap_or("?"), p["to_state"].as_str().unwrap_or("-"))
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "transition_run:DISCOVERING",
                "transition_run:SPECIFYING",
                "request_user_decision:-"
            ]
        );
        for (m, i) in messages.iter().zip(0..) {
            assert_eq!(m["expected_revision"].as_i64(), Some(first.revision + i), "{m}");
            assert_eq!(m["causation_id"], json!(first.wake));
            let valid = hoh_core::schema::protocol().validate_def("Message", m)?;
            assert!(valid.is_ok(), "{m}: {valid:?}");
        }
        let decisions = world.rows(&format!(
            "SELECT json_extract(payload_json, '$.kind') AS kind, json_extract(payload_json, '$.to_state') AS \
             to_state, json_extract(payload_json, '$.question') AS question, state FROM decisions \
             WHERE run_id = '{run}' ORDER BY rowid"
        ))?;
        let applied: Vec<&Value> = decisions
            .iter()
            .filter(|d| d["kind"] == "transition_run" && d["state"] == "APPLIED")
            .map(|d| &d["to_state"])
            .collect();
        assert_eq!(applied, [&json!("DISCOVERING"), &json!("SPECIFYING")], "{decisions:?}");
        assert_eq!(
            decisions
                .iter()
                .filter(|d| d["kind"] == "request_user_decision")
                .map(|d| d["question"].clone())
                .collect::<Vec<_>>(),
            [json!(question)],
            "{decisions:?}"
        );
        assert!(team.refused().is_empty(), "{:?}", team.refused());
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    outcome
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_fake_developer_and_verifiers_run_a_round_through_the_product_executor() -> R {
    // The Developer works 2 s, writes 1 MiB of marked stderr noise and commits; QA runs every planned check and reports
    // FAIL in a COMPLETED result (CR-018), the Reviewer PASS: both reports are taken in, CURRENT, with those statuses,
    // in sessions of their own.
    let world = World::new()?;
    world.configure(&world::TEAM, "[budget]\nmax_iterations = 1\n")?;
    let marker = "SMOKE-NOISE-7f3c";
    world.developer(&world::Developer {
        seconds: 2.0,
        stderr_bytes: 1 << 20,
        stderr_marker: marker.to_owned(),
        ..world::Developer::default()
    })?;
    world.verifier(
        "qa",
        &world::Verifier {
            report: "FAIL".to_owned(),
            checks: vec![world::fixture_spec()[0].criteria[0].check_id()],
            ..world::Verifier::default()
        },
    )?;
    let started = Instant::now();
    let (host, run) = adopted_run(&world, "s1").await?;
    let outcome = async {
        let task = planned(&world, &run).await?;
        let attempt = format!("{task}/attempt-1");
        world
            .until(
                "SELECT group_concat(role || ':' || status || ':' || state, ',') FROM (SELECT role, status, state \
                 FROM independent_reports ORDER BY role)",
                "qa:FAIL:CURRENT,reviewer:PASS:CURRENT",
                WAIT,
            )
            .await
            .map_err(|e| {
                format!(
                    "{e}; attempts: {:?}; turns: {:?}",
                    world.rows("SELECT attempt_id, state, failure_reason FROM attempts"),
                    world.log("turns.jsonl")
                )
            })?;
        let round = Instant::now();
        assert_eq!(
            world.query(&format!("SELECT state FROM attempts WHERE attempt_id = '{attempt}'"))?,
            "SETTLED"
        );
        let calls = world.log("calls.jsonl")?;
        assert_eq!(calls.first().map(|c| c["attempt_id"].clone()), Some(json!(attempt)), "{calls:?}");
        let turns = world.log("turns.jsonl")?;
        let at = |event: &str| -> Option<i64> {
            turns
                .iter()
                .find(|t| t["attempt_id"] == json!(attempt) && t["event"] == event)
                .and_then(|t| t["at_ns"].as_i64())
        };
        let worked = at("end").zip(at("start")).map(|(e, s)| e - s).ok_or("no turn")?;
        assert!(worked >= 2_000_000_000, "{worked} ns");
        let stderr = std::fs::read(world::attempt_dir(&world.project(), &attempt).join("stderr.log"))?;
        assert!(stderr.len() >= 1 << 20, "{} bytes", stderr.len());
        assert!(String::from_utf8_lossy(&stderr).starts_with(marker));
        assert!(world.git(&["log", "--format=%s"])?.contains(&format!("fake work {attempt}")));
        let checks = world.log("checks.jsonl")?;
        assert_eq!(
            checks.iter().map(|c| (c["check"].clone(), c["exit"].clone())).collect::<Vec<_>>(),
            [(json!("check-ac-901-01"), json!(0))],
            "{checks:?}"
        );
        // Each report's scope is the in-scope criteria its prompt listed.
        for path in world.rows(
            "SELECT a.path FROM independent_reports r JOIN artifacts a ON a.artifact_id = r.report_artifact_id",
        )? {
            let report: Value = serde_json::from_slice(&std::fs::read(
                world.project().join(path["path"].as_str().ok_or("no path")?),
            )?)?;
            assert_eq!(report["scope"], json!(["AC-901-01"]), "{report}");
        }
        // Each verifier in a session of its own role, none of them the Developer's.
        let sessions = world.rows(
            "SELECT r.role, s.role AS session_role, s.native_id FROM independent_reports r \
             JOIN sessions s ON s.session_id = r.session_id ORDER BY r.role",
        )?;
        let developer = world.query(&format!(
            "SELECT s.native_id FROM attempts a JOIN sessions s ON s.session_id = a.session_id \
             WHERE a.attempt_id = '{attempt}'"
        ))?;
        for s in &sessions {
            assert_eq!(s["role"], s["session_role"], "{sessions:?}");
            assert_ne!(s["native_id"], json!(developer), "{sessions:?}");
        }
        eprintln!(
            "the round's reports after {:?} ({:?} since)",
            started.elapsed(),
            round.elapsed()
        );
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    outcome
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_codex_developers_turn_fails_unauthorized() -> R {
    // The synthesis of hoh-agents' codex_adapter tests: turn/completed failed with codexErrorInfo unauthorized; the
    // attempt ends FAILED for BLOCKED_AUTH, and the fake did no work.
    let world = World::new()?;
    let mut team = world::TEAM.to_vec();
    team[0] = ("commander", "claude");
    team[2] = ("developer", "codex");
    world.configure(&team, "")?;
    world.unauthorized("codex", &["developer"])?;
    let (host, run) = adopted_run(&world, "s1").await?;
    let outcome = async {
        let task = planned(&world, &run).await?;
        world
            .until(
                &format!(
                    "SELECT state || '/' || coalesce(failure_reason, '') FROM attempts \
                     WHERE attempt_id = '{task}/attempt-1' AND state IN ('SETTLED', 'FAILED')"
                ),
                "FAILED/BLOCKED_AUTH",
                WAIT,
            )
            .await?;
        assert!(world.log("calls.jsonl")?.is_empty());
        let turns = world.log("turns.jsonl")?;
        assert!(
            turns
                .iter()
                .any(|t| t["agent"] == "codex-app-server" && t["failure"] == "unauthorized"),
            "{turns:?}"
        );
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    outcome
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_host_the_worlds_hoh_starts_has_the_worlds_environment_and_runs_its_fakes() -> R {
    // `hoh -p --detach` with no host running starts one (CR-010) with the world's environment only; it found the
    // registered fakes without a suite of its own, and its Commander turn is the fake's.
    let world = World::new()?;
    world.commit_project(&world::fixture_spec())?;
    world.register()?;
    world.init_store().await?;
    world.seed_spec()?;
    let started = Instant::now();
    let out = world.hoh(&["-p", "完成fixture目标", "--detach", "--output", "json"])?;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let accepted: Value = serde_json::from_slice(&out.stdout)?;
    let run = accepted["run_id"].as_str().ok_or("no run_id")?.to_owned();
    let hosts = world.hosts()?;
    assert_eq!(hosts.len(), 1, "{hosts:?}");
    let environ = std::fs::read(format!("/proc/{}/environ", hosts[0]))?;
    // Besides what the client itself gives its host (`HOH_HOST_*`: why it was started without a scope of its own) and the
    // limit on its malloc arenas the host gives itself (docs/adr/ADR-016.md, 2026-12-25).
    let mut env: Vec<String> = environ
        .split(|b| *b == 0)
        .filter(|v| !v.is_empty() && !v.starts_with(b"HOH_HOST_"))
        .map(|v| String::from_utf8_lossy(v).into_owned())
        .collect();
    env.sort();
    let own = env.iter().position(|v| v.starts_with("MALLOC_ARENA_MAX="));
    env.remove(own.ok_or("the host has no limit of its own")?);
    let mut want: Vec<String> = world
        .env()
        .iter()
        .map(|(k, v)| format!("{k}={}", v.to_string_lossy()))
        .collect();
    want.sort();
    assert_eq!(env, want, "the host has the world's environment only");
    world.wait(
        &format!("SELECT state FROM runs WHERE run_id = '{run}'"),
        "RUNNING",
        WAIT,
    )?;
    let turns = world.log("turns.jsonl")?;
    assert!(
        turns
            .iter()
            .any(|t| t["role"] == "commander" && t["agent"] == "codex-app-server"),
        "{turns:?}"
    );
    assert_eq!(
        world.query("SELECT count(*) FROM events WHERE kind LIKE 'compat.suite%'")?,
        "0",
        "the registered fakes needed no suite"
    );
    eprintln!("detached run RUNNING after {:?}", started.elapsed());
    world.stop();
    assert!(world.hosts()?.is_empty());
    let left = world.processes()?;
    assert!(left.is_empty(), "{left:?}");
    Ok(())
}

/// LOW21-R-100. `World::processes` takes a process for the world's only by a path component: one of its argv elements
/// is the world's root (as given or canonical) or starts with it and a '/', or its cwd is in the root; never by a
/// substring. A sibling directory `<root>-other` named in a process's argv, or its cwd, is not the world's; a process
/// working in a world directory removed since (its cwd reads `<dir> (deleted)`) still is. A root that cannot be
/// resolved (a symlink loop on its path) is an error for `hosts` and `processes`, never an empty answer.
#[test]
fn low21_r_100_world_processes_match_the_root_by_path_component_and_an_unresolvable_root_is_an_error()
-> R {
    use std::os::unix::process::CommandExt as _;
    use std::path::PathBuf;
    let base = tempfile::Builder::new().prefix("low21-r100-").tempdir()?;
    let real = base.path().join("physical");
    let alias = base.path().join("alias");
    std::fs::create_dir(&real)?;
    std::os::unix::fs::symlink(&real, &alias)?;
    let world = World::in_directory(
        tempfile::Builder::new().prefix("hohw").tempdir_in(&alias)?,
        "p",
    )?;
    let root = world.root().to_path_buf();
    let canon = std::fs::canonicalize(&root)?;
    assert_ne!(canon, root, "the world is reached through the symlink");
    let peer = PathBuf::from(format!("{}-other", canon.display()));
    std::fs::create_dir(&peer)?;
    let removed = canon.join("old");
    std::fs::create_dir(&removed)?;
    // This test's own children, killed and reaped by it whatever the assertions find.
    struct Children(Vec<(&'static str, bool, std::process::Child)>);
    impl Drop for Children {
        fn drop(&mut self) {
            for (_, _, child) in &mut self.0 {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
    let outside = base.path().to_path_buf();
    let cases: [(&str, String, PathBuf, bool); 8] = [
        (
            "a sibling <root>-other in argv",
            peer.join("other-app").display().to_string(),
            peer.clone(),
            false,
        ),
        ("a sibling as cwd", "sleep".into(), peer.clone(), false),
        (
            "the root as given in argv",
            root.join("bin/x").display().to_string(),
            outside.clone(),
            true,
        ),
        (
            "the canonical root in argv",
            canon.join("bin/x").display().to_string(),
            outside.clone(),
            true,
        ),
        (
            "the root itself in argv",
            canon.display().to_string(),
            outside.clone(),
            true,
        ),
        (
            "the root inside an argv element",
            format!("--dir={}/x", canon.display()),
            outside.clone(),
            false,
        ),
        ("cwd in the root", "sleep".into(), world.project(), true),
        (
            "cwd in a world directory removed since",
            "sleep".into(),
            removed.clone(),
            true,
        ),
    ];
    let mut children = Children(Vec::new());
    for (name, arg0, cwd, theirs) in cases {
        let child = std::process::Command::new("/bin/sleep")
            .arg0(&arg0)
            .arg("30")
            .current_dir(cwd)
            .stdin(std::process::Stdio::null())
            .spawn()?;
        let child = shown(child, &[OsStr::new(&arg0), OsStr::new("30")])?;
        children.0.push((name, theirs, child));
    }
    std::fs::remove_dir(&removed)?;
    let mut wrong = Vec::new();
    let removed_cwd = children.0.iter().find(|(_, _, c)| {
        std::fs::read_link(format!("/proc/{}/cwd", c.id()))
            .is_ok_and(|cwd| cwd.ends_with("old (deleted)"))
    });
    if removed_cwd.is_none() {
        wrong.push("no child's cwd reads <root>/old (deleted)".to_owned());
    }
    let listed = world.processes()?;
    for (name, theirs, child) in &children.0 {
        if listed.contains(&child.id()) != *theirs {
            wrong.push(format!(
                "{name}: selected {}, the world's {theirs}",
                !*theirs
            ));
        }
    }
    std::fs::remove_file(&alias)?;
    std::os::unix::fs::symlink(&alias, &alias)?;
    let hosts_on_loop = world.hosts().map(|h| h.len());
    let processes_on_loop = world.processes().map(|p| p.len());
    std::fs::remove_file(&alias)?;
    std::os::unix::fs::symlink(&real, &alias)?;
    if hosts_on_loop.is_ok() {
        wrong.push(format!("hosts() on a symlink loop: {hosts_on_loop:?}"));
    }
    if processes_on_loop.is_ok() {
        wrong.push(format!(
            "processes() on a symlink loop: {processes_on_loop:?}"
        ));
    }
    drop(children);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// This test's own children, killed and reaped by it whatever its assertions find.
struct OwnChildren(Vec<std::process::Child>);

impl Drop for OwnChildren {
    fn drop(&mut self) {
        for child in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// LOW21-R-200 (DC-LOW21-OWN-FRAME O1). A host is the world's by the bytes of its project's canonical path, never by a
/// rendering of them. The world is reached through a UTF-8 symlink to a directory whose name holds a byte that is not
/// UTF-8, so the canonical project path the client gives its host does too. A process whose command line is `hoh
/// __host <that path rendered lossily>` (the same text on display, other bytes) is not one of `World::hosts` and
/// `World::stop` leaves it running; one with the path's exact bytes is selected and stopped by its SIGTERM (LOW21-R-302:
/// its exit signal, not only its end), the stop not waiting out its 10 s. Both are host-shaped command lines of this
/// test's own `yes` processes (`exec -a`), blocked writing to a pipe nobody reads; no `hoh`.
#[test]
fn low21_r_200_a_host_is_the_worlds_by_the_bytes_of_its_canonical_path() -> R {
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
    use std::path::{Path, PathBuf};
    let base = tempfile::Builder::new().prefix("low21-r200-").tempdir()?;
    let real = base.path().join(OsStr::from_bytes(b"physical-\xff"));
    let alias = base.path().join("alias");
    std::fs::create_dir(&real)?;
    std::os::unix::fs::symlink(&real, &alias)?;
    let world = World::in_directory(
        tempfile::Builder::new().prefix("hohw").tempdir_in(&alias)?,
        "p",
    )?;
    let canonical = std::fs::canonicalize(world.project())?;
    let lossy = PathBuf::from(canonical.to_string_lossy().into_owned());
    assert_ne!(
        lossy.as_os_str().as_bytes(),
        canonical.as_os_str().as_bytes(),
        "the lossy rendering has other bytes"
    );
    assert_eq!(
        lossy.display().to_string(),
        canonical.display().to_string(),
        "the two render alike"
    );
    let host_like = |project: &Path| {
        let child = std::process::Command::new("/usr/bin/yes")
            .arg0(world::HOH)
            .arg("__host")
            .arg(project)
            .current_dir(base.path())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()?;
        shown(
            child,
            &[
                OsStr::new(world::HOH),
                OsStr::new("__host"),
                project.as_os_str(),
            ],
        )
    };
    // Dropped before the world (declared after it): never left for the world's stop.
    let mut children = OwnChildren(Vec::new());
    children.0.push(host_like(&lossy)?);
    children.0.push(host_like(&canonical)?);
    let (twin, exact) = (children.0[0].id(), children.0[1].id());
    let mut wrong = Vec::new();
    let hosts = world.hosts()?;
    if hosts.contains(&twin) {
        wrong.push(format!(
            "the lossy twin {twin} is one of the world's hosts {hosts:?}"
        ));
    }
    if !hosts.contains(&exact) {
        wrong.push(format!(
            "the host {exact} with the exact bytes is not one of {hosts:?}"
        ));
    }
    let stopping = Instant::now();
    world.stop();
    let took = stopping.elapsed();
    if children.0[0].try_wait()?.is_some() {
        wrong.push("World::stop stopped the lossy twin".to_owned());
    }
    // LOW21-R-302: ended by World::stop's SIGTERM, never by a SIGKILL after its 10 s; with every host ending on
    // SIGTERM, the stop does not wait those 10 s out.
    match ended_within(&mut children.0[1], Duration::from_secs(5))? {
        None => wrong.push("World::stop left the host with the exact bytes running".to_owned()),
        Some(status) if status.signal() != Some(15) => wrong.push(format!(
            "the host with the exact bytes ended {status}, not by World::stop's SIGTERM"
        )),
        Some(_) => {}
    }
    if took >= Duration::from_secs(5) {
        wrong.push(format!(
            "World::stop took {took:?} with its one host ending on SIGTERM"
        ));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// `child`'s exit status once it has ended, waiting at most `bound`; none when it is still running then.
fn ended_within(
    child: &mut std::process::Child,
    bound: Duration,
) -> R<Option<std::process::ExitStatus>> {
    let end = Instant::now() + bound;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= end {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// `child`, just started with the command line `argv`, once `/proc` shows exactly that. `spawn` returns while the kernel
/// is still setting the new program up: until it has, `/proc/<pid>/cmdline` is empty (seen up to 53 ms with the CPUs
/// taken) or still the parent's, and a listing by command line misses the process (FLAKE-139, M4CIF-R-102). A child
/// that never shows it is killed and waited for (M4CIF-R-103).
fn shown(child: std::process::Child, argv: &[&OsStr]) -> R<std::process::Child> {
    shown_within(child, argv, Duration::from_secs(10))
}

/// [`shown`], waiting at most `bound`.
fn shown_within(
    mut child: std::process::Child,
    argv: &[&OsStr],
    bound: Duration,
) -> R<std::process::Child> {
    use std::os::unix::ffi::OsStrExt as _;
    let mut wanted = Vec::new();
    for arg in argv {
        wanted.extend_from_slice(arg.as_bytes());
        wanted.push(0);
    }
    let end = Instant::now() + bound;
    let wrong = loop {
        match std::fs::read(format!("/proc/{}/cmdline", child.id())) {
            Ok(line) if line == wanted => return Ok(child),
            Ok(line) if Instant::now() >= end => {
                break format!("its command line is {:?}", String::from_utf8_lossy(&line));
            }
            Ok(_) => std::thread::sleep(Duration::from_millis(1)),
            Err(e) => break e.to_string(),
        }
    };
    let _ = child.kill();
    child.wait()?;
    Err(format!("process {}, just started: {wrong}", child.id()).into())
}

/// M4CIF-R-102, -103: a process that shows another command line than its own is not taken as ready, and is ended.
#[test]
fn m4cif_r103_a_child_that_never_shows_its_command_line_is_ended() -> R {
    let child = std::process::Command::new("/bin/sleep")
        .arg("30")
        .stdin(std::process::Stdio::null())
        .spawn()?;
    let pid = child.id();
    let argv = [OsStr::new("/bin/sleep"), OsStr::new("31")];
    let got = shown_within(child, &argv, Duration::from_millis(100));
    let said = got
        .err()
        .ok_or("another command line was taken")?
        .to_string();
    assert!(said.contains("sleep\\030"), "{said}");
    assert_eq!(
        hoh_agents::identity::start_id(pid)?,
        None,
        "the child was not ended"
    );
    Ok(())
}

/// A world reached through a UTF-8 symlink to a directory whose name holds a byte that is not UTF-8 (as in
/// LOW21-R-200): its project's canonical path, that path rendered lossily (other bytes, the same text on display), and
/// the world's canonical directory rendered lossily, made as a directory of its own (the twin of the world's).
struct BytesWorld {
    world: World,
    canonical: std::path::PathBuf,
    lossy: std::path::PathBuf,
    twin_root: std::path::PathBuf,
    /// Dropped after the world: the world's directory is under it.
    base: tempfile::TempDir,
}

fn bytes_world(prefix: &str) -> R<BytesWorld> {
    use std::os::unix::ffi::OsStrExt as _;
    let base = tempfile::Builder::new().prefix(prefix).tempdir()?;
    let real = base.path().join(OsStr::from_bytes(b"physical-\xff"));
    let alias = base.path().join("alias");
    std::fs::create_dir(&real)?;
    std::os::unix::fs::symlink(&real, &alias)?;
    let world = World::in_directory(
        tempfile::Builder::new().prefix("hohw").tempdir_in(&alias)?,
        "p",
    )?;
    let canonical = std::fs::canonicalize(world.project())?;
    let lossy = std::path::PathBuf::from(canonical.to_string_lossy().into_owned());
    let twin_root = std::path::PathBuf::from(
        std::fs::canonicalize(world.root())?
            .to_string_lossy()
            .into_owned(),
    );
    assert_ne!(lossy, canonical, "the lossy rendering has other bytes");
    std::fs::create_dir_all(&twin_root)?;
    Ok(BytesWorld {
        world,
        canonical,
        lossy,
        twin_root,
        base,
    })
}

/// A `yes` of this test with the command line `hoh __host <project>`, blocked writing to a pipe nobody reads; it ends
/// on SIGTERM.
fn yes_host(project: &std::path::Path, cwd: &std::path::Path) -> R<std::process::Child> {
    yes_with(
        &[
            OsStr::new(world::HOH),
            OsStr::new("__host"),
            project.as_os_str(),
        ],
        cwd,
    )
}

/// A `yes` of this test whose command line is `argv` (its argv[0] the first), blocked writing to a pipe nobody reads;
/// it ends on SIGTERM.
fn yes_with(argv: &[&OsStr], cwd: &std::path::Path) -> R<std::process::Child> {
    use std::os::unix::process::CommandExt as _;
    let (arg0, args) = argv.split_first().ok_or("a command line")?;
    let child = std::process::Command::new("/usr/bin/yes")
        .arg0(arg0)
        .args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    shown(child, argv)
}

/// A Python program of this test with the command line `hoh __host <project>`: Python runs `cwd/__host`, which is
/// `script` (its SIGTERM handling); pushed to `children` and returned once the script has run (it writes
/// `cwd/ready`). It ends by itself after 60 s.
fn python_host(
    children: &mut OwnChildren,
    project: &std::path::Path,
    cwd: &std::path::Path,
    script: &str,
) -> R<u32> {
    use std::os::unix::process::CommandExt as _;
    std::fs::create_dir_all(cwd)?;
    std::fs::write(
        cwd.join("__host"),
        format!("{script}\nopen('ready', 'w').close()\nimport time\ntime.sleep(60)\n"),
    )?;
    children.0.push(
        std::process::Command::new("/usr/bin/python3")
            .arg0(world::HOH)
            .arg("__host")
            .arg(project)
            .current_dir(cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()?,
    );
    let pid = children
        .0
        .last()
        .map(std::process::Child::id)
        .ok_or("spawned")?;
    let end = Instant::now() + Duration::from_secs(10);
    while !cwd.join("ready").exists() {
        if Instant::now() > end {
            return Err(format!("{} did not start within 10 s", cwd.display()).into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(pid)
}

/// A host's SIGTERM handling: it ends 0.3 s after SIGTERM with its own status 0.
const GRACEFUL: &str = "import signal, sys, time
def stop(*_):
    time.sleep(0.3)
    sys.exit(0)
signal.signal(signal.SIGTERM, stop)";

/// A host's SIGTERM handling: it ignores SIGTERM.
const STUBBORN: &str = "import signal
signal.signal(signal.SIGTERM, signal.SIG_IGN)";

/// How long `stop` took. A watchdog SIGKILLs each of `stubborn` (pid, start time; processes of this test that ignore
/// SIGTERM) if `stop` has not returned after `bound`, which ends any wait for them: a stop that would wait forever
/// returns late.
fn timed_stop(stop: impl FnOnce(), stubborn: Vec<(u32, String)>, bound: Duration) -> R<Duration> {
    let (done, finished) = std::sync::mpsc::channel::<()>();
    let watchdog = std::thread::spawn(move || {
        if finished.recv_timeout(bound).is_err() {
            for (pid, start) in &stubborn {
                let _ = hoh_agents::identity::signal_if_same(
                    *pid,
                    start,
                    rustix::process::Signal::KILL,
                );
            }
        }
    });
    let started = Instant::now();
    stop();
    let took = started.elapsed();
    let _ = done.send(());
    watchdog.join().map_err(|_| "the watchdog panicked")?;
    Ok(took)
}

/// The stop policy (LOW21-R-411): the SIGKILL of a host that ignores SIGTERM comes 10 s after its SIGTERM, not before.
const STOP_POLICY: Duration = Duration::from_secs(10);

/// How much later than [`STOP_POLICY`] such a SIGKILL may land (the listings of /proc, the stop's 50 ms pauses): under
/// 1 s, so a stop that waits 1 s longer fails. Not the watchdog's bound ([`timed_stop`]), which only ends a stop that
/// would never return.
const KILL_TOLERANCE: Duration = Duration::from_millis(750);

type DeathWatch = std::thread::JoinHandle<rustix::io::Result<Option<Instant>>>;

fn poll_death(
    bound: Duration,
    mut poll: impl FnMut(Duration) -> rustix::io::Result<usize>,
) -> rustix::io::Result<Option<Instant>> {
    let deadline = Instant::now() + bound;
    loop {
        match poll(deadline.saturating_duration_since(Instant::now())) {
            Ok(0) => return Ok(None),
            Ok(_) => return Ok(Some(Instant::now())),
            Err(rustix::io::Errno::INTR) if Instant::now() < deadline => continue,
            Err(error) => return Err(error),
        }
    }
}

#[test]
fn death_watch_retries_only_interruptions_and_preserves_errors() {
    use rustix::io::Errno;
    let mut calls = [Err(Errno::INTR), Ok(1)].into_iter();
    let ended = poll_death(WAIT, |_| calls.next().expect("unexpected extra poll"));
    assert!(
        matches!(ended, Ok(Some(_))),
        "interrupted pidfd poll: {ended:?}"
    );
    assert_eq!(poll_death(WAIT, |_| Err(Errno::BADF)), Err(Errno::BADF));
    assert_eq!(poll_death(WAIT, |_| Ok(0)), Ok(None));
    let mut expired = [Err(Errno::INTR)].into_iter();
    assert_eq!(
        poll_death(Duration::ZERO, |_| expired
            .next()
            .expect("retried past deadline")),
        Err(Errno::INTR)
    );
}

/// A thread that waits (at most `bound`) for process `pid` (a child of this test) to end, on its pidfd: the instant it
/// saw it end, `None` on a poll timeout. An interrupted poll only gets the time left. Keep any other error.
fn death_watch(pid: u32, bound: Duration) -> R<DeathWatch> {
    use rustix::event::{PollFd, PollFlags, Timespec};
    let raw = rustix::process::Pid::from_raw(i32::try_from(pid)?).ok_or("a pid")?;
    let fd = rustix::process::pidfd_open(raw, rustix::process::PidfdFlags::empty())?;
    Ok(std::thread::spawn(move || {
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        poll_death(bound, |remaining| {
            let wait = Timespec::try_from(remaining).map_err(|_| rustix::io::Errno::OVERFLOW)?;
            let n = rustix::event::poll(&mut fds, Some(&wait))?;
            if n != 0 && !fds[0].revents().intersects(PollFlags::IN | PollFlags::HUP) {
                return Err(rustix::io::Errno::IO);
            }
            Ok(n)
        })
    }))
}

/// What is wrong with when the stop path signalled each watched `stubborn` host (`pid`) and when it ended
/// ([`death_watch`]), each counted from the instant its own SIGTERM was sent (`sent`, [`world::record_stop_signals`]:
/// the send boundary, not the stop's entry; LOW21-R-504): one SIGTERM each, its first SIGKILL sent and its end both in
/// [`STOP_POLICY`] .. [`STOP_POLICY`] + [`KILL_TOLERANCE`] after that SIGTERM.
fn killed_on_time(
    watches: Vec<(&str, u32, DeathWatch)>,
    sent: &[world::SentSignal],
) -> R<Vec<String>> {
    use rustix::process::Signal;
    let mut wrong = Vec::new();
    let mut within = |name: &str, what: &str, after: Duration| {
        if after < STOP_POLICY || after > STOP_POLICY + KILL_TOLERANCE {
            wrong.push(format!(
                "{name}: {what} {after:?} after its SIGTERM was sent, not in {STOP_POLICY:?} + {KILL_TOLERANCE:?}"
            ));
        }
    };
    let mut missing = Vec::new();
    for (name, pid, watch) in watches {
        let ended = watch.join().map_err(|_| "a death watch panicked")?;
        let terms: Vec<Instant> = sent
            .iter()
            .filter(|s| s.0 == pid && s.2 == Signal::TERM)
            .map(|s| s.3)
            .collect();
        let &[term] = &terms[..] else {
            missing.push(format!("{name}: {} SIGTERMs sent, not one", terms.len()));
            continue;
        };
        match sent.iter().find(|s| s.0 == pid && s.2 == Signal::KILL) {
            Some(kill) => within(
                name,
                "its SIGKILL was sent",
                kill.3.saturating_duration_since(term),
            ),
            None => missing.push(format!("{name}: no SIGKILL sent")),
        }
        match ended {
            Ok(Some(at)) => within(name, "it ended", at.saturating_duration_since(term)),
            Ok(None) => missing.push(format!("{name} (pid {pid}): pidfd poll timed out")),
            Err(error) => missing.push(format!("{name} (pid {pid}): pidfd poll failed: {error}")),
        }
    }
    wrong.extend(missing);
    Ok(wrong)
}

/// What each of `children` (named) did by `bound` after a stop, against what it should have: `Some(Ok(signal))` ended
/// by that signal, `Some(Err(code))` ended with that status, `None` still running.
fn ends(
    children: &mut OwnChildren,
    wanted: &[(&str, Option<Result<i32, i32>>)],
    bound: Duration,
) -> R<Vec<String>> {
    use std::os::unix::process::ExitStatusExt as _;
    let mut wrong = Vec::new();
    for (child, (name, want)) in children.0.iter_mut().zip(wanted) {
        let got = match want {
            Some(_) => ended_within(child, bound)?,
            None => child.try_wait()?,
        }
        .map(|status| status.signal().ok_or(status.code().unwrap_or(-1)));
        if got != *want {
            wrong.push(format!("{name}: {got:?}, not {want:?}"));
        }
    }
    Ok(wrong)
}

/// DC-LOW21-MUT, `World::stop` on the bytes (O1): its hosts get SIGTERM by pid and start time, it waits for them at
/// most 10 s, then SIGKILLs every process of the world left. Under a directory whose name is not UTF-8 (as in
/// LOW21-R-200): a host that ends on SIGTERM (`yes`), one that ends 0.3 s after it with its own status 0, and TWO that
/// ignore it (LOW21-R-411: each SIGKILLed no earlier than the 10 s policy deadline and no later than the deadline plus
/// [`KILL_TOLERANCE`], counted from its own SIGTERM as sent: LOW21-R-504, [`killed_on_time`]), all with the exact bytes
/// of `hoh __host <canonical project>`, and two processes working in the
/// project (SIGKILLed: four processes for the SIGKILL rounds); the lossy twin host, and a process working in the twin
/// of the world's directory, are left running. A watchdog SIGKILLs the stubborn hosts at 40 s, so a stop that would
/// wait forever returns late.
#[test]
fn low21_mut_world_stop_terms_its_hosts_waits_at_most_ten_seconds_and_kills_the_rest() -> R {
    assert_eq!(world::STOP_DEADLINE, STOP_POLICY, "the stop's deadline");
    let bytes = bytes_world("low21-mut-stop-")?;
    let outside = bytes.base.path();
    let mut children = OwnChildren(Vec::new());
    children.0.push(yes_host(&bytes.canonical, outside)?);
    python_host(
        &mut children,
        &bytes.canonical,
        &outside.join("graceful"),
        GRACEFUL,
    )?;
    let mut stubborn = Vec::new();
    for name in ["stubborn", "stubborn2"] {
        let pid = python_host(
            &mut children,
            &bytes.canonical,
            &outside.join(name),
            STUBBORN,
        )?;
        let start = hoh_agents::identity::start_id(pid)?.ok_or("the stubborn host is running")?;
        stubborn.push((pid, start));
    }
    for cwd in [
        bytes.world.project(),
        bytes.world.project(),
        bytes.twin_root.clone(),
    ] {
        children.0.push(
            std::process::Command::new("/bin/sleep")
                .arg("60")
                .current_dir(cwd)
                .stdin(std::process::Stdio::null())
                .spawn()?,
        );
    }
    children.0.push(yes_host(&bytes.lossy, outside)?);
    let watches = vec![
        (
            "the first host that ignores SIGTERM",
            stubborn[0].0,
            death_watch(stubborn[0].0, Duration::from_secs(60))?,
        ),
        (
            "the second host that ignores SIGTERM",
            stubborn[1].0,
            death_watch(stubborn[1].0, Duration::from_secs(60))?,
        ),
    ];
    let recorded = world::record_stop_signals();
    let took = timed_stop(|| bytes.world.stop(), stubborn, Duration::from_secs(40))?;
    let sent = recorded.sent();
    drop(recorded);
    let mut wrong = killed_on_time(watches, &sent)?;
    wrong.extend(ends(
        &mut children,
        &[
            ("the host that ends on SIGTERM", Some(Ok(15))),
            ("the host that ends 0.3 s after SIGTERM", Some(Err(0))),
            ("the first host that ignores SIGTERM", Some(Ok(9))),
            ("the second host that ignores SIGTERM", Some(Ok(9))),
            ("a process working in the project", Some(Ok(9))),
            ("another process working in the project", Some(Ok(9))),
            ("a process working in the twin directory", None),
            ("the lossy twin host", None),
        ],
        Duration::from_secs(5),
    )?);
    if took < STOP_POLICY || took >= Duration::from_secs(30) {
        wrong.push(format!("World::stop took {took:?}, not its 10 s bound"));
    }
    drop(children);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// `line` with its byte at `at` (from the end when negative) replaced: a command line one byte off another.
fn one_byte_off(line: &[u8], at: isize) -> Vec<u8> {
    let mut off = line.to_vec();
    let at = if at < 0 {
        off.len() - at.unsigned_abs()
    } else {
        at.unsigned_abs()
    };
    off[at] = if off[at] == b'X' { b'Y' } else { b'X' };
    off
}

/// DC-LOW21-MUT, ATTACH-106's [`HostStopGuard`] on its own: dropped, it sends SIGTERM to the processes with its
/// command line's exact bytes whose command line, read again between two reads of the start time, is those bytes too,
/// by pid and start time, waits for the listed ones at most 10 s and SIGKILLs those of them it claims again; nothing is
/// reported. First with every claimed host ending on SIGTERM (it returns at once): the lossy twin host, and hosts whose
/// command lines are one byte off (LOW21-R-409, C3: argv[0]'s first byte, the project path's last byte) or the exact
/// bytes followed by another argument, are never listed and are left running. Then with TWO hosts that ignore SIGTERM
/// (LOW21-R-411: each SIGKILLed no earlier than the 10 s policy deadline and no later than the deadline plus
/// [`KILL_TOLERANCE`], counted from its own SIGTERM as sent: LOW21-R-504, [`killed_on_time`]; a watchdog SIGKILLs them
/// at 40 s, so a guard that would wait forever returns late), and four hosts with the exact bytes whose command line,
/// read again, is one byte off (its first, its last), the exact bytes followed by another argument, or the lossy
/// rendering of the project (given by the guard's `recheck`): those four are never claimed, never signalled. A read
/// again that fails (LOW21-R-503, `PermissionDenied` from `recheck`) is no claim either: a host whose command line
/// cannot be read again is never signalled; one that ignores SIGTERM and whose command line can be read again for its
/// SIGTERM but not for its SIGKILL gets the SIGTERM only and is left running.
#[test]
fn low21_mut_attach_106s_stop_guard_terms_the_exact_hosts_and_kills_what_ignores_it() -> R {
    use std::os::unix::ffi::OsStrExt as _;
    assert_eq!(world::STOP_DEADLINE, STOP_POLICY, "the guard's deadline");
    let bytes = bytes_world("low21-mut-guard-")?;
    let outside = bytes.base.path();
    let wanted = bytes.world.host_command_line()?;
    let first_off = one_byte_off(world::HOH.as_bytes(), 0);
    let last_off = one_byte_off(bytes.canonical.as_os_str().as_bytes(), -1);
    let mut quick = OwnChildren(vec![
        yes_host(&bytes.canonical, outside)?,
        yes_host(&bytes.lossy, outside)?,
        yes_with(
            &[
                OsStr::from_bytes(&first_off),
                OsStr::new("__host"),
                bytes.canonical.as_os_str(),
            ],
            outside,
        )?,
        yes_host(std::path::Path::new(OsStr::from_bytes(&last_off)), outside)?,
        yes_with(
            &[
                OsStr::new(world::HOH),
                OsStr::new("__host"),
                bytes.canonical.as_os_str(),
                OsStr::new("extra"),
            ],
            outside,
        )?,
    ]);
    let started = Instant::now();
    drop(HostStopGuard::new(wanted.clone()));
    let took = started.elapsed();
    let mut wrong = ends(
        &mut quick,
        &[
            ("the host that ends on SIGTERM", Some(Ok(15))),
            ("the lossy twin host", None),
            ("a host whose argv[0] is one byte off", None),
            ("a host whose project path is one byte off", None),
            ("a host with an argument more", None),
        ],
        Duration::from_secs(5),
    )?;
    if took >= Duration::from_secs(5) {
        wrong.push(format!(
            "the guard took {took:?} with its one host ending on SIGTERM"
        ));
    }
    drop(quick);
    let mut children = OwnChildren(vec![yes_host(&bytes.canonical, outside)?]);
    python_host(
        &mut children,
        &bytes.canonical,
        &outside.join("graceful"),
        GRACEFUL,
    )?;
    let mut stubborn = Vec::new();
    for name in ["stubborn", "stubborn2"] {
        let pid = python_host(
            &mut children,
            &bytes.canonical,
            &outside.join(name),
            STUBBORN,
        )?;
        let start = hoh_agents::identity::start_id(pid)?.ok_or("the stubborn host is running")?;
        stubborn.push((pid, start));
    }
    let mut lossy_line = world::HOH.as_bytes().to_vec();
    lossy_line.extend_from_slice(b"\0__host\0");
    lossy_line.extend_from_slice(bytes.lossy.as_os_str().as_bytes());
    lossy_line.push(0);
    let mut extra = wanted.clone();
    extra.extend_from_slice(b"extra\0");
    /// What the guard's `recheck` answers for a host of this test (others: its command line read).
    enum Again {
        /// These bytes.
        Bytes(Vec<u8>),
        /// `PermissionDenied`, every time.
        Unreadable,
        /// These bytes at the first read (the SIGTERM's claim), `PermissionDenied` after it.
        FirstOnly(Vec<u8>),
    }
    let mut answers = std::collections::HashMap::new();
    for answer in [
        one_byte_off(&wanted, 0),
        one_byte_off(&wanted, -1),
        extra,
        lossy_line,
    ] {
        let host = yes_host(&bytes.canonical, outside)?;
        answers.insert(host.id(), Again::Bytes(answer));
        children.0.push(host);
    }
    children.0.push(yes_host(&bytes.lossy, outside)?);
    let unreadable = yes_host(&bytes.canonical, outside)?;
    let unreadable_pid = unreadable.id();
    answers.insert(unreadable_pid, Again::Unreadable);
    children.0.push(unreadable);
    let late = python_host(
        &mut children,
        &bytes.canonical,
        &outside.join("stubborn3"),
        STUBBORN,
    )?;
    answers.insert(late, Again::FirstOnly(wanted.clone()));
    let watches = vec![
        (
            "the first host that ignores SIGTERM",
            stubborn[0].0,
            death_watch(stubborn[0].0, Duration::from_secs(60))?,
        ),
        (
            "the second host that ignores SIGTERM",
            stubborn[1].0,
            death_watch(stubborn[1].0, Duration::from_secs(60))?,
        ),
    ];
    let reads = std::cell::RefCell::new(std::collections::HashMap::<u32, u32>::new());
    let recheck: Box<dyn Fn(u32) -> std::io::Result<Vec<u8>>> = Box::new(move |pid| {
        let read = {
            let mut reads = reads.borrow_mut();
            let n = reads.entry(pid).or_insert(0);
            *n += 1;
            *n
        };
        let denied = || std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        match answers.get(&pid) {
            None => std::fs::read(format!("/proc/{pid}/cmdline")),
            Some(Again::Bytes(answer)) => Ok(answer.clone()),
            Some(Again::Unreadable) => Err(denied()),
            Some(Again::FirstOnly(answer)) if read == 1 => Ok(answer.clone()),
            Some(Again::FirstOnly(_)) => Err(denied()),
        }
    });
    let guard = HostStopGuard::with_recheck(wanted.clone(), recheck);
    let recorded = world::record_stop_signals();
    let took = timed_stop(|| drop(guard), stubborn, Duration::from_secs(40))?;
    let sent = recorded.sent();
    drop(recorded);
    wrong.extend(killed_on_time(watches, &sent)?);
    let signals_to = |pid: u32| -> Vec<rustix::process::Signal> {
        sent.iter().filter(|s| s.0 == pid).map(|s| s.2).collect()
    };
    if !signals_to(unreadable_pid).is_empty() {
        wrong.push(format!(
            "a host whose command line cannot be read again was signalled: {:?}",
            signals_to(unreadable_pid)
        ));
    }
    if signals_to(late) != [rustix::process::Signal::TERM] {
        wrong.push(format!(
            "a host whose command line cannot be read again for its SIGKILL: {:?}, not SIGTERM only",
            signals_to(late)
        ));
    }
    wrong.extend(ends(
        &mut children,
        &[
            ("the host that ends on SIGTERM", Some(Ok(15))),
            ("the host that ends 0.3 s after SIGTERM", Some(Err(0))),
            ("the first host that ignores SIGTERM", Some(Ok(9))),
            ("the second host that ignores SIGTERM", Some(Ok(9))),
            ("a host read again one byte off at its first byte", None),
            ("a host read again one byte off at its last byte", None),
            ("a host read again with an argument more", None),
            ("a host read again as the lossy project", None),
            ("the lossy twin host", None),
            ("a host whose command line cannot be read again", None),
            (
                "a host ignoring SIGTERM whose command line cannot be read again for its SIGKILL",
                None,
            ),
        ],
        Duration::from_secs(5),
    )?);
    if took < STOP_POLICY || took >= Duration::from_secs(30) {
        wrong.push(format!("the guard took {took:?}, not its 10 s bound"));
    }
    drop(children);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// LOW21-R-203. The path-component rule of `World::processes` holds for every argv element, not only the first: a
/// process (argv[0] `/usr/bin/python3`, cwd outside the world) is the world's when a LATER element is the root, as given
/// or canonical, or starts with it and a '/'; it is not when a later element names the sibling `<root>-other` or holds
/// the root inside a longer string (`--dir=<root>/x`).
#[test]
fn low21_r_203_a_later_argv_element_names_the_world_by_path_component() -> R {
    use std::ffi::OsString;
    let base = tempfile::Builder::new().prefix("low21-r203-").tempdir()?;
    let real = base.path().join("physical");
    let alias = base.path().join("alias");
    std::fs::create_dir(&real)?;
    std::os::unix::fs::symlink(&real, &alias)?;
    let world = World::in_directory(
        tempfile::Builder::new().prefix("hohw").tempdir_in(&alias)?,
        "p",
    )?;
    let root = world.root().to_path_buf();
    let canon = std::fs::canonicalize(&root)?;
    assert_ne!(canon, root, "the world is reached through the symlink");
    let mut peer = canon.clone().into_os_string();
    peer.push("-other");
    let mut peer_file = peer.clone();
    peer_file.push("/x");
    let mut inside = OsString::from("--dir=");
    inside.push(canon.join("x"));
    let cases: [(&str, OsString, bool); 5] = [
        ("the root as given", root.clone().into_os_string(), true),
        (
            "a file under the canonical root",
            canon.join("bin/x").into_os_string(),
            true,
        ),
        ("the sibling <root>-other", peer, false),
        ("a file under the sibling", peer_file, false),
        ("the root inside a longer element", inside, false),
    ];
    let mut children = OwnChildren(Vec::new());
    let mut theirs = Vec::new();
    for (name, element, world_s) in cases {
        children.0.push(
            std::process::Command::new("/usr/bin/python3")
                .args(["-c", "import time; time.sleep(30)"])
                .arg(element)
                .current_dir(base.path())
                .stdin(std::process::Stdio::null())
                .spawn()?,
        );
        theirs.push((name, world_s));
    }
    let listed = world.processes()?;
    let wrong: Vec<String> = children
        .0
        .iter()
        .zip(&theirs)
        .filter(|(child, (_, world_s))| listed.contains(&child.id()) != *world_s)
        .map(|(_, (name, world_s))| {
            format!(
                "{name} as a later argv element: the world's {world_s}, selected {}",
                !world_s
            )
        })
        .collect();
    drop(children);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// LOW21-R-101. A claim about a process (its argv or cwd names the world) counts only for the process it was made of:
/// `world::bound_claim` reads the start time, then looks, then reads the start time again, and drops the entry when
/// the two differ (the pid ended and was taken by another meanwhile) or the second finds none. The start times are
/// injected here; `World::stop` and this file's stop guard use the same function with the kernel's.
#[test]
fn low21_r_101_a_claim_counts_only_for_the_start_time_read_before_and_after_it() -> R {
    use std::cell::RefCell;
    struct Case {
        name: &'static str,
        starts: Vec<Option<&'static str>>,
        claim: bool,
        order: Vec<&'static str>,
        want: Option<&'static str>,
    }
    let three = vec!["start", "claim", "start"];
    let cases = [
        Case {
            name: "the pid taken by another between the reads",
            starts: vec![Some("100"), Some("200")],
            claim: true,
            order: three.clone(),
            want: None,
        },
        Case {
            name: "gone at the second read",
            starts: vec![Some("100"), None],
            claim: true,
            order: three.clone(),
            want: None,
        },
        Case {
            name: "the same process throughout",
            starts: vec![Some("100"), Some("100")],
            claim: true,
            order: three.clone(),
            want: Some("100"),
        },
        Case {
            name: "not claimed",
            starts: vec![Some("100")],
            claim: false,
            order: vec!["start", "claim"],
            want: None,
        },
        Case {
            name: "gone at the first read",
            starts: vec![None],
            claim: true,
            order: vec!["start"],
            want: None,
        },
    ];
    for Case {
        name: case,
        starts,
        claim,
        order,
        want,
    } in cases
    {
        let calls = RefCell::new(Vec::new());
        let mut starts = starts.into_iter();
        let got = world::bound_claim(
            4242,
            &mut |pid| {
                assert_eq!(pid, 4242);
                calls.borrow_mut().push("start");
                Ok(starts.next().flatten().map(str::to_owned))
            },
            &mut |pid| {
                assert_eq!(pid, 4242);
                calls.borrow_mut().push("claim");
                claim
            },
        )?;
        assert_eq!(*calls.borrow(), order, "{case}: the read order");
        assert_eq!(got.as_deref(), want, "{case}");
    }
    Ok(())
}

/// LOW21-R-406, R-408 (C4, inventory WO-14, WO-15: `world::kill_rounds`, the SIGKILL rounds of `World::stop`). The rounds
/// end at the first listing that is empty (a process listed only after it is never signalled), go on while each
/// listing finds more (at most 3 rounds, so a fourth listing is never made), signal every process of a listing with its
/// start time, and end with the error of a listing that fails, the kills of the rounds before it done.
#[test]
fn low21_r_406_the_kill_rounds_end_on_an_empty_listing_and_go_on_while_one_finds_more() -> R {
    type Listing = R<Vec<(u32, String)>>;
    let run = |lists: Vec<Listing>| {
        let mut lists = lists.into_iter();
        let mut listings = 0;
        let mut killed = Vec::new();
        let out = world::kill_rounds(
            &mut || {
                listings += 1;
                lists.next().unwrap_or_else(|| Ok(Vec::new()))
            },
            &mut |pid, start| killed.push((pid, start.to_owned())),
        );
        (out.map_err(|e| e.to_string()), listings, killed)
    };
    let one = |pid: u32| Ok(vec![(pid, format!("t{pid}"))]);
    let killed = |pids: &[u32]| -> Vec<(u32, String)> {
        pids.iter().map(|pid| (*pid, format!("t{pid}"))).collect()
    };
    assert_eq!(
        run(vec![Ok(Vec::new()), one(7)]),
        (Ok(()), 1, Vec::new()),
        "an empty first listing"
    );
    assert_eq!(
        run(vec![one(1), one(2), one(3), one(4)]),
        (Ok(()), 3, killed(&[1, 2, 3])),
        "a listing that finds more each round"
    );
    assert_eq!(
        run(vec![
            Ok(vec![(1, "t1".into()), (2, "t2".into())]),
            Ok(Vec::new())
        ]),
        (Ok(()), 2, killed(&[1, 2])),
        "two in one listing"
    );
    assert_eq!(
        run(vec![one(1), Err("the listing failed".into()), one(3)]),
        (Err("the listing failed".to_owned()), 2, killed(&[1])),
        "a listing that fails"
    );
    Ok(())
}

/// LOW21-R-406 (C4, inventory WO-25). `World::processes` never lists this process, even working in the world: run in a
/// process of its own ([`child_low21_r_406_world_processes_skip_this_process_working_in_the_world`]), which works in
/// the world's directory while it lists.
#[test]
fn low21_r_406_world_processes_never_list_this_process_working_in_the_world() -> R {
    in_own_process("child_low21_r_406_world_processes_skip_this_process_working_in_the_world")
}

/// [`low21_r_406_world_processes_never_list_this_process_working_in_the_world`] in its own process: its working
/// directory is the world's while `World::processes` lists, and back before anything else.
#[test]
#[ignore = "run in a process of its own by low21_r_406_world_processes_never_list_this_process_working_in_the_world"]
fn child_low21_r_406_world_processes_skip_this_process_working_in_the_world() -> R {
    const NAME: &str = "child_low21_r_406_world_processes_skip_this_process_working_in_the_world";
    if !own_process_of(NAME) {
        return Ok(());
    }
    eprintln!("{NAME}: ran");
    let world = World::new()?;
    let back = std::env::current_dir()?;
    std::env::set_current_dir(world.root())?;
    let here = std::fs::read_link("/proc/self/cwd");
    let listed = world.processes();
    std::env::set_current_dir(&back)?;
    assert_eq!(
        here?,
        std::fs::canonicalize(world.root())?,
        "this process worked in the world while it listed"
    );
    let listed = listed?;
    assert!(
        !listed.contains(&std::process::id()),
        "World::processes listed this process: {listed:?}"
    );
    Ok(())
}

/// LOW21-R-507 (C1, C2). `World::stop` whose first listing fails (the world's project cannot be resolved: renamed away)
/// reports it on stderr as one line naming the world's directory, the stage ("its hosts") and the cause, and stops
/// there: no signal sent, no wait, no SIGKILL round (a process working in the world's directory is left running). Run in
/// a process of its own ([`child_low21_r_507_world_stop_reports_a_first_listing_that_fails`]), whose stderr this reads.
#[test]
fn low21_r_507_world_stop_reports_a_first_listing_that_fails_and_stops_there() -> R {
    let said =
        own_process_output("child_low21_r_507_world_stop_reports_a_first_listing_that_fails")?;
    let field = |key: &str| said.lines().find_map(|line| line.strip_prefix(key));
    let root = field("low21-r507 root=").ok_or("the child named its world")?;
    let cause = field("low21-r507 cause=").ok_or("the child named the cause")?;
    let reports: Vec<&str> = said
        .lines()
        .filter(|line| line.starts_with("World::stop "))
        .collect();
    assert_eq!(
        reports,
        [format!(
            "World::stop {root}: listing its hosts failed, stopping nothing more: {cause}"
        )],
        "the stop's report:\n{said}"
    );
    assert!(
        cause.starts_with(&format!(
            "the world's project {root}/p has no canonical path: "
        )),
        "the cause names the project: {cause}"
    );
    Ok(())
}

/// [`low21_r_507_world_stop_reports_a_first_listing_that_fails_and_stops_there`] in its own process: a process works in
/// the world's directory, the project is renamed away, `World::stop` runs with its signals recorded
/// ([`world::record_stop_signals`]), the project is put back; it says the world's directory and the error
/// `World::hosts` gave meanwhile.
#[test]
#[ignore = "run in a process of its own by low21_r_507_world_stop_reports_a_first_listing_that_fails_and_stops_there"]
fn child_low21_r_507_world_stop_reports_a_first_listing_that_fails() -> R {
    const NAME: &str = "child_low21_r_507_world_stop_reports_a_first_listing_that_fails";
    if !own_process_of(NAME) {
        return Ok(());
    }
    eprintln!("{NAME}: ran");
    let world = World::new()?;
    let mut worker = OwnChildren(vec![
        std::process::Command::new("/bin/sleep")
            .arg("60")
            .current_dir(world.root())
            .stdin(std::process::Stdio::null())
            .spawn()?,
    ]);
    let moved = world.root().join("moved");
    std::fs::rename(world.project(), &moved)?;
    let cause = world.hosts().err().map(|e| e.to_string());
    let recorded = world::record_stop_signals();
    let started = Instant::now();
    world.stop();
    let took = started.elapsed();
    let sent = recorded.sent();
    drop(recorded);
    let running = worker.0[0].try_wait()?.is_none();
    std::fs::rename(&moved, world.project())?;
    let cause = cause.ok_or("World::hosts of the moved project is an error")?;
    eprintln!("low21-r507 root={}", world.root().display());
    eprintln!("low21-r507 cause={cause}");
    assert!(sent.is_empty(), "World::stop sent {sent:?}");
    assert!(took < Duration::from_secs(1), "World::stop took {took:?}");
    assert!(running, "the process working in the world was stopped");
    drop(worker);
    Ok(())
}

/// ATTACH-106's stop guard: dropped, it stops every process whose command line is these bytes (a host's, as
/// `World::host_command_line` gives them), by pid and start time: SIGTERM, then SIGKILL to what is left once 10 s are
/// out. Each command line is looked at again between two reads of the start time, the one the signal goes by
/// (`world::bound_claim`, LOW21-R-101); the command line is compared as bytes (LOW21-R-200).
///
/// Its outcomes, closed (DC-LOW21-OUTCOMES C1), when dropped: each process listed with these exact bytes
/// (`running_with`) whose command line read again (`recheck`) is these exact bytes too gets SIGTERM by that pid and start
/// time; the guard waits, listing every 50 ms, until none is listed or [`world::STOP_DEADLINE`] (10 s) is out; then each
/// one listed and claimed again gets SIGKILL. A process listed but not claimed (read again as other bytes, its command
/// line not readable again (`recheck`'s error, LOW21-R-503), or gone) is never signalled; one claimed for its SIGTERM
/// but not for its SIGKILL gets the SIGTERM only. Each signal goes through [`world::stop_signal`]. Nothing is reported
/// (it runs in a destructor): a listing that fails counts as none, a signal that fails is not retried, and a process
/// that ignores SIGTERM is SIGKILLed once the deadline is out.
struct HostStopGuard {
    line: Vec<u8>,
    /// Reads a listed process's command line again for its claim: `/proc/<pid>/cmdline`, or a test's answers
    /// ([`HostStopGuard::with_recheck`], LOW21-R-409).
    recheck: Box<dyn Fn(u32) -> std::io::Result<Vec<u8>>>,
}

impl HostStopGuard {
    fn new(line: Vec<u8>) -> Self {
        Self::with_recheck(
            line,
            Box::new(|p| std::fs::read(format!("/proc/{p}/cmdline"))),
        )
    }

    /// The guard whose claims read a listed process's command line with `recheck`.
    fn with_recheck(line: Vec<u8>, recheck: Box<dyn Fn(u32) -> std::io::Result<Vec<u8>>>) -> Self {
        Self { line, recheck }
    }
}

impl Drop for HostStopGuard {
    fn drop(&mut self) {
        let listed = || hoh_agents::identity::running_with(|c| c == self.line).unwrap_or_default();
        let owned = |pids: Vec<u32>| -> Vec<(u32, String)> {
            pids.into_iter()
                .filter_map(|p| {
                    let start = world::bound_claim(
                        p,
                        &mut |p| hoh_agents::identity::start_id(p),
                        &mut |p| (self.recheck)(p).is_ok_and(|c| c == self.line),
                    )
                    .ok()??;
                    Some((p, start))
                })
                .collect()
        };
        for (pid, start) in owned(listed()) {
            let _ = world::stop_signal(pid, &start, rustix::process::Signal::TERM);
        }
        let end = Instant::now() + world::STOP_DEADLINE;
        while !listed().is_empty() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        for (pid, start) in owned(listed()) {
            let _ = world::stop_signal(pid, &start, rustix::process::Signal::KILL);
        }
    }
}

/// ATTACH-106. A world whose directory is reached through a symlink (a symlinked TMPDIR) finds and stops the host its
/// `hoh` started: the client gives its host the project's canonical path, which `World::hosts` matches.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn attach_106_a_world_under_a_symlinked_directory_finds_and_stops_its_host() -> R {
    let base = tempfile::Builder::new().prefix("hl").tempdir()?;
    std::fs::create_dir(base.path().join("r"))?;
    std::os::unix::fs::symlink(base.path().join("r"), base.path().join("l"))?;
    let dir = tempfile::Builder::new()
        .prefix("hohw")
        .tempdir_in(base.path().join("l"))?;
    let world = World::in_directory(dir, "p")?;
    let canonical = std::fs::canonicalize(world.project())?;
    assert_ne!(
        canonical,
        world.project(),
        "the world is reached through the symlink"
    );
    // Whatever the assertions below find, the host this test starts is stopped by its canonical command line and its
    // pid and start time ([`HostStopGuard`]: TERM, then KILL after 10 s; tested on its own by
    // low21_mut_attach_106s_stop_guard_terms_the_exact_hosts_and_kills_what_ignores_it).
    let wanted = world.host_command_line()?;
    let _stop = HostStopGuard::new(wanted.clone());
    world.commit_project(&world::fixture_spec())?;
    world.register()?;
    world.init_store().await?;
    world.seed_spec()?;
    let out = world.hoh(&["-p", "完成fixture目标", "--detach", "--output", "json"])?;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let started = hoh_agents::identity::running_with(|c| c == wanted)?;
    assert_eq!(started.len(), 1, "the detach started one host: {started:?}");
    assert_eq!(
        world.hosts()?,
        started,
        "World::hosts finds the host by its canonical path"
    );
    world.stop();
    assert!(world.hosts()?.is_empty());
    assert!(
        hoh_agents::identity::running_with(|c| c == wanted)?.is_empty(),
        "World::stop stopped the host"
    );
    Ok(())
}

/// Whether `pid` is a zombie on this process's main thread's `children` list (where a reaper would look, F3).
fn zombie_on_main_list(pid: u32) -> bool {
    let me = std::process::id();
    let listed = std::fs::read_to_string(format!("/proc/self/task/{me}/children"))
        .is_ok_and(|list| list.split_whitespace().any(|p| p == pid.to_string()));
    let zombie = std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|s| s.rsplit_once(") ").map(|(_, rest)| rest.starts_with('Z')))
        .unwrap_or(false);
    listed && zombie
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_in_process_host_is_never_a_subreaper() -> R {
    // DC-FLAKE35 (docs/adr/ADR-021.md decision 8d; DCF35R-301, -400, -603): a world host (`HostConfig::product_with`)
    // runs in this test process, whose children are started outside the spawn ledger. Its attempts record it as their
    // launcher with `subreaper: false`, this process never becomes one, and an unregistered zombie on its main thread's
    // list (a child of a thread that exited) is still there once a cancel has looked at the run's processes.
    // First in a process of its own that has started nothing yet (where hoh-core would let it become one).
    let exe = std::env::current_exe()?;
    let out = tokio::task::block_in_place(|| {
        std::process::Command::new(&exe)
            .args([
                "--exact",
                "child_a_fresh_process_with_an_in_process_host_is_not_a_subreaper",
                "--ignored",
                "--test-threads=1",
            ])
            .env(FRESH_CHILD, "1")
            .stdin(std::process::Stdio::null())
            .output()
    })?;
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && said.contains("test result: ok. 1 passed"),
        "in a fresh process: {said}"
    );
    let world = World::new()?;
    let (host, run) = adopted_run(&world, "never-subreaper").await?;
    let outcome = async {
        let mut child = std::thread::spawn(|| {
            std::process::Command::new("sh")
                .args(["-c", "exit 7"])
                .spawn()
        })
        .join()
        .map_err(|_| "the starter thread panicked")??;
        let zombie = child.id();
        let end = Instant::now() + Duration::from_secs(10);
        while !zombie_on_main_list(zombie) {
            assert!(
                Instant::now() < end,
                "premise: an unregistered zombie on the main thread's list"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let launcher = format!(
            "SELECT json_extract(payload_json, '$.launcher.subreaper') || ':' || \
             json_extract(payload_json, '$.launcher.pid') FROM events WHERE kind = 'attempt.tracking' \
             AND run_id = '{run}' ORDER BY seq LIMIT 1"
        );
        world
            .until(&launcher, &format!("0:{}", std::process::id()), WAIT)
            .await?;
        assert_eq!(
            rustix::process::child_subreaper()?,
            None,
            "PR_GET_CHILD_SUBREAPER of the test process"
        );
        let (_, read) = world::exchange(&host, "GET", &format!("/v1/runs/{run}"), None).await?;
        let body = json!({"schema_version": "1.0", "command_id": "c-cancel", "idempotency_key": "cancel",
            "expected_revision": read["revision"], "run_id": run, "kind": "CancelRun",
            "payload": {"reason": "cancel"}});
        let (status, answer) = world::exchange(&host, "POST", "/v1/commands", Some(&body)).await?;
        assert_eq!(status, 202, "{answer}");
        world
            .until(
                &format!("SELECT state FROM runs WHERE run_id = '{run}'"),
                "CANCELLED",
                WAIT,
            )
            .await?;
        assert!(
            zombie_on_main_list(zombie),
            "the unregistered zombie was taken by a reaper of the in-process host"
        );
        assert_eq!(child.wait()?.code(), Some(7), "its owner's status");
        R::Ok(())
    }
    .await;
    host.shutdown().await;
    outcome
}

/// Set in the child process [`an_in_process_host_is_never_a_subreaper`] starts.
const FRESH_CHILD: &str = "HOH_FRESH_CHILD_TEST";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "run in a child process by an_in_process_host_is_never_a_subreaper"]
async fn child_a_fresh_process_with_an_in_process_host_is_not_a_subreaper() -> R {
    if std::env::var_os(FRESH_CHILD).is_none() {
        return Ok(());
    }
    let world = World::new()?;
    let host = world.start_host().await?;
    let flag = rustix::process::child_subreaper();
    host.shutdown().await;
    assert_eq!(
        flag?, None,
        "PR_GET_CHILD_SUBREAPER after an in-process host started first in this process"
    );
    Ok(())
}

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
        for xdg in [false, true] {
            let mut child = std::process::Command::new(std::env::current_exe()?);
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
            let output = child.output()?;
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
}

/// One `pty::scroll_step_checked` (key Down, `timeout`) in a 10x60 terminal against [`SCROLL_PRELUDE`] followed by
/// the Python lines `then` (top level: `state = ...` sets what `draw` writes).
fn scroll_case(world: &World, then: &[&str], timeout: Duration) -> R<ScrollCase> {
    let mut pty = pty::Pty::new(10, 60)?;
    let script = format!("{SCROLL_PRELUDE}{}\n", then.join("\n"));
    let mut child =
        world.spawn_pty(&pty, OsStr::new("/usr/bin/python3"), &["-c", &script], true)?;
    let prev = pty::screen_until(&pty, 10, 60, Duration::from_secs(10), |s| {
        s.contains("ready")
    });
    let step = prev.as_ref().map_err(|_| ()).map(|prev| {
        let started = Instant::now();
        let step = pty::scroll_step_checked(&mut pty, 10, 60, b"\x1b[B", prev, timeout, &|| Ok(()));
        (step, started.elapsed())
    });
    let queued = pty.wait_for_queued(3, Duration::from_millis(200)).is_ok();
    child.0.kill()?;
    child.0.wait()?;
    let prev = prev?;
    let (step, took) = step.map_err(|()| "no step")?;
    Ok(ScrollCase {
        step,
        prev,
        took,
        queued,
    })
}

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

/// T06S4-F8-L1, LOW21-R-105. `pty::scroll_step_checked` answers only from a complete frame drawn after the key was
/// read, and each way it gives no answer is told apart: a program that never reads the key ends the step with
/// `NotRead` (the key still queued); one that reads it, waits for input again and draws nothing (it does not redraw on
/// SIGWINCH either) with `NoFrame`; both within the timeout, never "unchanged".
#[test]
fn t06s4_f8_l1_a_scroll_step_without_a_frame_after_the_read_is_an_error() -> R {
    let world = World::new()?;
    let timeout = Duration::from_secs(1);
    let ScrollCase {
        step, took, queued, ..
    } = scroll_case(&world, &["time.sleep(30)"], timeout)?;
    match scroll_error("never reads", step)? {
        pty::ScrollStepError::NotRead { queued: 3, .. } => {}
        other => return Err(format!("never reads: {other:?}").into()),
    }
    assert!(queued, "never reads: the key is still queued");
    assert!(took < timeout * 5, "never reads: {took:?}");
    let ScrollCase {
        step, took, queued, ..
    } = scroll_case(&world, &["read_key()", "idle()"], timeout)?;
    match scroll_error("reads, never draws", step)? {
        pty::ScrollStepError::NoFrame { .. } => {}
        other => return Err(format!("reads, never draws: {other:?}").into()),
    }
    assert!(!queued, "reads, never draws: the key was read");
    assert!(took < timeout * 5, "reads, never draws: {took:?}");
    Ok(())
}

/// LOW21-R-201 (DC-LOW21-OWN-FRAME F1 step 2). A program that reads the key, draws, and never waits for input again
/// (it sleeps) gives no answer: the step ends with `NotWaiting` once its timeout is out, never with that frame.
#[test]
fn low21_r_201_a_key_read_without_a_return_to_the_input_wait_is_not_waiting() -> R {
    let world = World::new()?;
    let timeout = Duration::from_secs(1);
    let ScrollCase {
        step, took, queued, ..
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
        pty::ScrollStepError::NotWaiting { .. } => {}
        other => return Err(format!("reads, never waits: {other:?}").into()),
    }
    assert!(!queued, "reads, never waits: the key was read");
    assert!(
        took >= timeout && took < timeout * 5,
        "reads, never waits: {took:?}"
    );
    Ok(())
}

/// LOW21-R-104. A program that reads the key and writes part of a frame (visible text, no `SHOW_CURSOR`), and on
/// SIGWINCH again only part of one, has drawn no complete frame: the step ends with `NoFrame` when its timeout is out,
/// never "changed" on that half frame.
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
        pty::ScrollStepError::NoFrame { screen, .. } => {
            assert!(
                screen.contains("partial"),
                "the half frame was written: {screen}"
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
    // Besides what the client itself gives its host (`HOH_HOST_*`: why it was started without a scope of its own).
    let mut env: Vec<String> = environ
        .split(|b| *b == 0)
        .filter(|v| !v.is_empty() && !v.starts_with(b"HOH_HOST_"))
        .map(|v| String::from_utf8_lossy(v).into_owned())
        .collect();
    env.sort();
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
            .arg0(arg0)
            .arg("30")
            .current_dir(cwd)
            .stdin(std::process::Stdio::null())
            .spawn()?;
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
/// `World::stop` leaves it running; one with the path's exact bytes is selected and stopped. Both are host-shaped
/// command lines of this test's own `yes` processes (`exec -a`), blocked writing to a pipe nobody reads; no `hoh`.
#[test]
fn low21_r_200_a_host_is_the_worlds_by_the_bytes_of_its_canonical_path() -> R {
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::process::CommandExt as _;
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
        std::process::Command::new("/usr/bin/yes")
            .arg0(world::HOH)
            .arg("__host")
            .arg(project)
            .current_dir(base.path())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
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
    world.stop();
    if children.0[0].try_wait()?.is_some() {
        wrong.push("World::stop stopped the lossy twin".to_owned());
    }
    if children.0[1].try_wait()?.is_none() {
        wrong.push("World::stop left the host with the exact bytes running".to_owned());
    }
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
    // Whatever the assertions below find, the host this test starts is stopped here, by its canonical command line
    // and its pid and start time (TERM, then KILL after 10 s). Each command line is looked at again between two
    // reads of the start time, the one the signal goes by (`world::bound_claim`, LOW21-R-101).
    struct Stop(String);
    impl Drop for Stop {
        fn drop(&mut self) {
            let listed = || {
                hoh_agents::identity::running_with(|c| c == self.0.as_bytes()).unwrap_or_default()
            };
            let owned = |pids: Vec<u32>| -> Vec<(u32, String)> {
                pids.into_iter()
                    .filter_map(|p| {
                        let start = world::bound_claim(
                            p,
                            &mut |p| hoh_agents::identity::start_id(p),
                            &mut |p| {
                                std::fs::read(format!("/proc/{p}/cmdline"))
                                    .is_ok_and(|c| c == self.0.as_bytes())
                            },
                        )
                        .ok()??;
                        Some((p, start))
                    })
                    .collect()
            };
            for (pid, start) in owned(listed()) {
                let _ = hoh_agents::identity::signal_if_same(
                    pid,
                    &start,
                    rustix::process::Signal::TERM,
                );
            }
            let end = Instant::now() + Duration::from_secs(10);
            while !listed().is_empty() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(50));
            }
            for (pid, start) in owned(listed()) {
                let _ = hoh_agents::identity::signal_if_same(
                    pid,
                    &start,
                    rustix::process::Signal::KILL,
                );
            }
        }
    }
    let wanted = format!("{}\0__host\0{}\0", world::HOH, canonical.display());
    let _stop = Stop(wanted.clone());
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
    let started = hoh_agents::identity::running_with(|c| c == wanted.as_bytes())?;
    assert_eq!(started.len(), 1, "the detach started one host: {started:?}");
    assert_eq!(
        world.hosts()?,
        started,
        "World::hosts finds the host by its canonical path"
    );
    world.stop();
    assert!(world.hosts()?.is_empty());
    assert!(
        hoh_agents::identity::running_with(|c| c == wanted.as_bytes())?.is_empty(),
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

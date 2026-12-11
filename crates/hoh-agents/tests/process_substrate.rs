//! M1-T02 process substrate: orphans, backpressure, oversized frames and children that ignore SIGTERM
//! (docs/13-adapters.md "进程与终结").

// No SQLite outside hoh-core::persistence (AC-062-05; see clippy.toml), and no unsafe code (no FFI way around it).
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use hoh_agents::frame::{Frame, HEAD_BYTES};
use hoh_agents::identity::group_empty;
use hoh_agents::process::{
    Cause, Config, Escalation, Event, ExitReport, Process, Signal, Target, Termination,
};
use sha2::{Digest, Sha256};
use std::process::Command;
use std::time::{Duration, Instant};

type R = Result<(), Box<dyn std::error::Error>>;

fn sh(script: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command.arg("-c").arg(script);
    command
}

fn alive(pid: u32) -> bool {
    // A zombie still has a /proc entry; only a reaped process is gone. A look that fails for another reason counts as
    // alive, so that an assertion of its end fails rather than passes (ADR-022 decision 10, convention v2).
    !matches!(std::fs::symlink_metadata(format!("/proc/{pid}")), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

/// Read events until the exit report, with an overall bound.
async fn until_exit(
    p: &mut Process,
    bound: Duration,
) -> Result<(Vec<Frame>, ExitReport), Box<dyn std::error::Error>> {
    let mut frames = Vec::new();
    let collect = async {
        while let Some(event) = p.next().await {
            match event {
                Event::Frame(f) => frames.push(f),
                Event::Exit(report) => return Some(*report),
            }
        }
        None
    };
    let report = tokio::time::timeout(bound, collect)
        .await?
        .ok_or("events ended without an exit report")?;
    Ok((frames, report))
}

async fn first_line(p: &mut Process) -> Result<String, Box<dyn std::error::Error>> {
    match tokio::time::timeout(Duration::from_secs(10), p.next()).await? {
        Some(Event::Frame(Frame::Line(l))) => Ok(String::from_utf8(l)?),
        other => Err(format!("expected a frame, got {other:?}").into()),
    }
}

/// M2QA-001: SIGQUIT can also be caught in each child; inherited SIGHUP/SIGTERM policy is left alone.
#[tokio::test]
async fn inherited_quit_is_catchable_without_changing_hup_or_term() -> R {
    const CHILD: &str = "HOH_TEST_INHERITED_QUIT";
    if std::env::var_os(CHILD).is_none() {
        let output = Command::new("python3")
            .args([
                "-c",
                "import os, signal, sys\n\
                 for sig in [signal.SIGINT, signal.SIGQUIT, signal.SIGHUP, signal.SIGTERM]: signal.signal(sig, signal.SIG_IGN)\n\
                 os.execv(sys.argv[1], sys.argv[1:])",
            ])
            .arg(std::env::current_exe()?)
            .args([
                "--exact",
                "inherited_quit_is_catchable_without_changing_hup_or_term",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .output()?;
        assert!(
            output.status.success(),
            "inherited dispositions: {}\nstdout:\n{}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"));
        return Ok(());
    }
    let existing = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGINT, existing.clone())?;
    // A shell cannot install a trap for a signal ignored at entry. HUP/TERM must still be ignored, while QUIT's
    // trap must run (exit 9 is the failure). Exercise both the first and a subsequent spawn in this fresh process.
    for _ in 0..2 {
        let mut process = Process::spawn(
            sh("trap 'echo quit; exit 0' QUIT; kill -HUP $$; kill -TERM $$; kill -QUIT $$; exit 9"),
            Config::default(),
            &hoh_core::spawn::Direct::plain(),
            hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
        )?;
        let (frames, report) = until_exit(&mut process, Duration::from_secs(10)).await?;
        assert_eq!(report.status, Some(Termination::Code(0)), "{report:?}");
        assert_eq!(frames, vec![Frame::Line(b"quit".to_vec())]);
        assert!(report.group_reaped);
    }
    // A parent with no existing QUIT handler survives it; an existing INT handler still runs alongside the new flag.
    rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::INT)?;
    rustix::process::kill_process(rustix::process::getpid(), rustix::process::Signal::QUIT)?;
    // A process-directed signal may run its handler on another thread after kill returns (M2QF-01): wait, bounded.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while !existing.load(std::sync::atomic::Ordering::SeqCst) {
        assert!(
            std::time::Instant::now() < deadline,
            "the existing INT handler never ran"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

#[tokio::test]
async fn orphans_left_in_the_group_are_killed_when_the_leader_exits() -> R {
    // The grandchild keeps stdout open: without the group kill the stream would never end.
    let mut p = Process::spawn(
        sh("sleep 600 & echo \"$!\"; exit 3"),
        Config::default(),
        &hoh_core::spawn::Direct::plain(),
        hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
    )?;
    let pgid = p.pid();
    let grandchild: u32 = first_line(&mut p).await?.parse()?;
    let (_, report) = until_exit(&mut p, Duration::from_secs(10)).await?;
    assert_eq!(report.status, Some(Termination::Code(3)));
    assert_eq!(report.cause, Cause::Exited);
    assert!(report.steps.is_empty(), "{:?}", report.steps);
    assert_eq!(report.orphans, Some(1));
    assert!(report.group_reaped);
    assert!(report.stdout.eof);
    assert!(!alive(grandchild), "grandchild {grandchild} survived");
    assert!(group_empty(pgid));
    Ok(())
}

#[tokio::test]
async fn a_child_ignoring_int_and_term_is_killed_after_the_graces() -> R {
    // Both the leader and its same-group grandchild ignore SIGINT and SIGTERM (ignored dispositions survive exec).
    let script = "trap '' INT TERM; sleep 600 & echo \"$!\"; while :; do sleep 1; done";
    let mut p = Process::spawn(
        sh(script),
        Config::default(),
        &hoh_core::spawn::Direct::plain(),
        hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
    )?;
    let pgid = p.pid();
    let grandchild: u32 = first_line(&mut p).await?.parse()?;
    let grace = Duration::from_secs(1);
    let cancelled = Instant::now();
    p.cancel(Escalation {
        native: Some(Signal::Interrupt),
        native_grace: grace,
        term_grace: grace,
        kill_grace: Duration::from_secs(5),
    });
    let (_, report) = until_exit(&mut p, Duration::from_secs(10)).await?;
    let elapsed = cancelled.elapsed();
    let sent: Vec<_> = report.steps.iter().map(|s| (s.target, s.signal)).collect();
    assert_eq!(
        sent,
        vec![
            (Target::Leader, Signal::Interrupt),
            (Target::Group, Signal::Terminate),
            (Target::Group, Signal::Kill)
        ]
    );
    for pair in report.steps.windows(2) {
        assert!(pair[1].at - pair[0].at >= grace, "{:?}", report.steps);
    }
    assert!(elapsed < Duration::from_secs(4), "took {elapsed:?}");
    assert_eq!(report.status, Some(Termination::Signal(9)));
    assert_eq!(report.cause, Cause::Cancelled);
    assert!(report.group_reaped);
    assert!(!alive(grandchild), "grandchild {grandchild} survived");
    assert!(group_empty(pgid));
    Ok(())
}

#[tokio::test]
async fn an_oversized_frame_is_refused_with_a_bounded_buffer() -> R {
    // Two frames, then 8 MiB without LF. After the refusal the rest is drained, so the child finishes on its own.
    let script = "printf 'a\\nb\\n'; head -c 8388608 /dev/zero | tr '\\0' x; exit 0";
    let normal = Process::spawn(
        sh("sleep 0.5; echo fine"),
        Config::default(),
        &hoh_core::spawn::Direct::plain(),
        hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
    );
    let mut p = Process::spawn(
        sh(script),
        Config::default(),
        &hoh_core::spawn::Direct::plain(),
        hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
    )?;
    let mut normal = normal?;
    let (frames, report) = until_exit(&mut p, Duration::from_secs(20)).await?;
    let config = Config::default();
    let line = |s: &str| Frame::Line(s.as_bytes().to_vec());
    assert_eq!(frames.get(..2), Some(&[line("a"), line("b")][..]));
    let Some(Frame::TooLarge(refused)) = frames.get(2) else {
        return Err(format!("expected a refused frame, got {:?}", frames.get(2)).into());
    };
    assert_eq!(frames.len(), 3, "nothing is framed after the refusal");
    assert!(refused.length > config.frame_limit);
    assert!(refused.length <= config.frame_limit + config.read_chunk);
    assert_eq!(refused.head, vec![b'x'; HEAD_BYTES]);
    let digest: String = Sha256::digest(vec![b'x'; refused.length])
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(refused.prefix_sha256, digest);
    assert!(report.stdout.max_buffered <= config.frame_limit + config.read_chunk);
    assert_eq!(report.stdout.bytes, 4 + (8 << 20));
    assert!(report.stdout.eof);
    assert_eq!(report.status, Some(Termination::Code(0)));
    // Another process supervised at the same time is unaffected.
    let (frames, report) = until_exit(&mut normal, Duration::from_secs(10)).await?;
    assert_eq!(frames, vec![line("fine")]);
    assert_eq!(report.status, Some(Termination::Code(0)));
    Ok(())
}

#[tokio::test]
async fn a_slow_consumer_blocks_the_writer_while_stderr_keeps_draining() -> R {
    let dir = tempfile::tempdir()?;
    let marker = |name: &str| dir.path().join(name);
    let script = format!(
        "head -c 4194304 /dev/zero >&2; touch '{e}'; \
         awk 'BEGIN {{ for (i = 1; i <= 20000; i++) printf \"%d %0100d\\n\", i, 0 }}'; touch '{o}'",
        e = marker("stderr-done").display(),
        o = marker("stdout-done").display()
    );
    let config = Config {
        queue: 16,
        stderr_tail: 1024,
        ..Config::default()
    };
    let mut p = Process::spawn(
        sh(&script),
        config,
        &hoh_core::spawn::Direct::plain(),
        hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
    )?;
    // 4 MiB of stderr nobody consumes must not stall the child...
    let wait_for = Instant::now() + Duration::from_secs(10);
    while !marker("stderr-done").exists() && Instant::now() < wait_for {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(marker("stderr-done").exists(), "stderr was not drained");
    // ...while 2 MB of frames nobody reads leave it blocked: memory stays bounded by the queue and one read.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(
        !marker("stdout-done").exists(),
        "the writer was not held back"
    );
    let (frames, report) = until_exit(&mut p, Duration::from_secs(20)).await?;
    assert_eq!(frames.len(), 20000);
    for (i, frame) in frames.iter().enumerate() {
        let Frame::Line(l) = frame else {
            return Err(format!("frame {i} is {frame:?}").into());
        };
        assert!(
            l.starts_with(format!("{} ", i + 1).as_bytes()),
            "frame {i} out of order"
        );
    }
    assert!(marker("stdout-done").exists());
    assert_eq!(report.status, Some(Termination::Code(0)));
    assert_eq!(report.stderr.bytes, 4 << 20);
    assert_eq!(report.stderr_tail.len(), 1024);
    assert!(
        report.stdout.max_buffered <= Config::default().frame_limit + Config::default().read_chunk
    );
    Ok(())
}

#[tokio::test]
async fn the_wall_deadline_escalates_without_a_cancel() -> R {
    let config = Config {
        deadline: Some(Duration::from_millis(300)),
        escalation: Escalation {
            native: None,
            native_grace: Duration::ZERO,
            term_grace: Duration::from_secs(2),
            kill_grace: Duration::from_secs(2),
        },
        ..Config::default()
    };
    let started = Instant::now();
    let mut command = Command::new("sleep");
    command.arg("600");
    let mut p = Process::spawn(
        command,
        config,
        &hoh_core::spawn::Direct::plain(),
        hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
    )?;
    let (_, report) = until_exit(&mut p, Duration::from_secs(10)).await?;
    assert_eq!(report.cause, Cause::DeadlineExceeded);
    assert_eq!(report.status, Some(Termination::Signal(15)));
    let sent: Vec<_> = report.steps.iter().map(|s| (s.target, s.signal)).collect();
    assert_eq!(sent, vec![(Target::Group, Signal::Terminate)]);
    assert!(report.steps[0].at - started >= Duration::from_millis(300));
    assert!(report.group_reaped);
    Ok(())
}

#[tokio::test]
async fn a_descendant_that_left_the_group_cannot_hold_up_the_exit() -> R {
    // `setsid` puts the sleeper in its own session; it keeps stdout open after the group is gone. The leader waits
    // until the sleeper has left its group: before that, the group kill at the leader's exit rightly takes it too.
    let config = Config {
        drain_grace: Duration::from_millis(300),
        ..Config::default()
    };
    // It says the sleeper's stat line (a builtin read, while the sleeper surely runs), so the test ends the sleeper and
    // never a process given its number later (ADR-022 decision 10).
    let script = "setsid sleep 600 & pid=$!; \
                  while [ \"$(cut -d' ' -f5 /proc/$pid/stat)\" = \"$$\" ]; do sleep 0.01; done; \
                  read -r s < /proc/$pid/stat; printf '%s\\n' \"$s\"; exit 0";
    let mut p = Process::spawn(
        sh(script),
        config,
        &hoh_core::spawn::Direct::plain(),
        hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
    )?;
    let (escaped, start) = identity_of(&first_line(&mut p).await?)?;
    let started = Instant::now();
    let outcome = until_exit(&mut p, Duration::from_secs(10)).await;
    let _ = hoh_agents::identity::signal_if_same(escaped, &start, rustix::process::Signal::KILL);
    let (_, report) = outcome?;
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(report.status, Some(Termination::Code(0)));
    assert!(report.group_reaped);
    assert!(!report.stdout.eof, "stdout should have been abandoned");
    Ok(())
}

/// A leader that moves itself into another process group of the session (the test's own), ignores SIGTERM and prints
/// its own stat line (its pid and start time); the group it left is empty.
fn leaving_leader() -> Command {
    let mut command = Command::new("python3");
    command.arg("-c").arg(
        "import os, signal, sys, time\n\
         signal.signal(signal.SIGTERM, signal.SIG_IGN)\n\
         os.setpgid(0, os.getpgid(os.getppid()))\n\
         print(open('/proc/self/stat').read().strip(), flush=True)\n\
         time.sleep(600)\n",
    );
    command
}

/// The pid and start time a process's stat line, said by itself while it ran, names.
fn identity_of(stat: &str) -> Result<(u32, String), Box<dyn std::error::Error>> {
    let pid = stat
        .split_whitespace()
        .next()
        .ok_or("an empty stat line")?
        .parse()?;
    let start = hoh_agents::identity::after_command_name(stat.as_bytes())
        .and_then(|fields| fields.split_whitespace().nth(19))
        .ok_or("the stat line has no start time")?;
    Ok((pid, start.to_owned()))
}

/// Kill process `pid` if a failed test left it running, only while it is still the one started at `start`: in a
/// passing run it was reaped before this, and its number may be another's (ADR-022 decision 10).
fn kill_left(pid: u32, start: &str) {
    let _ = hoh_agents::identity::signal_if_same(pid, start, rustix::process::Signal::KILL);
}

#[tokio::test]
async fn a_leader_that_left_its_group_is_killed_at_the_deadline() -> R {
    // M1T07R-103: TERM and KILL to the group it left reach nothing; the leader itself must still be ended.
    let config = Config {
        deadline: Some(Duration::from_millis(300)),
        escalation: Escalation {
            native: None,
            native_grace: Duration::ZERO,
            term_grace: Duration::from_millis(200),
            kill_grace: Duration::from_secs(2),
        },
        ..Config::default()
    };
    let mut p = Process::spawn(
        leaving_leader(),
        config,
        &hoh_core::spawn::Direct::plain(),
        hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
    )?;
    let (leader, start) = identity_of(&first_line(&mut p).await?)?;
    let outcome = until_exit(&mut p, Duration::from_secs(10)).await;
    let left = alive(leader);
    kill_left(leader, &start);
    let (_, report) = outcome?;
    assert_eq!(report.cause, Cause::DeadlineExceeded);
    assert_eq!(report.status, Some(Termination::Signal(9)), "{report:?}");
    assert!(!left, "leader {leader} survived the deadline");
    Ok(())
}

#[test]
fn shutting_down_the_runtime_kills_a_leader_that_left_its_group() -> R {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (leader, start) = runtime.block_on(async {
        let mut p = Process::spawn(
            leaving_leader(),
            Config::default(),
            &hoh_core::spawn::Direct::plain(),
            hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
        )?;
        let leader = identity_of(&first_line(&mut p).await?)?;
        // Only the runtime going away ends it.
        std::mem::forget(p);
        Ok::<_, Box<dyn std::error::Error>>(leader)
    })?;
    drop(runtime);
    let until = Instant::now() + Duration::from_secs(5);
    while alive(leader) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let left = alive(leader);
    kill_left(leader, &start);
    assert!(!left, "leader {leader} survived the runtime");
    Ok(())
}

#[tokio::test]
async fn dropping_the_process_kills_its_group() -> R {
    let config = Config {
        escalation: Escalation {
            native: None,
            native_grace: Duration::ZERO,
            term_grace: Duration::from_millis(200),
            kill_grace: Duration::from_secs(2),
        },
        ..Config::default()
    };
    let mut p = Process::spawn(
        sh("trap '' TERM; sleep 600 & echo \"$!\"; wait"),
        config,
        &hoh_core::spawn::Direct::plain(),
        hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
    )?;
    let pgid = p.pid();
    let grandchild: u32 = first_line(&mut p).await?.parse()?;
    drop(p);
    let until = Instant::now() + Duration::from_secs(5);
    while (alive(grandchild) || !group_empty(pgid)) && Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!alive(grandchild), "grandchild {grandchild} survived");
    assert!(!alive(pgid), "leader {pgid} was not reaped");
    Ok(())
}

#[test]
fn shutting_down_the_runtime_kills_the_group() -> R {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (pgid, grandchild) = runtime.block_on(async {
        let mut p = Process::spawn(
            sh("sleep 600 & echo \"$!\"; wait"),
            Config::default(),
            &hoh_core::spawn::Direct::plain(),
            hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
        )?;
        let grandchild: u32 = first_line(&mut p).await?.parse()?;
        // Keep the process alive past block_on: only the runtime going away ends it.
        let pgid = p.pid();
        std::mem::forget(p);
        Ok::<_, Box<dyn std::error::Error>>((pgid, grandchild))
    })?;
    drop(runtime);
    let until = Instant::now() + Duration::from_secs(5);
    while alive(grandchild) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!alive(grandchild), "grandchild {grandchild} survived");
    assert!(!alive(pgid), "leader {pgid} was not reaped");
    Ok(())
}

#[test]
fn a_cancel_requested_before_the_exit_is_seen_is_reported_as_cancelled() -> R {
    // M1T02R-01: the cancel is requested while the child runs; the supervisor only gets to run after the child
    // exited, so it sees the exit first. The request must still decide the outcome.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let report = runtime.block_on(async {
        let mut p = Process::spawn(
            sh("sleep 0.1; exit 0"),
            Config::default(),
            &hoh_core::spawn::Direct::plain(),
            hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
        )?;
        p.cancel(Escalation {
            native: Some(Signal::Interrupt),
            ..Escalation::default()
        });
        // Block the only runtime thread until the child has exited (a zombie), so the supervisor has not run yet.
        // A zombie by the parent's own view (this process is its parent; ADR-022 decision 10, v2; CIR-350).
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until {
            if hoh_agents::identity::child_ended(p.pid())? {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let (_, report) = until_exit(&mut p, Duration::from_secs(10)).await?;
        Ok::<_, Box<dyn std::error::Error>>(report)
    })?;
    assert_eq!(report.cause, Cause::Cancelled);
    assert_eq!(report.status, Some(Termination::Code(0)));
    assert!(report.group_reaped);
    Ok(())
}

#[tokio::test]
async fn the_first_cancel_wins_and_repeats_are_dropped() -> R {
    // M1T02R-03: repeated cancels from any clone keep the first plan and queue nothing.
    let mut p = Process::spawn(
        sh("trap '' INT; echo up; while :; do sleep 1; done"),
        Config::default(),
        &hoh_core::spawn::Direct::plain(),
        hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
    )?;
    first_line(&mut p).await?;
    let first = Escalation {
        native: Some(Signal::Interrupt),
        native_grace: Duration::from_millis(100),
        term_grace: Duration::from_secs(2),
        kill_grace: Duration::from_secs(2),
    };
    let control = p.control();
    control.cancel(first);
    let later = Escalation {
        native: None,
        native_grace: Duration::ZERO,
        term_grace: Duration::ZERO,
        kill_grace: Duration::from_secs(2),
    };
    for i in 0..100_000 {
        if i % 2 == 0 {
            p.cancel(later)
        } else {
            control.clone().cancel(later)
        }
    }
    let (_, report) = until_exit(&mut p, Duration::from_secs(10)).await?;
    let sent: Vec<_> = report.steps.iter().map(|s| (s.target, s.signal)).collect();
    assert_eq!(
        sent,
        vec![
            (Target::Leader, Signal::Interrupt),
            (Target::Group, Signal::Terminate)
        ]
    );
    assert_eq!(report.cause, Cause::Cancelled);
    assert_eq!(report.status, Some(Termination::Signal(15)));
    Ok(())
}

#[tokio::test]
async fn both_streams_can_be_copied_byte_for_byte() -> R {
    // REQ-025: an adapter keeps stdout and stderr as separate raw files (with their sha256); the frames and the
    // bounded stderr tail work as before.
    let dir = tempfile::tempdir()?;
    let (out, err) = (
        dir.path().join("stdout.jsonl"),
        dir.path().join("stderr.log"),
    );
    let script = "printf 'a\\r\\nb\\n'; head -c 2097152 /dev/zero | tr '\\000' 'e' >&2; printf 'c'";
    let config = Config {
        stdout_copy: Some(out.clone()),
        stderr_copy: Some(err.clone()),
        ..Config::default()
    };
    let tail = config.stderr_tail;
    let mut p = Process::spawn(
        sh(script),
        config,
        &hoh_core::spawn::Direct::plain(),
        hoh_agents::process::InheritedHoh::PlainInheritUnchanged,
    )?;
    let (frames, report) = until_exit(&mut p, Duration::from_secs(30)).await?;
    assert_eq!(
        frames,
        [
            Frame::Line(b"a".to_vec()),
            Frame::Line(b"b".to_vec()),
            Frame::Partial(b"c".to_vec())
        ]
    );
    assert_eq!(std::fs::read(&out)?, b"a\r\nb\nc");
    let copied = std::fs::read(&err)?;
    assert_eq!(copied.len(), 2 << 20);
    assert!(copied.iter().all(|b| *b == b'e'));
    assert_eq!(report.stderr.bytes, 2 << 20);
    assert!(report.stderr_tail.len() <= tail);
    assert_eq!(
        Sha256::digest(&copied).to_vec(),
        Sha256::digest(vec![b'e'; 2 << 20]).to_vec()
    );
    Ok(())
}

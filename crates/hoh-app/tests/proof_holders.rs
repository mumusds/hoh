//! What holds an attempt's termination proof, and what no longer does (DC-FLAKE35, docs/adr/ADR-021.md decision 8d;
//! REQ-043): the product host as a subreaper that reaps the members of its attempts' groups it adopted, and the
//! decoys, unreadable processes of this user started after an attempt's lower bound, that a cancel, a settle or a
//! reconcile no longer waits for when their verified chain shows them not the attempt's.
//!
//! Every test holds one binary-wide lock from its start to its end (DCF35R-403): while a decoy lives no other test of
//! this process has an attempt it could hold. A test that panics does not poison it for the others (DCF35R-606).

// No SQLite outside hoh-core::persistence (AC-062-05; see clippy.toml), and no unsafe code (no FFI way around it).
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod pty;
mod world;

use serde_json::json;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use world::product_host::ProductHost;
use world::{R, World};

/// One test of this binary at a time.
static ONE: Mutex<()> = Mutex::new(());

fn one() -> MutexGuard<'static, ()> {
    ONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How long a test waits for the product to get where it looks.
const WAIT: Duration = Duration::from_secs(120);

/// `pid`'s parent as its `stat` says.
fn parent_of(pid: u32) -> R<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    Ok(stat
        .rsplit_once(") ")
        .and_then(|(_, rest)| rest.split(' ').nth(1))
        .ok_or("no parent")?
        .parse()?)
}

/// The pid a file names once it is written whole (60 s at most).
fn written_pid(file: &std::path::Path) -> R<u32> {
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        if let Ok(text) = std::fs::read_to_string(file)
            && let Ok(pid) = text.trim().parse()
        {
            return Ok(pid);
        }
        if Instant::now() > end {
            return Err(format!("{} never named a process", file.display()).into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A shell command that leaves a process (a `sleep` of 600 s) in its process group behind a subshell that exits,
/// writing its pid to `file`: its parent gone, it is adopted by the nearest subreaper.
fn leave_member(file: &std::path::Path) -> String {
    let file = file.display();
    format!(
        "(sleep 600 </dev/null >/dev/null 2>&1 & echo $! > '{file}.tmp'; mv '{file}.tmp' '{file}')"
    )
}

/// The world's project committed with the fixture specification, its agents registered, the fake developer working
/// `seconds` after it ran `shell`; the product host started and a run started on it, its developer attempt RUNNING:
/// the host, the run, the developer's attempt.
fn developing(world: &World, seconds: f64, shell: &str) -> R<(ProductHost, String, String)> {
    world.configure(&world::TEAM, "")?;
    world.commit_project(&world::fixture_spec())?;
    world.register()?;
    world.developer(&world::Developer {
        seconds,
        commit: false,
        ..world::Developer::default()
    })?;
    world.developer_shell(shell)?;
    let host = ProductHost::start(world)?;
    world.seed_spec()?;
    let (status, accepted) = host.call(
        "POST",
        "/v1/commands",
        Some(&json!({
            "schema_version": "1.0", "command_id": "c-start", "idempotency_key": "start",
            "expected_revision": 0, "kind": "StartRun", "run_id": null,
            "payload": {"goal": "完成fixture目标", "mode": "AUTO", "interactive": false},
        })),
    )?;
    if status != 202 {
        return Err(format!("StartRun: {status} {accepted}").into());
    }
    let run = accepted["run_id"].as_str().ok_or("no run_id")?.to_owned();
    let developer = format!(
        "SELECT a.attempt_id FROM attempts a JOIN tasks t ON t.task_id = a.task_id WHERE t.run_id = '{run}' \
         AND t.role = 'developer' AND a.state = 'RUNNING' ORDER BY a.attempt_id LIMIT 1"
    );
    let end = Instant::now() + WAIT;
    let attempt = loop {
        let found = world.query(&developer)?;
        if !found.is_empty() {
            break found;
        }
        if Instant::now() > end {
            return Err(format!("run {run} never ran its developer").into());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    Ok((host, run, attempt))
}

#[test]
fn a_cancel_reaps_an_orphan_of_its_group_adopted_by_the_host() -> R {
    // DC-FLAKE35 ("回收", DCF35R-204): the developer's agent leaves a member of its group behind a subshell that
    // exits; the product host adopts it. CancelRun's ladder kills the group; the member's zombie is the host's own and
    // holds the group's number until the host reaps it: the run is CANCELLED once it has.
    let _one = one();
    let world = World::new()?;
    let member = world.root().join("member");
    let (host, run, _) = developing(&world, 600.0, &leave_member(&member))?;
    let pid = written_pid(&member)?;
    assert_eq!(
        parent_of(pid)?,
        host.pid,
        "premise: the member was adopted by the product host"
    );
    host.command(&run, "cancel", "CancelRun", json!({"reason": "cancel"}))?;
    world.wait(
        &format!("SELECT state FROM runs WHERE run_id = '{run}'"),
        "CANCELLED",
        Duration::from_secs(60),
    )?;
    Ok(())
}

#[test]
fn the_runners_first_path_ends_when_a_group_member_was_adopted_by_the_host() -> R {
    // DC-FLAKE35 ("回收", DCF35R-204): the developer's agent leaves a member of its group behind a subshell that exits
    // (the product host adopts it) and ends; its supervisor kills the group as the agent ends. The member's zombie is
    // the host's own: reaped, the group is gone within the executor's grace, and the attempt ends without
    // `runner.unreaped`.
    let _one = one();
    let world = World::new()?;
    let member = world.root().join("member");
    let (host, run, attempt) = developing(&world, 3.0, &leave_member(&member))?;
    let pid = written_pid(&member)?;
    assert_eq!(
        parent_of(pid)?,
        host.pid,
        "premise: the member was adopted by the product host"
    );
    let end = Instant::now() + WAIT;
    loop {
        let state = world.query(&format!(
            "SELECT state FROM attempts WHERE attempt_id = '{attempt}'"
        ))?;
        let unreaped = world.query(&format!(
            "SELECT count(*) FROM events WHERE kind = 'runner.unreaped' \
             AND json_extract(payload_json, '$.attempt_id') = '{attempt}'"
        ))?;
        assert_eq!(
            unreaped, "0",
            "attempt {attempt} of run {run}: runner.unreaped"
        );
        if state != "RUNNING" && state != "STARTING" {
            break;
        }
        assert!(
            Instant::now() < end,
            "attempt {attempt} of run {run} is still {state}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

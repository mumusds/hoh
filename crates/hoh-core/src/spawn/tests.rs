use super::*;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The pid a shell wrote to `file` (written to a temporary name, then renamed), waited for at most 10 s.
fn written_pid(file: &std::path::Path) -> R<i32> {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(text) = std::fs::read_to_string(file) {
            return Ok(text.trim().parse()?);
        }
        if Instant::now() > end {
            return Err(format!("{} never written", file.display()).into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Whether process `pid` has ended: gone from /proc, or a zombie there (its exit is done, whoever reaps it).
fn ended(pid: i32) -> bool {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Err(_) => true,
        Ok(stat) => stat
            .rsplit_once(") ")
            .and_then(|(_, rest)| rest.split_whitespace().next())
            .is_some_and(|state| state == "Z" || state == "X"),
    }
}

/// Wait at most 5 s for process `pid` to end.
fn ends(pid: i32) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    while !ended(pid) {
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

#[test]
fn a_helper_that_exits_by_itself_has_its_group_cleaned_before_it_is_reaped() -> R {
    // docs/adr/ADR-031.md, 设计修正 2, A2 (CLT-600): the leader exits 0 by itself while a member of its group lives on.
    // Seeing the exit does not consume it, so the group's id is still the leader's and the member is killed by it;
    // only then is the leader reaped, its status published, and numeric group signals refused.
    let dir = tempfile::tempdir()?;
    let member = dir.path().join("member");
    let mut command = Command::new("sh");
    command.arg("-c").arg(format!(
        "sleep 30 & echo $! > '{0}.tmp' && mv '{0}.tmp' '{0}'; exit 0",
        member.display()
    ));
    let helper = Direct::plain().helper(&mut command, HelperStderr::Null)?;
    let member = written_pid(&member)?;
    let shared = &helper.shared;
    assert!(
        shared.exited_within(Duration::from_secs(5)),
        "the leader did not exit"
    );
    assert_eq!(shared.observe()?.and_then(|s| s.code()), Some(0));
    assert!(!shared.reaped(), "seeing the exit reaped it");
    assert!(!ended(member), "the member ended by itself");
    assert!(
        shared.signal_group(Signal::KILL),
        "the group was not signalled"
    );
    assert!(ends(member), "the member outlived the group's kill");
    assert_eq!(shared.reap()?.and_then(|s| s.code()), Some(0));
    assert!(shared.reaped());
    assert!(
        !shared.signal_group(Signal::KILL),
        "a reaped leader's group was signalled by number"
    );
    Ok(())
}

#[test]
fn a_helper_is_reaped_once_and_its_status_is_shared() -> R {
    // A2: only `reap` consumes the status; observing before it and asking after it read the same published status.
    let mut command = Command::new("sh");
    command.arg("-c").arg("exit 3");
    let helper = Direct::plain().helper(&mut command, HelperStderr::Null)?;
    let shared = helper.shared.clone();
    assert!(shared.exited_within(Duration::from_secs(5)));
    assert_eq!(shared.observe()?.and_then(|s| s.code()), Some(3));
    assert_eq!(shared.observe()?.and_then(|s| s.code()), Some(3));
    assert_eq!(shared.reap()?.and_then(|s| s.code()), Some(3));
    assert_eq!(shared.reap()?.and_then(|s| s.code()), Some(3));
    assert_eq!(shared.observe()?.and_then(|s| s.code()), Some(3));
    Ok(())
}

#[test]
fn ending_a_helper_kills_it_and_its_group_and_reaps_it() -> R {
    // A2: a helper's end kills its leader and its group and reaps it within its limit.
    let dir = tempfile::tempdir()?;
    let member = dir.path().join("member");
    let mut command = Command::new("sh");
    command.arg("-c").arg(format!(
        "sleep 30 & echo $! > '{0}.tmp' && mv '{0}.tmp' '{0}'; exec sleep 30",
        member.display()
    ));
    let helper = Direct::plain().helper(&mut command, HelperStderr::Null)?;
    let member = written_pid(&member)?;
    let status = helper.shared.end(END_WAIT).ok_or("not reaped")?;
    assert_eq!(status.signal(), Some(9), "{status:?}");
    assert!(ends(member), "a member of its group lived on");
    Ok(())
}

#[test]
fn a_host_can_only_be_waited_for_and_dropping_it_leaves_it_running() -> R {
    // A (CLT-650): a host comes back wait-only; dropping it signals nothing and the host lives on.
    let mut command = Command::new("sleep");
    command.arg("30");
    let host = Direct::plain().host(&mut command)?;
    let raw = i32::try_from(host.id())?;
    let pidfd = pidfd_open(Pid::from_raw(raw).ok_or("no pid")?, PidfdFlags::empty())?;
    drop(host);
    std::thread::sleep(Duration::from_millis(50));
    assert!(!ended(raw), "dropping the host's object ended it");
    pidfd_send_signal(&pidfd, Signal::KILL)?;
    // Reaped by the test, its parent, so nothing is left behind.
    let _ = waitid(WaitId::PidFd(pidfd.as_fd()), WaitIdOptions::EXITED);
    Ok(())
}

#[test]
fn a_helper_whose_pidfd_cannot_be_had_has_its_group_killed_and_is_reaped() -> R {
    // docs/adr/ADR-031.md, 设计修正 2, A2, the wrapping failure (CLT-700; verification 4): the spawn succeeded but the
    // pidfd cannot be opened. The child is ended as the adapters' supervisor has always ended it: its process group is
    // killed first (a member in it goes too), then its leader, and the leader is reaped within END_WAIT, its pid and
    // group id fixed until then because it is not yet reaped.
    let dir = tempfile::tempdir()?;
    let member = dir.path().join("member");
    let mut command = Command::new("sh");
    command.arg("-c").arg(format!(
        "sleep 30 < /dev/null > /dev/null 2>&1 & echo $! > '{0}.tmp' && mv '{0}.tmp' '{0}'; exec sleep 30",
        member.display()
    ));
    let leader = std::sync::Mutex::new(None);
    let member_pid = std::sync::Mutex::new(None);
    let refused = Helper::spawn_by(
        &mut command,
        &|pid| {
            *leader.lock().unwrap_or_else(PoisonError::into_inner) = Some(pid.as_raw_pid());
            *member_pid.lock().unwrap_or_else(PoisonError::into_inner) =
                Some(written_pid(&member).map_err(|e| io::Error::other(e.to_string()))?);
            Err(io::Error::from_raw_os_error(24))
        },
        END_WAIT,
    );
    assert_eq!(refused.err().and_then(|e| e.raw_os_error()), Some(24));
    let member = member_pid
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner)
        .ok_or("the member's pid")?;
    let leader = leader
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner)
        .ok_or("the leader's pid")?;
    let member_gone = ends(member);
    if !member_gone {
        let _ = rustix::process::kill_process(
            rustix::process::Pid::from_raw(member).ok_or("pid")?,
            Signal::KILL,
        );
    }
    assert!(member_gone, "the member outlived the wrapping failure");
    // Reaped by the spawn's error path: this test process, its parent, sees no child of that number any more. Waited
    // for, not read at once: the path's closing wait reaps the leader within END_WAIT, or, when the kernel had not got
    // to the SIGKILL by then, the reaper thread it makes instead does a moment later. At once was true only in the
    // first case, so under load it failed a correct path (DC-FLAKE39-INJECT).
    assert!(reaped(leader), "the leader was not reaped");
    Ok(())
}

#[test]
fn a_helpers_stderr_is_its_policys_never_the_spawners_own() -> R {
    // docs/adr/ADR-031.md, 设计修正 2, round 3 (CLT-1400): a helper's stderr is set by the policy every start names, before
    // the spawn, whatever the command was left with: null, a pipe of its own, or a file it is given. Never the
    // spawner's own fd 2, which in a client only its writer writes (C).
    // fd 2's own link, its path joined at run time (a literal naming it would name whatever file fd 2 is now).
    let ours = std::fs::read_link(std::path::Path::new("/proc/self/fd").join("2"))?;
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("helper.stderr");
    for (policy, want) in [
        (
            HelperStderr::Null,
            Some(std::path::PathBuf::from("/dev/null")),
        ),
        (HelperStderr::Piped, None),
        (
            HelperStderr::File(std::fs::File::create(&file)?),
            Some(file.clone()),
        ),
    ] {
        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg("readlink /proc/self/fd/2")
            .stdout(std::process::Stdio::piped());
        let mut helper = Direct::plain().helper(&mut command, policy)?;
        let mut seen = String::new();
        std::io::Read::read_to_string(helper.stdout.as_mut().ok_or("stdout")?, &mut seen)?;
        let seen = std::path::PathBuf::from(seen.trim());
        assert!(helper.shared.end(Duration::from_secs(5)).is_some());
        match want {
            Some(want) => assert_eq!(seen, want),
            None => {
                assert!(seen.to_string_lossy().starts_with("pipe:"), "{seen:?}");
                assert!(
                    helper.stderr.is_some(),
                    "a piped helper hands its stderr over"
                );
            }
        }
        if !ours.starts_with("/dev/null") {
            assert_ne!(seen, ours, "the helper has the spawner's own stderr");
        }
    }
    Ok(())
}

/// Wait at most 5 s until no process has number `pid`: reaped by whoever is its parent (this test process).
fn reaped(pid: i32) -> bool {
    let end = Instant::now() + Duration::from_secs(5);
    while std::path::Path::new(&format!("/proc/{pid}")).exists() {
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

#[test]
fn a_helper_let_go_before_it_was_reaped_is_ended_and_reaped() -> R {
    // docs/adr/ADR-031.md, 设计修正 2, A2, the handle's bounded drop (CLT-1257): the last owner of a helper lets it go
    // while it runs; the drop kills it with its group and reaps it (or leaves it to a reaper thread of its own), so no
    // zombie of it stays in this process. Before, nothing ended it: it ran on and, once it exited, stayed a zombie.
    let helper = Direct::plain().helper(Command::new("sleep").arg("0.3"), HelperStderr::Null)?;
    let pid = i32::try_from(helper.shared.pid())?;
    drop(helper);
    let gone = reaped(pid);
    if !gone {
        let _ = rustix::process::waitpid(
            rustix::process::Pid::from_raw(pid),
            rustix::process::WaitOptions::NOHANG,
        );
    }
    assert!(
        gone,
        "a helper let go of stayed in the process table (a zombie, or still running)"
    );
    Ok(())
}

#[test]
fn a_child_the_wrapping_failure_did_not_reap_in_time_is_reaped_by_a_thread_of_its_own() -> R {
    in_a_child(
        "spawn::tests::child_the_wrapping_failure_did_not_reap_in_time_is_reaped_by_a_thread_of_its_own",
    )
}

#[test]
#[ignore = "run in a child process by its outer test"]
fn child_the_wrapping_failure_did_not_reap_in_time_is_reaped_by_a_thread_of_its_own() -> R {
    if !in_child() {
        return Ok(());
    }
    // A2, the wrapping failure (CLT-1258): the pidfd cannot be had and the child is not reaped within the bound (here
    // none); it is handed to a reaper thread of its own, never dropped as a zombie of this process.
    let mut child_pid = None;
    let pid_seen = std::sync::Mutex::new(None);
    let refused = Helper::spawn_by(
        Command::new("sleep")
            .arg("30")
            .stderr(std::process::Stdio::null()),
        &|pid| {
            *pid_seen.lock().unwrap_or_else(PoisonError::into_inner) = Some(pid.as_raw_pid());
            Err(io::Error::from_raw_os_error(24))
        },
        Duration::ZERO,
    );
    assert!(refused.is_err());
    child_pid.replace(
        pid_seen
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
            .ok_or("pid")?,
    );
    let pid = child_pid.ok_or("pid")?;
    let gone = reaped(pid);
    if !gone {
        let _ = rustix::process::waitpid(
            rustix::process::Pid::from_raw(pid),
            rustix::process::WaitOptions::NOHANG,
        );
    }
    assert!(
        gone,
        "the child the wrapping failure let go of stayed a zombie"
    );
    // Which of the two ended it, the closing wait or that thread, is the kernel's timing: a killed child is reaped by
    // the wait when the kernel got to the SIGKILL first, as under load, so by timing the start above exercised no
    // thread at all; what it catches is a path that kills nothing (the child lives on). The same start under the seam
    // (DC-FLAKE39-INJECT) meets a child alive at the closing wait by construction, so the thread is made for certain,
    // and a closing wait that blocks on that child instead (M39-6) never returns: the 60 s bound of the child process
    // this test runs in fails it. (That process also keeps the seam's process-wide flag from any other test's start.)
    let (command, held) = child_held_on_stdin()?;
    let (refused, pid) = refused_while_the_child_outlives_the_closing_wait(command)?;
    assert!(refused.is_err());
    kill_the_child(pid)?;
    drop(held);
    let pid = i32::try_from(pid)?;
    let gone = reaped(pid);
    if !gone {
        let _ = rustix::process::waitpid(
            rustix::process::Pid::from_raw(pid),
            rustix::process::WaitOptions::NOHANG,
        );
    }
    assert!(
        gone,
        "the child the seam's start let go of stayed a zombie: no thread of its own reaped it"
    );
    Ok(())
}

#[test]
fn a_leader_handed_to_the_reaper_thread_is_reaped_when_it_exits_and_its_handle_signals_no_more() -> R
{
    // A2, the handle's drop past its bound (CLT-1257, CLN4-53): a leader that has not exited is handed to a reaper
    // thread of its own, which sees it exit, cleans its group and reaps it; the handle counts as reaped from the hand-
    // over on, so it never signals the group by number again (its id may be another's once the thread reaped it). The
    // thread signals the group only after the exit: a leader that ends its own work writes its mark first.
    let dir = tempfile::tempdir()?;
    let mark = dir.path().join("ended");
    let script = format!("sleep 0.3; : > '{}'", mark.display());
    let helper =
        Direct::plain().helper(Command::new("sh").args(["-c", &script]), HelperStderr::Null)?;
    let pid = i32::try_from(helper.shared.pid())?;
    assert!(helper.shared.hand_over(), "no reaper thread");
    assert!(
        helper.shared.reaped(),
        "the handle still counts its leader as its own"
    );
    assert!(
        !helper.shared.signal_group(Signal::KILL),
        "the handed-over group was signalled by number"
    );
    let gone = reaped(pid);
    if !gone {
        let _ = rustix::process::waitpid(
            rustix::process::Pid::from_raw(pid),
            rustix::process::WaitOptions::NOHANG,
        );
    }
    assert!(
        gone,
        "the reaper thread did not reap the leader once it exited"
    );
    assert!(
        mark.exists(),
        "the reaper thread ended the leader before it exited"
    );
    drop(helper);
    Ok(())
}

/// A leader held on stdin until the test releases it, with a member that outlives its exit.
fn leader_with_member(dir: &std::path::Path) -> R<(Child, OwnedFd, i32)> {
    let member_file = dir.join("member");
    let mut command = Command::new("sh");
    command
        .args(["-c", "sleep 30 < /dev/null & echo $! > \"$1.tmp\"; mv \"$1.tmp\" \"$1\"; read release; exit 0", "reaper-test"])
        .arg(&member_file)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0);
    let child = command.spawn()?;
    let member = written_pid(&member_file)?;
    let held = pidfd_open(
        Pid::from_raw(member).ok_or("member pid")?,
        PidfdFlags::empty(),
    )?;
    Ok((child, held, member))
}

fn check_after_exit_reaper(wrapping_failure: bool) -> R {
    use std::io::Write as _;
    let dir = tempfile::Builder::new().prefix("CLN4-151-").tempdir()?;
    let (mut child, member_held, member) = leader_with_member(dir.path())?;
    let pid = Pid::from_child(&child);
    let mut release = child.stdin.take().ok_or("leader stdin")?;
    let helper = if wrapping_failure {
        // The wrapping failure's actual reaper body, after the initial bounded kill/wait has expired.
        // Enter here with a live leader to deterministically expose the after-exit group kill, independent of
        // whether the kernel happened to process the initial SIGKILL before the zero-bound try_wait.
        let registration = ledger::begin().register(child.id(), None);
        std::thread::spawn(move || reap_child_later(child, registration));
        None
    } else {
        let pidfd = pidfd_open(pid, PidfdFlags::empty())?;
        let registration = ledger::begin().register(child.id(), None);
        let helper = Helper::own(&mut child, pid, pidfd, registration);
        assert!(helper.shared.hand_over(), "no handle reaper thread");
        Some(helper)
    };
    // No kill before the leader exits. Its stdin handshake holds that boundary without a timing race.
    assert!(!ended(member), "member killed before leader exit");
    release.write_all(b"go\n")?;
    drop(release);
    let leader_reaped = reaped(pid.as_raw_pid());
    let member_ended = ends(member);
    // Exact kernel identity: even a failing mutation must leave no sleeper behind or target a reused pid.
    let _ = pidfd_send_signal(&member_held, Signal::KILL);
    assert!(ends(member), "test cleanup left its member running");
    drop(helper);
    assert!(leader_reaped, "reaper left its leader behind");
    assert!(member_ended, "reaper let a group member outlive the leader");
    Ok(())
}

#[test]
fn the_handle_reaper_ends_members_after_the_leader_exits() -> R {
    check_after_exit_reaper(false)
}

#[test]
fn the_wrapping_failure_reaper_ends_members_after_the_leader_exits() -> R {
    check_after_exit_reaper(true)
}

// DC-FLAKE35 (docs/adr/ADR-021.md decision 8d): the spawn ledger and the reaper.

static NO_THREAD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static NOT_EXITED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static CHILD_OUTLIVES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The thread construction's injection point: no `hoh-reap` thread can be made.
pub(super) fn no_thread() -> bool {
    NO_THREAD.load(std::sync::atomic::Ordering::SeqCst)
}

/// `reap_later`'s injection point: it sees no exit.
pub(super) fn not_exited() -> bool {
    NOT_EXITED.load(std::sync::atomic::Ordering::SeqCst)
}

/// `Helper::spawn_by`'s injection point (DC-FLAKE39-INJECT): the pidfd failure's kill path neither kills its child
/// nor lets its closing wait reap one that exited, so the child outlives that wait by construction and the path
/// hands it to a reaper thread, or with no thread lets its closure go, for certain. Set only around one start, in a
/// process of the test's own: the flag is process-wide.
pub(super) fn child_outlives_the_closing_wait() -> bool {
    CHILD_OUTLIVES.load(std::sync::atomic::Ordering::SeqCst)
}

fn registered(pid: u32) -> Option<Registered> {
    registrations().into_iter().find(|r| r.pid == pid)
}

/// The start time of `pid` as /proc shows it.
fn start_ticks(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(") ")?
        .1
        .split_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

#[test]
fn every_start_is_registered_until_the_wait_that_consumes_its_status() -> R {
    // DCF35R-100, -103, -404: each start of the host's (a helper, a host, a child it waits for itself) is in the ledger
    // with its start time and its owner (the HOH_ATTEMPT_ID it starts with) from the moment `spawn` returns, and goes
    // only with the wait that consumes its status.
    let helper = Direct::plain().helper(
        Command::new("sh")
            .args(["-c", "read x"])
            .env(OWNER_ENV, "p/A1")
            .stdin(std::process::Stdio::piped()),
        HelperStderr::Null,
    )?;
    let pid = helper.shared.pid();
    let entry = registered(pid).ok_or("the helper is not registered")?;
    assert_eq!(
        (entry.start, entry.owner.as_deref()),
        (start_ticks(pid), Some("p/A1"))
    );
    drop(helper.stdin);
    assert!(helper.shared.exited_within(Duration::from_secs(10)));
    assert!(
        registered(pid).is_some(),
        "seen exited, not consumed: still registered"
    );
    assert!(helper.shared.reap()?.is_some());
    assert!(registered(pid).is_none(), "consumed: no longer registered");

    let mut host = Direct::plain().host(Command::new("true").env_remove(OWNER_ENV))?;
    let pid = host.id();
    assert_eq!(
        registered(pid).map(|r| r.owner),
        Some(None),
        "removed: no owner"
    );
    host.wait()?;
    assert!(registered(pid).is_none());

    let mut child = Direct::plain().child(Command::new("sh").args(["-c", "exit 3"]))?;
    let pid = child.id();
    let inherited = std::env::var(OWNER_ENV).ok();
    assert_eq!(
        registered(pid).map(|r| r.owner),
        Some(inherited),
        "inherited owner"
    );
    assert_eq!(child.wait()?.code(), Some(3));
    assert!(registered(pid).is_none());
    // A start that fails registers nothing.
    assert!(
        failed_start_registers_nothing(&mut Command::new("/nonexistent/dcf35"), || Ok(None))?,
        "a failed start registered"
    );
    Ok(())
}

/// The owner a failed start is given: no other start of this binary has it.
const FAILED_START_OWNER: &str = "p/FLAKE30-failed-start";

/// Whether a start of `command`, which must fail, registered nothing. `meanwhile` runs between the failed start and
/// the check, as another test's start on a parallel thread can; what it starts stays registered until the check is
/// done and is then waited for. The start is told apart by an owner of its own, never by the number of
/// registrations, which other tests' starts change (FLAKE-30).
fn failed_start_registers_nothing(
    command: &mut Command,
    meanwhile: impl FnOnce() -> R<Option<Owned>>,
) -> R<bool> {
    command.env(OWNER_ENV, FAILED_START_OWNER);
    assert!(
        Direct::plain().child(command).is_err(),
        "the start did not fail"
    );
    let other = meanwhile()?;
    if let Some(other) = &other {
        assert!(
            registered(other.id()).is_some(),
            "FLAKE30-R-001: the concurrent start must be registered before the negative check"
        );
    }
    let nothing = registrations()
        .iter()
        .all(|r| r.owner.as_deref() != Some(FAILED_START_OWNER));
    if let Some(mut other) = other {
        other.wait()?;
    }
    Ok(nothing)
}

#[test]
fn a_failed_start_is_judged_by_its_own_registrations_while_another_start_registers() -> R {
    // FLAKE-30: the tests of this binary start children on parallel threads, so a start of another test can register
    // while a failed start is checked; that registration is not the failed start's.
    let nothing =
        failed_start_registers_nothing(&mut Command::new("/nonexistent/flake30"), || {
            Ok(Some(
                Direct::plain().child(
                    Command::new("sh")
                        .args(["-c", "exit 0"])
                        .env(OWNER_ENV, "p/FLAKE30-another-test"),
                )?,
            ))
        })?;
    assert!(
        nothing,
        "another test's start was taken for the failed start's registration"
    );
    Ok(())
}

#[test]
fn a_direct_child_registers_its_explicit_owner_until_wait() -> R {
    // FLAKE30-R-002: the failed-start negative is meaningful only if this same path preserves an explicit owner.
    let mut child = Direct::plain().child(
        Command::new("sh")
            .args(["-c", "exit 0"])
            .env(OWNER_ENV, "p/low10-direct-child"),
    )?;
    let pid = child.id();
    let entry = registered(pid);
    let expected_start = start_ticks(pid);
    // Reap before asserting, including with the registration/owner mutants.
    let status = child.wait()?;
    assert!(status.success());
    let entry = entry.ok_or("the direct child was not registered")?;
    assert!(
        entry.owner.as_deref() == Some("p/low10-direct-child"),
        "explicit owner missing"
    );
    assert!(
        entry.start.is_some() && entry.start == expected_start,
        "start identity missing"
    );
    assert!(
        registered(pid).is_none(),
        "wait must consume the registration"
    );
    Ok(())
}

/// Run `name`, an ignored test of this binary, in a child process of its own (it becomes a subreaper, which cannot be
/// undone): whether it passed, with its output when not.
fn in_a_child(name: &str) -> R {
    let dir = tempfile::tempdir()?;
    let log = dir.path().join("out");
    let mut child = Command::new(std::env::current_exe()?)
        .args(["--exact", name, "--ignored", "--test-threads=1"])
        .env(CHILD_TEST, "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::fs::File::create(&log)?)
        .stderr(std::process::Stdio::from(std::fs::File::create(
            dir.path().join("err"),
        )?))
        .spawn()?;
    // At most 60 s: a pass that never ends fails here, not by hanging the run.
    let end = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let text = format!(
        "{}{}",
        std::fs::read_to_string(&log).unwrap_or_default(),
        std::fs::read_to_string(dir.path().join("err")).unwrap_or_default()
    );
    if !status.is_some_and(|s| s.success()) || !text.contains("test result: ok. 1 passed") {
        return Err(format!("{name} in a child process: {status:?}\n{text}").into());
    }
    Ok(())
}

/// Set in the child process [`in_a_child`] runs: only there do the ignored tests below run.
const CHILD_TEST: &str = "HOH_SPAWN_CHILD_TEST";

fn in_child() -> bool {
    std::env::var_os(CHILD_TEST).is_some()
}

/// Whether `pid` is on this process's main thread's `children` list (where the reaper looks, F3).
fn on_main_list(pid: u32) -> bool {
    let me = std::process::id();
    std::fs::read_to_string(format!("/proc/self/task/{me}/children"))
        .is_ok_and(|list| list.split_whitespace().any(|p| p == pid.to_string()))
}

fn is_zombie(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|s| s.rsplit_once(") ").map(|(_, rest)| rest.starts_with('Z')))
        .unwrap_or(false)
}

/// Wait at most 10 s for `pid` to be a zombie on the main thread's list.
fn zombie_on_main_list(pid: u32) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while !(is_zombie(pid) && on_main_list(pid)) {
        if Instant::now() > end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

/// What became of child `pid` within 10 s: `Some(true)`, a zombie on the main thread's list; `Some(false)`, gone (a wait
/// consumed its status: nothing is left); `None`, neither (still running, or a zombie elsewhere).
fn zombie_or_gone_on_main_list(pid: u32) -> Option<bool> {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if !std::path::Path::new(&format!("/proc/{pid}")).exists() {
            return Some(false);
        }
        if is_zombie(pid) && on_main_list(pid) {
            return Some(true);
        }
        if Instant::now() > end {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A hold point the test controls: reached once, held until released.
#[derive(Default)]
struct Gate {
    state: std::sync::Mutex<(bool, bool)>,
    changed: std::sync::Condvar,
}

impl Gate {
    fn hook(self: &Arc<Self>, at: hold::Point) -> hold::Hook {
        let gate = self.clone();
        Arc::new(move |point| {
            if point == at {
                let mut state = gate.state.lock().unwrap_or_else(PoisonError::into_inner);
                state.0 = true;
                gate.changed.notify_all();
                let end = Instant::now() + Duration::from_secs(30);
                while !state.1 && Instant::now() < end {
                    state = gate
                        .changed
                        .wait_timeout(state, Duration::from_millis(50))
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                }
            }
        })
    }

    fn reached(&self) -> bool {
        let end = Instant::now() + Duration::from_secs(10);
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        while !state.0 && Instant::now() < end {
            state = self
                .changed
                .wait_timeout(state, Duration::from_millis(50))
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

/// Run `start` on a helper thread that then exits (joined): what it started moves to the main thread's list (G1).
fn on_a_thread_that_exits<T: Send + 'static>(start: impl FnOnce() -> T + Send + 'static) -> R<T> {
    std::thread::spawn(start)
        .join()
        .map_err(|_| "the helper thread panicked".into())
}

/// A child that ends only when it is killed or its stdin closes: `read` on a socket whose other end the caller holds
/// and drops when done. The seam's starts use it in place of a `sleep`: a child with a clock of its own ends by that
/// clock, so a wait that blocks on it returns, and nothing would show that it blocked.
fn child_held_on_stdin() -> R<(Command, std::os::unix::net::UnixStream)> {
    let (theirs, held) = std::os::unix::net::UnixStream::pair()?;
    let mut command = Command::new("sh");
    command
        .args(["-c", "read x"])
        .stdin(std::process::Stdio::from(OwnedFd::from(theirs)))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    Ok((command, held))
}

/// [`Helper::spawn_by`] through the pidfd failure's kill path with the seam set: the pidfd refused (EMFILE), bound
/// zero (no wait before the closing one), on a thread that exits. The seam is cleared as soon as the start returned,
/// a panic included. The start's answer and the child's pid.
fn refused_while_the_child_outlives_the_closing_wait(
    command: Command,
) -> R<(io::Result<Helper>, u32)> {
    CHILD_OUTLIVES.store(true, std::sync::atomic::Ordering::SeqCst);
    let answer = on_a_thread_that_exits(|| {
        let mut command = command;
        let seen = std::sync::Mutex::new(0u32);
        let refused = Helper::spawn_by(
            &mut command,
            &|pid| {
                *seen.lock().unwrap_or_else(PoisonError::into_inner) =
                    pid.as_raw_pid().unsigned_abs();
                Err(io::Error::from_raw_os_error(24))
            },
            Duration::ZERO,
        );
        (
            refused,
            seen.into_inner().unwrap_or_else(PoisonError::into_inner),
        )
    });
    CHILD_OUTLIVES.store(false, std::sync::atomic::Ordering::SeqCst);
    let (refused, pid) = answer?;
    Ok((refused, pid))
}

/// What the kill path does when it kills: SIGKILL the process group of the child `pid`, a group of its own.
fn kill_the_child(pid: u32) -> R<()> {
    kill_process_group(
        Pid::from_raw(i32::try_from(pid)?).ok_or("the child's pid")?,
        Signal::KILL,
    )?;
    Ok(())
}

#[test]
fn a_start_whose_pidfd_cannot_be_opened_stays_registered_until_its_reaper_thread_waits() -> R {
    in_a_child("spawn::tests::child_a_start_whose_pidfd_cannot_be_opened_stays_registered")
}

#[test]
#[ignore = "run in a child process by its outer test"]
fn child_a_start_whose_pidfd_cannot_be_opened_stays_registered() -> R {
    if !in_child() {
        return Ok(());
    }
    become_subreaper()?;
    let gate = Arc::new(Gate::default());
    hold::set(Some(gate.hook(hold::Point::ChildSeen)));
    // Under the seam the closing wait met this child alive, so its reaper thread exists for certain
    // (DC-FLAKE39-INJECT, FLK3639-R-101: before, the kernel could process the kill path's own SIGKILL before that
    // wait, which then consumed the status and made no thread, and the premise below was the kernel's timing).
    // The test ends the child now, as that path would have before its wait.
    let (command, held) = child_held_on_stdin()?;
    let (refused, pid) = refused_while_the_child_outlives_the_closing_wait(command)?;
    assert!(refused.is_err());
    kill_the_child(pid)?;
    drop(held);
    // Its reaper thread saw it exit and is held before its wait.
    assert!(gate.reached(), "reap_child_later never saw it exit");
    assert!(
        zombie_on_main_list(pid),
        "premise: a zombie on the main thread's list"
    );
    assert!(registered(pid).is_some(), "premise: still registered");
    assert_eq!(
        reap(),
        Pass::NoCandidate,
        "the pass took a registered child"
    );
    assert!(is_zombie(pid), "the pass reaped it");
    gate.release();
    let end = Instant::now() + Duration::from_secs(10);
    while registered(pid).is_some() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    hold::set(None);
    assert!(
        registered(pid).is_none(),
        "its registration outlived its wait"
    );
    assert!(
        !std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "its wait did not reap it"
    );
    Ok(())
}

// FLK3639-R-300: unlike the live child in the sibling test, this one has already
// exited when the zero-bound wait asks its question. The reaper still owns the status.
#[test]
fn a_child_already_exited_at_the_closing_wait_keeps_its_status_for_the_reaper() -> R {
    in_a_child("spawn::tests::child_already_exited_at_the_closing_wait")
}

#[test]
#[ignore = "run in a child process by its outer test"]
fn child_already_exited_at_the_closing_wait() -> R {
    if !in_child() {
        return Ok(());
    }
    let gate = Arc::new(Gate::default());
    hold::set(Some(gate.hook(hold::Point::ChildSeen)));
    let seen = std::cell::Cell::new(0);
    CHILD_OUTLIVES.store(true, std::sync::atomic::Ordering::SeqCst);
    let refused = Helper::spawn_by(
        &mut Command::new("true"),
        &|pid| {
            if !exited(|| WaitId::Pid(pid)) {
                return Err(io::Error::other("did not see the child exit"));
            }
            seen.set(pid.as_raw_pid());
            Err(io::Error::from_raw_os_error(24))
        },
        Duration::ZERO,
    );
    CHILD_OUTLIVES.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(refused.unwrap_err().raw_os_error(), Some(24));
    let pid = u32::try_from(seen.get())?;
    let reached = gate.reached();
    let pending = is_zombie(pid) && registered(pid).is_some();
    gate.release();
    hold::set(None);
    assert!(reached, "the reaper did not receive the unconsumed status");
    assert!(
        pending,
        "the exited leader must remain registered until reaped"
    );
    assert!(reaped(seen.get()), "the reaper left a zombie");
    Ok(())
}

// FLK3639-R-301: no delayed thread can satisfy this observation, nor do we wait
// for the leader after spawn_by returns. The normal kill and END_WAIT loop run.
#[test]
fn pidfd_failure_reaps_the_leader_before_returning_without_a_reaper_thread() -> R {
    in_a_child("spawn::tests::child_pidfd_failure_without_a_reaper_thread")
}

#[test]
#[ignore = "run in a child process by its outer test"]
fn child_pidfd_failure_without_a_reaper_thread() -> R {
    if !in_child() {
        return Ok(());
    }
    let (mut command, held) = child_held_on_stdin()?;
    let seen = std::cell::Cell::new(None);
    NO_THREAD.store(true, std::sync::atomic::Ordering::SeqCst);
    let refused = Helper::spawn_by(
        &mut command,
        &|pid| {
            seen.set(Some(pid));
            Err(io::Error::from_raw_os_error(24))
        },
        END_WAIT,
    );
    NO_THREAD.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(refused.unwrap_err().raw_os_error(), Some(24));
    let pid = seen.get().ok_or("leader was not started")?;
    let status = waitid(
        WaitId::Pid(pid),
        WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG,
    );
    drop(held);
    if status.is_ok() {
        // Clean up only our own child on a regression, after the observation.
        rustix::process::waitpid(Some(pid), rustix::process::WaitOptions::empty())?;
    }
    assert!(
        matches!(status, Err(rustix::io::Errno::CHILD)),
        "leader still waitable at spawn_by return: {status:?}"
    );
    assert!(registered(pid.as_raw_pid().unsigned_abs()).is_none());
    Ok(())
}

#[test]
fn a_handed_over_leader_stays_registered_until_reap_later_reaps_it() -> R {
    in_a_child("spawn::tests::child_a_handed_over_leader_stays_registered")
}

#[test]
#[ignore = "run in a child process by its outer test"]
fn child_a_handed_over_leader_stays_registered() -> R {
    if !in_child() {
        return Ok(());
    }
    become_subreaper()?;
    let gate = Arc::new(Gate::default());
    hold::set(Some(gate.hook(hold::Point::LeaderSeen)));
    let helper = on_a_thread_that_exits(|| {
        Direct::plain().helper(Command::new("sleep").arg("0.2"), HelperStderr::Null)
    })??;
    let pid = helper.shared.pid();
    assert!(helper.shared.hand_over(), "no reaper thread");
    assert!(gate.reached(), "reap_later never saw it exit");
    assert!(
        zombie_on_main_list(pid),
        "premise: a zombie on the main thread's list"
    );
    assert!(
        registered(pid).is_some(),
        "premise: still registered (the handle counts it reaped)"
    );
    assert_eq!(
        reap(),
        Pass::NoCandidate,
        "the pass took a registered leader"
    );
    assert!(is_zombie(pid), "the pass reaped it");
    gate.release();
    let end = Instant::now() + Duration::from_secs(10);
    while registered(pid).is_some() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    hold::set(None);
    assert!(
        registered(pid).is_none(),
        "its registration outlived its wait"
    );
    assert!(
        !std::path::Path::new(&format!("/proc/{pid}")).exists(),
        "reap_later did not reap it"
    );
    drop(helper);
    Ok(())
}

#[test]
fn a_registration_goes_when_nobody_will_wait() -> R {
    in_a_child("spawn::tests::child_a_registration_goes_when_nobody_will_wait")
}

#[test]
#[ignore = "run in a child process by its outer test"]
fn child_a_registration_goes_when_nobody_will_wait() -> R {
    if !in_child() {
        return Ok(());
    }
    become_subreaper()?;
    // The next pass reaps it and nothing of it stays: what follows the premise, for a zombie on the main thread's list.
    let reaped_by_a_pass = |pid: u32, what: &str| {
        assert!(
            matches!(reap(), Pass::Reaped(n) if n >= 1),
            "{what}: the next pass did not reap it"
        );
        assert!(
            !std::path::Path::new(&format!("/proc/{pid}")).exists(),
            "{what}: left a zombie"
        );
    };
    let taken = |pid: u32, what: &str| -> R {
        assert!(registered(pid).is_none(), "{what}: still registered");
        assert!(
            zombie_on_main_list(pid),
            "{what}: premise, a zombie on the main thread's list"
        );
        reaped_by_a_pass(pid, what);
        Ok(())
    };
    // No pidfd and no reaper thread: the thread's closure goes, with the registration (a child still running then:
    // a zombie for the next pass). Under the seam (DC-FLAKE39-INJECT) the child outlives the kill path's closing wait
    // by construction: that path neither killed it nor could reap it, so no wait before [`taken`] consumed its
    // status, and nothing of what follows is the kernel's timing. Before (FLAKE-39, the pre-pr failure of 2026-12-10)
    // the start's own kill and closing wait could consume the status, the test accepted both outcomes, and a closing
    // wait that blocks (M39-6) went undetected (FLK3639-R-102).
    NO_THREAD.store(true, std::sync::atomic::Ordering::SeqCst);
    let (command, held) = child_held_on_stdin()?;
    let answer = refused_while_the_child_outlives_the_closing_wait(command);
    NO_THREAD.store(false, std::sync::atomic::Ordering::SeqCst);
    let (refused, pid) = answer?;
    assert!(refused.is_err());
    // What the kill path does when it kills: the child is a zombie for the next pass.
    kill_the_child(pid)?;
    drop(held);
    taken(pid, "no reaper thread")?;
    // FLAKE-39: the same start without the seam, its child exited by the closing wait: the one place that accepts
    // "gone". A killed process exits when the kernel gets to it, not when the kill path's `try_wait` runs: a zombie by
    // then has its status consumed by that wait, and the registration goes with it. Forced here (killed, and seen exit
    // without consuming its status, in the pidfd seam, before the kill path runs); met by timing in 1 of 9000 starts
    // at a load of 2, and the pre-pr run of 2026-12-10 had 16 sessions loading the machine.
    NO_THREAD.store(true, std::sync::atomic::Ordering::SeqCst);
    let pid = on_a_thread_that_exits(|| {
        let seen = std::sync::Mutex::new(0u32);
        let _ = Helper::spawn_by(
            Command::new("sleep")
                .arg("30")
                .stderr(std::process::Stdio::null()),
            &|pid| {
                // Killed here, and seen exit without consuming its status: the kill path's wait finds it exited.
                let _ = kill_process_group(pid, Signal::KILL);
                let _ = waitid(
                    WaitId::Pid(pid),
                    WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
                );
                *seen.lock().unwrap_or_else(PoisonError::into_inner) =
                    pid.as_raw_pid().unsigned_abs();
                Err(io::Error::from_raw_os_error(24))
            },
            Duration::ZERO,
        );
        seen.into_inner().unwrap_or_else(PoisonError::into_inner)
    })?;
    NO_THREAD.store(false, std::sync::atomic::Ordering::SeqCst);
    assert!(registered(pid).is_none(), "still registered");
    assert_eq!(
        zombie_or_gone_on_main_list(pid),
        Some(false),
        "the closing wait consumed its status: it is gone"
    );
    assert_eq!(reap(), Pass::NoCandidate, "a pass found a zombie to reap");
    // reap_later sees no exit: it returns, and the registration with it.
    NOT_EXITED.store(true, std::sync::atomic::Ordering::SeqCst);
    let helper = on_a_thread_that_exits(|| {
        Direct::plain().helper(Command::new("sleep").arg("0.1"), HelperStderr::Null)
    })??;
    let pid = helper.shared.pid();
    assert!(helper.shared.hand_over());
    let end = Instant::now() + Duration::from_secs(10);
    while registered(pid).is_some() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    NOT_EXITED.store(false, std::sync::atomic::Ordering::SeqCst);
    taken(pid, "reap_later saw no exit")?;
    drop(helper);
    // A child the host waits for itself, its handle dropped unwaited.
    let child = on_a_thread_that_exits(|| {
        Direct::plain().child(Command::new("true").env_remove(OWNER_ENV))
    })??;
    let pid = child.id();
    drop(child);
    taken(pid, "a handle dropped unwaited")?;
    Ok(())
}

#[test]
fn the_reaper_takes_an_adopted_zombie_and_never_a_registered_child() -> R {
    in_a_child("spawn::tests::child_the_reaper_takes_an_adopted_zombie")
}

#[test]
#[ignore = "run in a child process by its outer test"]
fn child_the_reaper_takes_an_adopted_zombie() -> R {
    if !in_child() {
        return Ok(());
    }
    become_subreaper()?;
    // An orphan the subreaper adopts: sh starts a sleep in the background and exits; the sleep ends later.
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("orphan");
    let mut sh = Direct::plain().child(
        Command::new("sh")
            .args([
                "-c",
                "sleep 0.2 & echo $! > \"$1.tmp\"; mv \"$1.tmp\" \"$1\"",
                "orphan",
            ])
            .arg(&file),
    )?;
    sh.wait()?;
    let orphan = u32::try_from(written_pid(&file)?)?;
    // A registered child, started on a thread that exits, seen exited by its owner without consuming it.
    let mut owned = on_a_thread_that_exits(|| {
        Direct::plain().child(Command::new("sh").args(["-c", "exit 5"]))
    })??;
    let pid = owned.id();
    assert!(
        zombie_on_main_list(pid),
        "premise: the registered child is a zombie on the main thread's list"
    );
    assert!(
        zombie_on_main_list(orphan),
        "premise: the adopted orphan is a zombie on the main thread's list"
    );
    assert!(
        matches!(reap(), Pass::Reaped(1)),
        "the pass did not take exactly the orphan"
    );
    assert!(
        !std::path::Path::new(&format!("/proc/{orphan}")).exists(),
        "the orphan's zombie stayed"
    );
    assert_eq!(
        owned.wait()?.code(),
        Some(5),
        "the owner lost its child's status"
    );
    // Many starts and orphans at once while passes run: every owner gets its own status.
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reaper = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                let _ = reap();
                std::thread::sleep(Duration::from_millis(1));
            }
        })
    };
    let owners: Vec<_> = (0..16)
        .map(|i| {
            std::thread::spawn(move || -> Result<Vec<(i32, Option<i32>)>, String> {
                let mut got = Vec::new();
                for j in 0..8 {
                    let code = (i * 8 + j) % 100;
                    let mut child = Direct::plain()
                        .child(
                            Command::new("sh").args(["-c", &format!("(sleep 0.01) & exit {code}")]),
                        )
                        .map_err(|e| e.to_string())?;
                    got.push((code, child.wait().map_err(|e| e.to_string())?.code()));
                }
                Ok(got)
            })
        })
        .collect();
    let mut wrong = Vec::new();
    for owner in owners {
        let got = owner.join().map_err(|_| "an owner panicked")??;
        wrong.extend(got.into_iter().filter(|(want, got)| Some(*want) != *got));
    }
    std::thread::sleep(Duration::from_millis(100));
    let _ = reap();
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = reaper.join();
    assert!(wrong.is_empty(), "owners got another status: {wrong:?}");
    Ok(())
}

#[test]
fn a_std_owner_gets_its_childs_exit_status_while_the_reaper_runs() -> R {
    in_a_child("spawn::tests::child_a_std_owner_gets_its_childs_exit_status")
}

#[test]
#[ignore = "run in a child process by its outer test"]
fn child_a_std_owner_gets_its_childs_exit_status() -> R {
    if !in_child() {
        return Ok(());
    }
    become_subreaper()?;
    // git's and discovery's use: started in a group of its own, its exit seen without consuming it, its group killed,
    // a pass, then the wait.
    let mut child = on_a_thread_that_exits(|| {
        Direct::plain().child(Command::new("sh").args(["-c", "exit 7"]).process_group(0))
    })??;
    let pid = child.id();
    let group = Pid::from_raw(i32::try_from(pid)?).ok_or("pid")?;
    assert!(
        zombie_on_main_list(pid),
        "premise: a zombie on the main thread's list"
    );
    assert!(matches!(
        waitid(
            WaitId::Pid(group),
            WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG
        ),
        Ok(Some(_))
    ));
    let _ = kill_process_group(group, Signal::KILL);
    let _ = reap();
    assert_eq!(
        child.wait()?.code(),
        Some(7),
        "the reaper took the owner's status"
    );
    Ok(())
}

#[test]
fn an_in_process_reaper_does_nothing_unless_a_subreaper() -> R {
    // DCF35R-603: a pass in a process that is not a verified subreaper returns at once, reaping nothing.
    if is_subreaper() {
        return Err("the lib test process is a subreaper".into());
    }
    assert_eq!(reap(), Pass::NotSubreaper);
    Ok(())
}

#[test]
fn a_pass_with_no_candidate_lets_the_next_caller_run_within_two_passes() -> R {
    in_a_child("spawn::tests::child_a_pass_with_no_candidate")
}

#[test]
#[ignore = "run in a child process by its outer test"]
fn child_a_pass_with_no_candidate() -> R {
    if !in_child() {
        return Ok(());
    }
    // DCF35R-602: "a pass is running" is cleared on every return, a pass with no candidate included.
    become_subreaper()?;
    assert_eq!(reap(), Pass::NoCandidate);
    let at = Instant::now();
    assert_eq!(reap(), Pass::NoCandidate);
    assert!(
        at.elapsed() < REAPER_WAIT * 2,
        "a later caller waited {:?}",
        at.elapsed()
    );
    Ok(())
}

/// What a child sees of what it inherits from the thread that starts it, or from the process. Of the signals that wait
/// only the limit (T10RSS-R-304): their count is that of every process of the user.
const INHERITED: &str = "sed -n 's|^SigQ:.*/|SigQ: /|p' /proc/self/status; \
    grep -E '^(Umask|Uid|Gid|Groups|Sig(Blk|Ign)|Cap|NoNewPrivs|Seccomp|Speculation|Cpus|Mems)' \
    /proc/self/status; cut -d' ' -f 18,19,40,41 /proc/self/stat; cat /proc/self/cgroup /proc/self/oom_score_adj \
    /proc/self/personality /proc/self/timerslack_ns /proc/self/attr/current; for n in /proc/self/ns/*; do \
    readlink $n; done; ulimit -a; pwd";

fn inherited() -> R<Vec<u8>> {
    let mut child = Direct::plain().child(
        Command::new("sh")
            .args(["-c", INHERITED])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null()),
    )?;
    let mut said = Vec::new();
    io::Read::read_to_end(&mut child.stdout.take().ok_or("no stdout")?, &mut said)?;
    child.wait()?;
    Ok(said)
}

/// The thread of this process that has child `pid`, and its name.
fn thread_of(pid: u32) -> R<Option<(std::path::PathBuf, String)>> {
    for task in std::fs::read_dir("/proc/self/task")? {
        let task = task?.path();
        // One that ended since it was listed has no child.
        let children = std::fs::read_to_string(task.join("children")).unwrap_or_default();
        if children.split_whitespace().any(|p| p == pid.to_string()) {
            let name = std::fs::read_to_string(task.join("comm"))?;
            return Ok(Some((task, name.trim_end().to_owned())));
        }
    }
    Ok(None)
}

#[test]
fn t10rss_r300_each_child_has_a_thread_of_its_own_for_as_long_as_it_is_waited_for() -> R {
    in_a_child("spawn::tests::child_each_child_has_a_thread_of_its_own")
}

#[test]
#[ignore = "run in a child process by its outer test"]
fn child_each_child_has_a_thread_of_its_own() -> R {
    if !in_child() {
        return Ok(());
    }
    let before = inherited()?;
    assert!(before.len() > 500, "{}", String::from_utf8_lossy(&before));
    start_on_own_threads();
    // What a child inherits is what it did.
    let now = inherited()?;
    assert_eq!(
        String::from_utf8_lossy(&now),
        String::from_utf8_lossy(&before)
    );
    // A start that hangs holds back no other.
    let gate = Arc::new(Gate::default());
    hold::set(Some(gate.hook(hold::Point::Counted)));
    let hangs = std::thread::spawn(|| Direct::plain().child(&mut Command::new("true")));
    let reached = gate.reached();
    hold::set(None);
    let (started, starts) = mpsc::channel();
    std::thread::spawn(move || started.send(Direct::plain().child(&mut Command::new("true"))));
    let other = starts.recv_timeout(Duration::from_secs(10));
    gate.release();
    assert!(reached, "no start came to its hold point");
    assert!(
        other
            .map_err(|_| "a start waited for another that hangs")??
            .wait()?
            .success()
    );
    assert!(hangs.join().map_err(|_| "it panicked")??.wait()?.success());
    // Many callers at once, each ending as soon as it has its child: each gets its own, with its owner, and its command
    // back.
    const CALLERS: usize = 32;
    let at_once = Arc::new(std::sync::Barrier::new(CALLERS));
    let callers: Vec<_> = (0..CALLERS)
        .map(|n| {
            let at_once = at_once.clone();
            std::thread::spawn(move || {
                let mut command = Command::new("sh");
                command
                    .args(["-c", "read x; exit $0", &n.to_string()])
                    .env(OWNER_ENV, format!("p/caller-{n}"))
                    .stdin(std::process::Stdio::piped());
                at_once.wait();
                let child = Direct::plain().child(&mut command);
                (child, command)
            })
        })
        .collect();
    let mut children = Vec::new();
    for (n, caller) in callers.into_iter().enumerate() {
        let (child, command) = caller.join().map_err(|_| "a caller panicked")?;
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(command.get_program(), "sh");
        assert_eq!(args[2], n.to_string().as_str());
        children.push(child?);
    }
    let mut threads = Vec::new();
    for child in &children {
        let (thread, name) = thread_of(child.id())?.ok_or("a child of no thread")?;
        assert_eq!(name, "hoh-child");
        assert!(!threads.contains(&thread), "two children of one thread");
        threads.push(thread);
    }
    for (n, child) in children.iter_mut().enumerate() {
        let pid = child.id();
        let entry = registered(pid).ok_or("not registered")?;
        assert_eq!(entry.owner, Some(format!("p/caller-{n}")));
        assert_eq!(entry.start, start_ticks(pid));
        drop(child.stdin.take());
        assert_eq!(child.wait()?.code(), Some(i32::try_from(n)?));
        assert!(registered(pid).is_none());
    }
    // A program that is not there is that start's error, as without the thread, and nothing is registered.
    let mut missing = Command::new("/nonexistent/t10rss");
    let refused = Direct::plain()
        .helper(&mut missing, HelperStderr::Null)
        .err()
        .ok_or("it started")?;
    assert_eq!(refused.kind(), io::ErrorKind::NotFound);
    assert_eq!(missing.get_program(), "/nonexistent/t10rss");
    assert!(failed_start_registers_nothing(&mut missing, || Ok(None))?);
    // No thread stays when its child is waited for, or never came to be.
    let end = Instant::now() + Duration::from_secs(10);
    let left = || -> R<usize> {
        let tasks = std::fs::read_dir("/proc/self/task")?;
        let names = tasks.filter_map(|task| std::fs::read(task.ok()?.path().join("comm")).ok());
        Ok(names.filter(|name| name == b"hoh-child\n").count())
    };
    while left()? > 0 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(left()?, 0, "threads without a child stayed");
    Ok(())
}

#[test]
fn t10rss_r301_a_child_nobody_waits_for_goes_to_the_reaper() -> R {
    in_a_child("spawn::tests::child_a_child_nobody_waits_for_goes_to_the_reaper")
}

#[test]
#[ignore = "run in a child process by its outer test"]
fn child_a_child_nobody_waits_for_goes_to_the_reaper() -> R {
    if !in_child() {
        return Ok(());
    }
    become_subreaper()?;
    start_on_own_threads();
    let reaped = |pid: u32, what: &str| {
        assert!(registered(pid).is_none(), "{what}: still registered");
        assert!(
            zombie_on_main_list(pid),
            "{what}: no zombie on the main thread's list"
        );
        assert_eq!(reap(), Pass::Reaped(1), "{what}");
        assert!(!is_zombie(pid), "{what}: left a zombie");
    };
    // Its handle dropped unwaited: once it ended, and while it runs.
    for command in ["exit 0", "sleep 0.3"] {
        let child = Direct::plain().child(Command::new("sh").args(["-c", command]))?;
        let pid = child.id();
        assert!(command != "exit 0" || ends(i32::try_from(pid)?));
        drop(child);
        reaped(pid, command);
    }
    // Its start panicked before it was registered.
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("pid");
    hold::set(Some(Arc::new(|at| {
        assert!(at != hold::Point::Unregistered, "a start that panics")
    })));
    let refused = Direct::plain()
        .child(
            Command::new("sh")
                .args(["-c", "echo $$ > \"$0.tmp\"; mv \"$0.tmp\" \"$0\""])
                .arg(&file),
        )
        .err();
    hold::set(None);
    assert_eq!(
        refused.ok_or("it started")?.to_string(),
        "its start panicked"
    );
    reaped(u32::try_from(written_pid(&file)?)?, "a start that panicked");
    Ok(())
}

#[test]
fn t10rss_r306_a_start_without_its_thread_is_an_error_and_gives_the_command_back() -> R {
    in_a_child("spawn::tests::child_a_start_without_its_thread_gives_the_command_back")
}

#[test]
#[ignore = "run in a child process by its outer test"]
fn child_a_start_without_its_thread_gives_the_command_back() -> R {
    if !in_child() {
        return Ok(());
    }
    start_on_own_threads();
    let mut command = Command::new("sh");
    command.args(["-c", "exit $T10RSS"]).env("T10RSS", "7");
    let whole = format!("{command:?}");
    // It cannot be made.
    NO_THREAD.store(true, std::sync::atomic::Ordering::SeqCst);
    let refused = Direct::plain().child(&mut command).err();
    NO_THREAD.store(false, std::sync::atomic::Ordering::SeqCst);
    refused.ok_or("it started without a thread")?;
    assert_eq!(format!("{command:?}"), whole);
    // It dies with the start in its hands.
    for point in [hold::Point::Counted, hold::Point::Unregistered] {
        hold::set(Some(Arc::new(move |at| {
            assert!(at != point, "a start that panics")
        })));
        let refused = Direct::plain().child(&mut command).err();
        hold::set(None);
        assert_eq!(
            refused.ok_or("it started")?.to_string(),
            "its start panicked"
        );
        assert_eq!(format!("{command:?}"), whole);
        assert!(registrations().is_empty());
    }
    // So it does when what it panicked with panics again as it is dropped (T10RSS-R-400): that must not end the process.
    hold::set(Some(Arc::new(|_| std::panic::panic_any(PanicsAgain))));
    let refused = Direct::plain().child(&mut command).err();
    hold::set(None);
    assert_eq!(
        refused.ok_or("it started")?.to_string(),
        "its start panicked"
    );
    assert_eq!(format!("{command:?}"), whole);
    assert_eq!(Direct::plain().child(&mut command)?.wait()?.code(), Some(7));
    Ok(())
}

struct PanicsAgain;

impl Drop for PanicsAgain {
    fn drop(&mut self) {
        panic!("dropped");
    }
}

/// Executes its arguments up to `--` with exactly the environment after it: a name may stand there twice.
const RAW: &str = "import ctypes, os, sys
cut = sys.argv.index('--')
array = lambda all: (ctypes.c_char_p * (len(all) + 1))(*map(os.fsencode, all), None)
ctypes.CDLL(None).execve(os.fsencode(sys.argv[1]), array(sys.argv[1:cut]), array(sys.argv[cut + 1:]))
sys.exit('not executed')";

/// T10RSS-R-302: a process takes from its children the arena limit and the mark that it gave itself, nothing else: the
/// rest of the environment goes to them as it is, a mark of another process and a name that stands twice included.
#[test]
fn t10rss_r302_a_child_gets_the_environment_as_it_is_but_for_what_this_process_set_itself() -> R {
    let test = "spawn::tests::child_a_child_gets_the_environment_as_it_is";
    let stale = [
        "HOH_HOST_ARENAS=1 1 4 old",
        "MALLOC_ARENA_MAX=7",
        "GLIBC_TUNABLES=glibc.malloc.arena_max=5",
        "GLIBC_TUNABLES=glibc.malloc.tcache_count=3",
    ];
    for own in [None, Some("T10RSS_OWN=1")] {
        let out = Command::new("python3")
            .args(["-c", RAW])
            .arg(std::env::current_exe()?)
            .args(["--exact", test, "--ignored", "--test-threads=1", "--"])
            .arg(format!("{CHILD_TEST}=1"))
            .args(own)
            .args(stale)
            .output()?;
        let said = String::from_utf8_lossy(&out.stdout);
        if !out.status.success() || !said.contains("1 passed") {
            let why = String::from_utf8_lossy(&out.stderr);
            return Err(format!("{own:?}: {}: {said}{why}", out.status).into());
        }
    }
    Ok(())
}

#[test]
#[ignore = "run in a child process by its outer test"]
fn child_a_child_gets_the_environment_as_it_is() -> R {
    if !in_child() {
        return Ok(());
    }
    let own = std::env::var_os("T10RSS_OWN").is_some();
    if own {
        arena_limit_is_own();
    }
    let mut child = Direct::plain().child(
        Command::new("/bin/cat")
            .arg("/proc/self/environ")
            .stdout(std::process::Stdio::piped()),
    )?;
    let mut its = Vec::new();
    io::Read::read_to_end(&mut child.stdout.take().ok_or("no stdout")?, &mut its)?;
    child.wait()?;
    let names = |set: &[u8]| -> Vec<String> {
        let set = String::from_utf8_lossy(set);
        let names = set.split_terminator('\0').map(|set| set.split('=').next());
        names
            .map(|name| name.unwrap_or_default().to_owned())
            .collect()
    };
    if own {
        let names = names(&its);
        assert!(names.contains(&"T10RSS_OWN".to_owned()), "{names:?}");
        assert!(
            !names
                .iter()
                .any(|n| n == ARENA_LIMIT_ENV || n == OWN_ARENA_LIMIT_ENV)
        );
    } else {
        let set = std::fs::read("/proc/self/environ")?;
        assert_eq!(names(&its), names(&set));
        assert!(its == set, "a value differs");
    }
    Ok(())
}

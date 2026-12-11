//! Process observers of the cancel step: the functions of crates/hoh-agents/tests/live/mod.rs (processes by working
//! directory and ancestry, a tool's process and group after a cancel, zombies included, and a deadline judged after
//! each scan), copied because a test binary of hoh-app cannot include another crate's test module without `#[path]`;
//! `processes_in` reads /proc through the live check's classifier (DC-S2D1-PROCREAD).

use hoh_agents::identity::{after_command_name, group_empty, group_left};
use std::path::Path;
use std::time::{Duration, Instant};

pub type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Processes whose working directory is inside `dir` (a tool run that outlived its turn, in any process group):
/// [`processes_in_scan`] as one look (`observe::look`).
pub fn processes_in(dir: &Path) -> R<Vec<u32>> {
    let _look = super::observe::look();
    processes_in_scan(dir)
}

/// [`processes_in`]'s scan, unlocked (a test that holds `LOOKS` itself). Every read through the classifier
/// (DC-S2D1-PROCREAD P1, audit row 14): the listing of /proc or a stat failing is an error, never "none"; a working
/// directory that cannot be read is an error naming the pid (every such pid of the scan) unless the process provably is
/// not a turn's (`observe::may_be_ours`: another real uid, or older than this test); a process gone is not in `dir`.
pub fn processes_in_scan(dir: &Path) -> R<Vec<u32>> {
    use super::observe::{self, Procfs, Reads as _};
    let (mut found, mut problems) = (Vec::new(), Vec::new());
    for pid in Procfs.pids()? {
        let Some(stat) = observe::stat_read(pid)? else {
            continue;
        };
        match observe::proc_read(&Procfs, pid, stat.start, "cwd", Procfs.link(pid, "cwd")) {
            Ok(Some(cwd)) => {
                if cwd.starts_with(dir) {
                    found.push(pid);
                }
            }
            Ok(None) => {}
            Err(problem) => {
                if observe::may_be_ours(pid, stat.start)? {
                    problems.push(problem);
                }
            }
        }
    }
    if problems.is_empty() {
        Ok(found)
    } else {
        Err(problems.join("; ").into())
    }
}

/// `(state, ppid, pgrp)` of `pid` from /proc, zombies included; `None` only when its stat is gone (ENOENT, or ESRCH
/// while being reaped). Any other failed read, or a stat without those fields, is an error (convention v2). A
/// released task's pgrp (-1) reads as 0: it is in no group.
pub fn stat_of(pid: u32) -> R<Option<(char, u32, u32)>> {
    let stat = match std::fs::read(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(3) => {
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    };
    let unreadable = || format!("/proc/{pid}/stat: {:?}", String::from_utf8_lossy(&stat));
    let mut rest = after_command_name(&stat)
        .ok_or_else(unreadable)?
        .split_whitespace();
    let state = rest
        .next()
        .and_then(|s| s.chars().next())
        .ok_or_else(unreadable)?;
    let ppid: u32 = rest.next().ok_or_else(unreadable)?.parse()?;
    let pgrp: i32 = rest.next().ok_or_else(unreadable)?.parse()?;
    Ok(Some((state, ppid, u32::try_from(pgrp).unwrap_or(0))))
}

/// Whether `pid` is a descendant of `ancestor`.
pub fn descends_from(pid: u32, ancestor: u32) -> bool {
    let mut at = pid;
    for _ in 0..64 {
        match stat_of(at) {
            Ok(Some((_, ppid, _))) if ppid == ancestor => return true,
            Ok(Some((_, ppid, _))) if ppid > 1 => at = ppid,
            _ => return false,
        }
    }
    false
}

/// `sleep 120` processes started by `agent` (its descendants) working in `dir`: (pid, process group).
/// A presence finder: a listing of /proc that fails finds none, which leaves the test with no live tool, a problem it
/// reports (never a pass).
pub fn tool_sleeps(dir: &Path, agent: u32) -> Vec<(u32, u32)> {
    processes_in(dir)
        .unwrap_or_default()
        .into_iter()
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|c| c == b"sleep\x00120\x00")
        })
        .filter(|pid| descends_from(*pid, agent))
        .filter_map(|pid| Some((pid, stat_of(pid).ok()??.2)))
        .collect()
}

/// What is left of group `pgid`: nothing when the kernel finds no member (zombies count: identity::group_empty);
/// otherwise its members by a scan, for the message only, or the group's own number when the scan, not atomic, finds
/// none or fails (ADR-022 decision 10, convention v2: a group is empty only by the kernel's look-up; CIR-001).
fn group_still(pgid: u32) -> Vec<u32> {
    if group_empty(pgid) {
        return Vec::new();
    }
    match group_left(pgid, 0) {
        Ok(members) if !members.is_empty() => members,
        _ => vec![pgid],
    }
}

/// Processes of `tools` (pid, group) still there, zombies included: each group by the kernel's look-up, each pid by
/// its stat (a look that fails is an error, never "gone"; M2T07R-1150).
pub fn left_of(tools: &[(u32, u32)]) -> R<Vec<u32>> {
    let mut left = Vec::new();
    for (pid, pgid) in tools {
        left.extend(group_still(*pgid));
        if stat_of(*pid)?.is_some() {
            left.push(*pid);
        }
    }
    left.sort_unstable();
    left.dedup();
    Ok(left)
}

/// What is left of a cancelled turn: the agent's group (`leader`'s, by the kernel), its tools' processes and groups,
/// and any process working in `repo`. A look that fails is an error, so a turn is never taken for cleared on a failed
/// look.
pub fn left_after(leader: u32, tools: &[(u32, u32)], repo: &Path) -> R<Vec<u32>> {
    let mut left = group_still(leader);
    left.extend(left_of(tools)?);
    left.extend(processes_in(repo)?);
    Ok(left)
}

/// When a check of `clear` that held ended, polled from `at` until `at + bound`; `None` if none held by then. The time
/// is taken after each check, so a scan that ends past the bound is too late (M1T03R-15).
pub async fn clear_by(
    at: Instant,
    bound: Duration,
    mut clear: impl FnMut() -> bool,
) -> Option<Duration> {
    loop {
        let held = clear();
        let checked = at.elapsed();
        if checked > bound {
            return None;
        }
        if held {
            return Some(checked);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `look` polled as the cleanup polls it, at most 5 s: a look that meets an unreadable process of this uid started
    /// after this test (another session's sudo, another test binary's non-dumpable fixture) is incomplete (`Err`) and
    /// proves nothing, so it is taken again; the last result when none completes.
    fn completed<T>(mut look: impl FnMut() -> R<T>) -> R<T> {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let got = look();
            if got.is_ok() || Instant::now() > until {
                return got;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn procs_stat_of_this_process_is_some_and_a_missing_pid_is_none() {
        assert!(stat_of(std::process::id()).unwrap().is_some());
        // pid_max is far below this; a missing stat is Ok(None), not an error.
        assert_eq!(stat_of(u32::MAX).unwrap(), None);
    }

    /// CIR-001: a group is empty only when the kernel says so. A pid with no stat is not a gone group,
    /// so `left_after` keeps that pgid. An empty world adds no process by working directory.
    #[test]
    fn procs_left_after_an_empty_world_keeps_a_missing_leader_until_the_kernel_says_empty() {
        let dir = tempfile::tempdir().unwrap();
        let left = completed(|| left_after(u32::MAX, &[], dir.path())).unwrap();
        assert_eq!(left, vec![u32::MAX], "{left:?}");
        assert!(completed(|| processes_in(dir.path())).unwrap().is_empty());
    }

    #[test]
    fn procs_clear_by_a_scan_that_ends_past_the_bound_is_none_ra_m5() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        rt.block_on(async {
            let at = Instant::now() - Duration::from_millis(50);
            let late = tokio::time::timeout(
                Duration::from_secs(2),
                clear_by(at, Duration::from_millis(10), || true),
            )
            .await
            .expect("clear_by returned");
            assert_eq!(
                late, None,
                "a check whose own scan ends past the bound is too late"
            );
            let held = tokio::time::timeout(
                Duration::from_secs(2),
                clear_by(Instant::now(), Duration::from_secs(2), || true),
            )
            .await
            .expect("clear_by returned");
            assert!(
                held.is_some(),
                "a check that holds inside the bound is kept"
            );
        });
    }

    /// DC-S2D1-PROCREAD test 3, audit row 14 (the leftover check): a live process of this uid, started after this test,
    /// whose working directory cannot be read (non-dumpable) makes the look fail naming it, never "not in the
    /// directory"; a readable one in the directory is found.
    #[test]
    fn s2d1_fix2_p3_an_unreadable_working_directory_fails_the_leftover_look() {
        let dir = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(dir.path()).unwrap();
        let mut shown = std::process::Command::new("/usr/bin/perl")
            .args(["-e", "<STDIN>"])
            .current_dir(&dir)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let readable = completed(|| processes_in(&dir)).map_err(|e| e.to_string());
        let (mut hidden, _unseen) = super::super::observe::tests::nondumpable(&[], &dir);
        let unreadable = processes_in_scan(&dir).map_err(|e| e.to_string());
        let (shown_pid, hidden_pid) = (shown.id(), hidden.id());
        drop(hidden.stdin.take());
        drop(shown.stdin.take());
        hidden.wait().unwrap();
        shown.wait().unwrap();
        assert!(
            readable
                .as_ref()
                .is_ok_and(|found| found.contains(&shown_pid)),
            "{readable:?}"
        );
        assert!(
            unreadable
                .as_ref()
                .is_err_and(|e| e.contains(&format!("/proc/{hidden_pid}/cwd"))),
            "{unreadable:?}"
        );
    }
}

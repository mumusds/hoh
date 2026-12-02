//! The product host's reaper (DC-FLAKE35, docs/adr/ADR-021.md decision 8d, "subreaper 与回收"). Only the host `main`
//! starts (`HostConfig::subreaper`) makes itself a subreaper, at the start of [`super::Host::start`] before any start;
//! then the orphans of everything it started stay in its subtree, and their zombies are its own. This task reaps them
//! through hoh-core's bounded pass ([`hoh_core::spawn::reap`]), which never takes a registered child: at each SIGCHLD
//! (an adopted orphan's exit, or its adoption as a zombie, notifies the subreaper: F2) and every [`TICK`] at the
//! latest. A look at a process group by its number runs one pass first itself ([`before_observing`]).
//!
//! It is not one of the tasks `begun` counts: [`super::Host::shutdown`] stops it only after `Begun::stop` returned, so
//! the stop's last group waits (a baseline test command's group, whose member the host adopted) still have it. A stop
//! that is incomplete leaves it running until the runtime shuts down (the product's `main` gives what is left two
//! seconds); so does a host dropped without its shutdown.

use std::time::Duration;

/// How often a pass runs without a SIGCHLD.
pub(super) const TICK: Duration = Duration::from_secs(1);

/// The running reaper.
pub(super) struct Reaper {
    stop: tokio::sync::watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

/// Make this process a subreaper and start its reaper, a pass at each SIGCHLD and every `tick`: why not when it cannot
/// (then nothing is reaped and its attempts record `subreaper: false`). The main thread's `children` list must be
/// readable and the SIGCHLD stream built first; hoh-core then sets the flag only while this process has started nothing
/// and has no child, and reads it back (G5, F1).
pub(super) fn start(tick: Duration) -> Result<Reaper, String> {
    let own = std::process::id();
    std::fs::read_to_string(format!("/proc/self/task/{own}/children"))
        .map_err(|e| format!("its main thread's children cannot be read: {e}"))?;
    let mut exits = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::child())
        .map_err(|e| format!("no SIGCHLD stream: {e}"))?;
    hoh_core::spawn::become_subreaper().map_err(|e| format!("not a subreaper: {e}"))?;
    let (stop, mut stopped) = tokio::sync::watch::channel(false);
    let task = tokio::spawn(async move {
        let mut ticks = tokio::time::interval(tick);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut signals = true;
        loop {
            tokio::select! {
                changed = stopped.changed() => {
                    if changed.is_err() || *stopped.borrow() {
                        return;
                    }
                }
                got = exits.recv(), if signals => signals = got.is_some(),
                _ = ticks.tick() => {}
            }
            let _ = tokio::task::spawn_blocking(hoh_core::spawn::reap).await;
        }
    });
    Ok(Reaper { stop, task })
}

impl Reaper {
    /// Stop it (after the host's counted tasks and steps ended).
    pub(super) async fn stop(self) {
        let _ = self.stop.send(true);
        let _ = self.task.await;
    }
}

/// One pass before a look at a process group by its number, in the caller's thread: a member the host adopted and
/// that has died no longer holds the number (a pass ends within two passes' bound; nothing at all unless this process
/// is a verified subreaper, DCF35R-603).
pub(super) fn before_observing() {
    let _ = hoh_core::spawn::reap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::Instant;

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    /// Set in the child process [`in_a_child`] runs: only there do the ignored tests below run.
    const CHILD_TEST: &str = "HOH_REAPER_CHILD_TEST";

    /// Run this binary's ignored test `name` in a child process of its own (a subreaper cannot be undone), at most
    /// 60 s; it must have run and passed.
    fn in_a_child(name: &str) -> R {
        let dir = tempfile::tempdir()?;
        let (out, err) = (dir.path().join("out"), dir.path().join("err"));
        let mut child = Command::new(std::env::current_exe()?)
            .args(["--exact", name, "--ignored", "--test-threads=1"])
            .env(CHILD_TEST, "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::fs::File::create(&out)?)
            .stderr(std::fs::File::create(&err)?)
            .spawn()?;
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
            std::fs::read_to_string(&out).unwrap_or_default(),
            std::fs::read_to_string(&err).unwrap_or_default()
        );
        if !status.is_some_and(|s| s.success()) || !text.contains("test result: ok. 1 passed") {
            return Err(format!("{name} in a child process: {status:?}\n{text}").into());
        }
        Ok(())
    }

    /// Whether `pid` is still the process that started at `start` (its `stat`'s field 22), a zombie included.
    fn still(pid: u32, start: &str) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|s| {
                let (_, rest) = s.rsplit_once(") ")?;
                Some(rest.split(' ').nth(19)? == start)
            })
            .unwrap_or(false)
    }

    #[test]
    fn the_reaper_runs_on_sigchld_before_its_tick() -> R {
        in_a_child("host::reaper::tests::child_the_reaper_runs_on_sigchld_before_its_tick")
    }

    #[test]
    #[ignore = "run in a child process by its outer test"]
    fn child_the_reaper_runs_on_sigchld_before_its_tick() -> R {
        if std::env::var_os(CHILD_TEST).is_none() {
            return Ok(());
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        // The fallback tick is a minute away: only a SIGCHLD can bring a pass within the bound.
        let reaper = runtime.block_on(async { start(Duration::from_secs(60)) })?;
        for round in 0..10 {
            // An orphan the subreaper adopts: sh, started on a thread that then exits, starts a sleep in the
            // background, says its pid and exits (sh itself waited for by its starter).
            let said = std::thread::spawn(|| {
                Command::new("sh")
                    .args(["-c", "sleep 30 </dev/null >/dev/null 2>&1 & echo $!"])
                    .output()
            })
            .join()
            .map_err(|_| "the starter thread panicked")??;
            let orphan: u32 = String::from_utf8(said.stdout)?.trim().parse()?;
            let start = std::fs::read_to_string(format!("/proc/{orphan}/stat"))?
                .rsplit_once(") ")
                .and_then(|(_, rest)| rest.split(' ').nth(19).map(str::to_owned))
                .ok_or("no start time")?;
            let parent = std::fs::read_to_string(format!("/proc/{orphan}/stat"))?
                .rsplit_once(") ")
                .and_then(|(_, rest)| rest.split(' ').nth(1).map(str::to_owned))
                .ok_or("no parent")?;
            assert_eq!(
                parent,
                std::process::id().to_string(),
                "premise (round {round}): the orphan was adopted by this process"
            );
            let raw = i32::try_from(orphan)
                .ok()
                .and_then(rustix::process::Pid::from_raw)
                .ok_or("no pid")?;
            let pidfd = rustix::process::pidfd_open(raw, rustix::process::PidfdFlags::empty())?;
            rustix::process::pidfd_send_signal(&pidfd, rustix::process::Signal::KILL)?;
            let killed = Instant::now();
            while still(orphan, &start) {
                assert!(
                    killed.elapsed() < Duration::from_millis(100),
                    "round {round}: the orphan's zombie stayed past 100 ms"
                );
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        runtime.block_on(reaper.stop());
        Ok(())
    }
}

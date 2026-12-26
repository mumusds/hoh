//! Byte-bounded host diagnostics. Attempt logs are evidence and never enter this writer.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The host redirects stderr into StderrLog after readiness. No severity
/// filter: mark this line explicitly. The id is bounded by the protocol,
/// and the reader admits only its fixed set of 15 refusal keys. JSON
/// escapes control characters even in a derived attempt id.
/// Drive errors and missing exit reports skip this callback (hoh-agents/src/codex.rs:977-984).
pub(super) fn reread(attempt: &str, report: &hoh_agents::process::StreamReport) {
    if report.reread_granted == 0 && report.reread_refused == 0 {
        return;
    }
    let counters = serde_json::json!({
        "attempt_id": attempt.chars().take(hoh_core::ids::MAX_ID).collect::<String>(),
        "granted": report.reread_granted,
        "refused": report.reread_refused,
        "by_reason": report.reread_refused_by_reason,
        "timeouts": report.reread_timeouts,
        "starts_refused": report.reread_starts_refused,
        "jobs": report.reread_jobs,
        "peak": report.reread_peak,
    });
    eprintln!("DEBUG tool_reread {counters}");
}

/// One fixed-size identity per turn. StderrLog owns rotation; attempt logs never
/// receive diagnostics. A missing line invalidates the independent observation.
#[derive(Debug)]
pub(super) struct Windows {
    attempt: String,
    start: Option<String>,
    boot: Option<String>,
    time_ns: Option<PathBuf>,
}

impl Windows {
    pub(super) fn enabled(setting: Option<&std::ffi::OsStr>) -> bool {
        setting == Some("1".as_ref())
    }

    pub(super) fn for_attempt(enabled: bool, attempt: &str) -> Option<Self> {
        enabled.then(|| Self::new(attempt))
    }

    fn new(attempt: &str) -> Self {
        Self {
            attempt: attempt.chars().take(hoh_core::ids::MAX_ID).collect(),
            start: hoh_agents::identity::start_id(std::process::id())
                .ok()
                .flatten(),
            boot: hoh_agents::identity::boot_id().ok(),
            time_ns: std::fs::read_link("/proc/self/ns/time").ok(),
        }
    }

    fn line(&self, window: hoh_agents::public_stream::MergeWindow) -> String {
        let data = serde_json::json!({
            "attempt": self.attempt, "pid": std::process::id(), "start": self.start,
            "boot": self.boot, "time_ns": self.time_ns, "window": window,
        });
        format!("ui.normalizer.flush {data}\n")
    }
}

impl hoh_agents::public_stream::WindowSink for Windows {
    fn record(&self, window: hoh_agents::public_stream::MergeWindow) {
        // As for ui.backfill: one write below PIPE_BUF, never a reason to fail the turn.
        let _ = io::stderr().lock().write_all(self.line(window).as_bytes());
    }
}

#[derive(Debug)]
pub struct RotatingLog {
    file: File,
    path: PathBuf,
    bytes: u64,
    limit: u64,
    segments: u32,
}

impl RotatingLog {
    pub fn open(path: &Path, segment_bytes: u64, segments: u32) -> io::Result<Self> {
        if path.file_name().is_none_or(|n| n != "host.log")
            || segment_bytes == 0
            || !(2..=64).contains(&segments)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "host.log requires a positive segment size and 2..64 segments",
            ));
        }
        let file = open(path)?;
        let bytes = file.metadata()?.len();
        let mut log = Self {
            file,
            path: path.to_owned(),
            bytes,
            limit: segment_bytes,
            segments,
        };
        let mut old = Vec::new();
        for n in (0..64).rev() {
            let name = if n == 0 {
                path.to_owned()
            } else {
                log.segment(n)
            };
            let input = OpenOptions::new()
                .read(true)
                .custom_flags(
                    (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32,
                )
                .open(&name);
            match input {
                Ok(file) if file.metadata()?.is_file() => old.push((name, file)),
                Ok(_) => {
                    return Err(io::Error::other(
                        "host diagnostic segment is not a regular file",
                    ));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        if old
            .iter()
            .any(|(_, file)| file.metadata().is_ok_and(|m| m.len() > segment_bytes))
        {
            // Repartition old diagnostics after a size change; open descriptors preserve their byte stream. Only
            // the part that can survive is read (M4T03S4-211): the first start after an upgrade may face a
            // host.log of any size, and `ready()` runs this on the main thread before stderr is redirected.
            let total = old.iter().try_fold(0u64, |sum, (_, file)| {
                Ok::<u64, io::Error>(sum + file.metadata()?.len())
            })?;
            let mut skip = tail_start(total, segment_bytes, segments);
            for (name, _) in &old {
                remove_if_present(name)?;
            }
            log.file = open(path)?;
            log.bytes = 0;
            for (_, mut input) in old {
                let len = input.metadata()?.len();
                if skip >= len {
                    skip -= len;
                    continue;
                }
                if skip > 0 {
                    input.seek(SeekFrom::Start(skip))?;
                    skip = 0;
                }
                io::copy(&mut input, &mut log)?;
            }
        } else {
            for n in segments..64 {
                remove_if_present(&log.segment(n))?;
            }
        }
        Ok(log)
    }

    fn segment(&self, n: u32) -> PathBuf {
        self.path.with_file_name(format!("host.log.{n}"))
    }

    fn rotate(&mut self) -> io::Result<()> {
        self.file.flush()?;
        remove_if_present(&self.segment(self.segments - 1))?;
        for n in (1..self.segments - 1).rev() {
            match std::fs::rename(self.segment(n), self.segment(n + 1)) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        std::fs::rename(&self.path, self.segment(1))?;
        self.file = open(&self.path)?;
        self.bytes = 0;
        Ok(())
    }
}

/// Where a repartition starts reading a stream of `total` bytes: the writer fills each segment to exactly
/// `limit` bytes, so the stream is cut at multiples of `limit` from its start and only the last `segments`
/// pieces remain. Everything before that boundary is dropped by the repartition whether read or not.
fn tail_start(total: u64, limit: u64, segments: u32) -> u64 {
    total
        .div_ceil(limit)
        .saturating_sub(u64::from(segments))
        .saturating_mul(limit)
}

fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

impl Write for RotatingLog {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        if self.bytes == self.limit {
            self.rotate()?;
        }
        let n = bytes.len().min((self.limit - self.bytes) as usize);
        let written = self.file.write(&bytes[..n])?;
        self.bytes += written as u64;
        Ok(written)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Owns the fd-2 redirect and its drain thread. Shutdown restores stderr before draining the pipe.
#[derive(Debug)]
pub struct StderrLog {
    original: rustix::fd::OwnedFd,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<io::Result<()>>>,
}

impl StderrLog {
    pub fn start(path: &Path, segment_bytes: u64, segments: u32) -> io::Result<Self> {
        let mut log = RotatingLog::open(path, segment_bytes, segments)?;
        let original = rustix::io::dup(std::io::stderr())?;
        rustix::io::fcntl_setfd(&original, rustix::io::FdFlags::CLOEXEC)?;
        let fallback = rustix::io::dup(&original)?;
        rustix::io::fcntl_setfd(&fallback, rustix::io::FdFlags::CLOEXEC)?;
        let (input, output) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC)?;
        rustix::fs::fcntl_setfl(&input, rustix::fs::OFlags::NONBLOCK)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = std::thread::Builder::new()
            .name("hoh-host-log".into())
            .spawn(move || {
                drain(
                    File::from(input),
                    &mut File::from(fallback),
                    &mut log,
                    &stopping,
                )
            })?;
        if let Err(e) = rustix::stdio::dup2_stderr(&output) {
            drop(output);
            stop.store(true, Ordering::Release);
            let _ = thread.join();
            return Err(e.into());
        }
        Ok(Self {
            original,
            stop,
            thread: Some(thread),
        })
    }

    pub fn finish(mut self) -> io::Result<()> {
        self.close()
    }

    fn close(&mut self) -> io::Result<()> {
        let Some(thread) = self.thread.take() else {
            return Ok(());
        };
        let restored = rustix::stdio::dup2_stderr(&self.original);
        self.stop.store(true, Ordering::Release);
        let drained = thread
            .join()
            .map_err(|_| io::Error::other("host log thread panicked"))?;
        restored?;
        drained
    }
}

/// Reads the redirected stderr until every writer closed it, or until `stopping` ends a shutdown drain two
/// seconds after the last bytes. A failing log keeps draining into `fallback` after restoring stderr there.
fn drain<R: Read + std::os::fd::AsFd>(
    mut input: R,
    fallback: &mut File,
    log: &mut RotatingLog,
    stopping: &AtomicBool,
) -> io::Result<()> {
    // This thread is the pipe's only reader. Whichever way it stops reading (error return, or a panic), a stderr
    // still pointing at the pipe would lose every later write or block its writer: point it back first
    // (M4T03S4-206). The guard borrows the fallback the caller already holds. Duplicating it can fail when the
    // descriptor table is full, and a missing guard would leave fd 2 on the pipe (LOW9-R-200). A drain that
    // ended because every writer closed the pipe leaves stderr where it is (LOW9-R-201).
    let mut restore = RestoreStderr {
        fallback,
        armed: true,
    };
    let outcome = drain_pipe(&mut input, restore.fallback, log, stopping);
    if outcome.is_ok() {
        restore.armed = false;
    }
    outcome.and_then(|()| log.flush())
}

struct RestoreStderr<'a> {
    fallback: &'a mut File,
    armed: bool,
}
impl Drop for RestoreStderr<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = rustix::stdio::dup2_stderr(&*self.fallback);
        }
    }
}

fn drain_pipe<R: Read + std::os::fd::AsFd>(
    mut input: R,
    fallback: &mut File,
    log: &mut RotatingLog,
    stopping: &AtomicBool,
) -> io::Result<()> {
    let mut failure = None;
    let mut buf = [0; 65536];
    let mut deadline = None;
    loop {
        if stopping.load(Ordering::Acquire) && deadline.is_none() {
            deadline = Some(std::time::Instant::now() + std::time::Duration::from_secs(2));
        }
        if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "host diagnostic pipe still receiving during shutdown",
            ));
        }
        match input.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if failure.is_none() {
                    if let Err(error) = log.write_all(&buf[..n]) {
                        // Restore a live sink before the pipe reader can disappear. Descendants that
                        // already inherited the pipe are still drained; never log recursively to fd 2.
                        let _ = rustix::stdio::dup2_stderr(&fallback);
                        let _ = writeln!(
                            fallback,
                            "hoh host: diagnostic log failed: {error}; stderr restored"
                        );
                        let _ = fallback.write_all(&buf[..n]);
                        failure = Some(error);
                    }
                } else {
                    let _ = fallback.write_all(&buf[..n]);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if deadline.is_some() {
                    break;
                }
                let mut fds = [rustix::event::PollFd::new(
                    &input,
                    rustix::event::PollFlags::IN,
                )];
                let timeout = rustix::event::Timespec {
                    tv_sec: 0,
                    tv_nsec: 100_000_000,
                };
                match rustix::event::poll(&mut fds, Some(&timeout)) {
                    Ok(_) | Err(rustix::io::Errno::INTR) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            Err(e) => return Err(e),
        }
    }
    if let Some(error) = failure {
        Err(error)
    } else {
        Ok(())
    }
}

impl Drop for StderrLog {
    fn drop(&mut self) {
        if let Err(e) = self.close() {
            eprintln!("hoh host: diagnostic log: {e}");
        }
    }
}

#[test]
fn test_015_05_no_sink_without_switch() {
    assert!(Windows::for_attempt(Windows::enabled(None), "attempt").is_none());
}

#[test]
fn test_015_05_only_exact_opt_in_enables_sink() {
    for value in ["", "0", "true", "01", "1 ", " 1", "2"] {
        assert!(Windows::for_attempt(Windows::enabled(Some(value.as_ref())), "attempt").is_none());
    }
    assert!(Windows::for_attempt(Windows::enabled(Some("1".as_ref())), "attempt").is_some());
}

/// T10S3P2-R-201: the product's host reads the switch. Each case in a process of its own, as the variable is one's.
#[test]
fn test_015_05_the_products_host_observes_windows_only_when_told() {
    const CASE: &str = "HOH_LIB_TEST_WINDOW_SWITCH";
    const SWITCH: &str = "HOH_LOG_MERGE_WINDOWS";
    if let Some(told) = std::env::var_os(CASE) {
        let dir = tempfile::tempdir().unwrap();
        let registry = super::agents::Registry::with_pi_dir("".into(), None);
        let host = super::HostConfig::product_with(
            dir.path(),
            hoh_core::config::Config::default(),
            dir.path().join("gate"),
            Arc::new(registry),
            None,
        );
        assert_eq!(host.log_merge_windows, told == "yes");
        return;
    }
    for (value, told) in [(None, "no"), (Some("0"), "no"), (Some("1"), "yes")] {
        let mut case = std::process::Command::new(std::env::current_exe().unwrap());
        case.args([
            "host::log::test_015_05_the_products_host_observes_windows_only_when_told",
            "--exact",
        ])
        .env(CASE, told)
        .env_remove(SWITCH);
        if let Some(value) = value {
            case.env(SWITCH, value);
        }
        let out = case.output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && said.contains("1 passed"),
            "{value:?}: {said}"
        );
    }
}

#[test]
fn test_015_05_one_bounded_host_line() {
    let sink = Windows::new(&"\n".repeat(hoh_core::ids::MAX_ID));
    let window = hoh_agents::public_stream::MergeWindow {
        stream: "codex-app-server",
        item_sha256: "a".repeat(64),
        ordinal: u64::MAX,
        first: 0,
        last: 16384,
        opened_ns: 100,
        closed_ns: 101,
        bytes: 16384,
        last_delta_bytes: 1,
        reason: "size",
        discarded: false,
    };
    let line = sink.line(window);
    assert!(line.len() < 4096 && line.ends_with('\n'));
    assert_eq!(line.lines().count(), 1);
    let row: serde_json::Value =
        serde_json::from_str(line.strip_prefix("ui.normalizer.flush ").unwrap()).unwrap();
    assert!(row["window"].get("sha256").is_none());
    assert_eq!(row["window"]["closed_ns"], 101);
    assert_eq!(row["pid"], std::process::id());
    assert!(row["start"].is_string() && row["boot"].is_string() && row["time_ns"].is_string());
}

#[cfg(test)]
mod tests {
    use super::*;
    type R<T> = Result<T, Box<dyn std::error::Error>>;

    /// Yields one chunk like a pipe that still carries output, then fails or panics like an unusable reader.
    struct Broken {
        calls: usize,
        panic: bool,
        fd: File,
    }
    impl Read for Broken {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.calls += 1;
            if self.calls == 1 {
                buf[..6].copy_from_slice(b"first\n");
                return Ok(6);
            }
            if self.panic {
                panic!("injected drain panic");
            }
            Err(io::Error::other("injected drain read failure"))
        }
    }
    impl std::os::fd::AsFd for Broken {
        fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
            self.fd.as_fd()
        }
    }

    fn stderr_is(path: &Path) -> bool {
        std::fs::read_link("/proc/self/fd/2").is_ok_and(|target| target == path)
    }

    #[test]
    fn host_log_drain_exit_child() -> R<()> {
        let Some(root) = std::env::var_os("HOH_S4_LOG_DRAIN_CHILD") else {
            return Ok(());
        };
        let root = PathBuf::from(root);
        let saved = rustix::io::dup(std::io::stderr())?;
        for panic in [false, true] {
            let dir = tempfile::tempdir_in(&root)?;
            let sink = dir.path().join("fallback");
            let mut fallback = File::options()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&sink)?;
            let (input, output) = rustix::pipe::pipe()?;
            rustix::stdio::dup2_stderr(&output)?;
            let mut log = RotatingLog::open(&dir.path().join("host.log"), 1 << 20, 2)?;
            let stopped = AtomicBool::new(false);
            // The injected panic's own message would go to the pipe under test; keep it out of the evidence.
            std::panic::set_hook(Box::new(|_| {}));
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                drain(
                    Broken {
                        calls: 0,
                        panic,
                        fd: File::from(input),
                    },
                    &mut fallback,
                    &mut log,
                    &stopped,
                )
            }));
            let _ = std::panic::take_hook();
            let redirected = stderr_is(&sink);
            // Written while the pipe still has its writer: lost silently unless stderr was pointed back.
            let written = std::io::stderr().write_all(b"after the drain ended\n");
            // From here this child's own diagnostics go back to the harness's stderr, whatever happened.
            rustix::stdio::dup2_stderr(&saved)?;
            drop(output);
            assert!(
                redirected,
                "stderr still pointed at the pipe after the drain ended (panic={panic})"
            );
            written?;
            assert_eq!(std::fs::read_to_string(&sink)?, "after the drain ended\n");
            assert_eq!(
                std::fs::read_to_string(dir.path().join("host.log"))?,
                "first\n"
            );
            match (outcome, panic) {
                (Ok(Err(e)), false) => {
                    assert!(e.to_string().contains("injected drain read failure"), "{e}")
                }
                (Err(_), true) => {}
                _ => return Err("drain outcome does not match the injected exit".into()),
            }
        }
        Ok(())
    }

    // M4T03S4-206: the drain thread's reader leaving (read failure, or a panic) must not leave the process's
    // stderr pointing at a pipe nobody reads; every exit path points it back at the fallback first.
    #[test]
    fn test_064_03_log_drain_exit_restores_stderr() -> R<()> {
        let dir = tempfile::tempdir()?;
        let output = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "host::log::tests::host_log_drain_exit_child",
                "--nocapture",
            ])
            .env("HOH_S4_LOG_DRAIN_CHILD", dir.path())
            .output()?;
        assert!(
            output.status.success(),
            "child: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }

    /// One read, then end. `eof` is a clean close; otherwise the drain stops on an error.
    struct Stopping {
        eof: bool,
        fd: File,
    }
    impl Read for Stopping {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            if self.eof {
                Ok(0)
            } else {
                Err(io::Error::other("injected drain read failure"))
            }
        }
    }
    impl std::os::fd::AsFd for Stopping {
        fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
            self.fd.as_fd()
        }
    }

    fn highest_fd() -> u64 {
        std::fs::read_dir("/proc/self/fd")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
            .max()
            .unwrap_or(2)
    }

    // LOW9-R-200: today's guard dups the fallback and drops itself when that dup fails, so a read
    // error leaves fd 2 on the pipe. The child fills the descriptor table until a dup fails.
    #[test]
    fn host_log_drain_emfile_child() -> R<()> {
        let Some(root) = std::env::var_os("HOH_S4_LOG_DRAIN_EMFILE") else {
            return Ok(());
        };
        let root = PathBuf::from(root);
        let saved = rustix::io::dup(std::io::stderr())?;
        let dir = tempfile::tempdir_in(&root)?;
        let sink = dir.path().join("fallback");
        let mut fallback = File::options()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&sink)?;
        let (input, output) = rustix::pipe::pipe()?;
        rustix::stdio::dup2_stderr(&output)?;
        let pipe_path = std::fs::read_link("/proc/self/fd/2")?;
        let mut log = RotatingLog::open(&dir.path().join("host.log"), 1 << 20, 2)?;
        let limit = rustix::process::getrlimit(rustix::process::Resource::Nofile);
        let highest = highest_fd();
        let room = highest.saturating_add(1);
        let tightened = match limit.maximum {
            Some(max) => room.min(max),
            None => room,
        };
        if tightened <= highest {
            rustix::stdio::dup2_stderr(&saved)?;
            return Err("soft nofile limit cannot sit just above the open descriptors".into());
        }
        rustix::process::setrlimit(
            rustix::process::Resource::Nofile,
            rustix::process::Rlimit {
                current: Some(tightened),
                maximum: limit.maximum,
            },
        )?;
        let mut held = Vec::new();
        let mut exhausted = false;
        loop {
            match rustix::io::dup(std::io::stdin()) {
                Ok(fd) => {
                    held.push(fd);
                    if held.len() > 256 {
                        break;
                    }
                }
                Err(_) => {
                    exhausted = true;
                    break;
                }
            }
        }
        let clone_failed = fallback.try_clone().is_err();
        let stopped = AtomicBool::new(false);
        let outcome = drain(
            Stopping {
                eof: false,
                fd: File::from(input),
            },
            &mut fallback,
            &mut log,
            &stopped,
        );
        rustix::process::setrlimit(rustix::process::Resource::Nofile, limit)?;
        let still_pipe = std::fs::read_link("/proc/self/fd/2").ok().as_ref() == Some(&pipe_path);
        rustix::stdio::dup2_stderr(&saved)?;
        drop(held);
        drop(output);
        assert!(exhausted, "descriptor table was not exhausted");
        assert!(
            clone_failed,
            "fallback dup succeeded; a guard that dups the fallback would still be installed"
        );
        let outcome = outcome.map(|_| ()).map_err(|e| e.to_string());
        assert!(
            outcome.is_err(),
            "drain did not stop on an error: {outcome:?}"
        );
        assert!(
            !still_pipe,
            "stderr still pointed at the pipe after a drain that stopped on an error while a dup would fail"
        );
        Ok(())
    }

    #[test]
    fn test_064_03_log_drain_restores_stderr_when_dup_fails() -> R<()> {
        let dir = tempfile::tempdir()?;
        let output = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "host::log::tests::host_log_drain_emfile_child",
                "--nocapture",
            ])
            .env("HOH_S4_LOG_DRAIN_EMFILE", dir.path())
            .output()?;
        assert!(
            output.status.success(),
            "child: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }

    // LOW9-R-201: a drain that ends because the read returns EOF must leave fd 2 where the caller
    // pointed it. A guard that stays armed would point it back at the fallback.
    #[test]
    fn host_log_drain_eof_child() -> R<()> {
        let Some(root) = std::env::var_os("HOH_S4_LOG_DRAIN_EOF") else {
            return Ok(());
        };
        let root = PathBuf::from(root);
        let saved = rustix::io::dup(std::io::stderr())?;
        let dir = tempfile::tempdir_in(&root)?;
        let sink = dir.path().join("fallback");
        let mut fallback = File::options()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&sink)?;
        let (input, output) = rustix::pipe::pipe()?;
        rustix::stdio::dup2_stderr(&output)?;
        let pipe_path = std::fs::read_link("/proc/self/fd/2")?;
        let mut log = RotatingLog::open(&dir.path().join("host.log"), 1 << 20, 2)?;
        let stopped = AtomicBool::new(false);
        let outcome = drain(
            Stopping {
                eof: true,
                fd: File::from(input),
            },
            &mut fallback,
            &mut log,
            &stopped,
        );
        let still_pipe = std::fs::read_link("/proc/self/fd/2").ok().as_ref() == Some(&pipe_path);
        rustix::stdio::dup2_stderr(&saved)?;
        drop(output);
        outcome?;
        assert!(
            still_pipe,
            "a drain that ended on EOF moved fd 2 off the pipe"
        );
        Ok(())
    }

    #[test]
    fn test_064_03_log_drain_eof_leaves_stderr() -> R<()> {
        let dir = tempfile::tempdir()?;
        let output = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "host::log::tests::host_log_drain_eof_child",
                "--nocapture",
            ])
            .env("HOH_S4_LOG_DRAIN_EOF", dir.path())
            .output()?;
        assert!(
            output.status.success(),
            "child: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(())
    }
}

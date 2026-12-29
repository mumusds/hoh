//! Debug builds only: the hold points the tests of a client's ownership of its processes use (docs/adr/ADR-031.md,
//! 设计修正 2), so each step of a race is waited for on a file, never on a sleep. With `HOH_DEBUG_HOLD_DIR=<dir>` in
//! the environment, the point `name` is held when `<dir>/<name>` exists: it writes `<dir>/<name>.reached` (this
//! process's pid) and waits while `<dir>/<name>` exists, at most 30 s; [`mark`] writes `<dir>/<name>` with a text.
//! Release builds have neither (like `HOH_DEBUG_TUI_PANIC`, ADR-014 decision 8): both are then empty functions.

/// The environment variable naming the directory of the hold points.
#[cfg(debug_assertions)]
const DIR_ENV: &str = "HOH_DEBUG_HOLD_DIR";

/// How long a held point waits at most.
#[cfg(debug_assertions)]
const LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Hold at the point `name` while its file exists (see the module).
pub fn at(name: &str) {
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os(DIR_ENV) {
        let dir = std::path::Path::new(&dir);
        let gate = dir.join(name);
        if gate.exists() {
            write(
                &dir.join(format!("{name}.reached")),
                &std::process::id().to_string(),
            );
            let end = std::time::Instant::now() + LIMIT;
            while gate.exists() && std::time::Instant::now() < end {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }
    #[cfg(not(debug_assertions))]
    let _ = name;
}

/// Say that the point `name` was passed, with `text` (see the module).
pub fn mark(name: &str, text: &str) {
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::var_os(DIR_ENV) {
        write(&std::path::Path::new(&dir).join(name), text);
    }
    #[cfg(not(debug_assertions))]
    let _ = (name, text);
}

/// `text` written to `file` whole: to a temporary name first, then renamed.
#[cfg(debug_assertions)]
fn write(file: &std::path::Path, text: &str) {
    publish(file, text.as_bytes());
}

/// Replace `file` with `bytes`. The bytes go to a temporary name in the same directory, then that
/// name is renamed over `file`, so a reader sees the previous contents or these, never a prefix
/// left by truncating `file` first (FLAKE-8).
#[cfg(debug_assertions)]
pub(crate) fn publish(file: &std::path::Path, bytes: &[u8]) {
    let mut temporary = file.as_os_str().to_owned();
    temporary.push(".tmp");
    if std::fs::write(&temporary, bytes).is_ok() {
        let _ = std::fs::rename(&temporary, file);
    }
}

/// Append `line` as one record. The draw thread and the worker both append to the command log;
/// `writeln` splits the JSON and the newline across two writes, and a reader then sees a merged
/// line. The whole file is published under one lock instead.
#[cfg(debug_assertions)]
pub(crate) fn append_line(file: &std::path::Path, line: &str) {
    static GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _gate = match GATE.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    let mut body = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(_) => return,
    };
    body.extend_from_slice(line.as_bytes());
    if !body.ends_with(b"\n") {
        body.push(b'\n');
    }
    publish(file, &body);
}

/// Debug builds only: `HOH_DEBUG_TUI_TIMES=<path>` gets one JSON line for each thing AC-010-03 gives a time to, in
/// microseconds of the machine's monotonic clock (another process can set its own times beside them): the window of a
/// submission (`window`, its two ends), each POST of a command (`post`, the command id its bytes carry, with `out`, when
/// they began and had gone out) and each frame that was drawn (`drawn`, when it began). For AC-010-02 each page of inputs
/// that was taken in has its line too ([`inputs`]); what a frame shows of a page was taken in on a line before its own.
/// Lines are appended in one write each. Release builds have neither the record nor what is read for it.
#[cfg(debug_assertions)]
pub(crate) fn timed(line: impl FnOnce(&dyn Fn(std::time::Instant) -> u64) -> serde_json::Value) {
    if let Some(path) = std::env::var_os("HOH_DEBUG_TUI_TIMES") {
        use std::io::Write as _;
        // One pair for the whole process. The clock is read before the instant, so no time is ever given too late.
        static PAIR: std::sync::OnceLock<(std::time::Duration, std::time::Instant)> =
            std::sync::OnceLock::new();
        let (clock, instant) = *PAIR.get_or_init(|| {
            let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
            let clock = std::time::Duration::new(now.tv_sec as u64, now.tv_nsec as u32);
            (clock, std::time::Instant::now())
        });
        let us = |at: std::time::Instant| match at.checked_duration_since(instant) {
            Some(since) => (clock + since).as_micros() as u64,
            None => (clock - instant.duration_since(at)).as_micros() as u64,
        };
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = file.write_all(format!("{}\n", line(&us)).as_bytes());
        }
    }
}

/// A page of inputs was taken in ([`timed`]'s record): the watermark it was asked for (`asked`) and is of (`answered`),
/// and the id and state of each input on it.
#[cfg(debug_assertions)]
pub(crate) fn inputs(asked: i64, page: &hoh_core::persistence::InputsPage) {
    timed(|_| {
        let items: Vec<_> = page
            .items
            .iter()
            .map(|item| serde_json::json!([item.input_id, item.state]))
            .collect();
        serde_json::json!({"inputs": items, "asked": asked, "answered": page.watermark})
    });
}

#[cfg(all(test, debug_assertions))]
mod append_tests {
    use super::append_line;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    /// Two threads append JSON lines while a reader parses every read. `writeln` from two threads
    /// tore 102 of 110 reads in a 400 ms probe; a published line must not.
    #[test]
    fn s4_debug_command_log_reader_never_sees_a_torn_line() {
        let dir = tempfile::tempdir().expect("log dir");
        let path = dir.path().join("command-log");
        let bound = serde_json::json!({"bound": "0123456789abcdef"}).to_string();
        let sent = serde_json::json!({
            "kind": "SendInput",
            "command_id": "0123456789abcdef",
            "expected_revision": 1,
            "status": 503,
            "code": "STORAGE_LOW_SPACE",
        })
        .to_string();
        let stop = Arc::new(AtomicBool::new(false));
        let reads = Arc::new(AtomicUsize::new(0));
        let torn = Arc::new(AtomicUsize::new(0));
        let reader = {
            let path = path.clone();
            let stop = Arc::clone(&stop);
            let reads = Arc::clone(&reads);
            let torn = Arc::clone(&torn);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    let text = std::fs::read_to_string(&path).unwrap_or_default();
                    reads.fetch_add(1, Ordering::Relaxed);
                    if !lines_ok(&text) {
                        torn.fetch_add(1, Ordering::Relaxed);
                    }
                }
            })
        };
        let spawn = |line: String| {
            let path = path.clone();
            std::thread::spawn(move || {
                let started = Instant::now();
                let mut n = 0u32;
                while n < 300 && (n < 100 || started.elapsed() < Duration::from_millis(150)) {
                    append_line(&path, &line);
                    n += 1;
                }
                n
            })
        };
        let bound_writer = spawn(bound);
        let sent_writer = spawn(sent);
        let wrote_bound = bound_writer.join().expect("bound writer");
        let wrote_sent = sent_writer.join().expect("command writer");
        stop.store(true, Ordering::Release);
        reader.join().expect("reader");
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            wrote_bound >= 100 && wrote_sent >= 100,
            "writers stopped early: bound {wrote_bound}, command {wrote_sent}"
        );
        assert!(lines_ok(&text), "the final command log does not parse");
        let bound_n = text
            .lines()
            .filter(|line| line.contains("\"bound\""))
            .count();
        let sent_n = text
            .lines()
            .filter(|line| line.contains("SendInput"))
            .count();
        assert_eq!(
            bound_n, wrote_bound as usize,
            "a bound line was lost while another writer appended"
        );
        assert_eq!(
            sent_n, wrote_sent as usize,
            "a command line was lost while another writer appended"
        );
        let torn = torn.load(Ordering::Relaxed);
        let reads = reads.load(Ordering::Relaxed);
        assert!(reads > 0, "the reader never observed the command log");
        assert_eq!(
            torn, 0,
            "{torn} of {reads} reads saw a torn command-log line"
        );
    }

    fn lines_ok(text: &str) -> bool {
        text.split('\n')
            .all(|line| line.is_empty() || serde_json::from_str::<serde_json::Value>(line).is_ok())
    }
}

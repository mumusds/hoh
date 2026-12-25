//! The host's malloc arenas (docs/adr/ADR-016.md, 2026-12-25; REQ-064, AC-064-02). glibc gives each new thread an arena
//! of its own, up to 8 for each processor, and an arena keeps most of what its largest answers took for as long as the
//! process lives. A host has many threads and large answers, so it runs with few arenas for all of them.

use hoh_core::spawn::{ARENA_LIMIT_ENV, OWN_ARENA_LIMIT_ENV, own_arena_limit};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::process::CommandExt as _;
use std::process::Command;

/// How many arenas the host has. Fewer keep less memory, more keep fewer threads waiting: ADR-016 has the measurement.
const ARENAS: &str = "4";

/// Limit this host to [`ARENAS`]. glibc reads its limit only as a program starts, so the process executes its own
/// program again in its own place, with the limit in its environment: the same pid, start time and arguments. It does so
/// once, and not where the user set a limit. Only for the very start of `main`, before anything there opens a descriptor
/// or starts a thread. Returns what kept it from running again, if anything did: the host goes on without a limit.
pub fn limit() -> Option<String> {
    let mut args = std::env::args_os();
    let called = args.next().unwrap_or_default();
    if own_arena_limit() {
        // The kernel named the process after the path it was executed by, `exe`; people look for it by its own name.
        let name = std::path::Path::new(&called).file_name();
        let _ = std::fs::write("/proc/self/comm", name.unwrap_or_default().as_bytes());
        return None;
    }
    let tuned = std::env::var_os("GLIBC_TUNABLES").unwrap_or_default();
    let mut tuned = tuned.as_bytes().split(|b| *b == b':');
    if std::env::var_os(ARENA_LIMIT_ENV).is_some()
        || tuned.any(|t| t.starts_with(b"glibc.malloc.arena_max="))
    {
        return None;
    }
    // Not by its path, which may be another version by now.
    let error = Command::new("/proc/self/exe")
        .arg0(called)
        .args(args)
        .env(ARENA_LIMIT_ENV, ARENAS)
        .env(OWN_ARENA_LIMIT_ENV, std::process::id().to_string())
        .exec();
    // `exec` gave SIGPIPE its default action back before it failed: a write to a client that is gone would end the host.
    let _ = signal_hook::flag::register(
        signal_hook::consts::SIGPIPE,
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    );
    Some(format!(
        "its malloc arenas are not limited, it cannot run itself again: {error}"
    ))
}

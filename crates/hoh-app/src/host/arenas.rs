//! The host's malloc arenas (docs/adr/ADR-016.md, 2026-12-25; REQ-064, AC-064-02). glibc gives each new thread an arena
//! of its own, up to 8 for each processor, and an arena keeps most of what its largest answers took for as long as the
//! process lives. A host has many threads and large answers, so it runs with few arenas for all of them.

use hoh_core::spawn::{ARENA_LIMIT_ENV, OWN_ARENA_LIMIT_ENV};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::unix::process::CommandExt as _;
use std::process::Command;

/// How many arenas the host has. Fewer keep less memory, more keep fewer threads waiting: ADR-016 has the measurement.
const ARENAS: &str = "4";
/// What the kernel calls this process.
const NAME: &str = "/proc/self/comm";

/// Limit this host to [`ARENAS`]. glibc reads its limit only as a program starts, so the process executes its own
/// program again in its own place, with the limit in its environment: the same pid, start time, arguments and name. It
/// does so once; not where the user set a limit, nor when not `all_closed` (what it inherited is still open, and only
/// this image knows why). Only for the very start of `main`, before anything there opens a descriptor or starts a thread.
/// Returns what the host's log has to say of it, if anything, where the host goes on; an error where it must not, for
/// nobody can say whether a limit in its environment is the user's.
pub fn limit(all_closed: bool) -> Result<Option<String>, String> {
    let own = own_mark().map_err(|e| format!("its start time cannot be read: {e}"));
    Ok(match own {
        Ok((_, Some(name))) => {
            if std::env::var_os(ARENA_LIMIT_ENV).is_some_and(|set| set == ARENAS) {
                hoh_core::spawn::arena_limit_is_own();
            }
            let named = std::fs::write(NAME, &name).and_then(|()| std::fs::read(NAME));
            match named {
                Ok(now) if now.strip_suffix(b"\n") == Some(&name[..]) => None,
                Ok(_) => Some("its name could not be written back".to_owned()),
                Err(e) => Some(format!("its name could not be written back: {e}")),
            }
        }
        Ok((mark, None)) if all_closed && !limited_by_the_user() => Some(run_again(mark)),
        Ok(_) => None,
        Err(e) if std::env::var_os(OWN_ARENA_LIMIT_ENV).is_some() => {
            return Err(format!(
                "whose its limit on malloc arenas is cannot be said: {e}"
            ));
        }
        Err(e) => Some(unlimited(&e)),
    })
}

fn unlimited(why: &str) -> String {
    format!("its malloc arenas are not limited: {why}")
}

/// The mark of this process beside its own limit, which is its pid, its start time, the limit and, at the end, its name;
/// here up to the name. And the name, if the process has that mark: then it ran itself again.
fn own_mark() -> std::io::Result<(Vec<u8>, Option<Vec<u8>>)> {
    let pid = std::process::id();
    let start = || {
        let start = hoh_agents::identity::start_id(pid)?;
        start.ok_or_else(|| std::io::Error::other("/proc has no entry for it"))
    };
    // Twice more after a few ms: a read that failed once says nothing.
    let again = |_| {
        std::thread::sleep(std::time::Duration::from_millis(5));
        start()
    };
    let start = start().or_else(again).or_else(again)?;
    let mark = format!("{pid} {start} {ARENAS} ").into_bytes();
    let set = std::env::var_os(OWN_ARENA_LIMIT_ENV).unwrap_or_default();
    let name = set.as_bytes().strip_prefix(&mark[..]).map(<[u8]>::to_vec);
    Ok((mark, name))
}

/// Whether the user set a limit, in either of glibc's places, wherever it stands in the environment.
fn limited_by_the_user() -> bool {
    std::env::vars_os().any(|(name, value)| {
        let mut tuned = value.as_bytes().split(|b| *b == b':');
        name == ARENA_LIMIT_ENV
            || name == "GLIBC_TUNABLES"
                && tuned.any(|set| set.starts_with(b"glibc.malloc.arena_max="))
    })
}

/// Why the environment would not come out of an exec as it is: std hands on one value for each name.
fn changed_by_exec() -> Option<String> {
    let mut names = BTreeSet::new();
    for (name, _) in std::env::vars_os() {
        if !names.insert(name.clone()) {
            return Some(format!("{name:?} is set more than once"));
        }
    }
    // Those `vars_os` leaves out. The kernel's copy ends each with a NUL.
    let set = std::fs::read("/proc/self/environ").unwrap_or_default();
    let mut set = set.split_inclusive(|b| *b == 0);
    let nameless = set.any(|set| !set.iter().skip(1).any(|b| *b == b'='));
    nameless.then(|| "an entry of its environment has no name".to_owned())
}

/// Run this program again in its own place with the limit and `mark`: only what kept it from that returns.
fn run_again(mut mark: Vec<u8>) -> String {
    if let Some(why) = changed_by_exec() {
        return unlimited(&why);
    }
    match std::fs::read(NAME) {
        Ok(name) => mark.extend_from_slice(name.strip_suffix(b"\n").unwrap_or(&name)),
        Err(e) => return unlimited(&format!("its name cannot be read: {e}")),
    }
    let mut args = std::env::args_os();
    // Not by its path, which may be another version by now.
    let error = Command::new("/proc/self/exe")
        .arg0(args.next().unwrap_or_default())
        .args(args)
        .env(ARENA_LIMIT_ENV, ARENAS)
        .env(OWN_ARENA_LIMIT_ENV, OsString::from_vec(mark))
        .exec();
    // `exec` gave SIGPIPE its default action back before it failed: a write to a client that is gone would end the host.
    let _ = signal_hook::flag::register(
        signal_hook::consts::SIGPIPE,
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
    );
    unlimited(&format!("it cannot run itself again: {error}"))
}

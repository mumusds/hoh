//! IDLERSS-02 (DC-IDLERSS I1, I3; REQ-064): read connections that blocking threads open, use and close leave little of
//! their page caches behind. Each thread has a malloc arena; once the process has freed one large block, glibc keeps
//! what a closed connection freed in its thread's arena, about 2.2 MiB of it with SQLite's default page cache. A test
//! binary of its own; the connections run in a process of their own.

// No SQLite outside hoh-core::persistence (AC-062-05; see clippy.toml), and no unsafe code (no FFI way around it).
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]
#![cfg(debug_assertions)]

mod idle_rss;
use idle_rss::R;
use std::sync::Barrier;

/// The most the threads may leave behind. Derived, not guessed (DC-IDLERSS I3), from 20 runs of this test each:
/// before the change 74,980 to 75,036 KiB, with it 17,092 to 17,172 KiB. The bound is 1.5 times the most
/// with it and less than half of the least before.
const LEFT_BEHIND_KIB: u64 = 25_758;
const THREADS: usize = 32;
const ROUNDS: usize = 8;

/// The WAL self-test's second process: this binary, only this function.
#[test]
#[ignore = "run by the WAL self-test as its probe"]
fn wal_probe_helper() {
    if std::env::var_os(hoh_core::persistence::selftest::PROBE_DB_ENV).is_some() {
        std::process::exit(hoh_core::persistence::selftest::probe_main());
    }
}

#[test]
#[ignore = "run by idlerss_02_closed_read_connections_leave_little_heap_behind in a process of its own"]
fn reopened_readers() -> R {
    let Some(root) = idle_rss::measured_store() else {
        return Ok(());
    };
    let store = idle_rss::store(&root)?;
    let before = idle_rss::rss_anon_kib()?;
    // One freed block of the size that makes glibc keep more from then on (mmap and trim thresholds follow it).
    drop(std::hint::black_box(vec![1_u8; 4 << 20]));
    let (done, measured) = (Barrier::new(THREADS + 1), Barrier::new(THREADS + 1));
    let after = std::thread::scope(|scope| {
        let threads = (0..THREADS).map(|_| {
            scope.spawn(|| {
                let read = (0..ROUNDS).try_for_each(|_| {
                    // The baseline's look-up of every control round: it reads the whole event history.
                    store
                        .reader()?
                        .unsettled_baseline_processes("p")
                        .map(|found| assert!(found.is_empty()))
                });
                done.wait();
                measured.wait();
                read
            })
        });
        let threads = threads.collect::<Vec<_>>();
        done.wait();
        let after = idle_rss::rss_anon_kib();
        measured.wait();
        for thread in threads {
            thread.join().map_err(|_| "a reader thread panicked")??;
        }
        after
    })?;
    idle_rss::answer(before, after);
    Ok(())
}

#[test]
fn idlerss_02_closed_read_connections_leave_little_heap_behind() -> R {
    let dir = tempfile::tempdir()?;
    // About 5 MiB of events: more than the default page cache holds.
    idle_rss::history(dir.path(), "p", 2_000, 5_000, 5)?;
    let left = idle_rss::left_behind_kib("reopened_readers", dir.path())?;
    assert!(
        left <= LEFT_BEHIND_KIB,
        "{THREADS} threads reopening read connections left {left} KiB behind, over {LEFT_BEHIND_KIB}"
    );
    Ok(())
}

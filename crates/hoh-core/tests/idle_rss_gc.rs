//! IDLERSS-01 (DC-IDLERSS I1, I3; REQ-064): one object collection over a long history does not leave the heap of its
//! mark behind. The mark once held every reference and artifact row as Strings; glibc keeps such freed blocks, so each
//! host start kept about 70 MiB. A test binary of its own; the collection runs in a process of its own.

// No SQLite outside hoh-core::persistence (AC-062-05; see clippy.toml), and no unsafe code (no FFI way around it).
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]
#![cfg(debug_assertions)]

mod idle_rss;
use idle_rss::R;

/// The most one collection may leave behind. Derived, not guessed (DC-IDLERSS I3 and its Amendment 1), from 20 runs
/// of this test each, before the change and with it, in both environments the gate runs it in:
/// - this VM (glibc 2.43, 8 CPUs): before the change 60,784 to 60,812 KiB, with it 7,720 to 7,748 KiB;
/// - the CI runner (ubuntu-24.04, glibc 2.39, 4 CPUs), reproduced in a container of the ubuntu:24.04 image on 4 CPUs:
///   before the change 60,488 to 60,516 KiB, with it 11,992 to 12,024 KiB.
///
/// The bound is 1.5 times the most with it in either and at most half the least before in either.
const LEFT_BEHIND_KIB: u64 = 18_036;

/// The WAL self-test's second process: this binary, only this function.
#[test]
#[ignore = "run by the WAL self-test as its probe"]
fn wal_probe_helper() {
    if std::env::var_os(hoh_core::persistence::selftest::PROBE_DB_ENV).is_some() {
        std::process::exit(hoh_core::persistence::selftest::probe_main());
    }
}

#[test]
#[ignore = "run by idlerss_01_a_collection_leaves_little_heap_behind in a process of its own"]
fn one_collection() -> R {
    let Some(root) = idle_rss::measured_store() else {
        return Ok(());
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    let store = idle_rss::store(&root)?;
    let handle = runtime.handle().clone();
    let before = idle_rss::rss_anon_kib()?;
    // As the host runs it (host/object_gc.rs): on a blocking thread, its report dropped.
    runtime.block_on(async move {
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let grace = std::time::Duration::from_secs(48 * 3600);
            let report = store
                .collect_objects_blocking(&root, grace, &handle)
                .map_err(|e| e.to_string())?;
            assert!(report.diagnostics.is_empty(), "{report:?}");
            drop(report);
            let after = idle_rss::rss_anon_kib().map_err(|e| e.to_string())?;
            idle_rss::answer(before, after);
            // Only now: these rows are Strings again.
            let indexed = store.reader().and_then(|r| r.debug_object_references());
            assert_eq!(indexed.map_err(|e| e.to_string())?.len(), 80_000);
            Ok(())
        })
        .await
    })??;
    Ok(())
}

#[test]
fn idlerss_01_a_collection_leaves_little_heap_behind() -> R {
    let dir = tempfile::tempdir()?;
    idle_rss::history(dir.path(), "p", 21_000, 16_000, 5)?;
    let left = idle_rss::left_behind_kib("one_collection", dir.path())?;
    assert!(
        left <= LEFT_BEHIND_KIB,
        "one collection over 21,000 artifacts and 80,000 references left {left} KiB behind, over {LEFT_BEHIND_KIB}"
    );
    Ok(())
}

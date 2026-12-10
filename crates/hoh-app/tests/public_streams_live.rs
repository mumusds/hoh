//! TEST-014-05 against the registered agent snapshot C' (live; model calls): ADR-045 decision 6. Run only by
//! scripts/product/adapter-live.sh, which binds the check to the candidate's snapshot, puts `<C'>/bin:<C'>/node/bin`
//! first on PATH, records each agent's login status before the run (`login-status/`), sets HOH_LIVE_OUT and turns the
//! verdict written there (publicstreams-live-verdict.json) into the check's evidence. The name carries no TEST id, so
//! the integration check never reports it as skipped.
//!
//! One run through the frozen candidate's host, product, runner and persistence with the default team (Developer
//! claude, QA pi, Reviewer codex; the Commander a fake that proposes nothing), each turn reading its own two read-only
//! seed files with its read tool and writing its reply marker; every turn's public parts read before and after its
//! end, one detach/reconnect per turn, and a second run whose claude turn is cancelled while its `sleep 120` runs. The
//! raw log of every turn is tailed against the fault rule table (`faults`): a fault frame cancels the run at once. The
//! verdict of each turn and of the row is DC-S2-VERDICT's table alone (`verdict`); the checks only produce its inputs.
//! The run's directory (K0, under `$XDG_CACHE_HOME/hoh-live/`) is removed by its exact path once the host stopped and
//! no process carrying the project's attempt marker is left; otherwise it is kept and named in the verdict.
//!
//! The non-live parts (the verdict table, the rule table against its recordings, the judges, the login records, the
//! observation helper, the fixture and the cancel trigger) are ordinary tests of this binary and run in every
//! `cargo test`.

// No SQLite outside hoh-core::persistence (AC-062-05; see clippy.toml), and no unsafe code (no FFI way around it).
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod common;
mod live_executor;

/// The test's modules, files of `public_streams_live/` (an inline module: no `#[path]`, which the persistence scan
/// refuses everywhere).
mod public_streams_live {
    use super::common as app_common;

    pub mod driver;
    pub mod e2e;
    pub mod faults;
    pub mod host_io;
    pub mod judge;
    pub mod login;
    pub mod observe;
    pub mod parity;
    pub mod procs;
    pub mod rule_table;
    pub mod turn;
    pub mod verdict;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "live: runs the snapshot's agents through scripts/product/adapter-live.sh"]
async fn public_streams_live_three_agents_detach_cancel() -> public_streams_live::procs::R {
    public_streams_live::driver::main().await
}

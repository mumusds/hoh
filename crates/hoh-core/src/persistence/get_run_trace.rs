//! CR-047, DC-CR046d (CR046I-300, CR046I-301): the debug-only statement trace of getRun's read
//! connection. Every read connection gets SQLite's statement trace (`SQLITE_TRACE_STMT`) when it
//! is opened; the trace records only while a test observes a Run and a getRun of that Run runs on
//! the connection. It then holds the text of every statement the connection began running, in
//! order, from just before getRun's read transaction began until just after it ended: transaction
//! control is SQL text too (`execute_batch`, rusqlite's `Transaction` and its drop all go through
//! traced statements), so a split of the transaction anywhere in the getRun shows in it.
//! DCF35-INT-1: the host's getRun handler records each read it makes through a reader, not only
//! the projection's, one trace per read, so a read the handler makes outside the projection's
//! transaction is a trace of its own; a recording begun while one already records on the same
//! connection adds nothing (the outer one keeps every statement).
//!
//! Registered statements prepared on the observing thread meanwhile are recorded with the
//! connection that prepared them, which is the connection that runs them: a registered read that
//! also runs on another connection is not in this connection's trace, but shows there.
//!
//! The observer holds one SQLite capability, the connection it is installed on, and uses it once,
//! to install the trace. It issues no SQL. `scripts/product/persistence_scan.py` (CR-047) refuses
//! any other use of the connection, any other rusqlite name and any path into the crate here, and
//! any use of rusqlite's trace API outside this file; clippy denies every SQL method here. Release
//! builds compile none of it.
#![cfg(debug_assertions)]
#![deny(clippy::disallowed_methods)]

use rusqlite::trace::{TraceEvent, TraceEventCodes};
use rusqlite::{Connection, Error};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// One read of an observed getRun: a getRun that reads more than once gives one per read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DebugGetRunTrace {
    /// The address of the read connection the getRun ran on.
    pub connection: usize,
    /// Every statement that connection began running, in order, as SQLite reported its text
    /// (unexpanded): `BEGIN`, the H read, ..., the end of the read transaction.
    pub statements: Vec<String>,
    /// Every registered statement prepared on this thread during the getRun, in order: its
    /// `StmtId` and the address of the connection that prepared, and so runs, it.
    pub prepared: Vec<(String, usize)>,
}

type Log = Arc<Mutex<Vec<DebugGetRunTrace>>>;

fn observers() -> &'static Mutex<HashMap<String, Log>> {
    static OBSERVERS: OnceLock<Mutex<HashMap<String, Log>>> = OnceLock::new();
    OBSERVERS.get_or_init(|| Mutex::new(HashMap::new()))
}

thread_local! {
    static PREPARED: RefCell<Option<Vec<(String, usize)>>> = const { RefCell::new(None) };
}

/// Observes every getRun of one Run until dropped.
#[derive(Debug)]
pub struct DebugGetRunTraceGuard {
    run_id: String,
    log: Log,
}

impl DebugGetRunTraceGuard {
    /// The traces so far, one per read of each getRun, and clears them.
    pub fn take(&self) -> Vec<DebugGetRunTrace> {
        std::mem::take(&mut *self.log.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Drop for DebugGetRunTraceGuard {
    fn drop(&mut self) {
        observers()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.run_id);
    }
}

/// Trace every getRun of `run_id` while the guard lives.
pub fn observe(run_id: impl Into<String>) -> DebugGetRunTraceGuard {
    let run_id = run_id.into();
    let log = Log::default();
    observers()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(run_id.clone(), log.clone());
    DebugGetRunTraceGuard { run_id, log }
}

/// The statements one read connection runs while a getRun on it is observed; `None` otherwise.
#[derive(Debug, Default)]
pub(super) struct Sink(Arc<Mutex<Option<Vec<String>>>>);

/// Install the statement trace on a read connection just opened. The callback only appends the
/// statement text while the sink records.
pub(super) fn install(conn: &mut Connection) -> Result<Sink, Error> {
    let sink = Sink::default();
    let record = sink.0.clone();
    #[allow(clippy::disallowed_methods)]
    conn.trace_v2(
        TraceEventCodes::SQLITE_TRACE_STMT,
        Some(move |event: TraceEvent<'_>| {
            if let TraceEvent::Stmt(_, sql) = event
                && let Some(statements) = record
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_mut()
            {
                statements.push(sql.to_owned());
            }
        }),
    )?;
    Ok(sink)
}

impl Sink {
    /// When a test observes `run_id`, records this getRun on the read connection at `connection`
    /// until the returned value drops (on success or error); nothing more while this connection
    /// records already (the recording that began first keeps every statement).
    pub(super) fn record(&self, connection: usize, run_id: &str) -> Recording {
        let log = observers()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(run_id)
            .cloned();
        let Some(log) = log else {
            return Recording(None);
        };
        let mut statements = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if statements.is_some() {
            return Recording(None);
        }
        *statements = Some(Vec::new());
        drop(statements);
        PREPARED.with(|prepared| prepared.borrow_mut().replace(Vec::new()));
        Recording(Some((self.0.clone(), log, connection)))
    }
}

type Recorded = (Arc<Mutex<Option<Vec<String>>>>, Log, usize);

/// Ends one observed getRun's record and adds it to the observer's log.
#[derive(Debug)]
#[must_use]
pub struct Recording(Option<Recorded>);

impl Drop for Recording {
    fn drop(&mut self) {
        if let Some((sink, log, connection)) = self.0.take() {
            let statements = sink
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
                .unwrap_or_default();
            let prepared = PREPARED
                .with(|prepared| prepared.borrow_mut().take())
                .unwrap_or_default();
            log.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(DebugGetRunTrace {
                    connection,
                    statements,
                    prepared,
                });
        }
    }
}

/// Record a registered statement prepared on `connection` if this thread records a getRun.
pub(in crate::persistence) fn prepared(connection: usize, read: impl FnOnce() -> String) {
    PREPARED.with(|prepared| {
        if let Some(reads) = prepared.borrow_mut().as_mut() {
            reads.push((read(), connection));
        }
    });
}

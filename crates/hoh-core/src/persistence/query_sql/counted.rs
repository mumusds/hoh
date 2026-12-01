//! Observe executions of the actual registered statements on the writer connection.
//! The production factory always returns this wrapper; the optional observer exists only in tests.
use super::StmtId;
use rusqlite::{CachedStatement, Connection};
use std::ops::{Deref, DerefMut};

// Keep test-only data on whole top-level items. Existing product-source audits strip
// cfg(test) items and deliberately do not parse field-level conditional syntax.
#[cfg(not(test))]
pub(in crate::persistence) struct CountedStatement<'c> {
    inner: CachedStatement<'c>,
}
#[cfg(test)]
pub(in crate::persistence) struct CountedStatement<'c> {
    inner: CachedStatement<'c>,
    observation: Option<Observation>,
}
#[cfg(not(test))]
impl<'c> CountedStatement<'c> {
    pub(super) fn new(inner: CachedStatement<'c>, _conn: &Connection, _id: StmtId) -> Self {
        #[cfg(debug_assertions)]
        get_run_reads::note(_conn, || format!("{_id:?}"));
        Self { inner }
    }
}
#[cfg(test)]
impl<'c> CountedStatement<'c> {
    pub(super) fn new(inner: CachedStatement<'c>, conn: &Connection, id: StmtId) -> Self {
        #[cfg(debug_assertions)]
        get_run_reads::note(conn, || format!("{id:?}"));
        Self {
            observation: observation(conn, id, &inner),
            inner,
        }
    }
}
impl<'c> Deref for CountedStatement<'c> {
    type Target = CachedStatement<'c>;
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}
impl DerefMut for CountedStatement<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}
#[cfg(test)]
impl Drop for CountedStatement<'_> {
    fn drop(&mut self) {
        use rusqlite::StatementStatus;
        if let Some(observation) = &self.observation {
            let executions = self.inner.get_status(StatementStatus::Run) - observation.before_run;
            if executions > 0 {
                let mut totals = observation.totals.borrow_mut();
                totals.stats.statements += executions as u64;
                totals.stats.vm_steps += self.inner.get_status(StatementStatus::VmStep) as u64;
                totals.stats.fullscan_steps +=
                    self.inner.get_status(StatementStatus::FullscanStep) as u64;
                totals.stats.compiled_statements += u64::from(observation.before_run == 0)
                    + self.inner.get_status(StatementStatus::RePrepare) as u64;
                *totals
                    .by_id
                    .entry(format!("{:?}", observation.id))
                    .or_default() += executions as u64;
            }
        }
    }
}
#[cfg(test)]
#[derive(Clone, Debug, Default)]
pub(in crate::persistence) struct Totals {
    pub stats: crate::persistence::pages::QueryStats,
    pub by_id: std::collections::BTreeMap<String, u64>,
}
#[cfg(test)]
type Shared = std::rc::Rc<std::cell::RefCell<Totals>>;
#[cfg(test)]
struct Observation {
    totals: Shared,
    id: StmtId,
    before_run: i32,
}
#[cfg(test)]
thread_local! {
    static ACTIVE: std::cell::RefCell<Option<(usize,Shared)>> = const {std::cell::RefCell::new(None)};
}
#[cfg(test)]
fn observation(
    conn: &Connection,
    id: StmtId,
    stmt: &rusqlite::Statement<'_>,
) -> Option<Observation> {
    ACTIVE.with(|active| {
        active.borrow().as_ref().map(|(address, totals)| {
            assert_eq!(
                *address, conn as *const Connection as usize,
                "maintenance moved to a different connection"
            );
            Observation {
                totals: totals.clone(),
                id,
                before_run: stmt.get_status(rusqlite::StatementStatus::Run),
            }
        })
    })
}
pub(in crate::persistence) fn active() -> bool {
    #[cfg(test)]
    {
        ACTIVE.with(|a| a.borrow().is_some())
    }
    #[cfg(not(test))]
    {
        false
    }
}
#[cfg(test)]
pub(in crate::persistence) struct Capture {
    totals: Shared,
}
#[cfg(test)]
impl Capture {
    pub fn start(conn: &Connection) -> Self {
        assert!(
            !conn.is_autocommit(),
            "maintenance must run inside the writer transaction"
        );
        let totals = Shared::default();
        ACTIVE.with(|active| {
            let old = active.replace(Some((conn as *const Connection as usize, totals.clone())));
            assert!(old.is_none(), "nested maintenance capture");
        });
        Self { totals }
    }
    pub fn snapshot(&self) -> Totals {
        self.totals.borrow().clone()
    }
}
#[cfg(test)]
impl Drop for Capture {
    fn drop(&mut self) {
        ACTIVE.with(|active| {
            active.borrow_mut().take();
        });
    }
}

/// CR046I-100 (DC-M4T02S3b item 4): a debug-only record of the connection and the read
/// transaction each named getRun read runs on, taken from that connection itself. Registered
/// reads are recorded here in the statement factory, from the connection that prepares and
/// therefore executes the statement, so a read moved to another connection or past a
/// transaction boundary is seen where it really runs. It issues no SQL, records only while a
/// test observes the Run, and release builds contain none of it.
#[cfg(debug_assertions)]
pub mod get_run_reads {
    use rusqlite::{Connection, FileControl};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock, PoisonError};

    /// One named getRun read as its connection stood just before the read ran; the H read,
    /// which opens the read transaction, is recorded just after it ran.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct DebugGetRunRead {
        /// `max_seq` (H), `team::view` (team_revision) or the registered statement's `StmtId`.
        pub read: String,
        /// The address of the `rusqlite::Connection` the read used.
        pub connection: usize,
        pub autocommit: bool,
        /// `sqlite3_txn_state(main)`: `Read` means a read transaction was already open; after
        /// `COMMIT; BEGIN` it is `None` until the next read starts a new transaction.
        pub transaction: String,
        /// `SQLITE_FCNTL_DATA_VERSION` of main: fixed for one read transaction; a new read
        /// transaction that starts after another connection committed changes it.
        pub data_version: Option<u32>,
    }

    /// One record per getRun of the observed Run, each in read order.
    type Log = Arc<Mutex<Vec<Vec<DebugGetRunRead>>>>;

    fn observers() -> &'static Mutex<HashMap<String, Log>> {
        static OBSERVERS: OnceLock<Mutex<HashMap<String, Log>>> = OnceLock::new();
        OBSERVERS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    thread_local! {
        static ACTIVE: RefCell<Option<Log>> = const { RefCell::new(None) };
    }

    /// Observes every getRun of one Run until dropped.
    #[derive(Debug)]
    pub struct DebugGetRunReadsGuard {
        run_id: String,
        log: Log,
    }

    impl DebugGetRunReadsGuard {
        /// The records so far, one per getRun, and clears them.
        pub fn take(&self) -> Vec<Vec<DebugGetRunRead>> {
            std::mem::take(&mut *self.log.lock().unwrap_or_else(PoisonError::into_inner))
        }
    }

    impl Drop for DebugGetRunReadsGuard {
        fn drop(&mut self) {
            observers()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&self.run_id);
        }
    }

    /// Record the named reads of every getRun of `run_id` while the guard lives.
    pub fn install(run_id: impl Into<String>) -> DebugGetRunReadsGuard {
        let run_id = run_id.into();
        let log = Log::default();
        observers()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(run_id.clone(), log.clone());
        DebugGetRunReadsGuard { run_id, log }
    }

    /// Ends this thread's record when the getRun read ends, on success or error.
    #[derive(Debug)]
    pub(in crate::persistence) struct Recording(bool);

    impl Drop for Recording {
        fn drop(&mut self) {
            if self.0 {
                ACTIVE.with(|active| active.borrow_mut().take());
            }
        }
    }

    /// Called right after getRun's H read: when a test observes `run_id`, records H and
    /// starts recording this thread's reads until the returned value drops.
    pub(in crate::persistence) fn from_h(conn: &Connection, run_id: &str) -> Recording {
        let log = observers()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(run_id)
            .cloned();
        let Some(log) = log else {
            return Recording(false);
        };
        log.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(vec![observe(conn, "max_seq".to_owned())]);
        ACTIVE.with(|active| active.borrow_mut().replace(log));
        Recording(true)
    }

    /// Record one read on `conn` if this thread is inside an observed getRun.
    pub(in crate::persistence) fn note(conn: &Connection, read: impl FnOnce() -> String) {
        ACTIVE.with(|active| {
            if let Some(log) = active.borrow().as_ref() {
                let seen = observe(conn, read());
                if let Some(reads) = log
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .last_mut()
                {
                    reads.push(seen);
                }
            }
        });
    }

    fn observe(conn: &Connection, read: String) -> DebugGetRunRead {
        let mut version: std::ffi::c_uint = 0;
        let data_version = conn
            .file_control(Some("main"), FileControl::DataVersion(&mut version))
            .ok()
            .map(|()| version);
        DebugGetRunRead {
            read,
            connection: conn as *const Connection as usize,
            autocommit: conn.is_autocommit(),
            transaction: conn.transaction_state(Some("main")).map_or_else(
                |error| format!("error: {error}"),
                |state| format!("{state:?}"),
            ),
            data_version,
        }
    }
}

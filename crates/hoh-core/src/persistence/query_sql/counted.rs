//! Observe executions of the actual registered statements on the writer connection.
//! The production factory always returns this wrapper; the optional observer exists only in tests.
use super::StmtId;
#[cfg(debug_assertions)]
use crate::persistence::get_run_trace;
use rusqlite::CachedStatement;
#[cfg(test)]
use rusqlite::Connection;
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
    // ADR-044 D4 (DCT-RR3-551): the connection's address only; this file holds no connection.
    pub(super) fn new(inner: CachedStatement<'c>, _connection: usize, _id: StmtId) -> Self {
        #[cfg(debug_assertions)]
        get_run_trace::prepared(_connection, || format!("{_id:?}"));
        Self { inner }
    }
}
#[cfg(test)]
impl<'c> CountedStatement<'c> {
    pub(super) fn new(inner: CachedStatement<'c>, connection: usize, id: StmtId) -> Self {
        #[cfg(debug_assertions)]
        get_run_trace::prepared(connection, || format!("{id:?}"));
        Self {
            observation: observation(connection, id, &inner),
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
    connection: usize,
    id: StmtId,
    stmt: &rusqlite::Statement<'_>,
) -> Option<Observation> {
    ACTIVE.with(|active| {
        active.borrow().as_ref().map(|(address, totals)| {
            assert_eq!(
                *address, connection,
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

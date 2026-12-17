//! ADR-044 D1-D3 (DC-CR046-TYPED): the read handles of getRun's chain. A trusted file (§0): G2 pins it by digest and
//! shape (query_sql/tests/typed.rs). No `mod`; the handles hand out statements, never a connection.
use std::ops::{Deref, DerefMut};
use std::path::PathBuf;

use rusqlite::{Connection, Statement, Transaction};

use super::query_sql::counted::CountedStatement;
use super::query_sql::read_sql::{ReadSql, RouteSql};
use super::query_sql::stmt;
use super::{PersistError, sqlite_error};

/// DCT-R-103: only this file can name `Sealed`, so only the types below implement `Reads` and `RouteReads`.
trait Sealed {}

/// TS3-R-100: a second private seal for `RouteReads` alone, so `GetRunTx<'_>` (which implements
/// `Sealed` for `Reads`) cannot be given a `RouteReads` impl from another persistence module.
trait RouteSealed {}

/// D3: what a shared read of getRun's chain holds; it runs `ReadSql` (Plain) statements only.
#[allow(private_bounds)] // Sealed is private on purpose (DCT-R-103): only this file implements Reads.
pub(in crate::persistence) trait Reads: Sealed {
    fn statement(&self, sql: ReadSql) -> Result<ReadStatement<'_>, PersistError>;
    fn project_root(&self) -> Option<PathBuf>;
    #[cfg(debug_assertions)]
    fn debug_address(&self) -> usize;
}

/// D3 (DCT-RR2-450, TS3-R-100): what a CR-044 route holds; it runs `RouteSql` (Registered) statements only.
#[allow(private_bounds)] // Sealed + RouteSealed are private on purpose: only Connection, Transaction and RouteTx implement RouteReads.
pub(in crate::persistence) trait RouteReads: Sealed + RouteSealed {
    fn registered(&self, sql: RouteSql) -> Result<ReadStatement<'_>, PersistError>;
    fn is_autocommit(&self) -> bool;
}

/// D3: built only here. Deref and DerefMut (query_row and query_map take `&mut self`) to rusqlite's Statement.
pub(in crate::persistence) struct ReadStatement<'c>(Inner<'c>);

enum Inner<'c> {
    Plain(Statement<'c>),
    Registered(CountedStatement<'c>),
}

impl<'c> Deref for ReadStatement<'c> {
    type Target = Statement<'c>;
    fn deref(&self) -> &Statement<'c> {
        match &self.0 {
            Inner::Plain(statement) => statement,
            Inner::Registered(statement) => statement,
        }
    }
}

impl<'c> DerefMut for ReadStatement<'c> {
    fn deref_mut(&mut self) -> &mut Statement<'c> {
        match &mut self.0 {
            Inner::Plain(statement) => statement,
            Inner::Registered(statement) => statement,
        }
    }
}

/// The one Plain preparation: uncached, the literal of `ReadSql::sql`, as the chain's `query_row` and `prepare` were.
fn prepare_read<'c>(conn: &'c Connection, sql: ReadSql) -> Result<ReadStatement<'c>, PersistError> {
    // The execution gate (D2 item 4): a variant outside ReadSql::ALL runs nothing, in every build.
    if ReadSql::ALL.get(sql as usize) != Some(&sql) {
        return Err(PersistError::Storage(format!(
            "read statement {sql:?} is not in ReadSql::ALL"
        )));
    }
    Ok(ReadStatement(Inner::Plain(
        conn.prepare(sql.sql()).map_err(sqlite_error)?,
    )))
}

/// The one Registered preparation: query_sql::stmt (CR-044 REGISTER, prepare_cached, CR-047's prepared hook).
fn prepare_route<'c>(
    conn: &'c Connection,
    sql: RouteSql,
) -> Result<ReadStatement<'c>, PersistError> {
    // The execution gate (D2 item 4) of the route register.
    if RouteSql::ALL.get(sql as usize) != Some(&sql) {
        return Err(PersistError::Storage(format!(
            "route statement {sql:?} is not in RouteSql::ALL"
        )));
    }
    Ok(ReadStatement(Inner::Registered(stmt(conn, sql.id())?)))
}

/// The project root of the store at `conn`, as trace::project_root: the parent of its `.hoh/`.
fn project_root_of(conn: &Connection) -> Option<PathBuf> {
    let db = std::path::Path::new(conn.path()?);
    let state = db.parent()?;
    Some(if state.file_name().is_some_and(|n| n == ".hoh") {
        state.parent().unwrap_or(state).to_owned()
    } else {
        state.to_owned()
    })
}

impl Sealed for Connection {}
impl Sealed for Transaction<'_> {}
impl RouteSealed for Connection {}
impl RouteSealed for Transaction<'_> {}

impl Reads for Connection {
    fn statement(&self, sql: ReadSql) -> Result<ReadStatement<'_>, PersistError> {
        prepare_read(self, sql)
    }
    fn project_root(&self) -> Option<PathBuf> {
        project_root_of(self)
    }
    #[cfg(debug_assertions)]
    fn debug_address(&self) -> usize {
        std::ptr::from_ref(self) as usize
    }
}

impl Reads for Transaction<'_> {
    fn statement(&self, sql: ReadSql) -> Result<ReadStatement<'_>, PersistError> {
        prepare_read(self, sql)
    }
    fn project_root(&self) -> Option<PathBuf> {
        project_root_of(self)
    }
    #[cfg(debug_assertions)]
    fn debug_address(&self) -> usize {
        std::ptr::from_ref::<Connection>(self) as usize
    }
}

impl RouteReads for Connection {
    fn registered(&self, sql: RouteSql) -> Result<ReadStatement<'_>, PersistError> {
        prepare_route(self, sql)
    }
    fn is_autocommit(&self) -> bool {
        Connection::is_autocommit(self)
    }
}

impl RouteReads for Transaction<'_> {
    fn registered(&self, sql: RouteSql) -> Result<ReadStatement<'_>, PersistError> {
        prepare_route(self, sql)
    }
    fn is_autocommit(&self) -> bool {
        Connection::is_autocommit(self)
    }
}

/// D1: the one read transaction; only this file holds its connection capability.
pub(in crate::persistence) struct GetRunTx<'c> {
    conn: &'c Connection,
    #[cfg(debug_assertions)]
    _hugging: super::ui_projection::DebugAfterHArmed,
}

/// The capability handed to a CR-044 route, constructed only by GetRunTx::route.
struct RouteTx<'c> {
    conn: &'c Connection,
}

#[cfg(debug_assertions)]
thread_local! {
    static GET_RUN_ACTIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// G6 is a runtime tripwire for the three in-process opening sites, not a proof against R1.
#[cfg(debug_assertions)]
pub(in crate::persistence) fn debug_assert_can_open() {
    GET_RUN_ACTIVE.with(|active| {
        assert!(
            !active.get(),
            "G6: opening a connection while GetRunTx is alive on this thread"
        );
    });
}

impl<'c> GetRunTx<'c> {
    pub(in crate::persistence) fn begin(
        conn: &'c Connection,
        _run_id: &str,
    ) -> Result<Self, PersistError> {
        // B-pre arms B-post before BEGIN; a failed BEGIN drops that guard here.
        #[cfg(debug_assertions)]
        let _hugging =
            super::ui_projection::debug_before_begin(_run_id, std::ptr::from_ref(conn) as usize);
        conn.execute_batch("BEGIN").map_err(sqlite_error)?;
        #[cfg(debug_assertions)]
        GET_RUN_ACTIVE.with(|active| active.set(true));
        Ok(Self {
            conn,
            #[cfg(debug_assertions)]
            _hugging,
        })
    }

    pub(in crate::persistence) fn finish(self) {
        drop(self);
    }

    pub(in crate::persistence) fn route<A: 'static, R>(
        &self,
        args: A,
        route: fn(&dyn RouteReads, A) -> R,
    ) -> R {
        route(&RouteTx { conn: self.conn }, args)
    }
}

impl Drop for GetRunTx<'_> {
    fn drop(&mut self) {
        // Match the existing read path's error policy; _hugging disarms after this body.
        let _ = self.conn.execute_batch("COMMIT");
        #[cfg(debug_assertions)]
        GET_RUN_ACTIVE.with(|active| active.set(false));
    }
}

impl Sealed for GetRunTx<'_> {}
impl Sealed for RouteTx<'_> {}
impl RouteSealed for RouteTx<'_> {}

impl Reads for GetRunTx<'_> {
    fn statement(&self, sql: ReadSql) -> Result<ReadStatement<'_>, PersistError> {
        prepare_read(self.conn, sql)
    }
    fn project_root(&self) -> Option<PathBuf> {
        project_root_of(self.conn)
    }
    #[cfg(debug_assertions)]
    fn debug_address(&self) -> usize {
        std::ptr::from_ref(self.conn) as usize
    }
}

impl RouteReads for RouteTx<'_> {
    fn registered(&self, sql: RouteSql) -> Result<ReadStatement<'_>, PersistError> {
        prepare_route(self.conn, sql)
    }
    fn is_autocommit(&self) -> bool {
        self.conn.is_autocommit()
    }
}

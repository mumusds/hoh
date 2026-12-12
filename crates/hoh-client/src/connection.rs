//! The shell's connection to its host (M4-T05 S5a-2, lead ruling Q2; AC-012-03): the host it found last and whether a
//! request with that host's token was answered 403.
//!
//! A 403 marks the whole connection stale (认证失效 / stale): from then on no request of this process goes out with that
//! token, whatever reads it (getRun, drawers, inputs, the event stream, commands, Timeline and Focus reads, block
//! segments and resolutions). Both rules sit in the one transport every request passes ([`crate::client`]): [`admit`]
//! before a request opens its socket and [`answered`] with each answer's status, so no request kind can miss them.
//! A 403 never reads `host.json` again and is never retried; a request that got no answer still finds the host again
//! ([`Connection::find_again`]). Only `connection.reconnect` ([`Connection::reconnect`]) reads the credentials again,
//! and the connection stays stale until its snapshot succeeded.

use crate::client::{Failure, HostInfo};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};

/// Why a request was not sent: its connection is stale. The error the transport returns carries it.
#[derive(Debug)]
pub(crate) struct Stale(String);

impl std::fmt::Display for Stale {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "认证失效（{}）：未发送；在命令面板中选「重新连接」（connection.reconnect）",
            self.0
        )
    }
}

impl std::error::Error for Stale {}

/// Whether `error` is a request its stale connection stopped (not a host that did not answer).
pub(crate) fn is_stale(error: &std::io::Error) -> bool {
    error.get_ref().is_some_and(|e| e.is::<Stale>())
}

/// What a stale connection answers a request that was not sent, as a [`Failure`].
pub(crate) fn stale_failure(error: &std::io::Error) -> Failure {
    Failure::new("AUTH_STALE", error.to_string(), 69)
}

/// The shell's connection: the project, the host found last, and why it is stale.
#[derive(Debug)]
pub(crate) struct Connection {
    project: PathBuf,
    state: Mutex<State>,
    available: Condvar,
}

#[derive(Debug)]
struct State {
    host: HostInfo,
    refused: Option<String>,
    generation: u64,
    active: usize,
    peak: usize,
}

impl State {
    /// Whether a request to `host` carries this connection's token.
    fn holds(&self, host: &HostInfo) -> bool {
        self.host.socket == host.socket && self.host.token == host.token
    }
}

/// The connections of this process, looked at by every request.
static OPEN: Mutex<Vec<Weak<Connection>>> = Mutex::new(Vec::new());

thread_local! {
    /// Set while this thread runs a [`Connection::reconnect`]: its own requests go out though the connection is stale.
    static RECONNECTING: Cell<bool> = const { Cell::new(false) };
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn open_connections() -> Vec<Arc<Connection>> {
    let mut open = lock(&OPEN);
    open.retain(|c| c.strong_count() > 0);
    open.iter().filter_map(Weak::upgrade).collect()
}

impl Connection {
    /// The connection to `host` of `project`, looked at by every request of this process from now on.
    pub(crate) fn open(project: &Path, host: HostInfo) -> Arc<Connection> {
        let connection = Arc::new(Connection {
            project: project.to_path_buf(),
            available: Condvar::new(),
            state: Mutex::new(State {
                host,
                refused: None,
                generation: 1,
                active: 0,
                peak: 0,
            }),
        });
        let mut open = lock(&OPEN);
        open.retain(|c| c.strong_count() > 0);
        open.push(Arc::downgrade(&connection));
        connection
    }

    pub(crate) fn project(&self) -> &Path {
        &self.project
    }

    /// The host found last.
    pub(crate) fn host(&self) -> HostInfo {
        lock(&self.state).host.clone()
    }

    /// Why the connection is stale (a request with its token was answered 403), or `None`.
    pub(crate) fn refused(&self) -> Option<String> {
        lock(&self.state).refused.clone()
    }

    /// After a request that got no answer: the project's host found (or started) again and kept (ADR-021 decision
    /// 10). A stale connection does not look: a 403 never leads to reading `host.json` again.
    pub(crate) fn find_again(&self) -> Result<HostInfo, Failure> {
        if let Some(why) = self.refused() {
            return Err(Failure::new("AUTH_STALE", Stale(why).to_string(), 69));
        }
        let found = crate::client::ensure(&self.project)?;
        let mut state = lock(&self.state);
        if state.refused.is_none() {
            state.host = found.clone();
        }
        Ok(found)
    }

    /// `connection.reconnect`: the credentials read again (`ensure`), then `snapshot` taken from the host found; only
    /// when both succeeded does the connection use that host and stop being stale (the caller opens the stream
    /// after this returns). The requests of both go out on this thread even while the connection is stale; any other
    /// thread's still do not.
    pub(crate) fn reconnect<T>(
        &self,
        snapshot: impl FnOnce(&HostInfo) -> Result<T, String>,
    ) -> Result<T, String> {
        RECONNECTING.with(|r| r.set(true));
        let result = crate::client::ensure(&self.project)
            .map_err(|f| format!("{}：{}", f.code, f.message))
            .and_then(|found| snapshot(&found).map(|taken| (found, taken)));
        RECONNECTING.with(|r| r.set(false));
        let (found, taken) = result?;
        let mut state = lock(&self.state);
        state.host = found;
        state.generation += 1;
        state.refused = None;
        self.available.notify_all();
        Ok(taken)
    }
}

/// Before a request to `host` opens its socket: refused, with nothing sent, when a connection of this process holds
/// `host`'s token and is stale (but on the thread of that connection's reconnect).
pub(crate) fn admit(host: &HostInfo) -> std::io::Result<()> {
    if RECONNECTING.with(Cell::get) {
        return Ok(());
    }
    for connection in open_connections() {
        let state = lock(&connection.state);
        if let Some(why) = state.refused.as_ref().filter(|_| state.holds(host)) {
            return Err(std::io::Error::other(Stale(why.clone())));
        }
    }
    Ok(())
}

/// The status a host answered a request to `host` with: a 403 marks every connection holding that token stale.
pub(crate) fn answered(host: &HostInfo, status: u16) {
    if status != 403 {
        return;
    }
    for connection in open_connections() {
        let mut state = lock(&connection.state);
        if state.refused.is_none() && state.holds(host) {
            state.generation += 1;
            connection.available.notify_all();
            state.refused = Some("host 答 403 FORBIDDEN".to_owned());
        }
    }
}

/// One wire request, from before connect through the last byte. A cancelled UI read
/// keeps its slot until the outstanding HTTP operation actually finishes. The long
/// lived SSE subscription and command POSTs do not acquire a page slot.
pub(crate) struct Page {
    connection: Arc<Connection>,
    generation: u64,
}

impl Drop for Page {
    fn drop(&mut self) {
        let mut state = lock(&self.connection.state);
        state.active -= 1;
        self.connection.available.notify_one();
    }
}

fn retired() -> std::io::Error {
    std::io::Error::other(Stale("连接已更改".to_owned()))
}

impl Page {
    pub(crate) fn validate(&self, status: u16) -> std::io::Result<()> {
        if status != 403 && self.generation != self.connection.generation() {
            return Err(retired());
        }
        Ok(())
    }
}

impl Connection {
    pub(crate) fn generation(&self) -> u64 {
        lock(&self.state).generation
    }

    #[cfg(debug_assertions)]
    pub(crate) fn page_counts(&self) -> (usize, usize) {
        let state = lock(&self.state);
        (state.active, state.peak)
    }
}

/// All TUI GET transports meet here, including artifact Range and Timeline detail.
/// Outside a shell there is no registered Connection and CLI semantics are unchanged.
pub(crate) fn page(host: &HostInfo, deadline: std::time::Instant) -> std::io::Result<Option<Page>> {
    admit(host)?;
    let Some(connection) = open_connections()
        .into_iter()
        .find(|c| lock(&c.state).holds(host))
    else {
        return Ok(None);
    };
    let mut state = lock(&connection.state);
    let generation = state.generation;
    loop {
        if generation != state.generation
            || !state.holds(host)
            || (state.refused.is_some() && !RECONNECTING.with(Cell::get))
        {
            return Err(retired());
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        if state.active < 2 {
            state.active += 1;
            state.peak = state.peak.max(state.active);
            drop(state);
            return Ok(Some(Page {
                connection,
                generation,
            }));
        }
        state = connection
            .available
            .wait_timeout(state, left)
            .unwrap_or_else(PoisonError::into_inner)
            .0;
    }
}

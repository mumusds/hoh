//! Short, independently polled HTTP reads. The receiver belongs to the current attachment.
//! Replacing it discards a late answer. Only the transport releases an in-flight permit.
use super::{App, Conn, Connection, Failure, HostInfo, InputsPageRequest, load_inputs_history};
use crate::client::{self, RunsPage};
use hoh_core::persistence::InputsPage;
use serde_json::Value;
use std::sync::{
    Arc,
    mpsc::{self, Receiver, TryRecvError},
};

#[derive(Debug)]
pub(super) struct Pending<T> {
    generation: u64,
    done: Receiver<Result<T, Failure>>,
}

impl<T: Send + 'static> Pending<T> {
    pub(super) fn start(
        connection: &Arc<Connection>,
        read: impl FnOnce(&HostInfo) -> Result<T, Failure> + Send + 'static,
    ) -> Self {
        let (tx, done) = mpsc::sync_channel(1);
        let generation = connection.generation();
        let c = connection.clone();
        let host = connection.host();
        std::thread::spawn(move || {
            if c.generation() == generation {
                let _ = tx.send(read(&host));
            }
        });
        Self { generation, done }
    }

    pub(super) fn poll(slot: &mut Option<Self>, conn: &Conn) -> Option<Result<T, Failure>> {
        let pending = slot.as_ref()?;
        if pending.generation != conn.connection.generation() {
            *slot = None;
            return None;
        }
        let result = match pending.done.try_recv() {
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err(Failure::unreachable("read failed")),
            Ok(v) => v,
        };
        *slot = None;
        Some(result)
    }
}

#[derive(Debug, Default)]
pub(super) struct Reads {
    pub(super) snapshot: Option<Pending<Value>>,
    input: Option<Pending<InputsPage>>,
    input_query: Option<(InputsPageRequest, bool)>,
    runs: Option<Pending<RunsPage>>,
    lookup: Option<Pending<InputsPage>>,
    input_id: Option<(String, String, i64)>,
    history: Option<Pending<Value>>,
    edge: Option<super::app::transcript::HistoryRead>,
    anchor: Option<Pending<Value>>,
    bookmark: Option<super::app::transcript::Bookmark>,
    retry: Option<std::time::Instant>,
    detail: Option<Pending<crate::timeline::detail::DetailSources>>,
    detail_query: Option<(String, String, crate::timeline::detail::Frontier)>,
    focus: Option<Pending<crate::focus::FocusView>>,
    focus_query: Option<(crate::focus::FocusQuery, Option<crate::focus::Seek>)>,
}

impl Reads {
    /// A read failed a moment ago: what asks by itself waits.
    pub(super) fn waits(&self) -> bool {
        self.retry
            .is_some_and(|when| std::time::Instant::now() < when)
    }

    pub(super) fn focus(
        &mut self,
        connection: &Arc<Connection>,
        query: crate::focus::FocusQuery,
        seek: Option<crate::focus::Seek>,
    ) {
        self.focus_query = Some((query.clone(), seek.clone()));
        self.focus = Some(Pending::start(connection, move |host| {
            crate::focus::focus_page(host, &query, seek.as_ref()).map_err(|e| Failure {
                status: e.status,
                snapshot_watermark: e.snapshot_watermark,
                ..Failure::unreachable(e.to_string())
            })
        }));
    }

    pub(super) fn refresh(&mut self, connection: &Arc<Connection>, id: &str) {
        let id = id.to_owned();
        self.snapshot = Some(Pending::start(connection, move |host| {
            client::get_run(host, &id)?.ok_or_else(|| Failure::unreachable("getRun"))
        }));
    }

    pub(super) fn inputs(
        &mut self,
        connection: &Arc<Connection>,
        req: InputsPageRequest,
        first: bool,
    ) {
        if self
            .input_query
            .as_ref()
            .is_some_and(|(q, _)| q == &req || q.watermark > req.watermark)
        {
            return;
        }
        self.input_query = Some((req.clone(), first));
        self.input = Some(Pending::start(connection, move |host| {
            client::inputs_page(
                host,
                &req.run_id,
                Some(req.watermark),
                req.limit,
                (!req.cursor.is_empty()).then_some(&req.cursor),
            )
        }));
    }
}

pub(super) fn poll(app: &mut App, conn: &Conn) -> bool {
    #[cfg(test)]
    seam::at("the round began");
    let mut dirty = poll_workspace(app, conn);
    if app.pages.detail.is_none()
        && let Some((id, run, edge)) = app.detail_next()
    {
        app.pages.detail_query = Some((id, run.clone(), edge.clone()));
        app.pages.detail = Some(Pending::start(&conn.connection, move |host| {
            crate::timeline::detail::detail_page(host, &run, Some(&edge))
                .map_err(Failure::unreachable)
        }));
    }
    if let Some(result) = Pending::poll(&mut app.pages.detail, conn)
        && let Some((id, run, edge)) = app.pages.detail_query.take()
    {
        dirty = true;
        app.detail_arrived(&id, &run, &edge, result.map_err(|e| e.message));
    }
    if let Some(result) = Pending::poll(&mut app.pages.focus, conn)
        && let Some((query, seek)) = app.pages.focus_query.take()
    {
        dirty = true;
        match result {
            Err(e) if e.status == Some(410) => {
                failed(app, conn, &query.run_id, e);
                app.read_focus_again();
            }
            Err(e) if seek.is_some() || e.status == Some(503) => {
                failed(app, conn, &query.run_id, e)
            }
            other => app.accept_focus_page(&query, seek.as_ref(), other.map_err(|e| e.message)),
        }
    }
    if std::mem::take(&mut app.more_runs)
        && app.pages.runs.is_none()
        && let Some(cursor) = app.runs_cursor()
    {
        app.pages.runs = Some(Pending::start(&conn.connection, move |host| {
            client::runs_page(host, Some(&cursor))
        }));
    }
    if let Some(result) = Pending::poll(&mut app.pages.runs, conn) {
        dirty = true;
        match result {
            Ok(page) => app.list_page(page, true),
            Err(e) => app.say(e.message),
        }
    }
    if let Some(result) = Pending::poll(&mut app.pages.snapshot, conn) {
        dirty = true;
        match result {
            Ok(run)
                if run["run_id"]
                    .as_str()
                    .is_none_or(|id| app.attached_run_id() == Some(id)) =>
            {
                if let Some(label) = run["projection"]["label"].as_str() {
                    app.relabel(label);
                }
                app.projection(&run);
                load_inputs_history(app, conn, &run);
                app.tracking(&run["projection"]["degraded_tracking"]);
                app.proof_held(&run["projection"]["proof_held"]);
            }
            Ok(_) => {}
            Err(e) => app.say(e.message),
        }
    }
    if let Some(result) = Pending::poll(&mut app.pages.input, conn)
        && let Some((req, first)) = app.pages.input_query.take()
        && app.attached_run_id() == Some(req.run_id.as_str())
    {
        dirty = true;
        match result {
            Ok(page) if first => {
                app.apply_inputs_first_page(&req.run_id, req.watermark, req.limit, &page);
            }
            Ok(page) => {
                app.apply_inputs_next_page(&req, &page);
            }
            Err(e) => {
                let expired = e.status == Some(410) || e.code == "CURSOR_EXPIRED";
                app.inputs_page_failed(&req, expired);
                if expired {
                    app.note_expired_snapshot(e.snapshot_watermark);
                    app.pages.refresh(&conn.connection, &req.run_id);
                } else {
                    app.say(format!("暂不可用：{}", e.message));
                }
            }
        }
    }
    dirty
}

fn poll_workspace(app: &mut App, conn: &Conn) -> bool {
    if conn.connection.refused().is_some() {
        return false;
    }
    let retry = !app.pages.waits();
    let mut dirty = false;
    if app.pages.history.is_none()
        && let Some(query) = app.history_query()
    {
        app.pages.edge = Some(query.clone());
        app.pages.history = Some(Pending::start(&conn.connection, move |host| {
            crate::debug_hold::at("tx-older");
            let side = if query.older {
                "order=desc&before_seq"
            } else {
                "order=asc&after_seq"
            };
            let doc = super::feed::event_page(
                host,
                &query.run,
                query.h,
                &format!("limit={}&{side}={}", query.limit, query.boundary),
            )?;
            let mut prev = query.boundary;
            let rows = doc["items"]
                .as_array()
                .ok_or_else(|| Failure::unreachable("no history"))?;
            if rows.len() > query.limit
                || rows.iter().any(|event| {
                    let seq = event["seq"].as_i64().unwrap_or_default();
                    let invalid = if query.older {
                        seq >= prev
                    } else {
                        seq <= prev
                    };
                    prev = seq;
                    invalid
                })
            {
                return Err(Failure::unreachable("nonprogressing history page"));
            }
            Ok(doc)
        }));
    }
    if let Some(result) = Pending::poll(&mut app.pages.history, conn)
        && let Some(query) = app.pages.edge.take()
        && app.attached_run_id() == Some(query.run.as_str())
    {
        dirty = true;
        match result {
            Ok(doc) => app.install_history(doc, &query),
            Err(e) => {
                if !query.older {
                    app.tail_failed();
                }
                failed(app, conn, &query.run, e);
            }
        }
    }
    if app.pages.lookup.is_none()
        && retry
        && let Some((run, id, h)) = app.input_lookup()
    {
        app.pages.input_id = Some((run.clone(), id.clone(), h));
        app.pages.lookup = Some(Pending::start(&conn.connection, move |host| {
            client::input_states(host, &run, Some(h), 1, None, Some(&id))
        }));
    }
    if let Some(result) = Pending::poll(&mut app.pages.lookup, conn)
        && let Some((run, id, h)) = app.pages.input_id.take()
        && app.attached_run_id() == Some(&run)
    {
        dirty = true;
        match result {
            Ok(page) if app.input_answer(&id, h, &page) => {}
            Ok(_) => failed(
                app,
                conn,
                &run,
                Failure::unreachable("input state unavailable"),
            ),
            Err(e) => failed(app, conn, &run, e),
        }
    }
    if let Some(result) = Pending::poll(&mut app.pages.anchor, conn)
        && let Some(asked) = app.pages.bookmark.take()
        && app.attached_run_id() == Some(&asked.run)
    {
        dirty = true;
        #[cfg(test)]
        seam::at("the answer was taken");
        if let Some(e) = app.anchor_read(&conn.note, &asked, result) {
            failed(app, conn, &asked.run, e);
        }
    }
    dirty |= app.anchor_back(&conn.note);
    if app.pages.anchor.is_none()
        && let Some(bookmark) = app.take_anchor()
    {
        let seq = bookmark.version;
        let run = bookmark.run.clone();
        app.pages.bookmark = Some(bookmark);
        app.pages.anchor = Some(Pending::start(&conn.connection, move |host| {
            // Both bounds are exclusive.
            let only = format!(
                "limit=1&after_seq={}&before_seq={}",
                seq.saturating_sub(1),
                seq + 1
            );
            super::feed::event_page(host, &run, seq as i64, &only)
        }));
    }
    dirty
}

fn failed(app: &mut App, conn: &Conn, id: &str, e: Failure) {
    app.pages.retry = Some(std::time::Instant::now() + std::time::Duration::from_secs(1));
    if e.status == Some(410) || e.code == "CURSOR_EXPIRED" {
        app.note_expired_snapshot(e.snapshot_watermark);
        app.pages.refresh(&conn.connection, id);
    } else {
        app.say(format!("暂不可用：{}", e.message));
    }
}

/// The answer to the exact read is in its channel: the next round takes it.
#[cfg(test)]
pub(super) fn answered(app: &mut App) {
    is_there(app.pages.anchor.as_mut().expect("an exact read"));
}

/// The page of history is in its channel: the next round takes it.
#[cfg(test)]
pub(super) fn history_answered(app: &mut App) {
    is_there(app.pages.history.as_mut().expect("a read of history"));
}

#[cfg(test)]
fn is_there<T>(pending: &mut Pending<T>) {
    let wait = std::time::Duration::from_secs(10);
    let answer = pending.done.recv_timeout(wait).expect("its answer");
    let (tx, done) = mpsc::sync_channel(1);
    tx.send(answer).expect("room for one");
    pending.done = done;
}

#[cfg(test)]
pub(super) fn drain(app: &mut App, conn: &Conn) {
    let start = std::time::Instant::now();
    while app.pages.input.is_some() || app.pages.snapshot.is_some() || app.pages.focus.is_some() {
        poll(app, conn);
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        std::thread::yield_now();
    }
}

/// What comes at a point of a round, on the round's own thread: a test puts it there, once.
#[cfg(test)]
pub(super) mod seam {
    type Due = (&'static str, Box<dyn FnOnce()>);
    thread_local!(static DUE: std::cell::RefCell<Option<Due>> = const { std::cell::RefCell::new(None) });

    pub(in crate::tui) fn put(point: &'static str, then: Box<dyn FnOnce()>) {
        DUE.set(Some((point, then)));
    }

    pub(super) fn at(point: &str) {
        if let Some((_, then)) = DUE.with_borrow_mut(|due| due.take_if(|due| due.0 == point)) {
            then();
        }
    }
}

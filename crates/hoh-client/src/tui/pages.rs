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
}

impl Reads {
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
    let mut dirty = false;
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

#[cfg(test)]
pub(super) fn drain(app: &mut App, conn: &Conn) {
    let start = std::time::Instant::now();
    while app.pages.input.is_some() || app.pages.snapshot.is_some() {
        poll(app, conn);
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
        std::thread::yield_now();
    }
}

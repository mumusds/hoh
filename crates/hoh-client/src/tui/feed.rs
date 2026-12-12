//! Occupancy of the link's decoded event queue, including public payloads.
use super::Got;
use super::{Connection, Failure, HostInfo, inputs_page_limit};
use crate::client::{call, encode, transport};
use hoh_core::persistence::InputsPage;
use serde_json::Value;
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, AtomicI64, Ordering},
    mpsc,
};

#[derive(Default)]
pub(super) struct Budget {
    state: Mutex<(usize, usize, bool)>,
    high: Mutex<(usize, usize)>,
    freed: Condvar,
    closed: AtomicBool,
    pub(super) applied: AtomicI64,
    pub(super) first_paint: AtomicBool,
    pub(super) caught: AtomicBool,
}

pub(super) fn size(value: &serde_json::Value) -> usize {
    use serde_json::Value;
    std::mem::size_of::<Value>()
        + match value {
            Value::String(s) => s.capacity(),
            Value::Array(items) => items.iter().map(size).sum(),
            Value::Object(map) => map.iter().map(|(k, v)| 64 + k.capacity() + size(v)).sum(),
            _ => 0,
        }
}

fn charge(got: &Got) -> usize {
    std::mem::size_of::<Got>()
        + match got {
            Got::Event(v) => size(v),
            Got::Conflict(s) | Got::Unreadable(s) | Got::Unavailable(s) => s.capacity(),
            Got::Window(w) => w.bytes(),
            _ => 0,
        }
}

impl Budget {
    #[cfg(test)]
    pub(super) fn observed(&self) -> (usize, usize, bool) {
        *self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub(super) fn release(&self, got: &Got) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.0 = state.0.saturating_sub(1);
        state.1 = state.1.saturating_sub(charge(got));
        // The waiter may run only after the lock is released. In between the
        // queue is no longer backpressured by the item we just removed.
        state.2 = false;
        self.freed.notify_one();
    }
    pub(super) fn close(&self) {
        let _state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.closed.store(true, Ordering::Release);
        self.freed.notify_all();
    }
    #[cfg(debug_assertions)]
    pub(super) fn counters(&self) -> [usize; 4] {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let peak = self
            .high
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        [state.0, state.1, peak.0, peak.1]
    }
}

pub(super) struct Sender(pub(super) mpsc::Sender<Got>, pub(super) Arc<Budget>);
impl Sender {
    pub(super) fn send(&self, got: Got) -> Result<(), ()> {
        let bytes = charge(&got);
        let mut state = self
            .1
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while !self.1.closed.load(Ordering::Acquire)
            && state.0 > 0
            && (state.0 >= 64 || state.1 + bytes > 256 * 1024)
        {
            state.2 = true;
            state = self
                .1
                .freed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        if self.1.closed.load(Ordering::Acquire) {
            return Err(());
        }
        state.2 = false;
        state.0 += 1;
        state.1 += bytes;
        let mut peak = self
            .1
            .high
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        peak.0 = peak.0.max(state.0);
        peak.1 = peak.1.max(state.1);
        drop(peak);
        drop(state);
        self.0.send(got).map_err(|_| ())
    }
}

/// A pinned read. Never infer a Run offset from the project watermark.
pub(super) fn event_page(
    host: &HostInfo,
    run: &str,
    h: i64,
    query: &str,
) -> Result<Value, Failure> {
    let path = format!("/v1/runs/{}/events?watermark={h}&{query}", encode(run));
    let reply = call(host, "GET", &path, None).map_err(|e| Failure::unreachable(e.to_string()))?;
    let doc = reply.json();
    if reply.status != 200 {
        return Err(Failure {
            status: Some(reply.status),
            snapshot_watermark: doc["snapshot_watermark"].as_i64(),
            ..Failure::new(
                doc["code"].as_str().unwrap_or("ERROR"),
                format!("events HTTP {}", reply.status),
                69,
            )
        });
    }
    let bad = || Failure::unreachable("invalid Event page");
    let items = doc["items"].as_array().ok_or_else(bad)?;
    if doc["watermark"] != h
        || items.len() > 500
        || items
            .iter()
            .any(|e| e["run_id"] != run || e["seq"].as_i64().is_none_or(|seq| seq <= 0 || seq > h))
        || (reply.body.len() > 256 * 1024 && (items.len() != 1 || doc["oversize"] != true))
        || !(doc["next_cursor"].is_string() || doc["next_cursor"].is_null())
    {
        return Err(bad());
    }
    Ok(doc)
}

#[derive(Debug)]
pub(super) struct Window {
    pub(super) snapshot: Value,
    pub(super) events: Vec<Value>,
    pub(super) mode: Option<Value>,
    pub(super) inputs: Option<(usize, InputsPage)>,
}

impl Window {
    fn bytes(&self) -> usize {
        size(&self.snapshot)
            + self.events.iter().map(size).sum::<usize>()
            + self.mode.as_ref().map_or(0, size)
            + self.inputs.as_ref().map_or(0, |(_, p)| {
                p.items.len() * std::mem::size_of::<hoh_core::persistence::InputStateItem>()
                    + serde_json::to_vec(p).map_or(0, |v| v.len())
            })
    }
}

fn tail(host: &HostInfo, run: &str, snapshot: &Value, h: i64) -> Result<Window, Failure> {
    let mut events = Vec::new();
    let mut next: Option<String> = None;
    let mut bytes = 0;
    loop {
        let mut query = "order=desc&limit=100".to_owned();
        if let Some(cursor) = next.take() {
            query.push_str(&format!("&cursor={}", encode(&cursor)));
        }
        let mut page = event_page(host, run, h, &query)?;
        let rows = page["items"]
            .as_array_mut()
            .ok_or_else(|| Failure::unreachable("no events"))?;
        let empty = rows.is_empty();
        for event in rows.drain(..) {
            if events
                .last()
                .is_some_and(|e: &Value| e["seq"].as_i64() <= event["seq"].as_i64())
            {
                return Err(Failure::unreachable("nonprogressing Event page"));
            }
            bytes += size(&event);
            events.push(event);
        }
        next = page["next_cursor"].as_str().map(str::to_owned);
        if empty
            || events.len() >= super::viewport_rows()
            || next.is_none()
            || bytes >= 4 * 1024 * 1024
        {
            break;
        }
    }
    events.reverse();
    let mode = event_page(
        host,
        run,
        h,
        "order=desc&limit=1&kinds=run.mode_changed,run.mode_change_pending",
    )?["items"]
        .get(0)
        .cloned();
    let reference = &snapshot["projection"]["ui"]["input_states"][0];
    let inputs = if reference.is_object() {
        if reference["run_id"] != run || reference["watermark"] != h {
            return Err(Failure::unreachable("inconsistent input page reference"));
        }
        let limit = inputs_page_limit(reference["limit"].as_u64().unwrap_or(100) as usize);
        let page = crate::client::inputs_page(host, run, Some(h), limit, None)?;
        if page.watermark != h {
            return Err(Failure::unreachable("inconsistent inputs watermark"));
        }
        Some((limit, page))
    } else {
        None
    };
    Ok(Window {
        snapshot: Value::Null,
        events,
        mode,
        inputs,
    })
}

/// Start from the snapshot even on the first reconnect. A rebuild is visible and
/// retried at that same H. Only generation expiry or rebase replaces the snapshot.
pub(super) fn bootstrap(
    connection: &Connection,
    run: &str,
    mut snapshot: Option<Value>,
    send: &Sender,
    stop: &AtomicBool,
) -> Option<i64> {
    let mut notified = false;
    while !stop.load(Ordering::Acquire) && connection.refused().is_none() {
        if snapshot.is_none() {
            match crate::client::get_run(&connection.host(), run) {
                Ok(Some(v)) => snapshot = Some(v),
                _ => {
                    send.send(Got::Unavailable("getRun unavailable".to_owned()))
                        .ok()?;
                    return None;
                }
            }
        }
        let value = snapshot.as_ref()?;
        let h = value["watermark"].as_i64().unwrap_or_default();
        if h < 0 || value["run_id"] != run || !value["watermark"].is_i64() {
            send.send(Got::Unavailable("invalid getRun".to_owned()))
                .ok()?;
            return None;
        }
        match tail(&connection.host(), run, value, h) {
            Ok(mut window) if h > 0 => {
                let mut trace = super::received_trace();
                for event in &window.events {
                    transport(&format!("paged {}", event["seq"]));
                    if let Some(file) = trace.as_mut() {
                        use std::io::Write as _;
                        let _ = writeln!(file, "{}", event["seq"]);
                    }
                }
                window.snapshot = snapshot.take()?;

                send.send(Got::Window(Box::new(window))).ok()?;
                return Some(h);
            }
            Ok(_) => {
                // A fixture can have a Run without a positive project seq. There is no
                // valid SSE cursor yet. Wait for a real watermark before resnapshotting.
                loop {
                    if stop.load(Ordering::Acquire) || connection.refused().is_some() {
                        return None;
                    }
                    if let Ok(page) = call(
                        &connection.host(),
                        "GET",
                        "/v1/project/events?order=desc&limit=1",
                        None,
                    ) && page.status == 200
                        && page.json()["watermark"].as_i64().is_some_and(|h| h > 0)
                    {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
                snapshot = None;
            }
            Err(e) if e.status == Some(410) => {
                send.send(Got::Expired(e.snapshot_watermark)).ok()?;
                snapshot = None;
            }
            Err(e) => {
                if !notified {
                    send.send(Got::Unavailable(format!("{} {}", e.code, e.message)))
                        .ok()?;
                    notified = true;
                }
                if e.status != Some(503) {
                    return None;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    None
}

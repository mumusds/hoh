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
    read_events(
        &|path| call(host, "GET", path, None).map_err(|e| Failure::unreachable(e.to_string())),
        run,
        h,
        query,
    )
}

type Get<'a> = dyn Fn(&str) -> Result<crate::client::Reply, Failure> + 'a;

fn read_events(get: &Get<'_>, run: &str, h: i64, query: &str) -> Result<Value, Failure> {
    let path = format!("/v1/runs/{}/events?watermark={h}&{query}", encode(run));
    let reply = get(&path)?;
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
    pub(super) older: bool,
    pub(super) bindings: Vec<Binding>,
    pub(super) mode: Option<Value>,
    pub(super) inputs: Option<(usize, InputsPage)>,
}

impl Window {
    fn bytes(&self) -> usize {
        size(&self.snapshot)
            + self
                .bindings
                .iter()
                .map(|b| {
                    std::mem::size_of::<Binding>()
                        + b.id.capacity()
                        + b.role.capacity()
                        + b.session.as_ref().map_or(0, String::capacity)
                        + b.state.capacity()
                })
                .sum::<usize>()
            + self.events.iter().map(size).sum::<usize>()
            + self.mode.as_ref().map_or(0, size)
            + self.inputs.as_ref().map_or(0, |(_, p)| {
                p.items.len() * std::mem::size_of::<hoh_core::persistence::InputStateItem>()
                    + serde_json::to_vec(p).map_or(0, |v| v.len())
            })
    }
}

/// At H the lifecycle event carries the state, and the public Attempt descriptor
/// supplies the role and binding epoch. A reused session alone is not an identity.
#[derive(Debug)]
pub(super) struct Binding {
    pub(super) id: String,
    pub(super) role: String,
    pub(super) epoch: i64,
    pub(super) session: Option<String>,
    pub(super) state: String,
    pub(super) seq: i64,
}

fn active_attempts(
    get: &Get<'_>,
    run: &str,
    snapshot: &Value,
    h: i64,
) -> Result<Vec<Binding>, Failure> {
    let projection = &snapshot["projection"];
    let Some(team) = projection["team"].as_array().filter(|t| !t.is_empty()) else {
        return Ok(Vec::new());
    };
    let mut searching = projection["active_roles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<std::collections::BTreeSet<_>>();
    let mut bindings = Vec::new();
    let lifecycle = "order=desc&kinds=attempt.created,attempt.moved,attempt.ended";
    let mut cursor = None::<String>;
    // Only retain the current frontier. Beyond page one verify each candidate's
    // latest transition independently, so a terminal transition in an earlier page
    // cannot turn an old creation back into an active attempt.
    // Two 100-row lifecycle pages per bootstrap. This covers a transition
    // split at a page boundary while bounding both startup work (R3/R14)
    // and retained bindings (at most 200 of the 1000 descriptors, R2).
    const LIFECYCLE_PAGES: usize = 2;
    for _ in 0..LIFECYCLE_PAGES {
        let mut query = format!("{lifecycle}&limit=100");
        if let Some(c) = &cursor {
            query.push_str(&format!("&cursor={}", encode(c)));
        }
        let page = read_events(get, run, h, &query)?;
        let mut seen = std::collections::BTreeSet::new();
        for event in page["items"].as_array().into_iter().flatten() {
            let payload = &event["payload"];
            let Some(id) = payload["attempt_id"].as_str() else {
                continue;
            };
            if !seen.insert(id) || event["kind"] == "attempt.ended" {
                continue;
            }
            let Some(state) = payload["to"]
                .as_str()
                .or_else(|| payload["state"].as_str())
                .filter(|s| matches!(*s, "PREPARED" | "STARTING" | "RUNNING"))
            else {
                continue;
            };
            if cursor.is_some() {
                let check = read_events(
                    get,
                    run,
                    h,
                    &format!("{lifecycle}&limit=1&attempt_id={}", encode(id)),
                )?;
                if check["items"][0]["seq"] != event["seq"] {
                    continue;
                }
            }
            // Before the first Agent event the identity is available only
            // on the Iteration layer. Keep the exact attempt and H across layers.
            let path = format!(
                "/v1/runs/{}/timeline?order=desc&limit=1&watermark={h}&attempt_id={}",
                encode(run),
                encode(id)
            );
            let response = get(&path)?;
            let doc = response.json();
            if response.status != 200 || doc["watermark"] != h {
                return Err(Failure {
                    status: Some(response.status),
                    ..Failure::unreachable("attempt binding unavailable")
                });
            }
            let row = &doc["items"][0];
            // A session can be shared by several attempts. Without an exact
            // T row there is no proof of the role/epoch for this active id.
            if row.is_null() {
                continue;
            }
            if row["attempt_id"] != id || row["run_id"] != run {
                return Err(Failure::unreachable("attempt binding mismatch"));
            }
            let (Some(role), Some(epoch)) = (row["role"].as_str(), row["role_epoch"].as_i64())
            else {
                continue;
            };
            let session = row["session_id"].as_str();
            let mut matches = team.iter().filter(|m| {
                m["removed"] != true
                    && m["role"] == role
                    && m["role_epoch"] == epoch
                    && session.is_none_or(|s| m["session_id"].as_str().is_none_or(|v| v == s))
            });
            let Some(member) = matches.next() else {
                continue;
            };
            if matches.next().is_some() {
                continue;
            }
            if state == "RUNNING" {
                searching.remove(role);
            }
            bindings.push(Binding {
                id: id.into(),
                role: role.into(),
                epoch,
                session: session
                    .or_else(|| member["session_id"].as_str())
                    .map(str::to_owned),
                state: state.into(),
                seq: event["seq"].as_i64().unwrap_or_default(),
            });
        }
        if searching.is_empty() {
            break;
        }
        let Some(next) = page["next_cursor"].as_str() else {
            break;
        };
        if cursor.as_deref() == Some(next) {
            return Err(Failure::unreachable("attempt frontier stalled"));
        }
        cursor = Some(next.into());
    }
    // A prepared attempt cannot stand in for an unresolved RUNNING role.
    bindings.retain(|b| !searching.contains(b.role.as_str()));
    Ok(bindings)
}

fn tail(get: &Get<'_>, run: &str, snapshot: &Value, h: i64) -> Result<Window, Failure> {
    let mut events = Vec::new();
    let mut next: Option<String> = None;
    let mut bytes = 0;
    loop {
        let mut query = "order=desc&limit=100".to_owned();
        if let Some(cursor) = next.take() {
            query.push_str(&format!("&cursor={}", encode(&cursor)));
        }
        let mut page = read_events(get, run, h, &query)?;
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
    let mode = read_events(
        get,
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
        let page = crate::client::read_inputs(get, run, Some(h), limit, None, None)?;
        if page.watermark != h {
            return Err(Failure::unreachable("inconsistent inputs watermark"));
        }
        Some((limit, page))
    } else {
        None
    };
    Ok(Window {
        snapshot: Value::Null,
        older: next.is_some(),
        bindings: active_attempts(get, run, snapshot, h)?,
        events,
        mode,
        inputs,
    })
}

/// How reading the window ended ([`bootstrap`]): at the H its window was installed at; or why none was.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Boot {
    At(i64),
    /// Stopped, the connection changed, a 403, or the link closed: the reader ends.
    Ended,
    /// A page got no answer and the host was not found again: the host is looked for again before the window is read
    /// once more, as a stream that got no answer is (REQ-005 behaviour 3, ADR-021 decision 10).
    Unanswered,
}

/// Start from the snapshot even on the first reconnect. A rebuild is visible and
/// retried at that same H. Only generation expiry or rebase replaces the snapshot.
pub(super) fn bootstrap(
    connection: &Connection,
    run: &str,
    snapshot: Option<Value>,
    send: &Sender,
    stop: &AtomicBool,
    generation: u64,
) -> Boot {
    read_window(connection, run, snapshot, send, stop, generation).unwrap_or(Boot::Ended)
}

/// [`bootstrap`]'s read; `None` once the link closed under it.
fn read_window(
    connection: &Connection,
    run: &str,
    mut snapshot: Option<Value>,
    send: &Sender,
    stop: &AtomicBool,
    generation: u64,
) -> Option<Boot> {
    // A dead socket during E/T/I has the same one rediscovery as a shell GET.
    // Keep its exact query and H. A reply (including 403) is never a lost socket.
    let current = || !stop.load(Ordering::Acquire) && connection.generation() == generation;
    let get =
        |path: &str| super::get_from_while(connection, path, current).map_err(Failure::unreachable);
    let mut notified = false;
    while current() && connection.refused().is_none() {
        if snapshot.is_none() {
            match get(&format!("/v1/runs/{}", encode(run))) {
                Ok(reply) if reply.status == 200 => snapshot = Some(reply.json()),
                Ok(reply) if reply.status == 503 => {
                    if !notified {
                        send.send(Got::Unavailable("getRun HTTP 503".to_owned()))
                            .ok()?;
                        notified = true;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    continue;
                }
                // A getRun that got no answer is looked for again before it is read once more; any other answer ends.
                Err(_) if current() && connection.refused().is_none() => {
                    send.send(Got::Unavailable("getRun unavailable".to_owned()))
                        .ok()?;
                    return Some(Boot::Unanswered);
                }
                _ => {
                    send.send(Got::Unavailable("getRun unavailable".to_owned()))
                        .ok()?;
                    return Some(Boot::Ended);
                }
            }
        }
        let value = snapshot.as_ref()?;
        let h = value["watermark"].as_i64().unwrap_or_default();
        if h < 0 || value["run_id"] != run || !value["watermark"].is_i64() {
            send.send(Got::Unavailable("invalid getRun".to_owned()))
                .ok()?;
            return Some(Boot::Ended);
        }
        match tail(&get, run, value, h) {
            // A 403 itself advances the generation. Report this refusal on
            // its own link, then end without retrying or installing a window.
            Err(e) if e.status == Some(403) => {
                send.send(Got::Unavailable(format!("{} {}", e.code, e.message)))
                    .ok()?;
                return Some(Boot::Ended);
            }
            _ if !current() => return Some(Boot::Ended),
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
                return Some(Boot::At(h));
            }
            Ok(_) => {
                // A fixture can have a Run without a positive project seq. There is no
                // valid SSE cursor yet. Wait for a real watermark before resnapshotting.
                loop {
                    if !current() || connection.refused().is_some() {
                        return Some(Boot::Ended);
                    }
                    if let Ok(page) = get("/v1/project/events?order=desc&limit=1")
                        && page.status == 200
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
                    // No answer and no host found again: the caller looks for the host before reading once more
                    // (the reason was said). A stale or changed connection, or a stop, ends the reader.
                    return Some(if current() && connection.refused().is_none() {
                        Boot::Unanswered
                    } else {
                        Boot::Ended
                    });
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    Some(Boot::Ended)
}

//! The pure parts of the M4 release measurement's load (docs/adr/ADR-042.md decision 2): the `m4_measure agent`'s
//! native Claude stream-json lines and their marker, the absolute-time pacing on CLOCK_MONOTONIC, the driver's HTTP/1.1
//! chunked and SSE decoding, the host.log `sse.stream_ended` lines and the driver's self-report. The example
//! `m4_measure` uses it as a module; crates/hoh-app/tests/m4measure.rs includes the same file by path, so its tests
//! run in the integration target.

use serde_json::{Value, json};
use std::io::{self, Write};

/// The marker of one load line: `m4s:<k>:<emit_mono_ns>`, within the first [`MARKER_WINDOW`] bytes of its public text.
pub const MARKER: &str = "m4s:";
pub const MARKER_WINDOW: usize = 64;
/// The public text a tool call carries is `command: <command>` (hoh-agents public_arguments).
const COMMAND_PREFIX: &str = "command: ";

/// CLOCK_MONOTONIC now, in nanoseconds (the same clock in every process of one boot and time namespace).
pub fn mono_ns() -> i64 {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    now.tv_sec * 1_000_000_000 + now.tv_nsec
}

/// Sleep until CLOCK_MONOTONIC reaches `deadline_ns` (clock_nanosleep with TIMER_ABSTIME): no drift accumulates.
pub fn sleep_until(deadline_ns: i64) -> io::Result<()> {
    let request = rustix::time::Timespec {
        tv_sec: deadline_ns.div_euclid(1_000_000_000),
        tv_nsec: deadline_ns.rem_euclid(1_000_000_000),
    };
    loop {
        match rustix::thread::clock_nanosleep_absolute(rustix::time::ClockId::Monotonic, &request) {
            Ok(()) => return Ok(()),
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// `m4s:<k>:<emit>` followed by filler to exactly `bytes` bytes (ASCII, one line, no redaction keyword).
pub fn marked_text(k: u64, emit_ns: i64, bytes: usize) -> String {
    let mut text = format!("{MARKER}{k}:{emit_ns} ");
    let filler = b"m4 load filler ";
    let mut i = 0;
    while text.len() < bytes {
        text.push(char::from(filler[i % filler.len()]));
        i += 1;
    }
    text.truncate(bytes);
    text
}

/// What a load line is: line `k` (from 1) cycles tool call, tool result (of line k-1's call), assistant text.
pub fn line_shape(k: u64) -> &'static str {
    match k % 3 {
        1 => "tool_use",
        2 => "tool_result",
        _ => "text",
    }
}

/// Native line `k` of the load, in Claude 2.1.318 stream-json, whose public text is exactly `bytes` bytes with the
/// marker of `(k, emit_ns)` at its start.
pub fn agent_line(k: u64, emit_ns: i64, bytes: usize, session: &str) -> String {
    let uuid = format!("00000000-0000-4000-8000-{k:012}");
    let frame = match line_shape(k) {
        "tool_use" => {
            json!({"type": "assistant", "message": {"model": "claude-opus-5-5", "id": format!("msg_m4_{k}"),
            "type": "message", "role": "assistant", "content": [{"type": "tool_use", "id": format!("toolu_m4_{k}"),
            "name": "Bash", "input": {"command": marked_text(k, emit_ns, bytes.saturating_sub(COMMAND_PREFIX.len()))}}],
            "stop_reason": null}, "parent_tool_use_id": null, "session_id": session, "uuid": uuid})
        }
        "tool_result" => json!({"type": "user", "message": {"role": "user", "content": [{
            "tool_use_id": format!("toolu_m4_{}", k - 1), "type": "tool_result",
            "content": marked_text(k, emit_ns, bytes), "is_error": false}]},
            "parent_tool_use_id": null, "session_id": session, "uuid": uuid}),
        _ => {
            json!({"type": "assistant", "message": {"model": "claude-opus-5-5", "id": format!("msg_m4_{k}"),
            "type": "message", "role": "assistant", "content": [{"type": "text", "text": marked_text(k, emit_ns, bytes)}],
            "stop_reason": null}, "parent_tool_use_id": null, "session_id": session, "uuid": uuid})
        }
    };
    frame.to_string()
}

/// The marker `(k, emit_ns)` within the first [`MARKER_WINDOW`] bytes of `text`, if any.
pub fn parse_marker(text: &str) -> Option<(u64, i64)> {
    let head = &text.as_bytes()[..text.len().min(MARKER_WINDOW)];
    let at = head
        .windows(MARKER.len())
        .position(|w| w == MARKER.as_bytes())?;
    let rest = std::str::from_utf8(&head[at + MARKER.len()..]).ok()?;
    let mut fields = rest.splitn(3, |c: char| c == ':' || c == ' ');
    let k = fields.next()?.parse().ok()?;
    let emit = fields.next()?;
    // The emit field must end before the window does: a cut number is no marker.
    if at + MARKER.len() + rest.find(emit)? + emit.len() >= MARKER_WINDOW
        && text.len() > MARKER_WINDOW
    {
        return None;
    }
    Some((k, emit.parse().ok()?))
}

/// One pacing record of the agent: line `k`, its deadline and the time read just before it was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Emitted {
    pub k: u64,
    pub deadline_ns: i64,
    pub emit_ns: i64,
}

/// Write `count` load lines to `out` at `rate` lines/s on absolute deadlines `start + k * period`: each emit time is
/// read right before its line is written (decision 2's start point), a late line is written at once, none skipped.
pub fn emit_load(
    out: &mut dyn Write,
    rate: u64,
    count: u64,
    bytes: usize,
    session: &str,
) -> io::Result<Vec<Emitted>> {
    if rate == 0 {
        return Err(io::Error::other("rate must be positive"));
    }
    let period = 1_000_000_000 / i64::try_from(rate).map_err(io::Error::other)?;
    let start = mono_ns();
    let mut emitted = Vec::with_capacity(usize::try_from(count).unwrap_or(0));
    for k in 1..=count {
        let deadline = start + i64::try_from(k).map_err(io::Error::other)? * period;
        sleep_until(deadline)?;
        let emit_ns = mono_ns();
        let mut line = agent_line(k, emit_ns, bytes, session);
        line.push('\n');
        out.write_all(line.as_bytes())?;
        out.flush()?;
        emitted.push(Emitted {
            k,
            deadline_ns: deadline,
            emit_ns,
        });
    }
    Ok(emitted)
}

/// The public text the product publishes of a load line (hoh-agents public_stream, Claude mode): a tool call's
/// `command: <command>`, a tool result's content, an assistant text block.
pub fn public_text(line: &Value) -> Option<String> {
    let part = &line["message"]["content"][0];
    match part["type"].as_str()? {
        "tool_use" => Some(format!(
            "{COMMAND_PREFIX}{}",
            part["input"]["command"].as_str()?
        )),
        "tool_result" => part["content"].as_str().map(str::to_owned),
        "text" => part["text"].as_str().map(str::to_owned),
        _ => None,
    }
}

/// HTTP/1.1 chunked transfer decoding, fed in arbitrary pieces.
#[derive(Debug, Default)]
pub struct Chunked {
    buf: Vec<u8>,
    left: Option<usize>,
    pub done: bool,
}

impl Chunked {
    pub fn feed(&mut self, input: &[u8], out: &mut Vec<u8>) -> Result<(), String> {
        self.buf.extend_from_slice(input);
        let mut at = 0;
        while !self.done {
            match self.left {
                None => {
                    let Some(end) = self.buf[at..].windows(2).position(|w| w == b"\r\n") else {
                        break;
                    };
                    let line =
                        std::str::from_utf8(&self.buf[at..at + end]).map_err(|e| e.to_string())?;
                    let size = line.split(';').next().unwrap_or("").trim();
                    let size = usize::from_str_radix(size, 16)
                        .map_err(|e| format!("chunk size {size:?}: {e}"))?;
                    at += end + 2;
                    if size == 0 {
                        self.done = true;
                    } else {
                        self.left = Some(size);
                    }
                }
                Some(size) => {
                    if self.buf.len() - at < size + 2 {
                        break;
                    }
                    out.extend_from_slice(&self.buf[at..at + size]);
                    if &self.buf[at + size..at + size + 2] != b"\r\n" {
                        return Err("chunk not followed by CRLF".to_owned());
                    }
                    at += size + 2;
                    self.left = None;
                }
            }
        }
        self.buf.drain(..at);
        Ok(())
    }
}

/// One server-sent event: its `id` and its `data` lines joined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub id: Option<String>,
    pub data: String,
}

/// text/event-stream decoding: `id:` and `data:` fields, comments (keep-alives) ignored, a blank line ends a frame.
#[derive(Debug, Default)]
pub struct SseParser {
    buf: Vec<u8>,
    id: Option<String>,
    data: Vec<String>,
}

impl SseParser {
    pub fn feed(&mut self, input: &[u8]) -> Result<Vec<Frame>, String> {
        self.buf.extend_from_slice(input);
        let mut frames = Vec::new();
        let mut at = 0;
        while let Some(end) = self.buf[at..].iter().position(|&b| b == b'\n') {
            let mut line = &self.buf[at..at + end];
            at += end + 1;
            if line.last() == Some(&b'\r') {
                line = &line[..line.len() - 1];
            }
            if line.is_empty() {
                if !self.data.is_empty() || self.id.is_some() {
                    frames.push(Frame {
                        id: self.id.take(),
                        data: std::mem::take(&mut self.data).join("\n"),
                    });
                }
                continue;
            }
            let line = std::str::from_utf8(line).map_err(|e| e.to_string())?;
            if line.starts_with(':') {
                continue;
            }
            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "id" => self.id = Some(value.to_owned()),
                "data" => self.data.push(value.to_owned()),
                _ => {}
            }
        }
        self.buf.drain(..at);
        Ok(frames)
    }
}

/// A host.log `sse.stream_ended` line's gauges (crates/hoh-app/src/host/http.rs StreamGauges), if `line` is one.
pub fn stream_ended(line: &str) -> Option<Value> {
    let at = line.find("sse.stream_ended")?;
    let mut out = serde_json::Map::new();
    for pair in line[at + "sse.stream_ended".len()..].split_whitespace() {
        let (key, value) = pair.split_once('=')?;
        out.insert(key.to_owned(), json!(value.parse::<u64>().ok()?));
    }
    for key in [
        "max_pending_items",
        "max_pending_bytes",
        "events_sent",
        "oversized_events",
    ] {
        out.get(key)?;
    }
    Some(Value::Object(out))
}

/// The p95 of decision 2: the `ceil(0.95 * N)`-th (from 1) of the ascending latencies.
pub fn p95(latencies: &[i64]) -> Option<i64> {
    let mut sorted = latencies.to_vec();
    sorted.sort_unstable();
    let rank = (sorted.len() * 95).div_ceil(100);
    rank.checked_sub(1).and_then(|i| sorted.get(i).copied())
}

/// The driver's own verdict of one subscenario row: a cross-check only (derive.py decides; a driver PASS that the
/// collector does not reach is SELF_REPORT_MISMATCH). It never judges more strictly than the collector.
pub fn self_verdict(
    subscenario: &str,
    facts: &Value,
    samples: &[Value],
) -> (&'static str, Option<String>) {
    let fail = |reason: &str| ("FAIL", Some(reason.to_owned()));
    if facts["auth"] != json!({"valid": 200, "missing": 403, "wrong": 403, "host": 403}) {
        return fail("AUTH_SHAPE");
    }
    if subscenario == "sse_conflict" {
        let ok = facts["after"] != facts["last_event_id"]
            && facts["http_status"] == 409
            && facts["code"] == "CONFLICT";
        return if ok { ("PASS", None) } else { fail("CONFLICT") };
    }
    let clock = &facts["clock"];
    if clock["agent_boot_id"].is_null()
        || clock["agent_boot_id"] != clock["driver_boot_id"]
        || clock["agent_time_ns"].is_null()
        || clock["agent_time_ns"] != clock["driver_time_ns"]
    {
        return fail("CLOCK_IDENTITY");
    }
    let mut latencies = Vec::with_capacity(samples.len());
    for s in samples {
        let (Some(emit), Some(receive)) =
            (s["emit_mono_ns"].as_i64(), s["receive_mono_ns"].as_i64())
        else {
            return fail("SAMPLE_INVALID");
        };
        if receive < emit {
            return fail("CLOCK_ORDER");
        }
        latencies.push(receive - emit);
    }
    let seqs = |key: &str| -> Vec<i64> {
        facts[key]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default()
    };
    let (committed, received) = (seqs("committed_seqs"), seqs("received_seqs"));
    let committed_set: std::collections::BTreeSet<i64> = committed.iter().copied().collect();
    let received_set: std::collections::BTreeSet<i64> = received.iter().copied().collect();
    if subscenario == "sse_fast" || subscenario == "sse_slow" {
        let markers: std::collections::BTreeSet<i64> = samples
            .iter()
            .filter_map(|s| s["marker"].as_i64())
            .collect();
        if samples.len() != 10_000 || markers.len() != 10_000 {
            return fail("SAMPLE_COUNT");
        }
    }
    if subscenario == "sse_fast" && p95(&latencies).is_none_or(|p| p > 500_000_000) {
        return fail("LATENCY");
    }
    if committed.len() < 10_000
        || committed_set.len() != committed.len()
        || committed_set != received_set
    {
        return fail("INCOMPLETE_SEQS");
    }
    if received_set.len() != received.len() {
        return fail("DUPLICATE_SEQ");
    }
    match subscenario {
        "sse_fast" => {
            let inputs = facts["inputs"].as_array().cloned().unwrap_or_default();
            let complete = inputs.len() == 100
                && ["accepted_seq", "queued_seq", "rejected_seq"]
                    .iter()
                    .all(|k| {
                        let got: std::collections::BTreeSet<i64> =
                            inputs.iter().filter_map(|i| i[*k].as_i64()).collect();
                        got.len() == 100 && got.is_subset(&received_set)
                    });
            if !complete {
                return fail("INPUT_EVENTS_MISSING");
            }
            if ["tool", "decision", "acceptance"]
                .iter()
                .any(|k| facts["kinds"][*k].as_u64().unwrap_or(0) < 1)
            {
                return fail("KIND_COVERAGE");
            }
        }
        "sse_slow" => {
            let f = |k: &str| facts[k].as_f64().unwrap_or(f64::NAN);
            let paused = f("resumed_mono") - f("paused_mono") >= 30.0
                && f("paused_mono") - f("load_started_mono") >= 10.0;
            let ordered = received.windows(2).all(|w| w[0] < w[1]);
            if !paused || facts["eof"] != false || facts["rst"] != false || !ordered {
                return fail("SLOW_STREAM");
            }
            let n = |k: &str| facts[k].as_u64().unwrap_or(u64::MAX);
            if n("max_pending_items") > 500
                || n("max_pending_bytes") > 1_048_576
                || n("oversized_events") != 0
            {
                return fail("PENDING_BOUND");
            }
        }
        "sse_reconnect" => {
            let marker = facts["marker_at_disconnect"].as_u64().unwrap_or(0);
            if facts["last_seq"].is_null()
                || facts["last_seq"] != facts["last_event_id"]
                || marker == 0
                || marker >= 10_000
            {
                return fail("RECONNECT");
            }
        }
        _ => return fail("SUBSCENARIO_UNKNOWN"),
    }
    ("PASS", None)
}

//! The pure parts of the M4 release measurement's load (docs/adr/ADR-042.md decision 2): the `m4_measure agent`'s
//! native Claude stream-json lines and their marker, the absolute-time pacing on CLOCK_MONOTONIC, the driver's HTTP/1.1
//! chunked and SSE decoding, the host.log `sse.stream_ended` lines and the driver's self-report. The example
//! `m4_measure` uses it as a module; its tests run with the example's (`[[example]] test = true` in hoh-app's
//! Cargo.toml, so `cargo test --workspace` runs them).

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
/// marker of `(k, emit_ns)` at its start. `load`: the run of the load whose native ids the line has ([`load_id`]); none:
/// the one run of the SSE load.
pub fn agent_line(k: u64, emit_ns: i64, bytes: usize, session: &str, load: Option<u16>) -> String {
    let uuid = format!("00000000-{:04}-4000-8000-{k:012}", load.unwrap_or(0));
    let run = load.map_or_else(String::new, |n| format!("{n}_"));
    let frame = match line_shape(k) {
        "tool_use" => {
            json!({"type": "assistant", "message": {"model": "claude-opus-5-5", "id": format!("msg_m4_{run}{k}"),
            "type": "message", "role": "assistant", "content": [{"type": "tool_use", "id": format!("toolu_m4_{run}{k}"),
            "name": "Bash", "input": {"command": marked_text(k, emit_ns, bytes.saturating_sub(COMMAND_PREFIX.len()))}}],
            "stop_reason": null}, "parent_tool_use_id": null, "session_id": session, "uuid": uuid})
        }
        "tool_result" => json!({"type": "user", "message": {"role": "user", "content": [{
            "tool_use_id": format!("toolu_m4_{run}{}", k - 1), "type": "tool_result",
            "content": marked_text(k, emit_ns, bytes), "is_error": false}]},
            "parent_tool_use_id": null, "session_id": session, "uuid": uuid}),
        _ => {
            json!({"type": "assistant", "message": {"model": "claude-opus-5-5", "id": format!("msg_m4_{run}{k}"),
            "type": "message", "role": "assistant", "content": [{"type": "text", "text": marked_text(k, emit_ns, bytes)}],
            "stop_reason": null}, "parent_tool_use_id": null, "session_id": session, "uuid": uuid})
        }
    };
    frame.to_string()
}

/// `--load-id`: 1 to 9999, one a run of the load in a session. The product takes a repeated native id once, so a second run
/// under the first one's ids would show nothing.
pub fn load_id(text: &str) -> Result<u16, String> {
    text.parse()
        .ok()
        .filter(|n| (1..=9999).contains(n))
        .ok_or_else(|| format!("--load-id {text:?}: a number from 1 to 9999"))
}

/// The marker `(k, emit_ns)` within the first [`MARKER_WINDOW`] bytes of `text`, if any.
pub fn parse_marker(text: &str) -> Option<(u64, i64)> {
    let head = &text.as_bytes()[..text.len().min(MARKER_WINDOW)];
    let at = head
        .windows(MARKER.len())
        .position(|w| w == MARKER.as_bytes())?;
    let rest = std::str::from_utf8(&head[at + MARKER.len()..]).ok()?;
    let mut fields = rest.splitn(3, [':', ' ']);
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

/// One pacing record of the agent: line `k`, its deadline, the time read just before it was written and the one after its flush.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Emitted {
    pub k: u64,
    pub deadline_ns: i64,
    pub emit_ns: i64,
    pub flushed_ns: i64,
}

/// Write `count` load lines to `out` at `rate` lines/s on absolute deadlines `start + k * period`: each emit time is
/// read right before its line is written (decision 2's start point), a late line is written at once, none skipped.
pub fn emit_load(
    out: &mut dyn Write,
    rate: u64,
    count: u64,
    bytes: usize,
    session: &str,
    load: Option<u16>,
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
        let mut line = agent_line(k, emit_ns, bytes, session, load);
        line.push('\n');
        out.write_all(line.as_bytes())?;
        out.flush()?;
        emitted.push(Emitted {
            k,
            deadline_ns: deadline,
            emit_ns,
            flushed_ns: mono_ns(),
        });
    }
    Ok(emitted)
}

#[cfg(test)]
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

/// text/event-stream decoding: `id:` (once an event) and `data:` fields, comments (keep-alives) ignored, a blank line ends one.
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
                "id" => {
                    if self.id.replace(value.to_owned()).is_some() {
                        return Err("a second id line in one event".to_owned());
                    }
                }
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

/// The load's markers (ADR-042 decision 2): the reconnect window is LOAD_COUNT/2 +- LOAD_COUNT/10.
const LOAD_COUNT: u64 = 10_000;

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
            // ADR-042 decision 2 (M4T03R23-201): the disconnect lies in the middle of the load, within
            // LOAD_COUNT/10 of its LOAD_COUNT/2-th marker (the driver disconnects at the first marker >= LOAD_COUNT/2).
            let middle = facts["marker_at_disconnect"]
                .as_u64()
                .is_some_and(|m| m.abs_diff(LOAD_COUNT / 2) <= LOAD_COUNT / 10);
            if facts["last_seq"].is_null() || facts["last_seq"] != facts["last_event_id"] || !middle
            {
                return fail("RECONNECT");
            }
        }
        _ => return fail("SUBSCENARIO_UNKNOWN"),
    }
    ("PASS", None)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use serde_json::{Value, json};

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    /// T10S3P1-R-103: the product writes one id an event; a second one leaves the reader no word on which it was.
    #[test]
    fn t10s3a_a_second_id_of_one_event_is_refused() {
        let fed = |text: &str| super::SseParser::default().feed(text.as_bytes());
        assert_eq!(
            fed("id: 7\ndata: {}\n\nid: 8\ndata: {}\n\n").unwrap().len(),
            2
        );
        for text in ["id: 7\nid: 7\n", "id: 7\ndata: {}\nid: 8\n\n"] {
            assert!(fed(text).is_err(), "{text:?}");
        }
    }

    /// ADR-042 decision 1 负载生产者 and decision 2: line k cycles tool call, tool result (of line k-1's call) and
    /// assistant text in native stream-json; its public text is exactly 8192 bytes with `m4s:<k>:<emit>` in its first 64.
    #[test]
    fn m4_agent_lines_carry_the_marker_in_8192_public_bytes() -> R {
        let mut calls = Vec::new();
        for k in 1..=6u64 {
            let emit = 1_000_000_000_000 + i64::try_from(k)? * 10_000_000;
            let line: Value =
                serde_json::from_str(&super::agent_line(k, emit, 8192, "sess-1", None))?;
            assert_eq!(line["session_id"], "sess-1");
            let text = super::public_text(&line).ok_or("no public text")?;
            assert_eq!(text.len(), 8192, "line {k}");
            assert!(
                !text.contains('\n'),
                "one line, so no line-wise redaction can cut it"
            );
            assert_eq!(super::parse_marker(&text), Some((k, emit)), "line {k}");
            let kind = line["message"]["content"][0]["type"]
                .as_str()
                .ok_or("type")?
                .to_owned();
            if kind == "tool_use" {
                calls.push(line["message"]["content"][0]["id"].clone());
            }
            if kind == "tool_result" {
                assert_eq!(
                    Some(&line["message"]["content"][0]["tool_use_id"]),
                    calls.last()
                );
            }
            assert_eq!(
                kind,
                ["tool_use", "tool_result", "text"][usize::try_from((k - 1) % 3)?]
            );
        }
        // A marker cut by the window is no marker; text without one has none.
        assert_eq!(
            super::parse_marker(&format!("{}m4s:7:123", "x".repeat(60))),
            None
        );
        assert_eq!(super::parse_marker("nothing here"), None);
        Ok(())
    }

    /// ADR-042 decision 2 (节拍): absolute CLOCK_MONOTONIC deadlines, every 10 ms at 100/s; each emit time is read after its
    /// deadline and before its line, so the schedule does not drift and no line is skipped.
    #[test]
    fn m4_agent_paces_on_absolute_monotonic_deadlines() -> R {
        let mut out = Vec::new();
        let before = super::mono_ns();
        let emitted = super::emit_load(&mut out, 100, 30, 256, "sess-2", None)?;
        let after = super::mono_ns();
        let lines: Vec<&str> = std::str::from_utf8(&out)?.lines().collect();
        assert_eq!(lines.len(), 30);
        let start = emitted[0].deadline_ns - 10_000_000;
        assert!(start >= before);
        for (i, e) in emitted.iter().enumerate() {
            assert_eq!(e.k, u64::try_from(i)? + 1);
            assert_eq!(
                e.deadline_ns,
                start + i64::try_from(e.k)? * 10_000_000,
                "absolute, not relative, deadlines"
            );
            assert!(
                e.emit_ns >= e.deadline_ns,
                "line {} emitted before its deadline",
                e.k
            );
            let line: Value = serde_json::from_str(lines[i])?;
            let text = super::public_text(&line).ok_or("text")?;
            assert_eq!(super::parse_marker(&text), Some((e.k, e.emit_ns)));
        }
        // 30 lines at 100/s take 300 ms from the start, not 30 x (10 ms + the work of a line).
        assert!(
            after - start >= 300_000_000 && after - start < 600_000_000,
            "{} ns",
            after - start
        );
        Ok(())
    }

    /// The driver's transport (ADR-042 decision 2 传输): chunked transfer decoding and text/event-stream frames, fed in
    /// pieces of any size; keep-alive comments are no frames.
    #[test]
    fn m4_driver_decodes_chunked_sse_in_any_pieces() -> R {
        let body = "id: 5\ndata: {\"seq\":5}\n\n: keep-alive\n\nid: 6\ndata: {\"seq\":6}\n\n";
        let mut wire = Vec::new();
        for piece in body.as_bytes().chunks(7) {
            wire.extend_from_slice(format!("{:x};ext=1\r\n", piece.len()).as_bytes());
            wire.extend_from_slice(piece);
            wire.extend_from_slice(b"\r\n");
        }
        wire.extend_from_slice(b"0\r\n\r\n");
        for split in [1, 3, 64, wire.len()] {
            let (mut chunked, mut sse, mut frames) = (
                super::Chunked::default(),
                super::SseParser::default(),
                Vec::new(),
            );
            for piece in wire.chunks(split) {
                let mut decoded = Vec::new();
                chunked.feed(piece, &mut decoded)?;
                frames.extend(sse.feed(&decoded)?);
            }
            assert!(chunked.done, "split {split}");
            let got: Vec<(Option<&str>, &str)> = frames
                .iter()
                .map(|f| (f.id.as_deref(), f.data.as_str()))
                .collect();
            assert_eq!(
                got,
                [(Some("5"), "{\"seq\":5}"), (Some("6"), "{\"seq\":6}")],
                "split {split}"
            );
        }
        assert!(
            super::Chunked::default()
                .feed(b"zz\r\n", &mut Vec::new())
                .is_err()
        );
        Ok(())
    }

    /// ADR-042 decision 2 (sse_slow): the host.log line of one ended stream is read whole; other lines are none.
    #[test]
    fn m4_driver_reads_stream_ended_lines() {
        let line = "2026-11-29T10:00:00Z hoh host: sse.stream_ended max_pending_items=500 max_pending_bytes=1048576 \
                    events_sent=10234 oversized_events=0";
        assert_eq!(
            super::stream_ended(line),
            Some(
                json!({"max_pending_items": 500, "max_pending_bytes": 1_048_576, "events_sent": 10234,
                        "oversized_events": 0})
            )
        );
        assert_eq!(
            super::stream_ended("sse.stream_ended max_pending_items=1"),
            None
        );
        assert_eq!(super::stream_ended("host started"), None);
    }

    fn sse_facts(n: i64) -> (Value, Vec<Value>) {
        let seqs: Vec<i64> = (101..=100 + n).collect();
        let samples: Vec<Value> = (1..=10_000i64)
            .map(|k| json!({"seq": 100 + k, "marker": k, "emit_mono_ns": k * 10, "receive_mono_ns": k * 10 + 400_000_000}))
            .collect();
        let inputs: Vec<Value> = (0..100i64)
            .map(|i| json!({"accepted_seq": 20_000 + 3 * i, "queued_seq": 20_001 + 3 * i, "rejected_seq": 20_002 + 3 * i}))
            .collect();
        let facts = json!({"auth": {"valid": 200, "missing": 403, "wrong": 403, "host": 403},
            "clock": {"agent_boot_id": "b", "driver_boot_id": "b", "agent_time_ns": "time:[1]", "driver_time_ns": "time:[1]"},
            "committed_seqs": seqs, "received_seqs": seqs, "inputs": inputs,
            "kinds": {"tool": 10_000, "decision": 3, "acceptance": 1}});
        (facts, samples)
    }

    /// ADR-042 decision 2 (M4T03R23-201): the reconnect disconnects in the middle of the load, at a marker within
    /// count/10 of count/2 (4000..=6000 of 10000); a disconnect at the first or the last marker is no such reconnect.
    #[test]
    fn m4_reconnect_disconnects_around_the_middle_of_the_load() {
        let (mut facts, samples) = sse_facts(20_300);
        facts["last_seq"] = json!(10_100);
        facts["last_event_id"] = json!(10_100);
        for marker in [5000u64, 4000, 6000, 5001] {
            facts["marker_at_disconnect"] = json!(marker);
            assert_eq!(
                super::self_verdict("sse_reconnect", &facts, &samples),
                ("PASS", None),
                "marker {marker}"
            );
        }
        for marker in [0u64, 1, 3999, 6001, 9999, 10_000] {
            facts["marker_at_disconnect"] = json!(marker);
            assert_eq!(
                super::self_verdict("sse_reconnect", &facts, &samples)
                    .1
                    .as_deref(),
                Some("RECONNECT"),
                "marker {marker}"
            );
        }
    }

    /// The driver's self-report (ADR-042 decision 2, M4T03R-209) never passes what the collector fails: the latency
    /// bound, completeness against the replay, the inputs' three events, the kinds, the clock and the auth shape.
    #[test]
    fn m4_driver_self_report_fails_closed() {
        let (facts, samples) = sse_facts(20_300);
        assert_eq!(
            super::self_verdict("sse_fast", &facts, &samples),
            ("PASS", None)
        );
        let fail =
            |facts: &Value, samples: &[Value]| super::self_verdict("sse_fast", facts, samples).1;
        let mut slow = samples.clone();
        for s in slow.iter_mut().take(600) {
            s["receive_mono_ns"] = json!(s["emit_mono_ns"].as_i64().unwrap_or(0) + 600_000_000);
        }
        assert_eq!(fail(&facts, &slow).as_deref(), Some("LATENCY"));
        let mut order = samples.clone();
        order[0]["receive_mono_ns"] = json!(0);
        assert_eq!(fail(&facts, &order).as_deref(), Some("CLOCK_ORDER"));
        let mut gap = facts.clone();
        gap["received_seqs"].as_array_mut().map(Vec::pop);
        assert_eq!(fail(&gap, &samples).as_deref(), Some("INCOMPLETE_SEQS"));
        let mut lost = facts.clone();
        lost["inputs"][7]["rejected_seq"] = Value::Null;
        assert_eq!(
            fail(&lost, &samples).as_deref(),
            Some("INPUT_EVENTS_MISSING")
        );
        let mut kinds = facts.clone();
        kinds["kinds"]["acceptance"] = json!(0);
        assert_eq!(fail(&kinds, &samples).as_deref(), Some("KIND_COVERAGE"));
        let mut clock = facts.clone();
        clock["clock"]["agent_time_ns"] = json!("time:[2]");
        assert_eq!(fail(&clock, &samples).as_deref(), Some("CLOCK_IDENTITY"));
        let mut auth = facts.clone();
        auth["auth"]["host"] = json!(200);
        assert_eq!(fail(&auth, &samples).as_deref(), Some("AUTH_SHAPE"));
        assert_eq!(
            fail(&facts, &samples[..9_999]).as_deref(),
            Some("SAMPLE_COUNT")
        );
        let conflict = json!({"auth": facts["auth"], "after": 7, "last_event_id": 9, "http_status": 409, "code": "CONFLICT"});
        assert_eq!(
            super::self_verdict("sse_conflict", &conflict, &[]),
            ("PASS", None)
        );
        assert_eq!(super::p95(&(1..=20).collect::<Vec<i64>>()), Some(19));
    }
}

//! The driver's part of `m4_measure replay --dir D` (DC-T10S2B-OBS r6 A1.1 (b), A1.3 (b), B6, B9, Amendment 3 C2,
//! Amendment 4 C5): the driver's section re-run, by the driver's own code, over the calls it recorded.
//!
//! It reads the driver's write-out in D (`driver-calls.jsonl`, `driver-pty.bin`), the plan file the section read
//! (`driver-plan.json`) and the live journal (`driver.jsonl`). The reader thread (`tui::reader`) runs over its records
//! and the PTY-out capture; what it sends is the channel the main thread's receives take their chunks from, in their
//! order; then `Section::run` runs over the main thread's records from the recorded starting state. A kind or argument
//! mismatch (a write's offset or length, the window size and its place in the stream, a receive's timeout, a file's
//! name, a clock read's position), a missing or an unconsumed record is a DIVERGENCE naming the record.
//!
//! The starting state (B9): the main thread's first record in the section is `start`; its journal seq is the count of
//! the lifecycle lines before it, its bound and settle times are the sealed `plan` line's (`start_state`); the plan
//! file is the one of its digest (`plan_digest`).
//!
//! The live journal is compared as the proxy's is (proxy_replay.rs `compare`): `journal_framing`, `journal_seq`, then
//! each line of the section equal to the replay's (`line_differs`, `unreplayed_line`), each line outside it one of
//! [`MAIN_KINDS`] (`foreign_line`) and equal to the bytes its record carries (`unrecorded_line`), the exit line the end
//! record's, every line present (`missing_line`). Only verified lines are published, and none by an INVALID replay
//! (Amendment 5 C7.5); a file of the driver's missing while another is there is `driver_incomplete`.
//!
//! The metamorphic check (B6): the PTY-out prefix the main thread consumed (0 to what it had parsed at the hangup; the
//! unconsumed tail is outside it), cut at each resize's offset, is parsed in the recorded chunks, each segment between
//! two resizes whole, and each recorded chunk split at a seeded interior offset; the ordered frame ends (their offset,
//! size and a digest of every cell and the cursor) must be equal. Never journal lines.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

use crate::proxy::json_strings;
use crate::proxy_env::{BASE, Scan};
use crate::proxy_replay::{
    Calls, Lifecycle, Mix, Sealed, by_thread, compare, default_seed, digest, place, read_calls,
    slice, split, withhold,
};
use crate::screen::{Screen, Size};
use crate::tui::{Section, reader};
use crate::tui_env::{
    CALLS, Chunk, Decoder, Event, JOURNAL, LINE_FIELDS, MAIN, PLAN, PTY, PTY_NAME, READER, Replay,
};

/// The driver's journal kinds outside its replayed section (Amendment 3 C2.3): a closed list, each with the line of
/// tui.rs that writes it (`Driver::line`, the exit line by `append_line`, sealed in the end record first). `stop` and
/// `hangup` are lifecycle lines only of a driver that failed before the release (no `start` record); after it they are
/// the section's.
pub const MAIN_KINDS: [(&str, &str); 8] = [
    ("begin", "tui.rs:1360"),
    ("plan", "tui.rs:1366"),
    ("proxy", "tui.rs:1490"),
    ("stop", "tui.rs:1381"),
    ("hangup", "tui.rs:1382"),
    ("tui_exit", "tui.rs:1516"),
    ("proxy_exit", "tui.rs:1527"),
    ("exit", "tui.rs:1401"),
];
const SCHEMA: &str = "m4_measure.driver_replay/1";
/// Of them, the kinds only a driver that never got its release writes itself.
const UNRELEASED: [&str; 2] = ["stop", "hangup"];

/// The files whose presence makes a directory a driver's run (C7.5): its replay's inputs and what it wrote before them.
const ARTIFACTS: [&str; 6] = [PLAN, CALLS, PTY, JOURNAL, "ready.json", "tui.json"];

/// The replay of the driver's write-out in `dir`: replay.json's `driver`; None when `dir` holds no file of a driver's.
/// One of the replay's inputs missing while another file of the driver's is there is INVALID `driver_incomplete`, never
/// a skipped replay (C7.5).
pub fn replay(dir: &Path, seed: Option<u64>) -> Option<Value> {
    if !ARTIFACTS.iter().any(|name| dir.join(name).exists()) {
        return None;
    }
    let mut missing = Vec::new();
    let mut read = |name: &str| {
        std::fs::read(dir.join(name)).unwrap_or_else(|e| {
            missing.push(format!("driver_incomplete: {name}: {}", e.kind()));
            Vec::new()
        })
    };
    let (calls, pty, plan, live) = (read(CALLS), read(PTY), read(PLAN), read(JOURNAL));
    if missing.is_empty() {
        return Some(replay_buffers(&calls, &pty, &plan, &live, seed, None, true).0);
    }
    let mut report = json!({
        "schema": SCHEMA,
        "verdict": {"valid": false, "problems": missing, "divergences": [], "journal_equal": false,
                    "journal_problems": []},
        "metamorphic": {"seed": seed.unwrap_or_else(|| default_seed(&calls)), "differences": []},
        "capture": Value::Null,
    });
    withhold(&mut report);
    Some(report)
}

/// The driver's dry replay (Amendment 3 C1.3): this replay's code over the masked buffers in memory, before any file is
/// written, the decoders' values scanned by `scan`: (the report, the journal it publishes). The journal is due no exit
/// line yet.
pub fn dry(calls: &[u8], pty: &[u8], plan: &[u8], live: &[u8], scan: &Scan) -> (Value, Vec<u8>) {
    replay_buffers(calls, pty, plan, live, None, Some(scan), false)
}

/// The lifecycle lines' facts the starting state must agree with: what is wrong with the `start` record.
fn start_state(recs: &[Value], plan: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let Some((at, start)) = recs.iter().enumerate().find(|(_, r)| r["k"] == "start") else {
        return out;
    };
    let before: Vec<&Value> = recs[..at].iter().filter(|r| r["k"] == "line").collect();
    if start["j"].as_u64() != Some(before.len() as u64) {
        out.push(format!(
            "start_state: the log seq {} at the release, {} line(s) before it",
            start["j"],
            before.len()
        ));
    }
    let line = before
        .iter()
        .find(|r| r["jk"] == "plan")
        .and_then(|r| serde_json::from_str::<Value>(r["t"].as_str()?).ok())
        .unwrap_or(Value::Null);
    for name in ["bound_ns", "settle_ns"] {
        if start[name] != line[name] || start[name].is_null() {
            out.push(format!(
                "start_state: {name} {} at the release, the plan line's {}",
                start[name], line[name]
            ));
        }
    }
    if start["plan_sha256"] != json!(digest(plan)) || start["plan_len"] != json!(plan.len()) {
        out.push(format!(
            "plan_digest: the plan file ({} bytes) is not the one of the starting state",
            plan.len()
        ));
    }
    out
}

/// The journal lines whose fields beside the base keys are not exactly their kind's ([`LINE_FIELDS`], C7.2).
fn foreign_fields(journal: &[Value]) -> Vec<String> {
    let fields = |line: &Value| -> Vec<String> {
        let names = line.as_object().into_iter().flat_map(|m| m.keys());
        names
            .filter(|name| !BASE.contains(&name.as_str()))
            .cloned()
            .collect()
    };
    journal
        .iter()
        .filter(|line| {
            let kind = LINE_FIELDS
                .iter()
                .find(|(kind, _, _)| line["kind"] == *kind);
            let mut want: Vec<&str> = kind.map_or_else(Vec::new, |(_, names, _)| names.to_vec());
            want.sort_unstable();
            let mut got = fields(line);
            got.sort_unstable();
            kind.is_none() || got != want
        })
        .map(|line| {
            format!(
                "line_fields: seq {} (kind {}): its fields are not its kind's closed list",
                line["seq"], line["kind"]
            )
        })
        .collect()
}

/// A stretch of the PTY-out stream between two resizes: the resize before it, its bytes as pieces.
type Segment<'a> = (Option<Size>, Vec<&'a [u8]>);

/// The ordered frame ends of `segments` from a terminal of `first`: (offset, size, the cells' digest).
fn frame_ends(first: Size, segments: &[Segment<'_>]) -> Vec<(u64, String, String)> {
    let mut out = Vec::new();
    let Ok(mut screen) = Screen::new(first) else {
        return out;
    };
    for (resize, pieces) in segments {
        if let Some(size) = resize
            && screen.resize(*size).is_err()
        {
            return out;
        }
        for piece in pieces {
            screen.feed_each(piece, &mut |at, frame, vt| {
                let mut cells = vt.contents_formatted();
                cells.push_str(&format!("{:?}{:?}", frame.cursor, frame.end));
                out.push((at, frame.size.name(), digest(cells.as_bytes())));
            });
        }
    }
    out
}

/// B6 on the PTY-out stream: `events` is what the main thread consumed, `parsed` what it had parsed at the hangup.
fn metamorphic(
    pty: &[u8],
    chunks: &[Chunk],
    events: &[Event],
    first: Option<Size>,
    parsed: u64,
    seed: u64,
) -> Value {
    let mut segments: Vec<Segment<'_>> = vec![(None, Vec::new())];
    let (mut at, mut resizes, mut differences) = (0usize, Vec::new(), Vec::new());
    let mut starts = vec![0usize];
    for event in events {
        match event {
            Event::Chunk(i) => {
                if let Some(Chunk::Bytes(_, bytes)) = chunks.get(*i) {
                    let end = at.saturating_add(bytes.len()).min(pty.len());
                    if let Some((_, pieces)) = segments.last_mut() {
                        pieces.push(&pty[at..end]);
                    }
                    at = end;
                }
            }
            Event::Resize(size, offset) => {
                if *offset != at as u64 {
                    differences
                        .push(json!({"chunking": "resize", "offset": offset, "consumed": at}));
                }
                resizes.push(json!([size.name(), offset]));
                segments.push((Some(*size), Vec::new()));
                starts.push(at);
            }
        }
    }
    if at as u64 != parsed {
        differences.push(json!({"chunking": "consumed", "parsed": parsed, "received": at}));
    }
    starts.push(at);
    let whole: Vec<Segment<'_>> = segments
        .iter()
        .zip(starts.windows(2))
        .map(|((size, _), w)| (*size, vec![&pty[w[0]..w[1]]]))
        .collect();
    let mut mix = Mix(seed);
    let parts: Vec<Segment<'_>> = segments
        .iter()
        .map(|(size, pieces)| (*size, split(pieces, &mut mix)))
        .collect();
    let base = first.map_or_else(Vec::new, |f| frame_ends(f, &segments));
    if let Some(first) = first {
        for (name, other) in [("whole", &whole), ("split", &parts)] {
            let other = frame_ends(first, other);
            if other != base {
                let at = base.iter().zip(&other).position(|(a, b)| a != b);
                let at = at.unwrap_or(base.len().min(other.len()));
                differences.push(json!({"chunking": name, "frame": at, "recorded": base.get(at),
                                        "other": other.get(at), "frames": [base.len(), other.len()]}));
            }
        }
    }
    json!({"seed": seed, "captured": pty.len(), "consumed": at, "resizes": resizes, "frames": base.len(),
           "differences": differences})
}

/// The replay over the write-out's buffers (the calls with their end record, the PTY-out capture, the plan file, the
/// live journal), in memory: the file mode's and the dry replay's one code; `exit_due`: the journal ends with the exit
/// line the end record holds (the file mode). (The report, the published journal.)
pub fn replay_buffers(
    calls: &[u8],
    pty_file: &[u8],
    plan: &[u8],
    live: &[u8],
    seed: Option<u64>,
    scan: Option<&Scan>,
    exit_due: bool,
) -> (Value, Vec<u8>) {
    let Calls {
        recs,
        end,
        mut problems,
        mut divergences,
    } = read_calls(
        calls,
        &Sealed {
            files: &[(PTY_NAME, pty_file)],
            digests: scan.is_none(),
            headers: false,
        },
    );
    let seed = seed.unwrap_or_else(|| default_seed(calls));
    let recorded = end["lines"].as_u64().unwrap_or(0);
    let (threads, lines) = by_thread(&recs, recorded, &mut problems);
    problems.extend(start_state(&recs, plan));
    if let Some(c) = threads.keys().find(|c| **c != MAIN && **c != READER) {
        problems.push(format!("foreign_thread: records of a thread {c}"));
    }
    let stream = end["conns"]
        .as_array()
        .and_then(|a| a.iter().find(|c| c["c"] == READER))
        .map_or((0, 0), |c| place(&c[PTY_NAME]));
    let pty = slice(pty_file, stream).unwrap_or_else(|| {
        problems.push("the PTY-out stream lies outside its capture file".to_owned());
        &[]
    });
    let mut replayed: BTreeMap<u64, String> = BTreeMap::new();
    let mut ended = |thread: &str, divergence: Option<String>, left: &[String]| {
        if let Some(d) = divergence {
            divergences.push(format!("{thread}: DIVERGENCE: {d}"));
        } else if let Some(first) = left.first() {
            divergences.push(format!(
                "{thread}: DIVERGENCE: {} record(s) not consumed, first {first}",
                left.len()
            ));
        }
    };
    let mut chunks = Vec::new();
    if let Some(recs) = threads.get(&READER) {
        let env = Replay::reader(recs.clone(), pty);
        reader(&env);
        let done = env.finish();
        ended("the reader", done.divergence, &done.left);
        chunks = done.sent;
    }
    let (mut events, mut parsed, mut first) = (Vec::new(), 0, None);
    if let Some(recs) = threads.get(&MAIN) {
        first = recs[0]["size"].as_str().and_then(|s| Size::parse(s).ok());
        let env = Replay::main(recs.clone(), &chunks, plan, scan);
        if let Ok(section) = Section::new(&env) {
            parsed = section.run().parsed;
        }
        let done = env.finish();
        ended("the main thread", done.divergence, &done.left);
        events = done.events;
        for (j, text) in done.lines {
            if replayed.insert(j, text).is_some() {
                problems.push(format!("journal seq {j} written twice"));
            }
        }
    }
    let meta = metamorphic(pty, &chunks, &events, first, parsed, seed);
    let released = recs.iter().any(|r| r["k"] == "start");
    let kinds: Vec<(&str, &str)> = MAIN_KINDS
        .into_iter()
        .filter(|(kind, _)| !(released && UNRELEASED.contains(kind)))
        .collect();
    let compared = compare(
        live,
        Lifecycle {
            kinds: &kinds,
            of: true,
            thread: "thread",
        },
        &lines,
        recorded,
        &replayed,
        exit_due.then(|| end["exit"].as_str()),
    );
    if let Some(scan) = scan {
        // C1.3 decoder Journal: every string of every line published.
        for line in &compared.journal {
            for s in json_strings(line) {
                let of = line["seq"].as_u64().unwrap_or(0);
                scan.feed_as(MAIN, Decoder::Journal.tag(), false, of, s.as_bytes());
            }
        }
    }
    problems.extend(foreign_fields(&compared.journal));
    let equal = compared.problems.is_empty();
    let clean = meta["differences"].as_array().is_some_and(Vec::is_empty);
    let valid = problems.is_empty() && divergences.is_empty() && equal && clean;
    let mut report = json!({
        "schema": SCHEMA,
        "verdict": {"valid": valid, "problems": problems, "divergences": divergences,
                    "journal_equal": equal,
                    "journal_problems": compared.problems.iter().take(20).collect::<Vec<_>>()},
        "metamorphic": meta,
        "capture": end,
        "journal": compared.journal,
    });
    if !valid {
        withhold(&mut report);
    }
    (report, compared.published)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R-1502 (Amendment 5 C7.2): a published line carries exactly its kind's closed list beside the base keys, and no
    /// list names a base key.
    #[test]
    fn t10s2b_r6b_fix1_a_line_carries_exactly_its_kinds_fields() {
        let line = |fields: Value| {
            let text = crate::proxy_env::journal_line(3, 7, "registered", Some(2), fields);
            foreign_fields(&[serde_json::from_str(&text).unwrap()])
        };
        let registered = json!({"unit": "u.scope", "pid": 5, "start_time": 6});
        assert_eq!(line(registered.clone()), Vec::<String>::new());
        let mut more = registered.clone();
        more["note"] = json!(1);
        assert_eq!(line(more).len(), 1);
        assert_eq!(line(json!({"unit": "u.scope", "pid": 5})).len(), 1);
        assert_eq!(
            foreign_fields(&[json!({"seq": 0, "kind": "other"})]).len(),
            1
        );
        for (kind, names, _) in LINE_FIELDS {
            assert!(!names.iter().any(|n| BASE.contains(n)), "{kind}: {names:?}");
        }
    }
}

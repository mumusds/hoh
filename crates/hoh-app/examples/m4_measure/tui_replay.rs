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
use crate::proxy_env::{Headers, Scan};
use crate::proxy_replay::{
    Calls, Invalid, Lifecycle, Mix, Replayed, Sealed, Source, by_thread, compare, default_seed,
    digest, inputs, judged, line_problems, not_consumed, place, read_calls, slice, split,
    thread_word, token_account,
};
use crate::schema::{self, Diag, Half, Key, Reason, UNRELEASED};
use crate::screen::{Screen, Size};
use crate::tui::{Section, reader};
use crate::tui_env::{
    CALLS, CAP, Chunk, Decoder, Event, JOURNAL, MAIN, PLAN, PTY, PTY_NAME, READER, Replay,
    protocol_file,
};

/// The driver's journal kinds outside its replayed section (Amendment 3 C2.3): a closed list, each with the line of
/// tui.rs that writes it (`Driver::line`, the exit line by `append_line`, sealed in the end record first). `stop` and
/// `hangup` are lifecycle lines only of a driver that failed before the release (no `start` record); after it they are
/// the section's.
pub const MAIN_KINDS: [(&str, &str); 8] = [
    ("begin", "tui.rs:1489"),
    ("plan", "tui.rs:1495"),
    ("proxy", "tui.rs:1632"),
    ("stop", "tui.rs:1510"),
    ("hangup", "tui.rs:1511"),
    ("tui_exit", "tui.rs:1658"),
    ("proxy_exit", "tui.rs:1669"),
    ("exit", "tui.rs:1533"),
];
pub const SCHEMA: &str = "m4_measure.driver_replay/1";

/// The replay of the driver's write-out in `dir`: replay.json's `driver`; None when `dir` holds no file of a driver's (the
/// driver's own list of them: tui_env.rs `PROTOCOL`, C9.3). One of the replay's inputs missing while any other file of
/// the driver's is there is INVALID `driver_incomplete`, never a skipped replay, and so is a directory with a refusal
/// artifact (C12.3). With the files it read.
pub fn replay(dir: &Path, seed: Option<u64>) -> Option<(Replayed, Vec<Source>)> {
    let driver = std::fs::read_dir(dir).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|e| protocol_file(&e.file_name().to_string_lossy()))
    });
    if !driver {
        return None;
    }
    let paths = [CALLS, PTY, PLAN, JOURNAL].map(|name| dir.join(name));
    let ([calls, pty, plan, live], sources, problems) = inputs(
        dir,
        Reason::DriverIncomplete,
        paths.each_ref().map(|p| p.as_path()),
    );
    let replayed = if problems.is_empty() {
        replay_buffers(&calls, &pty, &plan, &live, seed, None, true)
    } else {
        let seed = seed.unwrap_or_else(|| default_seed(&calls));
        Replayed::Invalid(Invalid::refused(SCHEMA, seed, problems))
    };
    Some((replayed, sources))
}

/// The driver's dry replay (Amendment 3 C1.3): this replay's code over the masked buffers in memory, before any file is
/// written, the decoders' values scanned by `scan`. The journal is due no exit line yet.
pub fn dry(calls: &[u8], pty: &[u8], plan: &[u8], live: &[u8], scan: &Scan) -> Replayed {
    replay_buffers(calls, pty, plan, live, None, Some(scan), false)
}

/// The lifecycle lines' facts the starting state must agree with: what is wrong with the `start` record.
fn start_state(recs: &[Value], plan: &[u8]) -> Vec<Diag> {
    let mut out = Vec::new();
    let Some((at, start)) = recs.iter().enumerate().find(|(_, r)| r["k"] == "start") else {
        return out;
    };
    let state = |field: &str| {
        Diag::new(Reason::StartState)
            .index(Key::Record, at)
            .word(Key::Field, field)
            .word(Key::What, "differs")
    };
    let before: Vec<&Value> = recs[..at].iter().filter(|r| r["k"] == "line").collect();
    if start["j"].as_u64() != Some(before.len() as u64) {
        // The log's seq at the release is not the count of the lines before it.
        out.push(state("j").index(Key::Count, before.len()));
    }
    let line = before
        .iter()
        .find(|r| r["jk"] == "plan")
        .and_then(|r| schema::closed(r["t"].as_str()?.as_bytes()).ok())
        .unwrap_or(Value::Null);
    for name in ["bound_ns", "settle_ns"] {
        if start[name] != line[name] || start[name].is_null() {
            out.push(state(name));
        }
    }
    if start["plan_sha256"] != json!(digest(plan)) || start["plan_len"] != json!(plan.len()) {
        // The plan file is not the one of the starting state.
        out.push(Diag::new(Reason::PlanDigest).index(Key::Length, plan.len()));
    }
    out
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

/// B6 on the PTY-out stream: `events` is what the main thread consumed, `parsed` what it had parsed at the hangup. (The
/// facts of a valid replay, what differs.)
fn metamorphic(
    pty: &[u8],
    chunks: &[Chunk],
    events: &[Event],
    first: Option<Size>,
    parsed: u64,
    seed: u64,
) -> (Value, Vec<Diag>) {
    let differs = |chunking: &str| Diag::new(Reason::Metamorphic).word(Key::Chunking, chunking);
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
                    differences.push(
                        differs("resize")
                            .at(Key::Offset, *offset)
                            .index(Key::Length, at),
                    );
                }
                resizes.push(json!([size.name(), offset]));
                segments.push((Some(*size), Vec::new()));
                starts.push(at);
            }
        }
    }
    if at as u64 != parsed {
        differences.push(
            differs("consumed")
                .at(Key::Offset, parsed)
                .index(Key::Length, at),
        );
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
                differences.push(
                    differs(name)
                        .index(Key::Frame, at)
                        .index(Key::Count, other.len()),
                );
            }
        }
    }
    let facts = json!({"seed": seed, "captured": pty.len(), "consumed": at, "resizes": resizes,
                       "frames": base.len(), "differences": []});
    (facts, differences)
}

/// The replay over the write-out's buffers (the calls with their end record, the PTY-out capture, the plan file, the
/// live journal), in memory: the file mode's and the dry replay's one code; `exit_due`: the journal ends with the exit
/// line the end record holds (the file mode).
pub fn replay_buffers(
    calls: &[u8],
    pty_file: &[u8],
    plan: &[u8],
    live: &[u8],
    seed: Option<u64>,
    scan: Option<&Scan>,
    exit_due: bool,
) -> Replayed {
    let Calls {
        recs,
        end,
        mut problems,
        mut divergences,
        unusable,
    } = read_calls(
        calls,
        &Sealed {
            half: Half::Driver,
            files: &[(PTY_NAME, pty_file)],
            eof: false,
            cap: CAP,
            written: exit_due,
        },
    );
    let seed = seed.unwrap_or_else(|| default_seed(calls));
    if unusable {
        let mut invalid = Invalid::refused(SCHEMA, seed, problems);
        invalid.divergences = divergences;
        return Replayed::Invalid(invalid);
    }
    let recorded = end["lines"].as_u64().unwrap_or(0);
    let (threads, lines) = by_thread(&recs, recorded, &mut problems);
    problems.extend(start_state(&recs, plan));
    if let Some(c) = threads.keys().find(|c| **c != MAIN && **c != READER) {
        problems.push(Diag::new(Reason::ForeignThread).at(Key::C, *c));
    }
    let stream = end["conns"]
        .as_array()
        .and_then(|a| a.iter().find(|c| c["c"] == READER))
        .map_or((0, 0), |c| place(&c[PTY_NAME]));
    let pty = slice(pty_file, stream).unwrap_or_else(|| {
        problems.push(Diag::new(Reason::StreamOutside).at(Key::C, READER));
        &[]
    });
    let mut replayed: BTreeMap<u64, String> = BTreeMap::new();
    let mut ended = |thread: u64, divergence: Option<Diag>, left: &[&Value]| {
        let of = |d: Diag| d.word(Key::Thread, thread_word(Half::Driver, thread));
        divergences.extend(
            divergence
                .or_else(|| not_consumed(Diag::new(Reason::Divergence), left))
                .map(of),
        );
    };
    let mut chunks = Vec::new();
    if let Some(recs) = threads.get(&READER) {
        let env = Replay::reader(recs.clone(), pty);
        reader(&env);
        let done = env.finish();
        ended(READER, done.divergence, &done.left);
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
        ended(MAIN, done.divergence, &done.left);
        events = done.events;
        for (j, text) in done.lines {
            if replayed.insert(j, text).is_some() {
                problems.push(Diag::new(Reason::LineTwice).at(Key::Seq, j));
            }
        }
    }
    let (facts, differences) = metamorphic(pty, &chunks, &events, first, parsed, seed);
    let released = recs.iter().any(|r| r["k"] == "start");
    let kinds: Vec<(&str, &str)> = MAIN_KINDS
        .into_iter()
        .filter(|(kind, _)| !(released && UNRELEASED.iter().any(|(k, _)| k == kind)))
        .collect();
    let compared = compare(
        live,
        Lifecycle {
            kinds: &kinds,
            of: true,
            half: Half::Driver,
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
    // The driver relays no request head: its known set is the host's token alone.
    problems.extend(token_account(&end["token"], Headers::default()));
    problems.extend(line_problems(Half::Driver, &compared.journal));
    judged(
        Half::Driver,
        Invalid {
            schema: SCHEMA,
            seed,
            problems,
            divergences,
            journal: Some(compared.problems),
            differences,
        },
        facts,
        &end,
        (compared.journal, compared.published),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy_env::BASE;
    use crate::schema::LINES;

    /// R-1502 (Amendment 5 C7.2), C9.1: a published line carries exactly its kind's closed list beside the base keys, each
    /// of its type, and no list names a base key.
    #[test]
    fn t10s2b_r6b_fix1_a_line_carries_exactly_its_kinds_fields() {
        let line = |fields: Value| {
            let text = crate::proxy_env::journal_line(3, 7, "registered", Some(2), fields);
            line_problems(Half::Driver, &[serde_json::from_str(&text).unwrap()])
        };
        let registered = json!({"unit": "u.scope", "pid": 5, "start_time": 6});
        assert_eq!(line(registered.clone()), vec![]);
        let mut more = registered.clone();
        more["note"] = json!(1);
        assert_eq!(line(more).len(), 1);
        let mut other = registered.clone();
        other["pid"] = json!("5");
        assert_eq!(line(other).len(), 1);
        assert_eq!(line(json!({"unit": "u.scope", "pid": 5})).len(), 1);
        let unknown = json!({"seq": 0, "mono_ns": 1, "kind": "other"});
        assert_eq!(line_problems(Half::Driver, &[unknown]).len(), 1);
        for row in LINES {
            let base = row.fields.iter().any(|(n, _)| BASE.contains(n));
            assert!(!base, "{}: {:?}", row.kind, row.fields);
        }
    }

    /// FLAKE-96 (B6): the dr3 capture's status-line fragment around its cut `·` (chunk 2, bytes 2277..2316, cut at 2300:
    /// offset 23 here) and a frame end, recorded as one chunk; the seeds 0..4096 split it at every interior offset
    /// (asserted), 23 included: each split gives the recorded chunk's frame ends, no difference.
    #[test]
    fn t10s2b_flake96_a_split_inside_a_scalar_is_no_metamorphic_difference() {
        let pty = b"\x1b[24;23H\xc2\xb7 #19\x1b[24;29H\xc2\xb7 \xe5\xb7\xb2\x1b[24;33H\xe8\xb7\x9f\x1b[?25h\x1b[23;3H";
        let chunks = [Chunk::Bytes(0, pty.to_vec())];
        let mut cuts = std::collections::BTreeSet::new();
        for seed in 0..4096 {
            cuts.insert(split(&[pty], &mut Mix(seed))[0].len());
            let (facts, differences) = metamorphic(
                pty,
                &chunks,
                &[Event::Chunk(0)],
                Some(Size::parse("80x24").unwrap()),
                pty.len() as u64,
                seed,
            );
            let differences: Vec<Value> = differences.iter().map(Diag::value).collect();
            assert_eq!(differences, Vec::<Value>::new(), "seed {seed}: {facts}");
            assert_eq!(facts["frames"], 1, "{facts}");
        }
        assert_eq!(
            cuts,
            (1..pty.len()).collect(),
            "the seeds cut at every interior offset"
        );
    }
}

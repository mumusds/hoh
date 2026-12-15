//! `m4_measure replay --dir D [--log L] [--out F] [--seed N]` (DC-T10S2B-OBS r6 A1.1, A1.3 (b), B6, B9): the
//! proxy's relays re-run, by the proxy's own code, over the calls it recorded.
//!
//! It reads the proxy's write-out in D (`proxy-calls.jsonl`, `proxy-c2h.bin`, `proxy-h2c.bin`) and its live journal
//! (L, default D/proxy.jsonl). Each connection (the `c` of its records: its `accept` line's seq) runs `Relay::run`
//! over a [`Replay`] Env of its own records in their global order; the journal lines it writes carry the recorded
//! (seq, mono_ns). A kind or argument mismatch, a missing or an unconsumed record is a DIVERGENCE naming the record.
//! The live journal is then compared as raw bytes (Amendment 3 C2): split on `\n` only, every line ending with exactly
//! `\n` (`journal_framing`), its seq values 0..n-1 in physical order (`journal_seq`), each relay line equal byte for
//! byte to the replay's line of its seq (`line_differs`, `unreplayed_line`), each line outside the relays one of the
//! main thread's closed list [`MAIN_KINDS`] (begin, accept, stop, swap_back by their `line` records, exit last; else
//! `foreign_line`), every replayed or recorded line present (`missing_line`). Amendment 4 C5: every published line
//! equals a sealed source byte for byte: a relay line the replay's own line, a lifecycle line the exact bytes its
//! `line` record carries (`t`), the exit line the end record's (`exit`), each at its seq; a lifecycle or exit line
//! that is not, a lifecycle record without its bytes, an end record without its exit line or a journal without that
//! last line is `unrecorded_line` (the kind and stamp checks stay as early refusals). Amendment 5 C7: the call records
//! end at their first `end` record (a later one is the DIVERGENCE `after_end`), and the end record and the global seqs
//! agree with the records and the capture files (`sealed_record`). Amendment 6 C9: every record, the end record and
//! every published line are exactly their rows of the one schema (schema.rs), and each of the end record's fields is
//! re-derived, equal to another sealed source or within its producer's bounds ([`read_calls`], [`token_account`]). Only
//! verified lines are published, each from its source's bytes, and relation (iv) holds on them (an ended response's
//! last body offset is its decoded_bytes).
//!
//! The metamorphic check (A1.3 (b), B6) re-feeds each connection's client-read stream (the requests, `head_only` for
//! HEAD) and its client-write accepted prefix (the responses fed through `forwarded` against those requests) in the
//! recorded chunking, whole, and with each recorded chunk split at a seeded interior offset, and compares the
//! semantic terminal facts: per exchange the request facts, status, media, framing, declared_len, decoded_bytes,
//! items, watermark, ended_by and invalid reasons, per SSE stream its ordered events; the stray bytes and the
//! unfinished request bytes. Never journal lines (progress lines legitimately differ by chunking, R-1055).
//!
//! The proxy runs this code in memory over its masked buffers before it writes a byte (the dry replay, Amendment 3
//! C1.3: [`dry`], the decoders' values scanned), and publishes its journal and replay.json; the exit line does not
//! exist yet then (its end record is not sealed), so the dry replay expects none.
//!
//! D/replay.json: the journal (the verified lines, the only input of tui_path's proxy facts), the verdict (valid,
//! problems, divergences, the journal comparison), the metamorphic result with its seed (by default the first 8 bytes of the
//! calls file's sha256, so a rebuild gives the same file), the capture's account (the `end` record). Exit 0 when
//! valid, 1 when INVALID: the file is written either way, but an INVALID one holds the verdict, the reasons and the
//! diagnostics only (C7.5, [`withhold`]): no journal line and no fact of either half. A capture that cannot be replayed
//! is INVALID the same way ([`refused`]): a file missing (`proxy_incomplete`, the driver's `driver_incomplete`), or the
//! producer's own record that it could not seal its write-out (`write_out_invalid`).
//!
//! `m4_measure replay --c2h F --h2c F --out O [--c2h-chunks N,N..] [--h2c-chunks N,N..]` is the known-answer mode
//! (A1.3 (a)): the semantic facts (as the metamorphic check compares them) of one connection's hand-written client
//! stream and host stream, fed in the given chunk lengths (the rest as one chunk), through the proxy's own parsers.

use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::proxy::{Counts, Exchange, Relay, Requests, Response};
use crate::proxy_env::{
    C2H, CALLS, CAP, Facts, H2C, Headers, JOURNAL, KNOWN_MAX, PROXY_INVALID, REPLAY, Replay, Scan,
};
use crate::schema::{self, Half};
use crate::tui::{Opts, R, write_json};

const SCHEMA: &str = "m4_measure.proxy_replay/1";

pub fn run(argv: &[String]) -> R<i32> {
    let opts = Opts::parse(argv)?;
    if let Some(c2h) = opts.opt("c2h") {
        let lens = |name: &str| -> R<Vec<usize>> {
            opts.opt(name)
                .unwrap_or("")
                .split(',')
                .filter(|n| !n.is_empty())
                .map(|n| {
                    n.parse::<usize>()
                        .map_err(|e| format!("--{name}: {e}").into())
                })
                .collect()
        };
        let (c2h, h2c) = (std::fs::read(c2h)?, std::fs::read(opts.get("h2c")?)?);
        let report = facts(
            &cut(&c2h, &lens("c2h-chunks")?),
            &cut(&h2c, &lens("h2c-chunks")?),
        );
        write_json(Path::new(opts.get("out")?), &report)?;
        return Ok(0);
    }
    let dir = PathBuf::from(opts.get("dir")?);
    let log = opts
        .opt("log")
        .map_or_else(|| dir.join(JOURNAL), PathBuf::from);
    let out = opts
        .opt("out")
        .map_or_else(|| dir.join(REPLAY), PathBuf::from);
    let seed = match opts.opt("seed") {
        Some(s) => Some(s.parse::<u64>().map_err(|e| format!("--seed: {e}"))?),
        None => None,
    };
    let mut report = replay(&dir, &log, seed);
    let mut valid = report["verdict"]["valid"] == true;
    // Phase B: a run the driver started holds the driver's write-out too (any file of the driver's names it as one,
    // C7.5): its replay is replay.json's `driver`.
    if let Some(driver) = crate::tui_replay::replay(&dir, seed) {
        valid &= driver["verdict"]["valid"] == true;
        report["driver"] = driver;
    }
    // C7.5: one half INVALID, and no line of either is published.
    if !valid {
        withhold(&mut report);
        if report["driver"].is_object() {
            withhold(&mut report["driver"]);
        }
    }
    write_json(&out, &report)?;
    Ok(if valid { 0 } else { 1 })
}

/// splitmix64: the seeded interior split offsets.
#[derive(Debug)]
pub struct Mix(pub u64);

impl Mix {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

pub fn place(v: &Value) -> (usize, usize) {
    let n = |i: usize| {
        v.get(i)
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0)
    };
    (n(0), n(1))
}

pub fn slice(file: &[u8], (base, len): (usize, usize)) -> Option<&[u8]> {
    file.get(base..base.checked_add(len)?)
}

/// The recorded chunk lengths of the connection's reads (or accepted writes) on `side`.
fn chunks(recs: &[&Value], kind: &str, side: &str) -> Vec<usize> {
    recs.iter()
        .filter(|r| r["k"] == kind && r["s"] == side && r["r"] == "n")
        .filter_map(|r| r["n"].as_u64().and_then(|n| usize::try_from(n).ok()))
        .filter(|n| *n > 0)
        .collect()
}

fn cut<'a>(stream: &'a [u8], lens: &[usize]) -> Vec<&'a [u8]> {
    let mut out = Vec::new();
    let mut at = 0;
    for &n in lens {
        let end = (at + n).min(stream.len());
        out.push(&stream[at..end]);
        at = end;
    }
    if at < stream.len() {
        out.push(&stream[at..]);
    }
    out
}

pub fn split<'a>(pieces: &[&'a [u8]], mix: &mut Mix) -> Vec<&'a [u8]> {
    let mut out = Vec::new();
    for p in pieces {
        if p.len() >= 2 {
            let k = 1 + usize::try_from(mix.next() % (p.len() as u64 - 1)).unwrap_or(0);
            out.push(&p[..k]);
            out.push(&p[k..]);
        } else {
            out.push(p);
        }
    }
    out
}

/// The semantic terminal facts of one connection's streams fed in `c2h` and `written` chunks (B6).
pub(crate) fn facts(c2h: &[&[u8]], written: &[&[u8]]) -> Value {
    let env = Facts::default();
    let relay = Relay::new(0, &env, Arc::new(Counts::default()));
    let mut requests = Requests::default();
    let mut pending: VecDeque<Exchange> = VecDeque::new();
    let mut response = Response::default();
    for piece in c2h {
        requests.feed(&relay, piece, &mut pending);
    }
    for piece in written {
        relay.forwarded(&mut pending, &mut response, piece);
    }
    let unfinished_request = requests.unfinished();
    drop(relay);
    let mut reqs: BTreeMap<u64, Value> = BTreeMap::new();
    let mut resp_of: BTreeMap<u64, u64> = BTreeMap::new();
    let (mut stray, mut invalid) = (0u64, Vec::new());
    for (seq, kind, of, f) in env.lines.into_inner() {
        let of = of.unwrap_or(0);
        match kind.as_str() {
            "request" => {
                reqs.insert(
                    seq,
                    json!({"method": f["method"], "path": f["path"], "query": f["query"],
                           "query_repeated": f["query_repeated"], "length": null, "range": null,
                           "command": null, "invalid": [], "response": null}),
                );
            }
            "request_head" => {
                if let Some(r) = reqs.get_mut(&of) {
                    r["length"] = f["length"].clone();
                    r["range"] = f["range"].clone();
                }
            }
            "command" => {
                if let Some(r) = reqs.get_mut(&of) {
                    r["command"] = json!([f["name"], f["command_id"]]);
                }
            }
            "response" => {
                resp_of.insert(seq, of);
                if let Some(r) = reqs.get_mut(&of) {
                    r["response"] = json!({"status": f["status"], "media": f["media"], "framing": f["framing"],
                        "declared_len": f["declared_len"], "decoded_bytes": 0, "items": null,
                        "watermark": null, "ended_by": "open", "events": []});
                }
            }
            "body" | "event" | "body_end" => {
                let Some(r) = resp_of.get(&of).and_then(|q| reqs.get_mut(q)) else {
                    continue;
                };
                let p = &mut r["response"];
                match kind.as_str() {
                    "body" => p["decoded_bytes"] = f["offset"].clone(),
                    "event" => {
                        if let Some(events) = p["events"].as_array_mut() {
                            events.push(json!({"id": f["id"], "data_bytes": f["data_bytes"],
                                "json": f["json"], "text_bytes": f["text_bytes"]}));
                        }
                    }
                    _ => {
                        p["items"] = f["items"].clone();
                        p["watermark"] = f["watermark"].clone();
                        p["decoded_bytes"] = f["decoded_bytes"].clone();
                        p["ended_by"] = json!("body");
                    }
                }
            }
            "invalid" => {
                let owner = if reqs.contains_key(&of) {
                    Some(of)
                } else {
                    resp_of.get(&of).copied()
                };
                match owner.and_then(|q| reqs.get_mut(&q)) {
                    Some(r) => {
                        if let Some(list) = r["invalid"].as_array_mut() {
                            list.push(f["why"].clone());
                        }
                    }
                    None => invalid.push(f["why"].clone()),
                }
            }
            "stray" => stray += f["bytes"].as_u64().unwrap_or(0),
            _ => {}
        }
    }
    json!({"requests": reqs.into_values().collect::<Vec<_>>(), "stray": stray, "invalid": invalid,
           "unfinished_request": unfinished_request})
}

pub fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The proxy main thread's journal kinds (Amendment 3 C2.3): a closed list, each with the line of proxy.rs's `run`
/// that writes it (`store.line(None, ..)`, the exit line by `append_line`, sealed in the end record first). A line
/// outside every relay is one of these or `foreign_line`.
pub const MAIN_KINDS: [(&str, &str); 5] = [
    ("begin", "proxy.rs:261"),
    ("accept", "proxy.rs:295"),
    ("stop", "proxy.rs:311"),
    ("swap_back", "proxy.rs:326"),
    ("exit", "proxy.rs:344"),
];

/// A journal line's `line` record: the thread that wrote it (a connection, or the main thread), its kind, its stamp,
/// and a main-thread line's exact bytes (Amendment 4 C5.1).
#[derive(Debug)]
pub struct LineRec {
    pub conn: Option<u64>,
    pub kind: String,
    pub ns: Option<i64>,
    pub text: Option<String>,
}

/// The lines a journal may hold outside its replayed sections, for [`compare`]: the proxy's [`MAIN_KINDS`] (no line
/// with an `of`), the driver's `tui_replay::MAIN_KINDS`.
#[derive(Debug, Clone, Copy)]
pub struct Lifecycle<'a> {
    pub kinds: &'a [(&'a str, &'a str)],
    /// A lifecycle line may name an earlier line (`of`; its bytes are its record's either way).
    pub of: bool,
    /// What the `c` of a section's records names.
    pub thread: &'a str,
}

/// The journal comparison (Amendment 3 C2) over the live journal's raw bytes: the verified lines (raw, each with its
/// `\n`, and parsed) and the problems, each named by its kind.
#[derive(Debug, Default)]
pub struct Compared {
    pub published: Vec<u8>,
    pub journal: Vec<Value>,
    pub problems: Vec<String>,
}

/// C2.1-C2.4, C5: the live journal split on `\n` only, every line ending with exactly `\n` (`journal_framing`); its
/// seq values exactly 0..n-1 in physical order, checked before any table (`journal_seq`); then each line by its `line`
/// record: a relay's line equal byte for byte to the replay's line of that seq (`unreplayed_line` when the replay
/// wrote none, `line_differs` when it wrote another); a main-thread line of its record's kind from MAIN_KINDS at its
/// record's stamp with no `of` (else `foreign_line`, the early refusal), then equal byte for byte to the bytes its
/// record carries (C5.1, else `unrecorded_line`); the exit line (`exit`: Some when the journal is due one, holding the
/// end record's exit line if it has one) only last and only at the recorded line count (else `foreign_line`), then
/// equal byte for byte to the end record's (C5.2, else `unrecorded_line`, also when the end record holds none or the
/// journal has no exit line); a replay line or a line record the live journal lacks is `missing_line`. Only verified
/// lines are published, each from its sealed source's bytes, in the live order (C5.3).
pub fn compare(
    live: &[u8],
    lifecycle: Lifecycle<'_>,
    recs: &BTreeMap<u64, LineRec>,
    recorded: u64,
    replayed: &BTreeMap<u64, String>,
    exit: Option<Option<&str>>,
) -> Compared {
    let mut out = Compared::default();
    if !live.is_empty() && live.last() != Some(&b'\n') {
        out.problems
            .push("journal_framing: the journal does not end with a newline".to_owned());
    }
    if let Some(at) = live.iter().position(|b| *b == b'\r') {
        out.problems.push(format!(
            "journal_framing: a CR at byte {at} (every line ends with exactly a newline)"
        ));
    }
    let body = live.strip_suffix(b"\n").unwrap_or(live);
    let raw: Vec<&[u8]> = if live.is_empty() {
        Vec::new()
    } else {
        body.split(|b| *b == b'\n').collect()
    };
    if let Some(i) = raw.iter().position(|l| l.is_empty()) {
        out.problems
            .push(format!("journal_framing: line {i} is empty"));
    }
    if !out.problems.is_empty() {
        return out;
    }
    let mut parsed = Vec::with_capacity(raw.len());
    for (i, line) in raw.iter().enumerate() {
        let v: Option<Value> = serde_json::from_slice(line).ok();
        let seq = v
            .as_ref()
            .and_then(|v| v.get("seq"))
            .and_then(Value::as_u64);
        if seq != Some(i as u64) {
            out.problems.push(format!(
                "journal_seq: line {i} has seq {} (the seq values are exactly 0..n-1 in physical order)",
                seq.map_or_else(|| "none".to_owned(), |s| s.to_string())
            ));
            return out;
        }
        parsed.push(v.unwrap_or(Value::Null));
    }
    let main = |k: &str| lifecycle.kinds.iter().any(|(m, _)| *m == k && *m != "exit");
    let mut exit_seen = false;
    for (i, (line, v)) in raw.iter().zip(parsed).enumerate() {
        let seq = i as u64;
        let kind = v.get("kind").and_then(Value::as_str).unwrap_or("");
        // Ok: the sealed source this line equals byte for byte (C5.3: what is published).
        let verdict: Result<&str, String> = if seq < recorded {
            match recs.get(&seq) {
                Some(LineRec { conn: Some(c), .. }) => match replayed.get(&seq) {
                    Some(text) if text.as_bytes() == *line => Ok(text),
                    Some(_) => Err(format!(
                        "line_differs: seq {seq} (kind {kind:?}, {} {c}): the live line is not the replay's",
                        lifecycle.thread
                    )),
                    None => Err(format!(
                        "unreplayed_line: seq {seq} (kind {kind:?}, {} {c}): the replay wrote no such line",
                        lifecycle.thread
                    )),
                },
                Some(LineRec {
                    conn: None,
                    kind: rk,
                    ns,
                    text,
                }) => {
                    if !(kind == rk
                        && main(kind)
                        && (lifecycle.of || v.get("of").is_none())
                        && v.get("mono_ns").and_then(Value::as_i64) == *ns)
                    {
                        Err(format!(
                            "foreign_line: seq {seq} (kind {kind:?}): its record is the main thread's {rk:?} line; \
                             a line outside the relays is a lifecycle kind at its record's stamp"
                        ))
                    } else {
                        match text {
                            Some(t) if t.as_bytes() == *line => Ok(t),
                            Some(_) => Err(format!(
                                "unrecorded_line: seq {seq} (kind {kind:?}): the live line is not the bytes its \
                                 record carries"
                            )),
                            None => Err(format!(
                                "unrecorded_line: seq {seq} (kind {kind:?}): its record carries no line bytes"
                            )),
                        }
                    }
                }
                None => Err(format!(
                    "foreign_line: seq {seq} (kind {kind:?}): no line record"
                )),
            }
        } else if let (Some(sealed), true, true, true) =
            (exit, seq == recorded, kind == "exit", i + 1 == raw.len())
        {
            exit_seen = true;
            match sealed {
                Some(t) if t.as_bytes() == *line => Ok(t),
                Some(_) => Err(format!(
                    "unrecorded_line: seq {seq} (kind \"exit\"): the exit line is not the end record's"
                )),
                None => Err(format!(
                    "unrecorded_line: seq {seq} (kind \"exit\"): the end record holds no exit line"
                )),
            }
        } else {
            Err(format!(
                "foreign_line: seq {seq} (kind {kind:?}): beyond the {recorded} recorded line(s) only the exit line \
                 of the end record, last"
            ))
        };
        match verdict {
            Ok(source) => match serde_json::from_str::<Value>(source) {
                Ok(sealed) => {
                    out.published.extend_from_slice(source.as_bytes());
                    out.published.push(b'\n');
                    out.journal.push(sealed);
                }
                Err(e) => out.problems.push(format!(
                    "unrecorded_line: seq {seq}: its source is not JSON: {e}"
                )),
            },
            Err(why) => out.problems.push(why),
        }
    }
    if exit.is_some() && !exit_seen {
        out.problems.push(format!(
            "unrecorded_line: seq {recorded} (kind \"exit\"): the journal's last line is not the end record's exit \
             line"
        ));
    }
    let wanted: std::collections::BTreeSet<u64> =
        replayed.keys().chain(recs.keys()).copied().collect();
    for seq in wanted.into_iter().filter(|j| *j >= raw.len() as u64) {
        out.problems.push(format!(
            "missing_line: seq {seq} (a recorded or replayed line the live journal lacks)"
        ));
    }
    out
}

/// Relation (iv) (Amendment 3 C2.5): an ended response's last `body` offset is its `decoded_bytes` (no body line: 0).
fn relation_iv(journal: &[Value]) -> Vec<String> {
    let mut last: BTreeMap<u64, u64> = BTreeMap::new();
    let mut out = Vec::new();
    for l in journal {
        let of = l.get("of").and_then(Value::as_u64).unwrap_or(u64::MAX);
        match l.get("kind").and_then(Value::as_str) {
            Some("body") => {
                last.insert(of, l["offset"].as_u64().unwrap_or(u64::MAX));
            }
            Some("body_end") => {
                let at = last.get(&of).copied().unwrap_or(0);
                if l["decoded_bytes"].as_u64() != Some(at) {
                    out.push(format!(
                        "relation (iv): line {} (body_end): decoded_bytes {}, the response's last body offset {at}",
                        l["seq"], l["decoded_bytes"]
                    ));
                }
            }
            _ => {}
        }
    }
    out
}

/// A write-out's call records: the records in their order, the end record (Null when there is none), what is wrong with
/// them, and the records after the end (C7.1: each a divergence, none a record of the capture).
#[derive(Debug, Default)]
pub struct Calls {
    pub recs: Vec<Value>,
    pub end: Value,
    pub problems: Vec<String>,
    pub divergences: Vec<String>,
}

/// What a producer's call records are held to (Amendment 6 C9): its half of the schema; the capture files its end record
/// accounts for, each (the name there, the bytes), with a stream in `conns` for every thread that read (`eof`: or only
/// read its end, the proxy's); its production cap; whether the end record is the written one (the file mode: it holds
/// the exit line, and the files' digests are checked) or the dry replay's (the write-out digested the same buffers).
#[derive(Debug)]
pub struct Sealed<'a> {
    pub half: Half,
    pub files: &'a [(&'a str, &'a [u8])],
    pub eof: bool,
    pub cap: usize,
    pub written: bool,
}

/// The call records read (Amendment 5 C7.1, C7.2; Amendment 6 C9.1): a stream ends at its first `end` record; every
/// record and the end record are exactly their rows of the schema; and every field of the end record equals what the
/// records, the begin line and the capture files themselves say, or is within its producer's bounds. (Its token account
/// against the request heads: [`token_account`], after the relays ran again.)
pub fn read_calls(calls: &[u8], sealed: &Sealed<'_>) -> Calls {
    let mut out = Calls::default();
    let mut end = None;
    for (i, line) in calls.split(|b| *b == b'\n').enumerate() {
        if line.is_empty() {
            continue;
        }
        if end.is_some() {
            out.divergences.push(format!(
                "calls line {i}: DIVERGENCE: after_end: a record after the end record"
            ));
            continue;
        }
        match serde_json::from_slice::<Value>(line) {
            Ok(v) if v["k"] == "end" => end = Some(v),
            Ok(v) => out.recs.push(v),
            Err(e) => out.problems.push(format!("calls line {i}: not JSON: {e}")),
        }
    }
    let wrong: Vec<String> = out
        .recs
        .iter()
        .enumerate()
        .filter_map(|(i, r)| schema::record_problem(sealed.half, r).map(|why| (i, why)))
        .map(|(i, why)| format!("sealed_record: record {i}: {why}"))
        .collect();
    let more = wrong.len().saturating_sub(SHOWN);
    out.problems.extend(wrong.into_iter().take(SHOWN));
    if more > 0 {
        out.problems
            .push(format!("sealed_record: {more} more record(s)"));
    }
    out.problems.extend(stamps(&out.recs));
    match end {
        Some(end) => {
            out.problems.extend(
                schema::end_problems(sealed.half, &end, sealed.written)
                    .into_iter()
                    .map(|why| format!("sealed_record: the end record: {why}")),
            );
            out.problems.extend(end_problems(&end, &out.recs, sealed));
            out.end = end;
        }
        None => out
            .problems
            .push("no end record: the write-out did not finish".to_owned()),
    }
    out
}

/// How many problems of one class a report names.
const SHOWN: usize = 8;

/// The stamps' order (C9.2-V, C3): every record's `ns` is not before the one before it (one lock stamps them all), and a
/// `pre` lies between its thread's record before and its own.
fn stamps(recs: &[Value]) -> Vec<String> {
    let mut last = 0;
    let mut of_thread: BTreeMap<Option<u64>, u64> = BTreeMap::new();
    let mut out = Vec::new();
    for (i, r) in recs.iter().enumerate() {
        let Some(ns) = r["ns"].as_u64() else {
            continue;
        };
        let thread = of_thread.entry(r["c"].as_u64()).or_insert(0);
        if ns < last {
            out.push(format!(
                "sealed_record: record {i}: its ns is before the record's before it"
            ));
        }
        if r["pre"]
            .as_u64()
            .is_some_and(|pre| pre < *thread || pre > ns)
        {
            out.push(format!(
                "sealed_record: record {i}: its pre is not between its thread's record before and its own ns"
            ));
        }
        (last, *thread) = (ns, ns);
    }
    out.truncate(SHOWN);
    out
}

/// The streams the read records say a producer's capture files hold (C9.2-R): every thread with a read of bytes (`eof`:
/// or of the end), in order, each stream's [place, length] the sums of its reads' counts before and of its own; then
/// each file's length.
fn streams(recs: &[Value], sealed: &Sealed<'_>) -> (Value, Vec<u64>) {
    let mut threads: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for r in recs.iter().filter(|r| r["k"] == "read") {
        let (some, eof) = (r["r"] == "n", r["r"] == "eof" && sealed.eof);
        let Some(c) = r["c"].as_u64().filter(|_| some || eof) else {
            continue;
        };
        let lens = threads
            .entry(c)
            .or_insert_with(|| vec![0; sealed.files.len()]);
        let n = r["n"].as_u64().filter(|_| some).unwrap_or(0);
        if let Some(len) = lens.get_mut(usize::from(r["s"] == "h")) {
            *len = len.saturating_add(n);
        }
    }
    let mut at = vec![0u64; sealed.files.len()];
    let mut conns = Vec::new();
    for (c, lens) in threads {
        let mut conn = json!({ "c": c });
        for (((name, _), len), at) in sealed.files.iter().zip(lens).zip(&mut at) {
            conn[*name] = json!([*at, len]);
            *at = at.saturating_add(len);
        }
        conns.push(conn);
    }
    (Value::Array(conns), at)
}

/// What the end record says against the records, the begin line and the capture files (C7.2, C9.2).
fn end_problems(end: &Value, recs: &[Value], sealed: &Sealed<'_>) -> Vec<String> {
    let mut problems = Vec::new();
    if !end["overflow"].is_null() {
        problems.push(format!(
            "capture_overflow: the capture reached its cap at record g={}",
            end["overflow"]
        ));
    }
    let count = |name: &str| end["token"][name].as_u64().unwrap_or(0);
    if count("elsewhere") > 0 {
        problems.push(format!(
            "token_elsewhere: {} token occurrence(s) outside X-HoH-Token header values",
            count("elsewhere")
        ));
    }
    if count("invalid") > 0 {
        problems.push(format!(
            "token_invalid: {} X-HoH-Token header value(s) shorter than 16 bytes or not printable ASCII",
            count("invalid")
        ));
    }
    if count("unparsed_heads") > 0 || end["token"]["set_overflow"] == true {
        problems.push(format!(
            "token: {} unparsed head(s) with the header name, the known set over its bound: {}",
            count("unparsed_heads"),
            end["token"]["set_overflow"]
        ));
    }
    let mut sealed_record = |what: String| problems.push(format!("sealed_record: {what}"));
    if let Some(i) = (0..recs.len()).find(|i| recs[*i]["g"] != json!(i)) {
        sealed_record(format!(
            "record {i} has g {}: the global seq is 0..n-1 in physical order",
            recs[i]["g"]
        ));
    }
    let lines = recs.iter().filter(|r| r["k"] == "line").count();
    for (name, n) in [("records", recs.len()), ("lines", lines)] {
        if end[name] != json!(n) {
            sealed_record(format!("the end record's {name} {}, {n} read", end[name]));
        }
    }
    // D: the cap and the test option are the begin line's, recorded where the options were parsed (R-1600); the cap is
    // the production one unless the option was used, and never above it.
    let begin = recs
        .iter()
        .find(|r| r["jk"] == "begin")
        .and_then(|r| serde_json::from_str::<Value>(r["t"].as_str()?).ok())
        .unwrap_or(Value::Null);
    for (name, line) in [("cap", "capture_cap"), ("cap_option", "cap_option")] {
        if end[name] != begin[line] {
            sealed_record(format!(
                "the end record's {name} {}, the begin line's {}",
                end[name], begin[line]
            ));
        }
    }
    let within = end["cap"]
        .as_u64()
        .is_some_and(|cap| cap <= sealed.cap as u64);
    if !within || (end["cap_option"] != true && end["cap"] != json!(sealed.cap)) {
        sealed_record(format!(
            "the cap {} without its option, or above the production one",
            end["cap"]
        ));
    }
    let (conns, lens) = streams(recs, sealed);
    if end["conns"] != conns {
        sealed_record("the end record's conns are not the streams of the read records".to_owned());
    }
    for ((name, bytes), len) in sealed.files.iter().zip(lens) {
        let account = &end[*name];
        if len != bytes.len() as u64
            || account["len"] != json!(bytes.len())
            || (sealed.written && account["sha256"] != json!(digest(bytes)))
        {
            sealed_record(format!(
                "the {name} capture file ({} bytes) is not the end record's (its length, digest or streams)",
                bytes.len()
            ));
        }
    }
    // V: the write-out began after the last record and its duration was taken before the exit line's stamp.
    if sealed.written {
        let exit = end["exit"]
            .as_str()
            .and_then(|t| serde_json::from_str::<Value>(t).ok())
            .and_then(|l| l["mono_ns"].as_u64());
        let last = recs.last().and_then(|r| r["ns"].as_u64());
        let most = exit
            .zip(last)
            .and_then(|(exit, last)| exit.checked_sub(last));
        if !end["write_out_ns"]
            .as_u64()
            .zip(most)
            .is_some_and(|(took, most)| took <= most)
        {
            sealed_record(
                "the end record's write_out_ns is longer than from its last record to its exit line".to_owned(),
            );
        }
    }
    problems
}

/// The end record's token account (C9.2, R-1601) against what the re-run recounts over the masked streams (`headers`; the
/// driver relays no head: all 0): the header values and the unparsed heads equal, every count that must be 0 is 0, the
/// known set the host's value and at most one new one a usable header value, within its bound, its overflow flag false.
pub fn token_account(token: &Value, headers: Headers) -> Option<String> {
    let max = u64::try_from(KNOWN_MAX).unwrap_or(u64::MAX);
    let known = token["known"].as_u64().unwrap_or(0);
    let zero = ["elsewhere", "invalid", "unparsed_heads"]
        .iter()
        .all(|n| token[n] == json!(0));
    let recounted = token["header_values"] == json!(headers.values) && headers.unparsed == 0;
    let possible = (1..=max).contains(&known) && known <= 1 + headers.usable;
    // known <= KNOWN_MAX: the producer's overflow flag is false.
    (!(zero && recounted && possible && token["set_overflow"] == json!(false))).then(|| {
        format!(
            "sealed_record: the end record's token account {token}, the masked streams' {headers:?}"
        )
    })
}

/// The published lines that are not exactly their kinds' rows of the schema (C7.2, C9.1).
pub fn line_problems(half: Half, journal: &[Value]) -> Vec<String> {
    journal
        .iter()
        .filter_map(|line| {
            let why = schema::line_problem(half, line)?;
            Some(format!(
                "line_fields: seq {} (kind {}): {why}",
                line["seq"], line["kind"]
            ))
        })
        .collect()
}

/// What an INVALID replay's output holds (Amendment 5 C7.5): the verdict with its reasons, the metamorphic seed and
/// differences, the capture's account without its exit line; no journal line and no fact.
pub fn withhold(report: &mut Value) {
    report["journal"] = json!([]);
    report["withheld"] = json!(true);
    if let Some(capture) = report["capture"].as_object_mut() {
        capture.remove("exit");
    }
    report["metamorphic"] = json!({"seed": report["metamorphic"]["seed"],
                                   "differences": report["metamorphic"]["differences"]});
}

/// The metamorphic seed when none is given: the first 8 bytes of the call records' sha256 (a rebuild gives the same).
pub fn default_seed(calls: &[u8]) -> u64 {
    let d = Sha256::digest(calls);
    u64::from_be_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]])
}

/// Each section thread's records (its `c`), and each journal line's record by its seq (within the `recorded` lines, one
/// record a line; else a problem).
pub fn by_thread<'a>(
    recs: &'a [Value],
    recorded: u64,
    problems: &mut Vec<String>,
) -> (BTreeMap<u64, Vec<&'a Value>>, BTreeMap<u64, LineRec>) {
    let mut threads: BTreeMap<u64, Vec<&Value>> = BTreeMap::new();
    let mut lines: BTreeMap<u64, LineRec> = BTreeMap::new();
    for r in recs {
        let conn = r["c"].as_u64();
        if let Some(c) = conn {
            threads.entry(c).or_default().push(r);
        }
        if r["k"] == "line" {
            let Some(j) = r["j"].as_u64().filter(|j| *j < recorded) else {
                problems.push(format!(
                    "record g={}: a line record whose seq is outside the {recorded} recorded line(s)",
                    r["g"]
                ));
                continue;
            };
            let rec = LineRec {
                conn,
                kind: r["jk"].as_str().unwrap_or("").to_owned(),
                ns: r["ns"].as_i64(),
                text: r["t"].as_str().map(str::to_owned),
            };
            if lines.insert(j, rec).is_some() {
                problems.push(format!(
                    "record g={}: a second line record of seq {j}",
                    r["g"]
                ));
            }
        }
    }
    (threads, lines)
}

/// One half's inputs (C7.5), in `paths`' order: the files' bytes, and why they cannot be replayed: the producer's own
/// record of a write-out it could not seal (`failed`, `write_out_invalid`), a file that cannot be read
/// (`<half>_incomplete`).
pub fn inputs<const N: usize>(
    dir: &Path,
    half: &str,
    failed: &str,
    paths: [&Path; N],
) -> ([Vec<u8>; N], Vec<String>) {
    let mut problems = Vec::new();
    if dir.join(failed).exists() {
        problems.push(format!("write_out_invalid: {failed}"));
    }
    let bytes = paths.map(|path| {
        std::fs::read(path).unwrap_or_else(|e| {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            problems.push(format!("{half}_incomplete: {name}: {}", e.kind()));
            Vec::new()
        })
    });
    (bytes, problems)
}

/// The INVALID report of a half whose inputs cannot be replayed: its `problems`, nothing published.
pub fn refused(schema: &str, seed: u64, problems: Vec<String>) -> Value {
    let mut report = json!({
        "schema": schema,
        "verdict": {"valid": false, "problems": problems, "divergences": [], "journal_equal": false,
                    "journal_problems": []},
        "metamorphic": {"seed": seed, "differences": []},
        "capture": Value::Null,
    });
    withhold(&mut report);
    report
}

/// The replay of the write-out in `dir` against the live journal `log`: replay.json's value.
pub fn replay(dir: &Path, log: &Path, seed: Option<u64>) -> Value {
    let paths = [CALLS, C2H, H2C].map(|name| dir.join(name));
    let ([calls, c2h, h2c, live], problems) = inputs(
        dir,
        "proxy",
        PROXY_INVALID,
        [&paths[0], &paths[1], &paths[2], log],
    );
    if !problems.is_empty() {
        return refused(
            SCHEMA,
            seed.unwrap_or_else(|| default_seed(&calls)),
            problems,
        );
    }
    replay_buffers(&calls, &c2h, &h2c, &live, seed, None, true).0
}

/// The proxy's dry replay (Amendment 3 C1.3): this replay's code over the masked buffers in memory, before any file
/// is written, the decoders' values scanned by `scan`: (replay.json's value, the journal it publishes: the verified
/// lines, raw). The journal is due no exit line yet (C5.2: it is sealed after this replay).
pub fn dry(calls: &[u8], c2h: &[u8], h2c: &[u8], live: &[u8], scan: &Scan) -> (Value, Vec<u8>) {
    replay_buffers(calls, c2h, h2c, live, None, Some(scan), false)
}

/// The replay over the write-out's buffers (the calls with their end record, the two capture files, the live
/// journal), in memory: the file mode's and the dry replay's one code; `exit_due`: the journal ends with the exit line
/// the end record holds (the file mode). (replay.json's value, the published journal.)
fn replay_buffers(
    calls: &[u8],
    c2h_file: &[u8],
    h2c_file: &[u8],
    live: &[u8],
    seed: Option<u64>,
    scan: Option<&Scan>,
    exit_due: bool,
) -> (Value, Vec<u8>) {
    let files = [c2h_file, h2c_file];
    let Calls {
        recs,
        end,
        mut problems,
        mut divergences,
    } = read_calls(
        calls,
        &Sealed {
            half: Half::Proxy,
            files: &[("c2h", c2h_file), ("h2c", h2c_file)],
            eof: true,
            cap: CAP,
            written: exit_due,
        },
    );
    let seed = seed.unwrap_or_else(|| default_seed(calls));
    let mut index: BTreeMap<u64, [(usize, usize); 2]> = BTreeMap::new();
    for c in end["conns"].as_array().map_or(&[][..], Vec::as_slice) {
        if let Some(conn) = c["c"].as_u64() {
            index.insert(conn, [place(&c["c2h"]), place(&c["h2c"])]);
        }
    }
    let recorded = end["lines"].as_u64().unwrap_or(0);
    let (threads, lines) = by_thread(&recs, recorded, &mut problems);
    let mut replayed: BTreeMap<u64, String> = BTreeMap::new();
    let mut mix = Mix(seed);
    let mut checked = Vec::new();
    let mut differences = Vec::new();
    let mut headers = Headers::default();
    for (conn, recs) in &threads {
        let streams = index.get(conn).copied().unwrap_or_default();
        let (Some(c2h), Some(h2c)) = (slice(files[0], streams[0]), slice(files[1], streams[1]))
        else {
            problems.push(format!(
                "connection {conn}: its streams lie outside the capture files"
            ));
            continue;
        };
        let env = Replay::new(*conn, recs.clone(), c2h, h2c, scan);
        Relay::new(*conn, &env, Arc::new(Counts::default())).run();
        let written = usize::try_from(crate::proxy_env::Env::totals(&env).client_written)
            .unwrap_or(usize::MAX)
            .min(h2c.len());
        let found = env.headers();
        headers.values += found.values;
        headers.usable += found.usable;
        headers.unparsed += found.unparsed;
        let (lines, divergence, left) = env.finish();
        for (j, text) in lines {
            if replayed.insert(j, text).is_some() {
                divergences.push(format!("connection {conn}: journal seq {j} written twice"));
            }
        }
        if let Some(d) = divergence {
            divergences.push(format!("connection {conn}: DIVERGENCE: {d}"));
        } else if !left.is_empty() {
            divergences.push(format!(
                "connection {conn}: DIVERGENCE: {} record(s) not consumed, first {}",
                left.len(),
                left[0]
            ));
        }
        // B6: the metamorphic check on the client-read stream and the client-write accepted prefix.
        let wrote = &h2c[..written];
        let reads = cut(c2h, &chunks(recs, "read", "c"));
        let writes = cut(wrote, &chunks(recs, "write", "c"));
        let base = facts(&reads, &writes);
        let whole = facts(&[c2h], &[wrote]);
        let parts = facts(&split(&reads, &mut mix), &split(&writes, &mut mix));
        for (name, other) in [("whole", &whole), ("split", &parts)] {
            if *other != base {
                differences.push(json!({"c": conn, "chunking": name,
                    "recorded": digest(base.to_string().as_bytes()),
                    "other": digest(other.to_string().as_bytes())}));
            }
        }
        checked.push(
            json!({"c": conn, "requests": base["requests"].as_array().map_or(0, Vec::len),
            "client_read": c2h.len(), "client_written": written}),
        );
    }
    // C2: the live journal compared as raw bytes; only verified lines are published.
    let compared = compare(
        live,
        Lifecycle {
            kinds: &MAIN_KINDS,
            of: false,
            thread: "connection",
        },
        &lines,
        recorded,
        &replayed,
        exit_due.then(|| end["exit"].as_str()),
    );
    // The recount is the relays': one that diverged counted another run's heads (it is INVALID already).
    if divergences.is_empty() {
        problems.extend(token_account(&end["token"], headers));
    }
    problems.extend(line_problems(Half::Proxy, &compared.journal));
    problems.extend(relation_iv(&compared.journal));
    let equal = compared.problems.is_empty();
    let valid = problems.is_empty() && divergences.is_empty() && equal && differences.is_empty();
    let mut report = json!({
        "schema": SCHEMA,
        "verdict": {"valid": valid, "problems": problems, "divergences": divergences,
                    "journal_equal": equal,
                    "journal_problems": compared.problems.iter().take(20).collect::<Vec<_>>()},
        "metamorphic": {"seed": seed, "connections": checked, "differences": differences},
        "capture": end,
        "journal": compared.journal,
    });
    if !valid {
        withhold(&mut report);
    }
    (report, compared.published)
}

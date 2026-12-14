//! `m4_measure replay --dir D [--log L] [--out F] [--seed N]` (DC-T10S2B-OBS r6 A1.1, A1.3 (b), B6, B9): the
//! proxy's relays re-run, by the proxy's own code, over the calls it recorded.
//!
//! It reads the proxy's write-out in D (`proxy-calls.jsonl`, `proxy-c2h.bin`, `proxy-h2c.bin`) and its live journal
//! (L, default D/proxy.jsonl). Each connection (the `c` of its records: its `accept` line's seq) runs `Relay::run`
//! over a [`Replay`] Env of its own records in their global order; the journal lines it writes carry the recorded
//! (seq, mono_ns), so every `of` is reproduced and the merge by seq is the live order. A kind or argument mismatch, a
//! missing or an unconsumed record is a DIVERGENCE naming the record. The live journal must equal the replay's, byte
//! for byte, over the replayed sections' lines (those whose `line` record belongs to a connection); the main thread's
//! lines (begin, accept, stop, swap_back, exit: the lifecycle, R4) are taken from the live journal.
//!
//! The metamorphic check (A1.3 (b), B6) re-feeds each connection's client-read stream (the requests, `head_only` for
//! HEAD) and its client-write accepted prefix (the responses fed through `forwarded` against those requests) in the
//! recorded chunking, whole, and with each recorded chunk split at a seeded interior offset, and compares the
//! semantic terminal facts: per exchange the request facts, status, media, framing, declared_len, decoded_bytes,
//! items, watermark, ended_by and invalid reasons, per SSE stream its ordered events; the stray bytes and the
//! unfinished request bytes. Never journal lines (progress lines legitimately differ by chunking, R-1055).
//!
//! D/replay.json: the journal (the replay's, the only input of tui_path's proxy facts), the verdict (valid, problems,
//! divergences, the journal comparison), the metamorphic result with its seed (by default the first 8 bytes of the
//! calls file's sha256, so a rebuild gives the same file), the capture's account (the `end` record). Exit 0 when
//! valid, 1 when INVALID (the file is written either way).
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
use crate::proxy_env::{C2H, CALLS, Facts, H2C, Replay};
use crate::tui::{Opts, R, write_json};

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
        .map_or_else(|| dir.join("proxy.jsonl"), PathBuf::from);
    let out = opts
        .opt("out")
        .map_or_else(|| dir.join("replay.json"), PathBuf::from);
    let seed = match opts.opt("seed") {
        Some(s) => Some(s.parse::<u64>().map_err(|e| format!("--seed: {e}"))?),
        None => None,
    };
    let report = replay(&dir, &log, seed)?;
    write_json(&out, &report)?;
    Ok(if report["verdict"]["valid"] == true {
        0
    } else {
        1
    })
}

/// splitmix64: the seeded interior split offsets.
#[derive(Debug)]
struct Mix(u64);

impl Mix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

fn place(v: &Value) -> (usize, usize) {
    let n = |i: usize| {
        v.get(i)
            .and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0)
    };
    (n(0), n(1))
}

fn slice(file: &[u8], (base, len): (usize, usize)) -> Option<&[u8]> {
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

fn split<'a>(pieces: &[&'a [u8]], mix: &mut Mix) -> Vec<&'a [u8]> {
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

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The replay of the write-out in `dir` against the live journal `log`: replay.json's value.
pub fn replay(dir: &Path, log: &Path, seed: Option<u64>) -> R<Value> {
    let calls = std::fs::read(dir.join(CALLS))?;
    let files = [std::fs::read(dir.join(C2H))?, std::fs::read(dir.join(H2C))?];
    let live_text = std::fs::read_to_string(log)?;
    let mut problems: Vec<String> = Vec::new();
    let mut recs = Vec::new();
    let mut end = None;
    for (i, line) in calls.split(|b| *b == b'\n').enumerate() {
        if line.is_empty() {
            continue;
        }
        match serde_json::from_slice::<Value>(line) {
            Ok(v) if v["k"] == "end" => end = Some(v),
            Ok(v) if end.is_none() => recs.push(v),
            Ok(_) => problems.push(format!("calls line {i}: a record after the end record")),
            Err(e) => problems.push(format!("calls line {i}: not JSON: {e}")),
        }
    }
    let end = end.unwrap_or_else(|| {
        problems.push("no end record: the write-out did not finish".to_owned());
        Value::Null
    });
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
    let seed = seed.unwrap_or_else(|| {
        let d = Sha256::digest(&calls);
        u64::from_be_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]])
    });
    let mut index: BTreeMap<u64, [(usize, usize); 2]> = BTreeMap::new();
    for c in end["conns"].as_array().map_or(&[][..], Vec::as_slice) {
        if let Some(conn) = c["c"].as_u64() {
            index.insert(conn, [place(&c["c2h"]), place(&c["h2c"])]);
        }
    }
    let mut threads: BTreeMap<u64, Vec<&Value>> = BTreeMap::new();
    let mut owner: BTreeMap<u64, Option<u64>> = BTreeMap::new();
    for r in &recs {
        let conn = r["c"].as_u64();
        if let Some(c) = conn {
            threads.entry(c).or_default().push(r);
        }
        if r["k"] == "line"
            && let Some(j) = r["j"].as_u64()
        {
            owner.insert(j, conn);
        }
    }
    let mut replayed: BTreeMap<u64, String> = BTreeMap::new();
    let mut divergences = Vec::new();
    let mut mix = Mix(seed);
    let mut checked = Vec::new();
    let mut differences = Vec::new();
    for (conn, recs) in &threads {
        let streams = index.get(conn).copied().unwrap_or_default();
        let (Some(c2h), Some(h2c)) = (slice(&files[0], streams[0]), slice(&files[1], streams[1]))
        else {
            problems.push(format!(
                "connection {conn}: its streams lie outside the capture files"
            ));
            continue;
        };
        let env = Replay::new(recs.clone(), c2h, h2c);
        Relay::new(*conn, &env, Arc::new(Counts::default())).run();
        let written = usize::try_from(crate::proxy_env::Env::totals(&env).client_written)
            .unwrap_or(usize::MAX)
            .min(h2c.len());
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
    // The journal: the replayed lines where a connection wrote them, the lifecycle lines from the live journal.
    let mut live: BTreeMap<u64, &str> = BTreeMap::new();
    for (i, text) in live_text.lines().enumerate() {
        match serde_json::from_str::<Value>(text)
            .ok()
            .and_then(|v| v["seq"].as_u64())
        {
            Some(seq) => {
                live.insert(seq, text);
            }
            None => problems.push(format!("live journal line {i}: no seq")),
        }
    }
    let mut mismatches = Vec::new();
    for (j, who) in &owner {
        if who.is_none() {
            continue;
        }
        match (live.get(j), replayed.get(j)) {
            (Some(a), Some(b)) if *a == b.as_str() => {}
            (a, b) => {
                mismatches.push(json!({"seq": j, "live": a.is_some(), "replay": b.is_some()}))
            }
        }
    }
    for j in replayed.keys() {
        if owner.get(j).is_none_or(Option::is_none) {
            mismatches.push(
                json!({"seq": j, "live": live.contains_key(j), "replay": true, "unowned": true}),
            );
        }
    }
    let mut journal = Vec::new();
    let seqs: std::collections::BTreeSet<u64> =
        live.keys().chain(replayed.keys()).copied().collect();
    for j in seqs {
        let text = match owner.get(&j) {
            Some(Some(_)) => replayed.get(&j).map(String::as_str),
            _ => live.get(&j).copied(),
        };
        match text.and_then(|t| serde_json::from_str::<Value>(t).ok()) {
            Some(v) => journal.push(v),
            None => problems.push(format!("journal seq {j}: no line")),
        }
    }
    let equal = mismatches.is_empty();
    let valid = problems.is_empty() && divergences.is_empty() && equal && differences.is_empty();
    Ok(json!({
        "schema": "m4_measure.proxy_replay/1",
        "verdict": {"valid": valid, "problems": problems, "divergences": divergences,
                    "journal_equal": equal, "journal_mismatches": mismatches.iter().take(20).collect::<Vec<_>>()},
        "metamorphic": {"seed": seed, "connections": checked, "differences": differences},
        "capture": end,
        "journal": journal,
    }))
}

//! M4-T05 S5b-P component tests (REQ-012, REQ-064):
//! Uses a self-contained in-test Pi RPC frame generator (mirrored byte-for-byte with
//! `examples/m4_measure/block.rs`, verified by pinned frame digests) as the scripted `pi` agent of a debug host Run
//! for ~5 MiB message blocks (above the 4 MiB body bound) with small and large deltas. The host cases prove
//! from PUBLIC HTTP reads only
//! (`GET /v1/runs/{run}`, `GET /v1/runs/{run}/events`, `GET /v1/artifacts/{id}` with `Range`)
//! that the reassembled body is byte-identical (`sha256`) with all markers at their exact offsets.
//! Controlled-clock cases pin both inline and mixed storage for the same small deltas.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod m4measure_bound;
mod m4t05_s5b {
    pub(super) mod matrix;
}
mod pty;
mod t05;
mod world;

use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use std::io::{BufWriter, Write as _};
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use world::{R, World};

const FIVE_MIB: usize = 5 * 1024 * 1024;
// 20-byte multi-byte UTF-8 filler mirrored verbatim from `crates/hoh-app/examples/m4_measure/block.rs`
// so multi-byte UTF-8 (\u{2014}) traverses the product path and frames match `block.rs` byte-for-byte.
const FILLER: &str = "m4 block filler \u{2014} ";

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn push_filler(buf: &mut String, mut len: usize) {
    while len >= FILLER.len() {
        buf.push_str(FILLER);
        len -= FILLER.len();
    }
    if len > 0 {
        let mut cut = len;
        while cut > 0 && !FILLER.is_char_boundary(cut) {
            cut -= 1;
        }
        buf.push_str(&FILLER[..cut]);
        for _ in 0..(len - cut) {
            buf.push(' ');
        }
    }
}

/// Streaming body source mirrored verbatim from `crates/hoh-app/examples/m4_measure/block.rs`.
struct BodyStream {
    segments: Vec<(usize, String)>,
    pos: usize,
    total: usize,
    pending: String,
    pending_off: usize,
}

impl BodyStream {
    fn new(
        total: usize,
        first: String,
        middle_offset: usize,
        middle: String,
        last_offset: usize,
        last: String,
    ) -> Self {
        Self {
            segments: vec![(0, first), (middle_offset, middle), (last_offset, last)],
            pos: 0,
            total,
            pending: String::new(),
            pending_off: 0,
        }
    }

    fn next_chunk(&mut self, max_bytes: usize) -> Option<String> {
        if self.pos >= self.total {
            return None;
        }
        let target = max_bytes.min(self.total - self.pos);
        let mut out = String::with_capacity(target);
        while out.len() < target && self.pos < self.total {
            if self.pending_off < self.pending.len() {
                let avail = &self.pending[self.pending_off..];
                let need = target - out.len();
                let mut take = avail.len().min(need);
                while take > 0 && !avail.is_char_boundary(take) {
                    take -= 1;
                }
                if take == 0 {
                    break;
                }
                out.push_str(&avail[..take]);
                self.pending_off += take;
                self.pos += take;
                continue;
            }
            self.pending.clear();
            self.pending_off = 0;

            if let Some((_, marker)) = self.segments.iter().find(|(off, _)| *off == self.pos) {
                self.pending.push_str(marker);
            } else {
                let next_boundary = self
                    .segments
                    .iter()
                    .map(|(off, _)| *off)
                    .find(|off| *off > self.pos)
                    .unwrap_or(self.total);
                let fill_len = (next_boundary - self.pos).min(target - out.len() + FILLER.len());
                let fill_len = fill_len.min(next_boundary - self.pos);
                push_filler(&mut self.pending, fill_len);
            }
        }
        Some(out)
    }
}

/// Self-contained Pi RPC message block frame generator mirrored verbatim from `examples/m4_measure/block.rs`
/// so `cargo test -p hoh-app --locked --test m4t05_s5b` passes from a fresh `CARGO_TARGET_DIR` without a
/// pre-built `examples/m4_measure` binary, `#[path]`, `include!`, or nested cargo (R-101, R-201).
fn write_pi_rpc_block_frames(
    out: &mut impl std::io::Write,
    total_bytes: usize,
    delta_bytes: usize,
    prefix: &str,
    response_id: &str,
) -> R<String> {
    let first = format!("{prefix}-FIRST");
    let middle = format!("{prefix}-MIDDLE");
    let last = format!("{prefix}-LAST");
    let mid_off = total_bytes / 2;
    let last_off = total_bytes - last.len();

    let start = json!({
        "type": "message_start",
        "message": { "role": "assistant", "responseId": response_id, "content": [] }
    })
    .to_string();
    writeln!(out, "{start}")?;

    let mut hasher = Sha256::new();
    let mut emitted = 0usize;
    let mut stream = BodyStream::new(total_bytes, first, mid_off, middle, last_off, last);
    while let Some(chunk) = stream.next_chunk(delta_bytes) {
        hasher.update(chunk.as_bytes());
        emitted += chunk.len();
        let upd = json!({
            "type": "message_update",
            "message": { "role": "assistant", "responseId": response_id },
            "assistantMessageEvent": {
                "type": "text_delta",
                "contentIndex": 0,
                "delta": chunk
            }
        })
        .to_string();
        writeln!(out, "{upd}")?;
    }
    if emitted != total_bytes {
        return Err(format!("generated body len {emitted} != {total_bytes}").into());
    }

    let end_frame = json!({
        "type": "message_end",
        "message": {
            "role": "assistant",
            "responseId": response_id,
            "content": [{"type": "text", "text": ""}]
        }
    })
    .to_string();
    writeln!(out, "{end_frame}")?;

    let digest: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(digest)
}

struct HttpResponse {
    status: u16,
    body: Vec<u8>,
}

async fn http_get(
    port: u16,
    token: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
) -> R<HttpResponse> {
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
    let mut req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-HoH-Token: {token}\r\nConnection: close\r\n"
    );
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await?;
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(30), stream.read_to_end(&mut raw)).await??;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("malformed HTTP response")?;
    let head = std::str::from_utf8(&raw[..split])?;
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .ok_or("missing HTTP status")?
        .parse()?;
    let chunked = head.lines().any(|l| {
        l.to_ascii_lowercase()
            .starts_with("transfer-encoding: chunked")
    });
    let rest = &raw[split + 4..];
    let body = if chunked {
        decode_chunked(rest)?
    } else {
        rest.to_vec()
    };
    Ok(HttpResponse { status, body })
}

fn decode_chunked(mut input: &[u8]) -> R<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let end = input
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or("truncated chunk size")?;
        let line = std::str::from_utf8(&input[..end])?;
        let size = usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16)?;
        input = &input[end + 2..];
        if size == 0 {
            break;
        }
        if input.len() < size + 2 {
            return Err("truncated chunk body".into());
        }
        out.extend_from_slice(&input[..size]);
        input = &input[size + 2..];
    }
    Ok(out)
}

fn install_pi_block_launcher(world: &World, frames_path: &Path, done_flag: &Path) -> R {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/protocol/pi/1.5.0")
        .canonicalize()?;
    let script = format!(
        r#####"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path

FIXTURES = Path({fixtures:?})
FRAMES = Path({frames_path:?})
DONE_FLAG = Path({done_flag:?})

args = sys.argv[1:]
if args and args[0] == "--version":
    print("1.5.0")
    sys.exit(0)
if args and args[0] == "--help":
    sys.stdout.write((FIXTURES / "help.txt").read_text(encoding="utf-8"))
    sys.exit(0)

session = args[args.index("--session-id") + 1]
sdir = Path(args[args.index("--session-dir") + 1])
sdir.mkdir(parents=True, exist_ok=True)
sfile = sdir / f"2026-12-12T00-00-00-000Z_{{session}}.jsonl"
if not sfile.exists():
    sfile.write_text(json.dumps({{"type":"session","version":3,"id":session,"timestamp":"2026-12-12T00:00:00.000Z","cwd":os.getcwd()}}) + "\n", encoding="utf-8")

recorded = [json.loads(line) for line in (FIXTURES / "rpc-prompt/stdout.jsonl").read_text(encoding="utf-8").splitlines() if line.strip()]

def emit(obj):
    sys.stdout.write(json.dumps(obj, ensure_ascii=False) + "\n")
    sys.stdout.flush()

def parse_ident(msg):
    start = msg.find("#### 本次 Attempt")
    out = {{}}
    if start < 0:
        return out
    for line in msg[start:].splitlines()[1:]:
        if line.startswith("#"):
            break
        if line.startswith("- ") and "：" in line:
            k, v = line[2:].split("：", 1)
            out[k.split("（", 1)[0].strip()] = v.strip()
    return out

for line in sys.stdin:
    try:
        m = json.loads(line)
    except ValueError:
        continue
    if m.get("type") == "get_state":
        st = json.loads(json.dumps(recorded[0]))
        st["id"] = m.get("id")
        st["data"]["sessionId"] = session
        st["data"]["sessionFile"] = str(sfile)
        emit(st)
    elif m.get("type") == "prompt":
        emit(dict(recorded[1], id=m.get("id")))
        emit({{"type": "agent_start"}})
        emit({{"type": "turn_start"}})
        with open(FRAMES, "r", encoding="utf-8") as f:
            for fline in f:
                sys.stdout.write(fline)
                sys.stdout.flush()
        DONE_FLAG.write_text("1\n", encoding="utf-8")
        ident = parse_ident(m.get("message", ""))
        if "输出文件" in ident:
            tr = {{
                "schema_version": "1.0",
                "run_id": ident["run_id"],
                "task_id": ident["task_id"],
                "attempt_id": ident["attempt_id"],
                "role": ident["role"],
                "role_epoch": int(ident["role_epoch"]),
                "status": "COMPLETED",
                "summary": "s5bp block producer",
                "candidate_id": None,
                "evidence": [],
                "issues": [],
                "next_action": "done",
            }}
            with open(ident["输出文件"], "a", encoding="utf-8") as f:
                f.write(json.dumps(tr, ensure_ascii=False) + "\n")
        emit({{"type": "turn_end", "message": {{"role": "assistant", "content": [{{"type": "text", "text": ""}}], "stopReason": "stop", "responseId": "s5bp-msg"}}, "toolResults": []}})
        emit({{"type": "agent_end", "messages": [], "willRetry": False}})
        emit({{"type": "agent_settled", "aborted": False}})
        break
"#####
    );
    let pi_path = world.bin().join("pi");
    std::fs::write(&pi_path, script)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&pi_path)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&pi_path, perms)?;
    }
    Ok(())
}

struct Reassembled {
    block_events: Vec<Value>,
    watermark: i64,
    body: Vec<u8>,
    inline_parts: usize,
    segment_parts: usize,
    event_count: usize,
    complete_count: usize,
    end_is_last: bool,
}

async fn reassemble_public_message(port: u16, token: &str, run_id: &str) -> R<Reassembled> {
    let run_resp = http_get(port, token, &format!("/v1/runs/{run_id}"), &[]).await?;
    if run_resp.status != 200 {
        return Err(format!("GET /v1/runs/{run_id} failed: {}", run_resp.status).into());
    }
    let run_json: Value = serde_json::from_slice(&run_resp.body)?;
    let watermark = run_json["watermark"]
        .as_i64()
        .or_else(|| run_json["snapshot_watermark"].as_i64())
        .ok_or("missing watermark")?;

    let mut events = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let path = match &cursor {
            None => format!("/v1/runs/{run_id}/events?after_seq=0&watermark={watermark}&limit=200"),
            Some(c) => format!(
                "/v1/runs/{run_id}/events?after_seq=0&watermark={watermark}&limit=200&cursor={c}"
            ),
        };
        let resp = http_get(port, token, &path, &[]).await?;
        if resp.status != 200 {
            return Err(format!("GET {path} failed: {}", resp.status).into());
        }
        let page: Value = serde_json::from_slice(&resp.body)?;
        let items = page["items"]
            .as_array()
            .ok_or("missing items in events page")?;
        for item in items {
            if item["kind"] == "public.message" {
                events.push(item.clone());
            }
        }
        match page["next_cursor"].as_str() {
            Some(next) if !next.is_empty() => cursor = Some(next.to_owned()),
            _ => break,
        }
    }

    // Group by block_id and pick the largest block (our produced message block).
    let mut by_block: std::collections::BTreeMap<String, Vec<Value>> =
        std::collections::BTreeMap::new();
    for ev in events {
        let bid = ev["payload"]["block_id"].as_str().unwrap_or("").to_owned();
        by_block.entry(bid).or_default().push(ev);
    }
    let (_, mut block_events) = by_block
        .into_iter()
        .max_by_key(|(_, evs)| evs.len())
        .ok_or("no public.message events found")?;
    block_events.sort_by_key(|ev| {
        (
            ev["payload"]["first_offset"].as_u64().unwrap_or(0),
            ev["seq"].as_i64().unwrap_or(0),
        )
    });

    let mut body = Vec::new();
    let mut inline_parts = 0usize;
    let mut segment_parts = 0usize;
    let mut complete_count = 0usize;
    let event_count = block_events.len();
    let mut end_is_last = false;

    for (idx, ev) in block_events.iter().enumerate() {
        let p = &ev["payload"];
        let first_offset = p["first_offset"].as_u64().unwrap_or(0) as usize;
        let is_complete = p["complete"].as_bool() == Some(true);
        if is_complete {
            complete_count += 1;
            if idx + 1 == event_count {
                end_is_last = true;
            }
        }
        if let Some(text) = p["text"].as_str() {
            if !text.is_empty() {
                if body.len() != first_offset {
                    return Err(format!(
                        "inline part offset mismatch: body.len()={} != first_offset={}",
                        body.len(),
                        first_offset
                    )
                    .into());
                }
                body.extend_from_slice(text.as_bytes());
                inline_parts += 1;
            } else if is_complete && body.len() != first_offset {
                return Err(format!(
                    "complete end event offset mismatch: body.len()={} != first_offset={}",
                    body.len(),
                    first_offset
                )
                .into());
            }
        } else if let Some(refs) = p["refs"].as_array() {
            if body.len() != first_offset {
                return Err(format!(
                    "segment part offset mismatch: body.len()={} != first_offset={}",
                    body.len(),
                    first_offset
                )
                .into());
            }
            for r in refs {
                let art_id = r["artifact_id"]
                    .as_str()
                    .ok_or("missing artifact_id in refs")?;
                let seg_bytes = r["bytes"].as_u64().ok_or("missing bytes in refs")?;
                if seg_bytes == 0 {
                    continue;
                }
                let range = format!("bytes=0-{}", seg_bytes - 1);
                let encoded_id = art_id
                    .replace('%', "%25")
                    .replace('/', "%2F")
                    .replace(':', "%3A");
                let resp = http_get(
                    port,
                    token,
                    &format!("/v1/artifacts/{encoded_id}"),
                    &[("Range", &range)],
                )
                .await?;
                if resp.status != 206 && resp.status != 200 {
                    return Err(format!(
                        "GET /v1/artifacts/{art_id} Range {range} returned {}",
                        resp.status
                    )
                    .into());
                }
                if resp.body.len() as u64 != seg_bytes {
                    return Err(format!(
                        "segment {art_id} length mismatch: got {} != {seg_bytes}",
                        resp.body.len()
                    )
                    .into());
                }
                body.extend_from_slice(&resp.body);
                segment_parts += 1;
            }
        }
    }

    Ok(Reassembled {
        block_events,
        watermark,
        body,
        inline_parts,
        segment_parts,
        event_count,
        complete_count,
        end_is_last,
    })
}

async fn run_five_mib_case(delta_bytes: usize, expect_segments: bool) -> R {
    let world = World::new()?;
    let frames_path = world
        .project()
        .join(format!(".hoh-s5bp-frames-{delta_bytes}.jsonl"));
    let done_flag = world
        .project()
        .join(format!(".hoh-s5bp-done-{delta_bytes}.flag"));

    // R-101: produce the Pi RPC JSONL frames directly in-process (no pre-built example binary, no #[path], no nested cargo).
    let prefix = "S5BP";
    let expected_sha = {
        let file = std::fs::File::create(&frames_path)?;
        let mut writer = BufWriter::new(file);
        let sha =
            write_pi_rpc_block_frames(&mut writer, FIVE_MIB, delta_bytes, prefix, "s5bp-msg")?;
        writer.flush()?;
        sha
    };

    // Configure developer role to use pi so the first task of a started Run invokes our scripted pi binary.
    world.commit_project(&world::fixture_spec())?;
    world.init_store().await?;
    world.seed_spec()?;
    world.configure(
        &[
            ("commander", "codex"),
            ("cto", "claude"),
            ("developer", "pi"),
            ("qa", "pi"),
            ("reviewer", "claude"),
            ("researcher", "pi"),
        ],
        "",
    )?;
    install_pi_block_launcher(&world, &frames_path, &done_flag)?;
    world.register()?;

    let host = world.start_host().await?;
    let port = host.port;
    let token = host.token.clone();

    let result: R = async {
        let run =
            world::start_run(&host, &format!("s5bp-{delta_bytes}"), "s5bp message block").await?;
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            let resp = http_get(port, &token, &format!("/v1/runs/{run}"), &[]).await?;
            if resp.status == 200 {
                let v: Value = serde_json::from_slice(&resp.body)?;
                let state = v["state"].as_str().unwrap_or("");
                if matches!(state, "COMPLETED" | "FAILED" | "CANCELLED") || done_flag.is_file() {
                    if done_flag.is_file() {
                        // R-103: wait for the host to commit the block's complete=true end event at body end N.
                        let ev_deadline = Instant::now() + Duration::from_secs(15);
                        while Instant::now() < ev_deadline {
                            if let Ok(re) = reassemble_public_message(port, &token, &run).await
                                && re.body.len() == FIVE_MIB
                                && re.complete_count == 1
                            {
                                break;
                            }
                            tokio::time::sleep(Duration::from_millis(100)).await;
                        }
                    }
                    break;
                }
            }
            if Instant::now() >= deadline {
                let diag = http_get(port, &token, &format!("/v1/runs/{run}"), &[])
                    .await
                    .map(|r| String::from_utf8_lossy(&r.body).into_owned())
                    .unwrap_or_default();
                return Err(format!("timed out waiting for s5bp run to finish: {diag}").into());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        let reassembled = reassemble_public_message(port, &token, &run).await?;
        // R-103: bind the block's end (exactly one complete=true end event of that block, at body end N, under one watermark).
        if reassembled.complete_count != 1 || !reassembled.end_is_last {
            return Err(format!(
                "block end not bound: complete_count={} end_is_last={} events={} inline={} segments={} body_len={}",
                reassembled.complete_count,
                reassembled.end_is_last,
                reassembled.event_count,
                reassembled.inline_parts,
                reassembled.segment_parts,
                reassembled.body.len()
            )
            .into());
        }
        if reassembled.body.len() != FIVE_MIB {
            return Err(format!(
                "reassembled length mismatch: got {} != {FIVE_MIB} (events={}, inline={}, segments={})",
                reassembled.body.len(),
                reassembled.event_count,
                reassembled.inline_parts,
                reassembled.segment_parts
            )
            .into());
        }
        let actual_sha = sha256_hex(&reassembled.body);
        if actual_sha != expected_sha {
            return Err(format!(
                "reassembled sha256 mismatch: got {actual_sha} != {expected_sha}"
            )
            .into());
        }

        let body_str = std::str::from_utf8(&reassembled.body)?;
        // Independently derive expected marker texts and exact offsets from (FIVE_MIB, prefix).
        let exp_first = format!("{prefix}-FIRST");
        let exp_middle = format!("{prefix}-MIDDLE");
        let exp_last = format!("{prefix}-LAST");
        let expected_markers = [
            ("first", exp_first.as_str(), 0usize),
            ("middle", exp_middle.as_str(), FIVE_MIB / 2),
            ("last", exp_last.as_str(), FIVE_MIB - exp_last.len()),
        ];
        for (name, text, offset) in expected_markers {
            if &body_str[offset..offset + text.len()] != text {
                return Err(format!("marker {name} ({text}) not at offset {offset}").into());
            }
            let count = body_str
                .as_bytes()
                .windows(text.len())
                .filter(|w| *w == text.as_bytes())
                .count();
            if count != 1 {
                return Err(format!("marker {name} ({text}) occurred {count} times").into());
            }
        }

        if expect_segments {
            if reassembled.segment_parts == 0 {
                return Err(format!(
                    "expected >16 KiB deltas to be stored as public_segments, got inline={} segments={}",
                    reassembled.inline_parts, reassembled.segment_parts
                )
                .into());
            }
        } else {
            let (inline_parts, segments) = small_delta_shape(
                reassembled.block_events.iter().map(|event| &event["payload"]),
            )?;
            if inline_parts != reassembled.inline_parts || segments.len() != reassembled.segment_parts {
                return Err("stored and reassembled part counts differ".into());
            }
        }

        // R-114: record both shape counts on success.
        eprintln!(
            "s5bp shape delta={delta_bytes} watermark={} events={} inline_parts={} segment_parts={} complete_count={}",
            reassembled.watermark,
            reassembled.event_count,
            reassembled.inline_parts,
            reassembled.segment_parts,
            reassembled.complete_count
        );
        Ok(())
    }
    .await;

    // R-114: always wait for host reaping and verify shutdown succeeded.
    let shutdown_ok = host.shutdown().await;
    result?;
    if !shutdown_ok {
        return Err("host.shutdown() returned false".into());
    }
    Ok(())
}

#[tokio::test]
async fn s5bp_five_mib_message_small_deltas_reassembles_byte_identically() -> R {
    run_five_mib_case(4096, false).await
}

#[tokio::test]
async fn s5bp_five_mib_message_large_deltas_reassembles_byte_identically() -> R {
    run_five_mib_case(65536, true).await
}

#[test]
fn s5bp_component_generator_matches_pinned_block_rs_digests() -> R {
    // R-201: pinned (byte_len, sha256) of emitted Pi RPC frames for (N=5 MiB, D, P="S5BP-PIN", response_id="resp-pin").
    // Mirrored verbatim in crates/hoh-app/examples/m4_measure/block.rs so any drift on either side fails.
    const PINNED: [(usize, usize, &str); 2] = [
        (
            4096,
            5_441_489,
            "6918e4ea42fd6e35da6958b6ad35d85c20a079201f4a2f159cddf8f37aaa42e5",
        ),
        (
            65536,
            5_255_489,
            "9b949429fa1e163061d5367a31d5bc4635b32c5b7614bc6cfe593dc195b9147e",
        ),
    ];
    for (delta_bytes, expected_len, expected_sha) in PINNED {
        let mut buf = Vec::new();
        write_pi_rpc_block_frames(&mut buf, FIVE_MIB, delta_bytes, "S5BP-PIN", "resp-pin")?;
        assert_eq!(
            buf.len(),
            expected_len,
            "frame byte length mismatch for delta_bytes={delta_bytes}"
        );
        assert_eq!(
            sha256_hex(&buf),
            expected_sha,
            "frame sha256 mismatch for delta_bytes={delta_bytes}"
        );
    }
    Ok(())
}

/// CR-028 §2.2 applies to published UTF-8 bytes. A timer flush can shift the
/// cuts of the held line tail even when every input delta is exactly 4 KiB.
fn small_delta_shape<'a>(payloads: impl Iterator<Item = &'a Value>) -> R<(usize, Vec<u64>)> {
    const INLINE_LIMIT: u64 = 16 << 10;
    let mut inline_parts = 0;
    let mut inline_bytes = 0;
    let mut segments = Vec::new();
    for payload in payloads {
        match (payload.get("text"), payload.get("refs")) {
            (Some(Value::String(text)), None) => {
                let len = text.len() as u64;
                if len > INLINE_LIMIT {
                    return Err(format!("oversized inline part: {len} bytes").into());
                }
                inline_parts += usize::from(len != 0);
                inline_bytes += len;
            }
            (None, Some(Value::Array(refs))) if !refs.is_empty() => {
                for segment in refs {
                    let len = segment["bytes"].as_u64().ok_or("missing segment length")?;
                    if len <= INLINE_LIMIT {
                        return Err(format!("undersized segment: {len} bytes").into());
                    }
                    segments.push(len);
                }
            }
            _ => return Err("expected exactly one of text or nonempty refs".into()),
        }
    }
    let segment_bytes: u64 = segments.iter().sum();
    if inline_bytes + segment_bytes != FIVE_MIB as u64 {
        return Err(format!(
            "stored byte count mismatch: inline={inline_bytes} segments={segment_bytes}"
        )
        .into());
    }
    Ok((inline_parts, segments))
}

// FLAKE-62 (REQ-012). Only seeding the attempt needs a debug build.
#[cfg(debug_assertions)]
mod controlled_flush {
    use super::*;
    use hoh_agents::compat::{
        Agent, CompatManifest, SUITE_SET_SHA256, Transport, admission::Admission,
    };
    use hoh_agents::public_stream::Normalizer;
    use hoh_core::persistence::Store;

    /// Replay the host case's frames with a fixed clock, advancing it at most once.
    /// Read back the committed messages in sequence order, including the final part.
    async fn stored_message(world: &World, flush_after: Option<usize>) -> R<(String, Vec<Value>)> {
        let entry = hoh_app::compat::register(&world.project(), Agent::Pi, &world.path())?.entry;
        let manifest = CompatManifest::new([(Agent::Pi, entry.clone())].into());
        let admission = Admission::of(Some(&manifest), Agent::Pi, &entry, &SUITE_SET_SHA256, None);
        let grant = admission.grant(Transport::Rpc);
        assert!(grant.granted().is_some(), "scripted Pi RPC not admitted");
        let mut normalizer = Normalizer::admitted_coalescing(&grant);

        let mut frames = Vec::new();
        let sha = write_pi_rpc_block_frames(&mut frames, FIVE_MIB, 4096, "S5BP", "s5bp-msg")?;
        let mut now = Instant::now();
        let mut parts = Vec::new();
        let mut deltas = 0;
        let mut offset = 0;
        for line in std::str::from_utf8(&frames)?.split_inclusive('\n') {
            let frame: Value = serde_json::from_str(line)?;
            parts.extend(normalizer.feed_at(&frame, offset, now));
            offset += line.len() as u64;
            if frame["type"] == "message_update" {
                assert_eq!(
                    frame["assistantMessageEvent"]["delta"]
                        .as_str()
                        .ok_or("missing text delta")?
                        .len(),
                    4096
                );
                deltas += 1;
                if flush_after == Some(deltas) {
                    now = normalizer
                        .next_flush_deadline()
                        .ok_or("missing text deadline")?;
                    parts.extend(normalizer.flush_due(now));
                    assert_eq!(normalizer.next_flush_deadline(), None);
                }
            }
        }
        assert_eq!(deltas, 1280);
        parts.extend(normalizer.flush());

        let mut options = hoh_app::host::HostConfig::new(&world.project()).store;
        options.wal_probe = Some(world::probe());
        let store = Store::open(&world.db(), options)?;
        store.debug_seed_public_attempt(&world.db()).await?;
        for part in parts {
            store.record_public("a", 1, part).await?;
        }
        let messages = store
            .reader()?
            .events("r")?
            .into_iter()
            .filter_map(|(kind, payload)| (kind == "public.message").then_some(payload))
            .collect();
        Ok((sha, messages))
    }

    async fn checked_shape(flush_after: Option<usize>) -> R<(usize, Vec<u64>)> {
        let world = World::new()?;
        let (expected_sha, messages) = stored_message(&world, flush_after).await?;
        let (inline_parts, sizes) = small_delta_shape(messages.iter())?;
        let mut body = Vec::with_capacity(FIVE_MIB);
        let mut complete_count = 0;
        for p in &messages {
            assert_eq!(p["block_id"], messages[0]["block_id"]);
            assert_eq!(
                p["first_offset"].as_u64(),
                Some(body.len() as u64),
                "noncontiguous part"
            );
            if p["complete"].as_bool().ok_or("missing complete flag")? {
                complete_count += 1;
            }
            if let Some(text) = p["text"].as_str() {
                body.extend_from_slice(text.as_bytes());
            } else {
                for segment in p["refs"].as_array().ok_or("missing refs")? {
                    let sha = segment["sha256"].as_str().ok_or("missing segment sha256")?;
                    let bytes = hoh_core::objects::get(&world.project(), sha)?;
                    assert_eq!(segment["bytes"].as_u64(), Some(bytes.len() as u64));
                    body.extend_from_slice(&bytes);
                }
            }
        }
        assert_eq!(complete_count, 1, "expected one complete event");
        assert_eq!(
            messages.len(),
            inline_parts + sizes.len(),
            "one body per event"
        );
        assert_eq!(
            messages.last().ok_or("no public message")?["complete"],
            true
        );
        assert_eq!(body.len(), FIVE_MIB);
        assert_eq!(sha256_hex(&body), expected_sha);
        let text = std::str::from_utf8(&body)?;
        for (marker, offset) in [
            ("S5BP-FIRST", 0),
            ("S5BP-MIDDLE", FIVE_MIB / 2),
            ("S5BP-LAST", FIVE_MIB - "S5BP-LAST".len()),
        ] {
            let mut hits = text.match_indices(marker);
            assert_eq!(hits.next(), Some((offset, marker)));
            assert_eq!(hits.next(), None, "duplicate marker {marker}");
        }
        eprintln!(
            "flush_after={flush_after:?} inline={inline_parts} segments={} bytes={sizes:?} events={} complete={complete_count} sha256={expected_sha}",
            sizes.len(),
            messages.len()
        );
        Ok((inline_parts, sizes))
    }

    #[tokio::test]
    async fn s5bp_early_flush_after_first_delta_reproduces_inline_only_failure() -> R {
        let (inline_parts, sizes) = checked_shape(Some(1)).await?;
        assert_eq!(inline_parts, 317);
        assert_eq!(sizes, [20 << 10, 28 << 10]);
        let old_host_would_pass = inline_parts > 0 && sizes.is_empty();
        assert!(
            !old_host_would_pass,
            "FLAKE-62 requires the old check to reject this shape"
        );
        Ok(())
    }

    #[tokio::test]
    async fn s5bp_no_early_flush_stores_320_inline_parts() -> R {
        assert_eq!(checked_shape(None).await?, (320, vec![]));
        Ok(())
    }

    #[tokio::test]
    async fn s5bp_early_flush_after_second_or_third_delta_pins_segment_sizes() -> R {
        assert_eq!(
            checked_shape(Some(2)).await?,
            (317, vec![24 << 10, 24 << 10])
        );
        assert_eq!(
            checked_shape(Some(3)).await?,
            (317, vec![28 << 10, 20 << 10])
        );
        Ok(())
    }
}

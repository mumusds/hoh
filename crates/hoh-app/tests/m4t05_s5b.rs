//! M4-T05 S5b-P component tests (REQ-012, REQ-064):
//! Runs `m4_measure agent --mode block --kind message` as the scripted `pi` agent of a debug host Run
//! for ~5 MiB message blocks (above the 4 MiB body bound) with small deltas (<= 16 KiB, inline parts)
//! and large deltas (> 16 KiB, public_segments), proving from PUBLIC HTTP reads only
//! (`GET /v1/runs/{run}`, `GET /v1/runs/{run}/events`, `GET /v1/artifacts/{id}` with `Range`)
//! that the reassembled body is byte-identical (`sha256`) with all markers at their exact offsets.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

mod pty;
mod world;

use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use world::{R, World};

const FIVE_MIB: usize = 5 * 1024 * 1024;

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn m4_measure_bin() -> R<PathBuf> {
    let exe = std::env::current_exe()?;
    // target/<profile>/deps/<test-bin> -> target/<profile>/examples/m4_measure
    let profile_dir = exe
        .parent()
        .and_then(Path::parent)
        .ok_or("cannot resolve target profile dir")?;
    let bin = profile_dir.join("examples").join("m4_measure");
    if !bin.is_file() {
        return Err(format!(
            "m4_measure example binary not found at {}; build with `--example m4_measure`",
            bin.display()
        )
        .into());
    }
    Ok(bin)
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

fn install_pi_block_launcher(
    world: &World,
    m4_measure: &Path,
    bytes: usize,
    delta_bytes: usize,
    marker_prefix: &str,
    record_path: &Path,
) -> R {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/protocol/pi/1.5.0")
        .canonicalize()?;
    let script = format!(
        r#####"#!/usr/bin/env python3
import json, os, subprocess, sys
from pathlib import Path

FIXTURES = Path({fixtures:?})
M4_MEASURE = Path({m4_measure:?})
RECORD = Path({record_path:?})
BYTES = {bytes}
DELTA_BYTES = {delta_bytes}
PREFIX = {marker_prefix:?}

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
        done = subprocess.run([
            str(M4_MEASURE), "agent",
            "--mode", "block",
            "--kind", "message",
            "--bytes", str(BYTES),
            "--delta-bytes", str(DELTA_BYTES),
            "--marker-prefix", PREFIX,
            "--response-id", "s5bp-msg",
            "--record", str(RECORD),
        ], check=False)
        if done.returncode != 0:
            sys.exit(done.returncode)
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
    body: Vec<u8>,
    inline_parts: usize,
    segment_parts: usize,
    event_count: usize,
}

async fn reassemble_public_message(port: u16, token: &str, run_id: &str) -> R<Reassembled> {
    let run_resp = http_get(port, token, &format!("/v1/runs/{run_id}"), &[]).await?;
    assert_eq!(run_resp.status, 200, "GET /v1/runs/{run_id} failed");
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
        assert_eq!(resp.status, 200, "GET {path} failed");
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
    let event_count = block_events.len();

    for ev in &block_events {
        let p = &ev["payload"];
        let first_offset = p["first_offset"].as_u64().unwrap_or(0) as usize;
        if let Some(text) = p["text"].as_str() {
            if !text.is_empty() {
                assert_eq!(
                    body.len(),
                    first_offset,
                    "inline part offset mismatch: body.len()={} != first_offset={}",
                    body.len(),
                    first_offset
                );
                body.extend_from_slice(text.as_bytes());
                inline_parts += 1;
            }
        } else if let Some(refs) = p["refs"].as_array() {
            assert_eq!(
                body.len(),
                first_offset,
                "segment part offset mismatch: body.len()={} != first_offset={}",
                body.len(),
                first_offset
            );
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
                assert!(
                    resp.status == 206 || resp.status == 200,
                    "GET /v1/artifacts/{art_id} Range {range} returned {}",
                    resp.status
                );
                assert_eq!(
                    resp.body.len() as u64,
                    seg_bytes,
                    "segment {art_id} length mismatch"
                );
                body.extend_from_slice(&resp.body);
                segment_parts += 1;
            }
        }
    }

    Ok(Reassembled {
        body,
        inline_parts,
        segment_parts,
        event_count,
    })
}

async fn run_five_mib_case(delta_bytes: usize, expect_segments: bool) -> R {
    let m4_measure = m4_measure_bin()?;
    let world = World::new()?;
    let record_path = world
        .project()
        .join(format!(".hoh-s5bp-record-{delta_bytes}.json"));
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
    install_pi_block_launcher(
        &world,
        &m4_measure,
        FIVE_MIB,
        delta_bytes,
        "S5BP",
        &record_path,
    )?;
    world.register()?;

    let host = world.start_host().await?;
    let port = host.port;
    let token = host.token.clone();

    let result: R = async {
        let run = world::start_run(&host, &format!("s5bp-{delta_bytes}"), "s5bp message block").await?;
        let deadline = Instant::now() + Duration::from_secs(90);
        loop {
            let resp = http_get(port, &token, &format!("/v1/runs/{run}"), &[]).await?;
            if resp.status == 200 {
                let v: Value = serde_json::from_slice(&resp.body)?;
                let state = v["state"].as_str().unwrap_or("");
                if matches!(state, "COMPLETED" | "FAILED" | "CANCELLED") || record_path.is_file() {
                    if record_path.is_file() {
                        // Wait briefly for the host to commit message_end.
                        let ev_deadline = Instant::now() + Duration::from_secs(15);
                        while Instant::now() < ev_deadline {
                            if let Ok(re) = reassemble_public_message(port, &token, &run).await
                                && re.body.len() == FIVE_MIB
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

        let record_text = std::fs::read_to_string(&record_path)?;
        let record: Value = serde_json::from_str(&record_text)?;
        assert_eq!(record["bytes"].as_u64(), Some(FIVE_MIB as u64));
        assert_eq!(record["delta_bytes"].as_u64(), Some(delta_bytes as u64));
        let expected_sha = record["sha256"].as_str().ok_or("missing sha256")?;

        let reassembled = reassemble_public_message(port, &token, &run).await?;
        assert_eq!(
            reassembled.body.len(),
            FIVE_MIB,
            "reassembled length mismatch (events={}, inline={}, segments={})",
            reassembled.event_count,
            reassembled.inline_parts,
            reassembled.segment_parts
        );
        assert_eq!(
            sha256_hex(&reassembled.body),
            expected_sha,
            "reassembled sha256 mismatch"
        );

        let body_str = std::str::from_utf8(&reassembled.body)?;
        let markers = record["markers"].as_array().ok_or("missing markers")?;
        assert_eq!(markers.len(), 3);
        for m in markers {
            let text = m["text"].as_str().ok_or("missing marker text")?;
            let offset = m["byte_offset"].as_u64().ok_or("missing byte_offset")? as usize;
            assert_eq!(
                &body_str[offset..offset + text.len()],
                text,
                "marker {} not at offset {}",
                m["name"],
                offset
            );
            assert_eq!(body_str.matches(text).count(), 1, "marker {} not unique", m["name"]);
        }

        if expect_segments {
            assert!(
                reassembled.segment_parts > 0,
                "expected >16 KiB deltas to be stored as public_segments, got inline={} segments={}",
                reassembled.inline_parts,
                reassembled.segment_parts
            );
        } else {
            assert!(
                reassembled.inline_parts > 0 && reassembled.segment_parts == 0,
                "expected <=16 KiB deltas to be stored as inline parts, got inline={} segments={}",
                reassembled.inline_parts,
                reassembled.segment_parts
            );
        }
        Ok(())
    }
    .await;

    host.shutdown().await;
    result
}

#[tokio::test]
async fn s5bp_five_mib_message_small_deltas_reassembles_byte_identically() -> R {
    run_five_mib_case(4096, false).await
}

#[tokio::test]
async fn s5bp_five_mib_message_large_deltas_reassembles_byte_identically() -> R {
    run_five_mib_case(65536, true).await
}

//! Parametric public MESSAGE block producer for M4-T05 S5b-P / M4-T10 (REQ-012, REQ-064).
//!
//! Speaks Pi RPC (`message_start` / `message_update` `text_delta` / `message_end`), which is the native protocol
//! whose message text the product streams via `push_delta` without any hold workaround (`crates/hoh-agents/src/public_stream.rs:1586-1635`)
//! and is already launched through the product in `crates/hoh-app/tests/world/mod.rs:971-1048`.

use rustix::time::{ClockId, clock_gettime};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest as _, Sha256};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// Product adapter frame limit (`crates/hoh-agents/src/frame.rs:26`). Every emitted JSONL line (including `\n`)
/// must be `<= FRAME_LIMIT`.
pub const FRAME_LIMIT: usize = 1 << 20;

/// Multi-byte UTF-8 filler so delta splitting genuinely exercises UTF-8 char boundaries and never triggers redaction.
const FILLER: &str = "m4 block filler \u{2014} ";

/// Product redaction keywords (`crates/hoh-agents/src/public_stream.rs:1886-1900`, private to `hoh-agents`).
/// Any line containing one of these (ASCII case-insensitive) is redacted whole by the product.
const SECRET_KEYWORDS: [&str; 10] = [
    "authorization:",
    "bearer ",
    "api_key",
    "api-key",
    "apikey",
    "password",
    "access_token",
    "secret",
    "private_key",
    "token=",
];

fn line_contains_secret(line: &str) -> bool {
    let low = line.to_ascii_lowercase();
    SECRET_KEYWORDS.iter().any(|needle| low.contains(needle))
}

fn clock_seconds(id: ClockId) -> f64 {
    let ts = clock_gettime(id);
    ts.tv_sec as f64 + (ts.tv_nsec as f64) / 1_000_000_000.0
}

fn count_overlapping(haystack: &str, needle: &str) -> usize {
    if needle.is_empty() || needle.len() > haystack.len() {
        return 0;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .filter(|w| *w == needle.as_bytes())
        .count()
}

/// Build a compact representative body with the exact same marker-boundary and interior filler
/// substrings as the full `total`-byte body, so overlapping marker uniqueness and redaction checks
/// run in O(marker_len) time and memory even for 100 MiB blocks.
fn representative_body(first: &str, gap1: usize, middle: &str, gap2: usize, last: &str) -> String {
    let max_m = first.len().max(middle.len()).max(last.len());
    let cap = 2 * (max_m + FILLER.len());
    let shrink = |gap: usize| -> usize {
        if gap <= cap {
            gap
        } else {
            let excess = gap - cap;
            let drop_full = (excess / FILLER.len()) * FILLER.len();
            gap - drop_full
        }
    };
    let g1 = shrink(gap1);
    let g2 = shrink(gap2);
    let mut out = String::with_capacity(first.len() + g1 + middle.len() + g2 + last.len());
    out.push_str(first);
    push_filler(&mut out, g1);
    out.push_str(middle);
    push_filler(&mut out, g2);
    out.push_str(last);
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marker {
    pub name: String,
    pub text: String,
    pub byte_offset: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockSpec {
    pub kind: String,
    pub bytes: usize,
    pub delta_bytes: usize,
    pub marker_prefix: String,
    pub response_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockRecord {
    pub kind: String,
    pub protocol: String,
    pub bytes: usize,
    pub delta_bytes: usize,
    pub sha256: String,
    pub markers: Vec<Marker>,
    pub lines: u64,
    pub max_line_bytes: usize,
    pub elapsed_s: f64,
    pub first_line_monotonic_s: f64,
    pub first_line_realtime_s: f64,
}

/// Append `len` bytes of valid UTF-8 filler (`FILLER` repeated, padded with ASCII spaces at the tail) to `buf`.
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

/// Streaming body source that yields exact `total` bytes of valid UTF-8 with `first`, `middle`, `last` markers
/// at their exact byte offsets without materializing the entire body in memory.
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
                    // The next UTF-8 char is larger than remaining space in this chunk; end chunk here.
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

fn write_checked_line(
    out: &mut dyn Write,
    line: &str,
    lines: &mut u64,
    max_line_bytes: &mut usize,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let total = line.len() + 1;
    if total > FRAME_LIMIT {
        return Err(format!(
            "emitted line {total} bytes exceeds FRAME_LIMIT ({FRAME_LIMIT} / 1 MiB)"
        )
        .into());
    }
    out.write_all(line.as_bytes())?;
    out.write_all(b"\n")?;
    *lines += 1;
    *max_line_bytes = (*max_line_bytes).max(total);
    Ok(())
}

/// Emit a parametric MESSAGE block as Pi RPC JSONL frames to `out` and return its [`BlockRecord`].
pub fn emit_message_block(
    out: &mut dyn Write,
    spec: &BlockSpec,
) -> Result<BlockRecord, Box<dyn std::error::Error + Send + Sync>> {
    if spec.kind != "message" {
        return Err(format!(
            "only --kind message is supported in S5b-P (got {:?}; Tool streaming waits for DC-T05-TOOLSTREAM)",
            spec.kind
        )
        .into());
    }
    if spec.delta_bytes == 0 {
        return Err("--delta-bytes must be positive".into());
    }
    if spec.delta_bytes < 4 {
        return Err("--delta-bytes must be at least 4 to hold any UTF-8 scalar".into());
    }
    if spec.delta_bytes >= FRAME_LIMIT {
        return Err(format!(
            "--delta-bytes {} cannot fit in FRAME_LIMIT ({FRAME_LIMIT} / 1 MiB)",
            spec.delta_bytes
        )
        .into());
    }

    if spec.marker_prefix.contains('\n') || spec.marker_prefix.contains('\r') {
        return Err("--marker-prefix must not contain CR or LF".into());
    }
    if line_contains_secret(&spec.marker_prefix) {
        return Err(format!(
            "--marker-prefix {:?} triggers product redaction (crates/hoh-agents/src/public_stream.rs:1886-1900)",
            spec.marker_prefix
        )
        .into());
    }

    let first_text = format!("{}-FIRST", spec.marker_prefix);
    let middle_text = format!("{}-MIDDLE", spec.marker_prefix);
    let last_text = format!("{}-LAST", spec.marker_prefix);
    let first_offset = 0usize;
    let mid_target = spec.bytes / 2;
    if spec.bytes < last_text.len() {
        return Err(format!(
            "--bytes {} is too small for LAST marker ({} bytes)",
            spec.bytes,
            last_text.len()
        )
        .into());
    }
    let last_offset = spec.bytes - last_text.len();
    if mid_target < first_text.len() || mid_target + middle_text.len() > last_offset {
        return Err(format!(
            "--bytes {} cannot place MIDDLE ({} B) at floor(N/2)={} without colliding with FIRST (0..{}) or LAST ({}..{})",
            spec.bytes,
            middle_text.len(),
            mid_target,
            first_text.len(),
            last_offset,
            spec.bytes
        )
        .into());
    }
    let middle_offset = mid_target;

    let sample = representative_body(
        &first_text,
        middle_offset - first_text.len(),
        &middle_text,
        last_offset - (middle_offset + middle_text.len()),
        &last_text,
    );
    if line_contains_secret(&sample) {
        return Err(format!(
            "--marker-prefix {:?} produces body text that triggers product redaction",
            spec.marker_prefix
        )
        .into());
    }
    for (name, text) in [
        ("first", &first_text),
        ("middle", &middle_text),
        ("last", &last_text),
    ] {
        let count = count_overlapping(&sample, text);
        if count != 1 {
            return Err(format!(
                "marker {name} ({text:?}) occurs {count} times in the body (including overlapping); choose another prefix or size"
            )
            .into());
        }
    }

    let start_frame = json!({
        "type": "message_start",
        "message": {
            "role": "assistant",
            "responseId": spec.response_id,
            "content": []
        }
    })
    .to_string();
    if start_frame.len() + 1 > FRAME_LIMIT {
        return Err(format!(
            "message_start frame {} bytes exceeds FRAME_LIMIT ({FRAME_LIMIT} / 1 MiB)",
            start_frame.len() + 1
        )
        .into());
    }
    let empty_update_frame = json!({
        "type": "message_update",
        "message": {
            "role": "assistant",
            "responseId": spec.response_id
        },
        "assistantMessageEvent": {
            "type": "text_delta",
            "contentIndex": 0,
            "delta": ""
        }
    })
    .to_string();
    if empty_update_frame.len() + 1 + spec.delta_bytes > FRAME_LIMIT {
        return Err(format!(
            "--delta-bytes {} plus message_update envelope ({} B with LF) exceeds FRAME_LIMIT ({FRAME_LIMIT} / 1 MiB)",
            spec.delta_bytes,
            empty_update_frame.len() + 1
        )
        .into());
    }

    let started = Instant::now();
    let mut hasher = Sha256::new();
    let mut lines = 0u64;
    let mut max_line_bytes = 0usize;

    write_checked_line(out, &start_frame, &mut lines, &mut max_line_bytes)?;
    let first_line_monotonic_s = clock_seconds(ClockId::Monotonic);
    let first_line_realtime_s = clock_seconds(ClockId::Realtime);

    let mut stream = BodyStream::new(
        spec.bytes,
        first_text.clone(),
        middle_offset,
        middle_text.clone(),
        last_offset,
        last_text.clone(),
    );
    while let Some(chunk) = stream.next_chunk(spec.delta_bytes) {
        hasher.update(chunk.as_bytes());
        let update_frame = json!({
            "type": "message_update",
            "message": {
                "role": "assistant",
                "responseId": spec.response_id
            },
            "assistantMessageEvent": {
                "type": "text_delta",
                "contentIndex": 0,
                "delta": chunk
            }
        })
        .to_string();
        write_checked_line(out, &update_frame, &mut lines, &mut max_line_bytes)?;
    }

    let end_frame = json!({
        "type": "message_end",
        "message": {
            "role": "assistant",
            "responseId": spec.response_id,
            "content": [{"type": "text", "text": ""}]
        }
    })
    .to_string();
    write_checked_line(out, &end_frame, &mut lines, &mut max_line_bytes)?;

    let sha256: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();

    Ok(BlockRecord {
        kind: spec.kind.clone(),
        protocol: "pi_rpc".into(),
        bytes: spec.bytes,
        delta_bytes: spec.delta_bytes,
        sha256,
        markers: vec![
            Marker {
                name: "first".into(),
                text: first_text,
                byte_offset: first_offset,
            },
            Marker {
                name: "middle".into(),
                text: middle_text,
                byte_offset: middle_offset,
            },
            Marker {
                name: "last".into(),
                text: last_text,
                byte_offset: last_offset,
            },
        ],
        lines,
        max_line_bytes,
        elapsed_s: started.elapsed().as_secs_f64(),
        first_line_monotonic_s,
        first_line_realtime_s,
    })
}

/// Write `record` to `path` via a unique exclusively-created (`O_EXCL`) temp file in the target
/// directory, removing the temp file on failure (R-112).
pub fn write_record_atomic(
    path: &Path,
    record: &BlockRecord,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let base = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("record.json");
    let pid = std::process::id();
    let payload = serde_json::to_vec_pretty(record)?;

    let mut tmp_path: Option<PathBuf> = None;
    let mut file = None;
    for attempt in 0u32..64 {
        let ts = clock_gettime(ClockId::Monotonic);
        let candidate = dir.join(format!(".{base}.tmp.{pid}.{}.{attempt}", ts.tv_nsec));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => {
                tmp_path = Some(candidate);
                file = Some(f);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    let tmp = tmp_path.ok_or("failed to allocate unique temporary record file")?;
    let mut f = file.ok_or("missing temporary record file handle")?;
    let write_res = (|| -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        f.write_all(&payload)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    write_res
}

/// Entry point for `m4_measure agent --mode block ...`.
pub fn run_agent(
    kind: &str,
    bytes: usize,
    delta_bytes: usize,
    marker_prefix: &str,
    response_id: &str,
    record_path: Option<&Path>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let spec = BlockSpec {
        kind: kind.to_owned(),
        bytes,
        delta_bytes,
        marker_prefix: marker_prefix.to_owned(),
        response_id: response_id.to_owned(),
    };
    let mut out = std::io::stdout().lock();
    let record = emit_message_block(&mut out, &spec)?;
    out.flush()?;
    if let Some(path) = record_path {
        write_record_atomic(path, &record)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn sha256_hex(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    fn parse_pi_rpc_body(raw: &[u8]) -> (String, Vec<String>, usize) {
        let text = std::str::from_utf8(raw).expect("raw JSONL stream must be valid UTF-8");
        let mut body = String::new();
        let mut deltas = Vec::new();
        let mut max_line = 0usize;
        let mut saw_start = false;
        let mut saw_end = false;
        for line in text.split_inclusive('\n') {
            max_line = max_line.max(line.len());
            let v: Value = serde_json::from_str(line).expect("each line must be valid JSON");
            match v["type"].as_str().unwrap_or("") {
                "message_start" => {
                    assert_eq!(v["message"]["role"], "assistant");
                    saw_start = true;
                }
                "message_update" => {
                    assert_eq!(v["assistantMessageEvent"]["type"], "text_delta");
                    let d = v["assistantMessageEvent"]["delta"]
                        .as_str()
                        .expect("text_delta must carry string delta");
                    deltas.push(d.to_owned());
                    body.push_str(d);
                }
                "message_end" => {
                    assert_eq!(v["message"]["role"], "assistant");
                    assert_eq!(
                        v["message"]["content"],
                        json!([{"type": "text", "text": ""}]),
                        "message_end must include text content element so product marks complete=true (R-103/M8)"
                    );
                    saw_end = true;
                }
                other => panic!("unexpected Pi RPC frame type: {other}"),
            }
        }
        assert!(saw_start, "missing message_start");
        assert!(saw_end, "missing message_end");
        (body, deltas, max_line)
    }

    #[test]
    fn s5bp_block_exact_length_and_sha256_match_independent_recomputation() {
        let mut buf = Vec::new();
        let spec = BlockSpec {
            kind: "message".into(),
            bytes: 100_000,
            delta_bytes: 4096,
            marker_prefix: "M4T10".into(),
            response_id: "resp-1".into(),
        };
        let rec = emit_message_block(&mut buf, &spec).expect("emit_message_block");
        let (body, deltas, max_line) = parse_pi_rpc_body(&buf);
        assert_eq!(body.len(), spec.bytes);
        assert_eq!(rec.bytes, spec.bytes);
        assert_eq!(rec.delta_bytes, spec.delta_bytes);
        assert_eq!(rec.sha256, sha256_hex(body.as_bytes()));
        assert_eq!(rec.max_line_bytes, max_line);
        assert!(max_line <= FRAME_LIMIT);
        assert_eq!(rec.lines, (deltas.len() + 2) as u64);
    }

    #[test]
    fn s5bp_block_valid_utf8_at_every_delta_boundary() {
        // Test consecutive delta sizes (17, 18, 19, 21) so every residue against the 3-byte UTF-8
        // em-dash in FILLER is exercised and any cut inside a multi-byte character panics or fails.
        for delta_bytes in [17usize, 18, 19, 21] {
            let mut buf = Vec::new();
            let spec = BlockSpec {
                kind: "message".into(),
                bytes: 4096,
                delta_bytes,
                marker_prefix: "UTF8".into(),
                response_id: format!("resp-utf8-{delta_bytes}"),
            };
            let rec = emit_message_block(&mut buf, &spec).expect("emit_message_block");
            let (body, deltas, _) = parse_pi_rpc_body(&buf);
            assert_eq!(body.len(), spec.bytes);
            assert!(!deltas.is_empty());
            for d in &deltas {
                assert!(
                    d.len() <= spec.delta_bytes,
                    "delta {} exceeded {}",
                    d.len(),
                    spec.delta_bytes
                );
                assert!(std::str::from_utf8(d.as_bytes()).is_ok());
            }
            assert_eq!(rec.sha256, sha256_hex(body.as_bytes()));
        }
    }

    #[test]
    fn s5bp_block_markers_at_exact_offsets_and_unique() {
        let mut buf = Vec::new();
        let spec = BlockSpec {
            kind: "message".into(),
            bytes: 50_001,
            delta_bytes: 1024,
            marker_prefix: "S5BP-MARK".into(),
            response_id: "resp-mark".into(),
        };
        let rec = emit_message_block(&mut buf, &spec).expect("emit_message_block");
        let (body, _, _) = parse_pi_rpc_body(&buf);
        // Independently derive expected marker texts and exact offsets from (N, P) (R-104, kills M5).
        let exp_first = format!("{}-FIRST", spec.marker_prefix);
        let exp_middle = format!("{}-MIDDLE", spec.marker_prefix);
        let exp_last = format!("{}-LAST", spec.marker_prefix);
        let exp_first_off = 0usize;
        let exp_middle_off = spec.bytes / 2;
        let exp_last_off = spec.bytes - exp_last.len();

        assert_eq!(rec.markers.len(), 3);
        let expected = [
            ("first", exp_first.as_str(), exp_first_off),
            ("middle", exp_middle.as_str(), exp_middle_off),
            ("last", exp_last.as_str(), exp_last_off),
        ];
        for (m, (name, text, off)) in rec.markers.iter().zip(expected.iter()) {
            assert_eq!(m.name, *name);
            assert_eq!(m.text, *text);
            assert_eq!(
                m.byte_offset, *off,
                "marker {name} offset {} != expected {off}",
                m.byte_offset
            );
            assert_eq!(
                &body[*off..*off + text.len()],
                *text,
                "marker {name} not at expected offset {off}"
            );
            assert_eq!(
                body.as_bytes()
                    .windows(text.len())
                    .filter(|w| *w == text.as_bytes())
                    .count(),
                1,
                "marker {name} must occur exactly once (including overlapping)"
            );
        }
    }

    #[test]
    fn s5bp_block_four_byte_utf8_every_cut_position() {
        // R-105 (kills M6): exercise every cut position (1, 2, 3 bytes) inside a 4-byte UTF-8 char.
        for prefix in ["😀", "a😀", "ab😀", "abc😀"] {
            for delta_bytes in [4usize, 5, 6, 7] {
                let mut buf = Vec::new();
                let spec = BlockSpec {
                    kind: "message".into(),
                    bytes: 256,
                    delta_bytes,
                    marker_prefix: prefix.into(),
                    response_id: format!("resp-4b-{delta_bytes}"),
                };
                let rec = emit_message_block(&mut buf, &spec).expect("emit_message_block");
                let (body, deltas, _) = parse_pi_rpc_body(&buf);
                assert_eq!(body.len(), spec.bytes);
                for d in &deltas {
                    assert!(d.len() <= delta_bytes);
                    assert!(std::str::from_utf8(d.as_bytes()).is_ok());
                }
                assert_eq!(rec.sha256, sha256_hex(body.as_bytes()));
            }
        }
    }

    #[test]
    fn s5bp_block_exact_frame_limit_and_limit_plus_one_including_lf() {
        // R-106 (kills M7): compute exact overhead of a message_update frame + LF, then test
        // delta_bytes producing a line of exactly FRAME_LIMIT (must succeed) and FRAME_LIMIT + 1
        // (must fail and never write the over-limit line).
        let response_id = "resp-frame-exact";
        let empty_frame = json!({
            "type": "message_update",
            "message": {
                "role": "assistant",
                "responseId": response_id
            },
            "assistantMessageEvent": {
                "type": "text_delta",
                "contentIndex": 0,
                "delta": ""
            }
        })
        .to_string();
        let overhead_with_lf = empty_frame.len() + 1;
        // Choose ASCII-only first chunk by making marker_prefix long? No, filler has 3-byte em-dash
        // which is unescaped in serde_json (3 bytes UTF-8 -> 3 bytes JSON), so JSON byte length of
        // any ASCII/UTF-8 chunk without quotes/backslashes/control chars equals chunk.len().
        let exact_delta = FRAME_LIMIT - overhead_with_lf;

        let mut ok_buf = Vec::new();
        let ok_spec = BlockSpec {
            kind: "message".into(),
            bytes: exact_delta + 1024,
            delta_bytes: exact_delta,
            marker_prefix: "EXACT".into(),
            response_id: response_id.into(),
        };
        let rec = emit_message_block(&mut ok_buf, &ok_spec)
            .expect("line of exact FRAME_LIMIT including LF must succeed");
        let (_, _, max_line) = parse_pi_rpc_body(&ok_buf);
        assert_eq!(max_line, FRAME_LIMIT);
        assert_eq!(rec.max_line_bytes, FRAME_LIMIT);

        let mut err_buf = Vec::new();
        let err_spec = BlockSpec {
            kind: "message".into(),
            bytes: exact_delta + 1024,
            delta_bytes: exact_delta + 1,
            marker_prefix: "OVER".into(),
            response_id: response_id.into(),
        };
        let err = emit_message_block(&mut err_buf, &err_spec)
            .expect_err("line of FRAME_LIMIT + 1 including LF must be rejected");
        assert!(
            err.to_string().contains("FRAME_LIMIT") || err.to_string().contains("1 MiB"),
            "unexpected error: {err}"
        );
        // R-202: frame-limit refusal must happen before writing message_start (0 bytes written).
        assert!(
            err_buf.is_empty(),
            "frame-limit refusal must write 0 bytes before message_start, got {} bytes",
            err_buf.len()
        );
    }

    #[test]
    fn s5bp_block_rejects_unplaceable_middle_and_overlapping_markers() {
        // R-108 case 1: N=35, P="a😀" cannot place MIDDLE at floor(35/2)=17 without colliding with LAST.
        let mut buf1 = Vec::new();
        let spec1 = BlockSpec {
            kind: "message".into(),
            bytes: 35,
            delta_bytes: 16,
            marker_prefix: "a😀".into(),
            response_id: "resp-tight".into(),
        };
        let err1 = emit_message_block(&mut buf1, &spec1)
            .expect_err("must reject N=35, P=a😀 where MIDDLE cannot sit at floor(N/2)");
        assert!(
            buf1.is_empty(),
            "must refuse before writing any line: {err1}"
        );

        // R-108 case 2: N=52, P="-MIDDLE" produces overlapping occurrences of "-MIDDLE-MIDDLE".
        let mut buf2 = Vec::new();
        let spec2 = BlockSpec {
            kind: "message".into(),
            bytes: 52,
            delta_bytes: 16,
            marker_prefix: "-MIDDLE".into(),
            response_id: "resp-overlap".into(),
        };
        let err2 = emit_message_block(&mut buf2, &spec2)
            .expect_err("must reject N=52, P=-MIDDLE where MIDDLE marker overlaps");
        assert!(
            buf2.is_empty(),
            "must refuse before writing any line: {err2}"
        );
    }

    #[test]
    fn s5bp_block_rejects_redacted_marker_prefix() {
        // R-109: prefix triggering product redaction ("S5BP-NO-SECRET") must be refused before any line is written.
        let mut buf = Vec::new();
        let spec = BlockSpec {
            kind: "message".into(),
            bytes: 4096,
            delta_bytes: 1024,
            marker_prefix: "S5BP-NO-SECRET".into(),
            response_id: "resp-secret".into(),
        };
        let err = emit_message_block(&mut buf, &spec)
            .expect_err("must reject marker prefix that triggers product redaction");
        assert!(buf.is_empty(), "must refuse before writing any line: {err}");
    }

    #[test]
    fn s5bp_block_record_write_does_not_clobber_sibling_tmp() {
        // R-112: writing a record must use a unique O_EXCL temp file and not overwrite an existing .tmp sibling.
        let dir = tempfile::tempdir().expect("tempdir");
        let rec_path = dir.path().join("rec.json");
        let sibling_tmp = rec_path.with_extension("tmp");
        std::fs::write(&sibling_tmp, b"preexisting-sibling").expect("write sibling");
        let mut buf = Vec::new();
        let spec = BlockSpec {
            kind: "message".into(),
            bytes: 256,
            delta_bytes: 64,
            marker_prefix: "ATOMIC".into(),
            response_id: "resp-atomic".into(),
        };
        let rec = emit_message_block(&mut buf, &spec).expect("emit");
        write_record_atomic(&rec_path, &rec).expect("write_record_atomic");
        assert_eq!(
            std::fs::read(&sibling_tmp).expect("read sibling"),
            b"preexisting-sibling",
            "existing .tmp sibling must not be overwritten"
        );
        assert!(rec_path.is_file());
    }

    #[test]
    fn s5bp_block_every_line_within_1mib_limit() {
        let mut buf = Vec::new();
        let spec = BlockSpec {
            kind: "message".into(),
            bytes: 2 * 1024 * 1024,
            delta_bytes: 512 * 1024,
            marker_prefix: "LIMIT".into(),
            response_id: "resp-limit".into(),
        };
        let rec = emit_message_block(&mut buf, &spec).expect("emit_message_block");
        let (body, _, max_line) = parse_pi_rpc_body(&buf);
        assert_eq!(body.len(), spec.bytes);
        assert!(
            max_line <= FRAME_LIMIT,
            "max_line {max_line} > {FRAME_LIMIT}"
        );
        assert_eq!(rec.max_line_bytes, max_line);
    }

    #[test]
    fn s5bp_block_rejects_non_message_kind() {
        let mut buf = Vec::new();
        let spec = BlockSpec {
            kind: "tool".into(),
            bytes: 4096,
            delta_bytes: 1024,
            marker_prefix: "NO".into(),
            response_id: "resp-no".into(),
        };
        let err = emit_message_block(&mut buf, &spec).expect_err("tool kind must be rejected");
        assert!(
            err.to_string().contains("message"),
            "error should explain only message kind is supported, got: {err}"
        );
    }

    #[test]
    fn s5bp_block_rejects_delta_producing_line_over_1mib() {
        let mut buf = Vec::new();
        let spec = BlockSpec {
            kind: "message".into(),
            bytes: 2 * 1024 * 1024,
            delta_bytes: FRAME_LIMIT,
            marker_prefix: "BIG".into(),
            response_id: "resp-big".into(),
        };
        let err = emit_message_block(&mut buf, &spec).expect_err("delta >= 1 MiB must be rejected");
        assert!(
            err.to_string().contains("1 MiB") || err.to_string().contains("FRAME_LIMIT"),
            "error should mention frame limit, got: {err}"
        );
    }

    #[test]
    fn s5bp_block_pinned_frame_digests_match_component_test() {
        // R-201: pinned (byte_len, sha256) of emitted Pi RPC frames for (N=5 MiB, D, P="S5BP-PIN", response_id="resp-pin").
        // Mirrored verbatim in crates/hoh-app/tests/m4t05_s5b.rs so any drift on either side fails.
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
            let spec = BlockSpec {
                kind: "message".into(),
                bytes: 5 * 1024 * 1024,
                delta_bytes,
                marker_prefix: "S5BP-PIN".into(),
                response_id: "resp-pin".into(),
            };
            emit_message_block(&mut buf, &spec).expect("pinned frame generation must succeed");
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
    }
}

//! Parametric public MESSAGE block producer for M4-T05 S5b-P / M4-T10 (REQ-012, REQ-064).
//!
//! Speaks Pi RPC (`message_start` / `message_update` `text_delta` / `message_end`), which is the native protocol
//! whose message text the product streams via `push_delta` without any hold workaround (`crates/hoh-agents/src/public_stream.rs:1586-1635`)
//! and is already launched through the product in `crates/hoh-app/tests/world/mod.rs:971-1048`.

use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest as _, Sha256};
use std::io::Write;
use std::path::Path;
use std::time::Instant;

/// Product adapter frame limit (`crates/hoh-agents/src/frame.rs:26`). Every emitted JSONL line (including `\n`)
/// must be `<= FRAME_LIMIT`.
pub const FRAME_LIMIT: usize = 1 << 20;

/// Multi-byte UTF-8 filler so delta splitting genuinely exercises UTF-8 char boundaries and never triggers redaction.
const FILLER: &str = "m4 block filler \u{2014} ";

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

    let first_text = format!("{}-FIRST", spec.marker_prefix);
    let middle_text = format!("{}-MIDDLE", spec.marker_prefix);
    let last_text = format!("{}-LAST", spec.marker_prefix);
    let min_bytes = first_text.len() + middle_text.len() + last_text.len() + 2;
    if spec.bytes < min_bytes {
        return Err(format!(
            "--bytes {} is too small for markers (need at least {min_bytes})",
            spec.bytes
        )
        .into());
    }

    let first_offset = 0usize;
    let last_offset = spec.bytes - last_text.len();
    let mid_target = spec.bytes / 2;
    let middle_offset = mid_target
        .max(first_text.len())
        .min(last_offset - middle_text.len());

    let started = Instant::now();
    let mut hasher = Sha256::new();
    let mut lines = 0u64;
    let mut max_line_bytes = 0usize;

    let start_frame = json!({
        "type": "message_start",
        "message": {
            "role": "assistant",
            "responseId": spec.response_id,
            "content": []
        }
    })
    .to_string();
    write_checked_line(out, &start_frame, &mut lines, &mut max_line_bytes)?;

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
    })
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
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&record)?)?;
        std::fs::rename(tmp, path)?;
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
        assert_eq!(rec.markers.len(), 3);
        let first = &rec.markers[0];
        let middle = &rec.markers[1];
        let last = &rec.markers[2];
        assert_eq!(first.name, "first");
        assert_eq!(first.byte_offset, 0);
        assert_eq!(middle.name, "middle");
        assert!(
            middle.byte_offset <= spec.bytes / 2 && (spec.bytes / 2 - middle.byte_offset) < 4,
            "middle offset {} not at floor(N/2) char boundary for N={}",
            middle.byte_offset,
            spec.bytes
        );
        assert_eq!(last.name, "last");
        assert_eq!(last.byte_offset, spec.bytes - last.text.len());
        for m in &rec.markers {
            assert_eq!(
                &body[m.byte_offset..m.byte_offset + m.text.len()],
                m.text.as_str(),
                "marker {} not at declared offset {}",
                m.name,
                m.byte_offset
            );
            assert_eq!(
                body.matches(&m.text).count(),
                1,
                "marker {} must be unique",
                m.name
            );
        }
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
}

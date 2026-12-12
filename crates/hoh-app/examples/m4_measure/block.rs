//! Parametric public MESSAGE block producer for M4-T05 S5b-P / M4-T10 (REQ-012, REQ-064).
//!
//! Speaks Pi RPC (`message_start` / `message_update` `text_delta` / `message_end`), which is the native protocol
//! whose message text the product streams via `push_delta` without any hold workaround (`crates/hoh-agents/src/public_stream.rs:1586-1635`)
//! and is already launched through the product in `crates/hoh-app/tests/world/mod.rs:971-1048`.

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;

/// Product adapter frame limit (`crates/hoh-agents/src/frame.rs:26`). Every emitted JSONL line (including `\n`)
/// must be `<= FRAME_LIMIT`.
#[allow(dead_code)]
pub const FRAME_LIMIT: usize = 1 << 20;

/// Multi-byte UTF-8 filler so delta splitting genuinely exercises UTF-8 char boundaries and never triggers redaction.
#[allow(dead_code)]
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

/// Emit a parametric MESSAGE block as Pi RPC JSONL frames to `out` and return its [`BlockRecord`].
pub fn emit_message_block(
    _out: &mut dyn Write,
    _spec: &BlockSpec,
) -> Result<BlockRecord, Box<dyn std::error::Error + Send + Sync>> {
    Err("block mode not implemented yet".into())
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
    use sha2::{Digest as _, Sha256};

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
        // Choose a small odd delta size (17 bytes) that lands inside 3-byte UTF-8 filler characters.
        let mut buf = Vec::new();
        let spec = BlockSpec {
            kind: "message".into(),
            bytes: 4096,
            delta_bytes: 17,
            marker_prefix: "UTF8".into(),
            response_id: "resp-utf8".into(),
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

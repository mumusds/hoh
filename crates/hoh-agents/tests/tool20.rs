//! P1, product FrameReader on the synthetic Tool20MiB fixture. Not a UI or live measurement.
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use hoh_agents::codex::app_server::REDUCE;
use hoh_agents::frame::{FRAME_LIMIT, Frame, FrameReader, READ_CHUNK};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::process::Command;

fn hex(hash: &[u8]) -> String {
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

#[tokio::test]
async fn test_012_01_tool20mib_producer_frame_is_cr041_reducible()
-> Result<(), Box<dyn std::error::Error>> {
    let producer = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../scripts/product/m4measure/fixtures/tool20.py");
    assert!(producer.is_file(), "Tool20MiB producer is missing");
    let file = tempfile::NamedTempFile::new()?;
    let result = Command::new("python3")
        .arg(producer)
        .arg("--out")
        .arg(file.path())
        .args(["--seed", "1234abcd"])
        .output()?;
    assert!(
        result.status.success(),
        "producer failed: {}",
        result.status
    );
    let summary: Value = serde_json::from_slice(&result.stdout)?;
    let raw = std::fs::read(file.path())?;
    let mut reader = FrameReader::new(raw.as_slice(), FRAME_LIMIT, READ_CHUNK).reducing(REDUCE);
    let mut lines = raw.split_inclusive(|b| *b == b'\n');
    let mut offset = 0;
    let mut reductions = 0;
    let mut start_id = Value::Null;
    for n in 1.. {
        let Some(frame) = reader.next().await? else {
            break;
        };
        let bytes = lines.next().ok_or("extra frame")?;
        match frame {
            Frame::Line(line) if n != 27 => {
                assert!(line == bytes[..bytes.len() - 1]);
                if n == 26 {
                    start_id =
                        serde_json::from_slice::<Value>(&line)?["params"]["item"]["id"].clone();
                }
            }
            Frame::Reduced {
                line,
                original,
                provenance: Some(p),
            } if n == 27 => {
                reductions += 1;
                assert_eq!(original.kind, "commandExecution");
                assert_eq!(original.length as usize, bytes.len() - 1);
                assert_eq!(
                    original.sha256,
                    hex(&Sha256::digest(&bytes[..bytes.len() - 1]))
                );
                assert_eq!(p.frame_start, offset);
                assert_eq!(p.reductions, 1);
                assert_eq!(p.watched_keys, [1, 1, 1]);
                let m = p.watched.ok_or("no watched member")?;
                assert_eq!(m.length, 20_971_520);
                assert_eq!(m.raw.end - m.raw.start, 21_299_199);
                let body = &bytes[m.raw.start as usize - 1..=m.raw.end as usize];
                let text: String = serde_json::from_slice(body)?;
                assert_eq!(Sha256::digest(text.as_bytes()).as_slice(), m.sha256);
                let value: Value = serde_json::from_slice(&line)?;
                let item = &value["params"]["item"];
                assert_eq!(value["method"], "item/completed");
                assert_eq!(item["type"], "commandExecution");
                assert!(
                    start_id
                        .as_str()
                        .is_some_and(|id| !id.is_empty() && id.len() <= 256)
                );
                assert_eq!(item["id"], start_id);
                let marker = &item["aggregatedOutput"];
                assert_eq!(marker.as_object().ok_or("no reduction marker")?.len(), 4);
                assert_eq!(marker["truncated"], true);
                assert!(text.starts_with(marker["prefix"].as_str().ok_or("no prefix")?));
                assert_eq!(marker["original_bytes"], m.length);
                assert_eq!(marker["sha256"], hex(&m.sha256));
                assert_eq!(marker["sha256"], summary["body_sha256"]);
            }
            _ => panic!("unexpected frame or missing provenance at line {n}"),
        }
        offset += bytes.len() as u64;
    }
    assert!(lines.next().is_none());
    assert_eq!(reductions, 1);
    assert!(reader.max_buffered() <= FRAME_LIMIT + READ_CHUNK);
    Ok(())
}

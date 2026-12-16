//! AC-012-01 preparation. Read the wire independently of the scripted producer.
use super::{R, sha256_hex};
use serde_json::Value;
use std::path::Path;
use std::process::Command;

const FIXTURES: &str = "../../scripts/product/m4measure/fixtures";
const PREFIX: &[u8] = br#"{"method":"item/completed","params":{"item":{"type":"commandExecution","#;
const OLD_VECTOR: &str = "72fb49da578c6ccb05663087b3c8fd9f8f3631778574c95fb58cdb0125af9ffa";

#[test]
fn test_012_01_parametric_block_producer_markers_and_frame_bounds() -> R {
    let tmp = tempfile::Builder::new().prefix("s5b3-tool-").tempdir()?;
    let out = tmp.path().join("wire");
    let generate = |extra: &[&str]| {
        Command::new("python3")
            .arg("-B")
            .arg(Path::new(FIXTURES).join("tool20.py"))
            .arg("--out")
            .arg(&out)
            .args(["--seed", "69A8DCE3"])
            .args(extra)
            .output()
    };
    assert_eq!(generate(&["--bytes", "20971521"])?.status.code(), Some(2));
    assert!(!out.exists());
    for args in [&[][..], &["--bytes", "104857600"], &["--bytes", "20971520"]] {
        let generated = generate(args)?;
        assert!(
            generated.status.success(),
            "Tool producer refused {args:?}: {}",
            String::from_utf8_lossy(&generated.stderr)
        );
        let wire = std::fs::read(&out)?;
        let long = args.last() == Some(&"104857600");
        if !long {
            assert_eq!(sha256_hex(&wire), OLD_VECTOR);
        }
        let mut reductions = 0;
        let mut turns = 0;
        for (i, line) in wire.split_inclusive(|b| *b == b'\n').enumerate() {
            let raw = line.strip_suffix(b"\n").ok_or("unterminated frame")?;
            let frame: Value = serde_json::from_slice(raw)?;
            if frame["method"] == "turn/completed" {
                turns += 1;
            }
            if i != 26 {
                assert!(raw.len() <= 1 << 20);
                continue;
            }
            assert!(raw.starts_with(PREFIX) && (1 << 20..=256 << 20).contains(&raw.len()));
            reductions += 1;
            let text = frame["params"]["item"]["aggregatedOutput"]
                .as_str()
                .ok_or("missing output")?;
            assert_eq!(text.len(), if long { 104_857_600 } else { 20_971_520 });
            assert_eq!(text.lines().count(), text.len() / 64);
            assert!(!text.ends_with('\n'));
            let positions = |marker: &str| {
                text.match_indices(marker)
                    .map(|(at, _)| at)
                    .collect::<Vec<_>>()
            };
            if long {
                assert_eq!(positions("M4T10-FIRST-b57c3fe8df2c9b36"), [0]);
                assert_eq!(positions("M4T10-MIDDLE-b57c3fe8df2c9b36"), [52_428_800]);
                let last = "M4T10-LAST-b57c3fe8df2c9b36";
                assert_eq!(positions(last), [104_857_600 - last.len()]);
            } else {
                assert_eq!(positions("HOH-T20-b57c3fe8df2c9b36"), [0, 20_971_496]);
            }
            let facts: Value = serde_json::from_slice(&generated.stdout)?;
            assert_eq!(facts["body_bytes"], text.len());
            assert_eq!(facts["body_sha256"], sha256_hex(text.as_bytes()));
        }
        assert_eq!((reductions, turns), (1, 1));
    }
    // Insignificant JSON whitespace grows the *ordinary* frame without growing a string.
    let bounds = Command::new("python3")
        .args([
            "-B",
            "-c",
            r#"
import sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import tool20
out = Path(sys.argv[2])
lines = tool20.RECORDING.read_bytes().splitlines(keepends=True)
tool20.RECORDING = out.with_name("source")
for length in [1048576, 1048577]:
    lines[0] = lines[0].rstrip().ljust(length) + b'\n'
    tool20.RECORDING.write_bytes(b''.join(lines))
    try:
        tool20.produce(out, '69a8dce3', size=20971520)
    except ValueError as exc:
        if length != 1048577 or 'ordinary frame' not in str(exc):
            raise
    else:
        if length != 1048576:
            raise AssertionError('accepted a 1 MiB + 1 ordinary frame')
"#,
            FIXTURES,
        ])
        .arg(&out)
        .output()?;
    assert!(
        bounds.status.success(),
        "{}",
        String::from_utf8_lossy(&bounds.stderr)
    );
    Ok(())
}

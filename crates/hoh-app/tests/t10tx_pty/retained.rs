//! S4 R3.5 (AC-064-02 "累计载入>1000描述/4MiB正文", ADR-042): one attached client loads more than the bounds hold of both
//! the descriptors and the bodies, away from the tail and back, and keeps at most 1000 and 4 MiB at every frame. The
//! bodies are the product's own sealed segments, read over the artifact route.
use super::diagnostic::{MIB, page_until, resident};
use super::*;
use hoh_core::public_output::PublicKind;

/// Each body fits the cache by itself; the five of them do not.
const BODIES: usize = 5;

/// The body `i`, 1 MiB: numbered eight-digit cells, so that no two places of it, nor two bodies, have the same bytes and
/// a page that is missing, repeated or in another place gives another digest.
fn content(i: usize) -> String {
    (0..MIB / 8).map(|cell| format!("{i}{cell:07}")).collect()
}

fn sha256(text: &str) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(text.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// The client's debug record of its block list (`HOH_DEBUG_TUI_DRAFT`), once `ready` holds.
fn record(path: &Path, ready: impl Fn(&serde_json::Value) -> bool) -> R<serde_json::Value> {
    let start = Instant::now();
    loop {
        let read = std::fs::read(path).unwrap_or_default();
        if let Ok(record) = serde_json::from_slice(&read)
            && ready(&record)
        {
            return Ok(record);
        }
        if start.elapsed() > WAIT {
            return Err(format!("the client's record: {}", String::from_utf8_lossy(&read)).into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub(super) fn both_stores_filled() -> R {
    let seed = format!("{ATTACH_WORLD} UPDATE tasks SET state='LEASED' WHERE task_id='T1';");
    seeded_fixture(&seed, |case| {
        case.runtime
            .block_on(
                case.host
                    .store()
                    .create_attempt(f13::new_attempt("A1", "T1", Some("sd"))),
            )?;
        case.append("R", "early", 1200, ProducedEventKind::PublicMessage)?;
        let mut blocks = Vec::new();
        for i in 0..BODIES {
            let part =
                f13::public_part(&format!("body-{i}"), PublicKind::Message, None, &content(i));
            case.runtime
                .block_on(case.host.store().record_public("A1", 1, part))?
                .ok_or("no public event")?;
            blocks.push(scalar(
                case.project,
                &format!(
                    "SELECT block_id FROM public_native_parts WHERE native_item_id='body-{i}'"
                ),
            )?);
        }
        assert_eq!(
            scalar(
                case.project,
                "SELECT count(*) FROM events WHERE json_array_length(payload_json,'$.refs')>0"
            )?,
            BODIES.to_string(),
            "every body is sealed segments"
        );
        case.append("R", "late", 3, ProducedEventKind::PublicMessage)?;

        let (trace, draft) = (case.root.join("transport"), case.root.join("draft.json"));
        let mut s = open_attach_with(
            case.project,
            &case.root.join("home"),
            &[
                (
                    "HOH_DEBUG_TUI_TRANSPORT",
                    trace.to_str().ok_or("trace path")?,
                ),
                ("HOH_DEBUG_TUI_DRAFT", draft.to_str().ok_or("record path")?),
            ],
        )?;
        case.wait(|t| t.iter().any(|l| l == "stable"))?;
        // The block list has the keys: Up to each body, newest first; Enter reads it whole, Esc closes its rows.
        s.pty.send(b"\t")?;
        // The bodies the client held whole, once each by block and version (T10S4A-R-109): what it says of the body it
        // assembled is what this test wrote; the lengths the events declare are no evidence of it.
        let mut loaded = std::collections::BTreeMap::new();
        for (i, block) in blocks.iter().enumerate().rev() {
            let start = Instant::now();
            loop {
                let at = record(&draft, |r| r["block"].is_string())?["block"].take();
                if at == json!(block) {
                    break;
                }
                assert!(
                    start.elapsed() < WAIT,
                    "Up does not reach {block}, but {at}"
                );
                s.pty.send(b"\x1b[A")?;
                record(&draft, |r| r["block"] != at)?;
            }
            s.pty.send(b"\r")?;
            let held = record(&draft, |r| {
                r["block"] == json!(block) && r["block_load"] == "loaded"
            })?["block_body"]
                .take();
            let whole = content(i);
            assert_eq!(
                (&held["bytes"], &held["sha256"]),
                (&json!(whole.len()), &json!(sha256(&whole))),
                "the body {i} as the client holds it"
            );
            loaded.insert(
                (block, held["seq"].as_u64().ok_or("no version")?),
                held["bytes"].as_u64().ok_or("no length")?,
            );
            s.pty.send(b"\x1b")?;
            record(&draft, |r| {
                r["block_layers"].as_array().is_some_and(Vec::is_empty)
            })?;
        }
        s.pty.send(b"\t")?;
        for (needle, key) in [("tx-early-0", b"\x1b[5~"), ("tx-late-2", b"\x1b[6~")] {
            page_until(&mut s, needle, key)?;
        }
        let trace = case.trace()?;
        assert_eq!(s.detach()?, Some(0));

        // `resident` holds every frame's peaks to 1000 descriptors and 4 MiB of bodies; both were reached.
        resident(&trace)?;
        let last = trace
            .iter()
            .rev()
            .find_map(|l| l.strip_prefix("owners "))
            .ok_or("no owners")?;
        let peak = serde_json::from_str::<serde_json::Value>(last)?["peak"].take();
        let read: u64 = loaded.values().sum();
        println!(
            "peak descriptors {} body bytes {}, distinct body bytes loaded {read}",
            peak[0], peak[1]
        );
        assert!(read > 4 * MIB as u64, "distinct body bytes loaded: {read}");
        assert_eq!(peak[0], 1000, "the descriptor bound was reached");
        assert!(
            peak[1]
                .as_u64()
                .is_some_and(|n| n + MIB as u64 > 4 * MIB as u64),
            "one more body would not have fitted: {}",
            peak[1]
        );
        Ok(())
    })
}

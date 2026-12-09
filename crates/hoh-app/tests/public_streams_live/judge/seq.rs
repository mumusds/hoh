//! DC-S2C-SEQ (ADR-045, S2C2-F-SEQ): S2D-F-203's order applies to every FRAME-TIME part; the END-TIME facts the stream
//! doc defines (an aggregated diagnostic's summary, written at the stream's end, docs/m4-native-public-streams.md
//! l.39-40; a held answer's end gap, written at the attempt's end, l.521-526) are checked by their own exact rules. The
//! parts come from the product normaliser over every recording, merged and unmerged, under each family the product's
//! table can grant the recording's transport and version, with `seq` in the order the normaliser hands them to the
//! public write queue (replay_with: frame by frame, then its flush); the attempt end's gap is built as hoh-core
//! `public::withheld` writes it.
use super::replays::{granted, raw_of, replay_with};
use super::*;
use hoh_agents::compat;
use hoh_agents::public_stream::Mode;
use serde_json::json;

/// One recording replayed: its path, raw bytes, the family asked for (`None`: the transport's first active one), the
/// family that grant resolved to (what the product's manifest selection hands the live judge), the coalescing mode and
/// the product's parts.
struct Replayed {
    name: String,
    raw: Vec<u8>,
    family: Option<String>,
    resolved: String,
    coalesce: bool,
    parts: Vec<Part>,
}
impl Replayed {
    fn granted(&self) -> Vec<&str> {
        vec![self.resolved.as_str()]
    }
    fn order(&self, parts: &[Part]) -> Result<(), String> {
        seq_follows_raw_order_by(parts, &self.granted(), |_| &self.raw)
    }
    fn label(&self) -> String {
        format!(
            "{} family={:?} coalesce={}",
            self.name, self.family, self.coalesce
        )
    }
}

/// Every recording under tests/fixtures/protocol through the product normaliser: the transport's first active family
/// and every active family whose reference versions name the recording's version, merged and unmerged.
fn every_recording() -> Vec<Replayed> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/protocol");
    let table = compat::public::table().expect("family table");
    let mut out = Vec::new();
    for agent in ["claude", "codex", "pi"] {
        let mut versions: Vec<_> = std::fs::read_dir(root.join(agent))
            .expect("agent recordings")
            .map(|v| v.expect("version").path())
            .filter(|v| v.is_dir())
            .collect();
        versions.sort();
        for version in versions {
            let v = version
                .file_name()
                .expect("version")
                .to_string_lossy()
                .into_owned();
            let mut cases: Vec<_> = std::fs::read_dir(&version)
                .expect("cases")
                .map(|c| c.expect("case").path())
                .filter(|c| c.join("stdout.jsonl").is_file())
                .collect();
            cases.sort();
            for case in cases {
                let path = case.join("stdout.jsonl");
                let name = path
                    .strip_prefix(&root)
                    .expect("relative")
                    .to_string_lossy()
                    .into_owned();
                let case = case
                    .file_name()
                    .expect("case")
                    .to_string_lossy()
                    .into_owned();
                let mode = match agent {
                    "claude" => Mode::Claude,
                    "pi" => Mode::Pi,
                    _ if case.starts_with("exec") => Mode::CodexExec,
                    _ => Mode::CodexAppServer,
                };
                let raw = std::fs::read(&path).expect("recording");
                let mut families = vec![None];
                families.extend(
                    table
                        .of(mode.transport())
                        .filter(|f| f.active && f.reference_versions.iter().any(|r| r.version == v))
                        .map(|f| Some(f.id.clone())),
                );
                for family in families {
                    let resolved = match &family {
                        Some(id) => id.clone(),
                        None => table
                            .of(mode.transport())
                            .find(|f| f.active)
                            .expect("active family")
                            .id
                            .clone(),
                    };
                    for coalesce in [false, true] {
                        let parts =
                            replay_with(mode, granted(mode, family.as_deref(), &v, coalesce), &raw);
                        out.push(Replayed {
                            name: name.clone(),
                            raw: raw.clone(),
                            family: family.clone(),
                            resolved: resolved.clone(),
                            coalesce,
                            parts,
                        });
                    }
                }
            }
        }
    }
    out
}

fn summaries(parts: &[Part]) -> Vec<&Part> {
    parts
        .iter()
        .filter(|p| p.kind == "public.diagnostic" && p.native_item_id.contains("/summary/"))
        .collect()
}

/// `parts` with `p` (by seq) moved to just after `after` (by seq), every seq renumbered in the new order.
fn moved(parts: &[Part], p: u64, after: u64) -> Vec<Part> {
    let mut order: Vec<Part> = parts.iter().filter(|q| q.seq != p).cloned().collect();
    let at = order.iter().position(|q| q.seq == after).expect("after") + 1;
    order.insert(
        at,
        parts.iter().find(|q| q.seq == p).expect("moved").clone(),
    );
    for (n, q) in order.iter_mut().enumerate() {
        q.seq = n as u64 + 1;
    }
    order
}

/// The fix round's red: the probe as a test. Every recording's product parts, in the product's queue order, hold the
/// order of their frame-time parts and the exact rules of their end-time ones (today the summaries fail: 38 of them).
#[test]
fn s2c2_fix1_seq_holds_on_every_recordings_product_parts() {
    let all = every_recording();
    let mut failures = Vec::new();
    let mut checked = 0;
    for r in &all {
        assert!(!r.parts.is_empty(), "{}: no product parts", r.label());
        checked += summaries(&r.parts).len();
        if let Err(why) = r.order(&r.parts) {
            failures.push(format!("{}: {why}", r.label()));
        }
    }
    assert!(checked >= 38, "only {checked} summaries replayed");
    assert!(
        all.iter()
            .any(|r| r.family.as_deref() == Some("codex-app-server-v2")),
        "the held family is replayed"
    );
    assert!(
        failures.is_empty(),
        "{} of {} replays fail the order:\n{}",
        failures.len(),
        all.len(),
        failures.join("\n")
    );
}

/// The exact rules stay exact: for EVERY summary of every recording (unmerged, its first active family) a summary at
/// a non-last offset of its kind, a wrong count (one more, one less), a second summary of the same kind, a summary
/// before its first-occurrence entry, one without that entry, one off its block and one on its bare block key (the
/// normaliser's, never the id the product persists) are refused.
#[test]
fn s2c2_fix1_seq_refuses_a_summary_that_is_not_the_products() {
    let all = every_recording();
    let mut tried = 0;
    for r in all.iter().filter(|r| r.family.is_none() && !r.coalesce) {
        for s in summaries(&r.parts) {
            tried += 1;
            let label = format!("{} {}", r.label(), s.native_item_id);
            let (head, count) = s.native_item_id.rsplit_once("/summary/").expect("summary");
            let count: u64 = count.parse().expect("count");
            let first = r
                .parts
                .iter()
                .find(|p| p.native_item_id == format!("{head}/first"))
                .expect("first entry");
            let with = |change: &dyn Fn(&mut Part)| -> Vec<Part> {
                r.parts
                    .iter()
                    .cloned()
                    .map(|mut p| {
                        if p.seq == s.seq {
                            change(&mut p);
                        }
                        p
                    })
                    .collect()
            };
            let refused = |what: &str, parts: Vec<Part>| {
                assert!(r.order(&parts).is_err(), "{label}: {what} accepted");
            };
            refused(
                "a non-last offset",
                with(&|p| p.received_offset = first.received_offset),
            );
            refused(
                "one more",
                with(&|p| p.native_item_id = format!("{head}/summary/{}", count + 1)),
            );
            refused(
                "one less",
                with(&|p| p.native_item_id = format!("{head}/summary/{}", count - 1)),
            );
            refused(
                "off its block",
                with(&|p| {
                    p.block_id =
                        persisted_block(&p.attempt_id, &p.native_stream, &format!("{head}/other"))
                }),
            );
            refused(
                "on its bare block key, which the product never persists",
                with(&|p| p.block_id = head.to_owned()),
            );
            let mut twice = r.parts.clone();
            let mut again = s.clone();
            again.seq = r.parts.iter().map(|p| p.seq).max().expect("seq") + 1;
            twice.push(again);
            refused("a second summary", twice);
            let before = r
                .parts
                .iter()
                .filter(|p| p.seq < first.seq)
                .map(|p| p.seq)
                .max();
            if let Some(before) = before {
                refused("before its first entry", moved(&r.parts, s.seq, before));
            }
            refused(
                "without its first entry",
                r.parts
                    .iter()
                    .filter(|p| p.seq != first.seq)
                    .cloned()
                    .collect(),
            );
        }
    }
    assert!(tried >= 18, "only {tried} summaries tried");
}

/// Frame-time parts keep S2D-F-203's order, diagnostics among them: a first-occurrence diagnostic moved after a part
/// of a later frame, and any other frame-time part moved after the last frame-time part of a later offset, are refused
/// in every recording where such a pair exists.
#[test]
fn s2c2_fix1_seq_refuses_a_frame_time_part_out_of_order() {
    let all = every_recording();
    let (mut diagnostics, mut others) = (0, 0);
    for r in all.iter().filter(|r| r.family.is_none() && !r.coalesce) {
        let frame_time: Vec<&Part> = r
            .parts
            .iter()
            .filter(|p| !p.native_item_id.contains("/summary/"))
            .collect();
        let later = |p: &Part| {
            frame_time
                .iter()
                .filter(|q| {
                    q.native_stream == p.native_stream && q.received_offset > p.received_offset
                })
                .map(|q| q.seq)
                .max()
        };
        if let Some(d) = frame_time
            .iter()
            .find(|p| p.kind == "public.diagnostic" && p.native_item_id.ends_with("/first"))
            && let Some(after) = later(d)
        {
            diagnostics += 1;
            let parts = moved(&r.parts, d.seq, after);
            assert!(
                r.order(&parts).is_err(),
                "{}: a diagnostic out of order",
                r.label()
            );
        }
        if let Some(p) = frame_time.iter().find(|p| p.kind != "public.diagnostic")
            && let Some(after) = later(p)
        {
            others += 1;
            let parts = moved(&r.parts, p.seq, after);
            assert!(
                r.order(&parts).is_err(),
                "{}: {} out of order",
                r.label(),
                p.kind
            );
        }
    }
    assert!(diagnostics > 0 && others > 0, "{diagnostics} {others}");
}

/// A held answer that never completes (codex-app-server-v2, the product normaliser): its end gap, written at the
/// attempt's end with the registration's offset, is accepted after every frame-time part; before its registration,
/// twice, or without it, it is refused; and a registration (a frame-time diagnostic) moved after a later frame's part
/// is refused.
#[test]
fn s2c2_fix1_seq_reads_a_held_answers_end_gap_by_its_own_rule() {
    let message = json!({"type": "agentMessage", "id": "ans", "text": "", "memoryCitation": null,
        "delivery": null, "questions": null, "startedAtMs": 1, "completedAtMs": null, "moderation": null,
        "phase": "final_answer"});
    let commentary = json!({"type": "agentMessage", "id": "c1", "text": "", "memoryCitation": null,
        "delivery": null, "questions": null, "startedAtMs": 1, "completedAtMs": null, "moderation": null,
        "phase": "commentary"});
    let started = |item: &Value| {
        json!({"method": "item/started", "params": {"item": item, "threadId": "t", "turnId": "r",
            "startedAtMs": 1}, "emittedAtMs": 1})
    };
    let delta = |id: &str, text: &str| {
        json!({"method": "item/agentMessage/delta", "params": {"threadId": "t", "turnId": "r",
            "itemId": id, "delta": text}, "emittedAtMs": 1})
    };
    let raw = raw_of(&[
        started(&message),
        delta("ans", "S2C2_HELD_ONE\n"),
        started(&commentary),
        delta("c1", "Streamed line\n"),
        delta("ans", "S2C2_HELD_TWO"),
    ]);
    for coalesce in [false, true] {
        let parts = replay_with(
            Mode::CodexAppServer,
            granted(
                Mode::CodexAppServer,
                Some("codex-app-server-v2"),
                "codex-cli 0.174.0",
                coalesce,
            ),
            &raw,
        );
        let order =
            |parts: &[Part]| seq_follows_raw_order_by(parts, &["codex-app-server-v2"], |_| &raw);
        let r = parts
            .iter()
            .find(|p| p.native_item_id.starts_with("withheld/"))
            .expect("registration")
            .clone();
        let last = parts.iter().map(|p| p.seq).max().expect("seq");
        let gap = |seq: u64| {
            let mut gap = r.clone();
            gap.seq = seq;
            gap.kind = "public.gap".into();
            gap.speaker = None;
            gap.current = false;
            gap.complete = false;
            gap.text = String::new();
            gap
        };
        let mut ended = parts.clone();
        ended.push(gap(last + 1));
        assert_eq!(order(&ended), Ok(()), "coalesce={coalesce}: {ended:#?}");
        let mut early: Vec<Part> = parts
            .iter()
            .cloned()
            .map(|mut p| {
                p.seq *= 2;
                p
            })
            .collect();
        early.push(gap(r.seq * 2 - 1));
        assert!(
            order(&early).is_err(),
            "coalesce={coalesce}: an end gap before its registration"
        );
        let mut twice = ended.clone();
        twice.push(gap(last + 2));
        assert!(
            order(&twice).is_err(),
            "coalesce={coalesce}: a second end gap"
        );
        let orphan: Vec<Part> = ended.iter().filter(|p| p.seq != r.seq).cloned().collect();
        assert!(
            order(&orphan).is_err(),
            "coalesce={coalesce}: no registration"
        );
        let after = parts
            .iter()
            .filter(|p| p.received_offset > r.received_offset)
            .map(|p| p.seq)
            .max()
            .expect("a later frame's part");
        let mut late = moved(&parts, r.seq, after);
        late.push(gap(late.len() as u64 + 1));
        assert!(
            order(&late).is_err(),
            "coalesce={coalesce}: a registration out of order"
        );
    }
}

/// S2C2-R-103: the order exempts a summary by its exact form (`summary_of`: a diagnostic
/// `diagnostic/<activity>/<kind>/summary/<decimal>`), never by an id that merely contains `/summary/`: a frame-time
/// part out of order whose id names `/summary/` (a message, a first-occurrence entry, a summary whose count is no
/// decimal) fails `seq_order`.
#[test]
fn s2c4_seq_refuses_an_out_of_order_part_whose_id_merely_names_summary() {
    let all = every_recording();
    let mut tried = 0;
    for r in all.iter().filter(|r| r.family.is_none() && !r.coalesce) {
        let later = |p: &Part| {
            r.parts
                .iter()
                .filter(|q| {
                    q.native_stream == p.native_stream && q.received_offset > p.received_offset
                })
                .map(|q| q.seq)
                .max()
        };
        // A message with `/summary/<decimal>` after its id; a first-occurrence entry whose `first` reads
        // `summary/first` (no decimal count).
        let candidates = [
            r.parts
                .iter()
                .find(|p| p.kind == "public.message" && p.received_offset.is_some())
                .map(|p| (p, format!("{}/summary/2", p.native_item_id))),
            r.parts
                .iter()
                .find(|p| p.kind == "public.diagnostic" && p.native_item_id.ends_with("/first"))
                .map(|p| (p, p.native_item_id.replace("/first", "/summary/first"))),
        ];
        for (p, id) in candidates.into_iter().flatten() {
            let Some(after) = later(p) else {
                continue;
            };
            let mut renamed = r.parts.clone();
            for q in renamed.iter_mut().filter(|q| q.seq == p.seq) {
                q.native_item_id = id.clone();
            }
            tried += 1;
            let parts = moved(&renamed, p.seq, after);
            let got = r.order(&parts);
            assert!(
                got.as_ref().is_err_and(|e| e.starts_with("seq_order:")),
                "{}: {id} out of order: {got:?}",
                r.label()
            );
        }
    }
    assert!(tried > 0);
}

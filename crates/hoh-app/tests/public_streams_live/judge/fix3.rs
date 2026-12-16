//! Amendment 8 J2, J5, J6a, J6b. Hand values are the reviewer's derivation.md literals
//! copied into fix3_hand_cases.json. This file never sums a sample and never asks the
//! code under test for the expected number.
//!
//! derivation.md, window 125 (copied, not evaluated):
//! X = 3+13+21 = 37, shown 29% because 3700 = 29*125+75.
//! Y = 5+16+68 = 89, shown 71% because 8900 = 71*125+25.
//! Z = 17+18+29 = 64, shown 51% because 6400 = 51*125+25.
//! W = 56+31+101 = 188, shown 150% because 18800 = 150*125+50.
//! Every result: input 271, output 19, no total, cost 0.375, model m, limit 125.
//! Wrong companions copied beside each case: 271 (accounting input), 24 (3+21, cache
//! write dropped), 43 (37+6, output added), 125 (188 capped at the window).
//!
//! judge_pairs.log on 1ad86d466: lines 17-20 and 23-30 are the twelve pairs whose
//! correct value is refused and whose wrong value is accepted (R-300, R-301, R-302).

use super::*;
use serde_json::{Value, json};

const HAND_CASES: &str = include_str!("fix3_hand_cases.json");

fn hand_rows() -> Vec<Value> {
    serde_json::from_str(HAND_CASES).expect("fix3_hand_cases.json")
}

fn jsonl(frames: &[Value]) -> String {
    frames.iter().map(|line| format!("{line}\n")).collect()
}

/// Persisted usage with the hand `context_used`. Accounting fields are the derivation's
/// result constants, not a sum of the assistant blocks.
fn hand_usage(context_used: &Value) -> Value {
    json!({
        "input_tokens": 271,
        "output_tokens": 19,
        "total_tokens": null,
        "cost_usd": 0.375,
        "context_used": context_used,
        "context_limit": 125,
    })
}

fn activity_part(offset: u64, item: &str, activity: &str, usage: Option<Value>) -> Part {
    let mut payload = json!({
        "native_stream": "claude",
        "native_item_id": item,
        "received_offset": offset,
        "activity": activity,
    });
    if let Some(usage) = usage {
        payload["usage"] = usage;
    }
    Part::of(1, "public.activity", &payload, String::new())
}

fn parts_for(frames: &[Value], context_used: &Value) -> Vec<Part> {
    let mut parts = Vec::new();
    for (index, frame) in frames.iter().enumerate() {
        let offset = index as u64;
        if frame["type"] == "system" && frame["subtype"] == "compact_boundary" {
            let id = frame["uuid"].as_str().unwrap_or("compact");
            parts.push(activity_part(offset, id, "compaction_completed", None));
        }
        if frame["type"] == "result" {
            let id = frame["uuid"].as_str().unwrap_or("result");
            parts.push(activity_part(
                offset,
                id,
                "usage",
                Some(hand_usage(context_used)),
            ));
        }
    }
    parts
}

fn assert_result_constants(name: &str, frame: &Value) {
    assert_eq!(frame["usage"]["input_tokens"], 271, "{name}: hand input");
    assert_eq!(frame["usage"]["output_tokens"], 19, "{name}: hand output");
    assert!(
        frame["usage"].get("total_tokens").is_none(),
        "{name}: hand result has no total"
    );
    assert_eq!(frame["total_cost_usd"], json!(0.375), "{name}: hand cost");
    assert_eq!(
        frame["modelUsage"]["m"]["contextWindow"], 125,
        "{name}: hand limit"
    );
    assert_eq!(
        frame["modelUsage"]["m"]["canonicalModel"], "m",
        "{name}: hand model"
    );
}

/// CTXUSE-R-300 / R-301 / R-302 (Amendment 8 J6a). Each of the 32 hand cases accepts its
/// copied expected value and refuses its copied wrong value. Unknown is JSON null.
#[test]
fn ctxuse_j6a_hand_pairs_accept_hand_value_and_refuse_wrong() {
    let rows = hand_rows();
    assert_eq!(rows.len(), 32, "the reviewer corpus is 32 cases");
    let mut bad = Vec::new();
    for row in &rows {
        let name = row["case"].as_str().expect("case name");
        let frames = row["frames"].as_array().expect("frames");
        let result = frames
            .iter()
            .rev()
            .find(|frame| frame["type"] == "result")
            .expect("one result");
        assert_result_constants(name, result);
        let raw = jsonl(frames);
        let expected = &row["expected"];
        let wrong = &row["wrong"];
        let good = raw_usage_holds(
            "claude-stream-json-v1",
            raw.as_bytes(),
            &parts_for(frames, expected),
        );
        let refused = raw_usage_holds(
            "claude-stream-json-v1",
            raw.as_bytes(),
            &parts_for(frames, wrong),
        );
        println!("PAIR {name} correct={expected} {good:?} wrong={wrong} {refused:?}");
        if good.is_err() || refused.is_ok() {
            bad.push(name.to_owned());
        }
    }
    assert!(
        bad.is_empty(),
        "incorrect decisions {bad:?} (judge_pairs.log lines 17-20 and 23-30 on 1ad86d466)"
    );
}

/// Amendment 8 J6b lock: the product normaliser's emitted usage equals the hand value
/// on every case. A disagreement stops that case; this test does not edit the producer.
#[test]
fn ctxuse_j6b_producer_output_equals_hand_value() {
    use hoh_agents::public_stream::Mode;
    let rows = hand_rows();
    assert_eq!(rows.len(), 32, "the reviewer corpus is 32 cases");
    let mut bad = Vec::new();
    for row in &rows {
        let name = row["case"].as_str().expect("case name");
        let frames = row["frames"].as_array().expect("frames");
        let raw = jsonl(frames);
        let parts = super::replays::replay(Mode::Claude, "2.1.346", raw.as_bytes(), false);
        let usages: Vec<_> = parts
            .iter()
            .filter(|part| part.activity.as_deref() == Some("usage"))
            .collect();
        let want = hand_usage(&row["expected"]);
        let got = usages.last().and_then(|part| part.usage.clone());
        if usages.len() != 1 || got.as_ref() != Some(&want) {
            bad.push(format!(
                "{name}: producer {got:?} hand {want} (usage parts {})",
                usages.len()
            ));
        }
    }
    assert!(
        bad.is_empty(),
        "producer disagrees with the hand value:\n{}",
        bad.join("\n")
    );
}

/// Amendment 8 J2: the judge publishes a closed member list for each reviewed frame kind,
/// and that list equals the recorded reviewed-keys frame both ways (nothing extra, nothing
/// missing). The red list is empty, so this fails until the lists are written.
#[test]
fn ctxuse_j2_closed_member_list_matches_reviewed_keys_both_ways() {
    let mine = super::claude_context::closed_frame_shapes();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/protocol/families/claude-stream-json-v1/reviewed-keys.json");
    let fixture: Value = serde_json::from_str(
        &std::fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("read {}: {err}", path.display())),
    )
    .expect("reviewed-keys json");
    let frames = &fixture["frames"];
    const KINDS: [&str; 4] = [
        "system/init",
        "system/compact_boundary",
        "assistant",
        "result/*",
    ];
    for kind in KINDS {
        assert!(
            mine.contains_key(kind),
            "judge closed list is missing frame kind {kind}"
        );
        assert!(
            frames.get(kind).is_some(),
            "fixture is missing frame kind {kind}"
        );
        assert_eq!(
            &mine[kind], &frames[kind],
            "drift on {kind}: judge list and recorded frame differ"
        );
    }
    let extra: Vec<_> = mine
        .keys()
        .copied()
        .filter(|kind| !KINDS.contains(kind))
        .collect();
    assert!(
        extra.is_empty(),
        "judge closed list has kinds the four recorded frames do not name: {extra:?}"
    );
    let missing: Vec<_> = KINDS
        .iter()
        .copied()
        .filter(|kind| !mine.contains_key(kind))
        .collect();
    assert!(
        missing.is_empty(),
        "recorded frames missing from the judge list: {missing:?}"
    );
}

/// Amendment 8 J5: a shape-clean init that does not name session_id is a configuration no
/// rule decides. The judge returns an error, never a number and never a default unknown.
#[test]
fn ctxuse_j5_undecided_init_without_session_is_an_error() {
    let raw = jsonl(&[
        json!({"type":"system","subtype":"init","uuid":"i"}),
        json!({
            "type":"assistant","uuid":"x","parent_tool_use_id":null,"session_id":"own",
            "message":{
                "id":"X","model":"m",
                "content":[{"type":"text","text":"x"}],
                "usage":{
                    "input_tokens":3,
                    "cache_creation_input_tokens":13,
                    "cache_read_input_tokens":21,
                    "output_tokens":6
                }
            }
        }),
        json!({
            "type":"result","subtype":"success","uuid":"r","session_id":"own","is_error":false,
            "usage":{"input_tokens":271,"output_tokens":19},
            "total_cost_usd":0.375,
            "modelUsage":{"m":{"contextWindow":125,"canonicalModel":"m"}}
        }),
    ]);
    let got = super::claude_context::derive_claude_results(raw.as_bytes());
    assert!(
        got.as_ref().is_err_and(|err| err.contains("undecided")),
        "undecided init must be an error containing 'undecided', got {got:?}"
    );
}

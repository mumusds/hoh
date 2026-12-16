//! Amendment 9 J9 / J6b red tests (CTXUSE-R-400, R-401, R-402, R-405).
//!
//! Hand values are the round-4 derivation literals (derivation.md, own_pairs.log, direct.log),
//! copied, never summed. IN-G accepts the hand and refuses every other value. NON-G is
//! ERROR(`non-conformant <kind>, <line>`) for every value, the hand included. Labels come from
//! `.hoh-dev/self-tests/m4-ctxuse/fix4/g-table.md`, written before this file.

use super::*;
use serde_json::{Value, json};

const HAND_CASES: &str = include_str!("fix3_hand_cases.json");

fn jsonl(frames: &[Value]) -> String {
    frames.iter().map(|line| format!("{line}\n")).collect()
}

fn hand_rows() -> Vec<Value> {
    serde_json::from_str(HAND_CASES).expect("fix3_hand_cases.json")
}

fn activity(offset: u64, item: &str, activity: &str, usage: Option<Value>) -> Part {
    let mut payload = json!({
        "native_stream": "claude",
        "native_item_id": item,
        "received_offset": offset,
        "activity": activity,
        "attempt_id": "dev/r4",
    });
    if let Some(usage) = usage {
        payload["usage"] = usage;
    }
    Part::of(1, "public.activity", &payload, String::new())
}

fn usage60(context_used: &Value) -> Value {
    json!({
        "input_tokens": 163,
        "output_tokens": 7,
        "total_tokens": null,
        "cost_usd": 0.125,
        "context_used": context_used,
        "context_limit": 60,
    })
}

fn usage80(context_used: &Value) -> Value {
    json!({
        "input_tokens": 452,
        "output_tokens": 11,
        "total_tokens": null,
        "cost_usd": 0.25,
        "context_used": context_used,
        "context_limit": 80,
    })
}

fn judge_at(
    raw: &str,
    offset: u64,
    item: &str,
    usage: Value,
    compact: Option<u64>,
) -> Result<(), String> {
    let mut parts = Vec::new();
    if let Some(at) = compact {
        parts.push(activity(at, "c", "compaction_completed", None));
    }
    parts.push(activity(offset, item, "usage", Some(usage)));
    raw_usage_holds("claude-stream-json-v1", raw.as_bytes(), &parts)
}

fn holds_nonconformant(got: &Result<(), String>, kind: &str, line: u64) -> bool {
    let needle = format!("non-conformant {kind}, {line}");
    got.as_ref().is_err_and(|err| err.contains(&needle))
}

struct Round4 {
    name: &'static str,
    /// `Some` is IN-G: that value is accepted and every other value is refused.
    /// `None` is NON-G: every value is `non-conformant <kind>, <line>`.
    hand: Option<Value>,
    kind: &'static str,
    line: u64,
    frames: Vec<Value>,
    result_at: u64,
    usage: fn(&Value) -> Value,
    values: Vec<Value>,
    compact: Option<u64>,
    /// A phantom compaction activity must not make a NON-G boundary pass.
    phantom: bool,
}

fn w60_init() -> Value {
    json!({"type":"system","subtype":"init","uuid":"i","session_id":"s"})
}

fn w60_block(
    uuid: &str,
    id: &str,
    input: Value,
    text: Option<&str>,
    i: u64,
    c: u64,
    r: u64,
) -> Value {
    let content = if let Some(text) = text {
        json!([{"type":"text","text":text}])
    } else {
        json!([{"type":"tool_use","id":"tool","name":"Read","input":input}])
    };
    json!({
        "type":"assistant","parent_tool_use_id":null,"uuid":uuid,"session_id":"s",
        "message":{"id":id,"model":"m","content":content,
            "usage":{"input_tokens":i,"cache_creation_input_tokens":c,"cache_read_input_tokens":r}}
    })
}

fn w60_result() -> Value {
    json!({
        "type":"result","subtype":"success","uuid":"r","session_id":"s","is_error":false,
        "usage":{"input_tokens":163,"output_tokens":7},"total_cost_usd":0.125,
        "modelUsage":{"m":{"contextWindow":60}}
    })
}

fn w80_init() -> Value {
    json!({"type":"system","subtype":"init","uuid":"init","session_id":"s"})
}

fn w80_text(uuid: &str, id: &str, sid: Value, text: Value, i: u64, c: u64, r: u64) -> Value {
    json!({
        "type":"assistant","uuid":uuid,"parent_tool_use_id":null,"session_id":sid,
        "message":{"id":id,"model":"m","content":[{"type":"text","text":text}],
            "usage":{"input_tokens":i,"cache_creation_input_tokens":c,"cache_read_input_tokens":r}}
    })
}

fn w80_result() -> Value {
    json!({
        "type":"result","subtype":"success","uuid":"end","session_id":"s","is_error":false,
        "usage":{"input_tokens":452,"output_tokens":11},"total_cost_usd":0.25,
        "modelUsage":{"m":{"contextWindow":80}}
    })
}

fn round4_cases() -> Vec<Round4> {
    let n = Value::Null;
    let init = w60_init();
    let a = w60_block("x", "a", json!({"file_path":"p"}), None, 3, 4, 14);
    let b = w60_block("y", "a", Value::Null, Some("second"), 9, 5, 19);
    let result = w60_result();
    let mut anon = a.clone();
    anon.as_object_mut().expect("object").remove("session_id");
    let mut invalid = a.clone();
    invalid["session_id"] = Value::Null;
    let mut num = a.clone();
    num["message"]["content"][0]["input"] = json!({"file_path": 90});
    let mut cmd = a.clone();
    cmd["message"]["content"][0]["input"] = json!({"command": true});
    let mut path = a.clone();
    path["message"]["content"][0]["input"] = json!({"path": []});
    let mut opaque = a.clone();
    opaque["message"]["content"][0]["input"] = json!({"extension": 90});
    let boundary = json!({"type":"system","subtype":"compact_boundary","uuid":"c","future":true});

    let i = w80_init();
    let text_a = w80_text("a", "A", json!("s"), json!("test"), 8, 0, 9);
    let text_b = w80_text("b", "B", json!("s"), json!("test"), 12, 15, 26);
    let end = w80_result();
    let mut a2 = text_a.clone();
    a2["uuid"] = json!("a2");
    let mut b2 = text_b.clone();
    b2["message"]["id"] = json!("A");
    b2["uuid"] = json!("a2");
    let mut un = text_a.clone();
    un.as_object_mut().expect("object").remove("session_id");
    let mut bad_sid = text_a.clone();
    bad_sid["session_id"] = Value::Null;
    let mut bad_num = text_a.clone();
    bad_num["session_id"] = json!(17);
    let mut bad_child = text_a.clone();
    bad_child["message"]["content"][0]["text"] = json!(7);
    let mut nested = text_a.clone();
    nested["message"]["usage"]["new_member"] = json!(1);
    let mut foreign = text_a.clone();
    foreign["session_id"] = json!("t");
    foreign["uuid"] = json!("f");
    let mut maxed = text_a.clone();
    maxed["message"]["usage"] = json!({
        "input_tokens": 18_446_744_073_709_551_600u64,
        "cache_creation_input_tokens": 1,
        "cache_read_input_tokens": 14
    });
    let compact = json!({"type":"system","subtype":"compact_boundary","uuid":"c","session_id":"s"});
    let mut bad_c = compact.clone();
    bad_c["unseen"] = json!(1);
    let huge = json!(18_446_744_073_709_551_615u64);

    vec![
        Round4 {
            name: "clean",
            hand: Some(json!(21)),
            kind: "assistant",
            line: 0,
            frames: vec![init.clone(), a.clone(), b.clone(), result.clone()],
            result_at: 3,
            usage: usage60,
            values: vec![json!(21), n.clone(), json!(33)],
            compact: None,
            phantom: false,
        },
        Round4 {
            name: "bag_open",
            hand: Some(json!(21)),
            kind: "assistant",
            line: 0,
            frames: vec![init.clone(), opaque, b.clone(), result.clone()],
            result_at: 3,
            usage: usage60,
            values: vec![json!(21), n.clone(), json!(33)],
            compact: None,
            phantom: false,
        },
        Round4 {
            name: "file_path_number",
            hand: None,
            kind: "assistant",
            line: 2,
            frames: vec![init.clone(), num, b.clone(), result.clone()],
            result_at: 3,
            usage: usage60,
            values: vec![n.clone(), json!(21), json!(33)],
            compact: None,
            phantom: false,
        },
        Round4 {
            name: "command_bool",
            hand: None,
            kind: "assistant",
            line: 2,
            frames: vec![init.clone(), cmd, result.clone()],
            result_at: 2,
            usage: usage60,
            values: vec![n.clone(), json!(21), json!(163)],
            compact: None,
            phantom: false,
        },
        Round4 {
            name: "path_array",
            hand: None,
            kind: "assistant",
            line: 2,
            frames: vec![init.clone(), path, result.clone()],
            result_at: 2,
            usage: usage60,
            values: vec![n.clone(), json!(21), json!(163)],
            compact: None,
            phantom: false,
        },
        Round4 {
            name: "wrong_sid",
            hand: None,
            kind: "assistant",
            line: 2,
            frames: vec![init.clone(), invalid, b.clone(), result.clone()],
            result_at: 3,
            usage: usage60,
            values: vec![n.clone(), json!(21), json!(33)],
            compact: None,
            phantom: false,
        },
        Round4 {
            name: "no_init",
            hand: None,
            kind: "assistant",
            line: 1,
            frames: vec![anon, b, result.clone()],
            result_at: 2,
            usage: usage60,
            values: vec![json!(21), json!(33), n.clone()],
            compact: None,
            phantom: false,
        },
        Round4 {
            name: "bad_boundary",
            hand: None,
            kind: "system/compact_boundary",
            line: 3,
            frames: vec![init, a, boundary, result],
            result_at: 3,
            usage: usage60,
            values: vec![n.clone(), json!(21), json!(163)],
            compact: None,
            phantom: true,
        },
        Round4 {
            name: "explicit_zero",
            hand: Some(json!(17)),
            kind: "assistant",
            line: 0,
            frames: vec![i.clone(), text_a.clone(), end.clone()],
            result_at: 2,
            usage: usage80,
            values: vec![json!(17), json!(8), n.clone()],
            compact: None,
            phantom: false,
        },
        Round4 {
            name: "exact_u64",
            hand: Some(huge.clone()),
            kind: "assistant",
            line: 0,
            frames: vec![i.clone(), maxed, end.clone()],
            result_at: 2,
            usage: usage80,
            values: vec![huge, json!(80), n.clone()],
            compact: None,
            phantom: false,
        },
        Round4 {
            name: "rejected_content",
            hand: None,
            kind: "assistant",
            line: 2,
            frames: vec![i.clone(), bad_child.clone(), b2.clone(), end.clone()],
            result_at: 3,
            usage: usage80,
            values: vec![n.clone(), json!(53), json!(17)],
            compact: None,
            phantom: false,
        },
        Round4 {
            name: "nested_extra",
            hand: None,
            kind: "assistant",
            line: 3,
            frames: vec![i.clone(), text_b.clone(), nested, a2.clone(), end.clone()],
            result_at: 4,
            usage: usage80,
            values: vec![n.clone(), json!(17), json!(53)],
            compact: None,
            phantom: false,
        },
        Round4 {
            name: "bridge_replay",
            hand: None,
            kind: "assistant",
            line: 3,
            frames: vec![
                i.clone(),
                foreign,
                un.clone(),
                compact.clone(),
                text_b.clone(),
                a2.clone(),
                end.clone(),
            ],
            result_at: 6,
            usage: usage80,
            values: vec![json!(53), json!(17), n.clone()],
            compact: Some(3),
            phantom: false,
        },
        Round4 {
            name: "first_attempt",
            hand: Some(json!(17)),
            kind: "assistant",
            line: 0,
            frames: vec![i.clone(), text_a.clone(), end.clone()],
            result_at: 2,
            usage: usage80,
            values: vec![json!(17), json!(53), n.clone()],
            compact: None,
            phantom: false,
        },
        Round4 {
            name: "same_role_next_attempt",
            hand: Some(json!(53)),
            kind: "assistant",
            line: 0,
            frames: vec![i.clone(), b2.clone(), end.clone()],
            result_at: 2,
            usage: usage80,
            values: vec![json!(53), json!(17), n.clone()],
            compact: None,
            phantom: false,
        },
        Round4 {
            name: "first_null_sid",
            hand: None,
            kind: "assistant",
            line: 2,
            frames: vec![i.clone(), bad_sid, b2.clone(), end.clone()],
            result_at: 3,
            usage: usage80,
            values: vec![n.clone(), json!(53), json!(17)],
            compact: None,
            phantom: false,
        },
        Round4 {
            name: "number_sid_compact",
            hand: None,
            kind: "assistant",
            line: 2,
            frames: vec![
                i.clone(),
                bad_num,
                compact.clone(),
                text_b.clone(),
                a2,
                end.clone(),
            ],
            result_at: 5,
            usage: usage80,
            values: vec![json!(53), json!(17), n.clone()],
            compact: Some(2),
            phantom: false,
        },
        Round4 {
            name: "no_init_anonymous_then_named_same",
            hand: None,
            kind: "assistant",
            line: 1,
            frames: vec![un, b2, end.clone()],
            result_at: 2,
            usage: usage80,
            values: vec![json!(17), json!(53), n.clone()],
            compact: None,
            phantom: false,
        },
        Round4 {
            name: "refused_boundary",
            hand: None,
            kind: "system/compact_boundary",
            line: 3,
            frames: vec![i.clone(), text_a, bad_c, end.clone()],
            result_at: 3,
            usage: usage80,
            values: vec![n.clone(), json!(17), json!(452)],
            compact: None,
            phantom: true,
        },
        Round4 {
            name: "named_after_rejected",
            hand: None,
            kind: "assistant",
            line: 1,
            frames: vec![bad_child, text_b, end],
            result_at: 2,
            usage: usage80,
            values: vec![json!(53), json!(17), n],
            compact: None,
            phantom: false,
        },
    ]
}

/// CTXUSE-R-400 / R-401 / R-402 / R-405. Each round-4 Claude case is IN-G or NON-G from G's table.
#[test]
fn ctxuse_r400_j9_round4_claude_cases_are_in_g_or_error() {
    let mut bad = Vec::new();
    for case in round4_cases() {
        let raw = jsonl(&case.frames);
        for value in &case.values {
            let result_id = case
                .frames
                .iter()
                .rev()
                .find(|frame| frame["type"] == "result")
                .and_then(|frame| frame["uuid"].as_str())
                .unwrap_or("end");
            let got = judge_at(
                &raw,
                case.result_at,
                result_id,
                (case.usage)(value),
                case.compact,
            );
            let ok = match &case.hand {
                Some(hand) => {
                    if value == hand {
                        got.is_ok()
                    } else {
                        got.is_err()
                    }
                }
                None => holds_nonconformant(&got, case.kind, case.line),
            };
            if !ok {
                bad.push(format!(
                    "{} value {value} hand {:?} got {got:?}",
                    case.name, case.hand
                ));
            }
        }
        if case.phantom {
            let hand = case.values[0].clone();
            let result_id = case
                .frames
                .iter()
                .rev()
                .find(|frame| frame["type"] == "result")
                .and_then(|frame| frame["uuid"].as_str())
                .unwrap_or("end");
            let parts = vec![
                activity(2, "c", "compaction_completed", None),
                activity(
                    case.result_at,
                    result_id,
                    "usage",
                    Some((case.usage)(&hand)),
                ),
            ];
            let got = raw_usage_holds("claude-stream-json-v1", raw.as_bytes(), &parts);
            if !holds_nonconformant(&got, case.kind, case.line) {
                bad.push(format!(
                    "{} phantom compaction still not {kind} line {line}: {got:?}",
                    case.name,
                    kind = case.kind,
                    line = case.line
                ));
            }
        }
    }
    assert!(bad.is_empty(), "round-4 G decisions:\n{}", bad.join("\n"));
}

/// Amendment 8 corpus cases whose verdict changes under J9, each with its G reason.
/// No other corpus case changes.
#[test]
fn ctxuse_r400_j9_amendment8_corpus_verdicts_follow_g() {
    // (case, kind, line). Line is the first frame outside G.
    let changed: &[(&str, &str, u64)] = &[
        ("R204_number", "system/init", 1),
        ("G2_own", "system/init", 1),
        ("G2_absent", "system/init", 1),
        ("G2_foreign", "system/init", 1),
        ("G2_boundary", "system/init", 1),
        ("G2_ok", "system/init", 1),
        // session_id "" is unrecorded (0 of 26 assistants), so this frame fails before the missing init.
        ("G2_first_missing", "assistant", 1),
        ("no_init_valid_result", "system/init", 1),
        ("G5_extra", "system/init", 1),
        ("G5_reinit", "system/init", 1),
        ("refused_newest", "assistant", 3),
        ("refused_repair", "assistant", 2),
        ("absent_to_named", "assistant", 2),
        ("named_to_absent", "assistant", 5),
        ("repair_with_sid", "assistant", 2),
        ("repair_without_sid", "assistant", 3),
    ];
    let rows = hand_rows();
    assert_eq!(rows.len(), 32, "the Amendment 8 corpus is 32 cases");
    let mut bad = Vec::new();
    for row in &rows {
        let name = row["case"].as_str().expect("case");
        let frames = row["frames"].as_array().expect("frames");
        let raw = jsonl(frames);
        let expected = &row["expected"];
        let wrong = &row["wrong"];
        let result_at = frames.len() as u64 - 1;
        let result_id = frames[frames.len() - 1]["uuid"]
            .as_str()
            .unwrap_or("result");
        let parts_of = |used: &Value| {
            let mut parts = Vec::new();
            for (index, frame) in frames.iter().enumerate() {
                let offset = index as u64;
                if frame["type"] == "system" && frame["subtype"] == "compact_boundary" {
                    let id = frame["uuid"].as_str().unwrap_or("compact");
                    parts.push(activity(offset, id, "compaction_completed", None));
                }
            }
            parts.push(activity(
                result_at,
                result_id,
                "usage",
                Some(json!({
                    "input_tokens": 271,
                    "output_tokens": 19,
                    "total_tokens": null,
                    "cost_usd": 0.375,
                    "context_used": used,
                    "context_limit": 125,
                })),
            ));
            parts
        };
        if let Some((_, kind, line)) = changed.iter().find(|(id, _, _)| *id == name) {
            for used in [expected, wrong] {
                let got = raw_usage_holds("claude-stream-json-v1", raw.as_bytes(), &parts_of(used));
                if !holds_nonconformant(&got, kind, *line) {
                    bad.push(format!(
                        "{name} {used} want non-conformant {kind}, {line} got {got:?}"
                    ));
                }
            }
        } else {
            let good =
                raw_usage_holds("claude-stream-json-v1", raw.as_bytes(), &parts_of(expected));
            let refused =
                raw_usage_holds("claude-stream-json-v1", raw.as_bytes(), &parts_of(wrong));
            if good.is_err() || refused.is_ok() {
                bad.push(format!(
                    "{name} stays IN-G: hand {expected} {good:?} wrong {wrong} {refused:?}"
                ));
            }
        }
    }
    assert!(bad.is_empty(), "corpus G verdicts:\n{}", bad.join("\n"));
}

/// J6b lock: the producer emits the hand `context_used` on every round-4 case.
/// A disagreement stops that case; this test does not edit the producer.
#[test]
fn ctxuse_j6b_round4_producer_output_equals_hand_value() {
    use hoh_agents::public_stream::Mode;
    let mut bad = Vec::new();
    for case in round4_cases() {
        let Some(hand) = case.hand.clone().or_else(|| producer_hand(&case)) else {
            continue;
        };
        let raw = jsonl(&case.frames);
        let parts = super::replays::replay(Mode::Claude, "2.1.346", raw.as_bytes(), false);
        let usages: Vec<_> = parts
            .iter()
            .filter(|part| part.activity.as_deref() == Some("usage"))
            .collect();
        let got = usages.last().and_then(|part| {
            part.usage
                .as_ref()
                .and_then(|usage| usage.get("context_used"))
                .cloned()
        });
        if usages.len() != 1 || got.as_ref() != Some(&hand) {
            bad.push(format!(
                "{}: producer {got:?} hand {hand} (usage parts {})",
                case.name,
                usages.len()
            ));
        }
    }
    assert!(
        bad.is_empty(),
        "producer disagrees with the round-4 hand value:\n{}",
        bad.join("\n")
    );
}

/// The producer's hand for a NON-G round-4 case, copied from derivation.md.
/// IN-G hands live on the case. This is not a sum.
fn producer_hand(case: &Round4) -> Option<Value> {
    Some(match case.name {
        "file_path_number" | "command_bool" | "path_array" | "wrong_sid" | "bad_boundary"
        | "rejected_content" | "nested_extra" | "first_null_sid" | "refused_boundary" => {
            Value::Null
        }
        // Window 60 first sample is 3+4+14.
        "no_init" => json!(21),
        // Window 80 anonymous first sample is 8+0+9.
        "no_init_anonymous_then_named_same" => json!(17),
        "bridge_replay" | "number_sid_compact" | "named_after_rejected" => json!(53),
        _ => return case.hand.clone(),
    })
}

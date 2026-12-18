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
    // Amendment 9 J9: these corpus frames are outside G, so both values are non-conformant.
    const NON_G: &[(&str, &str, u64)] = &[
        ("R204_number", "system/init", 1),
        ("G2_own", "system/init", 1),
        ("G2_absent", "system/init", 1),
        ("G2_foreign", "system/init", 1),
        ("G2_boundary", "system/init", 1),
        ("G2_ok", "system/init", 1),
        // session_id "" is unrecorded, so this frame fails before the missing init.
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
        if let Some((_, kind, line)) = NON_G.iter().find(|(id, _, _)| *id == name) {
            let needle = format!("non-conformant {kind}, {line}");
            let marks =
                |got: &Result<(), String>| got.as_ref().is_err_and(|err| err.contains(&needle));
            if !marks(&good) || !marks(&refused) {
                bad.push(format!("{name} want {needle}"));
            }
        } else if good.is_err() || refused.is_ok() {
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
    s2b5_recorded_shapes_match_the_judge_list(&mine["assistant"], &fixture);
}

/// DC-LIVESHAPE L3: the judge's two thinking members and three status kinds are what the live recording on C'' shows,
/// and its list of ignored kinds is closed: these ten, each in the protocol review too. `system/api_retry` (DC-LIVESHAPE
/// Amendment 3, S2B5F1B-01) is what the provider-fault recording shows (gate.rs CLAUDE_IGNORED).
fn s2b5_recorded_shapes_match_the_judge_list(assistant: &Value, review: &Value) {
    let ignored = &super::gate::table(super::native::Family::Claude)["unprojected"];
    let names = |v: &Value| -> std::collections::BTreeSet<String> {
        v.as_array()
            .expect("a list")
            .iter()
            .map(|v| v.as_str().expect("a name").to_owned())
            .collect()
    };
    let want = [
        "keep_alive",
        "rate_limit_event",
        "stream_event",
        "system/api_retry",
        "system/background_tasks_changed",
        "system/commands_changed",
        "system/task_notification",
        "system/task_started",
        "system/task_updated",
        "system/thinking_tokens",
    ];
    assert_eq!(names(ignored), want.map(str::to_owned).into());
    assert!(names(ignored).is_subset(&names(&review["unprojected"])));

    let raw = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../../tests/fixtures/protocol/claude/2.1.346/thinking-background-success/stdout.jsonl",
    ))
    .expect("the live recording");
    let frames: Vec<Value> = raw
        .lines()
        .map(|l| serde_json::from_str(l).expect("a JSON frame"))
        .collect();
    for kind in &want[3..] {
        if *kind == "system/api_retry" {
            continue; // cited from the provider-fault recording, checked below
        }
        let Some(subtype) = kind.strip_prefix("system/") else {
            continue;
        };
        if ["commands_changed", "task_notification", "task_started"].contains(&subtype) {
            continue; // cited from other recordings (gate.rs CLAUDE_IGNORED)
        }
        assert!(
            frames.iter().any(|f| f["subtype"] == subtype),
            "the recording has no system/{subtype}"
        );
    }
    let retry = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../../tests/fixtures/protocol/_provider-faults/claude/2.1.333/fault-429-retry-after-short/stdout.jsonl",
    ))
    .expect("the provider-fault recording");
    for line in [2, 3] {
        let f: Value = serde_json::from_str(retry.lines().nth(line - 1).expect("the cited line"))
            .expect("a JSON frame");
        assert_eq!(
            (&f["type"], &f["subtype"]),
            (&json!("system"), &json!("api_retry")),
            "fault-429-retry-after-short line {line}"
        );
    }
    let mut recorded = std::collections::BTreeSet::new();
    for f in frames.iter().filter(|f| f["type"] == "assistant") {
        recorded.extend(f.as_object().expect("a frame").keys().cloned());
    }
    let listed: std::collections::BTreeSet<String> = assistant["mapped"]
        .as_object()
        .expect("mapped")
        .keys()
        .cloned()
        .chain(names(&assistant["reviewed_ignored"]))
        .collect();
    assert_eq!(
        recorded.difference(&listed).collect::<Vec<_>>(),
        Vec::<&String>::new(),
        "recorded assistant members missing from the judge list"
    );
    for member in ["thinking_display", "thinking_duration_ms"] {
        assert!(
            recorded.contains(member) && listed.contains(member),
            "{member}: not both recorded and listed"
        );
    }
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
    assert_eq!(
        got.expect_err("J5"),
        "non-conformant system/init, 1 (J5: init names no session_id)"
    );
}

/// Amendment 8 J5: parent_tool_use_id present but neither null nor a string is a
/// configuration no rule decides. The judge returns an error, never a number.
#[test]
fn ctxuse_j5_undecided_parent_type_is_an_error() {
    let raw = jsonl(&[
        json!({"type":"system","subtype":"init","uuid":"i","session_id":"own"}),
        json!({
            "type":"assistant","uuid":"x","parent_tool_use_id":1,"session_id":"own",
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
    assert_eq!(
        got.expect_err("J5"),
        "non-conformant assistant, 2 (J5: parent_tool_use_id is neither null nor a string)"
    );
}

/// Amendment 8 J5: a result outside the closed member list is an error, not a guessed unknown.
#[test]
fn ctxuse_j5_undecided_unreviewed_result_is_an_error() {
    let raw = jsonl(&[
        json!({"type":"system","subtype":"init","uuid":"i","session_id":"own"}),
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
            "extra_unknown":1,
            "usage":{"input_tokens":271,"output_tokens":19},
            "total_cost_usd":0.375,
            "modelUsage":{"m":{"contextWindow":125,"canonicalModel":"m"}}
        }),
    ]);
    let got = super::claude_context::derive_claude_results(raw.as_bytes());
    assert_eq!(
        got.expect_err("J5"),
        "non-conformant result, 3 (J5: result is outside the closed member list)"
    );
}

/// Frames copied from the reviewer's mutations.rs. Hand context_used is null.
/// mutations.log on 1ad86d466: the old judge emitted the mutant's wrong value
/// (dev_noinit 73, dev_nosid 41, own_extra 41). This test does not sum tokens.
#[test]
fn ctxuse_fix3_mutant_frames_judge_is_null_and_producer_agrees() {
    use hoh_agents::public_stream::Mode;
    let init = json!({"type":"system","subtype":"init","uuid":"init","session_id":"s"});
    let mut bad = init.clone();
    bad["x_future"] = json!(1);
    let boundary =
        json!({"type":"system","subtype":"compact_boundary","uuid":"boundary","session_id":"s"});
    let result_open = json!({
        "type":"result","subtype":"success","uuid":"end","is_error":false,
        "usage":{"input_tokens":241,"output_tokens":17},"total_cost_usd":0.625,
        "modelUsage":{"claude-opus-5-5":{"contextWindow":100}}
    });
    let mut result_s = result_open.clone();
    result_s["session_id"] = json!("s");
    let x = json!({
        "type":"assistant","uuid":"x1","session_id":"s","parent_tool_use_id":null,
        "message":{"id":"X","model":"claude-opus-5-5","content":[{"type":"text","text":"m"}],
            "usage":{"input_tokens":7,"cache_creation_input_tokens":11,"cache_read_input_tokens":23,"output_tokens":2}}
    });
    let mut later = x.clone();
    later["uuid"] = json!("x2");
    let mut anon = x.clone();
    anon.as_object_mut().expect("object").remove("session_id");
    let mut z = x.clone();
    z["uuid"] = json!("z1");
    z["message"]["id"] = json!("Z");
    z["message"]["usage"]["cache_read_input_tokens"] = json!(46);
    let mut y = x.clone();
    y["uuid"] = json!("y1");
    y["message"]["id"] = json!("Y");
    y["message"]["usage"]["cache_read_input_tokens"] = json!(55);
    let mut foreign = y.clone();
    foreign["session_id"] = json!("t");
    let cases = [
        ("dev_noinit", vec![z, foreign, result_open]),
        (
            "dev_nosid",
            vec![init, anon, boundary, later, result_s.clone()],
        ),
        ("own_extra", vec![bad, x, result_s]),
    ];
    let mut bad_rows = Vec::new();
    for (name, frames) in cases {
        let raw = jsonl(&frames);
        let derived = super::claude_context::derive_claude_results(raw.as_bytes());
        // J9: dev_noinit and own_extra have no in-G init; dev_nosid's assistant omits session_id.
        // The judge is non-conformant. The producer's hand stays null.
        let judge_closed = derived
            .as_ref()
            .is_err_and(|err| err.contains("non-conformant"));
        let parts = super::replays::replay(Mode::Claude, "2.1.346", raw.as_bytes(), false);
        let producer_used = parts
            .iter()
            .rev()
            .find(|part| part.activity.as_deref() == Some("usage"))
            .and_then(|part| part.usage.as_ref())
            .and_then(|usage| usage.get("context_used"))
            .cloned();
        if !judge_closed || producer_used.as_ref() != Some(&Value::Null) {
            bad_rows.push(format!(
                "{name}: judge {derived:?} producer {producer_used:?} hand null"
            ));
        }
    }
    assert!(
        bad_rows.is_empty(),
        "mutant frames disagree:\n{}",
        bad_rows.join("\n")
    );
}

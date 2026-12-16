//! Amendment 14, AC-014-04/05. Round 5's hand inputs and public parts, no producer oracle.
use super::{Part, parts_locate_frames_by, raw_usage_holds, seq_follows_raw_order_by};
use serde_json::{Value, json};

fn lines(frames: &[Value]) -> String {
    frames.iter().map(|v| format!("{v}\n")).collect()
}

fn claude() -> [Value; 4] {
    let block = |id: &str, uuid: &str, i: u64, c: u64, r: u64| {
        json!({
            "type":"assistant","uuid":uuid,"session_id":"u","parent_tool_use_id":null,
            "message":{"id":id,"model":"aurora","content":[{"type":"text","text":"ok"}],
                "usage":{"input_tokens":i,"cache_creation_input_tokens":c,"cache_read_input_tokens":r}}
        })
    };
    [
        json!({"type":"system","subtype":"init","uuid":"init","session_id":"u"}),
        block("P", "p", 2, 19, 8),
        block("Q", "bad", 5, 11, 32),
        json!({"type":"result","subtype":"success","uuid":"r","session_id":"u","is_error":false,
            "modelUsage":{"aurora":{"contextWindow":64}},"total_cost_usd":0.375,
            "usage":{"input_tokens":317,"output_tokens":5}}),
    ]
}

fn claude_usage(raw: &[Value], used: Value) -> Result<(), String> {
    let part = Part::of(
        2,
        "public.activity",
        &json!({
            "native_stream":"claude","native_item_id":"r","received_offset":raw.len()-1,
            "activity":"usage","usage":{"context_used":used,"context_limit":64,
                "input_tokens":317,"output_tokens":5,"total_tokens":null,"cost_usd":0.375}
        }),
        String::new(),
    );
    raw_usage_holds("claude-stream-json-v1", lines(raw).as_bytes(), &[part])
}

#[test]
fn r500_validate_each_uuid_and_kind_before_dedupe() {
    // P = 2+19+8 = 29, Q = 5+11+32 = 48. No value survives a non-G third frame.
    let [init, p, q, end] = claude();
    assert_eq!(claude_usage(&claude(), json!(48)), Ok(()));
    let mut cache = q.clone();
    cache["message"]["usage"]["cache_read_input_tokens"] = json!("32");
    let mut tool = q;
    tool["message"]["content"] =
        json!([{"type":"tool_use","name":"Read","id":"zz","input":{"command":{}}}]);
    let mut errors = Vec::new();
    for (case, mut frame, uuid, kind) in [
        ("bad_cache", cache.clone(), "bad", "assistant"),
        ("bad_nested", tool.clone(), "bad", "assistant"),
        ("duplicate_uuid_bad_cache", cache, "p", "assistant"),
        ("duplicate_init_uuid_bad_tool", tool, "init", "assistant"),
        (
            "unrecorded_kind",
            json!({"type":"future_occupancy","usage":12}),
            "extra",
            "future_occupancy",
        ),
    ] {
        frame["uuid"] = json!(uuid);
        let raw = [init.clone(), p.clone(), frame, end.clone()];
        for used in [json!(29), json!(48), Value::Null] {
            let got = claude_usage(&raw, used.clone());
            if got != Err(format!("non-conformant {kind}, 3")) {
                errors.push(format!("{case} used={used} got {got:?}"));
            }
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

#[test]
fn r505_window_type_keeps_line_and_j5_reason() {
    // P = 29. The third line gives "64" instead of an integer window, so even 29 is inadmissible.
    let [init, p, _, mut end] = claude();
    end["modelUsage"]["aurora"]["contextWindow"] = json!("64");
    let raw = [init, p, end];
    for used in [json!(29), json!(48), Value::Null] {
        let why = claude_usage(&raw, used).expect_err("non-G result");
        assert!(
            why.starts_with("non-conformant result, 3") && why.contains("undecided"),
            "{why}"
        );
    }
}

#[test]
fn r501_codex_last_is_integer_or_error() {
    // last = 11+6 = 17, total = 125+47 = 172. Neither "17" nor [17] means null.
    let counts = |i, o, t: Value| {
        json!({"inputTokens":i,"outputTokens":o,"totalTokens":t,
        "cacheWriteInputTokens":0,"cachedInputTokens":0,"reasoningOutputTokens":0})
    };
    let mut errors = Vec::new();
    for last in [json!(17), json!("17"), json!([17])] {
        let raw = lines(&[json!({"method":"thread/tokenUsage/updated","params":{
            "threadId":"t","turnId":"r","tokenUsage":{"modelContextWindow":80,
                "last":counts(11,6,last.clone()),"total":counts(125,47,json!(172))}}})]);
        for used in [json!(17), json!(125), Value::Null] {
            let part = Part::of(
                1,
                "public.activity",
                &json!({"native_stream":"codex-app-server",
                "native_item_id":"usage/0","received_offset":0,"activity":"usage",
                "usage":{"context_used":used,"context_limit":80,"input_tokens":125,
                    "output_tokens":47,"total_tokens":172,"cost_usd":null}}),
                String::new(),
            );
            for family in ["codex-app-server-v1", "codex-app-server-v2"] {
                let got = raw_usage_holds(family, raw.as_bytes(), std::slice::from_ref(&part));
                let ok = if last == 17 {
                    got.is_ok() == (used == 17)
                } else {
                    got == Err("non-conformant thread/tokenUsage/updated, 1".into())
                };
                if !ok {
                    errors.push(format!("{family} last={last} used={used} got {got:?}"));
                }
            }
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

const REUSE: &str = "final_answer_item_id_reused";
const TOOL: &str = "item/started/commandExecution";
const REASON: &str = "item/started/reasoning";
fn item(method: &str, item: Value) -> Value {
    json!({"method":method,"params":{"threadId":"t","turnId":"r","item":item}})
}
fn done(id: &str) -> Value {
    item(
        "item/completed",
        json!({"id":id,"phase":"final_answer","text":"ok","type":"agentMessage"}),
    )
}
fn tool(id: &str, command: &str) -> Value {
    item(
        "item/started",
        json!({"id":id,"command":command,"cwd":"/w","commandActions":[],
        "type":"commandExecution","status":"inProgress"}),
    )
}
fn public(seq: u64, at: u64, kind: &str, block: &str, id: String) -> Part {
    Part::of(
        seq,
        kind,
        &json!({"attempt_id":"D","native_stream":"codex-app-server",
        "block_id":format!("D/public/codex-app-server/{block}"),"activity":REUSE,
        "received_offset":at,"native_item_id":id}),
        String::new(),
    )
}
fn diag(seq: u64, at: u64, kind: &str, suffix: &str) -> Part {
    let block = format!("diagnostic/{REUSE}/{kind}");
    public(
        seq,
        at,
        "public.diagnostic",
        &block,
        format!("{block}/{suffix}"),
    )
}
fn gap(at: u64, id: &str) -> Part {
    let block = format!("tool/{id}");
    public(
        at + 2,
        at,
        "public.gap",
        &block,
        format!("gap/{at}/{REUSE}/{block}"),
    )
}
fn check_reuse(raw: &str, cases: &[(&str, Vec<Part>, bool)]) {
    let grant = ["codex-app-server-v2"];
    let mut errors = Vec::new();
    for (label, parts, want) in cases {
        let identity = parts_locate_frames_by(parts, &grant, |_| raw.as_bytes());
        let order = seq_follows_raw_order_by(parts, &grant, |_| raw.as_bytes());
        if (identity.is_ok() && order.is_ok()) != *want {
            errors.push(format!(
                "{label} want={want} identity={identity:?} order={order:?}"
            ));
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

fn two_blocks() -> String {
    lines(&[
        done("L"),
        done("R"),
        done("L"),
        tool("L", "one"),
        tool("R", "two"),
        tool("L", "three"),
        tool("unused", "four"),
    ])
}

#[test]
fn r503_two_blocks_exact_multiset() {
    // 2 repeats 0. Reuses 3,4,5 owe a summary of 3 at 5 and only tool/L at 3, tool/R at 4.
    let pair = |gaps: Vec<Part>| {
        let mut parts = vec![diag(1, 3, TOOL, "first")];
        parts.extend(gaps);
        parts.push(diag(10, 5, TOOL, "summary/3"));
        parts
    };
    check_reuse(
        &two_blocks(),
        &[
            ("two_good", pair(vec![gap(3, "L"), gap(4, "R")]), true),
            ("two_left_only", pair(vec![gap(3, "L")]), false),
            ("two_right_only", pair(vec![gap(4, "R")]), false),
            ("two_none", pair(vec![]), false),
            (
                "two_repeated",
                pair(vec![gap(3, "L"), gap(4, "R"), gap(5, "L")]),
                false,
            ),
            (
                "two_extra",
                pair(vec![gap(3, "L"), gap(4, "R"), gap(6, "unused")]),
                false,
            ),
            ("summary_missing", vec![diag(1, 3, TOOL, "first")], false),
            (
                "only_summary_missing",
                vec![diag(1, 3, TOOL, "first"), gap(3, "L"), gap(4, "R")],
                false,
            ),
            (
                "reused_wrong_block",
                pair(vec![gap(3, "L"), gap(4, "L")]),
                false,
            ),
            (
                "duplicate_gap",
                pair(vec![gap(3, "L"), gap(3, "L"), gap(4, "R")]),
                false,
            ),
        ],
    );
}

#[test]
fn r503_other_kind_spurious_gap() {
    // 3 and 5 repeat 0 and 2. Only reasoning at 4 and 6 reuses A, with no public block (docs:46).
    let reason = |id: &str, text: &str| {
        item(
            "item/started",
            json!({"id":id,"type":"reasoning","summary":[text],"content":[]}),
        )
    };
    let open = item(
        "item/started",
        json!({"type":"agentMessage","id":"A","phase":"final_answer","text":""}),
    );
    let end = item(
        "item/completed",
        json!({"type":"agentMessage","id":"A","phase":"final_answer","text":"done"}),
    );
    let raw = lines(&[
        open.clone(),
        reason("B", "new"),
        end.clone(),
        open,
        reason("A", "one"),
        end,
        reason("A", "two"),
        reason("C", "new"),
    ]);
    let first = diag(2, 4, REASON, "first");
    let last = diag(3, 6, REASON, "summary/2");
    let extra = public(1, 0, "public.gap", "receive/0", format!("gap/0/{REUSE}"));
    check_reuse(
        &raw,
        &[
            ("reasoning", vec![first.clone(), last.clone()], true),
            ("other_kind_spurious", vec![extra, first, last], false),
        ],
    );
}

#[test]
fn r503_single_reuse_owes_gap_without_summary() {
    // L completes at 0. Its one reuse at 1 owes first + gap but no end summary.
    let raw = lines(&[done("L"), tool("L", "one")]);
    let first = diag(1, 1, TOOL, "first");
    check_reuse(
        &raw,
        &[
            ("single_good", vec![first.clone(), gap(1, "L")], true),
            ("single_no_gap", vec![first.clone()], false),
            ("single_no_first", vec![gap(1, "L")], false),
            (
                "single_extra_summary",
                vec![first, gap(1, "L"), diag(4, 1, TOOL, "summary/1")],
                false,
            ),
        ],
    );
}

#[test]
fn r504_native_ids_are_not_prefixes() {
    // L and L/R each completed once. Their distinct tool blocks both owe a gap, at 2 and 3.
    let raw = lines(&[done("L"), done("L/R"), tool("L", "one"), tool("L/R", "two")]);
    let first = diag(1, 2, TOOL, "first");
    let last = diag(6, 3, TOOL, "summary/2");
    check_reuse(
        &raw,
        &[
            (
                "prefix_good",
                vec![first.clone(), gap(2, "L"), gap(3, "L/R"), last.clone()],
                true,
            ),
            ("prefix_missing", vec![first, gap(2, "L"), last], false),
        ],
    );
}

#[test]
fn r500_first_invalid_frame_precedes_all_other_decisions() {
    // One valid sample (29), then a malformed ignored counter and a bad result.
    // The first violation wins even with no persisted activity at all.
    let [init, p, mut q, mut end] = claude();
    q["message"]["usage"]["output_tokens"] = json!(["8"]);
    end["errors"] = json!([false]);
    let raw = lines(&[init.clone(), p.clone(), q, end.clone()]);
    assert_eq!(
        raw_usage_holds("claude", raw.as_bytes(), &[]),
        Err("non-conformant assistant, 3".into())
    );
    assert!(
        claude_usage(&[init.clone(), p.clone(), end], json!(29))
            .is_err_and(|e| e.starts_with("non-conformant result, 3"))
    );
    for ty in ["system/init", "result/*"] {
        let fake = json!({"type":ty,"session_id":"u","subtype":"init"});
        assert_eq!(
            raw_usage_holds("claude", lines(&[init.clone(), fake]).as_bytes(), &[]),
            Err(format!("non-conformant {ty}, 2"))
        );
    }
    // A known, explicitly ignored method does not excuse a malformed successor.
    let ignored = json!({"method":"turn/started"});
    let bad = json!({"method":"thread/tokenUsage/updated",
        "params":{"tokenUsage":{"total":{"inputTokens":"125"}}}});
    for family in ["codex-app-server-v1", "codex-app-server-v2"] {
        assert_eq!(
            raw_usage_holds(
                family,
                lines(&[ignored.clone(), bad.clone()]).as_bytes(),
                &[]
            ),
            Err("non-conformant thread/tokenUsage/updated, 2".into())
        );
    }
}

#[test]
fn r503_an_absent_group_and_a_swapped_block_are_both_refused() {
    // The raw frames still owe the diagnostics at 3 and 5 and blocks L and R.
    let mut wrong = gap(4, "R");
    wrong.block_id = "D/public/codex-app-server/tool/L".into();
    check_reuse(
        &two_blocks(),
        &[
            ("all_missing", vec![], false),
            (
                "wrong_public_block",
                vec![
                    diag(1, 3, TOOL, "first"),
                    gap(3, "L"),
                    wrong,
                    diag(10, 5, TOOL, "summary/3"),
                ],
                false,
            ),
        ],
    );
}

#[test]
fn r503_unsafe_native_id_uses_the_receive_position() {
    // 129 ASCII bytes exceed the 128-byte limit. The sole reuse is at 1.
    let id = "x".repeat(129);
    let raw = lines(&[done(&id), tool(&id, "one")]);
    let first = diag(1, 1, TOOL, "first");
    let receive = public(2, 1, "public.gap", "gap/1", format!("gap/1/{REUSE}"));
    check_reuse(
        &raw,
        &[
            ("receive", vec![first.clone(), receive], true),
            ("leaked_id", vec![first.clone(), gap(1, &id)], false),
            ("missing", vec![first], false),
        ],
    );
}

#[test]
fn r503_independent_scan_has_no_product_guard_or_hold_types() {
    for src in [include_str!("gate.rs"), include_str!("reuse.rs")] {
        for line in src
            .lines()
            .map(|line| line.split("//").next().unwrap_or_default())
        {
            for forbidden in [
                "hoh_agents",
                "reviewed_keys(",
                "hold::",
                "guard_of(",
                "HoldClass",
                "ReuseKind",
            ] {
                assert!(
                    !line.contains(forbidden),
                    "independence violation: {forbidden}"
                );
            }
        }
    }
}

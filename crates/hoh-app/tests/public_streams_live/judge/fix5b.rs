//! DC-CTXUSE Amendment 15 N1, AC-014-01/04/05. Hand positions and reasons
//! from ADR-045 DC-S2C-FRAMES. No product replay or reader-derived expectations.
use super::{Part, parts_locate_frames_by, raw_usage_holds, seq_follows_raw_order_by};
use serde_json::json;

const EXEC: &str = "codex-exec-v1";
const HELD: &str = "codex-app-server-v2";
const INVALID: &str = "invalid_native_frame";
const INCOMPLETE: &str = "native_frame_incomplete_or_skipped";
const REDUCED: &str = "native_frame_reduced";
const OVER_LIMIT: usize = (1 << 20) + 1;

fn gap(stream: &str, at: u64, reason: &str) -> Part {
    Part::of(
        at + 1,
        "public.gap",
        &json!({"native_stream":stream,"native_item_id":format!("gap/{at}/{reason}"),
            "received_offset":at,"activity":reason}),
        String::new(),
    )
}

fn usage(at: u64) -> Part {
    Part::of(
        3,
        "public.activity",
        &json!({"native_stream":"codex-exec","native_item_id":format!("usage/{at}"),
            "received_offset":at,"activity":"usage","usage":{"input_tokens":7,"output_tokens":3,
            "total_tokens":10,"context_used":null,"context_limit":null,"cost_usd":null}}),
        String::new(),
    )
}

#[test]
fn n1a_invalid_does_not_hide_the_next_type_error() {
    // Invalid at 0 is transport only. A string for the integer input count at 1 fails G on line 2.
    let raw = b"bad\n{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":\"7\"}}\n";
    assert_eq!(
        raw_usage_holds(EXEC, raw, &[gap("codex-exec", 0, INVALID)]),
        Err("non-conformant turn.completed, 2".into())
    );
}

#[test]
fn n1b_fault_cannot_supply_usage() {
    // At 0 even a plausible 7 + 3 = 10 has no source. Refuse the part itself after M1 succeeds.
    let parts = [gap("codex-exec", 0, INVALID), usage(0)];
    assert_eq!(
        raw_usage_holds(EXEC, b"bad\n", &parts),
        Err("raw_usage_identity: part 3 has no frame in this raw file".into())
    );
    assert!(parts_locate_frames_by(&parts, &[EXEC], |_| b"bad\n").is_err());
}

#[test]
fn n1b_missing_gap_even_when_the_entire_stream_is_absent() {
    // The only frame is invalid at 0. Losing its only gap leaves zero parts, still one obligation.
    let raw = b"bad\n";
    let check = |parts: &[Part]| seq_follows_raw_order_by(parts, &[EXEC], |_| raw);
    assert_eq!(check(&[gap("codex-exec", 0, INVALID)]), Ok(()));
    assert!(check(&[]).is_err(), "missing gap accepted");
}

#[test]
fn n1b_gap_multiset_includes_multiplicity_position_and_reason() {
    // Empty at 0, CRLF at 1 and a JSON tail without LF at 2 owe exactly (0, invalid), (2, incomplete).
    let raw = b"\n{\"type\":\"turn.started\"}\r\n{\"type\":\"turn.started\"}";
    let check = |parts: &[Part]| seq_follows_raw_order_by(parts, &[EXEC], |_| raw);
    let invalid = gap("codex-exec", 0, INVALID);
    let cut = gap("codex-exec", 2, INCOMPLETE);
    assert_eq!(check(&[invalid.clone(), cut.clone()]), Ok(()));
    let mut duplicate = invalid.clone();
    duplicate.seq = 2;
    let mut failures = Vec::new();
    for (case, extra, last) in [
        ("duplicate", Some(duplicate), cut),
        ("moved", None, gap("codex-exec", 1, INCOMPLETE)),
        ("wrong reason", None, gap("codex-exec", 2, INVALID)),
    ] {
        let mut parts = vec![invalid.clone()];
        parts.extend(extra);
        parts.push(last);
        if check(&parts).is_ok() {
            failures.push(case);
        }
    }
    assert!(failures.is_empty(), "accepted {failures:?}");
}

#[test]
fn n1c_blank_then_crlf_keeps_the_usage_ordinal() {
    // The blank consumes 0. The complete CRLF frame at 1 accounts for 7 + 3 = 10, no context.
    let raw = b"\n{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":7,\"output_tokens\":3,\"total_tokens\":10}}\r\n";
    let parts = [gap("codex-exec", 0, INVALID), usage(1)];
    assert_eq!(raw_usage_holds(EXEC, raw, &parts), Ok(()));
    assert_eq!(seq_follows_raw_order_by(&parts, &[EXEC], |_| raw), Ok(()));
}

#[test]
fn n1c_refusal_ends_m1_and_reuse_at_the_same_frame() {
    // Unknown oversized head at 0 is terminal. Neither the bad kind nor the apparent reuse exists.
    let raw = format!(
        "{}\n{{\"method\":\"bad\"}}\n{{\"method\":\"item/completed\",\"params\":{{\"item\":{{\"id\":\"L\",\"type\":\"agentMessage\"}}}}}}\n\
        {{\"method\":\"item/agentMessage/delta\",\"params\":{{\"itemId\":\"L\",\"delta\":\"x\"}}}}\n",
        "x".repeat(OVER_LIMIT)
    );
    let parts = [gap("codex-app-server", 0, INCOMPLETE)];
    let order = seq_follows_raw_order_by(&parts, &[HELD], |_| raw.as_bytes());
    let usage = raw_usage_holds(HELD, raw.as_bytes(), &parts);
    assert_eq!((order, usage), (Ok(()), Ok(())));
}

#[test]
fn n1c_skipped_frame_has_no_shape_but_the_next_frame_does() {
    // App Server skips the oversized diff at 0 and continues. Only the complete scalar at 1 fails G.
    let raw = format!(
        "{{\"method\":\"turn/diff/updated\",\"params\":{{\"diff\":\"{}\"}}}}\n42\n",
        "x".repeat(OVER_LIMIT)
    );
    let parts = [gap("codex-app-server", 0, INCOMPLETE)];
    assert_eq!(
        seq_follows_raw_order_by(&parts, &[HELD], |_| raw.as_bytes()),
        Ok(())
    );
    assert!(seq_follows_raw_order_by(&[], &[HELD], |_| raw.as_bytes()).is_err());
    assert_eq!(
        raw_usage_holds(HELD, raw.as_bytes(), &parts),
        Err("non-conformant unknown, 2".into())
    );
}

#[test]
fn n1b_reduction_cannot_supply_an_item_or_seed_reuse() {
    // Amendment 16 P1 supersedes the old seed expectation in this test's name.
    // No item at 0, but DC-S2BP-REUSE makes L terminal and the delta at 1 a reuse.
    let raw = format!(
        "{{\"method\":\"item/completed\",\"params\":{{\"item\":{{\"type\":\"commandExecution\",\"id\":\"L\",\
         \"aggregatedOutput\":\"{}\"}},\"threadId\":\"t\",\"turnId\":\"r\"}}}}\n\
         {{\"method\":\"item/agentMessage/delta\",\"params\":{{\"itemId\":\"L\",\"delta\":\"x\"}}}}\n",
        "x".repeat(OVER_LIMIT)
    );
    let parts = reduced_then_delta_parts();
    let forged = Part::of(
        2,
        "public.tool_completed",
        &json!({"native_stream":"codex-app-server","native_item_id":"item/completed/L","received_offset":0}),
        String::new(),
    );
    let identity = parts_locate_frames_by(&[forged], &[HELD], |_| raw.as_bytes());
    let order = seq_follows_raw_order_by(&parts, &[HELD], |_| raw.as_bytes());
    assert_eq!((identity.is_ok(), order), (false, Ok(())));
    assert!(seq_follows_raw_order_by(&parts[..1], &[HELD], |_| raw.as_bytes()).is_err());
    assert!(seq_follows_raw_order_by(&[], &[HELD], |_| raw.as_bytes()).is_err());
}

// Amendment 16 P1, DC-S2BP-REUSE. Reduction at 0 still completes L.
// Its sole reuse at 1 owes a first diagnostic and the delta's message/L gap.
fn reduced_then_delta_parts() -> [Part; 3] {
    let reuse = "final_answer_item_id_reused";
    let part = |seq, kind, block: &str, name: String| {
        Part::of(
            seq,
            kind,
            &json!({"attempt_id":"D","native_stream":"codex-app-server","received_offset":1,
                "activity":reuse,"block_id":format!("D/public/codex-app-server/{block}"),
                "native_item_id":name}),
            String::new(),
        )
    };
    let mut reduction = gap("codex-app-server", 0, REDUCED);
    reduction.attempt_id = "D".into();
    reduction.block_id = "D/public/codex-app-server/gap/0".into();
    let diagnostic = format!("diagnostic/{reuse}/item/agentMessage/delta");
    [
        reduction,
        part(
            2,
            "public.diagnostic",
            &diagnostic,
            format!("{diagnostic}/first"),
        ),
        part(
            3,
            "public.gap",
            "message/L",
            format!("gap/1/{reuse}/message/L"),
        ),
    ]
}

#[test]
fn r600_ownj_c_reduced_completion_makes_the_next_delta_reuse() {
    // Keep the recorded item-first prefix. Only aggregatedOutput exceeds 1 MiB.
    let raw = format!(
        r#"{{"method":"item/completed","params":{{"item":{{"type":"commandExecution","id":"L","command":"ls","cwd":"/w","status":"completed","aggregatedOutput":"{}","exitCode":0}},"threadId":"t","turnId":"r"}}}}
{{"method":"item/agentMessage/delta","params":{{"threadId":"t","turnId":"r","itemId":"L","delta":"x"}}}}
"#,
        "x".repeat(OVER_LIMIT)
    );
    let check = |parts: &[Part]| seq_follows_raw_order_by(parts, &[HELD], |_| raw.as_bytes());
    let parts = reduced_then_delta_parts();
    assert_eq!(check(&parts), Ok(()));
    assert!(check(&parts[..1]).is_err(), "lost both reuse parts");
    for omitted in 0..parts.len() {
        let mut missing = parts.to_vec();
        missing.remove(omitted);
        assert!(check(&missing).is_err(), "lost part {omitted}");
    }
}

#[test]
fn r601_j5_reason_follows_kind_and_physical_line() {
    // The blank consumes line 1. The init on line 2 lacks the session needed to decide J5.
    let raw = b"\n{\"type\":\"system\",\"subtype\":\"init\",\"uuid\":\"i\"}\n";
    assert_eq!(
        raw_usage_holds("claude-stream-json-v1", raw, &[]),
        Err("non-conformant system/init, 2 (J5: init names no session_id)".into())
    );
}

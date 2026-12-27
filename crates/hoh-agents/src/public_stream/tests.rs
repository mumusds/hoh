use super::*;
use crate::compat::admission::testing;
use crate::compat::{Agent, SUITE_SET_SHA256, SuiteCase, SuiteStatus, public};
use hoh_core::public_output::PublicKind;
use serde_json::json;

/// The admission of an implementation of `mode` whose version line is `version`, verified as itself (its core cases
/// and its transport's public group PASS) through `Admission::of`; the version is shown, never compared.
fn admission(mode: Mode, version: &str) -> Admission {
    let transport = mode.transport();
    let (agent, _) = testing::reference(transport);
    let mut cases = testing::core_cases();
    cases.extend(testing::group(transport, SuiteStatus::Pass));
    testing::admission(agent, &testing::probed(agent, transport, version), cases)
}

/// A product normaliser of a channel admitted by [`admission`].
fn admitted(mode: Mode, version: &str) -> Normalizer {
    Normalizer::admitted(&admission(mode, version).grant(mode.transport()))
}

fn admitted_coalescing(mode: Mode, version: &str) -> Normalizer {
    Normalizer::admitted_coalescing(&admission(mode, version).grant(mode.transport()))
}

/// A product normaliser of a channel whose implementation has no compat manifest (Pending).
fn unadmitted(mode: Mode, version: &str) -> Normalizer {
    let transport = mode.transport();
    let (agent, _) = testing::reference(transport);
    Normalizer::admitted(
        &Admission::of(
            None,
            agent,
            &testing::probed(agent, transport, version),
            &SUITE_SET_SHA256,
            None,
        )
        .grant(transport),
    )
}
#[test]
fn test_011_05_native_modes_map_messages_tool_boundaries_and_usage() {
    for (mode, version, fixture) in [
        (
            Mode::Claude,
            "2.1.318",
            include_str!("../compat/fixtures/claude/tool.jsonl"),
        ),
        (
            Mode::CodexAppServer,
            "0.166.0",
            include_str!("../compat/fixtures/codex/tool.jsonl"),
        ),
        (
            Mode::CodexExec,
            "0.166.0",
            include_str!("../compat/fixtures/codex-exec/tool.jsonl"),
        ),
        (
            Mode::Pi,
            "1.6.0",
            include_str!("../compat/fixtures/pi/tool.jsonl"),
        ),
    ] {
        let mut n = admitted(mode, version);
        let parts: Vec<_> = fixture
            .lines()
            .enumerate()
            .flat_map(|(offset, line)| n.feed(&serde_json::from_str(line).unwrap(), offset as u64))
            .collect();
        let kinds: Vec<_> = parts.iter().map(|p| p.kind).collect();
        assert!(kinds.contains(&PublicKind::Message), "{mode:?} message");
        let start = kinds
            .iter()
            .position(|k| *k == PublicKind::ToolStart)
            .expect("tool start");
        let end = kinds
            .iter()
            .position(|k| *k == PublicKind::ToolEnd)
            .expect("tool end");
        assert!(start < end, "{mode:?} ordered boundaries");
        assert_eq!(
            parts[start].block_key, parts[end].block_key,
            "same native call"
        );
        assert!(
            parts.iter().any(|p| p.text.contains("HOH_SUITE_OK")),
            "{mode:?} public answer"
        );
        assert!(
            parts.iter().any(|p| p.usage.is_some()),
            "{mode:?} explicit usage"
        );
    }
}
#[test]
fn test_011_05_hidden_fields_and_tool_credentials_never_cross_public_boundary() {
    const SECRET: &str = "M4T09_UNIQUE_SECRET_e8c420af";
    let mut n = admitted(Mode::Claude, "2.1.318");
    // Hidden fields where the family's reviewed keys hold them (a session id reviewed as ignored, a thinking block
    // reviewed as never projected): the visible text alone crosses.
    let parts=n.feed(&json!({"type":"assistant","uuid":"frame-1","session_id":SECRET,"message":{"id":"m","content":[{"type":"thinking","thinking":SECRET,"signature":SECRET},{"type":"text","text":"visible"}]}}),0);
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].text, "visible");
    assert!(!serde_json::to_string(&parts).unwrap().contains(SECRET));
    let parts=n.feed(&json!({"type":"user","uuid":"frame-2","message":{"content":[{"type":"tool_result","tool_use_id":"c","content":format!("Authorization: Bearer {SECRET}\nvisible result"),"is_error":false}]}}),1);
    assert_eq!(parts.len(), 1);
    assert!(parts[0].redacted);
    assert!(parts[0].text.contains("visible result"));
    assert!(!serde_json::to_string(&parts).unwrap().contains(SECRET));
    // Hidden fields outside the reviewed keys (env, system prompt): since docs/adr/ADR-043.md decision 4 the frame is
    // diagnosed and nothing of it crosses, the visible text included (never complete).
    let parts=n.feed(&json!({"type":"assistant","uuid":"frame-3","env":{"TOKEN":SECRET},"system_prompt":SECRET,"message":{"id":"m3","content":[{"type":"text","text":"visible"}]}}),2);
    assert!(!serde_json::to_string(&parts).unwrap().contains(SECRET));
    assert!(
        parts
            .iter()
            .all(|p| matches!(p.kind, PublicKind::Diagnostic | PublicKind::Gap) && !p.complete),
        "{parts:?}"
    );
}
#[tokio::test]
async fn test_011_05_queue_accounts_for_inflight_body_and_marks_only_actual_backpressure() {
    accounts_the_blocked_interval(std::time::Duration::ZERO).await;
}
/// FLAKE-59: the runtime thread descheduled after the spawn, before the blocked send's first poll (modelled by a
/// blocking stall). The interval the test holds the reservation is timed from the registered block, so the stall
/// cannot shorten what the accounting must cover.
#[tokio::test]
async fn test_011_05_flake59_a_stall_before_the_block_registers_does_not_shorten_the_interval() {
    accounts_the_blocked_interval(std::time::Duration::from_millis(25)).await;
}
async fn accounts_the_blocked_interval(stall: std::time::Duration) {
    let (sender, mut receiver) = channel(Mode::Claude, &admission(Mode::Claude, "2.1.318"));
    let mut n = admitted(Mode::Claude, "2.1.318");
    let mut part=n.feed(&json!({"type":"assistant","uuid":"q","message":{"id":"q","content":[{"type":"text","text":"q"}]}}),0).remove(0);
    part.text = "x".repeat(512 << 10);
    sender.send(part.clone()).await.unwrap();
    let first = receiver.recv().await.unwrap();
    sender.send(part.clone()).await.unwrap();
    let second = receiver.recv().await.unwrap();
    let publishing = sender.clone();
    let blocked = tokio::spawn(async move { publishing.send(part).await });
    std::thread::sleep(stall);
    let bound = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !sender.backpressure().snapshot().1 {
        assert!(
            std::time::Instant::now() < bound,
            "the third send never blocked"
        );
        tokio::task::yield_now().await;
    }
    let registered = std::time::Instant::now();
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    assert!(
        !blocked.is_finished(),
        "in-flight bodies still hold the 1 MiB reservation"
    );
    assert!(sender.backpressure().snapshot().1);
    let held = registered.elapsed();
    drop(first);
    blocked.await.unwrap().unwrap();
    let delay = sender.backpressure().snapshot();
    assert!(!delay.1);
    assert!(delay.0 >= std::time::Duration::from_millis(20));
    assert!(delay.0 >= held, "{:?} < {held:?}", delay.0);
    drop(second);
}
#[test]
fn test_011_05_recorded_compaction_retry_and_resolved_model_are_explicit() {
    let mut pi = admitted(Mode::Pi, "1.6.0");
    let parts: Vec<_> = include_str!("../compat/fixtures/pi/compaction.jsonl")
        .lines()
        .enumerate()
        .flat_map(|(i, l)| pi.feed(&serde_json::from_str(l).unwrap(), i as u64))
        .collect();
    assert!(
        parts
            .iter()
            .any(|p| p.activity.as_deref() == Some("compaction_start"))
    );
    assert!(
        parts
            .iter()
            .any(|p| p.activity.as_deref() == Some("compaction_end"))
    );
    let mut claude = admitted(Mode::Claude, "2.1.318");
    let parts: Vec<_> =
        include_str!("../../../../tests/fixtures/protocol/claude/2.1.318/success/stdout.jsonl")
            .lines()
            .enumerate()
            .flat_map(|(i, l)| claude.feed(&serde_json::from_str(l).unwrap(), i as u64))
            .collect();
    assert!(parts.iter().any(|p| {
        p.model.as_deref() == Some("claude-opus-5-5")
            && p.usage
                .as_ref()
                .is_some_and(|u| u.context_limit == Some(1000000))
    }));
}
#[test]
fn test_011_05_replayed_native_delta_does_not_advance_later_offsets() {
    let mut n = admitted(Mode::CodexAppServer, "0.166.0");
    // Newline-terminated: DC-M4T09b holds an unterminated line until its newline arrives.
    let a = json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":"one\n"}});
    let b = json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":"two\n"}});
    assert_eq!(n.feed(&a, 10)[0].first_offset, 0);
    n.feed(&a, 10);
    let second = n.feed(&b, 11);
    assert_eq!(second[0].first_offset, 4, "replay must not invent a gap");
}
#[test]
fn test_011_05_schema_public_handoff_and_error_exclude_prompts_and_auth() {
    let mut n = admitted(Mode::CodexAppServer, "0.166.0");
    let frame = json!({"method":"item/completed","params":{"threadId":"t","turnId":"u","item":{"type":"collabAgentToolCall","id":"c","tool":"sendInput","status":"completed","prompt":"M4T09_HANDOFF_SECRET_81c9","reasoningEffort":"M4T09_HANDOFF_SECRET_81c9","senderThreadId":"t","receiverThreadIds":["other"],"agentsStates":{}}}});
    let p = n.feed(&frame, 0);
    assert!(
        p.iter()
            .any(|p| p.kind == PublicKind::ToolEnd && p.activity.as_deref() == Some("handoff"))
    );
    assert!(
        !serde_json::to_string(&p)
            .unwrap()
            .contains("M4T09_HANDOFF_SECRET_81c9")
    );
    let error = json!({"method":"error","params":{"threadId":"t","turnId":"u","willRetry":true,"error":{"message":"service unavailable","additionalDetails":"Authorization: Bearer M4T09_ERROR_SECRET_fa71"}}});
    let p = n.feed(&error, 1);
    assert!(
        p.iter()
            .any(|p| p.text == "service unavailable" && p.activity.as_deref() == Some("error"))
    );
    assert!(
        !serde_json::to_string(&p)
            .unwrap()
            .contains("M4T09_ERROR_SECRET_fa71")
    );
}

#[test]
fn test_011_05_recorded_failures_keep_public_errors_for_each_native_mode() {
    let cases = [
        (
            Mode::Claude,
            "2.1.318",
            include_str!(
                "../../../../tests/fixtures/protocol/claude/2.1.318/max-turns-error/stdout.jsonl"
            ),
            "Reached maximum",
        ),
        (
            Mode::CodexExec,
            "0.166.0",
            include_str!(
                "../../../../tests/fixtures/protocol/codex/0.166.0/exec-turn-failed/stdout.jsonl"
            ),
            "not supported",
        ),
        (
            Mode::Pi,
            "1.6.0",
            include_str!(
                "../../../../tests/fixtures/protocol/pi/1.6.0/rpc-invalid-model/stdout.jsonl"
            ),
            "Model not found",
        ),
    ];
    for (mode, version, fixture, expected) in cases {
        let mut normalizer = admitted(mode, version);
        let mut parts = Vec::new();
        for (offset, line) in fixture.lines().enumerate() {
            parts.extend(normalizer.feed(
                &serde_json::from_str(line).expect("recorded JSON"),
                offset as u64,
            ));
        }
        assert!(
            parts.iter().any(|p| p.kind == PublicKind::Diagnostic
                && p.activity.as_deref() == Some("error")
                && p.text.contains(expected)),
            "{mode:?}: explicit native failure remains public"
        );
    }
}

#[test]
fn test_011_05_failed_tools_are_not_presented_as_successful_boundaries() {
    for (mode, version, frame) in [
        (
            Mode::Claude,
            "2.1.318",
            serde_json::json!({"type":"user","uuid":"failure","message":{"content":[{"type":"tool_result","tool_use_id":"tool","content":"failed","is_error":true}]}}),
        ),
        (
            Mode::CodexAppServer,
            "0.166.0",
            serde_json::json!({"method":"item/completed","params":{"item":{"id":"tool","type":"commandExecution","status":"failed","exitCode":2,"aggregatedOutput":"failed"}}}),
        ),
        (
            Mode::CodexExec,
            "0.166.0",
            serde_json::json!({"type":"item.completed","item":{"id":"tool","type":"command_execution","status":"failed","exit_code":2,"aggregated_output":"failed"}}),
        ),
        (
            Mode::Pi,
            "1.6.0",
            serde_json::json!({"type":"tool_execution_end","toolCallId":"tool","isError":true,"result":{"content":[{"type":"text","text":"failed"}]}}),
        ),
    ] {
        let parts = admitted(mode, version).feed(&frame, 0);
        assert!(
            parts
                .iter()
                .any(|p| p.kind == PublicKind::ToolEnd
                    && p.activity.as_deref() == Some("tool_error")),
            "{mode:?}"
        );
    }
}

#[test]
fn test_011_05_pi_message_update_deltas_with_shared_response_id_are_not_dropped() {
    let mut n = admitted(Mode::Pi, "1.6.0");
    let start = json!({"type":"message_start","message":{"role":"assistant","responseId":"resp-1","content":[]}});
    let d1 = json!({"type":"message_update","message":{"role":"assistant","responseId":"resp-1"},"assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"hello\n"}});
    let d2 = json!({"type":"message_update","message":{"role":"assistant","responseId":"resp-1"},"assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"world\n"}});
    let end = json!({"type":"message_end","message":{"role":"assistant","responseId":"resp-1","content":[{"type":"text","text":"hello\nworld\n"}]}});
    let _ = n.feed(&start, 0);
    let p1 = n.feed(&d1, 1);
    let p2 = n.feed(&d2, 2);
    let p3 = n.feed(&end, 3);
    assert_eq!(p1.len(), 1);
    // Newline-terminated deltas: DC-M4T09b publishes nothing after a block's last newline before it arrives.
    assert_eq!(p1[0].text, "hello\n");
    assert_eq!(
        p2.len(),
        1,
        "second text_delta with same responseId must not be dropped"
    );
    assert_eq!(p2[0].text, "world\n");
    assert_eq!(p2[0].first_offset, 6);
    assert_eq!(p1[0].block_key, p2[0].block_key);
    assert_ne!(
        p1[0].native_item_id, p2[0].native_item_id,
        "each message_update delta must keep a distinct native_item_id"
    );
    assert!(
        p3.iter()
            .any(|p| p.kind == PublicKind::Message && p.complete && p.text.is_empty())
    );
}

#[test]
fn test_011_05_claude_two_text_blocks_same_message_including_non_ascii_boundary() {
    let mut n = admitted(Mode::Claude, "2.1.318");
    let a = n.feed(
        &json!({"type":"assistant","uuid":"u1","session_id":"s","message":{"id":"msg_1","content":[{"type":"text","text":"First paragraph."}]}}),
        0,
    );
    let b = n.feed(
        &json!({"type":"assistant","uuid":"u2","session_id":"s","message":{"id":"msg_1","content":[{"type":"text","text":"Second paragraph is longer."}]}}),
        1,
    );
    assert_eq!(a.len(), 1);
    assert_eq!(b.len(), 1);
    assert_ne!(
        a[0].block_key, b[0].block_key,
        "distinct Claude assistant frames of one message must have distinct block keys"
    );
    assert_eq!(b[0].first_offset, 0);
    assert_eq!(
        b[0].text, "Second paragraph is longer.",
        "second text block must not be sliced by first block offset"
    );

    // Non-ASCII boundary: first block is 2 ASCII bytes; byte offset 2 falls inside the 3-byte UTF-8 '中'.
    let c = n.feed(
        &json!({"type":"assistant","uuid":"u3","session_id":"s","message":{"id":"msg_2","content":[{"type":"text","text":"ab"}]}}),
        2,
    );
    let d = n.feed(
        &json!({"type":"assistant","uuid":"u4","session_id":"s","message":{"id":"msg_2","content":[{"type":"text","text":"中文第二段"}]}}),
        3,
    );
    assert_eq!(c.len(), 1);
    assert_eq!(d.len(), 1);
    assert_ne!(c[0].block_key, d[0].block_key);
    assert_eq!(d[0].first_offset, 0);
    assert_eq!(
        d[0].text, "中文第二段",
        "non-ASCII second block must not be emptied by char-boundary slice"
    );
}

#[test]
fn test_011_05_split_credential_across_deltas_is_redacted_without_misaligning_final() {
    let mut n = admitted(Mode::CodexAppServer, "0.166.0");
    let d1 = n.feed(
        &json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":"my pass"}}),
        0,
    );
    let d2 = n.feed(
        &json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":"word is hunter2\n"}}),
        1,
    );
    let done = n.feed(
        &json!({"method":"item/completed","params":{"item":{"type":"agentMessage","id":"m","text":"my password is hunter2\nvisible tail"}}}),
        2,
    );
    let all: Vec<_> = d1.into_iter().chain(d2).chain(done).collect();
    let combined: String = all.iter().map(|p| p.text.as_str()).collect();
    assert!(
        !combined.contains("hunter2"),
        "split credential must never appear in plaintext: {combined:?}"
    );
    assert!(
        all.iter().any(|p| p.redacted),
        "split credential must be marked redacted: {all:?}"
    );
    assert!(
        combined.contains("visible tail"),
        "redaction length change must not misalign final snapshot tail: {combined:?}"
    );
}

#[test]
fn test_011_05_unmapped_and_unsupported_frames_are_aggregated_with_kind_and_count() {
    let mut pi = admitted(Mode::Pi, "1.6.0");
    let mut emitted = Vec::new();
    for offset in 0..47u64 {
        emitted.extend(pi.feed(
            &json!({"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","delta":"secret thought"}}),
            offset,
        ));
    }
    assert!(
        emitted.len() <= 2,
        "47 unmapped thinking_delta frames must be aggregated, got {} diagnostics",
        emitted.len()
    );
    assert_eq!(
        emitted[0].frame_kind.as_deref(),
        Some("message_update/thinking_delta"),
        "diagnostic must record frame kind"
    );
    assert_eq!(emitted[0].count, Some(1));
    let summary = pi.flush();
    assert_eq!(summary.len(), 1);
    assert_eq!(
        summary[0].frame_kind.as_deref(),
        Some("message_update/thinking_delta")
    );
    assert_eq!(summary[0].count, Some(47));
    assert_eq!(summary[0].block_key, emitted[0].block_key);

    let mut unsupported = unadmitted(Mode::Claude, "9.9.9-unknown");
    let mut u_parts = Vec::new();
    for offset in 0..10u64 {
        u_parts.extend(unsupported.feed(
            &json!({"type":"assistant","uuid":format!("u{offset}")}),
            offset,
        ));
    }
    assert!(
        u_parts.len() <= 2,
        "10 frames of an unadmitted channel must be aggregated, got {}",
        u_parts.len()
    );
    assert_eq!(u_parts[0].frame_kind.as_deref(), Some("assistant"));
    assert_eq!(u_parts[0].count, Some(1));
    let u_summary = unsupported.flush();
    assert_eq!(u_summary.len(), 1);
    assert_eq!(u_summary[0].frame_kind.as_deref(), Some("assistant"));
    assert_eq!(u_summary[0].count, Some(10));
}

#[test]
fn test_011_05_coalescer_flushes_on_50ms_window_or_16kib_cap_and_preserves_offsets() {
    let t0 = Instant::now();
    let mut n = admitted_coalescing(Mode::CodexAppServer, "0.166.0");
    let p0 = n.feed_at(
        &json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":"hello "}}),
        0,
        t0,
    );
    assert!(p0.is_empty(), "small delta buffers within 50 ms / 16 KiB");
    let p1 = n.feed_at(
        &json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":"world\n"}}),
        1,
        t0 + Duration::from_millis(20),
    );
    assert!(p1.is_empty());
    let due = t0 + Duration::from_millis(40);
    assert_eq!(n.next_flush_deadline(), Some(due));
    assert!(n.flush_due(due - Duration::from_nanos(1)).is_empty());
    let flushed = n.flush_due(t0 + Duration::from_millis(50));
    assert_eq!(flushed.len(), 1);
    assert_eq!(flushed[0].text, "hello world\n");
    assert_eq!(flushed[0].first_offset, 0);

    // 16 KiB size cap flushes immediately without waiting for 50 ms (a whole line, so redaction withholds nothing).
    let big = format!("{}\n", "a".repeat(COALESCE_BYTES - 1));
    let p2 = n.feed_at(
        &json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":big}}),
        2,
        t0 + Duration::from_millis(51),
    );
    assert_eq!(p2.len(), 1);
    assert_eq!(p2[0].first_offset, 12);
    assert_eq!(p2[0].text.len(), COALESCE_BYTES);
}

#[tokio::test]
async fn test_011_05_publish_splits_over_one_mib_on_utf8_boundaries() {
    let (sender, mut receiver) = channel(Mode::Claude, &admission(Mode::Claude, "2.1.318"));
    let mut part = admitted(Mode::Claude, "2.1.318")
        .feed(
            &json!({"type":"assistant","uuid":"big-1","message":{"id":"m","content":[{"type":"text","text":"x"}]}}),
            0,
        )
        .remove(0);
    // 1 MiB - 1 ASCII bytes + 3-byte UTF-8 '中' straddling the 1 MiB boundary + tail.
    let prefix = "a".repeat((1 << 20) - 1);
    let body = format!("{prefix}中{}", "b".repeat(1024));
    part.first_offset = 10;
    part.text = body.clone();
    part.complete = true;
    let drain = tokio::spawn(async move {
        let mut out = Vec::new();
        while let Some(pending) = receiver.recv().await {
            out.push(pending.part);
        }
        out
    });
    publish(&sender, vec![part]).await.unwrap();
    drop(sender);
    let got = drain.await.unwrap();
    assert_eq!(got.len(), 2, "over-1MiB payload must split into 2 segments");
    assert_eq!(got[0].text.len(), (1 << 20) - 1);
    assert_eq!(got[0].first_offset, 10);
    assert!(!got[0].complete);
    assert!(got[0].native_item_id.ends_with("/segment/0"));
    assert_eq!(got[1].first_offset, 10 + ((1 << 20) - 1) as u64);
    assert!(got[1].text.starts_with('中'));
    assert!(got[1].complete);
    assert!(got[1].native_item_id.ends_with("/segment/1"));
    assert_eq!(got[0].block_key, got[1].block_key);
    assert_eq!(format!("{}{}", got[0].text, got[1].text), body);
}

#[test]
fn test_011_05_cross_mode_equality_explicit_null_capabilities_and_native_echo_mapping() {
    let mut signatures = Vec::new();
    for (mode, version, fixture) in [
        (
            Mode::Claude,
            "2.1.318",
            include_str!("../compat/fixtures/claude/tool.jsonl"),
        ),
        (
            Mode::CodexAppServer,
            "0.166.0",
            include_str!("../compat/fixtures/codex/tool.jsonl"),
        ),
        (
            Mode::CodexExec,
            "0.166.0",
            include_str!("../compat/fixtures/codex-exec/tool.jsonl"),
        ),
        (
            Mode::Pi,
            "1.6.0",
            include_str!("../compat/fixtures/pi/tool.jsonl"),
        ),
    ] {
        let mut n = admitted(mode, version);
        let parts: Vec<_> = fixture
            .lines()
            .enumerate()
            .flat_map(|(offset, line)| n.feed(&serde_json::from_str(line).unwrap(), offset as u64))
            .collect();
        let tool_start = parts
            .iter()
            .position(|p| p.kind == PublicKind::ToolStart)
            .expect("tool start");
        let tool_end = parts
            .iter()
            .position(|p| p.kind == PublicKind::ToolEnd)
            .expect("tool end");
        let msg = parts
            .iter()
            .find(|p| p.kind == PublicKind::Message && p.text.contains("HOH_SUITE_OK"))
            .expect("assistant message");
        let usage_part = parts
            .iter()
            .find(|p| p.kind == PublicKind::Activity && p.activity.as_deref() == Some("usage"))
            .expect("usage activity");
        let usage = usage_part.usage.as_ref().expect("usage struct");
        let usage_json = serde_json::to_value(usage).unwrap();
        // Explicit null for unknown capability fields per mode.
        if matches!(mode, Mode::Pi | Mode::CodexExec) {
            assert_eq!(
                usage_json.as_object().unwrap().get("context_limit"),
                Some(&Value::Null),
                "{mode:?}: unknown context_limit must be explicit null"
            );
        }
        if matches!(mode, Mode::CodexAppServer | Mode::CodexExec) {
            assert_eq!(
                usage_json.as_object().unwrap().get("cost_usd"),
                Some(&Value::Null),
                "{mode:?}: unknown cost_usd must be explicit null"
            );
        }
        signatures.push((
            tool_start < tool_end,
            parts[tool_start].block_key == parts[tool_end].block_key,
            parts[tool_start].stream.clone(),
            parts[tool_end].stream.clone(),
            parts[tool_end].complete,
            msg.speaker.clone(),
            msg.text.trim().to_owned(),
            msg.complete,
            usage.input_tokens.is_some(),
            usage.output_tokens.is_some(),
        ));
    }
    for sig in &signatures[1..] {
        assert_eq!(
            &signatures[0], sig,
            "all native modes must produce equal normalized public shape, order, and identity invariants"
        );
    }

    // Native user echo carrying input_id maps with speaker=user and input_id across all modes; without input_id stays private.
    for (mode, version, with_id, without_id) in [
        (
            Mode::Claude,
            "2.1.318",
            json!({"type":"user","uuid":"e1","input_id":"in-1","message":{"role":"user","content":[{"type":"text","text":"hello"}]}}),
            json!({"type":"user","uuid":"e2","message":{"role":"user","content":[{"type":"text","text":"internal prompt"}]}}),
        ),
        (
            Mode::CodexAppServer,
            "0.166.0",
            json!({"method":"item/completed","params":{"item":{"type":"userMessage","id":"u1","input_id":"in-1","content":[{"type":"text","text":"hello"}]}}}),
            json!({"method":"item/completed","params":{"item":{"type":"userMessage","id":"u2","content":[{"type":"text","text":"internal prompt"}]}}}),
        ),
        (
            Mode::Pi,
            "1.6.0",
            json!({"type":"message_end","message":{"role":"user","input_id":"in-1","content":[{"type":"text","text":"hello"}]}}),
            json!({"type":"message_end","message":{"role":"user","content":[{"type":"text","text":"internal prompt"}]}}),
        ),
    ] {
        let mut n = admitted(mode, version);
        let mapped = n.feed(&with_id, 0);
        assert_eq!(mapped.len(), 1, "{mode:?} correlated echo");
        assert_eq!(mapped[0].kind, PublicKind::Message);
        assert_eq!(mapped[0].speaker.as_deref(), Some("user"));
        assert_eq!(mapped[0].input_id.as_deref(), Some("in-1"));
        let hidden = n.feed(&without_id, 1);
        assert!(
            hidden.iter().all(|p| p.kind != PublicKind::Message),
            "{mode:?} uncorrelatable prompt echo must not emit public.message"
        );
    }
}

/// Deterministic xorshift64 so every split and flush point is reproducible from its seed.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

fn random_split(text: &str, rng: &mut Rng) -> Vec<String> {
    let bounds: Vec<usize> = (1..text.len())
        .filter(|i| text.is_char_boundary(*i))
        .collect();
    let mut cuts: Vec<usize> = if bounds.is_empty() {
        Vec::new()
    } else {
        (0..rng.below(12))
            .map(|_| bounds[rng.below(bounds.len() as u64) as usize])
            .collect()
    };
    cuts.sort_unstable();
    cuts.dedup();
    let mut out = Vec::new();
    let mut at = 0;
    for cut in cuts.into_iter().chain([text.len()]) {
        out.push(text[at..cut].to_owned());
        at = cut;
    }
    out
}

/// Offsets are contiguous and each part is flagged `redacted` exactly when redaction altered it, that is when it
/// carries a `[redacted]` marker; returns the concatenation. The text search means "redaction introduced a marker here"
/// only while the raw text holds no literal `[redacted]` of its own (T09R-600: a literal never flags; that case is
/// judged by marker bytes in test_011_05_low10_t09r600_agent_literal_is_not_an_introduced_marker): no caller's input
/// holds one, and [`assert_block_invariant`] refuses an input that does (LOW10-R-104).
fn assert_parts_contiguous_and_flagged(parts: &[&PublicPart], label: &str) -> String {
    let mut at = 0u64;
    for p in parts {
        assert_eq!(p.first_offset, at, "{label}: contiguous offsets {parts:?}");
        at += p.text.len() as u64;
        assert_eq!(
            p.redacted,
            p.text.contains("[redacted]"),
            "{label}: redacted flag iff redaction altered the part: {p:?}"
        );
    }
    parts.iter().map(|p| p.text.as_str()).collect()
}

/// Asserts DC-M4T09b on one block's published parts: concatenation equals the batch redaction of `full`, offsets are
/// contiguous, and each part is marked redacted exactly when redaction altered it.
fn assert_block_invariant(parts: &[&PublicPart], full: &str, label: &str) {
    assert!(
        !full.contains("[redacted]"),
        "{label}: the input holds a literal [redacted], which the flag's text search cannot judge (LOW10-R-104)"
    );
    let combined = assert_parts_contiguous_and_flagged(parts, label);
    assert_eq!(combined, redact(full).0, "{label}: streamed == batch");
}

#[test]
#[should_panic(expected = "holds a literal [redacted]")]
fn test_011_05_pk4a_low10_r104_the_block_invariant_refuses_a_literal_marker_it_cannot_judge() {
    // LOW10-R-104: the block invariant judges the redacted flag by a text search for `[redacted]`. An agent's literal
    // `[redacted]` flagged as redaction is wrong (T09R-600: a literal never flags), yet the search takes it for a
    // marker and passes it; the helper must refuse such input instead of judging it.
    let mut part = gap(Mode::Pi, 0, "literal");
    part.kind = PublicKind::Message;
    part.activity = None;
    part.text = "[redacted]\n".into();
    part.redacted = true;
    assert_block_invariant(&[&part], "[redacted]\n", "literal");
}

/// The longest line of `full`, newline included.
fn longest_line(full: &str) -> usize {
    full.split_inclusive('\n').map(str::len).max().unwrap_or(0)
}

/// M4T09R-400: no byte of `secret` in `full` within [`WITHHELD_WINDOW`] bytes before the end of a keyword on its line
/// may appear in `published`. Every test text places each secret once, before its keyword on the same line.
fn assert_no_secret_within_window(published: &str, full: &str, secret: &str, label: &str) {
    for (index, line) in full.split_inclusive('\n').enumerate() {
        let (Some(at), Some(end)) = (line.find(secret), keyword_end(line)) else {
            continue;
        };
        // Check bytes, not only a whole-secret contains(): even a one-byte protected prefix leaking must fail.
        let streamed = published
            .split_inclusive('\n')
            .nth(index)
            .unwrap_or_default();
        let raw_prefix = streamed.split("[redacted]").next().unwrap_or_default();
        assert!(
            raw_prefix.len() <= end.saturating_sub(WITHHELD_WINDOW + 1),
            "{label}: a protected byte before the keyword was published"
        );
        if end <= at + secret.len() + WITHHELD_WINDOW {
            assert!(
                !published.contains(secret),
                "{label}: a secret within the window of its keyword was published"
            );
        }
    }
}

/// End (exclusive) of the first secret keyword in `line`: the shortest prefix [`line_contains_secret`] flags.
fn keyword_end(line: &str) -> Option<usize> {
    let low = line.to_ascii_lowercase();
    SECRET_KEYWORDS
        .iter()
        .filter_map(|k| low.find(k).map(|at| at + k.len()))
        .min()
}

#[derive(Clone, Copy, Debug)]
enum Ending {
    Completed,
    ProcessEnd,
}

fn drive(mode: Mode, coalescing: bool, full: &str, seed: u64, ending: Ending) -> Vec<PublicPart> {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let version = if mode == Mode::Pi { "1.6.0" } else { "0.166.0" };
    let mut n = if coalescing {
        admitted_coalescing(mode, version)
    } else {
        admitted(mode, version)
    };
    let t0 = Instant::now();
    let mut now = t0;
    let mut offset = 0u64;
    let mut out = Vec::new();
    let mut feed = |n: &mut Normalizer, frame: Value, now: Instant, out: &mut Vec<PublicPart>| {
        out.extend(n.feed_at(&frame, offset, now));
        offset += 1;
    };
    if mode == Mode::Pi {
        feed(
            &mut n,
            json!({"type":"message_start","message":{"role":"assistant","responseId":"r","content":[]}}),
            now,
            &mut out,
        );
    }
    for (k, delta) in random_split(full, &mut rng).into_iter().enumerate() {
        now += Duration::from_millis(rng.below(80));
        let frame = if mode == Mode::Pi {
            json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":delta}})
        } else {
            json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":delta}})
        };
        feed(&mut n, frame, now, &mut out);
        match rng.below(6) {
            0 | 1 => out.extend(n.flush_due(now + Duration::from_millis(rng.below(80)))),
            2 => {
                // A non-coalescible tool boundary in between.
                let tool = if mode == Mode::Pi {
                    json!({"type":"tool_execution_start","toolCallId":format!("c{k}"),"toolName":"bash","args":{"command":"ls"}})
                } else {
                    json!({"method":"item/started","params":{"item":{"type":"commandExecution","id":format!("c{k}"),"command":"ls"}}})
                };
                feed(&mut n, tool, now, &mut out);
            }
            3 => out.extend(n.flush_text()),
            _ => {}
        }
    }
    match ending {
        Ending::Completed => {
            let done = if mode == Mode::Pi {
                json!({"type":"message_end","message":{"role":"assistant","responseId":"r","content":[{"type":"text","text":full}]}})
            } else {
                json!({"method":"item/completed","params":{"item":{"type":"agentMessage","id":"m","text":full}}})
            };
            feed(&mut n, done, now, &mut out);
        }
        Ending::ProcessEnd => out.extend(n.flush()),
    }
    out
}

const PROPERTY_TEXTS: &[&str] = &[
    "hunter2 is my password\n",
    "my password is hunter2\nvisible tail",
    "line one\nsk-LIVE-hunter2 is my secret\nok line\napi_key=abc\n中文 token=xyz\nfin",
    "no secrets here\njust text\n",
    "Authorization: Bearer abc\n\n\nend hunter2 password",
    "中文第一行\n第二行 hunter2 秘密 password\n尾",
    "short\nhunter2 then access_token later on the same line\nvisible\n",
];

/// Lines near the 16 KiB cap and near the cap plus the withheld window (M4T09R-400, -401): a credential just before
/// the boundary with its keyword one byte after it, multi-byte UTF-8 straddling it, clean long lines, and lines whose
/// keyword lies far beyond the window.
fn near_cap_texts() -> Vec<String> {
    let mut texts = Vec::new();
    for limit in [COALESCE_BYTES, COALESCE_BYTES + WITHHELD_WINDOW] {
        for len in [limit - 1, limit, limit + 1] {
            // A credential ending at `len` with its keyword starting one byte later.
            texts.push(format!("{}hunter2 password\nafter\n", "a".repeat(len - 7)));
            // A clean line of exactly `len` bytes, newline included.
            texts.push(format!("{}\nnext\n", "b".repeat(len - 1)));
            // Multi-byte characters across the boundary, then the credential and its keyword.
            let wide = "中".repeat(len / 3 + 1);
            texts.push(format!("{wide}hunter2 secret\n中文"));
            // An unterminated tail of `len` bytes holding a credential and its keyword.
            texts.push(format!("ok\n{}hunter2 token=v", "c".repeat(len - 15)));
        }
    }
    // A late keyword immediately follows its credential; only the earlier clean prefix may escape the window.
    texts.push(format!(
        "{}{}hunter2 api_key=K\nclean\n",
        "d".repeat(COALESCE_BYTES + WITHHELD_WINDOW + 4000),
        "e".repeat(100)
    ));
    texts.push(format!(
        "head\n{}\ntail password\n",
        "f".repeat(3 * (COALESCE_BYTES + WITHHELD_WINDOW))
    ));
    texts
}

#[test]
fn test_011_05_streamed_redaction_equals_batch_for_any_split_and_flush_timing() {
    let long = format!(
        "{}hunter2 private_key=K\n{}",
        "x".repeat(3000),
        "y".repeat(5000)
    );
    let near = near_cap_texts();
    let texts: Vec<&str> = PROPERTY_TEXTS
        .iter()
        .copied()
        .chain([long.as_str()])
        .chain(near.iter().map(String::as_str))
        .collect();
    let mut runs = 0;
    for full in &texts {
        for mode in [Mode::CodexAppServer, Mode::Pi] {
            for coalescing in [true, false] {
                for ending in [Ending::Completed, Ending::ProcessEnd] {
                    for seed in 1..=60u64 {
                        let label = format!(
                            "{mode:?} coalescing={coalescing} {ending:?} seed={seed} text={full:?}"
                        );
                        let parts = drive(mode, coalescing, full, seed, ending);
                        let block: Vec<&PublicPart> = parts
                            .iter()
                            .filter(|p| p.kind == PublicKind::Message)
                            .collect();
                        let label = format!("{label:.300} len={}", full.len());
                        if longest_line(full) < COALESCE_BYTES + WITHHELD_WINDOW {
                            // Every line fits the cap plus the window: nothing is published before its line ends.
                            assert!(
                                !block.iter().any(|p| p.text.contains("hunter2")),
                                "{label}: secret published"
                            );
                            assert_block_invariant(&block, full, &label);
                        } else {
                            // A longer line: only bytes more than the window before a keyword may be published.
                            let combined = assert_parts_contiguous_and_flagged(&block, &label);
                            assert_no_secret_within_window(&combined, full, "hunter2", &label);
                            if !full.split_inclusive('\n').any(line_contains_secret) {
                                assert_eq!(
                                    combined,
                                    redact(full).0,
                                    "{label}: clean text verbatim"
                                );
                            }
                            let batch = redact(full).0;
                            for ((raw, streamed), batch) in full
                                .split_inclusive('\n')
                                .zip(combined.split_inclusive('\n'))
                                .zip(batch.split_inclusive('\n'))
                            {
                                if raw.len() < COALESCE_BYTES + WITHHELD_WINDOW {
                                    assert_eq!(
                                        streamed, batch,
                                        "{label}: a short line equals batch"
                                    );
                                }
                            }
                        }
                        let complete = block.iter().filter(|p| p.complete).count();
                        match ending {
                            Ending::Completed => {
                                assert_eq!(complete, 1, "{label}: one completion");
                                assert!(block.last().is_some_and(|p| p.complete), "{label}");
                            }
                            Ending::ProcessEnd => assert_eq!(complete, 0, "{label}"),
                        }
                        runs += 1;
                    }
                }
            }
        }
    }
    assert!(runs >= 1000, "property runs: {runs}");
    // Cross-mode: a complete (batch) block of the same text is identical.
    for full in &texts {
        let mut claude = admitted(Mode::Claude, "2.1.318");
        let parts = claude.feed(
            &json!({"type":"assistant","uuid":"u","message":{"id":"m","content":[{"type":"text","text":full}]}}),
            0,
        );
        assert_eq!(parts[0].text, redact(full).0);
    }
}

#[test]
fn test_011_05_secret_before_keyword_never_flushes_ahead_of_its_keyword() {
    for coalescing in [true, false] {
        let t0 = Instant::now();
        let mut n = if coalescing {
            admitted_coalescing(Mode::CodexAppServer, "0.166.0")
        } else {
            admitted(Mode::CodexAppServer, "0.166.0")
        };
        let mut out = n.feed_at(
            &json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":"hunter2 is my "}}),
            0,
            t0,
        );
        // The 50 ms window and a tool boundary both pass before the keyword arrives.
        out.extend(n.flush_due(t0 + Duration::from_millis(60)));
        out.extend(n.feed_at(
            &json!({"method":"item/started","params":{"item":{"type":"commandExecution","id":"c","command":"ls"}}}),
            1,
            t0 + Duration::from_millis(61),
        ));
        out.extend(n.feed_at(
            &json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":"password\n"}}),
            2,
            t0 + Duration::from_millis(200),
        ));
        out.extend(n.flush_due(t0 + Duration::from_millis(300)));
        let msgs: Vec<&PublicPart> = out
            .iter()
            .filter(|p| p.kind == PublicKind::Message)
            .collect();
        assert!(
            !msgs.iter().any(|p| p.text.contains("hunter2")),
            "coalescing={coalescing}: {msgs:?}"
        );
        assert_block_invariant(&msgs, "hunter2 is my password\n", "secret-first");
    }
}

fn stream(n: &mut Normalizer, deltas: &[&str]) -> Vec<PublicPart> {
    let mut out = Vec::new();
    for (i, delta) in deltas.iter().enumerate() {
        out.extend(n.feed(
            &json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":delta}}),
            i as u64,
        ));
    }
    out.extend(n.flush());
    out
}

fn normalizers() -> [Normalizer; 2] {
    [
        admitted(Mode::CodexAppServer, "0.166.0"),
        admitted_coalescing(Mode::CodexAppServer, "0.166.0"),
    ]
}

#[test]
fn test_011_05_credential_within_the_window_of_its_keyword_is_never_published() {
    let cap = COALESCE_BYTES;
    let window = WITHHELD_WINDOW;
    // M4T09R-400 X1: a 7-byte credential ending 4 bytes before the cap, its keyword one byte after the next delta.
    let head = format!("{}hunter2", "a".repeat(cap - 11));
    for mut n in normalizers() {
        let out = stream(&mut n, &[&head, " password\n"]);
        let parts: Vec<&PublicPart> = out.iter().collect();
        assert_block_invariant(&parts, &format!("{head} password\n"), "X1");
    }
    // The credential ends just before, at and just after the cap and the cap plus the window; multi-byte padding moves
    // the boundary inside a character.
    for limit in [cap, cap + window] {
        for end in [limit - 1, limit, limit + 1] {
            for pad in ["a", "é", "中"] {
                let n_pad = (end - 7).div_ceil(pad.len());
                let head = format!("{}hunter2", pad.repeat(n_pad));
                let full = format!("{head} secret\nafter\n");
                for mut n in normalizers() {
                    let out = stream(&mut n, &[&head, " secret\n", "after\n"]);
                    let parts: Vec<&PublicPart> = out.iter().collect();
                    let label = format!("limit={limit} end={end} pad={pad}");
                    let combined = assert_parts_contiguous_and_flagged(&parts, &label);
                    assert!(
                        !combined.contains("hunter2"),
                        "{label}: credential published"
                    );
                    assert!(combined.ends_with("[redacted]\nafter\n"), "{label}");
                    if full.len() < cap + window {
                        assert_eq!(combined, redact(&full).0, "{label}");
                    }
                }
            }
        }
    }
    // Short lines exercise chunk splitting without early publication; the low10 exact-byte test below crosses 32 KiB.
    for gap in [window - 8, window - 9, 1000] {
        let full = format!("hunter2{}password\n", "b".repeat(gap));
        let chunks: Vec<&str> = full
            .as_bytes()
            .chunks(997)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect();
        for mut n in normalizers() {
            let out = stream(&mut n, &chunks);
            let parts: Vec<&PublicPart> = out.iter().collect();
            let combined = assert_parts_contiguous_and_flagged(&parts, &format!("gap={gap}"));
            assert!(
                !combined.contains("hunter2"),
                "gap={gap}: credential published"
            );
        }
    }
}

#[test]
fn test_011_05_long_line_publishes_only_bytes_older_than_the_window() {
    let cap = COALESCE_BYTES;
    let window = WITHHELD_WINDOW;
    let line = "z".repeat(5 * (cap + window));
    for mut n in normalizers() {
        let mut published = 0usize;
        let mut received = 0usize;
        let mut first_early = None;
        for (i, chunk) in line.as_bytes().chunks(1000).enumerate() {
            received += chunk.len();
            let out = n.feed(
                &json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":std::str::from_utf8(chunk).unwrap()}}),
                i as u64,
            );
            published += out.iter().map(|p| p.text.len()).sum::<usize>();
            if published > 0 && first_early.is_none() {
                first_early = Some(received);
            }
            let held: usize = n.streams.values().map(|s| s.tail.len()).sum();
            let pending = n.pending_text.as_ref().map_or(0, |p| p.raw_text.len());
            assert!(
                received - published >= window.min(received),
                "the last {window} bytes of an open line are withheld: received={received} published={published}"
            );
            assert!(
                held + pending < cap + window + cap + 1000,
                "the withheld tail is bounded: held={held} pending={pending}"
            );
        }
        assert!(
            first_early.is_some_and(|r| r <= cap + window + cap + 1000),
            "a long line is published before it ends: {first_early:?}"
        );
        let mut out = n.feed(
            &json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":"\n"}}),
            line.len() as u64,
        );
        out.extend(n.flush());
        published += out.iter().map(|p| p.text.len()).sum::<usize>();
        assert_eq!(
            published,
            line.len() + 1,
            "the whole line is published at its newline"
        );
    }
}

#[test]
fn test_011_05_redacted_flag_marks_parts_altered_by_redaction_and_not_a_bare_terminator() {
    let cap = COALESCE_BYTES;
    let window = WITHHELD_WINDOW;
    // A keyword early in a line longer than the cap plus the window: the line is redacted as soon as it is published,
    // its later bytes are suppressed, and its newline and the next line are published unaltered and unflagged.
    let line = format!("hunter2 password {}", "x".repeat(2 * (cap + window)));
    let chunks: Vec<&str> = line
        .as_bytes()
        .chunks(1000)
        .map(|c| std::str::from_utf8(c).unwrap())
        .chain(["\nnext\n"])
        .collect();
    for mut n in normalizers() {
        let out = stream(&mut n, &chunks);
        let parts: Vec<&PublicPart> = out.iter().collect();
        let full = format!("{line}\nnext\n");
        assert_block_invariant(&parts, &full, "early keyword");
        let texts: Vec<(&str, bool)> = out.iter().map(|p| (p.text.as_str(), p.redacted)).collect();
        assert_eq!(
            texts,
            [("[redacted]", true), ("\nnext\n", false)],
            "the bare terminator after a redacted unit is not flagged"
        );
    }
    // A keyword straddling the old 16 KiB cap is seen before the current 32 KiB early-publication threshold.
    let head = format!("{}pass", "a".repeat(cap - 4));
    let rest = format!("word{}", "b".repeat(window + 100));
    for mut n in normalizers() {
        let out = stream(&mut n, &[&head, &rest, "hunter2\n"]);
        let parts: Vec<&PublicPart> = out.iter().collect();
        assert_block_invariant(&parts, &format!("{head}{rest}hunter2\n"), "straddle");
    }
}

#[test]
fn test_011_05_unmapped_frames_do_not_starve_the_coalescing_flush() {
    let t0 = Instant::now();
    let mut n = admitted_coalescing(Mode::CodexAppServer, "0.166.0");
    let unmapped =
        json!({"method":"item/reasoning/textDelta","params":{"itemId":"r","delta":"hidden"}});
    let _ = n.feed_at(&unmapped, 0, t0);
    assert!(
        n.feed_at(
            &json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":"visible\n"}}),
            1,
            t0 + Duration::from_millis(1),
        )
        .is_empty()
    );
    let out = n.feed_at(&unmapped, 2, t0 + Duration::from_millis(60));
    assert!(
        out.iter()
            .any(|p| p.kind == PublicKind::Message && p.text == "visible\n"),
        "an overdue coalesced text must flush on any later frame: {out:?}"
    );
}

#[tokio::test]
async fn test_011_05_loss_ledger_counts_unsettled_closed_and_unqueued_parts() {
    let (sender, mut receiver) = channel(
        Mode::CodexAppServer,
        &admission(Mode::CodexAppServer, "0.166.0"),
    );
    let loss = receiver.loss.clone();
    let mut part = gap(Mode::CodexAppServer, 3, "x");
    part.text = "abcd".into();
    let mut later = part.clone();
    later.received_offset = 5;
    publish(&sender, vec![part.clone(), later.clone()])
        .await
        .unwrap();
    // The drain settles the first part and drops the second with its gap recorded.
    let first = receiver.recv().await.unwrap();
    loss.settled();
    assert_eq!(
        loss.summary().unrecorded,
        1,
        "an unsettled queued part counts lost"
    );
    assert_eq!(loss.summary().first_offset, Some(5));
    let second = receiver.recv().await.unwrap();
    loss.dropped(&second.part, true);
    loss.settled();
    let s = loss.summary();
    assert_eq!((s.dropped, s.unrecorded, s.bytes), (1, 0, 4));
    assert!(
        !s.needs_gap(),
        "a dropped part with its own gap needs no end gap"
    );
    drop((first, second));
    // A closed queue: the part and the rest of its batch count lost.
    drop(receiver);
    let mut a = part.clone();
    a.received_offset = 1;
    assert!(publish(&sender, vec![a, part.clone()]).await.is_err());
    let s = loss.summary();
    assert_eq!(s.unrecorded, 2);
    assert_eq!(s.first_offset, Some(1));
    assert!(s.needs_gap());
}

#[tokio::test]
async fn test_011_05_try_publish_never_waits_and_counts_what_does_not_fit() {
    let (sender, mut receiver) = channel(
        Mode::CodexAppServer,
        &admission(Mode::CodexAppServer, "0.166.0"),
    );
    let mut part = gap(Mode::CodexAppServer, 7, "x");
    part.text = "y".repeat(600 << 10);
    // Two 600 KiB bodies exceed the 1 MiB budget: the second is lost, not awaited.
    try_publish(&sender, vec![part.clone(), part.clone()]);
    assert!(receiver.recv().await.is_some());
    let s = receiver.loss.summary();
    assert_eq!(s.unrecorded, 2, "one lost, one queued and not yet settled");
    receiver.loss.settled();
    assert_eq!(receiver.loss.summary().unrecorded, 1);
    assert_eq!(receiver.loss.summary().bytes, 600 << 10);
}

#[test]
fn test_011_05_for_mode_does_not_inherit_the_authorization() {
    // An App Server turn's channel, admitted on the App Server, converted for exec (as codex/exec.rs converts it): the
    // authorization is granted again from the same start-time admission for exec's own transport. With no exec group
    // of its own it is unsupported and publishes only the diagnostic; with exec's own groups it is admitted by them;
    // converted for another agent's mode it is unsupported. Shown as 0.166.0, whose exec stays admitted (0.171.0's is
    // withdrawn, M4-T11 S2-b3 fix 1).
    let codex = testing::probed(Agent::Codex, Transport::AppServer, "codex-cli 0.166.0");
    let mut app_only = testing::core_cases();
    app_only.extend(testing::group(Transport::AppServer, SuiteStatus::Pass));
    let (publisher, _rx) = channel(
        Mode::CodexAppServer,
        &testing::admission(Agent::Codex, &codex, app_only.clone()),
    );
    assert!(publisher.authorization().granted().is_some());
    let exec = publisher.for_mode(Mode::CodexExec);
    assert_eq!(exec.mode, Mode::CodexExec);
    assert_eq!(exec.authorization().transport(), Transport::Exec);
    assert!(exec.authorization().unverified().is_some());
    let frame =
        json!({"type":"item.completed","item":{"id":"m1","type":"agent_message","text":"hello"}});
    let parts = Normalizer::admitted(exec.authorization()).feed(&frame, 0);
    assert!(!parts.is_empty());
    assert!(
        parts.iter().all(|p| p.kind == PublicKind::Diagnostic
            && p.activity.as_deref() == Some(UNSUPPORTED)
            && !p.text.contains("hello")),
        "{parts:?}"
    );
    let mut both = app_only;
    both.extend(testing::group(Transport::Exec, SuiteStatus::Pass));
    both.extend(testing::supplemental_group(SuiteStatus::Pass));
    let (publisher, _rx) = channel(
        Mode::CodexAppServer,
        &testing::admission(Agent::Codex, &codex, both),
    );
    let exec = publisher.for_mode(Mode::CodexExec);
    assert_eq!(
        exec.authorization().granted().map(|g| g.family_id.as_str()),
        Some("codex-exec-v1")
    );
    let parts = Normalizer::admitted(exec.authorization()).feed(&frame, 0);
    assert!(
        parts
            .iter()
            .any(|p| p.kind == PublicKind::Message && p.text == "hello"),
        "{parts:?}"
    );
    assert!(
        publisher
            .for_mode(Mode::Claude)
            .authorization()
            .unverified()
            .is_some()
    );
}

#[test]
fn test_011_05_an_unadmitted_channel_publishes_only_the_diagnostic() {
    // decision 5 with a channel: claude 2.1.333 with no compat manifest gets, per frame kind, one first diagnostic
    // whose text names the version, the transport, the family candidate, the implementation and suite set hashes and
    // the verdict, and the running count at the stream's end; never the message. The same version verified as itself
    // maps the message, though the old patch list never named it.
    let version = "2.1.333 (Claude Code)";
    let pending = Admission::of(
        None,
        Agent::Claude,
        &testing::probed(Agent::Claude, Transport::StreamJson, version),
        &SUITE_SET_SHA256,
        None,
    );
    let (publisher, _rx) = channel(Mode::Claude, &pending);
    let mut n = Normalizer::admitted(publisher.authorization());
    let frame = |i: u64| json!({"type":"assistant","uuid":format!("u{i}"),"message":{"id":"m","content":[{"type":"text","text":"hello"}]}});
    let parts: Vec<PublicPart> = (0..5u64).flat_map(|i| n.feed(&frame(i), i)).collect();
    assert_eq!(parts.len(), 1, "{parts:?}");
    assert_eq!(parts[0].kind, PublicKind::Diagnostic);
    assert_eq!(parts[0].activity.as_deref(), Some(UNSUPPORTED));
    assert_eq!(parts[0].frame_kind.as_deref(), Some("assistant/text"));
    let suite_set = SUITE_SET_SHA256.as_str();
    let implementation = "2".repeat(64);
    for needle in [
        version,
        "stream-json",
        "claude-stream-json-v1",
        implementation.as_str(),
        suite_set,
        "Pending",
    ] {
        assert!(
            parts[0].text.contains(needle),
            "{needle}: {}",
            parts[0].text
        );
    }
    assert!(!parts[0].text.contains("hello"));
    let end = n.flush();
    assert_eq!(end.len(), 1);
    assert_eq!(end[0].count, Some(5));
    assert!(
        end[0].text.is_empty(),
        "the end's count is not a second text"
    );
    let mut verified = admitted(Mode::Claude, version);
    let parts = verified.feed(&frame(0), 0);
    assert!(
        parts
            .iter()
            .any(|p| p.kind == PublicKind::Message && p.text == "hello"),
        "{parts:?}"
    );
}

// M4-T11 S1-e (docs/adr/ADR-043.md decision 4 and decision 2's runtime guard). Every frame below is synthetic, written
// for these tests from the reviewed key tables (tests/fixtures/protocol/families/<family>/reviewed-keys.json); no
// recorded fixture is edited.

const S1E_SECRET: &str = "S1E_UNREVIEWED_SECRET_5b0c1d";

/// Feeds `frames` at their offsets, then the stream's end.
fn s1e_run(n: &mut Normalizer, frames: &[(u64, serde_json::Value)]) -> Vec<PublicPart> {
    let mut parts = Vec::new();
    for (offset, frame) in frames {
        parts.extend(n.feed(frame, *offset));
    }
    parts.extend(n.flush());
    parts
}

/// The parts that carry content (anything but diagnostics and gaps).
fn s1e_content(parts: &[PublicPart]) -> Vec<&PublicPart> {
    parts
        .iter()
        .filter(|p| !matches!(p.kind, PublicKind::Diagnostic | PublicKind::Gap))
        .collect()
}

fn s1e_unreviewed(parts: &[PublicPart]) -> Vec<&PublicPart> {
    parts
        .iter()
        .filter(|p| {
            p.kind == PublicKind::Diagnostic
                && p.activity.as_deref() == Some("unreviewed_native_shape")
        })
        .collect()
}

fn s1e_gaps<'a>(parts: &'a [PublicPart], block: &str) -> Vec<&'a PublicPart> {
    parts
        .iter()
        .filter(|p| p.kind == PublicKind::Gap && p.block_key == block)
        .collect()
}

#[test]
fn test_011_05_an_unreviewed_key_on_a_mapped_object_is_diagnosed_and_never_complete() {
    let secret = S1E_SECRET;
    for (mode, frames, block, named) in [
        // An envelope key outside the reviewed set.
        (
            Mode::Claude,
            vec![(
                0,
                json!({"type":"assistant","uuid":"u1","env":{"TOKEN":secret},"message":{"id":"m1","content":[{"type":"text","text":"visible"}]}}),
            )],
            "message/m1/u1/text/0",
            "assistant/\"env\": key outside the reviewed set",
        ),
        // A key outside the reviewed set of an array element.
        (
            Mode::Claude,
            vec![(
                0,
                json!({"type":"assistant","uuid":"u2","message":{"id":"m2","content":[{"type":"text","text":"visible","x_future":secret}]}}),
            )],
            "message/m2/u2/text/0",
            "assistant/message/content/0/\"x_future\": key outside the reviewed set",
        ),
        (
            Mode::CodexAppServer,
            vec![(
                0,
                json!({"method":"item/completed","params":{"item":{"type":"agentMessage","id":"a","text":"visible","x_future":secret}}}),
            )],
            "message/a",
            "item/completed/params/item/\"x_future\": key outside the reviewed set",
        ),
        (
            Mode::CodexExec,
            vec![(
                0,
                json!({"type":"item.completed","x_future":secret,"item":{"type":"agent_message","id":"e","text":"visible"}}),
            )],
            "message/e",
            "item.completed/\"x_future\": key outside the reviewed set",
        ),
        (
            Mode::Pi,
            vec![
                (
                    0,
                    json!({"type":"tool_execution_start","toolCallId":"p","toolName":"read","args":{"path":"a.txt"}}),
                ),
                (
                    1,
                    json!({"type":"tool_execution_end","toolCallId":"p","toolName":"read","isError":false,"x_future":secret,"result":{"content":[{"type":"text","text":"visible"}]}}),
                ),
            ],
            "tool/p",
            "tool_execution_end/\"x_future\": key outside the reviewed set",
        ),
    ] {
        let mut n = admitted(mode, "reference");
        let parts = s1e_run(&mut n, &frames);
        let label = format!("{mode:?} {named}");
        assert!(
            !serde_json::to_string(&parts).unwrap().contains(secret),
            "{label}: the unreviewed value never crosses: {parts:?}"
        );
        // Nothing of the frame is published, and nothing is complete but the diagnostics' end summaries.
        assert!(
            s1e_content(&parts)
                .iter()
                .all(|p| p.kind == PublicKind::ToolStart && !p.complete),
            "{label}: only the earlier tool start may stand: {parts:?}"
        );
        let diagnostics = s1e_unreviewed(&parts);
        assert_eq!(diagnostics.len(), 1, "{label}: {parts:?}");
        assert!(
            diagnostics[0].text.contains(named),
            "{label}: {:?}",
            diagnostics[0].text
        );
        assert_eq!(diagnostics[0].count, Some(1));
        let gaps = s1e_gaps(&parts, block);
        assert_eq!(
            gaps.len(),
            1,
            "{label}: one gap on the affected block: {parts:?}"
        );
        assert!(!gaps[0].complete);
        assert_eq!(gaps[0].activity.as_deref(), Some("unreviewed_native_shape"));
    }
}

#[test]
fn test_011_05_a_missing_identity_or_body_is_never_filled() {
    // Claude: a tool_use without its id beside a text block: the frame is diagnosed (it was dropped silently).
    let mut n = admitted(Mode::Claude, "reference");
    let parts = s1e_run(
        &mut n,
        &[(
            0,
            json!({"type":"assistant","uuid":"u","message":{"id":"m","content":[{"type":"text","text":"visible"},{"type":"tool_use","name":"Bash","input":{"command":"ls"}}]}}),
        )],
    );
    assert!(s1e_content(&parts).is_empty(), "{parts:?}");
    assert!(
        s1e_unreviewed(&parts)[0]
            .text
            .contains("assistant/message/content/1/\"id\": required member missing")
    );
    assert_eq!(s1e_gaps(&parts, "message/m/u/text/0").len(), 1, "{parts:?}");
    // Claude: a text block without its text is no empty complete message.
    let mut n = admitted(Mode::Claude, "reference");
    let parts = s1e_run(
        &mut n,
        &[(
            0,
            json!({"type":"assistant","uuid":"u","message":{"id":"m","content":[{"type":"text"}]}}),
        )],
    );
    assert!(s1e_content(&parts).is_empty(), "{parts:?}");
    assert!(
        s1e_unreviewed(&parts)[0]
            .text
            .contains("assistant/message/content/0/\"text\": required member missing")
    );
    // App Server: the completion without its text keeps the streamed prefix, never completes, gaps after it.
    let mut n = admitted(Mode::CodexAppServer, "reference");
    let parts = s1e_run(
        &mut n,
        &[
            (
                0,
                json!({"method":"item/agentMessage/delta","params":{"itemId":"a","delta":"hello\n"}}),
            ),
            (
                1,
                json!({"method":"item/completed","params":{"item":{"type":"agentMessage","id":"a"}}}),
            ),
        ],
    );
    let content = s1e_content(&parts);
    assert_eq!(content.len(), 1, "{parts:?}");
    assert_eq!(
        (content[0].text.as_str(), content[0].complete),
        ("hello\n", false)
    );
    let gaps = s1e_gaps(&parts, "message/a");
    assert_eq!((gaps.len(), gaps[0].first_offset), (1, 6), "{parts:?}");
    // App Server: a delta without its item id.
    let mut n = admitted(Mode::CodexAppServer, "reference");
    let parts = s1e_run(
        &mut n,
        &[(
            0,
            json!({"method":"item/agentMessage/delta","params":{"delta":"orphan\n"}}),
        )],
    );
    assert!(s1e_content(&parts).is_empty(), "{parts:?}");
    assert!(
        s1e_unreviewed(&parts)[0]
            .text
            .contains("item/agentMessage/delta/params/\"itemId\": required member missing")
    );
    assert_eq!(s1e_gaps(&parts, "gap/0").len(), 1, "{parts:?}");
    // exec: an agent message without its text.
    let mut n = admitted(Mode::CodexExec, "reference");
    let parts = s1e_run(
        &mut n,
        &[(
            0,
            json!({"type":"item.completed","item":{"type":"agent_message","id":"e"}}),
        )],
    );
    assert!(s1e_content(&parts).is_empty(), "{parts:?}");
    assert_eq!(s1e_gaps(&parts, "message/e").len(), 1, "{parts:?}");
    // Pi: a text delta without its delta or its content index is diagnosed, and taints the message.
    for event in [
        json!({"type":"text_delta","contentIndex":0}),
        json!({"type":"text_delta","delta":"no index\n"}),
    ] {
        let mut n = admitted(Mode::Pi, "reference");
        let parts = s1e_run(
            &mut n,
            &[
                (
                    0,
                    json!({"type":"message_start","message":{"role":"assistant","responseId":"r","content":[]}}),
                ),
                (
                    1,
                    json!({"type":"message_update","assistantMessageEvent":event}),
                ),
                (
                    2,
                    json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"later\n"}}),
                ),
                (
                    3,
                    json!({"type":"message_end","message":{"role":"assistant","responseId":"r","content":[{"type":"text","text":"later\n"}]}}),
                ),
            ],
        );
        assert_eq!(s1e_unreviewed(&parts).len(), 1, "{event}: {parts:?}");
        assert!(
            !parts.iter().any(|p| p.kind == PublicKind::Message),
            "{event}: nothing of the message: {parts:?}"
        );
    }
}

#[test]
fn test_011_05_a_body_of_another_type_is_never_filled() {
    // Claude: a text that is no string is no empty complete message.
    let mut n = admitted(Mode::Claude, "reference");
    let parts = s1e_run(
        &mut n,
        &[(
            0,
            json!({"type":"assistant","uuid":"u","message":{"id":"m","content":[{"type":"text","text":7}]}}),
        )],
    );
    assert!(s1e_content(&parts).is_empty(), "{parts:?}");
    assert!(
        s1e_unreviewed(&parts)[0]
            .text
            .contains("assistant/message/content/0/\"text\": integer, reviewed string")
    );
    // The reader's reduction of an oversized known item (TEST-027-06's shape): the mapped output string became the
    // truncation object; the tool end is not completed with an empty string or the prefix.
    let reduced = json!({"truncated":true,"prefix":format!("Authorization: Bearer {S1E_SECRET}\nfirst lines"),"original_bytes":1_572_864,"sha256":"0".repeat(64)});
    for (mode, frames, named) in [
        (
            Mode::CodexAppServer,
            vec![
                (
                    0,
                    json!({"method":"item/started","params":{"item":{"type":"commandExecution","id":"c","command":"cat big"}}}),
                ),
                (
                    1,
                    json!({"method":"item/completed","params":{"item":{"type":"commandExecution","id":"c","command":"cat big","status":"completed","exitCode":0,"aggregatedOutput":reduced}}}),
                ),
            ],
            "item/completed/params/item/\"aggregatedOutput\": object, reviewed string|null",
        ),
        (
            Mode::CodexExec,
            vec![
                (
                    0,
                    json!({"type":"item.started","item":{"type":"command_execution","id":"c","command":"cat big","aggregated_output":"","exit_code":null,"status":"in_progress"}}),
                ),
                (
                    1,
                    json!({"type":"item.completed","item":{"type":"command_execution","id":"c","command":"cat big","aggregated_output":reduced,"exit_code":0,"status":"completed"}}),
                ),
            ],
            "item.completed/item/\"aggregated_output\": object, reviewed string",
        ),
    ] {
        let mut n = admitted(mode, "reference");
        let parts = s1e_run(&mut n, &frames);
        assert!(
            !parts.iter().any(|p| p.kind == PublicKind::ToolEnd),
            "{mode:?}: no tool end from a truncated result: {parts:?}"
        );
        assert!(!serde_json::to_string(&parts).unwrap().contains(S1E_SECRET));
        assert!(
            s1e_unreviewed(&parts)[0].text.contains(named),
            "{mode:?}: {parts:?}"
        );
        assert_eq!(s1e_gaps(&parts, "tool/c").len(), 1, "{mode:?}: {parts:?}");
    }
    // A usage of another type is no usage part (unknown, never 0).
    let mut n = admitted(Mode::Claude, "reference");
    let parts = s1e_run(
        &mut n,
        &[(
            0,
            json!({"type":"result","subtype":"success","uuid":"r","is_error":false,"usage":{"input_tokens":"12","output_tokens":3}}),
        )],
    );
    assert!(
        !parts.iter().any(|p| p.usage.is_some()),
        "no usage from a usage of another type: {parts:?}"
    );
    assert!(
        s1e_unreviewed(&parts)[0]
            .text
            .contains("result/success/usage/\"input_tokens\": string, reviewed integer")
    );
}

#[test]
fn test_011_05_codex_moderation_withholds_the_message_before_any_delta() {
    // agentMessage.moderation (codex 0.171.0's schema) is neither mapped nor reviewed_ignored by codex-app-server-v1:
    // the message it starts publishes nothing, before or after its deltas, and never completes; another message is
    // untouched.
    let mut n = admitted(Mode::CodexAppServer, "reference");
    let parts = s1e_run(
        &mut n,
        &[
            (
                0,
                json!({"method":"item/started","params":{"item":{"type":"agentMessage","id":"m","text":"","moderation":null}}}),
            ),
            (
                1,
                json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":"hello\n"}}),
            ),
            (
                2,
                json!({"method":"item/agentMessage/delta","params":{"itemId":"other","delta":"fine\n"}}),
            ),
            (
                3,
                json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":"world\n"}}),
            ),
            (
                4,
                json!({"method":"item/completed","params":{"item":{"type":"agentMessage","id":"m","text":"hello\nworld\n","moderation":null}}}),
            ),
            (
                5,
                json!({"method":"item/completed","params":{"item":{"type":"agentMessage","id":"other","text":"fine\n"}}}),
            ),
        ],
    );
    assert!(
        !parts
            .iter()
            .any(|p| p.kind == PublicKind::Message && p.block_key == "message/m"),
        "nothing of the moderated message: {parts:?}"
    );
    let gaps = s1e_gaps(&parts, "message/m");
    assert_eq!((gaps.len(), gaps[0].received_offset), (1, 0), "{parts:?}");
    let diagnostics = s1e_unreviewed(&parts);
    assert!(
        diagnostics[0]
            .text
            .contains("item/started/params/item/\"moderation\": key outside the reviewed set")
    );
    let other: Vec<_> = parts
        .iter()
        .filter(|p| p.kind == PublicKind::Message && p.block_key == "message/other")
        .collect();
    assert_eq!(
        other.iter().map(|p| p.text.as_str()).collect::<String>(),
        "fine\n"
    );
    assert!(other.last().is_some_and(|p| p.complete), "{parts:?}");
}

#[test]
fn test_011_05_pi_full_output_error_is_an_incomplete_tool_end_with_a_gap() {
    let visible = "99999\n100000\n\n[Output truncated. Could not save the full output: ENOSPC]";
    let end = |details: serde_json::Value| json!({"type":"tool_execution_end","toolCallId":"c","toolName":"bash","isError":false,"result":{"content":[{"type":"text","text":visible}],"details":details}});
    let start = json!({"type":"tool_execution_start","toolCallId":"c","toolName":"bash","args":{"command":"seq 1 100000"}});
    let mut n = admitted(Mode::Pi, "reference");
    let parts = s1e_run(
        &mut n,
        &[
            (0, start.clone()),
            (
                1,
                end(json!({"truncation":{"truncated":true},"fullOutputError":"ENOSPC"})),
            ),
        ],
    );
    let tool_end: Vec<_> = parts
        .iter()
        .filter(|p| p.kind == PublicKind::ToolEnd)
        .collect();
    assert_eq!(tool_end.len(), 1, "{parts:?}");
    assert_eq!(tool_end[0].text, visible);
    assert!(
        !tool_end[0].complete,
        "the visible prefix is no complete result"
    );
    assert_eq!(tool_end[0].activity, None, "no failure or success invented");
    let gaps = s1e_gaps(&parts, "tool/c");
    assert_eq!(gaps.len(), 1, "{parts:?}");
    assert_eq!(
        gaps[0].activity.as_deref(),
        Some("native_tool_output_unavailable")
    );
    // A saved full output (or no details) keeps the complete tool end.
    for details in [
        json!({"fullOutputPath":"/tmp/out.txt"}),
        serde_json::Value::Null,
    ] {
        let mut n = admitted(Mode::Pi, "reference");
        let parts = s1e_run(&mut n, &[(0, start.clone()), (1, end(details.clone()))]);
        assert!(
            parts
                .iter()
                .any(|p| p.kind == PublicKind::ToolEnd && p.complete),
            "{details}: {parts:?}"
        );
        assert!(parts.iter().all(|p| p.kind != PublicKind::Gap), "{parts:?}");
    }
}

#[test]
fn test_011_05_a_tainted_block_never_publishes_its_held_tail() {
    let held = "token=S1E_HELD_abc held tail";
    // App Server, coalescing (the product path): the line the 50 ms flush published stays, the held tail never goes
    // out, the block never completes, at the stream's end or later. (Text still pending in the coalescer when the
    // block is tainted was never published and is dropped with the tail.)
    let mut n = admitted_coalescing(Mode::CodexAppServer, "reference");
    let mut parts = Vec::new();
    let t0 = std::time::Instant::now();
    parts.extend(n.feed_at(
        &json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":format!("published line\n{held}")}}),
        0,
        t0,
    ));
    parts.extend(n.flush_due(t0 + COALESCE_WINDOW * 2));
    parts.extend(n.feed_at(
        &json!({"method":"item/completed","params":{"item":{"type":"agentMessage","id":"m","text":format!("published line\n{held}\n"),"x_future":1}}}),
        1,
        t0 + COALESCE_WINDOW * 2,
    ));
    parts.extend(n.feed_at(
        &json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":" more\n"}}),
        2,
        t0 + COALESCE_WINDOW * 4,
    ));
    parts.extend(n.flush());
    let text: String = parts
        .iter()
        .filter(|p| p.kind == PublicKind::Message)
        .map(|p| p.text.as_str())
        .collect();
    assert_eq!(text, "published line\n", "{parts:?}");
    assert!(
        !parts
            .iter()
            .any(|p| p.kind == PublicKind::Message && p.complete)
    );
    assert!(!serde_json::to_string(&parts).unwrap().contains("S1E_HELD"));
    assert_eq!(
        s1e_gaps(&parts, "message/m")[0].first_offset,
        15,
        "{parts:?}"
    );
    // Pi: the final message with an unreviewed key: the held tail is dropped, not flushed at the end.
    let mut n = admitted(Mode::Pi, "reference");
    let parts = s1e_run(
        &mut n,
        &[
            (
                0,
                json!({"type":"message_start","message":{"role":"assistant","responseId":"r","content":[]}}),
            ),
            (
                1,
                json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":format!("line one\n{held}")}}),
            ),
            (
                2,
                json!({"type":"message_end","x_future":true,"message":{"role":"assistant","responseId":"r","content":[{"type":"text","text":format!("line one\n{held}")}]}}),
            ),
        ],
    );
    let text: String = parts
        .iter()
        .filter(|p| p.kind == PublicKind::Message)
        .map(|p| p.text.as_str())
        .collect();
    assert_eq!(text, "line one\n", "{parts:?}");
    assert!(
        !parts
            .iter()
            .any(|p| p.kind == PublicKind::Message && p.complete)
    );
    assert_eq!(
        s1e_gaps(&parts, "message/0/text/0")[0].first_offset,
        9,
        "{parts:?}"
    );
}

#[test]
fn test_011_05_duplicates_and_replays_beside_a_rejected_frame() {
    let message = |id: &str, extra: bool| {
        let mut item = json!({"type":"agentMessage","id":id,"text":"same body\n"});
        if extra {
            item["x_future"] = json!(1);
        }
        json!({"method":"item/completed","params":{"item":item}})
    };
    let mut n = admitted(Mode::CodexAppServer, "reference");
    let mut parts = Vec::new();
    parts.extend(n.feed(&message("a", false), 0));
    parts.extend(n.feed(&message("b", true), 1));
    parts.extend(n.feed(&message("c", false), 2));
    // The rejected frame replayed at its offset, and its native identity again at a later offset.
    parts.extend(n.feed(&message("b", true), 1));
    parts.extend(n.feed(&message("b", true), 3));
    parts.extend(n.flush());
    let complete: Vec<_> = parts
        .iter()
        .filter(|p| p.kind == PublicKind::Message && p.complete)
        .map(|p| (p.block_key.as_str(), p.text.as_str(), p.received_offset))
        .collect();
    assert_eq!(
        complete,
        [
            ("message/a", "same body\n", 0),
            ("message/c", "same body\n", 2)
        ],
        "the same body under two ids is two blocks: {parts:?}"
    );
    assert_eq!(s1e_gaps(&parts, "message/b").len(), 1, "{parts:?}");
    let diagnostics = s1e_unreviewed(&parts);
    assert_eq!(
        diagnostics.len(),
        1,
        "no end summary: the count stays 1: {parts:?}"
    );
    assert_eq!(diagnostics[0].count, Some(1));
}

#[test]
fn test_011_05_keep_alive_and_stream_event_only_count_a_diagnostic() {
    // Characterization (green before S1-e): keep_alive is a registered heartbeat, stream_event a registered frame
    // whose inner shape is not mapped; neither makes an activity, a usage, a message or a completion.
    let mut n = admitted(Mode::Claude, "reference");
    let parts = s1e_run(
        &mut n,
        &[
            (
                0,
                json!({"type":"assistant","uuid":"u","message":{"id":"m","content":[{"type":"text","text":"answer"}]}}),
            ),
            (1, json!({"type":"keep_alive"})),
            (
                2,
                json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"S1E_STREAM_EVENT"}}}),
            ),
            (3, json!({"type":"keep_alive","note":"x"})),
        ],
    );
    let later: Vec<_> = parts.iter().filter(|p| p.received_offset > 0).collect();
    assert!(
        later.iter().all(|p| p.kind == PublicKind::Diagnostic
            && p.activity.as_deref() == Some("private_or_unmapped_native_frame")),
        "{later:?}"
    );
    assert!(
        !serde_json::to_string(&parts)
            .unwrap()
            .contains("S1E_STREAM_EVENT")
    );
    let keep_alive: Vec<_> = later
        .iter()
        .filter(|p| p.frame_kind.as_deref() == Some("keep_alive"))
        .map(|p| p.count)
        .collect();
    assert_eq!(keep_alive, [Some(1), Some(2)], "first and the end summary");
}

#[test]
fn test_011_05_missing_usage_stays_null() {
    // Characterization (green before S1-e): no usage member is no usage number.
    for (mode, frame) in [
        (
            Mode::Claude,
            json!({"type":"result","subtype":"success","uuid":"r","is_error":false}),
        ),
        (Mode::CodexExec, json!({"type":"turn.completed","usage":{}})),
        (
            Mode::Pi,
            json!({"type":"message_end","message":{"role":"assistant","responseId":"r","content":[]}}),
        ),
    ] {
        let mut n = admitted(mode, "reference");
        let parts = s1e_run(&mut n, &[(0, frame)]);
        let usage: Vec<_> = parts.iter().filter_map(|p| p.usage.as_ref()).collect();
        assert_eq!(usage.len(), 1, "{mode:?}: {parts:?}");
        assert_eq!(*usage[0], PublicUsage::default(), "{mode:?}");
    }
}

#[test]
fn test_011_05_maps_and_bags_take_new_names_but_not_unreviewed_value_keys() {
    // CR049-401 at runtime: a new model name (claude result.modelUsage is a dynamic-key map) and a new tool parameter
    // (claude tool_use.input, pi tool_execution_start.args are open parameter bags) are no finding; a key outside the
    // reviewed set of a map's value object still is; a parameter outside the whitelist and its secret never cross.
    let mut n = admitted(Mode::Claude, "reference");
    let parts = s1e_run(
        &mut n,
        &[
            (
                0,
                json!({"type":"assistant","uuid":"u","message":{"id":"m","content":[{"type":"tool_use","id":"t","name":"Bash","input":{"command":"ls","x_new_param":S1E_SECRET}}]}}),
            ),
            (
                1,
                json!({"type":"result","subtype":"success","uuid":"r1","is_error":false,"usage":{"input_tokens":1,"output_tokens":2},"modelUsage":{"claude-new-model-9":{"canonicalModel":"claude-new-model-9","contextWindow":200000}}}),
            ),
            (
                2,
                json!({"type":"result","subtype":"success","uuid":"r2","is_error":false,"usage":{"input_tokens":1,"output_tokens":2},"modelUsage":{"claude-new-model-9":{"canonicalModel":"claude-new-model-9","contextWindow":200000,"x_counter":S1E_SECRET}}}),
            ),
        ],
    );
    assert!(
        !serde_json::to_string(&parts).unwrap().contains(S1E_SECRET),
        "{parts:?}"
    );
    let start: Vec<_> = parts
        .iter()
        .filter(|p| p.kind == PublicKind::ToolStart)
        .collect();
    assert_eq!(start.len(), 1, "{parts:?}");
    assert_eq!(start[0].text, "command: ls");
    let usage: Vec<_> = parts.iter().filter(|p| p.usage.is_some()).collect();
    assert_eq!(
        usage.len(),
        1,
        "only the reviewed value object's usage: {parts:?}"
    );
    assert_eq!(
        (usage[0].received_offset, usage[0].model.as_deref()),
        (1, Some("claude-new-model-9"))
    );
    assert!(s1e_unreviewed(&parts)[0].text.contains(
        "result/success/modelUsage/{claude-new-model-9}/\"x_counter\": key outside the reviewed set"
    ));
    let mut n = admitted(Mode::Pi, "reference");
    let parts = s1e_run(
        &mut n,
        &[(
            0,
            json!({"type":"tool_execution_start","toolCallId":"c","toolName":"read","args":{"path":"a.txt","x_new_param":S1E_SECRET}}),
        )],
    );
    assert!(
        !serde_json::to_string(&parts).unwrap().contains(S1E_SECRET),
        "{parts:?}"
    );
    assert_eq!(
        parts
            .iter()
            .filter(|p| p.kind == PublicKind::ToolStart)
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>(),
        ["path: a.txt"]
    );
    assert!(s1e_unreviewed(&parts).is_empty(), "{parts:?}");
}

#[test]
fn test_011_05_a_user_message_or_tool_end_without_its_body_is_never_an_empty_complete_part() {
    // T11S1E-100 (the reviewer's E1): an App Server userMessage without its schema-required content is no empty
    // complete user block.
    let mut n = admitted(Mode::CodexAppServer, "reference");
    let parts = s1e_run(
        &mut n,
        &[(
            0,
            json!({"method":"item/completed","params":{"item":{"type":"userMessage","id":"u","input_id":"in-1"}}}),
        )],
    );
    assert!(s1e_content(&parts).is_empty(), "{parts:?}");
    assert!(
        s1e_unreviewed(&parts).first().is_some_and(|d| d
            .text
            .contains("item/completed/params/item/\"content\": required member missing")),
        "{parts:?}"
    );
    assert_eq!(s1e_gaps(&parts, "gap/0").len(), 1, "{parts:?}");
    // E2: a tool end without its output member. exec's aggregated_output and Pi's result (with its content) are
    // non-optional in their sources: the frame is diagnosed and gapped, no tool end. App Server's aggregatedOutput is
    // optional and nullable in its schema: the tool end stands, incomplete, with a gap that says the output is
    // unavailable.
    for (mode, frame, named) in [
        (
            Mode::CodexExec,
            json!({"type":"item.completed","item":{"type":"command_execution","id":"c","command":"ls","exit_code":0,"status":"completed"}}),
            Some("item.completed/item/\"aggregated_output\": required member missing"),
        ),
        (
            Mode::Pi,
            json!({"type":"tool_execution_end","toolCallId":"c","toolName":"bash","isError":false}),
            Some("tool_execution_end/\"result\": required member missing"),
        ),
        (
            Mode::Pi,
            json!({"type":"tool_execution_end","toolCallId":"c","toolName":"bash","isError":false,"result":{"details":null}}),
            Some("tool_execution_end/result/\"content\": required member missing"),
        ),
        (
            Mode::CodexAppServer,
            json!({"method":"item/completed","params":{"item":{"type":"commandExecution","id":"c","command":"ls","status":"completed","exitCode":0}}}),
            None,
        ),
        (
            Mode::CodexAppServer,
            json!({"method":"item/completed","params":{"item":{"type":"commandExecution","id":"c","command":"ls","status":"completed","exitCode":0,"aggregatedOutput":null}}}),
            None,
        ),
    ] {
        let mut n = admitted(mode, "reference");
        let parts = s1e_run(&mut n, &[(0, frame.clone())]);
        let label = format!("{mode:?} {frame}");
        assert!(
            !parts
                .iter()
                .any(|p| p.kind == PublicKind::ToolEnd && p.complete),
            "{label}: no complete tool end without its output: {parts:?}"
        );
        let gaps = s1e_gaps(&parts, "tool/c");
        assert_eq!(gaps.len(), 1, "{label}: {parts:?}");
        match named {
            Some(named) => {
                assert!(
                    s1e_content(&parts).is_empty(),
                    "{label}: nothing of the frame: {parts:?}"
                );
                assert!(
                    s1e_unreviewed(&parts)
                        .first()
                        .is_some_and(|d| d.text.contains(named)),
                    "{label}: {parts:?}"
                );
                assert_eq!(gaps[0].activity.as_deref(), Some("unreviewed_native_shape"));
            }
            None => {
                let end: Vec<_> = parts
                    .iter()
                    .filter(|p| p.kind == PublicKind::ToolEnd)
                    .collect();
                assert_eq!(end.len(), 1, "{label}: the tool end stands: {parts:?}");
                assert_eq!((end[0].text.as_str(), end[0].complete), ("", false));
                assert_eq!(
                    gaps[0].activity.as_deref(),
                    Some("native_tool_output_unavailable")
                );
                assert!(s1e_unreviewed(&parts).is_empty(), "{label}: {parts:?}");
            }
        }
    }
    // An output that is present and empty is a complete empty tool end: the source says so.
    for (mode, frame) in [
        (
            Mode::CodexAppServer,
            json!({"method":"item/completed","params":{"item":{"type":"commandExecution","id":"c","command":"true","status":"completed","exitCode":0,"aggregatedOutput":""}}}),
        ),
        (
            Mode::CodexExec,
            json!({"type":"item.completed","item":{"type":"command_execution","id":"c","command":"true","aggregated_output":"","exit_code":0,"status":"completed"}}),
        ),
        (
            Mode::Pi,
            json!({"type":"tool_execution_end","toolCallId":"c","toolName":"bash","isError":false,"result":{"content":[]}}),
        ),
    ] {
        let mut n = admitted(mode, "reference");
        let parts = s1e_run(&mut n, &[(0, frame)]);
        assert!(
            parts
                .iter()
                .any(|p| p.kind == PublicKind::ToolEnd && p.complete && p.text.is_empty()),
            "{mode:?}: {parts:?}"
        );
        assert!(
            parts.iter().all(|p| p.kind != PublicKind::Gap),
            "{mode:?}: {parts:?}"
        );
    }
}

#[test]
fn test_011_05_a_frame_its_family_does_not_cover_is_never_projected() {
    // T11S1E-101 (the reviewer's E8): a frame the reviewed keys neither review nor list as unprojected (a Claude
    // result without its subtype: Finding::Frame alone) is only the unmapped diagnostic at runtime. Its usage is not
    // published, and it is no unreviewed shape (nothing gapped).
    let mut n = admitted(Mode::Claude, "reference");
    let parts = s1e_run(
        &mut n,
        &[(
            0,
            json!({"type":"result","uuid":"r","is_error":false,"usage":{"input_tokens":1,"output_tokens":2}}),
        )],
    );
    assert!(
        !parts.iter().any(|p| p.usage.is_some()),
        "no usage from an uncovered frame: {parts:?}"
    );
    assert!(s1e_content(&parts).is_empty(), "{parts:?}");
    assert!(
        parts.iter().any(|p| p.kind == PublicKind::Diagnostic
            && p.activity.as_deref() == Some("private_or_unmapped_native_frame")),
        "{parts:?}"
    );
    assert!(s1e_unreviewed(&parts).is_empty(), "{parts:?}");
    assert!(parts.iter().all(|p| p.kind != PublicKind::Gap), "{parts:?}");
}

#[test]
fn test_011_05_text_pending_in_the_coalescer_when_its_block_is_tainted_is_never_published() {
    // T11S1E-102 (the reviewer's E4): the delta's text is still in the 50 ms coalescer (no flush yet) when the
    // completion with an unreviewed key taints its block: it is dropped, never published at the taint or at the end,
    // and the gap starts at offset 0 (nothing of the block was published).
    let held = "token=S1E_HELD_pending_no_newline";
    let mut n = admitted_coalescing(Mode::CodexAppServer, "reference");
    let t0 = std::time::Instant::now();
    let mut parts = Vec::new();
    parts.extend(n.feed_at(
        &json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":held}}),
        0,
        t0,
    ));
    parts.extend(n.feed_at(
        &json!({"method":"item/completed","params":{"item":{"type":"agentMessage","id":"m","text":held,"x_future":1}}}),
        1,
        t0 + std::time::Duration::from_millis(1),
    ));
    parts.extend(n.flush_due(t0 + COALESCE_WINDOW * 4));
    parts.extend(n.flush());
    assert!(
        !parts.iter().any(|p| p.kind == PublicKind::Message),
        "{parts:?}"
    );
    assert!(!serde_json::to_string(&parts).unwrap().contains("S1E_HELD"));
    let gaps = s1e_gaps(&parts, "message/m");
    assert_eq!(gaps.len(), 1, "{parts:?}");
    assert_eq!(gaps[0].first_offset, 0, "{parts:?}");
}

#[test]
fn test_011_05_the_unreviewed_shape_diagnostic_carries_no_variant_tag_value() {
    // T11S1E-105 (the reviewer's E9): an unreviewed variant is named by its path and discriminator key, never by the
    // tag value the frame carried.
    let tag = "sk-review-tag-ABCDEF0123456789";
    let mut n = admitted(Mode::Claude, "reference");
    let parts = s1e_run(
        &mut n,
        &[(
            0,
            json!({"type":"assistant","uuid":"u","message":{"id":"m","content":[{"type":"text","text":"visible"},{"type":tag,"text":"visible"}]}}),
        )],
    );
    let diagnostics = s1e_unreviewed(&parts);
    assert_eq!(diagnostics.len(), 1, "{parts:?}");
    assert!(
        diagnostics[0]
            .text
            .contains("assistant/message/content/1/\"type\": unreviewed variant"),
        "{:?}",
        diagnostics[0].text
    );
    assert!(
        !diagnostics[0].text.contains(tag),
        "the tag value crosses in the diagnostic: {:?}",
        diagnostics[0].text
    );
}

#[test]
fn test_011_05_t11s1f_101_each_unreviewed_finding_is_a_line_of_its_own_and_names_its_key() {
    // T11S1F-101: the unreviewed_native_shape diagnostic lists each finding on a line of its own with its key name
    // quoted, so `authorization` reads as a key and forms no `authorization:` header the shared redaction would take
    // for a credential: every key outside the review stays named (docs/adr/ADR-043.md decision 5). Only a line whose
    // key name itself is secret-like is redacted, alone; redact() stays the backstop; no value ever crosses.
    let secret = S1E_SECRET;
    for (mode, frame, header, named) in [
        (
            Mode::Claude,
            json!({"type":"assistant","uuid":"u","authorization":secret,"env":{"TOKEN":secret},"x_api_key":secret,
                "message":{"id":"m","x_future":secret,"content":[{"type":"text","text":"visible"}]}}),
            "公开流 unreviewed_native_shape：族 claude-stream-json-v1 rev 4；原因：",
            [
                "assistant/\"authorization\": key outside the reviewed set",
                "assistant/\"env\": key outside the reviewed set",
                "assistant/message/\"x_future\": key outside the reviewed set",
            ],
        ),
        (
            Mode::CodexExec,
            json!({"type":"item.completed","authorization":secret,"env":{"TOKEN":secret},"x_api_key":secret,
                "item":{"id":"e","type":"agent_message","text":"visible","x_future":secret}}),
            "公开流 unreviewed_native_shape：族 codex-exec-v1 rev 2；原因：",
            [
                "item.completed/\"authorization\": key outside the reviewed set",
                "item.completed/\"env\": key outside the reviewed set",
                "item.completed/item/\"x_future\": key outside the reviewed set",
            ],
        ),
    ] {
        let mut n = admitted(mode, "reference");
        let parts = s1e_run(&mut n, &[(0, frame)]);
        assert!(
            !serde_json::to_string(&parts).unwrap().contains(secret),
            "{mode:?}: a value crosses: {parts:?}"
        );
        let diagnostics = s1e_unreviewed(&parts);
        assert_eq!(diagnostics.len(), 1, "{mode:?}: {parts:?}");
        let d = diagnostics[0];
        let lines: Vec<&str> = d.text.lines().collect();
        assert_eq!(lines.first(), Some(&header), "{mode:?}: {:?}", d.text);
        for line in named {
            assert_eq!(
                lines.iter().filter(|l| **l == line).count(),
                1,
                "{mode:?}: {line} on a line of its own: {:?}",
                d.text
            );
        }
        // x_api_key is secret-like itself: its line alone is redacted, and the flag says so.
        assert_eq!(
            lines.iter().filter(|l| **l == "[redacted]").count(),
            1,
            "{mode:?}: {:?}",
            d.text
        );
        assert!(!d.text.contains("api_key"), "{mode:?}: {:?}", d.text);
        assert_eq!(
            lines.len(),
            5,
            "{mode:?}: header and four findings: {:?}",
            d.text
        );
        assert!(d.redacted, "{mode:?}");
    }
    // Without a secret-like key name nothing is redacted, `authorization` included.
    let mut n = admitted(Mode::Claude, "reference");
    let parts = s1e_run(
        &mut n,
        &[(
            0,
            json!({"type":"assistant","uuid":"u","authorization":secret,"message":{"id":"m","content":[{"type":"text","text":"visible"}]}}),
        )],
    );
    let diagnostics = s1e_unreviewed(&parts);
    assert_eq!(diagnostics.len(), 1, "{parts:?}");
    assert_eq!(
        diagnostics[0].text,
        "公开流 unreviewed_native_shape：族 claude-stream-json-v1 rev 4；原因：\nassistant/\"authorization\": key outside the reviewed set"
    );
    assert!(!diagnostics[0].redacted);
}

/// A reviewed-key table with no frames: [`describe`] reads only its family and revision.
fn t11s1f_table() -> keys::Table {
    serde_json::from_value(
        json!({"schema_version": "1", "family": "f", "mapping_revision": 1,
        "frame_key": "type", "sources": "s", "frames": {}}),
    )
    .expect("a table")
}

#[test]
fn test_011_05_pk4a_t11s1f_200_a_quoted_key_name_cannot_close_its_quotes_or_break_its_line() {
    // T11S1F-200: a key name is a frame's to choose. Inside its quotes `"` and `\` are escaped and a control character
    // or a line or paragraph separator (U+2028, U+2029) is `?`, so a crafted name can neither end its quotes early
    // (making its own line read like another finding) nor start what a reader takes for a new line.
    let findings = [
        keys::Finding::Unreviewed {
            path: "assistant".into(),
            key: "x\": required member missing".into(),
        },
        keys::Finding::Unreviewed {
            path: "assistant".into(),
            key: "back\\".into(),
        },
        keys::Finding::Unreviewed {
            path: "assistant".into(),
            key: "a\nb\rc\u{85}d".into(),
        },
        keys::Finding::Missing {
            path: "assistant".into(),
            key: "line\u{2028}x\u{2029}y".into(),
        },
        keys::Finding::Depth {
            path: "assistant/q\"uote".into(),
        },
    ];
    let text = describe(&t11s1f_table(), &findings);
    assert_eq!(
        text,
        "公开流 unreviewed_native_shape：族 f rev 1；原因：\n\
         assistant/\"x\\\": required member missing\": key outside the reviewed set\n\
         assistant/\"back\\\\\": key outside the reviewed set\n\
         assistant/\"a?b?c?d\": key outside the reviewed set\n\
         assistant/\"line?x?y\": required member missing\n\
         assistant/\"q\\\"uote\": nested deeper than reviewed"
    );
}

#[test]
fn test_011_05_pk4a_obs_001_a_quoted_key_name_shows_no_format_character() {
    // PK4A-OBS-001: a format character (General_Category Cf) in a key name would rework what a terminal shows of its
    // line: U+202E RIGHT-TO-LEFT OVERRIDE reverses the rest of it, the isolates and marks reorder it, a zero-width one
    // hides a difference. Each is `?`, as a control character is.
    let named = |key: &str| keys::Finding::Unreviewed {
        path: "assistant".into(),
        key: key.into(),
    };
    let findings = [
        named("\u{202E}x"),
        named("a\u{200E}b\u{200F}c"),
        named("\u{202A}\u{202B}\u{202C}\u{202D}"),
        named("\u{2066}\u{2067}\u{2068}\u{2069}"),
        named("\u{FEFF}bom\u{AD}\u{200B}\u{200D}"),
        named("tag\u{E0001}\u{E0041}\u{E007F}"),
    ];
    assert_eq!(
        describe(&t11s1f_table(), &findings),
        "公开流 unreviewed_native_shape：族 f rev 1；原因：\n\
         assistant/\"?x\": key outside the reviewed set\n\
         assistant/\"a?b?c\": key outside the reviewed set\n\
         assistant/\"????\": key outside the reviewed set\n\
         assistant/\"????\": key outside the reviewed set\n\
         assistant/\"?bom???\": key outside the reviewed set\n\
         assistant/\"tag???\": key outside the reviewed set"
    );
    // Every assigned code point of the locked Unicode 16.0.0 UnicodeData.txt (CR-028's source): `?` exactly for a
    // control (Cc), a format character (Cf) and the line and paragraph separators (U+2028, U+2029), `"` and `\`
    // escaped, any other shown as it is. Cs (surrogates) is no char; a First/Last range holds no Cc or Cf.
    let ucd = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/terminal-width/ucd/16.0.0/UnicodeData.txt"
    ))
    .expect("the locked UnicodeData.txt");
    let mut format = 0;
    for line in ucd.lines() {
        let fields: Vec<&str> = line.split(';').collect();
        let code = u32::from_str_radix(fields[0], 16).expect("a code point");
        let Some(c) = char::from_u32(code) else {
            assert_eq!(fields[2], "Cs", "{line}");
            continue;
        };
        let want = match (c, fields[2]) {
            (_, "Cc" | "Cf") | ('\u{2028}' | '\u{2029}', _) => "?".to_owned(),
            ('"' | '\\', _) => format!("\\{c}"),
            _ => c.to_string(),
        };
        format += usize::from(fields[2] == "Cf");
        let text = describe(&t11s1f_table(), &[named(&format!("a{c}b"))]);
        assert_eq!(
            text.lines().nth(1),
            Some(format!("assistant/\"a{want}b\": key outside the reviewed set").as_str()),
            "U+{code:04X} {}",
            fields[1]
        );
    }
    assert_eq!(format, 170, "the Cf code points of Unicode 16.0.0");
}

#[test]
fn test_011_05_pk4a_t11s1f_201_a_depth_or_table_finding_quotes_its_last_name() {
    // T11S1F-201: a depth or table finding names its path, the last name quoted (the parent as it is), so a last name
    // `authorization` forms no `authorization:` header the shared redaction would take for a credential; a path of
    // one name is quoted whole.
    let findings = [
        keys::Finding::Depth {
            path: "assistant/message/authorization".into(),
        },
        keys::Finding::Table {
            path: "item.completed/item/authorization".into(),
            why: "the shared spec \"s\" does not resolve".into(),
        },
        keys::Finding::Depth {
            path: "authorization".into(),
        },
    ];
    let text = describe(&t11s1f_table(), &findings);
    assert_eq!(
        text,
        "公开流 unreviewed_native_shape：族 f rev 1；原因：\n\
         assistant/message/\"authorization\": nested deeper than reviewed\n\
         item.completed/item/\"authorization\": the shared spec \"s\" does not resolve\n\
         \"authorization\": nested deeper than reviewed"
    );
    let (clean, markers) = redact(&text);
    assert_eq!(clean, text, "no line of it is redacted");
    assert!(markers.is_empty());
}

#[test]
fn test_011_05_a_rejected_frame_names_no_block_by_an_unsafe_id() {
    // T11S1E-106 (the reviewer's E3): an id a safe discriminant refuses (too long, a control character) names no
    // block in the gap of a rejected frame: the gap goes to the receive offset. The block is still tainted inside, so
    // a later clean frame of the same id publishes nothing complete.
    let long = format!("{}\u{1}", "x".repeat(300));
    let bounded = |parts: &[PublicPart]| {
        let gaps: Vec<_> = parts.iter().filter(|p| p.kind == PublicKind::Gap).collect();
        assert_eq!(gaps.len(), 1, "{parts:?}");
        assert_eq!(gaps[0].block_key, "gap/0", "{parts:?}");
        for p in parts {
            assert!(
                !p.block_key.contains("xxxx") && !p.native_item_id.contains("xxxx"),
                "an unsafe id in a public part: {p:?}"
            );
            assert!(
                !p.block_key.chars().any(char::is_control)
                    && !p.native_item_id.chars().any(char::is_control),
                "{p:?}"
            );
        }
    };
    for (mode, frame) in [
        (
            Mode::Pi,
            json!({"type":"tool_execution_end","toolCallId":long,"toolName":"read","isError":false,"x_future":1,"result":{"content":[]}}),
        ),
        (
            Mode::Claude,
            json!({"type":"user","uuid":"u","x_future":1,"message":{"content":[{"type":"tool_result","tool_use_id":long,"content":"x"}]}}),
        ),
        (
            Mode::CodexExec,
            json!({"type":"item.completed","x_future":1,"item":{"type":"command_execution","id":long,"command":"ls","aggregated_output":"","exit_code":0,"status":"completed"}}),
        ),
    ] {
        let mut n = admitted(mode, "reference");
        let parts = s1e_run(&mut n, &[(0, frame)]);
        bounded(&parts);
    }
    // A streamed block: the gap is at the receive offset, the block is tainted all the same.
    let mut n = admitted(Mode::CodexAppServer, "reference");
    let parts = s1e_run(
        &mut n,
        &[
            (
                0,
                json!({"method":"item/agentMessage/delta","params":{"itemId":long,"delta":"hidden\n","x_future":1}}),
            ),
            (
                1,
                json!({"method":"item/completed","params":{"item":{"type":"agentMessage","id":long,"text":"hidden\n"}}}),
            ),
        ],
    );
    assert!(
        !parts.iter().any(|p| p.kind == PublicKind::Message),
        "the tainted block publishes nothing: {parts:?}"
    );
    let gaps: Vec<_> = parts.iter().filter(|p| p.kind == PublicKind::Gap).collect();
    assert_eq!(gaps.len(), 1, "{parts:?}");
    assert_eq!(gaps[0].block_key, "gap/0", "{parts:?}");
    assert!(!gaps[0].native_item_id.contains("xxxx"), "{parts:?}");
}

/// FLAKE-25: a fact lost at channel close, or while its send is cancelled against a full channel, is handed
/// to the end transaction just like a fact still queued. No timer or wall-time sleep controls these cuts.
#[tokio::test]
async fn test_011_05_flake25_closed_and_cancelled_sends_keep_their_end_facts() {
    let mut fact = gap(Mode::Pi, 65, "native_stream_unfinished");
    fact.kind = PublicKind::ToolEnd;
    fact.native_item_id = "empty-tool/end".into();
    fact.name = Some("empty-tool".into());
    fact.complete = true;
    for full in [false, true] {
        let (publisher, receiver) = channel(Mode::Pi, &testing::admitted(Transport::Rpc));
        let loss = publisher.loss();
        if full {
            for offset in 0..64 {
                publisher
                    .send(gap(Mode::Pi, offset, "filler"))
                    .await
                    .expect("fits");
            }
            {
                let send = publisher.send(fact.clone());
                tokio::pin!(send);
                tokio::select! {
                    biased;
                    result = &mut send => panic!("a full channel cannot accept the send: {result:?}"),
                    () = std::future::ready(()) => {}
                }
                // Cancels the already-polled send, including its queue ticket.
            }
            assert_eq!(loss.summary().unrecorded, 65);
        } else {
            drop(receiver);
            assert!(publisher.send(fact.clone()).await.is_err());
            assert_eq!(loss.summary().unrecorded, 1);
        }
        let facts = loss.unsettled_facts();
        assert_eq!(
            facts
                .iter()
                .filter(|p| p.native_item_id == fact.native_item_id)
                .collect::<Vec<_>>(),
            vec![&fact]
        );
    }
}

/// R-100: handover observes queue order and persisted block identity, for empty and generated completion facts.
/// A missing body suppresses only its own later completion; settling that body releases the same original fact.
#[tokio::test]
async fn test_011_05_flake25_fix1_handover_keeps_completion_order_and_block_identity() {
    for generated in [false, true] {
        for same_stream in [false, true] {
            for same_block in [false, true] {
                for body_first in [false, true] {
                    let (publisher, _receiver) =
                        channel(Mode::Pi, &testing::admitted(Transport::Rpc));
                    let loss = publisher.loss();
                    let mut body = gap(Mode::Pi, 0, "unused");
                    body.kind = PublicKind::Message;
                    body.activity = None;
                    body.text = "body".into();
                    body.native_item_id = "message/delta".into();
                    body.block_key = "message".into();
                    let mut fact = body.clone();
                    fact.native_item_id = "message/end".into();
                    fact.complete = true;
                    fact.text = if generated {
                        "Answer blocked".into()
                    } else {
                        String::new()
                    };
                    fact.activity = generated.then(|| "final_answer_blocked".into());
                    if !same_stream {
                        fact.native_stream = "other-stream".into();
                    }
                    if !same_block {
                        fact.block_key = "other-block".into();
                    }
                    assert!(!body.is_end_fact() && fact.is_end_fact());
                    for part in if body_first {
                        [body.clone(), fact.clone()]
                    } else {
                        [fact.clone(), body.clone()]
                    } {
                        publisher.send(part).await.expect("queued");
                    }
                    let blocked = body_first && same_stream && same_block;
                    assert_eq!(
                        loss.unsettled_facts(),
                        if blocked { vec![] } else { vec![fact.clone()] },
                        "completion handover: generated={generated}, stream={same_stream}, block={same_block}, body_first={body_first}"
                    );
                    assert_eq!(
                        loss.summary().unrecorded,
                        2,
                        "filtering never settles a part"
                    );
                    loss.settle_native(
                        "a",
                        &[hoh_core::public_output::CommittedPart {
                            row: hoh_core::public_output::Row {
                                seq: 1,
                                kind: body.kind.event_kind().into(),
                                complete: body.complete,
                                block_id: PublicPart::block_id(
                                    "a",
                                    &body.native_stream,
                                    &body.block_key,
                                ),
                                stream: Some(body.stream.clone()),
                                first_offset: Some(body.first_offset),
                                bytes: Some(body.text.len() as u64),
                                sha256: Some(body.digest()),
                            },
                            native_stream: body.native_stream,
                            native_item_id: body.native_item_id,
                            part: body.part,
                            gap: false,
                        }],
                    );
                    assert_eq!(loss.unsettled_facts(), vec![fact]);
                    assert_eq!(loss.summary().unrecorded, 1);
                }
            }
        }
    }
}

#[tokio::test]
async fn test_011_05_low10_s2bp601_unreadable_frames_carry_the_readers_withheld_reason() {
    use crate::process::Event;
    use hold::Verdict;
    // The reader cannot parse the first frame, or finish the second one. Its verdict must travel with each frame;
    // the driver's no_public_verdict fallback is not an equivalent diagnostic (A5M14).
    for (mode, transport) in [
        (Mode::CodexAppServer, Transport::AppServer),
        (Mode::Pi, Transport::Rpc),
    ] {
        let (publisher, receiver) = channel(mode, &testing::admitted(transport));
        let (events, parts) = crate::process::read_stdout_for_test(
            b"not-json\n{\"method\":",
            publisher,
            Some(receiver),
        )
        .await;
        let verdicts: Vec<_> = events
            .iter()
            .filter_map(|(event, verdict)| matches!(event, Event::Frame(_)).then_some(*verdict))
            .collect();
        let expected = if mode == Mode::CodexAppServer {
            vec![
                Some(Verdict::Withheld("invalid_native_frame")),
                Some(Verdict::Withheld("native_frame_incomplete_or_skipped")),
            ]
        } else {
            vec![None, None]
        };
        assert_eq!(verdicts, expected, "{mode:?}: unreadable-frame verdicts");
        for reason in ["invalid_native_frame", "native_frame_incomplete_or_skipped"] {
            assert!(
                parts
                    .iter()
                    .any(|p| p.kind == PublicKind::Gap && p.activity.as_deref() == Some(reason)),
                "{mode:?}: the reader must publish the corresponding gap"
            );
        }
    }
}

#[test]
fn test_011_05_low10_t09r601_701_exact_byte_window_exercises_early_publication() {
    // The documented bound is per byte: bytes at or after k-W-1 (k exclusive keyword end) remain protected.
    // Padding crosses 32 KiB and puts an early cut where the protected bytes begin, so a window one byte shorter at both
    // the early-publication threshold and the cut publishes a credential byte here. A cut alone moved one byte later
    // (len - W + 1, the threshold kept) is caught by test_011_05_long_line_publishes_only_bytes_older_than_the_window,
    // not by this test (LOW10-R-102).
    const SECRET: &str = "hunter2";
    const KEYWORD: &str = "password";
    for gap in [
        WITHHELD_WINDOW + 1 - SECRET.len() - KEYWORD.len(),
        WITHHELD_WINDOW - SECRET.len() - KEYWORD.len(),
    ] {
        let full = format!(
            "{}{}{}{}",
            "a".repeat(3 * WITHHELD_WINDOW - 1),
            SECRET,
            "b".repeat(gap),
            KEYWORD
        );
        let protected = full.len() - WITHHELD_WINDOW - 1;
        for chunk_size in [1, 997] {
            for mut n in normalizers() {
                let mut out = Vec::new();
                let mut early = false;
                for (i, chunk) in full.as_bytes().chunks(chunk_size).enumerate() {
                    let parts = n.feed(
                        &json!({"method":"item/agentMessage/delta","params":{
                        "itemId":"m","delta":std::str::from_utf8(chunk).unwrap()}}),
                        i as u64,
                    );
                    early |= parts.iter().any(|p| !p.text.is_empty() && !p.redacted);
                    out.extend(parts);
                }
                assert!(
                    early,
                    "fixture must exercise publication before the newline"
                );
                out.extend(n.flush());
                let parts: Vec<_> = out.iter().collect();
                let label = format!("gap={gap} chunks={chunk_size}");
                let combined = assert_parts_contiguous_and_flagged(&parts, &label);
                let raw = combined
                    .strip_suffix("[redacted]")
                    .expect("one redacted tail");
                assert!(
                    raw.len() <= protected,
                    "{label}: a byte within the window leaked"
                );
                assert!(
                    raw.bytes().all(|b| b == b'a'),
                    "{label}: even a credential prefix must be withheld"
                );
                assert!(
                    !combined.contains(SECRET),
                    "{label}: full credential leaked"
                );
            }
        }
    }
}

// T09R-600 / AC-011-05: provenance belongs to the marker bytes introduced by redaction, per segment.
async fn low10_segment_flags(raw: &str, clean: &str, flags: &[bool]) {
    for (mode, version) in [
        (Mode::Claude, "2.1.318"),
        (Mode::CodexExec, "0.166.0"),
        (Mode::CodexAppServer, "0.166.0"),
        (Mode::Pi, "1.6.0"),
    ] {
        for streaming in [false, true] {
            if streaming && mode != Mode::CodexAppServer {
                continue;
            }
            let mut normalizer = admitted_coalescing(mode, version);
            let mut parts = Vec::new();
            if streaming {
                parts.extend(normalizer.feed(
                    &json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":raw}}),
                    0,
                ));
            }
            let frame = match mode {
                Mode::Claude => json!({"type":"assistant","uuid":"u","message":{
                    "id":"m","content":[{"type":"text","text":raw}]}}),
                Mode::CodexExec => json!({"type":"item.completed","item":{
                    "id":"m","type":"agent_message","text":raw}}),
                Mode::CodexAppServer => json!({"method":"item/completed","params":{"item":{
                    "id":"m","type":"agentMessage","text":raw}}}),
                Mode::Pi => json!({"type":"message_end","message":{
                    "role":"assistant","responseId":"m","content":[{"type":"text","text":raw}]}}),
            };
            parts.extend(normalizer.feed(&frame, 1));
            parts.extend(normalizer.flush());
            let (sender, mut receiver) = channel(mode, &admission(mode, version));
            let send = async move {
                publish(&sender, parts)
                    .await
                    .expect("receiver drains every segment");
            };
            let receive = async {
                let mut out = Vec::new();
                while let Some(pending) = receiver.recv().await {
                    receiver.loss.settled();
                    if pending.part.kind == PublicKind::Message && !pending.part.text.is_empty() {
                        out.push(pending.part);
                    }
                }
                out
            };
            let ((), out) = tokio::join!(send, receive);
            let joined: String = out.iter().map(|p| p.text.as_str()).collect();
            assert!(
                joined == clean,
                "{mode:?}, streaming={streaming}: all text and marker bytes preserved"
            );
            let mut offset = 0;
            for part in &out {
                assert_eq!(
                    part.first_offset, offset,
                    "{mode:?}: contiguous UTF-8 byte offsets"
                );
                assert!(part.text.len() <= 1 << 20, "segment cap");
                offset += part.text.len() as u64;
            }
            assert_eq!(
                out.iter().map(|p| p.redacted).collect::<Vec<_>>(),
                flags,
                "{mode:?}, streaming={streaming}: only segments overlapping introduced marker bytes are redacted"
            );
        }
    }
}

#[tokio::test]
async fn test_011_05_low10_t09r600_marker_only_in_first_segment() {
    let tail = "b\n".repeat(1 << 20);
    low10_segment_flags(
        &format!("password=synthetic\n{tail}"),
        &format!("[redacted]\n{tail}"),
        &[true, false, false],
    )
    .await;
}

#[tokio::test]
async fn test_011_05_low10_t09r600_straddling_marker_flags_both_segments() {
    let prefix = "a\n".repeat(((1 << 20) - 4) / 2);
    let tail = "b\n".repeat(1 << 19);
    low10_segment_flags(
        &format!("{prefix}password=synthetic\n{tail}"),
        &format!("{prefix}[redacted]\n{tail}"),
        &[true, true, false],
    )
    .await;
}

#[tokio::test]
async fn test_011_05_low10_t09r600_agent_literal_is_not_an_introduced_marker() {
    let tail = "b\n".repeat(1 << 19);
    low10_segment_flags(
        &format!("[redacted]\n{tail}"),
        &format!("[redacted]\n{tail}"),
        &[false, false],
    )
    .await;
    // The literal lies wholly in segment 2; segment 1 carries the only introduced marker.
    let padding = format!("{}a", "a\n".repeat(((1 << 20) - "[redacted]\n".len()) / 2));
    assert_eq!("[redacted]\n".len() + padding.len(), 1 << 20);
    low10_segment_flags(
        &format!("password=synthetic\n{padding}[redacted]\n{tail}"),
        &format!("[redacted]\n{padding}[redacted]\n{tail}"),
        &[true, false, false],
    )
    .await;
}

// LOW10-R-101: a marker that ends exactly at the 1 MiB segment boundary, or starts exactly there, flags only the
// segment holding its bytes; the segment that only touches it stays clean.
#[tokio::test]
async fn test_011_05_pk4a_low10_r101_a_marker_touching_the_segment_boundary_flags_only_its_own_segment()
 {
    let tail = "b\n".repeat(1 << 18);
    // The marker ends at 1 << 20: the lines before it end ten bytes earlier.
    let before = "a\n".repeat(((1 << 20) - "[redacted]".len()) / 2);
    assert_eq!(before.len() + "[redacted]".len(), 1 << 20);
    low10_segment_flags(
        &format!("{before}password=synthetic\n{tail}"),
        &format!("{before}[redacted]\n{tail}"),
        &[true, false],
    )
    .await;
    // The marker starts at 1 << 20.
    let before = "a\n".repeat(1 << 19);
    assert_eq!(before.len(), 1 << 20);
    low10_segment_flags(
        &format!("{before}password=synthetic\n{tail}"),
        &format!("{before}[redacted]\n{tail}"),
        &[false, true],
    )
    .await;
}

// LOW10-R-103: publish (and try_publish) cut what they are given into segments again. A part handed to them already
// sealed (a PublicPart: where its markers were is gone) that is longer than one segment and redacted keeps the flag on
// every segment, as before T09R-600: no segment of it can be shown to be clean. A clean one stays clean.
#[tokio::test]
async fn test_011_05_pk4a_low10_r103_a_sealed_redacted_part_keeps_its_flag_on_every_segment() {
    for (redacted, label) in [(true, "redacted"), (false, "clean")] {
        let mut part = gap(Mode::Pi, 0, "sealed");
        part.kind = PublicKind::Message;
        part.activity = None;
        part.text = format!("[redacted]\n{}", "a".repeat(1 << 20));
        part.redacted = redacted;
        let (sender, mut receiver) = channel(Mode::Pi, &testing::admitted(Transport::Rpc));
        let parts = vec![part.clone()];
        let send = async move {
            publish(&sender, parts)
                .await
                .expect("the receiver drains every segment");
        };
        let receive = async {
            let mut out = Vec::new();
            while let Some(pending) = receiver.recv().await {
                receiver.loss.settled();
                out.push(pending.part);
            }
            out
        };
        let ((), out) = tokio::join!(send, receive);
        assert_eq!(
            out.iter().map(|p| p.text.as_str()).collect::<String>(),
            part.text,
            "{label}: every byte arrives in order"
        );
        assert_eq!(
            out.iter().map(|p| p.redacted).collect::<Vec<_>>(),
            vec![redacted; 2],
            "{label}: each segment of a sealed part carries the part's flag"
        );
    }
}

/// A11 Red on retained length. New-interface on facts_evicted (partner: the same length regression).
#[tokio::test]
async fn test_011_05_lost_facts_are_capped_and_counted() {
    let (publisher, mut receiver) = channel(Mode::Pi, &testing::admitted(Transport::Rpc));
    let loss = publisher.loss();
    // Full by bytes: the first loss enters Loss::lost and the unsent remainder follows.
    let mut filler = gap(Mode::Pi, 0, "filler");
    filler.kind = PublicKind::Message;
    filler.text = "x".repeat(1 << 20);
    publisher.send(filler).await.expect("fills budget");
    try_publish(
        &publisher,
        (1..=5000).map(|n| gap(Mode::Pi, n, "lost")).collect(),
    );
    drop(receiver.recv().await.expect("filler"));
    loss.settled();
    let facts = loss.unsettled_facts();
    assert_eq!(loss.summary().unrecorded, 5000);
    assert_eq!(loss.summary().bytes, 0);
    assert_eq!(facts.len(), 4096);
    assert!(facts.iter().map(|p| p.received_offset).eq(905..=5000));
    assert_eq!(loss.summary().facts_evicted, 904);
}

/// REQ-011 TSA-R-100: a full byte budget loses this gap in try_send before
/// it can even obtain a ticket. A later matching row must not repair the block.
#[tokio::test]
async fn test_011_05_gap_lost_before_enqueue_breaks_the_entire_block() {
    let (publisher, mut receiver) = channel(Mode::Pi, &testing::admitted(Transport::Rpc));
    let mut filler = gap(Mode::Pi, 0, "filler");
    filler.kind = PublicKind::Message;
    filler.text = "a".repeat(1 << 20);
    publisher.send(filler).await.expect("fills budget");
    let mut lost = gap(Mode::Pi, 1, "withheld");
    lost.stream = "stderr".into();
    try_publish(&publisher, vec![lost.clone()]);
    drop(receiver.recv().await.expect("filler"));
    let loss = publisher.loss();
    loss.settled();
    assert_eq!((loss.summary().unrecorded, loss.summary().bytes), (1, 0));

    let mut body = lost.clone();
    body.stream = "text".into();
    body.kind = PublicKind::Message;
    body.part = 2;
    body.text = "body".into();
    body.complete = false;
    publisher.send(body.clone()).await.expect("body");
    let _first = receiver.recv().await.expect("body");
    loss.committed(
        "a",
        &NativeHit::Fresh(Row {
            seq: 1,
            kind: body.kind.event_kind().into(),
            complete: body.complete,
            block_id: PublicPart::block_id("a", &body.native_stream, &body.block_key),
            stream: Some(body.stream.clone()),
            first_offset: Some(body.first_offset),
            bytes: Some(4),
            sha256: Some(body.digest()),
        }),
    );
    let mut last = body;
    last.part = 3;
    last.first_offset += 4;
    last.complete = true;
    last.text.clear();
    publisher.send(last).await.expect("end");
    let mut pending = receiver.recv().await.expect("end");
    pending.prepare(&loss);
    assert_eq!(
        (pending.part.complete, loss.summary().downgraded),
        (false, 1)
    );
}

// C21 Guard. Keep the pre-BR-6.6 allocating predicate as an independent oracle.
#[test]
fn test_011_05_keyword_test_is_equivalent_and_allocation_free() {
    let mut texts = near_cap_texts();
    texts.extend(PROPERTY_TEXTS.iter().map(|s| s.to_string()));
    texts.push(format!(
        "{}hunter2 private_key=K\n{}",
        "x".repeat(3000),
        "y".repeat(5000)
    ));
    for key in SECRET_KEYWORDS {
        for mask in 0..1usize << key.len() {
            let word: String = key
                .chars()
                .enumerate()
                .map(|(i, c)| {
                    if mask & (1 << i) == 0 {
                        c
                    } else {
                        c.to_ascii_uppercase()
                    }
                })
                .collect();
            texts.push(format!("中文\u{1F980}{word}é\n-{word}-"));
        }
        for ascii in 0..=127u8 {
            texts.push(format!("{}{}", ascii as char, &key[1..]));
        }
        texts.push(format!("é{}\u{65C5}{}", &key[..2], &key[2..]));
    }
    for line in texts.iter().flat_map(|text| text.split_inclusive('\n')) {
        let lower = line.to_ascii_lowercase();
        let old = SECRET_KEYWORDS.iter().any(|needle| lower.contains(needle));
        assert_eq!(
            line_contains_secret(line),
            old,
            "line length {}",
            line.len()
        );
    }
}

// C22 New-interface, partner C14. For v2, use the same fixture grant as
// the reader; all other families use their transport's first family.
#[test]
fn test_027_01_compat_and_runtime_share_one_normaliser_constructor() {
    use crate::compat::{admission::testing, public};
    for family in &public::table().unwrap().families {
        let mode = public::mode_of(family.transport);
        let publisher = if family.id == "codex-app-server-v2" {
            crate::process::toolstream_c2a::v2().0
        } else {
            channel(mode, &testing::admitted(family.transport)).0
        };
        assert_eq!(
            publisher.authorization().granted().unwrap().family_id,
            family.id
        );
        let keys = public::reviewed_keys(&family.id).unwrap();
        let runtime = Normalizer::admitted(publisher.authorization());
        let offline = Normalizer::for_family(mode, keys.clone(), family, false);
        assert_eq!(
            family.reduced_output_reread,
            family.id == "codex-app-server-v2"
        );
        for n in [&runtime, &offline] {
            assert_eq!(n.hold, family.final_answer_hold.is_some());
            assert_eq!(n.rereads(), family.reduced_output_reread);
            assert!(Arc::ptr_eq(n.keys.as_ref().unwrap(), &keys));
        }
        if mode == Mode::CodexAppServer {
            let mut changed = family.clone();
            changed.reduced_output_reread = !family.reduced_output_reread;
            assert_eq!(
                Normalizer::for_family(mode, keys, &changed, true).rereads(),
                changed.reduced_output_reread
            );
        }
    }
}

/// Project one normalized usage part through `activity_view::project` using its serialized
/// `PublicUsage` JSON (the exact shape written to `events.payload_json`).
fn ctxuse_project_usage(
    role: &str,
    agent: &str,
    usage_json: Value,
) -> hoh_core::verification::activity_view::RoleActivity {
    use hoh_core::verification::activity_view::{BindingInput, FactInput, project};
    let view = project(
        &[BindingInput {
            role: role.to_owned(),
            role_epoch: 1,
            agent: Some(agent.to_owned()),
            session_id: None,
            resolved_model: None,
        }],
        &[],
        &[FactInput {
            seq: 1,
            kind: "public.activity".to_owned(),
            payload: json!({
                "role": role,
                "role_epoch": 1,
                "activity": "usage",
                "usage": usage_json,
            }),
            created_at: "2026-12-15T00:00:00Z".to_owned(),
            role: role.to_owned(),
            role_epoch: 1,
        }],
    );
    view.bindings.into_iter().next().expect("binding row")
}

fn ctxuse_codex_frame(
    total_input: u64,
    total_output: u64,
    last_input: u64,
    last_output: u64,
    last_total: u64,
    window: u64,
) -> Value {
    json!({
        "method": "thread/tokenUsage/updated",
        "params": {
            "threadId": "th-ctxuse",
            "turnId": "turn-ctxuse",
            "tokenUsage": {
                "total": {
                    "inputTokens": total_input,
                    "outputTokens": total_output,
                    "totalTokens": total_input + total_output,
                    "cachedInputTokens": 0,
                    "reasoningOutputTokens": 0,
                    "cacheWriteInputTokens": 0
                },
                "last": {
                    "inputTokens": last_input,
                    "outputTokens": last_output,
                    "totalTokens": last_total,
                    "cachedInputTokens": 0,
                    "reasoningOutputTokens": 0,
                    "cacheWriteInputTokens": 0
                },
                "modelContextWindow": window
            }
        }
    })
}

/// T11S2D5-R-105 (a): Codex app-server multi-step frame 13.
/// Accounting stays on `tokenUsage.total.inputTokens` (397490); `context_used` reads
/// `tokenUsage.last.totalTokens` (39714); `activity_view` projects 39714/258400 = 15% (not 153%).
#[test]
fn ctxuse_codex_app_server_multistep_uses_last_total_tokens_not_cumulative_input() {
    use hoh_core::verification::activity_view::ContextUse;
    let mut n = admitted(Mode::CodexAppServer, "0.177.3");
    let frame = ctxuse_codex_frame(397_490, 5_598, 39_045, 669, 39_714, 258_400);
    let parts = n.feed(&frame, 1);
    let u = parts
        .iter()
        .find(|p| p.activity.as_deref() == Some("usage"))
        .and_then(|p| p.usage.as_ref())
        .expect("codex usage part");
    assert_eq!(u.input_tokens, Some(397_490), "accounting unchanged");
    assert_eq!(u.context_limit, Some(258_400));
    let u_json = serde_json::to_value(u).expect("usage json");
    let row = ctxuse_project_usage("reviewer", "codex", u_json.clone());
    assert_eq!(
        (u_json.get("context_used"), row.context),
        (
            Some(&json!(39_714)),
            Some(ContextUse {
                used: 39_714,
                limit: 258_400,
                percent: 15,
            }),
        ),
        "Codex frame 13 must project 39714/258400 = 15%, not cumulative 153%: usage={u_json}"
    );
}

/// T11S2D5-R-105 (a2): Codex app-server frame 9 (total.inputTokens=252236 vs last.totalTokens=31506).
/// Today this produces 97% (which a naive <=100% cap would miss); true occupancy is 12%.
#[test]
fn ctxuse_codex_app_server_frame9_uses_last_total_tokens_12_pct_not_97_pct() {
    use hoh_core::verification::activity_view::ContextUse;
    let mut n = admitted(Mode::CodexAppServer, "0.177.3");
    let frame = ctxuse_codex_frame(252_236, 2_070, 31_424, 82, 31_506, 258_400);
    let parts = n.feed(&frame, 1);
    let u = parts
        .iter()
        .find(|p| p.activity.as_deref() == Some("usage"))
        .and_then(|p| p.usage.as_ref())
        .expect("codex usage part");
    assert_eq!(u.input_tokens, Some(252_236), "accounting unchanged");
    let u_json = serde_json::to_value(u).expect("usage json");
    let row = ctxuse_project_usage("reviewer", "codex", u_json.clone());
    assert_eq!(
        (u_json.get("context_used"), row.context),
        (
            Some(&json!(31_506)),
            Some(ContextUse {
                used: 31_506,
                limit: 258_400,
                percent: 12,
            }),
        ),
        "Codex frame 9 must project 31506/258400 = 12%, not cumulative 97%: usage={u_json}"
    );
}

/// T11S2D5-R-105 (a3) / dc-ctxuse A2 swap pair:
/// (1) Same cumulative with two different current values moves only occupancy (10% -> 20%).
/// (2) Same current with two different cumulatives moves only accounting; occupancy stays 12%.
#[test]
fn ctxuse_codex_app_server_swap_pair_decouples_occupancy_from_cumulative() {
    use hoh_core::verification::activity_view::ContextUse;
    let mut n1 = admitted(Mode::CodexAppServer, "0.177.3");
    let p_a = n1.feed(
        &ctxuse_codex_frame(300_000, 5_000, 25_000, 840, 25_840, 258_400),
        1,
    );
    let u_a = p_a.iter().find_map(|p| p.usage.as_ref()).expect("usage A");
    let p_b = n1.feed(
        &ctxuse_codex_frame(300_000, 5_000, 50_000, 1_680, 51_680, 258_400),
        2,
    );
    let u_b = p_b.iter().find_map(|p| p.usage.as_ref()).expect("usage B");
    // CTXUSE-R-105: hand accounting, not the other frame's product output.
    // input 300000, output 5000, total 300000+5000 = 305000.
    assert_eq!(u_a.input_tokens, Some(300_000));
    assert_eq!(u_a.output_tokens, Some(5_000));
    assert_eq!(u_a.total_tokens, Some(305_000));
    assert_eq!(u_b.input_tokens, Some(300_000));
    assert_eq!(u_b.output_tokens, Some(5_000));
    assert_eq!(u_b.total_tokens, Some(305_000));
    let row_a = ctxuse_project_usage("reviewer", "codex", serde_json::to_value(u_a).unwrap());
    let row_b = ctxuse_project_usage("reviewer", "codex", serde_json::to_value(u_b).unwrap());
    assert_eq!(
        (row_a.context, row_b.context),
        (
            Some(ContextUse {
                used: 25_840,
                limit: 258_400,
                percent: 10,
            }),
            Some(ContextUse {
                used: 51_680,
                limit: 258_400,
                percent: 20,
            }),
        ),
        "same cumulative with different current values must move occupancy only"
    );

    let mut n2 = admitted(Mode::CodexAppServer, "0.177.3");
    let p_c = n2.feed(
        &ctxuse_codex_frame(100_000, 1_000, 31_424, 82, 31_506, 258_400),
        1,
    );
    let u_c = p_c.iter().find_map(|p| p.usage.as_ref()).expect("usage C");
    let p_d = n2.feed(
        &ctxuse_codex_frame(397_490, 5_598, 31_424, 82, 31_506, 258_400),
        2,
    );
    let u_d = p_d.iter().find_map(|p| p.usage.as_ref()).expect("usage D");
    // Hand accounting: 100000+1000 = 101000, and 397490+5598 = 403088.
    assert_eq!(u_c.input_tokens, Some(100_000));
    assert_eq!(u_c.output_tokens, Some(1_000));
    assert_eq!(u_c.total_tokens, Some(101_000));
    assert_eq!(u_d.input_tokens, Some(397_490));
    assert_eq!(u_d.output_tokens, Some(5_598));
    assert_eq!(u_d.total_tokens, Some(403_088));
    let row_c = ctxuse_project_usage("reviewer", "codex", serde_json::to_value(u_c).unwrap());
    let row_d = ctxuse_project_usage("reviewer", "codex", serde_json::to_value(u_d).unwrap());
    let want = Some(ContextUse {
        used: 31_506,
        limit: 258_400,
        percent: 12,
    });
    assert_eq!(
        (row_c.context, row_d.context),
        (want.clone(), want),
        "same current with different cumulative values must leave occupancy unchanged"
    );
}

/// T11S2D5-R-105 (b): Codex exec `turn.completed` carries cumulative usage only ->
/// `context_used` is `None` (serialized as explicit `null`), `context` is `None` with
/// `reason: "missing_used"`.
#[test]
fn ctxuse_codex_exec_turn_completed_leaves_context_used_none_missing_used() {
    let mut n = admitted(Mode::CodexExec, "0.166.0");
    let frame = json!({
        "type": "turn.completed",
        "usage": {
            "input_tokens": 500_000,
            "cached_input_tokens": 0,
            "output_tokens": 1_000,
            "reasoning_output_tokens": 0,
            "cache_write_input_tokens": 0
        }
    });
    let parts = n.feed(&frame, 1);
    let u = parts
        .iter()
        .find(|p| p.activity.as_deref() == Some("usage"))
        .and_then(|p| p.usage.as_ref())
        .expect("codex exec usage part");
    assert_eq!(u.input_tokens, Some(500_000), "accounting unchanged");
    assert_eq!(u.context_limit, None);
    let u_json = serde_json::to_value(u).expect("usage json");
    let row = ctxuse_project_usage("developer", "codex", u_json.clone());
    assert_eq!(
        (
            u_json.as_object().and_then(|o| o.get("context_used")),
            row.context,
            row.context_unknown_reason.as_deref(),
        ),
        (Some(&Value::Null), None, Some("missing_used")),
        "Codex exec cumulative usage must report context_used=null and missing_used: usage={u_json}"
    );
}

/// T11S2D5-R-105 (c): Claude multi-step with duplicate `message.id`, sub-agent isolation
/// (`parent_tool_use_id` set with larger usage), and `system/compact_boundary` clearing.
#[test]
fn ctxuse_claude_multistep_dedup_subagent_and_compact_boundary() {
    use hoh_core::verification::activity_view::ContextUse;
    let mut n = admitted(Mode::Claude, "2.1.346");
    let frames = [
        // Main-loop step 1 (emitted twice with the same message.id): 2 + 20905 + 12001 = 32908
        json!({
            "type": "assistant",
            "uuid": "u-s1-a",
            "session_id": "sess-c1",
            "parent_tool_use_id": null,
            "message": {
                "id": "msg_step1",
                "model": "claude-opus-5-5",
                "role": "assistant",
                "type": "message",
                "content": [{"type": "text", "text": "step 1a"}],
                "usage": {
                    "input_tokens": 2,
                    "cache_creation_input_tokens": 20_905,
                    "cache_read_input_tokens": 12_001,
                    "output_tokens": 17
                }
            }
        }),
        json!({
            "type": "assistant",
            "uuid": "u-s1-b",
            "session_id": "sess-c1",
            "parent_tool_use_id": null,
            "message": {
                "id": "msg_step1",
                "model": "claude-opus-5-5",
                "role": "assistant",
                "type": "message",
                "content": [{"type": "tool_use", "id": "toolu_1", "name": "Read", "input": {"file_path": "a.rs"}}],
                "usage": {
                    "input_tokens": 2,
                    "cache_creation_input_tokens": 20_905,
                    "cache_read_input_tokens": 12_001,
                    "output_tokens": 17
                }
            }
        }),
        // Sub-agent assistant frame (parent_tool_use_id set) with much larger usage: must not set context_used
        json!({
            "type": "assistant",
            "uuid": "u-sub",
            "session_id": "sess-c1",
            "parent_tool_use_id": "toolu_1",
            "message": {
                "id": "msg_sub",
                "model": "claude-opus-5-5",
                "role": "assistant",
                "type": "message",
                "content": [{"type": "text", "text": "sub-agent"}],
                "usage": {
                    "input_tokens": 500,
                    "cache_creation_input_tokens": 100_000,
                    "cache_read_input_tokens": 200_000,
                    "output_tokens": 50
                }
            }
        }),
        // Main-loop step 2: 2 + 1337 + 39267 = 40606
        json!({
            "type": "assistant",
            "uuid": "u-s2",
            "session_id": "sess-c1",
            "parent_tool_use_id": null,
            "message": {
                "id": "msg_step2",
                "model": "claude-opus-5-5",
                "role": "assistant",
                "type": "message",
                "content": [{"type": "text", "text": "done"}],
                "usage": {
                    "input_tokens": 2,
                    "cache_creation_input_tokens": 1_337,
                    "cache_read_input_tokens": 39_267,
                    "output_tokens": 527
                }
            }
        }),
        // Result carries cumulative usage (10 / 28603 / 156300) and modelUsage contextWindow=1000000
        json!({
            "type": "result",
            "subtype": "success",
            "uuid": "u-res",
            "session_id": "sess-c1",
            "is_error": false,
            "usage": {
                "input_tokens": 10,
                "cache_creation_input_tokens": 28_603,
                "cache_read_input_tokens": 156_300,
                "output_tokens": 4_254
            },
            "total_cost_usd": 0.42,
            "modelUsage": {
                "claude-opus-5-5": {
                    "canonicalModel": "claude-opus-5-5",
                    "contextWindow": 1_000_000
                }
            }
        }),
    ];
    let mut parts = Vec::new();
    for (i, frame) in frames.iter().enumerate() {
        parts.extend(n.feed(frame, i as u64 + 1));
    }
    let u = parts
        .iter()
        .find(|p| p.activity.as_deref() == Some("usage"))
        .and_then(|p| p.usage.as_ref())
        .expect("claude usage part");
    assert_eq!(u.input_tokens, Some(10), "accounting unchanged");
    assert_eq!(u.output_tokens, Some(4_254));
    assert_eq!(u.context_limit, Some(1_000_000));
    let u_json = serde_json::to_value(u).expect("usage json");
    let row = ctxuse_project_usage("developer", "claude", u_json.clone());
    assert_eq!(
        (u_json.get("context_used"), row.context),
        (
            Some(&json!(40_606)),
            Some(ContextUse {
                used: 40_606,
                limit: 1_000_000,
                percent: 4,
            }),
        ),
        "Claude must project latest main-loop 40606/1000000 = 4%, not 10/1000000 = 0%: usage={u_json}"
    );

    // Compact boundary clears tracked main-loop context_used before result.
    let mut nc = admitted(Mode::Claude, "2.1.346");
    let compact_frames = [
        json!({
            "type": "assistant",
            "uuid": "u-pre",
            "session_id": "sess-c2",
            "parent_tool_use_id": null,
            "message": {
                "id": "msg_pre",
                "model": "claude-opus-5-5",
                "role": "assistant",
                "type": "message",
                "content": [{"type": "text", "text": "before compact"}],
                "usage": {
                    "input_tokens": 2,
                    "cache_creation_input_tokens": 20_905,
                    "cache_read_input_tokens": 12_001,
                    "output_tokens": 17
                }
            }
        }),
        json!({
            "type": "system",
            "subtype": "compact_boundary",
            "uuid": "u-cb",
            "session_id": "sess-c2"
        }),
        json!({
            "type": "result",
            "subtype": "success",
            "uuid": "u-res-c",
            "session_id": "sess-c2",
            "is_error": false,
            "usage": {
                "input_tokens": 2,
                "cache_creation_input_tokens": 20_905,
                "cache_read_input_tokens": 12_001,
                "output_tokens": 20
            },
            "total_cost_usd": 0.05,
            "modelUsage": {
                "claude-opus-5-5": {
                    "canonicalModel": "claude-opus-5-5",
                    "contextWindow": 1_000_000
                }
            }
        }),
    ];
    let mut c_parts = Vec::new();
    for (i, frame) in compact_frames.iter().enumerate() {
        c_parts.extend(nc.feed(frame, i as u64 + 1));
    }
    let cu = c_parts
        .iter()
        .find(|p| p.activity.as_deref() == Some("usage"))
        .and_then(|p| p.usage.as_ref())
        .expect("claude post-compact usage part");
    let cu_json = serde_json::to_value(cu).expect("usage json");
    let c_row = ctxuse_project_usage("developer", "claude", cu_json.clone());
    assert_eq!(
        (
            cu_json.as_object().and_then(|o| o.get("context_used")),
            c_row.context,
            c_row.context_unknown_reason.as_deref(),
        ),
        (Some(&Value::Null), None, Some("missing_used")),
        "Claude compact_boundary before result must clear context_used to null: usage={cu_json}"
    );
}

/// T11S2D5-R-105 (d): Pi `message_end` assistant uses `usage.totalTokens` (67915, not uncached
/// `input` 780), and a following `stopReason: "aborted"` all-zero frame emits `context_used: None`
/// (never 0%).
#[test]
fn ctxuse_pi_cached_step_total_tokens_and_aborted_zero_is_none() {
    let mut n = admitted(Mode::Pi, "1.10.0");
    let valid_frame = json!({
        "type": "message_end",
        "message": {
            "role": "assistant",
            "responseId": "resp-qa-1",
            "content": [{"type": "text", "text": "checked"}],
            "model": "glm-5.4",
            "stopReason": "stop",
            "usage": {
                "input": 780,
                "cacheRead": 65_600,
                "cacheWrite": 0,
                "output": 1_535,
                "totalTokens": 67_915,
                "cost": {"total": 0.05}
            },
            "timestamp": 1
        }
    });
    let parts_valid = n.feed(&valid_frame, 1);
    let u_valid = parts_valid
        .iter()
        .find(|p| p.activity.as_deref() == Some("usage"))
        .and_then(|p| p.usage.as_ref())
        .expect("pi valid usage part");
    assert_eq!(u_valid.input_tokens, Some(780), "accounting unchanged");
    assert_eq!(u_valid.total_tokens, Some(67_915));
    assert_eq!(u_valid.context_limit, None);
    let u_valid_json = serde_json::to_value(u_valid).expect("usage json");
    assert_eq!(
        u_valid_json.get("context_used"),
        Some(&json!(67_915)),
        "Pi cached step must map context_used to totalTokens=67915: usage={u_valid_json}"
    );

    let aborted_frame = json!({
        "type": "message_end",
        "message": {
            "role": "assistant",
            "responseId": "resp-qa-aborted",
            "content": [],
            "model": "glm-5.4",
            "stopReason": "aborted",
            "usage": {
                "input": 0,
                "cacheRead": 0,
                "cacheWrite": 0,
                "output": 0,
                "totalTokens": 0,
                "cost": {"total": 0.0}
            },
            "timestamp": 2
        }
    });
    let parts_aborted = n.feed(&aborted_frame, 2);
    let u_aborted = parts_aborted
        .iter()
        .find(|p| p.activity.as_deref() == Some("usage"))
        .and_then(|p| p.usage.as_ref())
        .expect("pi aborted usage part");
    let mut u_aborted_json = serde_json::to_value(u_aborted).expect("usage json");
    assert_eq!(
        u_aborted_json
            .as_object()
            .and_then(|o| o.get("context_used")),
        Some(&Value::Null),
        "Pi aborted all-zero frame must map context_used to explicit null, never 0: usage={u_aborted_json}"
    );
    // Even if a context_limit were present, an aborted frame must project null/missing_used, never 0%.
    u_aborted_json["context_limit"] = json!(1_000_000);
    let aborted_row = ctxuse_project_usage("qa", "pi", u_aborted_json);
    assert_eq!(
        aborted_row.context, None,
        "aborted frame must never project 0%"
    );
    assert_eq!(
        aborted_row.context_unknown_reason.as_deref(),
        Some("missing_used")
    );
}

/// T11S2D5-R-105 / C4 historical replay: recorded streams of every family replay to the new
/// hand-derived `context_used` values while keeping accounting fields unchanged.
#[test]
fn ctxuse_historical_replay_of_recorded_streams_maps_context_used_per_family() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let replay = |mode: Mode, version: &str, rel: &str| -> Vec<PublicUsage> {
        let mut n = admitted(mode, version);
        let text = std::fs::read_to_string(format!("{root}/{rel}")).expect(rel);
        let mut out = Vec::new();
        for (i, line) in text.lines().filter(|l| !l.trim().is_empty()).enumerate() {
            let frame: Value = serde_json::from_str(line).expect("json frame");
            for p in n.feed(&frame, i as u64 + 1) {
                if p.activity.as_deref() == Some("usage")
                    && let Some(u) = p.usage
                {
                    out.push(u);
                }
            }
        }
        out
    };

    // Claude 2.1.346 read-file-success: latest main-loop assistant = 2 + 135 + 25016 = 25153, limit = 1_000_000 (2%).
    let claude = replay(
        Mode::Claude,
        "2.1.346",
        "tests/fixtures/protocol/claude/2.1.346/read-file-success/stdout.jsonl",
    );
    assert_eq!(claude.len(), 1);
    assert_eq!(claude[0].input_tokens, Some(4));
    assert_eq!(claude[0].context_used, Some(25_153));
    assert_eq!(claude[0].context_limit, Some(1_000_000));

    // Codex App Server 0.177.3: two updates: last.totalTokens = 14867, 14974 (while total.inputTokens = 14817, 29764).
    let codex = replay(
        Mode::CodexAppServer,
        "0.177.3",
        "tests/fixtures/protocol/codex/0.177.3/app-server-read-file-success/stdout.jsonl",
    );
    assert_eq!(codex.len(), 2);
    assert_eq!(
        (
            codex[0].input_tokens,
            codex[0].context_used,
            codex[0].context_limit
        ),
        (Some(14_817), Some(14_867), Some(258_400))
    );
    assert_eq!(
        (
            codex[1].input_tokens,
            codex[1].context_used,
            codex[1].context_limit
        ),
        (Some(29_764), Some(14_974), Some(258_400))
    );

    // Pi 1.10.0: two assistant ends: totalTokens = 1529, 1693 (while uncached input = 1209, 1435), limit = None.
    let pi = replay(
        Mode::Pi,
        "1.10.0",
        "tests/fixtures/protocol/pi/1.10.0/rpc-read-file-success/stdout.jsonl",
    );
    assert_eq!(pi.len(), 2);
    assert_eq!(
        (pi[0].input_tokens, pi[0].context_used, pi[0].context_limit),
        (Some(1_209), Some(1_529), None)
    );
    assert_eq!(
        (pi[1].input_tokens, pi[1].context_used, pi[1].context_limit),
        (Some(1_435), Some(1_693), None)
    );

    // Codex Exec 0.166.0: cumulative accounting only -> context_used None, context_limit None.
    let exec = replay(
        Mode::CodexExec,
        "0.166.0",
        "tests/fixtures/protocol/codex/0.166.0/exec/stdout.jsonl",
    );
    assert_eq!(exec.len(), 1);
    assert_eq!(
        (
            exec[0].input_tokens,
            exec[0].context_used,
            exec[0].context_limit
        ),
        (Some(14_634), None, None)
    );
}

/// T11S2D5-R-105 / C1, C3, Amendment 2 STOP-05 edge cases:
/// - legacy PublicUsage JSON without `context_used` deserializes cleanly to `None`;
/// - Claude session mismatch discards the sample;
/// - Claude model mismatch nulls `context_limit`;
/// - Pi `stopReason: "error"` and `totalTokens: 0` produce `context_used: None`.
#[test]
fn ctxuse_edge_cases_legacy_serde_claude_session_model_and_pi_error_zero() {
    let legacy: PublicUsage = serde_json::from_value(json!({
        "input_tokens": 397_490,
        "output_tokens": 5_598,
        "total_tokens": 403_088,
        "cost_usd": null,
        "context_limit": 258_400
    }))
    .expect("legacy PublicUsage must deserialize");
    assert_eq!(legacy.input_tokens, Some(397_490));
    assert_eq!(legacy.context_used, None);
    assert_eq!(legacy.context_limit, Some(258_400));

    // Claude session_id mismatch: assistant from sess-other must not feed result of sess-main.
    let mut ns = admitted(Mode::Claude, "2.1.346");
    ns.feed(
        &json!({
            "type": "assistant",
            "uuid": "u-sid-a",
            "session_id": "sess-other",
            "parent_tool_use_id": null,
            "message": {
                "id": "msg_sid_a",
                "model": "claude-opus-5-5",
                "content": [{"type": "text", "text": "x"}],
                "usage": {"input_tokens": 100, "cache_creation_input_tokens": 200, "cache_read_input_tokens": 300}
            }
        }),
        1,
    );
    let ps = ns.feed(
        &json!({
            "type": "result",
            "subtype": "success",
            "uuid": "u-sid-r",
            "session_id": "sess-main",
            "is_error": false,
            "usage": {"input_tokens": 100, "output_tokens": 10},
            "modelUsage": {"claude-opus-5-5": {"canonicalModel": "claude-opus-5-5", "contextWindow": 1_000_000}}
        }),
        2,
    );
    let us = ps.iter().find_map(|p| p.usage.as_ref()).expect("usage");
    assert_eq!(us.context_used, None, "session mismatch discards sample");

    // Claude model mismatch: sample from claude-sonnet-4 vs single-model modelUsage claude-opus-5-5 -> limit None.
    let mut nm = admitted(Mode::Claude, "2.1.346");
    nm.feed(
        &json!({
            "type": "assistant",
            "uuid": "u-mod-a",
            "session_id": "sess-m",
            "parent_tool_use_id": null,
            "message": {
                "id": "msg_mod_a",
                "model": "claude-sonnet-4",
                "content": [{"type": "text", "text": "x"}],
                "usage": {"input_tokens": 50, "cache_creation_input_tokens": 50, "cache_read_input_tokens": 100}
            }
        }),
        1,
    );
    let pm = nm.feed(
        &json!({
            "type": "result",
            "subtype": "success",
            "uuid": "u-mod-r",
            "session_id": "sess-m",
            "is_error": false,
            "usage": {"input_tokens": 50, "output_tokens": 10},
            "modelUsage": {"claude-opus-5-5": {"canonicalModel": "claude-opus-5-5", "contextWindow": 1_000_000}}
        }),
        2,
    );
    let um = pm.iter().find_map(|p| p.usage.as_ref()).expect("usage");
    assert_eq!(um.context_used, Some(200));
    assert_eq!(
        um.context_limit, None,
        "model mismatch must null context_limit"
    );

    // Pi stopReason="error" even with positive totalTokens -> context_used None; stopReason="stop" with totalTokens=0 -> None.
    let mut np = admitted(Mode::Pi, "1.10.0");
    let pe = np.feed(
        &json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "responseId": "resp-err",
                "content": [],
                "model": "glm-5.4",
                "stopReason": "error",
                "usage": {"input": 10, "output": 5, "totalTokens": 15, "cost": {"total": 0.0}}
            }
        }),
        1,
    );
    assert_eq!(
        pe.iter()
            .find_map(|p| p.usage.as_ref())
            .unwrap()
            .context_used,
        None,
        "Pi stopReason=error must emit context_used None"
    );
    let pz = np.feed(
        &json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "responseId": "resp-zero",
                "content": [],
                "model": "glm-5.4",
                "stopReason": "stop",
                "usage": {"input": 0, "output": 0, "totalTokens": 0, "cost": {"total": 0.0}}
            }
        }),
        2,
    );
    assert_eq!(
        pz.iter()
            .find_map(|p| p.usage.as_ref())
            .unwrap()
            .context_used,
        None,
        "Pi totalTokens=0 must emit context_used None"
    );
}

/// T11S2D5-R-105 / C3: a sub-agent assistant frame arriving *after* the last main-loop step
/// (right before `result`) must never overwrite the main-loop `context_used` sample.
#[test]
fn ctxuse_claude_trailing_subagent_frame_does_not_overwrite_context_used() {
    let mut n = admitted(Mode::Claude, "2.1.346");
    let frames = [
        json!({
            "type": "assistant",
            "uuid": "u-main-last",
            "session_id": "sess-subtail",
            "parent_tool_use_id": null,
            "message": {
                "id": "msg_main_last",
                "model": "claude-opus-5-5",
                "content": [{"type": "text", "text": "main"}],
                "usage": {
                    "input_tokens": 2,
                    "cache_creation_input_tokens": 1_337,
                    "cache_read_input_tokens": 39_267,
                    "output_tokens": 10
                }
            }
        }),
        json!({
            "type": "assistant",
            "uuid": "u-sub-tail",
            "session_id": "sess-subtail",
            "parent_tool_use_id": "toolu_sub_tail",
            "message": {
                "id": "msg_sub_tail",
                "model": "claude-opus-5-5",
                "content": [{"type": "text", "text": "sub"}],
                "usage": {
                    "input_tokens": 500,
                    "cache_creation_input_tokens": 100_000,
                    "cache_read_input_tokens": 200_000,
                    "output_tokens": 50
                }
            }
        }),
        json!({
            "type": "result",
            "subtype": "success",
            "uuid": "u-subtail-res",
            "session_id": "sess-subtail",
            "is_error": false,
            "usage": {"input_tokens": 10, "output_tokens": 60},
            "modelUsage": {
                "claude-opus-5-5": {
                    "canonicalModel": "claude-opus-5-5",
                    "contextWindow": 1_000_000
                }
            }
        }),
    ];
    let mut parts = Vec::new();
    for (i, frame) in frames.iter().enumerate() {
        parts.extend(n.feed(frame, i as u64 + 1));
    }
    let u = parts
        .iter()
        .find(|p| p.activity.as_deref() == Some("usage"))
        .and_then(|p| p.usage.as_ref())
        .expect("usage part");
    assert_eq!(
        u.context_used,
        Some(40_606),
        "trailing sub-agent frame must not overwrite main-loop context_used"
    );
}

/// Hand constants for CTXUSE-R-100 / R-104 / R-107. Never computed by the product:
/// A = 2+3+35 = 40, B = 2+3+65 = 70, C = 2+3+90 = 95, window = 100.
fn ctxuse_fix1_init(uuid: &str, session: &str) -> Value {
    json!({
        "type": "system",
        "subtype": "init",
        "uuid": uuid,
        "session_id": session
    })
}

fn ctxuse_fix1_assistant(
    uuid: &str,
    session: &str,
    msg_id: &str,
    cache_read: u64,
    parent_null: bool,
) -> Value {
    let mut frame = json!({
        "type": "assistant",
        "uuid": uuid,
        "session_id": session,
        "message": {
            "id": msg_id,
            "model": "claude-opus-5-5",
            "role": "assistant",
            "type": "message",
            "content": [{"type": "text", "text": "x"}],
            "usage": {
                "input_tokens": 2,
                "cache_creation_input_tokens": 3,
                "cache_read_input_tokens": cache_read,
                "output_tokens": 1
            }
        }
    });
    if parent_null {
        frame["parent_tool_use_id"] = Value::Null;
    }
    frame
}

fn ctxuse_fix1_compact(uuid: &str, session: &str) -> Value {
    json!({
        "type": "system",
        "subtype": "compact_boundary",
        "uuid": uuid,
        "session_id": session
    })
}

fn ctxuse_fix1_result(uuid: &str, session: Option<&str>, window: u64) -> Value {
    let mut frame = json!({
        "type": "result",
        "subtype": "success",
        "uuid": uuid,
        "is_error": false,
        "usage": {"input_tokens": 9, "output_tokens": 1},
        "modelUsage": {
            "claude-opus-5-5": {"canonicalModel": "claude-opus-5-5", "contextWindow": window}
        }
    });
    if let Some(session) = session {
        frame["session_id"] = json!(session);
    }
    frame
}

fn ctxuse_fix1_context(frames: &[Value]) -> Option<u64> {
    let mut n = admitted(Mode::Claude, "2.1.346");
    let mut last = None;
    for (i, frame) in frames.iter().enumerate() {
        for part in n.feed(frame, i as u64 + 1) {
            if part.activity.as_deref() == Some("usage") {
                last = part.usage.and_then(|u| u.context_used);
            }
        }
    }
    last
}

/// CTXUSE-R-100 order 1: A, then compaction, then A' (same message id, new uuid) is unknown.
/// A replay must not become the sample after the boundary.
#[test]
fn ctxuse_r100_replay_after_compact_is_unknown() {
    let session = "sess-r100";
    let got = ctxuse_fix1_context(&[
        ctxuse_fix1_init("u-r100-init", session),
        ctxuse_fix1_assistant("u-r100-a", session, "msg-a", 35, true),
        ctxuse_fix1_compact("u-r100-c", session),
        ctxuse_fix1_assistant("u-r100-a2", session, "msg-a", 35, true),
        ctxuse_fix1_result("u-r100-r", Some(session), 100),
    ]);
    assert_eq!(
        got, None,
        "A then compaction then A' must stay unknown, not resurrect 40"
    );
}

/// CTXUSE-R-100 order 2: A, compaction, B, then A' keeps B. Hand: B = 2+3+65 = 70.
#[test]
fn ctxuse_r100_later_message_survives_replay_of_earlier_id() {
    let session = "sess-r100";
    let got = ctxuse_fix1_context(&[
        ctxuse_fix1_init("u-r100b-init", session),
        ctxuse_fix1_assistant("u-r100b-a", session, "msg-a", 35, true),
        ctxuse_fix1_compact("u-r100b-c", session),
        ctxuse_fix1_assistant("u-r100b-b", session, "msg-b", 65, true),
        ctxuse_fix1_assistant("u-r100b-a2", session, "msg-a", 35, true),
        ctxuse_fix1_result("u-r100b-r", Some(session), 100),
    ]);
    assert_eq!(
        got,
        Some(70),
        "post-boundary B must stay 70 when A' is replayed"
    );
}

/// CTXUSE-R-100 order 3: A, B, A' without a boundary keeps B (already the pre-boundary rule).
#[test]
fn ctxuse_r100_replay_without_compact_keeps_later_message() {
    let session = "sess-r100";
    let got = ctxuse_fix1_context(&[
        ctxuse_fix1_init("u-r100c-init", session),
        ctxuse_fix1_assistant("u-r100c-a", session, "msg-a", 35, true),
        ctxuse_fix1_assistant("u-r100c-b", session, "msg-b", 65, true),
        ctxuse_fix1_assistant("u-r100c-a2", session, "msg-a", 35, true),
        ctxuse_fix1_result("u-r100c-r", Some(session), 100),
    ]);
    assert_eq!(
        got,
        Some(70),
        "A then B then A' without compaction stays 70"
    );
}

/// CTXUSE-R-100 legal post-boundary call: a new message id after compaction is the sample.
/// Hand: C = 2+3+90 = 95.
#[test]
fn ctxuse_r100_new_message_after_compact_is_sampled() {
    let session = "sess-r100";
    let got = ctxuse_fix1_context(&[
        ctxuse_fix1_init("u-r100d-init", session),
        ctxuse_fix1_assistant("u-r100d-a", session, "msg-a", 35, true),
        ctxuse_fix1_compact("u-r100d-c", session),
        ctxuse_fix1_assistant("u-r100d-cmsg", session, "msg-c", 90, true),
        ctxuse_fix1_result("u-r100d-r", Some(session), 100),
    ]);
    assert_eq!(got, Some(95), "a new message id after compaction is 95");
}

/// CTXUSE-R-104: init session A conflicts with assistant session B when result has no session.
/// Hand sample would be 2+3+35 = 40; a missing result side must not waive the init conflict.
#[test]
fn ctxuse_r104_init_conflicts_when_result_session_is_missing() {
    let got = ctxuse_fix1_context(&[
        ctxuse_fix1_init("u-r104-init", "sess-init"),
        ctxuse_fix1_assistant("u-r104-a", "sess-asst", "msg-r104", 35, true),
        ctxuse_fix1_result("u-r104-r", None, 100),
    ]);
    assert_eq!(
        got, None,
        "init sess-init vs assistant sess-asst is a conflict even with no result session"
    );
}

/// CTXUSE-R-104: result session equal to the assistant does not waive a conflict with init.
#[test]
fn ctxuse_r104_init_conflicts_when_result_matches_assistant() {
    let got = ctxuse_fix1_context(&[
        ctxuse_fix1_init("u-r104b-init", "sess-init"),
        ctxuse_fix1_assistant("u-r104b-a", "sess-asst", "msg-r104b", 35, true),
        ctxuse_fix1_result("u-r104b-r", Some("sess-asst"), 100),
    ]);
    assert_eq!(
        got, None,
        "init sess-init vs assistant and result sess-asst is still a conflict"
    );
}

/// CTXUSE-R-104 lock: a missing result side does not invent a conflict when init agrees.
#[test]
fn ctxuse_r104_missing_result_session_keeps_an_agreeing_init() {
    let got = ctxuse_fix1_context(&[
        ctxuse_fix1_init("u-r104c-init", "sess-ok"),
        ctxuse_fix1_assistant("u-r104c-a", "sess-ok", "msg-r104c", 35, true),
        ctxuse_fix1_result("u-r104c-r", None, 100),
    ]);
    assert_eq!(
        got,
        Some(40),
        "agreeing init with no result session stays 40"
    );
}

/// CTXUSE-R-104: two init frames that disagree make the sample unknown.
#[test]
fn ctxuse_r104_disagreeing_inits_are_unknown() {
    let got = ctxuse_fix1_context(&[
        ctxuse_fix1_init("u-r104d-init1", "sess-one"),
        ctxuse_fix1_init("u-r104d-init2", "sess-two"),
        ctxuse_fix1_assistant("u-r104d-a", "sess-one", "msg-r104d", 35, true),
        ctxuse_fix1_result("u-r104d-r", Some("sess-one"), 100),
    ]);
    assert_eq!(
        got, None,
        "two disagreeing init sessions must drop the sample"
    );
}

/// CTXUSE-R-104 lock: a missing init does not invent a conflict, and a repeated init does not either.
#[test]
fn ctxuse_r104_missing_or_repeated_init_does_not_invent_a_conflict() {
    let missing = ctxuse_fix1_context(&[
        ctxuse_fix1_assistant("u-r104e-a", "sess-ok", "msg-r104e", 35, true),
        ctxuse_fix1_result("u-r104e-r", Some("sess-ok"), 100),
    ]);
    assert_eq!(
        missing,
        Some(40),
        "no init and agreeing assistant/result stays 40"
    );
    let repeated = ctxuse_fix1_context(&[
        ctxuse_fix1_init("u-r104f-init1", "sess-ok"),
        ctxuse_fix1_init("u-r104f-init2", "sess-ok"),
        ctxuse_fix1_assistant("u-r104f-a", "sess-ok", "msg-r104f", 35, true),
        ctxuse_fix1_result("u-r104f-r", Some("sess-ok"), 100),
    ]);
    assert_eq!(repeated, Some(40), "the same init twice is not a conflict");
}

/// CTXUSE-R-107: 2+3+u64::MAX does not fit. The sample is unknown, never u64::MAX.
#[test]
fn ctxuse_r107_overflow_is_unknown_not_saturated() {
    let session = "sess-r107";
    let mut assistant = ctxuse_fix1_assistant("u-r107-a", session, "msg-r107", 0, true);
    assistant["message"]["usage"]["cache_read_input_tokens"] = json!(u64::MAX);
    let got = ctxuse_fix1_context(&[
        ctxuse_fix1_init("u-r107-init", session),
        assistant,
        ctxuse_fix1_result("u-r107-r", Some(session), 100),
    ]);
    assert_eq!(
        got, None,
        "a sum that does not fit must not publish u64::MAX"
    );
}

/// CTXUSE-R-107: an absent cache_read is not zero. 2+3+0 = 5 would be the zero-fill.
#[test]
fn ctxuse_r107_missing_cache_read_is_unknown() {
    let session = "sess-r107b";
    let mut assistant = ctxuse_fix1_assistant("u-r107b-a", session, "msg-r107b", 0, true);
    assistant["message"]["usage"]
        .as_object_mut()
        .expect("usage")
        .remove("cache_read_input_tokens");
    let got = ctxuse_fix1_context(&[
        ctxuse_fix1_init("u-r107b-init", session),
        assistant,
        ctxuse_fix1_result("u-r107b-r", Some(session), 100),
    ]);
    assert_eq!(got, None, "absent cache_read must not zero-fill to 5");
}

/// CTXUSE-R-107: a missing parent_tool_use_id key is not JSON null, so it is not a main-loop sample.
/// Hand if it were wrongly accepted: 2+3+35 = 40.
#[test]
fn ctxuse_r107_missing_parent_key_is_not_a_main_loop_sample() {
    let session = "sess-r107c";
    let assistant = ctxuse_fix1_assistant("u-r107c-a", session, "msg-r107c", 35, false);
    assert!(assistant.get("parent_tool_use_id").is_none());
    let got = ctxuse_fix1_context(&[
        ctxuse_fix1_init("u-r107c-init", session),
        assistant,
        ctxuse_fix1_result("u-r107c-r", Some(session), 100),
    ]);
    assert_eq!(got, None, "absent parent_tool_use_id must not publish 40");
}

/// CTXUSE-R-107 lock: an explicit zero is a real zero. Hand: 2+3+0 = 5.
#[test]
fn ctxuse_r107_explicit_zero_cache_read_is_summed() {
    let session = "sess-r107d";
    let got = ctxuse_fix1_context(&[
        ctxuse_fix1_init("u-r107d-init", session),
        ctxuse_fix1_assistant("u-r107d-a", session, "msg-r107d", 0, true),
        ctxuse_fix1_result("u-r107d-r", Some(session), 100),
    ]);
    assert_eq!(got, Some(5), "explicit cache_read 0 sums to 5");
}

/// CTXUSE-R-107: the first block that has input_tokens consumes the id even when a cache field
/// is absent, so a later block of that id cannot repair it into a sample.
#[test]
fn ctxuse_r107_later_block_cannot_repair_a_missing_field() {
    let session = "sess-r107e";
    let mut broken = ctxuse_fix1_assistant("u-r107e-a", session, "msg-repair", 0, true);
    broken["message"]["usage"]
        .as_object_mut()
        .expect("usage")
        .remove("cache_read_input_tokens");
    let repaired = ctxuse_fix1_assistant("u-r107e-a2", session, "msg-repair", 35, true);
    let got = ctxuse_fix1_context(&[
        ctxuse_fix1_init("u-r107e-init", session),
        broken,
        repaired,
        ctxuse_fix1_result("u-r107e-r", Some(session), 100),
    ]);
    assert_eq!(
        got, None,
        "a later block must not repair an id already seen"
    );
}

/// CTXUSE-R-107: a frame with the parent key absent does not consume the id. A later frame with
/// explicit null and the same id is the sample. Hand: 2+3+65 = 70, not the earlier 2+3+35 = 40.
#[test]
fn ctxuse_r107_missing_parent_does_not_consume_the_message_id() {
    let session = "sess-r107f";
    let absent = ctxuse_fix1_assistant("u-r107f-a", session, "msg-parent", 35, false);
    let main = ctxuse_fix1_assistant("u-r107f-b", session, "msg-parent", 65, true);
    let got = ctxuse_fix1_context(&[
        ctxuse_fix1_init("u-r107f-init", session),
        absent,
        main,
        ctxuse_fix1_result("u-r107f-r", Some(session), 100),
    ]);
    assert_eq!(
        got,
        Some(70),
        "the later explicit-null frame is the sample, 70"
    );
}

// DC-CTXUSE Amendment 5 E1 and E2. Hand constants, written down from the frames below and never computed by the product:
//   X = 7 + 11 + 23 = 41    Y = 7 + 11 + 55 = 73    Z = 7 + 11 + 46 = 64
// The window is 100, so a known value v reads v%. The result's accounting is input 241, output 17, cost 0.625 in every
// case: no accounting number equals a context value. The own session is `s`, the foreign one `t`.

const E1_X: u64 = 23;
const E1_Y: u64 = 55;
const E1_Z: u64 = 46;

/// One content block of the main-loop message `id` in `session`: input 7, cache creation 11, `read` from the cache.
fn ctxuse_e1_block(uuid: &str, session: &str, id: &str, read: u64) -> Value {
    json!({
        "type": "assistant",
        "uuid": uuid,
        "session_id": session,
        "parent_tool_use_id": null,
        "message": {
            "id": id,
            "model": "claude-opus-5-5",
            "content": [{"type": "text", "text": "m"}],
            "usage": {
                "input_tokens": 7,
                "cache_creation_input_tokens": 11,
                "cache_read_input_tokens": read,
                "output_tokens": 2
            }
        }
    })
}

/// `block` without the member `key` of its `message.usage`.
fn ctxuse_e1_without(mut block: Value, key: &str) -> Value {
    block["message"]["usage"]
        .as_object_mut()
        .expect("usage")
        .remove(key)
        .expect("the member was there");
    block
}

/// `block` without its whole `message.usage`.
fn ctxuse_e1_without_usage(mut block: Value) -> Value {
    block["message"]
        .as_object_mut()
        .expect("message")
        .remove("usage")
        .expect("the usage was there");
    block
}

fn ctxuse_e1_init() -> Value {
    json!({"type": "system", "subtype": "init", "uuid": "init", "session_id": "s"})
}

fn ctxuse_e1_boundary() -> Value {
    json!({"type": "system", "subtype": "compact_boundary", "uuid": "boundary", "session_id": "s"})
}

fn ctxuse_e1_result(session: Option<&str>) -> Value {
    let mut frame = json!({
        "type": "result",
        "subtype": "success",
        "uuid": "end",
        "is_error": false,
        "usage": {"input_tokens": 241, "output_tokens": 17},
        "total_cost_usd": 0.625,
        "modelUsage": {"claude-opus-5-5": {"contextWindow": 100}}
    });
    if let Some(session) = session {
        frame["session_id"] = json!(session);
    }
    frame
}

/// The persisted usage (the whole payload) and the projected context and reason of `frames`' only `result`.
/// `want` is the hand value: known reads `want`% with no reason, unknown reads null with the reason `missing_used`.
fn ctxuse_e1_check(frames: &[Value], want: Option<u64>, why: &str) {
    use hoh_core::verification::activity_view::ContextUse;
    let mut n = admitted(Mode::Claude, "2.1.346");
    let usages: Vec<Value> = frames
        .iter()
        .enumerate()
        .flat_map(|(i, frame)| n.feed(frame, i as u64))
        .filter_map(|part| part.usage)
        .map(|usage| serde_json::to_value(usage).expect("usage JSON"))
        .collect();
    assert_eq!(usages.len(), 1, "{why}: one result, one usage");
    let row = ctxuse_project_usage("developer", "claude", usages[0].clone());
    assert_eq!(
        (
            usages[0].clone(),
            row.context,
            row.context_unknown_reason.as_deref(),
        ),
        (
            json!({
                "input_tokens": 241,
                "output_tokens": 17,
                "total_tokens": null,
                "cost_usd": 0.625,
                "context_used": want,
                "context_limit": 100
            }),
            want.map(|used| ContextUse {
                used,
                limit: 100,
                percent: used,
            }),
            want.is_none().then_some("missing_used"),
        ),
        "{why}"
    );
}

/// CTXUSE-R-200: X's block without `input_tokens` appeared before the boundary, so X' after it is no new message.
/// probe.log `incomplete_pre`: unknown, never 41.
#[test]
fn ctxuse_e1_r200_incomplete_message_replayed_after_compaction_is_unknown() {
    ctxuse_e1_check(
        &[
            ctxuse_e1_init(),
            ctxuse_e1_without(ctxuse_e1_block("x1", "s", "X", E1_X), "input_tokens"),
            ctxuse_e1_boundary(),
            ctxuse_e1_block("x2", "s", "X", E1_X),
            ctxuse_e1_result(Some("s")),
        ],
        None,
        "X appeared before the boundary without input_tokens; X' must not become 41",
    );
}

/// CTXUSE-R-200: Y is the only new message after the boundary. probe.log `incomplete_pre_new`: Y = 73, never X' = 41.
#[test]
fn ctxuse_e1_r200_incomplete_message_replayed_after_a_new_one_keeps_the_new_one() {
    ctxuse_e1_check(
        &[
            ctxuse_e1_init(),
            ctxuse_e1_without(ctxuse_e1_block("x1", "s", "X", E1_X), "input_tokens"),
            ctxuse_e1_boundary(),
            ctxuse_e1_block("y1", "s", "Y", E1_Y),
            ctxuse_e1_block("x2", "s", "X", E1_X),
            ctxuse_e1_result(Some("s")),
        ],
        Some(73),
        "Y = 73 is the newest message after the boundary; X' must not replace it with 41",
    );
}

/// CTXUSE-R-200: the whole `usage` is absent from X's first block. probe.log `no_usage_pre`: unknown, never 41.
#[test]
fn ctxuse_e1_r200_message_without_usage_replayed_after_compaction_is_unknown() {
    ctxuse_e1_check(
        &[
            ctxuse_e1_init(),
            ctxuse_e1_without_usage(ctxuse_e1_block("x1", "s", "X", E1_X)),
            ctxuse_e1_boundary(),
            ctxuse_e1_block("x2", "s", "X", E1_X),
            ctxuse_e1_result(Some("s")),
        ],
        None,
        "X appeared before the boundary without usage; X' must not become 41",
    );
}

/// CTXUSE-R-200, the same chain one step earlier: the reviewed keys refuse X's first block (a string `input_tokens`),
/// so nothing of it is mapped, and X still appeared. Derivation: E1 registers a block "whatever its usage holds", so X'
/// after the boundary is unknown, never 41.
#[test]
fn ctxuse_e1_r200_refused_message_replayed_after_compaction_is_unknown() {
    let mut refused = ctxuse_e1_block("x1", "s", "X", E1_X);
    refused["message"]["usage"]["input_tokens"] = json!("7");
    ctxuse_e1_check(
        &[
            ctxuse_e1_init(),
            refused,
            ctxuse_e1_boundary(),
            ctxuse_e1_block("x2", "s", "X", E1_X),
            ctxuse_e1_result(Some("s")),
        ],
        None,
        "the guard refused X's first block, which still appeared; X' must not become 41",
    );
}

/// CTXUSE-R-203: session `t`'s X does not use up session `s`'s X. probe.log `different_session_same_id`: 41.
#[test]
fn ctxuse_e1_r203_foreign_message_does_not_hide_the_own_one() {
    ctxuse_e1_check(
        &[
            ctxuse_e1_init(),
            ctxuse_e1_block("f1", "t", "X", E1_Y),
            ctxuse_e1_block("x1", "s", "X", E1_X),
            ctxuse_e1_result(Some("s")),
        ],
        Some(41),
        "session s's X is a new message of s: 41",
    );
}

/// CTXUSE-R-203 across a boundary. probe.log `different_session_across_boundary`: 41.
#[test]
fn ctxuse_e1_r203_foreign_message_before_compaction_does_not_hide_the_own_one() {
    ctxuse_e1_check(
        &[
            ctxuse_e1_init(),
            ctxuse_e1_block("f1", "t", "X", E1_Y),
            ctxuse_e1_boundary(),
            ctxuse_e1_block("x1", "s", "X", E1_X),
            ctxuse_e1_result(Some("s")),
        ],
        Some(41),
        "session s's X was never seen before the boundary: 41",
    );
}

/// CTXUSE-R-203: the own X comes last, so it is the newest message. edges.log `first_wrong_then_valid`: X's value.
#[test]
fn ctxuse_e1_r203_own_message_after_a_foreign_one_and_another_is_the_newest() {
    ctxuse_e1_check(
        &[
            ctxuse_e1_init(),
            ctxuse_e1_block("f1", "t", "X", E1_X),
            ctxuse_e1_block("y1", "s", "Y", E1_Y),
            ctxuse_e1_block("x1", "s", "X", E1_X),
            ctxuse_e1_result(Some("s")),
        ],
        Some(41),
        "session s's X is newer than Y: 41, not 73",
    );
}

/// E1 decides a case the old text left open: a block of a conflicting session after a legal own message. Derivation: "a
/// block whose session conflicts with the established session ... makes the current context UNKNOWN". edges.log
/// `later_foreign` had 64 under the old text.
#[test]
fn ctxuse_e1_foreign_block_after_an_own_message_is_unknown() {
    ctxuse_e1_check(
        &[
            ctxuse_e1_init(),
            ctxuse_e1_block("z1", "s", "Z", E1_Z),
            ctxuse_e1_block("f1", "t", "X", E1_X),
            ctxuse_e1_result(Some("s")),
        ],
        None,
        "a session conflict makes the current context unknown; 64 must not stand",
    );
    // The next own message is the newest one again.
    ctxuse_e1_check(
        &[
            ctxuse_e1_init(),
            ctxuse_e1_block("z1", "s", "Z", E1_Z),
            ctxuse_e1_block("f1", "t", "X", E1_X),
            ctxuse_e1_block("y1", "s", "Y", E1_Y),
            ctxuse_e1_result(Some("s")),
        ],
        Some(73),
        "Y is the newest own message after the conflict: 73",
    );
}

/// The same decision for a later block of a foreign message already seen: E1 says "a block", not "a message".
#[test]
fn ctxuse_e1_later_block_of_a_foreign_message_is_unknown_too() {
    ctxuse_e1_check(
        &[
            ctxuse_e1_init(),
            ctxuse_e1_block("f1", "t", "X", E1_X),
            ctxuse_e1_block("z1", "s", "Z", E1_Z),
            ctxuse_e1_block("f2", "t", "X", E1_X),
            ctxuse_e1_result(Some("s")),
        ],
        None,
        "a later block of the foreign message is a conflict too; 64 must not stand",
    );
}

/// CTXUSE-R-205: the newest call decides. Z = 64 is legal, then a new message lacks a cache field. edges.log
/// `later_incomplete`: unknown, never the previous 64.
#[test]
fn ctxuse_e1_r205_newest_message_missing_a_field_is_unknown_not_the_previous_value() {
    for key in [
        "input_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
    ] {
        ctxuse_e1_check(
            &[
                ctxuse_e1_init(),
                ctxuse_e1_block("z1", "s", "Z", E1_Z),
                ctxuse_e1_without(ctxuse_e1_block("x1", "s", "X", E1_X), key),
                ctxuse_e1_result(Some("s")),
            ],
            None,
            &format!("the newest message lacks {key}; 64 must not stand"),
        );
    }
    ctxuse_e1_check(
        &[
            ctxuse_e1_init(),
            ctxuse_e1_block("z1", "s", "Z", E1_Z),
            ctxuse_e1_without_usage(ctxuse_e1_block("x1", "s", "X", E1_X)),
            ctxuse_e1_result(Some("s")),
        ],
        None,
        "the newest message lacks its usage; 64 must not stand",
    );
}

/// CTXUSE-R-205: 7 + 11 + u64::MAX does not fit. edges.log `later_overflow`: unknown, never the previous 64.
#[test]
fn ctxuse_e1_r205_newest_message_overflowing_is_unknown_not_the_previous_value() {
    ctxuse_e1_check(
        &[
            ctxuse_e1_init(),
            ctxuse_e1_block("z1", "s", "Z", E1_Z),
            ctxuse_e1_block("x1", "s", "X", u64::MAX),
            ctxuse_e1_result(Some("s")),
        ],
        None,
        "the newest message's sum does not fit; 64 must not stand",
    );
}

/// CTXUSE-R-205 for a block the reviewed keys refuse (an unreviewed `usage` member): it is the newest message and has
/// no measurement. Derivation: E1's "a missing value means unknown, never the previous value".
#[test]
fn ctxuse_e1_r205_newest_message_refused_is_unknown_not_the_previous_value() {
    let mut refused = ctxuse_e1_block("x1", "s", "X", E1_X);
    refused["message"]["usage"]["x_future"] = json!(1);
    ctxuse_e1_check(
        &[
            ctxuse_e1_init(),
            ctxuse_e1_block("z1", "s", "Z", E1_Z),
            refused,
            ctxuse_e1_result(Some("s")),
        ],
        None,
        "the guard refused the newest message; 64 must not stand",
    );
}

/// A block the reviewed keys refuse is its message's first appearance: the complete block after it repairs nothing.
#[test]
fn ctxuse_e1_refused_first_block_is_not_repaired_by_a_later_one() {
    let mut refused = ctxuse_e1_block("x1", "s", "X", E1_X);
    refused["message"]["usage"]["x_future"] = json!(1);
    ctxuse_e1_check(
        &[
            ctxuse_e1_init(),
            refused,
            ctxuse_e1_block("x2", "s", "X", E1_X),
            ctxuse_e1_result(Some("s")),
        ],
        None,
        "X's first block was refused; its second must not become 41",
    );
}

/// The first appearance decides: X's first block lacks `input_tokens`, its second is complete. Derivation: E1's "a
/// later block of the same message never repairs it". edges.log `first_no_input_then_valid` had 31 under the old text.
#[test]
fn ctxuse_e1_first_block_decides_and_a_later_block_never_repairs_it() {
    ctxuse_e1_check(
        &[
            ctxuse_e1_init(),
            ctxuse_e1_without(ctxuse_e1_block("x1", "s", "X", E1_X), "input_tokens"),
            ctxuse_e1_block("x2", "s", "X", E1_X),
            ctxuse_e1_result(Some("s")),
        ],
        None,
        "X's first block has no input_tokens; its second must not become 41",
    );
    // A later block of a measured message does not replace its value (41, not 73).
    ctxuse_e1_check(
        &[
            ctxuse_e1_init(),
            ctxuse_e1_block("x1", "s", "X", E1_X),
            ctxuse_e1_block("x2", "s", "X", E1_Y),
            ctxuse_e1_result(Some("s")),
        ],
        Some(41),
        "X's first block is 41; its second does not count",
    );
}

/// E1: a main-loop block without a message id makes the current context unknown. The next message with one is known.
#[test]
fn ctxuse_e1_main_loop_block_without_a_message_id_is_unknown() {
    let mut absent = ctxuse_e1_block("n1", "s", "", E1_X);
    absent["message"]
        .as_object_mut()
        .expect("message")
        .remove("id");
    let mut numeric = ctxuse_e1_block("n1", "s", "", E1_X);
    numeric["message"]["id"] = json!(7);
    for (nameless, what) in [
        (absent, "absent"),
        (ctxuse_e1_block("n1", "s", "", E1_X), "empty"),
        (numeric, "a number"),
    ] {
        ctxuse_e1_check(
            &[
                ctxuse_e1_init(),
                ctxuse_e1_block("z1", "s", "Z", E1_Z),
                nameless.clone(),
                ctxuse_e1_result(Some("s")),
            ],
            None,
            &format!("the newest block's message id is {what}; 64 must not stand"),
        );
        ctxuse_e1_check(
            &[
                ctxuse_e1_init(),
                nameless,
                ctxuse_e1_block("y1", "s", "Y", E1_Y),
                ctxuse_e1_result(Some("s")),
            ],
            Some(73),
            &format!("Y is newer than the block whose id is {what}: 73"),
        );
    }
}

/// The reviewer's resident case: the init session outlives the boundary, so a message of another session after it
/// conflicts although the result names no session. probe.log `after_compact_init`: unknown, never 41.
#[test]
fn ctxuse_e1_init_session_outlives_compaction() {
    for before in [None, Some(ctxuse_e1_block("y1", "s", "Y", E1_Y))] {
        let mut frames = vec![ctxuse_e1_init()];
        frames.extend(before);
        frames.extend([
            ctxuse_e1_boundary(),
            ctxuse_e1_block("f1", "t", "X", E1_X),
            ctxuse_e1_result(None),
        ]);
        ctxuse_e1_check(
            &frames,
            None,
            "init named s before the boundary; t's X must not become 41",
        );
    }
}

/// Without an init the first main-loop block that names a session establishes it. Derivation: Amendment 4 R-104, "a
/// missing side never waves a conflict through": the missing side here is init, the conflict is between two messages.
#[test]
fn ctxuse_e1_without_init_two_message_sessions_conflict() {
    for result in [None, Some("t")] {
        ctxuse_e1_check(
            &[
                ctxuse_e1_block("z1", "s", "Z", E1_Z),
                ctxuse_e1_block("y1", "t", "Y", E1_Y),
                ctxuse_e1_result(result),
            ],
            None,
            "messages of s and t conflict with no init to choose; 73 must not stand",
        );
    }
}

/// A block without `session_id` may be of any session: the same id after the boundary is not a new message.
#[test]
fn ctxuse_e1_block_without_a_session_still_registers_its_message() {
    let mut sessionless = ctxuse_e1_block("x1", "s", "X", E1_X);
    sessionless
        .as_object_mut()
        .expect("frame")
        .remove("session_id");
    let mut later = sessionless.clone();
    later["uuid"] = json!("x2");
    for (before, after) in [
        (sessionless, ctxuse_e1_block("x2", "s", "X", E1_X)),
        (ctxuse_e1_block("x1", "s", "X", E1_X), later),
    ] {
        ctxuse_e1_check(
            &[
                ctxuse_e1_init(),
                before,
                ctxuse_e1_boundary(),
                after,
                ctxuse_e1_result(Some("s")),
            ],
            None,
            "X appeared before the boundary; one side without a session must not bring 41 back",
        );
    }
}

/// A boundary the reviewed keys refuse is still a boundary. Derivation: E1 takes the sample "after the last compaction
/// boundary", and a value measured before one is never current.
#[test]
fn ctxuse_e1_refused_compaction_boundary_still_clears_the_current_sample() {
    let mut refused = ctxuse_e1_boundary();
    refused["x_future"] = json!(1);
    ctxuse_e1_check(
        &[
            ctxuse_e1_init(),
            ctxuse_e1_block("x1", "s", "X", E1_X),
            refused,
            ctxuse_e1_result(Some("s")),
        ],
        None,
        "the context was compacted after X; 41 must not stand",
    );
}

/// An init the reviewed keys refuse, with the finding that names why: its `session_id` is a number, or it has a member
/// no review knows.
fn ctxuse_e2_refused_inits() -> [(Value, &'static str); 2] {
    let mut numeric = ctxuse_e1_init();
    numeric["session_id"] = json!(123);
    let mut extra = ctxuse_e1_init();
    extra["x_future"] = json!(1);
    [
        (
            numeric,
            "system/init/\"session_id\": integer, reviewed string",
        ),
        (
            extra,
            "system/init/\"x_future\": key outside the reviewed set",
        ),
    ]
}

/// CTXUSE-R-204 (E2): an init outside the review is reported as one, like every frame the projection reads.
#[test]
fn ctxuse_e2_r204_init_outside_the_review_is_reported() {
    for (init, finding) in ctxuse_e2_refused_inits() {
        let mut n = admitted(Mode::Claude, "2.1.346");
        let parts = n.feed(&init, 0);
        assert_eq!(
            s1e_unreviewed(&parts)
                .iter()
                .map(|p| p.text.as_str())
                .collect::<Vec<_>>(),
            [format!(
                "公开流 unreviewed_native_shape：族 claude-stream-json-v1 rev 4；原因：\n{finding}"
            )],
            "{parts:?}"
        );
        ctxuse_e2_init_is_silent(&parts);
    }
}

/// CTXUSE-R-204 (E2): "a wrong type is a key-table finding, never missing". A refused init establishes no session, and
/// that is not the same as a stream without init. edges.log `malformed_init`: unknown, never the value.
#[test]
fn ctxuse_e2_r204_refused_init_is_never_a_missing_session() {
    for (init, finding) in ctxuse_e2_refused_inits() {
        ctxuse_e1_check(
            &[
                init,
                ctxuse_e1_block("x1", "s", "X", E1_X),
                ctxuse_e1_result(Some("s")),
            ],
            None,
            &format!("{finding}: the native session is not established; 41 must not stand"),
        );
    }
}

/// E2: what an init published has no activity, usage, model or body, and projects no activity time and no model.
fn ctxuse_e2_init_is_silent(parts: &[PublicPart]) {
    use hoh_core::verification::activity_view::{BindingInput, FactInput, UNKNOWN_TIME, project};
    assert!(s1e_content(parts).is_empty(), "{parts:?}");
    assert!(
        parts
            .iter()
            .all(|p| p.usage.is_none() && p.model.is_none() && p.speaker.is_none()),
        "{parts:?}"
    );
    let facts: Vec<FactInput> = parts
        .iter()
        .enumerate()
        .map(|(i, part)| {
            let mut payload = serde_json::to_value(part).expect("part JSON");
            payload["role"] = json!("developer");
            payload["role_epoch"] = json!(1);
            FactInput {
                seq: i as i64 + 1,
                kind: part.kind.event_kind().to_owned(),
                payload,
                created_at: "2026-12-15T00:00:00Z".to_owned(),
                role: "developer".to_owned(),
                role_epoch: 1,
            }
        })
        .collect();
    let view = project(
        &[BindingInput {
            role: "developer".to_owned(),
            role_epoch: 1,
            agent: Some("claude".to_owned()),
            session_id: None,
            resolved_model: None,
        }],
        &[],
        &facts,
    );
    let row = &view.bindings[0];
    assert_eq!(
        (
            row.last_activity_at.as_str(),
            row.resolved_model.as_deref(),
            row.context.clone(),
            row.context_unknown_reason.as_deref(),
        ),
        (UNKNOWN_TIME, None, None, Some("no_usage")),
        "{parts:?}"
    );
}

/// E2: a reviewed init is read for its session alone. It publishes the one unmapped-frame diagnostic it always did.
#[test]
fn ctxuse_e2_reviewed_init_publishes_no_activity_usage_model_or_time() {
    let mut init = ctxuse_e1_init();
    init["model"] = json!("init-model");
    init["cwd"] = json!("/w");
    init["tools"] = json!(["Read"]);
    let mut n = admitted(Mode::Claude, "2.1.346");
    let parts = n.feed(&init, 0);
    assert_eq!(
        parts
            .iter()
            .map(|p| (
                p.kind,
                p.activity.as_deref(),
                p.frame_kind.as_deref(),
                p.text.as_str()
            ))
            .collect::<Vec<_>>(),
        [(
            PublicKind::Diagnostic,
            Some("private_or_unmapped_native_frame"),
            Some("system/init"),
            ""
        )]
    );
    ctxuse_e2_init_is_silent(&parts);
}

/// CTXUSE-R-106: the version line is shown and never compared. The cases of one family grant
/// that family. v1 recording: last.totalTokens 14642, total.inputTokens 14634, total.outputTokens 8,
/// window 258400. v2 recording: 14867 then 14974; inputs 14817 then 29764; outputs 50 then 77.
fn ctxuse_r106_replay(family_id: &str, version: &str, rel: &str) -> Vec<PublicUsage> {
    let transport = Mode::CodexAppServer.transport();
    let (agent, _) = testing::reference(transport);
    let family = public::table()
        .expect("family table")
        .family(family_id)
        .unwrap_or_else(|| panic!("missing family {family_id}"));
    assert_eq!(family.transport, transport, "{family_id}");
    let mut cases = testing::core_cases();
    cases.extend(family.cases.iter().map(|case| SuiteCase {
        case: public::case_name(transport, family_id, case),
        status: SuiteStatus::Pass,
    }));
    let grant = testing::admission(agent, &testing::probed(agent, transport, version), cases)
        .grant(transport);
    assert_eq!(
        grant.granted().map(|g| g.family_id.as_str()),
        Some(family_id),
        "CTXUSE-R-106: explicit cases of {family_id} grant that family; version {version} is shown, never compared"
    );
    let mut n = Normalizer::admitted(&grant);
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let text = std::fs::read_to_string(format!("{root}/{rel}")).expect(rel);
    let mut out = Vec::new();
    for (i, line) in text.lines().filter(|l| !l.trim().is_empty()).enumerate() {
        let frame: Value = serde_json::from_str(line).expect("json frame");
        for part in n.feed(&frame, i as u64 + 1) {
            if part.activity.as_deref() == Some("usage")
                && let Some(usage) = part.usage
            {
                out.push(usage);
            }
        }
    }
    out
}

#[test]
fn ctxuse_r106_explicit_v1_and_v2_families_replay_their_own_recordings() {
    let v2 = ctxuse_r106_replay(
        "codex-app-server-v2",
        "0.177.3",
        "tests/fixtures/protocol/codex/0.177.3/app-server-read-file-success/stdout.jsonl",
    );
    assert_eq!(v2.len(), 2);
    assert_eq!(
        (
            v2[0].input_tokens,
            v2[0].output_tokens,
            v2[0].context_used,
            v2[0].context_limit
        ),
        (Some(14_817), Some(50), Some(14_867), Some(258_400))
    );
    assert_eq!(
        (
            v2[1].input_tokens,
            v2[1].output_tokens,
            v2[1].context_used,
            v2[1].context_limit
        ),
        (Some(29_764), Some(77), Some(14_974), Some(258_400))
    );

    let v1 = ctxuse_r106_replay(
        "codex-app-server-v1",
        "0.166.0",
        "tests/fixtures/protocol/codex/0.166.0/app-server-turn/stdout.jsonl",
    );
    assert_eq!(v1.len(), 1);
    assert_eq!(
        (
            v1[0].input_tokens,
            v1[0].output_tokens,
            v1[0].context_used,
            v1[0].context_limit
        ),
        (Some(14_634), Some(8), Some(14_642), Some(258_400))
    );
}

/// M4-T11 S2-b5 (DC-LIVESHAPE L1): the live turns on the agent snapshot C'' that think, run a shell command in the
/// background (claude) and get a tool result with details (pi), as the formal live profile's turns do.
const S2B5_RECORDINGS: [(Mode, &str, &str); 2] = [
    (
        Mode::Claude,
        "2.1.346",
        "claude/2.1.346/thinking-background-success",
    ),
    (Mode::Pi, "1.10.0", "pi/1.10.0/rpc-tool-details-success"),
];

/// The frames of a recorded case by line offset, and its task's content (meta.json `file_content`).
fn s2b5_recording(case: &str) -> (Vec<(u64, serde_json::Value)>, String) {
    let dir = format!(
        "{}/../../tests/fixtures/protocol/{case}",
        env!("CARGO_MANIFEST_DIR")
    );
    let raw = std::fs::read_to_string(format!("{dir}/stdout.jsonl")).expect(case);
    let meta: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(format!("{dir}/meta.json")).expect(case))
            .expect("meta.json");
    let frames = raw
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .map(|(n, l)| (n as u64, serde_json::from_str(l).expect("a JSON frame")))
        .collect();
    (
        frames,
        meta["file_content"]
            .as_str()
            .expect("file_content")
            .to_owned(),
    )
}

/// The object of `frame` that carries the members S2-b5 reviews, if it carries any.
fn s2b5_bearer(mode: Mode, frame: &mut serde_json::Value) -> Option<&mut serde_json::Value> {
    if mode == Mode::Pi {
        // message_start carries the same toolResult but is never projected, whatever it holds.
        return (frame["type"] == "message_end"
            && frame["message"]["role"] == "toolResult"
            && frame["message"].get("details").is_some())
        .then(|| &mut frame["message"]);
    }
    (frame["type"] == "assistant"
        && (frame.get("thinking_display").is_some() || frame.get("thinking_duration_ms").is_some()))
    .then_some(frame)
}

#[test]
fn test_011_05_s2b5_the_live_turn_recordings_publish_no_unreviewed_shape() {
    // T11S2D6-01, T11S2D6-02: every frame of the two live turns passes the reviewed keys, the answer is published
    // whole, and no member is projected on the way: the parts are those of the same stream without it.
    let unreviewed: Vec<_> = S2B5_RECORDINGS
        .iter()
        .flat_map(|&(mode, version, case)| {
            let parts = s1e_run(&mut admitted(mode, version), &s2b5_recording(case).0);
            s1e_unreviewed(&parts)
                .iter()
                .map(|p| format!("{case} line {}: {}", p.received_offset + 1, p.text))
                .collect::<Vec<_>>()
        })
        .collect();
    assert!(
        unreviewed.is_empty(),
        "unreviewed_native_shape:\n{}",
        unreviewed.join("\n")
    );
    for (mode, version, case) in S2B5_RECORDINGS {
        let (frames, content) = s2b5_recording(case);
        let mut bare = frames.clone();
        let mut bearers = 0;
        for (_, frame) in &mut bare {
            if let Some(object) = s2b5_bearer(mode, frame) {
                let object = object.as_object_mut().expect("an object");
                for name in ["thinking_display", "thinking_duration_ms", "details"] {
                    object.remove(name);
                }
                bearers += 1;
            }
        }
        assert!(bearers > 0, "{case}: no frame carries the reviewed members");
        for new in [admitted, admitted_coalescing] {
            let parts = s1e_run(&mut new(mode, version), &frames);
            assert!(s1e_unreviewed(&parts).is_empty(), "{case}: {parts:?}");
            assert!(
                parts.iter().all(|p| p.kind != PublicKind::Gap),
                "{case}: {parts:?}"
            );
            assert!(
                parts.iter().any(|p| p.kind == PublicKind::Message
                    && p.speaker.as_deref() == Some("assistant")
                    && p.complete
                    && p.text.contains(&content)),
                "{case}: the answer is not published"
            );
            assert_eq!(
                serde_json::to_value(&parts).expect("parts"),
                serde_json::to_value(s1e_run(&mut new(mode, version), &bare)).expect("parts"),
                "{case}: a reviewed_ignored member changed a public part"
            );
        }
    }
}

#[test]
fn test_011_05_s2b5_the_system_status_kinds_publish_no_part_of_their_own() {
    // T11S2D6-03: the stream without its thinking_tokens, background_tasks_changed and task_updated frames publishes
    // the same parts but the unmapped-frame diagnostics: none of the three is a usage, a time or a state for the user.
    let (mode, version, case) = S2B5_RECORDINGS[0];
    let (frames, _) = s2b5_recording(case);
    let public = |frames: &[(u64, serde_json::Value)]| {
        let mut parts = s1e_run(&mut admitted(mode, version), frames);
        parts.retain(|p| p.kind != PublicKind::Diagnostic);
        serde_json::to_value(parts).expect("parts")
    };
    let kinds = [
        "thinking_tokens",
        "background_tasks_changed",
        "task_updated",
    ];
    for kind in kinds {
        assert!(
            frames.iter().any(|(_, f)| f["subtype"] == kind),
            "{case}: no system/{kind}"
        );
    }
    let mut without = frames.clone();
    without.retain(|(_, f)| !kinds.iter().any(|k| f["subtype"] == *k));
    assert_eq!(public(&frames), public(&without));
}

#[test]
fn test_011_05_s2b5_an_unknown_member_beside_the_reviewed_ones_is_still_unreviewed() {
    // DC-LIVESHAPE L4 (c): reviewing the recorded members opens nothing. One more member beside them is the one finding.
    for (mode, version, case) in S2B5_RECORDINGS {
        let (mut frames, _) = s2b5_recording(case);
        let (at, object) = frames
            .iter_mut()
            .find_map(|(at, f)| s2b5_bearer(mode, f).map(|o| (*at, o)))
            .expect("a frame with the reviewed members");
        object["hoh_unreviewed_s2b5"] = json!(1);
        let parts = s1e_run(&mut admitted(mode, version), &frames);
        let found: Vec<_> = s1e_unreviewed(&parts)
            .iter()
            .map(|p| (p.received_offset, p.text.clone()))
            .collect();
        assert_eq!(found.len(), 1, "{case}: {found:?}");
        assert_eq!(found[0].0, at, "{case}: {found:?}");
        assert!(
            found[0].1.contains("hoh_unreviewed_s2b5")
                && !found[0].1.contains("thinking_d")
                && !found[0].1.contains("details"),
            "{case}: {found:?}"
        );
    }
}

/// M4-T11 S2-b5 fix 1b (DC-LIVESHAPE L8): pi against a provider that answers 429 (record_faults.py), under
/// tests/fixtures/protocol/. Its line 9 is the first failed assistant `message_start`.
const S2B5_PI_FAULT: &str = "_provider-faults/pi/1.8.0/rpc-fault-429-retry-after";

/// What an assistant `message_start` carries only after a provider error. The recordings send the failed message whole
/// twice: the `message_end` right after it holds the same object.
const S2B5_FAULT_MEMBERS: [&str; 3] = ["errorMessage", "durationMs", "thinkingLevel"];

/// Every committed pi recording, the provider faults included: `(version, <path under tests/fixtures/protocol>)`.
fn s2b5_pi_cases() -> Vec<(String, String)> {
    let root = format!(
        "{}/../../tests/fixtures/protocol",
        env!("CARGO_MANIFEST_DIR")
    );
    let dirs = |path: &str| -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(format!("{root}/{path}"))
            .expect(path)
            .map(|e| e.expect("a fixture"))
            .filter(|e| e.path().is_dir())
            .map(|e| e.file_name().into_string().expect("UTF-8"))
            .collect();
        names.sort();
        names
    };
    let mut cases = Vec::new();
    for base in ["pi", "_provider-faults/pi"] {
        for version in dirs(base) {
            for case in dirs(&format!("{base}/{version}")) {
                cases.push((version.clone(), format!("{base}/{version}/{case}")));
            }
        }
    }
    cases
}

/// The frames of `case` by line offset.
fn s2b5_frames(case: &str) -> Vec<(u64, serde_json::Value)> {
    let path = format!(
        "{}/../../tests/fixtures/protocol/{case}/stdout.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(path)
        .expect(case)
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
        .map(|(n, l)| (n as u64, serde_json::from_str(l).expect("a JSON frame")))
        .collect()
}

/// Whether `frame` is the assistant `message_start` of a failed response.
fn s2b5_failed_start(frame: &serde_json::Value) -> bool {
    frame["type"] == "message_start"
        && frame["message"]["role"] == "assistant"
        && frame["message"].get("errorMessage").is_some()
}

#[test]
fn test_011_05_s2b5_fix1b_a_recorded_failed_message_start_is_no_unreviewed_shape() {
    // S2B5F1-D-001: the frame as pi wrote it, alone. It is reviewed and projects nothing.
    let (at, frame) = s2b5_frames(S2B5_PI_FAULT).swap_remove(8);
    assert!(s2b5_failed_start(&frame), "{S2B5_PI_FAULT} line 9: {frame}");
    for name in S2B5_FAULT_MEMBERS {
        assert!(frame["message"].get(name).is_some(), "{name}: {frame}");
    }
    let parts = s1e_run(&mut admitted(Mode::Pi, "1.8.0"), &[(at, frame)]);
    let unreviewed: Vec<_> = s1e_unreviewed(&parts).iter().map(|p| &p.text).collect();
    assert!(unreviewed.is_empty(), "{unreviewed:?}");
    assert!(
        parts.len() == 1
            && parts[0].kind == PublicKind::Diagnostic
            && parts[0].activity.as_deref() == Some("private_or_unmapped_native_frame")
            && parts[0].text.is_empty(),
        "{parts:?}"
    );
}

/// pi 1.5.0, 1.6.0 and 1.8.0's `errorMessage` after the fake provider answered 429 with a per-minute token limit.
const S2B5F2_PI_429_TOKENS: &str = r#"429 {"type":"error","error":{"type":"rate_limit_error","message":"Number of request tokens has exceeded your per-minute rate limit"}}"#;
/// ... after a 429 with the account's rate limit (rpc-fault-usage-limit).
const S2B5F2_PI_429_ACCOUNT: &str = r#"429 {"type":"error","error":{"type":"rate_limit_error","message":"This request would exceed your account's rate limit. Please try again later."}}"#;
/// ... after a 503.
const S2B5F2_PI_503: &str =
    r#"503 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#;
/// ... after a 400 about the credit balance (rpc-fault-billing-no-retry).
const S2B5F2_PI_400_BILLING: &str = r#"400 {"type":"error","error":{"type":"invalid_request_error","message":"Your credit balance is too low to access the Anthropic API. Please go to Plans & Billing to upgrade or purchase credits."}}"#;
/// ... after a 402 (rpc-fault-402-payment).
const S2B5F2_PI_402: &str = r#"402 {"type":"error","error":{"type":"billing_error","message":"Payment required: your account has an outstanding balance."}}"#;
/// ... after a 403 (rpc-fault-403-permission). "API key" has a space: none of the secret keywords.
const S2B5F2_PI_403: &str = r#"403 {"type":"error","error":{"type":"permission_error","message":"Your API key does not have permission to use the specified resource."}}"#;
/// What is published for the 401's one-line `errorMessage`, `401 {..."message":"invalid x-api-key"}}`: the line holds
/// the secret keyword `api-key`, so the whole line is `[redacted]`.
const S2B5F2_REDACTED: &str = "[redacted]";
/// rpc-abort's `errorMessage` (1.5.0 and 1.6.0).
const S2B5F2_PI_ABORTED: &str = "Request was aborted";

/// M4-T11 S2-b5 fix 2 (S2B5-R-100): every pi `message_end` that carries an `errorMessage` in the committed recordings,
/// `(<path under tests/fixtures/protocol>, line offsets, public text, redacted)`, written BY HAND: each text copied from
/// the recording's line (offset + 1) and redacted by the documented rule (docs/m4-native-public-streams.md, the
/// streaming redaction of DC-M4T09b: a line holding a secret keyword -- `authorization:`, `bearer `, `api_key`, `api-key`, `apikey`,
/// `password`, `access_token`, `secret`, `private_key`, `token=`, ASCII case-insensitive -- is replaced whole by
/// `[redacted]` and the part is marked redacted). No product function computes any of it.
fn s2b5f2_pi_errors() -> Vec<(&'static str, &'static [u64], &'static str, bool)> {
    const RETRIES: &[u64] = &[9, 17, 25, 33];
    vec![
        (
            "_provider-faults/pi/1.5.0/rpc-fault-429-retry-after",
            RETRIES,
            S2B5F2_PI_429_TOKENS,
            false,
        ),
        (
            "_provider-faults/pi/1.5.0/rpc-fault-503-retry-after",
            RETRIES,
            S2B5F2_PI_503,
            false,
        ),
        (
            "_provider-faults/pi/1.5.0/rpc-fault-billing-no-retry",
            &[9],
            S2B5F2_PI_400_BILLING,
            false,
        ),
        (
            "_provider-faults/pi/1.5.0/rpc-fault-usage-limit",
            RETRIES,
            S2B5F2_PI_429_ACCOUNT,
            false,
        ),
        (
            "_provider-faults/pi/1.6.0/rpc-fault-429-retry-after",
            RETRIES,
            S2B5F2_PI_429_TOKENS,
            false,
        ),
        (
            "_provider-faults/pi/1.6.0/rpc-fault-503-retry-after",
            RETRIES,
            S2B5F2_PI_503,
            false,
        ),
        (
            "_provider-faults/pi/1.6.0/rpc-fault-billing-no-retry",
            &[9],
            S2B5F2_PI_400_BILLING,
            false,
        ),
        (
            "_provider-faults/pi/1.6.0/rpc-fault-usage-limit",
            RETRIES,
            S2B5F2_PI_429_ACCOUNT,
            false,
        ),
        (
            "_provider-faults/pi/1.8.0/rpc-fault-401-authentication",
            &[9],
            S2B5F2_REDACTED,
            true,
        ),
        (
            "_provider-faults/pi/1.8.0/rpc-fault-402-payment",
            &[9],
            S2B5F2_PI_402,
            false,
        ),
        (
            "_provider-faults/pi/1.8.0/rpc-fault-403-permission",
            &[9],
            S2B5F2_PI_403,
            false,
        ),
        (
            "_provider-faults/pi/1.8.0/rpc-fault-429-retry-after",
            RETRIES,
            S2B5F2_PI_429_TOKENS,
            false,
        ),
        (
            "_provider-faults/pi/1.8.0/rpc-fault-503-retry-after",
            RETRIES,
            S2B5F2_PI_503,
            false,
        ),
        (
            "_provider-faults/pi/1.8.0/rpc-fault-billing-no-retry",
            &[9],
            S2B5F2_PI_400_BILLING,
            false,
        ),
        (
            "_provider-faults/pi/1.8.0/rpc-fault-usage-limit",
            RETRIES,
            S2B5F2_PI_429_ACCOUNT,
            false,
        ),
        ("pi/1.5.0/rpc-abort", &[51], S2B5F2_PI_ABORTED, false),
        ("pi/1.6.0/rpc-abort", &[14], S2B5F2_PI_ABORTED, false),
    ]
}

/// The hand table's error parts of `case`, as `(offset, text, redacted)`.
fn s2b5f2_pi_errors_of(case: &str) -> Vec<(u64, String, bool)> {
    s2b5f2_pi_errors()
        .into_iter()
        .filter(|(at, ..)| *at == case)
        .flat_map(|(_, offsets, text, redacted)| {
            offsets
                .iter()
                .map(move |&offset| (offset, text.to_owned(), redacted))
        })
        .collect()
}

#[test]
fn test_011_05_s2b5_fix2_the_pi_error_table_is_the_recordings() {
    // S2B5-R-100: the hand table names exactly the recordings' error message_ends, offset by offset, and each text it
    // publishes unchanged is the recorded errorMessage verbatim; the one row it redacts holds a secret keyword
    // (`x-api-key`) on its only line. Reads the recordings only, never a product function.
    let cases: Vec<String> = s2b5_pi_cases().into_iter().map(|(_, case)| case).collect();
    let mut rows = 0;
    for (case, _, _, _) in s2b5f2_pi_errors() {
        assert!(cases.iter().any(|c| c == case), "{case}: no such recording");
    }
    for case in &cases {
        let frames = s2b5_frames(case);
        let recorded: Vec<(u64, &str)> = frames
            .iter()
            .filter(|(_, f)| f["type"] == "message_end")
            .filter_map(|(at, f)| Some((*at, f["message"]["errorMessage"].as_str()?)))
            .collect();
        let want = s2b5f2_pi_errors_of(case);
        assert_eq!(
            want.iter().map(|w| w.0).collect::<Vec<_>>(),
            recorded.iter().map(|r| r.0).collect::<Vec<_>>(),
            "{case}: the hand table's offsets"
        );
        for ((at, text, redacted), (_, raw)) in want.iter().zip(&recorded) {
            if *redacted {
                assert!(
                    text == "[redacted]" && !raw.contains('\n') && raw.contains("x-api-key"),
                    "{case} line {}",
                    at + 1
                );
            } else {
                assert_eq!(text, raw, "{case} line {}", at + 1);
            }
        }
        rows += want.len();
    }
    assert_eq!(rows, 44, "the recordings' error message_ends");
}

#[test]
fn test_011_05_s2b5_fix1b_every_committed_pi_recording_publishes_no_unreviewed_shape() {
    // L8: every committed pi recording, the provider faults included, passes the reviewed keys. The error of a failed
    // response is published once, from its message_end, with the hand table's text and redacted flag (S2B5-R-100: never
    // computed by a product function); the copy its message_start carries changes no part.
    let cases = s2b5_pi_cases();
    let unreviewed: Vec<_> = cases
        .iter()
        .flat_map(|(version, case)| {
            let parts = s1e_run(&mut admitted(Mode::Pi, version), &s2b5_frames(case));
            s1e_unreviewed(&parts)
                .iter()
                .map(|p| format!("{case} line {}: {}", p.received_offset + 1, p.text))
                .collect::<Vec<_>>()
        })
        .collect();
    assert!(
        unreviewed.is_empty(),
        "unreviewed_native_shape:\n{}",
        unreviewed.join("\n")
    );
    let mut failed = 0;
    for (version, case) in &cases {
        let frames = s2b5_frames(case);
        let mut bare = frames.clone();
        for (at, frame) in bare.iter_mut().filter(|(_, f)| s2b5_failed_start(f)) {
            let end = &frames[*at as usize + 1].1;
            assert_eq!(end["type"], "message_end", "{case} line {}", *at + 2);
            assert_eq!(end["message"], frame["message"], "{case} line {}", *at + 1);
            let message = frame["message"].as_object_mut().expect("a message");
            for name in S2B5_FAULT_MEMBERS {
                message.remove(name);
            }
            failed += 1;
        }
        let ends = s2b5f2_pi_errors_of(case);
        for new in [admitted, admitted_coalescing] {
            let parts = s1e_run(&mut new(Mode::Pi, version), &frames);
            let errors: Vec<_> = parts
                .iter()
                .filter(|p| p.activity.as_deref() == Some("error"))
                .filter(|p| frames[p.received_offset as usize].1["type"] != "response")
                .map(|p| (p.received_offset, p.text.clone(), p.redacted))
                .collect();
            assert_eq!(errors, ends, "{case}");
            assert_eq!(
                serde_json::to_value(&parts).expect("parts"),
                serde_json::to_value(s1e_run(&mut new(Mode::Pi, version), &bare)).expect("parts"),
                "{case}: a reviewed_ignored member changed a public part"
            );
        }
    }
    assert!(failed > 0, "no recording has a failed message_start");
}

#[test]
fn test_011_05_s2b5_fix1b_an_unknown_member_beside_the_fault_members_is_still_unreviewed() {
    // Reviewing the three opens nothing: a fourth member beside them is the one finding, and so is each of the three
    // outside the message.
    let (at, frame) = s2b5_frames(S2B5_PI_FAULT).swap_remove(8);
    assert!(s2b5_failed_start(&frame), "{frame}");
    let mut beside = frame.clone();
    beside["message"]["hoh_unreviewed_s2b5"] = json!(1);
    let mut mutants = vec![(beside, "hoh_unreviewed_s2b5")];
    for name in S2B5_FAULT_MEMBERS {
        let mut outside = frame.clone();
        outside[name] = frame["message"][name].clone();
        mutants.push((outside, name));
    }
    for (mutant, name) in mutants {
        let parts = s1e_run(&mut admitted(Mode::Pi, "1.8.0"), &[(at, mutant)]);
        let found: Vec<_> = s1e_unreviewed(&parts).iter().map(|p| &p.text).collect();
        assert_eq!(found.len(), 1, "{name}: {parts:?}");
        assert!(
            found[0].matches("key outside the reviewed set").count() == 1
                && found[0].contains(&format!("\"{name}\": key outside the reviewed set")),
            "{name}: {found:?}"
        );
    }
}

/// M4-T11 S2-b5 fix 1c (DC-LIVESHAPE Amendment 3, S2B5F1B-02): the committed claude recordings that end in a final
/// provider failure, `(version, <path under tests/fixtures/protocol>)`.
fn s2b5f1c_claude_failures() -> Vec<(String, String)> {
    let root = format!(
        "{}/../../tests/fixtures/protocol",
        env!("CARGO_MANIFEST_DIR")
    );
    let dirs = |path: &str| -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(format!("{root}/{path}"))
            .expect(path)
            .map(|e| e.expect("a fixture"))
            .filter(|e| e.path().is_dir())
            .map(|e| e.file_name().into_string().expect("UTF-8"))
            .collect();
        names.sort();
        names
    };
    let mut cases = Vec::new();
    for base in ["_provider-faults/claude", "claude"] {
        for version in dirs(base) {
            for case in dirs(&format!("{base}/{version}")) {
                let case = format!("{base}/{version}/{case}");
                if s2b5_frames(&case)
                    .iter()
                    .any(|(_, f)| f["is_api_error_message"] == true)
                {
                    cases.push((version.clone(), case));
                }
            }
        }
    }
    cases
}

/// A result that carries an API-error kind (`api_error_type`, `api_error`).
fn s2b5f1c_api_error_result(frame: &serde_json::Value) -> bool {
    frame["type"] == "result"
        && (frame.get("api_error_type").is_some() || frame.get("api_error").is_some())
}

#[test]
fn test_011_05_s2b5_fix1c_a_recorded_api_error_result_is_no_unreviewed_shape() {
    // S2B5F1B-02, the result's members: each recorded API-error result, as Claude wrote it, alone. It is reviewed and
    // publishes its usage (the result's own accounting); its API-error kind is never read.
    let mut results = 0;
    let mut unreviewed = Vec::new();
    for (version, case) in s2b5f1c_claude_failures() {
        for (at, frame) in s2b5_frames(&case) {
            if !s2b5f1c_api_error_result(&frame) {
                continue;
            }
            results += 1;
            let parts = s1e_run(&mut admitted(Mode::Claude, &version), &[(at, frame)]);
            unreviewed.extend(
                s1e_unreviewed(&parts)
                    .iter()
                    .map(|p| format!("{case} line {}: {}", at + 1, p.text)),
            );
            if s1e_unreviewed(&parts).is_empty() {
                assert!(
                    parts.iter().any(|p| p.activity.as_deref() == Some("usage")),
                    "{case} line {}: {parts:?}",
                    at + 1
                );
            }
        }
    }
    assert_eq!(
        results, 10,
        "the ten recorded results that carry an API-error kind"
    );
    assert!(
        unreviewed.is_empty(),
        "unreviewed_native_shape:\n{}",
        unreviewed.join("\n")
    );
}

#[test]
fn test_011_05_s2b5_fix1c_an_unknown_member_beside_the_api_error_result_members_is_still_unreviewed()
 {
    // Reviewing the two opens nothing: a third member beside them is the one finding, and so is each of the two inside
    // the result's usage.
    let case = "_provider-faults/claude/2.1.333/fault-usage-limit";
    let (at, frame) = s2b5_frames(case).swap_remove(3);
    assert!(
        frame["api_error_type"].is_string() && frame["api_error"].is_string(),
        "{case} line 4: {frame}"
    );
    let mut beside = frame.clone();
    beside["hoh_unreviewed_s2b5"] = json!(1);
    let mut mutants = vec![(beside, "hoh_unreviewed_s2b5")];
    for name in ["api_error_type", "api_error"] {
        let mut inside = frame.clone();
        inside["usage"][name] = frame[name].clone();
        mutants.push((inside, name));
    }
    for (mutant, name) in mutants {
        let parts = s1e_run(&mut admitted(Mode::Claude, "2.1.333"), &[(at, mutant)]);
        let found: Vec<_> = s1e_unreviewed(&parts).iter().map(|p| &p.text).collect();
        assert_eq!(found.len(), 1, "{name}: {parts:?}");
        assert!(
            found[0].matches("key outside the reviewed set").count() == 1
                && found[0].contains(&format!("\"{name}\": key outside the reviewed set")),
            "{name}: {found:?}"
        );
    }
}

#[test]
fn test_011_05_s2b5_fix1c_an_api_error_message_after_a_real_turn_is_never_usage_context_or_model() {
    // The owner's item 2 (DC-LIVESHAPE Amendment 3, PROTO-CLAUDE-APIERR): an API-error assistant message (model
    // "<synthetic>", zero usage) is never a usage sample, the context or the model. Composed: claude 2.1.333
    // read-file-success lines 1 to 6 as recorded, then _provider-faults 2.1.333 fault-unauthenticated lines 2 and 3 with
    // their session_id set to the turn's (so the session rules decide nothing; every other member as recorded).
    // Hand values from the recorded lines: the turn's newest main-loop message (line 5) used 2 + 285 + 17781 = 18068 of
    // claude-opus-5-5's 1000000 (result line 6: input 4, output 135, no total, cost 0.0593764). The failure's result
    // (line 8) is its own accounting: input 0, output 0, no total, cost 0, no modelUsage, so no limit and no model; its
    // context is the turn's 18068, never the synthetic message's 0 (DC-LIVESHAPE Amendment 4 D1, D4 variant X: the
    // API-error message is no main-loop block, so the current sample stays line 5's; docs/m4-native-public-streams.md,
    // Claude context sample item 1). The current model stays claude-opus-5-5.
    let turn = s2b5_frames("claude/2.1.333/read-file-success");
    let session = turn[0].1["session_id"].clone();
    let mut frames = turn.clone();
    for (at, mut frame) in s2b5_frames("_provider-faults/claude/2.1.333/fault-unauthenticated")
        .into_iter()
        .skip(1)
    {
        frame["session_id"] = session.clone();
        frames.push((at + 5, frame));
    }
    assert_eq!(frames.len(), 8);
    assert_eq!(
        (
            &frames[6].1["message"]["model"],
            &frames[6].1["is_api_error_message"]
        ),
        (&json!("<synthetic>"), &json!(true))
    );
    let turn_usage = PublicUsage {
        input_tokens: Some(4),
        output_tokens: Some(135),
        total_tokens: None,
        cost_usd: Some(0.0593764),
        context_used: Some(18068),
        context_limit: Some(1000000),
    };
    let failure_usage = PublicUsage {
        input_tokens: Some(0),
        output_tokens: Some(0),
        total_tokens: None,
        cost_usd: Some(0.0),
        context_used: Some(18068),
        context_limit: None,
    };
    for new in [admitted, admitted_coalescing] {
        let parts = s1e_run(&mut new(Mode::Claude, "2.1.333"), &frames);
        let usage: Vec<_> = parts
            .iter()
            .filter(|p| p.activity.as_deref() == Some("usage"))
            .map(|p| (p.received_offset, p.usage.clone(), p.model.clone()))
            .collect();
        assert_eq!(
            usage,
            vec![
                (
                    5,
                    Some(turn_usage.clone()),
                    Some("claude-opus-5-5".to_owned())
                ),
                (7, Some(failure_usage.clone()), None),
            ]
        );
        let models: Vec<_> = parts.iter().filter_map(|p| p.model.as_deref()).collect();
        assert!(
            !models.contains(&"<synthetic>"),
            "the synthetic model was published: {parts:?}"
        );
        assert_eq!(models.last(), Some(&"claude-opus-5-5"), "{models:?}");
    }
}

/// M4-T11 S2-b5 fix 1d (DC-LIVESHAPE Amendment 4 D1): claude 2.1.333 read-file-success lines 1 to 6 as recorded (a real
/// turn: its newest main-loop message, line 5, used 2 + 285 + 17781 = 18068 of claude-opus-5-5's context), then the
/// recorded final failure `case` from its line 2 on, each frame's `session_id` set to the turn's (the failure's own init,
/// line 1, is left out: a second session would decide the context by the session rules, not by this one). `change`
/// edits the failure's API-error assistant message (`is_api_error_message`) before it is fed.
fn s2b5f1d_turn_then(
    case: &str,
    change: impl Fn(&mut serde_json::Value),
) -> Vec<(u64, serde_json::Value)> {
    let turn = s2b5_frames("claude/2.1.333/read-file-success");
    let session = turn[0].1["session_id"].clone();
    let mut frames = turn;
    let mut failures = 0;
    for (at, mut frame) in s2b5_frames(case).into_iter().skip(1) {
        frame["session_id"] = session.clone();
        if frame["type"] == "assistant" && frame["is_api_error_message"] == true {
            failures += 1;
            change(&mut frame);
        }
        frames.push((at + 5, frame));
    }
    assert_eq!(failures, 1, "{case}: one API-error assistant message");
    frames
}

/// A usage part's `(offset, context_used, context_limit)`.
type S2b5f1dContext = (u64, Option<u64>, Option<u64>);

/// The usage parts' contexts and every model a part carries.
fn s2b5f1d_reading(parts: &[PublicPart]) -> (Vec<S2b5f1dContext>, Vec<String>) {
    let usage = parts
        .iter()
        .filter(|p| p.activity.as_deref() == Some("usage"))
        .map(|p| {
            let u = p.usage.as_ref().expect("a usage part's usage");
            (p.received_offset, u.context_used, u.context_limit)
        })
        .collect();
    (
        usage,
        parts.iter().filter_map(|p| p.model.clone()).collect(),
    )
}

#[test]
fn test_011_05_s2b5_fix1d_a_final_failure_after_a_real_turn_keeps_the_turns_context() {
    // D1 (variant X), on recorded lines: each of the twelve committed claude final failures after the real turn. Its
    // API-error message (model "<synthetic>", zero usage) is no main-loop block, so no model call produced context
    // after line 5: the failure's result reads the turn's 18068. The result names no model (modelUsage {}), so no
    // limit. Before fix 1d the refused API-error message was the newest unmeasured message (context unknown).
    let cases = s2b5f1c_claude_failures();
    assert_eq!(
        cases.len(),
        12,
        "eleven provider faults and claude/2.1.318/unauthenticated"
    );
    let mut wrong = Vec::new();
    for (_, case) in &cases {
        let frames = s2b5f1d_turn_then(case, |_| {});
        let last = frames.last().expect("a frame").0;
        assert_eq!(
            frames.last().expect("a frame").1["type"],
            "result",
            "{case}"
        );
        for new in [admitted, admitted_coalescing] {
            let parts = s1e_run(&mut new(Mode::Claude, "2.1.333"), &frames);
            let (usage, models) = s2b5f1d_reading(&parts);
            let want = vec![(5, Some(18068), Some(1000000)), (last, Some(18068), None)];
            if usage != want
                || models.iter().any(|m| m == "<synthetic>")
                || models.last().map(String::as_str) != Some("claude-opus-5-5")
            {
                wrong.push(format!(
                    "{case}: usage {usage:?} (want {want:?}), models {models:?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn test_011_05_s2b5_fix1d_the_flag_decides_not_the_model_name() {
    // D1: the flag, never the model string. _provider-faults/claude/2.1.333/fault-usage-limit lines 2 to 4 after the
    // turn, its API-error message (line 3) given a real model name and non-zero usage (7 + 11 + 23 = 41): still no
    // sample and no model source, so the result reads the turn's 18068 and no part names the planted model.
    let frames = s2b5f1d_turn_then("_provider-faults/claude/2.1.333/fault-usage-limit", |f| {
        f["message"]["model"] = json!("claude-sonnet-5-5");
        f["message"]["usage"]["input_tokens"] = json!(7);
        f["message"]["usage"]["cache_creation_input_tokens"] = json!(11);
        f["message"]["usage"]["cache_read_input_tokens"] = json!(23);
    });
    assert_eq!(frames.len(), 9);
    for new in [admitted, admitted_coalescing] {
        let parts = s1e_run(&mut new(Mode::Claude, "2.1.333"), &frames);
        let (usage, models) = s2b5f1d_reading(&parts);
        assert_eq!(
            usage,
            vec![(5, Some(18068), Some(1000000)), (8, Some(18068), None)]
        );
        assert!(
            !models.iter().any(|m| m == "claude-sonnet-5-5"),
            "{models:?}"
        );
        assert_eq!(models.last().map(String::as_str), Some("claude-opus-5-5"));
    }
}

#[test]
fn test_011_05_s2b5_fix1d_a_flag_that_is_no_boolean_is_unreviewed_and_still_a_main_loop_message() {
    // D1: only JSON true is the flag. The same line 3 with `is_api_error_message` "true" (a string) or 1, and real usage
    // (7 + 11 + 23 = 41): the guard refuses the frame (unreviewed_native_shape, nothing of it published), and as a
    // main-loop message the guard refused it is the newest message, unmeasured (docs item 5): the result's context is
    // unknown, never the turn's 18068 and never 41.
    for flag in [json!("true"), json!(1)] {
        let frames = s2b5f1d_turn_then("_provider-faults/claude/2.1.333/fault-usage-limit", |f| {
            f["is_api_error_message"] = flag.clone();
            f["message"]["model"] = json!("claude-sonnet-5-5");
            f["message"]["usage"]["input_tokens"] = json!(7);
            f["message"]["usage"]["cache_creation_input_tokens"] = json!(11);
            f["message"]["usage"]["cache_read_input_tokens"] = json!(23);
        });
        for new in [admitted, admitted_coalescing] {
            let parts = s1e_run(&mut new(Mode::Claude, "2.1.333"), &frames);
            let refused = s1e_unreviewed(&parts);
            assert_eq!(refused.len(), 1, "{flag}: {parts:?}");
            assert!(
                refused[0].text.contains("is_api_error_message"),
                "{flag}: {:?}",
                refused[0].text
            );
            assert!(
                !parts
                    .iter()
                    .any(|p| p.received_offset == 7 && p.kind == PublicKind::Message),
                "{flag}: {parts:?}"
            );
            let (usage, models) = s2b5f1d_reading(&parts);
            assert_eq!(
                usage,
                vec![(5, Some(18068), Some(1000000)), (8, None, None)],
                "{flag}"
            );
            assert!(
                !models.iter().any(|m| m == "claude-sonnet-5-5"),
                "{flag}: {models:?}"
            );
        }
    }
}

/// The text of claude's API-error message after a request rejected with 429 (2.1.325 and 2.1.333 alike).
const S2B5F1E_429: &str = "API Error: Request rejected (429) \u{b7} Number of request tokens has exceeded your per-minute rate limit";
/// Its text after a 503; the fake provider's port differs per recording.
const S2B5F1E_503: &str = "API Error: 503 Overloaded. This is a server-side issue, usually temporary \u{2014} try again in a moment. If it persists, check your inference gateway (127.0.0.1:";
/// Its text when no login is configured.
const S2B5F1E_LOGIN: &str = "Not logged in \u{b7} Please run /login";

/// M4-T11 S2-b5 fix 1e (DC-LIVESHAPE Amendment 4 D2): each committed claude final failure, `(version, case, line, text)`:
/// the 1-based line of its API-error assistant message and that message's text, copied BY HAND from the recordings
/// (stdout.jsonl), never read from them by the test.
fn s2b5f1e_failures() -> Vec<(&'static str, String, u64, String)> {
    [
        ("2.1.325", "fault-429-retry-after-long", 2, S2B5F1E_429.to_owned()),
        ("2.1.325", "fault-429-retry-after-short", 4, S2B5F1E_429.to_owned()),
        ("2.1.325", "fault-503-retry-after-long", 2, format!("{S2B5F1E_503}37923).")),
        (
            "2.1.325",
            "fault-usage-limit",
            3,
            "You've hit your 5-hour limit \u{b7} resets 8:17am (America/New_York)".to_owned(),
        ),
        (
            "2.1.333",
            "fault-401-authentication",
            4,
            "Invalid API key \u{b7} Fix external API key".to_owned(),
        ),
        (
            "2.1.333",
            "fault-403-permission",
            2,
            "Failed to authenticate. API Error: 403 Your API key does not have permission to use the specified resource."
                .to_owned(),
        ),
        ("2.1.333", "fault-429-retry-after-long", 2, S2B5F1E_429.to_owned()),
        ("2.1.333", "fault-429-retry-after-short", 4, S2B5F1E_429.to_owned()),
        ("2.1.333", "fault-503-retry-after-long", 2, format!("{S2B5F1E_503}42411).")),
        ("2.1.333", "fault-unauthenticated", 2, S2B5F1E_LOGIN.to_owned()),
        (
            "2.1.333",
            "fault-usage-limit",
            3,
            "You've hit your 5-hour limit \u{b7} resets 2:01pm (America/New_York)".to_owned(),
        ),
        ("2.1.318", "unauthenticated", 2, S2B5F1E_LOGIN.to_owned()),
    ]
    .into_iter()
    .map(|(version, case, line, text)| {
        let base = match case {
            "unauthenticated" => "claude",
            _ => "_provider-faults/claude",
        };
        (version, format!("{base}/{version}/{case}"), line, text)
    })
    .collect()
}

/// The one part a claude API-error message may publish, as `(kind, activity, native_item_id, block_key, offset, text,
/// complete, redacted, model, speaker)`.
type S2b5f1eShown = (
    PublicKind,
    Option<String>,
    String,
    String,
    u64,
    String,
    bool,
    bool,
    Option<String>,
    Option<String>,
);

fn s2b5f1e_shown(p: &PublicPart) -> S2b5f1eShown {
    (
        p.kind,
        p.activity.clone(),
        p.native_item_id.clone(),
        p.block_key.clone(),
        p.received_offset,
        p.text.clone(),
        p.complete,
        p.redacted,
        p.model.clone(),
        p.speaker.clone(),
    )
}

/// What D2 shows for the message at `offset`: one complete error Diagnostic `error/<offset>`, no model, no speaker.
fn s2b5f1e_error(offset: u64, text: &str, redacted: bool) -> S2b5f1eShown {
    (
        PublicKind::Diagnostic,
        Some("error".to_owned()),
        format!("error/{offset}"),
        format!("error/{offset}"),
        offset,
        text.to_owned(),
        true,
        redacted,
        None,
        None,
    )
}

#[test]
fn test_011_05_s2b5_fix1e_the_api_error_text_is_one_redacted_error_diagnostic() {
    // DC-LIVESHAPE Amendment 4 D2, the display: _provider-faults/claude/2.1.333/fault-usage-limit lines 2 to 4 after the
    // real turn (s2b5f1d_turn_then), the API-error message (line 3) at offset 7. Its text is one complete error
    // Diagnostic at its offset, with the error diagnostics' redaction, never a Message part (assistant speech), and it
    // carries no model. A secret line planted in the text is redacted whole. Hand values: the recorded text, and the
    // turn's context 18068 (2 + 285 + 17781) at the turn's result (5) and the failure's result (8).
    let recorded = "You've hit your 5-hour limit \u{b7} resets 2:01pm (America/New_York)";
    let planted = "API Error: 401\napi_key=hoh-s2b5f1e-not-a-key";
    for (text, want, redacted) in [
        (None, recorded, false),
        (Some(planted), "API Error: 401\n[redacted]", true),
    ] {
        let frames = s2b5f1d_turn_then("_provider-faults/claude/2.1.333/fault-usage-limit", |f| {
            if let Some(text) = text {
                f["message"]["content"][0]["text"] = json!(text);
            }
        });
        assert_eq!(frames[7].0, 7);
        for new in [admitted, admitted_coalescing] {
            let parts = s1e_run(&mut new(Mode::Claude, "2.1.333"), &frames);
            let refused: Vec<_> = s1e_unreviewed(&parts).iter().map(|p| &p.text).collect();
            assert!(refused.is_empty(), "unreviewed_native_shape: {refused:?}");
            let shown: Vec<_> = parts
                .iter()
                .filter(|p| p.received_offset == 7)
                .map(s2b5f1e_shown)
                .collect();
            assert_eq!(shown, vec![s2b5f1e_error(7, want, redacted)]);
            assert!(
                !parts
                    .iter()
                    .any(|p| p.kind == PublicKind::Message && p.text.contains("5-hour limit")),
                "{parts:?}"
            );
            let (usage, models) = s2b5f1d_reading(&parts);
            assert_eq!(
                usage,
                vec![(5, Some(18068), Some(1000000)), (8, Some(18068), None)]
            );
            assert_eq!(models.last().map(String::as_str), Some("claude-opus-5-5"));
        }
    }
}

#[test]
fn test_011_05_s2b5_fix1e_every_recorded_final_failure_shows_its_error_once() {
    // D2 on every committed claude final failure, each as Claude wrote it: no unreviewed shape and no gap; the API-error
    // message's text is the attempt's one error Diagnostic, at the message's offset (line - 1) with the hand-copied
    // text; no part is assistant speech and no part names a model (the result names none: modelUsage {}).
    let cases = s2b5f1e_failures();
    assert_eq!(
        cases.iter().map(|c| c.1.clone()).collect::<Vec<_>>(),
        s2b5f1c_claude_failures()
            .into_iter()
            .map(|(_, case)| case)
            .collect::<Vec<_>>(),
        "the hand table names every committed final failure"
    );
    let mut wrong = Vec::new();
    for (version, case, line, text) in &cases {
        for new in [admitted, admitted_coalescing] {
            let parts = s1e_run(&mut new(Mode::Claude, version), &s2b5_frames(case));
            let errors: Vec<_> = parts
                .iter()
                .filter(|p| p.activity.as_deref() == Some("error"))
                .map(s2b5f1e_shown)
                .collect();
            if errors != vec![s2b5f1e_error(line - 1, text, false)]
                || !s1e_unreviewed(&parts).is_empty()
                || parts.iter().any(|p| {
                    p.kind == PublicKind::Gap || p.kind == PublicKind::Message || p.model.is_some()
                })
            {
                wrong.push(format!("{case}: errors {errors:?}; parts {parts:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn test_011_05_s2b5_fix1e_an_unknown_member_beside_the_api_error_members_is_still_unreviewed() {
    // DC-LIVESHAPE L4 (c): reviewing the recorded members opens nothing. fault-usage-limit line 3 carries all six; one
    // more member beside them, or one of them inside the message, is the one finding, and nothing of the frame is shown.
    let case = "_provider-faults/claude/2.1.333/fault-usage-limit";
    let (at, frame) = s2b5_frames(case).swap_remove(2);
    assert_eq!(frame["is_api_error_message"], json!(true), "{case} line 3");
    let mut beside = frame.clone();
    beside["hoh_unreviewed_s2b5"] = json!(1);
    let mut mutants = vec![(beside, "hoh_unreviewed_s2b5")];
    for name in [
        "is_api_error_message",
        "error",
        "api_error_status",
        "api_error_type",
        "api_error",
        "api_error_params",
    ] {
        assert!(frame.get(name).is_some(), "{case} line 3: {name}");
        let mut inside = frame.clone();
        inside["message"][name] = frame[name].clone();
        mutants.push((inside, name));
    }
    for (mutant, name) in mutants {
        let parts = s1e_run(&mut admitted(Mode::Claude, "2.1.333"), &[(at, mutant)]);
        let found: Vec<_> = s1e_unreviewed(&parts).iter().map(|p| &p.text).collect();
        assert_eq!(found.len(), 1, "{name}: {parts:?}");
        assert!(
            found[0].matches("key outside the reviewed set").count() == 1
                && found[0].contains(&format!("\"{name}\": key outside the reviewed set")),
            "{name}: {found:?}"
        );
        assert!(
            !parts.iter().any(|p| p.activity.as_deref() == Some("error")),
            "{name}: {parts:?}"
        );
    }
}

#[test]
fn test_011_05_s2b5_fix1e_the_product_table_reviews_the_api_error_members_with_their_types() {
    // DC-LIVESHAPE Amendment 4 D2 and Q4: is_api_error_message is mapped (boolean); error, api_error_status,
    // api_error_type, api_error and api_error_params are reviewed_ignored. The table has no type slot for an ignored
    // member, so its sources text states each type with the recording line that shows it.
    let path = format!(
        "{}/../../tests/fixtures/protocol/families/claude-stream-json-v1/reviewed-keys.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let table: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect(&path)).expect("JSON");
    let assistant = &table["frames"]["assistant"];
    assert_eq!(
        assistant["mapped"]["is_api_error_message"],
        json!("boolean")
    );
    let ignored: Vec<_> = assistant["reviewed_ignored"]
        .as_array()
        .expect("reviewed_ignored")
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    let sources = table["sources"].as_str().expect("sources");
    for (name, typed) in [
        ("error", ", error (a string"),
        ("api_error_status", ", api_error_status (an integer"),
        ("api_error_type", ", api_error_type (a string"),
        ("api_error", ", api_error (a string"),
        ("api_error_params", "api_error_params (an object"),
    ] {
        assert!(ignored.contains(&name), "{name}: {ignored:?}");
        assert!(sources.contains(typed), "{typed}");
    }
    assert!(
        sources.contains("is_api_error_message (a boolean")
            && sources.contains("fault-usage-limit")
            && sources.contains("line 3"),
        "{sources}"
    );
}

/// How long the kernel has kept this thread waiting for a CPU. Nothing else of a window's time is the machine's
/// (T10S3P2-R-500): what the product runs, sleeps or waits for on this thread is not in it.
pub(crate) fn waited() -> Duration {
    let of_thread = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap();
    Duration::from_nanos(of_thread.split(' ').nth(1).unwrap().parse().unwrap())
}

/// The CPU time of the other threads of this process.
fn of_other_threads() -> Duration {
    use rustix::time::{ClockId, clock_gettime};
    let [thread, process] = [ClockId::ThreadCPUTime, ClockId::ProcessCPUTime].map(|clock| {
        let ts = clock_gettime(clock);
        Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
    });
    process.saturating_sub(thread)
}

// TEST-015-05. Drive the same Normalizer deadline and Tokio timer as process::read_stdout.
// Measure the diagnostic alongside the original upper bound around the take. Each of the 40 windows holds, none is made
// again: its time without the time this thread was ready and had no CPU is in the bound. The test runs in a process of its
// own, where no other thread runs, so another process had that CPU.
#[tokio::test]
async fn test_015_05_real_timer() {
    const NAME: &str = "public_stream::tests::test_015_05_real_timer";
    const ALONE: &str = "HOH_TEST_REAL_TIMER_ALONE";
    if std::env::var_os(ALONE).is_none() {
        let ran = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
            .env(ALONE, "1")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&ran.stdout) + String::from_utf8_lossy(&ran.stderr);
        assert!(ran.status.success() && said.contains("1 passed"), "{said}");
        eprintln!("{said}");
        return;
    }
    let delta = json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":"a\n"}});
    for loaded in [false, true] {
        let mut n = admitted_coalescing(Mode::CodexAppServer, "0.166.0");
        let log = Arc::new(WindowLog::default());
        n.windows = Some(log.clone());
        let mut no_cpu = Vec::new();
        let mut elapsed = Vec::new();
        for i in 0..40 {
            let (waited_before, others_before) = (waited(), of_other_threads());
            let opened = Instant::now();
            assert!(n.feed_at(&delta, i * 2, opened).is_empty());
            assert!(n.feed(&delta, i * 2 + 1).is_empty());
            let deadline = n.next_flush_deadline().unwrap();
            assert_eq!(deadline - opened, Duration::from_millis(40), "window {i}");
            let timer = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline));
            // Competing 1 ms slices on the same executor, yielding between them.
            let work = async {
                for _ in 0..100 {
                    let until = Instant::now() + Duration::from_millis(1);
                    while Instant::now() < until {
                        std::hint::spin_loop();
                    }
                    tokio::task::yield_now().await;
                }
            };
            tokio::select! {
                biased;
                () = timer => (),
                () = work, if loaded => panic!("timer starved"),
            }
            assert_eq!(n.flush_due(Instant::now())[0].text, "a\na\n");
            let closed = Instant::now();
            let of_machine = waited() - waited_before;
            let others = of_other_threads().saturating_sub(others_before);
            assert!(others <= Duration::from_millis(1), "window {i}: {others:?}");
            let window = log.0.lock().unwrap().pop().unwrap();
            assert_eq!(window.reason, "time");
            let measured = Duration::from_nanos(window.closed_ns - window.opened_ns);
            assert!(
                measured.max(closed - opened) <= COALESCE_WINDOW + of_machine,
                "window {i}: {measured:?}, {:?}, no CPU for {of_machine:?}",
                closed - opened
            );
            no_cpu.push(of_machine.as_nanos());
            elapsed.push(measured.as_nanos());
        }
        eprintln!("loaded={loaded} no_cpu_ns={no_cpu:?} elapsed_ns={elapsed:?}");
    }
}

#[test]
fn test_015_05_deadline_and_first_size_crossing() {
    assert_eq!(COALESCE_WINDOW, Duration::from_millis(50));
    assert_eq!(COALESCE_BYTES, 16384);
    let mut n = admitted_coalescing(Mode::CodexAppServer, "0.166.0");
    let delta = |text: &str| json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":text}});
    let now = Instant::now();
    assert!(n.feed_at(&delta(&"x".repeat(16383)), 0, now).is_empty());
    assert_eq!(n.feed_at(&delta("y\n"), 1, now)[0].text.len(), 16385);
    assert!(n.feed_at(&delta("z\n"), 2, now).is_empty());
    let deadline = n.next_flush_deadline().unwrap();
    assert!(n.flush_due(deadline - Duration::from_nanos(1)).is_empty());
    assert_eq!(n.flush_due(deadline)[0].text, "z\n");
    assert!(deadline < now + COALESCE_WINDOW, "no timer margin");
}

#[derive(Default, Debug)]
struct WindowLog(std::sync::Mutex<Vec<MergeWindow>>);
impl WindowSink for WindowLog {
    fn record(&self, window: MergeWindow) {
        self.0.lock().unwrap().push(window);
    }
}

#[test]
fn test_015_05_each_take_once_before_drain() {
    let log = Arc::new(WindowLog::default());
    let (mut sender, _undrained) = channel(
        Mode::CodexAppServer,
        &admission(Mode::CodexAppServer, "0.166.0"),
    );
    sender.observe_windows(log.clone());
    let mut n = sender.live_normalizer();
    let delta = |id: &str, text: &str| json!({"method":"item/agentMessage/delta","params":{"itemId":id,"delta":text}});
    let t = Instant::now();
    let before = monotonic_ns();
    assert!(n.flush().is_empty());
    assert!(log.0.lock().unwrap().is_empty());
    n.feed_at(&delta("a", "one\n"), 0, t);
    let next = t + COALESCE_WINDOW;
    // Even on another delta, first take the overdue window. Block changes and
    // explicit boundaries also close a window whose tail publishes no part yet.
    n.feed_at(&delta("a", "two"), 1, next);
    n.feed_at(&delta("b", "abc"), 2, next);
    n.flush_text();
    n.feed_at(&delta("a", "!"), 3, next);
    n.feed_at(&json!({"method":"item/completed","params":{"item":{"type":"agentMessage","id":"a","text":"one\ntwo!中"}}}),4,next);
    n.feed_at(&delta("c", &"a".repeat(16383)), 5, next);
    n.feed_at(&delta("c", "b\n"), 6, next);
    n.feed_at(&delta("d", "tail"), 7, next);
    n.flush();
    n.flush();
    let after = monotonic_ns();
    let got = log.0.lock().unwrap();
    assert_eq!(
        got.iter()
            .map(|w| (
                w.ordinal,
                w.reason,
                w.first,
                w.last,
                w.bytes,
                w.last_delta_bytes
            ))
            .collect::<Vec<_>>(),
        [
            (1, "time", 0, 4, 4, 4),
            (2, "boundary", 4, 7, 3, 3),
            (3, "boundary", 0, 3, 3, 3),
            (4, "end", 7, 11, 4, 3),
            (5, "size", 0, 16385, 16385, 2),
            (6, "end", 0, 4, 4, 4),
        ]
    );
    assert_eq!(got[0].item_sha256, got[3].item_sha256);
    assert_ne!(got[0].item_sha256, got[2].item_sha256);
    assert!(got.iter().all(|w| before <= w.opened_ns
        && w.opened_ns <= w.closed_ns
        && w.closed_ns <= after
        && !w.discarded));
}

#[test]
fn test_015_05_discard_is_visible_without_text() {
    let mut n = admitted_coalescing(Mode::CodexAppServer, "0.166.0");
    let log = Arc::new(WindowLog::default());
    n.windows = Some(log.clone());
    n.feed(&json!({"method":"item/agentMessage/delta","params":{"itemId":"opaque","delta":"private body"}}), 0);
    n.taint("message/opaque", 1);
    n.flush();
    let got = log.0.lock().unwrap();
    assert_eq!(got.len(), 1);
    assert!(got[0].discarded);
    let wire = serde_json::to_string(&got[0]).unwrap();
    assert!(!wire.contains("private") && !wire.contains("opaque"));
}

#[test]
fn test_015_05_observation_preserves_parts_and_deadlines_through_for_mode() {
    let now = Instant::now();
    let delta = |text: &str| json!({"method":"item/agentMessage/delta","params":{"itemId":"m","delta":text}});
    let log = Arc::new(WindowLog::default());
    let trace = |observed| {
        let mode = Mode::CodexAppServer;
        let (mut sender, _rx) = channel(mode, &admission(mode, "0.166.0"));
        if observed {
            sender.observe_windows(log.clone());
        }
        let mut reader = sender.for_mode(mode).live_normalizer();
        let due = now + COALESCE_TIMER;
        assert!(reader.feed_at(&delta("one\n"), 0, now).is_empty());
        assert_eq!(reader.next_flush_deadline(), Some(due));
        let mut parts = vec![];
        for (at, frames) in [
            (due, reader.feed_at(&delta("two\n"), 1, due)),
            (
                due,
                reader.feed_at(&delta(&"a".repeat(COALESCE_BYTES)), 2, due),
            ),
            (due, reader.flush()),
        ] {
            parts.extend(frames.into_iter().map(|part| (at, part)));
        }
        parts
    };
    let plain = trace(false);
    assert!(!plain.is_empty() && log.0.lock().unwrap().is_empty());
    assert_eq!(trace(true), plain);
    let windows = log.0.lock().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!((windows[0].reason, windows[1].reason), ("time", "size"));
    // The very same frame enters before the due take and starts the next window.
    assert!(windows[1].opened_ns <= windows[0].closed_ns);
}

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
    assert!(n.flush_due(t0 + Duration::from_millis(49)).is_empty());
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
/// carries a `[redacted]` marker (the texts here never contain one themselves); returns the concatenation.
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
    let combined = assert_parts_contiguous_and_flagged(parts, label);
    assert_eq!(combined, redact(full).0, "{label}: streamed == batch");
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
            "公开流 unreviewed_native_shape：族 claude-stream-json-v1 rev 3；原因：",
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
        "公开流 unreviewed_native_shape：族 claude-stream-json-v1 rev 3；原因：\nassistant/\"authorization\": key outside the reviewed set"
    );
    assert!(!diagnostics[0].redacted);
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
    // Padding crosses 32 KiB and puts the next early cut inside the credential if the retained window shrinks by one byte.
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

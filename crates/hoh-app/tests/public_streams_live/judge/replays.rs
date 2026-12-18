//! DC-S2C-JUDGE: recorded native frames through the product normaliser, never hand-written persisted parts.
use super::*;
use hoh_agents::compat::{self, Agent, AgentEntry, CompatManifest, Suite, SuiteCase, SuiteStatus};
use hoh_agents::public_stream::{Mode, Normalizer};
use serde_json::json;
use std::collections::BTreeMap;
use std::time::Instant;

fn normalizer(mode: Mode, version: &str, coalesce: bool) -> Normalizer {
    granted(mode, None, version, coalesce)
}

/// The product normaliser of `mode` under the real admission of an entry whose suite passed every case of `family`
/// (`None`: the transport's first active family, as for every recording above), coalescing or not (DC-S2C-HELD).
pub(super) fn granted(
    mode: Mode,
    family: Option<&str>,
    version: &str,
    coalesce: bool,
) -> Normalizer {
    let transport = mode.transport();
    let agent = match mode {
        Mode::Claude => Agent::Claude,
        Mode::Pi => Agent::Pi,
        _ => Agent::Codex,
    };
    let table = compat::public::table().expect("family table");
    let family = match family {
        Some(id) => table.family(id).expect("this build's family"),
        None => table
            .of(transport)
            .find(|f| f.active)
            .expect("active family"),
    };
    let mut cases: Vec<_> = std::iter::once("probe")
        .chain(compat::fixtures::CASES)
        .chain(["read_only"])
        .map(|case| SuiteCase {
            case: case.into(),
            status: SuiteStatus::Pass,
        })
        .collect();
    cases.extend(family.cases.iter().map(|case| SuiteCase {
        case: compat::public::case_name(transport, &family.id, case),
        status: SuiteStatus::Pass,
    }));
    let entry = AgentEntry {
        cli_version: version.into(),
        launcher_path: "/fixture/launcher".into(),
        launcher_sha256: "1".repeat(64),
        implementation_path: "/fixture/implementation".into(),
        implementation_sha256: "2".repeat(64),
        transport,
        help_sha256: "3".repeat(64),
        schema_sha256: None,
        capabilities: BTreeMap::new(),
        suite: Suite {
            status: SuiteStatus::Pass,
            fixture_set_sha256: compat::SUITE_SET_SHA256.clone(),
            run_at: Some(Some("2026-12-07T00:00:00Z".into())),
            cases: Some(cases),
        },
    };
    let manifest = CompatManifest::new([(agent, entry.clone())].into());
    let admission = compat::admission::Admission::of(
        Some(&manifest),
        agent,
        &entry,
        &compat::SUITE_SET_SHA256,
        None,
    );
    let grant = admission.grant(transport);
    assert!(
        grant.granted().is_some(),
        "fixture authorization: {grant:?}"
    );
    if coalesce {
        Normalizer::admitted_coalescing(&grant)
    } else {
        Normalizer::admitted(&grant)
    }
}

pub(super) fn replay(mode: Mode, version: &str, raw: &[u8], coalesce: bool) -> Vec<Part> {
    replay_with(mode, normalizer(mode, version, coalesce), raw)
}

/// The family whose frame reader the live host installs for `mode`'s transport ([`native::frames`]: both App Server
/// families read alike).
pub(super) fn reader_family(mode: Mode) -> native::Family {
    match mode {
        Mode::Claude => native::Family::Claude,
        Mode::Pi => native::Family::Pi,
        Mode::CodexAppServer => native::Family::Codex,
        Mode::CodexExec => native::Family::Exec,
    }
}

/// The frames of `raw` as the product's frame reader yields them for `mode` (DC-S2C-FRAMES: [`native::frames`], the
/// judge's one source, configured as the live host configures it), each with the received offset the product's stdout
/// reader gives it: the product's own numbering, never re-derived from byte positions (DC-S2C-E2E).
pub(super) fn product_frames(mode: Mode, raw: &[u8]) -> Vec<(u64, hoh_agents::frame::Frame)> {
    native::frames(reader_family(mode), raw)
}

/// The attempt a replay's parts belong to: the parent of the block ids they carry ([`replay_with`]).
pub(super) const REPLAY_ATTEMPT: &str = "REPLAY/attempt-1";

/// Every frame of `raw` through `normalizer` at its received offset ([`product_frames`]), then its flush: the parts it
/// publishes, each with the block id the product persists for its block key under [`REPLAY_ATTEMPT`]
/// ([`persisted_block`]). The frames are `mode`'s reader's ([`product_frames`]); the recordings' frames are JSON lines
/// the reader gives whole, and any other frame (skipped, reduced, cut short, refused, or no JSON) is refused here, not
/// replayed by a model of the product's handling of it (process.rs `normalise` writes its gaps: the end-to-end
/// arbiter judges those on what the product wrote).
pub(super) fn replay_with(mode: Mode, mut normalizer: Normalizer, raw: &[u8]) -> Vec<Part> {
    let mut native = Vec::new();
    let now = Instant::now();
    for (at, frame) in product_frames(mode, raw) {
        let hoh_agents::frame::Frame::Line(line) = frame else {
            panic!("the replays drive JSON lines only: {frame:?} at {at}");
        };
        let frame: Value = serde_json::from_slice(&line).expect("a JSON frame");
        native.extend(normalizer.feed_at(&frame, at, now));
    }
    native.extend(normalizer.flush());
    native
        .into_iter()
        .enumerate()
        .map(|(seq, p)| Part {
            seq: seq as u64 + 1,
            kind: p.kind.event_kind().into(),
            block_id: persisted_block(REPLAY_ATTEMPT, &p.native_stream, &p.block_key),
            attempt_id: REPLAY_ATTEMPT.to_owned(),
            native_stream: p.native_stream,
            native_item_id: p.native_item_id,
            part: p.part,
            received_offset: Some(p.received_offset),
            first_offset: p.first_offset,
            speaker: p.speaker,
            activity: p.activity,
            name: p.name,
            usage: p.usage.map(|u| serde_json::to_value(u).expect("usage")),
            complete: p.complete,
            current: true,
            text: p.text,
            stream: p.stream,
            withheld_bytes: None,
        })
        .collect()
}

pub(super) fn recording(path: &str) -> Vec<u8> {
    std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/protocol")
            .join(path),
    )
    .expect(path)
}
fn mode_for(agent: &str, case: &str) -> Mode {
    match agent {
        "claude" => Mode::Claude,
        "pi" => Mode::Pi,
        "codex" if case.starts_with("exec") => Mode::CodexExec,
        "codex" => Mode::CodexAppServer,
        _ => unreachable!(),
    }
}
fn family(mode: Mode) -> &'static str {
    match mode {
        Mode::Claude => "claude-stream-json-v1",
        Mode::Pi => "pi-rpc-v1",
        Mode::CodexExec => "codex-exec-v1",
        Mode::CodexAppServer => "codex-app-server-v1",
    }
}

/// Amendment 12 K2 as DC-LIVESHAPE Amendment 4 D4 changed it. `claude/2.1.318/unauthenticated/stdout.jsonl` line 2
/// is a recorded API-error assistant (`error`, a string, and `is_api_error_message`, JSON true). Until S2-b5 fix 1e
/// both members were outside the J2 table, the frame outside G, and both coalesce modes exactly
/// `non-conformant assistant, 2`. Fix 1e admitted them (D2): the judge reads the frame as one error diagnostic
/// (native.rs) and never as a sample (claude_context.rs rule 1a), so both coalesce modes are now exactly `Ok(())`, D4's
/// stated consequence. The other 40 recordings stay accepted.
#[test]
fn fix2_judge_accepts_every_real_recording_through_product_normalizer_p4() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/protocol");
    let mut used = Vec::new();
    let mut failures = Vec::new();
    for agent in ["claude", "codex", "pi"] {
        for version in std::fs::read_dir(root.join(agent)).expect("agent recordings") {
            let version = version.expect("version");
            if !version.path().is_dir() {
                continue;
            }
            for case in std::fs::read_dir(version.path()).expect("cases") {
                let path = case.expect("case").path().join("stdout.jsonl");
                if !path.is_file() {
                    continue;
                }
                let name = path
                    .strip_prefix(&root)
                    .expect("relative")
                    .to_string_lossy()
                    .into_owned();
                let mode = mode_for(
                    agent,
                    path.parent()
                        .expect("case")
                        .file_name()
                        .expect("name")
                        .to_str()
                        .expect("utf8"),
                );
                let raw = std::fs::read(&path).expect("recording");
                let api_error = name == "claude/2.1.318/unauthenticated/stdout.jsonl";
                for coalesce in [false, true] {
                    let parts =
                        replay(mode, &version.file_name().to_string_lossy(), &raw, coalesce);
                    assert!(!parts.is_empty(), "{name}: no product parts");
                    let usage = raw_usage_holds(family(mode), &raw, &parts);
                    if api_error {
                        if usage != Ok(()) {
                            failures.push(format!(
                                "{name} coalesce={coalesce} usage: {usage:?}, want exactly Ok(()) (DC-LIVESHAPE Amendment 4 D4)"
                            ));
                        }
                    } else if let Err(why) = usage {
                        failures.push(format!("{name} coalesce={coalesce} usage: {why}"));
                    }
                    let mut checks = vec![
                        ("identity", parts_locate_frames(&parts, &raw)),
                        (
                            "native_end",
                            no_invented_complete(&parts, |p| native_end_after(&parts, p, &raw)),
                        ),
                    ];
                    for p in parts.iter().filter(|p| {
                        p.kind == "public.message"
                            && p.speaker.as_deref() == Some("assistant")
                            && !p.text.is_empty()
                    }) {
                        checks.push((
                            "text",
                            markers_hold(std::slice::from_ref(p), &raw, &p.text, &[]),
                        ));
                    }
                    for (check, result) in checks {
                        if let Err(why) = result {
                            failures.push(format!("{name} coalesce={coalesce} {check}: {why}"));
                        }
                    }
                }
                used.push(name);
            }
        }
    }
    used.sort();
    println!("recordings ({}):\n{}", used.len(), used.join("\n"));
    assert_eq!(used.len(), 41, "the API-error recording and 40 others");
    assert!(
        used.iter()
            .any(|p| p == "claude/2.1.318/unauthenticated/stdout.jsonl"),
        "the API-error recording was not replayed"
    );
    assert!(
        used.iter()
            .any(|p| p == "claude/2.1.333/read-file-success/stdout.jsonl")
    );
    assert!(
        used.iter()
            .any(|p| p == "claude/2.1.318/sigint-cancel/stdout.jsonl")
    );
    assert!(
        used.iter()
            .any(|p| p == "codex/0.174.0/app-server-read-file-success/stdout.jsonl")
    );
    assert!(
        used.iter()
            .any(|p| p == "pi/1.8.0/rpc-read-file-success/stdout.jsonl")
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Amendment 12 K2, J6b-style lock. No product test asserts the user-visible context
/// value of `claude/2.1.318/unauthenticated`. The hand is JSON null.
///
/// docs/m4-native-public-streams.md, "Claude 的上下文样本：先认身份，再看用量": item 2
/// registers a main-loop block the reviewed-key guard refuses and publishes none of its
/// content; item 5 says that first block leaves `context_used` null. The same section
/// persists every unknown case as `context_used = null`, and the projection gives
/// `context = null` with reason `missing_used`. Line 2 was that block until S2-b5 fix 1e: `parent_tool_use_id`
/// is JSON null, and `error` plus `is_api_error_message` sat outside the reviewed table. Since fix 1d and 1e it is a
/// reviewed API-error message, which item 1 does not count as a main-loop block (DC-LIVESHAPE Amendment 4 D1, D2):
/// the attempt has no sample, so the hand stays null. This test does not edit the producer.
#[test]
fn fix4b_k2_unauthenticated_producer_context_is_null() {
    let raw = recording("claude/2.1.318/unauthenticated/stdout.jsonl");
    for coalesce in [false, true] {
        let parts = replay(Mode::Claude, "2.1.318", &raw, coalesce);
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
        assert_eq!(
            usages.len(),
            1,
            "coalesce={coalesce}: usage parts {}",
            usages.len()
        );
        assert_eq!(
            got,
            Some(json!(null)),
            "coalesce={coalesce}: producer context_used {got:?}, hand null"
        );
    }
}

#[test]
fn fix2_judge_refuses_sigint_invented_complete_p4a() {
    let raw = recording("claude/2.1.318/sigint-cancel/stdout.jsonl");
    let parts = replay(Mode::Claude, "2.1.318", &raw, true);
    let mut forged = parts
        .iter()
        .find(|p| p.kind == "public.tool_started")
        .expect("tool")
        .clone();
    forged.complete = true;
    assert!(
        no_invented_complete(&[forged], |p| native_end_after(&parts, p, &raw)).is_err(),
        "Claude result must not end unfinished tool_use"
    );
}

#[test]
fn fix2_judge_refuses_wrong_codex_id_and_pi_call_p4bc() {
    for (mode, version, path, id) in [
        (
            Mode::CodexAppServer,
            "0.174.0",
            "codex/0.174.0/app-server-read-file-success/stdout.jsonl",
            "item/completed/forged-item",
        ),
        (
            Mode::Pi,
            "1.8.0",
            "pi/1.8.0/rpc-read-file-success/stdout.jsonl",
            "tool_execution_end/forged-call",
        ),
    ] {
        let raw = recording(path);
        let _ = version;
        // This checkout's guard may keep newer command fields private. Forge at the real tool-end frame (its received
        // offset), independently of whether that positive product run published a tool or a gap there.
        let at = product_frames(mode, &raw)
            .into_iter()
            .find_map(|(here, frame)| {
                let hoh_agents::frame::Frame::Line(line) = frame else {
                    return None;
                };
                let value: Value = serde_json::from_slice(&line).ok()?;
                let end = match mode {
                    Mode::CodexAppServer => {
                        value["method"] == "item/completed"
                            && value["params"]["item"]["type"] == "commandExecution"
                    }
                    Mode::Pi => value["type"] == "tool_execution_end",
                    _ => false,
                };
                end.then_some(here)
            })
            .expect("recorded native tool end");
        let stream = if mode == Mode::Pi {
            "pi"
        } else {
            "codex-app-server"
        };
        let p = Part::of(
            1,
            "public.tool_completed",
            &json!({"native_stream":stream,"native_item_id":id,"received_offset":at}),
            String::new(),
        );
        assert!(
            parts_locate_frames(&[p], &raw).is_err(),
            "{path}: forged identity accepted"
        );
    }
}

#[test]
fn fix2_judge_refuses_usage_value_forgery_p4d() {
    for (mode, version, path) in [
        (
            Mode::Claude,
            "2.1.333",
            "claude/2.1.333/read-file-success/stdout.jsonl",
        ),
        (
            Mode::CodexAppServer,
            "0.174.0",
            "codex/0.174.0/app-server-read-file-success/stdout.jsonl",
        ),
        (
            Mode::Pi,
            "1.8.0",
            "pi/1.8.0/rpc-read-file-success/stdout.jsonl",
        ),
    ] {
        let raw = recording(path);
        let mut parts = replay(mode, version, &raw, true);
        let p = parts.iter_mut().find(|p| p.usage.is_some()).expect("usage");
        p.usage.as_mut().expect("usage")["input_tokens"] = json!(999999);
        assert!(
            raw_usage_holds(family(mode), &raw, &parts).is_err(),
            "{path}: invented usage accepted"
        );
    }
}

#[test]
fn fix2_judge_refuses_auto_compaction_activity_p4d() {
    let raw = b"{\"type\":\"auto_compaction_start\",\"reason\":\"threshold\"}\n";
    let p = Part::of(
        1,
        "public.activity",
        &json!({"native_stream":"pi", "native_item_id":"receive/0", "received_offset":0,
        "activity":"auto_compaction_start"}),
        String::new(),
    );
    assert!(
        raw_usage_holds("pi-rpc-v1", raw, &[p]).is_err(),
        "unmapped activity must be refused"
    );
}

#[test]
fn fix2_judge_synthetic_grammar_never_accepts_native_words_as_identity_p4() {
    let raw = b"{\"method\":\"item/completed\",\"params\":{\"item\":{\"id\":\"real\",\"type\":\"agentMessage\",\"text\":\"forged-item\"}}}\n";
    for id in [
        "item/completed/forged-item",
        "nonsense/item/completed",
        "usage/999",
        "receive/0/extra",
        "delta/real/999",
        "tail/message/forged-item/0",
    ] {
        let p = Part::of(
            1,
            "public.message",
            &json!({"native_stream":"codex-app-server", "native_item_id":id, "received_offset":0}),
            String::new(),
        );
        assert!(
            parts_locate_frames(&[p], raw).is_err(),
            "forged synthetic/native id accepted: {id}"
        );
    }
}

#[test]
fn fix2_seq_offsets_do_not_cross_native_raw_files_r354() {
    let app = Part::of(
        1,
        "public.message",
        &json!({"native_stream":"codex-app-server","received_offset":900}),
        "app".into(),
    );
    let exec = Part::of(
        2,
        "public.message",
        &json!({"native_stream":"codex-exec","received_offset":10}),
        "exec".into(),
    );
    assert_eq!(seq_follows_raw_order(&[app.clone(), exec.clone()]), Ok(()));
    let mut same = exec;
    same.native_stream = app.native_stream.clone();
    assert!(seq_follows_raw_order(&[app, same]).is_err());
}

#[test]
fn fix2_recorded_native_error_text_is_located_in_its_own_frame() {
    for (mode, version, path) in [
        (
            Mode::Claude,
            "2.1.318",
            "claude/2.1.318/max-turns-error/stdout.jsonl",
        ),
        (
            Mode::CodexExec,
            "0.166.0",
            "codex/0.166.0/exec-turn-failed/stdout.jsonl",
        ),
        (Mode::Pi, "1.6.0", "pi/1.6.0/rpc-invalid-model/stdout.jsonl"),
    ] {
        let raw = recording(path);
        let parts = replay(mode, version, &raw, true);
        let errors: Vec<_> = parts
            .iter()
            .filter(|p| p.activity.as_deref() == Some("error") && !p.text.is_empty())
            .collect();
        assert!(
            !errors.is_empty(),
            "{path}: expected recorded product error parts"
        );
        let log = native::Log::new(native::Family::of(family(mode)).expect("family"), &raw);
        for part in errors {
            assert!(
                log.carries_text(part, &part.text),
                "{path}: native error text is missing from the parsed table"
            );
        }
    }
}

#[test]
fn fix2_tool_text_paths_are_specific_to_the_native_item_type() {
    for (stream, id, frame, accepted) in [
        (
            "claude",
            "result-frame",
            json!({"type":"user","uuid":"result-frame","message":{"content":[
                {"type":"tool_result","tool_use_id":"call","content":[{"type":"inputText","text":"marker"}]}]}}),
            false,
        ),
        (
            "codex-app-server",
            "item/completed/call",
            json!({"method":"item/completed","params":{"item":{"id":"call","type":"dynamicToolCall",
                "contentItems":[{"type":"inputText","text":"marker"}]}}}),
            true,
        ),
        (
            "codex-app-server",
            "item/completed/call",
            json!({"method":"item/completed","params":{"item":{"id":"call","type":"collabAgentToolCall",
                "contentItems":[{"type":"text","text":"marker"}]}}}),
            false,
        ),
    ] {
        // A whole frame, ended by its LF: the product's reader gives bytes the stream ends before their LF as a frame
        // cut short, which the normaliser is never fed (DC-S2C-FRAMES; process.rs `normalise`).
        let mut raw = serde_json::to_vec(&frame).expect("frame");
        raw.push(b'\n');
        let part = Part::of(
            1,
            "public.tool_completed",
            &json!({"native_stream":stream,
            "native_item_id":id,"received_offset":0}),
            "marker".into(),
        );
        let log = native::Log::new(native::Family::of(stream).expect("family"), &raw);
        assert_eq!(
            log.carries_text(&part, "marker"),
            accepted,
            "{stream}: {frame}"
        );
    }
}

pub(super) fn raw_of(frames: &[Value]) -> Vec<u8> {
    let mut raw = Vec::new();
    for f in frames {
        raw.extend(serde_json::to_vec(f).expect("frame"));
        raw.push(b'\n');
    }
    raw
}

/// S2C-R-451: an OUTPUT_UNAVAILABLE tool end is no native end of a complete result. The product writes it
/// complete=false with a gap (public_stream.rs: an App Server commandExecution whose `aggregatedOutput` is absent or
/// null, a Pi tool_execution_end with `result.details.fullOutputError`); the judge refuses the same part forged
/// complete=true (P4e) and still accepts the product's own parts and every available output, an empty one included.
/// S2C-R-505: the conditions' edges too, on frames the product refuses as unreviewed shapes (a diagnostic and a gap, no
/// tool end of its own): a tool end forged complete with a Pi `fullOutputError` present but null (`.get(..).is_some()`;
/// mutant A8 counts it available), an App Server `aggregatedOutput` that is no string, or an exec `aggregated_output`
/// that is absent or null is refused; exec's "" is complete.
#[test]
fn fix3_output_unavailable_tool_ends_are_never_complete_r451() {
    let pi_end = |details: Value| {
        json!({"type":"tool_execution_end","toolCallId":"c","toolName":"bash","isError":false,
            "result":{"content":[{"type":"text","text":"99999\n[Output truncated. Could not save the full output: ENOSPC]"}],
            "details":details}})
    };
    let pi_start = json!({"type":"tool_execution_start","toolCallId":"c","toolName":"bash",
        "args":{"command":"seq 1 100000"}});
    let codex = |output: Option<Value>| {
        let mut item = json!({"type":"commandExecution","id":"c","command":"ls","status":"completed","exitCode":0});
        if let Some(output) = output {
            item["aggregatedOutput"] = output;
        }
        json!({"method":"item/completed","params":{"item":item}})
    };
    let exec = |output: Option<Value>| {
        let mut item = json!({"type":"command_execution","id":"c","command":"ls","status":"completed",
            "exit_code":0});
        if let Some(output) = output {
            item["aggregated_output"] = output;
        }
        json!({"type":"item.completed","item":item})
    };
    let unavailable = [
        (Mode::CodexAppServer, "0.174.0", raw_of(&[codex(None)])),
        (
            Mode::CodexAppServer,
            "0.174.0",
            raw_of(&[codex(Some(Value::Null))]),
        ),
        (
            Mode::Pi,
            "1.8.0",
            raw_of(&[
                pi_start.clone(),
                pi_end(json!({"truncation":{"truncated":true},"fullOutputError":"ENOSPC"})),
            ]),
        ),
    ];
    for (mode, version, raw) in &unavailable {
        let parts = replay(*mode, version, raw, true);
        let label = format!("{mode:?} {}", String::from_utf8_lossy(raw));
        let end = parts
            .iter()
            .find(|p| p.kind == "public.tool_completed")
            .unwrap_or_else(|| panic!("{label}: the tool end stands: {parts:?}"));
        assert!(!end.complete, "{label}: the product's end is incomplete");
        assert!(
            parts.iter().any(|p| p.kind == "public.gap"
                && p.activity.as_deref() == Some("native_tool_output_unavailable")),
            "{label}: {parts:?}"
        );
        assert_eq!(parts_locate_frames(&parts, raw), Ok(()), "{label}");
        assert_eq!(
            no_invented_complete(&parts, |p| native_end_after(&parts, p, raw)),
            Ok(()),
            "{label}"
        );
        let mut forged = end.clone();
        forged.complete = true;
        assert!(
            no_invented_complete(std::slice::from_ref(&forged), |p| native_end_after(
                &parts, p, raw
            ))
            .is_err(),
            "{label}: an unavailable output forged complete was accepted"
        );
    }
    let available = [
        (
            Mode::CodexAppServer,
            "0.174.0",
            raw_of(&[codex(Some(json!("")))]),
        ),
        (
            Mode::CodexAppServer,
            "0.174.0",
            raw_of(&[codex(Some(json!("listing")))]),
        ),
        (
            Mode::Pi,
            "1.8.0",
            raw_of(&[
                pi_start.clone(),
                pi_end(json!({"fullOutputPath":"/tmp/out.txt"})),
            ]),
        ),
        (
            Mode::Pi,
            "1.8.0",
            raw_of(&[pi_start.clone(), pi_end(Value::Null)]),
        ),
    ];
    for (mode, version, raw) in &available {
        let parts = replay(*mode, version, raw, true);
        let label = format!("{mode:?} {}", String::from_utf8_lossy(raw));
        assert!(
            parts
                .iter()
                .any(|p| p.kind == "public.tool_completed" && p.complete),
            "{label}: {parts:?}"
        );
        assert_eq!(parts_locate_frames(&parts, raw), Ok(()), "{label}");
        assert_eq!(
            no_invented_complete(&parts, |p| native_end_after(&parts, p, raw)),
            Ok(()),
            "{label}"
        );
    }
    // S2C-R-505: the product writes no tool end of these frames (an unreviewed shape); a tool end forged complete on
    // one is refused by the same condition, and exec's "" is complete.
    let pi = raw_of(&[
        pi_start,
        pi_end(json!({"truncation":{"truncated":true},"fullOutputError":null})),
    ]);
    let app = raw_of(&[codex(Some(json!(42)))]);
    for (mode, version, raw) in [
        (Mode::Pi, "1.8.0", &pi),
        (Mode::CodexAppServer, "0.174.0", &app),
    ] {
        let parts = replay(mode, version, raw, true);
        assert!(
            parts.iter().all(|p| p.kind != "public.tool_completed")
                && parts
                    .iter()
                    .any(|p| p.activity.as_deref() == Some("unreviewed_native_shape")),
            "{mode:?}: {parts:?}"
        );
    }
    let forged = [
        ("pi", "tool_execution_end/c", 1, pi, false),
        ("codex-app-server", "item/completed/c", 0, app, false),
        (
            "codex-exec",
            "item.completed/c",
            0,
            raw_of(&[exec(None)]),
            false,
        ),
        (
            "codex-exec",
            "item.completed/c",
            0,
            raw_of(&[exec(Some(Value::Null))]),
            false,
        ),
        (
            "codex-exec",
            "item.completed/c",
            0,
            raw_of(&[exec(Some(json!("")))]),
            true,
        ),
    ];
    for (stream, id, offset, raw, complete) in &forged {
        let label = format!("{stream} {}", String::from_utf8_lossy(raw));
        let end = Part::of(
            1,
            "public.tool_completed",
            &json!({"native_stream":stream,"native_item_id":id,"received_offset":offset,"complete":true}),
            String::new(),
        );
        assert_eq!(
            parts_locate_frames(std::slice::from_ref(&end), raw),
            Ok(()),
            "{label}"
        );
        assert_eq!(
            no_invented_complete(std::slice::from_ref(&end), |p| native_end_after(
                &[],
                p,
                raw
            ))
            .is_ok(),
            *complete,
            "{label}"
        );
    }
}

/// S2C-R-452 (mutant M21): an end frame BEFORE the part's own frame does not complete it.
#[test]
fn fix3_an_end_before_the_parts_frame_does_not_complete_it_m21_r452() {
    let raw = raw_of(&[
        json!({"method":"item/completed","params":{"item":{"id":"m1","type":"agentMessage","text":"done"}}}),
        json!({"method":"item/agentMessage/delta","params":{"itemId":"m1","delta":"late"}}),
    ]);
    // The delta's received offset: the second frame.
    let late = 1u64;
    let part = |complete: bool| {
        Part::of(
            1,
            "public.message",
            &json!({"native_stream":"codex-app-server","native_item_id":format!("delta/m1/{late}"),
                "received_offset":late,"complete":complete}),
            "late".into(),
        )
    };
    assert_eq!(parts_locate_frames(&[part(true)], &raw), Ok(()));
    assert!(
        no_invented_complete(&[part(true)], |p| native_end_after(&[], p, &raw)).is_err(),
        "the item's end at offset 0 is before the part at {late}"
    );
    assert_eq!(
        no_invented_complete(&[part(false)], |p| native_end_after(&[], p, &raw)),
        Ok(())
    );
    // The same item's end at or after the part completes it.
    let done = Part::of(
        2,
        "public.message",
        &json!({"native_stream":"codex-app-server","native_item_id":"item/completed/m1",
            "received_offset":0,"complete":true}),
        "done".into(),
    );
    assert_eq!(
        no_invented_complete(&[done], |p| native_end_after(&[], p, &raw)),
        Ok(())
    );
}

/// S2C-R-452 (mutant M31): every decimal component of a synthetic identity is canonical (`n.to_string() == s`).
#[test]
fn fix3_synthetic_identity_decimals_are_canonical_m31_r452() {
    let delta = raw_of(&[
        json!({"method":"item/agentMessage/delta","params":{"itemId":"m1","delta":"open"}}),
    ]);
    let unmapped = raw_of(&[json!({"method":"weird/unmapped"})]);
    let part = |kind: &str, id: &str, activity: Option<&str>| {
        let mut payload = json!({"native_stream":"codex-app-server","native_item_id":id,
            "received_offset":0,"first_offset":0});
        if let Some(a) = activity {
            payload["activity"] = json!(a);
        }
        Part::of(1, kind, &payload, String::new())
    };
    let diag = "private_or_unmapped_native_frame";
    let cases = [
        ("public.message", "delta/m1/0/segment/1", None, &delta, true),
        (
            "public.message",
            "delta/m1/0/segment/01",
            None,
            &delta,
            false,
        ),
        (
            "public.message",
            "delta/m1/0/segment/00",
            None,
            &delta,
            false,
        ),
        (
            "public.message",
            "delta/m1/0/segment/+1",
            None,
            &delta,
            false,
        ),
        ("public.message", "tail/message/m1/0", None, &delta, true),
        ("public.message", "tail/message/m1/00", None, &delta, false),
        ("public.message", "tail/message/m1/+0", None, &delta, false),
        (
            "public.diagnostic",
            "diagnostic/private_or_unmapped_native_frame/weird/unmapped/summary/2",
            Some(diag),
            &unmapped,
            true,
        ),
        (
            "public.diagnostic",
            "diagnostic/private_or_unmapped_native_frame/weird/unmapped/summary/02",
            Some(diag),
            &unmapped,
            false,
        ),
        (
            "public.diagnostic",
            "diagnostic/private_or_unmapped_native_frame/weird/unmapped/summary/+2",
            Some(diag),
            &unmapped,
            false,
        ),
    ];
    for (kind, id, activity, raw, accepted) in cases {
        let got = parts_locate_frames(&[part(kind, id, activity)], raw);
        assert_eq!(got.is_ok(), accepted, "{id}: {got:?}");
    }
}

/// DC-LIVESHAPE L1: the live turns on the agent snapshot C'' whose shapes the formal run 6 met and no recording showed.
const S2B5_CLAUDE: &str = "claude/2.1.346/thinking-background-success/stdout.jsonl";
const S2B5_PI: &str = "pi/1.10.0/rpc-tool-details-success/stdout.jsonl";

fn s2b5_lines(path: &str) -> Vec<Value> {
    String::from_utf8(recording(path))
        .expect("utf8")
        .lines()
        .map(|line| serde_json::from_str(line).expect("a JSON frame"))
        .collect()
}

fn s2b5_raw(frames: &[Value]) -> Vec<u8> {
    frames
        .iter()
        .flat_map(|f| format!("{f}\n").into_bytes())
        .collect()
}

/// DC-LIVESHAPE L4 (b): the whole recordings are in G. The message lists every refused frame, as
/// [`gate::attempt`] names only the first.
#[test]
fn s2b5_the_live_turn_recordings_are_in_g() {
    let mut refused = Vec::new();
    for (family, path) in [
        (native::Family::Claude, S2B5_CLAUDE),
        (native::Family::Pi, S2B5_PI),
    ] {
        let frames = s2b5_lines(path);
        if let Err(why) = gate::attempt(family, &recording(path)) {
            let all: Vec<_> = frames
                .iter()
                .enumerate()
                .filter(|(_, f)| gate::reviewed(family, f) != Some(true))
                .map(|(n, f)| {
                    let name = [&f["type"], &f["subtype"]].map(|v| v.as_str().unwrap_or(""));
                    format!("{}:{}", name.join("/"), n + 1)
                })
                .collect();
            refused.push(format!("{path}: {why}; refused frames {all:?}"));
        }
    }
    assert!(refused.is_empty(), "{}", refused.join("\n"));
}

/// DC-LIVESHAPE L4 (c): what S2-b5 admits is the recorded members with their types and the recorded kinds, nothing
/// beside them. Each recording is in G as it is; one change puts the changed frame outside, named by kind and line.
#[test]
fn s2b5_an_unrecorded_shape_beside_the_recorded_ones_stays_outside_g() {
    /// What changes, the stream and its recording, the frame to change, the kind named and the change.
    type Case<'a> = (
        &'a str,
        native::Family,
        &'a str,
        &'a dyn Fn(&Value) -> bool,
        &'a str,
        fn(&mut Value),
    );
    let thinking = |f: &Value| {
        f["type"] == "assistant"
            && f["thinking_display"].is_string()
            && f["thinking_duration_ms"].is_i64()
            && f["message"]["content"][0]["type"] == "thinking"
    };
    let estimate = |f: &Value| f["subtype"] == "thinking_tokens";
    let details = |f: &Value| {
        f["type"] == "message_end"
            && f["message"]["role"] == "toolResult"
            && f["message"]["details"].is_object()
    };
    let cases: [Case<'_>; 8] = [
        (
            "a third unknown envelope member on a thinking frame",
            native::Family::Claude,
            S2B5_CLAUDE,
            &thinking,
            "assistant",
            |f| f["thinking_hoh_unknown"] = json!(1),
        ),
        (
            "a string thinking_duration_ms",
            native::Family::Claude,
            S2B5_CLAUDE,
            &thinking,
            "assistant",
            |f| f["thinking_duration_ms"] = json!("812"),
        ),
        (
            "a fractional thinking_duration_ms",
            native::Family::Claude,
            S2B5_CLAUDE,
            &thinking,
            "assistant",
            |f| f["thinking_duration_ms"] = json!(812.5),
        ),
        (
            "a thinking_display that is no string",
            native::Family::Claude,
            S2B5_CLAUDE,
            &thinking,
            "assistant",
            |f| f["thinking_display"] = json!({"mode": "updates"}),
        ),
        (
            "a null thinking_display",
            native::Family::Claude,
            S2B5_CLAUDE,
            &thinking,
            "assistant",
            |f| f["thinking_display"] = json!(null),
        ),
        (
            "an unknown system subtype",
            native::Family::Claude,
            S2B5_CLAUDE,
            &estimate,
            "system/hoh_unknown",
            |f| f["subtype"] = json!("hoh_unknown"),
        ),
        (
            "a kind that only starts like a reviewed one",
            native::Family::Claude,
            S2B5_CLAUDE,
            &estimate,
            "system/thinking_tokens_hoh",
            |f| f["subtype"] = json!("thinking_tokens_hoh"),
        ),
        (
            "an unknown member beside toolResult details",
            native::Family::Pi,
            S2B5_PI,
            &details,
            "message_end",
            |f| f["message"]["hoh_unknown"] = json!(1),
        ),
    ];
    for (name, family, path, find, kind, change) in cases {
        let mut frames = s2b5_lines(path);
        assert_eq!(
            gate::attempt(family, &s2b5_raw(&frames)).map(|f| f.len()),
            Ok(frames.len()),
            "{name}: the recording itself"
        );
        let at = frames.iter().position(find).expect(name);
        change(&mut frames[at]);
        assert_eq!(
            gate::attempt(family, &s2b5_raw(&frames)).err(),
            Some(format!("non-conformant {kind}, {}", at + 1)),
            "{name}"
        );
    }
}

/// M4-T11 S2-b5 fix 1c (DC-LIVESHAPE Amendment 3): Claude retried a 429 twice (`system/api_retry`, lines 2 and 3) and
/// then gave up (line 4). Real CLI against a fake provider (record_faults.py), under tests/fixtures/protocol/.
const S2B5F1C_RETRY: &str =
    "_provider-faults/claude/2.1.333/fault-429-retry-after-short/stdout.jsonl";
/// A real turn of the same version: init (1), two main-loop messages (2, 5), a result (6).
const S2B5F1C_TURN: &str = "claude/2.1.333/read-file-success/stdout.jsonl";
/// A final provider failure of the same version: the API-error assistant message (2), its result (3).
const S2B5F1C_FAILURE: &str = "_provider-faults/claude/2.1.333/fault-unauthenticated/stdout.jsonl";

/// Every committed claude recording that ends in a final provider failure (an assistant message with
/// `is_api_error_message`): the provider faults and `claude/2.1.318/unauthenticated`.
fn s2b5f1c_failures() -> Vec<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/protocol");
    let dirs = |path: &Path| -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(path)
            .expect("a recording directory")
            .map(|e| e.expect("an entry"))
            .filter(|e| e.path().is_dir())
            .map(|e| e.file_name().into_string().expect("UTF-8"))
            .collect();
        names.sort();
        names
    };
    let mut out = Vec::new();
    for base in ["_provider-faults/claude", "claude"] {
        for version in dirs(&root.join(base)) {
            for case in dirs(&root.join(base).join(&version)) {
                let path = format!("{base}/{version}/{case}/stdout.jsonl");
                if s2b5_lines(&path)
                    .iter()
                    .any(|f| f["is_api_error_message"] == true)
                {
                    out.push(path);
                }
            }
        }
    }
    out
}

/// The 1-based `lines` of `path` exactly as recorded, each with its newline.
fn s2b5f1c_raw_lines(path: &str, lines: &[usize]) -> Vec<u8> {
    let text = String::from_utf8(recording(path)).expect("utf8");
    let all: Vec<&str> = text.lines().collect();
    lines
        .iter()
        .flat_map(|n| format!("{}\n", all[n - 1]).into_bytes())
        .collect()
}

/// The CLI version of a recording path (`<agent root>/<version>/<case>/stdout.jsonl`).
fn s2b5f1c_version(path: &str) -> &str {
    path.rsplit('/').nth(2).expect("a version directory")
}

/// S2B5F1B-01, red first: the retry notices as Claude wrote them, after the init they follow, are in G.
#[test]
fn s2b5_fix1c_the_recorded_api_retry_frames_are_in_g() {
    let mut notices = 0;
    let mut refused = Vec::new();
    for path in s2b5f1c_failures() {
        let frames = s2b5_lines(&path);
        let Some(last) = frames.iter().rposition(|f| f["subtype"] == "api_retry") else {
            continue;
        };
        assert_eq!(frames[0]["subtype"], "init", "{path}");
        assert!(
            frames[1..=last]
                .iter()
                .all(|f| f["type"] == "system" && f["subtype"] == "api_retry"),
            "{path}: only retry notices between the init and line {}",
            last + 1
        );
        notices += last;
        let head: Vec<usize> = (1..=last + 1).collect();
        if let Err(why) = gate::attempt(native::Family::Claude, &s2b5f1c_raw_lines(&path, &head)) {
            refused.push(format!("{path}: {why}"));
        }
    }
    assert_eq!(
        notices, 6,
        "two notices in each of the three recordings that retried"
    );
    assert!(refused.is_empty(), "{}", refused.join("\n"));
}

/// S2B5F1B-01: a turn Claude retried and then completed. Composed of recorded lines only: S2B5F1C_TURN line 1, then
/// S2B5F1C_RETRY lines 2 and 3 (the same version's two retry notices, verbatim; they name the fault recording's
/// session, and nothing reads a notice), then S2B5F1C_TURN lines 2 to 6. Through the product normaliser and the judge,
/// in both coalesce modes: raw_usage holds and the turn's verdict is PASS. Before fix 1c it was
/// FAIL(a) `raw_usage: non-conformant system/api_retry, 2`.
#[test]
fn s2b5_fix1c_a_turn_claude_retried_then_completed_is_not_fail_a() {
    use crate::public_streams_live::{faults, verdict};
    let mut raw = s2b5f1c_raw_lines(S2B5F1C_TURN, &[1]);
    raw.extend(s2b5f1c_raw_lines(S2B5F1C_RETRY, &[2, 3]));
    raw.extend(s2b5f1c_raw_lines(S2B5F1C_TURN, &[2, 3, 4, 5, 6]));
    let frames: Vec<Value> = raw
        .split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_slice(l).expect("a JSON frame"))
        .collect();
    assert_eq!(frames.len(), 8);
    assert!(
        (0..frames.len()).all(|i| faults::rule_of(faults::Family::Claude, &frames, i).is_none()),
        "a completed turn matches no fault rule"
    );
    for coalesce in [false, true] {
        let parts = replay(Mode::Claude, "2.1.333", &raw, coalesce);
        assert!(
            parts
                .iter()
                .all(|p| p.activity.as_deref() != Some("unreviewed_native_shape")),
            "coalesce={coalesce}: the product reviews every frame"
        );
        let usage = raw_usage_holds("claude-stream-json-v1", &raw, &parts);
        let turn = verdict::Turn {
            name: "claude".to_owned(),
            family: faults::Family::Claude,
            probe: verdict::Probe::LoggedIn,
            outcome: verdict::Outcome::Started {
                pid: Some(1),
                terminal: Some(verdict::End::Settled),
            },
            raw_log: true,
            frames: Vec::new(),
            cancel: None,
            latch: None,
            same_agent_success: false,
            assertions: vec![verdict::Assertion::new(
                "raw_usage",
                verdict::Class::PreFFact,
                match &usage {
                    Ok(()) => verdict::Seen::Holds,
                    Err(why) => verdict::Seen::Fails(why.clone()),
                },
            )],
        };
        let v = verdict::verdict(&turn, None);
        assert_eq!(
            (v.status(), v.row(), &usage),
            (verdict::Status::Pass, verdict::Row::Pass, &Ok(())),
            "coalesce={coalesce}: {:?}",
            v.reasons()
        );
    }
}

/// S2B5F1B-02 (result members), red first: every recorded API-error result is in G; its two API-error members are
/// strings, and a member beside them is not reviewed.
#[test]
fn s2b5_fix1c_a_recorded_api_error_result_is_in_g_and_its_members_are_typed() {
    let mut results = 0;
    let mut refused = Vec::new();
    for path in s2b5f1c_failures() {
        for (n, f) in s2b5_lines(&path).iter().enumerate() {
            if f["type"] != "result"
                || !(f.get("api_error_type").is_some() || f.get("api_error").is_some())
            {
                continue;
            }
            results += 1;
            if gate::reviewed(native::Family::Claude, f) != Some(true) {
                refused.push(format!("{path}:{}", n + 1));
            }
        }
    }
    assert_eq!(
        results, 10,
        "the ten recorded results that carry an API-error kind"
    );
    assert!(refused.is_empty(), "refused: {refused:?}");
    let base = &s2b5_lines("_provider-faults/claude/2.1.333/fault-usage-limit/stdout.jsonl")[3];
    assert!(
        base["api_error_type"].is_string() && base["api_error"].is_string(),
        "{base}"
    );
    type Change = (&'static str, fn(&mut Value));
    let changes: [Change; 4] = [
        ("a numeric api_error_type", |f| {
            f["api_error_type"] = json!(429)
        }),
        ("an object api_error", |f| {
            f["api_error"] = json!({"kind": "usage_limit_reached"})
        }),
        ("a null api_error_type", |f| {
            f["api_error_type"] = json!(null)
        }),
        ("an unknown member beside them", |f| {
            f["api_error_hoh"] = json!("x")
        }),
    ];
    for (name, change) in changes {
        let mut f = base.clone();
        change(&mut f);
        assert_eq!(
            gate::reviewed(native::Family::Claude, &f),
            Some(false),
            "{name}"
        );
    }
}

/// DC-LIVESHAPE Amendment 3 (4), run, not read: every recorded claude final provider failure through the product
/// normaliser and the judge; the turn's verdict as the fault cancel composes it (the run cancelled at the first fault
/// frame, the terminal Cancelled, the reply never observed: verdict.rs's quota_cancelled shape, with raw_usage computed).
/// The printed table is the evidence. A final failure is never PASS; after fix 1c no retry notice and no result is
/// refused, so the only refused frames left were the API-error assistant messages, which fix 1c STOPPED and fix 1e
/// admitted (`s2b5_fix1e_every_recorded_claude_final_failure_is_blocked_e_by_hand` holds the verdicts to a hand table).
#[test]
fn s2b5_fix1c_every_recorded_claude_final_failure_verdict() {
    use crate::public_streams_live::{faults, verdict};
    let mut table = Vec::new();
    let mut wrong = Vec::new();
    for path in s2b5f1c_failures() {
        let raw = recording(&path);
        let frames = s2b5_lines(&path);
        let mut refused = Vec::new();
        for (n, f) in frames.iter().enumerate() {
            if gate::reviewed(native::Family::Claude, f) == Some(true) {
                continue;
            }
            let kind = [&f["type"], &f["subtype"]].map(|v| v.as_str().unwrap_or(""));
            refused.push(format!(
                "{}:{}",
                kind.join("/").trim_end_matches('/'),
                n + 1
            ));
            if !(f["type"] == "assistant" && f["is_api_error_message"] == true) {
                wrong.push(format!("{path}:{} refused", n + 1));
            }
        }
        let rules: Vec<verdict::Fault> = (0..frames.len())
            .filter_map(|i| {
                faults::rule_of(faults::Family::Claude, &frames, i).map(|rule| verdict::Fault {
                    family: faults::Family::Claude,
                    rule,
                    attempt: REPLAY_ATTEMPT.to_owned(),
                    at: format!("stdout.jsonl:{}", i + 1),
                })
            })
            .collect();
        let parts = replay(Mode::Claude, s2b5f1c_version(&path), &raw, false);
        let usage = raw_usage_holds("claude-stream-json-v1", &raw, &parts);
        let turn = verdict::Turn {
            name: "claude".to_owned(),
            family: faults::Family::Claude,
            probe: verdict::Probe::LoggedIn,
            outcome: verdict::Outcome::Started {
                pid: Some(1),
                terminal: Some(verdict::End::Cancelled),
            },
            raw_log: true,
            frames: rules.clone(),
            cancel: rules.first().cloned().map(verdict::Cancel::Fault),
            latch: None,
            same_agent_success: false,
            assertions: vec![
                verdict::Assertion::new(
                    "raw_usage",
                    verdict::Class::PreFFact,
                    match &usage {
                        Ok(()) => verdict::Seen::Holds,
                        Err(why) => verdict::Seen::Fails(why.clone()),
                    },
                ),
                verdict::Assertion::new(
                    "reply_marker",
                    verdict::Class::NeedsAgentOutputAfterF,
                    verdict::Seen::NotObserved("no reply after F".to_owned()),
                ),
            ],
        };
        let v = verdict::verdict(&turn, None);
        if rules.is_empty() || v.status() == verdict::Status::Pass {
            wrong.push(format!("{path}: {} rules, {:?}", rules.len(), v.status()));
        }
        let attempt = gate::attempt(native::Family::Claude, &raw).map(|f| f.len());
        table.push(format!(
            "{path} | attempt {attempt:?} | refused {refused:?} | raw_usage {usage:?} | rules {:?} | {} ({:?}) {:?}",
            rules.iter().map(|f| format!("{}@{}", f.rule.id, f.at)).collect::<Vec<_>>(),
            v.status().as_str(),
            v.row(),
            v.reasons()
        ));
    }
    println!("fault verdicts ({}):\n{}", table.len(), table.join("\n"));
    assert_eq!(
        table.len(),
        12,
        "eleven provider faults and claude/2.1.318/unauthenticated"
    );
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The owner's item 2 (DC-LIVESHAPE Amendment 3, PROTO-CLAUDE-APIERR): an API-error assistant message (model
/// "<synthetic>", zero usage) is never the judge's context sample or model. Composed: S2B5F1C_TURN lines 1 to 6
/// verbatim, then S2B5F1C_FAILURE lines 2 and 3 with their `session_id` set to the turn's (so the session rules decide
/// nothing; every other byte as recorded). The hand values are from the recorded lines: the turn's newest main-loop
/// message (line 5) used 2 + 285 + 17781 = 18068 of claude-opus-5-5's 1000000; its result (line 6) has input 4,
/// output 135, no total, cost 0.0593764. Line 8's reading is never the synthetic message's: it is the turn's
/// (DC-LIVESHAPE Amendment 4 D4, variant X), 18068 of claude-opus-5-5, with the failure's own accounting (input 0,
/// output 0, no total, cost 0) and no limit (its modelUsage is empty). Until fix 1e the API-error members were outside
/// G and the judge refused line 7 (`non-conformant assistant, 7`), which this test then accepted; since fix 1e
/// (D2) the attempt is in G and only the reading is accepted.
#[test]
fn s2b5_fix1c_an_api_error_message_after_a_real_turn_is_never_the_judges_sample() {
    let turn_session = s2b5_lines(S2B5F1C_TURN)[0]["session_id"]
        .as_str()
        .expect("the turn's session")
        .to_owned();
    let failure_session = s2b5_lines(S2B5F1C_FAILURE)[0]["session_id"]
        .as_str()
        .expect("the failure's session")
        .to_owned();
    let mut raw = s2b5f1c_raw_lines(S2B5F1C_TURN, &[1, 2, 3, 4, 5, 6]);
    let failure = String::from_utf8(s2b5f1c_raw_lines(S2B5F1C_FAILURE, &[2, 3])).expect("utf8");
    assert_eq!(
        failure.matches(&failure_session).count(),
        2,
        "one session_id per line"
    );
    raw.extend(
        failure
            .replace(&failure_session, &turn_session)
            .into_bytes(),
    );
    let synthetic = &s2b5_lines(S2B5F1C_FAILURE)[1];
    assert_eq!(
        (
            &synthetic["message"]["model"],
            &synthetic["is_api_error_message"]
        ),
        (&json!("<synthetic>"), &json!(true))
    );
    let results = claude_context::derive_claude_results(&raw)
        .expect("in G since S2-b5 fix 1e (DC-LIVESHAPE Amendment 4 D2)");
    assert_eq!(
        results.keys().copied().collect::<Vec<_>>(),
        vec![5, 7],
        "the two results"
    );
    let turn = &results[&5];
    assert_eq!(
        turn.usage,
        json!({"input_tokens": 4, "output_tokens": 135, "total_tokens": null,
            "cost_usd": 0.0593764, "context_used": 18068, "context_limit": 1000000})
    );
    assert_eq!(
        turn.verdict,
        claude_context::ContextVerdict::Known {
            used: 18068,
            model: Some("claude-opus-5-5".to_owned())
        }
    );
    let failed = &results[&7];
    assert_eq!(
        failed.usage,
        json!({"input_tokens": 0, "output_tokens": 0, "total_tokens": null,
            "cost_usd": 0.0, "context_used": 18068, "context_limit": null})
    );
    assert_eq!(
        failed.verdict,
        claude_context::ContextVerdict::Known {
            used: 18068,
            model: Some("claude-opus-5-5".to_owned())
        }
    );
}

/// S2B5F1C_TURN lines 1 to 6 verbatim, then S2B5F1C_FAILURE lines 2 and 3 with their `session_id` set to the turn's,
/// as frames at their offsets (0 to 7); `change` edits the API-error assistant message (offset 6).
fn s2b5f1d_frames(change: impl Fn(&mut Value)) -> Vec<(u64, Value)> {
    let mut frames = s2b5_lines(S2B5F1C_TURN);
    let session = frames[0]["session_id"].clone();
    for mut f in s2b5_lines(S2B5F1C_FAILURE).into_iter().skip(1) {
        f["session_id"] = session.clone();
        frames.push(f);
    }
    assert_eq!(frames.len(), 8);
    assert_eq!(frames[6]["is_api_error_message"], json!(true));
    change(&mut frames[6]);
    (0u64..).zip(frames).collect()
}

/// M4-T11 S2-b5 fix 1d (DC-LIVESHAPE Amendment 4 D3): the judge's own rule. An assistant whose `is_api_error_message`
/// is JSON true (Claude's message for a failed request: _provider-faults/claude/2.1.333/fault-unauthenticated
/// stdout.jsonl:2, model "<synthetic>", zero usage) is no sample and no model source in `parse_events`: the result
/// after it reads the turn's 18068 of claude-opus-5-5 (S2B5F1C_TURN line 5: 2 + 285 + 17781). The flag decides, not
/// the model: the same message with a real model name and usage 7 + 11 + 23 = 41 is skipped all the same. Fix 1d
/// STOPPED D2 (the members stayed outside G, so `gate::attempt` refused line 7): this evaluates the frames the way
/// `derive_claude_results` does after its validation, the rule alone (since fix 1e the attempt is in G, and
/// `s2b5_fix1c_an_api_error_message_after_a_real_turn_is_never_the_judges_sample` runs it whole). Before fix 1d: Known {0, "<synthetic>"} and
/// Known {41, "claude-sonnet-5-5"}.
#[test]
fn s2b5_fix1d_the_judge_skips_an_api_error_message_as_sample_and_model() {
    let recorded = s2b5f1d_frames(|_| {});
    let planted = s2b5f1d_frames(|f| {
        f["message"]["model"] = json!("claude-sonnet-5-5");
        f["message"]["usage"]["input_tokens"] = json!(7);
        f["message"]["usage"]["cache_creation_input_tokens"] = json!(11);
        f["message"]["usage"]["cache_read_input_tokens"] = json!(23);
    });
    for (name, frames) in [("recorded", recorded), ("real model", planted)] {
        let results = claude_context::derive_validated(&frames).expect(name);
        assert_eq!(
            results.keys().copied().collect::<Vec<_>>(),
            vec![5, 7],
            "{name}"
        );
        assert_eq!(
            (&results[&7].usage, &results[&7].verdict),
            (
                &json!({"input_tokens": 0, "output_tokens": 0, "total_tokens": null,
                    "cost_usd": 0.0, "context_used": 18068, "context_limit": null}),
                &claude_context::ContextVerdict::Known {
                    used: 18068,
                    model: Some("claude-opus-5-5".to_owned())
                }
            ),
            "{name}"
        );
    }
}

/// Claude's API-error message after a request rejected with 429 (2.1.325 and 2.1.333 alike).
const S2B5F1E_429: &str = "API Error: Request rejected (429) \u{b7} Number of request tokens has exceeded your per-minute rate limit";
/// After a 503; the fake provider's port differs per recording.
const S2B5F1E_503: &str = "API Error: 503 Overloaded. This is a server-side issue, usually temporary \u{2014} try again in a moment. If it persists, check your inference gateway (127.0.0.1:";
/// When no login is configured.
const S2B5F1E_LOGIN: &str = "Not logged in \u{b7} Please run /login";

/// M4-T11 S2-b5 fix 1e (DC-LIVESHAPE Amendment 4 D3, Q1): every committed claude final failure, written BY HAND from
/// its recording, never derived from a run: (path, the fault's category -- 401/403/not logged in are auth, 429 and the
/// usage limit quota, 503 service --, the 1-based line of its API-error assistant message, that message's text).
fn s2b5f1e_hand() -> Vec<(String, &'static str, usize, String)> {
    [
        ("2.1.325", "fault-429-retry-after-long", "quota", 2, S2B5F1E_429.to_owned()),
        ("2.1.325", "fault-429-retry-after-short", "quota", 4, S2B5F1E_429.to_owned()),
        ("2.1.325", "fault-503-retry-after-long", "service", 2, format!("{S2B5F1E_503}37923).")),
        (
            "2.1.325",
            "fault-usage-limit",
            "quota",
            3,
            "You've hit your 5-hour limit \u{b7} resets 8:17am (America/New_York)".to_owned(),
        ),
        (
            "2.1.333",
            "fault-401-authentication",
            "auth",
            4,
            "Invalid API key \u{b7} Fix external API key".to_owned(),
        ),
        (
            "2.1.333",
            "fault-403-permission",
            "auth",
            2,
            "Failed to authenticate. API Error: 403 Your API key does not have permission to use the specified resource."
                .to_owned(),
        ),
        ("2.1.333", "fault-429-retry-after-long", "quota", 2, S2B5F1E_429.to_owned()),
        ("2.1.333", "fault-429-retry-after-short", "quota", 4, S2B5F1E_429.to_owned()),
        ("2.1.333", "fault-503-retry-after-long", "service", 2, format!("{S2B5F1E_503}42411).")),
        ("2.1.333", "fault-unauthenticated", "auth", 2, S2B5F1E_LOGIN.to_owned()),
        (
            "2.1.333",
            "fault-usage-limit",
            "quota",
            3,
            "You've hit your 5-hour limit \u{b7} resets 2:01pm (America/New_York)".to_owned(),
        ),
        ("2.1.318", "unauthenticated", "auth", 2, S2B5F1E_LOGIN.to_owned()),
    ]
    .into_iter()
    .map(|(version, case, category, line, text)| {
        let base = match case {
            "unauthenticated" => "claude",
            _ => "_provider-faults/claude",
        };
        (format!("{base}/{version}/{case}/stdout.jsonl"), category, line, text)
    })
    .collect()
}

/// DC-LIVESHAPE Amendment 4 D3, run against the hand table: every recorded claude final failure through the product
/// normaliser and the judge, in both coalesce modes, its turn composed as the fault cancel composes it (as
/// `s2b5_fix1c_every_recorded_claude_final_failure_verdict`: cancelled at the first fault frame, the reply never
/// observed). Each is in G, raw_usage holds, and the verdict is BLOCKED(E) with the hand table's category at the API-error
/// message's line: never FAIL(a), never PASS. Before fix 1e each was FAIL(A) (`non-conformant assistant, <line>`).
#[test]
fn s2b5_fix1e_every_recorded_claude_final_failure_is_blocked_e_by_hand() {
    use crate::public_streams_live::{faults, verdict};
    let hand = s2b5f1e_hand();
    assert_eq!(
        hand.iter().map(|h| h.0.clone()).collect::<Vec<_>>(),
        s2b5f1c_failures(),
        "the hand table names every committed final failure"
    );
    let (mut got, mut want) = (Vec::new(), Vec::new());
    for (path, category, line, _) in &hand {
        let raw = recording(path);
        let frames = s2b5_lines(path);
        let attempt = gate::attempt(native::Family::Claude, &raw).map(|f| f.len());
        let rules: Vec<verdict::Fault> = (0..frames.len())
            .filter_map(|i| {
                faults::rule_of(faults::Family::Claude, &frames, i).map(|rule| verdict::Fault {
                    family: faults::Family::Claude,
                    rule,
                    attempt: REPLAY_ATTEMPT.to_owned(),
                    at: format!("stdout.jsonl:{}", i + 1),
                })
            })
            .collect();
        for coalesce in [false, true] {
            let parts = replay(Mode::Claude, s2b5f1c_version(path), &raw, coalesce);
            let usage = raw_usage_holds("claude-stream-json-v1", &raw, &parts);
            let turn = verdict::Turn {
                name: "claude".to_owned(),
                family: faults::Family::Claude,
                probe: verdict::Probe::LoggedIn,
                outcome: verdict::Outcome::Started {
                    pid: Some(1),
                    terminal: Some(verdict::End::Cancelled),
                },
                raw_log: true,
                frames: rules.clone(),
                cancel: rules.first().cloned().map(verdict::Cancel::Fault),
                latch: None,
                same_agent_success: false,
                assertions: vec![
                    verdict::Assertion::new(
                        "raw_usage",
                        verdict::Class::PreFFact,
                        match &usage {
                            Ok(()) => verdict::Seen::Holds,
                            Err(why) => verdict::Seen::Fails(why.clone()),
                        },
                    ),
                    verdict::Assertion::new(
                        "reply_marker",
                        verdict::Class::NeedsAgentOutputAfterF,
                        verdict::Seen::NotObserved("no reply after F".to_owned()),
                    ),
                ],
            };
            let v = verdict::verdict(&turn, None);
            got.push(format!(
                "{path} coalesce={coalesce}: in G {} raw_usage {usage:?} {}({:?}) {} at {}",
                attempt.is_ok(),
                v.status().as_str(),
                v.row(),
                v.cause().map_or("-", |c| c.tag.as_str()),
                rules.first().map_or("-", |f| f.at.as_str())
            ));
            want.push(format!(
                "{path} coalesce={coalesce}: in G true raw_usage Ok(()) BLOCKED(E) {category} at stdout.jsonl:{line}"
            ));
        }
    }
    println!("fault verdicts ({}):\n{}", got.len(), got.join("\n"));
    assert_eq!(got, want);
}

/// DC-LIVESHAPE Amendment 4 Q1, the judge's own reading: its identity table maps a claude assistant whose
/// `is_api_error_message` is JSON true to ONE public.diagnostic item `error/<offset>` carrying the message's text, and
/// to no public.message. Hand values: the line and text of the hand table. The product's one error part of each
/// recording (both coalesce modes) is located and carried by that item.
#[test]
fn s2b5_fix1e_the_judges_identity_table_reads_an_api_error_message_as_one_error_diagnostic() {
    let mut wrong = Vec::new();
    for (path, _, line, text) in s2b5f1e_hand() {
        let raw = recording(&path);
        let log = native::Log::new(native::Family::Claude, &raw);
        let offset = line as u64 - 1;
        let items: Vec<_> = log
            .frames
            .iter()
            .filter(|f| f.offset == offset)
            .flat_map(|f| &f.items)
            .map(|i| (i.kind, i.key.clone(), i.text.clone(), i.end))
            .collect();
        let want = vec![("public.diagnostic", format!("error/{offset}"), text, true)];
        if items != want {
            wrong.push(format!("{path}: items {items:?}, want {want:?}"));
        }
        let messages = log
            .frames
            .iter()
            .flat_map(|f| &f.items)
            .filter(|i| i.kind == "public.message")
            .count();
        if messages != 0 {
            wrong.push(format!("{path}: {messages} public.message items"));
        }
        for coalesce in [false, true] {
            let parts = replay(Mode::Claude, s2b5f1c_version(&path), &raw, coalesce);
            let errors: Vec<_> = parts
                .iter()
                .filter(|p| p.activity.as_deref() == Some("error"))
                .collect();
            if errors.len() != 1 || !log.carries_text(errors[0], &errors[0].text) {
                wrong.push(format!("{path} coalesce={coalesce}: errors {errors:?}"));
            }
            if let Err(why) = parts_locate_frames(&parts, &raw) {
                wrong.push(format!("{path} coalesce={coalesce}: {why}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// DC-LIVESHAPE Amendment 4 D2 and Q2: the recorded API-error assistant messages are in G; the judge's closed table
/// admits `is_api_error_message` (boolean) and, ignored, error, api_error_status, api_error_type, api_error and
/// api_error_params, whose types gate.rs pins for claude assistant frames only (from
/// _provider-faults/claude/2.1.333/fault-usage-limit/stdout.jsonl:3). Any other type, an unknown member beside them or
/// one of them inside the message is outside G. The pins stay the assistant's: the result of
/// claude/2.1.318/unauthenticated (line 3) carries api_error_status null and stays in G.
#[test]
fn s2b5_fix1e_the_recorded_api_error_messages_are_in_g_and_their_members_are_typed() {
    let claude = native::Family::Claude;
    let (mut messages, mut refused) = (0, Vec::new());
    for path in s2b5f1c_failures() {
        for (n, f) in s2b5_lines(&path).iter().enumerate() {
            if f["type"] == "assistant" && f["is_api_error_message"] == true {
                messages += 1;
                if gate::reviewed(claude, f) != Some(true) {
                    refused.push(format!("{path}:{}", n + 1));
                }
            }
        }
        if let Err(why) = gate::attempt(claude, &recording(&path)) {
            refused.push(format!("{path}: {why}"));
        }
    }
    assert_eq!(messages, 12, "one API-error message per final failure");
    assert!(refused.is_empty(), "refused: {refused:?}");
    let base = &s2b5_lines("_provider-faults/claude/2.1.333/fault-usage-limit/stdout.jsonl")[2];
    assert_eq!(
        [
            &base["is_api_error_message"],
            &base["error"],
            &base["api_error_status"],
            &base["api_error_type"],
            &base["api_error"],
        ],
        [
            &json!(true),
            &json!("rate_limit"),
            &json!(429),
            &json!("rate_limit_error"),
            &json!("usage_limit_reached"),
        ]
    );
    assert!(base["api_error_params"].is_object(), "{base}");
    type Change = (&'static str, fn(&mut Value));
    let changes: [Change; 14] = [
        ("a string flag", |f| {
            f["is_api_error_message"] = json!("true")
        }),
        ("a numeric flag", |f| f["is_api_error_message"] = json!(1)),
        ("a numeric error", |f| f["error"] = json!(1)),
        ("an object error", |f| {
            f["error"] = json!({"type": "rate_limit"})
        }),
        ("a string api_error_status", |f| {
            f["api_error_status"] = json!("429")
        }),
        ("a null api_error_status", |f| {
            f["api_error_status"] = json!(null)
        }),
        ("a numeric api_error_type", |f| {
            f["api_error_type"] = json!(429)
        }),
        ("an object api_error", |f| {
            f["api_error"] = json!({"kind": "usage_limit_reached"})
        }),
        ("a string api_error_params", |f| {
            f["api_error_params"] = json!("rate_limit_info")
        }),
        ("an array api_error_params", |f| {
            f["api_error_params"] = json!([])
        }),
        ("an unknown member beside them", |f| {
            f["x_api_error"] = json!(1)
        }),
        ("error inside the message", |f| {
            f["message"]["error"] = json!("rate_limit")
        }),
        ("api_error_status inside the message", |f| {
            f["message"]["api_error_status"] = json!(429)
        }),
        ("the flag inside the message", |f| {
            f["message"]["is_api_error_message"] = json!(true)
        }),
    ];
    for (name, change) in changes {
        let mut f = base.clone();
        change(&mut f);
        assert_eq!(gate::reviewed(claude, &f), Some(false), "{name}");
    }
    let result = &s2b5_lines("claude/2.1.318/unauthenticated/stdout.jsonl")[2];
    assert_eq!(
        (&result["type"], &result["api_error_status"]),
        (&json!("result"), &json!(null))
    );
    assert_eq!(gate::reviewed(claude, result), Some(true));
}

//! DC-S2C-HELD (ADR-045 decision 0): the live judge reads the held final answers of the Codex App Server family that
//! holds them (`codex-app-server-v2`, S2-b', CR-054) exactly as docs/m4-native-public-streams.md's S2-b' section defines
//! them, and nothing else. The parts come from the product's own normaliser under the real admission of a
//! `codex-app-server-v2` grant (merged and unmerged), from the 0.174.0 recording and from frames in 0.174.0's reviewed
//! shapes (the product's hold tests' shapes); the attempt end's gap is built as hoh-core `public::withheld` writes it.
use super::replays::{REPLAY_ATTEMPT, granted, raw_of, recording, replay_with};
use super::*;
use hoh_agents::public_stream::Mode;
use serde_json::json;

const V2: &str = "codex-app-server-v2";
const V1: &str = "codex-app-server-v1";
const RECORDING: &str = "codex/0.174.0/app-server-read-file-success/stdout.jsonl";
/// The recording's final answer (phase final_answer, its item/started the frame at received offset 29) and its
/// commentary (14).
const ANSWER: &str = "msg_0b342725a91024dd016b146af13e8887d2b2789d0efe9cdc09";
const COMMENTARY: &str = "msg_0b342725a91024dd016b146aee8b3087d29ff0204a65afc24b";
const WITHHELD: &str = "final_answer_withheld";

fn v2(raw: &[u8], coalesce: bool) -> Vec<Part> {
    replay_with(
        Mode::CodexAppServer,
        granted(
            Mode::CodexAppServer,
            Some(V2),
            "codex-cli 0.174.0",
            coalesce,
        ),
        raw,
    )
}

/// Every check the live judge runs on a part's identity and completion, the usage check, and the persisted text of
/// every assistant message that is the agent's own text, each part judged under `granted`.
fn judged(parts: &[Part], raw: &[u8], granted: &[&str]) -> Vec<String> {
    let family = granted.first().copied().unwrap_or(V1);
    let mut checks = vec![
        ("identity", parts_locate_frames_by(parts, granted, |_| raw)),
        (
            "native_end",
            no_invented_complete(parts, |p| native_end_in(granted, p, raw)),
        ),
        ("usage", raw_usage_holds(family, raw, parts)),
    ];
    for p in parts.iter().filter(|p| {
        p.kind == "public.message"
            && p.speaker.as_deref() == Some("assistant")
            && p.activity.is_none()
            && !p.text.is_empty()
    }) {
        checks.push((
            "text",
            markers_hold(std::slice::from_ref(p), raw, &p.text, &[]),
        ));
    }
    checks
        .into_iter()
        .filter_map(|(check, result)| result.err().map(|why| format!("{check}: {why}")))
        .collect()
}

fn refused(parts: &[Part], raw: &[u8], granted: &[&str]) -> bool {
    parts_locate_frames_by(parts, granted, |_| raw).is_err()
}

/// The gap the attempt's end writes on a registered block nothing complete and no gap came on (hoh-core
/// persistence/public.rs `withheld`: the registration's native id, receive offset, stream and block, reason and
/// activity `final_answer_withheld`, `current` false, never complete; its stored native part is `<registration>/gap`).
fn end_gap(registration: &Part, seq: u64) -> Part {
    let mut gap = registration.clone();
    gap.seq = seq;
    gap.kind = "public.gap".into();
    gap.activity = Some(WITHHELD.into());
    gap.speaker = None;
    gap.complete = false;
    gap.current = false;
    gap.text = String::new();
    gap
}

fn registration(parts: &[Part]) -> Part {
    let found: Vec<&Part> = parts
        .iter()
        .filter(|p| p.native_item_id.starts_with("withheld/"))
        .collect();
    assert_eq!(found.len(), 1, "one registration: {parts:#?}");
    found[0].clone()
}

/// An agentMessage item in 0.174.0's reviewed shape (the product's hold tests' `item`).
fn message(id: &str, text: &str, phase: Option<&str>, moderation: Value) -> Value {
    let mut item = json!({"type": "agentMessage", "id": id, "text": text, "memoryCitation": null,
        "delivery": null, "questions": null, "startedAtMs": 1, "completedAtMs": null, "moderation": moderation});
    if let Some(phase) = phase {
        item["phase"] = json!(phase);
    }
    item
}
fn started(item: Value) -> Value {
    json!({"method": "item/started", "params": {"item": item, "threadId": "t", "turnId": "r", "startedAtMs": 1},
        "emittedAtMs": 1})
}
fn completed(item: Value) -> Value {
    json!({"method": "item/completed", "params": {"item": item, "threadId": "t", "turnId": "r",
        "contentTokenCount": 7, "completedAtMs": 2}, "emittedAtMs": 2})
}
fn delta(id: &str, text: &str) -> Value {
    json!({"method": "item/agentMessage/delta", "params": {"threadId": "t", "turnId": "r", "itemId": id,
        "delta": text}, "emittedAtMs": 1})
}
fn hide() -> Value {
    json!({"moderated": true, "display": {"mode": "hide", "version": 1,
        "replacement": {"kind": "wellbeingPromptHelpline"}}})
}
const HELD: [&str; 2] = ["S2C2_HELD_ONE\n", "S2C2_HELD_TWO"];

/// A held answer `id` (phase final_answer) with its two deltas and, when given, its completion with `moderation`.
fn answer(id: &str, completion: Option<Value>) -> Vec<Value> {
    let mut frames = vec![started(message(id, "", Some("final_answer"), Value::Null))];
    frames.extend(HELD.iter().map(|line| delta(id, line)));
    if let Some(moderation) = completion {
        frames.push(completed(message(
            id,
            &HELD.concat(),
            Some("final_answer"),
            moderation,
        )));
    }
    frames
}

/// The fix round 4 probe as a test: codex 0.174.0's recorded App Server turn through the product normaliser under its
/// `codex-app-server-v2` grant publishes the held answer's registration, its two aggregated `final_answer_held`
/// diagnostics and the answer whole at its item/completed (moderation null); the judge accepts every part, both modes.
#[test]
fn s2c2_judge_accepts_the_recorded_0174_held_final_answer_under_its_v2_grant() {
    let raw = recording(RECORDING);
    for coalesce in [false, true] {
        let parts = v2(&raw, coalesce);
        let r = registration(&parts);
        assert_eq!(
            (
                r.kind.as_str(),
                r.native_item_id.as_str(),
                r.received_offset,
                r.activity.as_deref(),
                r.text.as_str(),
                r.complete
            ),
            (
                "public.diagnostic",
                format!("withheld/29/final_answer/message/{ANSWER}").as_str(),
                Some(29),
                Some(WITHHELD),
                "",
                false
            ),
            "coalesce={coalesce}"
        );
        let held: Vec<(&str, Option<u64>, bool)> = parts
            .iter()
            .filter(|p| p.activity.as_deref() == Some("final_answer_held"))
            .map(|p| (p.native_item_id.as_str(), p.received_offset, p.complete))
            .collect();
        assert_eq!(
            held,
            [
                (
                    "diagnostic/final_answer_held/item/agentMessage/delta/first",
                    Some(30),
                    false
                ),
                (
                    "diagnostic/final_answer_held/item/agentMessage/delta/summary/30",
                    Some(59),
                    true
                )
            ],
            "coalesce={coalesce}"
        );
        let whole: Vec<&Part> = parts
            .iter()
            .filter(|p| {
                p.block_id
                    == persisted_block(
                        REPLAY_ATTEMPT,
                        &p.native_stream,
                        &format!("message/{ANSWER}"),
                    )
                    && p.complete
            })
            .collect();
        assert_eq!(whole.len(), 1, "published once: {whole:#?}");
        assert_eq!(whole[0].native_item_id, format!("item/completed/{ANSWER}"));
        assert!(whole[0].text.contains("HOH-S1B-"), "{:?}", whole[0].text);
        assert!(
            !parts.iter().any(|p| p.kind == "public.gap"),
            "a completed answer has no gap: {parts:#?}"
        );
        let failures = judged(&parts, &raw, &[V2]);
        assert!(
            failures.is_empty(),
            "coalesce={coalesce}: the judge refuses the product's held-answer parts:\n{}",
            failures.join("\n")
        );
    }
}

/// Item 3 of dc-s2c-held.md: the held forms are the v2 family's only. The same parts under the v1 family (no family
/// granted, v1, or exec) and a `withheld/` identity on Claude's or Pi's stream are refused.
#[test]
fn s2c2_judge_refuses_held_forms_outside_the_v2_family() {
    let raw = recording(RECORDING);
    let parts = v2(&raw, true);
    let held: Vec<&Part> = parts
        .iter()
        .filter(|p| {
            p.native_item_id.starts_with("withheld/")
                || p.activity.as_deref() == Some("final_answer_held")
        })
        .collect();
    assert_eq!(held.len(), 3, "{held:#?}");
    for granted in [&[][..], &[V1][..], &["codex-exec-v1"][..]] {
        for p in &held {
            assert!(
                refused(std::slice::from_ref(*p), &raw, granted),
                "{granted:?}: {} accepted outside v2",
                p.native_item_id
            );
        }
        // Each held form alone in the product's whole list (the answer published whole: its block ends as the
        // doc says), so nothing but the family can refuse it.
        for p in &held {
            let alone: Vec<Part> = parts
                .iter()
                .filter(|q| q.seq == p.seq || !held.iter().any(|h| h.seq == q.seq))
                .cloned()
                .collect();
            assert!(
                refused(&alone, &raw, granted),
                "{granted:?}: {} accepted outside v2 in the whole list",
                p.native_item_id
            );
        }
    }
    for (stream, path) in [
        ("claude", "claude/2.1.333/read-file-success/stdout.jsonl"),
        ("pi", "pi/1.8.0/rpc-read-file-success/stdout.jsonl"),
    ] {
        let raw = recording(path);
        let mut p = registration(&parts);
        p.native_stream = stream.into();
        p.received_offset = Some(0);
        p.native_item_id = "withheld/0/final_answer/message/m".into();
        for granted in [&[][..], &[V2][..]] {
            assert!(
                refused(std::slice::from_ref(&p), &raw, granted),
                "{stream} {granted:?}"
            );
            let gap = end_gap(&p, p.seq + 100);
            assert!(
                refused(&[p.clone(), gap], &raw, granted),
                "{stream} {granted:?}"
            );
        }
    }
}

/// Item 3: a registration whose offset is not its frame's, whose decimal is not canonical, whose id is not its frame's
/// item id, whose phase is not its frame's starting phase, that is not at the message's first frame, that carries a
/// body or is complete, that is no diagnostic or has another activity: refused.
#[test]
fn s2c2_judge_refuses_a_held_registration_that_is_not_the_docs() {
    let raw = recording(RECORDING);
    let parts = v2(&raw, false);
    let real = registration(&parts);
    // Each forged registration takes the real one's place in the product's whole list: the answer is still published
    // whole on its block, so only the registration's own rules can refuse it.
    let swap = |p: &Part| -> Vec<Part> {
        parts
            .iter()
            .map(|q| {
                if q.seq == real.seq {
                    p.clone()
                } else {
                    q.clone()
                }
            })
            .collect()
    };
    assert_eq!(
        judged(&swap(&real), &raw, &[V2]),
        Vec::<String>::new(),
        "the real registration in the whole list"
    );
    let with = |id: &str, offset: u64| {
        let mut p = real.clone();
        p.native_item_id = id.into();
        p.received_offset = Some(offset);
        p
    };
    let mut forged = vec![
        // The offset component is not the located frame's (another frame of the same message).
        (
            "wrong offset",
            with(&format!("withheld/30/final_answer/message/{ANSWER}"), 29),
        ),
        (
            "wrong offset, the frame's own",
            with(&format!("withheld/29/final_answer/message/{ANSWER}"), 30),
        ),
        (
            "non-canonical decimal 0",
            with(&format!("withheld/029/final_answer/message/{ANSWER}"), 29),
        ),
        (
            "non-canonical decimal +",
            with(&format!("withheld/+29/final_answer/message/{ANSWER}"), 29),
        ),
        (
            "not the frame's item id",
            with(
                &format!("withheld/29/final_answer/message/{COMMENTARY}"),
                29,
            ),
        ),
        (
            "not the frame's item id (prefix)",
            with(
                &format!("withheld/29/final_answer/message/{}", &ANSWER[..20]),
                29,
            ),
        ),
        (
            "phase not the frame's",
            with(&format!("withheld/29/unstarted/message/{ANSWER}"), 29),
        ),
        (
            "phase not the frame's (commentary)",
            with(&format!("withheld/29/commentary/message/{ANSWER}"), 29),
        ),
        // A delta that is not the message's first frame starts nothing.
        (
            "not the message's first frame",
            with(&format!("withheld/30/unstarted/message/{ANSWER}"), 30),
        ),
        // A streamed message (commentary) is never registered.
        (
            "a streamed message",
            with(&format!("withheld/14/commentary/message/{COMMENTARY}"), 14),
        ),
        (
            "a segment suffix",
            with(
                &format!("withheld/29/final_answer/message/{ANSWER}/segment/0"),
                29,
            ),
        ),
        (
            "no message component",
            with(&format!("withheld/29/final_answer/{ANSWER}"), 29),
        ),
    ];
    let mut body = real.clone();
    body.text = "a held diagnostic with a body".into();
    forged.push(("with a body", body));
    let mut complete = real.clone();
    complete.complete = true;
    forged.push(("complete", complete));
    let mut other = real.clone();
    other.activity = Some("final_answer_held".into());
    forged.push(("another activity", other));
    let mut none = real.clone();
    none.activity = None;
    forged.push(("no activity", none));
    let mut kind = real.clone();
    kind.kind = "public.message".into();
    forged.push(("a message", kind));
    for (label, p) in forged {
        assert!(
            refused(&swap(&p), &raw, &[V2]),
            "{label}: {} accepted",
            p.native_item_id
        );
    }
}

/// Item 3: under v2 an aggregated diagnostic's activity outside the closed table is refused, as is the registration's
/// activity in the aggregated form. Stopped item S2C2-F-UNRECOGNISED: the product's
/// `diagnostic/final_answer_display_unrecognised/<message id>` is an identity the stream doc does not define (the doc
/// names the diagnostic, not its identity): the judge keeps refusing it until the lead rules.
#[test]
fn s2c2_judge_refuses_a_held_diagnostic_activity_not_in_the_table() {
    let raw = recording(RECORDING);
    let parts = v2(&raw, false);
    let first = parts
        .iter()
        .find(|p| p.native_item_id == "diagnostic/final_answer_held/item/agentMessage/delta/first")
        .expect("held diagnostic")
        .clone();
    assert!(!refused(std::slice::from_ref(&first), &raw, &[V2]));
    for activity in ["final_answer_bogus", WITHHELD, "final_text_withheld"] {
        let mut p = first.clone();
        p.activity = Some(activity.into());
        p.native_item_id = format!("diagnostic/{activity}/item/agentMessage/delta/first");
        assert!(
            refused(std::slice::from_ref(&p), &raw, &[V2]),
            "{activity} accepted"
        );
    }
    // Stopped (S2C2-F-UNRECOGNISED): built as public_stream.rs `publish_held` builds it.
    let mut unrecognised = first;
    unrecognised.native_item_id = format!("diagnostic/final_answer_display_unrecognised/{ANSWER}");
    unrecognised.block_id = persisted_block(
        &unrecognised.attempt_id,
        &unrecognised.native_stream,
        &unrecognised.native_item_id,
    );
    unrecognised.activity = Some("final_answer_display_unrecognised".into());
    unrecognised.received_offset = Some(60);
    unrecognised.complete = true;
    assert!(refused(std::slice::from_ref(&unrecognised), &raw, &[V2]));
}

/// The doc's two endings of a held answer. Never completed (its turn ended first): the registration and, at the
/// attempt's end, exactly one gap, never complete; whether the message started with item/started (phase final_answer)
/// or with a delta (`unstarted`). Completed: one complete message, no gap. A missing gap, a second gap, a gap without its
/// registration, a gap marked current, a withheld gap on a completed block and a second complete message are refused.
#[test]
fn s2c2_judge_a_held_answer_is_published_once_or_has_exactly_one_gap() {
    for (label, frames, phase) in [
        ("started", answer("ans", None), "final_answer"),
        (
            "delta first",
            HELD.iter().map(|line| delta("ans", line)).collect(),
            "unstarted",
        ),
    ] {
        let raw = raw_of(&frames);
        for coalesce in [false, true] {
            let label = format!("{label} coalesce={coalesce}");
            let parts = v2(&raw, coalesce);
            let r = registration(&parts);
            assert_eq!(
                r.native_item_id,
                format!("withheld/0/{phase}/message/ans"),
                "{label}"
            );
            assert!(!parts.iter().any(|p| p.complete && p.block_id == r.block_id));
            let mut ended = parts.clone();
            ended.push(end_gap(&r, 1000));
            assert_eq!(judged(&ended, &raw, &[V2]), Vec::<String>::new(), "{label}");
            assert!(refused(&ended, &raw, &[]), "{label}: v1");
            assert!(refused(&parts, &raw, &[V2]), "{label}: no gap");
            let mut twice = ended.clone();
            twice.push(end_gap(&r, 1001));
            assert!(refused(&twice, &raw, &[V2]), "{label}: a second gap");
            let orphan: Vec<Part> = ended.iter().filter(|p| p.seq != r.seq).cloned().collect();
            assert!(refused(&orphan, &raw, &[V2]), "{label}: no registration");
            let mut current = parts.clone();
            let mut gap = end_gap(&r, 1000);
            gap.current = true;
            current.push(gap);
            assert!(refused(&current, &raw, &[V2]), "{label}: current");
        }
    }
    let raw = recording(RECORDING);
    let parts = v2(&raw, true);
    let r = registration(&parts);
    let mut gapped = parts.clone();
    gapped.push(end_gap(&r, 1000));
    assert!(refused(&gapped, &raw, &[V2]), "completed, with a gap");
    let mut twice = parts.clone();
    let mut again = twice
        .iter()
        .find(|p| p.complete && p.block_id == r.block_id)
        .expect("published")
        .clone();
    again.seq = 1000;
    twice.push(again);
    assert!(refused(&twice, &raw, &[V2]), "published twice");
}

/// The doc's notices and its other held-family diagnostics, through the product normaliser: a hidden answer's notice
/// (`final_answer_replaced`), a blocked one's (`final_answer_blocked`), a streamed message restricted at its completion
/// (`streamed_answer_display_restricted`, its gap) and an item id reused by a tool (`final_answer_item_id_reused`, its
/// gaps) are accepted under v2; each notice or activity is refused under v1, and a message part with any other
/// activity is refused. An unrecognised decision's notice and diagnostic: `s2c2_fix1_*unrecognised*` below.
#[test]
fn s2c2_judge_reads_the_held_familys_notices_and_diagnostics_by_a_closed_table() {
    let block = json!({"moderated": true, "display": {"mode": "block", "version": 1,
        "reason": {"kind": "protection", "protectionType": "S2C2_PROTECTION"}}});
    let tool = json!({"type": "commandExecution", "id": "ans", "command": "cat notes.txt", "cwd": "/w",
        "processId": null, "source": "agent", "status": "completed", "commandActions": [],
        "aggregatedOutput": "S2C2_TOOL", "exitCode": 0, "durationMs": 3, "startedAtMs": 1, "completedAtMs": 2});
    let reused = {
        let mut frames = answer("ans", Some(hide()));
        frames.push(
            json!({"method": "item/started", "params": {"threadId": "t", "turnId": "r",
            "startedAtMs": 1, "item": tool.clone()}, "emittedAtMs": 1}),
        );
        frames.push(
            json!({"method": "item/completed", "params": {"threadId": "t", "turnId": "r",
            "completedAtMs": 2, "contentTokenCount": null, "item": tool}, "emittedAtMs": 2}),
        );
        frames
    };
    let restricted = vec![
        started(message("c1", "", Some("commentary"), Value::Null)),
        delta("c1", "Streamed line\n"),
        delta("c1", "S2C2_STREAM_TAIL"),
        completed(message(
            "c1",
            "Streamed line\nS2C2_STREAM_TAIL",
            Some("commentary"),
            hide(),
        )),
    ];
    for (label, frames, activity) in [
        ("hide", answer("ans", Some(hide())), "final_answer_replaced"),
        ("block", answer("ans", Some(block)), "final_answer_blocked"),
        (
            "restricted",
            restricted,
            "streamed_answer_display_restricted",
        ),
        ("reused", reused, "final_answer_item_id_reused"),
    ] {
        let raw = raw_of(&frames);
        for coalesce in [false, true] {
            let label = format!("{label} coalesce={coalesce}");
            let parts = v2(&raw, coalesce);
            let named: Vec<&Part> = parts
                .iter()
                .filter(|p| p.activity.as_deref() == Some(activity) && p.kind != "public.gap")
                .collect();
            assert!(!named.is_empty(), "{label}: {parts:#?}");
            assert_eq!(judged(&parts, &raw, &[V2]), Vec::<String>::new(), "{label}");
            for p in &named {
                assert!(
                    refused(std::slice::from_ref(*p), &raw, &[]),
                    "{label}: {} under v1",
                    p.native_item_id
                );
            }
            if let Some(notice) = named.iter().find(|p| p.kind == "public.message") {
                let mut other = (*notice).clone();
                other.activity = Some("final_answer_bogus".into());
                assert!(refused(&[other], &raw, &[V2]), "{label}: another activity");
            }
        }
    }
}

/// An agentMessage item/started of message `id` whose `phase` member is `phase` (`None`: no `phase` key), in 0.174.0's
/// reviewed shape.
fn started_with(id: &str, phase: Option<Value>) -> Value {
    let mut item = message(id, "", None, Value::Null);
    if let Some(phase) = phase {
        item["phase"] = phase;
    }
    started(item)
}

/// S2C2-F-PHASE (lead ruling; dc-s2c-held.md erratum): the registration's `<起始相位>` is the label the product's
/// `hold::class_of` gives the message's first frame, the closed set final_answer, phase_missing (no `phase` key),
/// phase_null (`phase: null`), phase_unknown (a string outside the enum) and unstarted (a delta first). From frames of each shape through the product normaliser under v2: the registration names that label and is
/// accepted, the answer published whole at its completion and, never completed, with its one end gap; the same
/// registration naming any other label of the set (or one outside it) is refused.
#[test]
fn s2c2_fix1_judge_reads_each_phase_label_by_class_ofs_rule() {
    const LABELS: [&str; 5] = [
        "final_answer",
        "phase_missing",
        "phase_null",
        "phase_unknown",
        "unstarted",
    ];
    let shapes: Vec<(&str, Option<Value>)> = vec![
        ("final_answer", Some(json!("final_answer"))),
        ("phase_missing", None),
        ("phase_null", Some(Value::Null)),
        ("phase_unknown", Some(json!("S2C2_PHASE"))),
    ];
    let mut cases: Vec<(String, &str, Vec<Value>)> = Vec::new();
    for (label, phase) in shapes {
        let mut frames = vec![started_with("ans", phase.clone())];
        frames.extend(HELD.iter().map(|line| delta("ans", line)));
        cases.push((
            format!("{label} {phase:?} never completed"),
            label,
            frames.clone(),
        ));
        let mut done = message("ans", &HELD.concat(), None, Value::Null);
        if let Some(phase) = phase.clone() {
            done["phase"] = phase;
        }
        frames.push(completed(done));
        cases.push((format!("{label} {phase:?} completed"), label, frames));
    }
    cases.push((
        "unstarted never completed".into(),
        "unstarted",
        HELD.iter().map(|line| delta("ans", line)).collect(),
    ));
    for (case, label, frames) in cases {
        let raw = raw_of(&frames);
        for coalesce in [false, true] {
            let case = format!("{case} coalesce={coalesce}");
            let parts = v2(&raw, coalesce);
            let r = registration(&parts);
            assert_eq!(
                r.native_item_id,
                format!("withheld/0/{label}/message/ans"),
                "{case}: {parts:#?}"
            );
            let mut ended = parts.clone();
            if !parts.iter().any(|p| p.complete && p.block_id == r.block_id) {
                ended.push(end_gap(&r, 1000));
            }
            assert_eq!(judged(&ended, &raw, &[V2]), Vec::<String>::new(), "{case}");
            for other in LABELS.iter().chain(&["commentary", "S2C2_PHASE"]) {
                if *other == label {
                    continue;
                }
                let forged: Vec<Part> = ended
                    .iter()
                    .cloned()
                    .map(|mut p| {
                        if p.native_item_id == r.native_item_id {
                            p.native_item_id = format!("withheld/0/{other}/message/ans");
                        }
                        p
                    })
                    .collect();
                assert!(
                    refused(&forged, &raw, &[V2]),
                    "{case}: the label {other} accepted on a {label} frame"
                );
            }
        }
    }
}

/// A held answer `ans` (phase final_answer) completed with the display decision `moderation`, which the product does
/// not recognise.
fn unrecognised(moderation: Value) -> Vec<Value> {
    answer("ans", Some(moderation))
}

/// S2C2-F-UNRECOGNISED (lead ruling; dc-s2c-held.md extension): through the product's real normaliser under v2, a
/// 0.174.0-shaped completion whose display decision the product does not recognise (moderated without a display, an
/// unreviewed mode, a block of an unreviewed reason) publishes the uncategorised block notice and
/// `diagnostic/final_answer_display_unrecognised/ans` at the completion frame; the judge accepts both. Refused: the
/// diagnostic without its notice, with a categorised notice, a second one, one whose body carries a member value of the
/// decision, one under another family, at another frame, naming another id, incomplete, without a body, or whose body
/// does not name the family.
#[test]
fn s2c2_fix1_judge_reads_the_unrecognised_decisions_diagnostic_by_its_rules() {
    const ID: &str = "diagnostic/final_answer_display_unrecognised/ans";
    for (case, moderation, value) in [
        (
            "moderated without a display",
            json!({"moderated": true}),
            None,
        ),
        (
            "an unreviewed mode",
            json!({"moderated": true, "display": {"mode": "S2C2_MODE", "version": 1}}),
            Some("S2C2_MODE"),
        ),
        (
            "a block of an unreviewed reason",
            json!({"moderated": true, "display": {"mode": "block", "version": 1,
                "reason": {"kind": "S2C2_KIND"}}}),
            Some("S2C2_KIND"),
        ),
    ] {
        let raw = raw_of(&unrecognised(moderation));
        for coalesce in [false, true] {
            let case = format!("{case} coalesce={coalesce}");
            let parts = v2(&raw, coalesce);
            let d = parts
                .iter()
                .find(|p| p.native_item_id == ID)
                .unwrap_or_else(|| panic!("{case}: the product's diagnostic: {parts:#?}"))
                .clone();
            let notice = parts
                .iter()
                .find(|p| {
                    p.kind == "public.message"
                        && p.activity.as_deref() == Some("final_answer_blocked")
                })
                .expect("the notice")
                .clone();
            assert_eq!(
                (
                    d.received_offset,
                    notice.name.as_deref(),
                    d.complete,
                    d.block_id.as_str()
                ),
                (
                    notice.received_offset,
                    None,
                    true,
                    persisted_block(REPLAY_ATTEMPT, &d.native_stream, ID).as_str()
                ),
                "{case}"
            );
            assert_eq!(judged(&parts, &raw, &[V2]), Vec::<String>::new(), "{case}");
            let refuse = |what: &str, parts: Vec<Part>, granted: &[&str]| {
                assert!(refused(&parts, &raw, granted), "{case}: {what} accepted");
            };
            let change = |target: u64, edit: &dyn Fn(&mut Part)| -> Vec<Part> {
                parts
                    .iter()
                    .cloned()
                    .map(|mut p| {
                        if p.seq == target {
                            edit(&mut p);
                        }
                        p
                    })
                    .collect()
            };
            refuse(
                "no notice",
                parts
                    .iter()
                    .filter(|p| p.seq != notice.seq)
                    .cloned()
                    .collect(),
                &[V2],
            );
            refuse(
                "a categorised notice",
                change(notice.seq, &|p| p.name = Some("protection".into())),
                &[V2],
            );
            let mut twice = parts.clone();
            let mut again = d.clone();
            again.seq = 1000;
            twice.push(again);
            refuse("a second one", twice, &[V2]);
            if let Some(value) = value {
                refuse(
                    "a body carrying a member value",
                    change(d.seq, &|p| p.text.push_str(value)),
                    &[V2],
                );
            }
            for granted in [&[][..], &[V1][..], &["codex-exec-v1"][..]] {
                refuse("another family", parts.clone(), granted);
            }
            refuse(
                "at another frame",
                change(d.seq, &|p| p.received_offset = r_offset(&parts)),
                &[V2],
            );
            for other in [
                "diagnostic/final_answer_display_unrecognised/other",
                "diagnostic/final_answer_display_unrecognised/(id not shown)",
            ] {
                refuse(
                    other,
                    change(d.seq, &|p| {
                        p.native_item_id = other.into();
                        p.block_id = persisted_block(&p.attempt_id, &p.native_stream, other);
                    }),
                    &[V2],
                );
            }
            refuse("incomplete", change(d.seq, &|p| p.complete = false), &[V2]);
            refuse("without a body", change(d.seq, &|p| p.text.clear()), &[V2]);
            refuse(
                "a body without the family",
                change(d.seq, &|p| p.text = p.text.replace(V2, "codex")),
                &[V2],
            );
        }
    }
}

/// The offset of the held answer's registration (its item/started), a frame that is not its completion.
fn r_offset(parts: &[Part]) -> Option<u64> {
    registration(parts).received_offset
}

/// S2C2-R-102: a registration marked complete is refused by its own shape (DC-S2C-HELD (1): never complete), also when
/// it is alone: no other complete part on its block and no gap, where the end rule's count sees one complete part and
/// lets it pass. The same registration not complete, with its end gap, is accepted.
#[test]
fn s2c4_judge_refuses_a_lone_complete_registration_by_its_shape() {
    let raw = raw_of(&answer("ans", None));
    let real = registration(&v2(&raw, false));
    assert_eq!(
        judged(&[real.clone(), end_gap(&real, 1000)], &raw, &[V2]),
        Vec::<String>::new(),
        "the registration with its end gap"
    );
    let mut lone = real;
    lone.complete = true;
    assert_eq!(
        held_answers_end(std::slice::from_ref(&lone)),
        Ok(()),
        "the end rule alone lets a lone complete registration pass"
    );
    assert!(
        refused(std::slice::from_ref(&lone), &raw, &[V2]),
        "a lone complete registration accepted"
    );
}

/// R-GAP-ID (S2-c2 review): each withheld gap repeats its OWN registration's identity on that registration's block.
/// Two held answers, `ans-a` never completed and `ans-b` published whole: `ans-a`'s block with its own end gap is
/// accepted; with a gap that names `ans-b`'s registration instead (its identity holds: located at `ans-b`'s first
/// frame), the block has one gap and nothing complete, so only the identity of gap and registration refuses it.
#[test]
fn s2c4_judge_refuses_a_withheld_gap_that_names_another_registration() {
    let mut frames = answer("ans-a", None);
    frames.extend(answer("ans-b", Some(Value::Null)));
    let raw = raw_of(&frames);
    for coalesce in [false, true] {
        let parts = v2(&raw, coalesce);
        let registrations: Vec<Part> = parts
            .iter()
            .filter(|p| p.native_item_id.starts_with("withheld/"))
            .cloned()
            .collect();
        assert_eq!(
            registrations
                .iter()
                .map(|r| r.native_item_id.as_str())
                .collect::<Vec<_>>(),
            [
                "withheld/0/final_answer/message/ans-a",
                "withheld/3/final_answer/message/ans-b"
            ],
            "coalesce={coalesce}"
        );
        let (a, b) = (&registrations[0], &registrations[1]);
        let mut ended = parts.clone();
        ended.push(end_gap(a, 1000));
        assert_eq!(
            judged(&ended, &raw, &[V2]),
            Vec::<String>::new(),
            "coalesce={coalesce}: ans-a's own end gap"
        );
        let mut forged = parts.clone();
        let mut other = end_gap(b, 1000);
        other.block_id = a.block_id.clone();
        forged.push(other);
        assert!(
            refused(&forged, &raw, &[V2]),
            "coalesce={coalesce}: a gap on ans-a's block naming ans-b's registration accepted"
        );
    }
}

/// S2C2-FIX1-GUARD-RR: a tainted block's second reused frame of the same kind has no second gap.
/// The product still counts it (`record_unmapped` once per frame). Two non-identical
/// `item/started` tool frames after the id is terminal: the summary count is 2 and the judge
/// accepts the product's parts.
#[test]
fn low19_guard_rr_a_tainted_blocks_second_reused_frame_is_counted() {
    let tool = |command: &str| {
        json!({"type": "commandExecution", "id": "ans", "command": command, "cwd": "/w",
            "processId": null, "source": "agent", "status": "completed", "commandActions": [],
            "aggregatedOutput": command, "exitCode": 0, "durationMs": 3, "startedAtMs": 1,
            "completedAtMs": 2})
    };
    let mut frames = answer("ans", Some(hide()));
    for command in ["cat notes-a.txt", "cat notes-b.txt"] {
        frames.push(
            json!({"method": "item/started", "params": {"threadId": "t", "turnId": "r",
            "startedAtMs": 1, "item": tool(command)}, "emittedAtMs": 1}),
        );
    }
    let raw = raw_of(&frames);
    let parts = v2(&raw, false);
    let summary = "diagnostic/final_answer_item_id_reused/item/started/commandExecution/summary/2";
    assert!(
        parts.iter().any(|p| p.native_item_id == summary),
        "the product counts both reused frames: {parts:#?}"
    );
    // answer() is four frames (0..3); the two tool item/started frames are offsets 4 and 5.
    // The only reuse gap is at 4. First-or-gap therefore counts one frame.
    let log = super::native::Log::new(super::native::Family::CodexHeld, &raw);
    let guard = super::native::guard_of(V2, &raw).expect("guard");
    let stream: Vec<&Part> = parts.iter().collect();
    let counted = log.counted(
        "final_answer_item_id_reused",
        "item/started/commandExecution",
        &stream,
        &guard,
    );
    assert_eq!(
        counted,
        vec![4, 5],
        "a tainted block's second reused frame is still counted by the product"
    );
    assert_eq!(
        seq_follows_raw_order_by(&parts, &[V2], |_| &raw),
        Ok(()),
        "the judge accepts the product's summary of both reused frames"
    );
}

/// S2C2-FIX1-MEMBER: the unrecognised diagnostic's body may name the path words `show`, `hide` and
/// `block` (the product's own why, and the treatment word) and must still carry no other member
/// value, including a boolean or a number. The `(id not shown)` id is the one the product writes
/// when the item id is not a safe discriminant.
#[test]
fn low19_member_an_unrecognised_show_variant_and_a_bool_leaf_follow_the_body_rule() {
    // The boolean leaf is asserted first: a body that copies `true` is accepted while only string
    // leaves are read.
    let plain = raw_of(&unrecognised(json!({"moderated": true})));
    let parts = v2(&plain, false);
    let d = parts
        .iter()
        .find(|p| p.native_item_id == "diagnostic/final_answer_display_unrecognised/ans")
        .expect("the product's diagnostic")
        .clone();
    let mut carried = parts.clone();
    let body = carried.iter_mut().find(|p| p.seq == d.seq).expect("body");
    body.text.push_str(" true");
    assert!(
        refused(&carried, &plain, &[V2]),
        "a body carrying the boolean member true was accepted"
    );
    let show = json!({"moderated": true, "display": {"mode": "show", "version": 1,
        "trustedContacts": "check", "extra": "S2C2_SHOW_EXTRA"}});
    let raw = raw_of(&unrecognised(show));
    let parts = v2(&raw, false);
    assert_eq!(
        judged(&parts, &raw, &[V2]),
        Vec::<String>::new(),
        "the product's show-variant why is not a copied member value: {parts:#?}"
    );
}

/// S2C2-FIX1-MEMBER: an item id the product cannot show (`safe_discriminant` rejects a longer id)
/// is written as `(id not shown)`. The judge accepts that product diagnostic.
#[test]
fn low19_member_the_product_writes_id_not_shown_for_an_unsafe_item_id() {
    let id = "a".repeat(129);
    let raw = raw_of(&answer(&id, Some(json!({"moderated": true}))));
    let parts = v2(&raw, false);
    let want = "diagnostic/final_answer_display_unrecognised/(id not shown)";
    assert!(
        parts.iter().any(|p| p.native_item_id == want),
        "the product did not write {want}: {parts:#?}"
    );
    assert_eq!(
        judged(&parts, &raw, &[V2]),
        Vec::<String>::new(),
        "the judge refused the product's (id not shown) diagnostic"
    );
}

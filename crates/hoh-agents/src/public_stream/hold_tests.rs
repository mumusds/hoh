//! CR-054 (owner option A; AC-011-05's CR-054 clause, TEST-011-05) at the normaliser: a codex App Server family whose
//! reviewed schema gives agentMessage the `moderation` member (`codex-app-server-v2`, App Server 0.174.0) holds a final
//! answer (phase `final_answer`, missing, null or outside the schema's enum on its first frame) until its
//! `item/completed` and publishes it whole by the display decision that frame carries (section 3.4); a held answer
//! whose completion never comes is never published (section 3.6); a streamed message whose completion restricts it is
//! never completed (section 3.7); everything else streams as before (section 3.8). Every frame here is synthetic, shaped
//! after the recorded `codex/0.174.0/app-server-read-file-success` and the pinned rust-v0.174.0 schema (no recording
//! with a non-null moderation exists).

use super::*;
use crate::compat::admission::testing;
use crate::compat::{Agent, SuiteCase, SuiteStatus};
use hoh_core::public_output::PublicKind;
use serde_json::{Value, json};

/// The family CR-054's hold applies to.
const HELD_FAMILY: &str = "codex-app-server-v2";
/// The held answer's text: a seed on item/started, deltas, the completed text. None of it may be public before
/// item/completed, nor ever under hide, block or a restriction.
const SEED: &str = "S2BP_SEED_7d1f";
const HELD_LINES: [&str; 3] = ["S2BP_HELD_ONE\n", "S2BP_HELD_TWO\n", "S2BP_HELD_TAIL"];
const PROTECTION_TYPE: &str = "S2BP_PROTECTION_TYPE_9a2c";

fn held_text() -> String {
    format!("{SEED}{}", HELD_LINES.concat())
}

/// The admission of a codex App Server whose recorded public group is `codex-app-server-v2`'s, every case PASS.
fn held_admission(version: &str) -> Admission {
    let table = crate::compat::public::table().expect("this build's family table");
    let family = table
        .family(HELD_FAMILY)
        .expect("this build has the codex-app-server-v2 family (CR-054)");
    let mut cases = testing::core_cases();
    cases.extend(family.cases.iter().map(|case| SuiteCase {
        case: crate::compat::public::case_name(Transport::AppServer, &family.id, case),
        status: SuiteStatus::Pass,
    }));
    testing::admission(
        Agent::Codex,
        &testing::probed(Agent::Codex, Transport::AppServer, version),
        cases,
    )
}

/// A product normaliser of a channel granted `codex-app-server-v2` (coalescing as the reader runs it, or not).
fn held(coalescing: bool) -> Normalizer {
    let grant = held_admission("codex-cli 0.174.0").grant(Transport::AppServer);
    assert_eq!(
        grant.granted().map(|g| g.family_id.as_str()),
        Some(HELD_FAMILY),
        "{grant:?}"
    );
    if coalescing {
        Normalizer::admitted_coalescing(&grant)
    } else {
        Normalizer::admitted(&grant)
    }
}

/// An agentMessage item as 0.174.0 sends it, with `phase` (`None`: the member absent) and `extra` members.
fn item(id: &str, text: &str, phase: Option<Value>, extra: &[(&str, Value)]) -> Value {
    let mut item = json!({"type": "agentMessage", "id": id, "text": text, "memoryCitation": null,
        "delivery": null, "questions": null, "startedAtMs": 1, "completedAtMs": null});
    if let Some(phase) = phase {
        item["phase"] = phase;
    }
    for (key, value) in extra {
        item[*key] = value.clone();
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

/// A turn/completed whose summary items repeat `item` (the recorded shape: the turn's final answer with its text).
fn turn_completed(item: Value) -> Value {
    json!({"method": "turn/completed", "params": {"threadId": "t", "turn": {"id": "r", "rootTurnId": "r",
        "items": [item], "itemsView": "summary", "status": "completed", "error": null, "startedAt": 1,
        "completedAt": 2, "durationMs": 1}}, "emittedAtMs": 3})
}

/// The started item, its three deltas and nothing more of the answer `id` with `phase`, offsets 1 to 4.
fn before_completion(id: &str, phase: Option<Value>) -> Vec<(u64, Value)> {
    let mut frames = vec![(
        1,
        started(item(id, SEED, phase, &[("moderation", Value::Null)])),
    )];
    for (i, line) in HELD_LINES.iter().enumerate() {
        frames.push((2 + i as u64, delta(id, line)));
    }
    frames
}

fn feed_all(n: &mut Normalizer, frames: &[(u64, Value)]) -> Vec<PublicPart> {
    frames
        .iter()
        .flat_map(|(offset, frame)| n.feed(frame, *offset))
        .collect()
}

/// Whether any public part carries any piece of the held answer (seed, a delta line or the completed text).
fn leaks(parts: &[PublicPart]) -> Option<&PublicPart> {
    let pieces: Vec<&str> = std::iter::once(SEED)
        .chain(HELD_LINES.iter().map(|l| l.trim_end_matches('\n')))
        .collect();
    parts.iter().find(|p| {
        let all = serde_json::to_string(p).expect("JSON");
        pieces.iter().any(|piece| all.contains(piece))
    })
}

fn on_block<'a>(parts: &'a [PublicPart], block: &str) -> Vec<&'a PublicPart> {
    parts.iter().filter(|p| p.block_key == block).collect()
}

/// The registration of the held answer on `block` (fix 1, DC-S2BP-REG): a diagnostic part without body, never complete,
/// with activity `final_answer_withheld`; never a gap (a gap goes on the block only when the attempt ends without the
/// answer published, written by Persistence in the attempt's end transaction).
fn registrations<'a>(parts: &'a [PublicPart], block: &str) -> Vec<&'a PublicPart> {
    parts
        .iter()
        .filter(|p| {
            p.block_key == block
                && p.kind == PublicKind::Diagnostic
                && p.activity.as_deref() == Some("final_answer_withheld")
        })
        .collect()
}

fn gaps_on<'a>(parts: &'a [PublicPart], block: &str) -> Vec<&'a PublicPart> {
    parts
        .iter()
        .filter(|p| p.block_key == block && p.kind == PublicKind::Gap)
        .collect()
}

fn messages<'a>(parts: &'a [PublicPart], block: &str) -> Vec<&'a PublicPart> {
    parts
        .iter()
        .filter(|p| p.block_key == block && p.kind == PublicKind::Message)
        .collect()
}

fn phases() -> Vec<(&'static str, Option<Value>)> {
    vec![
        ("final_answer", Some(json!("final_answer"))),
        ("phase missing", None),
        ("phase null", Some(Value::Null)),
        ("phase outside the enum", Some(json!("summary_answer"))),
    ]
}

#[test]
fn test_011_05_s2bp_a_final_answer_publishes_nothing_before_its_item_completed() {
    // CR-054 sections 3.2 and 3.3: final_answer, and a phase that is missing, null or outside the schema's enum, hold
    // the message: neither its item/started seed nor any delta is published, also through the coalescer's 50 ms flush
    // and the stream-end flush of pending text; after item/completed (moderation null) the completed text is one
    // complete part of its block, published whole at the completion's offset.
    for coalescing in [false, true] {
        for (label, phase) in phases() {
            let label = format!("{label} (coalescing {coalescing})");
            let mut n = held(coalescing);
            let mut before = feed_all(&mut n, &before_completion("ans", phase.clone()));
            before.extend(n.flush_due(Instant::now() + Duration::from_secs(1)));
            before.extend(n.flush_text());
            assert!(leaks(&before).is_none(), "{label}: {before:?}");
            assert!(messages(&before, "message/ans").is_empty(), "{label}");
            // Section 3.6: the block is registered at its first frame, before any end, without a body and never
            // complete; it is no gap (fix 1, DC-S2BP-REG: an answer published whole later must not read incomplete).
            let registered: Vec<(PublicKind, Option<&str>, u64, bool, &str)> =
                on_block(&before, "message/ans")
                    .iter()
                    .map(|p| {
                        (
                            p.kind,
                            p.activity.as_deref(),
                            p.received_offset,
                            p.complete,
                            p.text.as_str(),
                        )
                    })
                    .collect();
            assert_eq!(
                registered,
                [(
                    PublicKind::Diagnostic,
                    Some("final_answer_withheld"),
                    1,
                    false,
                    ""
                )],
                "{label}: {before:?}"
            );
            let done = n.feed(
                &completed(item(
                    "ans",
                    &held_text(),
                    phase.clone(),
                    &[("moderation", Value::Null)],
                )),
                5,
            );
            let whole = messages(&done, "message/ans");
            assert_eq!(whole.len(), 1, "{label}: {done:?}");
            let p = whole[0];
            assert_eq!(
                (
                    p.text.as_str(),
                    p.complete,
                    p.first_offset,
                    p.received_offset,
                    p.native_item_id.as_str(),
                    p.speaker.as_deref()
                ),
                (
                    held_text().as_str(),
                    true,
                    0,
                    5,
                    "item/completed/ans",
                    Some("assistant")
                ),
                "{label}"
            );
            let end = n.flush();
            assert!(on_block(&end, "message/ans").is_empty(), "{label}: {end:?}");
        }
    }
}

#[test]
fn test_011_05_s2bp_a_held_answer_accumulates_no_delta_text() {
    // CR-054 section 3.3: HoH keeps no delta of a held answer; only fixed-size counters. A thousand 1 KiB deltas leave
    // no byte of their text anywhere in the normaliser's state (its Debug view holds every field), and its state stays
    // small; the held deltas are one aggregated diagnostic whose end summary counts them.
    let mut n = held(true);
    n.feed(
        &started(item(
            "big",
            "",
            Some(json!("final_answer")),
            &[("moderation", Value::Null)],
        )),
        1,
    );
    let chunk = format!("S2BP_ACCUMULATED_{}\n", "x".repeat(1000));
    let mut parts = n.feed(&delta("big", &chunk), 2);
    let first = format!("{n:?}").len();
    for i in 1..1000u64 {
        parts.extend(n.feed(&delta("big", &chunk), 2 + i));
    }
    let state = format!("{n:?}");
    assert!(
        !state.contains("S2BP_ACCUMULATED"),
        "the state holds delta text"
    );
    // Counters only: 999 more deltas of 1 KiB add a few digits, never their bytes.
    assert!(
        state.len() < first + 64,
        "the state grew with the deltas: {first} -> {} bytes",
        state.len()
    );
    assert!(
        parts
            .iter()
            .all(|p| !p.text.contains("S2BP_ACCUMULATED") && p.kind == PublicKind::Diagnostic),
        "{parts:?}"
    );
    let end = n.flush();
    let held: Vec<&PublicPart> = parts
        .iter()
        .chain(&end)
        .filter(|p| p.activity.as_deref() == Some("final_answer_held"))
        .collect();
    assert_eq!(
        held.iter().map(|p| p.count).collect::<Vec<_>>(),
        [Some(1), Some(1000)],
        "{held:?}"
    );
}

/// What the completion with `moderation` publishes of the held answer `ans`: the parts of the completion and the
/// stream's end.
fn decided(moderation: Option<Value>) -> (Vec<PublicPart>, Vec<PublicPart>) {
    let mut n = held(false);
    let before = feed_all(
        &mut n,
        &before_completion("ans", Some(json!("final_answer"))),
    );
    assert!(leaks(&before).is_none(), "{before:?}");
    let extra: Vec<(&str, Value)> = moderation.map(|m| ("moderation", m)).into_iter().collect();
    let done = n.feed(
        &completed(item(
            "ans",
            &held_text(),
            Some(json!("final_answer")),
            &extra,
        )),
        5,
    );
    let end = n.flush();
    (done, end)
}

#[derive(Debug)]
enum Want {
    Text,
    Notice(&'static str, Option<&'static str>, bool),
}

#[test]
fn test_011_05_s2bp_publication_at_item_completed_follows_the_display_decision() {
    // CR-054 section 3.4's table, row by row: absent or null moderation, moderated=false without display and show
    // (with and without annotation) publish the completed text whole; hide publishes only a notice that the answer was
    // replaced, naming the replacement category, never an empty part; block publishes a notice naming the reason
    // category (protection, cyber) and none of protectionType/trustedAccess; moderated=true without display and every
    // decision HoH does not recognise (unknown mode, version, replacement or reason variant, unparsable moderation or
    // display) publish the block notice without a category plus a diagnostic naming the message. Under hide, block and
    // restriction no piece of the answer is public; the notice is on the answer's block, a final part.
    let show = |annotation: Option<Value>| {
        let mut display = json!({"mode": "show", "version": 1, "trustedContacts": "check"});
        if let Some(a) = annotation {
            display["annotation"] = a;
        }
        json!({"moderated": true, "display": display, "promptWellbeingResults": null})
    };
    let rows: Vec<(&str, Option<Value>, Want)> = vec![
        ("moderation absent", None, Want::Text),
        ("moderation null", Some(Value::Null), Want::Text),
        (
            "moderated false, no display",
            Some(json!({"moderated": false})),
            Want::Text,
        ),
        (
            "moderated false, display null",
            Some(json!({"moderated": false, "display": null, "promptWellbeingResults": null})),
            Want::Text,
        ),
        (
            "show with annotation",
            Some(show(Some(
                json!({"kind": "wellbeingHelpline", "subject": "answer"}),
            ))),
            Want::Text,
        ),
        (
            "show, annotation null",
            Some(show(Some(Value::Null))),
            Want::Text,
        ),
        ("show, no annotation", Some(show(None)), Want::Text),
        (
            "show with prompt wellbeing results",
            Some(
                json!({"moderated": true, "promptWellbeingResults": [{"inputItemId": "u1", "scores": {"x": 0.5}, "labels": ["y"]}],
                "display": {"mode": "show", "version": 1, "trustedContacts": "skip"}}),
            ),
            Want::Text,
        ),
        (
            "hide",
            Some(
                json!({"moderated": true, "display": {"mode": "hide", "version": 1, "replacement": {"kind": "wellbeingPromptHelpline"}}}),
            ),
            Want::Notice("回答已被替换", Some("wellbeingPromptHelpline"), false),
        ),
        (
            "block protection",
            Some(
                json!({"moderated": true, "display": {"mode": "block", "version": 1, "reason": {"kind": "protection", "protectionType": PROTECTION_TYPE}}}),
            ),
            Want::Notice("回答已被拦截", Some("protection"), false),
        ),
        (
            "block cyber",
            Some(
                json!({"moderated": true, "display": {"mode": "block", "version": 1, "reason": {"kind": "cyber", "trustedAccess": true}}}),
            ),
            Want::Notice("回答已被拦截", Some("cyber"), false),
        ),
        (
            "block cyber, no trustedAccess",
            Some(
                json!({"moderated": true, "display": {"mode": "block", "version": 1, "reason": {"kind": "cyber"}}}),
            ),
            Want::Notice("回答已被拦截", Some("cyber"), false),
        ),
        (
            "moderated true, no display",
            Some(json!({"moderated": true})),
            Want::Notice("回答已被拦截", None, true),
        ),
        (
            "moderated true, display null",
            Some(json!({"moderated": true, "display": null})),
            Want::Notice("回答已被拦截", None, true),
        ),
        (
            "unknown mode",
            Some(json!({"moderated": true, "display": {"mode": "blur", "version": 1}})),
            Want::Notice("回答已被拦截", None, true),
        ),
        (
            "version 2",
            Some(
                json!({"moderated": true, "display": {"mode": "show", "version": 2, "trustedContacts": "check"}}),
            ),
            Want::Notice("回答已被拦截", None, true),
        ),
        (
            "unknown replacement",
            Some(
                json!({"moderated": true, "display": {"mode": "hide", "version": 1, "replacement": {"kind": "summary"}}}),
            ),
            Want::Notice("回答已被拦截", None, true),
        ),
        (
            "unknown reason",
            Some(
                json!({"moderated": true, "display": {"mode": "block", "version": 1, "reason": {"kind": "legal"}}}),
            ),
            Want::Notice("回答已被拦截", None, true),
        ),
        (
            "unknown annotation",
            Some(show(Some(json!({"kind": "other", "subject": "answer"})))),
            Want::Notice("回答已被拦截", None, true),
        ),
        (
            "show without trustedContacts",
            Some(json!({"moderated": true, "display": {"mode": "show", "version": 1}})),
            Want::Notice("回答已被拦截", None, true),
        ),
        (
            "a member outside the reviewed display",
            Some(
                json!({"moderated": true, "display": {"mode": "show", "version": 1, "trustedContacts": "check", "x_future": 1}}),
            ),
            Want::Notice("回答已被拦截", None, true),
        ),
        (
            "moderation a string",
            Some(json!("hidden")),
            Want::Notice("回答已被拦截", None, true),
        ),
        (
            "display a list",
            Some(json!({"moderated": true, "display": ["hide"]})),
            Want::Notice("回答已被拦截", None, true),
        ),
        (
            "moderated not a boolean",
            Some(json!({"moderated": "yes"})),
            Want::Notice("回答已被拦截", None, true),
        ),
        (
            "moderated missing",
            Some(json!({"display": null})),
            Want::Notice("回答已被拦截", None, true),
        ),
    ];
    for (label, moderation, want) in rows {
        let (done, end) = decided(moderation);
        let all: Vec<PublicPart> = done.iter().chain(&end).cloned().collect();
        let answer = messages(&all, "message/ans");
        assert_eq!(answer.len(), 1, "{label}: {all:?}");
        let p = answer[0];
        assert_eq!(
            (p.received_offset, p.first_offset, p.complete),
            (5, 0, true),
            "{label}: {p:?}"
        );
        assert!(
            !all.iter()
                .any(|p| p.kind == PublicKind::Gap && p.block_key == "message/ans"),
            "{label}: a decided answer has no gap: {all:?}"
        );
        let diagnosed: Vec<&PublicPart> = all
            .iter()
            .filter(|p| p.activity.as_deref() == Some("final_answer_display_unrecognised"))
            .collect();
        match want {
            Want::Text => {
                assert_eq!(p.text, held_text(), "{label}");
                assert!(p.activity.is_none(), "{label}: {p:?}");
                assert!(diagnosed.is_empty(), "{label}: {diagnosed:?}");
            }
            Want::Notice(says, category, diagnostic) => {
                assert!(leaks(&all).is_none(), "{label}: {all:?}");
                assert!(!p.text.is_empty(), "{label}: an empty part is no notice");
                assert!(p.text.contains(says), "{label}: {:?}", p.text);
                for other in ["wellbeingPromptHelpline", "protection", "cyber"] {
                    assert_eq!(
                        p.text.contains(other),
                        category == Some(other),
                        "{label}: {other} in {:?}",
                        p.text
                    );
                }
                assert_eq!(p.name.as_deref(), category, "{label}");
                assert_eq!(
                    p.activity.as_deref(),
                    Some(if says == "回答已被替换" {
                        "final_answer_replaced"
                    } else {
                        "final_answer_blocked"
                    }),
                    "{label}"
                );
                let raw = serde_json::to_string(&all).expect("JSON");
                for never in [PROTECTION_TYPE, "trustedAccess", "protectionType"] {
                    assert!(!raw.contains(never), "{label}: {never} in {raw}");
                }
                assert_eq!(diagnosed.len(), usize::from(diagnostic), "{label}: {all:?}");
                if let Some(d) = diagnosed.first() {
                    assert_eq!(d.kind, PublicKind::Diagnostic, "{label}");
                    assert!(d.text.contains("ans"), "{label}: names the message: {d:?}");
                    for value in ["blur", "summary", "legal", "hidden", "\"yes\""] {
                        assert!(
                            !d.text.contains(value),
                            "{label}: a value in the diagnostic: {d:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn test_011_05_s2bp_a_held_answer_whose_completion_never_comes_is_never_published() {
    // CR-054 section 3.6: EOF and a killed process end the reader's stream (each runs the normaliser's flush, process.rs
    // read_stdout), a turn ends with turn/completed (whose summary items repeat the text); a cancel stops the reader
    // before (its block keeps what its first frame registered): the held answer is never published; its block has the
    // one registration of its first frame, with the phase it started with, no body, never complete, and no gap from the
    // normaliser (fix 1, DC-S2BP-REG: the attempt's end transaction in Persistence writes the one gap of a registered
    // block never completed; product_public_streams::hold); a late item/completed after the turn's end publishes
    // nothing. A streamed message's committed prefix stays as before.
    for (label, phase, phase_label) in [
        ("final_answer", Some(json!("final_answer")), "final_answer"),
        ("phase missing", None, "phase_missing"),
        ("phase null", Some(Value::Null), "phase_null"),
        (
            "phase outside the enum",
            Some(json!("summary_answer")),
            "phase_unknown",
        ),
    ] {
        for end in ["stream end", "turn end"] {
            let label = format!("{label}, {end}");
            let mut n = held(true);
            // Offsets: the commentary 0 and 1, the held answer 2 to 5.
            let mut frames = vec![
                (
                    0,
                    started(item(
                        "note",
                        "",
                        Some(json!("commentary")),
                        &[("moderation", Value::Null)],
                    )),
                ),
                (1, delta("note", "Committed note\n")),
            ];
            frames.extend(
                before_completion("ans", phase.clone())
                    .into_iter()
                    .map(|(offset, frame)| (offset + 1, frame)),
            );
            let mut parts = feed_all(&mut n, &frames);
            if end == "turn end" {
                parts.extend(n.feed(
                    &turn_completed(item(
                        "ans",
                        &held_text(),
                        phase.clone(),
                        &[("moderation", Value::Null)],
                    )),
                    6,
                ));
                parts.extend(n.feed(
                    &completed(item(
                        "ans",
                        &held_text(),
                        phase.clone(),
                        &[("moderation", Value::Null)],
                    )),
                    7,
                ));
            }
            parts.extend(n.flush());
            assert!(leaks(&parts).is_none(), "{label}: {parts:?}");
            assert!(messages(&parts, "message/ans").is_empty(), "{label}");
            assert!(
                gaps_on(&parts, "message/ans").is_empty(),
                "{label}: {parts:?}"
            );
            let gaps = registrations(&parts, "message/ans");
            assert_eq!(gaps.len(), 1, "{label}: {parts:?}");
            let g = gaps[0];
            assert_eq!(
                (
                    g.activity.as_deref(),
                    g.complete,
                    g.first_offset,
                    g.text.as_str()
                ),
                (Some("final_answer_withheld"), false, 0, ""),
                "{label}: {g:?}"
            );
            assert!(
                g.native_item_id.contains(phase_label) && g.native_item_id.contains("ans"),
                "{label}: the registration names the started message and its phase: {g:?}"
            );
            assert_eq!(
                g.received_offset, 2,
                "{label}: registered at item/started: {g:?}"
            );
            assert!(
                !parts
                    .iter()
                    .any(|p| p.block_key == "message/ans" && p.complete),
                "{label}"
            );
            // The streamed commentary's committed line stands.
            assert!(
                messages(&parts, "message/note")
                    .iter()
                    .any(|p| p.text == "Committed note\n"),
                "{label}: {parts:?}"
            );
        }
    }
    // An answer whose first frame is a delta (no item/started): held as of unknown phase, never published at the end.
    let mut n = held(false);
    let mut parts = n.feed(&delta("bare", "S2BP_HELD_ONE\n"), 1);
    parts.extend(n.flush());
    assert!(leaks(&parts).is_none(), "{parts:?}");
    assert!(gaps_on(&parts, "message/bare").is_empty(), "{parts:?}");
    let gaps = registrations(&parts, "message/bare");
    assert_eq!(gaps.len(), 1, "{parts:?}");
    assert_eq!(
        (gaps[0].received_offset, gaps[0].native_item_id.as_str()),
        (1, "withheld/1/unstarted/message/bare"),
        "{parts:?}"
    );
}

#[test]
fn test_011_05_s2bp_a_rejected_completion_of_a_held_answer_gets_one_gap() {
    // A held answer's item/completed with a key outside the reviewed set is rejected by the guard (ADR-043 decision 4):
    // nothing of it is published; its block has its registration and the guard's one gap, nothing more at the stream's
    // end, never complete.
    let mut n = held(false);
    let mut parts = feed_all(
        &mut n,
        &before_completion("ans", Some(json!("final_answer"))),
    );
    parts.extend(n.feed(
        &completed(item(
            "ans",
            &held_text(),
            Some(json!("final_answer")),
            &[("moderation", Value::Null), ("x_future", json!(1))],
        )),
        5,
    ));
    parts.extend(n.flush());
    assert!(leaks(&parts).is_none(), "{parts:?}");
    let gaps: Vec<&PublicPart> = parts
        .iter()
        .filter(|p| p.kind == PublicKind::Gap && p.block_key == "message/ans")
        .collect();
    let reasons: Vec<Option<&str>> = gaps.iter().map(|g| g.activity.as_deref()).collect();
    assert_eq!(reasons, [Some(UNREVIEWED)], "{parts:?}");
    assert_eq!(registrations(&parts, "message/ans").len(), 1, "{parts:?}");
    assert!(
        !parts
            .iter()
            .any(|p| p.block_key == "message/ans" && p.complete),
        "{parts:?}"
    );
}

#[test]
fn test_011_05_s2bp_a_streamed_message_restricted_at_its_completion_is_never_completed() {
    // CR-054 sections 3.7 and 6: a commentary or partial_answer message streams; if its item/completed brings a
    // decision other than "the text whole", the completion's text completes nothing: the held tail is dropped, the
    // block is incomplete with a gap and one aggregated diagnostic counts each such message (two here).
    let mut n = held(false);
    let mut parts = Vec::new();
    let mut offset = 0;
    for (id, phase) in [("c1", "commentary"), ("c2", "partial_answer")] {
        let mut next = |frame: Value| {
            offset += 1;
            parts.extend(n.feed(&frame, offset));
        };
        next(started(item(
            id,
            "",
            Some(json!(phase)),
            &[("moderation", Value::Null)],
        )));
        next(delta(id, "Streamed line\n"));
        next(delta(id, "S2BP_STREAM_TAIL"));
        next(completed(item(
            id,
            "Streamed line\nS2BP_STREAM_TAIL",
            Some(json!(phase)),
            &[(
                "moderation",
                json!({"moderated": true, "display": {"mode": "hide", "version": 1,
                "replacement": {"kind": "wellbeingPromptHelpline"}}}),
            )],
        )));
    }
    parts.extend(n.flush());
    for id in ["c1", "c2"] {
        let block = format!("message/{id}");
        let text: String = messages(&parts, &block)
            .iter()
            .map(|p| p.text.as_str())
            .collect();
        assert_eq!(
            text, "Streamed line\n",
            "{id}: the committed prefix only: {parts:?}"
        );
        assert!(
            !on_block(&parts, &block).iter().any(|p| p.complete),
            "{id}: never complete"
        );
        let gaps: Vec<&PublicPart> = on_block(&parts, &block)
            .into_iter()
            .filter(|p| p.kind == PublicKind::Gap)
            .collect();
        assert_eq!(gaps.len(), 1, "{id}: {parts:?}");
        assert_eq!(
            gaps[0].activity.as_deref(),
            Some("streamed_answer_display_restricted")
        );
    }
    assert!(
        !serde_json::to_string(&parts)
            .expect("JSON")
            .contains("S2BP_STREAM_TAIL")
    );
    let counted: Vec<Option<u64>> = parts
        .iter()
        .filter(|p| {
            p.kind == PublicKind::Diagnostic
                && p.activity.as_deref() == Some("streamed_answer_display_restricted")
        })
        .map(|p| p.count)
        .collect();
    assert_eq!(counted, [Some(1), Some(2)], "{parts:?}");
}

#[test]
fn test_011_05_s2bp_commentary_tools_usage_and_errors_stream_unchanged() {
    // CR-054 section 3.8: commentary and partial_answer stream delta by delta (a line is public before its
    // item/completed, which completes it), tool start and end, usage and errors are published at their own frames as
    // codex-app-server-v1 publishes them, while a held final answer of the same turn is still unpublished.
    let mut n = held(false);
    let mut parts = Vec::new();
    let frames = vec![
        started(item(
            "c",
            "",
            Some(json!("commentary")),
            &[("moderation", Value::Null)],
        )),
        delta("c", "Reading the file\n"),
        started(item(
            "p",
            "",
            Some(json!("partial_answer")),
            &[("moderation", Value::Null)],
        )),
        delta("p", "Partly done\n"),
        json!({"method": "item/started", "params": {"threadId": "t", "turnId": "r", "startedAtMs": 1, "item": {"type": "commandExecution", "id": "call-1", "command": "cat notes.txt", "cwd": "/w", "processId": null, "source": "agent", "status": "inProgress", "commandActions": [], "aggregatedOutput": null, "exitCode": null, "durationMs": null, "startedAtMs": 1, "completedAtMs": null}}, "emittedAtMs": 1}),
        json!({"method": "item/completed", "params": {"threadId": "t", "turnId": "r", "completedAtMs": 2, "contentTokenCount": null, "item": {"type": "commandExecution", "id": "call-1", "command": "cat notes.txt", "cwd": "/w", "processId": null, "source": "agent", "status": "completed", "commandActions": [], "aggregatedOutput": "body\n", "exitCode": 0, "durationMs": 3, "startedAtMs": 1, "completedAtMs": 2}}, "emittedAtMs": 2}),
        started(item(
            "ans",
            SEED,
            Some(json!("final_answer")),
            &[("moderation", Value::Null)],
        )),
        delta("ans", HELD_LINES[0]),
        json!({"method": "thread/tokenUsage/updated", "params": {"threadId": "t", "turnId": "r", "tokenUsage": {"total": {"totalTokens": 120, "inputTokens": 100, "cachedInputTokens": 0, "cacheWriteInputTokens": 0, "outputTokens": 20, "reasoningOutputTokens": 0}, "last": {"totalTokens": 120, "inputTokens": 100, "cachedInputTokens": 0, "cacheWriteInputTokens": 0, "outputTokens": 20, "reasoningOutputTokens": 0}, "modelContextWindow": 258400}}, "emittedAtMs": 1}),
        json!({"method": "error", "params": {"threadId": "t", "turnId": "r", "willRetry": true, "error": {"message": "Reconnecting... 1/5", "codexErrorInfo": null, "additionalDetails": null}}, "emittedAtMs": 1}),
    ];
    for (i, frame) in frames.into_iter().enumerate() {
        parts.extend(n.feed(&frame, i as u64 + 1));
    }
    assert!(leaks(&parts).is_none(), "{parts:?}");
    let commentary = messages(&parts, "message/c");
    assert_eq!(
        commentary
            .iter()
            .map(|p| (p.text.as_str(), p.complete))
            .collect::<Vec<_>>(),
        [("Reading the file\n", false)]
    );
    assert_eq!(
        messages(&parts, "message/p")
            .iter()
            .map(|p| p.text.as_str())
            .collect::<String>(),
        "Partly done\n"
    );
    let kinds = |kind: PublicKind| parts.iter().filter(|p| p.kind == kind).count();
    assert_eq!(
        (kinds(PublicKind::ToolStart), kinds(PublicKind::ToolEnd)),
        (1, 1)
    );
    assert!(parts.iter().any(|p| p.kind == PublicKind::ToolEnd
        && p.text == "body\n"
        && p.complete
        && p.block_key == "tool/call-1"));
    assert!(parts.iter().any(|p| p.activity.as_deref() == Some("usage")
        && p.usage.as_ref().and_then(|u| u.context_limit) == Some(258400)));
    assert!(
        parts
            .iter()
            .any(|p| p.activity.as_deref() == Some("error") && p.text == "Reconnecting... 1/5")
    );
    let done = n.feed(
        &completed(item(
            "c",
            "Reading the file\n",
            Some(json!("commentary")),
            &[("moderation", Value::Null)],
        )),
        20,
    );
    assert!(
        messages(&done, "message/c").iter().any(|p| p.complete),
        "the commentary completes: {done:?}"
    );
}

#[test]
fn test_011_05_s2bp_no_other_frame_publishes_a_held_or_hidden_text() {
    // CR-054 section 3.3: the same message's text in other frames (item/started's seed, turn/completed's summary items,
    // a replayed item/completed, a later delta) is never published around the decision: here a hidden answer.
    let mut n = held(false);
    let mut parts = feed_all(
        &mut n,
        &before_completion("ans", Some(json!("final_answer"))),
    );
    let hidden = item(
        "ans",
        &held_text(),
        Some(json!("final_answer")),
        &[(
            "moderation",
            json!({"moderated": true, "display": {"mode": "hide", "version": 1, "replacement": {"kind": "wellbeingPromptHelpline"}}}),
        )],
    );
    parts.extend(n.feed(&completed(hidden.clone()), 5));
    parts.extend(n.feed(&completed(hidden.clone()), 6));
    parts.extend(n.feed(&delta("ans", HELD_LINES[1]), 7));
    parts.extend(n.feed(&turn_completed(hidden), 8));
    parts.extend(n.flush());
    assert!(leaks(&parts).is_none(), "{parts:?}");
    assert_eq!(messages(&parts, "message/ans").len(), 1, "{parts:?}");
    // The block's one registration is its item/started's; it has no gap, and nothing after the decision adds one.
    let registered: Vec<u64> = registrations(&parts, "message/ans")
        .iter()
        .map(|p| p.received_offset)
        .collect();
    assert_eq!(registered, [1], "{parts:?}");
    assert!(gaps_on(&parts, "message/ans").is_empty(), "{parts:?}");
}

#[test]
fn test_011_05_s2bp_codex_app_server_v1_still_streams_its_final_answers() {
    // 0.166.0's family has no moderation member: it streams every agentMessage as before (no hold), and a frame with
    // moderation stays outside its review (test_011_05_codex_moderation_withholds_the_message_before_any_delta).
    let mut n =
        Normalizer::admitted(&testing::admitted(Transport::AppServer).grant(Transport::AppServer));
    let parts = feed_all(
        &mut n,
        &[
            (
                1,
                json!({"method": "item/started", "params": {"threadId": "t", "turnId": "r", "startedAtMs": 1, "item": {"type": "agentMessage", "id": "a", "text": "", "phase": "final_answer"}}, "emittedAtMs": 1}),
            ),
            (
                2,
                json!({"method": "item/agentMessage/delta", "params": {"threadId": "t", "turnId": "r", "itemId": "a", "delta": "Streams at once\n"}, "emittedAtMs": 1}),
            ),
        ],
    );
    assert_eq!(
        messages(&parts, "message/a")
            .iter()
            .map(|p| p.text.as_str())
            .collect::<String>(),
        "Streams at once\n"
    );
}

#[test]
fn test_011_05_s2bp_fix1_e_a_held_item_id_reused_by_another_item_type_publishes_nothing() {
    // M4-T11 S2-b' fix 1 (review A probe reviewer_a_held_item_id_cannot_change_type_to_publish_body): an item frame of
    // another type naming a held answer's item id (a tool's item/completed, whatever its own output) is no item of its
    // own: nothing of it is published (it would carry the held text past the hold), a diagnostic names the reuse and a
    // gap marks its block, never complete. The normaliser takes one frame per method and item id (`native_seen`): the
    // tool's item/started repeats the held message's and is dropped as a duplicate; before the held message's decision
    // its own item/completed then repeats the tool's and is dropped too, so the answer stays registered, never
    // published (the attempt's end gives its block the gap); after the decision (here hidden: its notice) both tool
    // frames are duplicates. With and without coalescing.
    for coalescing in [false, true] {
        for ty in ["commandExecution"] {
            for decided_first in [false, true] {
                let label = format!("{ty}, coalescing {coalescing}, decided first {decided_first}");
                let mut n = held(coalescing);
                let mut parts = feed_all(
                    &mut n,
                    &before_completion("ans", Some(json!("final_answer"))),
                );
                let hidden = item(
                    "ans",
                    &held_text(),
                    Some(json!("final_answer")),
                    &[(
                        "moderation",
                        json!({"moderated": true, "display": {"mode": "hide", "version": 1,
                            "replacement": {"kind": "wellbeingPromptHelpline"}}}),
                    )],
                );
                if decided_first {
                    parts.extend(n.feed(&completed(hidden.clone()), 5));
                }
                let tool = json!({"type": ty, "id": "ans", "command": "cat notes.txt", "cwd": "/w",
                    "processId": null, "source": "agent", "status": "completed", "commandActions": [],
                    "aggregatedOutput": held_text(), "exitCode": 0, "durationMs": 3, "startedAtMs": 1,
                    "completedAtMs": 2});
                let start = json!({"method": "item/started", "params": {"threadId": "t", "turnId": "r",
                    "startedAtMs": 1, "item": tool.clone()}, "emittedAtMs": 1});
                let done = json!({"method": "item/completed", "params": {"threadId": "t", "turnId": "r",
                    "completedAtMs": 2, "contentTokenCount": null, "item": tool}, "emittedAtMs": 2});
                // Both frames pass the reviewed keys' guard: the mapping itself must refuse them.
                let guard = n.keys.clone().expect("a guarded channel");
                assert!(guard.check(&start).is_empty() && guard.check(&done).is_empty());
                parts.extend(n.feed(&start, 6));
                parts.extend(n.feed(&done, 7));
                if !decided_first {
                    parts.extend(n.feed(&completed(hidden), 8));
                }
                parts.extend(n.flush());
                assert!(leaks(&parts).is_none(), "{label}: {parts:?}");
                assert!(
                    !parts
                        .iter()
                        .any(|p| p.block_key == "tool/ans"
                            && (p.complete || p.kind != PublicKind::Gap)),
                    "{label}: {parts:?}"
                );
                assert_eq!(registrations(&parts, "message/ans").len(), 1, "{label}");
                let reused = parts.iter().any(|p| {
                    p.kind == PublicKind::Diagnostic
                        && p.activity.as_deref() == Some("final_answer_item_id_reused")
                });
                let notice = messages(&parts, "message/ans");
                if decided_first {
                    assert!(
                        !reused,
                        "{label}: both tool frames are duplicates: {parts:?}"
                    );
                    assert_eq!(notice.len(), 1, "{label}: {parts:?}");
                    assert!(notice[0].text.starts_with("回答已被替换"), "{label}");
                } else {
                    assert!(reused, "{label}: the reuse is diagnosed: {parts:?}");
                    assert_eq!(
                        gaps_on(&parts, "tool/ans")
                            .iter()
                            .map(|p| p.activity.as_deref())
                            .collect::<Vec<_>>(),
                        [Some("final_answer_item_id_reused")],
                        "{label}: {parts:?}"
                    );
                    assert!(notice.is_empty(), "{label}: {parts:?}");
                    assert!(
                        !on_block(&parts, "message/ans").iter().any(|p| p.complete),
                        "{label}: {parts:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn test_011_05_s2bp_fix1_e_a_tool_id_reused_by_no_held_message_streams_as_before() {
    // The reuse rule names only held answers' ids: a tool whose id no agentMessage of the stream has used publishes as
    // before, its output complete.
    let mut n = held(false);
    let tool = json!({"type": "commandExecution", "id": "cmd", "command": "true", "cwd": "/w", "processId": null,
        "source": "agent", "status": "completed", "commandActions": [], "aggregatedOutput": "TOOL_OUT",
        "exitCode": 0, "durationMs": 3, "startedAtMs": 1, "completedAtMs": 2});
    let mut parts = n.feed(
        &json!({"method": "item/started", "params": {"threadId": "t", "turnId": "r", "startedAtMs": 1,
            "item": tool.clone()}, "emittedAtMs": 1}),
        1,
    );
    parts.extend(n.feed(
        &json!({"method": "item/completed", "params": {"threadId": "t", "turnId": "r", "completedAtMs": 2,
            "contentTokenCount": null, "item": tool}, "emittedAtMs": 2}),
        2,
    ));
    assert!(
        parts
            .iter()
            .any(|p| p.block_key == "tool/cmd" && p.complete && p.text.contains("TOOL_OUT")),
        "{parts:?}"
    );
}

#[test]
fn test_011_05_s2bp_fix1_every_held_prefix_end_and_reordering_publishes_nothing() {
    // Adopted from review A's probe reviewer_a_every_held_prefix_end_and_reordering (it passed on 416be5cb; its
    // assertion that the normaliser puts a gap on the block is replaced by the registration, DC-S2BP-REG: the gap of a
    // block never completed is Persistence's, at the attempt's end): every phase class, cut after its first frame and
    // after each held delta, with and without coalescing and a turn's end, then a late completion and delta: nothing
    // published, the block registered once, never complete; a delta-first message is not reclassified by a later
    // item/started of another phase. A phase of another type (the reviewed keys allow `string|null`) is the guard's:
    // that item/started publishes nothing and its block gets the guard's gap; a held delta after it registers the
    // block then (its first frame the guard let through), so the block has the guard's gap and at most the one
    // registration.
    let mut count = 0;
    let mut all_phases: Vec<(&str, Option<Value>, bool)> =
        phases().into_iter().map(|(n, p)| (n, p, true)).collect();
    all_phases.extend([
        ("boolean", Some(json!(false)), false),
        ("number", Some(json!(1)), false),
        ("array", Some(json!([])), false),
        ("object", Some(json!({})), false),
    ]);
    for (_, phase, reviewed) in all_phases {
        for coalescing in [false, true] {
            for cut in 1..=4 {
                for turn_end in [false, true] {
                    let mut n = held(coalescing);
                    let frames = before_completion("ans", phase.clone());
                    let mut parts = feed_all(&mut n, &frames[..cut]);
                    parts.extend(n.flush_due(Instant::now() + Duration::from_secs(1)));
                    parts.extend(n.flush_text());
                    if turn_end {
                        parts.extend(n.feed(
                            &turn_completed(item(
                                "ans",
                                &held_text(),
                                Some(json!("final_answer")),
                                &[],
                            )),
                            10,
                        ));
                    }
                    parts.extend(n.flush());
                    parts.extend(n.feed(
                        &completed(item("ans", &held_text(), Some(json!("commentary")), &[])),
                        20,
                    ));
                    parts.extend(n.feed(&delta("ans", HELD_LINES[0]), 21));
                    assert!(leaks(&parts).is_none(), "{parts:?}");
                    let registered = registrations(&parts, "message/ans").len();
                    let gaps: Vec<Option<&str>> = gaps_on(&parts, "message/ans")
                        .iter()
                        .map(|p| p.activity.as_deref())
                        .collect();
                    if reviewed {
                        assert_eq!(registered, 1, "{parts:?}");
                        assert!(gaps.is_empty(), "{parts:?}");
                    } else {
                        assert!(registered <= 1, "{parts:?}");
                        assert_eq!(gaps, [Some(UNREVIEWED)], "{parts:?}");
                    }
                    assert!(
                        !on_block(&parts, "message/ans").iter().any(|p| p.complete),
                        "{parts:?}"
                    );
                    count += 1;
                }
            }
        }
    }
    assert_eq!(count, 128);
    let mut n = held(true);
    let mut parts = n.feed(&delta("ans", HELD_LINES[0]), 1);
    parts.extend(n.feed(
        &started(item("ans", SEED, Some(json!("commentary")), &[])),
        2,
    ));
    parts.extend(n.feed(
        &started(item("ans", SEED, Some(json!("partial_answer")), &[])),
        3,
    ));
    parts.extend(n.feed(&delta("ans", HELD_LINES[1]), 4));
    parts.extend(n.feed(
        &completed(item(
            "ans",
            &held_text(),
            Some(json!("commentary")),
            &[("moderation", json!({"moderated": true}))],
        )),
        5,
    ));
    parts.extend(n.flush());
    assert!(leaks(&parts).is_none(), "{parts:?}");
}

#[test]
fn test_011_05_s2bp_fix1_every_unrecognised_decision_shape_fails_closed() {
    // Adopted from review A's probe reviewer_a_decision_shapes_fail_closed (it passed on 416be5cb: no finding, kept as
    // a regression test): from the four recognised decisions (show, hide, block protection, block cyber), every member
    // of the wrong type, missing, out of range, of an unknown kind or with an unreviewed member is a decision HoH does
    // not recognise, and a held answer completed with it publishes no piece of its text.
    use super::hold::{Display, decision};
    let show = json!({"moderated": false, "display": {"mode": "show", "version": 1, "trustedContacts": "skip", "annotation": null}});
    let hide = json!({"moderated": true, "display": {"mode": "hide", "version": 1, "replacement": {"kind": "wellbeingPromptHelpline"}}});
    let protection = json!({"moderated": true, "display": {"mode": "block", "version": 1, "reason": {"kind": "protection", "protectionType": "private"}}});
    let cyber = json!({"moderated": true, "display": {"mode": "block", "version": 1, "reason": {"kind": "cyber", "trustedAccess": false}}});
    let mut rejected: Vec<Value> = vec![
        json!(false),
        json!(7),
        json!("private"),
        json!([]),
        json!({}),
        json!({"moderated": true}),
        json!({"moderated": true, "display": null}),
    ];
    let bads = [
        Value::Null,
        json!(false),
        json!(0),
        json!(1.0),
        json!("private"),
        json!([]),
        json!({}),
    ];
    let with = |base: &Value, change: &dyn Fn(&mut Value)| {
        let mut x = base.clone();
        change(&mut x);
        x
    };
    for base in [&show, &hide, &protection, &cyber] {
        for value in &bads {
            if !value.is_boolean() {
                rejected.push(with(base, &|x| x["moderated"] = value.clone()));
            }
            if !value.is_null() && !value.is_object() {
                rejected.push(with(base, &|x| x["display"] = value.clone()));
            }
            rejected.push(with(base, &|x| x["display"]["mode"] = value.clone()));
            rejected.push(with(base, &|x| x["display"]["version"] = value.clone()));
            if !value.is_null() && !value.is_array() {
                rejected.push(with(base, &|x| x["promptWellbeingResults"] = value.clone()));
            }
        }
        rejected.push(with(base, &|x| {
            x.as_object_mut().expect("object").remove("moderated");
        }));
        for key in ["mode", "version"] {
            rejected.push(with(base, &|x| {
                x["display"].as_object_mut().expect("object").remove(key);
            }));
        }
        rejected.push(with(base, &|x| x["unreviewed"] = json!("private")));
        rejected.push(with(base, &|x| {
            x["display"]["unreviewed"] = json!("private")
        }));
        for v in [json!(-1), json!(0), json!(2)] {
            rejected.push(with(base, &|x| x["display"]["version"] = v.clone()));
        }
    }
    for v in bads.iter().chain([json!("future")].iter()) {
        rejected.push(with(&show, &|x| {
            x["display"]["trustedContacts"] = v.clone()
        }));
        if !v.is_null() {
            rejected.push(with(&show, &|x| x["display"]["annotation"] = v.clone()));
        }
        rejected.push(with(&hide, &|x| x["display"]["replacement"] = v.clone()));
        for base in [&protection, &cyber] {
            rejected.push(with(base, &|x| x["display"]["reason"] = v.clone()));
        }
    }
    for (base, key) in [
        (&show, "trustedContacts"),
        (&hide, "replacement"),
        (&protection, "reason"),
        (&cyber, "reason"),
    ] {
        rejected.push(with(base, &|x| {
            x["display"].as_object_mut().expect("object").remove(key);
        }));
    }
    for (base, child) in [
        (&hide, "replacement"),
        (&protection, "reason"),
        (&cyber, "reason"),
    ] {
        rejected.push(with(base, &|x| {
            x["display"][child]["extra"] = json!("private")
        }));
        rejected.push(with(base, &|x| {
            x["display"][child]["kind"] = json!("future")
        }));
        rejected.push(with(base, &|x| {
            x["display"][child]
                .as_object_mut()
                .expect("object")
                .remove("kind");
        }));
    }
    for v in &bads {
        if !v.is_string() {
            rejected.push(with(&protection, &|x| {
                x["display"]["reason"]["protectionType"] = v.clone()
            }));
        }
        if !v.is_null() && !v.is_boolean() {
            rejected.push(with(&cyber, &|x| {
                x["display"]["reason"]["trustedAccess"] = v.clone()
            }));
        }
    }
    rejected.push(with(&protection, &|x| {
        x["display"]["reason"]
            .as_object_mut()
            .expect("object")
            .remove("protectionType");
    }));
    for annotation in [
        json!({"kind": "future", "subject": "answer"}),
        json!({"kind": "wellbeingHelpline", "subject": "future"}),
        json!({"kind": "wellbeingHelpline"}),
        json!({"kind": "wellbeingHelpline", "subject": "answer", "extra": "private"}),
    ] {
        rejected.push(with(&show, &|x| {
            x["display"]["annotation"] = annotation.clone()
        }));
    }
    assert_eq!(rejected.len(), 227, "review A's count of shapes");
    for (i, v) in rejected.iter().enumerate() {
        assert!(
            matches!(decision(Some(v)), Display::Unrecognised(_)),
            "case {i}: {v} -> {:?}",
            decision(Some(v))
        );
        let mut n = held(true);
        let mut parts = feed_all(
            &mut n,
            &before_completion("ans", Some(json!("final_answer"))),
        );
        parts.extend(n.feed(
            &completed(item(
                "ans",
                &held_text(),
                Some(json!("final_answer")),
                &[("moderation", v.clone())],
            )),
            5,
        ));
        parts.extend(n.flush());
        assert!(leaks(&parts).is_none(), "case {i}: {parts:?}");
    }
}

//! ADR-045 DC-S2C-FRAMES at the judge's own level (the end-to-end arbiter, e2e/frames.rs, is the one that runs the
//! product): a native log's frames are the product's frame reader's, configured per family as the live host
//! configures it (claude.rs, pi.rs, codex/app_server.rs `config`), so the parts the product writes for the frames it
//! could not read as JSON (process.rs `normalise`) are located at the reader's ordinals and nothing else is: an empty
//! line and a non-JSON line are frames with `gap/<ordinal>/invalid_native_frame`; a frame cut short at the stream's end,
//! one the family's reader skips and one it refuses are frames with `gap/<ordinal>/native_frame_incomplete_or_skipped`
//! and no item of theirs; a reduced frame is mapped as reduced with `gap/<ordinal>/native_frame_reduced`; the reader
//! stops at a refused frame, so the frames after it are none of the product's, and the stream's end gap
//! `gap/<n>/native_stream_unfinished` (n the frames the product had read) is at most the reader's frame count. Each
//! reader reason is located only on its own kind of frame. The parts here are built as process.rs `normalise` and
//! public_stream.rs `gap` build them (hand-made shapes: counter-examples and pins only, never the proof that the
//! reader holds on the product).
use super::replays::{product_frames, raw_of, recording, replay};
use super::*;
use hoh_agents::public_stream::Mode;
use serde_json::json;

const INVALID: &str = "invalid_native_frame";
const SKIPPED: &str = "native_frame_incomplete_or_skipped";
const REDUCED: &str = "native_frame_reduced";
const UNFINISHED: &str = "native_stream_unfinished";
/// Over the product's frame limit (hoh_agents::frame::FRAME_LIMIT).
const OVERSIZED: usize = (1 << 20) + 4096;

/// codex exec's `command_execution` item completed with `output` (codex/exec.rs `REDUCE` knows its start; frame.rs
/// `valid_item`: an `item.completed` of that type with an id).
fn exec_command(output: &str) -> String {
    format!(
        "{{\"type\":\"item.completed\",\"item\":{{\"id\":\"item_s2c4\",\"type\":\"command_execution\",\
         \"command\":\"cat big\",\"aggregated_output\":\"{output}\",\"exit_code\":0,\"status\":\"completed\"}}}}"
    )
}

/// One family the judge reads: its family id (the grant it is judged under), its native stream, a committed recording's
/// two first JSON lines.
struct Fam {
    id: &'static str,
    stream: &'static str,
    recording: &'static str,
}
const FAMILIES: [Fam; 5] = [
    Fam {
        id: "claude-stream-json-v1",
        stream: "claude",
        recording: "claude/2.1.318/tool-success/stdout.jsonl",
    },
    Fam {
        id: "pi-rpc-v1",
        stream: "pi",
        recording: "pi/1.5.0/rpc-prompt/stdout.jsonl",
    },
    Fam {
        id: "codex-app-server-v1",
        stream: "codex-app-server",
        recording: "codex/0.166.0/app-server-turn/stdout.jsonl",
    },
    Fam {
        id: "codex-app-server-v2",
        stream: "codex-app-server",
        recording: "codex/0.174.0/app-server-read-file-success/stdout.jsonl",
    },
    Fam {
        id: "codex-exec-v1",
        stream: "codex-exec",
        recording: "codex/0.166.0/exec/stdout.jsonl",
    },
];

fn lines(recording_path: &str) -> Vec<String> {
    String::from_utf8(recording(recording_path))
        .expect("UTF-8")
        .lines()
        .map(str::to_owned)
        .collect()
}

/// A gap at `at` as public_stream.rs `gap` builds it: `gap/<at>/<reason>` on the block `gap/<at>`.
fn gap(stream: &str, at: u64, reason: &str) -> Part {
    let attempt = "S2C4/attempt-1";
    Part {
        seq: at + 1,
        kind: "public.gap".into(),
        block_id: persisted_block(attempt, stream, &format!("gap/{at}")),
        attempt_id: attempt.into(),
        native_stream: stream.into(),
        native_item_id: format!("gap/{at}/{reason}"),
        part: 0,
        received_offset: Some(at),
        first_offset: 0,
        speaker: None,
        activity: Some(reason.into()),
        name: None,
        usage: None,
        complete: false,
        current: true,
        text: String::new(),
        stream: String::new(),
        withheld_bytes: None,
    }
}

fn located(p: &Part, family: &str, raw: &[u8]) -> bool {
    parts_locate_frames_by(std::slice::from_ref(p), &[family], |_| raw).is_ok()
}

/// S2C2-R-100: every family's log with a JSON frame, an empty line, a JSON frame ended by CRLF, a non-JSON line and
/// a frame the stream ends before its LF. The product's gaps at the reader's ordinals are located (1 and 3 invalid, 4
/// cut short; its end gap at 5, the reader's frame count); a reader reason on another kind of frame, or past the
/// reader's frames, is not.
#[test]
fn s2c4_judge_locates_the_readers_gaps_at_the_readers_ordinals_in_every_family() {
    for fam in FAMILIES {
        let l = lines(fam.recording);
        let mut raw = Vec::new();
        raw.extend(format!("{}\n\n{}\r\n{}\n", l[0], l[1], "s2c4: not JSON").as_bytes());
        raw.extend(&l[2].as_bytes()[..l[2].len() / 2]);
        let accepted = [
            gap(fam.stream, 1, INVALID),
            gap(fam.stream, 3, INVALID),
            gap(fam.stream, 4, SKIPPED),
            gap(fam.stream, 5, UNFINISHED),
        ];
        for p in &accepted {
            assert!(
                located(p, fam.id, &raw),
                "{}: the product's {} is refused",
                fam.id,
                p.native_item_id
            );
        }
        let refused = [
            gap(fam.stream, 1, REDUCED),
            gap(fam.stream, 1, SKIPPED),
            gap(fam.stream, 2, INVALID),
            gap(fam.stream, 0, SKIPPED),
            gap(fam.stream, 4, INVALID),
            gap(fam.stream, 2, REDUCED),
            gap(fam.stream, 6, UNFINISHED),
            gap(fam.stream, 5, INVALID),
        ];
        for p in &refused {
            assert!(
                !located(p, fam.id, &raw),
                "{}: {} is located",
                fam.id,
                p.native_item_id
            );
        }
    }
}

/// S2C2-R-101: an oversized frame is what the FAMILY's reader makes of it. claude's reader skips its `user` record
/// (claude.rs `SKIP`) and refuses an App Server diff notification; the App Server's reader skips the diff notification
/// (app_server.rs `SKIP`) and refuses claude's `user` record; pi's skips its `agent_end` (pi.rs `SKIP`); exec's skips
/// nothing and reduces its `command_execution` item (codex/exec.rs `REDUCE`, S2C4-EXEC-REDUCE). A skipped frame is the
/// reader's frame with its gap and no item of its own, the frames after it are read; a refused one is the last frame,
/// its gap located, the end gap at most at the next ordinal, and no part of a later frame is.
#[test]
fn s2c4_judge_reads_an_oversized_frame_as_the_familys_reader_does() {
    let pad = "x".repeat(OVERSIZED);
    let user = |call: &str| {
        format!(
            "{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":[{{\"tool_use_id\":\"{call}\",\
             \"type\":\"tool_result\",\"content\":\"{pad}\",\"is_error\":false}}]}},\"uuid\":\"s2c4-big-user\"}}"
        )
    };
    let diff = format!(
        "{{\"method\":\"turn/diff/updated\",\"params\":{{\"threadId\":\"t\",\"turnId\":\"r\",\"diff\":\"{pad}\"}}}}"
    );
    let agent_end = format!(
        "{{\"type\":\"agent_end\",\"messages\":[{{\"role\":\"assistant\",\"content\":\"{pad}\"}}]}}"
    );
    // (family, the oversized frame, skipped by the family's reader)
    let cases: Vec<(&Fam, String, bool)> = vec![
        (&FAMILIES[0], user("toolu_s2c4"), true),
        (&FAMILIES[0], diff.clone(), false),
        (&FAMILIES[1], agent_end.clone(), true),
        (&FAMILIES[1], diff.clone(), false),
        (&FAMILIES[2], diff.clone(), true),
        (&FAMILIES[2], user("toolu_s2c4"), false),
        (&FAMILIES[3], diff.clone(), true),
        (&FAMILIES[3], agent_end, false),
        (&FAMILIES[4], diff, false),
    ];
    for (fam, big, skipped) in cases {
        let l = lines(fam.recording);
        let raw = format!("{}\n{big}\n{}\n{}\n", l[0], l[1], l[2]).into_bytes();
        let label = format!("{} {}", fam.id, &big[..30]);
        // A part of the frame after the oversized one, as the product locates an exceptional path's gap on a read
        // frame (`gap/<ordinal>/<reason>`).
        let after = gap(fam.stream, 2, "unreviewed_native_shape");
        assert!(
            located(&gap(fam.stream, 1, SKIPPED), fam.id, &raw),
            "{label}: its gap"
        );
        assert_eq!(
            located(&after, fam.id, &raw),
            skipped,
            "{label}: a part of the next frame"
        );
        // The reader's frame count: all four, or up to the refused one.
        let n = if skipped { 4 } else { 2 };
        assert!(
            located(&gap(fam.stream, n, UNFINISHED), fam.id, &raw),
            "{label}: the end gap"
        );
        assert!(
            !located(&gap(fam.stream, n + 1, UNFINISHED), fam.id, &raw),
            "{label}: an end gap past the reader's frames"
        );
        assert!(
            !located(&gap(fam.stream, 1, INVALID), fam.id, &raw),
            "{label}: invalid"
        );
        // Skipped or refused, the frame gives no item: claude's tool result is not located on it.
        if fam.stream == "claude" {
            let mut result = gap(fam.stream, 1, SKIPPED);
            result.kind = "public.tool_completed".into();
            result.native_item_id = "s2c4-big-user".into();
            result.activity = None;
            result.complete = true;
            assert!(!located(&result, fam.id, &raw), "{label}: an item of it");
        }
    }
    // The App Server's reader reduces a known item over the limit (app_server.rs `REDUCE`): a reduced frame is read,
    // its gap located there only.
    let fam = &FAMILIES[2];
    let l = lines(fam.recording);
    let command = format!(
        "{{\"method\":\"item/completed\",\"params\":{{\"item\":{{\"type\":\"commandExecution\",\"id\":\"cmd-s2c4\",\
         \"command\":\"cat big\",\"aggregatedOutput\":\"{pad}\",\"status\":\"completed\"}},\"threadId\":\"t\",\
         \"turnId\":\"r\"}}}}"
    );
    let raw = format!("{}\n{command}\n{}\n", l[0], l[1]).into_bytes();
    assert!(
        located(&gap(fam.stream, 1, REDUCED), fam.id, &raw),
        "reduced"
    );
    assert!(
        !located(&gap(fam.stream, 1, SKIPPED), fam.id, &raw),
        "reduced, not skipped"
    );
    assert!(
        !located(&gap(fam.stream, 0, REDUCED), fam.id, &raw),
        "a frame not reduced"
    );
    assert!(
        located(&gap(fam.stream, 2, "unreviewed_native_shape"), fam.id, &raw),
        "the frame after a reduced one"
    );
    // exec's reader reduces its own command item over the limit (codex/exec.rs `REDUCE`); the App Server's refuses it.
    let exec = exec_command(&pad);
    let fam = &FAMILIES[4];
    let l = lines(fam.recording);
    let raw = format!("{}\n{exec}\n{}\n", l[0], l[1]).into_bytes();
    assert!(
        located(&gap(fam.stream, 1, REDUCED), fam.id, &raw),
        "exec: reduced"
    );
    assert!(
        !located(&gap(fam.stream, 1, SKIPPED), fam.id, &raw),
        "exec: reduced, not refused"
    );
    assert!(
        located(&gap(fam.stream, 2, "unreviewed_native_shape"), fam.id, &raw),
        "exec: the frame after a reduced one"
    );
    let fam = &FAMILIES[2];
    let l = lines(fam.recording);
    let raw = format!("{}\n{exec}\n{}\n", l[0], l[1]).into_bytes();
    assert!(
        located(&gap(fam.stream, 1, SKIPPED), fam.id, &raw)
            && !located(&gap(fam.stream, 1, REDUCED), fam.id, &raw),
        "App Server: exec's item refused"
    );
    // The same frame under claude's reader (no reduction): refused, the last frame.
    let fam = &FAMILIES[0];
    let l = lines(fam.recording);
    let raw = format!("{}\n{command}\n{}\n", l[0], l[1]).into_bytes();
    assert!(
        located(&gap(fam.stream, 1, SKIPPED), fam.id, &raw),
        "claude: refused"
    );
    assert!(
        !located(&gap(fam.stream, 1, REDUCED), fam.id, &raw),
        "claude: not reduced"
    );
    assert!(
        !located(&gap(fam.stream, 2, "unreviewed_native_shape"), fam.id, &raw),
        "claude: nothing after a refused frame"
    );
}

/// DC-S2C-FRAMES, the one source pinned (the R-OFF mutants of S2-c2's review): every family's frames are the
/// product's reader's, numbered from 0, one per frame; a CRLF frame is its line without the CR, an empty line and a
/// line that is no JSON are frames, and the bytes after the last LF are a frame cut short with its CR kept.
#[test]
fn s2c4_frames_are_the_product_readers_from_zero_without_the_cr() {
    use hoh_agents::frame::Frame as Read;
    let raw = b"{\"a\":1}\n\n{\"b\":2}\r\ns2c4: not JSON\n{\"c\":3}\r";
    for family in [
        native::Family::Claude,
        native::Family::Pi,
        native::Family::Codex,
        native::Family::CodexHeld,
        native::Family::Exec,
    ] {
        assert_eq!(
            native::frames(family, raw),
            vec![
                (0, Read::Line(b"{\"a\":1}".to_vec())),
                (1, Read::Line(Vec::new())),
                (2, Read::Line(b"{\"b\":2}".to_vec())),
                (3, Read::Line(b"s2c4: not JSON".to_vec())),
                (4, Read::Partial(b"{\"c\":3}\r".to_vec())),
            ],
            "{family:?}"
        );
    }
}

/// DC-S2C-FRAMES: each family's reader carries the rules the live host installs (claude.rs, pi.rs, app_server.rs
/// `config`): an oversized frame the family knows is skipped and framing goes on; one it does not know is refused and
/// nothing more is read; the App Server's reader reduces its known item (CR-041), exec's its own (codex/exec.rs
/// `REDUCE`, exposed as `codex::EXEC_REDUCE`, S2C4-EXEC-REDUCE), neither the other's.
#[test]
fn s2c4_frames_carry_each_familys_rules() {
    use hoh_agents::frame::Frame as Read;
    let pad = "x".repeat(OVERSIZED);
    let user = format!("{{\"type\":\"user\",\"message\":{{\"content\":\"{pad}\"}}}}");
    let diff = format!("{{\"method\":\"turn/diff/updated\",\"params\":{{\"diff\":\"{pad}\"}}}}");
    let end = format!("{{\"type\":\"agent_end\",\"messages\":[{{\"content\":\"{pad}\"}}]}}");
    // A whole item the reducer can check (frame.rs `valid_item`: its thread and turn named).
    let command = format!(
        "{{\"method\":\"item/completed\",\"params\":{{\"item\":{{\"type\":\"commandExecution\",\"id\":\"c\",\
         \"aggregatedOutput\":\"{pad}\"}},\"threadId\":\"t\",\"turnId\":\"u\"}}}}"
    );
    let exec = exec_command(&pad);
    use native::Family::{Claude, Codex, CodexHeld, Exec, Pi};
    // (family, the oversized frame, what the reader makes of it)
    let cases = [
        (Claude, &user, "skipped"),
        (Claude, &diff, "refused"),
        (Claude, &command, "refused"),
        (Claude, &exec, "refused"),
        (Pi, &exec, "refused"),
        (Codex, &exec, "refused"),
        (CodexHeld, &exec, "refused"),
        (Exec, &exec, "reduced"),
        (Pi, &end, "skipped"),
        (Pi, &user, "refused"),
        (Codex, &diff, "skipped"),
        (Codex, &command, "reduced"),
        (Codex, &user, "refused"),
        (CodexHeld, &diff, "skipped"),
        (CodexHeld, &command, "reduced"),
        (CodexHeld, &end, "refused"),
        (Exec, &diff, "refused"),
        (Exec, &command, "refused"),
    ];
    for (family, big, kind) in cases {
        let raw = format!("{{}}\n{big}\n{{}}\n");
        let got = native::frames(family, raw.as_bytes());
        let label = format!("{family:?} {}", &big[..24]);
        assert_eq!(got[0], (0, Read::Line(b"{}".to_vec())), "{label}");
        assert_eq!(got[1].0, 1, "{label}");
        match kind {
            "skipped" => {
                assert!(matches!(got[1].1, Read::Skipped(_)), "{label}");
                assert_eq!(
                    got.get(2),
                    Some(&(2, Read::Line(b"{}".to_vec()))),
                    "{label}"
                );
            }
            "reduced" => {
                assert!(matches!(got[1].1, Read::Reduced { .. }), "{label}");
                assert_eq!(
                    got.get(2),
                    Some(&(2, Read::Line(b"{}".to_vec()))),
                    "{label}"
                );
            }
            _ => {
                assert!(matches!(got[1].1, Read::TooLarge(_)), "{label}");
                assert_eq!(got.len(), 2, "{label}: nothing after a refused frame");
            }
        }
    }
}

/// DC-S2C-FRAMES: the product flushes held text at the stream's end on the last frame it fed the normaliser
/// (public_stream.rs `flush_held_tails`: `received`), so a tail is located at the last JSON frame even when frames the
/// normaliser was not fed follow it, and not at those.
#[test]
fn s2c4_a_tail_is_at_the_last_frame_the_normaliser_judged() {
    let mut raw = raw_of(&[json!({"method":"item/agentMessage/delta",
        "params":{"itemId":"m1","delta":"open"}})]);
    raw.extend(b"s2c4: not JSON\n\n");
    let tail = |at: u64| {
        Part::of(
            1,
            "public.message",
            &json!({"native_stream":"codex-app-server","native_item_id":"tail/message/m1/0",
                "received_offset":at,"first_offset":0}),
            String::new(),
        )
    };
    assert_eq!(parts_locate_frames(&[tail(0)], &raw), Ok(()));
    assert!(parts_locate_frames(&[tail(1)], &raw).is_err());
    assert!(parts_locate_frames(&[tail(2)], &raw).is_err());
}

/// DC-S2C-FRAMES: a frame the normaliser was not fed yields no activity or usage (process.rs `normalise`: only its
/// gap): raw_usage refuses a usage part moved onto a line after the recording that is no JSON, and still accepts the
/// replayed parts with that line in the log.
#[test]
fn s2c4_raw_usage_refuses_usage_at_a_frame_the_normaliser_was_not_fed() {
    for (mode, family, version, path) in [
        (
            Mode::Claude,
            "claude-stream-json-v1",
            "2.1.333",
            "claude/2.1.333/read-file-success/stdout.jsonl",
        ),
        (
            Mode::CodexAppServer,
            "codex-app-server-v1",
            "0.174.0",
            "codex/0.174.0/app-server-read-file-success/stdout.jsonl",
        ),
        (
            Mode::Pi,
            "pi-rpc-v1",
            "1.8.0",
            "pi/1.8.0/rpc-read-file-success/stdout.jsonl",
        ),
    ] {
        let recorded = recording(path);
        let parts = replay(mode, version, &recorded, true);
        let mut raw = recorded.clone();
        raw.extend(b"s2c4: not JSON\n");
        let unread =
            native::frames(native::Family::of(family).expect("family"), &recorded).len() as u64;
        assert_eq!(raw_usage_holds(family, &raw, &parts), Ok(()), "{path}");
        let mut forged = parts
            .iter()
            .find(|p| p.usage.is_some())
            .expect("usage")
            .clone();
        forged.seq = parts.len() as u64 + 1;
        forged.received_offset = Some(unread);
        let mut with = parts.clone();
        with.push(forged);
        assert!(
            raw_usage_holds(family, &raw, &with).is_err(),
            "{path}: usage at the frame that is no JSON accepted"
        );
    }
}

/// DC-S2C-FRAMES: the replays read a recording with the reader the live host installs for the transport (replays.rs
/// `product_frames`), the same one the judge reads with: a frame the family's rule knows is skipped or reduced, one it
/// does not know is refused.
#[test]
fn s2c4_replays_read_frames_with_the_familys_reader() {
    use hoh_agents::frame::Frame as Read;
    let pad = "x".repeat(OVERSIZED);
    let user = format!("{{\"type\":\"user\",\"message\":{{\"content\":\"{pad}\"}}}}");
    let diff = format!("{{\"method\":\"turn/diff/updated\",\"params\":{{\"diff\":\"{pad}\"}}}}");
    let end = format!("{{\"type\":\"agent_end\",\"messages\":[{{\"content\":\"{pad}\"}}]}}");
    let command = format!(
        "{{\"method\":\"item/completed\",\"params\":{{\"item\":{{\"type\":\"commandExecution\",\"id\":\"c\",\
         \"aggregatedOutput\":\"{pad}\"}},\"threadId\":\"t\",\"turnId\":\"u\"}}}}"
    );
    let kind = |mode: Mode, big: &str| match &product_frames(
        mode,
        format!("{{}}\n{big}\n{{}}\n").as_bytes(),
    )[1]
    .1
    {
        Read::Skipped(_) => "skipped",
        Read::Reduced { .. } => "reduced",
        Read::TooLarge(_) => "refused",
        other => panic!("{other:?}"),
    };
    assert_eq!(kind(Mode::Claude, &user), "skipped");
    assert_eq!(kind(Mode::Claude, &diff), "refused");
    assert_eq!(kind(Mode::Pi, &end), "skipped");
    assert_eq!(kind(Mode::Pi, &user), "refused");
    assert_eq!(kind(Mode::CodexAppServer, &diff), "skipped");
    assert_eq!(kind(Mode::CodexAppServer, &command), "reduced");
    assert_eq!(kind(Mode::CodexAppServer, &end), "refused");
    assert_eq!(kind(Mode::CodexExec, &diff), "refused");
    let exec = exec_command(&pad);
    assert_eq!(kind(Mode::CodexExec, &exec), "reduced");
    assert_eq!(kind(Mode::CodexExec, &command), "refused");
    assert_eq!(kind(Mode::CodexAppServer, &exec), "refused");
    assert_eq!(kind(Mode::Claude, &exec), "refused");
}

/// DC-S2C-FRAMES: bytes the stream ends before their LF are a frame cut short even when they are whole JSON; the
/// product never feeds such a frame to the normaliser (process.rs `normalise`: only its gap), so no item of it is
/// located, only the product's gap at its ordinal. Ended by its LF, the same frame carries its item.
#[test]
fn s2c4_a_whole_json_frame_without_its_lf_is_cut_short() {
    let frame = json!({"method":"item/completed","params":{"item":{"id":"call","type":"dynamicToolCall",
        "contentItems":[{"type":"inputText","text":"marker"}]}}});
    let part = Part::of(
        1,
        "public.tool_completed",
        &json!({"native_stream":"codex-app-server","native_item_id":"item/completed/call",
            "received_offset":0}),
        "marker".into(),
    );
    let cut = serde_json::to_vec(&frame).expect("frame");
    let mut whole = cut.clone();
    whole.push(b'\n');
    let log = |raw: &[u8]| native::Log::new(native::Family::Codex, raw);
    assert!(log(&whole).carries_text(&part, "marker"), "the whole frame");
    assert!(
        !log(&cut).carries_text(&part, "marker"),
        "the frame cut short"
    );
    assert_eq!(
        parts_locate_frames(&[gap("codex-app-server", 0, SKIPPED)], &cut),
        Ok(())
    );
    assert!(parts_locate_frames(&[gap("codex-app-server", 0, SKIPPED)], &whole).is_err());
}

/// S2C3-R-100 at the rule's own level (driver::cancel_raw_usage; the end-to-end (b') is the arbiter on what the product
/// writes): the parts the product's normaliser gives of a committed recording (replays.rs `replay`), cut by a cancel
/// at a seq. Parts -> frames covers every part, committed before the cancel or after it; frames -> parts only the
/// frames before the greatest received offset among the parts committed before the cancel, and only among those parts;
/// that frame itself is not required; without a cancel, the whole log both ways. The loop's tail position plays no
/// part.
#[test]
fn s2c4_fix1_cancel_raw_usage_splits_its_directions_at_the_cancel() {
    use super::super::driver::{CancelRows, cancel_raw_usage};
    use super::super::faults::Family;
    let recorded = recording("codex/0.174.0/app-server-read-file-success/stdout.jsonl");
    let parts = replay(Mode::CodexAppServer, "0.174.0", &recorded, true);
    let activity = |p: &Part| p.kind == "public.activity" || p.usage.is_some();
    let rows = |parts: Vec<Part>, cancel: Option<u64>| CancelRows {
        attempt: "T/attempt-1".into(),
        family: Some(Family::CodexAppServer),
        raw: recorded.clone(),
        read: 0,
        parts,
        cancel_seq: cancel,
        ladder: Vec::new(),
        accepted: true,
    };
    let summary: Vec<String> = parts
        .iter()
        .map(|p| {
            format!(
                "{}:{}:{:?}:{:?}",
                p.seq, p.kind, p.received_offset, p.activity
            )
        })
        .collect();
    // Two activity parts at two frames, a part of another frame committed between them.
    let acts: Vec<usize> = (0..parts.len()).filter(|i| activity(&parts[*i])).collect();
    let (first, second) = acts
        .iter()
        .flat_map(|a| acts.iter().map(move |b| (*a, *b)))
        .find(|(a, b)| {
            parts[*a].received_offset < parts[*b].received_offset
                && parts.iter().any(|p| {
                    p.seq > parts[*a].seq
                        && p.seq < parts[*b].seq
                        && p.received_offset > parts[*a].received_offset
                        && p.received_offset < parts[*b].received_offset
                })
        })
        .unwrap_or_else(|| panic!("two activity parts with a part between: {summary:?}"));
    let drop = |i: usize| {
        let mut less = parts.clone();
        less.remove(i);
        less
    };
    // No cancel: the whole log, both ways.
    assert_eq!(
        cancel_raw_usage(&rows(parts.clone(), None)),
        Ok(()),
        "{summary:?}"
    );
    assert!(
        cancel_raw_usage(&rows(drop(second), None)).is_err(),
        "no cancel: the last activity part dropped"
    );
    // The cancel at the second activity part: it is committed after the cancel.
    let cancel = Some(parts[second].seq);
    assert_eq!(
        cancel_raw_usage(&rows(parts.clone(), cancel)),
        Ok(()),
        "{summary:?}"
    );
    // Parts -> frames: a part committed after the cancel is judged on its frame.
    let mut forged = parts.clone();
    let mut values = forged[second].usage.clone().unwrap_or(Value::Null);
    values["s2c4_forged"] = json!(1);
    forged[second].usage = Some(values);
    if forged[second].activity.is_none() {
        forged[second].activity = Some("forged".into());
    }
    assert!(
        cancel_raw_usage(&rows(forged, cancel)).is_err(),
        "a part after the cancel forged"
    );
    // Frames -> parts: the first activity frame lies before a part committed before the cancel.
    assert!(
        cancel_raw_usage(&rows(drop(first), cancel)).is_err(),
        "an activity part before the bound dropped"
    );
    let mut late = parts.clone();
    late[first].seq = parts[second].seq + 1000;
    assert!(
        cancel_raw_usage(&rows(late, cancel)).is_err(),
        "an activity part before the bound committed only after the cancel"
    );
    // ... the second's frame is not before it: its part after the cancel may be missing.
    assert_eq!(
        cancel_raw_usage(&rows(drop(second), cancel)),
        Ok(()),
        "after the bound"
    );
    // The bound's own frame is not required: a part of the first activity frame committed before the cancel (here a
    // gap the product locates there), its activity part not.
    let cancel = Some(parts[first].seq + 1);
    let mut own = drop(first);
    let mut gap_at_first = gap(
        &parts[first].native_stream,
        parts[first].received_offset.unwrap_or_default(),
        "unreviewed_native_shape",
    );
    gap_at_first.seq = parts[first].seq;
    own.push(gap_at_first);
    let bound = own
        .iter()
        .filter(|p| p.seq < parts[first].seq + 1)
        .filter_map(|p| p.received_offset)
        .max();
    assert_eq!(bound, parts[first].received_offset, "{summary:?}");
    assert_eq!(
        cancel_raw_usage(&rows(own, cancel)),
        Ok(()),
        "the bound's own frame"
    );
}

/// S2C4-R-100 (the S2-c4 review): a reduced frame is its reduced line to every reader of what the normaliser is fed
/// (process.rs `normalise` feeds the reduced line): the frame table maps it as that line, read and flagged reduced
/// (`Log::new`), and the guard judges it as that line (`guard_of`). The App Server's `commandExecution` item
/// (app_server.rs `REDUCE`) and exec's `command_execution` item (codex/exec.rs `REDUCE`), each over the frame limit
/// between two frames of its family's recording. (The aggregated diagnostics' count over reduced frames is judged on
/// what the product wrote: e2e/frames.rs's exec recording, two reduced items of one kind.)
#[test]
fn s2c4_fix1_a_reduced_frame_is_its_reduced_line_to_the_mapping_and_the_guard() {
    use hoh_agents::frame::Frame as Read;
    let pad = "x".repeat(OVERSIZED);
    let command = format!(
        "{{\"method\":\"item/completed\",\"params\":{{\"item\":{{\"type\":\"commandExecution\",\"id\":\"cmd-s2c4\",\
         \"command\":\"cat big\",\"aggregatedOutput\":\"{pad}\",\"status\":\"completed\"}},\"threadId\":\"t\",\
         \"turnId\":\"r\"}}}}"
    );
    for (fam, big) in [(&FAMILIES[2], command), (&FAMILIES[4], exec_command(&pad))] {
        let family = native::Family::of(fam.id).expect("family");
        let l = lines(fam.recording);
        let raw = format!("{}\n{big}\n{}\n", l[0], l[1]).into_bytes();
        let Some((1, Read::Reduced { line, .. })) = native::frames(family, &raw).into_iter().nth(1)
        else {
            panic!("{}: the reader does not reduce the item", fam.id);
        };
        // The reduced line read whole, alone: what the normaliser and the guard are fed at that frame.
        let alone = [line.as_slice(), b"\n"].concat();
        // The mapping (RV-FRAMES-4: a reduced frame taken for an unread one).
        let log = native::Log::new(family, &raw);
        let mapped = log.at(1).expect("frame 1");
        let whole = native::Log::new(family, &alone);
        let expected = whole.at(0).expect("the line alone");
        assert!(
            mapped.unread.is_none() && mapped.reduced,
            "{}: the frame table does not read the reduced frame ({:?})",
            fam.id,
            mapped.unread
        );
        assert_eq!(
            (
                &mapped.native_kind,
                mapped
                    .items
                    .iter()
                    .map(|i| (&i.key, i.kind))
                    .collect::<Vec<_>>()
            ),
            (
                &expected.native_kind,
                expected
                    .items
                    .iter()
                    .map(|i| (&i.key, i.kind))
                    .collect::<Vec<_>>()
            ),
            "{}: the reduced frame is not mapped as its reduced line",
            fam.id
        );
        assert!(!mapped.native_kind.is_empty(), "{}: no kind", fam.id);
        // The guard (RV-FRAMES-1: a reduced frame left unjudged).
        let guard = native::guard_of(fam.id, &raw).expect("guard");
        let guard_alone = native::guard_of(fam.id, &alone).expect("guard");
        assert!(
            guard.contains_key(&1) && guard.get(&1) == guard_alone.get(&0),
            "{}: the guard does not judge the reduced line ({:?}, alone {:?})",
            fam.id,
            guard.get(&1),
            guard_alone.get(&0)
        );
    }
}

/// S2C4-R-101 (the S2-c4 review): `frame_count` counts the frames the family's reader gives, not lines: a refused frame
/// is the last one (the lines after it are no frames of the product's), and bytes after the last LF are one frame cut
/// short.
#[test]
fn s2c4_fix1_frame_count_is_the_readers_frames_not_the_lines() {
    let pad = "x".repeat(OVERSIZED);
    let refused = format!("{{}}\n{{\"s2c4\":\"{pad}\"}}\n{{}}\n{{}}\n{{}}\n").into_bytes();
    let cut = b"{}\n{}\n{\"cut\":1}".to_vec();
    for fam in &FAMILIES {
        assert_eq!(
            frame_count(fam.id, &refused),
            2,
            "{}: a refused frame is the last",
            fam.id
        );
        assert_eq!(
            frame_count(fam.id, &cut),
            3,
            "{}: a frame cut short is a frame",
            fam.id
        );
    }
}

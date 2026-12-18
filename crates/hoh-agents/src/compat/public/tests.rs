//! The public-stream case groups against docs/adr/ADR-043.md (decisions 1 to 3, the test plan's TEST-027-01/02 rows):
//! the reviewed family table and its refusals, deterministic selection with the fixed sentinel, every family's cases
//! against their hand-written expectations (and mutants of them that must fail), the reviewed key sets, and the summary
//! a restart reads from the recorded `{case, status}` list alone.

use super::*;
use serde_json::json;

fn table_json() -> Value {
    serde_json::from_slice(crate::compat::embedded(TABLE_PATH).expect("the embedded table"))
        .expect("JSON")
}

fn parse(value: &Value) -> Result<Table, String> {
    Table::parse(&serde_json::to_vec(value).expect("JSON"))
}

fn built() -> &'static Table {
    table().expect("this build's family table")
}

/// T11S1C-105(a), ADR-043 decision 3: the authorization's family and the reviewed table are the same family.
#[test]
fn test_027_01_low12_reviewed_keys_belong_to_the_requested_family() {
    for family in &built().families {
        assert_eq!(family_keys(family).expect("shipped keys").family, family.id);
        for other in &built().families {
            if other.id == family.id {
                continue;
            }
            let mut swapped = family.clone();
            // Keep the real referenced bytes and their valid digest: the identity check must be independent.
            swapped.reviewed_keys = other.reviewed_keys.clone();
            let Err(why) = family_keys(&swapped) else {
                panic!("accepted keys for {} under {}", other.id, family.id);
            };
            assert!(why.contains(&family.id) && why.contains(&other.id), "{why}");
        }
    }
}

fn statuses(cases: &[CaseResult]) -> Vec<(String, SuiteStatus)> {
    cases.iter().map(|c| (c.case.clone(), c.status)).collect()
}

fn recorded(cases: &[CaseResult]) -> Vec<SuiteCase> {
    cases
        .iter()
        .map(|c| SuiteCase {
            case: c.case.clone(),
            status: c.status,
        })
        .collect()
}

const COMMON: [&str; 11] = [
    "family_selection",
    "message",
    "tool_start",
    "tool_end",
    "error",
    "usage",
    "compaction",
    "retry",
    "malformed",
    "unknown",
    "interrupted",
];

/// The cases CR-054 adds to the group of a family that holds final answers (`codex-app-server-v2`).
const HOLD_CASES: [&str; 6] = [
    "hold_show",
    "hold_hide",
    "hold_block",
    "hold_restricted",
    "hold_unfinished",
    "hold_streamed_restricted",
];

/// Decision 2's table, written out: each transport's families, in the table's order, and the cases their groups
/// require (the App Server's: codex-app-server-v1, and codex-app-server-v2 with the final-answer hold, CR-054).
fn families_required(transport: Transport) -> Vec<(&'static str, Vec<&'static str>)> {
    if transport == Transport::AppServer {
        let extra = ["delta", "wait_absent", "schema_closed", "reviewed_keys"];
        let v1: Vec<&str> = COMMON.iter().chain(&extra).copied().collect();
        let v2: Vec<&str> = v1
            .iter()
            .chain(&HOLD_CASES)
            .chain(&REREAD_CASES)
            .copied()
            .collect();
        return vec![("codex-app-server-v1", v1), ("codex-app-server-v2", v2)];
    }
    let (family, extra): (&str, &[&str]) = match transport {
        Transport::StreamJson => (
            "claude-stream-json-v1",
            &["delta_absent", "wait_absent", "reviewed_keys"],
        ),
        Transport::AppServer => unreachable!("above"),
        // M4-T11 S2-b3 fix 1: exec drops the final-answer display decision (`AgentMessage { text, .. }`), so its group
        // also requires that the same implementation makes none.
        Transport::Exec => (
            "codex-exec-v1",
            &[
                "delta_absent",
                "wait_absent",
                "reviewed_keys",
                "display_decision_absent",
            ],
        ),
        Transport::Rpc => ("pi-rpc-v1", &["delta", "wait_absent", "reviewed_keys"]),
    };
    vec![(family, COMMON.iter().chain(extra).copied().collect())]
}

/// The first family of `transport` and its required cases (the App Server's: codex-app-server-v1).
fn required(transport: Transport) -> (&'static str, Vec<&'static str>) {
    families_required(transport).remove(0)
}

/// Every family of the table with its transport and required cases.
fn every_family() -> Vec<(Transport, &'static str, Vec<&'static str>)> {
    TRANSPORTS
        .into_iter()
        .flat_map(|t| {
            families_required(t)
                .into_iter()
                .map(move |(id, cases)| (t, id, cases))
        })
        .collect()
}

const TRANSPORTS: [Transport; 4] = [
    Transport::StreamJson,
    Transport::AppServer,
    Transport::Exec,
    Transport::Rpc,
];

#[test]
fn test_027_01_the_family_table_names_each_reviewed_family_and_its_required_cases() {
    let table = built();
    assert_eq!(table.sentinel, SENTINEL);
    for transport in TRANSPORTS {
        let required = families_required(transport);
        let families: Vec<&str> = table.of(transport).map(|f| f.id.as_str()).collect();
        let ids: Vec<&str> = required.iter().map(|(id, _)| *id).collect();
        assert_eq!(families, ids, "{transport:?}");
        for (id, cases) in required {
            let family = table.family(id).expect("the family");
            assert_eq!(family.cases, cases, "{id}");
            // The final-answer hold is the App Server family's whose reviewed agentMessage has moderation (CR-054).
            assert_eq!(
                family.final_answer_hold.is_some(),
                id == "codex-app-server-v2",
                "{id}"
            );
            // Every reviewed definition and fixture it names is embedded with the hash it records.
            resolve(&family.public_fixture).expect("public fixture");
            keys::Table::parse(resolve(&family.reviewed_keys).expect("reviewed keys"))
                .expect("a well-formed reviewed-key table");
            if let Some(snapshot) = &family.schema_snapshot {
                resolve(snapshot).expect("snapshot");
            }
            for registry in &family.known_frames {
                assert!(
                    crate::compat::embedded(&registry.path).is_some(),
                    "{}",
                    registry.path
                );
            }
        }
    }
    // One active family per schema-less transport (decision 3).
    for transport in [Transport::StreamJson, Transport::Exec, Transport::Rpc] {
        assert_eq!(select(table, transport, None).len(), 1, "{transport:?}");
    }
    // The S1-b recordings that joined, and the one that did not (0.171.0's App Server: unreviewed moderation). The
    // moderation-capable exec versions are withdrawn (M4-T11 S2-b3 fix 1): exec drops the display decision.
    let versions = |id: &str| -> Vec<(String, String)> {
        table
            .family(id)
            .expect(id)
            .reference_versions
            .iter()
            .map(|r| (r.version.clone(), r.role.clone()))
            .collect()
    };
    assert!(versions("claude-stream-json-v1").contains(&("2.1.333".into(), "joined".into())));
    assert!(versions("codex-exec-v1").contains(&("0.171.0".into(), "withdrawn".into())));
    assert!(versions("pi-rpc-v1").contains(&("1.6.1".into(), "joined".into())));
    // M4-T11 S2-b3: the agent snapshot's versions; its exec is withdrawn with 0.171.0's (fix 1); its App Server 0.174.0
    // is codex-app-server-v2's reference (S2-b', CR-054), 0.171.0's App Server is no family's version.
    assert!(versions("codex-exec-v1").contains(&("0.174.0".into(), "withdrawn".into())));
    assert!(
        !versions("codex-exec-v1")
            .iter()
            .any(|(_, role)| role == "joined"),
        "codex-exec-v1 admits no joined version"
    );
    assert!(versions("pi-rpc-v1").contains(&("1.8.0".into(), "joined".into())));
    // M4-T11 S2-b4: the versions of the agent snapshot C'' join their families; its App Server 0.177.3 joins v2
    // (reference 0.174.0), its exec is no family's version (exec drops the display decision, S2-b3 fix 1).
    assert!(versions("claude-stream-json-v1").contains(&("2.1.346".into(), "joined".into())));
    assert!(versions("pi-rpc-v1").contains(&("1.10.0".into(), "joined".into())));
    assert!(
        !versions("codex-exec-v1")
            .iter()
            .any(|(version, _)| version == "0.177.3"),
        "codex-exec-v1 lists no 0.177.3"
    );
    assert_eq!(
        versions("codex-app-server-v1"),
        [("0.166.0".to_owned(), "recorded-reference".to_owned())]
    );
    assert_eq!(
        versions("codex-app-server-v2"),
        [
            ("0.174.0".to_owned(), "recorded-reference".to_owned()),
            ("0.177.3".to_owned(), "joined".to_owned())
        ]
    );
    let v2 = table.family("codex-app-server-v2").expect("v2");
    assert_eq!(
        (
            v2.mapping_revision,
            v2.normalizer_version.as_str(),
            v2.fixtures.len()
        ),
        (3, "0.174.0", 0)
    );
}

#[test]
fn test_027_01_s2b3_the_snapshot_s_recordings_pass_and_an_unreviewed_member_in_them_is_a_finding() {
    // M4-T11 S2-b3: every frame of the joined snapshot recordings is reviewed key by key, and the same frames with one
    // member no table reviews are findings: the admission is a decision per member, not a version string.
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    for (id, path) in [
        (
            "codex-exec-v1",
            "tests/fixtures/protocol/codex/0.174.0/exec-read-file-success/stdout.jsonl",
        ),
        (
            "pi-rpc-v1",
            "tests/fixtures/protocol/pi/1.8.0/rpc-read-file-success/stdout.jsonl",
        ),
    ] {
        let family = built().family(id).expect(id);
        assert!(
            family
                .reference_versions
                .iter()
                .flat_map(|r| &r.recordings)
                .any(|r| r.path == path),
            "{id} declares {path}"
        );
        let keys = keys_of(id);
        let text = std::fs::read_to_string(format!("{root}/{path}")).expect(path);
        let mut checked = 0;
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let frame: Value = serde_json::from_str(line).expect("a JSON frame");
            assert_eq!(keys.check(&frame), [], "{id} {line}");
            if keys.frame_spec_of(&frame).is_some() {
                let mut mutant = frame.clone();
                mutant["hoh_unreviewed_s2b3"] = json!(1);
                assert!(
                    keys.check(&mutant).iter().any(|f| matches!(f,
                        keys::Finding::Unreviewed { key, .. } if key == "hoh_unreviewed_s2b3")),
                    "{id} {line}"
                );
                checked += 1;
            }
        }
        assert!(checked > 0, "{id}: no projected frame in {path}");
    }
    // The one new stream member of pi 1.8.0's type sources (pi-ai dist/types.d.ts Usage.imageOutput, a subset of output
    // like reasoning) is reviewed_ignored in the assistant message_end's usage.
    let pi = keys_of("pi-rpc-v1");
    let frame = json!({"type": "message_end", "message": {"role": "assistant", "content": [], "usage":
        {"input": 1, "output": 2, "totalTokens": 3, "imageOutput": 1, "cost": {"total": 0.0}}}});
    assert_eq!(pi.check(&frame), []);
}

#[test]
fn test_027_01_s2b4_the_c2_recordings_pass_and_an_unreviewed_member_in_them_is_a_finding() {
    // M4-T11 S2-b4: every frame of the recordings on the agent snapshot C'' (claude 2.1.346, codex App Server 0.177.3,
    // pi 1.10.0) is reviewed key by key by its family's table, and the same frames with one member no table reviews
    // are findings: the admission is a decision per member, not a version string.
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    for (id, path) in [
        (
            "claude-stream-json-v1",
            "tests/fixtures/protocol/claude/2.1.346/read-file-success/stdout.jsonl",
        ),
        (
            "codex-app-server-v2",
            "tests/fixtures/protocol/codex/0.177.3/app-server-read-file-success/stdout.jsonl",
        ),
        (
            "pi-rpc-v1",
            "tests/fixtures/protocol/pi/1.10.0/rpc-read-file-success/stdout.jsonl",
        ),
    ] {
        let family = built().family(id).expect(id);
        assert!(
            family
                .reference_versions
                .iter()
                .flat_map(|r| &r.recordings)
                .any(|r| r.path == path),
            "{id} declares {path}"
        );
        let keys = keys_of(id);
        let text = std::fs::read_to_string(format!("{root}/{path}")).expect(path);
        let mut checked = 0;
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let frame: Value = serde_json::from_str(line).expect("a JSON frame");
            assert_eq!(keys.check(&frame), [], "{id} {line}");
            if keys.frame_spec_of(&frame).is_some() {
                let mut mutant = frame.clone();
                mutant["hoh_unreviewed_s2b4"] = json!(1);
                assert!(
                    keys.check(&mutant).iter().any(|f| matches!(f,
                        keys::Finding::Unreviewed { key, .. } if key == "hoh_unreviewed_s2b4")),
                    "{id} {line}"
                );
                checked += 1;
            }
        }
        assert!(checked > 0, "{id}: no projected frame in {path}");
    }
    // claude 2.1.346's one new member of a projected object: the assistant envelope's wire_tool_inputs (a map from a
    // tool_use id to that call's input, recorded beside message.content's tool_use input) is reviewed_ignored -- never
    // projected, its contents never read -- while message.content's tool_use input stays the one read.
    let claude = keys_of("claude-stream-json-v1");
    let frame = json!({"type": "assistant", "uuid": "u1", "session_id": "s1", "parent_tool_use_id": null,
        "wire_tool_inputs": {"toolu_1": {"file_path": "/x", "anything": {"nested": [1]}}},
        "message": {"id": "m1", "model": "claude", "content": [
            {"type": "tool_use", "id": "toolu_1", "name": "Read", "input": {"file_path": "/x"}}]}});
    assert_eq!(claude.check(&frame), []);
    // codex 0.177.3's one new registry key, the notification thread/sample/textDelta (provisional text of a
    // thread/sample request HoH never sends), is reviewed as never projected by codex-app-server-v2.
    let v2 = keys_of("codex-app-server-v2");
    assert!(v2.covers("thread/sample/textDelta"));
    let sample =
        json!({"method": "thread/sample/textDelta", "params": {"requestId": 7, "delta": "x"}});
    assert!(v2.frame_spec_of(&sample).is_none());
    assert_eq!(v2.check(&sample), []);
}

#[test]
fn test_027_01_s2b4_the_claude_accept_probes_cover_wire_tool_inputs() {
    // As S2B3-R-200 for pi: the reviewed_ignored member S2-b4 adds (claude 2.1.346's assistant wire_tool_inputs) is
    // probed by the family's own fixture, so the suite's reviewed_keys case -- not only a unit test -- fails if the
    // table lost it. Adding only reviewed_ignored members keeps mapping_revision; SUITE_SET_SHA256 still changes. (The
    // revision is 4 since S2-b5 fix 1e mapped is_api_error_message: S2B5-LEAD-01.)
    let family = built()
        .family("claude-stream-json-v1")
        .expect("claude-stream-json-v1");
    let fixture: PublicFixture =
        serde_json::from_slice(resolve(&family.public_fixture).expect("fixture")).expect("fixture");
    assert!(
        fixture
            .reviewed_keys
            .accept
            .iter()
            .any(|f| f["type"] == "assistant" && f["wire_tool_inputs"].is_object()),
        "{:?}",
        fixture.reviewed_keys.accept
    );
    let (truth, why) = reviewed_keys_case(&keys_of("claude-stream-json-v1"), &fixture);
    assert_eq!(truth, Truth::Yes, "{why}");
    let mut table: Value =
        serde_json::from_slice(resolve(&family.reviewed_keys).expect("keys")).expect("JSON");
    table["frames"]["assistant"]["reviewed_ignored"]
        .as_array_mut()
        .expect("the assistant envelope's reviewed_ignored")
        .retain(|v| v != "wire_tool_inputs");
    let without = keys::Table::parse(&serde_json::to_vec(&table).expect("JSON")).expect("keys");
    let (truth, why) = reviewed_keys_case(&without, &fixture);
    assert_eq!(truth, Truth::No, "{why}");
    assert!(why.contains("accept probe"), "{why}");
    assert_eq!(family.mapping_revision, 4);
}

/// M4-T11 S2-b5 (DC-LIVESHAPE L1): the families' live recordings whose turns think, run a background command and get a
/// tool result with details.
const S2B5: [(&str, &str); 2] = [
    (
        "claude-stream-json-v1",
        "tests/fixtures/protocol/claude/2.1.346/thinking-background-success/stdout.jsonl",
    ),
    (
        "pi-rpc-v1",
        "tests/fixtures/protocol/pi/1.10.0/rpc-tool-details-success/stdout.jsonl",
    ),
];

#[test]
fn test_027_01_s2b5_the_live_turn_recordings_pass_and_an_unreviewed_member_in_them_is_a_finding() {
    // As S2-b4: every frame is reviewed key by key by its family's table, which declares the recording, and the same
    // frame with one member no table reviews is a finding.
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let mut found = Vec::new();
    for (id, path) in S2B5 {
        let keys = keys_of(id);
        let text = std::fs::read_to_string(format!("{root}/{path}")).expect(path);
        let mut checked = 0;
        for (n, line) in text.lines().enumerate().filter(|(_, l)| !l.is_empty()) {
            let frame: Value = serde_json::from_str(line).expect("a JSON frame");
            found.extend(keys.check(&frame).into_iter().map(|f| (id, n + 1, f)));
            if keys.frame_spec_of(&frame).is_some() {
                let mut mutant = frame.clone();
                mutant["hoh_unreviewed_s2b5"] = json!(1);
                assert!(
                    keys.check(&mutant).iter().any(|f| matches!(f,
                        keys::Finding::Unreviewed { key, .. } if key == "hoh_unreviewed_s2b5")),
                    "{id} line {}",
                    n + 1
                );
                checked += 1;
            }
        }
        assert!(checked > 0, "{id}: no projected frame in {path}");
    }
    assert!(found.is_empty(), "{found:?}");
    for (id, path) in S2B5 {
        assert!(
            built()
                .family(id)
                .expect(id)
                .reference_versions
                .iter()
                .flat_map(|r| &r.recordings)
                .any(|r| r.path == path),
            "{id} declares {path}"
        );
    }
}

#[test]
fn test_027_01_s2b5_the_accept_probes_cover_the_live_turn_members() {
    // As S2B3-R-200: each reviewed_ignored member S2-b5 adds is probed by its family's own fixture, so the suite's
    // reviewed_keys case -- not only a unit test -- fails if the table lost it. These members alone kept the revision;
    // claude-stream-json-v1 is 4 since fix 1e mapped is_api_error_message (S2B5-LEAD-01), pi-rpc-v1 stays 3.
    for (id, at, names, revision) in [
        (
            "claude-stream-json-v1",
            "/frames/assistant/reviewed_ignored",
            &["thinking_display", "thinking_duration_ms"][..],
            4,
        ),
        (
            "pi-rpc-v1",
            "/frames/message_end/objects/message/variants/toolResult/reviewed_ignored",
            &["details"][..],
            3,
        ),
    ] {
        let family = built().family(id).expect(id);
        let fixture: PublicFixture =
            serde_json::from_slice(resolve(&family.public_fixture).expect("fixture"))
                .expect("fixture");
        let (truth, why) = reviewed_keys_case(&keys_of(id), &fixture);
        assert_eq!(truth, Truth::Yes, "{id}: {why}");
        let table: Value =
            serde_json::from_slice(resolve(&family.reviewed_keys).expect("keys")).expect("JSON");
        for name in names {
            let mut without = table.clone();
            let list = without
                .pointer_mut(at)
                .and_then(Value::as_array_mut)
                .expect("a reviewed_ignored list");
            assert!(list.iter().any(|v| v == name), "{id}: {name} not reviewed");
            list.retain(|v| v != name);
            let without =
                keys::Table::parse(&serde_json::to_vec(&without).expect("JSON")).expect("keys");
            let (truth, why) = reviewed_keys_case(&without, &fixture);
            assert_eq!(truth, Truth::No, "{id} without {name}: {why}");
            assert!(why.contains("accept probe"), "{why}");
        }
        assert_eq!(family.mapping_revision, revision, "{id}");
    }
}

#[test]
fn test_027_01_s2b5_fix1b_the_pi_accept_probes_cover_the_failed_message_start() {
    // As S2B3-R-200: each member a failed response's message_start adds (DC-LIVESHAPE L8, S2B5F1-D-001) is probed by
    // the family's own fixture, and the family declares the recording that shows it. mapping_revision stays.
    const FAULT: &str =
        "tests/fixtures/protocol/_provider-faults/pi/1.8.0/rpc-fault-429-retry-after/stdout.jsonl";
    let family = built().family("pi-rpc-v1").expect("pi-rpc-v1");
    let fixture: PublicFixture =
        serde_json::from_slice(resolve(&family.public_fixture).expect("fixture")).expect("fixture");
    let (truth, why) = reviewed_keys_case(&keys_of("pi-rpc-v1"), &fixture);
    assert_eq!(truth, Truth::Yes, "{why}");
    let table: Value =
        serde_json::from_slice(resolve(&family.reviewed_keys).expect("keys")).expect("JSON");
    let mut unprobed = Vec::new();
    for name in ["durationMs", "errorMessage", "thinkingLevel"] {
        let mut without = table.clone();
        without
            .pointer_mut(
                "/frames/message_start/objects/message/variants/assistant/reviewed_ignored",
            )
            .and_then(Value::as_array_mut)
            .expect("a reviewed_ignored list")
            .retain(|v| v != name);
        let without =
            keys::Table::parse(&serde_json::to_vec(&without).expect("JSON")).expect("keys");
        let (truth, why) = reviewed_keys_case(&without, &fixture);
        if truth != Truth::No || !why.contains("accept probe") {
            unprobed.push(name);
        }
    }
    assert!(unprobed.is_empty(), "no accept probe needs {unprobed:?}");
    assert!(
        family
            .reference_versions
            .iter()
            .any(|r| r.version == "1.8.0" && r.recordings.iter().any(|f| f.path == FAULT)),
        "pi-rpc-v1 declares {FAULT}"
    );
    assert_eq!(family.mapping_revision, 3);
}

#[test]
fn test_027_01_s2b5_fix1c_the_claude_accept_probes_cover_the_api_error_result() {
    // As S2B3-R-200: each member an API-error result adds (DC-LIVESHAPE Amendment 3, S2B5F1B-02) is probed by the
    // family's own fixture, and the family binds the recording that shows both (public_derived_from, and the fixture's
    // derived_from). Not among a version's reviewed recordings (a declared recording passes frame by frame,
    // t11s1c_102). Its assistant API-error message (line 3), unreviewed until fix 1e, is admitted since fix 1e, which
    // made the revision 4 (S2B5-LEAD-01); the result's members alone kept it.
    const FAULT: &str =
        "tests/fixtures/protocol/_provider-faults/claude/2.1.333/fault-usage-limit/stdout.jsonl";
    let family = built()
        .family("claude-stream-json-v1")
        .expect("claude-stream-json-v1");
    let fixture: PublicFixture =
        serde_json::from_slice(resolve(&family.public_fixture).expect("fixture")).expect("fixture");
    let (truth, why) = reviewed_keys_case(&keys_of("claude-stream-json-v1"), &fixture);
    assert_eq!(truth, Truth::Yes, "{why}");
    let table: Value =
        serde_json::from_slice(resolve(&family.reviewed_keys).expect("keys")).expect("JSON");
    let mut unprobed = Vec::new();
    for name in ["api_error", "api_error_type"] {
        let mut without = table.clone();
        let list = without
            .pointer_mut("/frames/result~1*/reviewed_ignored")
            .and_then(Value::as_array_mut)
            .expect("a reviewed_ignored list");
        if !list.iter().any(|v| v == name) {
            unprobed.push(name);
            continue;
        }
        list.retain(|v| v != name);
        let without =
            keys::Table::parse(&serde_json::to_vec(&without).expect("JSON")).expect("keys");
        let (truth, why) = reviewed_keys_case(&without, &fixture);
        if truth != Truth::No || !why.contains("accept probe") {
            unprobed.push(name);
        }
    }
    assert!(unprobed.is_empty(), "no accept probe needs {unprobed:?}");
    assert!(
        family.public_derived_from.iter().any(|f| f.path == FAULT)
            && fixture.derived_from.iter().any(|p| p == FAULT),
        "claude-stream-json-v1 binds {FAULT}"
    );
    assert_eq!(family.mapping_revision, 4);
}

#[test]
fn test_027_01_s2b5_fix1e_the_claude_accept_probes_cover_the_api_error_assistant() {
    // As S2B3-R-200: each member the assistant API-error message adds (DC-LIVESHAPE Amendment 4 D2) is probed by the
    // family's own fixture, mapped is_api_error_message and the five reviewed_ignored members alike, and a reject probe
    // puts one more member beside them.
    let family = built()
        .family("claude-stream-json-v1")
        .expect("claude-stream-json-v1");
    let fixture: PublicFixture =
        serde_json::from_slice(resolve(&family.public_fixture).expect("fixture")).expect("fixture");
    let (truth, why) = reviewed_keys_case(&keys_of("claude-stream-json-v1"), &fixture);
    assert_eq!(truth, Truth::Yes, "{why}");
    let table: Value =
        serde_json::from_slice(resolve(&family.reviewed_keys).expect("keys")).expect("JSON");
    let mut unprobed = Vec::new();
    for (list, name) in [
        ("mapped", "is_api_error_message"),
        ("reviewed_ignored", "error"),
        ("reviewed_ignored", "api_error_status"),
        ("reviewed_ignored", "api_error_type"),
        ("reviewed_ignored", "api_error"),
        ("reviewed_ignored", "api_error_params"),
    ] {
        let mut without = table.clone();
        let members = &mut without["frames"]["assistant"][list];
        let had = match members {
            Value::Object(map) => map.remove(name).is_some(),
            Value::Array(items) => {
                let before = items.len();
                items.retain(|v| v != name);
                items.len() < before
            }
            _ => false,
        };
        if !had {
            unprobed.push(name);
            continue;
        }
        let without =
            keys::Table::parse(&serde_json::to_vec(&without).expect("JSON")).expect("keys");
        let (truth, why) = reviewed_keys_case(&without, &fixture);
        if truth != Truth::No || !why.contains("accept probe") {
            unprobed.push(name);
        }
    }
    assert!(unprobed.is_empty(), "no accept probe needs {unprobed:?}");
    assert!(
        fixture
            .reviewed_keys
            .reject
            .iter()
            .any(|f| f["type"] == "assistant"
                && f["is_api_error_message"] == true
                && f.get("x_api_error").is_some()),
        "no reject probe beside the API-error members"
    );
}

#[test]
fn test_027_01_s2b3_fix1_200_the_pi_accept_probes_cover_usage_image_output() {
    // S2B3-R-200: the reviewed_ignored member S2-b3 added (pi-ai 1.8.0 Usage.imageOutput) is probed by the family's own
    // fixture, so the suite's reviewed_keys case -- not only a unit test -- fails if the table lost it. Adding only
    // reviewed_ignored members keeps mapping_revision (nothing new is projected); SUITE_SET_SHA256 still changes.
    let family = built().family("pi-rpc-v1").expect("pi-rpc-v1");
    let fixture: PublicFixture =
        serde_json::from_slice(resolve(&family.public_fixture).expect("fixture")).expect("fixture");
    assert!(
        fixture
            .reviewed_keys
            .accept
            .iter()
            .any(|f| f["type"] == "message_end"
                && f["message"]["role"] == "assistant"
                && f["message"]["usage"]["imageOutput"].is_number()),
        "{:?}",
        fixture.reviewed_keys.accept
    );
    let (truth, why) = reviewed_keys_case(&keys_of("pi-rpc-v1"), &fixture);
    assert_eq!(truth, Truth::Yes, "{why}");
    // The same table without imageOutput reports that probe: the case is not PASS.
    let mut table: Value =
        serde_json::from_slice(resolve(&family.reviewed_keys).expect("keys")).expect("JSON");
    fn drop_member(value: &mut Value, name: &str) {
        match value {
            Value::Array(items) => {
                items.retain(|v| v != name);
                items.iter_mut().for_each(|v| drop_member(v, name));
            }
            Value::Object(map) => map.values_mut().for_each(|v| drop_member(v, name)),
            _ => {}
        }
    }
    drop_member(&mut table, "imageOutput");
    let without = keys::Table::parse(&serde_json::to_vec(&table).expect("JSON")).expect("keys");
    let (truth, why) = reviewed_keys_case(&without, &fixture);
    assert_eq!(truth, Truth::No, "{why}");
    assert!(why.contains("accept probe"), "{why}");
    assert_eq!(family.mapping_revision, 3);
}

#[test]
fn test_027_01_the_family_table_refuses_the_sentinel_duplicates_and_disagreements() {
    let base = table_json();
    parse(&base).expect("the table as built");
    // exec's place in the table, by id (codex-app-server-v2 comes before it since S2-b', CR-054).
    let exec = base["families"]
        .as_array()
        .expect("families")
        .iter()
        .position(|f| f["id"] == "codex-exec-v1")
        .expect("codex-exec-v1");
    let (v1, v2) = (1, exec - 1);
    assert_eq!(base["families"][v1]["id"], "codex-app-server-v1");
    assert_eq!(base["families"][v2]["id"], "codex-app-server-v2");
    let mutate = |edit: &dyn Fn(&mut Value)| {
        let mut value = base.clone();
        edit(&mut value);
        parse(&value)
    };
    let refused = [
        (
            "the sentinel as a family id",
            mutate(&|v| v["families"][0]["id"] = json!(SENTINEL)),
        ),
        (
            "another reserved id",
            mutate(&|v| v["families"][0]["id"] = json!("_other")),
        ),
        (
            "an id with a slash",
            mutate(&|v| v["families"][0]["id"] = json!("a/b")),
        ),
        (
            "a duplicate id",
            mutate(&|v| v["families"][1]["id"] = v["families"][0]["id"].clone()),
        ),
        (
            "another sentinel",
            mutate(&|v| v["sentinel"] = json!("_none")),
        ),
        (
            "a normaliser version that is no reference version",
            mutate(&|v| v["families"][0]["normalizer_version"] = json!("9.9.9")),
        ),
        (
            "no family_selection case",
            mutate(&|v| {
                v["families"][0]["cases"] = json!(["message"]);
            }),
        ),
        (
            "a case twice",
            mutate(&|v| {
                v["families"][0]["cases"] = json!(["family_selection", "message", "message"]);
            }),
        ),
        (
            "schema selection on a schema-less transport",
            mutate(&|v| v["families"][0]["selection"] = v["families"][1]["selection"].clone()),
        ),
        (
            "an App Server family without a snapshot",
            mutate(&|v| {
                v["families"][1]
                    .as_object_mut()
                    .expect("object")
                    .remove("schema_snapshot");
            }),
        ),
        (
            "an unknown member",
            mutate(&|v| v["families"][0]["x_future"] = json!(1)),
        ),
        // M4-T11 S2-b3 fix 1: exec's display decision case and its rule come together.
        (
            "the display decision case without its rule",
            mutate(&|v| {
                v["families"][exec]
                    .as_object_mut()
                    .expect("object")
                    .remove("display_decision");
            }),
        ),
        (
            "a display decision rule without its case",
            mutate(&|v| {
                v["families"][exec]["cases"]
                    .as_array_mut()
                    .expect("cases")
                    .retain(|c| c != "display_decision_absent");
            }),
        ),
        (
            "a member both reviewed and a display decision",
            mutate(&|v| {
                v["families"][exec]["display_decision"]["decision_members"] =
                    json!(["moderation", "text"]);
            }),
        ),
        (
            "a display decision rule with no decision member",
            mutate(&|v| v["families"][exec]["display_decision"]["decision_members"] = json!([])),
        ),
        // CR-054 (S2-b'): the final-answer hold is the App Server's, with its cases, and selects by its member.
        (
            "a final-answer hold on another transport",
            mutate(&|v| {
                v["families"][exec]["final_answer_hold"] =
                    v["families"][v2]["final_answer_hold"].clone()
            }),
        ),
        (
            "the hold cases without the hold",
            mutate(&|v| {
                v["families"][v2]
                    .as_object_mut()
                    .expect("object")
                    .remove("final_answer_hold");
            }),
        ),
        (
            "a hold without its cases",
            mutate(&|v| {
                v["families"][v2]["cases"]
                    .as_array_mut()
                    .expect("cases")
                    .retain(|c| !c.as_str().unwrap_or_default().starts_with("hold_"));
            }),
        ),
        (
            "a hold of another member",
            mutate(&|v| v["families"][v2]["final_answer_hold"]["decision_member"] = json!("text")),
        ),
        (
            "a holding family whose selection does not name the member present",
            mutate(&|v| {
                v["families"][v2]["selection"]
                    .as_object_mut()
                    .expect("selection")
                    .remove("thread_item_members");
            }),
        ),
        (
            "a streaming family of the same transport whose selection does not name it absent",
            mutate(&|v| {
                v["families"][v1]["selection"]
                    .as_object_mut()
                    .expect("selection")
                    .remove("thread_item_members_absent");
            }),
        ),
        (
            "a streaming family naming it present",
            mutate(&|v| {
                v["families"][v1]["selection"]["thread_item_members"] =
                    json!({"agentMessage": ["moderation"]});
            }),
        ),
    ];
    for (what, parsed) in refused {
        assert!(parsed.is_err(), "{what} was accepted");
    }
}

/// A table of two families of `transport` from the built one: the built family and a copy named `<id>-b`.
fn two_families(transport: Transport) -> Value {
    let mut value = table_json();
    let families = value["families"].as_array_mut().expect("families");
    let id = required(transport).0;
    let mut copy = families
        .iter()
        .find(|f| f["id"] == id)
        .expect("the family")
        .clone();
    copy["id"] = json!(format!("{id}-b"));
    families.push(copy);
    value
}

#[test]
fn test_027_01_family_selection_with_zero_one_or_two_hits() {
    let sentinel = |t: Transport| case_name(t, SENTINEL, FAMILY_SELECTION);
    let hits_of = |cases: &[CaseResult]| -> Value {
        let detail = &cases[0].findings[0].detail;
        serde_json::from_str::<Value>(detail).expect("a JSON detail")["hits"].clone()
    };
    // Schema-less: zero, one and two active families.
    let mut none = table_json();
    for f in none["families"].as_array_mut().expect("families") {
        f["active"] = json!(false);
    }
    let none = parse(&none).expect("a table");
    let two = parse(&two_families(Transport::Rpc)).expect("a table");
    for (table, want) in [
        (&none, json!([])),
        (built(), json!(["pi-rpc-v1"])),
        (&two, json!(["pi-rpc-v1", "pi-rpc-v1-b"])),
    ] {
        let cases = group_in(Ok(table), Transport::Rpc, None, "impl", "suite");
        assert_eq!(hits_of(&cases), want);
        let unique = want.as_array().is_some_and(|h| h.len() == 1);
        if unique {
            assert_eq!(
                cases[0].case,
                case_name(Transport::Rpc, "pi-rpc-v1", FAMILY_SELECTION)
            );
            assert_eq!(cases[0].status, SuiteStatus::Pass);
            assert_eq!(cases.len(), required(Transport::Rpc).1.len());
        } else {
            // Only the fixed sentinel case, NOT_RUN: no family's cases are made up.
            assert_eq!(
                statuses(&cases),
                [(sentinel(Transport::Rpc), SuiteStatus::NotRun)]
            );
        }
    }
    // Schema transport: the probe's hits, sorted, decide.
    let two = parse(&two_families(Transport::AppServer)).expect("a table");
    for hits in [
        vec![],
        vec!["codex-app-server-v1".to_owned()],
        vec![
            "codex-app-server-v1-b".to_owned(),
            "codex-app-server-v1".to_owned(),
        ],
    ] {
        let facts = SchemaFacts {
            hits: hits.clone(),
            closed: BTreeMap::new(),
            display: BTreeMap::new(),
        };
        let cases = group_in(
            Ok(&two),
            Transport::AppServer,
            Some(&facts),
            "impl",
            "suite",
        );
        let mut sorted = hits.clone();
        sorted.sort();
        assert_eq!(hits_of(&cases), json!(sorted));
        if hits.len() == 1 {
            assert_eq!(cases[0].status, SuiteStatus::Pass);
            // No closed comparison came with the facts: schema_closed cannot be decided.
            let closed = cases
                .iter()
                .find(|c| c.case.ends_with("/schema_closed"))
                .expect("schema_closed");
            assert_eq!(closed.status, SuiteStatus::NotRun);
        } else {
            assert_eq!(
                statuses(&cases),
                [(sentinel(Transport::AppServer), SuiteStatus::NotRun)]
            );
        }
    }
    // No schema reading at all on a schema transport: no hits.
    let cases = group_in(Ok(built()), Transport::AppServer, None, "impl", "suite");
    assert_eq!(
        statuses(&cases),
        [(sentinel(Transport::AppServer), SuiteStatus::NotRun)]
    );
    // No table: the sentinel, with why.
    let cases = group_in(Err("broken"), Transport::Exec, None, "impl", "suite");
    assert_eq!(
        statuses(&cases),
        [(sentinel(Transport::Exec), SuiteStatus::NotRun)]
    );
}

fn fixture_of(family: &Family) -> PublicFixture {
    serde_json::from_slice(resolve(&family.public_fixture).expect("fixture")).expect("a fixture")
}

#[test]
fn test_027_01_every_public_case_matches_its_hand_written_expectation_field_by_field() {
    let table = built();
    for (_, id, cases) in every_family() {
        let family = table.family(id).expect(id);
        let fixture = fixture_of(family);
        assert!(fixture.synthetic, "{id}");
        assert_eq!(fixture.family, id);
        // Every case decided by a fixture has one, and nothing else is in the file (display_decision_absent, like
        // schema_closed, is decided by the tested schema).
        let fixture_cases: Vec<&str> = cases
            .iter()
            .copied()
            .filter(|c| {
                !matches!(
                    *c,
                    "family_selection"
                        | "schema_closed"
                        | "reviewed_keys"
                        | DISPLAY_DECISION_ABSENT
                )
            })
            .collect();
        assert!(
            fixture
                .cases
                .keys()
                .all(|key| !fixture.stdout_cases.contains_key(key))
        );
        let mut listed: Vec<&str> = fixture
            .cases
            .keys()
            .chain(fixture.stdout_cases.keys())
            .map(String::as_str)
            .collect();
        listed.sort();
        let mut want = fixture_cases.clone();
        want.sort();
        assert_eq!(listed, want, "{id}");
        for name in fixture_cases {
            let (truth, why) = if let Some(case) = fixture.stdout_cases.get(name) {
                assert!(!case.expected.is_empty(), "{id} {name}: nothing expected");
                run_stdout_case(family, case)
            } else {
                let case = &fixture.cases[name];
                assert!(!case.expected.is_empty(), "{id} {name}: nothing expected");
                run_case(family, case)
            };
            assert_eq!(truth, Truth::Yes, "{id} {name}: {why}");
        }
    }
}

#[test]
fn test_027_01_a_public_case_fails_on_one_changed_field_or_frame() {
    assert_frame_mutations();
}

fn assert_frame_mutations() {
    // Mutants that must turn a case red: each changes one expected field or one frame.
    let table = built();
    for (_, id, _) in every_family() {
        let family = table.family(id).expect(id);
        let fixture = fixture_of(family);
        for (name, case) in &fixture.cases {
            type Edit = fn(&mut ExpectedPart);
            let edits: [(&str, Edit); 7] = [
                ("text", |p| p.text.push('x')),
                ("received_offset", |p| p.received_offset += 1),
                ("complete", |p| p.complete = !p.complete),
                ("activity", |p| p.activity = Some("other".into())),
                ("native_item_id", |p| p.native_item_id.push('x')),
                ("block_key", |p| p.block_key.push('x')),
                ("redacted", |p| p.redacted = !p.redacted),
            ];
            for index in 0..case.expected.len() {
                for (field, edit) in edits {
                    let mut mutant = case.clone();
                    edit(&mut mutant.expected[index]);
                    assert_eq!(
                        run_case(family, &mutant).0,
                        Truth::No,
                        "{id} {name}: {field}"
                    );
                }
                let mut missing = case.clone();
                missing.expected.remove(index);
                assert_eq!(
                    run_case(family, &missing).0,
                    Truth::No,
                    "{id} {name}: a part missing"
                );
            }
            let mut positions = BTreeSet::new();
            for (index, (offset, frame)) in case.frames.iter().enumerate() {
                positions.insert(index);
                let mut extra = case.clone();
                extra.frames.push((1_000, frame.clone()));
                extra
                    .frames
                    .push((1_001, json!({"type": "hoh_mutant", "method": "hoh/mutant"})));
                assert_eq!(
                    run_case(family, &extra).0,
                    Truth::No,
                    "{id} {name}: an extra frame"
                );
                let mut changed = case.clone();
                changed.frames[index] =
                    (*offset, json!({"type":"hoh_mutant","method":"hoh/mutant"}));
                assert_eq!(
                    run_case(family, &changed).0,
                    Truth::No,
                    "{id} {name}: frame {index}"
                );
            }
            assert_eq!(
                positions.len(),
                case.frames.len(),
                "{id} {name}: all positions"
            );
        }
    }
}

#[test]
fn test_027_01_reviewed_keys_close_the_projected_objects_but_not_maps_or_bags() {
    let table = built();
    for (_, id, _) in every_family() {
        let family = table.family(id).expect(id);
        let keys = keys::Table::parse(resolve(&family.reviewed_keys).expect("keys")).expect("keys");
        let fixture = fixture_of(family);
        let (truth, why) = reviewed_keys_case(&keys, &fixture);
        assert_eq!(truth, Truth::Yes, "{id}: {why}");
        // A reject probe that is accepted, or an accept probe that is reported, fails the case.
        let mut broken = fixture.clone();
        broken
            .reviewed_keys
            .reject
            .push(broken.reviewed_keys.accept[0].clone());
        assert_eq!(reviewed_keys_case(&keys, &broken).0, Truth::No, "{id}");
        let mut empty = fixture.clone();
        empty.reviewed_keys = KeyProbes::default();
        assert_eq!(reviewed_keys_case(&keys, &empty).0, Truth::Unknown, "{id}");
    }
    // CR049-401 on claude's table: a new model name in modelUsage and a new tool argument are no findings; a new key
    // in a modelUsage value, in the envelope, in the tool object around the bag, or a wrongly typed is_error are.
    let claude = keys::Table::parse(
        resolve(
            &built()
                .family("claude-stream-json-v1")
                .expect("claude")
                .reviewed_keys,
        )
        .expect("keys"),
    )
    .expect("keys");
    let result = |usage: Value| json!({"type": "result", "subtype": "success", "uuid": "u", "modelUsage": usage});
    assert!(
        claude
            .check(&result(
                json!({"claude-new": {"canonicalModel": "c", "contextWindow": 1}})
            ))
            .is_empty()
    );
    assert_eq!(
        claude.check(&result(
            json!({"m": {"canonicalModel": "c", "futureTokens": 1}})
        )),
        [keys::Finding::Unreviewed {
            path: "result/success/modelUsage/{m}".into(),
            key: "futureTokens".into()
        }]
    );
    let tool = |block: Value| json!({"type": "assistant", "uuid": "u", "message": {"id": "m", "model": "x", "content": [block]}});
    assert!(
        claude
            .check(&tool(
                json!({"type": "tool_use", "id": "t", "name": "R", "input": {"brand_new": 1}})
            ))
            .is_empty()
    );
    assert_eq!(
        claude.check(&tool(
            json!({"type": "tool_use", "id": "t", "name": "R", "input": {}, "x": 1})
        )),
        [keys::Finding::Unreviewed {
            path: "assistant/message/content/0".into(),
            key: "x".into()
        }]
    );
    assert_eq!(
        claude.check(&json!({"type": "assistant", "uuid": "u", "x_future": {}, "message": {}})),
        [keys::Finding::Unreviewed {
            path: "assistant".into(),
            key: "x_future".into()
        }]
    );
    assert_eq!(
        claude.check(
            &json!({"type": "user", "uuid": "u", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t", "content": "x", "is_error": "no"}]}})
        ),
        [keys::Finding::Type {
            path: "user/message/content/0".into(),
            key: "is_error".into(),
            want: "boolean".into(),
            got: "string".into()
        }]
    );
    // A frame the projection never reads is not checked.
    assert!(
        claude
            .check(&json!({"type": "system", "subtype": "status", "anything": 1}))
            .is_empty()
    );
    // Malformed tables are refused.
    for bad in [
        json!({"schema_version": "1.0", "family": "f", "mapping_revision": 1, "frame_key": "type", "sources": "",
               "frames": {"a": {"mapped": {"k": "string"}, "reviewed_ignored": ["k"]}}}),
        json!({"schema_version": "1.0", "family": "f", "mapping_revision": 1, "frame_key": "type", "sources": "",
               "frames": {"a": {"mapped": {"k": "text"}}}}),
        json!({"schema_version": "1.0", "family": "f", "mapping_revision": 1, "frame_key": "type", "sources": "",
               "frames": {"a": {"bags": {"k": []}}}}),
        json!({"schema_version": "1.0", "family": "f", "mapping_revision": 1, "frame_key": "kind", "sources": "",
               "frames": {}}),
        json!({"schema_version": "1.0", "family": "f", "mapping_revision": 1, "frame_key": "type", "sources": "",
               "frames": {"a": {"objects": {"o": {"$shared": "none"}}, "mapped": {"o": "object"}}}}),
    ] {
        assert!(
            keys::Table::parse(&serde_json::to_vec(&bad).expect("JSON")).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn test_027_01_the_group_summary_reads_only_the_recorded_cases() {
    let table = built();
    // exec's display_decision_absent is decided by the same implementation's App Server schema (M4-T11 S2-b3 fix 1):
    // with none it is NOT_RUN; here the facts of a schema without a display decision make the whole group PASS.
    let exec_without = group(Transport::Exec, None, "impl", "suite");
    let display = exec_without
        .iter()
        .find(|c| c.case.ends_with("/display_decision_absent"))
        .expect("exec's display case");
    assert_eq!(
        display.status,
        SuiteStatus::NotRun,
        "{:?}",
        display.findings
    );
    let facts = SchemaFacts {
        display: BTreeMap::from([(
            "codex-exec-v1".to_owned(),
            (Truth::Yes, "only reviewed members".to_owned()),
        )]),
        ..SchemaFacts::default()
    };
    for transport in [Transport::StreamJson, Transport::Exec, Transport::Rpc] {
        let (id, cases) = required(transport);
        let group = group(
            transport,
            (transport == Transport::Exec).then_some(&facts),
            "impl",
            "suite",
        );
        assert_eq!(
            group.iter().map(|c| c.case.clone()).collect::<Vec<_>>(),
            cases
                .iter()
                .map(|c| case_name(transport, id, c))
                .collect::<Vec<_>>()
        );
        for c in &group {
            assert_eq!(c.status, SuiteStatus::Pass, "{}: {:?}", c.case, c.findings);
        }
        let mut record = recorded(&group);
        let summary = summarize_in(Ok(table), &record, transport);
        assert_eq!(
            (summary.status, summary.family.as_deref()),
            (SuiteStatus::Pass, Some(id))
        );
        // Other transports' public cases and core cases are not this group's.
        record.push(SuiteCase {
            case: "success".into(),
            status: SuiteStatus::Fail,
        });
        record.push(SuiteCase {
            case: case_name(Transport::AppServer, SENTINEL, FAMILY_SELECTION),
            status: SuiteStatus::NotRun,
        });
        assert_eq!(
            summarize_in(Ok(table), &record, transport).status,
            SuiteStatus::Pass
        );
        let status_with = |edit: &dyn Fn(&mut Vec<SuiteCase>)| {
            let mut changed = recorded(&group);
            edit(&mut changed);
            summarize_in(Ok(table), &changed, transport)
        };
        let fail = status_with(&|r| r[2].status = SuiteStatus::Fail);
        assert_eq!((fail.status, fail.failed.len()), (SuiteStatus::Fail, 1));
        let not_run = status_with(&|r| r[3].status = SuiteStatus::NotRun);
        assert_eq!(not_run.status, SuiteStatus::NotRun);
        let missing = status_with(&|r| {
            r.remove(4);
        });
        assert_eq!(
            (missing.status, missing.missing.len()),
            (SuiteStatus::NotRun, 1)
        );
        let duplicate = status_with(&|r| r.push(r[1].clone()));
        assert!(duplicate.status == SuiteStatus::NotRun && duplicate.why.is_some());
        let contradictory = status_with(&|r| {
            let mut c = r[1].clone();
            c.status = SuiteStatus::Fail;
            r.push(c);
        });
        assert!(contradictory.status == SuiteStatus::NotRun && contradictory.why.is_some());
        let extra = status_with(&|r| {
            r.push(SuiteCase {
                case: case_name(transport, id, "made_up"),
                status: SuiteStatus::Pass,
            })
        });
        assert!(extra.status == SuiteStatus::NotRun && extra.why.is_some());
        let sentinel_too = status_with(&|r| {
            r.push(SuiteCase {
                case: case_name(transport, SENTINEL, FAMILY_SELECTION),
                status: SuiteStatus::NotRun,
            })
        });
        assert!(sentinel_too.status == SuiteStatus::NotRun && sentinel_too.why.is_some());
        let other_family = status_with(&|r| {
            for c in r.iter_mut() {
                c.case = c.case.replace(id, "unknown-family-v9");
            }
        });
        assert!(other_family.status == SuiteStatus::NotRun && other_family.family.is_none());
    }
    // The sentinel alone, or no case at all, never passes.
    let sentinel = [SuiteCase {
        case: case_name(Transport::Rpc, SENTINEL, FAMILY_SELECTION),
        status: SuiteStatus::NotRun,
    }];
    assert_eq!(
        summarize_in(Ok(built()), &sentinel, Transport::Rpc).status,
        SuiteStatus::NotRun
    );
    assert_eq!(
        summarize_in(Ok(built()), &[], Transport::Rpc).status,
        SuiteStatus::NotRun
    );
    // A family of another transport named under this one is not this build's.
    let wrong = [SuiteCase {
        case: case_name(Transport::Rpc, "codex-exec-v1", FAMILY_SELECTION),
        status: SuiteStatus::Pass,
    }];
    assert!(
        summarize_in(Ok(built()), &wrong, Transport::Rpc)
            .family
            .is_none()
    );
}

#[test]
fn test_027_02_a_replay_fixture_is_bound_to_the_family_that_declares_it() {
    let table = built();
    for (suite, transport) in [
        ("claude", Transport::StreamJson),
        ("codex", Transport::AppServer),
        ("codex-exec", Transport::Exec),
        ("pi", Transport::Rpc),
    ] {
        for case in crate::compat::fixtures::CASES {
            let path = format!("crates/hoh-agents/src/compat/fixtures/{suite}/{case}.jsonl");
            let bytes = crate::compat::fixtures::case(suite, case).expect("the case");
            let family = declared_family(table, transport, &path, bytes).expect(&path);
            assert_eq!(family.id, required(transport).0);
            // Another transport, other bytes or an undeclared path is refused before any replay.
            let other = if transport == Transport::Exec {
                Transport::Rpc
            } else {
                Transport::Exec
            };
            assert!(
                declared_family(table, other, &path, bytes).is_err(),
                "{path}"
            );
            let mut changed = bytes.to_vec();
            changed.push(b'\n');
            assert!(
                declared_family(table, transport, &path, &changed).is_err(),
                "{path}"
            );
            assert!(
                declared_family(table, transport, "crates/hoh-agents/src/x.jsonl", bytes).is_err()
            );
        }
    }
    // A declared reference version the family does not have is refused.
    let mut value = table_json();
    value["families"][0]["fixtures"][0]["reference_version"] = json!("0.0.1");
    let table = parse(&value).expect("a table");
    let fixture = &table.families[0].fixtures[0];
    let bytes = crate::compat::embedded(&fixture.path).expect("embedded");
    assert!(declared_family(&table, Transport::StreamJson, &fixture.path, bytes).is_err());
}

fn keys_of(id: &str) -> keys::Table {
    keys::Table::parse(resolve(&built().family(id).expect(id).reviewed_keys).expect("keys"))
        .expect("keys")
}

#[test]
fn test_027_01_t11s1c_101_a_non_object_where_the_table_reviews_an_object_is_a_type_finding() {
    let claude = keys_of("claude-stream-json-v1");
    // agy K5: a modelUsage value that is no object is never skipped.
    for (value, got) in [
        (json!("string"), "string"),
        (json!(42), "integer"),
        (json!(null), "null"),
        (json!([1, 2]), "array"),
    ] {
        let frame = json!({"type": "result", "subtype": "success", "uuid": "u", "modelUsage": {"m": value}});
        assert_eq!(
            claude.check(&frame),
            [keys::Finding::Type {
                path: "result/success/modelUsage".into(),
                key: "m".into(),
                want: "object".into(),
                got: got.into()
            }],
            "{frame}"
        );
    }
    // agy K6: an element of an object array that is no object, at the top and nested.
    assert_eq!(
        claude.check(
            &json!({"type": "assistant", "uuid": "u", "message": {"id": "m", "content": ["text"]}})
        ),
        [keys::Finding::Type {
            path: "assistant/message/content".into(),
            key: "0".into(),
            want: "object".into(),
            got: "string".into()
        }]
    );
    assert_eq!(
        claude.check(&json!({"type": "user", "uuid": "u", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t", "content": [{"type": "text", "text": "a"}, 5]}]}})),
        [keys::Finding::Type {
            path: "user/message/content/0/content".into(),
            key: "1".into(),
            want: "object".into(),
            got: "integer".into()
        }]
    );
    // A recursive reviewed object deeper than the bound is reported, never an empty list.
    let recursive = keys::Table::parse(
        &serde_json::to_vec(&json!({"schema_version": "1.0", "family": "f", "mapping_revision": 1,
            "frame_key": "type", "sources": "",
            "frames": {"a": {"mapped": {"type": "string", "next": "object"}, "objects": {"next": {"$shared": "node"}}}},
            "shared": {"node": {"mapped": {"next": "object"}, "objects": {"next": {"$shared": "node"}}}}}))
        .expect("JSON"),
    )
    .expect("a recursive table is well formed");
    let mut deep = json!({"x_unreviewed": 1});
    for _ in 0..40 {
        deep = json!({ "next": deep });
    }
    deep["type"] = json!("a");
    assert!(!recursive.check(&deep).is_empty(), "too deep to check");
    // A $shared spec naming another $shared spec (a cycle, or a chain resolved one level) is refused at load.
    for shared in [
        json!({"a": {"$shared": "b"}, "b": {"$shared": "a"}}),
        json!({"a": {"$shared": "a"}}),
        json!({"a": {"$shared": "b"}, "b": {"mapped": {"k": "string"}}}),
    ] {
        let table = json!({"schema_version": "1.0", "family": "f", "mapping_revision": 1, "frame_key": "type",
            "sources": "", "frames": {"t": {"$shared": "a"}}, "shared": shared});
        assert!(
            keys::Table::parse(&serde_json::to_vec(&table).expect("JSON")).is_err(),
            "{table}"
        );
    }
}

#[test]
fn test_027_01_t11s1c_102_a_frame_or_element_the_table_does_not_cover_is_a_finding() {
    let claude = keys_of("claude-stream-json-v1");
    // agy K7: a result without subtype is projected by the normaliser; its unreviewed key is never skipped.
    assert!(
        !claude
            .check(&json!({"type": "result", "uuid": "u", "x_future": 1}))
            .is_empty()
    );
    // A frame type the table does not cover, and a frame without a key.
    assert!(
        !claude
            .check(&json!({"type": "hoh_future", "x": 1}))
            .is_empty()
    );
    assert!(!claude.check(&json!({"x": 1})).is_empty());
    // An element whose discriminator names no reviewed variant, or that has no discriminator.
    for block in [
        json!({"type": "hoh_block", "text": "x"}),
        json!({"text": "x"}),
        json!({"type": 5, "text": "x"}),
    ] {
        let frame =
            json!({"type": "assistant", "uuid": "u", "message": {"id": "m", "content": [block]}});
        assert!(!claude.check(&frame).is_empty(), "{frame}");
    }
    let exec = keys_of("codex-exec-v1");
    assert!(
        !exec
            .check(&json!({"type": "item.completed", "item": {"id": "i", "type": "hoh_item"}}))
            .is_empty()
    );
    // The Claude public fixture probes a result without subtype.
    let fixture = fixture_of(built().family("claude-stream-json-v1").expect("claude"));
    assert!(
        fixture
            .reviewed_keys
            .reject
            .iter()
            .any(|f| f["type"] == "result" && f.get("subtype").is_none()),
        "no reject probe for a result without subtype"
    );
}

#[test]
fn test_027_01_t11s1c_103_app_server_tool_cases_cover_every_mapped_tool_item() {
    // ADR-043 decision 2's table: the App Server's tool cases include the command, MCP, dynamic and collab
    // boundaries, in every App Server family's fixture (S2BP-R-202: codex-app-server-v1 and -v2).
    let families: Vec<&Family> = built().of(Transport::AppServer).collect();
    assert_eq!(families.len(), 2, "{families:?}");
    for family in families {
        let fixture = fixture_of(family);
        for case in ["tool_start", "tool_end"] {
            let types: BTreeSet<&str> = fixture.cases[case]
                .frames
                .iter()
                .filter_map(|(_, f)| f["params"]["item"]["type"].as_str())
                .collect();
            for want in [
                "commandExecution",
                "mcpToolCall",
                "dynamicToolCall",
                "collabAgentToolCall",
            ] {
                assert!(
                    types.contains(want),
                    "{} {case} has no {want}: {types:?}",
                    family.id
                );
            }
        }
    }
}

#[test]
fn test_027_01_t11s1c_200_claude_tool_end_follows_the_recorded_read_result() {
    // The 2.1.333 Read result (tests/fixtures/protocol/claude/2.1.333/read-file-success) has a string content and no
    // is_error; the fixture's frame for it has the same shape.
    let fixture = fixture_of(built().family("claude-stream-json-v1").expect("claude"));
    let results: Vec<&Value> = fixture.cases["tool_end"]
        .frames
        .iter()
        .flat_map(|(_, f)| f["message"]["content"].as_array().into_iter().flatten())
        .filter(|c| c["type"] == "tool_result" && c.get("is_error").is_none())
        .collect();
    assert!(!results.is_empty());
    for result in results {
        assert!(result["content"].is_string(), "{result}");
    }
}

#[test]
fn test_027_01_t11s1c_102_every_finding_names_what_the_table_does_not_recognise() {
    use keys::Finding;
    let claude = keys_of("claude-stream-json-v1");
    // A result without subtype is neither recorded nor in the CLI's result shape (the known-frames registries list five
    // result subtypes and no bare result): an uncovered frame, not `result/*`'s members.
    assert_eq!(
        claude.check(&json!({"type": "result", "uuid": "u", "usage": {"input_tokens": 1}})),
        [Finding::Frame {
            key: Some("result".into())
        }]
    );
    assert_eq!(
        claude.check(&json!({"type": "hoh_future"})),
        [Finding::Frame {
            key: Some("hoh_future".into())
        }]
    );
    assert_eq!(
        claude.check(&json!({"x": 1})),
        [Finding::Frame { key: None }]
    );
    assert_eq!(claude.check(&json!("text")), [Finding::Frame { key: None }]);
    let content = |block: Value| json!({"type": "assistant", "uuid": "u", "message": {"id": "m", "content": [block]}});
    assert_eq!(
        claude.check(&content(json!({"type": "hoh_block"}))),
        [Finding::Variant {
            path: "assistant/message/content/0".into(),
            key: "type".into(),
            tag: "hoh_block".into()
        }]
    );
    for (block, got) in [
        (json!({"text": "x"}), "absent"),
        (json!({"type": 5}), "integer"),
        (json!({"type": null}), "null"),
    ] {
        assert_eq!(
            claude.check(&content(block)),
            [Finding::Type {
                path: "assistant/message/content/0".into(),
                key: "type".into(),
                want: "string".into(),
                got: got.into()
            }]
        );
    }
    // A whitelisted field of an open bag is read as a string; its other keys stay free.
    assert_eq!(
        claude.check(&content(
            json!({"type": "tool_use", "id": "t", "name": "Bash", "input": {"command": 5, "anything": 5}})
        )),
        [Finding::Type {
            path: "assistant/message/content/0/input".into(),
            key: "command".into(),
            want: "string".into(),
            got: "integer".into()
        }]
    );
    // Reviewed as never projected: a known frame the projection never reads, a thinking block.
    assert!(
        claude
            .check(&json!({"type": "keep_alive", "x": 1}))
            .is_empty()
    );
    assert!(
        claude
            .check(&content(
                json!({"type": "thinking", "thinking": "", "signature": "s"})
            ))
            .is_empty()
    );
    // The App Server: a JSON-RPC response is reviewed as never projected; a keyless frame of another shape is not.
    let app = keys_of("codex-app-server-v1");
    assert!(app.check(&json!({"id": 1, "result": {}})).is_empty());
    assert!(
        app.check(&json!({"id": 1, "error": {"code": 1}}))
            .is_empty()
    );
    for frame in [
        json!({"id": 1, "result": {}, "error": {}}),
        json!({"result": {}}),
        json!({"params": {}}),
    ] {
        assert_eq!(app.check(&frame), [Finding::Frame { key: None }], "{frame}");
    }
    // A nested object past the bound is reported where the check stopped.
    let recursive = keys::Table::parse(
        &serde_json::to_vec(&json!({"schema_version": "1.0", "family": "f", "mapping_revision": 1,
            "frame_key": "type", "sources": "",
            "frames": {"a": {"mapped": {"type": "string", "next": "object"}, "objects": {"next": {"$shared": "node"}}}},
            "shared": {"node": {"mapped": {"next": "object"}, "objects": {"next": {"$shared": "node"}}}}}))
        .expect("JSON"),
    )
    .expect("a table");
    let mut deep = json!({});
    for _ in 0..40 {
        deep = json!({ "next": deep });
    }
    deep["type"] = json!("a");
    let found = recursive.check(&deep);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        matches!(&found[0], Finding::Depth { path } if path.matches("/next").count() == keys::MAX_DEPTH + 1),
        "{found:?}"
    );
    // A table that would leave an object unrecognised does not load.
    for bad in [
        json!({"frames": {"a": {"mapped": {"o": "object"}}}}),
        json!({"frames": {"a": {"mapped": {"o": "string"}, "objects": {"o": {}}}}}),
        json!({"frames": {"a": {"mapped": {"o": "object"}, "arrays": {"o": {}}, "objects": {"o": {}}}}}),
        json!({"frames": {"a": {"mapped": {"k": "string"}, "unprojected": ["x"]}}}),
        json!({"frames": {"a": {"discriminator": "t", "unprojected": ["v"], "variants": {"v": {"mapped": {"t": "string"}}}}}}),
        json!({"frames": {"a": {"$shared": "s", "mapped": {"k": "string"}}}, "shared": {"s": {}}}),
        json!({"frames": {"a": {}}, "unprojected": ["a"]}),
        json!({"frames": {"r/*": {}}, "unprojected": ["r/x"]}),
        json!({"frames": {}, "unprojected": ["b", "b"]}),
        json!({"frames": {}, "responses_unprojected": true}),
    ] {
        let mut table = json!({"schema_version": "1.0", "family": "f", "mapping_revision": 1,
            "frame_key": "type", "sources": ""});
        for (k, v) in bad.as_object().expect("object") {
            table[k] = v.clone();
        }
        assert!(
            keys::Table::parse(&serde_json::to_vec(&table).expect("JSON")).is_err(),
            "{table}"
        );
    }
}

/// Every jsonl recording a family declares, frame by frame, from the disk.
fn declared_frames(family: &Family) -> Vec<(String, Value)> {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let mut out = Vec::new();
    for recording in family
        .reference_versions
        .iter()
        .flat_map(|r| &r.recordings)
        .filter(|r| r.path.ends_with(".jsonl"))
    {
        let text =
            std::fs::read_to_string(format!("{root}/{}", recording.path)).expect(&recording.path);
        for (n, line) in text.lines().enumerate() {
            if !line.trim().is_empty() {
                let frame = serde_json::from_str(line).expect("a JSON frame");
                out.push((format!("{}:{}", recording.path, n + 1), frame));
            }
        }
    }
    out
}

#[test]
fn test_027_01_t11s1c_102_the_declared_recordings_pass_and_never_projected_frames_are_never_projected()
 {
    for (_, id, _) in every_family() {
        let family = built().family(id).expect(id);
        let keys = keys_of(id);
        let frames = declared_frames(family);
        assert!(!frames.is_empty(), "{id}");
        let mut unprojected = 0;
        for (at, frame) in &frames {
            // Every recorded frame of the family's reviewed recordings is recognised, key by key and tag by tag.
            assert_eq!(keys.check(frame), [], "{id} {at}");
            // A frame the table reviews as never projected gives the production normaliser no public part but its
            // diagnostic.
            if keys.frame_spec_of(frame).is_none() {
                unprojected += 1;
                for part in normalise(family, &[(1, frame.clone())]).expect("the guarded core") {
                    assert!(
                        part.kind == PublicKind::Diagnostic
                            && part.text.is_empty()
                            && part.activity.as_deref() == Some("private_or_unmapped_native_frame"),
                        "{id} {at}: {part:?}"
                    );
                }
            }
        }
        assert!(
            unprojected > 0,
            "{id}: no recorded frame is reviewed as never projected"
        );
        // The table covers the family's whole registry: every known key is reviewed or never projected.
        for registry in &family.known_frames {
            let file: Value =
                serde_json::from_slice(crate::compat::embedded(&registry.path).expect("embedded"))
                    .expect("JSON");
            for section in &registry.sections {
                let mut list = &file;
                for step in section {
                    list = &list[step.as_str()];
                }
                for entry in list.as_array().expect("a list") {
                    let key = entry["key"].as_str().expect("a key");
                    assert!(keys.covers(key), "{id}: {} {key}", registry.path);
                }
            }
        }
    }
}

#[test]
fn test_027_01_t11s1c_101_an_element_of_a_mapped_value_array_is_checked_against_its_reviewed_type()
{
    // The projection reads claude's result.errors elements as strings: an element of another type is a finding, never
    // silently dropped from the error text.
    let claude = keys_of("claude-stream-json-v1");
    assert_eq!(
        claude.check(
            &json!({"type": "result", "subtype": "error_max_turns", "uuid": "u", "is_error": true,
            "errors": ["first", 5]})
        ),
        [keys::Finding::Type {
            path: "result/error_max_turns/errors".into(),
            key: "1".into(),
            want: "string".into(),
            got: "integer".into()
        }]
    );
    // A mapped array whose elements the table does not review does not load.
    let table = json!({"schema_version": "1.0", "family": "f", "mapping_revision": 1, "frame_key": "type",
        "sources": "", "frames": {"a": {"mapped": {"type": "string", "list": "array|null"}}}});
    assert!(keys::Table::parse(&serde_json::to_vec(&table).expect("JSON")).is_err());
}

// M4-T11 S1-e (docs/adr/ADR-043.md decision 4): required members and the guarded offline core. Synthetic frames.

#[test]
fn test_011_05_reviewed_tables_name_required_members_and_report_their_absence() {
    let table = |required: Value| {
        keys::Table::parse(
            &serde_json::to_vec(
                &json!({"schema_version": "1.0", "family": "f", "mapping_revision": 1,
                "frame_key": "type", "sources": "",
                "frames": {"tool": {"mapped": {"type": "string", "id": "string", "text": "string"},
                                    "required": required}}}),
            )
            .expect("JSON"),
        )
    };
    let reviewed = table(json!(["id", "text"])).expect("a table with required members parses");
    assert_eq!(
        reviewed.check(&json!({"type": "tool", "id": "a", "text": "x"})),
        []
    );
    assert_eq!(
        format!(
            "{:?}",
            reviewed.check(&json!({"type": "tool", "text": "x"}))
        ),
        r#"[Missing { path: "tool", key: "id" }]"#
    );
    // A required member must be mapped, and is listed once.
    assert!(table(json!(["nope"])).is_err());
    assert!(table(json!(["id", "id"])).is_err());
    // This build's tables require what their projections read: each family's malformed fixture frame is reported.
    for (_, id, _) in every_family() {
        let family = built().family(id).expect(id);
        let keys = resolve(&family.reviewed_keys)
            .and_then(keys::Table::parse)
            .expect(id);
        let fixture = fixture_of(family);
        for (offset, frame) in &fixture.cases["malformed"].frames {
            let found = keys.check(frame);
            assert!(
                found
                    .iter()
                    .any(|f| format!("{f:?}").starts_with("Missing")),
                "{id} {offset}: {found:?}"
            );
        }
    }
}

#[test]
fn test_011_05_the_offline_core_applies_the_same_guard() {
    // A frame with a key outside the reviewed set: the offline case runs the production core behind the same guard as
    // a granted channel, against this hand-written expectation (a diagnostic naming the key, a gap on the block).
    let family = built().family("codex-exec-v1").expect("exec");
    let frame = json!({"type": "item.completed", "item": {"type": "agent_message", "id": "e", "text": "hi", "x_future": 1}});
    let expected: Vec<ExpectedPart> = serde_json::from_value(json!([
        {"native_stream": "codex-exec", "native_item_id": "diagnostic/unreviewed_native_shape/item.completed/agent_message/first",
         "received_offset": 1, "block_key": "diagnostic/unreviewed_native_shape/item.completed/agent_message",
         "kind": "diagnostic", "activity": "unreviewed_native_shape", "frame_kind": "item.completed/agent_message",
         "count": 1,
         "text": "公开流 unreviewed_native_shape：族 codex-exec-v1 rev 2；原因：\nitem.completed/item/\"x_future\": key outside the reviewed set"},
        {"native_stream": "codex-exec", "native_item_id": "gap/1/unreviewed_native_shape/message/e", "received_offset": 1,
         "block_key": "message/e", "kind": "gap", "activity": "unreviewed_native_shape"}
    ]))
    .expect("expected parts");
    let case = FixtureCase {
        about: "S1-e synthetic: an unreviewed item key".into(),
        frames: vec![(1, frame.clone())],
        expected: expected.clone(),
    };
    let (truth, why) = run_case(family, &case);
    assert_eq!(truth, Truth::Yes, "{why}");
    // The product normaliser of a channel granted this family gives the same parts.
    let grant = crate::compat::admission::testing::admitted(Transport::Exec).grant(Transport::Exec);
    let mut product = Normalizer::admitted(&grant);
    let mut parts = product.feed(&frame, 1);
    parts.extend(product.flush());
    let want: Vec<PublicPart> = expected.into_iter().map(PublicPart::from).collect();
    assert_eq!(parts, want);
}

#[test]
fn test_027_01_s2b5_fix2_claude_stream_json_v1_is_revision_4_and_pi_rpc_v1_stays_3() {
    // S2B5-LEAD-01 (DC-LIVESHAPE, fix 1e result Q1): fix 1e maps is_api_error_message and projects a frame the guard
    // used to refuse (an API-error message becomes one public error diagnostic), so claude-stream-json-v1 goes 3 -> 4;
    // pi-rpc-v1's S2-b5 changes are reviewed_ignored members only, so it stays 3. Hand values: t11s1e_110 checks that
    // the copies agree, which cannot see every copy left at 3.
    for (id, revision) in [("claude-stream-json-v1", 4), ("pi-rpc-v1", 3)] {
        let family = built().family(id).expect(id);
        assert_eq!(family.mapping_revision, revision, "{id}: families.json");
        assert_eq!(
            family_keys(family).expect("reviewed keys").mapping_revision,
            revision,
            "{id}: reviewed-keys.json"
        );
    }
}

#[test]
fn test_027_01_t11s1e_110_every_copy_of_a_family_mapping_revision_agrees() {
    // A family's mapping revision is written in families.json (the Grant and schema_closed read it), in its reviewed
    // keys (the unreviewed_native_shape text reads it), in its schema snapshot and in its public fixture's expected
    // texts. Nothing compares them at runtime, so this test does: every copy equals families.json's.
    for family in &built().families {
        let id = &family.id;
        let revision = family.mapping_revision;
        let keys = family_keys(family).expect("reviewed keys");
        assert_eq!(&keys.family, id);
        assert_eq!(keys.mapping_revision, revision, "{id}: reviewed-keys.json");
        if let Some(snapshot) = &family.schema_snapshot {
            let snapshot: Value =
                serde_json::from_slice(resolve(snapshot).expect("snapshot")).expect("JSON");
            assert_eq!(snapshot["family"], json!(id), "{id}: schema snapshot");
            assert_eq!(
                snapshot["mapping_revision"],
                json!(revision),
                "{id}: schema snapshot"
            );
        }
        let fixture =
            std::str::from_utf8(resolve(&family.public_fixture).expect("fixture")).expect("UTF-8");
        let named = format!("族 {id} rev ");
        let texts: Vec<&str> = fixture.split(named.as_str()).skip(1).collect();
        assert!(
            !texts.is_empty(),
            "{id}: the public fixture names its revision"
        );
        for text in texts {
            let digits: String = text.chars().take_while(char::is_ascii_digit).collect();
            assert_eq!(
                digits.parse::<u32>().ok(),
                Some(revision),
                "{id}: public fixture text {:?}",
                &text[..text.len().min(40)]
            );
        }
    }
}

#[test]
fn test_011_05_s2bp_a_decision_member_is_left_to_its_strict_reader_by_the_guard() {
    // CR-054 section 3.4: an unknown display mode, version or variant is decided by the final-answer hold (a block
    // without category and a diagnostic), not rejected by the guard (which would leave only a gap): the reviewed-key
    // table names the decision member under `decisions`, and the guard checks nothing inside it. A decision member is
    // never also mapped or ignored, and is listed once.
    let table = |spec: Value| {
        keys::Table::parse(
            &serde_json::to_vec(
                &json!({"schema_version": "1.0", "family": "f", "mapping_revision": 1,
                "frame_key": "type", "sources": "", "frames": {"item": spec}}),
            )
            .expect("JSON"),
        )
    };
    let reviewed = table(
        json!({"mapped": {"type": "string", "id": "string"}, "required": ["id"],
        "decisions": ["moderation"]}),
    )
    .expect("a table with a decision member parses");
    for moderation in [
        json!(null),
        json!({"moderated": true, "display": {"mode": "hoh_future", "version": 9}}),
        json!("not even an object"),
    ] {
        assert_eq!(
            reviewed.check(&json!({"type": "item", "id": "a", "moderation": moderation})),
            [],
            "{moderation}"
        );
    }
    // Other unreviewed members are still findings.
    assert!(
        !reviewed
            .check(&json!({"type": "item", "id": "a", "hohFuture": 1}))
            .is_empty()
    );
    for broken in [
        json!({"mapped": {"type": "string", "moderation": "object|null"}, "decisions": ["moderation"]}),
        json!({"mapped": {"type": "string"}, "reviewed_ignored": ["moderation"], "decisions": ["moderation"]}),
        json!({"mapped": {"type": "string"}, "decisions": ["moderation", "moderation"]}),
    ] {
        assert!(table(broken.clone()).is_err(), "{broken}");
    }
    // codex-app-server-v2 reads agentMessage's moderation this way; codex-app-server-v1 reviews no moderation at all.
    let v2 = keys_of("codex-app-server-v2");
    let message = |moderation: Value| {
        json!({"method": "item/completed", "params": {"threadId": "t", "turnId": "r", "completedAtMs": 1,
            "contentTokenCount": 1, "item": {"type": "agentMessage", "id": "m", "text": "x",
            "moderation": moderation}}})
    };
    assert_eq!(
        v2.check(&message(
            json!({"moderated": true, "display": {"mode": "hoh_future"}})
        )),
        []
    );
    let v1 = keys_of("codex-app-server-v1");
    let mut old = message(Value::Null);
    old["params"]
        .as_object_mut()
        .expect("params")
        .remove("contentTokenCount");
    assert!(!v1.check(&old).is_empty());
}

const REREAD_CASES: [&str; 5] = [
    "tool_output_reread",
    "tool_output_reread_second_member",
    "tool_output_reread_duplicate_key",
    "tool_output_reread_refused",
    "tool_output_reread_changed_copy",
];

// C14 Red: pin both the required set and its actual family declaration.
#[test]
fn test_027_01_families_required_pins_the_reread_cases() {
    for (id, required) in families_required(Transport::AppServer) {
        let family = built().family(id).unwrap();
        for case in REREAD_CASES {
            let v2 = id == "codex-app-server-v2";
            assert_eq!(required.contains(&case), v2, "{id}: {case} required");
            assert_eq!(
                family.cases.iter().any(|s| s == case),
                v2,
                "{id}: {case} declared"
            );
        }
    }
}

// C13(a) Red: even an empty stdout_cases map is rejected by the old schema.
#[test]
fn test_027_01_tool_output_reread_cases_are_exact() {
    let id = "codex-app-server-v2";
    let family = built().family(id).unwrap();
    let mut raw: Value = serde_json::from_slice(resolve(&family.public_fixture).unwrap()).unwrap();
    raw.as_object_mut()
        .unwrap()
        .entry("stdout_cases")
        .or_insert(json!({}));
    let fixture: PublicFixture =
        serde_json::from_value(raw).expect("stdout_cases is a fixture map");
    assert_eq!(fixture.stdout_cases.len(), REREAD_CASES.len());
    let facts = SchemaFacts {
        hits: vec![id.to_owned()],
        closed: BTreeMap::from([(id.to_owned(), (Truth::Yes, "fixture".into()))]),
        ..Default::default()
    };
    let group = group_in(
        Ok(built()),
        Transport::AppServer,
        Some(&facts),
        "impl",
        "suite",
    );
    for name in REREAD_CASES {
        let item = group
            .iter()
            .find(|c| c.case == case_name(Transport::AppServer, id, name))
            .expect(name);
        assert_eq!(
            item.status,
            SuiteStatus::Pass,
            "{name}: {:?}",
            item.findings
        );
    }
    assert_eq!(
        summarize(&recorded(&group), Transport::AppServer).status,
        SuiteStatus::Pass
    );
    use crate::compat::{Agent, admission::testing};
    for version in ["codex-cli 0.174.0", "codex-cli 0.177.3"] {
        let mut cases = testing::core_cases();
        cases.extend(recorded(&group));
        let probed = testing::probed(Agent::Codex, Transport::AppServer, version);
        let admission = testing::admission(Agent::Codex, &probed, cases);
        let auth = admission.grant(Transport::AppServer);
        assert_eq!(auth.granted().unwrap().family_id, id, "{version}");
    }
    check_stdout_dispatch(family, &facts);
}

// C13 A-107 / R-502 New-interface additions, partner C13(a). Use the
// group's real load and dispatch path even for the negative cases.
fn check_stdout_dispatch(family: &Family, facts: &SchemaFacts) {
    let bytes = resolve(&family.public_fixture).unwrap();
    let raw: Value = serde_json::from_slice(bytes).unwrap();
    let name = REREAD_CASES[0];
    let inspect = |fixture: Value, want: Truth| {
        let data = serde_json::to_vec(&fixture).unwrap();
        let cases = family_cases(family, Some(facts), String::new(), Ok(&data));
        let case = cases
            .iter()
            .find(|c| c.case == case_name(family.transport, &family.id, name))
            .unwrap();
        assert_eq!(case.findings[0].truth, want, "{:?}", case.findings);
    };
    for at in ["case", "part", "frame"] {
        let mut bad = raw.clone();
        match at {
            "case" => bad["stdout_cases"][name]["unknown"] = json!(true),
            "part" => bad["stdout_cases"][name]["expected"][0]["unknown"] = json!(true),
            _ => bad["cases"]["message"]["expected"][0]["text_bytes"] = json!(10),
        }
        inspect(bad, Truth::Unknown);
    }
    let mut both = raw.clone();
    both["cases"][name] = raw["cases"]["message"].clone();
    assert!(load_fixture(family, &serde_json::to_vec(&both).unwrap()).is_err());
    inspect(both, Truth::Unknown);
    let mut neither = raw.clone();
    neither["stdout_cases"]
        .as_object_mut()
        .unwrap()
        .remove(name);
    inspect(neither, Truth::Unknown);
    let mut wrong = raw.clone();
    wrong["stdout_cases"][name]["expected"][0]["fields"]["received_offset"] = json!(999);
    inspect(wrong, Truth::No);

    let mut bad_keys = load_fixture(family, bytes).unwrap();
    bad_keys.stdout_cases.get_mut(name).unwrap().stdout[3] =
        bad_keys.stdout_cases[name].stdout[3].replace(r#""command":"#, r#""unknown":1,"command":"#);
    assert_eq!(
        reviewed_keys_case(&family_keys(family).unwrap(), &bad_keys).0,
        Truth::No
    );

    for other in &built().families {
        let fixture = fixture_of(other);
        if other.id != family.id {
            assert!(!other.reduced_output_reread);
            assert!(fixture.stdout_cases.is_empty());
            let probe = SchemaFacts {
                hits: vec![other.id.clone()],
                closed: BTreeMap::from([(other.id.clone(), (Truth::Yes, "fixture".into()))]),
                display: BTreeMap::from([(other.id.clone(), (Truth::Yes, "fixture".into()))]),
            };
            let cases = group_in(Ok(built()), other.transport, Some(&probe), "impl", "suite");
            assert_eq!(cases.len(), other.cases.len());
            assert_eq!(
                summarize(&recorded(&cases), other.transport).status,
                SuiteStatus::Pass,
                "{}",
                other.id
            );
        }
        println!(
            "{} {} required cases PASS (synthetic)",
            other.id,
            other.cases.len()
        );
    }
}

// C13m New-interface, partner C13(a). Mutating expected facts reuses only
// the observations (never an expectation). Mutated inputs always rerun.
#[test]
fn test_027_01_stdout_case_mutants_all_fail() {
    let family = built().family("codex-app-server-v2").unwrap();
    let fixture = fixture_of(family);
    type Edit = fn(&mut StdoutExpectedPart);
    let edits: &[(&str, Edit)] = &[
        ("native_stream", |p| p.fields.native_stream.push('x')),
        ("native_item_id", |p| p.fields.native_item_id.push('x')),
        ("part", |p| p.fields.part += 1),
        ("received_offset", |p| p.fields.received_offset += 1),
        ("block_key", |p| p.fields.block_key.push('x')),
        ("stream", |p| p.fields.stream.push('x')),
        ("first_offset", |p| p.fields.first_offset += 1),
        ("kind", |p| p.fields.kind = PublicKind::Message),
        ("speaker", |p| p.fields.speaker = Some("other".into())),
        ("name", |p| p.fields.name = Some("other".into())),
        ("text", |p| p.fields.text.push('x')),
        ("activity", |p| p.fields.activity = Some("other".into())),
        ("model", |p| p.fields.model = Some("other".into())),
        ("usage", |p| p.fields.usage = Some(PublicUsage::default())),
        ("redacted", |p| p.fields.redacted = !p.fields.redacted),
        ("complete", |p| p.fields.complete = !p.fields.complete),
        ("frame_kind", |p| p.fields.frame_kind = Some("other".into())),
        ("count", |p| p.fields.count = Some(999)),
        ("input_id", |p| p.fields.input_id = Some("other".into())),
        ("text_bytes", |p| p.text_bytes = Some(u64::MAX)),
        ("text_sha256", |p| p.text_sha256 = Some([0; 32])),
        ("withheld_bytes", |p| p.withheld_bytes = Some(u64::MAX)),
    ];
    let mut mutated = BTreeSet::new();
    for (name, case) in &fixture.stdout_cases {
        let observations = stdout_parts(family, case).unwrap();
        assert_eq!(compare_stdout(case, &observations).0, Truth::Yes, "{name}");
        let mut count = 0;
        for i in 0..case.expected.len() {
            for (field, edit) in edits {
                let mut wrong = case.clone();
                edit(&mut wrong.expected[i]);
                assert_eq!(
                    compare_stdout(&wrong, &observations).0,
                    Truth::No,
                    "{name} {i} {field}"
                );
                count += 1;
            }
            let mut short = case.clone();
            short.expected.remove(i);
            assert_eq!(
                compare_stdout(&short, &observations).0,
                Truth::No,
                "{name} drop {i}"
            );
            count += 1;
        }
        for i in 0..=case.stdout.len() {
            let mut extra = case.clone();
            extra.stdout.insert(i, r#"{"method":"hoh/mutant"}"#.into());
            assert_eq!(
                run_stdout_case(family, &extra).0,
                Truth::No,
                "{name} line {i}"
            );
            count += 1;
        }
        assert_eq!(
            count,
            (edits.len() + 1) * case.expected.len() + case.stdout.len() + 1
        );
        println!("{name}: {count} mutants rejected");
        mutated.insert(name.as_str());
    }
    assert_eq!(mutated, BTreeSet::from(REREAD_CASES));
    assert_frame_mutations();
}

/// T11S2D5-R-105 / C4: reviewed-keys guard covers every newly mapped context_used key and
/// rejects wrong types or unreviewed sibling keys inside the newly mapped objects.
#[test]
fn test_027_01_ctxuse_reviewed_keys_cover_newly_mapped_context_fields() {
    let codex_v2 = keys_of("codex-app-server-v2");
    let codex_bad_last = json!({
        "method": "thread/tokenUsage/updated",
        "params": {
            "threadId": "t",
            "turnId": "r",
            "tokenUsage": {
                "total": {"inputTokens": 10, "outputTokens": 2, "totalTokens": 12},
                "last": {"totalTokens": "not-an-integer"},
                "modelContextWindow": 258400
            }
        }
    });
    assert!(
        !codex_v2.check(&codex_bad_last).is_empty(),
        "codex-app-server-v2 must reject non-integer tokenUsage.last.totalTokens"
    );

    let claude = keys_of("claude-stream-json-v1");
    let claude_bad_usage = json!({
        "type": "assistant",
        "uuid": "u",
        "session_id": "s",
        "parent_tool_use_id": null,
        "message": {
            "id": "m",
            "model": "claude-opus-5-5",
            "content": [{"type": "text", "text": "ok"}],
            "usage": {"input_tokens": 2, "cache_creation_input_tokens": 10, "cache_read_input_tokens": 20, "x_unknown": 1}
        }
    });
    assert!(
        claude
            .check(&claude_bad_usage)
            .iter()
            .any(|f| matches!(f, keys::Finding::Unreviewed { key, .. } if key == "x_unknown")),
        "claude-stream-json-v1 must reject unreviewed key in assistant.message.usage"
    );

    let pi = keys_of("pi-rpc-v1");
    let pi_bad_stop = json!({
        "type": "message_end",
        "message": {
            "role": "assistant",
            "responseId": "r",
            "content": [],
            "model": "glm-5.4",
            "stopReason": 123,
            "usage": {"input": 1, "output": 1, "totalTokens": 2, "cost": {"total": 0.0}}
        }
    });
    assert!(
        !pi.check(&pi_bad_stop).is_empty(),
        "pi-rpc-v1 must reject non-string stopReason"
    );
}

/// CTXUSE-R-204, DC-CTXUSE Amendment 5 E2: the claude normaliser reads `system/init.session_id` to decide a public
/// value (`context_used`), so the init frame is reviewed key by key: its session is mapped as a string, a value of
/// another type is a finding and never a missing session, and a member no review knows is reported.
#[test]
fn test_027_01_ctxuse_e2_the_init_session_id_is_a_mapped_reviewed_key() {
    let claude = keys_of("claude-stream-json-v1");
    let init =
        json!({"type": "system", "subtype": "init", "uuid": "u", "session_id": "s", "cwd": "/w"});
    assert_eq!(claude.check(&init), []);
    let mut numeric = init.clone();
    numeric["session_id"] = json!(123);
    assert_eq!(
        claude.check(&numeric),
        [keys::Finding::Type {
            path: "system/init".into(),
            key: "session_id".into(),
            want: "string".into(),
            got: "integer".into()
        }]
    );
    let mut extra = init.clone();
    extra["x_future"] = json!(1);
    assert_eq!(
        claude.check(&extra),
        [keys::Finding::Unreviewed {
            path: "system/init".into(),
            key: "x_future".into()
        }]
    );
    // Only what is read is mapped: the model, the tools and the paths of an init stay reviewed_ignored.
    assert_eq!(
        claude
            .frame_spec_of(&init)
            .expect("a reviewed init")
            .mapped
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["session_id", "subtype", "type", "uuid"]
    );
    // Every init of the family's recordings is inside the review, and its session is checked in each.
    let family = built()
        .family("claude-stream-json-v1")
        .expect("claude-stream-json-v1");
    let mut recorded = 0;
    for (at, mut frame) in declared_frames(family) {
        if frame["type"] != "system" || frame["subtype"] != "init" {
            continue;
        }
        recorded += 1;
        assert_eq!(claude.check(&frame), [], "{at}");
        frame["session_id"] = json!(1);
        assert_eq!(claude.check(&frame).len(), 1, "{at}");
    }
    assert!(recorded > 0, "no recorded init");
    // The family's own fixture probes both, so the suite's reviewed_keys case fails for a table that stops checking
    // the init (every one before mapping it: the frame was listed as never projected).
    let fixture = fixture_of(family);
    let (truth, why) = reviewed_keys_case(&claude, &fixture);
    assert_eq!(truth, Truth::Yes, "{why}");
    let mut table: Value =
        serde_json::from_slice(resolve(&family.reviewed_keys).expect("keys")).expect("JSON");
    table["frames"]
        .as_object_mut()
        .expect("frames")
        .remove("system/init")
        .expect("the init spec");
    table["unprojected"]
        .as_array_mut()
        .expect("unprojected")
        .push(json!("system/init"));
    let unread = keys::Table::parse(&serde_json::to_vec(&table).expect("JSON")).expect("keys");
    let (truth, why) = reviewed_keys_case(&unread, &fixture);
    assert_eq!(truth, Truth::No, "{why}");
    assert!(why.contains("reject probe"), "{why}");
}

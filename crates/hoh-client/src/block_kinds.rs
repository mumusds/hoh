//! Which committed host events are public content blocks, and of which kind (REQ-012, M4-T05 S5a; lead ruling Q1).
//!
//! One pure function, [`classify`], is the only place the TUI decides that an event row is a block. Its rows are the
//! lead's table: message = `public.message`; tool = `public.tool_started` / `public.tool_completed` (one block id);
//! handoff = the kinds [`crate::focus::is_handoff_kind`] accepts; decision = `decision.*`; evidence =
//! `evidence.recorded`; task = `task.*` and `plan.imported`; diff = `candidate.frozen` naming its candidate (CR-060
//! decision 3, M4-T05 S5b-1). Every other kind is `None`: its row stays a notice with no block actions, never a guessed
//! kind. A test block is the second block of one check execution's `evidence.recorded` (`kind` `check`, CR-060
//! decision 1): [`test_block`], never guessed from a check id.

use crate::block_action::BlockKind;
use serde_json::Value;

/// The block kind of a committed event of `kind` with `payload`, or `None` when the event is not a public block.
///
/// The diff row reads `payload`: a `candidate.frozen` that names no candidate is no block.
pub fn classify(kind: &str, payload: &Value) -> Option<BlockKind> {
    match kind {
        "public.message" => Some(BlockKind::Message),
        "candidate.frozen" => payload["candidate_id"]
            .as_str()
            .filter(|c| !c.is_empty())
            .map(|_| BlockKind::Diff),
        "public.tool_started" | "public.tool_completed" => Some(BlockKind::Tool),
        "evidence.recorded" => Some(BlockKind::Evidence),
        "plan.imported" => Some(BlockKind::Task),
        _ if crate::focus::is_handoff_kind(kind) => Some(BlockKind::Handoff),
        _ if kind
            .strip_prefix("decision.")
            .is_some_and(|rest| !rest.is_empty()) =>
        {
            Some(BlockKind::Decision)
        }
        _ if kind
            .strip_prefix("task.")
            .is_some_and(|rest| !rest.is_empty()) =>
        {
            Some(BlockKind::Task)
        }
        _ => None,
    }
}

/// The stable identity of the block an event of `kind` belongs to: the payload's `block_id` when it carries one, a
/// task event's `entity:task:<task_id>`, a frozen candidate's `entity:diff:<candidate_id>` (CR-060 decision 3), else
/// the host's event rule `event:<project_id>:<seq>:0` (`hoh_core::persistence::timeline`).
pub fn block_identity(project_id: &str, seq: i64, kind: BlockKind, payload: &Value) -> String {
    let nonempty = |key: &str| payload[key].as_str().filter(|s| !s.is_empty());
    if let Some(block) = nonempty("block_id") {
        return block.to_owned();
    }
    if kind == BlockKind::Diff
        && let Some(candidate) = nonempty("candidate_id")
    {
        return format!("entity:diff:{candidate}");
    }
    if kind == BlockKind::Task
        && let Some(task) = nonempty("task_id")
    {
        return format!("entity:task:{task}");
    }
    format!("event:{project_id}:{seq}:0")
}

/// Every block an event of `kind` with `payload` gives, in its payload's order (M4-T05 S5a DC-T05S5A-FIX1 rule 6): a
/// task event that names no task but lists `tasks` (`plan.imported`) gives one `entity:task:<task_id>` per listed
/// task, the same block its later `task.*` events give; every other event gives its one [`block_identity`].
pub fn block_identities(
    project_id: &str,
    seq: i64,
    kind: BlockKind,
    payload: &Value,
) -> Vec<String> {
    let named = |key: &str| payload[key].as_str().is_some_and(|s| !s.is_empty());
    if kind == BlockKind::Task
        && !named("block_id")
        && !named("task_id")
        && let Some(tasks) = payload["tasks"].as_array()
    {
        let ids: Vec<String> = tasks
            .iter()
            .filter_map(|t| t["task_id"].as_str().filter(|id| !id.is_empty()))
            .map(|id| format!("entity:task:{id}"))
            .collect();
        if !ids.is_empty() {
            return ids;
        }
    }
    vec![block_identity(project_id, seq, kind, payload)]
}

/// The test block of one check execution's evidence (CR-060 decision 1): `entity:test:<evidence_id>` for an
/// `evidence.recorded` whose payload `kind` is exactly `check` and names its evidence. None for any other event: an
/// attempt verdict, a historical event without the kind, a check id alone.
pub fn test_block(kind: &str, payload: &Value) -> Option<String> {
    (kind == "evidence.recorded" && payload["kind"] == "check")
        .then(|| payload["evidence_id"].as_str())
        .flatten()
        .filter(|e| !e.is_empty())
        .map(|e| format!("entity:test:{e}"))
}

/// The observations of one check execution's evidence `payload` as `(TEST id, status)` (CR-060 decision 1): the failing
/// ones first, the passing ones last, each group in the payload's order.
pub fn observations(payload: &Value) -> Vec<(&str, &str)> {
    let mut all: Vec<(&str, &str)> = payload["observations"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|o| {
            let field = |key: &str| o[key].as_str().unwrap_or("无");
            (field("test_id"), field("status"))
        })
        .collect();
    all.sort_by_key(|(_, status)| match *status {
        "FAIL" => 0,
        "PASS" => 2,
        _ => 1,
    });
    all
}

/// Every block an event of `kind` with `payload` gives, with its kind, in its payload's order (M4-T05 S5b-1): its
/// [`block_identities`], then a check execution's [`test_block`].
pub fn blocks_of(
    project_id: &str,
    seq: i64,
    kind: &str,
    payload: &Value,
) -> Vec<(BlockKind, String)> {
    let mut blocks: Vec<(BlockKind, String)> = classify(kind, payload)
        .map(|block_kind| {
            block_identities(project_id, seq, block_kind, payload)
                .into_iter()
                .map(|id| (block_kind, id))
                .collect()
        })
        .unwrap_or_default();
    blocks.extend(test_block(kind, payload).map(|id| (BlockKind::Test, id)));
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn s5a_classify_maps_the_ruled_kinds_and_nothing_else() {
        let none = json!({});
        let rows: &[(&str, Option<BlockKind>)] = &[
            ("public.message", Some(BlockKind::Message)),
            ("public.tool_started", Some(BlockKind::Tool)),
            ("public.tool_completed", Some(BlockKind::Tool)),
            ("handoff.prepared", Some(BlockKind::Handoff)),
            ("handoff.delivered", Some(BlockKind::Handoff)),
            ("handoff.undelivered", Some(BlockKind::Handoff)),
            ("handoff.superseded", Some(BlockKind::Handoff)),
            ("session.start", Some(BlockKind::Handoff)),
            ("decision.applied", Some(BlockKind::Decision)),
            ("decision.rejected", Some(BlockKind::Decision)),
            ("evidence.recorded", Some(BlockKind::Evidence)),
            ("task.moved", Some(BlockKind::Task)),
            ("task.retry_scheduled", Some(BlockKind::Task)),
            ("plan.imported", Some(BlockKind::Task)),
            // Not blocks: a notice row, no guessed kind.
            ("public.gap", None),
            ("public.diagnostic", None),
            ("public.activity", None),
            ("public.usage", None),
            ("attempt.created", None),
            ("run.created", None),
            ("candidate.frozen", None),
            ("issue.opened", None),
            ("spec.changed", None),
            ("handoff", None),
            ("decision", None),
            ("tasks.moved", None),
            ("evidence.recorded.extra", None),
            ("public.message.part", None),
            ("", None),
            ("fixture.unknown", None),
        ];
        for (kind, want) in rows {
            assert_eq!(classify(kind, &none), *want, "kind {kind:?}");
        }
        // Every handoff kind Focus accepts is a handoff block: one list, not a second one here.
        for kind in ["handoff.prepared", "session.start", "handoff.superseded"] {
            assert!(crate::focus::is_handoff_kind(kind));
            assert_eq!(classify(kind, &none), Some(BlockKind::Handoff));
        }
        // An adapter diagnostic is not a public block, whatever it carries (lead ruling Q1).
        assert_eq!(classify("adapter.item", &json!({"fileChange": {}})), None);
    }

    #[test]
    fn s5a_block_identity_prefers_the_payload_block_then_the_task_then_the_event_rule() {
        let streamed = json!({"block_id": "blk-1", "task_id": "T1"});
        assert_eq!(
            block_identity("p1", 7, BlockKind::Message, &streamed),
            "blk-1"
        );
        let task = json!({"task_id": "T1"});
        assert_eq!(
            block_identity("p1", 8, BlockKind::Task, &task),
            "entity:task:T1"
        );
        // A task row with an empty block id still names its task; plan.imported gives one task block per task of its
        // payload (DC-T05S5A-FIX1 rule 6, S5A1-R-108: this assertion pinned one event block for the whole plan).
        let empty = json!({"block_id": "", "task_id": "T2"});
        assert_eq!(
            block_identity("p1", 9, BlockKind::Task, &empty),
            "entity:task:T2"
        );
        let plan = json!({"tasks": [{"task_id": "T1"}, {"task_id": "T2"}]});
        assert_eq!(
            block_identities("p1", 10, BlockKind::Task, &plan),
            ["entity:task:T1", "entity:task:T2"]
        );
        // Not a task kind: the task id of an evidence or decision payload is not its identity.
        assert_eq!(
            block_identity("p1", 11, BlockKind::Evidence, &task),
            "event:p1:11:0"
        );
        assert_eq!(
            block_identity("p1", 12, BlockKind::Decision, &json!({"block_id": null})),
            "event:p1:12:0"
        );
    }

    #[test]
    fn s5b1_classify_maps_candidate_frozen_to_diff_and_check_evidence_to_test() {
        // CR-060 decisions 1 and 3 (DC-T05-KINDS r4): a frozen candidate is its diff block, entity:diff:<candidate_id>,
        // whether its patch was stored, could not be stored (diff null and a reason) or is a historical event
        // without the field.
        let stored = json!({"candidate_id": "C1", "git_commit": "c1", "diff_base": "b0",
            "diff_stats": {"files_changed": 1, "insertions": 2, "deletions": 1},
            "artifacts": [{"artifact_id": "s:p", "sha256": "s", "path": "p", "bytes": 9, "mime": "text/x-diff",
                "kind": "candidate_diff", "name": "candidate.diff", "text_kind": "text"}]});
        let unavailable = json!({"candidate_id": "C2", "diff_base": null, "diff_stats": null, "artifacts": [],
            "diff": null, "diff_reason": "no_base"});
        let legacy = json!({"candidate_id": "C3", "git_commit": "c3"});
        for (seq, payload, id) in [
            (7, &stored, "entity:diff:C1"),
            (8, &unavailable, "entity:diff:C2"),
            (9, &legacy, "entity:diff:C3"),
        ] {
            assert_eq!(
                classify("candidate.frozen", payload),
                Some(BlockKind::Diff),
                "{payload}"
            );
            assert_eq!(
                blocks_of("p1", seq, "candidate.frozen", payload),
                [(BlockKind::Diff, id.to_owned())],
                "candidate.frozen -> Diff: {payload}"
            );
        }
        // A frozen event that names no candidate names no block (the S5a row of an empty payload stays a notice).
        assert_eq!(classify("candidate.frozen", &json!({})), None);
        assert!(blocks_of("p1", 10, "candidate.frozen", &json!({"candidate_id": ""})).is_empty());
        // One check execution's evidence gives two blocks: its evidence (execution.json) and its test output.
        let check = json!({"evidence_id": "E1", "record_id": "E1", "kind": "check", "check_id": "unit",
            "candidate_id": "C1"});
        assert_eq!(
            classify("evidence.recorded", &check),
            Some(BlockKind::Evidence)
        );
        assert_eq!(
            blocks_of("p1", 11, "evidence.recorded", &check),
            [
                (BlockKind::Evidence, "event:p1:11:0".to_owned()),
                (BlockKind::Test, "entity:test:E1".to_owned())
            ],
            "evidence.recorded kind=check -> Evidence and Test"
        );
        // Never guessed from the check id, empty observations or an empty output: an attempt-level verdict naming a
        // planned check, a historical event without the kind, and a check without an evidence id give the evidence
        // block only.
        for (seq, payload) in [
            (
                12,
                json!({"evidence_id": "E2", "kind": "attempt", "check_id": "independent-review",
                    "candidate_id": "C1", "observations": []}),
            ),
            (
                13,
                json!({"evidence_id": "E3", "check_id": "unit", "observations": [], "candidate_id": "C1"}),
            ),
            (14, json!({"kind": "check", "check_id": "unit"})),
            (
                15,
                json!({"evidence_id": "E5", "kind": "Check", "check_id": "unit"}),
            ),
        ] {
            assert_eq!(
                blocks_of("p1", seq, "evidence.recorded", &payload),
                [(BlockKind::Evidence, format!("event:p1:{seq}:0"))],
                "non-check evidence -> Evidence only: {payload}"
            );
        }
        // The other kinds keep their one identity.
        assert_eq!(
            blocks_of("p1", 16, "public.message", &json!({"block_id": "blk-1"})),
            [(BlockKind::Message, "blk-1".to_owned())]
        );
        assert_eq!(
            blocks_of(
                "p1",
                17,
                "plan.imported",
                &json!({"tasks": [{"task_id": "T1"}, {"task_id": "T2"}]})
            ),
            [
                (BlockKind::Task, "entity:task:T1".to_owned()),
                (BlockKind::Task, "entity:task:T2".to_owned())
            ]
        );
        assert!(blocks_of("p1", 18, "public.gap", &json!({})).is_empty());
    }
}

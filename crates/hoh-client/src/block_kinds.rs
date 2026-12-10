//! Which committed host events are public content blocks, and of which kind (REQ-012, M4-T05 S5a; lead ruling Q1).
//!
//! One pure function, [`classify`], is the only place the TUI decides that an event row is a block. Its rows are the
//! lead's table: message = `public.message`; tool = `public.tool_started` / `public.tool_completed` (one block id);
//! handoff = the kinds [`crate::focus::is_handoff_kind`] accepts; decision = `decision.*`; evidence =
//! `evidence.recorded`; task = `task.*` and `plan.imported`. Every other kind is `None`: its row stays a notice with no
//! block actions, never a guessed kind. `BlockKind::Diff` and `BlockKind::Test` have no producer chosen yet (design
//! note DC-T05-KINDS); their rows are added here, beside the others, when it is.

use crate::block_action::BlockKind;
use serde_json::Value;

/// The block kind of a committed event of `kind` with `payload`, or `None` when the event is not a public block.
///
/// `payload` is part of the signature because a row may need it (the diff and test rows of DC-T05-KINDS); none of the
/// current rows reads it.
pub fn classify(kind: &str, payload: &Value) -> Option<BlockKind> {
    let _ = payload;
    match kind {
        "public.message" => Some(BlockKind::Message),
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
/// task event's `entity:task:<task_id>`, else the host's event rule `event:<project_id>:<seq>:0`
/// (`hoh_core::persistence::timeline`).
pub fn block_identity(project_id: &str, seq: i64, kind: BlockKind, payload: &Value) -> String {
    let nonempty = |key: &str| payload[key].as_str().filter(|s| !s.is_empty());
    if let Some(block) = nonempty("block_id") {
        return block.to_owned();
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
}

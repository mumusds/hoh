//! The Workspace's decision rows (REQ-010 C2; CR-051 decisions 2-4). A pure read of committed
//! events: no host call, no terminal.
//!
//! - Rows: `decision.applied` and `decision.rejected` whose `kind` is one of the six decision
//!   kinds (REQ-035 decision 5), and a request still waiting for its answer, known by the
//!   `question.asked` that carries `commander_question_id` (its `question_id` is the decision id).
//!   One row per decision id.
//! - Basis: dispatch `note`, transition_task / transition_run `reason`, record_assumption /
//!   create_tasks / request_user_decision `basis`, from `payload.payload` of the decision event
//!   (or `question.asked.basis` while a request waits), with that event's seq and event_id.
//! - Effects: the committed facts of CR-051 §一, each with its own event's seq and event_id, linked
//!   by id only (never by adjacent seq, the same commit or a Task id that happens to match).
//! - Missing: no key is `unknown`. record_assumption and a rejected decision without a
//!   `supervisor.retrigger` show `unknown` with a factual note sourced to their own event. Nothing
//!   is invented and an unknown never counts as shown.

use super::icons::{Icon, IconSet};
use super::style::marked;
use serde_json::Value;
use std::collections::BTreeMap;

/// The six decision kinds (REQ-035 decision 5).
const KINDS: [&str; 6] = [
    "dispatch",
    "transition_task",
    "transition_run",
    "request_user_decision",
    "create_tasks",
    "record_assumption",
];

/// One committed event C2 reads, reduced to the keys it reads. Kept per seq by the fold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecisionFact {
    pub kind: String,
    pub event_id: String,
    pub payload: Value,
}

/// Where a shown basis or effect comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub seq: i64,
    pub event_id: String,
}

/// A text and its source event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sourced {
    pub text: String,
    pub source: Source,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// A request waiting for its answer.
    Pending,
    Applied,
    /// Rejected with its reason code.
    Rejected(String),
}

/// One decision as the Workspace shows it. `basis: None` and empty `effects` are `unknown`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecisionRow {
    pub decision_id: String,
    pub kind: String,
    pub status: Status,
    pub basis: Option<Sourced>,
    pub effects: Vec<Sourced>,
    /// Why the effects are unknown (record_assumption, a rejected decision), never an effect.
    pub note: Option<Sourced>,
}

/// The reduced fact of `kind` with `payload`, when C2 reads that event; `None` otherwise.
pub fn fact_of(kind: &str, event_id: &str, payload: &Value) -> Option<DecisionFact> {
    let keep = |keys: &[&str]| {
        let mut out = serde_json::Map::new();
        for key in keys {
            if let Some(value) = payload.get(*key) {
                out.insert((*key).to_owned(), value.clone());
            }
        }
        Value::Object(out)
    };
    let reduced = match kind {
        "decision.applied" | "decision.rejected"
            if payload["kind"].as_str().is_some_and(|k| KINDS.contains(&k)) =>
        {
            keep(&[
                "decision_id",
                "kind",
                "payload",
                "task",
                "attempt_id",
                "lease",
                "run",
                "reason_code",
            ])
        }
        "question.asked" if payload.get("commander_question_id").is_some() => {
            keep(&["question_id", "basis"])
        }
        "question.answered" => keep(&["question_id", "choice_id"]),
        "need_decision" if payload.get("decision_id").is_some() => keep(&["decision_id", "reason"]),
        "run.blocker_claimed" | "run.blocker_released"
            if payload["source"]
                .as_str()
                .is_some_and(|s| s.starts_with("commander:")) =>
        {
            keep(&["source", "reason"])
        }
        "plan.imported" if payload.get("decision_id").is_some() => {
            let tasks: Vec<Value> = payload["tasks"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|task| task["task_id"].as_str().map(Value::from))
                .collect();
            serde_json::json!({"decision_id": payload["decision_id"], "tasks": tasks})
        }
        "supervisor.retrigger" if payload.get("decision_id").is_some() => {
            keep(&["decision_id", "reason"])
        }
        _ => return None,
    };
    Some(DecisionFact {
        kind: kind.to_owned(),
        event_id: event_id.to_owned(),
        payload: reduced,
    })
}

/// The key of a kind's basis (CR-051 decision 3).
fn basis_key(kind: &str) -> &'static str {
    match kind {
        "dispatch" => "note",
        "transition_task" | "transition_run" => "reason",
        _ => "basis",
    }
}

fn text(value: &Value) -> String {
    value
        .as_str()
        .map(super::fold::visible)
        .unwrap_or_else(|| super::fold::visible(&value.to_string()))
}

/// [`rows_in`] with the auto icons, as the decision tests read them.
#[cfg(test)]
pub fn rows<'a>(facts: impl Iterator<Item = (i64, &'a DecisionFact)> + Clone) -> Vec<DecisionRow> {
    rows_in(facts, IconSet::Auto)
}

/// Every decision row, in the order its first event was committed; transitions drawn with the `icons` arrow.
pub fn rows_in<'a>(
    facts: impl Iterator<Item = (i64, &'a DecisionFact)> + Clone,
    icons: IconSet,
) -> Vec<DecisionRow> {
    let arrow = Icon::Arrow.glyph(icons);
    let mut rows: Vec<DecisionRow> = Vec::new();
    let mut at: BTreeMap<String, usize> = BTreeMap::new();
    // Pass 1: the rows, their status and basis.
    for (seq, fact) in facts.clone() {
        let source = Source {
            seq,
            event_id: fact.event_id.clone(),
        };
        let p = &fact.payload;
        let (id, kind) = match fact.kind.as_str() {
            "decision.applied" | "decision.rejected" => (
                p["decision_id"].as_str().unwrap_or_default().to_owned(),
                p["kind"].as_str().unwrap_or_default().to_owned(),
            ),
            "question.asked" => (
                p["question_id"].as_str().unwrap_or_default().to_owned(),
                "request_user_decision".to_owned(),
            ),
            _ => continue,
        };
        if id.is_empty() {
            continue;
        }
        let index = *at.entry(id.clone()).or_insert_with(|| {
            rows.push(DecisionRow {
                decision_id: id.clone(),
                kind: kind.clone(),
                status: Status::Pending,
                basis: None,
                effects: Vec::new(),
                note: None,
            });
            rows.len() - 1
        });
        let row = &mut rows[index];
        match fact.kind.as_str() {
            "question.asked" => {
                if row.status == Status::Pending {
                    row.basis = p["basis"].as_str().map(|basis| Sourced {
                        text: super::fold::visible(basis),
                        source: source.clone(),
                    });
                }
            }
            "decision.applied" => {
                row.status = Status::Applied;
                row.basis = p["payload"][basis_key(&kind)]
                    .as_str()
                    .map(|basis| Sourced {
                        text: super::fold::visible(basis),
                        source: source.clone(),
                    });
                if kind == "record_assumption" {
                    row.note = Some(Sourced {
                        text: "只记录假设，未改 Task/Run/计划".to_owned(),
                        source: source.clone(),
                    });
                }
            }
            _ => {
                let code = p["reason_code"].as_str().unwrap_or("无").to_owned();
                row.basis = p["payload"][basis_key(&kind)]
                    .as_str()
                    .map(|basis| Sourced {
                        text: super::fold::visible(basis),
                        source: source.clone(),
                    });
                row.note = Some(Sourced {
                    text: format!("未应用：{}", super::fold::visible(&code)),
                    source: source.clone(),
                });
                row.status = Status::Rejected(code);
            }
        }
    }
    // Pass 2: the effects, each by the id its event names.
    for (seq, fact) in facts {
        let source = Source {
            seq,
            event_id: fact.event_id.clone(),
        };
        let p = &fact.payload;
        let mut add = |id: &str, effect: String| {
            if let Some(index) = at.get(id) {
                rows[*index].effects.push(Sourced {
                    text: effect,
                    source: source.clone(),
                });
            }
        };
        match fact.kind.as_str() {
            "decision.applied" => {
                let id = p["decision_id"].as_str().unwrap_or_default();
                if let Some(task) = p["task"].as_object() {
                    add(
                        id,
                        format!(
                            "Task {} {}{arrow}{}",
                            text(&task["task_id"]),
                            marked(&text(&task["from"])),
                            marked(&text(&task["to"]))
                        ),
                    );
                }
                if let Some(attempt) = p["attempt_id"].as_str() {
                    add(id, format!("Attempt {}", super::fold::visible(attempt)));
                }
                if let Some(lease) = p["lease"].as_object() {
                    add(
                        id,
                        format!(
                            "租约 {} epoch {}",
                            text(&lease["kind"]),
                            text(&lease["epoch"])
                        ),
                    );
                }
                if let Some(run) = p["run"].as_object() {
                    add(
                        id,
                        format!(
                            "Run {}{arrow}{}",
                            marked(&text(&run["from"])),
                            marked(&text(&run["to"]))
                        ),
                    );
                }
            }
            "plan.imported" => {
                let tasks: Vec<String> = p["tasks"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(text)
                    .collect();
                add(
                    p["decision_id"].as_str().unwrap_or_default(),
                    format!("导入 Task {}", tasks.join(", ")),
                );
            }
            "question.asked" => add(
                p["question_id"].as_str().unwrap_or_default(),
                "问题已公开 question.asked".to_owned(),
            ),
            "question.answered" => add(
                p["question_id"].as_str().unwrap_or_default(),
                format!("已答复 {}", text(&p["choice_id"])),
            ),
            "need_decision" => add(
                p["decision_id"].as_str().unwrap_or_default(),
                format!("need_decision {}", text(&p["reason"])),
            ),
            "run.blocker_claimed" | "run.blocker_released" => {
                let id = p["source"]
                    .as_str()
                    .and_then(|s| s.strip_prefix("commander:"))
                    .unwrap_or_default();
                let verb = if fact.kind == "run.blocker_claimed" {
                    "阻塞"
                } else {
                    "释放"
                };
                add(id, format!("{verb} {}", text(&p["reason"])));
            }
            "supervisor.retrigger" => add(
                p["decision_id"].as_str().unwrap_or_default(),
                format!("重新唤醒该轮 supervisor.retrigger {}", text(&p["reason"])),
            ),
            _ => {}
        }
    }
    // A rejected decision with its retrigger has that effect: no unknown, no note.
    for row in &mut rows {
        if matches!(row.status, Status::Rejected(_)) && !row.effects.is_empty() {
            row.note = None;
        }
    }
    rows
}

/// The Workspace lines of `row`: its head, its basis and its effects, each with its source, or
/// `unknown`.
/// [`lines_in`] with the auto icons, as the decision tests read them.
#[cfg(test)]
pub fn lines(row: &DecisionRow) -> Vec<String> {
    lines_in(row, IconSet::Auto)
}

/// The Workspace lines of `row` with the `icons` separator.
pub fn lines_in(row: &DecisionRow, icons: IconSet) -> Vec<String> {
    let dot = Icon::Dot.glyph(icons);
    let status = match &row.status {
        Status::Pending => "待答复".to_owned(),
        Status::Applied => "已应用".to_owned(),
        Status::Rejected(code) => format!("未应用 {}", super::fold::visible(code)),
    };
    let cite = |s: &Source| format!("[#{} {}]", s.seq, super::fold::visible(&s.event_id));
    let mut out = vec![format!(
        "决策 {} {dot} {} {dot} {status}",
        super::fold::visible(&row.decision_id),
        row.kind
    )];
    out.push(match &row.basis {
        Some(basis) => format!("  依据 {} {}", basis.text, cite(&basis.source)),
        None => "  依据 unknown".to_owned(),
    });
    if row.effects.is_empty() {
        out.push(match &row.note {
            Some(note) => format!("  影响 unknown（{} {}）", note.text, cite(&note.source)),
            None => "  影响 unknown".to_owned(),
        });
    } else {
        for effect in &row.effects {
            out.push(format!("  影响 {} {}", effect.text, cite(&effect.source)));
        }
    }
    out
}

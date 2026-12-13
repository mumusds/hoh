//! DC-T10-CLIENT-R2 B1-B3. Drive App's two admissions, not the formatter in isolation.
use super::*;
use crate::block_action::MAX_CACHED_BODY_BYTES;
use hoh_core::kinds::ProducedEventKind;
use std::collections::BTreeSet;

const MARKER: &str = "…[摘要过长，仅显示前段]";

#[derive(Clone, Copy, Debug)]
struct Case {
    kind: &'static str,
    field: &'static str,
}

impl Case {
    fn event(self, value: String) -> Value {
        let Self { kind, field } = self;
        let mut p = match field {
            "tracking.attempt_id" | "tracking.reason" => {
                json!({"attempt_id":"a","tracking":"proc"})
            }
            "holders.attempt_id" | "holders.comm" | "holders.reason" => {
                json!({"attempt_id":"a","holders":[{"pid":17}]})
            }
            "tasks.task_id" | "tasks.title" | "tasks.state" => json!({"tasks":[{"task_id":"T"}]}),
            "from" => json!({"to":"ok"}),
            "assistant.role" => json!({"speaker":"assistant", "text":"hi"}),
            "user.text" => json!({"speaker":"user"}),
            _ => json!({}),
        };
        let (scope, name) = field.split_once('.').unwrap_or(("", field));
        let parent = match scope {
            "tasks" | "holders" if name != "attempt_id" => &mut p[scope][0],
            _ => &mut p,
        };
        parent[name] = Value::String(value);
        let mut ev = json!({"seq":1,"run_id":"R","project_id":"P","kind":kind});
        ev["payload"] = p;
        ev
    }
}

// The generic holders branch accepts holders on any kind whose earlier
// match did not produce detail. Empty task/candidate detail falls through.
fn cases() -> Vec<Case> {
    let mut rows = Vec::new();
    for k in ProducedEventKind::ALL {
        let kind = k.as_str();
        let mut add = |fields: &[&'static str]| {
            rows.extend(fields.iter().map(|&field| Case { kind, field }));
        };
        if kind == "public.message" {
            add(&["assistant.role", "text", "user.text", "block_id"]);
            continue;
        }
        add(&["summary"]);
        if matches!(kind, "attempt.created" | "attempt.moved") {
            add(&["attempt_id", "task_id", "from", "to", "state"]);
            continue;
        }
        if kind == "plan.imported" {
            add(&["tasks.task_id", "tasks.title", "tasks.state"]);
            continue;
        }
        add(&["holders.attempt_id", "holders.reason", "holders.comm"]);
        if kind.starts_with("candidate.") {
            add(&["candidate_id", "git_commit", "from", "to", "state"]);
        } else if kind.starts_with("task.") {
            add(&["task_id", "from", "to", "state"]);
        } else {
            match kind {
                "public.activity" => add(&["activity", "role"]),
                "attempt.tracking" => add(&["tracking.attempt_id", "tracking.reason"]),
                "input.applied" => add(&["answer"]),
                "input.rejected" => add(&["reason"]),
                "run.mode_change_pending" => add(&["to"]),
                _ => {}
            }
        }
    }
    rows
}

fn install(a: &mut App, ev: &Value, history: bool) {
    if history {
        a.history_page(std::slice::from_ref(ev));
    } else {
        a.event(ev);
    }
}

fn stored(a: &App) -> usize {
    a.messages.iter().map(|r| r.text.capacity()).sum::<usize>()
        + a.run
            .as_ref()
            .unwrap()
            .folded
            .seqs
            .values()
            .map(|v| v.text.capacity())
            .sum::<usize>()
}

#[test]
fn t10tx_exact_reservation_includes_every_stored_row() -> R {
    for history in [false, true] {
        for ev in [
            json!({"kind":"public.activity","seq":1,"run_id":"R","payload":{"activity":"x".repeat(900)}}),
            json!({"kind":"plan.imported","seq":1,"run_id":"R","payload":{"tasks":[{"task_id":"1","title":"界"},{"task_id":"2","title":"Q"}]}}),
            json!({"kind":"input.rejected","seq":1,"run_id":"R","payload":{"reason":"R"}}),
            message(1, "tiny"),
        ] {
            let (_dir, mut a) = app()?;
            install(&mut a, &ev, history);
            assert_eq!(
                a.transcript.reserved_text,
                stored(&a),
                "history={history} kind={}",
                ev["kind"]
            );
            assert!(a.messages.iter().all(|r| r.text.len() == r.text.capacity()));
            if ev["kind"] == "plan.imported" {
                assert_eq!(a.messages.len(), 3);
            }
        }
    }
    Ok(())
}

fn oversized(case: Case, root: &std::path::Path) {
    // The 512-byte prefix ends inside a multi-byte code point.
    let ev = case.event(format!(
        "{}界{}",
        "x".repeat(511),
        "z".repeat(MAX_CACHED_BODY_BYTES)
    ));
    for history in [false, true] {
        let mut a = App::new("test".into(), History::load(root)).with_global_root(None);
        a.attach("R", "RUNNING");
        install(&mut a, &ev, history);
        let peak = a.transcript_high_water().1;
        assert!(
            peak <= MAX_CACHED_BODY_BYTES,
            "{case:?} history={history} peak={peak}"
        );
        assert!(
            a.notices().iter().any(|s| s.contains(MARKER)),
            "missing marker {case:?} history={history}"
        );
        assert_eq!(
            stored(&a),
            a.transcript.reserved_text,
            "{case:?} history={history}"
        );
        assert!(stored(&a) + a.blocks.held().bytes <= peak);
        a.event(&message(2, "later"));
        assert!(
            a.run.as_ref().unwrap().folded.seqs.contains_key(&2),
            "{case:?} history={history}"
        );
        assert!(a.transcript_high_water().1 <= MAX_CACHED_BODY_BYTES);
    }
}

#[test]
fn t10tx_all_known_row_fields_bounded_live_and_history() -> R {
    let (dir, _) = app()?;
    let rows = cases();
    println!(
        "kinds={} kind/field pairs={} paths=2",
        ProducedEventKind::ALL.len(),
        rows.len()
    );
    for case in rows {
        oversized(case, dir.path());
    }
    Ok(())
}

#[test]
fn t10tx_grok_public_activity_activity() -> R {
    let (dir, _) = app()?;
    oversized(
        Case {
            kind: "public.activity",
            field: "activity",
        },
        dir.path(),
    );
    Ok(())
}
#[test]
fn t10tx_grok_holders_reason() -> R {
    let (dir, _) = app()?;
    oversized(
        Case {
            kind: "runner.unreaped",
            field: "holders.reason",
        },
        dir.path(),
    );
    Ok(())
}
#[test]
fn t10tx_grok_attempt_tracking_reason() -> R {
    let (dir, _) = app()?;
    oversized(
        Case {
            kind: "attempt.tracking",
            field: "tracking.reason",
        },
        dir.path(),
    );
    Ok(())
}
#[test]
fn t10tx_grok_plan_imported_task_id() -> R {
    let (dir, _) = app()?;
    oversized(
        Case {
            kind: "plan.imported",
            field: "tasks.task_id",
        },
        dir.path(),
    );
    Ok(())
}

#[test]
fn t10tx_row_field_enumeration_covers_builder_sites() -> R {
    let rows = cases();
    let kinds: BTreeSet<_> = rows.iter().map(|c| c.kind).collect();
    assert_eq!(kinds.len(), ProducedEventKind::ALL.len());
    // Force an explicit coverage review on registry growth, including
    // kinds matched only by the generic summary/holders branches.
    assert_eq!(kinds.len(), 275);
    let fields: BTreeSet<_> = rows
        .iter()
        .map(|c| c.field.rsplit('.').next().unwrap())
        .collect();
    let app_src = include_str!("../../app.rs");
    let text_src = include_str!("../../fold/event_text.rs");
    let section = |src: &'static str, begin: &str, end: &str| {
        src.split_once(begin).unwrap().1.split_once(end).unwrap().0
    };
    // Check literal payload accesses at the construction sites, including
    // nested plan tasks and holder records. Selectors/metadata aren't text.
    let mut keys = BTreeSet::new();
    for body in [
        section(app_src, "fn activity_detail(", "enum View"),
        section(app_src, "fn holders_line(", "\n}"),
        section(
            app_src,
            "pub fn event(&mut self, event:",
            "self.finish_event(",
        ),
        text_src,
    ] {
        for key in body
            .split("[\"")
            .skip(1)
            .filter_map(|s| s.split_once("\"]").map(|(k, _)| k))
        {
            if !matches!(
                key,
                "kind"
                    | "payload"
                    | "seq"
                    | "project_id"
                    | "run_id"
                    | "event_id"
                    | "tracking"
                    | "holders"
                    | "pid"
                    | "more"
                    | "tasks"
                    | "role_epoch"
                    | "speaker"
                    | "command_id"
                    | "input_id"
                    | "question_id"
                    | "session_id"
                    | "message"
                    | "body"
            ) {
                keys.insert(key);
            }
        }
    }
    assert_eq!(keys, fields, "uncovered row source");
    let (dir, _) = app()?;
    for case in rows {
        let ev = case.event("SENTINEL".into());
        for history in [false, true] {
            let mut a = App::new("test".into(), History::load(dir.path())).with_global_root(None);
            a.attach("R", "RUNNING");
            install(&mut a, &ev, history);
            // Short summaries remain in the folded view. Only oversize
            // summaries display the projection by reference.
            if case.field == "summary" {
                assert_eq!(a.run.as_ref().unwrap().folded.seqs[&1].text, "SENTINEL");
            } else {
                assert!(
                    a.notices().iter().any(|s| s.contains("SENTINEL")),
                    "unreached {case:?} history={history}"
                );
            }
        }
    }
    Ok(())
}

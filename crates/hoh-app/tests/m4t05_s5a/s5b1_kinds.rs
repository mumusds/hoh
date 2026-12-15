//! M4-T05 S5b-1: the eight block kinds in the real terminal (REQ-012; plan section 5.2, slice S5b-1).
//!
//! The S5a fixture's host and Run (A1's message and tool result, candidate C1 frozen from the checkout, C1's `unit`
//! check evidence) with three more committed facts of the products' own payloads: a plan import, an applied decision
//! and a prepared handoff. One block of each of the eight kinds is reached by Up/Down and opened by Enter, selected by
//! a click, expanded by a double click and scrolled over by the wheel. The oracle is the client's debug draft record
//! and the screen; nothing is posted. The `s5b1_*` name carries no TEST id (lead NAMES ruling).
//!
//! The plan names `tests/m4t05_s5b/mod.rs`; `tests/m4t05_s5b.rs` is already the S5b-P target (a `mod m4t05_s5b;` in
//! `tui_pty.rs` would name two files, and the static scan refuses `#[path]`), so the case is a child of `m4t05_s5a`,
//! whose fixture it reuses.

use super::*;
use hoh_core::kinds::ProducedEventKind;

/// One wheel step (`down`: away from the start) at the 0-based cell (`column`, `row`), as SGR 1006 reports it.
fn wheel_at(column: usize, row: usize, down: bool) -> Vec<u8> {
    let (x, y) = (column + 1, row + 1);
    let button = if down { 65 } else { 64 };
    format!("\x1b[<{button};{x};{y}M").into_bytes()
}

/// The first screen line containing `needle`.
fn line_of(screen: &str, needle: &str) -> Option<usize> {
    screen.lines().position(|l| l.contains(needle))
}

/// The plan import, the decision and the handoff of R1, each a product payload committed through the Store's writer.
fn seed_more(fixture: &Fixture) -> R<(i64, i64)> {
    let r1 = fixture.r1()?;
    let host = fixture.host()?;
    let assumption =
        hoh_core::protocol::encode(&hoh_core::protocol::DecisionPayload::RecordAssumption {
            statement: "s5b1".into(),
            basis: "PTY".into(),
        })?;
    shared(fixture.runtime.block_on(async {
        f13::commit_event(
            host,
            "s5b1-plan",
            Some(&r1),
            ProducedEventKind::PlanImported,
            json!({"run_id": r1, "tasks": [{"task_id": "T1", "title": "计划任务", "state": "LEASED",
                "role": "developer", "writer": true}]}),
        )
        .await?;
        let decision = f13::commit_event(
            host,
            "s5b1-dec/applied",
            Some(&r1),
            ProducedEventKind::DecisionApplied,
            hoh_core::persistence::decision_applied_payload(
                "s5b1-dec",
                "record_assumption",
                &assumption,
                None,
                &hoh_core::time::now_rfc3339(),
            ),
        )
        .await?;
        let handoff = f13::commit_event(
            host,
            "s5b1-handoff/prepared",
            Some(&r1),
            ProducedEventKind::HandoffPrepared,
            json!({"run_id": r1, "role": "developer", "role_epoch": 2,
                "from": {"role_epoch": 1, "session_id": "S1"}, "to": {"role_epoch": 2, "session_id": null},
                "message_id": "m-s5b1"}),
        )
        .await?;
        Ok((decision, handoff))
    }))
}

/// A second candidate whose patch and whose check's stdout.log are both longer than an open block's window (S5B12-R-110):
/// a source of 200 new lines over the HEAD at A1's start (the diff's base), and the check `long`, which prints 200
/// lines. The candidate and its evidence.
fn seed_long(fixture: &Fixture) -> R<(String, String)> {
    const LINES: usize = 200;
    let plan_path = fixture.root().join("tests/check-plan.json");
    let mut plan: Value = serde_json::from_slice(&std::fs::read(&plan_path)?)?;
    plan["checks"]["long"] = f13::check(&format!(
        "i=1; while [ $i -le {LINES} ]; do echo \"stdout line $i\"; i=$((i + 1)); done; \
         printf '%s\\n' '{}' > \"$HOH_EVIDENCE_DIR/test-results.jsonl\"",
        f13::result_line("TEST-901-01", "PASS")
    ));
    std::fs::write(
        &plan_path,
        format!("{}\n", serde_json::to_string_pretty(&plan)?),
    )?;
    let (host, r1) = (fixture.host()?, fixture.r1()?);
    let head = shared(fixture.project.git(&["rev-parse", "HEAD"]))?;
    shared(fixture.runtime.block_on(f13::commit_event(
        host,
        "A1/workspace_start",
        Some(&r1),
        ProducedEventKind::AttemptWorkspaceStart,
        json!({"attempt_id": "A1", "head": head.trim()}),
    )))?;
    let source: String = (1..=LINES)
        .map(|i| format!("pub const LINE_{i}: usize = {i};\n"))
        .collect();
    std::fs::write(fixture.root().join("src/lib.rs"), source)?;
    shared(fixture.project.commit_tree("long source"))?;
    let candidate = shared(fixture.runtime.block_on(fixture.project.freeze(host, &r1)))?;
    let (evidence, outcome, why) = shared(
        fixture
            .runtime
            .block_on(fixture.project.check(host, &candidate, "long", "A-rev")),
    )?;
    assert_eq!(outcome, "PASS", "{why}");
    Ok((candidate, evidence))
}

/// Each wheel notch scrolls the open body of the selected block `id` (S5B12-R-110): its place in the body and the
/// lines on screen change with every notch, the same notches back return to the start, and nothing else moves (the
/// selection, the layers, the draft with its cursor, the Workspace's own anchor).
fn wheel_scrolls(tui: &mut Tui, name: &str, id: &str, needle: &str) -> R {
    let end = Instant::now() + LOAD;
    while tui.record()?["block_load"] != "loaded" {
        if Instant::now() > end {
            return Err(format!("{name}: its body did not load: {}", tui.screen()?).into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    tui.fence()?;
    let start = tui.kept()?;
    let mut seen = vec![(start.offset, tui.screen()?)];
    for down in [true, true, false, false] {
        let y = line_of(&tui.screen()?, needle).ok_or_else(|| format!("{name}: its row"))?;
        tui.key(&wheel_at(8, y, down))?;
        let now = tui.kept()?;
        assert_eq!(now.block, *id, "{name}: the wheel keeps the block");
        assert_eq!(
            now.editor(),
            start.editor(),
            "{name}: the wheel edits nothing"
        );
        assert_eq!(
            tui.layers()?,
            ["expand"],
            "{name}: the wheel runs no action"
        );
        let (offset, screen) = seen.last().ok_or("a place")?.clone();
        let shown = tui.screen()?;
        assert!(
            if down {
                now.offset > offset
            } else {
                now.offset < offset
            },
            "{name}: a notch (down={down}) leaves the body at {offset} -> {}:\n{shown}",
            now.offset
        );
        assert_ne!(
            shown, screen,
            "{name}: a notch (down={down}) shows the same lines"
        );
        seen.push((now.offset, shown));
    }
    assert_eq!(seen[4].0, seen[0].0, "{name}: back at the start");
    Ok(())
}

/// TEST-012-01's eight-kind matrix (S5b-1; plan mutant M-S5B1-4, a kind missing from the click or key routing): for a
/// message, tool, diff, test, evidence, task, decision and handoff block in turn, Up/Down select it and Enter opens it
/// (one layer, its own header) and Esc returns; from another block a click selects it and keeps it folded, a double
/// click expands it exactly once, and the wheel over its row leaves its identity and its layers. The diff and the test
/// block have bodies longer than their window, and each wheel notch scrolls them ([`wheel_scrolls`]). The draft, its
/// cursor and the Workspace's own anchor never change and nothing is posted (no tool or test is run).
#[test]
fn s5b1_eight_kinds_mouse_click_double_click_wheel_and_keys_in_pty() -> R {
    let fixture = Fixture::new("mouse = true\n")?;
    let (decision_seq, handoff_seq) = seed_more(&fixture)?;
    // Last: the expansion of its check, the tallest one, has its own row and header on screen.
    let (long_candidate, long_evidence) = seed_long(&fixture)?;
    let (message, message_seq) = fixture.block_of("public.message")?;
    let (tool, tool_seq) = fixture.block_of("public.tool_completed")?;
    let (evidence, evidence_seq) = fixture.block_of("evidence.recorded")?;
    let frozen_seq = fixture
        .events()?
        .iter()
        .rev()
        .find(|e| e.kind == "candidate.frozen")
        .ok_or("candidate.frozen")?
        .seq;
    let project = fixture
        .events()?
        .first()
        .ok_or("an event")?
        .project_id
        .clone();
    let kinds: Vec<(&str, String, String)> = vec![
        ("message", message, format!("#{message_seq} public.message")),
        ("tool", tool, format!("#{tool_seq} public.tool_completed")),
        (
            "diff",
            format!("entity:diff:{long_candidate}"),
            format!("#{frozen_seq} candidate.frozen"),
        ),
        (
            "test",
            format!("entity:test:{long_evidence}"),
            format!("测试 {long_evidence}"),
        ),
        (
            "evidence",
            evidence,
            format!("#{evidence_seq} evidence.recorded"),
        ),
        ("task", "entity:task:T1".to_owned(), "任务 T1".to_owned()),
        (
            "decision",
            format!("event:{project}:{decision_seq}:0"),
            format!("#{decision_seq} decision.applied"),
        ),
        (
            "handoff",
            format!("event:{project}:{handoff_seq}:0"),
            format!("#{handoff_seq} handoff.prepared"),
        ),
    ];
    let before = fixture.host()?.commands_posted();
    let mut tui = fixture.open("eight")?;
    let kept = tui.draft_and_list()?;
    let editor = kept.editor();
    tui.screen_until("the handoff row", |s| {
        s.contains(&format!("#{handoff_seq} handoff.prepared"))
    })?;
    for (name, id, needle) in &kinds {
        // Keys: Up/Down reach the block, Enter opens it, Esc returns.
        tui.select(id)?;
        tui.key(b"\r")?;
        assert_eq!(tui.layers()?, ["expand"], "{name}: Enter opens one layer");
        let header = format!("展开 {name} {id}");
        tui.screen_until(&format!("{name}: its expansion"), |s| s.contains(&header))?;
        tui.esc(0)?;
        assert_eq!(tui.kept()?.block, *id, "{name}: Esc keeps the selection");
        // Mouse: another block selected first, then a click on this one's row.
        tui.key(DOWN)?;
        if tui.kept()?.block == *id {
            tui.key(UP)?;
        }
        assert_ne!(tui.kept()?.block, *id, "{name}: another block is selected");
        let screen = tui.screen_until(&format!("{name}: its row"), |s| {
            line_of(s, needle).is_some()
        })?;
        let y = line_of(&screen, needle).ok_or("row")?;
        tui.key(&click_at(8, y))?;
        assert_eq!(tui.kept()?.block, *id, "{name}: a click selects it");
        assert!(tui.layers()?.is_empty(), "{name}: a click keeps it folded");
        tui.key(&[click_at(8, y), click_at(8, y)].concat())?;
        assert_eq!(tui.kept()?.block, *id, "{name}: a double click keeps it");
        assert_eq!(tui.layers()?, ["expand"], "{name}: and expands it once");
        tui.screen_until(&format!("{name}: the double click's expansion"), |s| {
            s.contains(&header)
        })?;
        let screen = tui.screen()?;
        let y = line_of(&screen, needle).ok_or("row after the expansion")?;
        tui.key(&wheel_at(8, y, true))?;
        tui.key(&wheel_at(8, y, false))?;
        assert_eq!(tui.kept()?.block, *id, "{name}: the wheel keeps the block");
        assert_eq!(
            tui.layers()?,
            ["expand"],
            "{name}: the wheel runs no action"
        );
        if matches!(*name, "diff" | "test") {
            wheel_scrolls(&mut tui, name, id, needle)?;
        }
        tui.esc(0)?;
        assert_eq!(
            tui.kept()?.editor(),
            editor,
            "{name}: the editor is untouched"
        );
    }
    assert_eq!(
        fixture.host()?.commands_posted(),
        before,
        "nothing is posted: no tool or test runs"
    );
    no_osc_or_dcs(&tui.pty.output());
    assert_eq!(tui.detach()?, Some(0));
    Ok(())
}

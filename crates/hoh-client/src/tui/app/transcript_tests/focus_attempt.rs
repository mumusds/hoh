//! FLAKE-129, AC-011-02: the attempt of a Focus that is pinned while the events here and the snapshot are not at the same
//! point.
use super::*;

/// The host's lifecycle events say an attempt's task and nothing of its binding.
fn moved(seq: i64, attempt: &str, to: &str) -> Value {
    json!({"seq":seq,"run_id":"R","project_id":"P","kind":"attempt.moved","event_id":format!("E{seq}"),
        "payload":{"attempt_id":attempt,"task_id":format!("T{attempt}"),"to":to}})
}

/// An event that says the whole binding of its attempt.
fn said(seq: i64, attempt: &str, epoch: i64, session: &str) -> Value {
    json!({"seq":seq,"run_id":"R","project_id":"P","kind":"public.message","event_id":format!("E{seq}"),
        "payload":{"text":"body","block_id":format!("b{seq}"),"speaker":"assistant","attempt_id":attempt,
            "task_id":format!("T{attempt}"),"role":"developer","role_epoch":epoch,"session_id":session}})
}

/// A1 on epoch 1 with S1; A2, then A3 on epoch 2 with S2 again.
fn history() -> Vec<Value> {
    vec![
        moved(2, "A1", "RUNNING"),
        said(3, "A1", 1, "S1"),
        moved(4, "A1", "SETTLED"),
        moved(12, "A2", "RUNNING"),
        said(13, "A2", 2, "S2"),
        moved(16, "A2", "SETTLED"),
        moved(18, "A3", "RUNNING"),
        said(19, "A3", 2, "S2"),
        moved(26, "A3", "SETTLED"),
    ]
}

/// The snapshot at `h` with the developer on (epoch, session) and the attempts (epoch, id) that run.
fn developer(h: i64, epoch: i64, session: &str, runs: &[(i64, &str)]) -> Value {
    let active: &[&str] = if runs.is_empty() { &[] } else { &["developer"] };
    let runs: Vec<_> = runs
        .iter()
        .map(|(epoch, id)| json!({"role":"developer","role_epoch":epoch,"attempt_id":id}))
        .collect();
    json!({"run_id":"R","state":"RUNNING","watermark":h,"projection":{"mode":"AUTO","active_roles":active,
        "active_attempts":runs,"ui":{},
        "team":[{"agent":"codex","role":"developer","role_epoch":epoch,"session_id":session}]}})
}

/// The plan, the events up to `last` and `snapshot`; then the Focus is pinned on its member.
fn pinned(rows: &[Value], last: i64, snapshot: &Value) -> R<(tempfile::TempDir, App)> {
    let (dir, mut app) = app()?;
    app.install_window(window(0, Vec::new()));
    let tasks: Vec<_> = ["A1", "A2", "A3"]
        .iter()
        .map(|a| json!({"task_id":format!("T{a}"),"role":"developer"}))
        .collect();
    app.event(&json!({"seq":1,"run_id":"R","kind":"plan.imported","payload":{"tasks":tasks}}));
    for event in rows.iter().filter(|e| e["seq"].as_i64() <= Some(last)) {
        app.event(event);
    }
    app.projection(snapshot);
    app.view = View::Focus;
    let member = app.members().into_iter().next().ok_or("member")?;
    app.pin_focus(member);
    Ok((dir, app))
}

/// The attempt the Focus asks to read now, once.
fn asked(app: &mut App) -> Option<String> {
    app.take_pending_focus_read()
        .map(|query| query.attempt_id.unwrap_or_else(|| "no attempt".to_owned()))
}

fn shows(app: &App, text: &str) -> bool {
    app.focus_rows().iter().any(|(line, _)| line.contains(text))
}

#[test]
fn test_011_02_a_focus_shows_the_attempt_that_ran_at_the_snapshot_or_is_proven_here() -> R {
    // (what, the last event here, the snapshot's watermark, what it lists, the attempt)
    for (what, last, h, runs, attempt) in [
        (
            "over here, the snapshot is behind",
            16,
            13,
            &["A2"][..],
            "A2",
        ),
        (
            "the snapshot is ahead, a used session",
            16,
            20,
            &["A3"],
            "A3",
        ),
        ("the snapshot is ahead, nothing here", 1, 20, &["A3"], "A3"),
        ("a role alone, of the binding before", 2, 13, &["A2"], "A2"),
        ("runs here, over at the snapshot", 13, 20, &["A3"], "A3"),
        (
            "a role alone, newer than the snapshot",
            18,
            13,
            &["A2"],
            "A2",
        ),
        (
            "newer than the snapshot, names itself",
            19,
            13,
            &["A2"],
            "A3",
        ),
        ("the same point", 19, 19, &["A3"], "A3"),
        (
            "two that run: the one shown here stays",
            13,
            20,
            &["A2", "A3"],
            "A2",
        ),
        ("none runs: the session's last", 26, 26, &[], "A3"),
    ] {
        let rows = history();
        let runs: Vec<_> = runs.iter().map(|id| (2, *id)).collect();
        let (_dir, mut app) = pinned(&rows, last, &developer(h, 2, "S2", &runs))?;
        assert_eq!(asked(&mut app).as_deref(), Some(attempt), "{what}");
        // It is pinned: neither the role's next binding nor the rest of the events takes it away.
        app.projection(&developer(31, 3, "S3", &[(3, "A4")]));
        for event in rows.iter().filter(|e| e["seq"].as_i64() > Some(last)) {
            app.event(event);
        }
        assert!(
            shows(&app, attempt) && shows(&app, "epoch 2") && shows(&app, "历史"),
            "{what}"
        );
        assert!(!shows(&app, "未解析"), "{what}");
        if let Some(read) = asked(&mut app) {
            assert_eq!(read, attempt, "{what}");
        }
    }
    Ok(())
}

/// Only an attempt under the member's own binding.
#[test]
fn test_011_02_a_focus_takes_no_listed_attempt_of_another_binding() -> R {
    let mut snapshot = developer(20, 2, "S2", &[(1, "A1"), (2, "A3"), (3, "A5")]);
    snapshot["projection"]["active_attempts"]
        .as_array_mut()
        .ok_or("a list")?
        .push(json!({"role":"qa","role_epoch":2,"attempt_id":"Q"}));
    let (_dir, mut app) = pinned(&history(), 2, &snapshot)?;
    assert_eq!(asked(&mut app).as_deref(), Some("A3"));
    Ok(())
}

/// The attempt under way here names the member's binding by its session alone, or by its role and epoch alone; events
/// that are at the snapshot's own point prove it too (FLK129-R-500, R-550, R-551).
#[test]
fn test_011_02_an_attempt_under_way_proves_its_binding_by_session_or_by_role_and_epoch() -> R {
    let session = json!({"session_id":"S2"});
    let role = json!({"role":"developer","role_epoch":2});
    for (what, h, bound, names) in [
        ("the session alone", 13, "S2", &session),
        ("role and epoch alone, no session known", 13, "", &role),
        ("level with the snapshot", 19, "S2", &session),
    ] {
        let mut rows = history();
        rows.retain(|e| e["seq"] != 19);
        let mut starts = moved(19, "A3", "STARTING");
        for (key, value) in names.as_object().ok_or("names")? {
            starts["payload"][key] = value.clone();
        }
        rows.insert(7, starts);
        let mut snapshot = developer(h, 2, bound, &[(2, "A2")]);
        if bound.is_empty() {
            snapshot["projection"]["team"][0]["session_id"] = Value::Null;
        }
        let (_dir, mut app) = pinned(&rows, 19, &snapshot)?;
        assert_eq!(asked(&mut app).as_deref(), Some("A3"), "{what}");
    }
    Ok(())
}

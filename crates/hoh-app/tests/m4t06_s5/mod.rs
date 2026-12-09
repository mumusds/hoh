//! AC-013-01: Timeline in the real 120x32 terminal, with host facts as the oracle.
//! Kept in the tui_pty target so the frozen check plan still discovers every test.

use super::*;

fn capture(name: &str, session: &Session) -> R {
    if let Some(directory) = std::env::var_os("HOH_EVIDENCE_DIR") {
        let directory = std::path::PathBuf::from(directory).join("s5-cells");
        std::fs::create_dir_all(&directory)?;
        let raw = session.pty.output();
        std::fs::write(directory.join(format!("{name}.pty")), &raw)?;
        std::fs::write(
            directory.join(format!("{name}.cells")),
            pty::snapshot(&raw, 32, 120)?,
        )?;
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn capture_f13_facts(host: &hoh_app::host::Host, fixture: &f13::F13, name: &str) -> R {
    let events = host.store().reader()?.events_after(fixture.after, 100)?;
    let events: Vec<_> = events
        .into_iter()
        .filter(|event| event.seq <= fixture.seqs[11])
        .collect();
    assert_eq!(
        events.iter().map(|event| event.seq).collect::<Vec<_>>(),
        fixture.seqs,
        "F13 oracle must equal the host's committed facts"
    );
    if let Some(directory) = std::env::var_os("HOH_EVIDENCE_DIR") {
        let directory = std::path::PathBuf::from(directory).join("s5-facts");
        std::fs::create_dir_all(&directory)?;
        let events: Vec<_> = events
            .into_iter()
            .map(|event| {
                serde_json::json!({
                    "seq": event.seq, "event_id": event.event_id, "project_id": event.project_id,
                    "run_id": event.run_id, "kind": event.kind, "payload": event.payload,
                    "created_at": event.created_at,
                })
            })
            .collect();
        let facts = serde_json::json!({
            "source": "committed host facts from the shared S2 F13 producers",
            "mode": "product", "live_model_calls": false,
            "r1": fixture.r1, "r2": fixture.r2, "spec_id": fixture.spec_id,
            "candidate_id": fixture.candidate, "evidence_id": fixture.evidence,
            "after": fixture.after, "seqs": fixture.seqs, "events": events,
            "commands_posted": host.commands_posted(),
        });
        std::fs::write(
            directory.join(format!("{name}.json")),
            serde_json::to_vec_pretty(&facts)?,
        )?;
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn shared<T>(result: f13::R<T>) -> R<T> {
    result.map_err(|error| error as Box<dyn std::error::Error>)
}

#[cfg(debug_assertions)]
fn open_timeline(project: &Path, home: &Path, run: &str, env: &[(&str, &str)]) -> R<Session> {
    let terminal = Pty::new(32, 120)?;
    let baseline = terminal.stty()?;
    let child = spawn_in(&terminal, project, home, &["attach", run], env)?;
    let session = Session {
        child,
        pty: terminal,
        baseline,
    };
    pty::screen_until(&session.pty, 32, 120, WAIT, |s| s.contains("host 已连接"))?;
    Ok(session)
}

#[cfg(debug_assertions)]
fn f13_cells(screen: &str, fixture: &f13::F13) -> Vec<i64> {
    screen
        .lines()
        .filter_map(|line| {
            let line = line.trim().trim_start_matches('>').trim();
            let mut words = line.strip_prefix('#')?.split_whitespace();
            let seq = words.next()?.parse::<i64>().ok()?;
            let kind = words.next()?;
            fixture
                .seqs
                .iter()
                .position(|n| *n == seq)
                .filter(|n| kind == f13::F13_KINDS[*n])
                .map(|_| seq)
        })
        .collect()
}

#[cfg(debug_assertions)]
fn expect_f13(session: &Session, fixture: &f13::F13, indices: &[usize]) -> R<String> {
    let want = f13::pick(&fixture.seqs, indices);
    pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
        f13_cells(s, fixture) == want && !s.contains(" · stale")
    })
    .map_err(|error| {
        format!("F13 cells must equal indices {indices:?} / committed seqs {want:?}: {error}")
            .into()
    })
}

/// Exact memberships, read against committed producer events and rendered cells at 120x32.
#[cfg(debug_assertions)]
#[test]
fn test_013_01_f13_project_iteration_and_attempt_cells() -> R {
    let project = shared(f13::Project::new())?;
    let index = shared(project.commit(
        &f13::requirement("901", &[("result 1", "unit")]),
        &serde_json::json!({"unit": f13::check_passing("TEST-901-01")}),
        "pub fn f13() {}\n",
    ))?;
    let home = project.root().join("home");
    std::fs::create_dir_all(&home)?;
    // The test's own home is ignored along with the fixture state, before candidate freezing.
    std::fs::write(project.root().join(".gitignore"), ".hoh/\nhome/\n")?;
    shared(project.commit_tree("isolated test home"))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = shared(runtime.block_on(f13::start_host(&project.root())))?;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> R {
        let mut fixture =
            shared(runtime.block_on(f13::F13::through_eight(&host, &project, &index)))?;
        shared(runtime.block_on(fixture.through_twelve(&host)))?;
        capture_f13_facts(&host, &fixture, "levels-f13-through-twelve")?;
        let events = host.store().reader()?.events_after(fixture.after, 50)?;
        assert_eq!(
            events
                .iter()
                .filter(|e| e.seq <= fixture.seqs[11])
                .map(|e| e.seq)
                .collect::<Vec<_>>(),
            fixture.seqs
        );
        std::fs::write(
            project.root().join(".hoh/config.toml"),
            "config_version = \"1.0\"\n[ui]\nview = \"timeline\"\n",
        )?;
        let before = host.commands_posted();
        let mut session = open_timeline(&project.root(), &home, &fixture.r1, &[])?;
        session.pty.drained(WAIT)?;
        let first = pty::snapshot(&session.pty.output(), 32, 120)?;
        capture("levels-entry", &session)?;
        assert!(
            first.contains("Timeline"),
            "missing Timeline view:\n{first}"
        );
        let project_screen = expect_f13(&session, &fixture, &[1, 5, 7, 8, 9, 10, 12])?;
        assert!(project_screen.contains("Project"));
        capture("levels-project", &session)?;
        session.pty.send(b"i")?;
        let iteration_screen = expect_f13(&session, &fixture, &[2, 5, 6, 7, 8, 9])?;
        assert!(
            iteration_screen.contains("Iteration")
                && iteration_screen.contains(&hoh_core::ids::child_id(&fixture.r1, "iteration/1")),
            "I1 filter must be visible: {iteration_screen}"
        );
        capture("levels-iteration", &session)?;
        // Select another real Run, then return to R1/I1. CR-028 gives a Run-scoped
        // unknown kind an Iteration layer: F13 #12 belongs to R2/I2.
        session.pty.send(b"r")?;
        let r2_iteration = hoh_core::ids::child_id(&fixture.r2, "iteration/1");
        pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
            s.contains(&format!("Run {}", fixture.r2)) && s.contains(&r2_iteration)
        })?;
        expect_f13(&session, &fixture, &[12])?;
        capture("levels-other-run", &session)?;
        session.pty.send(b"r")?;
        expect_f13(&session, &fixture, &[2, 5, 6, 7, 8, 9])?;
        session.pty.send(b"a")?;
        let agent_screen = expect_f13(&session, &fixture, &[3, 4])?;
        assert!(
            agent_screen.contains("Agent") && agent_screen.contains("A1"),
            "A1 filter must be visible: {agent_screen}"
        );
        capture("levels-agent", &session)?;
        assert_eq!(
            host.commands_posted(),
            before,
            "Timeline reads must never POST"
        );
        assert_eq!(session.detach()?, Some(0));
        Ok(())
    }));
    assert!(runtime.block_on(host.shutdown()));
    match result {
        Ok(result) => result,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[cfg(debug_assertions)]
fn select_seq(session: &mut Session, seq: i64) -> R<String> {
    for _ in 0..128 {
        session.pty.drained(WAIT)?;
        let before = pty::snapshot(&session.pty.output(), 32, 120)?;
        if before
            .lines()
            .any(|line| line.trim().starts_with(&format!("> #{seq} ")))
        {
            return Ok(before);
        }
        session.pty.send(b"\x1b[B")?;
        pty::screen_until(&session.pty, 32, 120, WAIT, |s| s != before)?;
    }
    Err(format!("could not select committed seq {seq}").into())
}

#[cfg(debug_assertions)]
fn anchor_line(screen: &str) -> String {
    screen
        .lines()
        .find(|line| line.starts_with("锚 "))
        .unwrap_or("")
        .to_owned()
}

#[cfg(debug_assertions)]
fn timeline_rows(screen: &str) -> Vec<&str> {
    screen
        .lines()
        .map(|line| line.trim().trim_start_matches('>').trim())
        .filter(|line| line.starts_with('#'))
        .collect()
}

#[cfg(debug_assertions)]
fn filter_rows(screen: &str) -> Vec<&str> {
    screen
        .lines()
        .filter(|line| {
            ["Timeline ", "Run ", "Iteration ", "Agent "]
                .iter()
                .any(|prefix| line.starts_with(*prefix))
        })
        .collect()
}

/// The selected level and identities, without the header's seq and stale mark.
#[cfg(debug_assertions)]
fn filter_identity(screen: &str) -> Vec<String> {
    filter_rows(screen)
        .into_iter()
        .map(|line| match line.strip_prefix("Timeline ") {
            Some(rest) => format!("Timeline {}", rest.split_whitespace().next().unwrap_or("")),
            None => line.to_owned(),
        })
        .collect()
}

/// Wait until the reconnected screen equals the continuous one. On timeout, name the first
/// difference in a fixed order: filter, duplicated block, missing F13 member, other rows, stale.
#[cfg(debug_assertions)]
fn recovered_like(
    session: &Session,
    fixture: &f13::F13,
    direct: &str,
    indices: &[usize],
) -> R<String> {
    let want = f13::pick(&fixture.seqs, indices);
    let end = std::time::Instant::now() + WAIT;
    loop {
        let screen = pty::snapshot(&session.pty.output(), 32, 120)?;
        if !screen.contains(" · stale")
            && filter_rows(&screen) == filter_rows(direct)
            && timeline_rows(&screen) == timeline_rows(direct)
            && f13_cells(&screen, fixture) == want
        {
            return Ok(screen);
        }
        if std::time::Instant::now() > end {
            assert_eq!(
                filter_identity(&screen),
                filter_identity(direct),
                "reconnect resets the filter:\n{screen}"
            );
            let seqs: Vec<&str> = timeline_rows(&screen)
                .into_iter()
                .filter_map(|row| row.split_whitespace().next())
                .collect();
            let unique: std::collections::BTreeSet<&str> = seqs.iter().copied().collect();
            assert_eq!(
                unique.len(),
                seqs.len(),
                "reconnect duplicates a block:\n{screen}"
            );
            assert_eq!(
                f13_cells(&screen, fixture),
                want,
                "reconnect drops F13 members:\n{screen}"
            );
            assert_eq!(
                timeline_rows(&screen),
                timeline_rows(direct),
                "reconnect list differs from the continuous read:\n{screen}"
            );
            return Err(format!("reconnect never left stale:\n{screen}").into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The S4 debug drop/hold/replay mechanism, on the same real F13 as a continuously attached reader.
#[cfg(debug_assertions)]
#[test]
fn test_013_01_reconnect_keeps_filter_anchor_and_all_f13_members() -> R {
    let project = shared(f13::Project::new())?;
    let index = shared(project.commit(
        &f13::requirement("901", &[("result 1", "unit")]),
        &serde_json::json!({"unit": f13::check_passing("TEST-901-01")}),
        "pub fn f13() {}\n",
    ))?;
    std::fs::write(project.root().join(".gitignore"), ".hoh/\nhome*/\n*.gate\n")?;
    shared(project.commit_tree("isolated PTY homes"))?;
    let (home, other_home) = (project.root().join("home"), project.root().join("home2"));
    std::fs::create_dir_all(&home)?;
    std::fs::create_dir_all(&other_home)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = shared(runtime.block_on(f13::start_host(&project.root())))?;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> R {
        let mut fixture =
            shared(runtime.block_on(f13::F13::through_seven(&host, &project, &index)))?;
        std::fs::write(
            project.root().join(".hoh/config.toml"),
            "config_version = \"1.0\"\n[ui]\nview = \"timeline\"\n",
        )?;
        let gate = project.root().join("disconnect.gate");
        let replay = project.root().join("replay.gate");
        std::fs::write(&gate, "hold")?;
        std::fs::write(&replay, "hold")?;
        let (gate_text, replay_text) = (
            gate.to_string_lossy().into_owned(),
            replay.to_string_lossy().into_owned(),
        );
        let seq_log = project.root().join(".hoh/timeline-seqs.txt");
        let seq_log_text = seq_log.to_string_lossy().into_owned();
        let eighth = (fixture.seqs[6] + 1).to_string();
        let before_posts = host.commands_posted();
        let mut continuous = open_timeline(&project.root(), &home, &fixture.r1, &[])?;
        let mut recovering = open_timeline(
            &project.root(),
            &other_home,
            &fixture.r1,
            &[
                ("HOH_DEBUG_TUI_DROP_AFTER_SEQ", &eighth),
                ("HOH_DEBUG_TUI_SEQS", &seq_log_text),
                ("HOH_DEBUG_TUI_LINK_GATE", &gate_text),
                ("HOH_DEBUG_TUI_REPLAY_GATE", &replay_text),
            ],
        )?;
        for session in [&mut continuous, &mut recovering] {
            session.pty.drained(WAIT)?;
            let screen = pty::snapshot(&session.pty.output(), 32, 120)?;
            assert!(
                screen.contains("Timeline"),
                "missing Timeline view:\n{screen}"
            );
            expect_f13(session, &fixture, &[1, 5, 7])?;
            session.pty.send(b"i")?;
            expect_f13(session, &fixture, &[2, 5, 6, 7])?;
            select_seq(session, fixture.seqs[4])?;
            session.pty.send(b"ll")?;
            pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
                anchor_line(s).ends_with("/2")
            })?;
        }
        let saved = anchor_line(&pty::snapshot(&recovering.pty.output(), 32, 120)?);
        assert!(!saved.is_empty());
        shared(runtime.block_on(fixture.eighth(&host)))?;
        assert_eq!(
            fixture.seqs[7].to_string(),
            eighth,
            "the debug drop is at F13's eighth committed fact"
        );
        pty::screen_until(&recovering.pty, 32, 120, WAIT, |s| s.contains("stale"))?;
        shared(runtime.block_on(fixture.through_twelve(&host)))?;
        capture_f13_facts(&host, &fixture, "reconnect-f13-through-twelve")?;
        expect_f13(&continuous, &fixture, &[2, 5, 6, 7, 8, 9])?;
        // The one file this test created is the S4 reader gate; remove exactly that path.
        std::fs::remove_file(&gate)?;
        let until = std::time::Instant::now() + WAIT;
        while s4_seqs(&seq_log)?
            .iter()
            .filter(|seq| **seq == fixture.seqs[7])
            .count()
            < 2
        {
            assert!(
                std::time::Instant::now() < until,
                "S4 must redeliver the dropped boundary event"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let replayed = pty::screen_until(&recovering.pty, 32, 120, WAIT, |s| {
            s.contains("stale") && s.contains(&format!("#{}", fixture.seqs[7]))
        })?;
        assert_eq!(anchor_line(&replayed), saved, "redelivery keeps the anchor");
        std::fs::remove_file(&replay)?;
        let direct = expect_f13(&continuous, &fixture, &[2, 5, 6, 7, 8, 9])?;
        let recovered = recovered_like(&recovering, &fixture, &direct, &[2, 5, 6, 7, 8, 9])?;
        assert_eq!(
            timeline_rows(&recovered),
            timeline_rows(&direct),
            "the complete visible list, including non-F13 rows, must equal a continuous read"
        );
        assert_eq!(filter_rows(&recovered), filter_rows(&direct));
        assert_eq!(
            anchor_line(&recovered),
            saved,
            "reconnect must restore the same block/grapheme anchor"
        );
        assert_eq!(anchor_line(&direct), saved);
        capture("reconnect-direct", &continuous)?;
        capture("reconnect-recovered", &recovering)?;
        let i1 = hoh_core::ids::child_id(&fixture.r1, "iteration/1");
        for screen in [&direct, &recovered] {
            assert!(
                screen.contains("Timeline Iteration") && screen.contains(&i1),
                "reconnect must not reset the I1 filter: {screen}"
            );
        }
        // Project reads must also include the cross-Run facts 10 and 12.
        let mut project_screens = Vec::new();
        for session in [&mut continuous, &mut recovering] {
            session.pty.send(b"p")?;
            project_screens.push(expect_f13(session, &fixture, &[1, 5, 7, 8, 9, 10, 12])?);
        }
        assert_eq!(
            timeline_rows(&project_screens[0]),
            timeline_rows(&project_screens[1])
        );
        assert_eq!(
            filter_rows(&project_screens[0]),
            filter_rows(&project_screens[1])
        );
        capture("reconnect-direct-project", &continuous)?;
        capture("reconnect-recovered-project", &recovering)?;
        assert_eq!(
            host.commands_posted(),
            before_posts,
            "replay and queries must never POST"
        );
        assert_eq!(continuous.detach()?, Some(0));
        assert_eq!(recovering.detach()?, Some(0));
        Ok(())
    }));
    assert!(runtime.block_on(host.shutdown()));
    match result {
        Ok(result) => result,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

#[test]
fn test_013_01_configured_timeline_and_palette_entry_are_read_only() -> R {
    let (project, home) = Project::with_home()?;
    std::fs::create_dir_all(project.path().join(".hoh"))?;
    std::fs::write(
        project.path().join(".hoh/config.toml"),
        "config_version = \"1.0\"\n[ui]\nview = \"timeline\"\n",
    )?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(hoh_app::host::Host::start(in_process(project.path())))?;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> R {
        let terminal = Pty::new(32, 120)?;
        let baseline = terminal.stty()?;
        let child = spawn_in(&terminal, project.path(), &home, &[], &[])?;
        let mut session = Session {
            child,
            pty: terminal,
            baseline,
        };
        pty::screen_until(&session.pty, 32, 120, WAIT, |s| s.contains("host 已连接"))?;
        session.pty.drained(WAIT)?;
        let screen = pty::snapshot(&session.pty.output(), 32, 120)?;
        capture("configured-entry", &session)?;
        assert!(
            screen.contains("Timeline") && screen.contains("Project"),
            "ui.view=timeline must show the Project filter bar at 120x32:\n{screen}"
        );
        assert!(screen.contains("↑↓ 选择") && !screen.contains("Enter 发送"));
        let before = host.commands_posted();
        session.pty.send(b"R")?;
        session.pty.drained(WAIT)?;
        session.pty.send(b"\x10")?;
        pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
            s.contains("命令面板 · ↑↓ 选择")
        })?;
        // Workspace is the first registry action; Timeline is appended, retaining all old indices.
        session.pty.send(b"\r")?;
        session.pty.drained(WAIT)?;
        session.pty.send(b"\x10")?;
        for _ in 0..30 {
            session.pty.send(b"\x1b[B")?;
        }
        session.pty.send(b"\r")?;
        let screen = pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
            s.contains("Timeline") && s.contains("Project")
        })?;
        assert!(
            !screen.contains("命令面板 · ↑↓ 选择"),
            "palette action must enter Timeline: {screen}"
        );
        capture("palette-entry", &session)?;
        // A view change must release Timeline's body key owner before the editor is shown again.
        for other_view in [1, 2, 10] {
            session.pty.send(b"\x10")?;
            pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
                s.contains("命令面板 · ↑↓ 选择")
            })?;
            for _ in 0..other_view {
                session.pty.send(b"\x1b[B")?;
            }
            session.pty.send(b"\r")?;
            session.pty.drained(WAIT)?;
            session.pty.send(b"\x10")?;
            pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
                s.contains("命令面板 · ↑↓ 选择")
            })?;
            session.pty.send(b"\r")?;
            session.pty.send(b"timeline-return-draft")?;
            pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
                s.contains("> timeline-return-draft")
            })?;
            session.pty.send(b"\x03")?; // clear the unsent draft
            session.pty.send(b"\x10")?;
            for _ in 0..30 {
                session.pty.send(b"\x1b[B")?;
            }
            session.pty.send(b"\r")?;
            pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
                s.contains("Timeline Project") && !s.contains("命令面板 · ↑↓ 选择")
            })?;
        }
        capture("palette-return", &session)?;
        session.pty.send(b"\x1b")?;
        pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
            s.contains("host 已连接") && !s.contains("Timeline")
        })?;
        assert_eq!(host.commands_posted(), before, "navigation must not POST");
        assert_eq!(session.detach()?, Some(0));
        Ok(())
    }));
    assert!(runtime.block_on(host.shutdown()));
    match result {
        Ok(result) => result,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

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
enum Selection {
    Project,
    I1,
    I2,
    A1,
}

#[cfg(debug_assertions)]
fn event_rows(screen: &str) -> R<Vec<(i64, &str)>> {
    timeline_rows(screen)
        .into_iter()
        .map(|line| {
            let mut fields = line[1..].split_whitespace();
            let seq = fields.next().ok_or("missing seq")?.parse::<i64>()?;
            let kind = fields.next().ok_or("missing kind")?;
            Ok((seq, kind))
        })
        .collect()
}

/// The TUI has no selectable seq range. First compare *every* event row (including the
/// setup and any later diagnostic) with a complete host read for the selected level.
/// Then check the fixture interval independently against the CR-028 table.
#[cfg(debug_assertions)]
fn expect_f13(
    host: &hoh_app::host::Host,
    session: &mut Session,
    fixture: &f13::F13,
    selection: Selection,
    indices: &[usize],
) -> R<String> {
    use hoh_core::{ids::child_id, kinds::Layer, persistence::TimelineFilter};
    let (level, run_id, iteration_id, attempt_id) = match selection {
        Selection::Project => (Layer::Project, None, None, None),
        Selection::I1 | Selection::I2 => {
            let run = if matches!(selection, Selection::I1) {
                &fixture.r1
            } else {
                &fixture.r2
            };
            (
                Layer::Iteration,
                Some(run.clone()),
                Some(child_id(run, "iteration/1")),
                None,
            )
        }
        Selection::A1 => (
            Layer::Agent,
            Some(fixture.r1.clone()),
            None,
            Some("A1".to_owned()),
        ),
    };
    let page = host
        .store()
        .reader()?
        .timeline_page(
            "project_timeline",
            &TimelineFilter {
                level: Some(level),
                run_id,
                iteration_id,
                attempt_id,
                limit: 100,
                ..Default::default()
            },
        )
        .map_err(|e| format!("{e:?}"))?;
    assert!(
        page.next_cursor.is_none(),
        "all rows must fit on one host page"
    );
    let expected: Vec<_> = page
        .items
        .iter()
        .map(|b| (b.seq, b.kind.as_str()))
        .collect();
    let want = f13::pick(&fixture.seqs, indices);
    let screen = pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
        f13_cells(s, fixture) == want && !s.contains(" · stale")
    })
    .map_err(|e| format!("F13 {level:?} {want:?}: {e}"))?;
    let rows = event_rows(&screen)?;
    if rows.len() < expected.len() {
        // On a 32-line terminal the project prelude can scroll above the window. Home
        // must reveal the exact remaining prefix, overlapping the already verified tail.
        assert!(
            expected.ends_with(&rows),
            "{level:?} tail: {rows:?} vs {expected:?}"
        );
        session.pty.send(b"\x1b[H")?;
        // The whole prefix is part of the wait: a frame drawn halfway has the marker and other rows too.
        pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
            s.lines().any(|line| line.trim().starts_with("> #"))
                && event_rows(s).is_ok_and(|prefix| {
                    prefix.len() + rows.len() > expected.len() && expected.starts_with(&prefix)
                })
        })
        .map_err(|e| format!("{level:?}: no prefix of {expected:?} that meets {rows:?}: {e}"))?;
        session.pty.send(b"\x1b[F")?;
        pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
            timeline_rows(s) == timeline_rows(&screen)
        })?;
    } else {
        assert_eq!(
            rows, expected,
            "{level:?}: whole visible list at H={}",
            page.watermark
        );
    }
    let last = *fixture.seqs.last().ok_or("empty F13")?;
    let interval: Vec<_> = rows
        .into_iter()
        .filter(|(seq, _)| *seq > fixture.after && *seq <= last)
        .collect();
    let table: Vec<_> = indices
        .iter()
        .map(|&i| (fixture.after + i as i64, f13::F13_KINDS[i - 1]))
        .collect();
    assert_eq!(interval, table, "{level:?}: F13 rows");
    Ok(screen)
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
        let project_screen = expect_f13(
            &host,
            &mut session,
            &fixture,
            Selection::Project,
            &[1, 5, 7, 8, 9, 10, 12],
        )?;
        assert!(project_screen.contains("Project"));
        capture("levels-project", &session)?;
        session.pty.send(b"i")?;
        let iteration_screen = expect_f13(
            &host,
            &mut session,
            &fixture,
            Selection::I1,
            &[2, 5, 6, 7, 8, 9],
        )?;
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
        expect_f13(&host, &mut session, &fixture, Selection::I2, &[12])?;
        capture("levels-other-run", &session)?;
        session.pty.send(b"r")?;
        expect_f13(
            &host,
            &mut session,
            &fixture,
            Selection::I1,
            &[2, 5, 6, 7, 8, 9],
        )?;
        session.pty.send(b"a")?;
        let agent_screen = expect_f13(&host, &mut session, &fixture, Selection::A1, &[3, 4])?;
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
            expect_f13(&host, session, &fixture, Selection::Project, &[1, 5, 7])?;
            session.pty.send(b"i")?;
            expect_f13(&host, session, &fixture, Selection::I1, &[2, 5, 6, 7])?;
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
        expect_f13(
            &host,
            &mut continuous,
            &fixture,
            Selection::I1,
            &[2, 5, 6, 7, 8, 9],
        )?;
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
        let direct = expect_f13(
            &host,
            &mut continuous,
            &fixture,
            Selection::I1,
            &[2, 5, 6, 7, 8, 9],
        )?;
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
            project_screens.push(expect_f13(
                &host,
                session,
                &fixture,
                Selection::Project,
                &[1, 5, 7, 8, 9, 10, 12],
            )?);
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

/// The detail lines one typed ref must show, in this order (field `unknown` when the source has none).
#[cfg(debug_assertions)]
fn detail_lines(kind: &str, id: &str, fields: [Option<String>; 3], source: &str) -> Vec<String> {
    let [spec, candidate, hash] = fields;
    let shown = |v: Option<String>| v.unwrap_or_else(|| "unknown".to_owned());
    vec![
        format!("{kind} {id}"),
        format!("  spec {}", shown(spec)),
        format!("  candidate {}", shown(candidate)),
        format!("  hash {}", shown(hash)),
        format!("  来源 {source}"),
    ]
}

/// Whether `want` appears as consecutive whole lines of `screen`.
#[cfg(debug_assertions)]
fn has_lines(screen: &str, want: &[String]) -> bool {
    let lines: Vec<&str> = screen.lines().map(str::trim_end).collect();
    lines
        .windows(want.len())
        .any(|window| window.iter().zip(want).all(|(a, b)| *a == b.as_str()))
}

/// Open the selected block's detail with Enter, wait for every expected section, then return
/// with Esc and require the same filter and `(block_id, grapheme_offset)` anchor as before.
#[cfg(debug_assertions)]
fn open_and_return(
    session: &mut Session,
    seq: i64,
    sections: &[(&str, Vec<String>)],
    name: &str,
) -> R {
    let before = select_seq(session, seq)?;
    session.pty.send(b"ll")?;
    let before = pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
        anchor_line(s).ends_with("/2") && s != before
    })?;
    let (anchor, filter) = (anchor_line(&before), filter_rows(&before));
    session.pty.send(b"\r")?;
    let detail = pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
        s.contains(&format!("详情 #{seq} ")) && sections.iter().all(|(_, want)| has_lines(s, want))
    })
    .map_err(|error| {
        let names: Vec<&str> = sections.iter().map(|(what, _)| *what).collect();
        format!("{names:?} detail must equal its host source (#{seq}): {error}")
    })?;
    capture(&format!("detail-{name}"), session)?;
    assert!(
        timeline_rows(&detail).is_empty(),
        "the detail replaces the list:\n{detail}"
    );
    session.pty.send(b"\x1b")?;
    let back = pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
        !s.contains("详情 #") && !timeline_rows(s).is_empty()
    })?;
    capture(&format!("detail-{name}-return"), session)?;
    assert_eq!(
        anchor_line(&back),
        anchor,
        "returning from a detail must keep the (block_id, grapheme_offset) anchor"
    );
    assert_eq!(
        filter_rows(&back),
        filter,
        "returning from a detail must keep the Timeline filter"
    );
    Ok(())
}

/// REQ, evidence, issue, decision and commit details at 120x32: each field equals the source read
/// here from the host's committed rows/events and producer values, never from the TUI; returning
/// keeps the filter and anchor. The commit's oracle is the candidates row (S5D-001).
#[cfg(debug_assertions)]
#[test]
fn test_013_01_ref_details_match_sources_and_return_anchor() -> R {
    let project = shared(f13::Project::new())?;
    let index = shared(project.commit(
        &f13::requirement("901", &[("result 1", "unit")]),
        &serde_json::json!({"unit": f13::check_passing("TEST-901-01")}),
        "pub fn f13() {}\n",
    ))?;
    let home = project.root().join("home");
    std::fs::create_dir_all(&home)?;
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
        capture_f13_facts(&host, &fixture, "details-f13-through-twelve")?;
        let r1 = fixture.r1.clone();
        // The sources, read from the host's committed rows and events (not from the TUI).
        let reader = host.store().reader()?;
        let evidence_page = reader
            .evidence_page(&r1, None, None, 100, None)
            .map_err(|error| format!("evidence page: {error:?}"))?;
        let evidence = evidence_page
            .items
            .iter()
            .find(|item| item.evidence_id == fixture.evidence)
            .ok_or("the F13 evidence row")?;
        let artifact = evidence.artifact.as_ref().ok_or("the evidence artifact")?;
        let events = reader.events_after(fixture.after, 100)?;
        let event = |n: usize| {
            events
                .iter()
                .find(|event| event.seq == fixture.seqs[n])
                .ok_or(format!("F13 event {}", n + 1))
        };
        let (issue, decision) = (event(6)?, event(7)?);
        let issue_id = issue.payload["issue_id"].as_str().ok_or("issue_id")?;
        let issue_rows = reader.issues_page(&r1, 100, None)?.ok_or("R1 issues")?;
        assert!(
            issue_rows.items.iter().all(|row| row.issue_id != issue_id),
            "F13 writes issue.opened through its payload function only: no issues row"
        );
        let decision_id = decision.payload["decision_id"]
            .as_str()
            .ok_or("decision_id")?;
        // REQ-901 is the approved spec's one requirement: id, revision 1 and sha256 are the
        // approval's own inputs; getRun must agree before the TUI is compared with them.
        let run =
            shared(shared(runtime.block_on(f13::get(&host, &format!("/v1/runs/{r1}"))))?.json())?;
        let ui_spec = &run["projection"]["ui"]["spec"];
        assert_eq!(ui_spec["id"], fixture.spec_id.as_str());
        assert_eq!(ui_spec["sha256"], index.sha256().as_str());
        assert_eq!(
            run["projection"]["trace"]["acceptance"][0]["requirement_id"],
            "REQ-901"
        );
        let spec_revision = ui_spec["revision"].as_i64().ok_or("spec revision")?;
        assert_eq!(
            run["projection"]["trace"]["candidate_id"],
            fixture.candidate.as_str()
        );
        let spec = format!("{}@{spec_revision}", fixture.spec_id);
        let evidence_lines = detail_lines(
            "evidence",
            &fixture.evidence,
            [
                evidence
                    .spec_id
                    .as_ref()
                    .zip(evidence.spec_revision)
                    .map(|(id, revision)| format!("{id}@{revision}")),
                Some(evidence.candidate_id.clone()),
                Some(artifact.sha256.clone()),
            ],
            &format!("GET /v1/runs/{r1}/evidence"),
        );
        let requirement_lines = detail_lines(
            "requirement",
            "REQ-901",
            [
                Some(spec.clone()),
                Some(fixture.candidate.clone()),
                Some(index.sha256()),
            ],
            &format!("GET /v1/runs/{r1} trace + ui.spec"),
        );
        let mut issue_lines = detail_lines(
            "issue",
            issue_id,
            [
                None,
                issue.payload["candidate_id"].as_str().map(str::to_owned),
                issue.payload["fingerprint"].as_str().map(str::to_owned),
            ],
            &format!("已提交事件 #{} issue.opened", issue.seq),
        );
        issue_lines.push("  issues 接口 无该行".to_owned());
        let decision_lines = detail_lines(
            "decision",
            decision_id,
            [None, None, None],
            &format!("已提交事件 #{} decision.applied", decision.seq),
        );
        // The commit's oracle: the candidates row of the candidate the product froze (its id from
        // the freeze's own result), read through the host's database, not from the committed
        // event and not from the TUI; the checkout's git agrees with the row.
        let row = reader
            .candidate(&fixture.candidate)?
            .ok_or("the F13 candidates row")?;
        assert_eq!(
            [row.git_commit.as_str(), row.git_tree.as_str()],
            [
                shared(project.git(&["rev-parse", "HEAD"]))?.trim(),
                shared(project.git(&["rev-parse", "HEAD^{tree}"]))?.trim(),
            ],
            "the F13 candidate is frozen from the checkout's HEAD"
        );
        assert_eq!(row.spec_sha256, index.sha256());
        let commit_lines = detail_lines(
            "commit",
            &row.git_commit,
            [
                // The candidates row has no spec id and the product's freeze names none.
                Some(format!("unknown sha256 {}", row.spec_sha256)),
                Some(row.candidate_id.clone()),
                Some(row.git_tree.clone()),
            ],
            &format!("已提交事件 #{} candidate.frozen", fixture.seqs[4]),
        );
        std::fs::write(
            project.root().join(".hoh/config.toml"),
            "config_version = \"1.0\"\n[ui]\nview = \"timeline\"\n",
        )?;
        let before = host.commands_posted();
        let mut session = open_timeline(&project.root(), &home, &r1, &[])?;
        session.pty.drained(WAIT)?;
        session.pty.send(b"i")?;
        expect_f13(
            &host,
            &mut session,
            &fixture,
            Selection::I1,
            &[2, 5, 6, 7, 8, 9],
        )?;
        open_and_return(
            &mut session,
            fixture.seqs[4],
            &[("commit", commit_lines)],
            "commit",
        )?;
        open_and_return(
            &mut session,
            fixture.seqs[5],
            &[
                ("evidence", evidence_lines.clone()),
                ("requirement", requirement_lines),
            ],
            "evidence",
        )?;
        open_and_return(
            &mut session,
            fixture.seqs[6],
            &[("issue", issue_lines), ("evidence", evidence_lines)],
            "issue",
        )?;
        open_and_return(
            &mut session,
            fixture.seqs[7],
            &[("decision", decision_lines)],
            "decision",
        )?;
        expect_f13(
            &host,
            &mut session,
            &fixture,
            Selection::I1,
            &[2, 5, 6, 7, 8, 9],
        )?;
        assert_eq!(
            host.commands_posted(),
            before,
            "details are read-only: no POST"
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

/// Wait until the host counts exactly `want` open event streams. The gauge drops when the host
/// sees a stream closed, at the latest on its next keep-alive write.
fn expect_subscribers(host: &hoh_app::host::Host, want: usize, what: &str) -> R {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(45);
    loop {
        let now = host.subscribers();
        if now == want {
            return Ok(());
        }
        if std::time::Instant::now() >= end {
            return Err(
                format!("{what}: the host has {now} open event streams, want {want}").into(),
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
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
        // The Timeline reads project events on the one S4 reader (no Run is attached here).
        expect_subscribers(
            &host,
            1,
            "the configured Timeline reads on one event stream",
        )?;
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
        // T06S5-R-003: replacing the Link stops the old reader; no Run, so no stream is left.
        expect_subscribers(
            &host,
            0,
            "replacing the Timeline's Link must stop its SSE reader",
        )?;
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
        expect_subscribers(
            &host,
            1,
            "replacing the Timeline's Link must stop its SSE reader",
        )?;
        session.pty.send(b"\x1b")?;
        pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
            s.contains("host 已连接") && !s.contains("Timeline")
        })?;
        expect_subscribers(
            &host,
            0,
            "replacing the Timeline's Link must stop its SSE reader",
        )?;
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

/// T06S5-R-100 (DC-T06S5-RO): in the read-only Timeline, Alt+Enter in one write, and Esc then Enter 10 ms apart (the
/// decoder's Alt+Enter, CR-028 §4), keep the Timeline: the characters and the Enter after them reach no editor and
/// nothing is POSTed; Esc still leaves the Timeline.
#[test]
fn t06s5_fix2_timeline_alt_enter_or_fast_esc_enter_posts_nothing() -> R {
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
        pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
            s.contains("host 已连接") && s.contains("Timeline Project")
        })?;
        session.pty.drained(WAIT)?;
        let before = host.commands_posted();
        let variants: [(&str, &[&[u8]]); 2] = [
            ("alt-enter", &[b"\x1b\r"]),
            ("esc-enter-10ms", &[b"\x1b", b"\r"]),
        ];
        for (index, (name, writes)) in variants.into_iter().enumerate() {
            if index > 0 {
                // Back into the Timeline from the palette's last row.
                session.pty.send(b"\x10")?;
                for _ in 0..30 {
                    session.pty.send(b"\x1b[B")?;
                }
                session.pty.send(b"\r")?;
                pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
                    s.contains("Timeline Project") && !s.contains("命令面板 · ↑↓ 选择")
                })?;
                session.pty.drained(WAIT)?;
            }
            for (at, write) in writes.iter().enumerate() {
                if at > 0 {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                session.pty.send(write)?;
            }
            session.pty.send(b"zz")?;
            session.pty.send(b"\r")?;
            session.pty.drained(WAIT)?;
            let screen = pty::snapshot(&session.pty.output(), 32, 120)?;
            capture(&format!("fix2-{name}"), &session)?;
            assert_eq!(
                host.commands_posted(),
                before,
                "{name}: characters and Enter after it must POST nothing:\n{screen}"
            );
            assert!(
                screen.contains("Timeline Project") && !screen.contains("> zz"),
                "{name}: the Timeline keeps its Body and no editor takes the characters:\n{screen}"
            );
            // The Enter opened the anchored block's detail when the host's own events are listed: Esc returns to
            // the list first.
            if screen.contains("详情 · Esc 返回列表") {
                session.pty.send(b"\x1b")?;
                pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
                    s.contains("Timeline Project") && !s.contains("详情 · Esc 返回列表")
                })?;
                session.pty.drained(WAIT)?;
            }
            session.pty.send(b"\x1b")?;
            pty::screen_until(&session.pty, 32, 120, WAIT, |s| {
                s.contains("host 已连接") && !s.contains("Timeline")
            })
            .map_err(|error| format!("{name}: Esc must still leave the Timeline: {error}"))?;
        }
        assert_eq!(host.commands_posted(), before, "nothing is POSTed");
        assert_eq!(session.detach()?, Some(0));
        Ok(())
    }));
    assert!(runtime.block_on(host.shutdown()));
    match result {
        Ok(result) => result,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

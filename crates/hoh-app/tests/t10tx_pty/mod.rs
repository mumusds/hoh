//! Debug product tests with a real store, host HTTP service, PTY and client.
use super::*;
use hoh_core::kinds::ProducedEventKind;
use hoh_core::persistence::{Commit, Intent, NewEvent};
use serde_json::json;
use std::time::Instant;

struct Case<'a> {
    project: &'a Path,
    root: &'a Path,
    runtime: &'a tokio::runtime::Runtime,
    host: &'a hoh_app::host::Host,
    project_id: String,
}

fn fixture(check: impl FnOnce(&Case<'_>) -> R) -> R {
    seeded_fixture(
        "INSERT INTO runs(run_id, project_id, state, mode, revision, created_at) VALUES
           ('R', :p, 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z'),
           ('PAD', :p, 'RUNNING', 'AUTO', 1, '2026-11-07T00:00:00Z');",
        |case| {
            check(case)?;
            assert_eq!(scalar(case.project, "SELECT count(*) FROM attempts")?, "0");
            assert_eq!(scalar(case.project, "SELECT count(*) FROM tasks")?, "0");
            assert_eq!(scalar(case.project, "SELECT count(*) FROM runs")?, "2");
            Ok(())
        },
    )
}

fn seeded_fixture(seed: &str, check: impl FnOnce(&Case<'_>) -> R) -> R {
    let root = tempfile::Builder::new().prefix("t10c-pty-").tempdir()?;
    let project = root.path().join("p");
    std::fs::create_dir_all(&project)?;
    std::fs::create_dir_all(root.path().join("home"))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(hoh_app::host::Host::start(in_process(&project)))?;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> R {
        sqlite(
            &project.join(".hoh/state.db"),
            "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); p=c.execute('SELECT project_id FROM projects').fetchone()[0]; c.executescript(sys.stdin.read().replace(':p',repr(p))); c.commit()",
            seed,
        )?;
        let case = Case {
            project: &project,
            root: root.path(),
            runtime: &runtime,
            host: &host,
            project_id: scalar(&project, "SELECT project_id FROM projects")?,
        };
        check(&case)?;
        assert_eq!(scalar(&project, "SELECT count(*) FROM commands")?, "0");
        Ok(())
    }));
    runtime.block_on(host.shutdown());
    result.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

impl Case<'_> {
    fn append(&self, run: &str, tag: &str, n: usize, kind: ProducedEventKind) -> R<i64> {
        let mut last = 0;
        for from in (0..n).step_by(200) {
            let events = (from..n.min(from + 200))
                .map(|i| NewEvent {
                    project_id: self.project_id.clone(),
                    run_id: Some(run.into()),
                    event_id: format!("e-{tag}-{i}"),
                    kind,
                    payload: json!({"speaker":"system","text":format!("tx-{tag}-{i}")}),
                    intent: Intent::Progress,
                })
                .collect();
            let written = self.runtime.block_on(self.host.store().commit(Commit {
                events,
                ..Default::default()
            }))?;
            last = *written.event_seqs.last().ok_or("no event")?;
        }
        Ok(last)
    }

    fn open(&self) -> R<Session> {
        let trace = self.root.join("transport");
        let env = [
            (
                "HOH_DEBUG_TUI_TRANSPORT",
                trace.to_str().ok_or("trace path")?,
            ),
            (
                "HOH_DEBUG_HOLD_DIR",
                self.root.to_str().ok_or("hold directory")?,
            ),
        ];
        open_attach_with(self.project, &self.root.join("home"), &env)
    }

    fn trace(&self) -> R<Vec<String>> {
        Ok(std::fs::read_to_string(self.root.join("transport"))?
            .lines()
            .map(str::to_owned)
            .collect())
    }

    fn wait(&self, predicate: impl Fn(&[String]) -> bool) -> R<Vec<String>> {
        let start = Instant::now();
        loop {
            let trace = self.trace()?;
            if predicate(&trace) {
                return Ok(trace);
            }
            if start.elapsed() > WAIT {
                return Err(format!(
                    "trace missing barrier: {:?}",
                    trace.get(..trace.len().min(20))
                )
                .into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn held(&self, gate: &str) -> R {
        let start = Instant::now();
        while !self.root.join(format!("{gate}.reached")).exists() {
            assert!(
                start.elapsed() < WAIT,
                "bootstrap passed {gate} without a barrier"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
}

fn stream(trace: &[String], h: i64) {
    let opens = trace
        .iter()
        .filter(|s| s.starts_with("GET /v1/events?"))
        .collect::<Vec<_>>();
    assert_eq!(opens, [&format!("GET /v1/events?run_id=R&after={h}")]);
    assert!(
        trace
            .iter()
            .filter_map(|s| s.strip_prefix("sse "))
            .all(|n| n.parse::<i64>().is_ok_and(|seq| seq > h))
    );
}

#[test]
fn t10tx_attach_reads_one_snapshot_and_a_bounded_tail() -> R {
    fixture(|case| {
        let last = case.append("R", "tail", 1400, ProducedEventKind::PublicMessage)?;
        let session = case.open()?;
        let trace = case.wait(|t| t.iter().any(|s| s.starts_with("GET /v1/events?")))?;
        stream(&trace, last);
        let trace = case.wait(|t| t.iter().any(|s| s == "stable"))?;
        stream(&trace, last);
        assert_eq!(trace.iter().filter(|s| *s == "GET /v1/runs/R").count(), 1);
        assert_eq!(
            trace
                .iter()
                .filter(|s| s.starts_with("GET /v1/runs?"))
                .count(),
            1
        );
        assert_eq!(
            trace
                .iter()
                .filter(|s| s.starts_with("GET /v1/runs/R/inputs?")
                    && s.contains(&format!("watermark={last}")))
                .count(),
            1
        );
        assert!(!trace.iter().any(|s| s.contains("cursor=")));
        assert_eq!(
            trace
                .iter()
                .filter(|s| s.starts_with("GET /v1/runs/R/events?")
                    && !s.contains("kinds=")
                    && s.contains("order=desc")
                    && s.contains(&format!("watermark={last}")))
                .count(),
            1
        );
        let mut pages = 0;
        for line in trace.iter().filter_map(|s| s.strip_prefix("page ")) {
            let (items, bytes) = line.split_once(' ').ok_or("bad accounting")?;
            assert!(items.parse::<usize>()? <= 500 && bytes.parse::<usize>()? <= 256 * 1024);
            pages += 1;
        }
        assert!(pages >= 2);
        pty::screen_until(&session.pty, 30, 100, WAIT, |s| s.contains("tx-tail-1399"))?;
        assert_eq!(session.detach()?, Some(0));
        Ok(())
    })
}

#[test]
#[allow(non_snake_case)]
fn t10tx_sparse_run_tail_is_not_project_H_minus_window() -> R {
    fixture(|case| {
        let last = case.append("R", "sparse", 4, ProducedEventKind::PublicMessage)?;
        let h = case.append("PAD", "foreign", 1200, ProducedEventKind::PublicMessage)?;
        let session = case.open()?;
        let trace = case.wait(|t| t.iter().any(|s| s.starts_with("GET /v1/events?")))?;
        stream(&trace, h);
        let screen = pty::screen_until(&session.pty, 30, 100, WAIT, |s| s.contains("tx-sparse-3"))?;
        assert!(!screen.contains("tx-foreign") && !screen.contains("未载入"));
        assert_eq!(status_seq(&screen), Some(last));
        assert!(
            !trace
                .iter()
                .any(|s| s.contains("after_seq=") || s.contains("cursor="))
        );
        assert_eq!(session.detach()?, Some(0));
        Ok(())
    })
}

fn barrier_case(case: &Case<'_>, kind: ProducedEventKind) -> R {
    let h = case.append("R", "old", 2, ProducedEventKind::PublicMessage)?;
    for name in ["tx-snapshot", "tx-tail"] {
        std::fs::write(case.root.join(name), b"hold")?;
    }
    let session = case.open()?;
    case.held("tx-snapshot")?;
    let one = case.append("R", "one", 1, kind)?;
    std::fs::remove_file(case.root.join("tx-snapshot"))?;
    case.held("tx-tail")?;
    let two = case.append("R", "two", 1, ProducedEventKind::PublicMessage)?;
    case.append("PAD", "other", 1, ProducedEventKind::PublicMessage)?;
    std::fs::remove_file(case.root.join("tx-tail"))?;
    stream(
        &case.wait(|t| t.iter().any(|s| s.starts_with("GET /v1/events?")))?,
        h,
    );
    let refresh = kind == ProducedEventKind::RunWaiting;
    let trace = case.wait(|t| {
        t.iter().any(|s| s == "stable")
            && (!refresh || t.iter().filter(|s| *s == "GET /v1/runs/R").count() >= 2)
    })?;
    stream(&trace, h);
    let stable = trace
        .iter()
        .position(|s| s == "stable")
        .ok_or("no stable marker")?;
    assert!(
        !trace[..stable].iter().any(|s| s == "refresh requested"),
        "a snapshot was requested before the first stable paint"
    );
    assert_eq!(
        trace[..stable]
            .iter()
            .filter(|s| *s == "GET /v1/runs/R")
            .count(),
        1
    );
    assert_eq!(
        trace[stable..]
            .iter()
            .filter(|s| *s == "GET /v1/runs/R")
            .count(),
        usize::from(refresh)
    );
    assert_eq!(
        trace[..stable]
            .iter()
            .filter_map(|s| s.strip_prefix("sse "))
            .map(str::parse::<i64>)
            .collect::<Result<Vec<_>, _>>()?,
        [one, two]
    );
    assert!(
        trace
            .iter()
            .any(|s| s.starts_with("GET /v1/runs/R/events?")
                && s.contains(&format!("watermark={h}")))
    );
    let shown = pty::screen_until(&session.pty, 30, 100, WAIT, |s| {
        s.contains("tx-two-0") && !s.contains("stale")
    })?;
    assert_eq!(shown.matches("tx-two-0").count(), 1);
    assert!(shown.contains("tx-old-1"));
    assert!(shown.contains(if refresh { "run.waiting" } else { "tx-one-0" }));
    assert_eq!(session.detach()?, Some(0));
    Ok(())
}

#[test]
fn t10tx_snapshot_page_and_live_barriers_share_coverage() -> R {
    fixture(|case| barrier_case(case, ProducedEventKind::PublicMessage))
}

#[test]
fn t10tx_bootstrap_run_event_defers_the_second_getrun() -> R {
    fixture(|case| barrier_case(case, ProducedEventKind::RunWaiting))
}

/// Force one reconnect at the first live event and leave more than a window
/// between it and the host's next boundary. The draft must survive the rebase.
#[test]
fn t10tx_first_reconnect_resumes_after_the_snapshot_pty() -> R {
    fixture(|case| {
        let h = case.append("R", "head", 8, ProducedEventKind::PublicMessage)?;
        let gate = case.root.join("pause");
        let trace = case.root.join("transport");
        std::fs::write(&gate, b"pause")?;
        let mut session = open_attach_with(
            case.project,
            &case.root.join("home"),
            &[
                (
                    "HOH_DEBUG_TUI_TRANSPORT",
                    trace.to_str().ok_or("trace path")?,
                ),
                ("HOH_DEBUG_TUI_LINK_GATE", gate.to_str().ok_or("gate path")?),
                ("HOH_DEBUG_TUI_DROP_AFTER_SEQ", &(h + 1).to_string()),
            ],
        )?;
        stream(&case.wait(|t| t.iter().any(|s| s == "stable"))?, h);
        session.pty.send("草稿".as_bytes())?;
        let first = case.append("R", "drop", 1, ProducedEventKind::PublicMessage)?;
        assert_eq!(first, h + 1);
        pty::screen_until(&session.pty, 30, 100, WAIT, |s| {
            s.contains("草稿") && s.contains("tx-drop-0") && s.contains("stale")
        })?;
        let top = case.append("R", "backlog", 1008, ProducedEventKind::PublicMessage)?;
        std::fs::remove_file(&gate)?;
        let after = case.wait(|t| t.iter().filter(|s| *s == "stable").count() >= 2)?;
        let cursors = after
            .iter()
            .filter_map(|s| s.strip_prefix("GET /v1/events?run_id=R&after="))
            .map(str::parse::<i64>)
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(cursors, [h, h, top]);
        assert_eq!(after.iter().filter(|s| *s == "GET /v1/runs/R").count(), 2);
        let shown = pty::screen_until(&session.pty, 30, 100, WAIT, |s| {
            s.contains("tx-backlog-1007") && !s.contains("stale")
        })?;
        assert!(shown.contains("草稿"));
        assert_eq!(shown.matches("tx-backlog-1007").count(), 1);
        assert_eq!(session.detach()?, Some(0));
        Ok(())
    })
}
/// Page using only production keys. A slow page can finish between two successive paints.
fn seek(s: &mut Session, needle: &str, key: &[u8]) -> R<String> {
    let start = Instant::now();
    let mut last = String::new();
    while start.elapsed() < Duration::from_secs(65) {
        let screen = pty::screen(&s.pty.output(), 30, 100)?;
        if screen.contains(needle) {
            return Ok(screen);
        }
        last = screen;
        s.pty.send(key)?;
        std::thread::sleep(Duration::from_millis(105));
    }
    Err(format!("unreachable marker {needle}: {last}").into())
}

#[test]
fn t10tx_hup_history_is_visible_after_eviction() -> R {
    fixture(|case| {
        let first = case.append("R", "before", 1, ProducedEventKind::PublicMessage)?;
        let initial = case.open()?;
        pty::screen_until(&initial.pty, 30, 100, WAIT, |s| s.contains("tx-before-0"))?;
        assert_eq!(initial.detach()?, Some(0));
        let start = case.trace()?.len();
        case.append("R", "first", 1050, ProducedEventKind::PublicMessage)?;
        let middle = case.append("R", "detached", 1, ProducedEventKind::PublicMessage)?;
        case.append("R", "last", 1050, ProducedEventKind::PublicMessage)?;
        let h = case.append("R", "after", 1, ProducedEventKind::PublicMessage)?;
        let mut s = case.open()?;
        pty::screen_until(&s.pty, 30, 100, WAIT, |s| s.contains("tx-after-0"))?;
        let trace = case.trace()?;
        stream(&trace[start..], h);
        assert!(
            !trace[start..]
                .iter()
                .any(|s| s == &format!("paged {middle}"))
        );
        for (seq, needle) in [(middle, "tx-detached-0"), (first, "tx-before-0")] {
            let text = seek(&mut s, needle, b"\x1b[5~")?;
            assert!(
                text.contains(&format!("#{seq} public.message {needle}")),
                "{text}"
            );
            assert_eq!(text.matches(needle).count(), 1);
        }
        let trace = case.trace()?;
        let mut history = trace[start..]
            .iter()
            .filter_map(|s| s.strip_prefix("paged "))
            .map(str::parse::<i64>)
            .collect::<Result<Vec<_>, _>>()?;
        history.sort_unstable();
        assert_eq!(history, (first..=h).collect::<Vec<_>>());
        seek(&mut s, "tx-after-0", b"\x1b[6~")?;
        assert_eq!(s.detach()?, Some(0));
        Ok(())
    })
}

#[test]
fn t10tx_key_ownership_survives_page_load_and_eviction() -> R {
    fixture(|case| {
        case.append("R", "keys", 1200, ProducedEventKind::PublicMessage)?;
        let mut s = case.open()?;
        pty::screen_until(&s.pty, 30, 100, WAIT, |s| s.contains("tx-keys-1199"))?;
        let hold = case.root.join("tx-older");
        std::fs::write(&hold, b"wait")?;
        s.pty.send("草稿".as_bytes())?;
        s.pty.send(&b"\x1b[5~".repeat(8))?;
        case.held("tx-older")?;
        s.pty.send(b"\x10")?;
        pty::screen_until(&s.pty, 30, 100, WAIT, |s| s.contains("命令面板"))?;
        case.append("R", "during", 1030, ProducedEventKind::PublicMessage)?;
        std::fs::remove_file(&hold)?;
        case.wait(|trace| {
            trace.iter().any(|l| {
                l.starts_with("paged ")
                    && l.split_once(' ')
                        .is_some_and(|(_, s)| s.parse::<i64>().is_ok_and(|i| i < 1100))
            })
        })?;
        let text = pty::screen_until(&s.pty, 30, 100, WAIT, |s| {
            s.contains("命令面板") && s.contains("草稿")
        })?;
        assert!(text.contains("run R"), "{text}");
        s.pty.send(b"\x1b")?;
        let text = pty::screen_until(&s.pty, 30, 100, WAIT, |s| {
            !s.contains("命令面板") && s.contains("草稿")
        })?;
        assert!(text.contains("run R"), "{text}");
        assert_eq!(s.detach()?, Some(0));
        Ok(())
    })
}

/// The task is read-only. Drive the real Attempt lifecycle up to RUNNING
/// and attach before the worker has emitted even its first Agent event.
#[test]
fn t10tx_focus_running_before_first_agent_event() -> R {
    use hoh_core::lifecycle::AttemptState::{Prepared, Running, Starting};
    use hoh_core::persistence::{AttemptFacts, AttemptMove};
    let seed =
        format!("{ATTACH_WORLD} UPDATE tasks SET state='LEASED', writer=0 WHERE task_id='T1';");
    seeded_fixture(&seed, |case| {
        let store = case.host.store();
        let id = "early-attempt";
        case.runtime
            .block_on(store.create_attempt(f13::new_attempt(id, "T1", Some("sd"))))?;
        for (from, to) in [(Prepared, Starting), (Starting, Running)] {
            case.runtime.block_on(store.move_attempt(AttemptMove {
                attempt_id: id.into(),
                from,
                to,
                facts: AttemptFacts {
                    started_at: Some("2026-11-07T00:00:01Z".into()),
                    ..Default::default()
                },
            }))?;
        }
        sqlite(
            &case.project.join(".hoh/state.db"),
            "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.executescript(sys.stdin.read()); c.commit()",
            "UPDATE tasks SET state='RUNNING' WHERE task_id='T1';",
        )?;
        let running = "SELECT count(*) FROM attempts a JOIN tasks t ON a.task_id=t.task_id WHERE a.state='RUNNING' AND t.state='RUNNING'";
        assert_eq!(scalar(case.project, running)?, "1");
        assert_eq!(
            scalar(
                case.project,
                "SELECT count(*) FROM events WHERE run_id='R' AND kind IN ('attempt.created','attempt.moved')"
            )?,
            "3"
        );
        let mut s = case.open()?;
        let trace = case.wait(|t| t.iter().any(|l| l == "stable"))?;
        assert!(
            trace
                .iter()
                .any(|l| l.contains("/runs/R/timeline?") && l.contains("attempt_id=early-attempt"))
        );
        let screen = pty::focus_role(&mut s.pty, 30, 100, "developer")?;
        assert_eq!(scalar(case.project, running)?, "1");
        assert_eq!(
            scalar(
                case.project,
                "SELECT count(*) FROM events WHERE run_id='R' AND kind NOT IN ('attempt.created','attempt.moved')"
            )?,
            "0"
        );
        // The left Workspace also contains the lifecycle rows.
        use unicode_width::UnicodeWidthStr as _;
        assert!(
            !screen.contains("当前 Attempt 未解析")
                && screen
                    .lines()
                    .any(|line| line.match_indices(id).any(|(i, _)| line[..i].width() >= 44)),
            "{screen}"
        );
        assert_eq!(s.detach()?, Some(0));
        Ok(())
    })
}

/// AC-011-02 shape, with a real reused session on the product host. Keep A2
/// active, push its creation and public content completely out of the window,
/// then attach a fresh TUI. Only explicit session filtering may reveal A1.
#[test]
fn t10tx_focus_active_attempt_known_when_its_creation_is_outside_the_window_pty() -> R {
    let world = world::World::named("t10c-focus")?;
    world.commit_project(&world::fixture_spec())?;
    world.configure(&T010_TEAM, "")?;
    world.register()?;
    world.verifier(
        "qa",
        &world::Verifier {
            checks: vec![world::fixture_spec()[0].criteria[0].check_id()],
            ..world::Verifier::default()
        },
    )?;
    let old = "PREVIOUS_ATTEMPT_TEXT";
    let active = "ACTIVE_ATTEMPT_TEXT";
    let gate = "t10c-hold-active";
    world.setting(
        &["commander", "plan"],
        json!([
            {"suffix":"t1","role":"developer","writer":true},
            {"suffix":"t2","role":"developer","writer":true}
        ]),
    )?;
    world.setting(
        &["developer", "tasks"],
        json!({
            "t1":{"public_text":old,"commit":true},
            "t2":{"public_text":active,"assistant_first":true,"hold_gate":gate,"commit":true}
        }),
    )?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(world.start_host())?;
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> R {
        world.seed_spec()?;
        let run = runtime.block_on(world::start_run(&host, "t10c-focus", "focus history"))?;
        let first = format!("{run}-t1/attempt-1");
        let current = format!("{run}-t2/attempt-1");
        world.wait(&format!("SELECT count(*) FROM events WHERE run_id='{run}' AND kind='public.message' AND json_extract(payload_json,'$.attempt_id')='{current}' AND json_extract(payload_json,'$.text')='{active}'"),"1",Duration::from_secs(75))?;
        let session = |a: &str| {
            world.query(&format!(
                "SELECT session_id FROM attempts WHERE attempt_id='{a}'"
            ))
        };
        let reused = session(&first)?;
        assert!(!reused.is_empty());
        assert_eq!(session(&current)?, reused);
        let case = Case {
            project: &world.project(),
            root: world.root(),
            runtime: &runtime,
            host: &host,
            project_id: world.query("SELECT project_id FROM projects")?,
        };
        let padded = case.append(
            &run,
            "focus-padding",
            1101,
            ProducedEventKind::PublicMessage,
        )?;
        let running = || {
            world.query(&format!(
                "SELECT state FROM attempts WHERE attempt_id='{current}'"
            ))
        };
        assert_eq!(running()?, "RUNNING");
        let (rows, cols) = (40, 180);
        let mut pty = Pty::new(rows, cols)?;
        let mut child = world.hoh_pty(&pty, &["attach", &run])?;
        // The view follows the Run past the padding. Its last line itself may never be drawn: a commander turn of the
        // host's own can put a whole screen of events behind it before this TUI attaches (FLAKE-114).
        pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.split("已跟到 ")
                .nth(1)
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|seq| seq.parse::<i64>().ok())
                .is_some_and(|seq| seq >= padded)
        })?;
        t010_palette(&mut pty, rows, cols, "团队")?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.contains("团队 ·") && s.contains("developer")
        })?;
        pty.send(b"\x1b[B\x1b[B\r")?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.contains("选择聚焦") && s.contains("developer")
        })?;
        pty.send(b"\x1b[B\r")?;
        let focused = pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.contains("聚焦 developer") && s.contains(active)
        })?;
        assert!(
            focused.contains(&current) && !focused.contains(&first) && !focused.contains(old),
            "{focused}"
        );
        t010_palette(&mut pty, rows, cols, "聚焦 会话筛选")?;
        // A Run-scoped session filter exhausts the first index window on
        // unrelated activity. Do not read through that window automatically.
        let empty = pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.contains("会话筛选") && s.contains("更早内容未载入")
        })?;
        assert!(!empty.contains(old) && !empty.contains(active), "{empty}");
        pty.send(b"\x1b[5~")?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| {
            s.contains("会话筛选")
                && s.contains(old)
                && s.contains(active)
                && s.contains(&first)
                && s.contains(&current)
        })?;
        assert_eq!(running()?, "RUNNING");
        pty.send(b"\x03")?;
        pty::screen_until(&pty, rows, cols, WAIT, |s| s.contains("脱离"))?;
        pty.send(b"\r")?;
        assert_eq!(exit_within(&mut child, WAIT)?.code(), Some(0));
        pty.drained(WAIT)?;
        Ok(())
    }));
    let release = std::fs::write(world.fakes().join(gate), b"go\n");
    runtime.block_on(host.shutdown());
    release?;
    outcome.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

mod diagnostic;
mod retained;

#[test]
fn test_064_02_retained_descriptors_and_body_bytes() -> R {
    retained::both_stores_filled()
}

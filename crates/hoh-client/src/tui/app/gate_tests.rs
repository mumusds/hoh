//! M4-T04 gaps A (T04GA-R-255, DC-T04-GAPS R45 to R48): a getRun answer reaches the shell by six ways that nothing orders.
//! An older one never replaces what a newer one or an event showed, whichever way each came. What is judged is read from
//! the drawn screens only.

use super::*;
use crate::tui::t10tx_tests::{Peer, R, reply};
use crate::tui::tests::screen;
use crate::tui::{Got, Link, dispatch_one, feed, pages, resolve_target, set_mode, take_events};
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// By which function of the shell an answer comes in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// The reader thread's window (`take_events`).
    Window,
    /// The background refresh (`pages::poll`).
    Refresh,
    /// The worker's result of a SetMode (`set_mode`).
    SetMode,
    /// The worker's result of an answered question (`answer_question`).
    Answered,
    /// The draw thread's own read for `@role` (`resolve_target`).
    Target,
    /// The draw thread's own read for the next mode (`dispatch_one`).
    Cycle,
}

const WAYS: [Way; 6] = [
    Way::Window,
    Way::Refresh,
    Way::SetMode,
    Way::Answered,
    Way::Target,
    Way::Cycle,
];

/// What the shell shows of the answers and events, as its screens say it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shown {
    h: String,
    /// The top bar, the status line and the bottom bar.
    mode: [String; 3],
    label: String,
    held: String,
    question: String,
    team: String,
}

fn shown(h: i64, mode: &str, label: &str, held: usize, question: &str, team: &str) -> Shown {
    Shown {
        h: format!("H{h}"),
        mode: [mode, mode, mode.split(' ').next().unwrap_or(mode)].map(str::to_owned),
        label: label.to_owned(),
        held: if held == 0 {
            String::new()
        } else {
            format!("证明等待 {held}")
        },
        question: question.to_owned(),
        team: team.to_owned(),
    }
}

fn held(attempt: &str, holders: usize) -> Value {
    let one = json!({"pid":41,"comm":"codex","start_ticks":9,"started_at":null,"reason":"unreadable_not_excluded"});
    json!({"attempt_id":attempt,"holders":vec![one; holders],"more":0})
}

fn answer(h: i64, mode: &str, label: &str, waits: &[(&str, usize)], q: &str, agent: &str) -> Value {
    let waits: Vec<_> = waits.iter().map(|(id, n)| held(id, *n)).collect();
    json!({"run_id":"R","state":"RUNNING","revision":h,"watermark":h,"projection":{
        "mode":mode,"label":label,"proof_held":waits,"progress":{},"ui":{},"degraded_tracking":[],
        "questions":[{"question_id":q,"text":q,"choices":[{"choice_id":"a","label":"yes"}]}],
        "active_roles":["developer"],
        "team":[{"role":"developer","agent":agent,"role_epoch":h,"session_id":format!("S{h}")}]}})
}

/// The Run at 2 and at 3: nothing of the two is the same.
fn two() -> (Value, Shown) {
    let value = answer(2, "BUILD", "进行中", &[("A1", 2)], "second?", "claude");
    let is = shown(2, "BUILD", "进行中", 2, "second?", "claude");
    (value, is)
}

fn three() -> (Value, Shown) {
    let value = answer(
        3,
        "PLAN",
        "已阻塞",
        &[("A1", 1), ("A2", 4)],
        "third?",
        "codex",
    );
    let is = shown(3, "PLAN", "已阻塞", 5, "third?", "codex");
    (value, is)
}

fn event(seq: i64, kind: &str, payload: Value) -> Value {
    json!({"seq":seq,"run_id":"R","project_id":"P","event_id":format!("E{seq}"),"kind":kind,"payload":payload})
}

fn mode_event(seq: i64, kind: &str, from: &str, to: &str) -> Value {
    event(
        seq,
        kind,
        json!({"from":from,"to":to,"command_id":format!("C{seq}")}),
    )
}

fn window(snapshot: &Value, events: Vec<Value>) -> feed::Window {
    feed::Window {
        events,
        mode: None,
        bindings: Vec::new(),
        older: false,
        inputs: None,
        snapshot: snapshot.clone(),
    }
}

struct Shell {
    app: App,
    peer: Peer,
}

impl Shell {
    /// Attached the product's way: the attach's own answer is shown before its window comes.
    fn attached(first: &Value) -> R<Shell> {
        let peer = Peer::new()?;
        let dir = tempfile::tempdir()?;
        let mut app = App::new("p".into(), History::load(dir.path())).with_global_root(None);
        app.attach(
            "R",
            first["projection"]["label"].as_str().unwrap_or_default(),
        );
        app.projection(first);
        app.mark_stale();
        Ok(Shell { app, peer })
    }

    /// The same after a first window at 1 and an event of it: the next window is a reconnect's (`run.last` is not 0).
    fn again(first: &Value) -> R<Shell> {
        let mut shell = Shell::attached(&answer(1, "AUTO", "排队", &[], "first?", "claude"))?;
        let one = answer(1, "AUTO", "排队", &[], "first?", "claude");
        shell.installs(window(
            &one,
            vec![event(1, "future.kind", json!({"summary":"one"}))],
        ))?;
        shell.comes(Way::Refresh, first)?;
        Ok(shell)
    }

    fn link(&self) -> (std::sync::mpsc::Sender<Got>, Link) {
        let (put, events) = std::sync::mpsc::channel();
        let link = Link {
            project_events: false,
            connection: Arc::clone(&self.peer.conn.connection),
            run_id: "R".to_owned(),
            events,
            budget: Default::default(),
            stop: Default::default(),
        };
        (put, link)
    }

    fn installs(&mut self, window: feed::Window) -> R {
        let (put, link) = self.link();
        put.send(Got::Window(Box::new(window)))?;
        take_events(&mut self.app, &link);
        Ok(())
    }

    fn comes(&mut self, way: Way, value: &Value) -> R {
        let id = self.app.open_control("暂停");
        let accepted = || Some(Ok(json!({"run_id":"R","status":"ACCEPTED"})));
        let mode = value["projection"]["mode"].as_str().unwrap_or_default();
        let conn = &self.peer.conn;
        match way {
            Way::Window => self.installs(window(value, Vec::new()))?,
            Way::Refresh => {
                self.app.pages.refresh(&conn.connection, "R");
                let (mut socket, path) = self.peer.accept()?;
                assert_eq!(path, "/v1/runs/R");
                reply(&mut socket, 200, value.clone())?;
                let start = Instant::now();
                while self.app.pages.snapshot.is_some() {
                    pages::poll(&mut self.app, conn);
                    assert!(start.elapsed() < Duration::from_secs(10), "not taken in");
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            Way::SetMode => set_mode(
                &mut self.app,
                conn,
                &id,
                mode,
                accepted(),
                Some(value.clone()),
            ),
            Way::Answered => crate::tui::answer_question(
                &mut self.app,
                conn,
                &id,
                "Q",
                "a",
                accepted(),
                Some(value.clone()),
            ),
            Way::Target => {
                let request = Request::ResolveTarget {
                    name: "developer".to_owned(),
                    text: "do it".to_owned(),
                    draft: "@developer do it".to_owned(),
                    role_only: true,
                };
                let run = Some(Ok(Some(value.clone())));
                resolve_target(&mut self.app, conn, &id, request, run, Some("R"));
                self.app.take_bound_requests();
            }
            Way::Cycle => {
                let (_put, link) = self.link();
                let (jobs, _taken) = std::sync::mpsc::channel();
                let (app, peer) = (&mut self.app, &self.peer);
                let sent = std::thread::scope(|s| {
                    s.spawn(|| {
                        let (mut socket, path) = peer.accept().expect("the read for the next mode");
                        assert_eq!(path, "/v1/runs/R");
                        reply(&mut socket, 200, value.clone()).expect("answered");
                    });
                    let mut link = Some(link);
                    dispatch_one(app, conn, &mut link, &jobs, id, Request::CycleMode)
                });
                assert!(sent, "the next mode was not asked for");
            }
        }
        Ok(())
    }

    fn sees(&mut self) -> Shown {
        let rows = screen(&self.app, 160, 40);
        let part = |row: &str, from: &str| -> String {
            let (_, rest) = row.split_once(from).unwrap_or_default();
            let end = rest.find(['│', '|']).unwrap_or(rest.len());
            rest[..end].trim().to_owned()
        };
        let first = |sign: &str| rows.iter().find(|row| row.contains(sign)).cloned();
        let top = first(" run R ").unwrap_or_else(|| panic!("no top bar: {rows:#?}"));
        let line = rows
            .iter()
            .find(|row| {
                row.split(['│', '|']).any(|t| {
                    t.trim()
                        .strip_prefix('H')
                        .is_some_and(|n| n.parse::<i64>().is_ok())
                })
            })
            .unwrap_or_else(|| panic!("no status line: {rows:#?}"));
        let cells: Vec<_> = line.split(['│', '|']).map(str::trim).collect();
        let bottom = rows.last().expect("a last row");
        let question = part(&first("问题：").unwrap_or_default(), "问题：");
        let label = part(&top, " run R ");
        let waits = bottom
            .split(['·', '│', '|'])
            .map(str::trim)
            .find(|t| t.starts_with("证明等待"));
        self.app.apply_action(Action::Team);
        let team = screen(&self.app, 160, 40);
        let member = team
            .iter()
            .find(|row| {
                row.contains("developer") && (row.contains("claude") || row.contains("codex"))
            })
            .unwrap_or_else(|| panic!("no member: {team:#?}"));
        let agent = if member.contains("codex") {
            "codex"
        } else {
            "claude"
        };
        self.app.key(crate::tui::tests::key(KeyCode::Esc));
        Shown {
            h: cells
                .iter()
                .find(|t| {
                    t.strip_prefix('H')
                        .is_some_and(|n| n.parse::<i64>().is_ok())
                })
                .map(|t| (*t).to_owned())
                .unwrap_or_default(),
            mode: [
                part(&top, " 模式 "),
                cells
                    .iter()
                    .find(|t| !t.is_empty())
                    .map(|t| (*t).to_owned())
                    .unwrap_or_default(),
                bottom
                    .trim()
                    .split(' ')
                    .next()
                    .unwrap_or_default()
                    .to_owned(),
            ],
            label: label.split(' ').next().unwrap_or_default().to_owned(),
            held: waits.unwrap_or_default().to_owned(),
            question,
            team: agent.to_owned(),
        }
    }
}

/// R45, R48: for each way in, both orders beside every other way, on a first attach and on a reconnect.
#[test]
fn t04ga_r255_an_older_answer_replaces_nothing_whichever_way_it_comes() -> R {
    let ((old, at_two), (new, at_three)) = (two(), three());
    let mut wrong = Vec::new();
    for reconnect in [false, true] {
        for older in WAYS {
            for newer in WAYS {
                for late in [false, true] {
                    let mut shell = if reconnect {
                        Shell::again(&old)?
                    } else {
                        Shell::attached(&old)?
                    };
                    let mut steps = vec![("attached", shell.sees(), &at_two)];
                    let turns = if late {
                        [(newer, &new, &at_three), (older, &old, &at_three)]
                    } else {
                        [(older, &old, &at_two), (newer, &new, &at_three)]
                    };
                    for (way, value, is) in turns {
                        shell.comes(way, value)?;
                        steps.push(("then", shell.sees(), is));
                    }
                    for (i, (_, seen, is)) in steps.iter().enumerate() {
                        if seen != *is {
                            wrong.push(format!(
                                "reconnect {reconnect}, 2 by {older:?}, 3 by {newer:?}, late {late}, step {i}:\n  seen {seen:?}\n  not  {is:?}"
                            ));
                        }
                    }
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong steps:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    Ok(())
}

/// R45: an answer of the shown one's own watermark is taken: the host's book of proofs held is ahead of its events, so two
/// answers of one watermark are not always the same.
#[test]
fn t04ga_r255_an_answer_of_the_same_watermark_is_taken() -> R {
    let (old, at_two) = two();
    let waits = [("A1", 1), ("A2", 4)];
    let again = answer(2, "BUILD", "进行中", &waits, "second?", "claude");
    let is = shown(2, "BUILD", "进行中", 5, "second?", "claude");
    for reconnect in [false, true] {
        for way in WAYS {
            let mut shell = if reconnect {
                Shell::again(&old)?
            } else {
                Shell::attached(&old)?
            };
            assert_eq!(shell.sees(), at_two);
            shell.comes(way, &again)?;
            assert_eq!(shell.sees(), is, "reconnect {reconnect}, {way:?}");
        }
    }
    Ok(())
}

/// R46: the Run at 42 is shown, events 43 and 44 are in, then the answer of 43 comes, by each way: it is newer than the one
/// shown, so the rest of it counts, and what event 44 wrote stays.
#[test]
fn t04ga_r255_an_answer_undoes_nothing_an_event_after_it_wrote() -> R {
    let holds = |seq, kind: &str, attempt: &str, n| {
        let mut payload = held(attempt, n);
        payload["code"] = json!("PROOF_HELD");
        event(seq, kind, payload)
    };
    let ended = |seq, kind: &str| event(seq, kind, json!({"attempt_id":"A1"}));
    let cases = [
        (
            "mode_changed",
            mode_event(44, "run.mode_changed", "BUILD", "PLAN"),
            vec![("A1", 2)],
            ("PLAN", 2),
        ),
        (
            "mode_change_pending",
            mode_event(44, "run.mode_change_pending", "BUILD", "PLAN"),
            vec![("A1", 2)],
            ("BUILD · 待 PLAN", 2),
        ),
        (
            "holders of one, the other's from the answer",
            holds(44, "cancel.diagnostic", "A1", 5),
            vec![("A1", 2), ("A2", 1)],
            ("BUILD", 6),
        ),
        (
            "reaped",
            ended(44, "runner.reaped"),
            vec![("A1", 2)],
            ("BUILD", 0),
        ),
        (
            "the run ended",
            event(44, "run.cancelled", json!({})),
            vec![("A1", 2), ("A2", 1)],
            ("BUILD", 0),
        ),
    ];
    let mut wrong = Vec::new();
    for (name, last, waits, (mode, count)) in cases {
        for way in WAYS {
            // A window at 43 comes after no event of 44: the stream goes on from the window.
            if way == Way::Window {
                continue;
            }
            let first = answer(42, "BUILD", "进行中", &[("A1", 2)], "42?", "claude");
            let mut shell = Shell::attached(&first)?;
            shell.installs(window(
                &first,
                vec![event(41, "future.kind", json!({"summary":"x"}))],
            ))?;
            shell
                .app
                .event(&event(43, "future.kind", json!({"summary":"y"})));
            shell.app.event(&last);
            shell.comes(way, &answer(43, "BUILD", "已阻塞", &waits, "43?", "codex"))?;
            let is = shown(43, mode, "已阻塞", count, "43?", "codex");
            let seen = shell.sees();
            if seen != is {
                wrong.push(format!(
                    "{name}, 43 by {way:?}:\n  seen {seen:?}\n  not  {is:?}"
                ));
            }
            // The next answer holds event 44 and whatever came after it: it counts as a whole.
            shell.comes(
                way,
                &answer(45, "AUTO", "进行中", &[("A3", 1)], "45?", "claude"),
            )?;
            let seen = shell.sees();
            let is = shown(45, "AUTO", "进行中", 1, "45?", "claude");
            if name != "mode_change_pending" && seen != is {
                wrong.push(format!(
                    "{name}, 45 by {way:?}:\n  seen {seen:?}\n  not  {is:?}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// The other side of R46: the answer of 45 is shown before the stream brings 43 and 44, which it holds already.
#[test]
fn t04ga_r255_an_event_the_shown_answer_holds_already_undoes_nothing_of_it() -> R {
    let first = answer(42, "BUILD", "进行中", &[], "42?", "claude");
    let mut shell = Shell::attached(&first)?;
    shell.installs(window(&first, Vec::new()))?;
    let now = answer(45, "AUTO", "已阻塞", &[("A2", 1)], "45?", "codex");
    shell.comes(Way::Refresh, &now)?;
    let is = shown(45, "AUTO", "已阻塞", 1, "45?", "codex");
    assert_eq!(shell.sees(), is);
    for past in [
        mode_event(43, "run.mode_change_pending", "BUILD", "PLAN"),
        mode_event(44, "run.mode_changed", "BUILD", "PLAN"),
        event(45, "cancel.diagnostic", held("A1", 3)),
    ] {
        shell.app.event(&past);
        assert_eq!(shell.sees(), is, "after {past}");
    }
    shell
        .app
        .event(&mode_event(46, "run.mode_change_pending", "AUTO", "BUILD"));
    assert_eq!(
        shell.sees().mode,
        ["AUTO · 待 BUILD", "AUTO · 待 BUILD", "AUTO"]
    );
    shell
        .app
        .event(&mode_event(47, "run.mode_changed", "AUTO", "BUILD"));
    assert_eq!(shell.sees().mode, ["BUILD"; 3]);
    Ok(())
}

/// R47: the window of 2 comes after the answer of 3. Its pending mode is shown unless what is shown decided it.
#[test]
fn t04ga_r255_an_older_windows_pending_mode_is_shown_until_it_is_decided() -> R {
    for reconnect in [false, true] {
        for (mode, is) in [
            ("BUILD", "BUILD · 待 PLAN"),
            ("PLAN", "PLAN"),
            ("AUTO", "AUTO"),
        ] {
            let (old, _) = two();
            let mut shell = if reconnect {
                Shell::again(&old)?
            } else {
                Shell::attached(&old)?
            };
            let new = answer(3, mode, "已阻塞", &[], "third?", "codex");
            shell.comes(Way::Refresh, &new)?;
            let pending = mode_event(2, "run.mode_change_pending", "BUILD", "PLAN");
            let mut late = window(&old, vec![pending.clone()]);
            late.mode = Some(pending);
            shell.installs(late)?;
            assert_eq!(
                shell.sees(),
                shown(3, is, "已阻塞", 0, "third?", "codex"),
                "reconnect {reconnect}, {mode} at 3"
            );
        }
        // The person's own request, accepted by 3, is newer than the window that knows of none.
        let (old, _) = two();
        let mut shell = if reconnect {
            Shell::again(&old)?
        } else {
            Shell::attached(&old)?
        };
        let id = shell.app.open_control("暂停");
        let read = answer(3, "BUILD", "进行中", &[], "third?", "codex");
        let accepted = Some(Ok(
            json!({"run_id":"R","command_id":"C3","status":"ACCEPTED"}),
        ));
        set_mode(
            &mut shell.app,
            &shell.peer.conn,
            &id,
            "PLAN",
            accepted,
            Some(read),
        );
        let is = shown(3, "BUILD · 待 PLAN", "进行中", 0, "third?", "codex");
        assert_eq!(shell.sees(), is, "asked, reconnect {reconnect}");
        shell.installs(window(&old, Vec::new()))?;
        assert_eq!(shell.sees(), is, "the older window, reconnect {reconnect}");
    }
    Ok(())
}

/// The worker's result of a SetMode comes after the events said what became of it: it does not ask again for a mode that a
/// later change replaced.
#[test]
fn t04ga_r255_a_late_result_of_a_request_does_not_wait_for_what_events_decided() -> R {
    let first = answer(42, "BUILD", "进行中", &[], "42?", "claude");
    let mut shell = Shell::attached(&first)?;
    shell.installs(window(&first, Vec::new()))?;
    let id = shell.app.open_control("暂停");
    for past in [
        mode_event(43, "run.mode_changed", "BUILD", "PLAN"),
        mode_event(44, "run.mode_changed", "PLAN", "AUTO"),
    ] {
        shell.app.event(&past);
    }
    let read = answer(43, "PLAN", "进行中", &[], "42?", "claude");
    let accepted = Some(Ok(
        json!({"run_id":"R","command_id":"C43","status":"ACCEPTED"}),
    ));
    let conn = &shell.peer.conn;
    set_mode(&mut shell.app, conn, &id, "PLAN", accepted, Some(read));
    assert_eq!(shell.sees().mode, ["AUTO"; 3]);
    Ok(())
}

/// An answer about the Run left behind says nothing of the Run attached now, and that one starts without an answer: a lower
/// watermark is the first it shows.
#[test]
fn t04ga_r255_a_new_attachment_starts_without_a_shown_answer() -> R {
    let ((old, at_two), (new, at_three)) = (two(), three());
    for run in ["S", "R"] {
        let mut shell = Shell::attached(&new)?;
        assert_eq!(shell.sees(), at_three);
        shell.app.attach("S", "空闲");
        shell.app.attach(run, "空闲");
        let mut other = old.clone();
        other["run_id"] = json!(run);
        shell.app.projection(&other);
        assert_eq!(shell.app.attached_run_id(), Some(run));
        assert!(
            screen(&shell.app, 160, 40)
                .iter()
                .any(|row| row.contains("H2")),
            "{run}: the first answer of a new attachment is not shown"
        );
    }
    let mut shell = Shell::attached(&old)?;
    let mut left = new.clone();
    left["run_id"] = json!("S");
    for way in [Way::SetMode, Way::Answered] {
        shell.comes(way, &left)?;
        assert_eq!(shell.sees(), at_two, "{way:?}");
    }
    Ok(())
}

/// R47: the older window is installed as the history the stream goes on from, each event once, and its page of inputs does
/// not replace the one of 3.
#[test]
fn t04ga_r255_an_older_window_is_the_history_and_leaves_the_newer_inputs() -> R {
    let page = |h: i64, state: &str| -> hoh_core::persistence::InputsPage {
        let source = json!({"event_id":"E1","event_seq":1,"kind":"input.accepted"});
        let item = json!({"input_id":"in-1","kind":"STEER","state":state,"accept_seq":1,"last_seq":h,"role":"developer",
            "role_epoch":1,"boundary":null,"attempt_id":null,"rejection_reason":null,"rejection_source":null,
            "accept_source":source,"state_source":source,"public_block_id":null});
        serde_json::from_value(json!({"items":[item],"next_cursor":null,"watermark":h}))
            .expect("page")
    };
    let said = |seq| event(seq, "future.kind", json!({"summary":format!("said-{seq}")}));
    for reconnect in [false, true] {
        let ((old, _), (new, at_three)) = (two(), three());
        let mut shell = if reconnect {
            Shell::again(&old)?
        } else {
            Shell::attached(&old)?
        };
        shell.comes(Way::Refresh, &new)?;
        assert!(
            shell
                .app
                .apply_inputs_first_page("R", 3, 100, &page(3, "APPLIED"))
        );
        shell.app.defer_snapshot_refresh();
        let mut late = window(&old, vec![said(1), said(2)]);
        late.inputs = Some((100, page(2, "DELIVERED")));
        shell.installs(late)?;
        assert_eq!(shell.sees(), at_three, "reconnect {reconnect}");
        assert_eq!(
            shell.app.inputs_watermark(),
            Some(3),
            "reconnect {reconnect}"
        );
        shell.app.event(&said(3));
        shell.app.event(&said(4));
        let rows = screen(&shell.app, 160, 40);
        for seq in 1..=4 {
            let of = rows
                .iter()
                .filter(|r| r.contains(&format!("said-{seq}")))
                .count();
            assert_eq!(of, 1, "reconnect {reconnect}: event {seq} in {rows:#?}");
        }
        assert!(
            rows.iter()
                .any(|r| r.contains("in-1") && r.contains("APPLIED")),
            "reconnect {reconnect}: {rows:#?}"
        );
        assert!(
            shell.app.take_snapshot_refresh(),
            "the refresh owed was lost"
        );
    }
    Ok(())
}

/// The next page of the newer inputs is being read when an older window comes with a reconnect: it can be asked for again.
#[test]
fn t04ga_r255_an_older_window_leaves_the_next_page_of_newer_inputs_to_be_read() -> R {
    let ((old, _), (new, _)) = (two(), three());
    let mut shell = Shell::again(&old)?;
    shell.comes(Way::Refresh, &new)?;
    let page = serde_json::from_value(json!({"items":[],"next_cursor":"c2","watermark":3}))?;
    assert!(shell.app.apply_inputs_first_page("R", 3, 100, &page));
    for turn in 0..2 {
        screen(&shell.app, 160, 40);
        shell.app.key(crate::tui::tests::key(KeyCode::PageUp));
        let next = shell.app.take_pending_inputs_page();
        let next = next.ok_or_else(|| format!("turn {turn}: the next page is not asked for"))?;
        assert_eq!(
            (next.watermark, next.cursor.as_str()),
            (3, "c2"),
            "turn {turn}"
        );
        crate::tui::load_next_inputs_page(&mut shell.app, &shell.peer.conn, next);
        shell.installs(window(
            &old,
            vec![event(1, "future.kind", json!({"summary":"one"}))],
        ))?;
    }
    Ok(())
}

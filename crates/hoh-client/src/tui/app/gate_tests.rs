//! M4-T04 gaps A (T04GA-R-255, DC-T04-GAPS R45 to R48): a getRun answer reaches the shell by six ways that nothing orders.
//! An older one never replaces what a newer one or an event showed, whichever way each came. What is judged is read from
//! the drawn screens only.

use super::*;
use crate::tui::t10tx_tests::{Peer, R, reply};
use crate::tui::tests::screen;
use crate::tui::{Got, Link, dispatch_one, feed, pages, resolve_target, set_mode, take_events};
use serde_json::json;
use std::io::{BufRead as _, BufReader, ErrorKind, Read as _};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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
    /// The worker's one read for the next mode, when the read after the 202 fails (`execute`).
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
        "mode":mode,"mode_pending":null,"label":label,"proof_held":waits,"progress":{},"ui":{},"degraded_tracking":[],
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
        bindings: Vec::new(),
        older: false,
        inputs: None,
        snapshot: snapshot.clone(),
    }
}

/// `answer` with a change to `to` waiting, asked for by the event `seq`.
fn waiting(mut answer: Value, to: &str, seq: i64) -> Value {
    answer["projection"]["mode_pending"] = json!({"to":to,"seq":seq});
    answer
}

/// What the shell asked its host: a getRun, or a SetMode with its target and `expected_revision`.
type Asked = Option<(String, i64)>;

fn target_of(command: &Value) -> (String, i64) {
    assert_eq!(command["kind"], "SetMode", "{command}");
    let mode = command["payload"]["mode"].as_str().expect("a mode");
    let revision = command["expected_revision"].as_i64().expect("a revision");
    (mode.to_owned(), revision)
}

/// One request read whole: the command it posts, `None` for the Run's getRun.
fn command_of(socket: &mut std::os::unix::net::UnixStream) -> R<Option<Value>> {
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(Duration::from_secs(6)))?;
    let mut from = BufReader::new(socket);
    let (mut first, mut length) = (String::new(), 0);
    from.read_line(&mut first)?;
    loop {
        let mut line = String::new();
        from.read_line(&mut line)?;
        let line = line.trim().to_ascii_lowercase();
        if line.is_empty() {
            break;
        }
        if let Some(n) = line.strip_prefix("content-length:") {
            length = n.trim().parse()?;
        }
    }
    let mut body = vec![0; length];
    from.read_exact(&mut body)?;
    if first.starts_with("GET /v1/runs/R ") {
        return Ok(None);
    }
    assert!(first.starts_with("POST /v1/commands "), "{first}");
    Ok(Some(serde_json::from_slice(&body)?))
}

/// The host's answer when it cannot read now.
fn busy() -> (u16, Value) {
    (
        503,
        json!({"code":"DB_BUSY","message":"busy","retryable":true}),
    )
}

struct Shell {
    app: App,
    peer: Peer,
    /// The mode each Shift+Tab submitted ([`Way::Cycle`]).
    submitted: Vec<String>,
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
        Ok(Shell {
            app,
            peer,
            submitted: Vec::new(),
        })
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
                let mut posted = false;
                let asked = self.asks(id, Request::CycleMode, |command| {
                    posted |= command.is_some();
                    match command {
                        Some(_) => (202, json!({"run_id":"R","status":"ACCEPTED"})),
                        None if posted => busy(),
                        None => (200, value.clone()),
                    }
                })?;
                let mode = asked
                    .into_iter()
                    .find_map(|asked| Some(asked?.0))
                    .expect("the next mode was not asked for");
                self.submitted.push(mode);
            }
        }
        Ok(())
    }

    /// `request` as the event loop does it: [`dispatch_one`], the worker's own `execute`, the effect taken in. `host`
    /// answers what comes over the socket: a getRun (`None`) or a command. What was asked, in order.
    fn asks(
        &mut self,
        id: String,
        request: Request,
        mut host: impl FnMut(Option<&Value>) -> (u16, Value) + Send,
    ) -> R<Vec<Asked>> {
        let (_put, link) = self.link();
        let (mut link, conn) = (Some(link), &self.peer.conn);
        let (app, listener) = (&mut self.app, &self.peer.listener);
        let (jobs, taken) = std::sync::mpsc::channel();
        let done = AtomicBool::new(false);
        std::thread::scope(|s| -> R<Vec<Asked>> {
            let served = s.spawn(|| {
                let mut asked = Vec::new();
                while !done.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut socket, _)) => {
                            let command = command_of(&mut socket).expect("a request");
                            asked.push(command.as_ref().map(target_of));
                            let (status, body) = host(command.as_ref());
                            reply(&mut socket, status, body).expect("answered");
                        }
                        Err(e) if e.kind() == ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                        Err(e) => panic!("{e}"),
                    }
                }
                asked
            });
            if dispatch_one(app, conn, &mut link, &jobs, id, request) {
                let effect = crate::tui::execute(taken.try_recv().expect("a job"));
                crate::tui::apply_effect(app, conn, &mut link, effect);
            }
            done.store(true, Ordering::SeqCst);
            Ok(served.join().expect("the host's side"))
        })
    }

    /// The keys, then what they ask of the host ([`Shell::asks`]).
    fn keys(
        &mut self,
        keys: &[KeyCode],
        host: impl FnMut(Option<&Value>) -> (u16, Value) + Send,
    ) -> R<Vec<Asked>> {
        for code in keys {
            self.app.key(crate::tui::tests::key(*code));
        }
        let (id, request) = self
            .app
            .take_held_requests()
            .pop()
            .ok_or("nothing asked for")?;
        self.asks(id, request, host)
    }

    /// How many rows say `text`.
    fn rows_with(&self, text: &str) -> usize {
        let rows = screen(&self.app, 160, 40);
        rows.iter().filter(|row| row.contains(text)).count()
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
            if seen != is {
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

/// R47, R53: the window of 2 comes after the answer of 3. It leaves the mode alone: what waits at 3 is what that answer says.
#[test]
fn t04ga_r255_an_older_window_says_nothing_of_the_mode() -> R {
    for reconnect in [false, true] {
        for (mode, waits, is) in [
            ("BUILD", Some(("PLAN", 2)), "BUILD · 待 PLAN"),
            ("BUILD", Some(("AUTO", 3)), "BUILD · 待 AUTO"),
            ("BUILD", None, "BUILD"),
            ("PLAN", None, "PLAN"),
            ("AUTO", None, "AUTO"),
        ] {
            let (old, _) = two();
            let old = waiting(old, "PLAN", 2);
            let mut shell = if reconnect {
                Shell::again(&old)?
            } else {
                Shell::attached(&old)?
            };
            let mut new = answer(3, mode, "已阻塞", &[], "third?", "codex");
            if let Some((to, seq)) = waits {
                new = waiting(new, to, seq);
            }
            shell.comes(Way::Refresh, &new)?;
            let pending = mode_event(2, "run.mode_change_pending", "BUILD", "PLAN");
            shell.installs(window(&old, vec![pending]))?;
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
        let read = waiting(read, "PLAN", 3);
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

/// R53: a 202 whose getRun could not be read, and an answer without `mode_pending`: nothing is guessed, nothing waits. The
/// event then says what does.
#[test]
fn test_010_02_what_no_answer_or_event_said_does_not_wait() -> R {
    let (first, _) = two();
    let mut without = answer(3, "BUILD", "进行中", &[], "second?", "claude");
    without["projection"]
        .as_object_mut()
        .ok_or("projection")?
        .remove("mode_pending");
    for read in [None, Some(without)] {
        let mut shell = Shell::attached(&first)?;
        shell.installs(window(&first, Vec::new()))?;
        let id = shell.app.open_control("模式");
        let accepted = Some(Ok(
            json!({"run_id":"R","command_id":"C4","status":"ACCEPTED"}),
        ));
        set_mode(
            &mut shell.app,
            &shell.peer.conn,
            &id,
            "PLAN",
            accepted,
            read,
        );
        assert_eq!(shell.sees().mode, says("BUILD"));
        assert_eq!(shell.app.next_mode(), "AUTO");
        shell
            .app
            .event(&mode_event(4, "run.mode_change_pending", "BUILD", "PLAN"));
        assert_eq!(shell.sees().mode, says("BUILD · 待 PLAN"));
        assert_eq!(shell.app.next_mode(), "BUILD");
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

/// The three places of a screen that say the mode: the last one says only the mode that took effect.
fn says(label: &str) -> [String; 3] {
    shown(0, label, "", 0, "", "").mode
}

/// R53, T04GA-R-300: PLAN waited at 2, asked for AUTO by another client, AUTO took effect. The answer of 8 says so, whether
/// the window of 2 came before it or comes after it: nothing waits, and PLAN is next.
#[test]
fn test_010_02_an_answer_that_says_nothing_waits_ends_what_an_older_window_said() -> R {
    let pending = mode_event(2, "run.mode_change_pending", "BUILD", "PLAN");
    let old = waiting(two().0, "PLAN", 2);
    let new = answer(8, "AUTO", "进行中", &[], "8?", "codex");
    for reconnect in [false, true] {
        for late in [false, true] {
            let mut shell = if reconnect {
                Shell::again(&old)?
            } else {
                Shell::attached(&old)?
            };
            for window_comes in if late { [false, true] } else { [true, false] } {
                if window_comes {
                    shell.installs(window(&old, vec![pending.clone()]))?;
                } else {
                    shell.comes(Way::Refresh, &new)?;
                }
            }
            let seen = shell.sees().mode;
            shell.comes(Way::Cycle, &new)?;
            assert_eq!(
                (seen, shell.submitted),
                (says("AUTO"), vec!["PLAN".to_owned()]),
                "reconnect {reconnect}, the window last {late}"
            );
        }
    }
    Ok(())
}

/// R53, T04GA-R-301: the person asks for AUTO (event 2), then for PLAN (event 3), whose answer is read at 3; the event of
/// the first request comes only then. PLAN still waits, and BUILD is next.
#[test]
fn test_010_02_a_late_event_of_a_replaced_request_changes_nothing() -> R {
    let first = answer(1, "BUILD", "进行中", &[], "1?", "claude");
    let asked = waiting(answer(3, "BUILD", "进行中", &[], "1?", "claude"), "PLAN", 3);
    let auto = mode_event(2, "run.mode_change_pending", "BUILD", "AUTO");
    for late in [false, true] {
        let mut shell = Shell::attached(&first)?;
        shell.installs(window(&first, Vec::new()))?;
        if !late {
            shell.app.event(&auto);
        }
        let id = shell.app.open_control("模式");
        let accepted = Some(Ok(
            json!({"run_id":"R","command_id":"C3","status":"ACCEPTED"}),
        ));
        let conn = &shell.peer.conn;
        let read = Some(asked.clone());
        set_mode(&mut shell.app, conn, &id, "PLAN", accepted, read);
        if late {
            shell.app.event(&auto);
        }
        let seen = shell.sees().mode;
        shell.comes(Way::Cycle, &asked)?;
        assert_eq!(
            (seen, shell.submitted),
            (says("BUILD · 待 PLAN"), vec!["BUILD".to_owned()]),
            "the event late {late}"
        );
    }
    Ok(())
}

/// R53: BUILD, PLAN asked for (event 2), BUILD asked for again (event 3). The answer of 3 comes before that event: BUILD is
/// said alone, and AUTO is next.
#[test]
fn test_010_02_a_request_back_to_the_mode_in_effect_leaves_that_mode_alone() -> R {
    let first = answer(1, "BUILD", "进行中", &[], "1?", "claude");
    let back = waiting(
        answer(3, "BUILD", "进行中", &[], "1?", "claude"),
        "BUILD",
        3,
    );
    let plan = mode_event(2, "run.mode_change_pending", "BUILD", "PLAN");
    for way in WAYS.into_iter().filter(|way| *way != Way::Window) {
        let mut shell = Shell::attached(&first)?;
        shell.installs(window(&first, Vec::new()))?;
        shell.app.event(&plan);
        assert_eq!(shell.sees().mode, says("BUILD · 待 PLAN"));
        shell.comes(way, &back)?;
        let seen = shell.sees().mode;
        shell.submitted.clear();
        shell.comes(Way::Cycle, &back)?;
        assert_eq!(
            (seen, shell.submitted),
            (says("BUILD"), vec!["AUTO".to_owned()]),
            "{way:?}"
        );
    }
    Ok(())
}

/// One thing that reaches the client.
#[derive(Debug, Clone, Copy)]
enum Comes {
    Window(i64),
    Event(i64),
    Refresh(i64),
    /// The 202 of its own SetMode, committed at the first seq, with the watermark of the answer read after it.
    Own(i64, Option<i64>),
}

/// The Run at BUILD at 40, then three mode events: whether each took effect or waits, and the mode.
type Past = [(bool, &'static str); 3];

/// The host's rule at `h`: the mode in effect, and the last request after the last change that took effect.
fn at(past: &Past, h: i64) -> (&'static str, Option<(&'static str, i64)>) {
    let (mut mode, mut waits) = ("BUILD", None);
    for (seq, (changed, to)) in (41..=h).zip(*past) {
        if changed {
            (mode, waits) = (to, None);
        } else {
            waits = Some((to, seq));
        }
    }
    (mode, waits)
}

fn answer_at(past: &Past, h: i64) -> Value {
    let (mode, waits) = at(past, h);
    let answer = answer(h, mode, "进行中", &[], "?", "claude");
    match waits {
        Some((to, seq)) => waiting(answer, to, seq),
        None => answer,
    }
}

/// Every way to put `one` and `other` each anywhere among `steps`, whose own order stays.
fn among(steps: &[Comes], one: Comes, other: Comes) -> Vec<Vec<Comes>> {
    let with = |steps: &[Comes], one: Comes| -> Vec<Vec<Comes>> {
        (0..=steps.len())
            .map(|n| [&steps[..n], &[one], &steps[n..]].concat())
            .collect()
    };
    with(steps, one)
        .iter()
        .flat_map(|steps| with(steps, other))
        .collect()
}

/// R54 (2): two clients' requests and one safe point (and a request back to the mode in effect), one window, the stream
/// that goes on from it, a refresh's answer and the answer of the client's own request, in every order they can arrive in,
/// of every watermark. After each step the mode, the waiting one and the next one are the host's at the highest seq known.
#[test]
fn test_010_02_every_order_of_arrival_shows_the_hosts_mode_at_the_newest_seq_known() -> R {
    const PASTS: [Past; 4] = [
        [(false, "PLAN"), (false, "AUTO"), (true, "AUTO")],
        [(false, "AUTO"), (false, "PLAN"), (true, "PLAN")],
        [(false, "PLAN"), (false, "BUILD"), (true, "BUILD")],
        [(false, "PLAN"), (true, "PLAN"), (false, "AUTO")],
    ];
    let peer = Peer::new()?;
    let dir = tempfile::tempdir()?;
    let next = |mode: &str| match mode {
        "PLAN" => "BUILD",
        "BUILD" => "AUTO",
        _ => "PLAN",
    };
    let (mut orders, mut steps_taken, mut wrong) = (0, 0, Vec::new());
    for past in &PASTS {
        let mode_events: Vec<Value> = (41..)
            .zip(past)
            .map(|(seq, (changed, to))| {
                let kind = if *changed {
                    "run.mode_changed"
                } else {
                    "run.mode_change_pending"
                };
                mode_event(seq, kind, at(past, seq - 1).0, to)
            })
            .collect();
        let of = |seq: i64| &mode_events[usize::try_from(seq - 41).expect("a seq from 41 on")];
        let answers: Vec<Value> = (40..=43).map(|h| answer_at(past, h)).collect();
        let answer_of = |h: i64| &answers[usize::try_from(h - 40).expect("an H from 40 on")];
        let own: Vec<Comes> = (41..=43)
            .zip(past)
            .filter(|(_, (changed, _))| !changed)
            .flat_map(|(seq, _)| {
                std::iter::once(None)
                    .chain((seq..=43).map(Some))
                    .map(move |read| Comes::Own(seq, read))
            })
            .collect();
        for (reconnect, hw) in [false, true]
            .into_iter()
            .flat_map(|r| (40..=43).map(move |hw| (r, hw)))
        {
            let stream: Vec<Comes> = std::iter::once(Comes::Window(hw))
                .chain((hw + 1..=43).map(Comes::Event))
                .collect();
            let orders_of = (40..=43)
                .flat_map(|ha| own.iter().map(move |own| (Comes::Refresh(ha), *own)))
                .flat_map(|(refresh, own)| among(&stream, refresh, own));
            for order in orders_of {
                orders += 1;
                let mut app =
                    App::new("p".into(), History::load(dir.path())).with_global_root(None);
                app.attach("R", "进行中");
                app.projection(answer_of(40));
                app.mark_stale();
                if reconnect {
                    let before = event(39, "future.kind", json!({"summary":"before"}));
                    app.install_window(window(answer_of(40), vec![before]));
                }
                let mut known = 40;
                for (n, step) in order.iter().enumerate() {
                    steps_taken += 1;
                    match *step {
                        Comes::Window(h) => {
                            let events = (41..=h).map(|seq| of(seq).clone()).collect();
                            app.install_window(window(answer_of(h), events));
                            known = known.max(h);
                        }
                        Comes::Event(seq) => {
                            app.event(of(seq));
                            known = known.max(seq);
                        }
                        Comes::Refresh(h) => {
                            crate::tui::take_run(&mut app, &peer.conn, answer_of(h));
                            known = known.max(h);
                        }
                        Comes::Own(seq, read) => {
                            let id = app.open_control("模式");
                            let to = past[usize::try_from(seq - 41)?].1;
                            let accepted = json!({"run_id":"R","command_id":format!("C{seq}"),"status":"ACCEPTED"});
                            let run = read.map(|h| answer_of(h).clone());
                            set_mode(&mut app, &peer.conn, &id, to, Some(Ok(accepted)), run);
                            known = known.max(read.unwrap_or_default());
                        }
                    }
                    let (mode, waits) = at(past, known);
                    let waits = waits.map(|(to, _)| to);
                    let label = match waits.filter(|to| *to != mode) {
                        Some(to) => format!("{mode} · 待 {to}"),
                        None => mode.to_owned(),
                    };
                    let is = (label.as_str(), mode, next(waits.unwrap_or(mode)));
                    let (seen, target) = (app.mode_label(), app.next_mode());
                    let seen = (seen.as_str(), app.mode(), target.as_str());
                    if seen != is {
                        wrong.push(format!(
                            "{past:?}, reconnect {reconnect}, {order:?}, step {n}: {seen:?}, not {is:?}"
                        ));
                    }
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {steps_taken} steps in {orders} orders are wrong, the first of them:\n{}",
        wrong.len(),
        wrong[..wrong.len().min(8)].join("\n")
    );
    assert_eq!(
        (orders, steps_taken),
        (14_688, 74_736),
        "the orders there are"
    );
    Ok(())
}

/// What a key did: what was asked of the host, and what the screen then says of the mode and of the refusal.
type Did = (Vec<Asked>, String, usize);

/// R59, T04GA-R-400. BUILD, a write attempt runs, `/plan` is accepted and the getRun after it fails; then Shift+Tab, whose
/// reads fail never, once or twice before one is answered. A failed read asks for nothing and says why; the one that is
/// answered says that PLAN waits, so BUILD is asked for, at the revision of that answer.
#[test]
fn test_010_02_shift_tab_asks_for_the_next_of_the_one_answer_it_read() -> R {
    let first = answer(40, "BUILD", "进行中", &[], "?", "claude");
    let now = waiting(
        answer(41, "BUILD", "进行中", &[], "?", "claude"),
        "PLAN",
        41,
    );
    let accepted = || (202, json!({"run_id":"R","status":"ACCEPTED"}));
    let said = "模式未切换：GONE：the host answered 503";
    let mut wrong = Vec::new();
    for fails in 0..=2 {
        let mut shell = Shell::attached(&first)?;
        shell.installs(window(&first, Vec::new()))?;
        crate::tui::tests::typed(&mut shell.app, "/plan");
        let mut reads = 0;
        let asked = shell.keys(&[KeyCode::Enter], |command| {
            reads += usize::from(command.is_none());
            match command {
                Some(_) => accepted(),
                None if reads == 1 => (200, first.clone()),
                None => busy(),
            }
        })?;
        assert_eq!(asked, [None, Some(("PLAN".to_owned(), 40)), None]);
        // Nothing is guessed: what is known, and what was accepted.
        assert_eq!(shell.sees().mode, says("BUILD"));
        assert_eq!(shell.rows_with("SetMode PLAN 已受理"), 1);
        let mut key = |mut failing: usize| -> R<Did> {
            let mut posted = false;
            let asked = shell.keys(&[KeyCode::BackTab], |command| {
                posted |= command.is_some();
                match command {
                    Some(_) => accepted(),
                    None if failing > 0 || posted => {
                        failing = failing.saturating_sub(1);
                        busy()
                    }
                    None => (200, now.clone()),
                }
            })?;
            let mode = shell.sees().mode[0].clone();
            Ok((asked, mode, shell.rows_with(said)))
        };
        for failed in 1..=fails {
            let did = key(1)?;
            if did != (vec![None], "BUILD".to_owned(), failed) {
                wrong.push(format!("{fails} reads fail, key {failed}: {did:?}"));
            }
        }
        let did = key(0)?;
        let build = Some(("BUILD".to_owned(), 41));
        // The getRun after the 202 fails too: the answer the target came from is what the screen says.
        let is = (vec![None, build, None], "BUILD · 待 PLAN".to_owned(), fails);
        if did != is {
            wrong.push(format!(
                "{fails} reads failed, then one is answered: {did:?}"
            ));
        }
        if shell.rows_with("SetMode BUILD 已受理") != 1 {
            wrong.push(format!("{fails} reads failed: BUILD was not accepted once"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// R59 (1), (3), against a real host's store: another client asks for PLAN after this one's read and before its command.
/// The command names the revision of that read, so it is refused, said once and not sent again; the Run is in the other
/// client's mode.
#[test]
fn test_010_02_another_clients_change_after_the_read_refuses_shift_tab_once() -> R {
    use crate::client;
    let dir = tempfile::Builder::new().prefix("hoh").tempdir_in("/tmp")?;
    let project = dir.path().join("p");
    std::fs::create_dir_all(&project)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let host = runtime.block_on(client::tests::start_when_free(client::tests::config(
        &project,
    )?))?;
    let of = client::running(&project).ok_or("no host")?;
    let submit = |command: Value| {
        client::submit(&project, &of, command).map_err(|f| format!("{}: {}", f.code, f.message))
    };
    let start = json!({"goal":"x","mode":"BUILD","interactive":true});
    let started =
        submit(json!({"expected_revision":0,"kind":"StartRun","run_id":null,"payload":start}))?;
    let run = started["run_id"].as_str().ok_or("no run_id")?;
    // The host's own answers; its Run is the shell's R.
    let read = || -> (u16, Value) {
        let reply = client::call(&of, "GET", &format!("/v1/runs/{run}"), None).expect("getRun");
        let body = reply.json().to_string().replace(run, "R");
        let mut body: Value = serde_json::from_str(&body).expect("json");
        // Only getRun and the command come over this socket, no page of inputs.
        body["projection"]["ui"] = json!({});
        (reply.status, body)
    };
    let first = read().1;
    let at = first["revision"].as_i64().ok_or("revision")?;
    let mut shell = Shell::attached(&first)?;
    shell.installs(window(&first, Vec::new()))?;
    let mut others = Value::Null;
    let asked = shell.keys(&[KeyCode::BackTab], |command| {
        let Some(command) = command else {
            let answer = read();
            if others.is_null() {
                let plan = json!({"expected_revision":at,"kind":"SetMode","run_id":run,"payload":{"mode":"PLAN"}});
                submit(plan).expect("the other client's PLAN");
                others = read().1;
            }
            return answer;
        };
        let body = command.to_string().replace("\"R\"", &format!("\"{run}\""));
        let reply = client::call(&of, "POST", "/v1/commands", Some(body.as_bytes())).expect("POST");
        (reply.status, reply.json())
    })?;
    let now = read().1;
    let refused = shell.rows_with("模式未切换：STALE_REVISION：");
    let of_run = |run: &Value| (run["projection"]["mode"].clone(), run["revision"].clone());
    let left = (of_run(&now), refused);
    runtime.block_on(host.shutdown());
    assert_eq!(others["projection"]["mode"], "PLAN");
    assert_eq!(
        (asked, left),
        (
            vec![None, Some(("AUTO".to_owned(), at))],
            (of_run(&others), 1)
        ),
        "what was asked; the Run's mode and revision, and how often the refusal is said"
    );
    Ok(())
}

/// R59 (2), (3): PLAN waits for all the client knows. The answer to Shift+Tab says that the Run ended, or that nothing
/// waits by not having the key (an older host's); or there is no Run, no mode (also an empty one) or no revision in it, and
/// nothing is asked.
#[test]
fn test_010_02_shift_tab_takes_nothing_that_its_answer_does_not_say() -> R {
    let first = waiting(
        answer(41, "BUILD", "进行中", &[], "?", "claude"),
        "PLAN",
        41,
    );
    let mut ended = answer(42, "BUILD", "已取消", &[], "?", "claude");
    ended["state"] = json!("CANCELLED");
    let without = |field: &str| {
        let mut answer = waiting(
            answer(42, "AUTO", "进行中", &[], "?", "claude"),
            "BUILD",
            42,
        );
        answer["projection"]
            .as_object_mut()
            .expect("object")
            .remove(field);
        answer
    };
    let empty = |mode: &str, waits: &str| {
        waiting(answer(42, mode, "进行中", &[], "?", "claude"), waits, 42)
    };
    let mut no_revision = without("");
    no_revision["revision"] = Value::Null;
    let over = || {
        let body = json!({"code":"ILLEGAL_TRANSITION","message":"ended","retryable":false});
        (409, body)
    };
    let accepted = || (202, json!({"run_id":"R","status":"ACCEPTED"}));
    let gone = json!({"code":"NOT_FOUND","message":"no run","retryable":false});
    let auto = |to: &str| vec![None, Some((to.to_owned(), 42))];
    let nothing = "模式未切换：GONE：read failed";
    let cases = [
        (
            "ended",
            (200, ended),
            over(),
            auto("AUTO"),
            "模式未切换：ILLEGAL_TRANSITION：ended",
        ),
        (
            "no Run",
            (404, gone),
            over(),
            vec![None],
            "模式未切换：GONE：Run 不存在",
        ),
        (
            "no mode",
            (200, without("mode")),
            accepted(),
            vec![None],
            nothing,
        ),
        (
            "an empty mode",
            (200, empty("", "BUILD")),
            accepted(),
            vec![None],
            nothing,
        ),
        (
            "an empty waiting mode",
            (200, empty("AUTO", "")),
            accepted(),
            vec![None],
            nothing,
        ),
        (
            "no revision",
            (200, no_revision),
            accepted(),
            vec![None],
            nothing,
        ),
        (
            "no mode_pending",
            (200, without("mode_pending")),
            accepted(),
            [auto("PLAN"), vec![None]].concat(),
            "SetMode PLAN 已受理",
        ),
    ];
    let mut wrong = Vec::new();
    for (name, read, post, is, said) in cases {
        let mut shell = Shell::attached(&first)?;
        shell.installs(window(&first, Vec::new()))?;
        assert_eq!(shell.sees().mode, says("BUILD · 待 PLAN"));
        let asked = shell.keys(&[KeyCode::BackTab], |command| match command {
            Some(_) => post.clone(),
            None => read.clone(),
        })?;
        let rows = shell.rows_with(said);
        if (&asked, rows) != (&is, 1) {
            wrong.push(format!(
                "{name}: asked {asked:?}, not {is:?}; {rows} rows say {said}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// One mode event: its seq, whether it took effect, the mode.
type Fact = (i64, bool, String);

/// The rule by itself, over the whole list: the mode and the waiting one that `facts` after `h` leave of what the answer of
/// `h` says, and the seqs of those that say it: the last change, and the last request after it.
fn folded(h: i64, facts: &[Fact]) -> ((String, Option<String>), Vec<i64>) {
    let mut facts: Vec<_> = facts.iter().filter(|(seq, ..)| *seq > h).collect();
    facts.sort();
    let mut now = (format!("H{h}"), Some(format!("P{h}")));
    let (mut changed, mut asked) = (None, None);
    for (seq, in_effect, to) in facts {
        if *in_effect {
            now = (to.clone(), None);
            (changed, asked) = (Some(*seq), None);
        } else {
            now.1 = Some(to.clone());
            asked = Some(*seq);
        }
    }
    (now, changed.into_iter().chain(asked).collect())
}

/// Every order of `0..n`.
fn orders(n: usize) -> Vec<Vec<usize>> {
    let mut all = vec![Vec::new()];
    for next in 0..n {
        all = all
            .iter()
            .flat_map(|order: &Vec<usize>| {
                (0..=order.len()).map(move |at| {
                    let mut order = order.clone();
                    order.insert(at, next);
                    order
                })
            })
            .collect();
    }
    all
}

/// R59 (5), T04GA-R-401: of the mode events after H no more than two are kept, and they say what the whole list says: for
/// every history of up to six (each mode of its own name, so a wrong event is seen whatever modes there are), in every
/// order of arrival, after each event, and after an answer of every later H that comes last; up to four events, also after
/// one that comes at any point between them.
#[test]
fn test_010_02_two_mode_events_say_what_the_whole_list_says() -> R {
    let mut shell = Shell::attached(&answer(0, "BUILD", "进行中", &[], "?", "claude"))?;
    let app = &mut shell.app;
    let at = |h: i64| {
        let mut answer = answer(h, "", "进行中", &[], "?", "claude");
        answer["projection"]["mode"] = json!(format!("H{h}"));
        waiting(answer, &format!("P{h}"), h)
    };
    let answers: Vec<Value> = (0..=6).map(at).collect();
    let (mut checked, mut wrong) = (0, Vec::new());
    for n in 0..=6_usize {
        let orders = orders(n);
        for history in 0..1_u32 << n {
            let facts: Vec<Fact> = (0..n)
                .map(|i| (i as i64 + 1, (history >> i) & 1 == 1, format!("M{}", i + 1)))
                .collect();
            for order in &orders {
                let run = app.run.as_mut().ok_or("no run")?;
                run.snapshot = answers[0].clone();
                run.modes.clear();
                let mut come = Vec::new();
                for step in 0..=n {
                    let run = app.run.as_ref().ok_or("no run")?;
                    let kept = (run.snapshot.clone(), run.modes.clone());
                    let mut check = |run: &Attached, h: i64, come: &[Fact]| {
                        let (mode, waits) = mode_state(&run.snapshot, &run.modes);
                        let seen = (
                            mode.unwrap_or_default().to_owned(),
                            waits.map(str::to_owned),
                        );
                        checked += 1;
                        let kept: Vec<i64> = run.modes.keys().copied().collect();
                        if (seen.clone(), kept.clone()) != folded(h, come) {
                            wrong.push(format!(
                                "{facts:?} in the order {order:?}, {} came, H{h}: {seen:?} of {kept:?}",
                                come.len()
                            ));
                        }
                    };
                    check(run, 0, &come);
                    // An answer of every H that comes now, and then the events that are still to come.
                    let answered = if step == n || n <= 4 { 0..n + 1 } else { 0..0 };
                    for later in answered {
                        app.projection(&answers[later]);
                        let mut come = come.clone();
                        for next in std::iter::once(None).chain(order[step..].iter().map(Some)) {
                            let run = app.run.as_mut().ok_or("no run")?;
                            if let Some(next) = next {
                                let (seq, in_effect, to) = &facts[*next];
                                run.mode_event(*seq, *in_effect, to);
                                come.push(facts[*next].clone());
                            }
                            check(run, later as i64, &come);
                        }
                        let run = app.run.as_mut().ok_or("no run")?;
                        (run.snapshot, run.modes) = kept.clone();
                    }
                    if let Some(next) = order.get(step) {
                        let (seq, in_effect, to) = &facts[*next];
                        let run = app.run.as_mut().ok_or("no run")?;
                        run.mode_event(*seq, *in_effect, to);
                        come.push(facts[*next].clone());
                    }
                }
            }
        }
    }
    let first = wrong[..wrong.len().min(4)].join("\n");
    assert!(wrong.is_empty(), "{} of {checked}:\n{first}", wrong.len());
    // While no answer comes, the events of a long time take no more room than those of a short one.
    app.projection(&answers[0]);
    app.run.as_mut().ok_or("no run")?.modes.clear();
    for seq in 1..=4096 {
        let kind = ["run.mode_change_pending", "run.mode_changed"][usize::from(seq % 5 == 0)];
        app.event(&mode_event(seq, kind, "BUILD", &format!("M{seq}")));
        assert!(app.run.as_ref().ok_or("no run")?.modes.len() <= 2, "{seq}");
    }
    assert_eq!(app.modes(), ("M4095", Some("M4096")));
    Ok(())
}

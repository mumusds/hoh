//! M4-T05 S5a-2 (lead ruling Q2): a request answered 403 marks the shell's whole connection stale (认证失效 / stale). The
//! draft and the last snapshot stay; no request kind goes out with that token again (block reads, getRun, drawers,
//! inputs, the stream, commands, Timeline and Focus reads), and the 403 neither reads `host.json` again nor retries.
//! A request that got no answer still finds the host again, as before. `connection.reconnect` (a palette row, no key)
//! reads the credentials again (`ensure`), takes a getRun snapshot and only then opens the stream again.
//!
//! The hosts here are stubs of the test's own on Unix sockets: each writes down every request it reads (`METHOD path`
//! and whether it carried that stub's token) and answers it, so the tests count what reached a host and in what order.

use super::app::{App, DrawerKind, DrawerRead, Request};
use super::history::History;
use super::tests::{ctrl, key, screen, typed};
use super::*;
use crate::artifact::BodySegment;
use crate::block_action::ActionLayer;
use app::blocks::{Job, Need, SegmentFetch as _};
use ratatui::crossterm::event::KeyCode;
use std::io::{Read as _, Write as _};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// How a stub answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Every request 403 FORBIDDEN, the health check too: a host that does not know the token.
    Refuse,
    /// The health check 200, every other request 403: a host `host.json` names that still refuses the client.
    RefuseButHealthy,
    /// A host that serves run R: getRun, the runs, an event stream (`: upto 5`, then held open), `{}` otherwise.
    Serve,
    /// An event stream that stays up (chunked, `: upto 5`, then held open); getRun answered 403, `{}` otherwise.
    HoldStream,
    /// As `Serve`, and the timeline of R is a page of one message block with an artifact ref (S5AF2-R-202).
    ServeSlice,
    /// As `Serve`, and the timeline of R is an empty page (S5AF2-R-202).
    ServeEmptySlice,
}

/// The run getRun answers for R.
fn run_r() -> Value {
    json!({
        "run_id": "R", "state": "RUNNING", "revision": 1, "watermark": 5,
        "projection": {"label": "RUNNING", "mode": "BUILD", "team": [], "ui": {}}
    })
}

/// A host of the test's own on a Unix socket. Each request it reads is written down as `METHOD path own-token` or
/// `METHOD path other-token`; event streams it serves stay open until it is dropped.
struct Stub {
    socket: PathBuf,
    token: String,
    seen: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Stub {
    fn start(socket: PathBuf, token: &str, mode: Mode) -> R<Stub> {
        let listener = std::os::unix::net::UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (seen_in, stop_in, own) = (seen.clone(), stop.clone(), token.to_owned());
        let thread = std::thread::spawn(move || {
            let mut held = Vec::new();
            while !stop_in.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let Some((line, token)) = read_request(&mut stream) else {
                            continue;
                        };
                        let mine = if token == own {
                            "own-token"
                        } else {
                            "other-token"
                        };
                        seen_in
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push(format!("{line} {mine}"));
                        let (bytes, stream_open) = answer(&line, mode);
                        let _ = stream.write_all(&bytes);
                        if stream_open {
                            held.push(stream);
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Stub {
            socket,
            token: token.to_owned(),
            seen,
            stop,
            thread: Some(thread),
        })
    }

    fn host(&self) -> HostInfo {
        HostInfo {
            pid: std::process::id(),
            socket: self.socket.clone(),
            token: self.token.clone(),
        }
    }

    /// `project/.hoh/host.json` names this stub: where `ensure` (and every re-read of the file) finds it.
    fn announce(&self, project: &Path) -> R {
        std::fs::write(
            project.join(".hoh/host.json"),
            json!({"pid": std::process::id(), "socket": self.socket, "token": self.token})
                .to_string(),
        )?;
        Ok(())
    }

    fn seen(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl Drop for Stub {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The request line's `METHOD path` and its `X-HoH-Token`; the body (by Content-Length) is read and dropped.
fn read_request(stream: &mut std::os::unix::net::UnixStream) -> Option<(String, String)> {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).ok()? == 0 || buf.len() > 64 * 1024 {
            return None;
        }
        buf.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&buf).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let line = format!("{} {}", first.next()?, first.next()?);
    let mut token = String::new();
    let mut length = 0usize;
    for header in lines {
        if let Some((name, value)) = header.split_once(':') {
            if name.eq_ignore_ascii_case("x-hoh-token") {
                value.trim().clone_into(&mut token);
            }
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body).ok()?;
    Some((line, token))
}

/// The response's bytes, and whether it is an event stream to hold open.
fn answer(line: &str, mode: Mode) -> (Vec<u8>, bool) {
    let json_reply = |status: &str, body: Value| {
        let body = body.to_string();
        (
            format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .into_bytes(),
            false,
        )
    };
    let refused = || {
        json_reply(
            "403 Forbidden",
            json!({"code": "FORBIDDEN", "message": "missing or wrong X-HoH-Token", "retryable": false, "current_revision": null}),
        )
    };
    let health = line == "GET /healthz";
    if mode == Mode::HoldStream && line.starts_with("GET /v1/events") {
        let frame = ": upto 5\n\n";
        return (
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{frame}\r\n",
                frame.len()
            )
            .into_bytes(),
            true,
        );
    }
    if mode == Mode::HoldStream && line == "GET /v1/runs/R" {
        return refused();
    }
    if matches!(mode, Mode::ServeSlice | Mode::ServeEmptySlice)
        && line.starts_with("GET /v1/runs/R/timeline")
    {
        let items = if mode == Mode::ServeSlice {
            json!([{"seq": 30, "event_id": "e30", "kind": "public.message", "level": "agent",
                "role": "developer", "role_epoch": 1, "session_id": "S1", "attempt_id": "A1", "run_id": "R",
                "block_id": "blk-slice", "summary": "SLICE-SUM",
                "refs": [{"type": "artifact", "id": "art-slice", "sha256": "a".repeat(64)}]}])
        } else {
            json!([])
        };
        return json_reply(
            "200 OK",
            json!({"watermark": 60, "items": items, "next_cursor": null}),
        );
    }
    match mode {
        Mode::Refuse => refused(),
        Mode::RefuseButHealthy if !health => refused(),
        _ if health => json_reply("200 OK", json!({"status": "ok"})),
        _ if line.starts_with("GET /v1/events") => (
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\n: upto 5\n\n"
                .to_vec(),
            true,
        ),
        _ if line == "GET /v1/runs/R" => json_reply("200 OK", run_r()),
        _ if line.starts_with("GET /v1/runs/R/events?") => json_reply("200 OK",json!({
            "items":if line.contains("kinds=") {json!([])} else {json!([{"seq":5,"project_id":"p","run_id":"R","kind":"public.message","payload":{"block_id":"tail-5","speaker":"assistant","text":"returned-tail"}}])},
            "next_cursor":null,"watermark":5})),
        _ if line.starts_with("GET /v1/runs?") => {
            json_reply("200 OK", json!({"items": [run_r()], "next_cursor": null}))
        }
        _ => json_reply("200 OK", json!({"items": [], "next_cursor": null})),
    }
}

/// A project directory with its `.hoh/`, in a temporary directory that also holds the stubs' sockets.
fn project() -> R<(tempfile::TempDir, PathBuf)> {
    let dir = tempfile::Builder::new().prefix("s5a2-").tempdir()?;
    let project = dir.path().join("p");
    std::fs::create_dir_all(project.join(".hoh"))?;
    Ok((dir, project))
}

fn app_in(dir: &Path) -> App {
    App::new("demo".to_owned(), History::load(dir)).with_global_root(None)
}

/// Waits up to 10 s for `done`.
fn until(what: &str, done: impl Fn() -> bool) -> R {
    let end = Instant::now() + Duration::from_secs(10);
    while !done() {
        if Instant::now() > end {
            return Err(format!("timed out: {what}").into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

#[test]
fn s5a2_a_403_marks_the_connection_stale_and_no_request_kind_sends_its_token_again() -> R {
    let (dir, project) = project()?;
    let old = Stub::start(dir.path().join("old.sock"), "t-old", Mode::Refuse)?;
    // A re-read of host.json would find this host: it must hear nothing.
    let new = Stub::start(dir.path().join("new.sock"), "t-new", Mode::Serve)?;
    new.announce(&project)?;
    let conn = Conn::new(&project, old.host());
    let first = conn.get("/v1/runs/R")?;
    assert_eq!(
        first.status, 403,
        "the 403 is the answer: it is never retried with a host found again"
    );
    assert!(
        conn.refused().is_some(),
        "a request answered 403 marks the whole connection stale"
    );
    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    // Every request kind of the shell, once the connection is stale.
    let _ = conn.get("/v1/runs/R");
    let _ = conn.runs();
    let _ = conn.inputs_page("R", Some(5), 10, None);
    load_drawer(
        &mut app,
        &conn,
        &DrawerRead {
            run_id: "R".to_owned(),
            kind: DrawerKind::Task,
        },
    );
    load_focus_view(
        &mut app,
        &conn,
        &crate::focus::FocusQuery {
            run_id: "R".to_owned(),
            role: Some("developer".to_owned()),
            role_epoch: Some(1),
            attempt_id: None,
            session_id: None,
            watermark: None,
            limit: 100,
        },
    );
    let job = |endpoint, work| worker::Job {
        exchange_id: String::new(),
        endpoint,
        work,
        command_id: None,
    };
    let _ = execute(job(
        endpoint_of_conn(&conn),
        worker::Work::Timeline(crate::timeline::TimelineQuery::default()),
    ));
    let _ = execute(job(
        endpoint_of_conn(&conn),
        worker::Work::TimelineDetail(crate::timeline::detail::DetailQuery {
            run_id: "R".to_owned(),
        }),
    ));
    let link = conn.resume("R", false, 5);
    let _ = Port::run(&link);
    let _ = Port::submit(
        &link,
        json!({"kind": "PauseRun", "run_id": "R", "expected_revision": 1, "payload": {"reason": "TUI"}}),
    );
    let _ = execute(job(
        endpoint_of(&link),
        worker::Work::Bound(Request::Input("x".to_owned())),
    ));
    let _ = execute(job(
        endpoint_of_conn(&conn),
        worker::Work::Bound(Request::Start {
            goal: "g".to_owned(),
            mode: "AUTO".to_owned(),
        }),
    ));
    let _ = execute(job(
        endpoint_of(&link),
        worker::Work::Control("PauseRun".to_owned()),
    ));
    let segment = BodySegment {
        artifact_id: "a1".to_owned(),
        sha256: "0".repeat(64),
        first_offset: 0,
        len: 4,
        text: true,
    };
    let _ = block_fetch(&conn).range(&segment, 0, 3);
    for need in [
        Need::Evidence {
            run_id: "R".to_owned(),
            evidence_id: "E1".to_owned(),
            sha256s: vec!["0".repeat(64)],
        },
        Need::Task {
            run_id: "R".to_owned(),
            task_id: "T1".to_owned(),
        },
        Need::Probe {
            refs: vec![("a1".to_owned(), "0".repeat(64))],
        },
    ] {
        let _ = app::blocks::run_job(
            Job::Resolve {
                tag: app::blocks::Tag {
                    generation: 0,
                    run_id: Some("R".to_owned()),
                    block_id: "b".to_owned(),
                    seq: 1,
                },
                need,
            },
            &conn.host(),
            Some(&project),
            crate::signals::spawner(),
        );
    }
    // The stream's reader had time to open again (it waits 500 ms after a failure).
    std::thread::sleep(Duration::from_millis(1500));
    drop(link);
    assert_eq!(
        old.seen(),
        vec!["GET /v1/runs/R own-token".to_owned()],
        "after the 403 no request kind sent the refused token"
    );
    assert_eq!(
        new.seen(),
        Vec::<String>::new(),
        "a 403 never reads host.json again"
    );
    assert!(conn.refused().is_some(), "the connection stays stale");
    Ok(())
}

#[test]
fn s5a2_a_request_without_an_answer_still_finds_the_host_again() -> R {
    let (dir, project) = project()?;
    let new = Stub::start(dir.path().join("new.sock"), "t-new", Mode::Serve)?;
    new.announce(&project)?;
    let gone = HostInfo {
        pid: std::process::id(),
        socket: dir.path().join("gone.sock"),
        token: "t-old".to_owned(),
    };
    let conn = Conn::new(&project, gone);
    let reply = conn.get("/v1/runs/R")?;
    assert_eq!(reply.status, 200, "no answer: the host found again answers");
    assert!(conn.refused().is_none(), "a transport failure is not stale");
    assert_eq!(
        conn.host().token,
        "t-new",
        "the connection keeps the host found again"
    );
    assert!(
        new.seen().contains(&"GET /v1/runs/R own-token".to_owned()),
        "{:?}",
        new.seen()
    );
    Ok(())
}

#[test]
fn s5a2_reconnect_reads_the_credentials_takes_a_snapshot_and_only_then_opens_the_stream() -> R {
    let (dir, project) = project()?;
    let old = Stub::start(dir.path().join("old.sock"), "t-old", Mode::Refuse)?;
    // Until the reconnect, host.json names a host that answers only its health check: a re-read of the file (which a
    // 403 must not cause) would reach it, and `ensure` never has to start a host in this test.
    let standby = Stub::start(
        dir.path().join("standby.sock"),
        "t-standby",
        Mode::RefuseButHealthy,
    )?;
    standby.announce(&project)?;
    let conn = Conn::new(&project, old.host());
    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    let mut link = Some(conn.resume("R", false, 5));
    // The reader's own open is answered 403: the connection is stale, and nothing else goes to the old host.
    until("the stream's 403 marks the connection stale", || {
        conn.refused().is_some()
    })?;
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(
        old.seen(),
        vec!["GET /v1/events?run_id=R&after=5 own-token".to_owned()],
        "the stream is not opened again with the refused token"
    );
    assert_eq!(
        standby.seen(),
        Vec::<String>::new(),
        "the 403 did not read host.json again"
    );
    // The host started again with another token; only now does the client read host.json.
    let new = Stub::start(dir.path().join("new.sock"), "t-new", Mode::Serve)?;
    new.announce(&project)?;
    reconnect(&mut app, &conn, &mut link)?;
    assert!(
        conn.refused().is_none(),
        "a reconnect that took its snapshot ends stale"
    );
    until("the stream opened again", || {
        new.seen().iter().any(|s| s.starts_with("GET /v1/events"))
    })?;
    let seen = new.seen();
    assert_eq!(
        seen[0], "GET /healthz own-token",
        "ensure found the host first: {seen:?}"
    );
    let snapshot = seen
        .iter()
        .position(|s| s == "GET /v1/runs/R own-token")
        .ok_or_else(|| format!("no getRun snapshot: {seen:?}"))?;
    let stream = seen
        .iter()
        .position(|s| s.starts_with("GET /v1/events"))
        .ok_or("no stream")?;
    assert!(
        snapshot < stream,
        "the snapshot comes before the stream opens again: {seen:?}"
    );
    assert!(
        seen.iter().all(|s| s.ends_with(" own-token")),
        "every request after the reconnect carries the new token: {seen:?}"
    );
    assert_eq!(old.seen().len(), 1, "the old host heard nothing more");
    drop(link);
    Ok(())
}

#[test]
fn s5a2_a_reconnect_refused_again_stays_stale_and_opens_no_stream() -> R {
    let (dir, project) = project()?;
    let old = Stub::start(dir.path().join("old.sock"), "t-old", Mode::Refuse)?;
    // host.json names a host that still refuses the client (its health check aside).
    let still = Stub::start(
        dir.path().join("still.sock"),
        "t-still",
        Mode::RefuseButHealthy,
    )?;
    still.announce(&project)?;
    let conn = Conn::new(&project, old.host());
    assert_eq!(conn.get("/v1/runs/R")?.status, 403);
    assert!(conn.refused().is_some());
    assert_eq!(
        still.seen(),
        Vec::<String>::new(),
        "the 403 did not read host.json again"
    );
    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    let mut link = None;
    let refused = reconnect(&mut app, &conn, &mut link);
    assert!(refused.is_err(), "the snapshot was refused: {refused:?}");
    assert!(
        conn.refused().is_some(),
        "until a reconnect succeeds the connection stays stale"
    );
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(
        still.seen(),
        vec![
            "GET /healthz own-token".to_owned(),
            "GET /v1/runs/R own-token".to_owned()
        ],
        "a refused snapshot opens no stream"
    );
    assert_eq!(old.seen().len(), 1);
    drop(link);
    Ok(())
}

/// The selected content block, empty when none is.
fn anchored(app: &App) -> String {
    app.blocks()
        .anchor()
        .map(|a| a.block_id.clone())
        .unwrap_or_default()
}

#[test]
fn s5a_fix1_r102_a_reconnect_resets_the_blocks_and_keeps_the_draft() -> R {
    // DC-T05S5A-FIX1 rule 2 (S5A1-R-102): the 403/reconnect path resets the block state as attaching another Run does
    // (selection, expansion, fullscreen, queued jobs); the draft stays. The stream read afterwards gives the blocks
    // again.
    let (dir, project) = project()?;
    let old = Stub::start(dir.path().join("old.sock"), "t-old", Mode::Refuse)?;
    let new = Stub::start(dir.path().join("new.sock"), "t-new", Mode::Serve)?;
    let conn = Conn::new(&project, old.host());
    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    for (seq, kind, payload) in [
        (
            1,
            "public.message",
            json!({"block_id": "blk-a", "speaker": "assistant", "text": "A body"}),
        ),
        (2, "task.moved", json!({"task_id": "T1", "to": "RUNNING"})),
    ] {
        app.event(&json!({"seq": seq, "project_id": "p1", "run_id": "R", "kind": kind, "payload": payload}));
    }
    typed(&mut app, "草稿");
    app.key(key(KeyCode::Tab));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    app.poll_blocks();
    app.key(key(KeyCode::Char('f')));
    assert_eq!(anchored(&app), "blk-a");
    assert_eq!(
        app.blocks().layers(),
        [ActionLayer::Expand, ActionLayer::Fullscreen]
    );
    // The task block opened: its read is asked for and not taken yet.
    app.key(key(KeyCode::Esc));
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    assert_eq!(anchored(&app), "entity:task:T1");
    assert_eq!(conn.get("/v1/runs/R")?.status, 403);
    assert!(conn.refused().is_some());
    new.announce(&project)?;
    let mut link = None;
    reconnect(&mut app, &conn, &mut link)?;
    assert!(conn.refused().is_none());
    assert_eq!(app.editor_text(), "草稿", "the draft stays");
    assert_eq!(anchored(&app), "", "no selection survives the reconnect");
    assert!(app.blocks().layers().is_empty(), "no block layer");
    assert!(
        app.take_block_jobs().is_empty(),
        "the queued jobs are dropped"
    );
    assert!(
        app.block_view_ids().is_empty(),
        "no block of the old generation: {:?}",
        app.block_view_ids()
    );
    drop(link);
    Ok(())
}

/// The palette's row of `connection.reconnect`: Global, no default key, just before the Timeline row.
#[test]
fn s5a2_reconnect_is_a_global_palette_row_without_a_key_before_timeline() {
    use super::actions::{ACTIONS, Action, default_keymap};
    let action =
        Action::named("connection.reconnect").expect("connection.reconnect is a registry action");
    assert_eq!(action.spec().scope, crate::keymap::Scope::Global);
    assert_eq!(action.spec().label, "重新连接");
    assert!(
        default_keymap()
            .effective_bindings()
            .iter()
            .all(|b| b.action != "connection.reconnect"),
        "no default key"
    );
    let at = ACTIONS.iter().position(|a| *a == action).expect("listed");
    assert_eq!(
        ACTIONS.get(at + 1),
        Some(&Action::Timeline),
        "just before timeline"
    );
}

/// The App's half: the status names the stale connection, Enter sends nothing and keeps the draft, the palette row
/// asks for a reconnect (no Request), and a renewed connection is said and no longer stale.
#[test]
fn s5a2_a_stale_connection_is_named_keeps_the_draft_and_only_the_palette_reconnects() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    app.projection(&run_r());
    typed(&mut app, "甲乙");
    app.key(key(KeyCode::Left));
    app.set_connection(Some("host 答 403 FORBIDDEN"));
    let shown = screen(&app, 120, 32);
    assert!(
        shown[0].contains("host 认证失效"),
        "the top bar names it: {:?}",
        shown[0]
    );
    assert!(
        shown
            .iter()
            .any(|row| row.contains("认证失效 stale") && row.contains("事件")),
        "the status line names it:\n{}",
        shown.join("\n")
    );
    app.key(key(KeyCode::Enter));
    assert_eq!(
        app.take_requests(),
        Vec::new(),
        "Enter sends nothing while stale"
    );
    assert_eq!(app.editor_text(), "甲乙", "the draft stays");
    assert!(
        screen(&app, 120, 32)
            .iter()
            .any(|row| row.contains("未发送") && row.contains("重新连接")),
        "the refusal says how to reconnect"
    );
    // The palette's 重新连接 row.
    app.key(ctrl('p'));
    let rows = super::actions::ACTIONS.len();
    for _ in 0..rows {
        app.key(key(KeyCode::Down));
    }
    app.key(key(KeyCode::Up));
    app.key(key(KeyCode::Enter));
    assert!(
        app.take_pending_reconnect(),
        "the palette row asks for a reconnect"
    );
    assert!(!app.take_pending_reconnect(), "once");
    assert_eq!(
        app.take_requests(),
        Vec::new(),
        "a reconnect is not a command"
    );
    assert_eq!(app.editor_text(), "甲乙", "the draft stays");
    app.set_connection(None);
    let shown = screen(&app, 120, 32);
    assert!(
        shown[0].contains("host 已连接") && !shown.iter().any(|row| row.contains("认证失效 stale")),
        "renewed:\n{}",
        shown.join("\n")
    );
    assert!(
        shown.iter().any(|row| row.contains("已重新连接")),
        "the renewal is said:\n{}",
        shown.join("\n")
    );
}

#[test]
fn s5a_fix2_s5af_r204_an_open_stream_ends_when_another_request_is_answered_403() -> R {
    // S5AF-R-204: the stream reader looks at the connection between frames; when another request with its token is
    // answered 403, the stream that is up stops too (Got::Down) and its reader ends.
    let (dir, project) = project()?;
    let host = Stub::start(dir.path().join("hold.sock"), "t-hold", Mode::HoldStream)?;
    let conn = Conn::new(&project, host.host());
    let link = conn.resume("R", false, 5);
    let first = link.events.recv_timeout(Duration::from_secs(5))?;
    assert!(matches!(first, Got::Up), "the stream is up");
    let caught = link.events.recv_timeout(Duration::from_secs(5))?;
    assert!(matches!(caught, Got::Caught(5)), "its replay boundary");
    assert_eq!(
        conn.get("/v1/runs/R")?.status,
        403,
        "another request is refused"
    );
    let down = link.events.recv_timeout(Duration::from_secs(5))?;
    assert!(matches!(down, Got::Down), "the open stream stops");
    assert!(
        matches!(
            link.events.recv_timeout(Duration::from_secs(5)),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
        ),
        "its reader ends"
    );
    assert_eq!(
        host.seen()
            .iter()
            .filter(|s| s.starts_with("GET /v1/events"))
            .count(),
        1,
        "the stream is not opened again: {:?}",
        host.seen()
    );
    Ok(())
}

#[test]
fn s5a_fix2_s5af_r206_finding_the_host_again_on_a_stale_connection_reads_nothing() -> R {
    // S5AF-R-206: after a request was answered 403, finding the host again (the path of a request that got no answer)
    // answers AUTH_STALE and reads neither host.json nor the host it names.
    let (dir, project) = project()?;
    let old = Stub::start(dir.path().join("old.sock"), "t-old", Mode::Refuse)?;
    let new = Stub::start(dir.path().join("new.sock"), "t-new", Mode::Serve)?;
    new.announce(&project)?;
    let conn = Conn::new(&project, old.host());
    assert_eq!(conn.get("/v1/runs/R")?.status, 403);
    let found = conn.connection.find_again();
    assert!(
        matches!(&found, Err(f) if f.code == "AUTH_STALE"),
        "a stale connection does not look for its host: {found:?}"
    );
    assert_eq!(
        new.seen(),
        Vec::<String>::new(),
        "the host host.json names heard nothing"
    );
    assert_eq!(
        conn.host().token,
        "t-old",
        "the connection keeps its host until a reconnect"
    );
    Ok(())
}

#[test]
fn s5a_fix2_s5af_r209_a_reconnect_reads_the_focus_slice_again() -> R {
    // S5AF-R-209: the reconnect resets the block state; an open Focus reads its slice again, so its rows get their
    // blocks back without changing the Focus target.
    let (dir, project) = project()?;
    let old = Stub::start(dir.path().join("old.sock"), "t-old", Mode::Refuse)?;
    let new = Stub::start(dir.path().join("new.sock"), "t-new", Mode::Serve)?;
    new.announce(&project)?;
    let conn = Conn::new(&project, old.host());
    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    app.projection(&json!({
        "state": "RUNNING", "revision": 2, "watermark": 60,
        "projection": {"mode": "AUTO", "active_roles": ["developer"], "team": [
            {"role": "developer", "agent": "claude", "role_epoch": 1, "session_id": "S1"}]}
    }));
    app.event(
        &json!({"seq": 20, "project_id": "p1", "run_id": "R", "kind": "attempt.created",
        "payload": {"attempt_id": "A1", "task_id": "T1", "state": "PREPARED", "session_id": "S1"}}),
    );
    let team = super::actions::Action::named("team").ok_or("the team action")?;
    let row = super::actions::ACTIONS
        .iter()
        .position(|a| *a == team)
        .ok_or("the team row")?;
    app.key(ctrl('p'));
    for _ in 0..row {
        app.key(key(KeyCode::Down));
    }
    app.key(key(KeyCode::Enter));
    app.key(key(KeyCode::Enter));
    assert!(
        app.take_pending_focus_read().is_some(),
        "the developer's Focus reads its slice"
    );
    assert_eq!(conn.get("/v1/runs/R")?.status, 403);
    let mut link = None;
    reconnect(&mut app, &conn, &mut link)?;
    assert!(
        app.take_pending_focus_read().is_some(),
        "after the reconnect the Focus reads its slice again"
    );
    drop(link);
    Ok(())
}

/// The developer's Focus opened on `app` (attached to R) through the palette, its first slice read taken: the steps of
/// `s5a_fix2_s5af_r209_a_reconnect_reads_the_focus_slice_again`.
fn focus_open(app: &mut App) -> R {
    app.projection(&json!({
        "state": "RUNNING", "revision": 2, "watermark": 60,
        "projection": {"mode": "AUTO", "active_roles": ["developer"], "team": [
            {"role": "developer", "agent": "claude", "role_epoch": 1, "session_id": "S1"}]}
    }));
    app.event(
        &json!({"seq": 20, "project_id": "p1", "run_id": "R", "kind": "attempt.created",
        "payload": {"attempt_id": "A1", "task_id": "T1", "state": "PREPARED", "session_id": "S1"}}),
    );
    let team = super::actions::Action::named("team").ok_or("the team action")?;
    let row = super::actions::ACTIONS
        .iter()
        .position(|a| *a == team)
        .ok_or("the team row")?;
    app.key(ctrl('p'));
    for _ in 0..row {
        app.key(key(KeyCode::Down));
    }
    app.key(key(KeyCode::Enter));
    app.key(key(KeyCode::Enter));
    assert!(
        app.take_pending_focus_read().is_some(),
        "the developer's Focus reads its slice"
    );
    Ok(())
}

#[test]
fn s5a_fix3_r202_agy_m05_a_failed_reconnect_with_the_focus_open_reads_no_slice() -> R {
    // S5AF2-R-202, mutant AGY-M05 (a failed reconnect still schedules the Focus's read): the snapshot is refused, the
    // connection stays stale and the open Focus asks for nothing.
    let (dir, project) = project()?;
    let old = Stub::start(dir.path().join("old.sock"), "t-old", Mode::Refuse)?;
    let still = Stub::start(
        dir.path().join("still.sock"),
        "t-still",
        Mode::RefuseButHealthy,
    )?;
    still.announce(&project)?;
    let conn = Conn::new(&project, old.host());
    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    focus_open(&mut app)?;
    assert_eq!(conn.get("/v1/runs/R")?.status, 403);
    let mut link = None;
    let refused = reconnect(&mut app, &conn, &mut link);
    assert!(refused.is_err(), "the snapshot was refused: {refused:?}");
    assert!(conn.refused().is_some(), "still stale");
    assert!(
        app.take_pending_focus_read().is_none(),
        "a failed reconnect schedules no Focus read"
    );
    drop(link);
    Ok(())
}

#[test]
fn s5a_fix3_r202_a_reconnect_reads_the_focus_slice_again_end_to_end() -> R {
    // S5AF2-R-202 (S5AF-R-209 end to end; mutant R202-M1: apply_focus_view registers no descriptor): after a
    // reconnect the Focus's slice is read through load_focus_view with the new host's token and applied. A slice
    // with a block makes it a content block again, named by its Focus row; an empty slice leaves the Focus without
    // blocks; a slice the client cannot read is shown as the Focus's error. None panics.
    for (mode, case) in [
        (Mode::ServeSlice, "a slice"),
        (Mode::ServeEmptySlice, "an empty slice"),
        (Mode::Serve, "an unreadable slice"),
    ] {
        let (dir, project) = project()?;
        let old = Stub::start(dir.path().join("old.sock"), "t-old", Mode::Refuse)?;
        let new = Stub::start(dir.path().join("new.sock"), "t-new", mode)?;
        new.announce(&project)?;
        let conn = Conn::new(&project, old.host());
        let mut app = app_in(dir.path());
        app.attach("R", "RUNNING");
        focus_open(&mut app)?;
        assert_eq!(conn.get("/v1/runs/R")?.status, 403);
        let mut link = None;
        reconnect(&mut app, &conn, &mut link)?;
        let query = app
            .take_pending_focus_read()
            .ok_or("the Focus reads its slice again")?;
        load_focus_view(&mut app, &conn, &query);
        let seen = new.seen();
        assert!(
            seen.iter()
                .any(|s| s.starts_with("GET /v1/runs/R/timeline") && s.ends_with(" own-token")),
            "{case}: the slice is read with the new host's token: {seen:?}"
        );
        match mode {
            Mode::ServeSlice => {
                assert!(
                    app.blocks().knows("blk-slice"),
                    "{case}: a content block again"
                );
                assert_eq!(app.block_view_ids(), ["blk-slice"], "{case}");
            }
            Mode::ServeEmptySlice => {
                assert!(app.block_view_ids().is_empty(), "{case}");
            }
            _ => {
                let shown = screen(&app, 120, 50).join("\n");
                assert!(
                    shown.contains("未能读取"),
                    "{case}: the error is shown:\n{shown}"
                );
            }
        }
        drop(link);
    }
    Ok(())
}

#[test]
fn t10tx_explicit_reconnect_rebuilds_blocks_without_replay() -> R {
    let (dir, project) = project()?;
    let old = Stub::start(dir.path().join("expired"), "expired", Mode::Refuse)?;
    let new = Stub::start(dir.path().join("ready"), "ready", Mode::Serve)?;
    let conn = Conn::new(&project, old.host());
    let mut app = app_in(dir.path());
    app.attach("R", "RUNNING");
    typed(&mut app, "草稿");
    assert_eq!(conn.get("/v1/runs/R")?.status, 403);
    new.announce(&project)?;
    let mut link = None;
    reconnect(&mut app, &conn, &mut link)?;
    let link = link.ok_or("no stream")?;
    let start = Instant::now();
    loop {
        take_events(&mut app, &link);
        let requests = new.seen();
        if let Some(open) = requests
            .iter()
            .position(|p| p.starts_with("GET /v1/events?"))
        {
            assert!(
                requests[open].contains("after=5 "),
                "wrong cursor: {requests:?}"
            );
            assert!(
                requests[..open]
                    .iter()
                    .any(|p| p.starts_with("GET /v1/runs/R/events?") && p.contains("watermark=5")),
                "no tail: {requests:?}"
            );
            if app.block_view_ids().contains(&"tail-5".to_owned()) {
                break;
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "missing block: {requests:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(app.editor_text(), "草稿");
    assert!(screen(&app, 120, 30).join("\n").contains("returned-tail"));
    Ok(())
}

#[test]
fn t10tx_bootstrap_rediscovers_an_unanswered_host_at_the_same_h() -> R {
    // The shell can already show 已附着 while the link is still reading its tail.
    // Lose the old socket at this exact point, before there is an SSE stream.
    for refused in [false, true] {
        let (dir, project) = project()?;
        let old = Stub::start(dir.path().join("old.sock"), "old", Mode::Refuse)?;
        let new = Stub::start(dir.path().join("ready.sock"), "ready", Mode::Serve)?;
        new.announce(&project)?;
        let conn = Conn::new(&project, old.host());
        let _keep = refused.then_some(old);
        let link = conn.bootstrap(&run_r(), false);
        let first = link.events.recv_timeout(Duration::from_secs(5))?;
        link.budget.release(&first);
        if refused {
            assert!(matches!(first, Got::Unavailable(_)));
            assert!(conn.refused().is_some());
            assert!(matches!(
                link.events.recv_timeout(Duration::from_secs(2)),
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
            ));
            assert!(new.seen().is_empty(), "403 must not rediscover the host");
            continue;
        }
        let Got::Window(window) = first else {
            return Err("the unanswered initial tail ended the reader before its window".into());
        };
        assert_eq!(window.snapshot["watermark"], 5);
        assert_eq!(window.events[0]["seq"], 5);
        until("SSE after the original snapshot", || {
            new.seen().iter().any(|p| p.starts_with("GET /v1/events?"))
        })?;
        let requests = new.seen();
        assert!(!requests.iter().any(|p| p.starts_with("GET /v1/runs/R ")));
        let tails: Vec<_> = requests
            .iter()
            .filter(|p| p.starts_with("GET /v1/runs/R/events?"))
            .collect();
        assert_eq!(tails.len(), 2);
        assert!(tails.iter().all(|p| p.contains("watermark=5&")));
        assert!(
            requests
                .iter()
                .filter(|p| p.starts_with("GET /v1/events?"))
                .all(|p| p.contains("after=5 "))
        );
    }
    Ok(())
}

/// How the host of an [`Again`] stub answers: the first host's life around its stop (ADR-016 decision 12), and the
/// host started again on the same socket path with a token of its own (FLAKE-69).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Life {
    /// The first host serves run R (as `Serve`): its stream opens with `: upto 5` and is held.
    First,
    /// The first host is stopping: every request, the health check too, is answered 503 GONE.
    Stopping,
    /// The first host stops while a window is read: the event pages are answered, its inputs page 503 GONE (the
    /// last answer it gives), and every request after that is closed without an answer.
    StopsMidst,
    /// A connection is taken and its request read, then closed without an answer.
    NoAnswer,
    /// The host started again: its token serves run R (its stream opens with `: upto 5`, then `run.resumed`); the
    /// first host's token is answered 403.
    Second,
}

/// A host of the test's own on one socket path whose life the test changes while a reader is attached. It knows
/// both tokens (the first host's and the next one's) and is the host its [`Again::life`] names. Every request is
/// written down as `METHOD path first|second|none` by the token it carried, and `no-answer` when it was closed
/// without one; the streams it serves stay open until [`Again::end_streams`] or the stub is dropped.
struct Again {
    socket: PathBuf,
    token: String,
    next: String,
    life: Arc<Mutex<Life>>,
    seen: Arc<Mutex<Vec<String>>>,
    held: Arc<Mutex<Vec<std::os::unix::net::UnixStream>>>,
    /// The project whose `host.json` the next host takes over as soon as the first answered 503.
    takes_over: Arc<Mutex<Option<PathBuf>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Again {
    fn start(socket: PathBuf, token: &str, next: &str, life: Life) -> R<Again> {
        let listener = std::os::unix::net::UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        let life = Arc::new(Mutex::new(life));
        let stopped = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let held = Arc::new(Mutex::new(Vec::new()));
        let takes_over = Arc::new(Mutex::new(None::<PathBuf>));
        let stop = Arc::new(AtomicBool::new(false));
        let (life_in, stopped_in, seen_in, held_in, takes_over_in, stop_in) = (
            life.clone(),
            stopped.clone(),
            seen.clone(),
            held.clone(),
            takes_over.clone(),
            stop.clone(),
        );
        let (own, next_in, socket_in) = (token.to_owned(), next.to_owned(), socket.clone());
        let thread = std::thread::spawn(move || {
            while !stop_in.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let Some((line, token)) = read_request(&mut stream) else {
                            continue;
                        };
                        let whose = match token.as_str() {
                            t if t == own => "first",
                            t if t == next_in => "second",
                            _ => "none",
                        };
                        let life = *life_in
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let gone = life == Life::StopsMidst && stopped_in.load(Ordering::SeqCst);
                        if life == Life::NoAnswer || gone {
                            seen_in
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .push(format!("{line} {whose} no-answer"));
                            continue;
                        }
                        seen_in
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push(format!("{line} {whose}"));
                        let (bytes, stream_open, stopping) =
                            answer_again(&line, life, whose == "first", whose == "second");
                        let _ = stream.write_all(&bytes);
                        if stream_open {
                            held_in
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .push(stream);
                        }
                        if stopping {
                            stopped_in.store(true, Ordering::SeqCst);
                            // The host started again takes the socket path at once: `host.json` names it from now on.
                            if let Some(project) = takes_over_in
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .take()
                            {
                                *life_in
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                    Life::Second;
                                let _ = std::fs::write(
                                    project.join(".hoh/host.json"),
                                    json!({"pid": std::process::id(), "socket": socket_in, "token": next_in})
                                        .to_string(),
                                );
                            }
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Again {
            socket,
            token: token.to_owned(),
            next: next.to_owned(),
            life,
            seen,
            held,
            takes_over,
            stop,
            thread: Some(thread),
        })
    }

    /// The host the stub is now: the next one once its life is `Second`.
    fn host(&self) -> HostInfo {
        HostInfo {
            pid: std::process::id(),
            socket: self.socket.clone(),
            token: if self.life() == Life::Second {
                self.next.clone()
            } else {
                self.token.clone()
            },
        }
    }

    /// `project/.hoh/host.json` names the host the stub is now.
    fn announce(&self, project: &Path) -> R {
        let host = self.host();
        std::fs::write(
            project.join(".hoh/host.json"),
            json!({"pid": host.pid, "socket": host.socket, "token": host.token}).to_string(),
        )?;
        Ok(())
    }

    fn life(&self) -> Life {
        *self
            .life
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn set_life(&self, life: Life) {
        *self
            .life
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = life;
    }

    /// From the first 503 on, the next host serves the same socket path: `host.json` of `project` names it.
    fn takes_over_after_503(&self, project: &Path) {
        *self
            .takes_over
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(project.to_path_buf());
    }

    /// Ends every stream the stub serves (the host's stop ends them).
    fn end_streams(&self) {
        std::mem::take(
            &mut *self
                .held
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
    }

    fn seen(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The host is gone for good: its socket path is free for the next host.
    fn finish(&mut self) -> R {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        std::fs::remove_file(&self.socket)?;
        Ok(())
    }
}

impl Drop for Again {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What the host answers a request: the bytes, whether the stream stays open, and whether this was the 503 of the
/// first host stopping.
fn answer_again(line: &str, life: Life, first: bool, second: bool) -> (Vec<u8>, bool, bool) {
    let json_reply = |status: &str, body: Value| {
        let body = body.to_string();
        (
            format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .into_bytes(),
            false,
            false,
        )
    };
    let refused = || {
        json_reply(
            "403 Forbidden",
            json!({"code": "FORBIDDEN", "message": "missing or wrong X-HoH-Token", "retryable": false, "current_revision": null}),
        )
    };
    // The stopping host's answer (ADR-016 decision 12).
    let gone = || {
        json_reply(
            "503 Service Unavailable",
            json!({"code": "GONE", "message": "the host is stopping; retry with the next host", "retryable": true, "current_revision": null}),
        )
    };
    let stream = |frames: &[&str]| {
        let mut head = String::from(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
        );
        for frame in frames {
            head.push_str(&format!("{:x}\r\n{frame}\r\n", frame.len()));
        }
        (head.into_bytes(), true, false)
    };
    let inputs = line.starts_with("GET /v1/runs/R/inputs?");
    match life {
        Life::Stopping => (gone().0, false, true),
        Life::StopsMidst if inputs => (gone().0, false, true),
        Life::Second if !second => refused(),
        Life::First | Life::StopsMidst if !first => refused(),
        _ if inputs => json_reply(
            "200 OK",
            json!({"items": [], "next_cursor": null, "watermark": 5}),
        ),
        _ if line.starts_with("GET /v1/events") && life == Life::Second => stream(&[
            ": upto 5\n\n",
            "id: 6\ndata: {\"seq\":6,\"project_id\":\"p\",\"run_id\":\"R\",\"kind\":\"run.resumed\",\"payload\":{}}\n\n",
        ]),
        _ if line.starts_with("GET /v1/events") => stream(&[": upto 5\n\n"]),
        _ => {
            let (bytes, stream_open) = answer(line, Mode::Serve);
            (bytes, stream_open, false)
        }
    }
}

/// The lock on the project directory a client that starts a host holds (`ensure`): the test's, so that a client's
/// own start waits its 10 s and finds no host.
fn start_lock(project: &Path) -> R<std::fs::File> {
    let directory = std::fs::File::open(project)?;
    rustix::fs::flock(
        &directory,
        rustix::fs::FlockOperation::NonBlockingLockExclusive,
    )?;
    Ok(directory)
}

/// The run R as the host names it, with a page of input states the window reads after its events.
fn run_with_inputs() -> Value {
    let mut run = run_r();
    run["projection"]["ui"] =
        json!({"input_states": [{"run_id": "R", "watermark": 5, "limit": 100}]});
    run
}

/// The link's next event, its bytes given back to the reader; `None` once the reader ended or after `wait`.
fn next(link: &Link, wait: Duration) -> Option<Got> {
    let got = link.events.recv_timeout(wait).ok()?;
    link.budget.release(&got);
    Some(got)
}

fn kind(got: &Got) -> &'static str {
    match got {
        Got::Window(_) => "window",
        Got::Unavailable(_) => "unavailable",
        Got::Expired(_) => "expired",
        Got::Event(_) => "event",
        Got::Unreadable(_) => "unreadable",
        Got::Up => "up",
        Got::Caught(_) => "caught",
        Got::Down => "down",
        Got::Conflict(_) => "conflict",
    }
}

/// The link's next events, as [`kind`] names them in turn; why not, when the reader ended first or said else.
fn expect(link: &Link, wait: Duration, kinds: &[&str]) -> Result<Vec<Got>, String> {
    let mut got = Vec::new();
    for wanted in kinds {
        let Some(event) = next(link, wait) else {
            return Err(format!(
                "the reader ended before {wanted} ({} arrived)",
                got.iter().map(kind).collect::<Vec<_>>().join(" ")
            ));
        };
        if kind(&event) != *wanted {
            return Err(format!(
                "{} instead of {wanted} (after {})",
                kind(&event),
                got.iter().map(kind).collect::<Vec<_>>().join(" ")
            ));
        }
        got.push(event);
    }
    Ok(got)
}

fn unavailable(got: &[Got]) -> String {
    got.iter()
        .find_map(|g| match g {
            Got::Unavailable(why) => Some(why.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

/// FLAKE-69 (REQ-005 behaviour 3, ADR-016 decision 12): the host stopping answers the stream 503 GONE, and the next
/// host takes its socket path with a token of its own. The stream opens again against the host found again, never
/// against the one that did not answer: asked with the first host's token, the next host answers 403, which marked
/// the connection stale and ended the reader. The run's next event arrives from the new host.
#[test]
fn flake69_a_stream_answered_503_opens_against_the_host_found_again() -> R {
    let (dir, project) = project()?;
    let again = Again::start(
        dir.path().join("host.sock"),
        "t-first",
        "t-second",
        Life::First,
    )?;
    again.announce(&project)?;
    again.takes_over_after_503(&project);
    let conn = Conn::new(&project, again.host());
    let link = conn.resume("R", false, 5);
    expect(&link, Duration::from_secs(5), &["up", "caught"])?;
    // The host stops: its streams end, it answers 503 GONE, and the next host takes its socket path at once.
    again.set_life(Life::Stopping);
    again.end_streams();
    let got = expect(&link, Duration::from_secs(5), &["down", "unavailable"])?;
    assert_eq!(
        unavailable(&got),
        "SSE 503 GONE the host is stopping; retry with the next host"
    );
    // The stream opens again against the host found again: the run's next event comes from it.
    let got = expect(&link, Duration::from_secs(5), &["up", "caught", "event"])
        .map_err(|why| format!("{why}: the 503 was followed by the first host's token on the next host's socket (403, stale)"))?;
    let Got::Event(event) = &got[2] else {
        return Err("not an event".into());
    };
    assert_eq!(
        (event["seq"].as_i64(), event["kind"].as_str()),
        (Some(6), Some("run.resumed"))
    );
    let seen = again.seen();
    // The last request that carried the first host's token is the reopen the stopping host answered 503.
    let stopped = seen
        .iter()
        .rposition(|line| line.ends_with(" first"))
        .ok_or_else(|| format!("the reopen was not asked of the stopping host: {seen:?}"))?;
    assert!(
        seen[stopped].starts_with("GET /v1/events?run_id=R&after=5"),
        "the first host's last request was its 503: {seen:?}"
    );
    assert_eq!(
        seen[stopped + 1..],
        vec![
            "GET /healthz second".to_owned(),
            "GET /v1/events?run_id=R&after=5 second".to_owned()
        ],
        "after the 503 the host is found again, and only the host found again is asked"
    );
    assert!(
        conn.refused().is_none(),
        "no token of the first host reached the next host"
    );
    Ok(())
}

/// FLAKE-69, the ordering CI met (`run.resumed` not drawn within 20 s; the screen kept 暂不可用：GONE the host is
/// stopping): the reader reads its window while the host stops. The window's inputs page is answered 503 GONE (said
/// once), the host is gone after that, no `host.json` is left and the project lock is another client's (a host is
/// starting under it): the client's `ensure` waits its 10 s and finds no host. Before the fix the reader ended after
/// that one failed rediscovery. It looks for the host again and reads its window once the host started again is
/// found; the run's next event arrives from it.
#[test]
fn flake69_a_window_read_whose_host_was_not_found_again_is_read_once_more() -> R {
    let (dir, project) = project()?;
    let mut first = Again::start(
        dir.path().join("host.sock"),
        "t-first",
        "t-second",
        Life::StopsMidst,
    )?;
    // The host's files go with it, and the project is another client's for the whole rediscovery.
    let project_lock = start_lock(&project)?;
    let conn = Conn::new(&project, first.host());
    let link = conn.bootstrap(&run_with_inputs(), false);
    let got = expect(&link, Duration::from_secs(5), &["unavailable"])?;
    assert_eq!(
        unavailable(&got),
        "GONE the host is stopping; retry with the next host",
        "the stopping host's answer to the window, as CI showed it"
    );
    until("the next page of the window got no answer", || {
        first.seen().iter().any(|line| line.ends_with(" no-answer"))
    })?;
    // The host started again takes the socket path while the reader's rediscovery still waits for the project.
    first.finish()?;
    let second = Again::start(
        dir.path().join("host.sock"),
        "t-first",
        "t-second",
        Life::Second,
    )?;
    second.announce(&project)?;
    let got = expect(&link, Duration::from_secs(15), &["window", "up", "caught", "event"])
        .map_err(|why| {
            format!("{why}: one failed rediscovery ended the reader (its ensure waited 10 s for the project)")
        })?;
    let Got::Window(window) = &got[0] else {
        return Err("not a window".into());
    };
    assert_eq!(
        window.snapshot["watermark"], 5,
        "the window is read again from the host started again"
    );
    let Got::Event(event) = &got[3] else {
        return Err("not an event".into());
    };
    assert_eq!(
        (event["seq"].as_i64(), event["kind"].as_str()),
        (Some(6), Some("run.resumed"))
    );
    let seen = second.seen();
    assert!(
        seen.iter().all(|line| line.ends_with(" second")),
        "the first host's token reached the next host: {seen:?}"
    );
    assert!(
        seen.iter().any(|line| line.starts_with("GET /v1/runs/R ")),
        "the window is read again from a fresh snapshot: {seen:?}"
    );
    assert!(conn.refused().is_none());
    assert_eq!(
        first
            .seen()
            .iter()
            .filter(|line| line.ends_with(" no-answer"))
            .count(),
        1,
        "one rediscovery, then the host found again: {:?}",
        first.seen()
    );
    drop(project_lock);
    Ok(())
}

/// FLAKE-69, the window's own read: the reader starts from no snapshot (its H is 0) and the host closes its getRun
/// without an answer; the project is another client's and cannot be opened, so the host is not found again at once
/// (two of the reader's 500 ms turns). Before the fix that one unanswered page ended the reader. The host started
/// again is found, the window is read from its fresh snapshot and the run's next event arrives from it.
#[test]
fn flake69_a_window_whose_snapshot_got_no_answer_is_read_once_the_host_is_found_again() -> R {
    let (dir, project) = project()?;
    let mut first = Again::start(
        dir.path().join("host.sock"),
        "t-first",
        "t-second",
        Life::First,
    )?;
    first.announce(&project)?;
    let conn = Conn::new(&project, first.host());
    // The host closes without an answer, and the project is another client's and cannot even be opened.
    let project_lock = start_lock(&project)?;
    let closed = std::os::unix::fs::PermissionsExt::from_mode(0o000);
    std::fs::set_permissions(&project, closed)?;
    first.set_life(Life::NoAnswer);
    // H is 0: the window is read from a snapshot, asked for first.
    let link = conn.resume("R", false, 0);
    until("the getRun got no answer", || {
        first.seen().iter().any(|line| line.ends_with(" no-answer"))
    })?;
    // The host started again serves the same socket path but is not found yet: the rediscovery finds nothing, once
    // more than once (two of the reader's 500 ms turns).
    first.finish()?;
    let second = Again::start(
        dir.path().join("host.sock"),
        "t-first",
        "t-second",
        Life::Second,
    )?;
    std::thread::sleep(Duration::from_millis(1500));
    std::fs::set_permissions(
        &project,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )?;
    // Only now is the host started again found.
    second.announce(&project)?;
    let got = expect(
        &link,
        Duration::from_secs(15),
        &["unavailable", "window", "up", "caught", "event"],
    )
    .map_err(|why| format!("{why}: the unanswered snapshot ended the reader"))?;
    assert_eq!(unavailable(&got), "getRun unavailable");
    let Got::Window(window) = &got[1] else {
        return Err("not a window".into());
    };
    assert_eq!(
        window.snapshot["watermark"], 5,
        "the window is read again from the host started again"
    );
    let Got::Event(event) = &got[4] else {
        return Err("not an event".into());
    };
    assert_eq!(
        (event["seq"].as_i64(), event["kind"].as_str()),
        (Some(6), Some("run.resumed"))
    );
    let seen = second.seen();
    assert!(
        seen.iter().all(|line| line.ends_with(" second")),
        "the first host's token reached the next host: {seen:?}"
    );
    assert!(
        seen.len() >= 3
            && seen[0] == "GET /healthz second"
            && seen[1] == "GET /v1/runs/R second"
            && seen
                .last()
                .is_some_and(|line| line.starts_with("GET /v1/events?run_id=R&after=5")),
        "the host is looked for again, then the snapshot and the stream are asked of the host found again: {seen:?}"
    );
    assert!(
        conn.refused().is_none(),
        "no token of the first host reached the next host"
    );
    assert_eq!(
        first
            .seen()
            .iter()
            .filter(|line| line.ends_with(" no-answer"))
            .count(),
        1,
        "one unanswered snapshot, then the host found again: {:?}",
        first.seen()
    );
    drop(project_lock);
    Ok(())
}

/// FLAKE-69, the stream's own failure: the stream died and the connection that follows is closed without an answer;
/// the host cannot be found again (the project is another client's and cannot be opened), while the host started
/// again already serves the same socket path with a token of its own. Before the fix the reader opened the stream
/// again with the first host's token against it (403: stale, the reader ended). It looks for the host again first,
/// and the run's next event arrives from the new host.
#[test]
fn flake69_a_stream_that_got_no_answer_opens_against_the_host_found_again() -> R {
    let (dir, project) = project()?;
    let mut first = Again::start(
        dir.path().join("host.sock"),
        "t-first",
        "t-second",
        Life::First,
    )?;
    let conn = Conn::new(&project, first.host());
    let link = conn.resume("R", false, 5);
    expect(&link, Duration::from_secs(5), &["up", "caught"])?;
    // The host is gone for good: the project is another client's and cannot even be opened (so the client's
    // rediscovery finds nothing at once, root or not), and the connection that follows the stream's end is closed
    // without an answer.
    let project_lock = start_lock(&project)?;
    let closed = std::os::unix::fs::PermissionsExt::from_mode(0o000);
    std::fs::set_permissions(&project, closed)?;
    first.set_life(Life::NoAnswer);
    first.end_streams();
    expect(&link, Duration::from_secs(5), &["down"])?;
    until("the reopen got no answer", || {
        first.seen().iter().any(|line| line.ends_with(" no-answer"))
    })?;
    // The host started again takes the socket path at once but is not found yet (no `host.json` names it): the
    // reader's rediscovery finds nothing, once more than once (two of its 500 ms turns).
    first.finish()?;
    let second = Again::start(
        dir.path().join("host.sock"),
        "t-first",
        "t-second",
        Life::Second,
    )?;
    std::thread::sleep(Duration::from_millis(1500));
    std::fs::set_permissions(
        &project,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )?;
    // Only now is the host started again found.
    second.announce(&project)?;
    let got =
        expect(&link, Duration::from_secs(15), &["up", "caught", "event"]).map_err(|why| {
            format!(
                "{why}: the reopen went to the next host with the first host's token (403, stale)"
            )
        })?;
    let Got::Event(event) = &got[2] else {
        return Err("not an event".into());
    };
    assert_eq!(
        (event["seq"].as_i64(), event["kind"].as_str()),
        (Some(6), Some("run.resumed"))
    );
    assert_eq!(
        second.seen(),
        vec![
            "GET /healthz second".to_owned(),
            "GET /v1/events?run_id=R&after=5 second".to_owned()
        ],
        "the host is looked for again, then only the host found again is asked"
    );
    assert!(
        conn.refused().is_none(),
        "no token of the first host reached the next host"
    );
    assert_eq!(
        first
            .seen()
            .iter()
            .filter(|line| line.ends_with(" no-answer"))
            .count(),
        1,
        "one failed rediscovery, then the host found again: {:?}",
        first.seen()
    );
    drop(project_lock);
    Ok(())
}

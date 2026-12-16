//! IAUD-011: what the Timeline says of an empty list, and its row of a public gap, in the drawn buffer. The pages come
//! from a scripted host socket through the client's own `load_timeline`, as its reader does (fixture, no host).
use super::*;
use crate::client::HostInfo;
use std::io::{Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};

/// One page of `/v1/timeline`.
type Page = (Vec<serde_json::Value>, Option<&'static str>);

/// A host socket that answers each request in turn with the next page, all at watermark 900.
struct Host {
    dir: tempfile::TempDir,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Host {
    fn start(pages: Vec<Page>) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let listener = UnixListener::bind(dir.path().join("h.sock")).expect("bind");
        let thread = std::thread::spawn(move || {
            for (items, next) in pages {
                let (stream, _) = listener.accept().expect("a request");
                answer(stream, &items, next);
            }
        });
        Self {
            dir,
            thread: Some(thread),
        }
    }

    /// The App's pending Timeline read, answered through the product's reader.
    fn serve(&self, app: &mut App) {
        let query = app
            .take_pending_timeline_read()
            .expect("a Timeline read is pending");
        let host = HostInfo {
            pid: std::process::id(),
            socket: self.dir.path().join("h.sock"),
            token: "fixture".to_owned(),
        };
        let page = crate::timeline::load_timeline(&host, &query).map_err(|e| format!("{e:?}"));
        assert!(page.is_ok(), "{page:?}");
        app.apply_timeline_read(&query, page);
    }

    fn end(mut self) {
        self.thread
            .take()
            .expect("the host")
            .join()
            .expect("every page was asked");
    }
}

fn answer(mut stream: UnixStream, items: &[serde_json::Value], next: Option<&str>) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    let (mut head, mut byte) = (Vec::new(), [0u8; 1]);
    while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|n| n == 1) {
        head.push(byte[0]);
    }
    let body = json!({"items": items, "next_cursor": next, "watermark": 900}).to_string();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
    .expect("answer");
}

/// One Project row of `R`.
fn block(seq: i64, kind: &str, summary: &str) -> serde_json::Value {
    json!({"block_id": format!("event:p1:{seq}:0"), "seq": seq, "kind": kind, "run_id": "R", "iteration_id": null,
        "role": "developer", "attempt_id": "A1", "session_id": null, "spec_id": null, "candidate_id": null,
        "role_epoch": 1, "summary": summary, "refs": []})
}

fn timeline(dir: &std::path::Path) -> App {
    let (mut app, _) = workspace(dir);
    app.enter_timeline();
    app
}

const MORE: &str = "本页无匹配 · 尚有未载入的历史";

/// IAUD-011 (T7): an empty list says whether it is being read, whether events not read could still match, or that
/// nothing matches; exactly one of the three.
#[test]
fn ioracle_the_empty_timeline_says_what_is_not_read() {
    let only = |app: &App, want: &str| {
        let shown = rows(app, 40);
        one_row(&shown, want);
        for other in ["读取中", MORE, "无匹配"] {
            let there = shown.iter().any(|row| row == other);
            assert_eq!(there, other == want, "{other}:\n{}", shown.join("\n"));
        }
    };
    let dir = tempfile::tempdir().expect("tempdir");
    // No row and a cursor: 900 events are committed, the page read some and found none; older ones remain.
    // Then (R) no row and no cursor: the whole history was read.
    let host = Host::start(vec![(vec![], Some("c-1")), (vec![], None)]);
    let mut app = timeline(dir.path());
    only(&app, "读取中");
    host.serve(&mut app);
    only(&app, MORE);
    app.key(key(KeyCode::Char('R')));
    only(&app, "读取中");
    host.serve(&mut app);
    only(&app, "无匹配");
    host.end();
}

/// IAUD-011 (T7): an older page without a row still has the newer rows it came from behind it.
#[test]
fn ioracle_an_empty_older_timeline_page_names_the_rows_not_read() {
    let dir = tempfile::tempdir().expect("tempdir");
    let newest = vec![
        block(899, "task.moved", "T1"),
        block(900, "task.moved", "T2"),
    ];
    // The older page has no row and no cursor: only the newer side (899 and 900) is left to read.
    let host = Host::start(vec![(newest, Some("c-1")), (vec![], None)]);
    let mut app = timeline(dir.path());
    host.serve(&mut app);
    one_row(&rows(&app, 40), "> #900 task.moved T2");
    app.key(key(KeyCode::PageUp));
    host.serve(&mut app);
    let shown = rows(&app, 40);
    one_row(&shown, MORE);
    assert!(
        !shown.iter().any(|row| row.contains("task.moved")),
        "{shown:?}"
    );
    host.end();
}

/// IAUD-011 (T9): a public gap is a row of its own with its seq, its kind and its reason.
#[test]
fn ioracle_a_public_gap_is_a_timeline_row_with_its_reason() {
    let dir = tempfile::tempdir().expect("tempdir");
    let page = vec![
        block(41, "public.message", "before the gap"),
        block(42, "public.gap", "native_stream_unfinished"),
        block(43, "public.message", "after the gap"),
    ];
    let host = Host::start(vec![(page, None)]);
    let mut app = timeline(dir.path());
    host.serve(&mut app);
    let shown = rows(&app, 40);
    let at = |want: &str| shown.iter().position(|row| row == want);
    one_row(&shown, "  #42 public.gap native_stream_unfinished");
    // Between its neighbours by seq; the newest is the selected one.
    let gap = at("  #42 public.gap native_stream_unfinished");
    assert_eq!(
        at("  #41 public.message before the gap").map(|y| y + 1),
        gap
    );
    assert_eq!(at("> #43 public.message after the gap"), gap.map(|y| y + 1));
    host.end();
}

//! M4 independent oracles (IAUD-004, IAUD-011): the counts and byte lengths a block or the Timeline shows, read from
//! the drawn buffer and compared with values worked out by hand from each test's own fixture. No expected value here
//! comes from product code: every one is a constant with its derivation beside it (fixture, no host).
use super::*;

mod timeline;

/// Wide enough that no line a test reads is wrapped.
const WIDE: u16 = 200;

/// One check execution's `evidence.recorded` of `C1` with `observations` and the artifact rows `artifacts`.
fn check(
    app: &mut App,
    seq: i64,
    evidence: &str,
    observations: Vec<serde_json::Value>,
    artifacts: serde_json::Value,
) {
    event(
        app,
        seq,
        "evidence.recorded",
        json!({"evidence_id": evidence, "record_id": evidence, "attempt_id": "A-rev", "check_id": "iora",
            "candidate_id": "C1", "kind": "check", "outcome": "FAIL", "observations": observations,
            "artifacts": artifacts}),
    );
}

/// A registered text artifact row of `bytes` bytes.
fn file(id: &str, kind: &str, name: &str, bytes: u64) -> serde_json::Value {
    json!({"artifact_id": id, "sha256": format!("sha-{id}"), "path": format!("objects/{id}"), "bytes": bytes,
        "mime": "text/plain; charset=utf-8", "kind": kind, "name": name, "text_kind": "text"})
}

/// The drawn rows, each without the blanks after its text.
fn rows(app: &App, height: u16) -> Vec<String> {
    draw(app, WIDE, height)
        .into_iter()
        .map(|row| row.trim_end().to_owned())
        .collect()
}

/// `want` is exactly one whole drawn row.
fn one_row(shown: &[String], want: &str) {
    assert_eq!(
        shown.iter().filter(|row| row.as_str() == want).count(),
        1,
        "one row is {want:?}:\n{}",
        shown.join("\n")
    );
}

/// Select `id` and open it; its reads answered.
fn open(app: &mut App, id: &str) {
    select_by_keys(app, id);
    app.key(key(KeyCode::Enter));
    read(app);
}

/// Every page the blocks ask for, answered: a poll takes one page of at most 256 KiB, and no body here has more than 16.
fn read(app: &mut App) {
    for _ in 0..32 {
        app.poll_blocks();
    }
}

/// `count` observations `TEST-901-01..`, the 8th, 16th and 24th FAIL, the others PASS.
fn every_eighth_fails(count: usize) -> Vec<serde_json::Value> {
    (1..=count)
        .map(|n| {
            json!({"test_id": format!("TEST-901-{n:02}"),
                "status": if matches!(n, 8 | 16 | 24) { "FAIL" } else { "PASS" }})
        })
        .collect()
}

/// IAUD-004 (T5): a check's block names its body's file with that file's bytes, and each registered file with its own.
#[test]
fn ioracle_a_check_block_names_each_files_bytes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    fake.put("out-1", Ok(b"iora out\n".to_vec()));
    fake.put("err-1", Ok(b"iora err 2\n".to_vec()));
    let files = |out: u64| {
        json!([
            file("exec-1", "execution", "execution.json", 41),
            file("out-1", "stdout", "stdout.log", out),
            file("err-1", "stderr", "stderr.log", 11),
            file("rep-1", "artifact", "report.txt", 7)
        ])
    };
    let one = || vec![json!({"test_id": "TEST-901-01", "status": "PASS"})];
    check(&mut app, 5, "E1", one(), files(9));
    open(&mut app, "entity:test:E1");
    let shown = rows(&app, 40);
    // "iora out" is 8 bytes, its newline the 9th; the other files' lengths are the fixture's own (41, 11, 7).
    one_row(&shown, "  正文 stdout.log（9 字节）");
    one_row(
        &shown,
        "  引用 execution.json execution 41 字节 sha256 sha-exec-1",
    );
    one_row(&shown, "  引用 stdout.log stdout 9 字节 sha256 sha-out-1");
    one_row(&shown, "  引用 stderr.log stderr 11 字节 sha256 sha-err-1");
    one_row(&shown, "  引用 report.txt artifact 7 字节 sha256 sha-rep-1");
    // An empty stdout.log: the body is stderr.log with its own bytes ("iora err 2" is 10, its newline the 11th), and
    // stdout.log is still listed, with 0.
    check(&mut app, 6, "E2", one(), files(0));
    open(&mut app, "entity:test:E2");
    let shown = rows(&app, 40);
    one_row(&shown, "  正文 stderr.log（11 字节）");
    one_row(&shown, "  引用 stdout.log stdout 0 字节 sha256 sha-out-1");
}

/// T07S5B-R-852, the other side: the last block is taller than the pane, its first row is kept, and its one line of
/// output is below the pane. End turns no page of it and leads to the end of the list all the same: the kept row lets go.
#[test]
fn ioracle_end_over_a_kept_check_taller_than_the_pane_shows_its_end() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    fake.put("out-1", Ok(b"iora out\n".to_vec()));
    let files = json!([file("out-1", "stdout", "stdout.log", 9)]);
    check(&mut app, 5, "E1", every_eighth_fails(30), files);
    rows(&app, 24);
    select_by_keys(&mut app, "entity:test:E1");
    rows(&app, 24);
    app.key(key(KeyCode::Enter));
    read(&mut app);
    let kept = rows(&app, 24);
    let has = |shown: &[String], text: &str| shown.iter().any(|row| row.contains(text));
    assert!(has(&kept, "展开 test entity:test:E1"), "{kept:#?}");
    assert!(!has(&kept, "iora out"), "{kept:#?}");
    app.key(key(KeyCode::End));
    let shown = rows(&app, 24);
    assert!(has(&shown, "iora out"), "{shown:#?}");
    assert!(!has(&shown, "展开 test entity:test:E1"), "{shown:#?}");
}

/// IAUD-004 (T4): the fullscreen check block says how many observations it does not show: those shown and those said
/// to be left are the fixture's 25.
#[test]
fn ioracle_fullscreen_counts_the_observations_left_out() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    fake.put("out-1", Ok(b"iora out\n".to_vec()));
    let files = json!([file("out-1", "stdout", "stdout.log", 9)]);
    check(&mut app, 5, "E1", every_eighth_fails(25), files);
    open(&mut app, "entity:test:E1");
    let listed = |shown: &[String]| {
        shown
            .iter()
            .filter(|row| row.starts_with("  观测 TEST-901-"))
            .count()
    };
    let folded = rows(&app, 48);
    assert_eq!(listed(&folded), 25, "expanded, every one is listed");
    assert!(!folded.join("\n").contains("其余"), "{folded:?}");
    app.key(key(KeyCode::Char('f')));
    let shown = rows(&app, 40);
    // The 40-row terminal leaves the block 36 rows (a bar above, the focus line, the draft and the status bar below);
    // a third of them are observations, 12. 25 - 12 = 13.
    assert_eq!(listed(&shown), 12, "{}", shown.join("\n"));
    one_row(&shown, "  观测 其余 13 条在展开视图中 · Esc 返回");
}

/// IAUD-004 (T4): the check block whose observation lines left the body ledger says how many they were.
#[test]
fn ioracle_observation_lines_out_of_memory_are_counted() {
    const MIB: usize = 1024 * 1024;
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    fake.put("out-1", Ok(b"iora out\n".to_vec()));
    let files = json!([file("out-1", "stdout", "stdout.log", 9)]);
    check(&mut app, 5, "E1", every_eighth_fails(17), files);
    open(&mut app, "entity:test:E1");
    one_row(&rows(&app, 60), "  观测 TEST-901-17 PASS");
    // Two bodies that do not fit the 4 MiB ledger together (2 + 3 = 5 MiB): what is farthest from the selected block
    // leaves first, and that is the check's, the first row.
    for (seq, id, len) in [(6, "blk-2m", 2 * MIB), (7, "blk-3m", 3 * MIB)] {
        fake.put(id, Ok(vec![b'm'; len]));
        event(
            &mut app,
            seq,
            "public.message",
            json!({"block_id": id, "speaker": "assistant", "role": "developer", "stream": "text",
                "first_offset": 0, "complete": true,
                "refs": [file(id, "public_segment", "public text", len as u64)]}),
        );
        open(&mut app, id);
    }
    let shown = rows(&app, 60);
    assert!(
        !shown.iter().any(|row| row.starts_with("  观测 TEST-")),
        "its lines left:\n{}",
        shown.join("\n")
    );
    // The fixture's 17 observations: not their FAIL 2, PASS 15 or the bytes their lines took.
    one_row(&shown, "  观测 17 条已让出内存 · Enter 重新读取");
}

/// IAUD-004 (T4): observation lines over the 1 MiB text bound are counted in the last line.
#[test]
fn ioracle_observation_lines_over_the_text_bound_are_counted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    fake.put("out-1", Ok(b"iora out\n".to_vec()));
    // One line is "观测 " (3 + 3 + 1 = 7 bytes), the id (2 + 65,521 = 65,523) and " PASS" (5): 65,535 bytes, with its
    // newline 65,536 = 64 KiB. 1 MiB holds 16 of those (16 x 64 KiB, the last without its newline); 20 - 16 = 4.
    let long = (1..=20)
        .map(|n| json!({"test_id": format!("{n:02}{}", "x".repeat(65_521)), "status": "PASS"}))
        .collect();
    let files = json!([file("out-1", "stdout", "stdout.log", 9)]);
    check(&mut app, 5, "E1", long, files);
    open(&mut app, "entity:test:E1");
    one_row(&rows(&app, 40), "  观测 另有 4 条未列出（文本上限 1 MiB）");
}

/// IAUD-004 (T5): a body over the cache bound names its whole length and the window shown, at its start and its end.
#[test]
fn ioracle_a_body_over_the_bound_names_its_length_and_window() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    // 5 MiB + 17 = 5 x 1,048,576 + 17 = 5,242,897 bytes, in two registered files (5,242,880 and 17).
    fake.put("seg-1", Ok(vec![b'b'; 5_242_880]));
    fake.put("seg-2", Ok(vec![b'e'; 17]));
    event(
        &mut app,
        5,
        "public.tool_completed",
        json!({"block_id": "blk-5m", "name": "bash", "stream": "text", "first_offset": 0, "complete": true,
            "refs": [file("seg-1", "public_segment", "public text", 5_242_880),
                file("seg-2", "public_segment", "public text", 17)]}),
    );
    open(&mut app, "blk-5m");
    let line = |window: &str| {
        format!(
            "  正文 5242897 字节，超过 4 MiB 缓存上限，按窗口读取（每页至多 256 KiB）：窗口 字节 {window} · PageUp/PageDown 翻页 · \
             Home/End 首尾"
        )
    };
    // 256 KiB = 262,144 bytes from the start.
    one_row(&rows(&app, 40), &line("0..262144"));
    app.key(key(KeyCode::End));
    read(&mut app);
    // The last 256 KiB: 5,242,897 - 262,144 = 4,980,753.
    one_row(&rows(&app, 40), &line("4980753..5242897"));
}

/// IAUD-004 (T5): a body being read says how many of its bytes arrived.
#[test]
fn ioracle_a_body_being_read_counts_its_bytes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    fake.put("seg-1", Ok(vec![b'c'; 600_000]));
    event(
        &mut app,
        5,
        "public.tool_completed",
        json!({"block_id": "blk-600k", "name": "bash", "stream": "text", "first_offset": 0, "complete": true,
            "refs": [file("seg-1", "public_segment", "public text", 600_000)]}),
    );
    select_by_keys(&mut app, "blk-600k");
    app.key(key(KeyCode::Enter));
    // Pages of 256 KiB: 262,144 bytes after the first, 524,288 after the second; the third ends the body.
    for received in [0, 262_144, 524_288] {
        one_row(&rows(&app, 40), &format!("  读取中 {received}/600000 字节"));
        app.poll_blocks();
    }
    let shown = rows(&app, 40).join("\n");
    assert!(
        !shown.contains("读取中") && shown.contains("cccc"),
        "{shown}"
    );
}

/// A 600,000-byte segment whose bytes are answered up to `allowed` only; a page beyond it waits (20 s at most).
#[derive(Debug, Default)]
struct Pages {
    allowed: Mutex<u64>,
    more: std::sync::Condvar,
}

impl Pages {
    fn allow(&self, bytes: u64) {
        *self.allowed.lock().expect("pages") = bytes;
        self.more.notify_all();
    }
}

impl SegmentFetch for Pages {
    fn range(&self, _: &BodySegment, start: u64, end: u64) -> Result<Vec<u8>, ReaderError> {
        let allowed = self.allowed.lock().expect("pages");
        let (allowed, late) = self
            .more
            .wait_timeout_while(allowed, Duration::from_secs(20), |allowed| *allowed <= end)
            .expect("pages");
        drop(allowed);
        if late.timed_out() {
            return Err(failure(ReaderErrorKind::NotFound, "the page was held"));
        }
        Ok(vec![b'c'; (end - start + 1) as usize])
    }
}

/// IORA-A-002: the poll that takes a page of a body being read says the frame changed, so its count is drawn; a poll
/// while no page arrived says nothing changed, so a read in flight never redraws by itself.
#[test]
fn ioracle_a_poll_is_a_change_only_when_a_page_arrived() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, _) = workspace(dir.path());
    let pages = Arc::new(Pages::default());
    app.blocks.set_fetch(pages.clone());
    event(
        &mut app,
        5,
        "public.tool_completed",
        json!({"block_id": "blk-600k", "name": "bash", "stream": "text", "first_offset": 0, "complete": true,
            "refs": [file("seg-1", "public_segment", "public text", 600_000)]}),
    );
    select_by_keys(&mut app, "blk-600k");
    app.key(key(KeyCode::Enter));
    let quiet = |app: &mut App, when: &str| {
        for _ in 0..50 {
            assert!(!app.poll_blocks(), "a change with no page: {when}");
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    one_row(&rows(&app, 40), "  读取中 0/600000 字节");
    quiet(&mut app, "the first page is held");
    // Pages of 256 KiB = 262,144 bytes: the second ends at 2 x 262,144 = 524,288, the third at 600,000.
    for (arrived, want) in [
        (262_144, Some("  读取中 262144/600000 字节")),
        (524_288, Some("  读取中 524288/600000 字节")),
        (600_000, None),
    ] {
        let before = rows(&app, 40);
        pages.allow(arrived);
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let changed = app.poll_blocks();
            let shown = rows(&app, 40);
            if shown != before {
                assert!(
                    changed,
                    "{arrived} bytes arrived and the poll says nothing changed:\n{}",
                    shown.join("\n")
                );
                match want {
                    Some(row) => one_row(&shown, row),
                    None => assert!(shown.iter().any(|row| row.contains("cccc")), "{shown:?}"),
                }
                break;
            }
            assert!(Instant::now() < end, "{arrived} bytes never arrived");
            std::thread::sleep(Duration::from_millis(1));
        }
        quiet(&mut app, "the next page is held, or the body is whole");
    }
}

/// AC-012-03 「无PASS/空成功」 for each of the eight kinds: a block whose own body cannot be read says no outcome of its
/// own, expanded or fullscreen. What names it stays (its evidence, candidate, check, TEST ids and references), its
/// folded history row keeps the outcome, and so does the body once it is read.
#[test]
fn s5a_a_block_whose_body_cannot_be_read_says_no_outcome_whatever_its_kind() {
    const MIB: usize = 1024 * 1024;
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    six(&mut app, &fake);
    // The kinds whose body is the event's own payload, each naming an outcome; the task's row is read at the host.
    event(
        &mut app,
        7,
        "handoff.prepared",
        json!({"from": "dev", "to": "qa", "outcome": "PASS"}),
    );
    event(
        &mut app,
        8,
        "decision.applied",
        json!({"decision_id": "D2", "outcome": "PASS"}),
    );
    event(
        &mut app,
        9,
        "candidate.frozen",
        json!({"candidate_id": "C1", "diff_base": "b0",
            "diff_stats": {"files_changed": 1, "insertions": 2, "deletions": 3},
            "artifacts": [file("gone-diff", "candidate_diff", "candidate.diff", 9)]}),
    );
    for (seq, kind, id) in [
        (11, "public.message", "gone-msg"),
        (12, "public.tool_completed", "gone-tool"),
    ] {
        event(
            &mut app,
            seq,
            kind,
            json!({"block_id": id, "speaker": "assistant", "role": "developer", "stream": "text", "name": "bash",
                "outcome": "PASS", "first_offset": 0, "complete": true,
                "refs": [file(id, "public_segment", "public text", 9)]}),
        );
    }
    // Two bodies that do not fit the 4 MiB ledger together: the payloads above them leave it, and this source has no
    // events route to read them again.
    for (seq, id, len) in [(13, "blk-2m", 2 * MIB), (14, "blk-3m", 3 * MIB)] {
        fake.put(id, Ok(vec![b'm'; len]));
        event(
            &mut app,
            seq,
            "public.message",
            json!({"block_id": id, "speaker": "assistant", "role": "developer", "stream": "text",
                "first_offset": 0, "complete": true,
                "refs": [file(id, "public_segment", "public text", len as u64)]}),
        );
        open(&mut app, id);
        app.key(key(KeyCode::Char(' ')));
    }
    check_with_blanks_in_its_ids(&mut app, 15);
    // One that failed, its ids plain: the same block is read after its error below.
    let observed = vec![
        json!({"test_id": "TEST-901-01", "status": "PASS"}),
        json!({"test_id": "TEST-901-02", "status": "FAIL"}),
    ];
    let files = json!([
        file("exec-1", "execution", "execution.json", 41),
        file("gone-out", "stdout", "stdout.log", 9)
    ]);
    check(&mut app, 16, "E10", observed, files);
    // The host's answers: the evidence with the outcome it was recorded with, its file gone; no task row.
    let answer = |app: &mut App| {
        for job in app.blocks.take_jobs() {
            let done = match job {
                Job::Resolve {
                    tag,
                    need: Need::Evidence { .. },
                } => JobDone::Resolved {
                    tag,
                    result: Ok((
                        vec![Piece::Segment(BodySegment {
                            artifact_id: "gone-evidence".to_owned(),
                            sha256: "s".to_owned(),
                            first_offset: 0,
                            len: 9,
                            text: true,
                        })],
                        vec![
                            "candidate C1".to_owned(),
                            "evidence E1  state current (current)".to_owned(),
                            "kind check，check unit，two b\u{1f}PASS".to_owned(),
                        ],
                    )),
                },
                Job::Resolve { tag, .. } => JobDone::Resolved {
                    tag,
                    result: Err(failure(ReaderErrorKind::NotFound, "no such task")),
                },
                Job::Copy { tag, .. } => panic!("{}: no copy was asked", tag.block_id),
            };
            app.blocks.done(done);
        }
        read(app);
    };
    // The whole block, title and error included: each row is a literal of the test, so no outcome stands anywhere in it.
    const GONE: [&str; 2] = [
        "404 ARTIFACT_NOT_FOUND",
        "HTTP 404 ARTIFACT_NOT_FOUND (unknown_id)",
    ];
    const EVICTED: [&str; 2] = ["TRANSPORT_ERROR", "no events route to read the part again"];
    let mut wrong = Vec::new();
    for (kind, id, own, candidate, [error, detail]) in [
        (BlockKind::Message, "gone-msg", &[][..], false, GONE),
        (BlockKind::Tool, "gone-tool", &[], false, GONE),
        (BlockKind::Handoff, "event:p1:7:0", &[], false, EVICTED),
        (BlockKind::Decision, "event:p1:8:0", &[], false, EVICTED),
        (
            BlockKind::Task,
            "entity:task:T1",
            &[],
            false,
            ["404 ARTIFACT_NOT_FOUND", "no such task"],
        ),
        (
            BlockKind::Diff,
            "entity:diff:C1",
            &["  candidate C1", "  差异 基线 b0，文件 1，+2 -3"],
            true,
            GONE,
        ),
        (
            BlockKind::Evidence,
            "event:p1:5:0",
            &[
                "  candidate C1",
                "  evidence E1  state current (current)",
                "  kind check，check unit，two b",
            ],
            true,
            GONE,
        ),
        (
            BlockKind::Test,
            "entity:test:E9",
            &[
                "  正文 stdout.log（9 字节）",
                "  evidence E9，candidate C1，check iora，two b",
                "  引用 execution.json execution 41 字节 sha256 sha-exec-1",
                "  引用 stdout.log stdout 9 字节 sha256 sha-gone-out",
                "  观测 TEST-901-02 second，part",
                "  观测 TEST-901-01 条目",
                "  观测 TEST-901-03",
            ],
            false,
            GONE,
        ),
        (
            BlockKind::Test,
            "entity:test:E10",
            &[
                "  正文 stdout.log（9 字节）",
                "  evidence E10，candidate C1，check iora",
                "  引用 execution.json execution 41 字节 sha256 sha-exec-1",
                "  引用 stdout.log stdout 9 字节 sha256 sha-gone-out",
                "  观测 TEST-901-02",
                "  观测 TEST-901-01",
            ],
            false,
            GONE,
        ),
    ] {
        assert_eq!(app.blocks.kind(id), Some(kind), "{id}");
        open(&mut app, id);
        answer(&mut app);
        let (expanded, full) = both_views(&mut app, id, answer);
        let named = kind.as_str();
        for (view, title, shown) in [
            (
                "expanded",
                format!("  展开 {named} {id} · Space 折叠 · Esc 返回"),
                &expanded,
            ),
            ("fullscreen", format!("全屏 {named} {id} · Esc 返回"), &full),
        ] {
            let mut want = vec![title];
            want.extend(own.iter().map(|row| (*row).to_owned()));
            want.push(format!("  block {id}"));
            want.extend(candidate.then(|| "  candidate C1".to_owned()));
            want.push("  status error".to_owned());
            want.push(format!("  error {error}"));
            want.push(format!("  detail {detail}"));
            want.push("  actions retry return".to_owned());
            if *shown != want {
                wrong.push(format!("{kind:?} {view}: {shown:#?}\nnot {want:#?}"));
            }
        }
        app.key(key(KeyCode::Esc));
        app.key(key(KeyCode::Char(' ')));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // The list's own rows are history: the check's folded row says what was recorded.
    let folded = rows(&app, 60).join("\n");
    assert!(
        folded.contains("测试 E9 · iora，two b · ") && folded.contains("FAIL 1 PASS 2"),
        "{folded}"
    );
    assert!(
        folded.contains("测试 E10 · iora · ") && folded.contains("FAIL 1 PASS 1"),
        "{folded}"
    );
    // The same block, read: the same lines say it again.
    fake.put("gone-out", Ok(b"iora out\n".to_vec()));
    open(&mut app, "entity:test:E10");
    let shown = rows(&app, 60);
    one_row(&shown, "  evidence E10，candidate C1，check iora，FAIL");
    one_row(&shown, "  观测 TEST-901-02 FAIL");
    one_row(&shown, "  观测 TEST-901-01 PASS");
}

/// An INVALID check: its ids are recorded as it was given them, with blanks, with 条 and with the lines' own comma.
fn check_with_blanks_in_its_ids(app: &mut App, seq: i64) {
    event(
        app,
        seq,
        "evidence.recorded",
        json!({"evidence_id": "E9", "record_id": "E9", "attempt_id": "A-rev", "check_id": "iora，two b",
            "candidate_id": "C1", "kind": "check", "outcome": "INVALID",
            "observations": [
                {"test_id": "TEST-901-01 条目", "status": "PASS"},
                {"test_id": "TEST-901-02 second，part", "status": "FAIL"},
                {"test_id": "TEST-901-03", "status": "PASS"}],
            "artifacts": [
                file("exec-1", "execution", "execution.json", 41),
                file("gone-out", "stdout", "stdout.log", 9)]}),
    );
}

/// The same check read: the whole block says what was recorded, byte for byte as before its error view had a rule of its
/// own (this test passes on the product before AC-012-03's fix too).
#[test]
fn s5a_a_check_block_that_was_read_says_every_outcome_it_recorded() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (mut app, fake) = workspace(dir.path());
    check_with_blanks_in_its_ids(&mut app, 5);
    fake.put("gone-out", Ok(b"iora out\n".to_vec()));
    open(&mut app, "entity:test:E9");
    let (expanded, full) = both_views(&mut app, "entity:test:E9", read);
    let own = [
        "  正文 stdout.log（9 字节）",
        "  evidence E9，candidate C1，check iora，two b，INVALID",
        "  引用 execution.json execution 41 字节 sha256 sha-exec-1",
        "  引用 stdout.log stdout 9 字节 sha256 sha-gone-out",
        "  观测 TEST-901-02 second，part FAIL",
        "  观测 TEST-901-01 条目 PASS",
        "  观测 TEST-901-03 PASS",
        "  iora out",
        // After the body's last newline.
        "  ",
    ];
    assert_eq!(
        expanded[0],
        "  展开 test entity:test:E9 · Space 折叠 · Esc 返回"
    );
    assert_eq!(expanded[1..], own);
    assert_eq!(full[0], "全屏 test entity:test:E9 · Esc 返回");
    assert_eq!(full[1..], own);
}

/// The rows of the open block `id`, expanded and then in full screen; `answer` answers what the second asks.
fn both_views(app: &mut App, id: &str, answer: impl Fn(&mut App)) -> (Vec<String>, Vec<String>) {
    let expanded = app.blocks.rows(
        id,
        blocks::Room {
            width: usize::from(WIDE),
            rows: blocks::EXPANDED_LINES,
        },
    );
    app.key(key(KeyCode::Char('f')));
    answer(app);
    let room = blocks::Room {
        width: usize::from(WIDE),
        rows: 40,
    };
    let (_, full) = app
        .blocks
        .fullscreen_rows(room, crate::tui::icons::IconSet::Auto)
        .unwrap_or_else(|| panic!("{id} fullscreen"));
    (expanded, full)
}

//! M4 independent oracles in the real terminal (IAUD-004, IAUD-011): the counts and byte lengths the blocks and the
//! Timeline show for facts a real host committed. The S5a fixture's host, Run and producers give the facts (a check the
//! product ran, public parts its Store recorded; no agent, no model call); every expected value is a constant worked
//! out by hand from the script or the text the test itself wrote, never read back from the host or from product code.

use super::*;
use std::io::{Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicBool, Ordering};

/// The checkout with the check `id` (`script`) in its frozen plan: its candidate, and the evidence of that check run by
/// the product, which must end as `outcome`.
pub(super) fn run_check(fixture: &Fixture, id: &str, script: &str, outcome: &str) -> R<String> {
    let plan_path = fixture.root().join("tests/check-plan.json");
    let mut plan: Value = serde_json::from_slice(&std::fs::read(&plan_path)?)?;
    plan["checks"][id] = f13::check(script);
    std::fs::write(
        &plan_path,
        format!("{}\n", serde_json::to_string_pretty(&plan)?),
    )?;
    shared(fixture.project.commit_tree(id))?;
    let host = fixture.host()?;
    let r1 = fixture.r1()?;
    let candidate = shared(fixture.runtime.block_on(fixture.project.freeze(host, &r1)))?;
    let (evidence, got, why) = shared(
        fixture
            .runtime
            .block_on(fixture.project.check(host, &candidate, id, "A-rev")),
    )?;
    assert_eq!(got, outcome, "{id}: {why}");
    Ok(evidence)
}

/// The screen's rows, each without the blanks after its text.
fn rows(screen: &str) -> Vec<&str> {
    screen.lines().map(str::trim_end).collect()
}

/// `want` is exactly one whole screen row.
fn one_row(screen: &str, want: &str) {
    assert_eq!(
        rows(screen).iter().filter(|row| **row == want).count(),
        1,
        "one row is {want:?}:\n{screen}"
    );
}

/// The selected block opened and its body read whole.
fn open_loaded(tui: &mut Tui, id: &str) -> R {
    tui.select(id)?;
    let since = tui.settled()?;
    tui.key(b"\r")?;
    tui.settle(since, Some("loaded"))
}

/// IAUD-004: a check the product ran prints 9 bytes to stdout, 11 to stderr and 25 result lines. Its block names the
/// files' bytes, says in fullscreen how many observations it leaves out, and, once two large bodies took the client's
/// 4 MiB, how many observation lines left memory; Enter reads them again.
#[test]
fn ioracle_pty_a_check_block_counts_its_bytes_and_observations() -> R {
    let fixture = Fixture::new("mouse = false\n")?;
    // The 8th, 16th and 24th of 25 fail: the command fails with them.
    let evidence = run_check(
        &fixture,
        "iora",
        "echo 'iora out'; echo 'iora err 2' >&2; i=1; while [ $i -le 25 ]; do s=PASS; \
         case $i in 8|16|24) s=FAIL;; esac; printf '{\"schema_version\":\"1.0\",\"test_id\":\"TEST-901-%02d\",\
         \"name\":\"iora\",\"status\":\"%s\"}\\n' $i $s; i=$((i + 1)); done > \"$HOH_EVIDENCE_DIR/test-results.jsonl\"; \
         exit 1",
        "FAIL",
    )?;
    // Two messages that do not fit the client's 4 MiB of bodies together: 2 MiB and 3 MiB.
    let (two, _) = fixture.message("iora-2m", &"m".repeat(2 * 1_048_576))?;
    let (three, _) = fixture.message("iora-3m", &"n".repeat(3 * 1_048_576))?;
    let id = format!("entity:test:{evidence}");
    let mut tui = fixture.open("ioracle-check")?;
    tui.draft_and_list()?;
    open_loaded(&mut tui, &id)?;
    tui.key(b"f")?;
    let full = tui.screen_until("the fullscreen check", |s| {
        s.contains(&format!("全屏 test {id}")) && s.contains("iora out")
    })?;
    // `echo 'iora out'` writes 8 bytes and a newline, 9; `echo 'iora err 2'` 10 and a newline, 11. The digests are
    // sha256sum's of those two texts.
    one_row(&full, "  正文 stdout.log（9 字节）");
    one_row(
        &full,
        "  引用 stdout.log stdout 9 字节 sha256 7305851f12bcd6e57cd04c7d8bd34ce13fcbfaa5197f20af3baa4c32c676e15c",
    );
    one_row(
        &full,
        "  引用 stderr.log stderr 11 字节 sha256 f2382e4600607bccd977c7761e45c3ffe8eeea89c6278f0672905e73bfb639df",
    );
    // Of the 32 rows 4 are above the block (the header, three team rows) and 5 below (the focus line, two status rows,
    // the editor, the key hints): 23, a third of them observations, so 7, the failing ones first. 25 - 7 = 18.
    let listed: Vec<&str> = rows(&full)
        .into_iter()
        .filter(|row| row.starts_with("  观测 TEST-901-"))
        .collect();
    assert_eq!(listed.len(), 7, "{full}");
    assert_eq!(
        listed[..4],
        [
            "  观测 TEST-901-08 FAIL",
            "  观测 TEST-901-16 FAIL",
            "  观测 TEST-901-24 FAIL",
            "  观测 TEST-901-01 PASS"
        ],
        "{full}"
    );
    one_row(&full, "  观测 其余 18 条在展开视图中 · Esc 返回");
    tui.esc(1)?;
    open_loaded(&mut tui, &two)?;
    open_loaded(&mut tui, &three)?;
    tui.select(&id)?;
    let gone = tui.screen_until("the lines that left memory", |s| s.contains("已让出内存"))?;
    // The 25 result lines the check wrote.
    one_row(&gone, "  观测 25 条已让出内存 · Enter 重新读取");
    tui.key(b"\r")?;
    let back = tui.screen_until("the lines read again", |s| {
        s.contains("观测 TEST-901-08 FAIL")
    })?;
    assert!(!back.contains("已让出内存"), "{back}");
    no_osc_or_dcs(&tui.pty.output());
    assert_eq!(tui.detach()?, Some(0));
    Ok(())
}

/// IAUD-004: 20 result lines whose text passes the 1 MiB bound: the last line counts those not listed.
#[test]
fn ioracle_pty_observations_over_the_text_bound_are_counted() -> R {
    let fixture = Fixture::new("mouse = false\n")?;
    // An id is 2 + 65,521 characters. Its line "观测 <id> PASS" is 7 + 65,523 + 5 = 65,535 bytes, 64 KiB with its
    // newline: 1 MiB holds 16, and 20 - 16 = 4. Such an id is no TEST id, so the record is refused as INVALID; its
    // lines are committed with the event all the same.
    let evidence = run_check(
        &fixture,
        "iora",
        "echo 'iora out'; i=1; while [ $i -le 20 ]; do printf '{\"schema_version\":\"1.0\",\"test_id\":\"%02d%065521d\",\
         \"name\":\"iora\",\"status\":\"PASS\"}\\n' $i 0; i=$((i + 1)); done > \"$HOH_EVIDENCE_DIR/test-results.jsonl\"",
        "INVALID",
    )?;
    let mut tui = fixture.open("ioracle-bound")?;
    tui.draft_and_list()?;
    open_loaded(&mut tui, &format!("entity:test:{evidence}"))?;
    // The first row of the opened block stays (V8a, T07S5B-R-600). Its text is one line, so End goes to the list's end.
    tui.key(b"\x1b[F")?;
    let shown = tui.screen_until("the lines not listed", |s| s.contains("未列出"))?;
    one_row(&shown, "  观测 另有 4 条未列出（文本上限 1 MiB）");
    assert_eq!(tui.detach()?, Some(0));
    Ok(())
}

/// The host's socket moved aside and a forwarder bound in its place: every request passes, but the answer of an
/// artifact Range read from `from` on waits until [`Hold::release`].
struct Hold {
    stop: Arc<AtomicBool>,
    released: Arc<AtomicBool>,
    held: Arc<AtomicBool>,
    open: Arc<std::sync::Mutex<Vec<UnixStream>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Hold {
    fn start(root: &Path, from: u64) -> R<Hold> {
        let socket = root.join(".hoh/host.sock");
        let upstream = root.join(".hoh/host-iora.sock");
        std::fs::rename(&socket, &upstream)?;
        let listener = UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        let mut hold = Hold {
            stop: Arc::default(),
            released: Arc::default(),
            held: Arc::default(),
            open: Arc::default(),
            thread: None,
        };
        let (stop, released, held, open) = (
            hold.stop.clone(),
            hold.released.clone(),
            hold.held.clone(),
            hold.open.clone(),
        );
        let thread = std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let Ok((client, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                };
                let (upstream, stop) = (upstream.clone(), stop.clone());
                let (released, held, open) = (released.clone(), held.clone(), open.clone());
                std::thread::spawn(move || {
                    let _ = pass(client, &upstream, &open, |head| {
                        if head.starts_with("get /v1/artifacts/")
                            && head.contains(&format!("range: bytes={from}-"))
                        {
                            held.store(true, Ordering::SeqCst);
                            while !released.load(Ordering::SeqCst) && !stop.load(Ordering::SeqCst) {
                                std::thread::sleep(Duration::from_millis(2));
                            }
                        }
                    });
                });
            }
        });
        hold.thread = Some(thread);
        Ok(hold)
    }

    fn release(&self) {
        self.released.store(true, Ordering::SeqCst);
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        for stream in self
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain(..)
        {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// One connection: the request (its head shown to `before` in lower case), then the host's answer until it closes.
fn pass(
    mut client: UnixStream,
    upstream: &Path,
    open: &std::sync::Mutex<Vec<UnixStream>>,
    before: impl FnOnce(&str),
) -> std::io::Result<()> {
    client.set_nonblocking(false)?;
    let (mut head, mut byte) = (Vec::new(), [0u8; 1]);
    while !head.ends_with(b"\r\n\r\n") {
        if client.read(&mut byte)? == 0 {
            return Ok(());
        }
        head.push(byte[0]);
    }
    let text = String::from_utf8_lossy(&head).to_lowercase();
    let length = text
        .split("\r\n")
        .find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; length];
    client.read_exact(&mut body)?;
    before(&text);
    let mut host = UnixStream::connect(upstream)?;
    {
        let mut open = open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        open.push(client.try_clone()?);
        open.push(host.try_clone()?);
    }
    host.write_all(&head)?;
    host.write_all(&body)?;
    std::io::copy(&mut host, &mut client)?;
    client.shutdown(std::net::Shutdown::Both)
}

/// IAUD-004: a message of 5 MiB + 17 bytes names its length and the window shown, at its start and at its end; one of
/// 600,000 bytes says how many arrived while the host's second page is held.
#[test]
fn ioracle_pty_large_bodies_name_their_bytes_and_their_window() -> R {
    let fixture = Fixture::new("mouse = false\n")?;
    // 5 x 1,048,576 + 17 = 5,242,897.
    let (big, _) = fixture.message("iora-5m", &"b".repeat(5_242_897))?;
    let (slow, _) = fixture.message("iora-600k", &"c".repeat(600_000))?;
    // A page is 256 KiB = 262,144 bytes: the second starts there, in the 600,000-byte body only (the first read of a
    // window over the bound is its own page from 0).
    let hold = Hold::start(&fixture.root(), 262_144)?;
    let mut tui = fixture.open("ioracle-bytes")?;
    tui.draft_and_list()?;
    open_loaded(&mut tui, &big)?;
    let shown = tui.screen_until("the first window", |s| s.contains("窗口 字节"))?;
    // The line is wider than the 120 columns; its first row holds the length and the window.
    let line = |screen: &str, window: &str| {
        let want = format!(
            "  正文 5242897 字节，超过 4 MiB 缓存上限，按窗口读取（每页至多 256 KiB）：窗口 字节 {window} · PageUp/PageDown"
        );
        assert_eq!(
            rows(screen).iter().filter(|r| r.starts_with(&want)).count(),
            1,
            "{want:?}:\n{screen}"
        );
    };
    line(&shown, "0..262144");
    let since = tui.settled()?;
    tui.key(b"\x1b[F")?;
    tui.settle(since, Some("loaded"))?;
    // The last 256 KiB: 5,242,897 - 262,144 = 4,980,753.
    line(&tui.screen()?, "4980753..5242897");
    tui.esc(0)?;

    tui.select(&slow)?;
    let since = tui.settled()?;
    tui.key(b"\r")?;
    let end = Instant::now() + LOAD;
    while !hold.held.load(Ordering::SeqCst) {
        if Instant::now() > end {
            return Err(format!("the second page was not asked:\n{}", tui.screen()?).into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    // The second page is asked once the first one is in: 262,144 bytes. (The client gives a page 10 s; the frame the
    // fence waits for takes far less.)
    tui.fence()?;
    one_row(&tui.screen()?, "  读取中 262144/600000 字节");
    hold.release();
    tui.settle(since, Some("loaded"))?;
    let loaded = tui.screen()?;
    assert!(
        !loaded.contains("读取中") && loaded.contains("cccc"),
        "{loaded}"
    );
    assert_eq!(tui.detach()?, Some(0));
    drop(hold);
    Ok(())
}

/// IAUD-011: a public gap the host committed is a row of the Agent Timeline, with its kind and its reason.
#[test]
fn ioracle_pty_a_public_gap_is_a_timeline_row_with_its_reason() -> R {
    let fixture = Fixture::new("mouse = false\nview = \"timeline\"\n")?;
    let host = fixture.host()?;
    let mut gap = f13::public_part(
        "iora-gap",
        hoh_core::public_output::PublicKind::Gap,
        None,
        "",
    );
    gap.activity = Some("native_stream_unfinished".into());
    gap.complete = false;
    let seq = fixture
        .runtime
        .block_on(host.store().record_public("A1", 1, gap))?
        .ok_or("record_public wrote no gap")?;
    fixture.message("iora-after", "after the gap")?;
    let mut tui = fixture.open("ioracle-gap")?;
    tui.key(b"a")?;
    let shown = tui.screen_until("A1's rows", |s| {
        s.contains("Agent A1") && s.contains("after the gap")
    })?;
    one_row(
        &shown,
        &format!("  #{seq} public.gap native_stream_unfinished"),
    );
    Ok(())
}

/// The bytes of one ECMA-48 escape starting at `at` (ESC), and the index just after it.
fn skip_escape(bytes: &[u8], at: usize) -> usize {
    let mut i = at + 1;
    if i >= bytes.len() {
        return i;
    }
    match bytes[i] {
        b'[' => {
            i += 1;
            while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                i += 1;
            }
            i.saturating_add(1).min(bytes.len())
        }
        b']' => {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == 0x07 {
                    return i + 1;
                }
                if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                    return i + 2;
                }
                i += 1;
            }
            i
        }
        _ => i + 1,
    }
}

/// U+2026 (E2 80 A6) occurs in `raw` with `tail` as the nearest text before it. Escapes, ASCII
/// controls and ASCII whitespace between the two are the terminal's own framing of a wrapped row.
fn mark_follows(raw: &[u8], tail: &[u8]) -> bool {
    // U+2026 in the U+0800..=U+FFFF form 1110xxxx 10xxxxxx 10xxxxxx is 1110_0010 10_000000 10_100110.
    const MARK: [u8; 3] = [0xE2, 0x80, 0xA6];
    let mut recent = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == 0x1b {
            i = skip_escape(raw, i);
            continue;
        }
        if raw[i].is_ascii_whitespace() || raw[i].is_ascii_control() {
            i += 1;
            continue;
        }
        if raw[i..].starts_with(&MARK) {
            if recent.ends_with(tail) {
                return true;
            }
            i += MARK.len();
            recent.clear();
            continue;
        }
        recent.push(raw[i]);
        if recent.len() > tail.len() {
            recent.drain(..recent.len() - tail.len());
        }
        i += 1;
    }
    false
}

/// CR-065 (IAUD-005): a Timeline row whose summary was cut at 512 bytes ends with `…`; the whole text stays in the
/// message's own block in the Workspace. From the Timeline's opening the raw bytes the host wrote (not the vt100
/// snapshot, which drops U+FFFD) contain that mark for each cut summary and no U+FFFD.
#[test]
fn ioracle_pty_a_cut_timeline_summary_ends_with_a_mark() -> R {
    let fixture = Fixture::new("mouse = false\n")?;
    // 600 one-byte characters: 512 - 3 (the mark's bytes) = 509 "q" stay, the other 91 are "z".
    let (ascii, ascii_seq) = fixture.message(
        "iora-600",
        &format!("{}{}", "q".repeat(509), "z".repeat(91)),
    )?;
    // 300 characters of 3 bytes: 169 (507 bytes) fit in those 509, 170 (510) do not; the other 131 are "尾".
    let (cjk, cjk_seq) = fixture.message(
        "iora-cjk",
        &format!("{}{}", "汉".repeat(169), "尾".repeat(131)),
    )?;
    let mut tui = fixture.open("ioracle-summary")?;
    tui.draft_and_list()?;
    for (id, tail, count) in [(&ascii, 'z', 91), (&cjk, '尾', 131)] {
        open_loaded(&mut tui, id)?;
        let block = tui.screen()?;
        let body = block
            .split_once("Space 折叠")
            .ok_or("the expanded block")?
            .1;
        assert_eq!(body.matches(tail).count(), count, "{id}:\n{block}");
        tui.esc(0)?;
    }
    // The Timeline from the palette's last row, then A1's rows (public messages are rows of their Agent).
    tui.key(b"\x10")?;
    for _ in 0..30 {
        tui.key(DOWN)?;
    }
    let opened = tui.pty.output().len();
    tui.key(b"\r")?;
    tui.screen_until("the Timeline", |s| s.contains("> #"))?;
    tui.key(b"a")?;
    let list = tui.screen_until("the two messages' Timeline rows", |s| {
        s.contains("Agent A1")
            && s.contains(&format!("#{ascii_seq} public.message"))
            && s.contains(&format!("#{cjk_seq} public.message"))
            && s.contains('汉')
    })?;
    // Raw bytes from the Timeline's opening. U+FFFD is EF BF BD; the mark U+2026 is E2 80 A6, once per cut summary.
    let raw = &tui.pty.output()[opened..];
    let replacement = pty::has_no_replacement(raw);
    assert!(
        replacement.is_ok(),
        "U+FFFD in the raw terminal bytes from the Timeline's opening: {replacement:?}"
    );
    assert!(
        mark_follows(raw, b"q"),
        "U+2026 for the 600-byte cut summary"
    );
    assert!(
        mark_follows(raw, "汉".as_bytes()),
        "U+2026 for the 300-character cut summary"
    );
    // One summary as drawn: the rest of its first row and the rows it wraps into, which hold its own characters only.
    let text = |seq: i64, own: [char; 3]| -> R<String> {
        let shown = rows(&list);
        let head = format!("#{seq} public.message");
        let at = shown
            .iter()
            .position(|row| row.contains(&head))
            .ok_or("the summary's first row")?;
        let first = shown[at].split_once(&head).ok_or("the kind")?.1.trim();
        let wrapped = shown[at + 1..]
            .iter()
            .map(|row| row.trim())
            .take_while(|row| !row.is_empty() && row.chars().all(|c| own.contains(&c)));
        Ok(wrapped.fold(first.to_owned(), |all, row| all + row))
    };
    assert_eq!(
        text(ascii_seq, ['q', 'z', '…'])?,
        format!("{}…", "q".repeat(509)),
        "600 ASCII bytes:\n{list}"
    );
    assert_eq!(
        text(cjk_seq, ['汉', '尾', '…'])?,
        format!("{}…", "汉".repeat(169)),
        "300 Chinese characters:\n{list}"
    );
    Ok(())
}

/// IORA-A-002: the count of a body being read is drawn when a page arrives, with no key and no other event: the second
/// page is held, and the first one's 262,144 bytes (256 KiB) show.
#[test]
fn ioracle_pty_a_body_being_read_is_drawn_when_its_page_arrives() -> R {
    let fixture = Fixture::new("mouse = false\n")?;
    let (slow, _) = fixture.message("iora-600k", &"c".repeat(600_000))?;
    let hold = Hold::start(&fixture.root(), 262_144)?;
    let mut tui = fixture.open("ioracle-progress")?;
    tui.draft_and_list()?;
    tui.select(&slow)?;
    let since = tui.settled()?;
    tui.key(b"\r")?;
    let end = Instant::now() + LOAD;
    while !hold.held.load(Ordering::SeqCst) {
        if Instant::now() > end {
            return Err(format!("the second page was not asked:\n{}", tui.screen()?).into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    // The second page is asked once the first one is in. 4 s with no key and no signal, under the 10 s the client
    // gives a page.
    let want = "  读取中 262144/600000 字节";
    let end = Instant::now() + Duration::from_secs(4);
    let mut left_alone = tui.screen()?;
    while !rows(&left_alone).contains(&want) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
        left_alone = tui.screen()?;
    }
    // What the client held then, in a frame the test asks for.
    tui.fence()?;
    let redrawn = tui.screen()?;
    hold.release();
    tui.settle(since, Some("loaded"))?;
    one_row(&redrawn, want);
    one_row(&left_alone, want);
    assert_eq!(tui.detach()?, Some(0));
    drop(hold);
    Ok(())
}

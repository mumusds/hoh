//! M4-T07 S5a: the direct PTY paste clauses of AC-015-03 / CR-028 section 4 that no other test
//! covers: the exact 1 MiB final body and one byte more, a paste split at UTF-8, CRLF and marker
//! boundaries, an unfinished paste ended by a signal, a 64 MiB paste without its end marker, and
//! Ctrl+C and a slash command inside a complete paste. Product client/host with the scripted Team,
//! not live agents. m4t07_s5h.rs runs these bodies under their `test_015_03_*` names (integration
//! only); states are reached by queue handshakes, decoder records and frame barriers, never by sleeps.

use super::evidence::{self, assert, assert_eq};
use super::*;
use sha2::{Digest, Sha256};

/// AC-015-03's numbers, written out here and not taken from the product: the final body's 1 MiB, one byte over it, and
/// what an unfinished paste may hold (the body and a begun end marker of six bytes).
const BODY_LIMIT: usize = 1_048_576;
const OVER_BODY_LIMIT: usize = 1_048_577;
const HELD_LIMIT: u64 = 1_048_582;
const START: &[u8] = b"\x1b[200~";
const END_MARKER: &[u8] = b"\x1b[201~";
/// ADR-014 S3 decision 3: an unfinished `ESC [` sequence, a paste start marker included, is settled
/// 500 ms after the decoder first saw it (the client's `SEQUENCE_LIMIT`, not exported).
const SEQUENCE_LIMIT: Duration = Duration::from_millis(500);
/// Screens that a key, not a paste, would open: the run picker (`/resume`), an unknown slash
/// command and the Ctrl+C choice.
const KEY_ONLY_SCREENS: [&str; 3] = ["选择 Run", "未知命令", "取消任务"];

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `(bytes, sha256)`: large bodies are compared and reported by digest, never printed.
fn digest(text: &str) -> (usize, String) {
    (text.len(), sha256(text.as_bytes()))
}

fn bracketed(body: &[u8]) -> Vec<u8> {
    [START, body, END_MARKER].concat()
}

/// The decoder's `paste_held` records from record `from` on (one per decode call while a paste is
/// unfinished: each read, and each idle wake-up, which repeats the value).
fn held_since(c: &Client, from: usize) -> R<Vec<u64>> {
    Ok(c.decoded()?
        .iter()
        .skip(from)
        .filter_map(|v| v["paste_held"].as_u64())
        .collect())
}

/// Consecutive repeats removed: one value per read that changed what the paste holds.
fn distinct(values: &[u64]) -> Vec<u64> {
    let mut out: Vec<u64> = Vec::new();
    for &v in values {
        if out.last() != Some(&v) {
            out.push(v);
        }
    }
    out
}

fn history(f: &Fixture) -> R<Option<String>> {
    match std::fs::read_to_string(f.world.project().join(".hoh/input-history.jsonl")) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// No key-only screen was ever drawn after output byte `from`.
fn no_key_screens(c: &Client, from: usize, label: &str) -> R {
    let out = c.pty.output();
    let drawn = pty::squash(&out[from.min(out.len())..]);
    for screen in KEY_ONLY_SCREENS {
        assert!(
            !drawn.contains(&pty::squash(screen.as_bytes())),
            "{label}: {screen:?} was drawn: paste bytes acted as keys"
        );
    }
    Ok(())
}

/// The decoder gave no key from decoder record `from` on: the paste's CR, `/` and Ctrl+C bytes
/// were never keys.
fn no_keys_since(c: &Client, from: usize, label: &str) -> R {
    let keys: Vec<Value> = c
        .decoded()?
        .into_iter()
        .skip(from)
        .filter(|v| v.get("code").is_some())
        .collect();
    assert!(
        keys.is_empty(),
        "{label}: keys decoded from the paste: {keys:?}"
    );
    Ok(())
}

/// Poll the client's draft record until `expected` (by digest: the record can be 1 MiB).
fn wait_draft_digest(c: &Client, expected: &str) -> R {
    let want = digest(expected);
    let end = Instant::now() + WAIT;
    loop {
        let got = digest(&c.draft()?);
        if got == want {
            return Ok(());
        }
        if Instant::now() >= end {
            return Err(format!("draft {got:?}, expected {want:?}").into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Exactly `count` SendInput commands and no other new command; the last one's body, in the
/// command payload and in its input row, has the bytes and sha256 of `expected`.
fn sent_exactly(f: &Fixture, expected: &str, count: usize) -> R {
    f.world
        .wait(
            "SELECT count(*) FROM commands WHERE kind='SendInput'",
            &count.to_string(),
            WAIT,
        )
        .map_err(|e| format!("sent count: {e}"))?;
    let queued = f.world.rows(
        "SELECT json_extract(payload_json,'$.text') AS text FROM input_queue ORDER BY rowid",
    )?;
    assert_eq!(queued.len(), count, "one input per send");
    let commanded = f.world.rows(
        "SELECT json_extract(payload_json,'$.text') AS text FROM commands WHERE kind='SendInput' ORDER BY rowid",
    )?;
    for (what, rows) in [("input_queue", &queued), ("SendInput payload", &commanded)] {
        let got = rows
            .last()
            .and_then(|r| r["text"].as_str())
            .ok_or("body text")?;
        assert_eq!(
            digest(got),
            digest(expected),
            "{what}: body (bytes, sha256)"
        );
    }
    let rows = f.command_rows()?;
    assert_eq!(&rows[..f.commands.len()], &f.commands);
    assert_eq!(
        rows.len(),
        f.commands.len() + count,
        "extra control command"
    );
    assert!(
        rows[f.commands.len()..]
            .iter()
            .all(|v| v["kind"] == "SendInput")
    );
    Ok(())
}

/// Stream a paste too large for a stopped terminal's input queue, then wait until the decoder has
/// read all of it: `marker` drawn after the write, then a frame after the queue drained.
fn stream_until_drawn(c: &mut Client, bytes: &[u8], marker: &str) -> R {
    let before = c.pty.output().len();
    c.raw(bytes)?;
    c.pty.wait_for(marker, before, WAIT)?;
    transport::wait_app_queue_empty(c.app_pid, WAIT)?;
    c.fence()
}

/// The decoder record's `code` of a character key (`KeyCode::Char` in Debug form).
fn char_code(key: char) -> String {
    format!("Char({key:?})")
}

/// A typed key is decoded as that key and lands in the draft.
fn type_key(c: &mut Client, key: char, draft: &str) -> R {
    let before = c.decoded()?.len();
    c.send(key.to_string().as_bytes())?;
    c.wait_decoded(before, &char_code(key), 0)?;
    assert_eq!(c.draft()?, draft, "a key after the paste");
    Ok(())
}

#[allow(dead_code)] // Registered by tui_pty through direct_names; the module also compiles in tui_matrix.
pub(crate) fn s5_paste_final_body_exactly_one_mib_waits_for_enter_and_one_byte_more_is_refused() -> R
{
    let f = Fixture::new()?;
    let mut c = f.open("s5-paste-one-mib")?;
    c.send("甲".as_bytes())?;
    // CR data inside the paste: an auto-submit or a CR read as Enter would send the armed draft.
    let head = "乙\r";
    let tail = "\r\n末行S5A";
    let fixed = "甲".len() + "乙\n".len() + "\n末行S5A".len();
    let filler = "x".repeat(BODY_LIMIT - fixed);
    let expected = format!("甲乙\n{filler}\n末行S5A");
    assert_eq!(
        expected.len(),
        BODY_LIMIT,
        "the final body is exactly 1 MiB"
    );
    let from = c.decoded()?.len();
    stream_until_drawn(
        &mut c,
        &bracketed(format!("{head}{filler}{tail}").as_bytes()),
        "末行S5A",
    )?;
    no_keys_since(&c, from, "one MiB")?;
    assert_eq!(
        digest(&c.draft()?),
        digest(&expected),
        "draft (bytes, sha256)"
    );
    c.no_bound_commands()?;
    f.untouched()?;
    c.send(b"\r")?;
    c.bound_count(1)?;
    sent_exactly(&f, &expected, 1)?;
    wait_draft_digest(&c, "")?;
    type_key(&mut c, '丁', "丁")?;
    c.send(b"\r")?;
    c.bound_count(2)?;
    sent_exactly(&f, "丁", 2)?;
    c.wait_draft("")?;

    // One byte over the final limit: refused whole, the draft kept, Enter on it (disarmed) sends nothing.
    c.send("甲".as_bytes())?;
    c.escaped()?;
    let fixed = "甲".len() + "乙\n".len() + "\n末行".len();
    let filler = "x".repeat(OVER_BODY_LIMIT - fixed);
    assert_eq!(
        "甲".len() + format!("乙\n{filler}\n末行").len(),
        OVER_BODY_LIMIT
    );
    let from = c.decoded()?.len();
    stream_until_drawn(
        &mut c,
        &bracketed(format!("乙\r{filler}\r\n末行").as_bytes()),
        "UI_INPUT_TOO_LARGE",
    )?;
    no_keys_since(&c, from, "one MiB and one byte")?;
    assert_eq!(
        c.draft()?,
        "甲",
        "a refused paste leaves the draft unchanged"
    );
    c.send(b"\r")?;
    c.bound_count(2)?;
    sent_exactly(&f, "丁", 2)?;
    type_key(&mut c, '乙', "甲乙")?;
    c.send(b"\r")?;
    c.bound_count(3)?;
    sent_exactly(&f, "甲乙", 3)?;
    c.close()
}

#[allow(dead_code)] // Registered by tui_pty through direct_names; the module also compiles in tui_matrix.
pub(crate) fn s5_paste_split_at_utf8_crlf_and_marker_boundaries() -> R {
    let f = Fixture::new()?;
    let mut c = f.open("s5-paste-split")?;
    // Armed: a CR read as Enter would send at once.
    c.send("甲".as_bytes())?;
    let zhong = "中".as_bytes();
    let pieces: [Vec<u8>; 5] = [
        b"\x1b[20".to_vec(), // inside the start marker
        [b"0~".as_slice(), "前".as_bytes(), &zhong[..2]].concat(), // inside a UTF-8 character
        [&zhong[2..], "后\r".as_bytes()].concat(), // between CR and LF
        [b"\n".as_slice(), "末".as_bytes(), b"\x1b[2"].concat(), // inside the end marker
        b"01~".to_vec(),
    ];
    let from = c.decoded()?.len();
    // Each piece is its own write, and the next is written only after the application has read
    // this one from its input queue: no read can hold bytes of two pieces.
    let opened = Instant::now();
    c.deliver(&pieces[0])?;
    c.deliver(&pieces[1])?;
    // Upper bound of the start marker's open time in the decoder (it saw ESC [ after the first
    // write and the rest before the second drained).
    let marker_window = opened.elapsed();
    eprintln!("S5a split: start marker completed within {marker_window:?}");
    assert!(
        marker_window < SEQUENCE_LIMIT,
        "harness limit: the start marker's pieces were {marker_window:?} apart, not inside the 500 ms deadline"
    );
    c.deliver(&pieces[2])?;
    c.deliver(&pieces[3])?;
    c.send(&pieces[4])?;
    // The decoder's own record: what the unfinished paste held after each read. p2 holds 前 and two
    // bytes of 中 (5), p3 the rest of 中, 后 and the CR as LF (10), p4 末 and three marker bytes (16).
    assert_eq!(
        distinct(&held_since(&c, from)?),
        vec![5, 10, 16],
        "each piece reached the decoder as its own read"
    );
    no_keys_since(&c, from, "split")?;
    assert_eq!(c.draft()?, "甲前中后\n末");
    c.no_bound_commands()?;
    f.untouched()?;
    c.send(b"\r")?;
    c.bound_count(1)?;
    sent_exactly(&f, "甲前中后\n末", 1)?;
    c.close()
}

#[allow(dead_code)] // Registered by tui_pty through direct_names; the module also compiles in tui_matrix.
pub(crate) fn s5_unfinished_paste_then_signal_exits_without_sending() -> R {
    use rustix::process::Signal;
    let f = Fixture::new()?;
    let small = [START, "前\r/resume\r\x03后".as_bytes()].concat();
    // Over the body limit, then what would be a slash command and Ctrl+C as keys.
    let over = [
        START,
        "x".repeat(OVER_BODY_LIMIT).as_bytes(),
        b"\r/resume\r\x03",
    ]
    .concat();
    for (label, bytes, signal, code) in [
        ("s5-unfinished-term", &small, Signal::TERM, 143),
        ("s5-unfinished-int", &small, Signal::INT, 130),
        ("s5-unfinished-hup", &small, Signal::HUP, 129),
        ("s5-unfinished-over-term", &over, Signal::TERM, 143),
    ] {
        let kept = history(&f)?;
        let mut c = f.open(label)?;
        let from_out = c.pty.output().len();
        c.send("甲".as_bytes())?;
        let from = c.decoded()?.len();
        if bytes.len() < 4096 {
            c.send(bytes)?;
            // 前, the CRs as LF, /resume, Ctrl+C and 后: held, not inserted.
            assert_eq!(
                held_since(&c, from)?.last(),
                Some(&16),
                "{label}: the decoder holds the unfinished paste"
            );
        } else {
            c.raw(bytes)?;
            // Over the limit the body is dropped: the record falls to 0 after its peak.
            let end = Instant::now() + WAIT;
            loop {
                let held = held_since(&c, from)?;
                let dropped = held.iter().any(|&h| h > 0) && held.last() == Some(&0);
                assert!(
                    dropped || Instant::now() < end,
                    "{label}: the over-limit paste was not dropped"
                );
                if dropped {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            transport::wait_app_queue_empty(c.app_pid, WAIT)?;
            c.fence()?;
            let held = held_since(&c, from)?;
            let peak = held.iter().copied().max().unwrap_or(0);
            assert!(peak <= HELD_LIMIT, "{label}: held {peak} > {HELD_LIMIT}");
            assert_eq!(held.last(), Some(&0), "{label}: dropped to the signal");
        }
        no_keys_since(&c, from, label)?;
        assert_eq!(c.draft()?, "甲", "{label}: nothing of the paste inserted");
        c.no_bound_commands()?;
        f.untouched()?;
        c.same_process()?;
        let sent = Instant::now();
        assert!(
            hoh_agents::identity::signal_if_same(c.app_pid, &c.start, signal)?,
            "{label}: signal not delivered"
        );
        c.finish_exit(code)?;
        eprintln!(
            "S5a {label}: exited {code} {:?} after the signal",
            sent.elapsed()
        );
        assert_eq!(c.draft()?, "甲", "{label}: last drawn draft");
        c.no_bound_commands()?;
        f.untouched()?;
        no_key_screens(&c, from_out, label)?;
        assert_eq!(history(&f)?, kept, "{label}: no input recorded");
    }
    Ok(())
}

#[allow(dead_code)] // Registered by m4t07_s5h alone: one 64 MiB paste per check.
pub(crate) fn s5_unfinished_64_mib_paste_holds_at_most_the_limit() -> R {
    let f = Fixture::new()?;
    let mut c = f.open("s5-paste-64-mib")?;
    let from_out = c.pty.output().len();
    c.send("甲".as_bytes())?;
    let from = c.decoded()?.len();
    // 64 MiB of body without an end marker; every 64 KiB holds a CR, `/resume`, a CR and Ctrl+C.
    let block = format!("{}\r/resume\r\x03", "y".repeat((64 << 10) - 10));
    assert_eq!(block.len(), 64 << 10);
    let mut bytes = Vec::with_capacity((64 << 20) + START.len());
    bytes.extend_from_slice(START);
    for _ in 0..1024 {
        bytes.extend_from_slice(block.as_bytes());
    }
    let streamed = Instant::now();
    evidence::action(format!("{} bytes of an unfinished paste", bytes.len()));
    c.pty.send(&bytes)?;
    drop(bytes);
    transport::wait_app_queue_empty(c.app_pid, WAIT)?;
    c.fence()?;
    eprintln!("S5a 64 MiB: streamed and read in {:?}", streamed.elapsed());
    let held = held_since(&c, from)?;
    assert!(
        !held.is_empty(),
        "observe the real decoder retaining the unfinished paste"
    );
    let peak = held.iter().copied().max().unwrap_or(0);
    eprintln!("S5a 64 MiB: {} held records, peak {peak}", held.len());
    assert!(
        peak <= HELD_LIMIT,
        "unfinished paste held {peak} > {HELD_LIMIT}"
    );
    assert_eq!(held.last(), Some(&0), "the tail is dropped, not held");
    no_keys_since(&c, from, "64 MiB")?;
    assert_eq!(c.draft()?, "甲");
    c.no_bound_commands()?;
    f.untouched()?;
    // The end marker and an ordinary key in one write: the refusal, then the key.
    let before = c.pty.output().len();
    let keys = c.decoded()?.len();
    c.send(&[END_MARKER, "乙".as_bytes()].concat())?;
    c.pty.wait_for("UI_INPUT_TOO_LARGE", before, WAIT)?;
    c.wait_decoded(keys, &char_code('乙'), 0)?;
    assert_eq!(c.draft()?, "甲乙");
    c.no_bound_commands()?;
    f.untouched()?;
    no_key_screens(&c, from_out, "64 MiB")?;
    c.send(b"\r")?;
    c.bound_count(1)?;
    f.sent("甲乙", 1)?;
    c.close()
}

#[allow(dead_code)] // Registered by tui_pty through direct_names; the module also compiles in tui_matrix.
pub(crate) fn s5_legal_paste_ctrl_c_and_slash_are_data() -> R {
    let f = Fixture::new()?;
    let kept = history(&f)?;
    for (label, draft, expected) in [
        ("s5-paste-data-empty", "", "/resume\n\x03x"),
        ("s5-paste-data-armed", "甲", "甲/resume\n\x03x"),
    ] {
        let mut c = f.open(label)?;
        let from_out = c.pty.output().len();
        if !draft.is_empty() {
            c.send(draft.as_bytes())?;
        }
        let from = c.decoded()?.len();
        c.send(&bracketed(b"/resume\r\x03x"))?;
        no_keys_since(&c, from, label)?;
        assert_eq!(c.draft()?, expected, "{label}: the paste is data");
        c.no_bound_commands()?;
        f.untouched()?;
        c.same_process()?;
        let screen = c.screen()?;
        // Observed, not asserted: whether the slash menu opened over a pasted `/` draft.
        eprintln!(
            "S5a {label}: slash menu shown after the paste: {}",
            screen.contains("命令 · 输入筛选")
        );
        no_key_screens(&c, from_out, label)?;
        assert_eq!(history(&f)?, kept, "{label}: nothing recorded as input");
        c.close()?;
    }
    Ok(())
}

//! M4-T07 S3a: the raw SGR group of AC-015-02, written straight into the application PTY (the direct path, where
//! the client's terminal is that PTY; no wrapper can intercept the bytes). `ui.mouse = true`, so the client really
//! enabled 1000/1002/1006 first. The formal matrix runs these as part of `test_015_02_direct` (T07S3B-R-207); the
//! `s3_*` names are the tui_pty binary's wrappers (direct_names).

/// The raw SGR clauses in order, each recording itself when it reaches its end.
#[allow(dead_code)] // the matrix binary calls this; tui_pty runs each through direct_names
pub(crate) fn run_sgr_clauses() -> R {
    s3_sgr_coordinate_300_then_the_next_key_is_not_swallowed()?;
    s3_truncated_sgr_hands_the_key_back_and_x10_is_skipped_whole()?;
    s3_malformed_sgr_is_bounded_in_bytes_and_time()?;
    s3_fix1_a_report_split_right_after_esc_bracket_forms_no_event_after_its_deadline()?;
    s3_fix1_a_sigwinch_stream_never_keeps_an_unfinished_sequence_open()
}

use super::evidence::{self, assert, assert_eq};
use super::{Client, Fixture, WAIT};
use crate::pty::{self, R};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn fixture() -> R<Fixture> {
    Fixture::with_ui("[ui]\nmouse = true\n")
}

impl Client {
    /// The decoder's mouse events, from the same debug key log as its keys.
    fn mice(&self) -> R<Vec<Value>> {
        Ok(self
            .decoded()?
            .into_iter()
            .filter(|v| v.get("mouse").is_some())
            .collect())
    }

    /// The decoded keys and mouse events after entry `from`, without the paste-retention lines.
    fn events_since(&self, from: usize) -> R<Vec<Value>> {
        Ok(self.decoded()?[from..]
            .iter()
            .filter(|v| v.get("paste_held").is_none())
            .cloned()
            .collect())
    }

    /// The client switched mouse reporting on (ui.mouse = true) before any report is injected.
    pub(super) fn mouse_enabled(&self) -> R {
        let out = self.pty.output();
        for mode in [&b"\x1b[?1000h"[..], b"\x1b[?1002h", b"\x1b[?1006h"] {
            assert!(
                pty::find(&out, mode, 0).is_some(),
                "{}: mode {mode:?} never enabled",
                self.label
            );
        }
        Ok(())
    }
}

impl Fixture {
    /// Only the `sent` SendInputs were added; the Run is still RUNNING with the same live Attempt (no Pause/Cancel).
    pub(super) fn untouched_but_sent(&self, sent: usize) -> R {
        let rows = self.command_rows()?;
        assert_eq!(&rows[..self.commands.len()], &self.commands[..]);
        assert_eq!(rows.len(), self.commands.len() + sent, "{rows:?}");
        assert!(
            rows[self.commands.len()..]
                .iter()
                .all(|v| v["kind"] == "SendInput"),
            "{rows:?}"
        );
        assert_eq!(
            self.world.query(&format!(
                "SELECT state FROM runs WHERE run_id={}",
                super::quote(&self.run)
            ))?,
            "RUNNING"
        );
        assert_eq!(self.attempt_rows()?, self.attempt);
        Ok(())
    }
}

fn down(column: u64, row: u64) -> Value {
    json!({"mouse":"Down(Left)","column":column,"row":row,"modifiers":0})
}

fn enter() -> Value {
    json!({"code":"Enter","modifiers":0})
}

fn ch(c: char) -> Value {
    json!({"code":format!("Char({c:?})"),"modifiers":0})
}

/// A complete SGR report at column 300, written in the same write(2) as the next key: the key is not swallowed.
pub(crate) fn s3_sgr_coordinate_300_then_the_next_key_is_not_swallowed() -> R {
    super::transport::began("sgr-coordinate-300");
    let f = fixture()?;
    let mut c = f.open("sgr-enter")?;
    c.mouse_enabled()?;
    c.send("甲".as_bytes())?;
    let at = c.decoded()?.len();
    c.send(b"\x1b[<0;300;10M\r")?;
    assert_eq!(c.events_since(at)?, [down(299, 9), enter()]);
    c.bound_count(1)?;
    f.sent("甲", 1)?;
    c.wait_draft("")?;
    f.untouched_but_sent(1)?;
    c.close()?;

    let mut c = f.open("sgr-chinese")?;
    c.mouse_enabled()?;
    let at = c.decoded()?.len();
    c.send("\x1b[<0;300;10M中".as_bytes())?;
    c.send("\x1b[<0;300;10m文".as_bytes())?;
    c.send("\x1b[<64;300;10M\x1b[<65;300;10M字".as_bytes())?;
    assert_eq!(
        c.events_since(at)?,
        [
            down(299, 9),
            ch('中'),
            json!({"mouse":"Up(Left)","column":299,"row":9,"modifiers":0}),
            ch('文'),
            json!({"mouse":"ScrollUp","column":299,"row":9,"modifiers":0}),
            json!({"mouse":"ScrollDown","column":299,"row":9,"modifiers":0}),
            ch('字'),
        ]
    );
    assert_eq!(c.draft()?, "中文字");
    c.no_bound_commands()?;
    c.send(b"\x1b[<32;300;10M\r")?;
    c.bound_count(1)?;
    f.sent("中文字", 2)?;
    f.untouched_but_sent(2)?;
    c.close()?;
    super::transport::finished("sgr-coordinate-300");
    Ok(())
}

/// A truncated SGR report ends at an Enter or a UTF-8 start byte, which is decoded as itself, in one write or in
/// two; an X10 report is skipped whole, its three raw bytes (here CR, `!`, a UTF-8 lead) never becoming keys.
pub(crate) fn s3_truncated_sgr_hands_the_key_back_and_x10_is_skipped_whole() -> R {
    super::transport::began("sgr-truncated-x10");
    let f = fixture()?;
    let mut c = f.open("sgr-truncated")?;
    c.mouse_enabled()?;
    c.send("甲".as_bytes())?;
    let at = c.decoded()?.len();
    c.send("\x1b[<0;300;中".as_bytes())?;
    c.send(b"\x1b[<0;300;")?;
    c.send("文".as_bytes())?;
    assert_eq!(c.events_since(at)?, [ch('中'), ch('文')]);
    assert_eq!(c.draft()?, "甲中文");
    c.no_bound_commands()?;
    c.send(b"\x1b[<0;300\r")?;
    assert_eq!(c.events_since(at)?, [ch('中'), ch('文'), enter()]);
    c.bound_count(1)?;
    f.sent("甲中文", 1)?;
    c.wait_draft("")?;
    c.close()?;

    let mut c = f.open("x10")?;
    c.mouse_enabled()?;
    c.send("乙".as_bytes())?;
    let at = c.decoded()?.len();
    c.send(b"\x1b[M\r!\xe4x")?;
    c.send(b"\x1b[M !!y")?;
    assert_eq!(c.events_since(at)?, [ch('x'), ch('y')]);
    assert!(c.mice()?.is_empty(), "an X10 report is no event");
    assert_eq!(c.draft()?, "乙xy");
    c.no_bound_commands()?;
    c.send(b"\r")?;
    c.bound_count(1)?;
    f.sent("乙xy", 2)?;
    f.untouched_but_sent(2)?;
    c.close()?;
    super::transport::finished("sgr-truncated-x10");
    Ok(())
}

/// Malformed input is bounded: 64 bytes of an unterminated report are dropped and what follows is decoded as keys
/// (no unbounded swallowing); a report trickled in 300 ms pieces is dropped at its 500 ms deadline, so its last
/// piece is typed text, not part of a mouse event.
pub(crate) fn s3_malformed_sgr_is_bounded_in_bytes_and_time() -> R {
    super::transport::began("sgr-bounded");
    let f = fixture()?;
    let mut c = f.open("sgr-64")?;
    c.mouse_enabled()?;
    c.send(format!("\x1b[<{}", "1".repeat(200)).as_bytes())?;
    assert_eq!(c.draft()?, "1".repeat(200 - 61));
    assert!(c.mice()?.is_empty());
    c.send(b"\r")?;
    c.bound_count(1)?;
    f.sent(&"1".repeat(139), 1)?;
    c.wait_draft("")?;
    c.close()?;

    let mut c = f.open("sgr-deadline")?;
    c.mouse_enabled()?;
    // The first piece is proven read and its frame drawn before the clock of this test starts.
    c.send(b"\x1b[<0;3")?;
    let read = Instant::now();
    super::until(read + Duration::from_millis(300));
    c.raw(b"00")?;
    super::until(read + Duration::from_millis(600));
    c.raw(b";5Mx")?;
    let end = Instant::now() + WAIT;
    loop {
        let dropped = c.draft()?.ends_with(";5Mx");
        assert!(
            dropped || Instant::now() < end,
            "the trickled report was not dropped at its deadline: draft {:?}, mouse {:?}",
            c.draft()?,
            c.mice()?
        );
        if dropped {
            break;
        }
        std::thread::yield_now();
    }
    c.fence()?;
    eprintln!(
        "S3 sgr-deadline pieces at 0/300/600 ms, last write {:?} after the first was read",
        read.elapsed()
    );
    assert!(c.mice()?.is_empty(), "no event from a dropped report");
    c.no_bound_commands()?;
    f.untouched_but_sent(1)?;
    c.close()?;
    // A complete SGR except for the final M. Start the test clock only after a draw
    // fence past the read. Scheduling delays can only make the 5 ms margin larger.
    let mut c = f.open("sgr-next-key")?;
    c.mouse_enabled()?;
    let at = c.decoded()?.len();
    c.send(b"\x1b[<0;300;5")?;
    let read = Instant::now();
    super::until(read + Duration::from_millis(505));
    c.send(b"M")?;
    assert_eq!(c.events_since(at)?, typed("M"));
    assert_eq!(c.draft()?, "M");
    c.no_bound_commands()?;
    f.untouched_but_sent(1)?;
    c.close()?;
    super::transport::finished("sgr-bounded");
    Ok(())
}

/// The decoded keys of typed text: an upper-case letter carries SHIFT, as crossterm reports it.
fn typed(text: &str) -> Vec<Value> {
    text.chars()
        .map(|c| json!({"code":format!("Char({c:?})"),"modifiers":u8::from(c.is_uppercase())}))
        .collect()
}

fn decoded_alt(c: char, modifiers: u64) -> Value {
    json!({"code":format!("Char({c:?})"),"modifiers":modifiers})
}

/// T07S3-101: a report split right after `ESC [` forms no event once 500 ms have passed since the client read the
/// `ESC [` (the clock starts at those two bytes, not at a third one): the middle piece, 250 ms in, joins it, and is
/// dropped with it at the deadline; the last piece, 600 ms in, is typed text. With the clock started at the third
/// byte, the last piece would land 350 ms into it and form Down(Left) at (299, 4).
pub(crate) fn s3_fix1_a_report_split_right_after_esc_bracket_forms_no_event_after_its_deadline() -> R
{
    super::transport::began("sgr-split-after-csi");
    let f = fixture()?;
    let mut c = f.open("sgr-split-esc-bracket")?;
    c.mouse_enabled()?;
    let at = c.decoded()?.len();
    c.same_process()?;
    evidence::bytes_action("sgr-split-esc-bracket: bytes, waited until read", b"\x1b[");
    c.pty.send_and_wait_until_read(&c.child, b"\x1b[", WAIT)?;
    let read = Instant::now();
    super::until(read + Duration::from_millis(250));
    c.raw(b"<0;3")?;
    let middle = read.elapsed();
    super::until(read + Duration::from_millis(600));
    c.raw(b"00;5Mx")?;
    let last = read.elapsed();
    let end = Instant::now() + WAIT;
    loop {
        let settled = c.draft()?.ends_with('x');
        assert!(
            settled || Instant::now() < end,
            "draft {:?}, events {:?}",
            c.draft()?,
            c.events_since(at)?
        );
        if settled {
            break;
        }
        std::thread::yield_now();
    }
    c.fence()?;
    eprintln!(
        "S3 fix1 split after ESC [: pieces written {middle:?} and {last:?} after ESC [ was read; events {:?}",
        c.events_since(at)?
    );
    assert!(c.mice()?.is_empty(), "an event formed after the deadline");
    assert_eq!(c.events_since(at)?, typed("00;5Mx"));
    assert_eq!(c.draft()?, "00;5Mx");
    c.no_bound_commands()?;
    f.untouched()?;
    c.close()?;
    super::transport::finished("sgr-split-after-csi");
    Ok(())
}

/// T07S3-101: while the window is being resized (SIGWINCH every 100 ms for 1.5 s) an unfinished `ESC [` or `ESC O`
/// is still settled at its deadline, 500 ms after it was read (ESC and one byte: Alt with that key, ADR-014
/// decision 1), while the signals go on: they end the loop's waits but never restart them. A key typed after the stream is decoded as
/// itself, not swallowed as the sequence's final byte.
pub(crate) fn s3_fix1_a_sigwinch_stream_never_keeps_an_unfinished_sequence_open() -> R {
    super::transport::began("sgr-winch-stream");
    let f = fixture()?;
    for (label, start, settled) in [
        ("winch-csi", &b"\x1b["[..], decoded_alt('[', 4)),
        ("winch-ss3", b"\x1bO", decoded_alt('O', 5)),
    ] {
        let mut c = f.open(label)?;
        c.mouse_enabled()?;
        let at = c.decoded()?.len();
        c.same_process()?;
        evidence::bytes_action(&format!("{label}: bytes, waited until read"), start);
        c.pty.send_and_wait_until_read(&c.child, start, WAIT)?;
        let read = Instant::now();
        let mut winches = 0;
        while read.elapsed() < Duration::from_millis(1500) {
            super::until(Instant::now() + Duration::from_millis(100));
            c.same_process()?;
            pty::signal(&c.child, rustix::process::Signal::WINCH)?;
            winches += 1;
        }
        let typed = read.elapsed();
        evidence::action(format!("{label}: SIGWINCH every 100 ms, {winches} times"));
        // Settled at its deadline while the signals went on, not only once the next key came: a wait restarted by
        // each signal would still hold the sequence here, and the key would merely settle it late.
        let during = c.events_since(at)?;
        c.send(b"a")?;
        eprintln!(
            "S3 fix1 {label}: {winches} SIGWINCH, 'a' typed {typed:?} after {start:?} was read; events before it \
             {during:?}, after {:?}",
            c.events_since(at)?
        );
        assert_eq!(
            during,
            std::slice::from_ref(&settled),
            "{label}: not settled at its deadline"
        );
        assert_eq!(c.events_since(at)?, [settled, ch('a')], "{label}");
        assert_eq!(c.draft()?, "a", "{label}");
        assert!(c.mice()?.is_empty(), "{label}");
        c.no_bound_commands()?;
        f.untouched()?;
        c.close()?;
    }
    super::transport::finished("sgr-winch-stream");
    Ok(())
}

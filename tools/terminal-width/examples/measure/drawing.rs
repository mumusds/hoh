//! What tmux sends the outer terminal while it draws what the probe wrote: a closed set of forms, counted over all
//! 2,541,136 stages of each tmux path (DC-T07S4B2-STEP2 Amendment 11, L5). tmux has more ways to draw a screen by itself
//! than a list of them would hold, so its ordinary drawing is listed and everything else fails the measurement.
use crate::Result;
use crate::terminal::{COLS, LOOK};

/// tmux knows neither the modes nor the cursor of its terminal behind a byte string it passed on, nor behind a cluster that
/// became wider when it drew it again (a flag, a sign with U+FE0F). It sets them, and an absolute address always follows.
const RESET: &str =
    "\x1b(B\x1b[m\x1b[?12l\x1b[?25h\x1b[?1006l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[1;1H\x1b[1;8r";
/// Where a cluster goes on that began in the last column: `0CC6-0CC2-0CD5` and ten other items, in that case alone.
const NEXT_ROW: &str = "\x1b[3;1H";

/// How long a cursor address in the item's row, the second, is at the start of `text`.
fn address(text: &str) -> Option<usize> {
    let (column, _) = text.strip_prefix("\x1b[2;")?.split_once('H')?;
    let known = (1..=COLS).any(|c| c.to_string() == column);
    known.then_some("\x1b[2;H".len() + column.len())
}

/// How long the form of the set is that `text` starts with.
pub fn form(text: &str) -> Option<usize> {
    let printable = text.find(char::is_control).unwrap_or(text.len());
    if printable > 0 {
        return Some(printable);
    }
    if text.starts_with(['\r', '\n', '\x08']) {
        return Some(1);
    }
    if text.starts_with(NEXT_ROW) {
        return Some(NEXT_ROW.len());
    }
    match text.strip_prefix(RESET) {
        Some(rest) => Some(RESET.len() + address(rest)?),
        None => address(text),
    }
}

/// The bytes behind the previous stage's BARRIER up to this stage's LOOK, without what is not the item's drawing. In front
/// is tmux's return from the marker it passed on, `RESET` and the address of the pane's cursor, `at`: its end is known by
/// its form, as one follows every marker. Then the probe's own clear, in a stage that `clears`: home, unless the cursor is
/// there, and erase. The marker is the end.
pub fn drawing(span: &str, at: [u16; 2], clears: bool) -> Option<&str> {
    let address = format!("\x1b[{};{}H", at[0] + 1, at[1].min(COLS - 1) + 1);
    let mut rest = span
        .strip_suffix(&format!("\x1b[{LOOK}n"))?
        .strip_prefix(RESET)?
        .strip_prefix(&address)?;
    if clears {
        if at != [0, 0] {
            rest = rest.strip_prefix("\x1b[H")?;
        }
        rest = rest.strip_prefix("\x1b[J")?;
    }
    Some(rest)
}

/// The bytes up to a stage's LOOK are tmux's drawing of what the probe wrote, and nothing else.
pub fn drawn_only(span: &[u8], at: [u16; 2], clears: bool) -> Result {
    let text = std::str::from_utf8(span).ok();
    let mut rest = text.and_then(|text| drawing(text, at, clears));
    while let Some(text) = rest {
        if text.is_empty() {
            return Ok(());
        }
        rest = form(text).map(|length| &text[length..]);
    }
    Err(format!(
        "tmux drew by itself during a stage; the outer terminal got {:?}",
        String::from_utf8_lossy(span)
    )
    .into())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// tmux's redraw of the pointing hand's row and the seven others, asked for by `refresh-client`.
    const REFRESH: &str = "\x1b[?25l\x1b[H\x1b[K\x1b[2;4H\x1b[1K\x1b[CL\u{261d}\u{fe0f}\x1b[K\r\n\x1b[K\r\n\x1b[K\r\n\x1b[K\r\n\x1b[K\r\n\x1b[K\r\n\x1b[K\x1b[?12l\x1b[?25h\x1b[2;8H";
    const POINTING: &str = "\x1b[2;5HL\u{261d}\x08\x08\u{261d}\u{fe0f}";

    fn accepted(at: [u16; 2], clears: bool, bytes: &str) -> bool {
        let span = format!("{RESET}{bytes}\x1b[{LOOK}n");
        drawn_only(span.as_bytes(), at, clears).is_ok()
    }

    /// Each form of the set, in the bytes tmux 3.6 sent for an item of the corpus (raw reports of 2026-12-23, cut behind
    /// BARRIER as the measurer cuts them).
    #[test]
    fn t07s4_every_form_of_tmux_s_ordinary_drawing_is_known() {
        for (name, at, clears, bytes) in [
            (
                "the first item, the cursor at home",
                [0, 0],
                true,
                "\x1b[1;1H\x1b[J\r\n ".to_owned(),
            ),
            (
                "4E00 behind the neighbour",
                [1, 12],
                true,
                "\x1b[2;13H\x1b[H\x1b[J\x1b[2;5HL\u{4e00}".to_owned(),
            ),
            (
                "the ruler behind it",
                [1, 7],
                false,
                "\x1b[2;8H0123456789".to_owned(),
            ),
            (
                "the ruler behind 111B on the next row",
                [2, 2],
                false,
                "\x1b[3;3H0123456789".to_owned(),
            ),
            (
                "the ruler behind a pane that waits for the wrap",
                [1, 128],
                false,
                "\x1b[2;128H\r\n0123456789".to_owned(),
            ),
            (
                "261D-FE0F, drawn again behind two backspaces",
                [1, 12],
                true,
                format!("\x1b[2;13H\x1b[H\x1b[J{POINTING}"),
            ),
            (
                "25AA-FE0F in the last column, drawn again wider",
                [1, 19],
                true,
                format!(
                    "\x1b[2;20H\x1b[H\x1b[J\x1b[2;127HL\u{25aa}\x1b[2;128H\u{25aa}\u{fe0f}{RESET}\x1b[2;128H"
                ),
            ),
            (
                "0CC6-0CC2-0CD5 over the last column",
                [1, 19],
                true,
                "\x1b[2;20H\x1b[H\x1b[J\x1b[2;127HL\x08L\u{cc6}\u{cc2}\x1b[3;1H\u{cd5}".to_owned(),
            ),
        ] {
            assert!(accepted(at, clears, &bytes), "{name}: {bytes:?}");
        }
    }

    /// T07S4-R-100: what tmux drew by itself between the pane's reply and the marker, and each piece of it alone.
    #[test]
    fn t07s4_whatever_else_tmux_draws_fails_the_stage() {
        let edge = |row: u16| format!("\x1b[{row};127H\u{2502}\u{b7}");
        let edges: String = (1..8).map(edge).collect();
        let line = "\u{2500}".repeat(126);
        // The reviewer's window of 126 x 7 in a terminal of 128 x 8, and the next item's clear in it.
        let resized = format!(
            "\x1b[?25l{edges}\x1b[8;1H{line}\u{2518}\u{b7}\x1b(B\x1b[m\x1b[1;126H\x1b[1K\n\x1b[1K\x1b[4G\x1b[1K\x1b[CL\u{261d}\u{fe0f}\x1b[3;126H\x1b[1K\n\x1b[1K\n\x1b[1K\n\x1b[1K\n\x1b[1K\x1b[?12l\x1b[?25h\x1b[2;8H"
        );
        let cleared = "\x1b[1;7r\x1b[1;126H\x1b[1K\n\x1b[1K\n\x1b[1K\n\x1b[1K\n\x1b[1K\n\x1b[1K\n\x1b[1K\x1b[2;5HL\u{261d}\x08\x08\u{261d}\u{fe0f}\x1b[1;8r\x1b[2;8H";
        // The reviewer's status line, the host's name left out of it.
        let status = REFRESH.replace(
            "\x1b[K\x1b[?12l",
            "\x1b[30m\x1b[42m\r\n[width] 0:env*\x1b(B\x1b[m\x1b[?12l",
        );
        let front = "\x1b[2;13H\x1b[H\x1b[J";
        for (name, bytes) in [
            ("a refresh", format!("{front}{POINTING}{REFRESH}")),
            ("a status line", format!("{front}{POINTING}{status}")),
            ("a smaller window", format!("{front}{POINTING}{resized}")),
            ("a clear in it", format!("\x1b[2;13H{cleared}")),
        ] {
            assert!(!accepted([1, 12], true, &bytes), "{name}: {bytes:?}");
        }
        // tmux's redraw five seconds after the attachment, behind the ruler.
        let unanswered = format!(
            "\x1b[2;8H0123456789\x1b[?7727h{RESET}\x1b[2;18H{}",
            REFRESH.replace("\u{fe0f}", "\u{fe0f}0123456789")
        );
        assert!(!accepted([1, 7], false, &unanswered), "{unanswered:?}");

        assert!(accepted([1, 12], true, &format!("{front}{POINTING}")));
        let unaddressed = format!("{front}{POINTING}{RESET}");
        assert!(!accepted([1, 12], true, &unaddressed), "{unaddressed:?}");
        for piece in [
            "\x1b[K",
            "\x1b[1K",
            "\x1b[2K",
            "\x1b[2J",
            "\x1b[J",
            "\x1b[H",
            "\x1b[C",
            "\x1b[4G",
            "\x1b[1;1H",
            "\x1b[1;5H",
            "\x1b[3;2H",
            "\x1b[3;H",
            "\x1b[4;1H",
            "\x1b[8;1H",
            "\x1b[2;0H",
            "\x1b[2;05H",
            "\x1b[2;129H",
            "\x1b[2;H",
            "\x1b[2;5f",
            "\x1b[1;8r",
            "\x1b[1;7r",
            "\x1b[?25l",
            "\x1b[?25h",
            "\x1b[?12l",
            "\x1b[?7727h",
            "\x1b[m",
            "\x1b(B",
            "\x1b[30m",
            &format!("{RESET}\x1b[1;5H"),
            "\x1b[6n",
            "\x1b[999n",
            "\x1b",
            "\t",
            "\x07",
            "\x7f",
            "\u{9b}K",
        ] {
            for bytes in [
                format!("{front}{piece}{POINTING}"),
                format!("{front}{POINTING}{piece}"),
            ] {
                assert!(!accepted([1, 12], true, &bytes), "{piece:?}: {bytes:?}");
            }
        }
    }

    /// The front of a span is one form as well: tmux's return to the pane's cursor, and the clear where the probe wrote it.
    #[test]
    fn t07s4_a_stage_begins_where_the_last_one_ended_and_with_its_own_clear() {
        let item = "\x1b[2;5HL\u{4e00}";
        let clear = "\x1b[H\x1b[J";
        assert!(accepted([1, 12], true, &format!("\x1b[2;13H{clear}{item}")));
        for (name, at, clears, bytes) in [
            (
                "another cursor",
                [1, 12],
                true,
                format!("\x1b[2;12H{clear}{item}"),
            ),
            (
                "another row",
                [1, 12],
                true,
                format!("\x1b[1;13H{clear}{item}"),
            ),
            ("no return", [1, 12], true, format!("{clear}{item}")),
            ("no clear", [1, 12], true, format!("\x1b[2;13H{item}")),
            (
                "an erase from there",
                [1, 12],
                true,
                format!("\x1b[2;13H\x1b[J{item}"),
            ),
            (
                "a home at home",
                [0, 0],
                true,
                format!("\x1b[1;1H{clear}{item}"),
            ),
            (
                "a clear nobody wrote",
                [1, 12],
                false,
                format!("\x1b[2;13H{clear}{item}"),
            ),
        ] {
            assert!(!accepted(at, clears, &bytes), "{name}: {bytes:?}");
        }
        let good = format!("{RESET}\x1b[2;8H0123456789\x1b[{LOOK}n").into_bytes();
        assert!(drawn_only(&good, [1, 7], false).is_ok());
        // One byte more or less than up to the marker, no RESET, and bytes that are no text.
        for span in [
            &good[..good.len() - 1],
            &good[1..],
            &[&good[..], b"\x1b"].concat(),
            &[
                &good[..RESET.len() + 6],
                &[0xe2, 0x98],
                &good[good.len() - 6..],
            ]
            .concat(),
        ] {
            let error = drawn_only(span, [1, 7], false).unwrap_err().to_string();
            assert!(error.contains("tmux drew by itself during a stage"));
            let bytes = format!("{:?}", String::from_utf8_lossy(span));
            assert!(error.contains(&bytes), "{error}");
        }
    }
}

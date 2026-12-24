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
    use crate::terminal::{RULER, setups};

    /// tmux's redraw of the pointing hand's row and the seven others, asked for by `refresh-client`.
    const REFRESH: &str = "\x1b[?25l\x1b[H\x1b[K\x1b[2;4H\x1b[1K\x1b[CL\u{261d}\u{fe0f}\x1b[K\r\n\x1b[K\r\n\x1b[K\r\n\x1b[K\r\n\x1b[K\r\n\x1b[K\r\n\x1b[K\x1b[?12l\x1b[?25h\x1b[2;8H";
    const POINTING: &str = "\x1b[2;5HL\u{261d}\x08\x08\u{261d}\u{fe0f}";
    /// The first stage, the one behind the neighbour, the one of two copies and the one in the last column of an item.
    const FIRST: usize = 0;
    const BEHIND: usize = 1;
    const TWICE: usize = 2;
    const LAST: usize = 3;

    /// Whether the drawing `bytes` passes for `item` in that case, or for the ruler behind it where `item` is `RULER`, with
    /// the pane's cursor at `from` before the stage and at `pane` behind it.
    fn accepted(item: &str, case: usize, [from, pane]: [[u16; 2]; 2], bytes: &str) -> bool {
        let clears = item != RULER;
        let codes: Vec<u32> = item.chars().map(u32::from).collect();
        let (_start, _copies, _bytes) = setups(&codes).unwrap().swap_remove(case);
        let _ = pane;
        let span = format!("{RESET}{bytes}\x1b[{LOOK}n");
        drawn_only(span.as_bytes(), from, clears).is_ok()
    }

    /// [`accepted`] for the bytes behind the return from the marker and the probe's clear.
    fn drawn(item: &str, case: usize, pane: [u16; 2], bytes: &str) -> bool {
        let clear = if item == RULER { "" } else { "\x1b[H\x1b[J" };
        let bytes = format!("\x1b[2;13H{clear}{bytes}");
        accepted(item, case, [[1, 12], pane], &bytes)
    }

    /// Each way tmux 3.6 drew an item of the corpus (raw reports of 2026-12-23, cut behind BARRIER as the measurer cuts
    /// them).
    #[test]
    fn t07s4_every_form_of_tmux_s_ordinary_drawing_is_known() {
        let first = "\x1b[1;1H\x1b[J\r\n ";
        assert!(accepted(" ", FIRST, [[0, 0], [1, 1]], first), "at home");
        let on_the_next_row = "\x1b[3;3H0123456789";
        let cursors = [[2, 2], [2, 12]];
        assert!(accepted(RULER, LAST, cursors, on_the_next_row));
        let behind_a_wait = "\x1b[2;128H\r\n0123456789";
        let cursors = [[1, 128], [2, 10]];
        assert!(accepted(RULER, LAST, cursors, behind_a_wait));

        let keycap = "4\u{fe0f}\u{20e3}";
        let kiss = "\u{1f441}\u{fe0f}\u{200d}\u{1f5e8}\u{fe0f}";
        let cluster = "\u{cc6}\u{cc2}\u{cd5}";
        for (item, case, pane, bytes) in [
            ("\u{4e00}", BEHIND, [1, 7], "\x1b[2;5HL\u{4e00}"),
            (RULER, BEHIND, [1, 22], "0123456789"),
            (
                "\u{261d}\u{fe0f}",
                FIRST,
                [1, 2],
                "\r\n\u{261d}\r\u{261d}\u{fe0f}",
            ),
            ("\u{261d}\u{fe0f}", BEHIND, [1, 7], POINTING),
            // A mark with nothing to stand on is not drawn; behind a letter it is drawn with it.
            ("\u{300}", FIRST, [1, 0], "\r\n"),
            ("\u{302}", BEHIND, [1, 5], "\x1b[2;5HL\x08L\u{302}"),
            // A cluster that became wider when it was drawn again: everything is set anew behind it, and the cursor.
            ("4\u{fe0f}", FIRST, [1, 2], "\r\n4\r4\u{fe0f}RESET\x1b[2;3H"),
            (
                "4\u{fe0f}",
                BEHIND,
                [1, 7],
                "\x1b[2;5HL4\x084\u{fe0f}RESET\x1b[2;8H",
            ),
            (
                "4\u{fe0f}",
                TWICE,
                [1, 9],
                "\x1b[2;5HL4\x084\u{fe0f}RESET\x1b[2;8H4\x084\u{fe0f}RESET\x1b[2;10H",
            ),
            (
                "4\u{fe0f}",
                LAST,
                [1, 127],
                "\x1b[2;127HL4\x1b[2;128H4\u{fe0f}RESET\x1b[2;128H",
            ),
            (
                "\u{fe0f}",
                BEHIND,
                [1, 6],
                "\x1b[2;5HL\x08L\u{fe0f}RESET\x1b[2;7H",
            ),
            (
                "\u{fe0f}",
                LAST,
                [1, 128],
                "\x1b[2;127HL\x08L\u{fe0f}RESET\x1b[2;128H",
            ),
            // Both copies of one half of a flag are one flag.
            (
                "\u{1f1e7}",
                TWICE,
                [1, 7],
                "\x1b[2;5HL\u{1f1e7}\x08\u{1f1e7}\u{1f1e7}RESET\x1b[2;8H",
            ),
            (
                keycap,
                BEHIND,
                [1, 7],
                "\x1b[2;5HL4\x084\u{fe0f}RESET\x1b[2;6H4\u{fe0f}\u{20e3}",
            ),
            // With the wrap pending the new mark hangs on the neighbour.
            (
                keycap,
                LAST,
                [1, 127],
                "\x1b[2;127HL4\x1b[2;128H4\u{fe0f}RESET\x1b[2;127HL\u{20e3}",
            ),
            (
                kiss,
                LAST,
                [1, 128],
                "\x1b[2;127HL\u{1f441}\x1b[2;128H\u{1f441}\u{fe0f}RESET\x1b[2;127HL\u{200d}\x08L\u{200d}\u{1f5e8}\x08L\u{200d}\u{1f5e8}\u{fe0f}RESET\x1b[2;128H",
            ),
            // The mark in front has nothing to stand on and is left out.
            (cluster, FIRST, [1, 2], "\r\n\u{cc2}\u{cd5}"),
            // Over the last column.
            (
                cluster,
                LAST,
                [2, 1],
                "\x1b[2;127HL\x08L\u{cc6}\u{cc2}\x1b[3;1H\u{cd5}",
            ),
            (
                "\u{dd9}\u{dcf}\u{dca}",
                LAST,
                [2, 1],
                "\x1b[2;127HL\u{dd9}\x1b[3;1H\u{dcf}\r\u{dcf}\u{dca}",
            ),
        ] {
            let bytes = bytes.replace("RESET", RESET);
            assert!(
                drawn(item, case, pane, &bytes),
                "{item:?} {case}: {bytes:?}"
            );
        }
    }

    /// T07S4-R-200: a print of the allowed forms that brings no text of this stage beyond what was drawn is a repaint.
    #[test]
    fn t07s4_a_print_that_brings_nothing_new_fails_the_stage() {
        let pointing = "\u{261d}\u{fe0f}";
        let twice = format!("{POINTING}\u{261d}\x08\x08{pointing}");
        let mut wrong = Vec::new();
        // The reviewer's four, sent through tmux behind its own drawing, as the raw reports hold them; and without the
        // return to the pane's cursor that follows what tmux passes on.
        for (name, front) in [
            ("repair", ""),
            ("reset", RESET),
            ("crlf", "\r\n"),
            ("next", "\x1b[3;1H"),
        ] {
            for (case, drawing, copies, pane) in
                [(BEHIND, POINTING, 1, [1, 7]), (TWICE, &twice, 2, [1, 9])]
            {
                let repaint = format!("{drawing}{front}\x1b[2;5HL{}", pointing.repeat(copies));
                let returned = format!("{repaint}{RESET}\x1b[2;{}H", pane[1] + 1);
                for bytes in [repaint, returned] {
                    if drawn(pointing, case, pane, &bytes) {
                        wrong.push(format!("{name}: {bytes:?}"));
                    }
                }
            }
        }
        let keycap = "4\u{fe0f}\u{20e3}";
        for (name, item, case, pane, bytes) in [
            (
                "the same end once more",
                pointing,
                BEHIND,
                [1, 7],
                format!("{POINTING}\x08\x08{pointing}"),
            ),
            (
                "the whole row, though with a new end",
                pointing,
                TWICE,
                [1, 9],
                format!("{POINTING}\x1b[2;5HL{pointing}{pointing}"),
            ),
            (
                "the ruler twice",
                RULER,
                BEHIND,
                [1, 22],
                "0123456789\r0123456789".to_owned(),
            ),
            (
                "another text",
                pointing,
                BEHIND,
                [1, 7],
                format!("{POINTING}x"),
            ),
            (
                "the neighbour in front of a mark elsewhere",
                keycap,
                BEHIND,
                [1, 7],
                format!("\x1b[2;5HL4\x084\u{fe0f}{RESET}\x1b[2;5HL\u{20e3}"),
            ),
            (
                "the next row elsewhere",
                "\u{cc6}\u{cc2}\u{cd5}",
                BEHIND,
                [2, 1],
                "\x1b[2;5HL\x08L\u{cc6}\u{cc2}\x1b[3;1H\u{cd5}".to_owned(),
            ),
        ] {
            if drawn(item, case, pane, &bytes) {
                wrong.push(format!("{name}: {bytes:?}"));
            }
        }
        assert_eq!(wrong, Vec::<String>::new());
    }

    /// T07S4-R-200: behind the last print a cursor could be put right again, so only what tmux is known to send stands there.
    #[test]
    fn t07s4_behind_the_last_print_stands_nothing_that_moves_the_cursor() {
        let mut wrong = Vec::new();
        let ideograph = "\x1b[2;5HL\u{4e00}";
        let moves = ["\r", "\n", "\x08", "\r\n", "\x1b[2;8H", "RESET\x1b[2;8H"];
        for (item, case, pane, drawing) in [
            ("\u{4e00}", BEHIND, [1, 7], ideograph),
            ("\u{261d}\u{fe0f}", BEHIND, [1, 7], POINTING),
            (RULER, BEHIND, [1, 7], "0123456789"),
        ] {
            for behind in moves {
                let bytes = format!("{drawing}{behind}").replace("RESET", RESET);
                if drawn(item, case, pane, &bytes) {
                    wrong.push(format!("{bytes:?}"));
                }
            }
        }
        for (name, item, case, pane, bytes) in [
            (
                "wider, then another place than the pane's",
                "4\u{fe0f}",
                BEHIND,
                [1, 7],
                "\x1b[2;5HL4\x084\u{fe0f}RESET\x1b[2;7H",
            ),
            (
                "wider, then a bare address",
                "4\u{fe0f}",
                BEHIND,
                [1, 7],
                "\x1b[2;5HL4\x084\u{fe0f}\x1b[2;8H",
            ),
            (
                "wider, then set twice",
                "4\u{fe0f}",
                BEHIND,
                [1, 7],
                "\x1b[2;5HL4\x084\u{fe0f}RESET\x1b[2;8HRESET\x1b[2;8H",
            ),
            (
                "one column before and after",
                "e\u{301}",
                BEHIND,
                [1, 6],
                "\x1b[2;5HLe\x08e\u{301}RESET\x1b[2;7H",
            ),
            (
                "one column at the row's start",
                "e\u{301}",
                FIRST,
                [1, 1],
                "\r\ne\re\u{301}RESET\x1b[2;2H",
            ),
            (
                "one column twice",
                "e\u{301}",
                TWICE,
                [1, 7],
                "\x1b[2;5HLe\x08e\u{301}e\x08e\u{301}RESET\x1b[2;8H",
            ),
            (
                "one column in the last one",
                "e\u{301}",
                LAST,
                [1, 128],
                "\x1b[2;127HLe\x1b[2;128He\u{301}RESET\x1b[2;128H",
            ),
            (
                "the neighbour as wide as before",
                "\u{302}",
                LAST,
                [1, 127],
                "\x1b[2;127HL\x08L\u{302}RESET\x1b[2;128H",
            ),
            (
                "set anew in front of a first print",
                "\u{4e00}",
                BEHIND,
                [1, 7],
                "RESET\x1b[2;5HL\u{4e00}",
            ),
            ("nothing drawn", "\u{4e00}", BEHIND, [1, 7], ""),
            ("no ruler", RULER, BEHIND, [1, 7], ""),
            ("a new row for the ruler", RULER, FIRST, [1, 0], "\r\n"),
            ("a new row alone", "\u{4e00}", BEHIND, [1, 0], "\r\n"),
        ] {
            if drawn(item, case, pane, &bytes.replace("RESET", RESET)) {
                wrong.push(format!("{name}: {bytes:?}"));
            }
        }
        assert_eq!(wrong, Vec::<String>::new());
    }

    /// T07S4-R-100: what tmux drew by itself between the pane's reply and the marker, and each piece of it alone.
    #[test]
    fn t07s4_whatever_else_tmux_draws_fails_the_stage() {
        let pointing = "\u{261d}\u{fe0f}";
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
        for (name, bytes) in [
            ("a refresh", format!("{POINTING}{REFRESH}")),
            ("a status line", format!("{POINTING}{status}")),
            ("a smaller window", format!("{POINTING}{resized}")),
        ] {
            assert!(
                !drawn(pointing, BEHIND, [1, 7], &bytes),
                "{name}: {bytes:?}"
            );
        }
        let bytes = format!("\x1b[2;13H{cleared}");
        let cursors = [[1, 12], [1, 7]];
        assert!(!accepted(pointing, BEHIND, cursors, &bytes), "{bytes:?}");
        // tmux's redraw five seconds after the attachment, behind the ruler.
        let unanswered = format!(
            "0123456789\x1b[?7727h{RESET}\x1b[2;18H{}",
            REFRESH.replace("\u{fe0f}", "\u{fe0f}0123456789")
        );
        assert!(
            !drawn(RULER, BEHIND, [1, 17], &unanswered),
            "{unanswered:?}"
        );

        assert!(drawn(pointing, BEHIND, [1, 7], POINTING));
        let unaddressed = format!("{POINTING}{RESET}");
        assert!(
            !drawn(pointing, BEHIND, [1, 7], &unaddressed),
            "{unaddressed:?}"
        );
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
            for bytes in [format!("{piece}{POINTING}"), format!("{POINTING}{piece}")] {
                assert!(
                    !drawn(pointing, BEHIND, [1, 7], &bytes),
                    "{piece:?}: {bytes:?}"
                );
            }
        }
    }

    /// The front of a span is one form as well: tmux's return to the pane's cursor, and the clear where the probe wrote it.
    #[test]
    fn t07s4_a_stage_begins_where_the_last_one_ended_and_with_its_own_clear() {
        let ideograph = "\u{4e00}";
        let item = "\x1b[2;5HL\u{4e00}";
        let clear = "\x1b[H\x1b[J";
        let at = |from, bytes: String| accepted(ideograph, BEHIND, [from, [1, 7]], &bytes);
        assert!(at([1, 12], format!("\x1b[2;13H{clear}{item}")));
        assert!(at([1, 128], format!("\x1b[2;128H{clear}{item}")));
        for (name, from, bytes) in [
            (
                "another cursor",
                [1, 12],
                format!("\x1b[2;12H{clear}{item}"),
            ),
            ("another row", [1, 12], format!("\x1b[1;13H{clear}{item}")),
            ("no return", [1, 12], format!("{clear}{item}")),
            ("no clear", [1, 12], format!("\x1b[2;13H{item}")),
            (
                "an erase from there",
                [1, 12],
                format!("\x1b[2;13H\x1b[J{item}"),
            ),
            ("a home at home", [0, 0], format!("\x1b[1;1H{clear}{item}")),
            (
                "a cursor off the row",
                [1, 130],
                format!("\x1b[2;128H{clear}{item}"),
            ),
        ] {
            assert!(!at(from, bytes.clone()), "{name}: {bytes:?}");
        }
        let cursors = [[1, 7], [1, 17]];
        let uncalled = format!("\x1b[2;8H{clear}0123456789");
        assert!(!accepted(RULER, BEHIND, cursors, &uncalled), "{uncalled:?}");
        assert!(accepted(RULER, BEHIND, cursors, "\x1b[2;8H0123456789"));
        let good = format!("{RESET}\x1b[2;8H0123456789\x1b[{LOOK}n").into_bytes();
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

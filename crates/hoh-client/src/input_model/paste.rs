//! The bounded accumulator of one bracketed paste (REQ-015; CR-028 §4: "未完成 paste 最多保留 1 MiB 正文+结束标记的
//! 6 字节状态，超过即丢弃到结束标记/信号；不得把余字节解释成命令"). The decoder (`tui/input.rs`) hands it the bytes after
//! a paste's start marker, in whatever pieces they are read. M4-T07 S1 uses it in place of the decoder's
//! unbounded paste buffer; the same-read tail stays with the decoder after an explicit whole refusal.
//!
//! - It holds at most [`BODY_LIMIT`] bytes of body (CR and CRLF already LF, as the editor stores them) and at most
//!   the end marker's length of a marker begun at the end of a read: [`HELD_LIMIT`] in all.
//! - A body that would go over the limit is dropped, and so is everything after it up to the end marker: the paste
//!   ends as [`InputTooLarge`] (`UI_INPUT_TOO_LARGE`), whatever the dropped bytes were (a CR, `/resume`, Ctrl+C are
//!   data in a paste, never keys or commands). A signal ends an unfinished paste the same way ([`Paste::abandon`]):
//!   nothing of it is inserted.
//! - The bytes after the end marker are not taken ([`Step::Done`] says how many were): they are keys again.
//! - Each byte is looked at once, so a long paste costs time linear in its length.

use super::multiline::{BODY_LIMIT, InputTooLarge};

/// The end marker of a bracketed paste.
pub const END_MARKER: &[u8] = b"\x1b[201~";

/// The most bytes an unfinished paste holds: the body limit and an end marker begun at the end of a read.
pub const HELD_LIMIT: usize = BODY_LIMIT + END_MARKER.len();

#[derive(Debug, Default)]
pub struct Paste {
    body: Vec<u8>,
    /// How many bytes of the end marker the last bytes fed were.
    matched: usize,
    /// The last body byte was a CR, now an LF: an LF right after it is the rest of a CRLF.
    after_cr: bool,
    /// The body went over the limit: the rest up to the end marker is dropped.
    over: bool,
}

/// What a feed came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// Every byte was taken; the end marker has not come yet.
    More,
    /// The end marker ended the paste after `used` of the bytes fed; the rest are not the paste's.
    Done { used: usize, outcome: Outcome },
}

/// How a paste ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Its text, line breaks as LF, at most [`BODY_LIMIT`] bytes.
    Text(String),
    /// It was over the limit: dropped whole.
    TooLarge(InputTooLarge),
}

impl Paste {
    /// Take the paste's bytes from `bytes` up to its end marker.
    pub fn feed(&mut self, bytes: &[u8]) -> Step {
        for (i, &b) in bytes.iter().enumerate() {
            if b == END_MARKER[self.matched] {
                self.matched += 1;
                if self.matched == END_MARKER.len() {
                    return Step::Done {
                        used: i + 1,
                        outcome: self.finish(),
                    };
                }
                continue;
            }
            // A begun marker that does not go on was body (ESC is only the marker's first byte).
            let begun = std::mem::take(&mut self.matched);
            for &m in &END_MARKER[..begun] {
                self.push(m);
            }
            if b == END_MARKER[0] {
                self.matched = 1;
            } else {
                self.push(b);
            }
        }
        Step::More
    }

    /// The bytes held: the body so far and a begun end marker.
    pub fn held(&self) -> usize {
        self.body.len() + self.matched
    }

    /// A signal ended the paste before its end marker: all of it is dropped. Whether it had gone over the limit.
    pub fn abandon(&mut self) -> Option<InputTooLarge> {
        let over = self.over;
        *self = Self::default();
        over.then_some(InputTooLarge)
    }

    fn push(&mut self, b: u8) {
        let b = match b {
            b'\n' if self.after_cr => {
                self.after_cr = false;
                return;
            }
            b'\r' => {
                self.after_cr = true;
                b'\n'
            }
            b => {
                self.after_cr = false;
                b
            }
        };
        if self.over {
            return;
        }
        if self.body.len() == BODY_LIMIT {
            self.over = true;
            self.body = Vec::new();
            return;
        }
        self.body.push(b);
    }

    fn finish(&mut self) -> Outcome {
        let Self { body, over, .. } = std::mem::take(self);
        if over {
            return Outcome::TooLarge(InputTooLarge);
        }
        // Bytes that are not UTF-8 become U+FFFD, as the decoder's paste always did; that may lengthen the text.
        let text = String::from_utf8(body)
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
        if text.len() > BODY_LIMIT {
            Outcome::TooLarge(InputTooLarge)
        } else {
            Outcome::Text(text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input_model::multiline::normalise;
    use proptest::prelude::*;
    use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

    const START: &[u8] = b"\x1b[200~";

    fn text(t: &str) -> Outcome {
        Outcome::Text(t.to_owned())
    }

    fn done(used: usize, outcome: Outcome) -> Step {
        Step::Done { used, outcome }
    }

    /// Feed `stream` (a start marker, a paste, what follows) in the pieces `cuts` makes of it, as the decoder would
    /// after taking the start marker: how the paste ended, the bytes left for the decoder, the most held at any time.
    fn drive(stream: &[u8], cuts: &[usize]) -> (Option<Outcome>, Vec<u8>, usize) {
        let mut pieces = Vec::new();
        let mut at = 0;
        for &c in cuts.iter().filter(|c| **c > 0 && **c < stream.len()) {
            if c > at {
                pieces.push(&stream[at..c]);
                at = c;
            }
        }
        pieces.push(&stream[at..]);
        let mut start = Vec::new();
        let mut paste = Paste::default();
        let mut outcome = None;
        let mut rest = Vec::new();
        let mut most = 0;
        for piece in pieces {
            let mut piece = piece;
            if start.len() < START.len() {
                let take = piece.len().min(START.len() - start.len());
                start.extend_from_slice(&piece[..take]);
                piece = &piece[take..];
                if start.len() < START.len() {
                    continue;
                }
                assert_eq!(start, START);
            }
            if outcome.is_some() {
                rest.extend_from_slice(piece);
                continue;
            }
            match paste.feed(piece) {
                Step::More => {}
                Step::Done { used, outcome: o } => {
                    outcome = Some(o);
                    rest.extend_from_slice(&piece[used..]);
                }
            }
            most = most.max(paste.held());
        }
        (outcome, rest, most)
    }

    #[test]
    fn a_paste_ends_at_its_marker_with_line_breaks_as_lf_and_leaves_what_follows() {
        let mut p = Paste::default();
        let bytes = "甲\r\n乙\r丙\n丁\x1b[201~ab\r".as_bytes();
        let used = "甲\r\n乙\r丙\n丁\x1b[201~".len();
        assert_eq!(p.feed(bytes), done(used, text("甲\n乙\n丙\n丁")));
        assert_eq!(&bytes[used..], b"ab\r");
        // The accumulator is ready for the next paste.
        assert_eq!(p.held(), 0);
        assert_eq!(p.feed(b"x\x1b[201~"), done(7, text("x")));
    }

    #[test]
    fn an_end_marker_split_anywhere_between_reads_is_found() {
        let whole = "粘贴\x1b[201~k".as_bytes();
        for cut in 1..whole.len() {
            let mut p = Paste::default();
            let (a, b) = whole.split_at(cut);
            let step = match p.feed(a) {
                Step::More => match p.feed(b) {
                    Step::Done { used, outcome } => (cut + used, outcome),
                    Step::More => panic!("no end at cut {cut}"),
                },
                Step::Done { used, outcome } => (used, outcome),
            };
            assert_eq!(step, (whole.len() - 1, text("粘贴")), "cut {cut}");
        }
    }

    #[test]
    fn a_begun_marker_that_does_not_go_on_is_body_and_ctrl_c_is_data() {
        let mut p = Paste::default();
        assert_eq!(
            p.feed(b"\x1b[201x\x1b[20\x1b\x03/quit\x1b[201~"),
            done(23, text("\x1b[201x\x1b[20\x1b\x03/quit"))
        );
        // A CRLF split between reads is one LF; a CR just before the marker is one too.
        let mut p = Paste::default();
        assert_eq!(p.feed(b"a\r"), Step::More);
        assert_eq!(p.feed(b"\nb\r\x1b[201~"), done(9, text("a\nb\n")));
        // Bytes that are not UTF-8 become U+FFFD.
        let mut p = Paste::default();
        assert_eq!(p.feed(b"\xff\x1b[201~"), done(7, text("\u{fffd}")));
    }

    #[test]
    fn a_body_of_one_mib_is_taken_and_one_byte_more_drops_the_paste_whole() {
        let body = vec![b'a'; BODY_LIMIT];
        let mut p = Paste::default();
        assert_eq!(p.feed(&body), Step::More);
        assert_eq!(p.held(), BODY_LIMIT);
        assert_eq!(p.feed(b"\x1b[201"), Step::More);
        assert_eq!(p.held(), HELD_LIMIT - 1);
        match p.feed(b"~") {
            Step::Done {
                used: 1,
                outcome: Outcome::Text(t),
            } => assert_eq!(t.len(), BODY_LIMIT),
            other => panic!("{other:?}"),
        }
        // Two MiB of CRLF are one MiB of LF: taken.
        let mut p = Paste::default();
        assert_eq!(p.feed(&b"\r\n".repeat(BODY_LIMIT)), Step::More);
        assert!(
            matches!(p.feed(END_MARKER), Step::Done { used: 6, outcome: Outcome::Text(t) } if t.len() == BODY_LIMIT)
        );
        // One byte more.
        let mut p = Paste::default();
        assert_eq!(p.feed(&body), Step::More);
        assert_eq!(p.feed(b"b"), Step::More);
        assert_eq!(p.held(), 0);
        assert_eq!(
            p.feed(b"\x1b[201~k"),
            done(6, Outcome::TooLarge(InputTooLarge))
        );
        assert_eq!(InputTooLarge.code(), "UI_INPUT_TOO_LARGE");
    }

    #[test]
    fn a_body_that_lossy_decoding_lengthens_past_one_mib_is_dropped_whole() {
        // Each 0xff byte becomes one U+FFFD of three bytes: a third of the limit of them is taken, one byte more is
        // within the held bound as bytes but over the limit as text.
        let mut p = Paste::default();
        assert_eq!(p.feed(&vec![0xff; BODY_LIMIT / 3]), Step::More);
        match p.feed(END_MARKER) {
            Step::Done {
                used: 6,
                outcome: Outcome::Text(t),
            } => {
                assert_eq!(t.len(), 3 * (BODY_LIMIT / 3));
                assert!(t.chars().all(|c| c == '\u{fffd}'));
            }
            other => panic!("{other:?}"),
        }
        let mut p = Paste::default();
        assert_eq!(p.feed(&vec![0xff; BODY_LIMIT / 3 + 1]), Step::More);
        assert!(p.held() <= BODY_LIMIT);
        assert_eq!(
            p.feed(b"\x1b[201~k"),
            done(6, Outcome::TooLarge(InputTooLarge))
        );
        assert_eq!(p.held(), 0);
    }

    #[test]
    fn an_unfinished_64_mib_paste_holds_at_most_the_limit_and_drops_its_tail_to_the_marker() {
        let mut p = Paste::default();
        // Every byte a command would be made of, were it not dropped.
        let chunk = b"/resume\r\x03\x1b[201\x1bOA\x1b[A".repeat(4096);
        let mut fed = 0;
        let mut most = 0;
        while fed < 64 << 20 {
            assert_eq!(p.feed(&chunk), Step::More);
            fed += chunk.len();
            most = most.max(p.held());
        }
        assert!(most <= HELD_LIMIT, "held {most}");
        assert_eq!(
            p.feed(b"\x1b[201~q"),
            done(6, Outcome::TooLarge(InputTooLarge))
        );
        // A later paste and later keys are not touched by it.
        assert_eq!(p.held(), 0);
        assert_eq!(p.feed(b"ok\x1b[201~"), done(8, text("ok")));
    }

    #[test]
    fn a_signal_drops_an_unfinished_paste_and_says_whether_it_was_too_large() {
        let mut p = Paste::default();
        assert_eq!(p.feed(b"half a paste\x1b[20"), Step::More);
        assert_eq!(p.abandon(), None);
        assert_eq!(p.held(), 0);
        assert_eq!(p.feed(&vec![b'a'; BODY_LIMIT + 1]), Step::More);
        assert_eq!(p.abandon(), Some(InputTooLarge));
        assert_eq!(p.feed(b"next\x1b[201~"), done(10, text("next")));
    }

    // Properties: a stream of a start marker, a paste and the keys after it, cut into arbitrary reads.

    const PIECES: &[&str] = &[
        "a",
        "中",
        "文",
        "，",
        "e\u{301}",
        "😀",
        "👨\u{200d}👩\u{200d}👧\u{200d}👦",
        "🇺🇸",
        "👍🏽",
        "\r\n",
        "\r",
        "\n",
        "\x03",
        "\x1b",
        "\x1b[",
        "\x1b[20",
        "\x1b[201",
        "\x1b[200~",
        "/resume",
    ];

    fn runner(seed: &[u8; 32], cases: u32) -> TestRunner {
        let config = Config {
            cases,
            failure_persistence: None,
            ..Config::default()
        };
        TestRunner::new_with_rng(config, TestRng::from_seed(RngAlgorithm::ChaCha, seed))
    }

    #[test]
    fn a_paste_cut_into_arbitrary_reads_is_its_normalised_text_and_leaves_the_keys_after_it() {
        let body = proptest::collection::vec(proptest::sample::select(PIECES), 0..40)
            .prop_map(|p| p.concat());
        let tail = proptest::collection::vec(any::<u8>(), 0..16);
        let cuts = proptest::collection::vec(0usize..400, 0..12);
        runner(b"hoh-m4t07-s0-paste-arbitrary-001", 1024)
            .run(&(body, tail, cuts), |(body, tail, cuts)| {
                let stream = [START, body.as_bytes(), END_MARKER, &tail].concat();
                let (outcome, rest, most) = drive(&stream, &cuts);
                prop_assert_eq!(outcome, Some(Outcome::Text(normalise(&body).into_owned())));
                prop_assert_eq!(rest, tail);
                prop_assert!(most <= body.len() + END_MARKER.len());
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn a_paste_over_the_limit_cut_into_arbitrary_reads_is_dropped_whole_within_the_bound() {
        let extra = proptest::collection::vec(proptest::sample::select(PIECES), 1..20)
            .prop_map(|p| p.concat());
        let tail = proptest::collection::vec(any::<u8>(), 0..16);
        let cuts = proptest::collection::vec(0usize..(BODY_LIMIT + 400), 0..12);
        runner(b"hoh-m4t07-s0-paste-overlimit-001", 24)
            .run(&(extra, tail, cuts), |(extra, tail, cuts)| {
                // Over the limit once normalised: a full body and at least one more byte.
                let body = ["a".repeat(BODY_LIMIT), extra].concat();
                let stream = [START, body.as_bytes(), END_MARKER, &tail].concat();
                let (outcome, rest, most) = drive(&stream, &cuts);
                prop_assert_eq!(outcome, Some(Outcome::TooLarge(InputTooLarge)));
                prop_assert_eq!(rest, tail);
                prop_assert!(most <= HELD_LIMIT, "held {}", most);
                Ok(())
            })
            .unwrap();
    }
}

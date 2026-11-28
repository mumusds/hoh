//! The submit-arming guard of REQ-015 (CR-028 §4 "多行输入", docs/03 "键盘与终端"): whether a plain Enter that
//! reaches the editor sends the draft. It is pure: the Workspace (M4-T07 S1) tells it what happened and does what it
//! answers.
//!
//! - Every standalone Esc (the decoder's 30 ms wait has run out) disarms, at every layer: with a layer open above the
//!   editor (a list with the focus, history search, the command palette, the `/resume` selector, the leave menu) it
//!   first closes that one layer ([`Output::CloseLayer`]), else it only disarms. Esc never sends anything.
//! - ESC CR within the wait is Alt+Enter: it disarms whatever the guard was, and the same guard refuses to send. It
//!   inserts no line break and leaves the draft as it is.
//! - A plain Enter while disarmed does not send: the Workspace returns the focus to the editor and shows
//!   [`NOT_SENT_HINT`]; the guard stays disarmed, so Enter or Alt+Enter again does not send either. Enter on an
//!   empty draft never sends.
//! - Only a confirmed change of the draft's content re-arms: an insert or delete, Ctrl+J, a bracketed paste the editor
//!   took, an Up/Down history replacement, Ctrl+R accepting a different match, Ctrl+C clearing, the palette inserting
//!   text. An insert that changed nothing or was refused, a cursor move and a history preview do not.
//! - Cancelling a temporary layer always ends disarmed. The Enter that accepts a history match is the search layer's:
//!   it never sends, even when the accepted text re-arms; the next plain Enter does.
//! - Shift+Enter, where the terminal reports it apart from Enter, does nothing and does not re-arm; Ctrl+J is the only
//!   line break.
//! - Ctrl+C on a non-empty draft clears it (a change: re-arms); on an empty one it offers to leave (detach, pause,
//!   cancel), a layer of its own.

/// What the Workspace says when Enter or Alt+Enter did not send (CR-028 §4).
pub const NOT_SENT_HINT: &str =
    "已返回编辑，未发送；修改草稿（可粘贴或接受历史），或按 Ctrl+J 换行后，再按 Enter 发送";

/// What happened, as the guard needs to know it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    /// A standalone Esc. `layer`: a layer is open above the editor, which it closes.
    Esc { layer: bool },
    /// ESC CR within the Esc wait, decoded as Alt+Enter, at any layer.
    AltEnter,
    /// A plain Enter that reaches the editor: no layer is open to take it.
    Enter { draft_empty: bool },
    /// Shift+Enter, where the terminal reports it apart from Enter.
    ShiftEnter,
    /// An edit of the draft, and whether its content changed.
    Edit { kind: Edit, changed: bool },
    /// A cursor move or a history preview: never a change of the content.
    Move,
    /// A temporary layer cancelled otherwise than by Esc (a menu's cancel item, Ctrl+C in a selector).
    LayerCancelled,
    /// Ctrl+C with no layer open.
    CtrlC { draft_empty: bool },
}

/// The edits of the draft (CR-028 §4's list of what may re-arm).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    Insert,
    Delete,
    /// Ctrl+J.
    NewLine,
    /// A complete bracketed paste; one the editor refused changed nothing.
    Paste,
    /// Up/Down replacing the draft with a history entry.
    HistoryReplace,
    /// The Enter in history search accepting its match into the editor.
    HistoryAccept,
    /// The command palette inserting text.
    PaletteInsert,
}

/// What the Workspace does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    /// Send the draft.
    Submit,
    /// Do not send: the focus goes back to the editor and [`NOT_SENT_HINT`] is shown.
    NotSent,
    /// Close the one layer the Esc was pressed in.
    CloseLayer,
    /// Clear the draft.
    Clear,
    /// Offer to leave: detach, pause or cancel.
    OfferToLeave,
    Nothing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Guard {
    armed: bool,
}

impl Default for Guard {
    fn default() -> Self {
        Self { armed: true }
    }
}

impl Guard {
    pub fn armed(&self) -> bool {
        self.armed
    }

    pub fn step(&mut self, input: Input) -> Output {
        match input {
            Input::Esc { layer } => {
                self.armed = false;
                if layer {
                    Output::CloseLayer
                } else {
                    Output::Nothing
                }
            }
            Input::AltEnter => {
                self.armed = false;
                Output::NotSent
            }
            Input::Enter { draft_empty: true } => Output::Nothing,
            Input::Enter { draft_empty: false } if self.armed => Output::Submit,
            Input::Enter { draft_empty: false } => Output::NotSent,
            Input::ShiftEnter | Input::Move => Output::Nothing,
            Input::Edit { changed, .. } => {
                self.armed |= changed;
                Output::Nothing
            }
            Input::LayerCancelled => {
                self.armed = false;
                Output::Nothing
            }
            Input::CtrlC { draft_empty: false } => {
                self.armed = true;
                Output::Clear
            }
            Input::CtrlC { draft_empty: true } => Output::OfferToLeave,
        }
    }
}

/// The keys of the Esc/Enter timing table, as the decoder gives them.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Key {
    Esc,
    Enter,
    AltEnter,
    ShiftEnter,
}

/// One timing sub-case of AC-015-02: the writes to the terminal, each with the milliseconds since the one before,
/// and the keys the decoder gives for them (checked against the real decoder in `tui/input.rs`).
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct Timing {
    pub name: &'static str,
    pub writes: &'static [(u64, &'static [u8])],
    pub keys: &'static [Key],
}

/// Every Esc/Enter timing sub-case the PTY test later checks only representatives of (CR-028 §4: standalone Esc
/// 50/100/500 ms before Enter, `\x1b\r` in one write, the two bytes 10/20 ms apart, Enter and Alt+Enter repeated),
/// with the edges of the 30 ms wait.
#[cfg(test)]
pub(crate) const TIMINGS: &[Timing] = {
    use Key::*;
    &[
        Timing {
            name: "Esc, Enter 50 ms later",
            writes: &[(0, b"\x1b"), (50, b"\r")],
            keys: &[Esc, Enter],
        },
        Timing {
            name: "Esc, Enter 100 ms later",
            writes: &[(0, b"\x1b"), (100, b"\r")],
            keys: &[Esc, Enter],
        },
        Timing {
            name: "Esc, Enter 500 ms later",
            writes: &[(0, b"\x1b"), (500, b"\r")],
            keys: &[Esc, Enter],
        },
        // Exactly 30 ms is a race in the real loop (`tui.rs`): its 30 ms poll starts after a read and a draw and
        // starts again when a SIGWINCH interrupts it, so the CR may come either side of the wait. The decoder test
        // models the side where the wait has run out ([Esc, Enter]); the other side is Alt+Enter (the 29 ms row).
        // The guard refuses both decodings, and the PTY test keeps its anchors off the edge: 10/20 ms, 50/100/500 ms.
        Timing {
            name: "Esc, Enter just as the 30 ms wait runs out",
            writes: &[(0, b"\x1b"), (30, b"\r")],
            keys: &[Esc, Enter],
        },
        Timing {
            name: "ESC CR in one write",
            writes: &[(0, b"\x1b\r")],
            keys: &[AltEnter],
        },
        Timing {
            name: "ESC, CR 10 ms later",
            writes: &[(0, b"\x1b"), (10, b"\r")],
            keys: &[AltEnter],
        },
        Timing {
            name: "ESC, CR 20 ms later",
            writes: &[(0, b"\x1b"), (20, b"\r")],
            keys: &[AltEnter],
        },
        Timing {
            name: "ESC, CR 29 ms later",
            writes: &[(0, b"\x1b"), (29, b"\r")],
            keys: &[AltEnter],
        },
        Timing {
            name: "Esc, then Enter twice",
            writes: &[(0, b"\x1b"), (50, b"\r"), (50, b"\r")],
            keys: &[Esc, Enter, Enter],
        },
        Timing {
            name: "Esc, then Enter twice in one write",
            writes: &[(0, b"\x1b"), (50, b"\r\r")],
            keys: &[Esc, Enter, Enter],
        },
        Timing {
            name: "Alt+Enter twice in one write",
            writes: &[(0, b"\x1b\r\x1b\r")],
            keys: &[AltEnter, AltEnter],
        },
        Timing {
            name: "Alt+Enter, Enter 50 ms later",
            writes: &[(0, b"\x1b\r"), (50, b"\r")],
            keys: &[AltEnter, Enter],
        },
        Timing {
            name: "Alt+Enter, Enter in one write",
            writes: &[(0, b"\x1b\r\r")],
            keys: &[AltEnter, Enter],
        },
        Timing {
            name: "Esc, Alt+Enter 50 ms later",
            writes: &[(0, b"\x1b"), (50, b"\x1b\r")],
            keys: &[Esc, AltEnter],
        },
        Timing {
            name: "Esc Esc in one write, Enter 50 ms later",
            writes: &[(0, b"\x1b\x1b"), (50, b"\r")],
            keys: &[Esc, Enter],
        },
        Timing {
            name: "Esc, Shift+Enter (CSI u), Enter",
            writes: &[(0, b"\x1b"), (50, b"\x1b[13;2u"), (50, b"\r")],
            keys: &[Esc, ShiftEnter, Enter],
        },
    ]
};

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

    /// The layers above the editor a timing case starts in: none, one (a list, history search, the palette, the
    /// `/resume` selector, the leave menu: to the guard they are alike), two (the palette over a list).
    const DEPTHS: &[usize] = &[0, 1, 2];

    /// Run `keys` from `depth` layers with a draft: Esc closes one layer if there is one, an Enter with a layer open
    /// is that layer's (it expands, accepts or chooses, never sends) and closes it. The outputs, the layers left.
    fn run(guard: &mut Guard, depth: usize, keys: &[Key]) -> (Vec<Output>, usize) {
        let mut depth = depth;
        let mut out = Vec::new();
        for key in keys {
            let o = match key {
                Key::Esc => guard.step(Input::Esc { layer: depth > 0 }),
                Key::AltEnter => guard.step(Input::AltEnter),
                Key::ShiftEnter => guard.step(Input::ShiftEnter),
                Key::Enter if depth > 0 => {
                    depth -= 1;
                    Output::Nothing
                }
                Key::Enter => guard.step(Input::Enter { draft_empty: false }),
            };
            if o == Output::CloseLayer {
                depth -= 1;
            }
            out.push(o);
        }
        (out, depth)
    }

    #[test]
    fn no_esc_or_alt_enter_timing_sends_from_any_layer_or_arming() {
        for t in TIMINGS {
            for &depth in DEPTHS {
                for armed in [true, false] {
                    let mut guard = Guard { armed };
                    let (out, _) = run(&mut guard, depth, t.keys);
                    let case = format!("{} from {depth} layer(s), armed {armed}: {out:?}", t.name);
                    assert!(!out.contains(&Output::Submit), "sent: {case}");
                    assert!(!guard.armed(), "still armed: {case}");
                    // Esc closes one layer at most and nothing else; Alt+Enter always refuses.
                    for (key, o) in t.keys.iter().zip(&out) {
                        match key {
                            Key::Esc => {
                                assert!(matches!(o, Output::CloseLayer | Output::Nothing), "{case}")
                            }
                            Key::AltEnter => assert_eq!(*o, Output::NotSent, "{case}"),
                            Key::ShiftEnter => assert_eq!(*o, Output::Nothing, "{case}"),
                            Key::Enter => {
                                assert!(matches!(o, Output::NotSent | Output::Nothing), "{case}")
                            }
                        }
                    }
                    assert!(!out.contains(&Output::Clear), "the draft changed: {case}");
                }
            }
        }
    }

    #[test]
    fn esc_closes_exactly_one_layer_and_disarms_at_every_depth() {
        for depth in 0..4 {
            let mut guard = Guard::default();
            let (out, left) = run(&mut guard, depth, &[Key::Esc]);
            assert_eq!(left, depth.saturating_sub(1));
            assert_eq!(
                out,
                [if depth > 0 {
                    Output::CloseLayer
                } else {
                    Output::Nothing
                }]
            );
            assert!(!guard.armed());
        }
    }

    use Edit::*;
    use Input as I;
    use Output as O;

    const DRAFT: Input = I::Enter { draft_empty: false };
    const ESC: Input = I::Esc { layer: false };

    fn edit(kind: Edit, changed: bool) -> Input {
        I::Edit { kind, changed }
    }

    /// The re-arming rules: what the last input of each sequence answers, from a fresh guard.
    #[test]
    fn only_a_confirmed_change_of_the_draft_re_arms() {
        let cases: &[(&str, Vec<Input>, Output)] = &[
            (
                "Ctrl+J 乙, Ctrl+J 丙, Enter sends once",
                vec![
                    edit(NewLine, true),
                    edit(Insert, true),
                    edit(NewLine, true),
                    edit(Insert, true),
                    DRAFT,
                ],
                O::Submit,
            ),
            ("Esc, Enter", vec![ESC, DRAFT], O::NotSent),
            ("Esc, Enter, Enter", vec![ESC, DRAFT, DRAFT], O::NotSent),
            (
                "Esc, Alt+Enter, Enter",
                vec![ESC, I::AltEnter, DRAFT],
                O::NotSent,
            ),
            (
                "Esc, typing, Enter",
                vec![ESC, edit(Insert, true), DRAFT],
                O::Submit,
            ),
            (
                "Esc, Backspace, Enter",
                vec![ESC, edit(Delete, true), DRAFT],
                O::Submit,
            ),
            (
                "Esc, Backspace at the start, Enter",
                vec![ESC, edit(Delete, false), DRAFT],
                O::NotSent,
            ),
            (
                "Esc, Ctrl+J, Enter",
                vec![ESC, edit(NewLine, true), DRAFT],
                O::Submit,
            ),
            (
                "Esc, a paste, Enter",
                vec![ESC, edit(Paste, true), DRAFT],
                O::Submit,
            ),
            (
                "Esc, a refused paste, Enter",
                vec![ESC, edit(Paste, false), DRAFT],
                O::NotSent,
            ),
            (
                "Esc, a refused insert, Enter",
                vec![ESC, edit(Insert, false), DRAFT],
                O::NotSent,
            ),
            (
                "Esc, Up to another entry, Enter",
                vec![ESC, edit(HistoryReplace, true), DRAFT],
                O::Submit,
            ),
            (
                "Esc, Up to the same text, Enter",
                vec![ESC, edit(HistoryReplace, false), DRAFT],
                O::NotSent,
            ),
            (
                "Esc, Ctrl+R accepting a different match",
                vec![ESC, edit(HistoryAccept, true)],
                O::Nothing,
            ),
            (
                "Esc, Ctrl+R accepting a different match, another Enter",
                vec![ESC, edit(HistoryAccept, true), DRAFT],
                O::Submit,
            ),
            (
                "Esc, Ctrl+R accepting the unchanged entry, another Enter",
                vec![ESC, edit(HistoryAccept, false), DRAFT],
                O::NotSent,
            ),
            (
                "Esc, the palette inserting text, Enter",
                vec![ESC, edit(PaletteInsert, true), DRAFT],
                O::Submit,
            ),
            (
                "Esc, a cursor move or a history preview, Enter",
                vec![ESC, I::Move, DRAFT],
                O::NotSent,
            ),
            (
                "Esc, Shift+Enter, Enter",
                vec![ESC, I::ShiftEnter, DRAFT],
                O::NotSent,
            ),
            ("Shift+Enter does nothing", vec![I::ShiftEnter], O::Nothing),
            (
                "Shift+Enter leaves an armed guard armed",
                vec![I::ShiftEnter, DRAFT],
                O::Submit,
            ),
            (
                "a cancelled layer, Enter",
                vec![I::LayerCancelled, DRAFT],
                O::NotSent,
            ),
            ("Alt+Enter while armed", vec![I::AltEnter], O::NotSent),
            ("Alt+Enter, Enter", vec![I::AltEnter, DRAFT], O::NotSent),
            (
                "Enter on an empty draft",
                vec![I::Enter { draft_empty: true }],
                O::Nothing,
            ),
            (
                "Ctrl+C on a draft clears it",
                vec![ESC, I::CtrlC { draft_empty: false }],
                O::Clear,
            ),
            (
                "Ctrl+C clears and re-arms, but the empty draft does not send",
                vec![
                    ESC,
                    I::CtrlC { draft_empty: false },
                    I::Enter { draft_empty: true },
                ],
                O::Nothing,
            ),
            (
                "Ctrl+C cleared, typing, Enter",
                vec![
                    ESC,
                    I::CtrlC { draft_empty: false },
                    edit(Insert, true),
                    DRAFT,
                ],
                O::Submit,
            ),
            (
                "Ctrl+C on an empty draft offers to leave",
                vec![I::CtrlC { draft_empty: true }],
                O::OfferToLeave,
            ),
            (
                "the leave menu closed by Esc",
                vec![I::CtrlC { draft_empty: true }, I::Esc { layer: true }],
                O::CloseLayer,
            ),
            (
                "the leave menu closed by Esc, then Enter",
                vec![
                    I::CtrlC { draft_empty: true },
                    I::Esc { layer: true },
                    DRAFT,
                ],
                O::NotSent,
            ),
            (
                "a sent draft leaves the guard armed",
                vec![DRAFT, edit(Insert, true), DRAFT],
                O::Submit,
            ),
        ];
        for (name, inputs, want) in cases {
            let mut guard = Guard::default();
            let out: Vec<Output> = inputs.iter().map(|i| guard.step(*i)).collect();
            assert_eq!(out.last(), Some(want), "{name}: {out:?}");
            // Only the last input may send: every case's earlier Enters are refused.
            let sent = out.iter().filter(|o| **o == O::Submit).count();
            let first_sends = usize::from(*name == "a sent draft leaves the guard armed");
            assert_eq!(
                sent,
                usize::from(*want == O::Submit) + first_sends,
                "{name}: {out:?}"
            );
        }
    }

    #[test]
    fn the_hint_says_nothing_was_sent_and_how_to_send() {
        assert!(NOT_SENT_HINT.contains("未发送"));
        assert!(NOT_SENT_HINT.contains("Ctrl+J"));
        assert!(NOT_SENT_HINT.contains("Enter"));
    }

    fn input() -> impl Strategy<Value = Input> {
        let kind = proptest::sample::select(
            &[
                Insert,
                Delete,
                NewLine,
                Paste,
                HistoryReplace,
                HistoryAccept,
                PaletteInsert,
            ][..],
        );
        prop_oneof![
            any::<bool>().prop_map(|layer| I::Esc { layer }),
            Just(I::AltEnter),
            any::<bool>().prop_map(|draft_empty| I::Enter { draft_empty }),
            Just(I::ShiftEnter),
            (kind, any::<bool>()).prop_map(|(kind, changed)| I::Edit { kind, changed }),
            Just(I::Move),
            Just(I::LayerCancelled),
            any::<bool>().prop_map(|draft_empty| I::CtrlC { draft_empty }),
        ]
    }

    #[test]
    fn after_a_disarm_nothing_sends_until_a_confirmed_change() {
        let config = Config {
            cases: 2000,
            failure_persistence: None,
            ..Config::default()
        };
        let seed = *b"hoh-m4t07-s0-guard-sequences-001";
        let mut runner =
            TestRunner::new_with_rng(config, TestRng::from_seed(RngAlgorithm::ChaCha, &seed));
        runner
            .run(&proptest::collection::vec(input(), 0..40), |inputs| {
                let mut guard = Guard::default();
                // Whether a confirmed change came after the last disarm (true at the start: a fresh guard is armed).
                let mut changed_since_disarm = true;
                for input in inputs {
                    let out = guard.step(input);
                    match input {
                        I::Esc { .. } | I::AltEnter | I::LayerCancelled => {
                            changed_since_disarm = false
                        }
                        I::Edit { changed: true, .. } | I::CtrlC { draft_empty: false } => {
                            changed_since_disarm = true
                        }
                        _ => {}
                    }
                    if out == O::Submit {
                        prop_assert_eq!(input, DRAFT, "only a plain Enter on a draft sends");
                        prop_assert!(
                            changed_since_disarm,
                            "sent with no change since the last disarm"
                        );
                    }
                    if input == DRAFT {
                        prop_assert_eq!(out == O::Submit, changed_since_disarm);
                    }
                    if let I::Esc { layer } = input {
                        prop_assert_eq!(out, if layer { O::CloseLayer } else { O::Nothing });
                    }
                    if input == I::AltEnter {
                        prop_assert_eq!(out, O::NotSent);
                    }
                    prop_assert_eq!(guard.armed(), changed_since_disarm);
                }
                Ok(())
            })
            .unwrap();
    }
}

//! Key-name grammar, normalisation and compatibility with HoH's own terminal input decoder (`tui/input.rs`; REQ-016,
//! CR-028 §4, decision Q10).
//!
//! Only keys that `tui::input::Decoder` can reliably produce across traditional terminals are accepted:
//! - Plain ASCII letters (`a`..`z`, `A`..`Z`), digits (`0`..`9`), punctuation (`/`, `?`, `.`, `,`)
//! - Named keys: `Enter`, `Esc`, `Tab`, `Shift+Tab`, `Backspace`, `Space`, `Ctrl+Space`,
//!   `Up`, `Down`, `Left`, `Right`, `Home`, `End`, `PageUp`, `PageDown`, `Insert`, `Delete`, `F1`..`F4`
//! - `Shift+letter` normalises to the upper-case letter (`(Char('A'..'Z'), SHIFT)`), matching `input.rs`
//! - `Ctrl+letter` (excluding `Ctrl+I`/`Ctrl+M`, which raw mode decodes as `Tab`/`Enter`)
//! - `Ctrl+4`..`Ctrl+7` (produced by `tui/input.rs` from raw bytes `0x1c`..`0x1f`)
//! - `Alt+letter` and `Alt+Shift+letter` / `Alt+UPPER`
//! - `Ctrl+Alt+letter` (excluding `i`/`m`)
//! - Cursor/navigation keys with optional `Ctrl` and/or `Shift`
//!
//! Refused: `Ctrl+Shift+letter`, `Ctrl+Shift+digit`, `Ctrl+0`..`Ctrl+3`, `Ctrl+8`..`Ctrl+9`, `Shift+digit`,
//! `Alt+non-letter`, `Super`/`Hyper`/`Meta`, `F5`..`F12` (not produced by `tui/input.rs`), modified `F1`..`F4`, and
//! unknown names.
//!
//! Reserved keys that cannot be rebound: `Ctrl+C`, `Esc`, `Enter`, `Ctrl+J`.
//! Text input (an unmodified or Shift-only printable key, `Space` included) and editing keys (`Backspace`, `Delete`,
//! `Left`, `Right`, `Home`, `End` with any modifier) are only allowed outside the `editor` (and `global`) scope;
//! navigation keys (`Up`, `Down`, `PageUp`, `PageDown` with any modifier) belong to every layer (ADR-041 d79).

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::fmt;

/// A normalised key specification matching `(code, modifiers)` produced by `crate::tui::input::Decoder`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeySpec {
    code: KeyCode,
    modifiers: KeyModifiers,
}

/// Error returned when a key name is outside the grammar or cannot be produced by `tui::input::Decoder`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyParseError {
    pub input: String,
    pub reason: String,
}

impl fmt::Display for KeyParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid key \"{}\": {}", self.input, self.reason)
    }
}

impl std::error::Error for KeyParseError {}

impl KeySpec {
    /// Parse and normalise a key name such as `"c"`, `"Ctrl+O"`, `"Shift+Tab"`, `"Esc"`, `"Enter"`, `"Space"`,
    /// `"Up"`, `"/"`, `"?"`.
    pub fn parse(input: &str) -> Result<Self, KeyParseError> {
        let err = |reason: String| KeyParseError {
            input: input.to_owned(),
            reason,
        };
        if input.is_empty() || input.trim() != input {
            return Err(err(
                "key name must be non-empty without surrounding whitespace".to_owned(),
            ));
        }

        let parts: Vec<&str> = input.split('+').collect();
        if parts.iter().any(|part| part.is_empty()) {
            return Err(err("empty modifier or key segment around '+'".to_owned()));
        }
        let (&base, mod_parts) = parts
            .split_last()
            .ok_or_else(|| err("missing key name".to_owned()))?;

        let mut mods = KeyModifiers::NONE;
        for &raw in mod_parts {
            let bit = match raw.to_ascii_lowercase().as_str() {
                "ctrl" => KeyModifiers::CONTROL,
                "shift" => KeyModifiers::SHIFT,
                "alt" => KeyModifiers::ALT,
                "super" | "hyper" | "meta" => {
                    return Err(err(format!(
                        "unsupported modifier \"{raw}\" (Super, Hyper and Meta are refused)"
                    )));
                }
                _ => return Err(err(format!("unknown modifier \"{raw}\""))),
            };
            if mods.contains(bit) {
                return Err(err(format!("duplicate modifier \"{raw}\"")));
            }
            mods |= bit;
        }

        parse_base(base, mods).map_err(err)
    }

    /// Normalise a `(code, modifiers)` decoded by `tui::input::Decoder` into a `KeySpec`, or `None` if it is outside
    /// the bindable key set.
    pub fn from_decoded(code: KeyCode, modifiers: KeyModifiers) -> Option<Self> {
        let allowed_bits = KeyModifiers::CONTROL | KeyModifiers::SHIFT | KeyModifiers::ALT;
        if !(modifiers - allowed_bits).is_empty() {
            return None;
        }
        match code {
            KeyCode::Char(' ') => match modifiers {
                KeyModifiers::NONE | KeyModifiers::CONTROL => Some(Self { code, modifiers }),
                _ => None,
            },
            KeyCode::Char(c) if c.is_ascii_alphabetic() => {
                if modifiers.contains(KeyModifiers::CONTROL) {
                    if modifiers.contains(KeyModifiers::SHIFT) {
                        return None;
                    }
                    let lower = c.to_ascii_lowercase();
                    if matches!(lower, 'i' | 'm') {
                        return None;
                    }
                    Some(Self {
                        code: KeyCode::Char(lower),
                        modifiers,
                    })
                } else if c.is_ascii_uppercase() || modifiers.contains(KeyModifiers::SHIFT) {
                    Some(Self {
                        code: KeyCode::Char(c.to_ascii_uppercase()),
                        modifiers: modifiers | KeyModifiers::SHIFT,
                    })
                } else {
                    Some(Self {
                        code: KeyCode::Char(c),
                        modifiers,
                    })
                }
            }
            KeyCode::Char(c) if c.is_ascii_digit() => match modifiers {
                KeyModifiers::NONE => Some(Self { code, modifiers }),
                KeyModifiers::CONTROL if matches!(c, '4'..='7') => Some(Self { code, modifiers }),
                _ => None,
            },
            KeyCode::Char('/' | '?' | '.' | ',') => {
                (modifiers == KeyModifiers::NONE).then_some(Self { code, modifiers })
            }
            KeyCode::Enter | KeyCode::Esc | KeyCode::Tab | KeyCode::Backspace => {
                (modifiers == KeyModifiers::NONE).then_some(Self { code, modifiers })
            }
            KeyCode::BackTab => matches!(modifiers, KeyModifiers::NONE | KeyModifiers::SHIFT)
                .then_some(Self {
                    code,
                    modifiers: KeyModifiers::SHIFT,
                }),
            KeyCode::Up
            | KeyCode::Down
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::PageUp
            | KeyCode::PageDown
            | KeyCode::Insert
            | KeyCode::Delete => {
                (!modifiers.contains(KeyModifiers::ALT)).then_some(Self { code, modifiers })
            }
            KeyCode::F(1..=4) => {
                (modifiers == KeyModifiers::NONE).then_some(Self { code, modifiers })
            }
            _ => None,
        }
    }

    /// Normalise a decoded `KeyEvent` into a `KeySpec`.
    pub fn from_key_event(event: KeyEvent) -> Option<Self> {
        Self::from_decoded(event.code, event.modifiers)
    }

    pub const fn code(self) -> KeyCode {
        self.code
    }

    pub const fn modifiers(self) -> KeyModifiers {
        self.modifiers
    }

    /// Reserved keys whose built-in contextual meaning cannot be rebound: `Ctrl+C`, `Esc`, `Enter`, `Ctrl+J`.
    pub fn is_reserved(self) -> bool {
        matches!(
            (self.code, self.modifiers),
            (KeyCode::Char('c'), KeyModifiers::CONTROL)
                | (KeyCode::Char('j'), KeyModifiers::CONTROL)
                | (KeyCode::Esc, KeyModifiers::NONE)
                | (KeyCode::Enter, KeyModifiers::NONE)
        )
    }

    /// Punctuation keys (`/`, `?`, `.`, `,`) that are text in the editor and only allowed outside editor/global scope.
    pub fn is_editor_text_punctuation(self) -> bool {
        self.modifiers == KeyModifiers::NONE
            && matches!(self.code, KeyCode::Char('/' | '?' | '.' | ','))
    }

    /// A printable key a text owner receives as text: a character with no modifier but Shift (`Space` included).
    pub fn is_text_input(self) -> bool {
        matches!(self.code, KeyCode::Char(_)) && KeyModifiers::SHIFT.contains(self.modifiers)
    }

    /// A key every text field edits with, whatever its modifiers: `Backspace`, `Delete`, `Left`, `Right`, `Home`,
    /// `End`.
    pub fn is_editing_key(self) -> bool {
        matches!(
            self.code,
            KeyCode::Backspace
                | KeyCode::Delete
                | KeyCode::Left
                | KeyCode::Right
                | KeyCode::Home
                | KeyCode::End
        )
    }

    /// A key every layer navigates with, whatever its modifiers: `Up`, `Down`, `PageUp`, `PageDown`.
    pub fn is_navigation_key(self) -> bool {
        matches!(
            self.code,
            KeyCode::Up | KeyCode::Down | KeyCode::PageUp | KeyCode::PageDown
        )
    }

    /// Canonical key name for display and error reporting.
    pub fn canonical_name(self) -> String {
        match (self.code, self.modifiers) {
            (KeyCode::Char(' '), KeyModifiers::NONE) => "Space".to_owned(),
            (KeyCode::Char(' '), KeyModifiers::CONTROL) => "Ctrl+Space".to_owned(),
            (KeyCode::Char(c), KeyModifiers::NONE) => c.to_string(),
            (KeyCode::Char(c), KeyModifiers::SHIFT) => c.to_ascii_uppercase().to_string(),
            (KeyCode::Char(c), KeyModifiers::CONTROL) => {
                format!("Ctrl+{}", c.to_ascii_uppercase())
            }
            (KeyCode::Char(c), KeyModifiers::ALT) => format!("Alt+{c}"),
            (KeyCode::Char(c), m) if m == (KeyModifiers::ALT | KeyModifiers::SHIFT) => {
                format!("Alt+{}", c.to_ascii_uppercase())
            }
            (KeyCode::Char(c), m) if m == (KeyModifiers::CONTROL | KeyModifiers::ALT) => {
                format!("Ctrl+Alt+{}", c.to_ascii_uppercase())
            }
            (KeyCode::BackTab, KeyModifiers::SHIFT) => "Shift+Tab".to_owned(),
            (KeyCode::Tab, KeyModifiers::NONE) => "Tab".to_owned(),
            (KeyCode::Enter, KeyModifiers::NONE) => "Enter".to_owned(),
            (KeyCode::Esc, KeyModifiers::NONE) => "Esc".to_owned(),
            (KeyCode::Backspace, KeyModifiers::NONE) => "Backspace".to_owned(),
            (KeyCode::F(n), KeyModifiers::NONE) => format!("F{n}"),
            (code, mods) => {
                let name = match code {
                    KeyCode::Up => "Up",
                    KeyCode::Down => "Down",
                    KeyCode::Left => "Left",
                    KeyCode::Right => "Right",
                    KeyCode::Home => "Home",
                    KeyCode::End => "End",
                    KeyCode::PageUp => "PageUp",
                    KeyCode::PageDown => "PageDown",
                    KeyCode::Insert => "Insert",
                    KeyCode::Delete => "Delete",
                    _ => "Unknown",
                };
                let mut out = String::new();
                if mods.contains(KeyModifiers::CONTROL) {
                    out.push_str("Ctrl+");
                }
                if mods.contains(KeyModifiers::ALT) {
                    out.push_str("Alt+");
                }
                if mods.contains(KeyModifiers::SHIFT) {
                    out.push_str("Shift+");
                }
                out.push_str(name);
                out
            }
        }
    }
}

fn parse_base(base: &str, mods: KeyModifiers) -> Result<KeySpec, String> {
    if base.len() == 1 {
        let Some(c) = base.chars().next() else {
            return Err("missing key name".to_owned());
        };
        if c.is_ascii_alphabetic() {
            if mods.contains(KeyModifiers::CONTROL | KeyModifiers::SHIFT) {
                return Err(
                    "Ctrl+Shift+letter cannot be reliably produced across traditional terminals"
                        .to_owned(),
                );
            }
            if mods.contains(KeyModifiers::CONTROL) {
                let lower = c.to_ascii_lowercase();
                if lower == 'i' {
                    return Err(
                        "Ctrl+I collides with Tab in raw mode and is not produced by the decoder"
                            .to_owned(),
                    );
                }
                if lower == 'm' {
                    return Err(
                        "Ctrl+M collides with Enter in raw mode and is not produced by the decoder"
                            .to_owned(),
                    );
                }
                return Ok(KeySpec {
                    code: KeyCode::Char(lower),
                    modifiers: mods,
                });
            }
            if mods.contains(KeyModifiers::SHIFT) || c.is_ascii_uppercase() {
                return Ok(KeySpec {
                    code: KeyCode::Char(c.to_ascii_uppercase()),
                    modifiers: mods | KeyModifiers::SHIFT,
                });
            }
            return Ok(KeySpec {
                code: KeyCode::Char(c),
                modifiers: mods,
            });
        }
        if c.is_ascii_digit() {
            if mods == KeyModifiers::NONE {
                return Ok(KeySpec {
                    code: KeyCode::Char(c),
                    modifiers: KeyModifiers::NONE,
                });
            }
            if mods == KeyModifiers::CONTROL && matches!(c, '4'..='7') {
                return Ok(KeySpec {
                    code: KeyCode::Char(c),
                    modifiers: KeyModifiers::CONTROL,
                });
            }
            return Err(
                "only plain digits and Ctrl+4..Ctrl+7 (0x1c..0x1f) are produced by the decoder"
                    .to_owned(),
            );
        }
        if matches!(c, '/' | '?' | '.' | ',') {
            if mods != KeyModifiers::NONE {
                return Err(format!(
                    "modifiers on punctuation \"{c}\" are not supported"
                ));
            }
            return Ok(KeySpec {
                code: KeyCode::Char(c),
                modifiers: KeyModifiers::NONE,
            });
        }
        return Err(format!("unknown key \"{base}\""));
    }

    if mods.contains(KeyModifiers::ALT) {
        return Err(
            "Alt is only supported with ASCII letters (Alt+non-letter is refused)".to_owned(),
        );
    }

    let lower = base.to_ascii_lowercase();
    match lower.as_str() {
        "enter" => {
            if mods != KeyModifiers::NONE {
                return Err(
                    "modified Enter cannot be reliably produced across terminals".to_owned(),
                );
            }
            Ok(KeySpec {
                code: KeyCode::Enter,
                modifiers: KeyModifiers::NONE,
            })
        }
        "esc" => {
            if mods != KeyModifiers::NONE {
                return Err("modified Esc is not supported".to_owned());
            }
            Ok(KeySpec {
                code: KeyCode::Esc,
                modifiers: KeyModifiers::NONE,
            })
        }
        "tab" => match mods {
            KeyModifiers::NONE => Ok(KeySpec {
                code: KeyCode::Tab,
                modifiers: KeyModifiers::NONE,
            }),
            KeyModifiers::SHIFT => Ok(KeySpec {
                code: KeyCode::BackTab,
                modifiers: KeyModifiers::SHIFT,
            }),
            _ => Err("only plain Tab and Shift+Tab are produced by the decoder".to_owned()),
        },
        "backspace" => {
            if mods != KeyModifiers::NONE {
                return Err("modified Backspace is not supported".to_owned());
            }
            Ok(KeySpec {
                code: KeyCode::Backspace,
                modifiers: KeyModifiers::NONE,
            })
        }
        "space" => match mods {
            KeyModifiers::NONE | KeyModifiers::CONTROL => Ok(KeySpec {
                code: KeyCode::Char(' '),
                modifiers: mods,
            }),
            _ => Err("only Space and Ctrl+Space are produced by the decoder".to_owned()),
        },
        "up" | "down" | "left" | "right" | "home" | "end" | "pageup" | "pagedown" | "insert"
        | "delete" => {
            let code = match lower.as_str() {
                "up" => KeyCode::Up,
                "down" => KeyCode::Down,
                "left" => KeyCode::Left,
                "right" => KeyCode::Right,
                "home" => KeyCode::Home,
                "end" => KeyCode::End,
                "pageup" => KeyCode::PageUp,
                "pagedown" => KeyCode::PageDown,
                "insert" => KeyCode::Insert,
                _ => KeyCode::Delete,
            };
            Ok(KeySpec {
                code,
                modifiers: mods,
            })
        }
        "f1" | "f2" | "f3" | "f4" => {
            if mods != KeyModifiers::NONE {
                return Err("modified function keys are not produced by the decoder".to_owned());
            }
            let n = match lower.as_str() {
                "f1" => 1,
                "f2" => 2,
                "f3" => 3,
                _ => 4,
            };
            Ok(KeySpec {
                code: KeyCode::F(n),
                modifiers: KeyModifiers::NONE,
            })
        }
        "f5" | "f6" | "f7" | "f8" | "f9" | "f10" | "f11" | "f12" => Err(format!(
            "\"{base}\" is not produced by HoH's input decoder (only F1..F4 via SS3)"
        )),
        _ => Err(format!("unknown key \"{base}\"")),
    }
}

impl fmt::Display for KeySpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.canonical_name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

    #[test]
    fn parsed_keys_match_decoder_codes_and_modifiers() -> R {
        const N: KeyModifiers = KeyModifiers::NONE;
        const S: KeyModifiers = KeyModifiers::SHIFT;
        const C: KeyModifiers = KeyModifiers::CONTROL;
        const A: KeyModifiers = KeyModifiers::ALT;

        // Every expected (KeyCode, KeyModifiers) matches the output of crates/hoh-client/src/tui/input.rs.
        let cases: &[(&str, KeyCode, KeyModifiers, &str)] = &[
            ("c", KeyCode::Char('c'), N, "c"),
            ("N", KeyCode::Char('N'), S, "N"),
            ("Shift+n", KeyCode::Char('N'), S, "N"),
            ("Shift+N", KeyCode::Char('N'), S, "N"),
            ("0", KeyCode::Char('0'), N, "0"),
            ("9", KeyCode::Char('9'), N, "9"),
            ("Ctrl+4", KeyCode::Char('4'), C, "Ctrl+4"),
            ("ctrl+5", KeyCode::Char('5'), C, "Ctrl+5"),
            ("Ctrl+6", KeyCode::Char('6'), C, "Ctrl+6"),
            ("Ctrl+7", KeyCode::Char('7'), C, "Ctrl+7"),
            ("/", KeyCode::Char('/'), N, "/"),
            ("?", KeyCode::Char('?'), N, "?"),
            (".", KeyCode::Char('.'), N, "."),
            (",", KeyCode::Char(','), N, ","),
            ("Space", KeyCode::Char(' '), N, "Space"),
            ("Ctrl+Space", KeyCode::Char(' '), C, "Ctrl+Space"),
            ("Ctrl+O", KeyCode::Char('o'), C, "Ctrl+O"),
            ("ctrl+o", KeyCode::Char('o'), C, "Ctrl+O"),
            ("Ctrl+C", KeyCode::Char('c'), C, "Ctrl+C"),
            ("Ctrl+J", KeyCode::Char('j'), C, "Ctrl+J"),
            ("Ctrl+F", KeyCode::Char('f'), C, "Ctrl+F"),
            ("Ctrl+P", KeyCode::Char('p'), C, "Ctrl+P"),
            ("Ctrl+R", KeyCode::Char('r'), C, "Ctrl+R"),
            ("Esc", KeyCode::Esc, N, "Esc"),
            ("Enter", KeyCode::Enter, N, "Enter"),
            ("Tab", KeyCode::Tab, N, "Tab"),
            ("Shift+Tab", KeyCode::BackTab, S, "Shift+Tab"),
            ("Backspace", KeyCode::Backspace, N, "Backspace"),
            ("Up", KeyCode::Up, N, "Up"),
            ("Down", KeyCode::Down, N, "Down"),
            ("Right", KeyCode::Right, N, "Right"),
            ("Left", KeyCode::Left, N, "Left"),
            ("Home", KeyCode::Home, N, "Home"),
            ("End", KeyCode::End, N, "End"),
            ("Insert", KeyCode::Insert, N, "Insert"),
            ("Delete", KeyCode::Delete, N, "Delete"),
            ("PageUp", KeyCode::PageUp, N, "PageUp"),
            ("PageDown", KeyCode::PageDown, N, "PageDown"),
            ("Ctrl+Right", KeyCode::Right, C, "Ctrl+Right"),
            ("Shift+Delete", KeyCode::Delete, S, "Shift+Delete"),
            ("Ctrl+Shift+Up", KeyCode::Up, C | S, "Ctrl+Shift+Up"),
            ("F1", KeyCode::F(1), N, "F1"),
            ("F2", KeyCode::F(2), N, "F2"),
            ("F3", KeyCode::F(3), N, "F3"),
            ("F4", KeyCode::F(4), N, "F4"),
            ("Alt+b", KeyCode::Char('b'), A, "Alt+b"),
            ("Alt+B", KeyCode::Char('B'), A | S, "Alt+B"),
            ("Alt+Shift+b", KeyCode::Char('B'), A | S, "Alt+B"),
            ("Ctrl+Alt+a", KeyCode::Char('a'), C | A, "Ctrl+Alt+A"),
            ("Alt+Ctrl+a", KeyCode::Char('a'), C | A, "Ctrl+Alt+A"),
        ];
        for &(name, code, modifiers, canonical) in cases {
            let spec = KeySpec::parse(name)?;
            assert_eq!(
                (spec.code(), spec.modifiers()),
                (code, modifiers),
                "mismatch for {name}"
            );
            assert_eq!(spec.canonical_name(), canonical, "canonical for {name}");
            assert_eq!(
                KeySpec::parse(&spec.canonical_name())?,
                spec,
                "round-trip for {name}"
            );
            assert_eq!(
                KeySpec::from_key_event(KeyEvent::new(code, modifiers)),
                Some(spec),
                "from_key_event for {name}"
            );
        }
        Ok(())
    }

    #[test]
    fn shift_letter_normalises_to_uppercase_letter() -> R {
        for lower in 'a'..='z' {
            let upper = lower.to_ascii_uppercase();
            let from_upper = KeySpec::parse(&upper.to_string())?;
            let from_shift_lower = KeySpec::parse(&format!("Shift+{lower}"))?;
            let from_shift_upper = KeySpec::parse(&format!("Shift+{upper}"))?;
            assert_eq!(from_upper, from_shift_lower);
            assert_eq!(from_upper, from_shift_upper);
            assert_eq!(from_upper.code(), KeyCode::Char(upper));
            assert_eq!(from_upper.modifiers(), KeyModifiers::SHIFT);
            assert_eq!(from_upper.canonical_name(), upper.to_string());
        }
        Ok(())
    }

    #[test]
    fn reserved_keys_are_identified_precisely() -> R {
        for reserved in [
            "Ctrl+C", "ctrl+c", "Esc", "esc", "Enter", "Ctrl+J", "ctrl+j",
        ] {
            let spec = KeySpec::parse(reserved)?;
            assert!(spec.is_reserved(), "{reserved} must be reserved");
        }
        for allowed in [
            "c",
            "C",
            "Ctrl+O",
            "Ctrl+P",
            "Shift+Tab",
            "Tab",
            "Space",
            "Up",
            "/",
            "?",
            "F1",
            "Alt+c",
        ] {
            let spec = KeySpec::parse(allowed)?;
            assert!(!spec.is_reserved(), "{allowed} must not be reserved");
        }
        Ok(())
    }

    #[test]
    fn editor_text_punctuation_is_identified_precisely() -> R {
        for punct in ["/", "?", ".", ","] {
            let spec = KeySpec::parse(punct)?;
            assert!(
                spec.is_editor_text_punctuation(),
                "{punct} must be flagged as editor text punctuation"
            );
        }
        for non_punct in ["c", "C", "0", "Space", "Ctrl+O", "Shift+Tab", "Up", "F1"] {
            let spec = KeySpec::parse(non_punct)?;
            assert!(
                !spec.is_editor_text_punctuation(),
                "{non_punct} must not be flagged as editor text punctuation"
            );
        }
        Ok(())
    }

    #[test]
    fn unsupported_or_unproducible_keys_are_refused() {
        let refused = [
            "",
            " ",
            " Ctrl+O",
            "Ctrl+O ",
            "Ctrl+",
            "+c",
            "Ctrl++O",
            "Ctrl+Ctrl+O",
            "Shift+Shift+a",
            "Ctrl+Shift+a",
            "Ctrl+Shift+O",
            "Ctrl+Shift+1",
            "Ctrl+Alt+Shift+a",
            "Ctrl+0",
            "Ctrl+3",
            "Ctrl+8",
            "Ctrl+9",
            "Shift+1",
            "Shift+4",
            "Alt+1",
            "Alt+4",
            "Ctrl+Shift+4",
            "Ctrl+Alt+4",
            "Alt+Enter",
            "Alt+Esc",
            "Alt+Tab",
            "Alt+Backspace",
            "Alt+Space",
            "Alt+Up",
            "Alt+Delete",
            "Alt+F1",
            "Alt+/",
            "Alt+?",
            "Ctrl+/",
            "Shift+/",
            "Shift+?",
            "Shift+.",
            "Shift+,",
            "Shift+Enter",
            "Ctrl+Enter",
            "Shift+Esc",
            "Ctrl+Esc",
            "Ctrl+Tab",
            "Ctrl+Shift+Tab",
            "Shift+Space",
            "Ctrl+Shift+Space",
            "Ctrl+Backspace",
            "Shift+Backspace",
            "Ctrl+I",
            "Ctrl+M",
            "Ctrl+Alt+I",
            "Ctrl+Alt+M",
            "Super+a",
            "Super+O",
            "Hyper+a",
            "Meta+a",
            "Cmd+a",
            "F0",
            "F5",
            "F6",
            "F12",
            "F13",
            "Ctrl+F1",
            "Shift+F2",
            "Escape",
            "Return",
            "BackTab",
            "Unknown",
            "!",
            "+",
            "中",
        ];
        for bad in refused {
            assert!(
                KeySpec::parse(bad).is_err(),
                "expected {bad:?} to be refused"
            );
        }
    }

    #[test]
    fn from_decoded_rejects_unbindable_events_and_normalises_csi_u_case() -> R {
        assert_eq!(
            KeySpec::from_decoded(KeyCode::Char('A'), KeyModifiers::NONE),
            Some(KeySpec::parse("A")?)
        );
        assert_eq!(
            KeySpec::from_decoded(KeyCode::Char('a'), KeyModifiers::SHIFT),
            Some(KeySpec::parse("A")?)
        );
        assert_eq!(
            KeySpec::from_decoded(
                KeyCode::Char('r'),
                KeyModifiers::CONTROL | KeyModifiers::SHIFT
            ),
            None
        );
        assert_eq!(
            KeySpec::from_decoded(KeyCode::Up, KeyModifiers::SUPER),
            None
        );
        assert_eq!(
            KeySpec::from_decoded(KeyCode::Enter, KeyModifiers::ALT),
            None
        );
        assert_eq!(
            KeySpec::from_decoded(KeyCode::F(5), KeyModifiers::NONE),
            None
        );
        Ok(())
    }

    #[test]
    fn ctrl_4_through_7_match_input_decoder_0x1c_to_0x1f() -> R {
        // tui/input.rs::single maps 0x1c..=0x1f to (KeyCode::Char('4'..='7'), KeyModifiers::CONTROL).
        for digit in '4'..='7' {
            let event = KeyEvent::new(KeyCode::Char(digit), KeyModifiers::CONTROL);
            let canonical = format!("Ctrl+{digit}");
            let lower = format!("ctrl+{digit}");
            let parsed = KeySpec::parse(&canonical)?;
            assert_eq!(KeySpec::parse(&lower)?, parsed);
            assert_eq!(parsed.canonical_name(), canonical);
            assert_eq!(parsed.code(), KeyCode::Char(digit));
            assert_eq!(parsed.modifiers(), KeyModifiers::CONTROL);
            assert_eq!(KeySpec::from_key_event(event), Some(parsed));
        }

        // Other modified digits remain refused in both parse and from_decoded.
        for bad in [
            "Ctrl+0",
            "Ctrl+1",
            "Ctrl+2",
            "Ctrl+3",
            "Ctrl+8",
            "Ctrl+9",
            "Shift+4",
            "Alt+4",
            "Ctrl+Shift+4",
            "Ctrl+Alt+4",
            "Ctrl+Alt+5",
        ] {
            assert!(KeySpec::parse(bad).is_err(), "expected {bad:?} refused");
        }
        for (c, mods) in [
            ('0', KeyModifiers::CONTROL),
            ('3', KeyModifiers::CONTROL),
            ('8', KeyModifiers::CONTROL),
            ('4', KeyModifiers::SHIFT),
            ('4', KeyModifiers::ALT),
            ('4', KeyModifiers::CONTROL | KeyModifiers::SHIFT),
            ('4', KeyModifiers::CONTROL | KeyModifiers::ALT),
        ] {
            assert_eq!(
                KeySpec::from_decoded(KeyCode::Char(c), mods),
                None,
                "expected ({c:?}, {mods:?}) refused"
            );
        }
        Ok(())
    }
}

//! Terminal input decoded by HoH itself (ADR-014 decision 1). crossterm 0.29 still draws and switches the terminal's
//! modes, but its event reader is never started: once the terminal is at end of file it retries a zero-byte read
//! forever (M1QA-01), after an unfinished escape sequence it blocks in read(2) for the rest (M1T08R-13), and a read
//! it has entered cannot be called off, so a reader thread could take the shell's next command (M1T08R-12, -14). The
//! TUI loop instead waits in poll(2) itself and reads only what poll said is there; this decoder turns those bytes
//! into the same `Event`s crossterm's parser gives for the keys the Workspace uses, and never waits.

use crate::input_model::{
    multiline::InputTooLarge,
    paste::{Outcome, Paste, Step},
};
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use std::time::{Duration, Instant};

const ESC: u8 = 0x1b;
/// The most bytes one unfinished escape sequence may hold (CR-028 section 4): at that length without a final byte
/// it is dropped and what follows is decoded as keys.
const MAX_SEQUENCE: usize = 64;
const PASTE_START: &[u8] = b"\x1b[200~";
#[cfg(test)]
const PASTE_END: &[u8] = crate::input_model::paste::END_MARKER;

/// The longest an unfinished escape sequence may last from when the decoder first saw it (CR-028 section 4).
pub const SEQUENCE_LIMIT: Duration = Duration::from_millis(500);

/// Bytes read from the terminal, not yet decoded.
#[derive(Debug, Default)]
pub struct Decoder {
    buf: Vec<u8>,
    /// Body and split end-marker state are bounded by S0's accumulator, not retained in buf.
    paste: Option<Paste>,
    paste_error: Option<InputTooLarge>,
    /// When the decoder first saw the unfinished escape sequence at the front of `buf`, from its first two bytes
    /// (`ESC [` or `ESC O`) on; kept while the same sequence grows, reset whenever the front is consumed. A signal or
    /// any other wake-up of the loop never restarts it (T07S3-101).
    since: Option<Instant>,
    /// What the sequence at the front became when bytes were fed after its deadline: given before those bytes.
    settled: Option<Event>,
}

/// What the bytes not yet decoded wait for, which says how long the loop waits for more (M1T08R-20).
#[derive(Debug, PartialEq, Eq)]
pub enum Pending {
    Nothing,
    /// A lone ESC: the Esc key unless the rest of a sequence follows at once.
    Esc,
    /// A begun escape sequence, paste or character: its rest may come later on a slow link.
    Sequence,
}

/// What the front of the buffer is.
enum Front {
    /// An event, and how many bytes it took.
    Event(Event, usize),
    /// A sequence the Workspace has no use for (mouse, focus, an unknown key), and its length.
    Skip(usize),
    /// The start of something longer; more bytes are needed.
    Unfinished,
}

impl Decoder {
    pub fn feed(&mut self, bytes: &[u8]) {
        // Bytes that come after the deadline of a still unfinished sequence never join it: it is settled first, as
        // the idle wait that ends at that deadline settles it (CR-028 section 4, at most 500 ms): `ESC [` or `ESC O`
        // alone is Alt with that key, anything longer is dropped.
        if self.deadline().is_some_and(|d| Instant::now() >= d)
            && matches!(front(&self.buf), Front::Unfinished)
        {
            self.settled = self.next(true);
        }
        self.buf.extend_from_slice(bytes);
    }

    /// Drop `n` bytes from the front: whatever follows is a new front with its own deadline.
    fn take(&mut self, n: usize) {
        self.buf.drain(..n);
        self.since = None;
    }

    /// Logical retained paste bytes, observed only by debug PTY diagnostics (not an RSS measurement).
    #[cfg(any(test, debug_assertions))]
    pub fn paste_held(&self) -> Option<usize> {
        self.paste.as_ref().map(Paste::held)
    }

    /// A refused paste is reported before any following key is decoded.
    pub fn take_paste_error(&mut self) -> Option<InputTooLarge> {
        self.paste_error.take()
    }

    /// When the unfinished escape sequence at the front (`ESC [` or `ESC O` and what follows, including a paste start
    /// marker not yet complete; no paste) expires: `SEQUENCE_LIMIT` after the decoder first saw its first two bytes.
    /// The loop waits no longer than this for its rest.
    pub fn deadline(&self) -> Option<Instant> {
        if self.paste.is_some() {
            return None;
        }
        self.since.map(|since| since + SEQUENCE_LIMIT)
    }

    #[cfg(test)]
    fn age(&mut self, by: Duration) {
        self.since = self.since.and_then(|since| since.checked_sub(by));
    }

    pub fn pending(&self) -> Pending {
        if self.paste.is_some() {
            return Pending::Sequence;
        }
        match self.buf.as_slice() {
            [] => Pending::Nothing,
            [ESC] => Pending::Esc,
            _ => Pending::Sequence,
        }
    }

    /// The next decoded event. `idle` says no more input came within the wait `pending` asked for: then a lone ESC
    /// is the Esc key, ESC and one byte are Alt with that key, and a longer unfinished sequence is dropped. An
    /// unfinished paste or UTF-8 character keeps waiting for its rest.
    pub fn next(&mut self, idle: bool) -> Option<Event> {
        if self.paste_error.is_some() {
            return None;
        }
        if let Some(event) = self.settled.take() {
            return Some(event);
        }
        loop {
            if self.paste.is_some() {
                return self.paste();
            }
            if self.buf.starts_with(PASTE_START) {
                self.take(PASTE_START.len());
                self.paste = Some(Paste::default());
                return self.paste();
            }
            match front(&self.buf) {
                Front::Event(event, used) => {
                    self.take(used);
                    return Some(event);
                }
                Front::Skip(used) => {
                    self.take(used);
                }
                Front::Unfinished if !idle || self.buf.first() != Some(&ESC) => {
                    if self.buf.starts_with(b"\x1b[") || self.buf.starts_with(b"\x1bO") {
                        self.since.get_or_insert_with(Instant::now);
                    }
                    return None;
                }
                // Alt and a character in pieces waits for its rest as the character alone does (M1T08R-24).
                Front::Unfinished if self.buf.get(1).is_some_and(|&b| b >= 0x80) => return None,
                Front::Unfinished => {
                    let event = match self.buf.len() {
                        1 => Some(key(KeyCode::Esc, KeyModifiers::NONE)),
                        2 => alt(single(self.buf[1])),
                        _ => None,
                    };
                    self.buf.clear();
                    self.since = None;
                    if event.is_some() {
                        return event;
                    }
                }
            }
        }
    }

    /// Feed each newly read byte once. An oversized paste is discarded through its end
    /// marker; following bytes stay in buf and cannot be mistaken for that refused body.
    fn paste(&mut self) -> Option<Event> {
        let step = self.paste.as_mut()?.feed(&self.buf);
        match step {
            Step::More => {
                self.buf.clear();
                None
            }
            Step::Done { used, outcome } => {
                self.take(used);
                self.paste = None;
                match outcome {
                    Outcome::Text(text) => Some(Event::Paste(text)),
                    Outcome::TooLarge(error) => {
                        self.paste_error = Some(error);
                        None
                    }
                }
            }
        }
    }
}

fn key(code: KeyCode, modifiers: KeyModifiers) -> Event {
    Event::Key(KeyEvent::new(code, modifiers))
}

/// A character key as crossterm reports it: an upper-case letter carries SHIFT.
fn char_key(c: char) -> Event {
    let modifiers = if c.is_uppercase() {
        KeyModifiers::SHIFT
    } else {
        KeyModifiers::NONE
    };
    key(KeyCode::Char(c), modifiers)
}

fn alt(event: Option<Event>) -> Option<Event> {
    match event {
        Some(Event::Key(mut k)) => {
            k.modifiers |= KeyModifiers::ALT;
            Some(Event::Key(k))
        }
        other => other,
    }
}

/// The key of a single non-ESC ASCII byte, as crossterm's parser maps it in raw mode.
fn single(b: u8) -> Option<Event> {
    Some(match b {
        b'\r' => key(KeyCode::Enter, KeyModifiers::NONE),
        b'\t' => key(KeyCode::Tab, KeyModifiers::NONE),
        0x7f => key(KeyCode::Backspace, KeyModifiers::NONE),
        // In raw mode `\n` is Ctrl+J, as in crossterm.
        0x01..=0x1a => key(
            KeyCode::Char(char::from(b - 1 + b'a')),
            KeyModifiers::CONTROL,
        ),
        0x1c..=0x1f => key(
            KeyCode::Char(char::from(b - 0x1c + b'4')),
            KeyModifiers::CONTROL,
        ),
        0x00 => key(KeyCode::Char(' '), KeyModifiers::CONTROL),
        0x20..=0x7e => char_key(char::from(b)),
        _ => return None,
    })
}

fn front(buf: &[u8]) -> Front {
    let Some(&first) = buf.first() else {
        return Front::Unfinished;
    };
    if first != ESC {
        if first < 0x80 {
            return single(first).map_or(Front::Skip(1), |e| Front::Event(e, 1));
        }
        return utf8(buf);
    }
    let Some(&second) = buf.get(1) else {
        return Front::Unfinished;
    };
    match second {
        b'[' => csi(buf),
        b'O' => match buf.get(2) {
            None => Front::Unfinished,
            Some(&b) => match ss3(b) {
                Some(code) => Front::Event(key(code, KeyModifiers::NONE), 3),
                // A third byte that cannot end an SS3 sequence (ECMA-48 finals are 0x40–0x7E)
                // is handed back. An unknown final in that range is still consumed (T07S3-204).
                None if !(0x40..=0x7e).contains(&b) => Front::Skip(2),
                None => Front::Skip(3),
            },
        },
        ESC => Front::Event(key(KeyCode::Esc, KeyModifiers::NONE), 2),
        _ => match front(&buf[1..]) {
            Front::Event(event, used) => match alt(Some(event)) {
                Some(event) => Front::Event(event, used + 1),
                None => Front::Skip(used + 1),
            },
            Front::Skip(used) => Front::Skip(used + 1),
            Front::Unfinished => Front::Unfinished,
        },
    }
}

fn ss3(b: u8) -> Option<KeyCode> {
    Some(match b {
        b'A' => KeyCode::Up,
        b'B' => KeyCode::Down,
        b'C' => KeyCode::Right,
        b'D' => KeyCode::Left,
        b'H' => KeyCode::Home,
        b'F' => KeyCode::End,
        b'P'..=b'S' => KeyCode::F(1 + b - b'P'),
        _ => return None,
    })
}

/// A UTF-8 character at the front; an invalid byte is skipped.
fn utf8(buf: &[u8]) -> Front {
    let len = match buf[0] {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return Front::Skip(1),
    };
    if buf.len() < len {
        // A byte that cannot continue the character ends it early: skip the broken start.
        if buf[1..].iter().any(|b| b & 0xc0 != 0x80) {
            return Front::Skip(1);
        }
        return Front::Unfinished;
    }
    match std::str::from_utf8(&buf[..len])
        .ok()
        .and_then(|s| s.chars().next())
    {
        Some(c) => Front::Event(char_key(c), len),
        None => Front::Skip(1),
    }
}

/// `ESC [` parameters, intermediates and a final byte (ECMA-48). Two forms carry bytes past what ends a CSI:
/// the Linux console's F1-F5, `ESC [ [` and a letter, and an X10 mouse report, `ESC [ M` and three raw bytes.
/// A bracketed paste is taken before this (`Decoder::paste`).
fn csi(buf: &[u8]) -> Front {
    let whole = match buf.get(2) {
        Some(b'[') => Some(4),
        Some(b'M') => Some(6),
        _ => None,
    };
    if let Some(len) = whole {
        return if buf.len() < len {
            Front::Unfinished
        } else {
            Front::Skip(len)
        };
    }
    let mut i = 2;
    while let Some(&b) = buf.get(i) {
        if i == MAX_SEQUENCE {
            return Front::Skip(i);
        }
        match b {
            0x20..=0x3f => i += 1,
            0x40..=0x7e => {
                let event = match buf[2..i].split_first() {
                    Some((b'<', params)) if matches!(b, b'M' | b'm') => sgr_mouse(params, b),
                    _ => csi_key(&buf[2..i], b),
                };
                return event.map_or(Front::Skip(i + 1), |e| Front::Event(e, i + 1));
            }
            // A byte no CSI can hold: what came before it is dropped, the byte itself is decoded next.
            _ => return Front::Skip(i),
        }
    }
    Front::Unfinished
}

/// An SGR 1006 mouse report `ESC [ < b ; x ; y M|m` (CR-028 section 4): three decimal fields, 1-based coordinates
/// that may exceed 223, the button, drag, wheel and modifier bits of `b` as crossterm's `parse_cb` reads them, and
/// `m` releasing a pressed button. Anything else is no event; the whole report is then dropped.
fn sgr_mouse(params: &[u8], fin: u8) -> Option<Event> {
    let mut fields = params.split(|&b| b == b';').map(|field| {
        if field.is_empty() || !field.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(field).ok()?.parse::<u32>().ok()
    });
    let cb = u8::try_from(fields.next()??).ok()?;
    let column = u16::try_from(fields.next()??.checked_sub(1)?).ok()?;
    let row = u16::try_from(fields.next()??.checked_sub(1)?).ok()?;
    if fields.next().is_some() {
        return None;
    }
    let button = (cb & 0b0000_0011) | ((cb & 0b1100_0000) >> 4);
    let drag = cb & 0b0010_0000 != 0;
    let kind = match (button, drag) {
        (0, false) => MouseEventKind::Down(MouseButton::Left),
        (1, false) => MouseEventKind::Down(MouseButton::Middle),
        (2, false) => MouseEventKind::Down(MouseButton::Right),
        (0, true) => MouseEventKind::Drag(MouseButton::Left),
        (1, true) => MouseEventKind::Drag(MouseButton::Middle),
        (2, true) => MouseEventKind::Drag(MouseButton::Right),
        (3, false) => MouseEventKind::Up(MouseButton::Left),
        (3..=5, true) => MouseEventKind::Moved,
        (4, false) => MouseEventKind::ScrollUp,
        (5, false) => MouseEventKind::ScrollDown,
        (6, false) => MouseEventKind::ScrollLeft,
        (7, false) => MouseEventKind::ScrollRight,
        _ => return None,
    };
    let kind = match kind {
        MouseEventKind::Down(button) if fin == b'm' => MouseEventKind::Up(button),
        other => other,
    };
    let mut modifiers = KeyModifiers::NONE;
    if cb & 0b0000_0100 != 0 {
        modifiers |= KeyModifiers::SHIFT;
    }
    if cb & 0b0000_1000 != 0 {
        modifiers |= KeyModifiers::ALT;
    }
    if cb & 0b0001_0000 != 0 {
        modifiers |= KeyModifiers::CONTROL;
    }
    Some(Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers,
    }))
}

/// The key a complete CSI names, with the modifiers and event type of its second parameter (`1;5C` is Ctrl+Right,
/// `1;5:3C` its release). The event type is a number, as in crossterm (M1T08R-28); a modifier that is no number
/// makes a plain press whatever follows it, crossterm's fallback (M1T08R-35).
fn csi_key(params: &[u8], fin: u8) -> Option<Event> {
    // Only what crossterm's reader takes for a key: no parameters, or parameters that start with a digit (`<` is a
    // mouse report, `?` a terminal's answer, anything else no key; M1T08R-39). It reads byte by byte and fails on
    // `ESC [ ;` already, so a `;` first is no key either (M1T08R-40); unlike crossterm, the rest of the sequence is
    // not typed as text.
    if !matches!(params.first(), None | Some(b'0'..=b'9')) {
        return None;
    }
    let text = std::str::from_utf8(params).ok()?;
    let mut fields = text.split(';');
    let first = fields.next().unwrap_or_default();
    let mut second = fields.next().unwrap_or_default().split(':');
    let (modifiers, kind) = match second.next().and_then(|m| m.parse::<u8>().ok()) {
        Some(mask) => (
            modifiers(mask),
            match second.next().and_then(|k| k.parse::<u8>().ok()) {
                Some(2) => KeyEventKind::Repeat,
                Some(3) => KeyEventKind::Release,
                _ => KeyEventKind::Press,
            },
        ),
        // A cursor key with parameters takes the digit just before the final byte, or is no key (crossterm's
        // `parse_csi_modifier_key_code`, M1T08R-36); CSI u and `~` keys are plain.
        None if !params.is_empty() && fin.is_ascii_uppercase() => {
            let digit = params.last()?.checked_sub(b'0').filter(|d| *d <= 9)?;
            (modifiers(digit), KeyEventKind::Press)
        }
        None => (KeyModifiers::NONE, KeyEventKind::Press),
    };
    if fin == b'u' {
        return csi_u(first, modifiers, kind);
    }
    let code = match fin {
        b'A' => KeyCode::Up,
        b'B' => KeyCode::Down,
        b'C' => KeyCode::Right,
        b'D' => KeyCode::Left,
        b'H' => KeyCode::Home,
        b'F' => KeyCode::End,
        // Only `ESC [ Z` is BackTab; with parameters crossterm takes it for no key.
        b'Z' if params.is_empty() => return Some(key(KeyCode::BackTab, KeyModifiers::SHIFT)),
        b'~' => match first.parse::<u8>().ok()? {
            1 | 7 => KeyCode::Home,
            2 => KeyCode::Insert,
            3 => KeyCode::Delete,
            4 | 8 => KeyCode::End,
            5 => KeyCode::PageUp,
            6 => KeyCode::PageDown,
            _ => return None,
        },
        _ => return None,
    };
    Some(Event::Key(KeyEvent::new_with_kind(code, modifiers, kind)))
}

/// `CSI codepoint[:alternates] ; modifiers[:event type] u` (fixterms and the kitty keyboard protocol; kitty sends it
/// for some combinations in its legacy mode too, Ctrl+Shift+R as `114;6u`), as crossterm decodes it (M1T08R-23).
/// kitty's own functional keys, private use codepoints, are not keys the Workspace uses.
fn csi_u(first: &str, mut modifiers: KeyModifiers, kind: KeyEventKind) -> Option<Event> {
    let mut codepoints = first.split(':');
    let codepoint: u32 = codepoints.next()?.parse().ok()?;
    // The key's own codepoint must be a character, whatever its alternate (M1T08R-29).
    let base = char::from_u32(codepoint)?;
    if (0xe000..=0xf8ff).contains(&codepoint) {
        return None;
    }
    // With Shift, an alternate codepoint is the shifted key: that character, without Shift.
    let shifted = codepoints
        .next()
        .and_then(|c| c.parse::<u32>().ok())
        .and_then(char::from_u32)
        .filter(|_| modifiers.contains(KeyModifiers::SHIFT));
    if let Some(c) = shifted {
        modifiers.remove(KeyModifiers::SHIFT);
        return Some(Event::Key(KeyEvent::new_with_kind(
            KeyCode::Char(c),
            modifiers,
            kind,
        )));
    }
    let code = match base {
        '\x1b' => KeyCode::Esc,
        '\r' => KeyCode::Enter,
        '\t' if modifiers.contains(KeyModifiers::SHIFT) => KeyCode::BackTab,
        '\t' => KeyCode::Tab,
        '\x7f' => KeyCode::Backspace,
        c => KeyCode::Char(c),
    };
    Some(Event::Key(KeyEvent::new_with_kind(code, modifiers, kind)))
}

/// xterm's modifier parameter: 1 + a bit mask of Shift 1, Alt 2, Ctrl 4, Super 8, Hyper 16, Meta 32.
fn modifiers(param: u8) -> KeyModifiers {
    let mask = param.saturating_sub(1);
    let mut m = KeyModifiers::NONE;
    if mask & 1 != 0 {
        m |= KeyModifiers::SHIFT;
    }
    if mask & 2 != 0 {
        m |= KeyModifiers::ALT;
    }
    if mask & 4 != 0 {
        m |= KeyModifiers::CONTROL;
    }
    // Super, Hyper and Meta as crossterm's `parse_modifiers` reads them (M1T08R-44).
    if mask & 8 != 0 {
        m |= KeyModifiers::SUPER;
    }
    if mask & 16 != 0 {
        m |= KeyModifiers::HYPER;
    }
    if mask & 32 != 0 {
        m |= KeyModifiers::META;
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(bytes: &[u8], idle: bool) -> Vec<Event> {
        let mut d = Decoder::default();
        d.feed(bytes);
        std::iter::from_fn(|| d.next(idle)).collect()
    }

    fn k(code: KeyCode, m: KeyModifiers) -> Event {
        key(code, m)
    }

    const N: KeyModifiers = KeyModifiers::NONE;

    #[test]
    fn plain_and_control_keys_decode_as_crossterm_does_in_raw_mode() {
        assert_eq!(
            all(b"aZ\r\t\x7f\x03\x12\n\x00\x1c", false),
            [
                k(KeyCode::Char('a'), N),
                k(KeyCode::Char('Z'), KeyModifiers::SHIFT),
                k(KeyCode::Enter, N),
                k(KeyCode::Tab, N),
                k(KeyCode::Backspace, N),
                k(KeyCode::Char('c'), KeyModifiers::CONTROL),
                k(KeyCode::Char('r'), KeyModifiers::CONTROL),
                k(KeyCode::Char('j'), KeyModifiers::CONTROL),
                k(KeyCode::Char(' '), KeyModifiers::CONTROL),
                k(KeyCode::Char('4'), KeyModifiers::CONTROL),
            ]
        );
    }

    /// crossterm's `KeyEvent` equality ignores SHIFT on an upper-case letter, so it is checked on its own.
    #[test]
    fn an_upper_case_letter_carries_shift_as_in_crossterm() {
        let modifiers: Vec<KeyModifiers> = all(b"Za", false)
            .into_iter()
            .filter_map(|e| match e {
                Event::Key(key) => Some(key.modifiers),
                _ => None,
            })
            .collect();
        assert_eq!(modifiers, [KeyModifiers::SHIFT, KeyModifiers::NONE]);
    }

    #[test]
    fn cursor_and_editing_keys_in_their_csi_and_ss3_forms() {
        assert_eq!(
            all(b"\x1b[A\x1b[B\x1b[C\x1b[D\x1b[H\x1b[F\x1bOA\x1bOH\x1b[1~\x1b[4~\x1b[7~\x1b[8~\x1b[3~", false),
            [
                k(KeyCode::Up, N),
                k(KeyCode::Down, N),
                k(KeyCode::Right, N),
                k(KeyCode::Left, N),
                k(KeyCode::Home, N),
                k(KeyCode::End, N),
                k(KeyCode::Up, N),
                k(KeyCode::Home, N),
                k(KeyCode::Home, N),
                k(KeyCode::End, N),
                k(KeyCode::Home, N),
                k(KeyCode::End, N),
                k(KeyCode::Delete, N),
            ]
        );
    }

    #[test]
    fn modifier_parameters_and_alt_prefixes() {
        assert_eq!(
            all(b"\x1b[1;5C\x1b[1;3D\x1b[3;2~\x1bb\x1b\x7f", false),
            [
                k(KeyCode::Right, KeyModifiers::CONTROL),
                k(KeyCode::Left, KeyModifiers::ALT),
                k(KeyCode::Delete, KeyModifiers::SHIFT),
                k(KeyCode::Char('b'), KeyModifiers::ALT),
                k(KeyCode::Backspace, KeyModifiers::ALT),
            ]
        );
    }

    #[test]
    fn a_lone_esc_is_the_esc_key_only_once_input_is_idle() {
        let mut d = Decoder::default();
        d.feed(b"\x1b");
        assert_eq!(d.next(false), None, "the rest of a sequence may follow");
        assert_eq!(d.pending(), Pending::Esc);
        assert_eq!(d.next(true), Some(k(KeyCode::Esc, N)));
        assert_eq!(d.pending(), Pending::Nothing);
        assert_eq!(all(b"\x1b\x1b", false), [k(KeyCode::Esc, N)]);
    }

    #[test]
    fn an_unfinished_sequence_waits_and_is_settled_when_idle() {
        let mut d = Decoder::default();
        d.feed(b"\x1b[1;");
        assert_eq!(d.next(false), None);
        d.feed(b"5A");
        assert_eq!(d.next(false), Some(k(KeyCode::Up, KeyModifiers::CONTROL)));
        // ESC and one byte left alone are Alt with that key; anything longer is dropped.
        assert_eq!(
            all(b"\x1b[", true),
            [k(KeyCode::Char('['), KeyModifiers::ALT)]
        );
        assert_eq!(all(b"\x1b[1;", true), []);
        // `x` ends a (meaningless) CSI; a control byte cannot be in one, so it is a key of its own.
        assert_eq!(all(b"\x1b[1;xy", false), [k(KeyCode::Char('y'), N)]);
        assert_eq!(
            all(b"\x1b[1;\x03", false),
            [k(KeyCode::Char('c'), KeyModifiers::CONTROL)]
        );
    }

    #[test]
    fn sequences_the_workspace_does_not_use_are_skipped() {
        // Focus in, an unknown `~` key, a cursor position report. An SGR mouse report is an event since M4-T07 S3.
        assert_eq!(
            all(b"\x1b[I\x1b[99~\x1b[12;40Rx", false),
            [k(KeyCode::Char('x'), N)]
        );
    }

    #[test]
    fn utf8_characters_may_arrive_in_pieces() {
        let mut d = Decoder::default();
        let bytes = "草稿".as_bytes();
        d.feed(&bytes[..2]);
        assert_eq!(d.next(true), None, "half a character waits, idle or not");
        d.feed(&bytes[2..]);
        assert_eq!(d.next(false), Some(k(KeyCode::Char('草'), N)));
        assert_eq!(d.next(false), Some(k(KeyCode::Char('稿'), N)));
        // A broken start is skipped; what follows still counts, also when it is shorter than the character
        // would have been.
        assert_eq!(all(b"\xe8a\xff", false), [k(KeyCode::Char('a'), N)]);
        assert_eq!(all(b"\xe8a", false), [k(KeyCode::Char('a'), N)]);
    }

    #[test]
    fn a_bracketed_paste_is_one_event_however_it_arrives() {
        let mut d = Decoder::default();
        d.feed(b"\x1b[200~line one\r\n");
        assert_eq!(d.next(true), None, "a paste waits for its end, idle or not");
        d.feed("草\x1b[201".as_bytes());
        assert_eq!(d.next(false), None);
        d.feed(b"~x");
        assert_eq!(d.next(false), Some(Event::Paste("line one\n草".to_owned())));
        assert_eq!(d.next(false), Some(k(KeyCode::Char('x'), N)));
        // The next paste is searched from its own start.
        d.feed(b"\x1b[200~z\x1b[201~");
        assert_eq!(d.next(false), Some(Event::Paste("z".to_owned())));
        let big = "y".repeat(5000);
        assert_eq!(
            all(format!("\x1b[200~{big}\x1b[201~").as_bytes(), false),
            [Event::Paste(big)]
        );
    }

    /// A lone ESC may be the Esc key and is settled soon; once a sequence has begun (`ESC [`, `ESC O`, a paste
    /// marker, a character in pieces) the rest is waited for longer, as a slow link may split it (M1T08R-20).
    #[test]
    fn pending_says_whether_a_lone_esc_or_a_begun_sequence_waits() {
        let pending = |bytes: &[u8]| {
            let mut d = Decoder::default();
            d.feed(bytes);
            assert_eq!(d.next(false), None, "{bytes:?}");
            d.pending()
        };
        assert_eq!(Decoder::default().pending(), Pending::Nothing);
        assert_eq!(pending(b"\x1b"), Pending::Esc);
        for begun in [
            &b"\x1b["[..],
            b"\x1bO",
            b"\x1b[1;",
            b"\x1b[20",
            b"\x1b[200~par",
            b"\x1b[[",
            b"\x1b[M !",
            "草".as_bytes().get(..2).unwrap_or_default(),
        ] {
            assert_eq!(pending(begun), Pending::Sequence, "{begun:?}");
        }
    }

    /// The Linux console's F1-F5 are `ESC [ [` and a letter (terminfo `linux` kf1-kf5): the letter is part of the
    /// key, not typed text (M1T08R-16).
    #[test]
    fn linux_console_function_keys_are_skipped_whole() {
        for f in b'A'..=b'E' {
            assert_eq!(
                all(&[0x1b, b'[', b'[', f, b'x'], false),
                [k(KeyCode::Char('x'), N)],
                "{}",
                char::from(f)
            );
        }
    }

    /// An X10 mouse report is `ESC [ M` and three raw bytes (button, column, row), which may be anything: none of
    /// them is typed text (M1T08R-17).
    #[test]
    fn an_x10_mouse_report_is_skipped_with_its_three_bytes() {
        assert_eq!(all(b"\x1b[M !!x", false), [k(KeyCode::Char('x'), N)]);
        assert_eq!(
            all(b"\x1b[M\xe0\xa1\xa1x", false),
            [k(KeyCode::Char('x'), N)]
        );
        assert_eq!(
            all(b"\x1b[M\x1b\x1b\x1bx", false),
            [k(KeyCode::Char('x'), N)]
        );
        // Parameters make it another sequence: an SGR report ends at `M` as before and is a mouse event (S3).
        assert_eq!(
            all(b"\x1b[<0;1;1Mx", false),
            [
                mouse(MouseEventKind::Down(MouseButton::Left), 0, 0, N),
                k(KeyCode::Char('x'), N)
            ]
        );
    }

    /// kitty sends some combinations as `CSI codepoint ; modifiers u` even in its legacy mode (Ctrl+Shift+R is
    /// `ESC [ 114 ; 6 u`); they decode as crossterm decodes them (M1T08R-23).
    #[test]
    fn csi_u_keys_decode_as_crossterm_does() {
        use ratatui::crossterm::event::KeyEventKind;
        let ctrl_shift = KeyModifiers::CONTROL | KeyModifiers::SHIFT;
        assert_eq!(
            all(
                b"\x1b[114;6u\x1b[99;5u\x1b[13u\x1b[9;2u\x1b[127;3u\x1b[27u",
                false
            ),
            [
                k(KeyCode::Char('r'), ctrl_shift),
                k(KeyCode::Char('c'), KeyModifiers::CONTROL),
                k(KeyCode::Enter, N),
                k(KeyCode::BackTab, KeyModifiers::SHIFT),
                k(KeyCode::Backspace, KeyModifiers::ALT),
                k(KeyCode::Esc, N),
            ]
        );
        // `KeyEvent` equality folds Shift into the letter's case, so codes, modifiers and kinds are compared as they
        // are.
        let raw: Vec<(KeyCode, KeyModifiers, KeyEventKind)> = all(
            b"\x1b[114;6u\x1b[114;6:2u\x1b[114;6:3u\x1b[97:65;2u\x1b[97;2u",
            false,
        )
        .into_iter()
        .filter_map(|e| match e {
            Event::Key(key) => Some((key.code, key.modifiers, key.kind)),
            _ => None,
        })
        .collect();
        let r = KeyCode::Char('r');
        assert_eq!(
            raw,
            [
                (r, ctrl_shift, KeyEventKind::Press),
                (r, ctrl_shift, KeyEventKind::Repeat),
                (r, ctrl_shift, KeyEventKind::Release),
                (KeyCode::Char('A'), N, KeyEventKind::Press),
                (KeyCode::Char('a'), KeyModifiers::SHIFT, KeyEventKind::Press),
            ]
        );
        // kitty's own functional keys (private use codepoints) are not keys the Workspace uses.
        assert_eq!(all(b"\x1b[57399ux", false), [k(KeyCode::Char('x'), N)]);
    }

    /// The event type after the modifiers (`:2` repeat, `:3` release) is a number on every CSI key, as in
    /// crossterm: a released key is not pressed again (M1T08R-28).
    #[test]
    fn the_event_type_of_any_csi_key_is_read_as_a_number() {
        use ratatui::crossterm::event::KeyEventKind::{Press, Release, Repeat};
        let raw: Vec<_> = all(
            b"\x1b[99;5:03u\x1b[3;1:3~\x1b[1;1:2A\x1b[1;5:3C\x1b[3;5~\x1b[1;3D",
            false,
        )
        .into_iter()
        .filter_map(|e| match e {
            Event::Key(key) => Some((key.code, key.modifiers, key.kind)),
            _ => None,
        })
        .collect();
        assert_eq!(
            raw,
            [
                (KeyCode::Char('c'), KeyModifiers::CONTROL, Release),
                (KeyCode::Delete, N, Release),
                (KeyCode::Up, N, Repeat),
                (KeyCode::Right, KeyModifiers::CONTROL, Release),
                (KeyCode::Delete, KeyModifiers::CONTROL, Press),
                (KeyCode::Left, KeyModifiers::ALT, Press),
            ]
        );
    }

    /// A modifier parameter that is no number (empty, or past 255) falls back as in crossterm: a plain press on CSI u
    /// and `~` keys whatever event type follows (M1T08R-35); on a cursor key the digit just before the final byte is
    /// the modifier, and without one there is no key; with no parameters a cursor key and BackTab are plain
    /// (M1T08R-36).
    #[test]
    fn an_unreadable_modifier_falls_back_as_in_crossterm() {
        use ratatui::crossterm::event::KeyEventKind::Press;
        let raw: Vec<_> = all(
            b"\x1b[97;256:3u\x1b[97;:3u\x1b[3;:3~\x1b[1;999:3A\x1b[1;256A\x1b[1;:3A\x1b[1;256:2B\x1b[2A\x1b[1;256:A\x1b[;A\x1b[A\x1b[Z\x1b[1;2Zx",
            false,
        )
        .into_iter()
        .filter_map(|e| match e {
            Event::Key(key) => Some((key.code, key.modifiers, key.kind)),
            _ => None,
        })
        .collect();
        let shift_ctrl = KeyModifiers::SHIFT | KeyModifiers::CONTROL;
        assert_eq!(
            raw,
            [
                (KeyCode::Char('a'), N, Press),
                (KeyCode::Char('a'), N, Press),
                (KeyCode::Delete, N, Press),
                (KeyCode::Up, KeyModifiers::ALT, Press),
                (KeyCode::Up, shift_ctrl, Press),
                (KeyCode::Up, KeyModifiers::ALT, Press),
                (KeyCode::Down, KeyModifiers::SHIFT, Press),
                (KeyCode::Up, KeyModifiers::SHIFT, Press),
                (KeyCode::Up, N, Press),
                (KeyCode::BackTab, KeyModifiers::SHIFT, Press),
                (KeyCode::Char('x'), N, Press),
            ]
        );
    }

    /// Parameters that start with anything but a digit (`;`, `?`, `<`, `=`, `>`, `+`, `:`, a space) make no key:
    /// crossterm's reader hands only those to its key parsers, and fails on `ESC [ ;` before the rest arrives
    /// (M1T08R-39, -40). The whole sequence is skipped, however the bytes arrive.
    #[test]
    fn a_csi_whose_parameters_start_otherwise_is_no_key() {
        let bytes = b"\x1b[+13ux\x1b[?1Dy\x1b[=5Az\x1b[>1;5C!\x1b[<0A.\x1b[;1D,\x1b[;5A-\x1b[;2H_\x1b[:1A/\x1b[ 1A#";
        let keys = [
            k(KeyCode::Char('x'), N),
            k(KeyCode::Char('y'), N),
            k(KeyCode::Char('z'), N),
            k(KeyCode::Char('!'), N),
            k(KeyCode::Char('.'), N),
            k(KeyCode::Char(','), N),
            k(KeyCode::Char('-'), N),
            k(KeyCode::Char('_'), N),
            k(KeyCode::Char('/'), N),
            k(KeyCode::Char('#'), N),
        ];
        assert_eq!(all(bytes, false), keys);
        let mut d = Decoder::default();
        let mut one_by_one = Vec::new();
        for b in bytes {
            d.feed(&[*b]);
            one_by_one.extend(std::iter::from_fn(|| d.next(false)));
        }
        assert_eq!(one_by_one, keys);
    }

    /// The modifier parameter carries Super, Hyper and Meta too (bits 8, 16, 32), as crossterm reads it (M1T08R-44).
    #[test]
    fn the_modifier_parameter_carries_every_bit_crossterm_reads() {
        let mods: Vec<KeyModifiers> = all(b"\x1b[1;9A\x1b[1;17A\x1b[1;33A\x1b[1;64A", false)
            .into_iter()
            .filter_map(|e| match e {
                Event::Key(key) => Some(key.modifiers),
                _ => None,
            })
            .collect();
        assert_eq!(
            mods,
            [
                KeyModifiers::SUPER,
                KeyModifiers::HYPER,
                KeyModifiers::META,
                KeyModifiers::all(),
            ]
        );
    }

    /// A CSI u whose codepoint is no Unicode scalar value is no key, whatever its alternate (M1T08R-29).
    #[test]
    fn an_invalid_csi_u_codepoint_is_no_key_even_with_an_alternate() {
        for bad in [
            &b"\x1b[55296:65;2ux"[..],
            b"\x1b[1114112:65;2ux",
            b"\x1b[4294967295:65;2ux",
            b"\x1b[99999999999:65;2ux",
            b"\x1b[55296ux",
        ] {
            assert_eq!(all(bad, false), [k(KeyCode::Char('x'), N)], "{bad:?}");
        }
    }

    /// Alt and a character arriving in pieces waits for its rest as the character alone does, past any idle wait
    /// (M1T08R-24).
    #[test]
    fn alt_and_a_character_in_pieces_waits_for_its_rest() {
        let mut d = Decoder::default();
        let bytes = "草".as_bytes();
        d.feed(&[0x1b, bytes[0], bytes[1]]);
        assert_eq!(d.next(true), None, "idle or not");
        assert_eq!(d.pending(), Pending::Sequence);
        d.feed(&bytes[2..]);
        assert_eq!(
            d.next(false),
            Some(k(KeyCode::Char('草'), KeyModifiers::ALT))
        );
    }

    /// A paste arriving in reads of 4 KiB is scanned once (M1T08R-18), keeping its time bound.
    /// REQ-015 refuses the 4 MiB body whole instead of accepting the old unbounded body.
    #[test]
    fn a_long_paste_in_pieces_is_scanned_once_and_refused_whole() {
        let body = "p".repeat(4 << 20);
        let mut d = Decoder::default();
        let started = std::time::Instant::now();
        d.feed(PASTE_START);
        for piece in body.as_bytes().chunks(4096) {
            d.feed(piece);
            assert_eq!(d.next(false), None);
        }
        d.feed(PASTE_END);
        let pasted = d.next(false);
        let took = started.elapsed();
        assert_eq!(pasted, None, "oversized body is refused whole");
        assert_eq!(d.take_paste_error(), Some(InputTooLarge));
        assert_eq!(d.pending(), Pending::Nothing);
        assert!(took < std::time::Duration::from_secs(3), "took {took:?}");
    }

    #[test]
    fn s1_refused_paste_preserves_the_same_read_key_after_a_split_end_marker() {
        let mut d = Decoder::default();
        d.feed(PASTE_START);
        for _ in 0..257 {
            d.feed(&[b'x'; 4096]);
            assert_eq!(d.next(false), None);
            assert_eq!(d.pending(), Pending::Sequence);
            assert!(d.paste_held().unwrap() <= crate::input_model::paste::HELD_LIMIT);
        }
        d.feed(b"\r/resume\r\x03\x1b[20");
        assert_eq!(
            d.next(true),
            None,
            "over-limit body stays paste, including control bytes"
        );
        d.feed(b"1~x");
        assert_eq!(d.next(false), None);
        assert_eq!(d.take_paste_error(), Some(InputTooLarge));
        assert_eq!(d.next(false), Some(k(KeyCode::Char('x'), N)));
        assert_eq!(d.next(false), None);
        assert_eq!(d.pending(), Pending::Nothing);
    }

    /// The keys the submit guard's timing table names are the ones this decoder gives for its writes, the loop
    /// waiting as it does: `ESC_WAIT` after a lone ESC, `SEQUENCE_WAIT` after a begun sequence, then settling.
    #[test]
    fn the_submit_guards_esc_enter_timings_decode_to_the_keys_its_table_names() {
        use crate::input_model::guard::{Key, TIMINGS};
        use std::time::Duration;
        fn settle(d: &mut Decoder, mut gap: Duration, events: &mut Vec<Event>) {
            for _ in 0..4 {
                let limit = match d.pending() {
                    Pending::Nothing => return,
                    Pending::Esc => super::super::ESC_WAIT,
                    Pending::Sequence => super::super::SEQUENCE_WAIT,
                };
                if gap < limit {
                    return;
                }
                gap -= limit;
                events.extend(std::iter::from_fn(|| d.next(true)));
            }
        }
        for t in TIMINGS {
            let mut d = Decoder::default();
            let mut events = Vec::new();
            for (i, (ms, bytes)) in t.writes.iter().enumerate() {
                if i > 0 {
                    settle(&mut d, Duration::from_millis(*ms), &mut events);
                }
                d.feed(bytes);
                events.extend(std::iter::from_fn(|| d.next(false)));
            }
            settle(&mut d, Duration::MAX, &mut events);
            let keys: Vec<Key> = events
                .iter()
                .map(|e| match e {
                    Event::Key(k) if k.code == KeyCode::Esc && k.modifiers == N => Key::Esc,
                    Event::Key(k) if k.code == KeyCode::Enter && k.modifiers == N => Key::Enter,
                    Event::Key(k)
                        if k.code == KeyCode::Enter && k.modifiers == KeyModifiers::ALT =>
                    {
                        Key::AltEnter
                    }
                    Event::Key(k)
                        if k.code == KeyCode::Enter && k.modifiers == KeyModifiers::SHIFT =>
                    {
                        Key::ShiftEnter
                    }
                    other => panic!("{}: {other:?} is no key of the table", t.name),
                })
                .collect();
            assert_eq!(keys, t.keys, "{}", t.name);
        }
    }

    #[test]
    fn a_burst_larger_than_any_read_is_decoded_in_full() {
        let burst = "x".repeat(5000) + "\r";
        let events = all(burst.as_bytes(), false);
        assert_eq!(events.len(), 5001);
        assert_eq!(events[5000], k(KeyCode::Enter, N));
    }

    fn mouse(kind: MouseEventKind, column: u16, row: u16, modifiers: KeyModifiers) -> Event {
        Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers,
        })
    }

    fn chars(text: &str) -> Vec<Event> {
        text.chars().map(char_key).collect()
    }

    /// CR-028 section 4: SGR 1006 `ESC [ < b ; x ; y M|m` is parsed by this decoder; the 1-based coordinates may
    /// exceed 223 (X10's limit), and button, drag, wheel and modifier bits are read as crossterm reads them.
    #[test]
    fn s3_sgr_reports_decode_to_mouse_events_with_large_coordinates() {
        use MouseButton::{Left, Middle, Right};
        let (shift, alt, ctrl) = (
            KeyModifiers::SHIFT,
            KeyModifiers::ALT,
            KeyModifiers::CONTROL,
        );
        let cases: [(&[u8], Event); 12] = [
            (
                b"\x1b[<0;300;10M",
                mouse(MouseEventKind::Down(Left), 299, 9, N),
            ),
            (
                b"\x1b[<0;300;10m",
                mouse(MouseEventKind::Up(Left), 299, 9, N),
            ),
            (
                b"\x1b[<1;224;300M",
                mouse(MouseEventKind::Down(Middle), 223, 299, N),
            ),
            (b"\x1b[<2;1;1M", mouse(MouseEventKind::Down(Right), 0, 0, N)),
            (
                b"\x1b[<32;300;2M",
                mouse(MouseEventKind::Drag(Left), 299, 1, N),
            ),
            (b"\x1b[<35;7;8M", mouse(MouseEventKind::Moved, 6, 7, N)),
            (b"\x1b[<64;5;6M", mouse(MouseEventKind::ScrollUp, 4, 5, N)),
            (b"\x1b[<65;5;6M", mouse(MouseEventKind::ScrollDown, 4, 5, N)),
            (b"\x1b[<66;5;6M", mouse(MouseEventKind::ScrollLeft, 4, 5, N)),
            (
                b"\x1b[<67;5;6M",
                mouse(MouseEventKind::ScrollRight, 4, 5, N),
            ),
            (
                b"\x1b[<28;1;1M",
                mouse(MouseEventKind::Down(Left), 0, 0, shift | alt | ctrl),
            ),
            (
                b"\x1b[<0;65536;1M",
                mouse(MouseEventKind::Down(Left), 65535, 0, N),
            ),
        ];
        for (bytes, want) in cases {
            assert_eq!(all(bytes, false), [want], "{bytes:?}");
        }
    }

    /// The byte after a complete report is the next key: Enter and a UTF-8 character are not swallowed, also when
    /// the report arrives in pieces.
    #[test]
    fn s3_a_key_right_after_an_sgr_report_is_not_swallowed() {
        let down = mouse(MouseEventKind::Down(MouseButton::Left), 299, 9, N);
        assert_eq!(
            all(b"\x1b[<0;300;10M\r", false),
            [down.clone(), k(KeyCode::Enter, N)]
        );
        assert_eq!(
            all("\x1b[<0;300;10M中".as_bytes(), false),
            [down.clone(), k(KeyCode::Char('中'), N)]
        );
        let mut d = Decoder::default();
        d.feed(b"\x1b[<0;30");
        assert_eq!(d.next(false), None);
        d.feed(b"0;10M\r");
        assert_eq!(d.next(false), Some(down));
        assert_eq!(d.next(false), Some(k(KeyCode::Enter, N)));
        assert_eq!(d.next(false), None);
    }

    /// An Enter or a UTF-8 start byte cannot be part of an SGR report: it ends the truncated report at once and is
    /// decoded as itself; the key after it is decoded too.
    #[test]
    fn s3_a_truncated_sgr_ends_at_enter_or_a_utf8_start_byte_which_is_decoded() {
        for (bytes, want) in [
            (
                &b"\x1b[<0;300;\rx"[..],
                vec![k(KeyCode::Enter, N), k(KeyCode::Char('x'), N)],
            ),
            (
                b"\x1b[<0;300\r\r",
                vec![k(KeyCode::Enter, N), k(KeyCode::Enter, N)],
            ),
            ("\x1b[<0;300;中x".as_bytes(), chars("中x")),
            ("\x1b[<中".as_bytes(), chars("中")),
        ] {
            assert_eq!(all(bytes, false), want, "{bytes:?}");
        }
        // Split: the truncated part waits, the terminating byte arrives later and is still a key.
        let mut d = Decoder::default();
        d.feed(b"\x1b[<0;300;");
        assert_eq!(d.next(false), None);
        d.feed("中".as_bytes());
        assert_eq!(d.next(false), Some(k(KeyCode::Char('中'), N)));
    }

    /// Reports that are not three decimal fields with coordinates of at least 1, or that end in another final
    /// byte, are dropped whole; what follows is decoded.
    #[test]
    fn s3_malformed_sgr_reports_are_dropped_whole() {
        for bytes in [
            &b"\x1b[<0;1Mx"[..],
            b"\x1b[<0;1;1;1Mx",
            b"\x1b[<0;0;5Mx",
            b"\x1b[<0;5;0mx",
            b"\x1b[<;1;1Mx",
            b"\x1b[<0;1;1Zx",
            b"\x1b[<0:1;1;1Mx",
            b"\x1b[<0;65537;1Mx",
            b"\x1b[<99999999999999999999;1;1Mx",
            b"\x1b[<128;1;1Mx",
        ] {
            assert_eq!(all(bytes, false), [k(KeyCode::Char('x'), N)], "{bytes:?}");
        }
    }

    /// CR-028 section 4: an unfinished sequence holds at most 64 bytes. At 64 bytes without a final byte it is
    /// dropped, and the bytes after it are decoded as keys: no unbounded swallowing.
    #[test]
    fn s3_an_unterminated_sequence_is_dropped_at_64_bytes() {
        let exact = format!("\x1b[<{};1;1M", "0".repeat(56));
        assert_eq!(exact.len(), 64);
        assert_eq!(
            all(exact.as_bytes(), false),
            [mouse(MouseEventKind::Down(MouseButton::Left), 0, 0, N)]
        );
        let over = format!("\x1b[<{};1;1Mx", "0".repeat(57));
        assert_eq!(all(over.as_bytes(), false), chars("Mx"));
        let mut d = Decoder::default();
        d.feed(format!("\x1b[<{}", "1".repeat(200)).as_bytes());
        let mut events = Vec::new();
        while let Some(event) = d.next(false) {
            events.push(event);
        }
        assert_eq!(events, chars(&"1".repeat(200 - 61)));
        d.feed(b"\r");
        assert_eq!(d.next(false), Some(k(KeyCode::Enter, N)));
        // Fed byte by byte, the decoder never holds more than 64 bytes of one sequence.
        let mut d = Decoder::default();
        let mut held = 0;
        let mut typed = 0;
        for b in format!("\x1b[<{}", ";".repeat(300)).bytes() {
            d.feed(&[b]);
            while let Some(event) = d.next(false) {
                assert_eq!(event, k(KeyCode::Char(';'), N));
                typed += 1;
            }
            held = held.max(d.buf.len());
        }
        assert!(held <= 64, "{held}");
        assert!(typed > 0);
    }

    /// CR-028 section 4: an unfinished sequence lasts at most 500 ms from when it began. A trickle of parameter
    /// bytes does not keep it open: bytes arriving after its deadline are decoded on their own.
    #[test]
    fn s3_a_stale_unfinished_sequence_does_not_absorb_later_bytes() {
        let mut d = Decoder::default();
        d.feed(b"\x1b[<0;3");
        assert_eq!(d.next(false), None);
        let deadline = d.deadline().expect("an unfinished sequence has a deadline");
        // CR-028 §4, independent of the decoder's own constant and of scheduler delay.
        let limit = Duration::from_millis(500);
        assert_eq!(deadline, d.since.expect("sequence start") + limit);
        assert_eq!(d.pending(), Pending::Sequence);
        d.age(limit);
        d.feed(b"00;5Mx");
        let mut events = Vec::new();
        while let Some(event) = d.next(false) {
            events.push(event);
        }
        assert_eq!(events, chars("00;5Mx"));
        assert_eq!(d.deadline(), None);
        // Within the limit the same pieces are one report.
        let mut d = Decoder::default();
        d.feed(b"\x1b[<0;3");
        assert_eq!(d.next(false), None);
        d.feed(b"00;5Mx");
        assert_eq!(
            [d.next(false), d.next(false)],
            [
                Some(mouse(MouseEventKind::Down(MouseButton::Left), 299, 4, N)),
                Some(k(KeyCode::Char('x'), N))
            ]
        );
    }

    /// T07S3-103: one decoder ages a first sequence, completes it, then begins a second one: the second gets its own
    /// 500 ms, counted from when it began, not what is left of the first's.
    #[test]
    fn s3_fix1_a_second_sequence_gets_its_own_deadline() {
        let mut d = Decoder::default();
        d.feed(b"\x1b[<0;1;1");
        assert_eq!(d.next(false), None);
        d.age(Duration::from_millis(400));
        let first = d.deadline().expect("the first sequence has a deadline");
        let begun = Instant::now();
        assert!(
            first <= begun + Duration::from_millis(100),
            "the first was aged"
        );
        d.feed(b"M\x1b[<0;2");
        assert_eq!(
            d.next(false),
            Some(mouse(MouseEventKind::Down(MouseButton::Left), 0, 0, N))
        );
        assert_eq!(d.next(false), None);
        let second = d.deadline().expect("the second sequence has a deadline");
        assert!(
            second >= begun + SEQUENCE_LIMIT,
            "the second sequence inherited the first's clock: {:?} short of 500 ms",
            (begun + SEQUENCE_LIMIT).saturating_duration_since(second)
        );
        assert!(super::super::input_wait(&d) > Duration::from_millis(400));
        // Its own deadline holds: aged past it, the rest is typed, not joined.
        d.age(SEQUENCE_LIMIT);
        d.feed(b";2Mx");
        assert_eq!(
            std::iter::from_fn(|| d.next(false)).collect::<Vec<_>>(),
            chars(";2Mx")
        );
    }

    /// T07S3-101: the clock of an unfinished escape sequence starts when the front becomes `ESC [` (or `ESC O`), two
    /// bytes, not at a third byte. A report split right after `ESC [` forms no event once 500 ms have passed since
    /// then; what comes after is decoded as keys.
    #[test]
    fn s3_fix1_a_report_split_right_after_esc_bracket_forms_no_event_after_its_deadline() {
        let mut d = Decoder::default();
        d.feed(b"\x1b[");
        assert_eq!(d.next(false), None);
        let deadline = d.deadline().expect("ESC [ alone starts the clock");
        assert!(deadline <= Instant::now() + SEQUENCE_LIMIT);
        // More of the same sequence within the limit keeps its first clock.
        d.feed(b"<0;3");
        assert_eq!(d.next(false), None);
        assert_eq!(d.deadline(), Some(deadline));
        d.age(SEQUENCE_LIMIT);
        d.feed(b"00;5Mx");
        let events: Vec<Event> = std::iter::from_fn(|| d.next(false)).collect();
        assert!(
            !events.iter().any(|e| matches!(e, Event::Mouse(_))),
            "{events:?}"
        );
        assert_eq!(events, chars("00;5Mx"));
        // Split after `ESC [` itself: past the deadline the bytes are keys, and `ESC [` is settled as an idle wait
        // at its deadline settles it (ESC and one byte: Alt with that key; ADR-014 decision 1).
        let mut d = Decoder::default();
        d.feed(b"\x1b[");
        assert_eq!(d.next(false), None);
        d.age(SEQUENCE_LIMIT);
        d.feed(b"<0;300;5Mx");
        let mut want = vec![k(KeyCode::Char('['), KeyModifiers::ALT)];
        want.extend(chars("<0;300;5Mx"));
        assert_eq!(
            std::iter::from_fn(|| d.next(false)).collect::<Vec<_>>(),
            want
        );
        assert_eq!(d.deadline(), None);
        assert_eq!(d.pending(), Pending::Nothing);
    }

    /// T07S3-101: wake-ups that bring no byte (a signal stream: every SIGWINCH of a window being resized ends the
    /// loop's poll) neither restart nor extend the clock of `ESC [` or `ESC O`; the loop's wait shrinks to the
    /// deadline, and a key typed after it is decoded, not swallowed as the sequence's final byte.
    #[test]
    fn s3_fix1_wake_ups_never_restart_the_clock_and_a_later_key_is_not_swallowed() {
        for (start, settled) in [
            (
                &b"\x1b["[..],
                Some(k(KeyCode::Char('['), KeyModifiers::ALT)),
            ),
            (
                b"\x1bO",
                Some(k(
                    KeyCode::Char('O'),
                    KeyModifiers::ALT | KeyModifiers::SHIFT,
                )),
            ),
            // Three bytes or more are dropped whole.
            (b"\x1b[<0;3", None),
        ] {
            let mut d = Decoder::default();
            d.feed(start);
            assert_eq!(d.next(false), None);
            let deadline = d.deadline().expect("an unfinished sequence has a deadline");
            for _ in 0..10 {
                d.age(Duration::from_millis(40));
                // The loop wakes (a signal), finds nothing to read, and asks how long to wait now.
                assert_eq!(d.pending(), Pending::Sequence);
                assert_eq!(d.next(false), None, "{start:?}");
                let left = super::super::input_wait(&d);
                assert!(
                    left <= SEQUENCE_LIMIT - Duration::from_millis(40),
                    "{start:?}: the wait restarted at {left:?}"
                );
            }
            assert_eq!(
                d.deadline(),
                Some(deadline - Duration::from_millis(400)),
                "{start:?}: only the test's aging moved the clock"
            );
            d.age(Duration::from_millis(100));
            assert_eq!(super::super::input_wait(&d), Duration::ZERO, "{start:?}");
            // Idle at the deadline (poll timed out): settled as before.
            let mut idle = Decoder {
                buf: d.buf.clone(),
                since: d.since,
                ..Decoder::default()
            };
            let at_deadline: Vec<Event> = std::iter::from_fn(|| idle.next(true)).collect();
            idle.feed(b"a");
            let after: Vec<Event> = std::iter::from_fn(|| idle.next(false)).collect();
            assert_eq!(after, [k(KeyCode::Char('a'), N)], "{start:?}");
            // A key read after the deadline (the wait ended by a signal, then poll(0) found it): the same keys.
            d.feed(b"a");
            let got: Vec<Event> = std::iter::from_fn(|| d.next(false)).collect();
            let mut want = at_deadline.clone();
            want.push(k(KeyCode::Char('a'), N));
            assert_eq!(got, want, "{start:?}");
            assert_eq!(at_deadline, Vec::from_iter(settled), "{start:?}");
        }
    }

    /// T07S3-200, a documented limitation (ADR-014 S3 item 3, lead ruling on T07S3B-R-209): the deadline is judged
    /// when bytes are read; the kernel gives no arrival time for terminal bytes. A report's rest that came in time
    /// but is read only after the deadline, because the loop was busy (a slow draw), is read after it: the report is
    /// dropped first and the rest is typed as text, as if typed alone; no key is swallowed.
    #[test]
    fn s3b_200_a_rest_read_after_a_busy_500ms_is_typed_not_swallowed() {
        let rest = b"00;5Mx";
        let mut alone = Decoder::default();
        alone.feed(rest);
        let typed: Vec<Event> = std::iter::from_fn(|| alone.next(false)).collect();
        assert_eq!(typed.len(), rest.len());
        let mut d = Decoder::default();
        d.feed(b"\x1b[<0;3");
        assert_eq!(d.next(false), None);
        slow_draw_wake(&mut d, SEQUENCE_LIMIT, true);
        d.feed(rest);
        let events: Vec<_> = std::iter::from_fn(|| d.next(false)).collect();
        assert_eq!(events, typed, "the report is dropped, its rest typed");
    }

    /// T07S3B-R-209: a SIGWINCH stream with slow draws and nothing typed. Every wake-up spends 200 ms
    /// drawing and finds no byte queued: the sequence expires 500 ms after `ESC [` was seen, by the wall
    /// clock.
    #[test]
    fn s3b_fix1_209_slow_draws_with_nothing_queued_keep_the_wall_clock_bound() {
        let mut d = Decoder::default();
        d.feed(b"\x1b[<0;3");
        assert_eq!(d.next(false), None);
        for _ in 0..5 {
            slow_draw_wake(&mut d, Duration::from_millis(200), false);
        }
        let deadline = d.deadline().unwrap();
        assert!(
            deadline <= Instant::now(),
            "1 s after ESC [ the sequence is still open for {:?}",
            deadline.saturating_duration_since(Instant::now())
        );
        assert_eq!(super::super::input_wait(&d), Duration::ZERO);
        assert_eq!(d.next(true), None, "the unfinished report is dropped whole");
        d.feed(b"a");
        assert_eq!(d.next(false), Some(k(KeyCode::Char('a'), N)));
    }

    /// T07S3B-R-209: slow draws with input queued keep no sequence open past its 500 ms, and the next
    /// sequence is timed from its own `ESC [`, not from the dropped one's.
    #[test]
    fn s3b_fix1_209_after_slow_draws_the_next_sequence_has_its_own_500ms() {
        let mut d = Decoder::default();
        d.feed(b"\x1b[<0;3");
        assert_eq!(d.next(false), None);
        for _ in 0..3 {
            slow_draw_wake(&mut d, Duration::from_millis(200), true);
        }
        let deadline = d.deadline().unwrap();
        assert!(
            deadline <= Instant::now(),
            "600 ms after ESC [ the sequence is still open for {:?}",
            deadline.saturating_duration_since(Instant::now())
        );
        assert_eq!(d.next(true), None, "the unfinished report is dropped whole");
        d.feed(b"\x1b[<0;3");
        assert_eq!(d.next(false), None);
        let left = d
            .deadline()
            .unwrap()
            .saturating_duration_since(Instant::now());
        assert!(
            left > SEQUENCE_LIMIT - Duration::from_millis(100),
            "the new sequence is timed from its own ESC [: {left:?} left"
        );
        for _ in 0..3 {
            slow_draw_wake(&mut d, Duration::from_millis(200), true);
        }
        assert!(d.deadline().unwrap() <= Instant::now());
    }

    /// One wake-up of the event loop during a SIGWINCH stream: the loop's own step before its wait (`tui.rs`
    /// `paint_then_wait`, which `event_loop` waits through, T07S3B-R-350), with a redraw that takes `busy` of
    /// wall-clock time and a terminal that has typed bytes `queued` when the redraw ends (poll then reports input
    /// at once) or none (the next SIGWINCH interrupts the wait). Returns how long the step asked poll to wait.
    fn slow_draw_wake(d: &mut Decoder, busy: Duration, queued: bool) -> Duration {
        let mut asked = None;
        let woke = super::super::paint_then_wait(
            d,
            || {
                std::thread::sleep(busy);
                Ok(())
            },
            |timeout| {
                asked = Some(timeout);
                Ok(if queued {
                    super::super::Wait::Input
                } else {
                    super::super::Wait::Interrupted
                })
            },
        );
        if let Err(e) = woke {
            panic!("the step's draw and wait failed: {e}");
        }
        asked.expect("the step waits")
    }

    /// T07S3B-R-209, fix 2 (lead ruling): CR-028 section 4 bounds an unfinished `ESC [` / `ESC O` sequence at
    /// 500 ms of wall-clock time from its first two bytes, whatever the draws take. A SIGWINCH stream redraws for
    /// 200 ms at every wake-up while typed bytes are queued, through the loop's own step before its wait
    /// (`paint_then_wait`, T07S3B-R-350): at no wake-up does the loop wait past 500 ms after
    /// `ESC [` / `ESC O`, 600 ms after them the sequence has expired, and the bytes read then are decoded after it
    /// is settled, as if typed alone, never joined to it.
    #[test]
    fn s3b_fix2_209_a_truncated_sequence_never_outlives_500ms_of_wall_clock() {
        let busy = Duration::from_millis(200);
        let rest = b"5Ma";
        let mut alone = Decoder::default();
        alone.feed(rest);
        let typed: Vec<Event> = std::iter::from_fn(|| alone.next(false)).collect();
        assert_eq!(typed.len(), rest.len());
        for (start, settled) in [
            (&b"\x1b[<0;3"[..], None),
            (b"\x1b[1;", None),
            (b"\x1b[", Some(k(KeyCode::Char('['), KeyModifiers::ALT))),
            (
                b"\x1bO",
                Some(k(
                    KeyCode::Char('O'),
                    KeyModifiers::ALT | KeyModifiers::SHIFT,
                )),
            ),
        ] {
            let mut d = Decoder::default();
            d.feed(start);
            assert_eq!(d.next(false), None, "{start:?}");
            let mut elapsed = Duration::ZERO;
            for _ in 0..3 {
                let wait = slow_draw_wake(&mut d, busy, true);
                elapsed += busy;
                assert!(
                    wait <= SEQUENCE_LIMIT.saturating_sub(elapsed),
                    "{start:?}: {elapsed:?} after it the loop still waits {wait:?}"
                );
            }
            let left = d
                .deadline()
                .expect("still unfinished")
                .saturating_duration_since(Instant::now());
            assert_eq!(
                left,
                Duration::ZERO,
                "{start:?}: {elapsed:?} after it the sequence is still open for {left:?}"
            );
            d.feed(rest);
            let got: Vec<Event> = std::iter::from_fn(|| d.next(false)).collect();
            let mut want = Vec::from_iter(settled);
            want.extend(typed.iter().cloned());
            assert_eq!(got, want, "{start:?}");
        }
    }

    /// T07S3-201: a lone ESC is waited for 30 ms, not the 500 ms sequence budget.
    #[test]
    fn s3b_201_a_lone_esc_waits_30ms() {
        let mut d = Decoder::default();
        d.feed(b"\x1b");
        assert_eq!(d.pending(), Pending::Esc);
        assert_eq!(super::super::input_wait(&d), Duration::from_millis(30));
    }

    /// T07S3-202: ESC after a truncated report is handed back. ESC then `x` is Alt+x.
    #[test]
    fn s3b_202_esc_after_a_truncated_report_is_not_swallowed() {
        assert_eq!(
            all(b"\x1b[<0;300;\x1bx", false),
            [k(KeyCode::Char('x'), KeyModifiers::ALT)]
        );
        let mut d = Decoder::default();
        d.feed(b"\x1b[<0;300;\x1b");
        assert_eq!(d.next(false), None);
        assert_eq!(d.next(true), Some(k(KeyCode::Esc, N)));
    }

    /// T07S3-204: an SS3 third byte outside 0x40–0x7E is not swallowed.
    #[test]
    fn s3b_204_ss3_hands_back_enter_and_a_utf8_lead() {
        assert_eq!(
            all(b"\x1bO\rx", false),
            [k(KeyCode::Enter, N), k(KeyCode::Char('x'), N)]
        );
        assert_eq!(all("\x1bO中".as_bytes(), false), chars("中"));
        // An unknown final in the ECMA-48 range is still consumed with the sequence.
        assert_eq!(all(b"\x1bOxy", false), [k(KeyCode::Char('y'), N)]);
    }
}

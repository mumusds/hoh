//! TEST-016-01 whole-stream rule (ADR-041 decision 80). Test code only.
//!
//! Walks one raw PTY byte stream. A colour-selecting SGR or a mouse-enable sequence fails the
//! whole stream; a later reset does not cancel an earlier violation. Registered from `tui_pty`
//! (this module also compiles inside `tui_matrix`, which does not run the wrappers).

use super::R;
use super::evidence::{self, assert, assert_eq};

/// One forbidden sequence. `params` is the CSI parameter bytes only, never an environment value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Violation {
    pub kind: &'static str,
    pub params: String,
}

impl std::fmt::Display for Violation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.kind, self.params)
    }
}

/// `Ok` when `bytes` has no colour-selecting SGR and no mouse enable.
pub(crate) fn check(bytes: &[u8]) -> Result<(), Violation> {
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            i = finish_csi(bytes, i + 2)?;
        } else if bytes[i] == 0x9b {
            i = finish_csi(bytes, i + 1)?;
        } else if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b']' {
            i = skip_osc(bytes, i + 2);
        } else {
            i += 1;
        }
    }
    Ok(())
}

/// The same check as [`check`], as the harness `R`. A client that drew anything wrote bytes: an empty stream says that
/// the output was not read, so it is refused, not passed (T08AU-L-003).
pub(crate) fn require(bytes: &[u8]) -> R {
    if bytes.is_empty() {
        return Err("stream: the byte stream is empty, nothing was checked".into());
    }
    check(bytes).map_err(|violation| format!("stream: {violation}").into())
}

#[test]
fn t08au_l003_require_refuses_an_empty_stream() -> R {
    let refused = require(b"").expect_err("an empty stream is refused");
    assert!(
        refused.to_string().contains("the byte stream is empty"),
        "{refused}"
    );
    require(b"x")
}

fn finish_csi(bytes: &[u8], start: usize) -> Result<usize, Violation> {
    let mut i = start;
    while i < bytes.len() && (0x20..0x40).contains(&bytes[i]) {
        i += 1;
    }
    if i >= bytes.len() || !(0x40..=0x7e).contains(&bytes[i]) {
        // Incomplete at EOF, or aborted: not a colour select.
        return Ok(i);
    }
    let final_byte = bytes[i];
    let mut param_end = i - start;
    let params = &bytes[start..i];
    while param_end > 0 && (0x20..0x30).contains(&params[param_end - 1]) {
        param_end -= 1;
    }
    let params = &params[..param_end];
    let next = i + 1;
    if final_byte == b'm' {
        refuse_sgr(params)?;
    } else if final_byte == b'h' {
        refuse_mouse_enable(params)?;
    }
    Ok(next)
}

fn refuse_sgr(params: &[u8]) -> Result<(), Violation> {
    if params.is_empty() {
        return Ok(());
    }
    let mut token_start = 0;
    let mut at = 0;
    while at <= params.len() {
        if at == params.len() || params[at] == b';' || params[at] == b':' {
            let token = &params[token_start..at];
            if !token.is_empty()
                && (!token.iter().all(|byte| byte.is_ascii_digit()) || colour_number(token))
            {
                return Err(Violation {
                    kind: "colour-selecting SGR",
                    params: String::from_utf8_lossy(params).into_owned(),
                });
            }
            token_start = at + 1;
        }
        at += 1;
    }
    Ok(())
}

fn colour_number(token: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(token) else {
        return true;
    };
    let Ok(number) = text.parse::<u16>() else {
        return true;
    };
    (30..=38).contains(&number)
        || (40..=48).contains(&number)
        || number == 58
        || (90..=97).contains(&number)
        || (100..=107).contains(&number)
}

fn refuse_mouse_enable(params: &[u8]) -> Result<(), Violation> {
    let text = String::from_utf8_lossy(params);
    for token in text.split([';', ':']) {
        let number = token.trim_start_matches('?');
        if matches!(number, "1000" | "1002" | "1003" | "1005" | "1006" | "1015") {
            return Err(Violation {
                kind: "mouse enable",
                params: text.into_owned(),
            });
        }
    }
    Ok(())
}

fn skip_osc(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        if bytes[i] == 0x07 || bytes[i] == 0x9c {
            return i + 1;
        }
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
            return i + 2;
        }
        i += 1;
    }
    i
}

fn csi(final_byte: u8, params: &str) -> Vec<u8> {
    let mut bytes = vec![0x1b, b'['];
    bytes.extend(params.as_bytes());
    bytes.push(final_byte);
    bytes
}

fn assert_refused(bytes: &[u8]) {
    evidence::bytes_action("a stream", bytes);
    assert!(check(bytes).is_err(), "expected a refusal, got Ok");
}

fn assert_allowed(bytes: &[u8]) {
    evidence::bytes_action("a stream", bytes);
    let refused = check(bytes).err().map(|violation| violation.to_string());
    assert_eq!(refused, None, "allowed sequence refused");
}

pub(crate) fn test_016_01_stream_refuses_sgr_38_5_6_semicolon() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "stream-rule",
        "refuses_sgr_38_5_6_semicolon",
        "fixture",
    );
    assert_refused(&csi(b'm', "38;5;6"));
    Ok(case.done()?)
}

pub(crate) fn test_016_01_stream_refuses_sgr_38_5_6_colon() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "stream-rule",
        "refuses_sgr_38_5_6_colon",
        "fixture",
    );
    assert_refused(&csi(b'm', "38:5:6"));
    Ok(case.done()?)
}

pub(crate) fn test_016_01_stream_refuses_sgr_90() -> R {
    let case = evidence::case("TEST-016-01", "stream-rule", "refuses_sgr_90", "fixture");
    assert_refused(&csi(b'm', "90"));
    Ok(case.done()?)
}

pub(crate) fn test_016_01_stream_refuses_sgr_100() -> R {
    let case = evidence::case("TEST-016-01", "stream-rule", "refuses_sgr_100", "fixture");
    assert_refused(&csi(b'm', "100"));
    Ok(case.done()?)
}

pub(crate) fn test_016_01_stream_refuses_select_then_reset() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "stream-rule",
        "refuses_select_then_reset",
        "fixture",
    );
    let mut bytes = csi(b'm', "31");
    bytes.extend(csi(b'm', "0"));
    assert_refused(&bytes);
    let mut empty_reset = csi(b'm', "38;5;6");
    empty_reset.extend(csi(b'm', ""));
    assert_refused(&empty_reset);
    Ok(case.done()?)
}

pub(crate) fn test_016_01_stream_refuses_every_other_colour_sgr_and_mouse_enable() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "stream-rule",
        "refuses_every_other_colour_sgr_and_mouse_enable",
        "fixture",
    );
    for number in 0u16..=107 {
        let colour = (30..=38).contains(&number)
            || (40..=48).contains(&number)
            || number == 58
            || (90..=97).contains(&number)
            || (100..=107).contains(&number);
        let bytes = csi(b'm', &number.to_string());
        if colour {
            assert_refused(&bytes);
        } else {
            assert_allowed(&bytes);
        }
    }
    for params in [
        "38;5;6",
        "38:5:6",
        "48;2;1;2;3",
        "48:2:1:2:3",
        "58;2;9;9;9",
        "58:2:9:9:9",
        "1;31",
        "0;90",
    ] {
        assert_refused(&csi(b'm', params));
    }
    let mut eight_bit = vec![0x9b];
    eight_bit.extend(b"38;5;6m");
    assert_refused(&eight_bit);
    for mode in ["1000", "1002", "1003", "1005", "1006", "1015"] {
        assert_refused(&csi(b'h', &format!("?{mode}")));
    }
    assert_refused(&csi(b'h', "?1000;1002"));
    let mut enable_then_disable = csi(b'h', "?1000");
    enable_then_disable.extend(csi(b'l', "?1000"));
    assert_refused(&enable_then_disable);
    Ok(case.done()?)
}

pub(crate) fn test_016_01_stream_allows_reset_noncolour_mouse_disable_and_osc() -> R {
    let case = evidence::case(
        "TEST-016-01",
        "stream-rule",
        "allows_reset_noncolour_mouse_disable_and_osc",
        "fixture",
    );
    for params in [
        "", "0", "39", "49", "59", "1", "22", "7", "27", "1;22", "7;27", "0;1;22",
    ] {
        assert_allowed(&csi(b'm', params));
    }
    for mode in [
        "1000", "1002", "1003", "1005", "1006", "1015", "25", "2004", "1049",
    ] {
        assert_allowed(&csi(b'l', &format!("?{mode}")));
    }
    assert_allowed(&csi(b'h', "?25"));
    assert_allowed(&csi(b'h', "?2004"));
    let mut startup = Vec::new();
    for mode in ["1000", "1002", "1003", "1006", "2004"] {
        startup.extend(csi(b'l', &format!("?{mode}")));
    }
    startup.extend(csi(b'h', "?25"));
    startup.extend(csi(b'h', "?1049"));
    startup.extend(csi(b'h', "?2004"));
    for params in ["", "0", "1", "22", "7", "27"] {
        startup.extend(csi(b'm', params));
    }
    assert_allowed(&startup);
    let mut osc = b"\x1b]0;38;5;6\x07".to_vec();
    osc.extend(b"\x1b]0;90\x1b\\");
    osc.extend(csi(b'm', "0"));
    assert_allowed(&osc);
    assert_allowed(b"\x1b[31");
    assert_allowed(b"\x1b[?1000");
    Ok(case.done()?)
}

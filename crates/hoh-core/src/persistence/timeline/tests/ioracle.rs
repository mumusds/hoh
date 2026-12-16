//! CR-065 (IAUD-005): a public summary cut at its bound of N bytes (512; 128 for an unknown kind) ends with `…`
//! (U+2026, 3 bytes) inside the bound; one within the bound is unchanged. Every expected length is worked out by hand,
//! never by calling product code.
use super::*;

/// The summary a `public.message` with `text` gives.
fn shown(text: &str) -> String {
    public_summary("public.message", &json!({"text": text}))
}

#[test]
fn ioracle_a_600_byte_summary_is_509_characters_and_a_mark() {
    // One byte each: 512 - 3 = 509 "q" fit before the mark, the other 600 - 509 = 91 are "z".
    let text = format!("{}{}", "q".repeat(509), "z".repeat(91));
    assert_eq!(shown(&text), format!("{}…", "q".repeat(509)));
}

#[test]
fn ioracle_a_summary_of_300_chinese_characters_is_169_and_a_mark() {
    // Three bytes each: 169 x 3 = 507 fit in 512 - 3 = 509, 170 x 3 = 510 do not; the other 300 - 169 = 131 are "尾".
    let text = format!("{}{}", "汉".repeat(169), "尾".repeat(131));
    assert_eq!(shown(&text), format!("{}…", "汉".repeat(169)));
}

#[test]
fn ioracle_a_summary_one_byte_over_the_bound_is_cut_and_marked() {
    // 513 = 509 "q" that stay before the 3-byte mark + 4 "z" that go.
    let text = format!("{}{}", "q".repeat(509), "z".repeat(4));
    assert_eq!(shown(&text), format!("{}…", "q".repeat(509)));
}

#[test]
fn ioracle_a_summary_within_the_bound_is_unchanged() {
    // 512 = 511 "q" + 1 "e", the bound itself.
    let full = format!("{}e", "q".repeat(511));
    assert_eq!(shown(&full), full);
    // 512 = 509 "q" + the text's own 3-byte "…": not cut, so no second mark.
    let own = format!("{}…", "q".repeat(509));
    assert_eq!(shown(&own), own);
    // 511 = 509 "q" + one 2-byte "é": over 509, the length a cut text keeps, yet within 512.
    let wide = format!("{}é", "q".repeat(509));
    assert_eq!(shown(&wide), wide);
    // 514 bytes with two BEL; the bound is the cleaned text's, 512.
    assert_eq!(shown(&format!("\u{7}{full}\u{7}")), full);
}

#[test]
fn ioracle_an_unknown_kind_over_128_bytes_is_cut_and_marked() {
    // 130 one-byte characters: 128 - 3 = 125 "k" fit before the mark, the other 5 are "z".
    let kind = format!("{}{}", "k".repeat(125), "z".repeat(5));
    assert_eq!(
        public_summary(&kind, &json!({})),
        format!("UI_UNKNOWN_EVENT: {}…", "k".repeat(125))
    );
}

#[test]
fn ioracle_an_unknown_kind_of_128_bytes_is_unchanged() {
    // 128 = 127 "k" + 1 "e", the bound itself.
    let kind = format!("{}e", "k".repeat(127));
    assert_eq!(
        public_summary(&kind, &json!({})),
        format!("UI_UNKNOWN_EVENT: {kind}")
    );
}

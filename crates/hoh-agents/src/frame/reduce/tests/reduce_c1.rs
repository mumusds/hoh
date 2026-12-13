//! Slice C1 (BR-1, BR-5, R-300, R-403). Self-test, not acceptance.
//! New-interface: partner C5 / E1. The guard (byte identity) is green on the stub.

use super::super::{Json, PREFIX, Unit};
use sha2::{Digest, Sha256};

const WATCH: [&str; 3] = ["params", "item", "aggregatedOutput"];

fn run(input: &[u8], watch: bool) -> Result<(Vec<u8>, crate::frame::Provenance), ()> {
    let mut parser = Json::with_watch(watch.then_some(WATCH));
    for part in input.chunks(4096) {
        parser.take(part)?;
    }
    let provenance = parser.provenance(0);
    Ok((parser.finish()?, provenance))
}

fn accepted(p: &crate::frame::Provenance) -> bool {
    p.reductions == 1 && p.watched.is_some() && p.watched_keys == [1, 1, 1]
}

fn item(fields: &str) -> String {
    format!(
        r#"{{"method":"item/completed","params":{{"item":{{"type":"commandExecution","id":"i",{fields}}},"threadId":"t","turnId":"u"}}}}"#
    )
}

/// 63 `a`s plus a JSON `\n` escape: 65 raw bytes, 64 decoded bytes (R-300).
fn line64() -> String {
    format!("{}\\n", "a".repeat(63))
}

fn ends_on_unit(prefix: &[u8]) {
    let mut unit = Unit::default();
    for &b in prefix {
        if unit.push(b).expect("prefix unit").is_some() {
            unit.clear();
        }
    }
    assert!(unit.is_empty(), "prefix ended inside a unit");
}

fn decode_units(raw: &[u8]) -> Vec<u8> {
    let mut unit = Unit::default();
    let mut out = Vec::new();
    for &b in raw {
        if let Some((bytes, n)) = unit.push(b).expect("body unit") {
            out.extend_from_slice(&bytes[..usize::from(n)]);
            unit.clear();
        }
    }
    assert!(unit.is_empty(), "body ended inside a unit");
    out
}

fn assert_guard() {
    let raw = format!(
        r#"{{"x":"{}\uD83D\uDE00\n\"\\é","id":"tail","n":7}}"#,
        "a".repeat(PREFIX)
    );
    let (plain, watched) = (
        run(raw.as_bytes(), false).expect("unwatched"),
        run(raw.as_bytes(), true).expect("watched"),
    );
    assert_eq!(
        plain.0, watched.0,
        "reduced bytes changed under the tracker"
    );
    let value: serde_json::Value = serde_json::from_slice(&plain.0).expect("marker JSON");
    let full: serde_json::Value = serde_json::from_str(&raw).expect("original");
    let original = full["x"].as_str().expect("string");
    assert_eq!(value["x"]["truncated"], true);
    assert_eq!(value["x"]["original_bytes"], original.len());
    assert_eq!(value["x"]["prefix"], "a".repeat(PREFIX));
    assert_eq!(value["id"], "tail");
    assert_eq!(value["n"], 7);
    let boundary = serde_json::json!({"x": "é".repeat(PREFIX / 2), "\\\"": "\u{0000}"});
    let text = boundary.to_string();
    let (plain, watched) = (
        run(text.as_bytes(), false).expect("boundary"),
        run(text.as_bytes(), true).expect("boundary watched"),
    );
    assert_eq!(plain.0, text.as_bytes());
    assert_eq!(watched.0, text.as_bytes());
    let bad = [b"{\"x\":\"".as_slice(), &[b'a'; PREFIX + 1][..], b"\\q\"}"].concat();
    assert!(run(&bad, false).is_err());
    assert!(run(&bad, true).is_err());
}

#[test]
fn test_027_06_reducer_records_raw_prefix_and_member_provenance() {
    // Guard: identical to the unwatched reducer (today's bytes) before any provenance assert.
    assert_guard();
    let fresh = Json::with_watch(Some(WATCH));
    assert!(
        fresh.buffered() < 1024,
        "tracker budget {} is not inside 1 KiB",
        fresh.buffered()
    );

    let body = line64().repeat(80);
    let frame = item(&format!(
        r#""aggregatedOutput":"{body}","x_future":{{"n":7}}"#
    ));
    let (out, prov) = run(frame.as_bytes(), true).expect("reduced");
    let value: serde_json::Value = serde_json::from_slice(&out).expect("reduced JSON");
    let marker = &value["params"]["item"]["aggregatedOutput"];
    assert_eq!(prov.reductions, 1);
    // Red on the stub: the tracker records nothing.
    let member = prov
        .watched
        .as_ref()
        .expect("watched truncated aggregatedOutput");
    let bytes = frame.as_bytes();
    let raw = &bytes[member.raw.start as usize..member.raw.end as usize];
    assert_eq!(raw, body.as_bytes(), "raw range is the string body");
    assert_eq!(bytes[member.raw.start as usize - 1], b'"');
    assert_eq!(bytes[member.raw.end as usize], b'"');
    let prefix = &bytes[member.prefix.start as usize..member.prefix.end as usize];
    assert_eq!(prefix.len(), 4096);
    assert_eq!(member.prefix.start, member.raw.start);
    assert_eq!(prefix[63], b'\\');
    ends_on_unit(prefix);
    assert_eq!(
        member.prefix_sha256.as_slice(),
        Sha256::digest(prefix).as_slice()
    );
    let decoded_prefix = marker["prefix"].as_str().expect("prefix text");
    assert_eq!(decoded_prefix.as_bytes()[63], b'\n');
    assert_ne!(
        member.prefix_sha256.as_slice(),
        Sha256::digest(decoded_prefix.as_bytes()).as_slice(),
        "prefix_sha256 is the raw pipe bytes, not the decoded marker prefix"
    );
    assert_eq!(member.length, marker["original_bytes"].as_u64().unwrap());
    let mut sha_hex = String::new();
    for b in member.sha256 {
        sha_hex.push_str(&format!("{b:02x}"));
    }
    assert_eq!(sha_hex, marker["sha256"].as_str().unwrap());
    assert_eq!(prov.watched_keys, [1, 1, 1]);
    assert!(accepted(&prov));

    let big = "b".repeat(PREFIX + 8);
    let two = item(&format!(r#""aggregatedOutput":"{body}","note":"{big}""#));
    let (_, prov) = run(two.as_bytes(), true).expect("two reductions");
    assert_eq!(prov.reductions, 2);
    assert!(!accepted(&prov));

    let dup = item(&format!(
        r#""aggregatedOutput":"{body}","aggregatedOutput":"x""#
    ));
    let (_, prov) = run(dup.as_bytes(), true).expect("duplicate key");
    assert_eq!(prov.watched_keys[2], 2);

    let escaped = item(&format!(r#""\u0061ggregatedOutput":"{body}""#));
    let (_, prov) = run(escaped.as_bytes(), true).expect("escaped key");
    assert!(accepted(&prov), "decoded key matches");

    let long_key = format!(
        "{}{}",
        "aggregatedOutput",
        "b".repeat(129 - "aggregatedOutput".len())
    );
    assert_eq!(long_key.len(), 129);
    let long = item(&format!(r#""{long_key}":"{body}""#));
    let (_, prov) = run(long.as_bytes(), true).expect("long key");
    assert_eq!(prov.watched_keys[2], 0, "a 129-byte key never matches");
    assert!(!accepted(&prov));

    let array = format!(
        r#"{{"method":"item/completed","params":{{"item":[{{"aggregatedOutput":"{body}"}}],"threadId":"t","turnId":"u"}}}}"#
    );
    let (_, prov) = run(array.as_bytes(), true).expect("array");
    assert_eq!(
        prov.watched_keys[2], 0,
        "an array on the path does not match"
    );
    assert!(!accepted(&prov));

    // R-403 negatives. A truncated string outside the path, a missing member, or a short member: no candidate.
    let outside = format!(
        r#"{{"method":"item/completed","params":{{"item":{{"type":"commandExecution","id":"i","aggregatedOutput":"hi"}},"extra":{{"v":"{big}"}},"threadId":"t","turnId":"u"}}}}"#
    );
    let (_, prov) = run(outside.as_bytes(), true).expect("outside");
    assert!(
        !accepted(&prov),
        "truncated string outside the watched path"
    );

    let missing = item(r#""x_future":{"n":7}"#);
    let (_, prov) = run(missing.as_bytes(), true).expect("missing");
    assert!(!accepted(&prov), "real member missing");

    let short = item(r#""aggregatedOutput":"hi","x_future":{"n":7}"#);
    let (_, prov) = run(short.as_bytes(), true).expect("short");
    assert!(!accepted(&prov), "real member is a short string");

    // The real member as the only reduction is the positive case above.
    let mut nest = String::new();
    for _ in 0..70 {
        nest.push_str(r#"{"z":"#);
    }
    nest.push('0');
    for _ in 0..70 {
        nest.push('}');
    }
    let deep = item(&format!(r#""aggregatedOutput":"{body}","z":{nest}"#));
    let (_, prov) = run(deep.as_bytes(), true).expect("deep");
    assert!(
        !accepted(&prov),
        "a structure deeper than 64 yields no candidate"
    );
}

/// TSC1-R-101. Sixty-five nested arrays after the watched member, and no string after the depth
/// loss. The 65th container yields no candidate. Object nests in the test above still close
/// string keys afterwards, which clears a watched member the depth loss forgot; pure arrays do not.
#[test]
fn test_027_06_sixty_five_arrays_yield_no_candidate() {
    let body = line64().repeat(80);
    let mut nest = String::new();
    for _ in 0..65 {
        nest.push('[');
    }
    nest.push('0');
    for _ in 0..65 {
        nest.push(']');
    }
    // Close the three objects only. A later string would hide a tracker that kept `watched`.
    let frame = format!(
        r#"{{"method":"item/completed","params":{{"item":{{"type":"commandExecution","id":"i","aggregatedOutput":"{body}","z":{nest}}}}}}}"#
    );
    let (_, prov) = run(frame.as_bytes(), true).expect("deep arrays reduce");
    assert!(
        prov.watched.is_none(),
        "65 nested arrays with no following string yield no candidate: keys={:?}",
        prov.watched_keys
    );
    assert!(!accepted(&prov));
}

/// TSC1-R-102. Closing a truncated string updates `peak` while the output buffer, the string
/// token and the tracker are all live. The close line counts `output.capacity() + token` and
/// omits `tracker.bytes()` (~500 B). The later `buffered()` update cannot repair it: the token
/// is already dropped and was larger than the tracker.
#[test]
fn test_027_06_string_close_peak_counts_the_tracker() {
    let mut parser = Json::with_watch(Some(WATCH));
    let body = "a".repeat(PREFIX + 32);
    let head = format!(r#"{{"k":"{body}"#);
    parser.take(head.as_bytes()).expect("open string");
    let token_capacity = {
        let open = parser.string.as_ref().expect("string still open");
        assert!(open.unit.is_empty(), "the next quote would not close");
        open.prefix.capacity() + open.unit.capacity()
    };
    let tracker = parser.tracker.bytes();
    assert!(tracker > 0 && token_capacity > tracker);
    parser.take(br#"""#).expect("close");
    assert_eq!(
        parser.tracker.bytes(),
        tracker,
        "close does not resize the tracker"
    );
    let expected = parser.output.capacity() + token_capacity + tracker;
    let gap = expected.saturating_sub(parser.peak);
    assert_eq!(
        parser.peak, expected,
        "string-close peak undercounts the live tracker by {gap} B (recorded {}, token {token_capacity}, tracker {tracker})",
        parser.peak
    );
}

/// TSC1-R-103. An ASCII unit is a fixed stack value of at most 8 bytes (`Vec<u8>` is 24).
/// C2b re-exports `Unit` from `frame` together with its first caller (no lint exception for an unused re-export).
#[test]
fn test_027_06_unit_push_ascii_is_a_stack_buffer() {
    fn push_all(raw: &[u8]) -> Vec<u8> {
        let mut unit = crate::frame::reduce::Unit::default();
        let mut out = Vec::new();
        for &b in raw {
            if let Some((bytes, n)) = unit.push(b).expect("unit") {
                let width = std::mem::size_of_val(&(bytes, n));
                assert!(
                    width <= 8,
                    "push returned a {width}-byte value; a heap Vec is 24 and a stack buffer is at most 8"
                );
                out.extend_from_slice(&bytes[..usize::from(n)]);
                unit.clear();
            }
        }
        assert!(unit.is_empty(), "ended inside a unit");
        out
    }
    assert_eq!(push_all(b"Ab0"), b"Ab0");
    assert_eq!(push_all(br"\n"), b"\n");
    assert_eq!(push_all(br"\/"), b"/");
    assert_eq!(push_all("é".as_bytes()), "é".as_bytes());
    // U+1F600 is four UTF-8 bytes, the stack buffer's limit.
    assert_eq!(push_all(br"\uD83D\uDE00"), &[0xf0, 0x9f, 0x98, 0x80]);
}

fn assert_raw_member(raw_body: &str, prefix_len: usize) {
    let frame = item(&format!(r#""aggregatedOutput":"{raw_body}""#));
    let (out, prov) = run(frame.as_bytes(), true).expect("reduced");
    let member = prov
        .watched
        .as_ref()
        .expect("watched truncated aggregatedOutput");
    let bytes = frame.as_bytes();
    let raw = &bytes[member.raw.start as usize..member.raw.end as usize];
    let prefix = &bytes[member.prefix.start as usize..member.prefix.end as usize];
    assert_eq!(raw, raw_body.as_bytes());
    assert_eq!(prefix.len(), prefix_len);
    assert_eq!(member.prefix.start, member.raw.start);
    ends_on_unit(prefix);
    let copy = crate::process::MemoryRawCopy::new(bytes);
    assert!(crate::process::RawCopy::len(&copy).expect("len") >= member.raw.end);
    let mut got = vec![0u8; prefix.len()];
    assert_eq!(
        crate::process::RawCopy::read_at(&copy, member.prefix.start, &mut got).expect("read"),
        got.len()
    );
    assert_eq!(
        Sha256::digest(&got).as_slice(),
        member.prefix_sha256.as_slice(),
        "copy bytes at the raw prefix hash to prefix_sha256"
    );
    let decoded_prefix = decode_units(prefix);
    assert_ne!(
        Sha256::digest(&decoded_prefix).as_slice(),
        member.prefix_sha256.as_slice()
    );
    let decoded = decode_units(raw);
    assert_eq!(member.length, decoded.len() as u64);
    assert_eq!(
        member.sha256.as_slice(),
        Sha256::digest(&decoded).as_slice()
    );
    let value: serde_json::Value = serde_json::from_slice(&out).expect("marker");
    assert_eq!(
        value["params"]["item"]["aggregatedOutput"]["original_bytes"],
        decoded.len()
    );
    // Pass 1 of the re-read job and the published text are slice C2b (partner E1). The checks above are the
    // C1-observable steps: the raw range, its digest, a unit boundary, and Unit's decode of the body.
}

#[test]
fn test_027_06_raw_prefix_check_passes_for_escapes_lf_at_63() {
    let mut raw = "a".repeat(63);
    raw.push_str(r"\n");
    raw.push_str(&"a".repeat(5000));
    assert_raw_member(&raw, 4096);
    let frame = item(&format!(r#""aggregatedOutput":"{raw}""#));
    let (_, prov) = run(frame.as_bytes(), true).expect("reduced");
    let member = prov.watched.as_ref().expect("member");
    let prefix = &frame.as_bytes()[member.prefix.start as usize..member.prefix.end as usize];
    assert_eq!(prefix[63], 0x5c);
    assert_eq!(decode_units(prefix)[63], b'\n');
}

#[test]
fn test_027_06_raw_prefix_check_passes_for_escapes_quote_at_4095() {
    // `\n` keeps an in-prefix escape; `\"` starts at raw 4095 and does not fit.
    let mut raw = String::from(r"\n");
    raw.push_str(&"a".repeat(4093));
    assert_eq!(raw.len(), 4095);
    raw.push('\\');
    raw.push('"');
    raw.push_str(&"b".repeat(80));
    assert_eq!(&raw.as_bytes()[4095..4097], br#"\""#);
    assert_raw_member(&raw, 4095);
}

#[test]
fn test_027_06_raw_prefix_check_passes_for_escapes_backslash_at_4095() {
    let mut raw = String::from(r"\n");
    raw.push_str(&"a".repeat(4093));
    raw.push_str(r"\\");
    raw.push_str(&"b".repeat(80));
    assert_eq!(&raw.as_bytes()[4095..4097], br"\\");
    assert_raw_member(&raw, 4095);
}

#[test]
fn test_027_06_raw_prefix_check_passes_for_escapes_latin1() {
    let mut raw = String::from(r"\n");
    raw.push_str(&"a".repeat(4093));
    raw.push('é');
    assert_eq!(raw.len(), 4097);
    raw.push_str(&"b".repeat(80));
    assert_raw_member(&raw, 4095);
}

#[test]
fn test_027_06_raw_prefix_check_passes_for_escapes_surrogate_pair_at_4096() {
    // The 12-byte surrogate starts at raw 4095, so raw offset 4096 falls inside it and the unit is excluded.
    let mut raw = String::from(r"\n");
    raw.push_str(&"a".repeat(4093));
    assert_eq!(raw.len(), 4095);
    raw.push_str(r"\uD83D\uDE00");
    raw.push_str(&"b".repeat(80));
    assert!(raw[4095..].starts_with(r"\uD83D\uDE00"));
    assert_raw_member(&raw, 4095);
}

#[test]
fn test_027_06_raw_prefix_check_passes_for_escapes_solidus() {
    let mut raw = "a".repeat(63);
    raw.push_str(r"\/");
    raw.push_str(&"a".repeat(5000));
    assert_raw_member(&raw, 4096);
    let frame = item(&format!(r#""aggregatedOutput":"{raw}""#));
    let (_, prov) = run(frame.as_bytes(), true).expect("reduced");
    let member = prov.watched.as_ref().expect("member");
    let prefix = &frame.as_bytes()[member.prefix.start as usize..member.prefix.end as usize];
    assert_eq!(prefix[63], b'\\');
    assert_eq!(decode_units(prefix)[63], b'/');
}

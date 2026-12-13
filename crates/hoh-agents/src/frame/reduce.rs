//! CR-041: a streaming JSON string reducer. The JSON grammar outside strings is checked by serde at EOF;
//! every string unit (including the discarded suffix) is decoded and validated before it is counted/hashed.
//! No unbounded token, string, array or object is accumulated. The caller retains the original stream in its Tee.

use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::ops::Range;

pub const PREFIX: usize = 4 << 10;
pub const OUTPUT: usize = 512 << 10;

/// Copy offset of one reduced frame and the watched member the reducer saw in it (BR-1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provenance {
    /// Copy offset of the frame's first byte (F2).
    pub frame_start: u64,
    /// Truncated strings in the frame (saturating).
    pub reductions: u32,
    /// The truncated string at the watched path, if the tracker kept one.
    pub watched: Option<Member>,
    /// Occurrences of the three watched keys on the matching object chain.
    pub watched_keys: [u32; 3],
}

/// One truncated string the tracker recorded (BR-1). Ranges are frame-relative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// String body: after the opening quote, before the closing one.
    pub raw: Range<u64>,
    /// `raw.start .. raw.start +` the raw prefix bytes the marker kept.
    pub prefix: Range<u64>,
    /// sha256 of those raw pipe bytes.
    pub prefix_sha256: [u8; 32],
    /// Decoded bytes (`==` the marker's `original_bytes`).
    pub length: u64,
    /// sha256 of the decoded bytes (`==` the marker's `sha256`).
    pub sha256: [u8; 32],
}

#[derive(Debug)]
pub(super) struct Json {
    output: Vec<u8>,
    string: Option<Text>,
    last_truncated: bool,
    pub truncated: bool,
    peak: usize,
    tracker: Tracker,
}

/// One JSON string unit (a plain byte, a simple escape, `\uXXXX`, or a surrogate pair), extracted unchanged
/// from [`Text::take`] (BR-5). The reducer's `Text`, the provenance key buffer and later re-read passes share it.
#[derive(Debug, Default)]
pub struct Unit {
    buf: Vec<u8>,
}

impl Unit {
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub fn clear(&mut self) {
        self.buf.clear();
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    fn len(&self) -> usize {
        self.buf.len()
    }

    fn capacity(&self) -> usize {
        self.buf.capacity()
    }

    /// Feed one source byte. `Ok(None)` while the unit is still open. `Ok(Some((decoded, n)))` when `buf` holds
    /// one complete validated unit: `decoded[..n]` is at most 4 bytes, returned on the stack (a plain byte, a
    /// simple escape, `\uXXXX`, or a surrogate pair). The caller clears `buf`. `Err` is the same refusal
    /// `Text::take` used to return. ASCII does not allocate a `Vec` per byte (TSC1-R-103).
    pub fn push(&mut self, b: u8) -> Result<Option<([u8; 4], u8)>, ()> {
        self.buf.push(b);
        let n = match self.buf[0] {
            b'\\' => {
                if self.buf.len() < 2 {
                    return Ok(None);
                }
                if self.buf[1] != b'u' {
                    2
                } else {
                    if self.buf.len() < 6 {
                        return Ok(None);
                    }
                    let digits = std::str::from_utf8(&self.buf[2..6]).map_err(|_| ())?;
                    let code = u16::from_str_radix(digits, 16).map_err(|_| ())?;
                    if (0xd800..=0xdbff).contains(&code) {
                        12
                    } else {
                        6
                    }
                }
            }
            0x20..=0x7f => 1,
            0xc2..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf4 => 4,
            _ => return Err(()),
        };
        if self.buf.len() < n {
            return Ok(None);
        }
        let mut out = [0u8; 4];
        let decoded_len = if self.buf[0] == b'\\' {
            // At most 14 bytes; serde validates escapes, hex digits and surrogate pairs, including in the suffix.
            let mut quoted = [0u8; 14];
            quoted[0] = b'"';
            quoted[1..=n].copy_from_slice(&self.buf);
            quoted[n + 1] = b'"';
            let text: String = serde_json::from_slice(&quoted[..n + 2]).map_err(|_| ())?;
            let bytes = text.as_bytes();
            if bytes.len() > out.len() {
                return Err(());
            }
            out[..bytes.len()].copy_from_slice(bytes);
            bytes.len()
        } else {
            std::str::from_utf8(&self.buf).map_err(|_| ())?;
            if self.buf.len() > out.len() {
                return Err(());
            }
            out[..self.buf.len()].copy_from_slice(&self.buf);
            self.buf.len()
        };
        Ok(Some((out, u8::try_from(decoded_len).map_err(|_| ())?)))
    }
}

#[derive(Debug)]
struct Text {
    prefix: Vec<u8>,
    unit: Unit,
    length: u64,
    hash: Sha256,
    truncated: bool,
}

impl Default for Text {
    fn default() -> Self {
        Self {
            prefix: Vec::new(),
            unit: Unit::default(),
            length: 0,
            hash: Sha256::new(),
            truncated: false,
        }
    }
}

impl Text {
    /// A complete UTF-8 code point or JSON escape (a surrogate pair is one unit), without its surrounding quotes.
    fn take(&mut self, b: u8) -> Result<(), ()> {
        let Some((bytes, decoded_len)) = self.unit.push(b)? else {
            return Ok(());
        };
        let n = self.unit.len();
        let decoded = &bytes[..usize::from(decoded_len)];
        self.hash.update(decoded);
        self.length += u64::from(decoded_len);
        if !self.truncated && self.prefix.len() + n <= PREFIX {
            self.prefix.extend_from_slice(self.unit.as_slice());
        } else {
            self.truncated = true;
        }
        self.unit.clear();
        Ok(())
    }
}

/// Containers kept beside the scan (R-403). The same bound `unique_keys` uses.
const STACK: usize = 64;
/// Decoded bytes of the current key. A longer key is "long" and never matches (BR-1).
const KEY_MAX: usize = 128;
/// A container that is not on the watched object chain.
const NO_MATCH: u8 = 4;

#[derive(Clone, Copy, Debug)]
enum Expect {
    Value,
    KeyOrEnd,
    Colon,
    CommaOrEnd,
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    object: bool,
    /// `0..=3` on the watched chain, [`NO_MATCH`] otherwise.
    matched: u8,
}

/// Key-path tracker beside the scan (BR-1, R-403). O(1) in the frame: one fixed stack, one key
/// buffer, one [`Member`]. A deeper or unrecoverable structure yields no candidate and never
/// refuses the reduction (the scan's own `Err` is unchanged).
#[derive(Debug)]
struct Tracker {
    watch: Option<[&'static str; 3]>,
    /// Frame-relative index of the next input byte.
    pos: u64,
    stack: [Entry; STACK],
    depth: u8,
    /// Sticky. Set by the 65th container or by a structure the tracker cannot follow.
    lost: bool,
    expect: Expect,
    key_buf: [u8; KEY_MAX],
    key_len: u8,
    key_long: bool,
    in_key: bool,
    /// The key just closed equals `path[parent.matched]`; its value has not started.
    key_hit: bool,
    /// That value is `path[2]` at matched level 2. A truncated string there is the member.
    pending_member: bool,
    in_literal: bool,
    string_start: u64,
    key_unit: Unit,
    watched_keys: [u32; 3],
    reductions: u32,
    watched: Option<Member>,
}

fn json_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

fn ends_literal(b: u8) -> bool {
    matches!(b, b',' | b'}' | b']' | b':')
}

fn digest32(bytes: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(bytes);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn hash32(hash: &Sha256) -> [u8; 32] {
    let digest = hash.clone().finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

impl Tracker {
    fn new(watch: Option<[&'static str; 3]>) -> Self {
        Self {
            watch,
            pos: 0,
            stack: [Entry {
                object: false,
                matched: 0,
            }; STACK],
            depth: 0,
            lost: false,
            expect: Expect::Value,
            key_buf: [0; KEY_MAX],
            key_len: 0,
            key_long: false,
            in_key: false,
            key_hit: false,
            pending_member: false,
            in_literal: false,
            string_start: 0,
            key_unit: Unit::default(),
            watched_keys: [0; 3],
            reductions: 0,
            watched: None,
        }
    }

    fn active(&self) -> bool {
        self.watch.is_some()
    }

    fn lose(&mut self) {
        self.lost = true;
        self.watched = None;
    }

    fn on_quote(&mut self) {
        if !self.active() || self.lost {
            return;
        }
        match self.expect {
            Expect::KeyOrEnd => {
                self.in_key = true;
                self.key_len = 0;
                self.key_long = false;
                self.key_hit = false;
                self.key_unit.clear();
            }
            Expect::Value => {
                self.in_key = false;
                self.key_hit = false;
                self.string_start = self.pos.saturating_add(1);
            }
            Expect::Colon | Expect::CommaOrEnd => self.lose(),
        }
    }

    fn on_key_byte(&mut self, b: u8) {
        if !self.active() || self.lost || !self.in_key || self.key_long {
            return;
        }
        match self.key_unit.push(b) {
            Ok(None) => {}
            Ok(Some((bytes, decoded_len))) => {
                let decoded = &bytes[..usize::from(decoded_len)];
                let start = usize::from(self.key_len);
                let end = start + decoded.len();
                if end > KEY_MAX {
                    self.key_long = true;
                } else {
                    self.key_buf[start..end].copy_from_slice(decoded);
                    self.key_len = u8::try_from(end).unwrap_or(u8::MAX);
                }
                self.key_unit.clear();
            }
            Err(()) => {
                // `Text::take` already accepted this byte, so a key-unit failure is the same
                // decoder disagreeing with itself. Do not match, and do not refuse the scan.
                self.key_long = true;
                self.key_unit.clear();
            }
        }
    }

    fn on_close(&mut self, text: &Text) {
        if !self.active() {
            return;
        }
        if text.truncated {
            self.reductions = self.reductions.saturating_add(1);
        }
        if self.lost {
            self.watched = None;
            self.in_key = false;
            return;
        }
        if self.in_key {
            self.finish_key();
            self.in_key = false;
            self.expect = Expect::Colon;
            return;
        }
        if self.pending_member && text.truncated {
            self.watched = Some(self.member_of(text));
        }
        self.pending_member = false;
        self.key_hit = false;
        self.expect = Expect::CommaOrEnd;
    }

    fn finish_key(&mut self) {
        self.key_hit = false;
        self.pending_member = false;
        if self.key_long || !self.key_unit.is_empty() || self.depth == 0 {
            return;
        }
        let Some(path) = self.watch else {
            return;
        };
        let parent = self.stack[usize::from(self.depth) - 1].matched;
        if parent > 2 {
            return;
        }
        let want = path[usize::from(parent)].as_bytes();
        if usize::from(self.key_len) != want.len() || &self.key_buf[..want.len()] != want {
            return;
        }
        let slot = usize::from(parent);
        self.watched_keys[slot] = self.watched_keys[slot].saturating_add(1);
        self.key_hit = true;
        if parent == 2 {
            self.pending_member = true;
        }
    }

    fn member_of(&self, text: &Text) -> Member {
        let start = self.string_start;
        let prefix_len = u64::try_from(text.prefix.len()).unwrap_or(0);
        Member {
            raw: start..self.pos,
            prefix: start..start.saturating_add(prefix_len),
            // Raw pipe bytes, not the marker prefix serde decodes a second time (R-300).
            prefix_sha256: digest32(&text.prefix),
            length: text.length,
            sha256: hash32(&text.hash),
        }
    }

    fn observe_structural(&mut self, b: u8) {
        if !self.active() || self.lost {
            return;
        }
        if json_ws(b) {
            if self.in_literal {
                self.finish_literal();
            }
            return;
        }
        if self.in_literal {
            if ends_literal(b) {
                self.finish_literal();
            } else {
                return;
            }
        }
        self.dispatch(b);
    }

    fn finish_literal(&mut self) {
        self.in_literal = false;
        self.key_hit = false;
        self.pending_member = false;
        self.expect = Expect::CommaOrEnd;
    }

    fn dispatch(&mut self, b: u8) {
        match self.expect {
            Expect::Colon => {
                if b == b':' {
                    self.expect = Expect::Value;
                } else {
                    self.lose();
                }
            }
            Expect::KeyOrEnd => {
                if b == b'}' {
                    self.pop(true);
                } else {
                    self.lose();
                }
            }
            Expect::CommaOrEnd => match b {
                b',' => {
                    self.expect = if self.top_is_object() {
                        Expect::KeyOrEnd
                    } else {
                        Expect::Value
                    };
                }
                b'}' => self.pop(true),
                b']' => self.pop(false),
                _ => self.lose(),
            },
            Expect::Value => match b {
                b'{' => self.push(true),
                b'[' => self.push(false),
                b']' => self.pop(false),
                b't' | b'f' | b'n' | b'-' | b'0'..=b'9' => self.start_literal(),
                _ => self.lose(),
            },
        }
    }

    fn start_literal(&mut self) {
        self.in_literal = true;
        self.key_hit = false;
        self.pending_member = false;
    }

    fn top_is_object(&self) -> bool {
        self.depth > 0 && self.stack[usize::from(self.depth) - 1].object
    }

    fn push(&mut self, object: bool) {
        let matched = if !object || self.lost {
            NO_MATCH
        } else if self.depth == 0 {
            0
        } else if self.key_hit {
            let parent = self.stack[usize::from(self.depth) - 1].matched;
            if parent < 3 { parent + 1 } else { NO_MATCH }
        } else {
            NO_MATCH
        };
        self.key_hit = false;
        self.pending_member = false;
        if usize::from(self.depth) >= STACK {
            // The 65th container does not fit. No candidate, and the scan continues.
            self.lose();
            return;
        }
        self.stack[usize::from(self.depth)] = Entry { object, matched };
        self.depth += 1;
        self.expect = if object {
            Expect::KeyOrEnd
        } else {
            Expect::Value
        };
    }

    fn pop(&mut self, object: bool) {
        if self.depth == 0 {
            self.lose();
            return;
        }
        let top = self.stack[usize::from(self.depth) - 1];
        if top.object != object {
            self.lose();
            return;
        }
        self.depth -= 1;
        self.key_hit = false;
        self.pending_member = false;
        self.expect = Expect::CommaOrEnd;
    }

    fn advance(&mut self) {
        if self.active() {
            self.pos = self.pos.saturating_add(1);
        }
    }

    /// Bytes the active tracker retains. Zero when no path is watched, so an unwatched reduction
    /// keeps today's `buffered` (F5). The accounted size stays under 1 KiB (BR-1, C1).
    fn bytes(&self) -> usize {
        if self.active() {
            std::mem::size_of::<Self>() + self.key_unit.capacity()
        } else {
            0
        }
    }

    fn provenance(&self, frame_start: u64) -> Provenance {
        Provenance {
            frame_start,
            reductions: self.reductions,
            watched: if self.lost {
                None
            } else {
                self.watched.clone()
            },
            watched_keys: self.watched_keys,
        }
    }
}

impl Default for Json {
    fn default() -> Self {
        Self::with_watch(None)
    }
}

impl Json {
    /// `path` is the watched key chain. `None` runs no tracker (every rule but `app_server::REDUCE`).
    pub(super) fn with_watch(path: Option<[&'static str; 3]>) -> Self {
        Self {
            output: Vec::new(),
            string: None,
            last_truncated: false,
            truncated: false,
            peak: 0,
            tracker: Tracker::new(path),
        }
    }

    /// Provenance for a frame whose first byte is at `frame_start`.
    pub(super) fn provenance(&self, frame_start: u64) -> Provenance {
        self.tracker.provenance(frame_start)
    }

    fn append(&mut self, bytes: &[u8]) -> Result<(), ()> {
        if self.output.len() + bytes.len() > OUTPUT {
            return Err(());
        }
        let capacity = (self.output.len() + bytes.len())
            .next_multiple_of(PREFIX)
            .min(OUTPUT);
        self.output.reserve_exact(capacity - self.output.len());
        self.output.extend_from_slice(bytes);
        Ok(())
    }

    pub fn buffered(&self) -> usize {
        self.peak.max(
            self.output.capacity()
                + self
                    .string
                    .as_ref()
                    .map_or(0, |s| s.prefix.capacity() + s.unit.capacity())
                + self.tracker.bytes(),
        )
    }

    pub fn take(&mut self, bytes: &[u8]) -> Result<(), ()> {
        for &b in bytes {
            let in_string = self.string.is_some();
            let closing =
                in_string && b == b'"' && self.string.as_ref().is_some_and(|s| s.unit.is_empty());
            if closing {
                let s = self.string.take().ok_or(())?;
                // Record the member from the raw prefix and the decoded hash before `finalize` consumes it.
                self.tracker.on_close(&s);
                let token_capacity = s.prefix.capacity() + s.unit.capacity();
                self.last_truncated = s.truncated;
                if s.truncated {
                    self.truncated = true;
                    self.append(b"{\"truncated\":true,\"prefix\":\"")?;
                    self.append(&s.prefix)?;
                    self.append(
                        format!(
                            "\",\"original_bytes\":{},\"sha256\":\"{}\"}}",
                            s.length,
                            super::hex(&s.hash.finalize())
                        )
                        .as_bytes(),
                    )?;
                } else {
                    self.append(b"\"")?;
                    self.append(&s.prefix)?;
                    self.append(b"\"")?;
                }
                // `s` and the tracker are both live here. Counting only the token undercounts by
                // `tracker.bytes()` (~500 B) for the rest of the frame (TSC1-R-102).
                self.peak = self
                    .peak
                    .max(self.output.capacity() + token_capacity + self.tracker.bytes());
            } else if in_string {
                self.string.as_mut().ok_or(())?.take(b)?;
                self.tracker.on_key_byte(b);
            } else if b == b'"' {
                self.tracker.on_quote();
                self.last_truncated = false;
                self.string = Some(Text::default());
            } else {
                self.tracker.observe_structural(b);
                // A key may never be reduced: replacing it would lose fields or change the object's meaning.
                if b == b':' && self.last_truncated {
                    return Err(());
                }
                if !b.is_ascii_whitespace() {
                    self.last_truncated = false;
                }
                self.append(&[b])?;
            }
            self.tracker.advance();
            self.peak = self.peak.max(self.buffered());
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<Vec<u8>, ()> {
        if self.output.last() == Some(&b'\r') {
            self.output.pop();
        }
        if self.string.is_some() {
            return Err(());
        }
        // IgnoredAny validates the complete reduced grammar with serde's depth bound, without allocating a Value tree.
        let mut de = serde_json::Deserializer::from_slice(&self.output);
        serde::de::IgnoredAny::deserialize(&mut de).map_err(|_| ())?;
        de.end().map_err(|_| ())?;
        Ok(self.output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn test_027_06_string_suffix_is_validated_and_hashed_after_truncation() {
        // Raw escapes split anywhere, including a surrogate pair; digest/length describe decoded UTF-8, not spelling.
        let raw = format!(
            r#"{{"x":"{}\uD83D\uDE00\n\"\\é","id":"tail","n":7}}"#,
            "a".repeat(PREFIX)
        );
        let full: Value = serde_json::from_str(&raw).expect("valid");
        for chunk in [1, 2, 7, 4096, 65536] {
            let mut parser = Json::default();
            for part in raw.as_bytes().chunks(chunk) {
                parser.take(part).expect("valid chunk");
            }
            assert!(parser.buffered() <= OUTPUT);
            let value: Value =
                serde_json::from_slice(&parser.finish().expect("finish")).expect("reduced JSON");
            assert_eq!(value["x"]["truncated"], true);
            let original = full["x"].as_str().expect("string");
            assert_eq!(value["x"]["original_bytes"], original.len());
            assert_eq!(
                value["x"]["sha256"],
                super::super::hex(&Sha256::digest(original.as_bytes()))
            );
            assert_eq!(value["x"]["prefix"], "a".repeat(PREFIX));
            assert_eq!(value["id"], "tail");
            assert_eq!(value["n"], 7);
        }
    }

    #[test]
    fn test_027_06_invalid_discarded_tail_large_keys_and_structure_are_refused() {
        for bad in [
            b"\\q".as_slice(),
            b"\\uD800x",
            b"\\uDC00",
            b"\\uD800\\u0020",
            b"\xff",
            b"\xc0\x80",
            b"\xed\xa0\x80",
            b"\x01",
        ] {
            let bytes = [
                b"{\"x\":\"".to_vec(),
                vec![b'a'; PREFIX + 1],
                bad.to_vec(),
                b"\"}".to_vec(),
            ]
            .concat();
            let mut parser = Json::default();
            assert!(
                parser.take(&bytes).is_err() || parser.finish().is_err(),
                "{bad:?}"
            );
        }
        for bad in [
            format!("{{\"{}\":1}}", "k".repeat(PREFIX + 1)),
            format!("{{\"x\":\"{}\"}} trailing", "x".repeat(PREFIX + 1)),
            format!("[{}0]", "0,".repeat(OUTPUT)),
        ] {
            let mut parser = Json::default();
            assert!(parser.take(bad.as_bytes()).is_err() || parser.finish().is_err());
        }
        // The boundary itself is unchanged and valid escaped/UTF-8 keys and values survive exactly as values.
        let value = json!({"x":"é".repeat(PREFIX / 2), "\\\"":"\u{0000}"});
        let mut parser = Json::default();
        parser.take(value.to_string().as_bytes()).expect("boundary");
        assert_eq!(
            serde_json::from_slice::<Value>(&parser.finish().expect("finish")).expect("JSON"),
            value
        );
    }

    mod reduce_c1;
}

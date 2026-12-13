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

    /// Feed one source byte. `Ok(None)` while the unit is still open. `Ok(Some(decoded))` when `buf` holds one
    /// complete validated unit; the caller clears it. `Err` is the same refusal `Text::take` used to return.
    pub fn push(&mut self, b: u8) -> Result<Option<Vec<u8>>, ()> {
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
        if self.buf[0] == b'\\' {
            // At most 14 bytes; serde validates escapes, hex digits and surrogate pairs, including in the suffix.
            let mut quoted = [0u8; 14];
            quoted[0] = b'"';
            quoted[1..=n].copy_from_slice(&self.buf);
            quoted[n + 1] = b'"';
            let decoded: String = serde_json::from_slice(&quoted[..n + 2]).map_err(|_| ())?;
            Ok(Some(decoded.into_bytes()))
        } else {
            std::str::from_utf8(&self.buf).map_err(|_| ())?;
            Ok(Some(self.buf.clone()))
        }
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
        let Some(decoded) = self.unit.push(b)? else {
            return Ok(());
        };
        let n = self.unit.len();
        self.hash.update(&decoded);
        self.length += decoded.len() as u64;
        if !self.truncated && self.prefix.len() + n <= PREFIX {
            self.prefix.extend_from_slice(self.unit.as_slice());
        } else {
            self.truncated = true;
        }
        self.unit.clear();
        Ok(())
    }
}

/// Key-path tracker beside the scan (BR-1, R-403). The red stub records nothing: old behaviour.
#[derive(Debug)]
struct Tracker {
    watch: Option<[&'static str; 3]>,
}

impl Tracker {
    fn new(watch: Option<[&'static str; 3]>) -> Self {
        Self { watch }
    }

    fn on_quote(&mut self) {}

    fn on_key_byte(&mut self, _b: u8) {}

    fn on_string_close(&mut self) {}

    fn observe_structural(&mut self, _b: u8) {}

    fn advance(&mut self) {}

    fn bytes(&self) -> usize {
        let _ = self.watch;
        0
    }

    #[cfg_attr(not(test), allow(dead_code))] // the reader fills this on the green commit
    fn provenance(&self, frame_start: u64) -> Provenance {
        let _ = self.watch;
        Provenance {
            frame_start,
            reductions: 0,
            watched: None,
            watched_keys: [0, 0, 0],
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

    /// Provenance for a frame whose first byte is at `frame_start`. The stub reports an empty tracker.
    #[cfg_attr(not(test), allow(dead_code))] // frame.rs calls this once the reader stores frame_start
    pub(super) fn provenance(&self, frame_start: u64) -> Provenance {
        self.tracker.provenance(frame_start)
    }

    fn note_string_close(&mut self) {
        self.tracker.on_string_close();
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
                self.note_string_close();
                let s = self.string.take().ok_or(())?;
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
                self.peak = self.peak.max(self.output.capacity() + token_capacity);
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

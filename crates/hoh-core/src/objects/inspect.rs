//! Bounded, full-file text classification: valid UTF-8, including split scalars, with no NUL.
use sha2::{Digest, Sha256};
use std::io::{self, Read};

#[derive(Debug)]
pub struct Text {
    valid: bool,
    tail: Vec<u8>,
}
impl Default for Text {
    fn default() -> Self {
        Self {
            valid: true,
            tail: Vec::new(),
        }
    }
}
impl Text {
    pub fn update(&mut self, bytes: &[u8]) {
        if !self.valid {
            return;
        }
        if bytes.contains(&0) {
            self.valid = false;
            self.tail.clear();
            return;
        }
        let mut bytes = bytes;
        if !self.tail.is_empty() {
            // At most three pending bytes; finish that scalar without copying the whole chunk.
            while !bytes.is_empty() && !self.tail.is_empty() && self.valid {
                self.tail.push(bytes[0]);
                bytes = &bytes[1..];
                match std::str::from_utf8(&self.tail) {
                    Ok(_) => self.tail.clear(),
                    Err(e) if e.error_len().is_none() => {}
                    Err(_) => self.valid = false,
                }
            }
        }
        if !self.valid || !self.tail.is_empty() {
            return;
        }
        match std::str::from_utf8(bytes) {
            Ok(_) => {}
            Err(e) if e.error_len().is_none() => {
                self.tail.extend_from_slice(&bytes[e.valid_up_to()..])
            }
            Err(_) => self.valid = false,
        }
    }
    pub fn is_text(&self) -> bool {
        self.valid && self.tail.is_empty()
    }
}

pub fn inspect(input: &mut impl Read) -> io::Result<(String, u64, bool)> {
    let mut digest = Sha256::new();
    let mut text = Text::default();
    let mut size = 0;
    let mut buffer = [0; 65536];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
        text.update(&buffer[..n]);
        size += n as u64;
    }
    Ok((
        digest
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
        size,
        text.is_text(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_utf8_classification_rejects_nul_late_invalid_and_partial_scalars() -> io::Result<()> {
        for width in 1..=9 {
            for (bytes, expected) in [
                ("a中文🙂b".as_bytes(), true),
                (b"valid\0suffix", false),
                (b"valid\xff", false),
                (b"valid\xe4\xb8", false),
            ] {
                let mut text = Text::default();
                for chunk in bytes.chunks(width) {
                    text.update(chunk);
                }
                assert_eq!(text.is_text(), expected, "width {width}: {bytes:?}");
            }
        }
        let mut bytes = vec![b'x'; 65535];
        bytes.extend_from_slice("中文".as_bytes());
        assert!(inspect(&mut bytes.as_slice())?.2);
        bytes.push(0);
        assert!(!inspect(&mut bytes.as_slice())?.2);
        Ok(())
    }
}

//! T07S4B1-103: `Intersection::build` stays private. W4 would read this from rustdoc JSON
//! and is stopped on this toolchain, so the planted-visibility check stays here (W6 KEEP).

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::prelude::rust_2024::panic;
    use std::prelude::rust_2024::*;

    fn repo_root() -> std::path::PathBuf {
        let mut dir = std::env::current_dir().unwrap();
        loop {
            if dir.join("Cargo.lock").is_file()
                && dir.join("tests/fixtures/terminal-width").is_dir()
            {
                return dir;
            }
            if !dir.pop() {
                panic!("repo root not found from current_dir");
            }
        }
    }

    fn skip_raw_string(bytes: &[u8], i: usize) -> Option<usize> {
        let n = bytes.len();
        let r_pos = if i < n && bytes[i] == b'r' {
            i
        } else if i + 1 < n && matches!(bytes[i], b'b' | b'c') && bytes[i + 1] == b'r' {
            i + 1
        } else {
            return None;
        };
        // Avoid matching the tail of an identifier such as `str"..."` or `bar#...`.
        if i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_') {
            return None;
        }
        let mut j = r_pos + 1;
        let mut hashes = 0usize;
        while j < n && bytes[j] == b'#' {
            hashes += 1;
            j += 1;
        }
        if j >= n || bytes[j] != b'"' {
            return None;
        }
        j += 1;
        while j < n {
            if bytes[j] == b'"' {
                let mut k = j + 1;
                let mut closed = 0usize;
                while closed < hashes && k < n && bytes[k] == b'#' {
                    closed += 1;
                    k += 1;
                }
                if closed == hashes {
                    return Some(k);
                }
            }
            j += 1;
        }
        Some(n)
    }

    /// Advance past a normal/byte/C string literal starting at `i` (at `"`), returning the index after the closing `"`.
    fn skip_quoted_string(source: &str, i: usize) -> usize {
        let bytes = source.as_bytes();
        let n = bytes.len();
        let mut j = i + 1;
        while j < n {
            let ch = source[j..].chars().next().unwrap();
            j += ch.len_utf8();
            if ch == '\\' && j < n {
                let next = source[j..].chars().next().unwrap();
                j += next.len_utf8();
            } else if ch == '"' {
                break;
            }
        }
        j
    }

    /// Advance past a Rust char or byte-char literal (`'x'`, `'{'`, `'\''`, `'\u{7b}'`, `b'{'`) starting at `i`,
    /// without misclassifying lifetimes such as `'a` or `'static`.
    fn skip_char_literal(source: &str, i: usize) -> Option<usize> {
        let bytes = source.as_bytes();
        let n = bytes.len();
        let quote = if i < n && bytes[i] == b'\'' {
            i
        } else if i + 1 < n
            && bytes[i] == b'b'
            && bytes[i + 1] == b'\''
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            i + 1
        } else {
            return None;
        };
        if quote + 1 >= n {
            return None;
        }
        if bytes[quote + 1] == b'\\' {
            let mut j = quote + 2;
            if j < n {
                let first = source[j..].chars().next().unwrap();
                j += first.len_utf8();
            }
            while j < n {
                let ch = source[j..].chars().next().unwrap();
                j += ch.len_utf8();
                if ch == '\'' {
                    return Some(j);
                }
                if ch == '\n' {
                    return None;
                }
            }
            return None;
        }
        let ch = source[quote + 1..].chars().next()?;
        if ch == '\'' || ch == '\n' {
            return None;
        }
        let end = quote + 1 + ch.len_utf8();
        if end < n && bytes[end] == b'\'' {
            Some(end + 1)
        } else {
            None
        }
    }

    /// Skip a line comment or nested block comment starting at `i`.
    fn skip_comment(bytes: &[u8], i: usize) -> Option<usize> {
        let n = bytes.len();
        if i + 1 < n && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            let mut j = i + 2;
            while j < n && bytes[j] != b'\n' {
                j += 1;
            }
            return Some(j);
        }
        if i + 1 < n && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            let mut j = i + 2;
            while j + 1 < n && depth > 0 {
                if bytes[j] == b'/' && bytes[j + 1] == b'*' {
                    depth += 1;
                    j += 2;
                } else if bytes[j] == b'*' && bytes[j + 1] == b'/' {
                    depth -= 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            return Some(if depth == 0 { j } else { n });
        }
        None
    }

    /// Strip `#[cfg(test)] mod ... { ... }` blocks and comments from Rust source so only
    /// production code and production string literals are checked. Handles char literals (`'{'`),
    /// raw strings, escaped strings, and nested block comments without miscounting braces.
    fn strip_test_modules_and_comments(source: &str) -> String {
        let bytes = source.as_bytes();
        let mut out = String::with_capacity(source.len());
        let mut i = 0;
        let n = bytes.len();
        while i < n {
            if let Some(next) = skip_comment(bytes, i) {
                out.push(' ');
                i = next;
                continue;
            }
            if let Some(next) = skip_raw_string(bytes, i) {
                out.push_str(&source[i..next]);
                i = next;
                continue;
            }
            if bytes[i] == b'"' {
                let next = skip_quoted_string(source, i);
                out.push_str(&source[i..next]);
                i = next;
                continue;
            }
            if let Some(next) = skip_char_literal(source, i) {
                out.push_str(&source[i..next]);
                i = next;
                continue;
            }
            // Skip inline `#[cfg(test)]` items (attr + following braced item or `;`).
            if source[i..].starts_with("#[cfg(test)]") {
                i += "#[cfg(test)]".len();
                // Skip any additional attributes (e.g. `#[allow(...)]`) before the item.
                loop {
                    while i < n && bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    if let Some(next) = skip_comment(bytes, i) {
                        i = next;
                        continue;
                    }
                    if i < n && bytes[i] == b'#' {
                        let mut brackets = 0usize;
                        i += 1;
                        while i < n {
                            if let Some(next) = skip_comment(bytes, i) {
                                i = next;
                            } else if let Some(next) = skip_raw_string(bytes, i) {
                                i = next;
                            } else if bytes[i] == b'"' {
                                i = skip_quoted_string(source, i);
                            } else if let Some(next) = skip_char_literal(source, i) {
                                i = next;
                            } else if bytes[i] == b'[' {
                                brackets += 1;
                                i += 1;
                            } else if bytes[i] == b']' {
                                brackets = brackets.saturating_sub(1);
                                i += 1;
                                if brackets == 0 {
                                    break;
                                }
                            } else {
                                i += 1;
                            }
                        }
                    } else {
                        break;
                    }
                }
                // Advance to opening `{` or `;` while respecting comments and literals.
                while i < n && bytes[i] != b'{' && bytes[i] != b';' {
                    if let Some(next) = skip_comment(bytes, i) {
                        i = next;
                    } else if let Some(next) = skip_raw_string(bytes, i) {
                        i = next;
                    } else if bytes[i] == b'"' {
                        i = skip_quoted_string(source, i);
                    } else if let Some(next) = skip_char_literal(source, i) {
                        i = next;
                    } else {
                        i += 1;
                    }
                }
                if i < n && bytes[i] == b';' {
                    i += 1;
                    continue;
                }
                if i < n && bytes[i] == b'{' {
                    let mut depth = 1usize;
                    i += 1;
                    while i < n && depth > 0 {
                        if let Some(next) = skip_comment(bytes, i) {
                            i = next;
                        } else if let Some(next) = skip_raw_string(bytes, i) {
                            i = next;
                        } else if bytes[i] == b'"' {
                            i = skip_quoted_string(source, i);
                        } else if let Some(next) = skip_char_literal(source, i) {
                            i = next;
                        } else if bytes[i] == b'{' {
                            depth += 1;
                            i += 1;
                        } else if bytes[i] == b'}' {
                            depth -= 1;
                            i += 1;
                        } else {
                            i += 1;
                        }
                    }
                }
                continue;
            }
            let ch = source[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        out
    }

    fn build_visibility_miss(prod_width_rs: &str) -> Option<&'static str> {
        if prod_width_rs.contains("pub(crate) fn build<") || prod_width_rs.contains("pub fn build<")
        {
            Some("T07S4B1-103 Intersection::build::<B> must be private to width")
        } else {
            None
        }
    }

    /// Private copies only. The worktree file is read, not modified.
    /// A planted `pub(crate) fn build<` is the same refusal as `pub fn build<`.
    /// A `#[cfg(test)]` wrapper under another name is not production source.
    #[test]
    fn test_t07s4b1_103_planted_pub_crate_build_is_refused() {
        let message = "T07S4B1-103 Intersection::build::<B> must be private to width";
        let planted_crate = "\
impl Intersection {\n\
    pub(crate) fn build<const ADOPT_LAST_COLUMN: bool>() {}\n\
}\n";
        let miss = build_visibility_miss(&strip_test_modules_and_comments(planted_crate));
        assert!(
            miss == Some(message),
            "planted pub(crate) fn build< on a private copy was not refused (got {miss:?})"
        );
        let planted_pub = "pub fn build<const ADOPT_LAST_COLUMN: bool>() {}\n";
        let miss_pub = build_visibility_miss(&strip_test_modules_and_comments(planted_pub));
        assert!(
            miss_pub == Some(message),
            "planted pub fn build< on a private copy was not refused (got {miss_pub:?})"
        );
        let private_fn = "fn build<const ADOPT_LAST_COLUMN: bool>() {}\n";
        assert_eq!(
            build_visibility_miss(&strip_test_modules_and_comments(private_fn)),
            None
        );
        let seam = "\
#[cfg(test)]\n\
pub(crate) fn build_for_client_tests<const ADOPT_LAST_COLUMN: bool>() {\n\
    let _ = Self::build::<ADOPT_LAST_COLUMN>;\n\
}\n\
fn build<const ADOPT_LAST_COLUMN: bool>() {}\n";
        let prod_seam = strip_test_modules_and_comments(seam);
        assert!(
            !prod_seam.contains("build_for_client_tests"),
            "cfg(test) seam stayed in production source: {prod_seam}"
        );
        assert_eq!(build_visibility_miss(&prod_seam), None);

        let width_rs =
            std::fs::read_to_string(repo_root().join("crates/hoh-width/src/lib.rs")).unwrap();
        let prod_width = strip_test_modules_and_comments(&width_rs);
        assert_eq!(build_visibility_miss(&prod_width), None);
        assert!(
            !prod_width.contains("build_for_client_tests"),
            "client-test seam is visible in production width.rs"
        );
    }
}

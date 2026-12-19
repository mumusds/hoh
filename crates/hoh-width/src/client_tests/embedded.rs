#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use crate::width::embedded::*;
    use crate::width::*;
    use sha2::{Digest, Sha256};
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .find(|p| {
                p.join("Cargo.lock").is_file() && p.join("tests/fixtures/terminal-width").is_dir()
            })
            .unwrap()
            .to_path_buf()
    }

    /// Discover every committed platform directory under `fixtures_dir` and cross-check against
    /// `manifest.json` `measurements` keys and `embedded_platforms`.
    fn verify_embedded_matches_committed(
        fixtures_dir: &Path,
        embedded_platforms: &[&str],
    ) -> Result<(), String> {
        let mut on_disk = BTreeSet::new();
        for entry in std::fs::read_dir(fixtures_dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            // `ucd` is locked Unicode data. `s4b2-fix1-guard-cases` holds synthetic
            // guard sources the width guard scans; it is not a measured platform.
            if name == "ucd" || name == "s4b2-fix1-guard-cases" {
                continue;
            }
            on_disk.insert(name);
        }
        let manifest: serde_json::Value = serde_json::from_slice(
            &std::fs::read(fixtures_dir.join("manifest.json")).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let in_manifest: BTreeSet<String> = manifest["measurements"]
            .as_object()
            .ok_or("manifest missing measurements object")?
            .keys()
            .cloned()
            .collect();
        let embedded: BTreeSet<String> =
            embedded_platforms.iter().map(|s| (*s).to_owned()).collect();
        if on_disk != in_manifest {
            return Err(format!(
                "committed platform directories {on_disk:?} differ from manifest.json {in_manifest:?}"
            ));
        }
        if embedded != on_disk {
            return Err(format!(
                "embedded platforms {embedded:?} differ from committed platform directories {on_disk:?}"
            ));
        }
        Ok(())
    }

    #[test]
    fn embedded_intersection_loads_all_committed_platforms_and_paths() {
        let x = Intersection::embedded().unwrap();
        let opt_a = build_intersection::<false>().unwrap();
        let opt_b = build_intersection::<true>().unwrap();
        assert_eq!(x, &opt_a);
        assert_eq!(x.cells("a"), Some(1));
        assert_eq!(x.cells("中"), Some(2));
        assert_eq!(opt_a.cells("✈\u{fe0f}"), None);
        assert_eq!(opt_b.cells("✈\u{fe0f}"), Some(2));
        assert!(x.check_fallback().is_empty());
        assert_eq!(
            embedded_table_bytes().len(),
            EMBEDDED_PLATFORMS.len() * crate::width::PATHS.len()
        );
    }

    #[test]
    fn embedded_platforms_match_all_committed_platform_directories_and_manifest() {
        let fixtures = repo_root().join("tests/fixtures/terminal-width");
        verify_embedded_matches_committed(&fixtures, EMBEDDED_PLATFORMS).unwrap();

        // Also confirm every embedded slice is byte-identical to its committed file and manifest sha256.
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(fixtures.join("manifest.json")).unwrap())
                .unwrap();
        for (platform, path, bytes) in embedded_table_bytes() {
            let path_name = match path {
                TerminalPath::Direct => "direct",
                TerminalPath::Ssh => "ssh",
                TerminalPath::Tmux => "tmux",
                TerminalPath::SshTmux => "ssh-tmux",
            };
            let on_disk =
                std::fs::read(fixtures.join(platform).join(format!("{path_name}.json"))).unwrap();
            assert_eq!(bytes, on_disk.as_slice(), "{platform}/{path_name}.json");
            let digest: String = Sha256::digest(bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            assert_eq!(
                digest,
                manifest["measurements"][platform]["tables"][path_name]["sha256"]
                    .as_str()
                    .unwrap(),
                "sha256 mismatch for {platform}/{path_name}.json"
            );
        }

        // Negative proof: adding a new platform directory (as M7 will for Ubuntu 24.04) MUST fail.
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("ucd")).unwrap();
        std::fs::create_dir(tmp.path().join("ubuntu-26.04-x86_64")).unwrap();
        std::fs::create_dir(tmp.path().join("ubuntu-24.04-x86_64")).unwrap();
        std::fs::write(
            tmp.path().join("manifest.json"),
            serde_json::json!({
                "measurements": {
                    "ubuntu-26.04-x86_64": {},
                    "ubuntu-24.04-x86_64": {}
                }
            })
            .to_string(),
        )
        .unwrap();
        let err =
            verify_embedded_matches_committed(tmp.path(), &["ubuntu-26.04-x86_64"]).unwrap_err();
        assert!(
            err.contains("ubuntu-24.04-x86_64"),
            "drift check did not name the new platform directory: {err}"
        );
    }

    /// Advance past a Rust raw string literal (`r"..."`, `r#"..."#`, `br"..."`, `cr"..."`) starting at `i`,
    /// returning the byte index immediately after the closing delimiter, or `None` if `i` is not a raw string.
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

    fn is_forbidden_hint_value(val: &str) -> bool {
        matches!(
            val,
            "TERM"
                | "TMUX"
                | "TMUX_PANE"
                | "STY"
                | "TERM_PROGRAM"
                | "COLORTERM"
                | "LC_ALL"
                | "LC_CTYPE"
                | "LANG"
        ) || val.starts_with("SSH_")
            || val.contains("/proc/self/environ")
    }

    /// Evaluate `concat!(...)` invocations over string AND char literals so split hint literals
    /// like `concat!("TM", "UX")`, `concat!("T", 'M', "UX")`, or
    /// `concat!("/proc/self", '/', "environ")` cannot bypass the source check (T07S4B1-300).
    fn extract_concat_strings(source: &str) -> Vec<String> {
        let mut results = Vec::new();
        let bytes = source.as_bytes();
        let mut search = 0;
        while let Some(rel) = source[search..].find("concat!") {
            let start = search + rel + "concat!".len();
            let mut i = start;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() || bytes[i] != b'(' {
                search = start;
                continue;
            }
            i += 1;
            let mut depth = 1usize;
            let mut joined = String::new();
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'"' {
                    let end = skip_quoted_string(source, i);
                    let inner = &source[i + 1..end.saturating_sub(1)];
                    joined.push_str(inner);
                    i = end;
                } else if let Some(end) = skip_char_literal(source, i) {
                    let lit = &source[i..end];
                    let inner = lit.strip_prefix('b').unwrap_or(lit);
                    if let Some(body) = inner.strip_prefix('\'').and_then(|s| s.strip_suffix('\''))
                    {
                        match body {
                            "\\'" => joined.push('\''),
                            "\\\"" => joined.push('"'),
                            "\\\\" => joined.push('\\'),
                            "\\n" => joined.push('\n'),
                            "\\r" => joined.push('\r'),
                            "\\t" => joined.push('\t'),
                            _ => joined.push_str(body),
                        }
                    }
                    i = end;
                } else if bytes[i] == b'(' {
                    depth += 1;
                    i += 1;
                } else if bytes[i] == b')' {
                    depth -= 1;
                    i += 1;
                } else {
                    i += 1;
                }
            }
            if !joined.is_empty() {
                results.push(joined);
            }
            search = i;
        }
        results
    }

    /// Split Rust source into identifier tokens (ignoring contents of string/char literals).
    fn ident_tokens_outside_literals(source: &str) -> Vec<&str> {
        let bytes = source.as_bytes();
        let n = bytes.len();
        let mut tokens = Vec::new();
        let mut i = 0;
        while i < n {
            if let Some(next) = skip_raw_string(bytes, i) {
                i = next;
                continue;
            }
            if bytes[i] == b'"' {
                i = skip_quoted_string(source, i);
                continue;
            }
            if let Some(next) = skip_char_literal(source, i) {
                i = next;
                continue;
            }
            if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
                let start = i;
                i += 1;
                while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                tokens.push(&source[start..i]);
            } else {
                i += 1;
            }
        }
        tokens
    }

    fn check_no_env_or_path_hints(rel_path: &str, source: &str) -> Vec<String> {
        let prod = strip_test_modules_and_comments(source);
        let forbidden = [
            "std::env",
            "std::fs",
            "std::process",
            "env::var",
            "env::vars",
            "env!(",
            "option_env!(",
            "/proc/self/environ",
            "\"TERM\"",
            "\"TMUX\"",
            "\"TMUX_PANE\"",
            "\"STY\"",
            "\"SSH_",
            "\"TERM_PROGRAM\"",
            "\"COLORTERM\"",
            "\"LC_ALL\"",
            "\"LC_CTYPE\"",
            "\"LANG\"",
        ];
        let mut hits = Vec::new();
        for pat in forbidden {
            if prod.contains(pat) {
                // Literal patterns name content. Report the rule and the length only (G6).
                if pat.starts_with('"') || pat.starts_with('/') {
                    let n = pat.chars().filter(|c| *c != '"').count();
                    hits.push(format!("{rel_path}: rule=G6 literal-hit len={n}"));
                } else {
                    hits.push(format!("{rel_path}: rule=G3 path-hint {pat}"));
                }
            }
        }
        // Catch braced/aliased `use std::{env as host, ...}`, `use core::option_env as ...`,
        // `use std::fs`, `use std::process`, `use core::env`, etc.
        for stmt in prod.split(';') {
            let idents = ident_tokens_outside_literals(stmt);
            if let Some(use_pos) = idents.iter().position(|&t| t == "use") {
                let tail = &idents[use_pos + 1..];
                if matches!(tail.first(), Some(&"std" | &"core")) {
                    for &forbidden_mod in &["env", "option_env", "fs", "process"] {
                        if tail[1..].contains(&forbidden_mod) {
                            hits.push(format!(
                                "{rel_path}: rule=G3 import {}::{forbidden_mod}",
                                tail[0]
                            ));
                        }
                    }
                }
            }
        }
        // Catch `concat!("TM", "UX")`, `concat!("T", 'M', "UX")`, `concat!("/proc/self", '/', "environ")`.
        for joined in extract_concat_strings(&prod) {
            if is_forbidden_hint_value(&joined) {
                hits.push(format!(
                    "{rel_path}: rule=G6 literal-hit len={}",
                    joined.chars().count()
                ));
            }
        }
        // Every `include_bytes!`/`include_str!`/`include!` in production width code MUST take a
        // single plain string literal pointing under `tests/fixtures/terminal-width/` (T07S4B1-300).
        check_include_macros_literal_fixtures(rel_path, &prod, &mut hits);
        // `ADOPTS_LAST_COLUMN_EXCEPTION` must be a plain boolean literal (`false` or `true`),
        // with no `cfg!` expression and no `#[cfg(...)]`/`#[cfg_attr(...)]` attribute (T07S4B1-303).
        check_adopts_constant_literal(rel_path, &prod, &mut hits);
        check_default_deny_tokens(rel_path, &prod, &mut hits);
        hits
    }

    /// G3/G4 tokens the name denylist misses: a macro ident with no `!(`, `cfg!`, a leftover
    /// `#[cfg]` / `#[cfg_attr]`, and a const-generic argument other than the adoption constant.
    fn check_default_deny_tokens(rel_path: &str, prod: &str, hits: &mut Vec<String>) {
        let bytes = prod.as_bytes();
        let n = bytes.len();
        let mut i = 0;
        while i < n {
            if let Some(next) = skip_raw_string(bytes, i) {
                i = next;
                continue;
            }
            if bytes[i] == b'"' {
                i = skip_quoted_string(prod, i);
                continue;
            }
            if let Some(next) = skip_char_literal(prod, i) {
                i = next;
                continue;
            }
            if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
                let start = i;
                i += 1;
                while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let word = &prod[start..i];
                let mut j = i;
                while j < n && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                let bang = j < n && bytes[j] == b'!';
                match word {
                    "option_env" => {
                        hits.push(format!("{rel_path}: rule=G3 option_env"));
                    }
                    "env" if bang => {
                        hits.push(format!("{rel_path}: rule=G3 env!"));
                    }
                    "include_str" => {
                        hits.push(format!("{rel_path}: rule=G3 include_str"));
                    }
                    "include" if bang => {
                        hits.push(format!("{rel_path}: rule=G3 include!"));
                    }
                    "cfg" if bang => {
                        hits.push(format!("{rel_path}: rule=G4 cfg"));
                    }
                    _ => {}
                }
                continue;
            }
            i += 1;
        }
        if prod.contains("#[cfg") || prod.contains("#[cfg_attr") {
            hits.push(format!("{rel_path}: rule=G4 cfg"));
        }
        if prod.contains("::<true>") || prod.contains("::<false>") || prod.contains("::<{") {
            hits.push(format!("{rel_path}: rule=G4 const-generic"));
        }
    }

    fn check_include_macros_literal_fixtures(rel_path: &str, prod: &str, hits: &mut Vec<String>) {
        let bytes = prod.as_bytes();
        let n = bytes.len();
        let mut i = 0;
        while i < n {
            if let Some(next) = skip_raw_string(bytes, i) {
                i = next;
                continue;
            }
            if bytes[i] == b'"' {
                i = skip_quoted_string(prod, i);
                continue;
            }
            if let Some(next) = skip_char_literal(prod, i) {
                i = next;
                continue;
            }
            if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
                let start = i;
                i += 1;
                while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let word = &prod[start..i];
                if matches!(word, "include_bytes" | "include_str" | "include") {
                    let mut j = i;
                    while j < n && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < n && bytes[j] == b'!' {
                        j += 1;
                        while j < n && bytes[j].is_ascii_whitespace() {
                            j += 1;
                        }
                        if j < n && matches!(bytes[j], b'(' | b'[' | b'{') {
                            let (open, close) = match bytes[j] {
                                b'(' => (b'(', b')'),
                                b'[' => (b'[', b']'),
                                _ => (b'{', b'}'),
                            };
                            let arg_start = j + 1;
                            j += 1;
                            let mut depth = 1usize;
                            while j < n && depth > 0 {
                                if let Some(next) = skip_raw_string(bytes, j) {
                                    j = next;
                                } else if bytes[j] == b'"' {
                                    j = skip_quoted_string(prod, j);
                                } else if let Some(next) = skip_char_literal(prod, j) {
                                    j = next;
                                } else if bytes[j] == open {
                                    depth += 1;
                                    j += 1;
                                } else if bytes[j] == close {
                                    depth -= 1;
                                    j += 1;
                                } else {
                                    j += 1;
                                }
                            }
                            let arg = prod[arg_start..j.saturating_sub(1)].trim();
                            // The only production include is the four committed tables, by exact path (G3).
                            let exact_table = matches!(
                                arg,
                                "\"../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/direct.json\""
                                    | "\"../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/ssh.json\""
                                    | "\"../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/tmux.json\""
                                    | "\"../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/ssh-tmux.json\""
                            );
                            if !(word == "include_bytes" && exact_table) {
                                hits.push(format!(
                                    "{rel_path}: rule=G3 include len={}",
                                    arg.chars().count()
                                ));
                            }
                            i = j;
                            continue;
                        }
                    }
                }
            } else {
                i += 1;
            }
        }
    }

    fn check_adopts_constant_literal(rel_path: &str, prod: &str, hits: &mut Vec<String>) {
        let mut search = 0;
        let mut decl_count = 0usize;
        while let Some(rel) = prod[search..].find("ADOPTS_LAST_COLUMN_EXCEPTION") {
            let at = search + rel;
            let after = at + "ADOPTS_LAST_COLUMN_EXCEPTION".len();
            search = after;
            // Only inspect `const ADOPTS_LAST_COLUMN_EXCEPTION` declarations.
            let prefix = prod[..at].trim_end();
            if !prefix.ends_with("const") {
                continue;
            }
            decl_count += 1;
            // Check immediately preceding attributes (after last `;` or `{` or `}`).
            let item_start = prefix.rfind([';', '{', '}']).map_or(0, |pos| pos + 1);
            let header = &prod[item_start..at];
            if header.contains("#[cfg") || header.contains("#[cfg_attr") {
                hits.push(format!(
                    "{rel_path}: ADOPTS_LAST_COLUMN_EXCEPTION must not carry #[cfg] or #[cfg_attr]"
                ));
            }
            // Extract initializer between `=` and `;`.
            let rest = &prod[after..];
            let Some(semi) = rest.find(';') else {
                hits.push(format!(
                    "{rel_path}: unterminated ADOPTS_LAST_COLUMN_EXCEPTION declaration"
                ));
                continue;
            };
            let decl_tail = &rest[..semi];
            let Some((_, rhs)) = decl_tail.split_once('=') else {
                hits.push(format!(
                    "{rel_path}: ADOPTS_LAST_COLUMN_EXCEPTION missing initializer"
                ));
                continue;
            };
            let rhs = rhs.trim();
            if rhs != "false" && rhs != "true" {
                hits.push(format!(
                    "{rel_path}: rule=G4 adopts-initializer len={}",
                    rhs.chars().count()
                ));
            }
        }
        if decl_count > 1 {
            hits.push(format!(
                "{rel_path}: ADOPTS_LAST_COLUMN_EXCEPTION declared {decl_count} times (must be once)"
            ));
        }
    }

    fn collect_rs_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let p = entry.unwrap().path();
            if p.is_dir() {
                collect_rs_files_recursive(&p, out);
            } else if p.extension().is_some_and(|e| e == "rs") {
                out.push(p);
            }
        }
    }

    fn scan_width_tree(root: &Path) -> (usize, Vec<String>) {
        let mut files = vec![root.join("crates/hoh-client/src/width.rs")];
        collect_rs_files_recursive(&root.join("crates/hoh-client/src/width"), &mut files);
        files.sort();
        let mut hits = Vec::new();
        for path in &files {
            let rel = path.strip_prefix(root).unwrap().to_string_lossy();
            let text = std::fs::read_to_string(path).unwrap();
            hits.extend(check_no_env_or_path_hints(&rel, &text));
        }
        (files.len(), hits)
    }

    #[test]
    fn width_layer_reads_no_env_or_runtime_path_hints() {
        let root = repo_root();
        let (count, hits) = scan_width_tree(&root);
        assert!(count >= 4, "expected width.rs + submodules");
        assert!(
            hits.is_empty(),
            "width layer must not read TERM/TMUX/SSH_*/env hints:\n{}",
            hits.join("\n")
        );

        // Negative proofs: implanted env or path hints MUST fail the guard.
        for sample in [
            "pub fn f() { let _ = std::env::var(\"TMUX\"); }",
            "pub fn f() { let _ = option_env!(\"TERM\"); }",
            "pub fn f() -> &'static str { \"SSH_CONNECTION\" }",
            "pub fn f() -> &'static str { std::env::consts::OS }",
            "pub fn f() -> Option<String> { env::var(\"TERM\").ok() }",
        ] {
            assert!(
                !check_no_env_or_path_hints("synthetic.rs", sample).is_empty(),
                "guard missed forbidden sample: {sample}"
            );
        }
    }

    #[test]
    fn no_path_hint_guard_catches_aliased_env_concat_char_brace_and_nested_dirs() {
        let mut missed = Vec::new();
        for (label, sample) in [
            (
                "mutJ aliased std::{env as host} + concat + TMUX_PANE",
                "use std::{env as host, sync::OnceLock};\npub fn path_hint() -> bool {\n    host::var_os(concat!(\"TM\", \"UX\")).is_some() || host::var_os(\"TMUX_PANE\").is_some()\n}\n",
            ),
            (
                "concat split literal",
                "pub fn f() -> &'static str { concat!(\"TM\", \"UX\") }",
            ),
            (
                "TMUX_PANE literal",
                "pub fn f() -> &'static str { \"TMUX_PANE\" }",
            ),
            ("STY literal", "pub fn f() -> &'static str { \"STY\" }"),
            (
                "/proc/self/environ read",
                "pub fn f() -> bool { std::fs::read(\"/proc/self/environ\").is_ok() }",
            ),
            (
                "char literal open brace in cfg(test) before production env read",
                "#[cfg(test)]\nmod tests {\n    fn brace() { let _ = '{'; }\n}\npub fn prod() { let _ = std::env::var(\"TMUX\"); }\n",
            ),
        ] {
            if check_no_env_or_path_hints("synthetic.rs", sample).is_empty() {
                missed.push(label);
            }
        }

        // Recursive scan proof: a nested file under width/sub/deep/hint.rs must be scanned.
        let tmp = tempfile::tempdir().unwrap();
        let width_root = tmp.path().join("crates/hoh-client/src");
        std::fs::create_dir_all(width_root.join("width/sub/deep")).unwrap();
        std::fs::write(width_root.join("width.rs"), "pub fn clean() {}\n").unwrap();
        std::fs::write(
            width_root.join("width/sub/deep/hint.rs"),
            "pub fn hint() -> Option<String> { std::env::var(\"TMUX\").ok() }\n",
        )
        .unwrap();
        if scan_width_tree(tmp.path()).1.is_empty() {
            missed.push("recursive width/sub/deep/hint.rs");
        }

        assert!(
            missed.is_empty(),
            "no-path-hint guard missed bypass cases: {missed:?}"
        );
    }

    /// T07S4B1-103 on production source (comments and `#[cfg(test)]` items already stripped).
    /// Same two arms and the same message as before ab1e2f06b.
    fn build_visibility_miss(prod_width_rs: &str) -> Option<&'static str> {
        if prod_width_rs.contains("pub(crate) fn build<") || prod_width_rs.contains("pub fn build<")
        {
            Some("T07S4B1-103 Intersection::build::<B> must be private to width")
        } else {
            None
        }
    }

    #[test]
    fn width_source_guard_catches_r2_bypasses_and_pins_constant_and_build_visibility() {
        let mut missed = Vec::new();
        for (label, sample) in [
            (
                "L1 aliased core::option_env + concat! with char literal",
                "use core::option_env as build_var;\npub const HINT: Option<&str> = build_var!(concat!(\"T\", 'M', \"UX\"));\n",
            ),
            (
                "L2 include_str! of concatenated /proc/self/environ path",
                "pub const PROC_ENV: &str = include_str!(concat!(\"/proc/self\", '/', \"environ\"));\n",
            ),
            (
                "non-literal include_bytes! of concatenated fixture path",
                "pub static T: &[u8] = include_bytes!(concat!(\"../../../../tests/fixtures/terminal-width/\", \"ubuntu-26.04-x86_64/direct.json\"));\n",
            ),
            (
                "ADOPTS_LAST_COLUMN_EXCEPTION computed with cfg!(not(debug_assertions))",
                "pub const ADOPTS_LAST_COLUMN_EXCEPTION: bool = cfg!(not(debug_assertions));\n",
            ),
            (
                "ADOPTS_LAST_COLUMN_EXCEPTION gated with #[cfg_attr(...)]",
                "#[cfg_attr(debug_assertions, allow(dead_code))]\npub const ADOPTS_LAST_COLUMN_EXCEPTION: bool = false;\n",
            ),
        ] {
            if check_no_env_or_path_hints("synthetic.rs", sample).is_empty() {
                missed.push(label);
            }
        }

        let width_rs =
            std::fs::read_to_string(repo_root().join("crates/hoh-client/src/width.rs")).unwrap();
        let prod_width_rs = strip_test_modules_and_comments(&width_rs);
        if let Some(message) = build_visibility_miss(&prod_width_rs) {
            missed.push(message);
        }

        assert!(
            missed.is_empty(),
            "width source guard missed S4b-2 bypasses / invariants: {missed:?}"
        );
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
            std::fs::read_to_string(repo_root().join("crates/hoh-client/src/width.rs")).unwrap();
        let prod_width = strip_test_modules_and_comments(&width_rs);
        assert_eq!(build_visibility_miss(&prod_width), None);
        assert!(
            !prod_width.contains("build_for_client_tests"),
            "client-test seam is visible in production width.rs"
        );
    }

    /// Source-only bypasses the denylist does not see: `cfg!`, `#[cfg]`, and macro-wrapped
    /// `option_env` / `include_str` idents (no `option_env!(` / `include_str!(` token).
    #[test]
    fn test_t07s4b2_r100_source_guard_misses_cfg_and_wrapped_macros() {
        let root = repo_root();
        let text = std::fs::read_to_string(
            root.join("tests/fixtures/terminal-width/s4b2-fix1-guard-cases/cases.json"),
        )
        .unwrap();
        let cases: serde_json::Value = serde_json::from_str(&text).unwrap();
        let ids = [
            "P1-cfg-debug_assertions-helper",
            "P2-const-generic-arg",
            "P3-attr-cfg-fn",
            "M2-macro-wrapped-allowed-name",
            "M4-macro-wrapped-include_str-rs",
        ];
        let mut missed = Vec::new();
        for id in ids {
            let width = cases[id]["hoh-client/src/width.rs"].as_str().unwrap_or("");
            assert!(!width.is_empty(), "{id}: fixture has no width.rs");
            if check_no_env_or_path_hints("hoh-client/src/width.rs", width).is_empty() {
                missed.push(id);
            }
        }
        assert!(
            missed.is_empty(),
            "source guard did not reject cfg/wrapped-macro bypasses: {}",
            missed.join(", ")
        );
    }

    /// G5 (vii) / R6: `option_env!` and `env!` of an allowlisted name are still tokens.
    /// The name denylist also emits `rule=G3 path-hint`, so the killer requires the token-arm text.
    #[test]
    fn test_t07s4b2_g5_r6_option_env_of_allowed_name_is_rejected() {
        let option_env = check_no_env_or_path_hints(
            "synthetic.rs",
            "pub const H: Option<&str> = option_env!(\"HOH_BUILD_COMMIT\");\n",
        );
        assert!(
            option_env.iter().any(|h| h.contains("rule=G3 option_env")),
            "token arm missed option_env of an allowlisted name: {option_env:?}"
        );
        let env_bang = check_no_env_or_path_hints(
            "synthetic.rs",
            "pub const V: &str = env!(\"CARGO_PKG_VERSION\");\n",
        );
        assert!(
            env_bang.iter().any(|h| h.contains("rule=G3 env!")),
            "token arm missed env! of an allowlisted name: {env_bang:?}"
        );
    }

    /// G4 only: `cfg!` is not a std path and not a literal.
    #[test]
    fn test_t07s4b2_g4_cfg_bang_is_rejected() {
        let hits = check_no_env_or_path_hints(
            "synthetic.rs",
            "pub fn adopts() -> bool { cfg!(not(debug_assertions)) }\n",
        );
        assert!(hits.iter().any(|h| h.contains("rule=G4")), "{hits:?}");
        assert!(
            hits.iter()
                .all(|h| !h.contains("rule=G1") && !h.contains("rule=G6")),
            "{hits:?}"
        );
    }

    /// G6: a literal hit names the rule and the length, and does not contain the characters.
    #[test]
    fn test_t07s4b2_g6_source_literal_does_not_echo() {
        let hits =
            check_no_env_or_path_hints("synthetic.rs", "pub fn f() -> &'static str { \"TMUX\" }\n");
        assert!(
            hits.iter()
                .any(|h| h.contains("rule=G6") && h.ends_with("len=4")),
            "{hits:?}"
        );
        assert!(
            hits.iter().all(|h| !h.contains("TMUX")),
            "literal content leaked: {hits:?}"
        );
    }

    /// The `<true>` builder is not a public entry (T5). Named clusters still match the oracle
    /// when the last-column exception is adopted. Expected cells come from the oracle.
    #[test]
    fn exception_builder_matches_oracle_for_named_clusters() {
        use crate::width::Drawn;
        use hoh_width_oracle::{IndependentVerdict, RawCommittedTable};
        use std::collections::BTreeMap;

        let opt_b = build_intersection::<true>().unwrap();
        let root = repo_root();
        let corpus: serde_json::Value = serde_json::from_slice(
            &std::fs::read(root.join("tests/fixtures/terminal-width/corpus.json")).unwrap(),
        )
        .unwrap();
        let fixtures = root.join("tests/fixtures/terminal-width");
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(fixtures.join("manifest.json")).unwrap())
                .unwrap();
        let mut raw_tables = Vec::new();
        for platform in manifest["measurements"].as_object().unwrap().keys() {
            for path in ["direct", "ssh", "tmux", "ssh-tmux"] {
                let bytes =
                    std::fs::read(fixtures.join(platform).join(format!("{path}.json"))).unwrap();
                raw_tables.push(RawCommittedTable::from_json_bytes(&bytes));
            }
        }
        let mut clusters: BTreeMap<Vec<u32>, String> = BTreeMap::new();
        for group in corpus["named_clusters"].as_array().unwrap() {
            for entry in group["clusters"].as_array().unwrap() {
                let item: Vec<u32> = entry["code_points"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|hex| u32::from_str_radix(hex.as_str().unwrap(), 16).unwrap())
                    .collect();
                let text: String = item.iter().copied().filter_map(char::from_u32).collect();
                clusters.insert(item, text);
            }
        }
        assert_eq!(clusters.len(), 65);
        for tone in 0x1F3FBu32..=0x1F3FFu32 {
            clusters.insert(vec![tone], char::from_u32(tone).unwrap().to_string());
            let thumb = vec![0x1F44D, tone];
            let text: String = thumb.iter().copied().filter_map(char::from_u32).collect();
            clusters.insert(thumb, text);
        }
        for seq in raw_tables[0].sequences.keys() {
            if seq.iter().any(|cp| (0x1F3FB..=0x1F3FF).contains(cp)) {
                let text: String = seq.iter().copied().filter_map(char::from_u32).collect();
                clusters.insert(seq.clone(), text);
            }
        }

        // Rule 4 written out: `<U+XXXX U+YYYY>`, uppercase, at least four digits.
        let hand_fallback = |cluster: &str| -> String {
            let parts: Vec<String> = cluster
                .chars()
                .map(|c| format!("U+{:04X}", u32::from(c)))
                .collect();
            format!("<{}>", parts.join(" "))
        };

        let mut failures = Vec::new();
        for (item, cluster) in &clusters {
            let verdict = hoh_width_oracle::verdict(item, &raw_tables);
            let want_cells = match verdict {
                IndependentVerdict::Rule3Safe(n) | IndependentVerdict::Decision2Eligible(n) => {
                    Some(n)
                }
                IndependentVerdict::Fallback => None,
            };
            let want_eligible = match verdict {
                IndependentVerdict::Decision2Eligible(n) => Some(n),
                _ => None,
            };
            if opt_b.cells(cluster) != want_cells {
                failures.push(format!(
                    "cells {cluster:?} got {:?} want {want_cells:?}",
                    opt_b.cells(cluster)
                ));
            }
            let want_drawn = match want_cells {
                Some(span) => Drawn::Itself {
                    cluster: cluster.as_str(),
                    span,
                },
                None => Drawn::Fallback(hand_fallback(cluster)),
            };
            if opt_b.draw(cluster) != want_drawn {
                failures.push(format!("draw {cluster:?} got {:?}", opt_b.draw(cluster)));
            }
            if opt_b.last_column_eligible_cells(cluster) != want_eligible {
                failures.push(format!(
                    "eligible {cluster:?} got {:?} want {want_eligible:?}",
                    opt_b.last_column_eligible_cells(cluster)
                ));
            }
        }
        assert!(
            failures.is_empty(),
            "exception builder mismatches:\n{}",
            failures.join("\n")
        );
    }

    /// CR048-001 layout of a span-2 cluster under the `<true>` builder (was `embedded_with::<true>`).
    #[test]
    fn exception_builder_lays_out_vs16_on_the_boundary() {
        use crate::width::{Cell, Placed};

        let ix = build_intersection::<true>().unwrap();
        let cluster = "✈\u{fe0f}";
        let span: u16 = 2;
        let s = usize::from(span);
        assert_eq!(ix.cells(cluster), Some(span));
        for width in [s, s + 1, s + 5, 80, 120, 180] {
            let prefix_len = width - s;
            let line_fit = format!("{}{cluster}Z", "a".repeat(prefix_len));
            let rows = ix.layout(&line_fit, width);
            assert_eq!(rows.len(), 2, "C={width} at C-s");
            assert_eq!(rows[0].len(), width, "C={width} at C-s row 0");
            assert_eq!(
                rows[0][prefix_len],
                Placed {
                    at: prefix_len,
                    cell: Cell::Head { cluster, span },
                }
            );
            assert!(rows[0][(prefix_len + 1)..width].iter().all(|cell| {
                *cell
                    == Placed {
                        at: prefix_len,
                        cell: Cell::Continuation,
                    }
            }));
            assert_eq!(
                rows[1],
                vec![Placed {
                    at: prefix_len + cluster.len(),
                    cell: Cell::Head {
                        cluster: "Z",
                        span: 1,
                    },
                }]
            );

            let prefix_over = width - s + 1;
            let line_wrap = format!("{}{cluster}Z", "a".repeat(prefix_over));
            let rows = ix.layout(&line_wrap, width);
            assert_eq!(rows[0].len(), prefix_over, "C={width} at C-s+1");
            assert!(rows[0].iter().all(|placed| matches!(
                placed.cell,
                Cell::Head {
                    cluster: "a",
                    span: 1
                }
            )));
            assert_eq!(
                rows[1][0],
                Placed {
                    at: prefix_over,
                    cell: Cell::Head { cluster, span },
                }
            );
            assert!(rows[1][1..s].iter().all(|cell| {
                *cell
                    == Placed {
                        at: prefix_over,
                        cell: Cell::Continuation,
                    }
            }));
            let trailing = Placed {
                at: prefix_over + cluster.len(),
                cell: Cell::Head {
                    cluster: "Z",
                    span: 1,
                },
            };
            if width > s {
                assert_eq!(rows[1][s], trailing, "C={width} marker follows the span");
            } else {
                assert_eq!(rows[2][0], trailing, "C={width} marker starts the next row");
            }
            let narrow = s - 1;
            let narrow_rows = ix.layout(cluster, narrow);
            assert!(
                narrow_rows.iter().all(|row| row.len() <= narrow),
                "C={width} narrow row wider than {narrow}"
            );
            let rendered: String = narrow_rows
                .iter()
                .flatten()
                .map(|placed| match placed.cell {
                    Cell::Fallback(ch) => ch,
                    ref other => panic!("expected Fallback, got {other:?}"),
                })
                .collect();
            let hand = {
                let parts: Vec<String> = cluster
                    .chars()
                    .map(|c| format!("U+{:04X}", u32::from(c)))
                    .collect();
                format!("<{}>", parts.join(" "))
            };
            assert_eq!(rendered, hand);
        }
    }
}

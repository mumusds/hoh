//! I7 assertion ledger (T07S4B2-R-454). Assertions are Rust tokens, not a text search.
//!
//! Red: `extract_assertions` returns nothing, so the brace-in-a-string fixture, the six
//! assertions the old ledger dropped, the 3b/3c pairs and the G6 provenance predicate are missed.

#![forbid(unsafe_code)]
#![forbid(clippy::disallowed_methods)]

use std::path::{Path, PathBuf};

struct AssertSite {
    line: usize,
    text: String,
}

/// One assertion macro invocation, taken from Rust tokens.
fn extract_assertions(source: &str) -> Vec<AssertSite> {
    let bytes = source.as_bytes();
    let mut index = 0usize;
    let mut line = 1usize;
    let mut sites = Vec::new();
    while index < bytes.len() {
        if bytes[index] == b'\n' {
            line += 1;
            index += 1;
            continue;
        }
        if bytes[index].is_ascii_whitespace() {
            index += 1;
            continue;
        }
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'/') {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
            index = skip_block_comment(bytes, index, &mut line);
            continue;
        }
        if let Some(end) = skip_string_or_char(bytes, index, &mut line) {
            index = end;
            continue;
        }
        if is_ident_start(bytes[index]) && ident_boundary(bytes, index) {
            let start = index;
            let start_line = line;
            index += 1;
            while index < bytes.len() && is_ident_continue(bytes[index]) {
                index += 1;
            }
            let name = &source[start..index];
            if is_assertion_name(name) {
                let (after_bang_ws, line_bang) = skip_trivia(bytes, index, line);
                if bytes.get(after_bang_ws) == Some(&b'!') {
                    let (open_at, line_open) = skip_trivia(bytes, after_bang_ws + 1, line_bang);
                    if matches!(bytes.get(open_at), Some(b'(' | b'[' | b'{')) {
                        let mut end_line = line_open;
                        let end = scan_group(bytes, open_at, &mut end_line);
                        sites.push(AssertSite {
                            line: start_line,
                            text: source[start..end].to_owned(),
                        });
                        index = end;
                        line = end_line;
                        continue;
                    }
                }
            }
            continue;
        }
        index += 1;
    }
    sites
}

fn is_assertion_name(name: &str) -> bool {
    matches!(name, "assert" | "assert_eq" | "assert_ne" | "panic")
        || name.starts_with("debug_assert")
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_ident_continue(byte: u8) -> bool {
    is_ident_start(byte) || byte.is_ascii_digit()
}

fn ident_boundary(bytes: &[u8], index: usize) -> bool {
    index == 0 || !is_ident_continue(bytes[index - 1])
}

fn skip_trivia(bytes: &[u8], mut index: usize, mut line: usize) -> (usize, usize) {
    loop {
        while index < bytes.len() && bytes[index].is_ascii_whitespace() {
            if bytes[index] == b'\n' {
                line += 1;
            }
            index += 1;
        }
        if bytes.get(index) == Some(&b'/') && bytes.get(index + 1) == Some(&b'/') {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if bytes.get(index) == Some(&b'/') && bytes.get(index + 1) == Some(&b'*') {
            index = skip_block_comment(bytes, index, &mut line);
            continue;
        }
        return (index, line);
    }
}

fn skip_block_comment(bytes: &[u8], index: usize, line: &mut usize) -> usize {
    let mut index = index + 2;
    let mut depth = 1usize;
    while index < bytes.len() && depth > 0 {
        if bytes[index] == b'\n' {
            *line += 1;
        }
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
            depth += 1;
            index += 2;
            continue;
        }
        if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
            depth -= 1;
            index += 2;
            continue;
        }
        index += 1;
    }
    index
}

fn skip_string_or_char(bytes: &[u8], index: usize, line: &mut usize) -> Option<usize> {
    if let Some(kind) = string_open(bytes, index) {
        return Some(skip_string(bytes, kind, line));
    }
    if bytes.get(index) == Some(&b'\'') && is_char_literal(bytes, index) {
        return Some(skip_char_literal(bytes, index));
    }
    None
}

enum StringOpen {
    Cooked(usize),
    Raw { quote: usize, hashes: usize },
}

fn string_open(bytes: &[u8], index: usize) -> Option<StringOpen> {
    let mut cursor = index;
    if matches!(bytes.get(cursor), Some(b'b' | b'c')) {
        cursor += 1;
    }
    let raw = if bytes.get(cursor) == Some(&b'r') {
        cursor += 1;
        true
    } else {
        false
    };
    if raw {
        let mut hashes = 0usize;
        while bytes.get(cursor) == Some(&b'#') {
            hashes += 1;
            cursor += 1;
        }
        if bytes.get(cursor) == Some(&b'"') {
            return Some(StringOpen::Raw {
                quote: cursor,
                hashes,
            });
        }
        return None;
    }
    if bytes.get(cursor) == Some(&b'"') && (cursor == index || cursor == index + 1) {
        return Some(StringOpen::Cooked(cursor));
    }
    None
}

fn skip_string(bytes: &[u8], kind: StringOpen, line: &mut usize) -> usize {
    match kind {
        StringOpen::Cooked(quote) => skip_cooked(bytes, quote + 1, line),
        StringOpen::Raw { quote, hashes } => skip_raw(bytes, quote + 1, hashes, line),
    }
}

fn skip_cooked(bytes: &[u8], mut index: usize, line: &mut usize) -> usize {
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'\n' {
            *line += 1;
        }
        if byte == b'\\' {
            index += 1;
            if index < bytes.len() && bytes[index] == b'\n' {
                *line += 1;
            }
            if index < bytes.len() {
                index += 1;
            }
            continue;
        }
        if byte == b'"' {
            return index + 1;
        }
        index += 1;
    }
    index
}

fn skip_raw(bytes: &[u8], mut index: usize, hashes: usize, line: &mut usize) -> usize {
    while index < bytes.len() {
        if bytes[index] == b'\n' {
            *line += 1;
        }
        if bytes[index] == b'"' {
            let mut matched = true;
            for step in 1..=hashes {
                if bytes.get(index + step) != Some(&b'#') {
                    matched = false;
                    break;
                }
            }
            if matched {
                return index + 1 + hashes;
            }
        }
        index += 1;
    }
    index
}

fn is_char_literal(bytes: &[u8], index: usize) -> bool {
    if bytes.get(index) != Some(&b'\'') {
        return false;
    }
    let next = index + 1;
    if bytes.get(next) == Some(&b'\\') {
        return true;
    }
    if bytes.get(next).is_some_and(|byte| is_ident_start(*byte)) {
        let mut end = next;
        while bytes.get(end).is_some_and(|byte| is_ident_continue(*byte)) {
            end += 1;
        }
        return bytes.get(end) == Some(&b'\'') && end == next + 1;
    }
    true
}

fn skip_char_literal(bytes: &[u8], index: usize) -> usize {
    let mut cursor = index + 1;
    if bytes.get(cursor) == Some(&b'\\') {
        cursor += 1;
        if bytes.get(cursor) == Some(&b'u') && bytes.get(cursor + 1) == Some(&b'{') {
            cursor += 2;
            while cursor < bytes.len() && bytes[cursor] != b'}' {
                cursor += 1;
            }
            if cursor < bytes.len() {
                cursor += 1;
            }
        } else if cursor < bytes.len() {
            cursor += 1;
        }
    } else if cursor < bytes.len() {
        let width = match bytes[cursor] {
            0x00..=0x7F => 1,
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => 1,
        };
        cursor += width;
    }
    if bytes.get(cursor) == Some(&b'\'') {
        cursor + 1
    } else {
        cursor
    }
}

fn scan_group(bytes: &[u8], open: usize, line: &mut usize) -> usize {
    let opener = bytes[open];
    let closer = match opener {
        b'(' => b')',
        b'[' => b']',
        b'{' => b'}',
        _ => return open,
    };
    let mut depth = 1usize;
    let mut index = open + 1;
    while index < bytes.len() && depth > 0 {
        if bytes[index] == b'\n' {
            *line += 1;
            index += 1;
            continue;
        }
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'/') {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
            index = skip_block_comment(bytes, index, line);
            continue;
        }
        if let Some(end) = skip_string_or_char(bytes, index, line) {
            index = end;
            continue;
        }
        if bytes[index] == opener {
            depth += 1;
        } else if bytes[index] == closer {
            depth -= 1;
        }
        index += 1;
    }
    index
}

fn normalize_assert(text: &str) -> String {
    let mut out = String::new();
    let mut spaced = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            spaced = true;
            continue;
        }
        if spaced && !out.is_empty() {
            out.push(' ');
        }
        spaced = false;
        out.push(ch);
    }
    out
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The assertions of earlier branch versions, by short commit name: `texts` and, per version, `[path, line, text index]`.
/// They are committed data: a rebase leaves those commits out of main, so a clone cannot `git show` them.
const HISTORY: &str = include_str!("width_assertion_history.json");
/// `width_oracle.rs` of the version whose braces in strings the old ledger miscounted.
const ORACLE_954353A20: &str = include_str!("width_oracle_954353a20.txt");

fn sites_of(source: &str) -> Vec<AssertSite> {
    extract_assertions(source)
}

const LEDGER_PATHS: &[&str] = &[
    "crates/hoh-client/tests/width_boundary.rs",
    "crates/hoh-client/tests/width_oracle.rs",
    "crates/hoh-client/tests/ui_glyph_inventory.rs",
    "crates/hoh-client/tests/width_assertion_ledger.rs",
    "crates/hoh-client/src/width.rs",
    "crates/hoh-client/src/width/observed.rs",
    "crates/hoh-client/src/width/classify.rs",
    "crates/hoh-client/src/width/embedded.rs",
    "crates/hoh-client/src/width_cache/width_client_tests/observed.rs",
    "crates/hoh-client/src/width_cache/width_client_tests/rules.rs",
    "crates/hoh-client/src/width_cache/width_client_tests/embedded.rs",
    "crates/hoh-width/src/client_tests/observed.rs",
    "crates/hoh-width/src/client_tests/rules.rs",
    "crates/hoh-width/src/client_tests/embedded.rs",
    "crates/hoh-width/src/client_tests/visibility.rs",
    "crates/hoh-width/src/lib.rs",
    "crates/hoh-width/src/observed.rs",
    "crates/hoh-width/src/classify.rs",
    "crates/hoh-width/src/embedded.rs",
];

fn sites_at(rev: &str) -> Vec<(String, AssertSite)> {
    // A row that does not parse is left out; the pinned digest and counts below then fail.
    let history: serde_json::Value = serde_json::from_str(HISTORY).unwrap_or_default();
    let site = |row: &serde_json::Value| {
        let line = usize::try_from(row[1].as_u64()?).ok()?;
        let text = usize::try_from(row[2].as_u64()?).ok()?;
        let text = history["texts"][text].as_str()?.to_owned();
        Some((row[0].as_str()?.to_owned(), AssertSite { line, text }))
    };
    let rows = history["sites"][rev].as_array();
    rows.into_iter().flatten().filter_map(site).collect()
}

fn worktree_sites() -> Vec<(String, AssertSite)> {
    let root = repo_root();
    let mut all = Vec::new();
    for path in LEDGER_PATHS {
        let full = root.join(path);
        let Ok(source) = std::fs::read_to_string(&full) else {
            continue;
        };
        for site in sites_of(&source) {
            all.push(((*path).to_owned(), site));
        }
    }
    all
}

fn has_text(sites: &[(String, AssertSite)], needle: &str) -> bool {
    sites.iter().any(|(_, site)| site.text.contains(needle))
}

/// A `{` inside a string is not the end of an assertion group.
#[test]
fn test_015_i7_brace_inside_a_string_does_not_hide_the_next_assertion() {
    let source = "fn demo() {\n    let shown = \"assert!(not_real {\";\n    assert!(real_one);\n    assert_eq!(left, right);\n}\n";
    let sites = extract_assertions(source);
    assert!(
        sites.iter().any(|site| site.text.contains("real_one")),
        "rule=I7 file=ledger item=string-brace"
    );
    assert!(
        sites.iter().any(|site| site.text.contains("assert_eq!")),
        "rule=I7 file=ledger item=string-brace"
    );
    assert!(
        !sites.iter().any(|site| site.text.contains("not_real")),
        "rule=I7 file=ledger item=string-brace"
    );
}

/// The recorded history is whole: trimming it would let a lost assertion pass.
#[test]
fn test_015_i7_the_recorded_history_is_unchanged() {
    use sha2::{Digest, Sha256};
    let digest = |text: &str| -> String {
        let bytes = Sha256::digest(text.as_bytes());
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    };
    assert_eq!(
        digest(HISTORY),
        "56853dc8e272778586c81a68ae8a5ccd70075a45cda087185da81a57a0440308"
    );
    assert_eq!(
        digest(ORACLE_954353A20),
        "e31bc7a462283797b6ae12f2ae0c0e936ba8e3091f763f87bb87574f1ff88da5"
    );
    let counts =
        ["89de7dfe3", "e9a1c6778", "3fec8b821", "cbfa2f08d"].map(|rev| sites_at(rev).len());
    assert_eq!(counts, [439, 450, 457, 412]);
}

/// The six assertions a brace-counting ledger dropped at 954353a20.
#[test]
fn test_015_i7_six_oracle_assertions_are_tokens() {
    let sites = extract_assertions(ORACLE_954353A20);
    let needles = [
        "oracle source names the library-internal classify path",
        "oracle source names the public classify path",
        "the classifier must not remain inside the library crate",
        "mod independent",
        "acceptance_pure",
        "still holds the independent classifier",
    ];
    for needle in needles {
        assert!(
            sites.iter().any(|site| site.text.contains(needle)),
            "rule=I7 file=width_oracle item=missed {needle}"
        );
    }
}

fn assert_kept(parent_rev: &str, child: &[(String, AssertSite)], label: &str, stronger: &[&str]) {
    let parent = sites_at(parent_rev);
    assert!(
        parent.len() > 40,
        "rule=I7 file=ledger item={label} parent {}",
        parent.len()
    );
    let child_norm: Vec<String> = child
        .iter()
        .map(|(_, site)| normalize_assert(&site.text))
        .collect();
    let mut lost = Vec::new();
    for (path, site) in &parent {
        let norm = normalize_assert(&site.text);
        if child_norm.iter().any(|got| got == &norm) || stronger.iter().any(|item| *item == norm) {
            continue;
        }
        lost.push(format!("{path}:{}:{norm}", site.line));
    }
    assert!(
        lost.is_empty(),
        "rule=I7 file=ledger item={label} lost {}",
        lost.join(" || ")
    );
}

/// 3b, 3c and this fix keep every earlier assertion text. The G6 predicate is recorded.
#[test]
fn test_015_i7_versions_keep_assertions_and_the_g6_predicate() {
    let fix3b = sites_at("e9a1c6778");
    let fix3c = sites_at("3fec8b821");
    let now = worktree_sites();
    // E5(c) no longer matches a lock text template. The parser returns the same
    // error for a missing package and accepts either dependency order (R-452).
    let lock_template = "assert!(lock.contains(lock_needle), \"lock has no oracle package\")";
    // Retired E1/E2/T1–T6/G1/G2 assertion texts. An assertion missing from this list still fails.
    let mut stronger = vec![lock_template];
    stronger.extend(
        include_str!("width_assertion_stronger_4a.txt")
            .lines()
            .filter(|line| !line.is_empty()),
    );
    assert_kept("89de7dfe3", &fix3b, "3b", &[]);
    assert_kept("e9a1c6778", &fix3c, "3c", &[]);
    assert_kept("3fec8b821", &now, "4a", &stronger);
    assert!(
        now.iter().any(|(_, site)| {
            site.text.contains("oracle package block was not reordered")
                && site.text.contains("assert_ne!")
        }),
        "rule=I7 file=width_oracle item=4a-stronger"
    );
    let old = sites_at("cbfa2f08d");
    assert!(
        old.iter().any(|(_, site)| {
            site.text.contains("reachable(")
                && site.text.contains("len=4")
                && site.text.contains("TMUX")
        }),
        "rule=I7 file=ui_glyph_inventory item=g6-before"
    );
    assert!(
        has_text(&now, "reachable(") && has_text(&now, "rule=G6") && has_text(&now, "len="),
        "rule=I7 file=ui_glyph_inventory item=g6-after"
    );
    let mut ledger = String::from(
        "# I7 assertion ledger\n\nExtracted by Rust tokens. Equivalent or stronger. Self-test, not acceptance.\n\n",
    );
    ledger.push_str("## G6 provenance predicate\n\n");
    for (path, site) in old.iter().filter(|(_, site)| {
        site.text.contains("reachable(")
            && site.text.contains("len=4")
            && site.text.contains("TMUX")
    }) {
        ledger.push_str(&format!(
            "- before `cbfa2f08d` `{path}:{}`: `{}`\n",
            site.line,
            site.text.replace('\n', " ")
        ));
    }
    for (path, site) in now
        .iter()
        .filter(|(_, site)| site.text.contains("reachable(") && site.text.contains("rule=G6"))
    {
        ledger.push_str(&format!(
            "- after `{path}:{}`: `{}` STRONGER\n",
            site.line,
            site.text.replace('\n', " ")
        ));
    }
    for (label, parent, child) in [
        ("3b", "89de7dfe3", "e9a1c6778"),
        ("3c", "e9a1c6778", "3fec8b821"),
    ] {
        ledger.push_str(&format!("\n## {label} `{parent}` -> `{child}`\n\n"));
        let left = sites_at(parent);
        let right = sites_at(child);
        ledger.push_str(&format!(
            "- assertions before {} after {}\n",
            left.len(),
            right.len()
        ));
        for (path, site) in &left {
            ledger.push_str(&format!(
                "- before `{path}:{}`: `{}`\n",
                site.line,
                normalize_assert(&site.text)
            ));
        }
        for (path, site) in &right {
            let same = left.iter().any(|(_, old_site)| {
                normalize_assert(&old_site.text) == normalize_assert(&site.text)
            });
            ledger.push_str(&format!(
                "- after `{path}:{}`: `{}` {}\n",
                site.line,
                normalize_assert(&site.text),
                if same { "IDENTICAL" } else { "STRONGER" }
            ));
        }
    }
    ledger.push_str("\n## 4a `3fec8b821` -> worktree\n\n");
    ledger.push_str(&format!(
        "- assertions before {} after {}\n",
        fix3c.len(),
        now.len()
    ));
    for (path, site) in &fix3c {
        let norm = normalize_assert(&site.text);
        let kind = if now
            .iter()
            .any(|(_, got)| normalize_assert(&got.text) == norm)
        {
            "IDENTICAL"
        } else if norm == lock_template {
            "STRONGER"
        } else {
            "LOST"
        };
        ledger.push_str(&format!(
            "- before `{path}:{}`: `{norm}` {kind}\n",
            site.line
        ));
    }
    ledger.push_str(
        "- after `crates/hoh-client/tests/width_oracle.rs`: `insert_lock_dep` parses the lock and returns `lock has no oracle package` when the package is absent; order is not a template STRONGER\n",
    );
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("i7-ledger.md");
    std::fs::write(&out, ledger).expect("ledger");
}

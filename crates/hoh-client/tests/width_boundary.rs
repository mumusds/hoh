//! Width's boundary, drawn by the compiler (T1–T5).
//!
//! The standalone crate is built in a private target directory so this test does not take the
//! workspace target lock. Failure text names the rule, the file and the item, and does not print
//! environment-variable values.

#![forbid(unsafe_code)]
#![forbid(clippy::disallowed_methods)]

// Amendment 5's identity proof names `alloc::sync::Arc` directly.
extern crate alloc;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Scratch lives on the worktree filesystem. `/tmp` is a small tmpfs and cannot hold a
/// private hoh-client target directory.
fn scratch_root() -> PathBuf {
    repo_root().join(".hoh-dev/self-tests/m4t07/s4b2/fix3/tmp")
}

/// Refresh the guard mirror after editing `crates/hoh-client/src/width*`.
/// The identity test prints this command and never file content (T1', T8).
const MIRROR_COPY: &str = "cp crates/hoh-client/src/width.rs tools/width-nostd/src/width.rs && cp -a crates/hoh-client/src/width/. tools/width-nostd/src/width/";

fn width_sources(root: &Path) -> Vec<PathBuf> {
    let mut files = vec![root.join("crates/hoh-client/src/width.rs")];
    let dir = root.join("crates/hoh-client/src/width");
    let mut extra = Vec::new();
    collect_rs(&dir, &mut extra);
    extra.sort();
    files.extend(extra);
    files
}

fn mirror_sources(root: &Path) -> Vec<PathBuf> {
    let mut files = vec![root.join("tools/width-nostd/src/width.rs")];
    let dir = root.join("tools/width-nostd/src/width");
    let mut extra = Vec::new();
    collect_rs(&dir, &mut extra);
    extra.sort();
    files.extend(extra);
    files
}

fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    for entry in entries {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if path.is_dir() {
            collect_rs(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn tables(root: &Path) -> [PathBuf; 4] {
    let base = root.join("tests/fixtures/terminal-width/ubuntu-26.04-x86_64");
    [
        base.join("direct.json"),
        base.join("ssh.json"),
        base.join("tmux.json"),
        base.join("ssh-tmux.json"),
    ]
}

/// Tokens of Rust source. Comments, string literals and character literals are not tokens.
/// Lifetimes (`'static`) are skipped, so the identifier `static` is only the item keyword.
fn tokenize(src: &str) -> Vec<String> {
    let bytes = src.as_bytes();
    let mut index = 0;
    let mut tokens = Vec::new();
    while index < bytes.len() {
        if let Some(next) = skip_trivia_or_literal(src, index) {
            index = next;
            continue;
        }
        let byte = bytes[index];
        if byte.is_ascii_alphabetic() || byte == b'_' {
            let start = index;
            index += 1;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
            {
                index += 1;
            }
            tokens.push(src[start..index].to_owned());
            continue;
        }
        let ch = src[index..].chars().next().unwrap_or('\u{FFFD}');
        let len = ch.len_utf8();
        tokens.push(src[index..index + len].to_owned());
        index += len;
    }
    tokens
}

fn skip_trivia_or_literal(src: &str, index: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    if index >= bytes.len() {
        return None;
    }
    if bytes[index].is_ascii_whitespace() {
        return Some(index + 1);
    }
    if bytes[index] == b'/' && index + 1 < bytes.len() && bytes[index + 1] == b'/' {
        let mut next = index + 2;
        while next < bytes.len() && bytes[next] != b'\n' {
            next += 1;
        }
        return Some(next);
    }
    if bytes[index] == b'/' && index + 1 < bytes.len() && bytes[index + 1] == b'*' {
        let mut next = index + 2;
        while next + 1 < bytes.len() && !(bytes[next] == b'*' && bytes[next + 1] == b'/') {
            next += 1;
        }
        return Some((next + 2).min(bytes.len()));
    }
    if bytes[index] == b'\'' {
        return Some(skip_lifetime_or_char(src, index));
    }
    skip_string(src, index)
}

fn skip_lifetime_or_char(src: &str, index: usize) -> usize {
    let bytes = src.as_bytes();
    let next = index + 1;
    if next >= bytes.len() {
        return bytes.len();
    }
    // '\n', '\'', '\\' — a character literal, never a lifetime.
    if bytes[next] == b'\\' {
        let mut end = next + 2;
        while end < bytes.len() && bytes[end] != b'\'' {
            end += 1;
        }
        return (end + 1).min(bytes.len());
    }
    // '中' and 'a' are character literals: one scalar, then a closing quote.
    // 'static is a lifetime: an identifier and no closing quote.
    let Some(ch) = src[next..].chars().next() else {
        return bytes.len();
    };
    let after = next + ch.len_utf8();
    if bytes.get(after) == Some(&b'\'') {
        return after + 1;
    }
    if ch.is_ascii_alphabetic() || ch == '_' {
        let mut end = after;
        while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
            end += 1;
        }
        return end;
    }
    after
}

fn skip_string(src: &str, index: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut cursor = index;
    if bytes.get(cursor) == Some(&b'b') || bytes.get(cursor) == Some(&b'c') {
        cursor += 1;
    }
    let raw = bytes.get(cursor) == Some(&b'r');
    if raw {
        cursor += 1;
    }
    if !raw && bytes.get(cursor) != Some(&b'"') {
        return None;
    }
    let mut hashes = 0;
    if raw {
        while bytes.get(cursor) == Some(&b'#') {
            hashes += 1;
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b'"') {
            return None;
        }
    }
    cursor += 1;
    if raw {
        let closer = format!("\"{}", "#".repeat(hashes));
        let rest = src.get(cursor..)?;
        let at = rest.find(&closer)?;
        return Some(cursor + at + closer.len());
    }
    while cursor < bytes.len() {
        if bytes[cursor] == b'\\' {
            cursor += 2;
            continue;
        }
        if bytes[cursor] == b'"' {
            return Some(cursor + 1);
        }
        cursor += 1;
    }
    Some(bytes.len())
}

const FORBIDDEN_TOKENS: &[&str] = &[
    "cfg",
    "cfg_attr",
    "cfg_select",
    "debug_assertions",
    "overflow_checks",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
];

const ITEM_KEYWORDS: &[&str] = &[
    "fn",
    "struct",
    "enum",
    "mod",
    "impl",
    "trait",
    "type",
    "const",
    "static",
    "use",
    "union",
    "extern",
    "async",
    "unsafe",
    "macro_rules",
];

fn is_item_keyword(token: &str) -> bool {
    ITEM_KEYWORDS.contains(&token)
}

fn is_ident_token(token: &str) -> bool {
    let mut chars = token.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {
            chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        }
        _ => false,
    }
}

/// The item a T4 hit belongs to. An attribute looks ahead to the next item's name
/// (`item=kept`, never the keyword `fn`). A token already inside a body, where `;`
/// or `{` comes before the next item keyword, keeps the enclosing item.
fn t4_item_name(tokens: &[String], index: usize, enclosing: &str) -> String {
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut brace = 0i32;
    let mut cursor = index + 1;
    while cursor < tokens.len() {
        match tokens[cursor].as_str() {
            "(" => paren += 1,
            ")" if paren > 0 => paren -= 1,
            "[" => bracket += 1,
            "]" if bracket > 0 => bracket -= 1,
            "{" if paren == 0 && bracket == 0 && brace == 0 => return enclosing.to_owned(),
            "{" => brace += 1,
            "}" if brace == 0 => return enclosing.to_owned(),
            "}" => brace -= 1,
            ";" if paren == 0 && bracket == 0 && brace == 0 => return enclosing.to_owned(),
            token if paren == 0 && bracket == 0 && brace == 0 && is_item_keyword(token) => {
                return tokens
                    .get(cursor + 1)
                    .filter(|name| is_ident_token(name))
                    .map_or_else(|| enclosing.to_owned(), Clone::clone);
            }
            _ => {}
        }
        cursor += 1;
    }
    enclosing.to_owned()
}

/// `#[cfg(test)]` immediately before an item. Returns the index of `cfg` when the pattern matches.
fn accepted_cfg_test(tokens: &[String], hash_at: usize) -> Option<usize> {
    let pattern = ["#", "[", "cfg", "(", "test", ")", "]"];
    let window = tokens.get(hash_at..hash_at + pattern.len())?;
    if window
        .iter()
        .map(String::as_str)
        .zip(pattern)
        .any(|(got, want)| got != want)
    {
        return None;
    }
    let mut cursor = hash_at + pattern.len();
    loop {
        if tokens.get(cursor).map(String::as_str) == Some("#")
            && tokens.get(cursor + 1).map(String::as_str) == Some("[")
        {
            cursor += 2;
            let mut depth = 1;
            while cursor < tokens.len() && depth > 0 {
                match tokens[cursor].as_str() {
                    "[" => depth += 1,
                    "]" => depth -= 1,
                    _ => {}
                }
                cursor += 1;
            }
            continue;
        }
        break;
    }
    if tokens.get(cursor).map(String::as_str) == Some("pub") {
        cursor += 1;
        if tokens.get(cursor).map(String::as_str) == Some("(") {
            let mut depth = 0;
            while cursor < tokens.len() {
                match tokens[cursor].as_str() {
                    "(" => depth += 1,
                    ")" => {
                        depth -= 1;
                        cursor += 1;
                        if depth == 0 {
                            break;
                        }
                        continue;
                    }
                    _ => {}
                }
                cursor += 1;
            }
        }
    }
    if tokens
        .get(cursor)
        .is_some_and(|token| is_item_keyword(token))
    {
        Some(hash_at + 2)
    } else {
        None
    }
}

fn token_violations(file: &str, src: &str) -> Vec<String> {
    let tokens = tokenize(src);
    let mut accepted = vec![false; tokens.len()];
    let mut index = 0;
    while index < tokens.len() {
        if let Some(cfg_at) = accepted_cfg_test(&tokens, index) {
            accepted[cfg_at] = true;
        }
        index += 1;
    }
    let mut enclosing = vec!["unknown".to_owned(); tokens.len()];
    let mut current = "unknown".to_owned();
    for (at, token) in tokens.iter().enumerate() {
        if is_item_keyword(token)
            && let Some(name) = tokens.get(at + 1).filter(|name| is_ident_token(name))
        {
            current = (*name).clone();
        }
        enclosing[at] = current.clone();
    }
    let mut hits = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if accepted[index] || !FORBIDDEN_TOKENS.contains(&token.as_str()) {
            continue;
        }
        let item = t4_item_name(&tokens, index, &enclosing[index]);
        hits.push(format!("rule=T4 file={file} item={item}"));
    }
    hits
}

fn static_items(file: &str, src: &str) -> Vec<String> {
    tokenize(src)
        .into_iter()
        .filter(|token| token == "static")
        .map(|_| format!("rule=T1 file={file} item=static"))
        .collect()
}

/// Smallest allowlist. Each entry is an item path and the reason it cannot carry
/// behaviour chosen outside width. Empty: the current width sources need none.
const E2_ALLOW: &[(&str, &str)] = &[];

fn e2_allowed(item: &str) -> bool {
    E2_ALLOW.iter().any(|(name, _reason)| *name == item)
}

fn ident_after(tokens: &[String], index: usize) -> Option<&str> {
    let name = tokens.get(index + 1)?;
    if is_ident_token(name) {
        Some(name.as_str())
    } else {
        None
    }
}

fn signature_end(tokens: &[String], start: usize) -> usize {
    let mut angle = 0i32;
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut index = start;
    while index < tokens.len() {
        match tokens[index].as_str() {
            "<" => angle += 1,
            ">" if angle > 0 => angle -= 1,
            "(" => paren += 1,
            ")" if paren > 0 => paren -= 1,
            "[" => bracket += 1,
            "]" if bracket > 0 => bracket -= 1,
            "{" | ";" if angle == 0 && paren == 0 && bracket == 0 => return index,
            _ => {}
        }
        index += 1;
    }
    tokens.len()
}

fn skip_item_body(tokens: &[String], end: usize) -> usize {
    if tokens.get(end).map(String::as_str) != Some("{") {
        return if end < tokens.len() { end + 1 } else { end };
    }
    let mut depth = 0i32;
    let mut index = end;
    while index < tokens.len() {
        match tokens[index].as_str() {
            "{" => depth += 1,
            "}" => {
                depth -= 1;
                if depth == 0 {
                    return index + 1;
                }
            }
            _ => {}
        }
        index += 1;
    }
    tokens.len()
}

fn prev_is_const(tokens: &[String], index: usize) -> bool {
    index
        .checked_sub(1)
        .and_then(|at| tokens.get(at))
        .is_some_and(|token| token == "const")
}

/// A signature, field, or alias type that can carry behaviour chosen outside width.
fn region_carries_behaviour(region: &[String]) -> bool {
    let mut angle = 0i32;
    let mut paren = 0i32;
    let mut where_clause = false;
    for (index, token) in region.iter().enumerate() {
        match token.as_str() {
            "<" => angle += 1,
            ">" if angle > 0 => angle -= 1,
            "(" => paren += 1,
            ")" if paren > 0 => paren -= 1,
            "where" if paren == 0 => where_clause = true,
            "dyn" => return true,
            "impl" if index != 0 => {
                if region
                    .get(index + 1)
                    .is_some_and(|next| is_ident_token(next))
                {
                    return true;
                }
            }
            "fn" if region.get(index + 1).map(String::as_str) == Some("(") => return true,
            "Fn" | "FnMut" | "FnOnce" => return true,
            name if is_ident_token(name)
                && (angle > 0 || where_clause)
                && region.get(index + 1).map(String::as_str) == Some(":")
                && !prev_is_const(region, index) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn impl_header_carries_bound(header: &[String]) -> bool {
    let mut angle = 0i32;
    let mut where_clause = false;
    for (index, token) in header.iter().enumerate() {
        match token.as_str() {
            "<" => angle += 1,
            ">" if angle > 0 => angle -= 1,
            "where" => where_clause = true,
            name if is_ident_token(name)
                && (angle > 0 || where_clause)
                && header.get(index + 1).map(String::as_str) == Some(":")
                && !prev_is_const(header, index) =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn impl_item_label(header: &[String]) -> &str {
    if let Some(at) = header.iter().position(|token| token == "for")
        && let Some(name) = header.get(at + 1).filter(|token| is_ident_token(token))
    {
        return name.as_str();
    }
    header
        .iter()
        .skip(1)
        .find(|token| is_ident_token(token))
        .map_or("impl", String::as_str)
}

fn type_region_end(tokens: &[String], start: usize, kind: &str) -> usize {
    if kind == "const" {
        let mut angle = 0i32;
        let mut index = start;
        while index < tokens.len() {
            match tokens[index].as_str() {
                "<" => angle += 1,
                ">" if angle > 0 => angle -= 1,
                "=" | ";" if angle == 0 => return index,
                _ => {}
            }
            index += 1;
        }
        return tokens.len();
    }
    let header = signature_end(tokens, start);
    if matches!(kind, "struct" | "enum" | "union")
        && tokens.get(header).map(String::as_str) == Some("{")
    {
        return skip_item_body(tokens, header);
    }
    header
}

/// E2. Closed width API, decided on the token stream. A hit names the item, never its text.
fn closed_api_violations(file: &str, src: &str) -> Vec<String> {
    let tokens = tokenize(src);
    let skipped = mark_cfg_test_items(&tokens);
    let mut hits = Vec::new();
    let mut index = 0usize;
    while index < tokens.len() {
        if skipped[index] {
            index += 1;
            continue;
        }
        let token = tokens[index].as_str();
        if token == "trait" {
            let name = ident_after(&tokens, index).unwrap_or("trait");
            if !e2_allowed(name) {
                hits.push(format!("rule=E2 file={file} item={name}"));
            }
            index += 1;
            continue;
        }
        if token == "fn" && ident_after(&tokens, index).is_some() {
            let name = ident_after(&tokens, index).unwrap_or("fn");
            let end = signature_end(&tokens, index);
            if !e2_allowed(name) && region_carries_behaviour(&tokens[index..end]) {
                hits.push(format!("rule=E2 file={file} item={name}"));
            }
            index = skip_item_body(&tokens, end);
            continue;
        }
        if token == "impl" {
            let end = signature_end(&tokens, index);
            let name = impl_item_label(&tokens[index..end]);
            if !e2_allowed(name) && impl_header_carries_bound(&tokens[index..end]) {
                hits.push(format!("rule=E2 file={file} item={name}"));
            }
            index = end;
            continue;
        }
        if matches!(token, "struct" | "enum" | "union" | "type" | "const") {
            let name = ident_after(&tokens, index).unwrap_or(token);
            let end = type_region_end(&tokens, index, token);
            if !e2_allowed(name) && region_carries_behaviour(&tokens[index..end]) {
                hits.push(format!("rule=E2 file={file} item={name}"));
            }
            index = end;
            continue;
        }
        index += 1;
    }
    hits.sort();
    hits.dedup();
    hits
}

/// Mark every token of a `#[cfg(test)]` item, including its body.
fn mark_cfg_test_items(tokens: &[String]) -> Vec<bool> {
    let mut skipped = vec![false; tokens.len()];
    let mut index = 0;
    while index < tokens.len() {
        if accepted_cfg_test(tokens, index).is_some() {
            let mut cursor = index;
            let mut seen_item = false;
            let mut depth = 0i32;
            let mut started = false;
            while cursor < tokens.len() {
                let token = tokens[cursor].as_str();
                if !seen_item && is_item_keyword(token) {
                    seen_item = true;
                }
                if seen_item && token == "{" {
                    started = true;
                    depth += 1;
                } else if started && token == "}" {
                    depth -= 1;
                    if depth == 0 {
                        for slot in &mut skipped[index..=cursor] {
                            *slot = true;
                        }
                        index = cursor;
                        break;
                    }
                } else if seen_item && !started && token == ";" {
                    for slot in &mut skipped[index..=cursor] {
                        *slot = true;
                    }
                    index = cursor;
                    break;
                }
                cursor += 1;
            }
        }
        index += 1;
    }
    skipped
}

/// T5 on width's own production source: one builder, instantiated with
/// `ADOPTS_LAST_COLUMN_EXCEPTION` (or by forwarding that const parameter).
/// `#[cfg(test)]` items are not production. A `const` parameter is not a second entry;
/// another `const` item, `true`, `false`, or a const block is.
fn const_generic_production_violations(file: &str, src: &str) -> Vec<String> {
    let tokens = tokenize(src);
    let skipped = mark_cfg_test_items(&tokens);
    let mut consts = BTreeSet::new();
    let mut depth = 0i32;
    let mut angle = 0i32;
    for (cursor, token) in tokens.iter().enumerate() {
        if skipped[cursor] {
            continue;
        }
        match token.as_str() {
            "{" => depth += 1,
            "}" => depth -= 1,
            "<" => angle += 1,
            // `->` is `-` then `>`. A closer only counts while a `<` is open.
            ">" if angle > 0 => angle -= 1,
            "const" if depth == 0 && angle == 0 => {
                if let Some(name) = tokens.get(cursor + 1).map(String::as_str) {
                    let ident = name
                        .chars()
                        .next()
                        .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
                        && name
                            .chars()
                            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_');
                    if ident {
                        consts.insert(name.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    let mut hits = Vec::new();
    let mut item = "unknown".to_owned();
    let mut cursor = 0;
    while cursor < tokens.len() {
        if skipped[cursor] {
            cursor += 1;
            continue;
        }
        if tokens[cursor].as_str() == "fn"
            && let Some(name) = tokens.get(cursor + 1).map(String::as_str)
            && name
                .chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
        {
            item = name.to_owned();
        }
        let turbofish = tokens.get(cursor).map(String::as_str) == Some(":")
            && tokens.get(cursor + 1).map(String::as_str) == Some(":")
            && tokens.get(cursor + 2).map(String::as_str) == Some("<");
        if turbofish && let Some(arg) = tokens.get(cursor + 3).map(String::as_str) {
            let other_const = consts.contains(arg) && arg != "ADOPTS_LAST_COLUMN_EXCEPTION";
            if arg == "true" || arg == "false" || arg == "{" || other_const {
                hits.push(format!("rule=T5 file={file} item={item}"));
            }
        }
        cursor += 1;
    }
    hits.sort();
    hits.dedup();
    hits
}

fn cargo_program() -> std::ffi::OsString {
    std::env::var_os("CARGO").unwrap_or_else(|| std::ffi::OsString::from("cargo"))
}

/// rustc that sits beside `CARGO`, not whatever `rustc` happens to be on `PATH`.
fn rustc_program() -> PathBuf {
    let cargo = PathBuf::from(cargo_program());
    if let Some(beside) = cargo.parent().map(|dir| dir.join("rustc"))
        && beside.is_file()
    {
        beside
    } else {
        PathBuf::from("rustc")
    }
}

#[derive(Debug)]
struct Staged {
    /// Package directory that holds `src/width.rs` (the workspace member, or a private copy).
    package: PathBuf,
    manifest: PathBuf,
    target: PathBuf,
    /// Removed on drop. Never the repository.
    scratch: PathBuf,
    /// Workspace member build (`--locked -p hoh-width-nostd`).
    locked: bool,
}

fn stage_guard(root: &Path) -> Result<Staged, String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| err.to_string())?
        .as_nanos();
    let scratch = scratch_root().join(format!("s4b2f2b-guard-{stamp}"));
    let target = scratch.join("target");
    fs::create_dir_all(&target).map_err(|err| err.to_string())?;
    Ok(Staged {
        package: root.join("tools/width-nostd"),
        manifest: root.join("Cargo.toml"),
        target,
        scratch,
        locked: true,
    })
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.scratch);
    }
}

fn run_profile(staged: &Staged, release: bool) -> Result<(), String> {
    let mut command = Command::new("timeout");
    command.arg("180").arg(cargo_program()).arg("rustc");
    command.arg("--offline");
    if staged.locked {
        command.arg("--locked").arg("-p").arg("hoh-width-nostd");
    }
    command.arg("--manifest-path").arg(&staged.manifest);
    if release {
        command.arg("--release");
    }
    // The member also builds bin `width_digest`. Extra rustc arguments apply to one
    // target; T1/T2/T3 read the library's mir and dep-info (T07S4B2-R-208).
    command.arg("--lib");
    command.arg("--");
    command.arg("--emit=mir,dep-info").arg("-D").arg("warnings");
    command.env("CARGO_TARGET_DIR", &staged.target);
    command.env("CARGO_TERM_COLOR", "never");
    command.current_dir(staged.manifest.parent().unwrap_or(&staged.package));
    let output = command
        .output()
        .map_err(|err| format!("rule=T1 file=cargo item=spawn {err}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let first = stderr
        .lines()
        .find(|line| line.contains("error[E") || line.contains("error:"))
        .unwrap_or("build failed");
    let profile = if release { "release" } else { "dev" };
    Err(format!("rule=T1 file=width item={profile} {first}"))
}

/// The guard crate's own artifact, not a dependency's (`memchr-*.d` is not width).
fn newest_guard_artifact(dir: &Path, extension: &str) -> Result<PathBuf, String> {
    let mut best: Option<(SystemTime, PathBuf)> = None;
    let entries =
        fs::read_dir(dir).map_err(|err| format!("rule=T2 file={extension} item={err}"))?;
    for entry in entries {
        let path = entry.map_err(|err| err.to_string())?.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some(extension) {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|item| item.to_str())
            .unwrap_or("");
        if !name.starts_with("hoh_width_nostd-") {
            continue;
        }
        let modified = path
            .metadata()
            .map_err(|err| err.to_string())?
            .modified()
            .map_err(|err| err.to_string())?;
        if best.as_ref().is_none_or(|(time, _)| modified >= *time) {
            best = Some((modified, path));
        }
    }
    best.map(|(_, path)| path)
        .ok_or_else(|| format!("rule=T2 file={extension} item=hoh_width_nostd"))
}

fn dep_files(staged: &Staged, release: bool) -> Result<Vec<PathBuf>, String> {
    let profile = if release { "release" } else { "debug" };
    let deps = staged.target.join(profile).join("deps");
    let dep_info = newest_guard_artifact(&deps, "d")?;
    let text = fs::read_to_string(&dep_info).map_err(|err| err.to_string())?;
    if text.lines().any(|line| line.starts_with("# env-dep:")) {
        return Err("rule=T2 file=dep-info item=env-dep".to_owned());
    }
    let mut paths = Vec::new();
    for raw in text.split_whitespace() {
        let cleaned = raw.trim_end_matches(':').trim_end_matches('\\');
        if cleaned.is_empty() {
            continue;
        }
        let raw = PathBuf::from(cleaned);
        let path = if raw.is_absolute() {
            raw
        } else {
            staged
                .manifest
                .parent()
                .unwrap_or(&staged.package)
                .join(raw)
        };
        if !path.is_file() {
            continue;
        }
        let full = path.canonicalize().map_err(|err| err.to_string())?;
        // `repo_root()` keeps `..`, so compare canonical paths. Build products
        // (.rlib, .rmeta, the .d itself) live under the private target.
        let target_root = staged
            .target
            .canonicalize()
            .unwrap_or_else(|_| staged.target.clone());
        if full.starts_with(&target_root) {
            continue;
        }
        if !paths.contains(&full) {
            paths.push(full);
        }
    }
    paths.sort();
    Ok(paths)
}

/// Equality of two dep-info sets. A subset check would let an extra file through (M9).
fn dep_sets_equal(got: &[PathBuf], expect: &[PathBuf]) -> bool {
    got == expect
}

fn assert_dep_info(root: &Path, staged: &Staged, release: bool) -> Result<(), String> {
    let got = dep_files(staged, release)?;
    let mut expect = vec![
        root.join("tools/width-nostd/src/lib.rs")
            .canonicalize()
            .map_err(|err| err.to_string())?,
    ];
    expect.extend(
        mirror_sources(root)
            .into_iter()
            .map(|path| path.canonicalize())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| err.to_string())?,
    );
    for table in tables(root) {
        expect.push(table.canonicalize().map_err(|err| err.to_string())?);
    }
    expect.sort();
    expect.dedup();
    if !dep_sets_equal(&got, &expect) {
        let label = |path: &Path| {
            let name = path.file_name().map_or("?", |n| n.to_str().unwrap_or("?"));
            let parent = path
                .parent()
                .and_then(|p| p.file_name())
                .map_or("?", |n| n.to_str().unwrap_or("?"));
            format!("{parent}/{name}")
        };
        let got_l: Vec<_> = got.iter().map(|p| label(p)).collect();
        let expect_l: Vec<_> = expect.iter().map(|p| label(p)).collect();
        return Err(format!(
            "rule=T2 file=dep-info item=files got={got_l:?} expect={expect_l:?}"
        ));
    }
    Ok(())
}

fn mir_text(staged: &Staged, release: bool) -> Result<String, String> {
    let profile = if release { "release" } else { "debug" };
    let deps = staged.target.join(profile).join("deps");
    let path = newest_guard_artifact(&deps, "mir")
        .map_err(|_| format!("rule=T3 file={profile} item=mir"))?;
    fs::read_to_string(path).map_err(|err| err.to_string())
}

fn builtin_types() -> BTreeSet<String> {
    [
        "str",
        "char",
        "bool",
        "u8",
        "u16",
        "u32",
        "u64",
        "u128",
        "i8",
        "i16",
        "i32",
        "i64",
        "i128",
        "isize",
        "usize",
        "f32",
        "f64",
        "String",
        "Vec",
        "BTreeMap",
        "BTreeSet",
        "Result",
        "Option",
        "Value",
        "Map",
        "Cow",
        "Arc",
        "Box",
        "Arguments",
        "Formatter",
        "Debug",
        "Display",
        "Write",
        "Error",
        "Path",
        "PathBuf",
        "OsString",
        "OsStr",
        "Duration",
        "SystemTime",
        "Instant",
        // Release MIR inlines `xs[..]` as `<RangeFull as SliceIndex<_>>::index`.
        // Those are concrete `core::ops` types, not a type parameter.
        "Range",
        "RangeFull",
        "RangeFrom",
        "RangeTo",
        "RangeInclusive",
        "RangeToInclusive",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

fn concrete_types(root: &Path) -> Result<BTreeSet<String>, String> {
    let mut names = builtin_types();
    for path in width_sources(root) {
        let text = fs::read_to_string(&path).map_err(|err| err.to_string())?;
        names.extend(module_level_names(&text));
    }
    Ok(names)
}

/// `<Ident as Trait>` subjects. A concrete type is `Chars<'_>` or `std::slice::Iter`, which this
/// does not return. A type parameter is a bare ident (`<I as Iterator>`, `<P as Fn>`).
fn bare_trait_subjects(line: &str) -> Vec<&str> {
    let bytes = line.as_bytes();
    let mut index = 0;
    let mut names = Vec::new();
    while index < bytes.len() {
        if bytes[index] == b'<' {
            let start = index + 1;
            let mut end = start;
            while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
                end += 1;
            }
            if end > start && line[end..].starts_with(" as ") {
                names.push(&line[start..end]);
            }
        }
        index += 1;
    }
    names
}

fn mir_violations(mir: &str) -> Vec<String> {
    mir_violations_against(mir, &builtin_types())
}

fn mir_violations_of_width(root: &Path, mir: &str) -> Result<Vec<String>, String> {
    Ok(mir_violations_against(mir, &concrete_types(root)?))
}

fn mir_violations_against(mir: &str, concrete: &BTreeSet<String>) -> Vec<String> {
    let mut hits = Vec::new();
    let mut current = String::new();
    let mut generics: Vec<String> = Vec::new();
    let mut in_width = false;
    for line in mir.lines() {
        if !line.starts_with(' ') && line.starts_with("fn ") {
            current = line.to_owned();
            // `fn encode(...)` does not repeat the source path. The path is on a
            // closure or an impl header. This MIR belongs to the width crate, so a
            // bare header is a width item. A dependency names its own crate.
            let dependency = line.contains("unicode_segmentation")
                || line.contains("serde_core")
                || line.contains("serde_json")
                || line.contains("/registry/")
                || line.contains("memchr");
            in_width = !dependency;
            generics = header_generics(line);
            if in_width && line.contains("fn(") {
                hits.push(format!("rule=T3 file=mir item={}", item_name(line)));
            }
            // `impl Trait` arguments are type parameters (`fn f(probe: impl Fn() -> bool)`).
            // A derived impl header is `fn name::<impl at file.rs:1:1>`, which is not one.
            if in_width && (line.contains(": impl ") || line.contains("-> impl ")) {
                hits.push(format!("rule=T3 file=mir item={}", item_name(line)));
            }
            continue;
        }
        if !in_width {
            continue;
        }
        let item = item_name(&current);
        // `format!` reifies `dyn fmt::Debug`. Any other trait object is a callback (T3).
        if line.contains("dyn ") && !line.contains("fmt::") {
            hits.push(format!("rule=T3 file=mir item={item}"));
        }
        // Release MIR reifies `format!` and `Debug` as function pointers, and turns a
        // concrete comparison closure into `fn(...) {<Concrete as Trait>::method}`. Those are
        // not a callback parameter. A bare `fn(...)` value still fails.
        let compiler_reify = line.contains("Formatter")
            || line.contains("format::")
            || line.contains("{closure@")
            || line.contains("{<")
            || line.contains("char::methods");
        if line.contains("fn(") && !compiler_reify {
            hits.push(format!("rule=T3 file=mir item={item}"));
        }
        for generic in &generics {
            let needle = format!("<{generic} as ");
            if line.contains(&needle) {
                hits.push(format!("rule=T3 file=mir item={item}"));
            }
        }
        for subject in bare_trait_subjects(line) {
            if !concrete.contains(subject) {
                hits.push(format!("rule=T3 file=mir item={item}"));
            }
        }
        // `<impl Fn() -> bool as Fn<()>>::call`. An inherent impl stays `::<impl str>`.
        let mut search = 0;
        while let Some(offset) = line[search..].find("<impl ") {
            let at = search + offset;
            let after_colon = at > 0 && line.as_bytes()[at - 1] == b':';
            if !after_colon && line.contains(" as ") {
                hits.push(format!("rule=T3 file=mir item={item}"));
                break;
            }
            search = at + 6;
        }
    }
    hits.sort();
    hits.dedup();
    hits
}

fn header_generics(header: &str) -> Vec<String> {
    let Some(start) = header.find("::<") else {
        return Vec::new();
    };
    let rest = &header[start + 3..];
    let Some(end) = rest.find(">(").or_else(|| rest.find('>')) else {
        return Vec::new();
    };
    rest[..end]
        .split(',')
        .map(|part| part.trim().trim_matches('{').trim_matches('}').to_owned())
        .filter(|part| {
            part.chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphabetic())
        })
        .collect()
}

/// The function's own name. A signature may contain `::` after the name
/// (`eq(_1: &classify::Cell)`), so the name is the last `::` segment of the
/// text before `(`, not a split of the whole line.
fn item_name(header: &str) -> &str {
    let head = header.split('(').next().unwrap_or(header).trim();
    let tail = if let Some(index) = head.rfind("::") {
        head[index + 2..].trim()
    } else {
        head.trim_start_matches("fn ").trim()
    };
    let tail = tail
        .strip_prefix('{')
        .unwrap_or(tail)
        .strip_suffix('}')
        .unwrap_or(tail)
        .trim();
    if tail.is_empty() { "unknown" } else { tail }
}

#[test]
fn test_015_t3_item_name_is_the_function_not_the_signature_tail() {
    assert_eq!(
        item_name("fn t3_iter_plant(_1: I) -> Option<u8> {"),
        "t3_iter_plant"
    );
    assert_eq!(
        item_name(
            "fn classify::<impl at width/classify.rs:81:24: 81:33>::eq(_1: &classify::Cell, _2: &classify::Cell) -> bool {"
        ),
        "eq"
    );
    assert_eq!(
        item_name(
            "fn classify_cases::{closure#3}(_1: &mut {closure@width/classify.rs:270:23: 270:29}, _2: &&classify::Cell) -> bool {"
        ),
        "closure#3"
    );
    assert_eq!(
        item_name(
            "fn observed::<impl at width/observed.rs:469:1: 469:15>::from_measurements_json(_1: &[u8]) -> Result<PathTable, TableError> {"
        ),
        "from_measurements_json"
    );
}

#[test]
fn test_015_t3_impl_trait_argument_is_a_type_parameter() {
    let closure = "\
fn v1(_1: impl Fn() -> bool) -> bool {
    _0 = <impl Fn() -> bool as Fn<()>>::call(move _2, const ()) -> [return: bb1, unwind: bb3];
}
";
    let hits = mir_violations(closure);
    assert!(hits.iter().any(|hit| hit.contains("rule=T3")), "{hits:?}");
    let iterator = "\
fn n7(_1: impl Iterator<Item = bool>) -> bool {
    _2 = <impl Iterator<Item = bool> as Iterator>::next(move _3) -> [return: bb1, unwind: bb4];
}
";
    let hits = mir_violations(iterator);
    assert!(hits.iter().any(|hit| hit.contains("rule=T3")), "{hits:?}");
    let inherent = "\
fn to_owned() {
    scope 1 (inlined alloc::str::<impl ToOwned for str>::to_owned) {
        _0 = <u8 as Clone>::clone(copy _1) -> bb1;
    }
}
";
    let hits = mir_violations(inherent);
    assert!(hits.is_empty(), "{hits:?}");
}

#[test]
fn test_015_t4_token_rule_accepts_only_cfg_test_on_an_item() {
    let ok = token_violations("sample.rs", "#[cfg(test)]\npub(crate) fn kept() {}\n");
    assert!(ok.is_empty(), "{ok:?}");
    let crate_root = token_violations("sample.rs", "#![cfg(test)]\nfn kept() {}\n");
    assert!(
        crate_root.iter().any(|hit| hit.contains("rule=T4")),
        "{crate_root:?}"
    );
    let variant = token_violations("sample.rs", "enum E { #[cfg(test)] Hidden, Shown }\n");
    assert!(
        variant
            .iter()
            .any(|hit| hit.contains("rule=T4") && hit.contains("item=E")),
        "{variant:?}"
    );
    let other = token_violations("sample.rs", "#[cfg(debug_assertions)]\nfn kept() {}\n");
    assert!(
        other
            .iter()
            .any(|hit| hit.contains("rule=T4") && hit.contains("item=kept")),
        "{other:?}"
    );
    assert!(
        other.iter().all(|hit| !hit.contains("item=fn")),
        "{other:?}"
    );
    let hidden = token_violations("sample.rs", "pub fn f() { debug_assert!(true); }\n");
    assert!(
        hidden
            .iter()
            .any(|hit| hit.contains("rule=T4") && hit.contains("item=f")),
        "{hidden:?}"
    );
    let inside_string = token_violations("sample.rs", "pub fn f() -> &'static str { \"cfg\" }\n");
    assert!(inside_string.is_empty(), "{inside_string:?}");
}

#[test]
fn test_015_t4_committed_width_sources_use_only_cfg_test() -> Result<(), String> {
    let root = repo_root();
    for path in width_sources(&root) {
        let text = fs::read_to_string(&path).map_err(|err| err.to_string())?;
        let file = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .to_string_lossy()
            .into_owned();
        let hits = token_violations(&file, &text);
        if !hits.is_empty() {
            return Err(hits.join("\n"));
        }
    }
    Ok(())
}

#[test]
fn test_015_t1_width_defines_no_static_item() -> Result<(), String> {
    let root = repo_root();
    for path in width_sources(&root) {
        let text = fs::read_to_string(&path).map_err(|err| err.to_string())?;
        let file = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .to_string_lossy()
            .into_owned();
        let hits = static_items(&file, &text);
        if !hits.is_empty() {
            return Err(hits.join("\n"));
        }
    }
    Ok(())
}

#[test]
fn test_015_t5_embedded_with_is_not_a_width_item() -> Result<(), String> {
    let root = repo_root();
    for path in width_sources(&root) {
        let text = fs::read_to_string(&path).map_err(|err| err.to_string())?;
        let file = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .to_string_lossy()
            .into_owned();
        if tokenize(&text).iter().any(|token| token == "embedded_with") {
            return Err(format!("rule=T5 file={file} item=embedded_with"));
        }
        let hits = const_generic_production_violations(&file, &text);
        if !hits.is_empty() {
            return Err(hits.join("\n"));
        }
    }
    // B1: a runtime choice through a const item that is not the one builder.
    // Tokens and statics stay clean, so only T5 names this shape.
    let b1 = "\
pub const ADOPTS_LAST_COLUMN_EXCEPTION: bool = false;
fn build_intersection<const B: bool>() -> bool { B }
const YES: bool = true;
fn pick<const B: bool>() -> bool { build_intersection::<B>() }
pub fn f(wide: bool) -> bool {
    if wide { pick::<YES>() } else { pick::<ADOPTS_LAST_COLUMN_EXCEPTION>() }
}
";
    if !token_violations("b1.rs", b1).is_empty() || !static_items("b1.rs", b1).is_empty() {
        return Err("rule=T5 file=b1.rs item=f".to_owned());
    }
    let hits = const_generic_production_violations("b1.rs", b1);
    if hits.iter().any(|hit| hit == "rule=T5 file=b1.rs item=f") {
        Ok(())
    } else {
        Err("rule=T5 file=b1.rs item=f".to_owned())
    }
}

#[test]
fn test_015_t1_t2_t3_standalone_build_dev_and_release() -> Result<(), String> {
    let root = repo_root().canonicalize().map_err(|err| err.to_string())?;
    let staged = stage_guard(&root)?;
    let mut profiles = BTreeSet::new();
    for release in [false, true] {
        run_profile(&staged, release)?;
        assert_dep_info(&root, &staged, release)?;
        let mir = mir_text(&staged, release)?;
        let hits = mir_violations_of_width(&root, &mir)?;
        if !hits.is_empty() {
            return Err(hits.join("\n"));
        }
        profiles.insert(if release { "release" } else { "dev" });
    }
    if profiles.len() == 2 && profiles.contains("dev") && profiles.contains("release") {
        Ok(())
    } else {
        Err(format!("rule=T1 file=profile item={profiles:?}"))
    }
}

/// Where a MIR item lives. `Unattributed` is default-deny for a `width::` reference (T5).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Place {
    Width,
    Cache,
    Serde,
    Outside,
    Unattributed,
}

fn file_place(path: &Path) -> Place {
    let text = path.to_string_lossy();
    if text.ends_with("/width_cache.rs") {
        return Place::Cache;
    }
    if text.ends_with("/width_serde.rs") {
        return Place::Serde;
    }
    if text.ends_with("/width.rs") || text.contains("/width/") {
        return Place::Width;
    }
    Place::Outside
}

fn following_ident(src: &str, index: &mut usize) -> Option<String> {
    let bytes = src.as_bytes();
    while *index < bytes.len() {
        if let Some(next) = skip_trivia_or_literal(src, *index) {
            *index = next;
            continue;
        }
        break;
    }
    if *index >= bytes.len() {
        return None;
    }
    let byte = bytes[*index];
    if !(byte.is_ascii_alphabetic() || byte == b'_') {
        return None;
    }
    let start = *index;
    *index += 1;
    while *index < bytes.len() && (bytes[*index].is_ascii_alphanumeric() || bytes[*index] == b'_') {
        *index += 1;
    }
    Some(src[start..*index].to_owned())
}

/// Module-level item names. Methods and `mod tests` bodies are not names of a bare MIR header.
fn module_level_names(src: &str) -> Vec<String> {
    let bytes = src.as_bytes();
    let mut index = 0;
    let mut depth: i32 = 0;
    let mut names = Vec::new();
    while index < bytes.len() {
        if let Some(next) = skip_trivia_or_literal(src, index) {
            index = next;
            continue;
        }
        match bytes[index] {
            b'{' => {
                depth += 1;
                index += 1;
            }
            b'}' => {
                depth -= 1;
                index += 1;
            }
            byte if byte.is_ascii_alphabetic() || byte == b'_' => {
                let start = index;
                index += 1;
                while index < bytes.len()
                    && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
                {
                    index += 1;
                }
                if depth == 0
                    && matches!(
                        &src[start..index],
                        "fn" | "const" | "static" | "struct" | "enum" | "type" | "trait"
                    )
                    && let Some(name) = following_ident(src, &mut index)
                {
                    names.push(name);
                }
            }
            _ => index += 1,
        }
    }
    names
}

fn item_index(root: &Path) -> Result<BTreeMap<String, Place>, String> {
    let src = root.join("crates/hoh-client/src");
    let mut files = Vec::new();
    collect_rs(&src, &mut files);
    let mut index = BTreeMap::new();
    for path in files {
        let text = fs::read_to_string(&path).map_err(|err| err.to_string())?;
        let place = file_place(&path);
        for name in module_level_names(&text) {
            index
                .entry(name)
                .and_modify(|old| {
                    if *old != place {
                        *old = Place::Unattributed;
                    }
                })
                .or_insert(place);
        }
    }
    Ok(index)
}

fn def_path(header: &str) -> &str {
    let rest = header.trim_start();
    let rest = rest
        .strip_prefix("fn ")
        .or_else(|| rest.strip_prefix("const "))
        .or_else(|| rest.strip_prefix("static "))
        .unwrap_or(rest);
    let bytes = rest.as_bytes();
    let mut end = 0;
    while end < bytes.len() {
        if bytes[end] == b'(' {
            break;
        }
        if bytes[end] == b':' {
            let next_is_colon = end + 1 < bytes.len() && bytes[end + 1] == b':';
            let prev_is_colon = end > 0 && bytes[end - 1] == b':';
            if next_is_colon || prev_is_colon {
                end += 1;
                continue;
            }
            break;
        }
        end += 1;
    }
    rest[..end].trim()
}

fn is_mir_header(line: &str) -> bool {
    !line.starts_with(' ')
        && (line.starts_with("fn ") || line.starts_with("const ") || line.starts_with("static "))
}

fn header_place(header: &str, index: &BTreeMap<String, Place>) -> Place {
    if header.contains("/src/width.rs") || header.contains("/src/width/") {
        return Place::Width;
    }
    if header.contains("/src/width_cache.rs") {
        return Place::Cache;
    }
    if header.contains("/src/width_serde.rs") {
        return Place::Serde;
    }
    if header.contains("/src/") {
        return Place::Outside;
    }
    let path = def_path(header);
    // Module ownership is the file path above, or the full `width::` prefix. A bare
    // `classify::` / `embedded::` / `observed::` header is not width (T07S4B2-R-304).
    if path.starts_with("width::") {
        return Place::Width;
    }
    if path.starts_with("width_cache::") {
        return Place::Cache;
    }
    if path.starts_with("width_serde::") {
        return Place::Serde;
    }
    let owner = path
        .split("::")
        .next()
        .unwrap_or(path)
        .split('{')
        .next()
        .unwrap_or(path)
        .split('[')
        .next()
        .unwrap_or(path);
    if let Some(place) = index.get(owner).copied()
        && place != Place::Unattributed
        && place != Place::Outside
    {
        return place;
    }
    if path.contains("::") {
        return Place::Outside;
    }
    index.get(owner).copied().unwrap_or(Place::Unattributed)
}

fn item_label(header: &str) -> String {
    // `fn path::<impl at file.rs:1:1>::name` — a span colon is not the end of the item name.
    let head = header.split('(').next().unwrap_or(header);
    if let Some(at) = head.rfind(">::") {
        return leading_ident(&head[at + 3..])
            .unwrap_or("unknown")
            .to_owned();
    }
    let path = def_path(header);
    let last = path.rsplit("::").next().unwrap_or(path);
    let last = last.split('{').next().unwrap_or(last).trim();
    if last.is_empty() {
        "unknown".to_owned()
    } else {
        last.to_owned()
    }
}

fn name_allowed(place: Place, name: &str) -> bool {
    if matches!(
        name,
        "of" | "build" | "expand" | "compress" | "build_intersection"
    ) {
        return false;
    }
    match place {
        Place::Width => true,
        Place::Cache => matches!(
            name,
            "build_production_intersection" | "Intersection" | "TableError" | "embedded"
        ),
        Place::Serde => matches!(
            name,
            "Cell" | "Screen" | "Pane" | "Stage" | "Case" | "Observation"
        ),
        Place::Outside | Place::Unattributed => {
            matches!(
                name,
                "Intersection"
                    | "cells"
                    | "columns"
                    | "draw"
                    | "layout"
                    | "fallback"
                    | "embedded"
                    | "TableError"
                    | "Drawn"
                    | "Placed"
                    | "Cell"
                    | "Measure"
                    | "CaseResult"
                    | "CaseResults"
            ) || name.starts_with("last_column_")
        }
    }
}

fn leading_ident(text: &str) -> Option<&str> {
    let mut chars = text.chars();
    let first = chars.next()?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    let mut end = first.len_utf8();
    for ch in chars {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            end += ch.len_utf8();
        } else {
            break;
        }
    }
    Some(&text[..end])
}

fn width_path_names(line: &str) -> Vec<&str> {
    let mut names = Vec::new();
    let mut rest = line;
    while let Some(at) = rest.find("width::") {
        let mut after = &rest[at + 7..];
        loop {
            if let Some(stripped) = after
                .strip_prefix("classify::")
                .or_else(|| after.strip_prefix("embedded::"))
                .or_else(|| after.strip_prefix("observed::"))
            {
                after = stripped;
                continue;
            }
            break;
        }
        if let Some(name) = leading_ident(after) {
            names.push(name);
            let more = &after[name.len()..];
            if let Some(rest2) = more.strip_prefix("::")
                && let Some(name2) = leading_ident(rest2)
            {
                names.push(name2);
            }
        }
        rest = &rest[at + 7..];
    }
    names
}

fn bare_callees(line: &str) -> Vec<&str> {
    let bytes = line.as_bytes();
    let mut index = 0;
    let mut names = Vec::new();
    while index < bytes.len() {
        let byte = bytes[index];
        if byte.is_ascii_alphabetic() || byte == b'_' {
            let start = index;
            index += 1;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
            {
                index += 1;
            }
            let preceded_by_colon = start > 0 && bytes[start - 1] == b':';
            if !preceded_by_colon && index < bytes.len() && bytes[index] == b'(' {
                names.push(&line[start..index]);
            }
            continue;
        }
        index += 1;
    }
    names
}

fn width_const_generic(line: &str) -> bool {
    let mut flagged = line.contains("::<true>") || line.contains("::<false>");
    let mut rest = line;
    while let Some(at) = rest.find("::<{") {
        let after = &rest[at + 4..];
        if !after.starts_with("closure") {
            flagged = true;
            break;
        }
        rest = &rest[at + 4..];
    }
    if !flagged {
        return false;
    }
    line.contains("width::")
        || line.contains("build_intersection")
        || line.contains("::build::<")
        || line.contains("::of::<")
        || line.contains("::expand::<")
        || line.contains("::compress::<")
}

fn line_violation(
    place: Place,
    item: &str,
    line: &str,
    index: &BTreeMap<String, Place>,
) -> Option<String> {
    let hit = || format!("rule=T5 file=mir item={item}");
    if place == Place::Unattributed && line.contains("width::") {
        return Some(hit());
    }
    for name in width_path_names(line) {
        if !name_allowed(place, name) {
            return Some(hit());
        }
    }
    for callee in bare_callees(line) {
        let unique_width = index.get(callee).copied() == Some(Place::Width);
        let refused = matches!(
            callee,
            "of" | "build" | "expand" | "compress" | "build_intersection"
        );
        if (unique_width || refused) && !name_allowed(place, callee) {
            return Some(hit());
        }
    }
    if width_const_generic(line) {
        return Some(hit());
    }
    None
}

fn production_violations(mir: &str, index: &BTreeMap<String, Place>) -> Vec<String> {
    let mut hits = Vec::new();
    let mut place = Place::Unattributed;
    let mut item = String::from("unknown");
    for line in mir.lines() {
        if is_mir_header(line) {
            place = header_place(line, index);
            item = item_label(line);
        }
        if place == Place::Width {
            continue;
        }
        if let Some(hit) = line_violation(place, &item, line, index) {
            hits.push(hit);
        }
    }
    hits.sort();
    hits.dedup();
    hits
}

fn copy_file(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let meta = fs::symlink_metadata(from).map_err(|err| err.to_string())?;
    if meta.file_type().is_symlink() {
        return Err(format!("rule=T1 file={} item=symlink", from.display()));
    }
    fs::copy(from, to).map_err(|err| err.to_string())?;
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|err| err.to_string())?;
    let entries = fs::read_dir(from).map_err(|err| err.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let src = entry.path();
        let dest = to.join(entry.file_name());
        let meta = fs::symlink_metadata(&src).map_err(|err| err.to_string())?;
        if meta.file_type().is_symlink() {
            return Err(format!("rule=T1 file={} item=symlink", src.display()));
        }
        if meta.is_dir() {
            copy_tree(&src, &dest)?;
        } else if meta.is_file() {
            fs::copy(&src, &dest).map_err(|err| err.to_string())?;
        } else {
            return Err(format!("rule=T1 file={} item=kind", src.display()));
        }
    }
    Ok(())
}

/// Private crate at the same depth as the guard, so `include_bytes!` paths resolve.
/// `tests/` is a symlink inside the scratch directory only, never in the repository.
fn stage_plant(root: &Path, append: &str) -> Result<Staged, String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| err.to_string())?
        .as_nanos();
    let scratch = scratch_root().join(format!("s4b2f2b-plant-{stamp}"));
    let package = scratch.join("tools/width-nostd");
    if let Err(err) = fs::create_dir_all(package.join("src")) {
        let _ = fs::remove_dir_all(&scratch);
        return Err(err.to_string());
    }
    let width_rs = root.join("crates/hoh-client/src/width.rs");
    let mut text = fs::read_to_string(&width_rs).map_err(|err| err.to_string())?;
    text.push_str(append);
    if let Err(err) = fs::write(package.join("src/width.rs"), text) {
        let _ = fs::remove_dir_all(&scratch);
        return Err(err.to_string());
    }
    if let Err(err) = copy_tree(
        &root.join("crates/hoh-client/src/width"),
        &package.join("src/width"),
    ) {
        let _ = fs::remove_dir_all(&scratch);
        return Err(err);
    }
    let template = fs::read_to_string(root.join("tools/width-nostd/src/lib.rs"))
        .map_err(|err| err.to_string())?;
    if let Err(err) = fs::write(package.join("src/lib.rs"), template) {
        let _ = fs::remove_dir_all(&scratch);
        return Err(err.to_string());
    }
    if let Err(err) = symlink(root.join("tests"), scratch.join("tests")) {
        let _ = fs::remove_dir_all(&scratch);
        return Err(format!("rule=T1 file=plant item=link {err}"));
    }
    let manifest_text = "\
[workspace]\n\n[package]\nname = \"hoh-width-nostd\"\nversion = \"0.0.0\"\n\
edition = \"2024\"\nrust-version = \"1.99\"\nlicense = \"MIT\"\npublish = false\n\n\
[lib]\npath = \"src/lib.rs\"\ntest = false\ndoctest = false\n\n\
[dependencies]\n\
serde = { version = \"1.0.229\", default-features = false, features = [\"derive\", \"alloc\"] }\n\
serde_json = { version = \"1.0.154\", default-features = false, features = [\"alloc\"] }\n\
unicode-segmentation = \"1.13.3\"\n";
    let manifest = package.join("Cargo.toml");
    if let Err(err) = fs::write(&manifest, manifest_text) {
        let _ = fs::remove_dir_all(&scratch);
        return Err(err.to_string());
    }
    Ok(Staged {
        package,
        manifest,
        target: scratch.join("target"),
        scratch,
        locked: false,
    })
}

fn emit_client_mir(root: &Path, target: &Path, mir: &Path) -> Result<(), String> {
    let mut command = Command::new("timeout");
    command
        .arg("900")
        .arg(cargo_program())
        .arg("rustc")
        .arg("--offline")
        .arg("--locked")
        .arg("-p")
        .arg("hoh-client")
        .arg("--lib")
        .arg("--")
        .arg(format!("--emit=mir={}", mir.display()));
    command.env("CARGO_TARGET_DIR", target);
    command.env("CARGO_TERM_COLOR", "never");
    command.current_dir(root);
    let output = command
        .output()
        .map_err(|err| format!("rule=T5 file=cargo item=spawn {err}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let first = stderr
        .lines()
        .find(|line| line.contains("error"))
        .unwrap_or("build failed");
    Err(format!("rule=T5 file=hoh-client item=mir {first}"))
}

#[derive(Debug)]
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn scratch(label: &str) -> Result<Scratch, String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| err.to_string())?
        .as_nanos();
    let dir = scratch_root().join(format!("s4b2f2-{label}-{stamp}"));
    fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    Ok(Scratch(dir))
}

#[test]
fn test_015_t5_only_t5_catches_intersection_of_outside_width() {
    let index = BTreeMap::new();
    let of_call = "\
fn tui::<impl at crates/hoh-client/src/tui/app.rs:1:1: 1:2>::render() {\n\
    _1 = width::Intersection::of(move _2, move _3) -> bb0;\n\
}\n";
    let hits = production_violations(of_call, &index);
    assert!(
        hits.iter()
            .any(|hit| hit.contains("rule=T5") && hit.contains("item=render")),
        "{hits:?}"
    );
    let cells = "\
fn tui::<impl at crates/hoh-client/src/tui/app.rs:1:1: 1:2>::render() {\n\
    _1 = width::Intersection::cells(copy _1, copy _2) -> bb0;\n\
}\n";
    assert!(production_violations(cells, &index).is_empty());
    let other_of = "\
fn artifact::<impl at crates/hoh-client/src/artifact.rs:1:1: 1:2>::go() {\n\
    _1 = Admission::of(copy _2) -> bb0;\n\
}\n";
    assert!(production_violations(other_of, &index).is_empty());
    let unattributed = "\
fn mystery() {\n\
    _1 = width::fallback(copy _2) -> bb0;\n\
}\n";
    let denied = production_violations(unattributed, &index);
    assert!(
        denied
            .iter()
            .any(|hit| hit.contains("rule=T5") && hit.contains("item=mystery")),
        "{denied:?}"
    );
    let generic = "\
fn width_cache::<impl at crates/hoh-client/src/width_cache.rs:1:1: 1:2>::embedded() {\n\
    _1 = width::Intersection::build::<true>(move _2) -> bb0;\n\
}\n";
    let choice = production_violations(generic, &index);
    assert!(
        choice
            .iter()
            .any(|hit| hit.contains("rule=T5") && hit.contains("item=embedded")),
        "{choice:?}"
    );
    assert!(
        mir_violations(of_call).is_empty(),
        "T3 must not be what catches Intersection::of"
    );
    let seam = "\
fn tui::<impl at crates/hoh-client/src/tui/app.rs:1:1: 1:2>::render() {\n\
    _1 = width::Intersection::build_for_client_tests(move _2) -> bb0;\n\
}\n";
    let seam_hits = production_violations(seam, &index);
    assert!(
        seam_hits
            .iter()
            .any(|hit| hit.contains("rule=T5") && hit.contains("item=render")),
        "production MIR naming the client-test seam was not refused: {seam_hits:?}"
    );
}

/// The client-test seam exists only inside `#[cfg(test)]`, and the production library
/// (this integration test's dependency, built without `cfg(test)`) cannot name it.
#[test]
fn test_015_t5_client_test_seam_is_not_a_production_item() -> Result<(), String> {
    let root = repo_root();
    let text = fs::read_to_string(root.join("crates/hoh-client/src/width.rs"))
        .map_err(|err| err.to_string())?;
    let tokens = tokenize(&text);
    let skipped = mark_cfg_test_items(&tokens);
    let mut seen = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        if token == "build_for_client_tests" {
            seen += 1;
            if !skipped[index] {
                return Err("rule=T5 file=width.rs item=build_for_client_tests".to_owned());
            }
        }
    }
    if seen == 0 {
        return Err("rule=T5 file=width.rs item=build_for_client_tests missing".to_owned());
    }
    let exe = std::env::current_exe().map_err(|err| err.to_string())?;
    let deps = exe
        .parent()
        .ok_or("rule=T5 file=deps item=missing")?
        .to_path_buf();
    let mut rlib = None;
    for entry in fs::read_dir(&deps).map_err(|err| err.to_string())? {
        let entry = entry.map_err(|err| err.to_string())?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("libhoh_client-") && name.ends_with(".rlib") {
            rlib = Some(entry.path());
        }
    }
    let rlib = rlib.ok_or("rule=T5 file=rlib item=missing")?;
    let owned = scratch("seam")?;
    let probe = owned.0.join("probe.rs");
    fs::write(
        &probe,
        "fn probe() {\n    let _ = hoh_client::width::Intersection::build_for_client_tests::<false>;\n}\n",
    )
    .map_err(|err| err.to_string())?;
    let output = Command::new(rustc_program())
        .arg("--edition")
        .arg("2024")
        .arg("--crate-type")
        .arg("lib")
        .arg("--extern")
        .arg(format!("hoh_client={}", rlib.display()))
        .arg("-L")
        .arg(format!("dependency={}", deps.display()))
        .arg("--out-dir")
        .arg(&owned.0)
        .arg(&probe)
        .env("CARGO_TERM_COLOR", "never")
        .output()
        .map_err(|err| format!("rule=T5 file=rustc item=spawn {err}"))?;
    if output.status.success() {
        return Err("rule=T5 file=probe item=build_for_client_tests compiled".to_owned());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let named = stderr.contains("build_for_client_tests");
    let missing =
        stderr.contains("E0425") || stderr.contains("E0599") || stderr.contains("not found");
    if named && missing {
        return Ok(());
    }
    let first = stderr
        .lines()
        .find(|line| line.contains("error"))
        .unwrap_or("rustc failed");
    Err(format!(
        "rule=T5 file=probe item=build_for_client_tests {first}"
    ))
}

#[test]
fn test_015_t1_only_t1_catches_std_in_width() -> Result<(), String> {
    let root = repo_root().canonicalize().map_err(|err| err.to_string())?;
    let append = "\npub fn t1_std_plant() {\n    let _ = std::env::args();\n}\n";
    let staged = stage_plant(&root, append)?;
    let planted =
        fs::read_to_string(staged.package.join("src/width.rs")).map_err(|err| err.to_string())?;
    if !token_violations("width.rs", &planted).is_empty() {
        return Err("rule=T1 file=width item=plant".to_owned());
    }
    match run_profile(&staged, false) {
        Ok(()) => Err("rule=T1 file=width item=plant".to_owned()),
        Err(err) if err.contains("rule=T1") && err.contains("std") => Ok(()),
        Err(err) => Err(err),
    }
}

#[test]
fn test_015_t2_only_t2_catches_an_extra_file() -> Result<(), String> {
    let root = repo_root().canonicalize().map_err(|err| err.to_string())?;
    let append = "\npub const T2_PLANT: &[u8] = include_bytes!(\"plant.bin\");\n";
    let staged = stage_plant(&root, append)?;
    fs::write(staged.package.join("src/plant.bin"), b"plant").map_err(|err| err.to_string())?;
    let planted =
        fs::read_to_string(staged.package.join("src/width.rs")).map_err(|err| err.to_string())?;
    if !token_violations("width.rs", &planted).is_empty() {
        return Err("rule=T2 file=width item=plant".to_owned());
    }
    run_profile(&staged, false)?;
    let mir = mir_text(&staged, false)?;
    let mir_hits = mir_violations_of_width(&root, &mir)?;
    if !mir_hits.is_empty() {
        return Err(mir_hits.join("\n"));
    }
    let files = dep_files(&staged, false)?;
    let found = files
        .iter()
        .any(|path| path.file_name().and_then(|name| name.to_str()) == Some("plant.bin"));
    if found {
        Ok(())
    } else {
        Err("rule=T2 file=dep-info item=plant".to_owned())
    }
}

#[test]
fn test_015_t3_only_t3_catches_a_generic_iterator() -> Result<(), String> {
    let root = repo_root().canonicalize().map_err(|err| err.to_string())?;
    let append = "\npub fn t3_iter_plant<I: core::iter::Iterator<Item = u8>>(mut it: I) -> Option<u8> {\n    it.next()\n}\n";
    let staged = stage_plant(&root, append)?;
    let planted =
        fs::read_to_string(staged.package.join("src/width.rs")).map_err(|err| err.to_string())?;
    if !token_violations("width.rs", &planted).is_empty() {
        return Err("rule=T3 file=width item=plant".to_owned());
    }
    run_profile(&staged, false)?;
    let files = dep_files(&staged, false)?;
    if files
        .iter()
        .any(|path| path.file_name().and_then(|name| name.to_str()) == Some("plant.bin"))
    {
        return Err("rule=T3 file=dep-info item=plant".to_owned());
    }
    let mir = mir_text(&staged, false)?;
    let hits = mir_violations_of_width(&root, &mir)?;
    if hits.iter().any(|hit| hit.contains("rule=T3")) {
        Ok(())
    } else {
        Err("rule=T3 file=mir item=t3_iter_plant".to_owned())
    }
}

#[test]
fn test_015_t4_only_t4_catches_cfg_debug_assertions() -> Result<(), String> {
    let root = repo_root().canonicalize().map_err(|err| err.to_string())?;
    let append = "\n#[cfg(debug_assertions)]\npub fn t4_cfg_plant() -> u8 {\n    1\n}\n";
    let staged = stage_plant(&root, append)?;
    let planted =
        fs::read_to_string(staged.package.join("src/width.rs")).map_err(|err| err.to_string())?;
    let tokens = token_violations("width.rs", &planted);
    if !tokens.iter().any(|hit| hit.contains("rule=T4")) {
        return Err("rule=T4 file=width item=t4_cfg_plant".to_owned());
    }
    run_profile(&staged, false)?;
    let mir = mir_text(&staged, false)?;
    let hits = mir_violations_of_width(&root, &mir)?;
    if hits.is_empty() {
        Ok(())
    } else {
        Err(hits.join("\n"))
    }
}

#[test]
fn test_015_t5_client_production_names_are_allowlisted() -> Result<(), String> {
    let root = repo_root().canonicalize().map_err(|err| err.to_string())?;
    let scratch = scratch("client")?;
    let mir_path = scratch.0.join("client.mir");
    let target = scratch.0.join("target");
    emit_client_mir(&root, &target, &mir_path)?;
    let mir = fs::read_to_string(&mir_path).map_err(|err| err.to_string())?;
    let index = item_index(&root)?;
    let hits = production_violations(&mir, &index);
    if hits.is_empty() {
        Ok(())
    } else {
        Err(hits.join("\n"))
    }
}

fn digest_bin(root: &Path, target: &Path, release: bool) -> Result<PathBuf, String> {
    let mut command = Command::new("timeout");
    command
        .arg("240")
        .arg(cargo_program())
        .arg("build")
        .arg("--offline")
        .arg("--locked")
        .arg("-p")
        .arg("hoh-width-nostd")
        .arg("--bin")
        .arg("width_digest");
    if release {
        command.arg("--release");
    }
    command.env("CARGO_TARGET_DIR", target);
    command.env("CARGO_TERM_COLOR", "never");
    command.current_dir(root);
    let output = command
        .output()
        .map_err(|err| format!("rule=T6 file=cargo item=spawn {err}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first = stderr
            .lines()
            .find(|line| line.contains("error"))
            .unwrap_or("build failed");
        return Err(format!("rule=T6 file=width_digest item=build {first}"));
    }
    let profile = if release { "release" } else { "debug" };
    Ok(target.join(profile).join("width_digest"))
}

fn payload_stdout(bin: &Path, corpus: &Path) -> Result<Vec<u8>, String> {
    let output = Command::new("timeout")
        .arg("180")
        .arg(bin)
        .arg(corpus)
        .output()
        .map_err(|err| format!("rule=T6 file=width_digest item=spawn {err}"))?;
    if !output.status.success() {
        return Err("rule=T6 file=width_digest item=run".to_owned());
    }
    Ok(output.stdout)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn test_015_t6_dev_and_release_digests_match() -> Result<(), String> {
    let root = repo_root().canonicalize().map_err(|err| err.to_string())?;
    let scratch = scratch("digest")?;
    let target = scratch.0.join("target");
    let dev = digest_bin(&root, &target, false)?;
    let release = digest_bin(&root, &target, true)?;
    let corpus = root.join("tests/fixtures/terminal-width/corpus.json");
    let dev_bytes = payload_stdout(&dev, &corpus)?;
    let release_bytes = payload_stdout(&release, &corpus)?;
    let dev_hash = sha256_hex(&dev_bytes);
    let release_hash = sha256_hex(&release_bytes);
    if dev_hash != release_hash {
        return Err(format!(
            "rule=T6 file=width_digest item=profile dev={dev_hash} release={release_hash}"
        ));
    }
    let text = String::from_utf8_lossy(&dev_bytes);
    let needle = "itself(\u{4e00},cells=2)";
    if !text.contains(needle)
        || !text.contains("..")
        || !text.contains("H(")
        || !text.contains("cells=")
    {
        return Err("rule=T6 file=width_digest item=grapheme".to_owned());
    }
    let mutated = text.replacen(needle, "itself(\u{4e8c},cells=2)", 1);
    if mutated == text || sha256_hex(mutated.as_bytes()) == dev_hash {
        return Err("rule=T6 file=width_digest item=same-width".to_owned());
    }
    // `cells()`'s Option and the drawn span are separate payload fields (T07S4B2-R-455).
    let option = "cells-option=Some(2)";
    if !text.contains(option) || needle.contains(option) {
        return Err("rule=T6 file=width_digest item=cells-option".to_owned());
    }
    let note = root.join(".hoh-dev/self-tests/m4t07/s4b2/fix3/t6-digests.txt");
    if let Some(parent) = note.parent() {
        let _ = fs::create_dir_all(parent);
        let _ = fs::write(&note, format!("dev={dev_hash}\nrelease={release_hash}\n"));
    }
    Ok(())
}

struct CampaignTarget(PathBuf);

impl Drop for CampaignTarget {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct CaseDir(PathBuf);

impl Drop for CaseDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// An absolute `include_str!` / `include_bytes!` of a path that is not in this
/// checkout becomes the sibling `case-include.txt`, so T2 sees a real file
/// instead of a missing-file compiler error (T07S4B2-R-307).
fn rewrite_missing_includes(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("include_") {
        out.push_str(&rest[..at]);
        let after = &rest[at..];
        let kind = if after.starts_with("include_str!") {
            Some("include_str!")
        } else if after.starts_with("include_bytes!") {
            Some("include_bytes!")
        } else {
            None
        };
        let Some(kind) = kind else {
            out.push_str("include_");
            rest = &rest[at + "include_".len()..];
            continue;
        };
        let tail = &after[kind.len()..];
        let trimmed = tail.trim_start();
        if let Some(stripped) = trimmed.strip_prefix("(\"")
            && stripped.starts_with('/')
            && let Some(end) = stripped.find('"')
        {
            out.push_str(kind);
            out.push_str("(\"case-include.txt\"");
            rest = &stripped[end + 1..];
            continue;
        }
        out.push_str(kind);
        rest = tail;
    }
    out.push_str(rest);
    out
}

fn copy_mount_files(from: &Path, to: &Path) -> Result<(), String> {
    if !from.exists() {
        return Ok(());
    }
    let mut stack = vec![from.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).map_err(|err| err.to_string())? {
            let entry = entry.map_err(|err| err.to_string())?;
            let src = entry.path();
            let rel = src.strip_prefix(from).map_err(|err| err.to_string())?;
            let dest = to.join(rel);
            let meta = fs::symlink_metadata(&src).map_err(|err| err.to_string())?;
            if meta.file_type().is_symlink() {
                return Err(format!("rule=T7 file={} item=symlink", rel.display()));
            }
            if meta.is_dir() {
                fs::create_dir_all(&dest).map_err(|err| err.to_string())?;
                stack.push(src);
            } else if meta.is_file() {
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent).map_err(|err| err.to_string())?;
                }
                fs::copy(&src, &dest).map_err(|err| err.to_string())?;
            }
        }
    }
    Ok(())
}

fn rustc_code(stderr: &str) -> String {
    for line in stderr.lines() {
        if let Some(at) = line.find("error[E") {
            let digits: String = line[at + 7..]
                .chars()
                .take_while(|ch| ch.is_ascii_digit())
                .collect();
            if !digits.is_empty() {
                return format!("E{digits}");
            }
        }
    }
    if stderr.lines().any(|line| line.contains("error")) {
        "error".to_owned()
    } else {
        "build".to_owned()
    }
}

fn write_case_mount(
    dir: &Path,
    files: &serde_json::Map<String, serde_json::Value>,
) -> Result<PathBuf, String> {
    let mount = dir.join("mount");
    fs::create_dir_all(&mount).map_err(|err| err.to_string())?;
    for (path, value) in files {
        let Some(text) = value.as_str() else {
            continue;
        };
        let Some(rel) = path.strip_prefix("hoh-client/src/") else {
            continue;
        };
        if rel == "lib.rs" || rel.is_empty() {
            continue;
        }
        let dest = mount.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|err| err.to_string())?;
        }
        let rewritten = rewrite_missing_includes(text);
        if rewritten.contains("case-include.txt")
            && let Some(parent) = dest.parent()
        {
            fs::write(parent.join("case-include.txt"), b"case\n").map_err(|err| err.to_string())?;
        }
        fs::write(&dest, rewritten).map_err(|err| err.to_string())?;
    }
    let width_path = mount.join("width.rs");
    let width = fs::read_to_string(&width_path).unwrap_or_default();
    if (width.contains("include_str") || width.contains("include_bytes"))
        && !mount.join("lib.rs").exists()
    {
        fs::write(mount.join("lib.rs"), b"\n").map_err(|err| err.to_string())?;
    }
    Ok(mount)
}

fn campaign_build(dir: &Path, mount: &Path, target: &Path) -> Result<std::process::Output, String> {
    let src = dir.join("src");
    fs::create_dir_all(&src).map_err(|err| err.to_string())?;
    // The whole mount, so a `#[path]` sibling is a real file (T07S4B2-R-307).
    copy_mount_files(mount, &src)?;
    if !src.join("width.rs").is_file() {
        fs::write(src.join("width.rs"), b"\n").map_err(|err| err.to_string())?;
    }
    let lib = "#![no_std]\n#![forbid(unsafe_code)]\nextern crate alloc;\n\npub mod width;\n";
    fs::write(src.join("lib.rs"), lib).map_err(|err| err.to_string())?;
    let manifest = "\
[workspace]\n\n[package]\nname = \"hoh-width-nostd\"\nversion = \"0.0.0\"\n\
edition = \"2024\"\nrust-version = \"1.99\"\nlicense = \"MIT\"\npublish = false\n\n\
[lib]\npath = \"src/lib.rs\"\ntest = false\ndoctest = false\n\n\
[dependencies]\n\
serde = { version = \"1.0.229\", default-features = false, features = [\"derive\", \"alloc\"] }\n\
serde_json = { version = \"1.0.154\", default-features = false, features = [\"alloc\"] }\n\
unicode-segmentation = \"1.13.3\"\n";
    fs::write(dir.join("Cargo.toml"), manifest).map_err(|err| err.to_string())?;
    let output = Command::new("timeout")
        .arg("180")
        .arg(cargo_program())
        .args(["rustc", "--offline", "--manifest-path"])
        .arg(dir.join("Cargo.toml"))
        .args(["--", "--emit=mir,dep-info", "-D", "warnings"])
        .env("CARGO_TARGET_DIR", target)
        .env("CARGO_TERM_COLOR", "never")
        .current_dir(dir)
        .output()
        .map_err(|err| format!("rule=T7 file=cargo item=spawn {err}"))?;
    Ok(output)
}

fn push_source_rules(path: &Path, rules: &mut Vec<String>) -> Result<(), String> {
    let text = fs::read_to_string(path).map_err(|err| err.to_string())?;
    let file = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("width.rs");
    if !static_items(file, &text).is_empty() {
        rules.push("T1".to_owned());
    }
    if !token_violations(file, &text).is_empty() {
        rules.push("T4".to_owned());
    }
    let embedded_with = tokenize(&text).iter().any(|token| token == "embedded_with");
    if embedded_with || !const_generic_production_violations(file, &text).is_empty() {
        rules.push("T5".to_owned());
    }
    if !closed_api_violations(file, &text).is_empty() {
        rules.push("E2".to_owned());
    }
    Ok(())
}

fn campaign_rules(
    mount: &Path,
    dir: &Path,
    target: &Path,
    built: bool,
) -> Result<Vec<String>, String> {
    let mut rules = Vec::new();
    let width_rs = mount.join("width.rs");
    if width_rs.is_file() {
        push_source_rules(&width_rs, &mut rules)?;
    }
    let width_dir = mount.join("width");
    if width_dir.is_dir() {
        for path in walk_rs(&width_dir)? {
            push_source_rules(&path, &mut rules)?;
        }
    }
    let src_tree = dir.join("src");
    for path in walk_rs(&src_tree)? {
        push_source_rules(&path, &mut rules)?;
    }
    if !built {
        return Ok(rules);
    }
    let scratch = dir.join("dep-scratch");
    fs::create_dir_all(&scratch).map_err(|err| err.to_string())?;
    let staged = Staged {
        package: dir.to_path_buf(),
        manifest: dir.join("Cargo.toml"),
        target: target.to_path_buf(),
        scratch,
        locked: false,
    };
    match dep_files(&staged, false) {
        Err(err) if err.contains("item=env-dep") => rules.push("T2".to_owned()),
        Err(err) => return Err(err),
        Ok(got) => {
            let expect = campaign_expected(dir)?;
            if !dep_sets_equal(&got, &expect) {
                rules.push("T2".to_owned());
            }
        }
    }
    if let Ok(mir) = mir_only(target) {
        let mut names = builtin_types();
        for path in walk_rs(&src_tree).unwrap_or_default() {
            if let Ok(text) = fs::read_to_string(&path) {
                names.extend(module_level_names(&text));
            }
        }
        if !mir_violations_against(&mir, &names).is_empty() {
            rules.push("T3".to_owned());
        }
        let index = campaign_index(&src_tree)?;
        if !production_violations(&mir, &index).is_empty() {
            rules.push("T5".to_owned());
        }
    }
    Ok(rules)
}

fn campaign_expected(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let src = dir.join("src");
    let mut expect = Vec::new();
    for rel in ["lib.rs", "width.rs"] {
        let path = src.join(rel);
        if path.is_file() {
            expect.push(path.canonicalize().map_err(|err| err.to_string())?);
        }
    }
    for path in walk_rs(&src.join("width"))? {
        expect.push(path.canonicalize().map_err(|err| err.to_string())?);
    }
    expect.sort();
    expect.dedup();
    Ok(expect)
}

fn campaign_index(src: &Path) -> Result<BTreeMap<String, Place>, String> {
    let mut index = BTreeMap::new();
    for path in walk_rs(src)? {
        let text = fs::read_to_string(&path).map_err(|err| err.to_string())?;
        let place = file_place(&path);
        for name in module_level_names(&text) {
            index
                .entry(name)
                .and_modify(|old| {
                    if *old != place {
                        *old = Place::Unattributed;
                    }
                })
                .or_insert(place);
        }
    }
    Ok(index)
}

fn walk_rs(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    if !dir.exists() {
        return Ok(out);
    }
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in fs::read_dir(&current).map_err(|err| err.to_string())? {
            let path = entry.map_err(|err| err.to_string())?.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }
    Ok(out)
}

fn mir_only(target: &Path) -> Result<String, String> {
    let deps = target.join("debug/deps");
    let path = newest_guard_artifact(&deps, "mir")?;
    fs::read_to_string(path).map_err(|err| err.to_string())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MirrorFile {
    Missing,
    Symlink,
    File,
}

fn mirror_file(path: &Path) -> Result<MirrorFile, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Ok(MirrorFile::Symlink),
        Ok(meta) if meta.is_file() => Ok(MirrorFile::File),
        Ok(_) => Err(format!("kind {}; copy: {MIRROR_COPY}", path.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(MirrorFile::Missing),
        Err(err) => Err(err.to_string()),
    }
}

fn mirror_rel_files(src: &Path) -> Result<BTreeSet<String>, String> {
    let mut out = BTreeSet::new();
    match mirror_file(&src.join("width.rs"))? {
        MirrorFile::Missing => {}
        _ => {
            out.insert("width.rs".to_owned());
        }
    }
    let width = src.join("width");
    match fs::symlink_metadata(&width) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!(
                "symlink tools-or-product/width; copy: {MIRROR_COPY}"
            ));
        }
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(format!("kind width; copy: {MIRROR_COPY}")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(err) => return Err(err.to_string()),
    }
    let mut stack = vec![width];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).map_err(|err| err.to_string())? {
            let path = entry.map_err(|err| err.to_string())?.path();
            let rel = path
                .strip_prefix(src)
                .map_err(|err| err.to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            let meta = fs::symlink_metadata(&path).map_err(|err| err.to_string())?;
            if meta.file_type().is_symlink() || meta.is_file() {
                out.insert(rel);
            } else if meta.is_dir() {
                stack.push(path);
            } else {
                return Err(format!("kind {rel}; copy: {MIRROR_COPY}"));
            }
        }
    }
    Ok(out)
}

fn path_depth(root: &Path, rel: &str) -> Result<usize, String> {
    let path = root.join(rel);
    let root_c = root.canonicalize().map_err(|err| err.to_string())?;
    let path_c = path
        .canonicalize()
        .map_err(|_| format!("missing {rel}; copy: {MIRROR_COPY}"))?;
    let relative = path_c
        .strip_prefix(&root_c)
        .map_err(|_| format!("depth {rel}; copy: {MIRROR_COPY}"))?;
    Ok(relative.components().count())
}

/// Same relative set, same bytes, same depth. The error names one path and the copy
/// command, and does not include file bytes (T1', T8).
fn check_mirror(root: &Path) -> Result<(), String> {
    let product_dir = "crates/hoh-client/src/width";
    let mirror_dir = "tools/width-nostd/src/width";
    let product_depth = path_depth(root, product_dir)?;
    let guard_depth = path_depth(root, mirror_dir)?;
    if product_depth != guard_depth {
        return Err(format!(
            "depth {product_dir}={product_depth} {mirror_dir}={guard_depth}; copy: {MIRROR_COPY}"
        ));
    }
    let product = root.join("crates/hoh-client/src");
    let mirror = root.join("tools/width-nostd/src");
    let mut rels = mirror_rel_files(&product)?;
    rels.extend(mirror_rel_files(&mirror)?);
    for rel in rels {
        let product_path = product.join(&rel);
        let mirror_path = mirror.join(&rel);
        match (mirror_file(&product_path)?, mirror_file(&mirror_path)?) {
            (MirrorFile::Missing, MirrorFile::Missing) => {}
            (MirrorFile::Missing, _) => {
                return Err(format!(
                    "extra tools/width-nostd/src/{rel}; copy: {MIRROR_COPY}"
                ));
            }
            (_, MirrorFile::Missing) => {
                return Err(format!(
                    "missing crates/hoh-client/src/{rel}; copy: {MIRROR_COPY}"
                ));
            }
            (MirrorFile::Symlink, _) | (_, MirrorFile::Symlink) => {
                return Err(format!(
                    "symlink crates/hoh-client/src/{rel}; copy: {MIRROR_COPY}"
                ));
            }
            (MirrorFile::File, MirrorFile::File) => {
                let left = fs::read(&product_path).map_err(|err| err.to_string())?;
                let right = fs::read(&mirror_path).map_err(|err| err.to_string())?;
                if left != right {
                    return Err(format!(
                        "differs crates/hoh-client/src/{rel}; copy: {MIRROR_COPY}"
                    ));
                }
            }
        }
    }
    Ok(())
}

struct PrivateRepo(PathBuf);

impl Drop for PrivateRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn private_repo_copy(label: &str) -> Result<PrivateRepo, String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| err.to_string())?
        .as_nanos();
    let root = scratch_root().join(format!("s4b2f2b-mirror-{label}-{stamp}"));
    let real = repo_root().canonicalize().map_err(|err| err.to_string())?;
    let pairs = [
        (
            real.join("crates/hoh-client/src/width.rs"),
            root.join("crates/hoh-client/src/width.rs"),
        ),
        (
            real.join("tools/width-nostd/src/width.rs"),
            root.join("tools/width-nostd/src/width.rs"),
        ),
    ];
    for (from, to) in pairs {
        copy_file(&from, &to)?;
    }
    copy_tree(
        &real.join("crates/hoh-client/src/width"),
        &root.join("crates/hoh-client/src/width"),
    )?;
    copy_tree(
        &real.join("tools/width-nostd/src/width"),
        &root.join("tools/width-nostd/src/width"),
    )?;
    Ok(PrivateRepo(root))
}

#[test]
fn test_015_t1_mirror_is_byte_identical() -> Result<(), String> {
    let root = repo_root().canonicalize().map_err(|err| err.to_string())?;
    check_mirror(&root)
}

#[test]
fn test_015_t7_mirror_one_byte_is_rejected() -> Result<(), String> {
    let owned = private_repo_copy("byte")?;
    let path = owned.0.join("tools/width-nostd/src/width.rs");
    let mut bytes = fs::read(&path).map_err(|err| err.to_string())?;
    let index = bytes
        .len()
        .checked_sub(1)
        .ok_or("rule=T1 file=width.rs item=empty")?;
    bytes[index] ^= 0x01;
    fs::write(&path, &bytes).map_err(|err| err.to_string())?;
    let err = check_mirror(&owned.0).map_or_else(|err| err, |_| "passed".to_owned());
    if !err.starts_with("differs crates/hoh-client/src/width.rs; copy: ")
        || !err.contains(MIRROR_COPY)
    {
        return Err(err);
    }
    if err.contains("The pure functions") {
        return Err("rule=T8 file=width.rs item=content".to_owned());
    }
    Ok(())
}

#[test]
fn test_015_t7_mirror_extra_file_is_rejected() -> Result<(), String> {
    let owned = private_repo_copy("extra")?;
    let path = owned.0.join("tools/width-nostd/src/width/t7_extra.rs");
    fs::write(&path, b"fn t7_extra() {}\n").map_err(|err| err.to_string())?;
    let err = check_mirror(&owned.0).map_or_else(|err| err, |_| "passed".to_owned());
    if !err.starts_with("extra tools/width-nostd/src/width/t7_extra.rs; copy: ")
        || !err.contains(MIRROR_COPY)
    {
        return Err(err);
    }
    if err.contains("fn t7_extra") {
        return Err("rule=T8 file=t7_extra.rs item=content".to_owned());
    }
    Ok(())
}

#[test]
fn test_015_t7_mirror_missing_file_is_rejected() -> Result<(), String> {
    let owned = private_repo_copy("missing")?;
    let path = owned.0.join("tools/width-nostd/src/width/classify.rs");
    fs::remove_file(&path).map_err(|err| err.to_string())?;
    let err = check_mirror(&owned.0).map_or_else(|err| err, |_| "passed".to_owned());
    if !err.starts_with("missing crates/hoh-client/src/width/classify.rs; copy: ")
        || !err.contains(MIRROR_COPY)
    {
        return Err(err);
    }
    if err.contains("fn classify") {
        return Err("rule=T8 file=classify.rs item=content".to_owned());
    }
    Ok(())
}

/// T7. Ignored until a slot sets `HOH_T7_CASES` (one json object of review cases)
/// and `HOH_T7_OUT` (the table path). A clean control stays clean. Every other case
/// must be caught. Compiler stderr is written beside the table; the table names the rule.
#[test]
#[ignore = "T7 campaign"]
fn test_015_t7_review_cases() -> Result<(), String> {
    let cases_path = std::env::var_os("HOH_T7_CASES").ok_or("rule=T7 file=cases item=unset")?;
    let out_path = std::env::var_os("HOH_T7_OUT").ok_or("rule=T7 file=out item=unset")?;
    let bytes = fs::read(&cases_path).map_err(|err| err.to_string())?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|err| err.to_string())?;
    let cases = value.as_object().ok_or("rule=T7 file=cases item=object")?;
    let mut names: Vec<&String> = cases.keys().collect();
    names.sort();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| err.to_string())?
        .as_nanos();
    let shared = CampaignTarget(scratch_root().join(format!("s4b2f2-campaign-{stamp}")));
    fs::create_dir_all(&shared.0).map_err(|err| err.to_string())?;
    let log_dir = PathBuf::from(&out_path).with_extension("d");
    fs::create_dir_all(&log_dir).map_err(|err| err.to_string())?;
    let mut rows = Vec::new();
    let mut survived = 0u32;
    for name in names {
        let Some(files) = cases.get(name).and_then(|value| value.as_object()) else {
            return Err("rule=T7 file=cases item=shape".to_owned());
        };
        let safe: String = name
            .chars()
            .map(|ch| {
                if ch.is_ascii_alphanumeric() || ch == '-' {
                    ch
                } else {
                    '_'
                }
            })
            .collect();
        let case = CaseDir(scratch_root().join(format!("s4b2f2-case-{stamp}-{safe}")));
        fs::create_dir_all(&case.0).map_err(|err| err.to_string())?;
        let mount = write_case_mount(&case.0, files)?;
        let output = campaign_build(&case.0, &mount, &shared.0)?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        fs::write(log_dir.join(format!("{safe}.log")), stderr.as_bytes())
            .map_err(|err| err.to_string())?;
        let built = output.status.success();
        let mut rules = campaign_rules(&mount, &case.0, &shared.0, built)?;
        if !built {
            rules.push(format!("T1:{}", rustc_code(&stderr)));
        }
        rules.sort();
        rules.dedup();
        let verdict = if rules.is_empty() {
            "CLEAN".to_owned()
        } else {
            rules.join("+")
        };
        if verdict == "CLEAN" && !name.contains("clean") {
            survived += 1;
        }
        rows.push(format!("{name}\t{verdict}"));
    }
    fs::write(&out_path, rows.join("\n") + "\n").map_err(|err| err.to_string())?;
    if survived == 0 {
        Ok(())
    } else {
        Err(format!("rule=T7 file=campaign item=survived {survived}"))
    }
}

fn e2_names(src: &str) -> Vec<String> {
    closed_api_violations("width.rs", src)
        .into_iter()
        .filter_map(|hit| {
            hit.strip_prefix("rule=E2 file=width.rs item=")
                .map(str::to_owned)
        })
        .collect()
}

#[test]
fn test_015_e2_current_width_passes_with_an_empty_allowlist() -> Result<(), String> {
    if !E2_ALLOW.is_empty() {
        return Err("rule=E2 file=allow item=list".to_owned());
    }
    let root = repo_root();
    for path in mirror_sources(&root) {
        let text = fs::read_to_string(&path).map_err(|err| err.to_string())?;
        let file = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("width.rs");
        let hits = closed_api_violations(file, &text);
        if !hits.is_empty() {
            return Err(hits.join("\n"));
        }
    }
    Ok(())
}

#[test]
fn test_015_e2_closed_api_names_the_item_not_the_parameter() {
    let plants = [
        (
            "last_column_cells_with",
            "pub fn last_column_cells_with<Range: Fn() -> bool>(range: Range) -> bool { range() }\n",
        ),
        (
            "k1_range",
            "pub fn k1_range<Range: Fn() -> bool>(range: Range) -> bool { range() }\n",
        ),
        (
            "k2_write",
            "pub fn k2_write(w: &mut dyn core::fmt::Write) { let _ = w; }\n",
        ),
        (
            "k4_value",
            "pub fn k4_value<Value: Iterator<Item = u8>>(value: Value) -> Option<u8> { value.next() }\n",
        ),
        (
            "k_impl",
            "pub fn k_impl(callback: impl FnMut() -> bool) -> bool { callback() }\n",
        ),
        ("k_ptr", "pub fn k_ptr(callback: fn()) { callback(); }\n"),
        (
            "k_where",
            "pub fn k_where<T>(value: T) -> T where T: FnOnce() -> T { value }\n",
        ),
        ("Behaviour", "trait Behaviour { fn go(&self); }\n"),
        ("S", "struct S { callback: fn() }\n"),
    ];
    for (item, src) in plants {
        let names = e2_names(src);
        assert!(
            names.iter().any(|name| name == item),
            "rule=E2 file=width.rs item={item} got {names:?}"
        );
        assert!(
            names
                .iter()
                .all(|name| !name.contains("Fn") && !name.contains("dyn") && !name.contains(':')),
            "rule=T8 file=width.rs item={item} got {names:?}"
        );
    }
}

#[test]
fn test_015_e2_bb_plant_fails_by_item_name() -> Result<(), String> {
    let root = repo_root().canonicalize().map_err(|err| err.to_string())?;
    let append =
        "\npub fn last_column_cells_with<Range: Fn() -> bool>(range: Range) -> bool { range() }\n";
    let staged = stage_plant(&root, append)?;
    let planted =
        fs::read_to_string(staged.package.join("src/width.rs")).map_err(|err| err.to_string())?;
    let hits = closed_api_violations("width.rs", &planted);
    if !hits
        .iter()
        .any(|hit| hit == "rule=E2 file=width.rs item=last_column_cells_with")
    {
        return Err(if hits.is_empty() {
            "rule=E2 file=width.rs item=last_column_cells_with".to_owned()
        } else {
            hits.join("\n")
        });
    }
    run_profile(&staged, false)?;
    let mir = mir_text(&staged, false)?;
    let t3 = mir_violations_of_width(&root, &mir)?;
    if t3.iter().any(|hit| hit.contains("last_column_cells_with")) {
        return Err("rule=T3 file=mir item=last_column_cells_with".to_owned());
    }
    Ok(())
}

#[test]
fn test_015_t1_static_item_is_named() {
    let hits = static_items("plant.rs", "static PLANT: u8 = 1;\n");
    assert!(
        hits.iter()
            .any(|hit| hit == "rule=T1 file=plant.rs item=static"),
        "{hits:?}"
    );
}

#[test]
fn test_015_t2_env_dep_line_is_refused() -> Result<(), String> {
    let root = repo_root().canonicalize().map_err(|err| err.to_string())?;
    let staged = stage_guard(&root)?;
    let deps = staged.target.join("debug/deps");
    fs::create_dir_all(&deps).map_err(|err| err.to_string())?;
    fs::write(deps.join("hoh_width_nostd-m1.d"), b"# env-dep:NAME_ONLY\n")
        .map_err(|err| err.to_string())?;
    match dep_files(&staged, false) {
        Err(err) if err == "rule=T2 file=dep-info item=env-dep" => Ok(()),
        Err(err) => Err(err),
        Ok(_) => Err("rule=T2 file=dep-info item=env-dep".to_owned()),
    }
}

#[test]
fn test_015_t2_dep_sets_equal_rejects_an_extra_path() {
    let kept = PathBuf::from("kept.rs");
    let extra = PathBuf::from("extra.rs");
    assert!(dep_sets_equal(
        std::slice::from_ref(&kept),
        std::slice::from_ref(&kept)
    ));
    assert!(
        !dep_sets_equal(&[kept.clone(), extra], &[kept]),
        "rule=T2 file=dep-info item=extra"
    );
}

#[test]
fn test_015_t1_mirror_depth_mismatch_is_rejected() -> Result<(), String> {
    let owned = private_repo_copy("depth")?;
    let guard_width = owned.0.join("tools/width-nostd/src/width");
    let deeper = owned.0.join("deeper/nest/width");
    copy_tree(&guard_width, &deeper)?;
    fs::remove_dir_all(&guard_width).map_err(|err| err.to_string())?;
    symlink(&deeper, &guard_width).map_err(|err| err.to_string())?;
    let err = check_mirror(&owned.0).map_or_else(|err| err, |_| "passed".to_owned());
    if err.starts_with("depth") {
        Ok(())
    } else {
        Err(err)
    }
}

#[test]
fn test_015_t3_body_fn_pointer_is_refused() {
    let mir = "fn t3_fn_ptr() {\n    let mut _1: fn();\n}\n";
    let hits = mir_violations(mir);
    assert!(
        hits.iter()
            .any(|hit| hit.contains("rule=T3") && hit.contains("item=t3_fn_ptr")),
        "{hits:?}"
    );
}

#[test]
fn test_015_t5_true_false_turbofish_is_refused() {
    let src = "fn f() { let _ = Thing::<true>; let _ = Thing::<false>; }\n";
    let hits = const_generic_production_violations("p.rs", src);
    assert!(
        hits.iter()
            .any(|hit| hit.contains("rule=T5") && hit.contains("item=f")),
        "{hits:?}"
    );
}

#[test]
fn test_015_t5_outside_allows_embedded_and_refuses_the_builder() {
    let index = BTreeMap::new();
    let embedded = "\
fn tui::<impl at crates/hoh-client/src/tui/style.rs:975:1: 975:2>::paint() {\n\
    _1 = width::Intersection::embedded() -> bb0;\n\
}\n";
    let allowed = production_violations(embedded, &index);
    assert!(allowed.is_empty(), "{allowed:?}");
    let builder = "\
fn tui::<impl at crates/hoh-client/src/tui/style.rs:975:1: 975:2>::paint() {\n\
    _1 = width::Intersection::build_production_intersection() -> bb0;\n\
}\n";
    let hits = production_violations(builder, &index);
    assert!(
        hits.iter()
            .any(|hit| hit.contains("rule=T5") && hit.contains("item=paint")),
        "{hits:?}"
    );
    let bare = "\
fn classify::hidden() {\n\
    _1 = width::Intersection::of() -> bb0;\n\
}\n";
    let bare_hits = production_violations(bare, &index);
    assert!(
        bare_hits
            .iter()
            .any(|hit| hit.contains("rule=T5") && hit.contains("item=hidden")),
        "{bare_hits:?}"
    );
    let cache = "\
fn width_cache::<impl at crates/hoh-client/src/width_cache.rs:1:1: 1:2>::embedded() {\n\
    _1 = width::embedded::build_production_intersection() -> bb0;\n\
}\n";
    let cache_hits = production_violations(cache, &index);
    assert!(cache_hits.is_empty(), "{cache_hits:?}");
}

#[test]
fn test_015_r305_guard_declares_nostd_features() -> Result<(), String> {
    let root = repo_root().canonicalize().map_err(|err| err.to_string())?;
    let output = Command::new("timeout")
        .arg("180")
        .arg(cargo_program())
        .args([
            "metadata",
            "--locked",
            "--offline",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(root.join("Cargo.toml"))
        .env("CARGO_TERM_COLOR", "never")
        .output()
        .map_err(|err| format!("rule=T1 file=metadata item=spawn {err}"))?;
    if !output.status.success() {
        return Err("rule=T1 file=metadata item=guard".to_owned());
    }
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|err| err.to_string())?;
    let packages = value
        .get("packages")
        .and_then(|item| item.as_array())
        .ok_or("rule=T1 file=metadata item=packages")?;
    let guard = packages
        .iter()
        .find(|pkg| pkg.get("name").and_then(|name| name.as_str()) == Some("hoh-width-nostd"))
        .ok_or("rule=T1 file=metadata item=hoh-width-nostd")?;
    let deps = guard
        .get("dependencies")
        .and_then(|item| item.as_array())
        .ok_or("rule=T1 file=metadata item=dependencies")?;
    if deps.len() != 3 {
        return Err("rule=T1 file=Cargo.toml item=dependencies".to_owned());
    }
    let want = [
        ("serde", false, ["alloc", "derive"].as_slice()),
        ("serde_json", false, ["alloc"].as_slice()),
        ("unicode-segmentation", true, [].as_slice()),
    ];
    for (name, default_features, features) in want {
        let dep = deps
            .iter()
            .find(|dep| dep.get("name").and_then(|item| item.as_str()) == Some(name))
            .ok_or_else(|| format!("rule=T1 file=Cargo.toml item={name}"))?;
        let got_default = dep
            .get("uses_default_features")
            .and_then(|item| item.as_bool())
            .ok_or_else(|| format!("rule=T1 file=Cargo.toml item={name}"))?;
        if got_default != default_features || !dep.get("path").is_none_or(|item| item.is_null()) {
            return Err(format!("rule=T1 file=Cargo.toml item={name}"));
        }
        let mut got: BTreeSet<&str> = dep
            .get("features")
            .and_then(|item| item.as_array())
            .ok_or_else(|| format!("rule=T1 file=Cargo.toml item={name}"))?
            .iter()
            .filter_map(|item| item.as_str())
            .collect();
        for flag in features {
            if !got.remove(flag) {
                return Err(format!("rule=T1 file=Cargo.toml item={name}"));
            }
        }
        if !got.is_empty() {
            return Err(format!("rule=T1 file=Cargo.toml item={name}"));
        }
    }
    Ok(())
}

#[test]
fn test_015_r307_absolute_include_becomes_a_sibling_file() {
    let text = "pub const T: &str = include_str!(\"/missing/probe.txt\");\n";
    let got = rewrite_missing_includes(text);
    assert!(got.contains("include_str!(\"case-include.txt\")"), "{got}");
    assert!(!got.contains("/missing"), "{got}");
    let kept = rewrite_missing_includes("const T: &str = include_str!(\"local.txt\");\n");
    assert!(kept.contains("local.txt"), "{kept}");
}

// ---------------------------------------------------------------------------------------------------------------
// E1 (Amendment 4, Amendment 5): untrimmed MIR of hoh-client's width equals the mirror, after one
// normalisation. Both sides pass `-Zub-checks=no` (Amendment 5): the compiler inserts pointer
// checks in the std crate and none in the no_std mirror.

/// Crate names of the two crates allowed to see `-Z` flags. No dependency is named.
const E1_BOOTSTRAP: &str = "hoh_client,hoh_width_nostd";

const E1_STD_ONLY: &[&str] = &[
    "env", "fs", "process", "io", "path", "net", "os", "thread", "sync", "time",
];

/// `fn(std::sync::Arc<u8>) -> alloc::sync::Arc<u8>`: today's compile-time identity proof.
type E1ArcIdentity = fn(std::sync::Arc<u8>) -> alloc::sync::Arc<u8>;

/// Compile-time proof that `std::sync::Arc` is `alloc::sync::Arc` (Amendment 5).
/// A type that is not that re-export does not compile in this signature. Returns its argument.
fn e1_sync_arc_identity(value: std::sync::Arc<u8>) -> alloc::sync::Arc<u8> {
    value
}

/// Closed per-item re-export fold. The ten-root exception stays for every other item.
/// Today exactly `sync::Arc` (`std::sync::Arc` and `alloc::sync::Arc` are one token).
/// The function is the identity proof. A new entry needs the same proof and a lead ruling.
const E1_ITEM_FOLD: &[(&str, E1ArcIdentity)] = &[("sync::Arc", e1_sync_arc_identity)];

/// Amendment 5: compiler-inserted pointer checks in the std crate, none in the no_std mirror.
const E1_UB_CHECKS: &str = "-Zub-checks=no";

fn e1_gate() -> std::sync::MutexGuard<'static, ()> {
    static GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    GATE.lock().unwrap_or_else(|err| err.into_inner())
}

/// Where an E1 temp directory is created when the caller did not name a parent.
/// Red: this is the repo evidence tree. The next commit moves it out of there.
fn e1_fallback_parent() -> PathBuf {
    repo_root().join(".hoh-dev/self-tests/m4t07/s4b2/fix3c/e1-tmp")
}

/// One diagnostic file for the calling test. Red: every test shares the repo evidence file.
fn e1_diag_file() -> PathBuf {
    repo_root().join(".hoh-dev/self-tests/m4t07/s4b2/fix3c/e1-irreducible.txt")
}

fn e1_parent_dir() -> Result<PathBuf, String> {
    if let Some(parent) = std::env::var_os("HOH_WIDTH_TEMP_PARENT") {
        return Ok(PathBuf::from(parent));
    }
    let fallback = e1_fallback_parent();
    fs::create_dir_all(&fallback).map_err(|err| err.to_string())?;
    Ok(fallback)
}

/// Diagnostics are per-test files outside the repo evidence tree (T07S4B2-R-457, R-406).
#[test]
fn test_015_r457_diagnostics_are_per_test_files() {
    let path = e1_diag_file();
    assert!(
        !path.components().any(|c| c.as_os_str() == ".hoh-dev"),
        "rule=R457 file=width_boundary item=self-tests"
    );
    let fallback = e1_fallback_parent();
    assert!(
        !fallback.components().any(|c| c.as_os_str() == ".hoh-dev"),
        "rule=R406 file=width_boundary item=fallback"
    );
    let left = std::thread::Builder::new()
        .name("r457-left".to_owned())
        .spawn(e1_diag_file)
        .expect("spawn")
        .join()
        .expect("join");
    let right = std::thread::Builder::new()
        .name("r457-right".to_owned())
        .spawn(e1_diag_file)
        .expect("spawn")
        .join()
        .expect("join");
    assert_ne!(left, right, "rule=R457 file=width_boundary item=shared");
}

struct E1Dir(PathBuf);

impl E1Dir {
    fn new() -> Result<Self, String> {
        let parent = e1_parent_dir()?;
        let output = Command::new("mktemp")
            .args(["-d", "-p"])
            .arg(&parent)
            .arg("s4b2f3c-XXXXXX")
            .output()
            .map_err(|err| err.to_string())?;
        if !output.status.success() {
            return Err("rule=E1 body=mktemp line=1".to_owned());
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let path = PathBuf::from(text.trim());
        if path.as_os_str().is_empty() {
            return Err("rule=E1 body=mktemp line=1".to_owned());
        }
        let log = repo_root().join(".hoh-dev/self-tests/m4t07/s4b2/fix3c/e1-dirs.txt");
        if let Some(dir) = log.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(&log) {
            use std::io::Write;
            let _ = writeln!(file, "{}", path.display());
        }
        Ok(Self(path))
    }
}

impl Drop for E1Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn free_gib() -> Result<u64, String> {
    let output = Command::new("df")
        .args(["-BG", "/"])
        .output()
        .map_err(|err| err.to_string())?;
    if !output.status.success() {
        return Err("rule=E1 body=df line=1".to_owned());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().nth(1).unwrap_or("");
    let avail = line.split_whitespace().nth(3).unwrap_or("");
    avail
        .trim_end_matches('G')
        .parse::<u64>()
        .map_err(|_| "rule=E1 body=df line=1".to_owned())
}

fn ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn is_lifetime_at(bytes: &[u8], index: usize) -> bool {
    match bytes.get(index + 1) {
        Some(next) => next.is_ascii_alphabetic() || *next == b'_',
        None => false,
    }
}

/// Run `map` on code and copy string and character literals through unchanged.
fn map_literals(line: &str, mut map: impl FnMut(&str) -> String) -> String {
    let bytes = line.as_bytes();
    let mut out = String::new();
    let mut index = 0;
    while index < bytes.len() {
        let start = index;
        while index < bytes.len()
            && bytes[index] != b'"'
            && !(bytes[index] == b'\'' && !is_lifetime_at(bytes, index))
        {
            index += 1;
        }
        if start < index {
            out.push_str(&map(&line[start..index]));
        }
        if index >= bytes.len() {
            break;
        }
        let quote = bytes[index];
        let literal = index;
        index += 1;
        while index < bytes.len() {
            if bytes[index] == b'\\' {
                index = (index + 2).min(bytes.len());
                continue;
            }
            if bytes[index] == quote {
                index += 1;
                break;
            }
            index += 1;
        }
        out.push_str(&line[literal..index]);
    }
    out
}

fn map_spans(text: &str) -> String {
    let pairs = [
        ("crates/hoh-client/src/width.rs", "WIDTH_SRC.rs"),
        ("tools/width-nostd/src/width.rs", "WIDTH_SRC.rs"),
        ("crates/hoh-client/src/width/", "WIDTH_SRC/"),
        ("tools/width-nostd/src/width/", "WIDTH_SRC/"),
    ];
    let mut out = text.to_owned();
    for (from, to) in pairs {
        out = out.replace(from, to);
    }
    out
}

fn map_crate(text: &str) -> String {
    const NEEDLES: &[&str] = &["hoh_width_nostd::width", "hoh_client::width"];
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut index = 0;
    while index < bytes.len() {
        let mut matched = false;
        if index == 0 || !ident_byte(bytes[index - 1]) {
            for needle in NEEDLES {
                if text[index..].starts_with(needle) {
                    let after = index + needle.len();
                    if after >= bytes.len() || !ident_byte(bytes[after]) {
                        out.push_str("WIDTH_CRATE");
                        index = after;
                        matched = true;
                        break;
                    }
                }
            }
        }
        if matched {
            continue;
        }
        let ch = text[index..].chars().next().unwrap_or('\u{FFFD}');
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

/// `segment` plus the next path segment is on the closed item list (today `sync::Arc`).
fn e1_item_folded(segment: &str, after_segment: &str) -> bool {
    if !after_segment.starts_with("::") {
        return false;
    }
    let bytes = after_segment.as_bytes();
    let mut end = 2;
    while end < bytes.len() && ident_byte(bytes[end]) {
        end += 1;
    }
    if end == 2 {
        return false;
    }
    let item = &after_segment[2..end];
    E1_ITEM_FOLD.iter().any(|(path, _proof)| {
        path.split_once("::")
            .is_some_and(|(root, name)| root == segment && name == item)
    })
}

fn map_reexport(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut index = 0;
    while index < bytes.len() {
        if (index == 0 || !ident_byte(bytes[index - 1])) && ident_byte(bytes[index]) {
            let start = index;
            index += 1;
            while index < bytes.len() && ident_byte(bytes[index]) {
                index += 1;
            }
            let word = &text[start..index];
            if matches!(word, "std" | "core" | "alloc") && text[index..].starts_with("::") {
                let seg_at = index + 2;
                let mut seg_end = seg_at;
                while seg_end < bytes.len() && ident_byte(bytes[seg_end]) {
                    seg_end += 1;
                }
                let seg = &text[seg_at..seg_end];
                let folded_root = seg.is_empty() || !E1_STD_ONLY.contains(&seg);
                // `std::sync::Arc` and `alloc::sync::Arc` only. The ten roots stay for every other item.
                let folded_item =
                    matches!(word, "std" | "alloc") && e1_item_folded(seg, &text[seg_end..]);
                if folded_root || folded_item {
                    out.push_str("REEXPORT");
                    continue;
                }
            }
            out.push_str(word);
            continue;
        }
        let ch = text[index..].chars().next().unwrap_or('\u{FFFD}');
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

/// The one normalisation: crate path, re-export spelling (ten roots stay, except the closed
/// item list), and the width source-root span.
fn normalize_e1(line: &str) -> String {
    map_literals(line, |code| map_reexport(&map_crate(&map_spans(code))))
}

/// Def path through the signature parenthesis, keeping span colons inside `<>` and `{}`.
fn e1_def_path(header: &str) -> &str {
    let rest = header
        .trim_start()
        .strip_prefix("fn ")
        .or_else(|| header.trim_start().strip_prefix("const "))
        .or_else(|| header.trim_start().strip_prefix("static "))
        .unwrap_or(header.trim_start());
    let bytes = rest.as_bytes();
    let mut angle = 0i32;
    let mut brace = 0i32;
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'-' && index + 1 < bytes.len() && bytes[index + 1] == b'>' {
            index += 2;
            continue;
        }
        match bytes[index] {
            b'<' => angle += 1,
            b'>' => angle -= 1,
            b'{' => brace += 1,
            b'}' => brace -= 1,
            b'(' if angle == 0 && brace == 0 => break,
            b':' if angle == 0 && brace == 0 => {
                let next_colon = index + 1 < bytes.len() && bytes[index + 1] == b':';
                let prev_colon = index > 0 && bytes[index - 1] == b':';
                if !next_colon && !prev_colon {
                    break;
                }
            }
            _ => {}
        }
        index += 1;
    }
    rest[..index].trim()
}

fn def_is_width(def: &str) -> bool {
    let rest = def
        .strip_prefix("hoh_client::")
        .or_else(|| def.strip_prefix("hoh_width_nostd::"))
        .unwrap_or(def);
    rest == "width" || rest.starts_with("width::")
}

fn first_span(header: &str) -> Option<&str> {
    let at = header.find(" at ").map(|index| index + 4);
    let closure = header
        .find("closure@")
        .map(|index| index + "closure@".len());
    let start = match (at, closure) {
        (Some(a), Some(c)) => a.min(c),
        (Some(a), None) => a,
        (None, Some(c)) => c,
        (None, None) => return None,
    };
    let rest = &header[start..];
    let end = rest.find([':', ' ']).unwrap_or(rest.len());
    Some(&rest[..end])
}

fn span_is_width(path: &str) -> bool {
    path.ends_with("/width.rs") || path.contains("/src/width/")
}

fn is_width_header(header: &str) -> bool {
    def_is_width(e1_def_path(header)) || first_span(header).is_some_and(span_is_width)
}

fn is_e1_header(line: &str) -> bool {
    !line.starts_with([' ', '\t'])
        && (line.starts_with("fn ") || line.starts_with("const ") || line.starts_with("static "))
}

fn brace_scan(line: &str) -> (i32, bool) {
    let bytes = line.as_bytes();
    let mut index = 0;
    let mut delta = 0i32;
    let mut saw = false;
    while index < bytes.len() {
        if bytes[index] == b'"' || (bytes[index] == b'\'' && !is_lifetime_at(bytes, index)) {
            let quote = bytes[index];
            index += 1;
            while index < bytes.len() {
                if bytes[index] == b'\\' {
                    index = (index + 2).min(bytes.len());
                    continue;
                }
                if bytes[index] == quote {
                    index += 1;
                    break;
                }
                index += 1;
            }
            continue;
        }
        match bytes[index] {
            b'{' => {
                delta += 1;
                saw = true;
            }
            b'}' => delta -= 1,
            _ => {}
        }
        index += 1;
    }
    (delta, saw)
}

type E1Bodies = BTreeMap<String, Vec<String>>;

/// Rustc prints a constructor twice: the runtime body, then `// MIR FOR CTFE` and the same def.
/// The comment is part of the body's identity, not a path mapping.
fn e1_ctfe(lines: &[&str], index: usize) -> bool {
    let mut prev = index;
    while prev > 0 {
        prev -= 1;
        let line = lines[prev].trim();
        if line.is_empty() {
            continue;
        }
        return line == "// MIR FOR CTFE";
    }
    false
}

fn extract_width_bodies(mir: &str) -> Result<E1Bodies, String> {
    let lines: Vec<&str> = mir.lines().collect();
    let mut index = 0;
    let mut bodies = BTreeMap::new();
    while index < lines.len() {
        if !is_e1_header(lines[index]) {
            index += 1;
            continue;
        }
        let start = index;
        let mut depth = 0i32;
        let mut saw = false;
        loop {
            let (delta, opened) = brace_scan(lines[index]);
            depth += delta;
            saw |= opened;
            let one_line = !saw && depth == 0 && lines[index].ends_with(';');
            let closed = saw && depth <= 0;
            index += 1;
            if one_line || closed {
                break;
            }
            if index >= lines.len() || index - start > 200_000 {
                return Err("rule=E1 body=parse line=1".to_owned());
            }
        }
        if !is_width_header(lines[start]) {
            continue;
        }
        let body: Vec<String> = lines[start..index]
            .iter()
            .map(|line| normalize_e1(line))
            .collect();
        let mut key = normalize_e1(e1_def_path(lines[start]));
        if e1_ctfe(&lines, start) {
            key.push_str(" ctfe");
        }
        if key.is_empty() {
            return Err("rule=E1 body=parse line=1".to_owned());
        }
        if bodies.insert(key.clone(), body).is_some() {
            return Err(format!("rule=E1 body={key} line=duplicate"));
        }
    }
    Ok(bodies)
}

fn note_mark(text: &str) {
    let path = repo_root().join(".hoh-dev/self-tests/m4t07/s4b2/fix3c/e1-irreducible.txt");
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        use std::io::Write;
        let _ = writeln!(file, "== {text}");
    }
}

fn note_irreducible(key: &str, line: usize, product: &str, guard: &str) {
    let path = repo_root().join(".hoh-dev/self-tests/m4t07/s4b2/fix3c/e1-irreducible.txt");
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(&path) else {
        return;
    };
    use std::io::Write;
    let _ = writeln!(file, "body={key}");
    let _ = writeln!(file, "line={line}");
    let _ = writeln!(file, "product={product}");
    let _ = writeln!(file, "guard={guard}");
    let _ = writeln!(file, "----");
}

fn e1_diff(left: &E1Bodies, right: &E1Bodies) -> Result<(), String> {
    let mut keys = BTreeSet::new();
    keys.extend(left.keys().cloned());
    keys.extend(right.keys().cloned());
    for key in keys {
        match (left.get(&key), right.get(&key)) {
            (Some(a), Some(b)) => {
                let lines = a.len().max(b.len());
                for index in 0..lines {
                    if a.get(index) != b.get(index) {
                        let n = index + 1;
                        note_irreducible(
                            &key,
                            n,
                            a.get(index).map(String::as_str).unwrap_or(""),
                            b.get(index).map(String::as_str).unwrap_or(""),
                        );
                        return Err(format!("rule=E1 body={key} line={n}"));
                    }
                }
            }
            (Some(_), None) => return Err(format!("rule=E1 body={key} line=missing")),
            (None, Some(_)) => return Err(format!("rule=E1 body={key} line=extra")),
            (None, None) => {}
        }
    }
    Ok(())
}

/// Production E1 judge on two MIR texts. The error names the body and the line, never the line text.
fn e1_compare(product: &str, guard: &str) -> Result<(), String> {
    let left = extract_width_bodies(product)?;
    let right = extract_width_bodies(guard)?;
    e1_diff(&left, &right)
}

/// Argv of one side's E1 command. Both packages and both profiles use it: Amendment 4's form
/// plus `-Zub-checks=no`.
fn e1_argv(package: &str, profile: &str, target: &Path, mir: &Path) -> Vec<String> {
    let mut argv = vec![
        "rustc".to_owned(),
        "--offline".to_owned(),
        "--locked".to_owned(),
        "-p".to_owned(),
        package.to_owned(),
        "--lib".to_owned(),
        "--profile".to_owned(),
        profile.to_owned(),
        "--target-dir".to_owned(),
        target.display().to_string(),
        "--".to_owned(),
        "--cap-lints=allow".to_owned(),
        format!("--emit=mir={}", mir.display()),
        "-Ztrim-diagnostic-paths=false".to_owned(),
        "-Zinline-mir=no".to_owned(),
        "-Zno-codegen".to_owned(),
    ];
    // Amendment 5: compiler-inserted pointer checks in the std crate, none in the no_std mirror.
    argv.push(E1_UB_CHECKS.to_owned());
    argv
}

fn emit_mir(
    root: &Path,
    package: &str,
    profile: &str,
    target: &Path,
    mir: &Path,
) -> Result<(), String> {
    let mut command = Command::new("timeout");
    command
        .arg("600")
        .arg(cargo_program())
        .current_dir(root)
        .args(e1_argv(package, profile, target, mir))
        .env("RUSTC", rustc_program())
        .env("RUSTC_BOOTSTRAP", E1_BOOTSTRAP)
        .env("CARGO_TERM_COLOR", "never")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .env_remove("CARGO_TARGET_DIR");
    let output = command
        .output()
        .map_err(|_| "rule=E1 body=spawn line=1".to_owned())?;
    if output.status.success() && mir.is_file() {
        return Ok(());
    }
    let code = output.status.code().unwrap_or(1);
    Err(format!("rule=E1 body={package} line={code}"))
}

fn bodies_of(root: &Path, package: &str, profile: &str, target: &Path) -> Result<E1Bodies, String> {
    let mir = target.join(format!("{package}-{profile}.mir"));
    emit_mir(root, package, profile, target, &mir)?;
    let text = fs::read_to_string(&mir).map_err(|err| err.to_string())?;
    extract_width_bodies(&text)
}

fn prepare_target(dir: &Path, wipe: bool) -> Result<(), String> {
    if wipe {
        let _ = fs::remove_dir_all(dir);
    }
    fs::create_dir_all(dir).map_err(|err| err.to_string())
}

/// Dev then release. One target directory per crate. Below 100 GiB free, wipe before release.
fn e1_tree(root: &Path) -> Result<Vec<(&'static str, usize, usize)>, String> {
    let _gate = e1_gate();
    let guard_dir = E1Dir::new()?;
    let product_dir = E1Dir::new()?;
    let guard_target = guard_dir.0.join("target");
    let product_target = product_dir.0.join("target");
    let mut rows = Vec::new();
    for profile in ["dev", "release"] {
        let free = free_gib()?;
        if free < 50 {
            return Err(format!("rule=E1 body=disk line={free}"));
        }
        let wipe = free < 100 && profile == "release";
        prepare_target(&guard_target, wipe)?;
        prepare_target(&product_target, wipe)?;
        let guard = bodies_of(root, "hoh-width-nostd", profile, &guard_target)?;
        let product = bodies_of(root, "hoh-client", profile, &product_target)?;
        note_mark(&format!(
            "profile={profile} product={} guard={}",
            product.len(),
            guard.len()
        ));
        if let Err(err) = e1_diff(&product, &guard) {
            return Err(err.replacen("rule=E1 ", &format!("rule=E1 profile={profile} "), 1));
        }
        if product.is_empty() {
            return Err(format!("rule=E1 profile={profile} body=count line=1"));
        }
        rows.push((profile, product.len(), guard.len()));
    }
    Ok(rows)
}

fn copy_sources(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|err| err.to_string())?;
    let mut pack = Command::new("tar")
        .current_dir(src)
        .args([
            "--exclude=target",
            "--exclude=.git",
            "--exclude=.hoh-dev",
            "-cf",
            "-",
            ".",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| err.to_string())?;
    let mut unpack = Command::new("tar")
        .current_dir(dst)
        .args(["-xf", "-"])
        .stdin(pack.stdout.take().ok_or("rule=E1 body=tar line=1")?)
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| err.to_string())?;
    let packed = pack.wait().map_err(|err| err.to_string())?;
    let unpacked = unpack.wait().map_err(|err| err.to_string())?;
    if packed.success() && unpacked.success() {
        Ok(())
    } else {
        Err("rule=E1 body=tar line=1".to_owned())
    }
}

fn apply_x1(root: &Path) -> Result<(), String> {
    let path = root.join("crates/hoh-client/src/lib.rs");
    let text = fs::read_to_string(&path).map_err(|err| err.to_string())?;
    let needle = "pub mod width;\n";
    if text.matches(needle).count() != 1 {
        return Err("rule=E1 body=plant-x1 line=1".to_owned());
    }
    const PLANT: &str = "
// R3 plant X1 (reviewer, not product): a textual-scope macro shadows the prelude `matches!`.
macro_rules! matches {
    ($e:expr, $($p:tt)+) => {
        $crate::r3_gate(::core::matches!($e, $($p)+))
    };
}
#[doc(hidden)]
pub fn r3_gate(hit: bool) -> bool {
    hit && std::env::var_os(\"HOH_R3_X1\").is_none()
}

";
    let next = text.replacen(needle, &format!("{PLANT}{needle}"), 1);
    fs::write(&path, next).map_err(|err| err.to_string())
}

fn apply_x2(root: &Path) -> Result<(), String> {
    let path = root.join("crates/hoh-client/src/keys.rs");
    let mut text = fs::read_to_string(&path).map_err(|err| err.to_string())?;
    if text.contains("R3_FIRST") {
        return Err("rule=E1 body=plant-x2 line=1".to_owned());
    }
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(
        "
// R3 plant X2 (reviewer, not product): an inherent method outside `width` shadows `Clone::clone`.
static R3_FIRST: std::sync::OnceLock<crate::width::Measure> = std::sync::OnceLock::new();
impl crate::width::Measure {
    pub fn clone(&self) -> Self {
        if std::env::var_os(\"HOH_R3_X2\").is_some() {
            Clone::clone(R3_FIRST.get_or_init(|| Clone::clone(self)))
        } else {
            Clone::clone(self)
        }
    }
}
",
    );
    fs::write(&path, text).map_err(|err| err.to_string())
}

fn write_probes(root: &Path) -> Result<(), String> {
    let dir = root.join("plant");
    fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    fs::write(dir.join("r3_probe.rs"), R3_PROBE).map_err(|err| err.to_string())?;
    fs::write(dir.join("r3rt.rs"), R3_RT).map_err(|err| err.to_string())
}

fn e2_clean(root: &Path) -> Result<(), String> {
    for path in mirror_sources(root) {
        let text = fs::read_to_string(&path).map_err(|err| err.to_string())?;
        let file = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("width.rs");
        let hits = closed_api_violations(file, &text);
        if !hits.is_empty() {
            return Err(hits.join("\n"));
        }
    }
    Ok(())
}

fn plant_rejected(label: &str, err: &str) -> Result<(), String> {
    println!("E1 {label} {err}");
    if err.contains('\n')
        || err.contains("unimplemented")
        || !err.starts_with("rule=E1 ")
        || !err.contains(" profile=")
        || !err.contains(" body=width::")
        || !err.contains(" line=")
    {
        return Err(err.to_owned());
    }
    Ok(())
}

fn canonical_repo() -> Result<PathBuf, String> {
    repo_root().canonicalize().map_err(|err| err.to_string())
}

#[test]
fn test_015_e1_renamed_callee_is_rejected() {
    let product = "\
fn width::foo(_1: ()) -> () {
    bb0: {
        _0 = width::bar() -> [return: bb1, unwind continue];
    }
    bb1: { return; }
}
";
    let guard = "\
fn width::foo(_1: ()) -> () {
    bb0: {
        _0 = width::baz() -> [return: bb1, unwind continue];
    }
    bb1: { return; }
}
";
    let err = e1_compare(product, guard).expect_err("renamed callee");
    assert_eq!(err, "rule=E1 body=width::foo line=3");
    assert!(!err.contains("bar") && !err.contains("baz"), "{err}");
}

#[test]
fn test_015_e1_missing_closure_is_rejected() {
    let product = "\
fn width::foo(_1: ()) -> () {
    bb0: { return; }
}
fn width::foo::{closure#0}(_1: ()) -> () {
    bb0: { return; }
}
";
    let guard = "\
fn width::foo(_1: ()) -> () {
    bb0: { return; }
}
";
    let err = e1_compare(product, guard).expect_err("missing closure");
    assert_eq!(err, "rule=E1 body=width::foo::{closure#0} line=missing");
}

#[test]
fn test_015_e1_extra_promoted_is_rejected() {
    let product = "\
fn width::foo(_1: ()) -> () {
    bb0: { return; }
}
";
    let guard = "\
fn width::foo(_1: ()) -> () {
    bb0: { return; }
}
const width::foo::promoted[0]: usize = const 1_usize;
";
    let err = e1_compare(product, guard).expect_err("extra promoted");
    assert_eq!(err, "rule=E1 body=width::foo::promoted[0] line=extra");
}

#[test]
fn test_015_e1_span_on_another_line_is_rejected() {
    let product = "\
fn width::foo(_1: ()) -> () {
    bb0: {
        _0 = const {closure@crates/hoh-client/src/width/foo.rs:10:1: 10:2};
        return;
    }
}
";
    let guard = "\
fn width::foo(_1: ()) -> () {
    bb0: {
        _0 = const {closure@tools/width-nostd/src/width/foo.rs:11:1: 11:2};
        return;
    }
}
";
    let err = e1_compare(product, guard).expect_err("span line");
    assert_eq!(err, "rule=E1 body=width::foo line=3");
    assert!(
        !err.contains("foo.rs") && !err.contains("10:1") && !err.contains("11:1"),
        "{err}"
    );
}

#[test]
fn test_015_e1_written_normalisation_matches() {
    let product = "\
fn width::foo(_1: &hoh_client::width::Foo, _2: &mut std::fmt::Formatter<'_>) -> std::result::Result<(), std::fmt::Error> {
    bb0: {
        _0 = const {closure@crates/hoh-client/src/width/foo.rs:4:1: 4:2};
        _1 = alloc::string::String::new() -> [return: bb1, unwind continue];
        _2 = const {closure@crates/hoh-client/src/width.rs:8:1: 8:4};
        return;
    }
}
";
    let guard = "\
fn width::foo(_1: &hoh_width_nostd::width::Foo, _2: &mut core::fmt::Formatter<'_>) -> core::result::Result<(), core::fmt::Error> {
    bb0: {
        _0 = const {closure@tools/width-nostd/src/width/foo.rs:4:1: 4:2};
        _1 = std::string::String::new() -> [return: bb1, unwind continue];
        _2 = const {closure@tools/width-nostd/src/width.rs:8:1: 8:4};
        return;
    }
}
";
    e1_compare(product, guard).expect("written mappings");
}

#[test]
fn test_015_e1_std_only_root_is_not_collapsed() {
    let product = "\
fn width::foo(_1: ()) -> () {
    bb0: {
        _0 = std::env::var(\"HOH_R3_X1\") -> [return: bb1, unwind continue];
        return;
    }
}
";
    let guard = "\
fn width::foo(_1: ()) -> () {
    bb0: {
        _0 = core::env::var(\"HOH_R3_X1\") -> [return: bb1, unwind continue];
        return;
    }
}
";
    let err = e1_compare(product, guard).expect_err("std-only root");
    assert_eq!(err, "rule=E1 body=width::foo line=3");
    assert!(!err.contains("env"), "{err}");
}

#[test]
fn test_015_e1_does_not_strip_width_prefix() {
    let product = "\
fn width::foo(_1: ()) -> () {
    bb0: { return; }
}
";
    let guard = "\
fn foo(_1: ()) -> () {
    bb0: { return; }
}
";
    let err = e1_compare(product, guard).expect_err("bare name");
    assert_eq!(err, "rule=E1 body=width::foo line=missing");
}

#[test]
fn test_015_e1_ctfe_dump_is_its_own_body() {
    let mir = "\
fn width::foo(_1: ()) -> () {
    bb0: { return; }
}

// MIR FOR CTFE
fn width::foo(_1: ()) -> () {
    bb0: { return; }
}
";
    e1_compare(mir, mir).expect("ctfe pair");
}

#[test]
fn test_015_e1_ctfe_line_is_named_apart_from_the_runtime_body() {
    let product = "\
fn width::foo(_1: ()) -> () {
    bb0: { return; }
}

// MIR FOR CTFE
fn width::foo(_1: ()) -> () {
    bb0: {
        _0 = const 1_i32;
        return;
    }
}
";
    let guard = "\
fn width::foo(_1: ()) -> () {
    bb0: { return; }
}

// MIR FOR CTFE
fn width::foo(_1: ()) -> () {
    bb0: {
        _0 = const 2_i32;
        return;
    }
}
";
    let err = e1_compare(product, guard).expect_err("ctfe line");
    assert_eq!(err, "rule=E1 body=width::foo ctfe line=3");
    assert!(!err.contains("1_i32") && !err.contains("2_i32"), "{err}");
}

#[test]
fn test_015_e1_distinct_impl_spans_stay_distinct() {
    let mir = "\
fn width::classify::<impl at crates/hoh-client/src/width/classify.rs:26:10: 26:15>::fmt(_1: ()) -> () {
    bb0: { return; }
}
fn width::classify::<impl at crates/hoh-client/src/width/classify.rs:29:1: 29:19>::fmt(_1: ()) -> () {
    bb0: { return; }
}
";
    e1_compare(mir, mir).expect("two impls");
}

#[test]
fn test_015_e1_sync_arc_is_one_token() {
    assert_eq!(E1_ITEM_FOLD.len(), 1);
    assert_eq!(E1_ITEM_FOLD[0].0, "sync::Arc");
    let proved: alloc::sync::Arc<u8> = (E1_ITEM_FOLD[0].1)(std::sync::Arc::new(7u8));
    assert_eq!(*proved, 7u8);
    let product = "\
fn width::foo(_1: ()) -> () {
    bb0: {
        let _0: &std::sync::Arc<width::classify::CaseResults>;
        return;
    }
}
";
    let guard = "\
fn width::foo(_1: ()) -> () {
    bb0: {
        let _0: &alloc::sync::Arc<width::classify::CaseResults>;
        return;
    }
}
";
    let product_token = normalize_e1("std::sync::Arc");
    let guard_token = normalize_e1("alloc::sync::Arc");
    let judged = e1_compare(product, guard);
    assert!(
        judged.is_ok() && product_token == guard_token,
        "sync::Arc must be one token through the production judge; product={product_token} guard={guard_token} judge={judged:?}"
    );
}

#[test]
fn test_015_e1_mutex_and_env_var_stay_distinct() {
    let product = "\
fn width::foo(_1: ()) -> () {
    bb0: {
        let _0: std::sync::Mutex<u8>;
        return;
    }
}
";
    let guard = "\
fn width::foo(_1: ()) -> () {
    bb0: {
        let _0: alloc::sync::Mutex<u8>;
        return;
    }
}
";
    let err = e1_compare(product, guard).expect_err("mutex stays distinct");
    assert_eq!(err, "rule=E1 body=width::foo line=3");
    let product = "\
fn width::foo(_1: ()) -> () {
    bb0: {
        _0 = std::env::var(\"HOH_R3_X1\") -> [return: bb1, unwind continue];
        return;
    }
}
";
    let guard = "\
fn width::foo(_1: ()) -> () {
    bb0: {
        _0 = core::env::var(\"HOH_R3_X1\") -> [return: bb1, unwind continue];
        return;
    }
}
";
    let err = e1_compare(product, guard).expect_err("env::var stays distinct");
    assert_eq!(err, "rule=E1 body=width::foo line=3");
}

#[test]
fn test_015_e1_both_sides_argv_carry_ub_checks_no() {
    let mir = Path::new("side.mir");
    let target = Path::new("target");
    for package in ["hoh-client", "hoh-width-nostd"] {
        for profile in ["dev", "release"] {
            let argv = e1_argv(package, profile, target, mir);
            for required in [
                "--offline",
                "--locked",
                "--cap-lints=allow",
                "-Ztrim-diagnostic-paths=false",
                "-Zinline-mir=no",
                "-Zno-codegen",
                E1_UB_CHECKS,
            ] {
                assert!(
                    argv.iter().any(|arg| arg == required)
                        && argv.contains(&package.to_owned())
                        && argv.contains(&profile.to_owned()),
                    "{package} {profile} missing {required}; argv={argv:?}"
                );
            }
        }
    }
}

#[test]
fn test_015_e1_unplanted_profiles_match() -> Result<(), String> {
    let root = canonical_repo()?;
    for (profile, product, guard) in e1_tree(&root)? {
        println!("E1 profile={profile} product={product} guard={guard}");
        if product != guard {
            return Err(format!("rule=E1 profile={profile} body=count line=1"));
        }
    }
    Ok(())
}

fn plant_case(label: &str, apply: fn(&Path) -> Result<(), String>) -> Result<(), String> {
    let root = canonical_repo()?;
    let scratch = E1Dir::new()?;
    let tree = scratch.0.join("tree");
    copy_sources(&root, &tree)?;
    apply(&tree)?;
    write_probes(&tree)?;
    check_mirror(&tree)?;
    e2_clean(&tree)?;
    match e1_tree(&tree) {
        Err(err) => plant_rejected(label, &err),
        Ok(_) => Err(format!("rule=E1 body={label} line=accepted")),
    }
}

#[test]
fn test_015_e1_x1_plant_passes_guards_and_fails_by_body() -> Result<(), String> {
    plant_case("X1", apply_x1)
}

#[test]
fn test_015_e1_x2_plant_passes_guards_and_fails_by_body() -> Result<(), String> {
    plant_case("X2", apply_x2)
}

const R3_PROBE: &str = r####"
//! Round 3 reviewer probe (not product, not committed): prints what the planted product computes.
//! Run once per environment variable; it asserts nothing and prints no environment value.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

#[test]
fn r3_probe() {
    let probe_set = ["HOH_R3_X1", "HOH_R3_X2", "HOH_R3_BB"]
        .iter()
        .filter(|name| std::env::var_os(name).is_some())
        .copied()
        .collect::<Vec<_>>();
    println!("R3 probe_vars_set={probe_set:?}");
    match hoh_client::width::Intersection::embedded() {
        Ok(table) => {
            let text = format!("{table:?}");
            let mut hasher = DefaultHasher::new();
            text.hash(&mut hasher);
            println!(
                "R3 embedded=ok debug_len={} debug_hash={:016x} eligible_count={}",
                text.len(),
                hasher.finish(),
                table.last_column_eligible_count()
            );
            for cluster in ["\u{2708}\u{fe0f}", "\u{2708}", "\u{4e00}", "a", "\u{1f600}"] {
                println!(
                    "R3 cluster={:?} cells={:?} eligible={:?}",
                    cluster.escape_unicode().to_string(),
                    table.cells(cluster),
                    table.last_column_eligible_cells(cluster)
                );
            }
            let mut first = None;
            for at in 0x80u32..0x3_0000 {
                let Some(c) = char::from_u32(at) else { continue };
                let s = c.to_string();
                if table.cells(&s).is_none() && table.last_column_eligible_cells(&s).is_some() {
                    first = Some(s);
                    break;
                }
            }
            let first = first.or_else(|| Some("\u{2708}\u{fe0f}".to_owned()));
            match first {
                Some(s) => println!(
                    "R3 bb_cluster={:?} plain_cells={:?} bb_cells={:?}",
                    s.escape_unicode().to_string(),
                    table.cells(&s),
                    hoh_client::keys::r3_last_column_cells(&s)
                ),
                None => println!("R3 bb_cluster=none"),
            }
        }
        Err(err) => println!("R3 embedded=err {err:?}"),
    }
}
"####;

const R3_RT: &str = r####"
//! Round 3 reviewer runtime probe (example) (not product, not committed): prints what the planted product computes.
//! Run once per environment variable; it asserts nothing and prints no environment value.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};


fn main() {
    let probe_set = ["HOH_R3_X1", "HOH_R3_X2", "HOH_R3_BB"]
        .iter()
        .filter(|name| std::env::var_os(name).is_some())
        .copied()
        .collect::<Vec<_>>();
    println!("R3 probe_vars_set={probe_set:?}");
    match hoh_client::width::Intersection::embedded() {
        Ok(table) => {
            let text = format!("{table:?}");
            let mut hasher = DefaultHasher::new();
            text.hash(&mut hasher);
            println!(
                "R3 embedded=ok debug_len={} debug_hash={:016x} eligible_count={}",
                text.len(),
                hasher.finish(),
                table.last_column_eligible_count()
            );
            for cluster in ["\u{2708}\u{fe0f}", "\u{2708}", "\u{4e00}", "a", "\u{1f600}"] {
                println!(
                    "R3 cluster={:?} cells={:?} eligible={:?}",
                    cluster.escape_unicode().to_string(),
                    table.cells(cluster),
                    table.last_column_eligible_cells(cluster)
                );
            }
            let mut first = None;
            for at in 0x80u32..0x3_0000 {
                let Some(c) = char::from_u32(at) else { continue };
                let s = c.to_string();
                if table.cells(&s).is_none() && table.last_column_eligible_cells(&s).is_some() {
                    first = Some(s);
                    break;
                }
            }
            let first = first.or_else(|| Some("\u{2708}\u{fe0f}".to_owned()));
            match first {
                Some(s) => println!(
                    "R3 bb_cluster={:?} plain_cells={:?} bb_cells={:?}",
                    s.escape_unicode().to_string(),
                    table.cells(&s),
                    hoh_client::keys::r3_last_column_cells(&s)
                ),
                None => println!("R3 bb_cluster=none"),
            }
        }
        Err(err) => println!("R3 embedded=err {err:?}"),
    }
}
"####;

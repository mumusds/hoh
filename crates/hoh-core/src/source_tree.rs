//! Which `.rs` files of a crate's `src/` tree are product code: the one classifier of the source guards that read the
//! product sources (GUARD-TESTMOD, docs/cr/CR-058-source-guards-test-modules.md). A file is test code, left out of the
//! product sources, exactly when it is compiled only under `cfg(test)`:
//! 1. it is named `tests.rs`;
//! 2. it is the file of a module its parent's file declares by `mod <name>;` under exactly `#[cfg(test)]` (or
//!    `#[cfg(all(test, ...))]`, which implies test), by `mod tests;`, or inside an inline module that is test code,
//!    found where Rust's standard layout puts it (a parent `lib.rs`, `main.rs` or `mod.rs` in `<dir>/`: `<dir>/<name>.rs`
//!    or `<dir>/<name>/mod.rs`; a parent `a.rs`: `a/<name>.rs` or `a/<name>/mod.rs`);
//! 3. it lies under the directory of such a module (all its submodules).
//!
//! `#[cfg(any(test, ...))]`, `#[cfg(feature = ...)]` or `#[cfg(not(test))]` do not make a module test code. The
//! declarations are read as code through the guards' lexer ([`skip_rust_literal_or_comment`]): an attribute or a
//! declaration inside a comment or a string literal is text. The classifier fails closed: a module declaration with a
//! `path` attribute (also inside `cfg_attr`), a test module whose file is missing or has two candidate files, a test
//! module declared out of line inside a block that is not a module, and an unbalanced bracket are an error naming the
//! file and line, never a guess.
//!
//! The same bytes are in three files: `crates/hoh-core/src/source_tree.rs` for hoh-core's unit tests,
//! `crates/hoh-app/src/host/source_tree.rs` for hoh-app's unit tests and `crates/hoh-app/tests/common/source_tree.rs`
//! for hoh-app's integration tests; a hoh-core unit test keeps them so (`source_tree_tests.rs`). An integration test
//! reaches only a crate's public interface, and the persistence scan refuses a `#[path]` or an `include!` (CIRF-53).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The `.rs` files under `dir`, recursively and sorted, that are product code: every one that is not test code. `dir`
/// is a crate's `src/` directory (the one holding its `lib.rs` or `main.rs`) or a directory under it; the whole `src/`
/// tree is read, since a module's parent may lie above `dir`.
pub(crate) fn product_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    if !dir.is_dir() {
        return Err(format!("{}: no such directory", dir.display()));
    }
    let src = dir
        .ancestors()
        .find(|d| {
            d.file_name().is_some_and(|n| n == "src")
                && ["lib", "main"]
                    .iter()
                    .any(|root| d.join(root).with_extension("rs").is_file())
        })
        .ok_or_else(|| format!("{}: not in a crate's src directory", dir.display()))?;
    let mut all = Vec::new();
    rs_files(src, &mut all)?;
    all.sort();
    let mut test_files = BTreeSet::new();
    let mut test_dirs = Vec::new();
    for file in &all {
        if file.file_stem().is_some_and(|n| n == "tests") {
            test_files.insert(file.clone());
        }
        let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
        for (module, module_dir) in test_modules(file, &text)? {
            test_files.insert(module);
            test_dirs.push(module_dir);
        }
    }
    Ok(all
        .into_iter()
        .filter(|f| {
            f.starts_with(dir)
                && !test_files.contains(f)
                && !test_dirs.iter().any(|d| f.starts_with(d))
        })
        .collect())
}

/// Every `.rs` file under `dir`, recursively.
fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry.map_err(|e| format!("{}: {e}", dir.display()))?.path();
        if path.is_dir() {
            rs_files(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

/// A block the scan of one file is inside: an inline module (its name, and whether it is test code), or any other
/// bracketed group (its closing byte).
enum Block {
    Module(String, bool),
    Other(u8),
}

/// The test modules `file` (`text`) declares out of line: each one's file and the directory of its submodules
/// (rule 2 above), or the error that refuses to guess.
fn test_modules(file: &Path, text: &str) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let at = |i: usize| format!("{}:{}", file.display(), text[..i].matches('\n').count() + 1);
    let b = text.as_bytes();
    let mut blocks: Vec<Block> = Vec::new();
    // The outer attributes of the item ahead, whitespace removed.
    let mut attrs: Vec<String> = Vec::new();
    let mut found = Vec::new();
    let mut i = 0;
    while i < b.len() {
        // A comment (a doc comment too) or a literal is no code; a comment between an attribute and its item keeps
        // the attribute.
        if let Some(next) = skip_rust_literal_or_comment(text, i) {
            if !text[i..].starts_with("//") && !text[i..].starts_with("/*") {
                attrs.clear();
            }
            i = next;
            continue;
        }
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c == b'#' {
            let open = trivia_end(text, i + 1);
            let (inner, open) = if b.get(open) == Some(&b'!') {
                (true, trivia_end(text, open + 1))
            } else {
                (false, open)
            };
            if b.get(open) == Some(&b'[') {
                let close = group_end(text, open)
                    .ok_or_else(|| format!("{}: an unclosed attribute", at(i)))?;
                if !inner {
                    attrs.push(text[open + 1..close].split_whitespace().collect());
                }
                i = close + 1;
                continue;
            }
            attrs.clear();
            i += 1;
            continue;
        }
        match c {
            b'{' | b'(' | b'[' => {
                blocks.push(Block::Other(closing(c)));
                attrs.clear();
                i += 1;
                continue;
            }
            b'}' | b')' | b']' => {
                let closes = match blocks.pop() {
                    Some(Block::Module(..)) => b'}',
                    Some(Block::Other(close)) => close,
                    None => 0,
                };
                if closes != c {
                    return Err(format!("{}: an unbalanced `{}`", at(i), char::from(c)));
                }
                attrs.clear();
                i += 1;
                continue;
            }
            _ => {}
        }
        let Some((word, end)) = identifier(text, i) else {
            attrs.clear();
            i += text[i..].chars().next().map_or(1, char::len_utf8);
            continue;
        };
        if word == "pub" {
            // A visibility keeps the attributes ahead: `pub`, `pub(crate)`, `pub(in path)`.
            let after = trivia_end(text, end);
            i = if b.get(after) == Some(&b'(') {
                group_end(text, after)
                    .ok_or_else(|| format!("{}: an unclosed visibility", at(i)))?
                    + 1
            } else {
                end
            };
            continue;
        }
        if word != "mod" {
            attrs.clear();
            i = end;
            continue;
        }
        let Some((name, name_end)) = identifier(text, trivia_end(text, end)) else {
            attrs.clear();
            i = end;
            continue;
        };
        let after = trivia_end(text, name_end);
        let inline = match b.get(after) {
            Some(b'{') => true,
            Some(b';') => false,
            _ => {
                attrs.clear();
                i = end;
                continue;
            }
        };
        let name = name.strip_prefix("r#").unwrap_or(name).to_owned();
        if attrs.iter().any(|a| names_path(a)) {
            return Err(format!(
                "{}: `mod {name}` has a path attribute: its file is not where the standard layout puts it",
                at(i)
            ));
        }
        let test = name == "tests"
            || attrs.iter().any(|a| implies_test(a))
            || blocks
                .iter()
                .any(|block| matches!(block, Block::Module(_, true)));
        attrs.clear();
        if inline {
            blocks.push(Block::Module(name, test));
        } else if test {
            if blocks.iter().any(|block| matches!(block, Block::Other(_))) {
                return Err(format!(
                    "{}: test module `{name}` declared out of line inside a block that is not a module",
                    at(i)
                ));
            }
            let mut dir = module_dir(file);
            for block in &blocks {
                if let Block::Module(inline_name, _) = block {
                    dir.push(inline_name);
                }
            }
            dir.push(&name);
            let candidates = [
                dir.with_extension("rs"),
                dir.join("mod").with_extension("rs"),
            ];
            let present: Vec<&PathBuf> = candidates.iter().filter(|c| c.is_file()).collect();
            match present[..] {
                [one] => found.push((one.clone(), dir)),
                [] => {
                    return Err(format!(
                        "{}: test module `{name}` has no file ({} or {})",
                        at(i),
                        candidates[0].display(),
                        candidates[1].display()
                    ));
                }
                _ => {
                    return Err(format!(
                        "{}: test module `{name}` has two candidate files ({} and {})",
                        at(i),
                        candidates[0].display(),
                        candidates[1].display()
                    ));
                }
            }
        }
        i = after + 1;
    }
    if !blocks.is_empty() {
        return Err(format!("{}: an unclosed bracket", file.display()));
    }
    Ok(found)
}

/// The directory of `file`'s submodules: its own directory for `lib.rs`, `main.rs` and `mod.rs`, else `<stem>/` beside
/// it.
fn module_dir(file: &Path) -> PathBuf {
    let parent = file.parent().map(Path::to_path_buf).unwrap_or_default();
    // By the stem (only `.rs` files are read): a literal file name would name a file beside this one, which the
    // persistence scan reads as a file the product names.
    match file.file_stem().and_then(|n| n.to_str()) {
        Some("lib" | "main" | "mod") => parent,
        _ => parent.join(file.file_stem().unwrap_or_default()),
    }
}

/// The closing bracket of the opening one `open`.
fn closing(open: u8) -> u8 {
    match open {
        b'(' => b')',
        b'[' => b']',
        _ => b'}',
    }
}

/// The byte offset of the bracket that closes the one at `open`, nested brackets, literals and comments skipped.
fn group_end(text: &str, open: usize) -> Option<usize> {
    let b = text.as_bytes();
    let mut stack = vec![closing(*b.get(open)?)];
    let mut i = open + 1;
    while i < b.len() {
        if let Some(next) = skip_rust_literal_or_comment(text, i) {
            i = next;
            continue;
        }
        match b[i] {
            c @ (b'(' | b'[' | b'{') => stack.push(closing(c)),
            c @ (b')' | b']' | b'}') => {
                if stack.pop() != Some(c) {
                    return None;
                }
                if stack.is_empty() {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// The first offset from `i` on that is neither whitespace nor a comment.
fn trivia_end(text: &str, mut i: usize) -> usize {
    let b = text.as_bytes();
    while i < b.len() {
        if b[i].is_ascii_whitespace() {
            i += 1;
        } else if (text[i..].starts_with("//") || text[i..].starts_with("/*"))
            && let Some(next) = skip_rust_literal_or_comment(text, i)
        {
            i = next;
        } else {
            break;
        }
    }
    i
}

/// The identifier (a raw one included, `r#name`) that starts at `i`, and the offset after it.
fn identifier(text: &str, i: usize) -> Option<(&str, usize)> {
    let start = i;
    let mut i = i;
    if text[i..].starts_with("r#") {
        i += 2;
    }
    let first = text.get(i..)?.chars().next()?;
    if !(first == '_' || first.is_alphabetic()) {
        return None;
    }
    let len: usize = text[i..]
        .chars()
        .take_while(|c| *c == '_' || c.is_alphanumeric())
        .map(char::len_utf8)
        .sum();
    // An identifier is a whole word: not the tail of a longer one.
    if start > 0
        && text[..start]
            .chars()
            .next_back()
            .is_some_and(|c| c == '_' || c.is_alphanumeric())
    {
        return None;
    }
    Some((&text[start..i + len], i + len))
}

/// Whether an attribute (whitespace removed) is `cfg(P)` with a predicate P that implies `test`.
fn implies_test(attr: &str) -> bool {
    attr.strip_prefix("cfg(")
        .and_then(|rest| rest.strip_suffix(')'))
        .is_some_and(predicate_implies_test)
}

/// Whether a cfg predicate (whitespace removed) holds only under `test`: `test`, or `all(...)` with such an argument.
fn predicate_implies_test(predicate: &str) -> bool {
    predicate == "test"
        || predicate
            .strip_prefix("all(")
            .and_then(|rest| rest.strip_suffix(')'))
            .is_some_and(|arguments| {
                let mut depth = 0usize;
                let mut start = 0;
                let mut parts = Vec::new();
                for (k, c) in arguments.char_indices() {
                    match c {
                        '(' => depth += 1,
                        ')' => depth = depth.saturating_sub(1),
                        ',' if depth == 0 => {
                            parts.push(&arguments[start..k]);
                            start = k + 1;
                        }
                        _ => {}
                    }
                }
                parts.push(&arguments[start..]);
                parts.into_iter().any(predicate_implies_test)
            })
}

/// Whether an attribute (whitespace removed) gives a module's file: `path = ...`, also inside `cfg_attr`.
fn names_path(attr: &str) -> bool {
    attr.starts_with("path=")
        || (attr.starts_with("cfg_attr(") && (attr.contains(",path=") || attr.contains("(path=")))
}

/// Skip a Rust string, raw string, char literal, or comment starting at `i` in `text`.
pub(crate) fn skip_rust_literal_or_comment(text: &str, i: usize) -> Option<usize> {
    let b = text.as_bytes();
    let n = b.len();
    if i >= n {
        return None;
    }
    // Line comment `// ... \n`.
    if b[i] == b'/' && i + 1 < n && b[i + 1] == b'/' {
        let mut j = i + 2;
        while j < n && b[j] != b'\n' {
            j += 1;
        }
        return Some(j);
    }
    // Nested block comment `/* ... */`.
    if b[i] == b'/' && i + 1 < n && b[i + 1] == b'*' {
        let mut j = i + 2;
        let mut depth = 1usize;
        while j + 1 < n && depth > 0 {
            if b[j] == b'/' && b[j + 1] == b'*' {
                depth += 1;
                j += 2;
            } else if b[j] == b'*' && b[j + 1] == b'/' {
                depth -= 1;
                j += 2;
            } else {
                j += 1;
            }
        }
        return Some(j);
    }
    // Raw string `r#"..."#` or `br#"..."#` (only at identifier start).
    let prev_ident = i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
    if !prev_ident && (b[i] == b'r' || (b[i] == b'b' && i + 1 < n && b[i + 1] == b'r')) {
        let mut j = if b[i] == b'b' { i + 2 } else { i + 1 };
        let mut hashes = 0usize;
        while j < n && b[j] == b'#' {
            hashes += 1;
            j += 1;
        }
        if j < n && b[j] == b'"' {
            j += 1;
            while j < n {
                if b[j] == b'"' {
                    let mut k = j + 1;
                    let mut got = 0usize;
                    while got < hashes && k < n && b[k] == b'#' {
                        got += 1;
                        k += 1;
                    }
                    if got == hashes {
                        return Some(k);
                    }
                }
                j += 1;
            }
            return Some(n);
        }
    }
    // Normal or byte string `"..."` / `b"..."`.
    if b[i] == b'"' || (!prev_ident && b[i] == b'b' && i + 1 < n && b[i + 1] == b'"') {
        let mut j = if b[i] == b'b' { i + 2 } else { i + 1 };
        while j < n {
            if b[j] == b'\\' {
                j += 2;
            } else if b[j] == b'"' {
                return Some(j + 1);
            } else {
                j += 1;
            }
        }
        return Some(n);
    }
    // Char literal `'a'`, `'\n'`, `'\''`, `'\u{...}'` (never lifetimes like `'a`).
    if b[i] == b'\'' && i + 2 < n {
        if b[i + 1] == b'\\' {
            let mut j = i + 2;
            let limit = (i + 16).min(n);
            if j < limit {
                j += 1;
            }
            while j < limit {
                if b[j] == b'\'' {
                    return Some(j + 1);
                }
                j += 1;
            }
        } else if let Some(ch) = text[i + 1..].chars().next() {
            let end = i + 1 + ch.len_utf8();
            if end < n && b[end] == b'\'' {
                return Some(end + 1);
            }
        }
    }
    None
}

/// Write a source tree for the guards' own tests: under `root`, `crates/<crate>/src/lib.rs` (empty) for each crate of
/// the workspace, then each (path under `crates/`, text) of `files` (one may replace a `lib.rs`). The `crates/`
/// directory.
pub(crate) fn write_tree(root: &Path, files: &[(&str, &str)]) -> Result<PathBuf, String> {
    let crates = root.join("crates");
    let write = |rel: &str, text: &str| {
        let path = crates.join(rel);
        let parent = path.parent().unwrap_or(&crates);
        std::fs::create_dir_all(parent)
            .and_then(|()| std::fs::write(&path, text))
            .map_err(|e| format!("{}: {e}", path.display()))
    };
    for name in ["hoh-agents", "hoh-app", "hoh-client", "hoh-core"] {
        write(&format!("{name}/src/lib.rs"), "")?;
    }
    for (rel, text) in files {
        write(rel, text)?;
    }
    Ok(crates)
}

/// Write a tree with [`write_tree`] in which `file` (`<crate>/src/<path>.rs` under `crates/`) holds `text` and its
/// parent declares it by `declaration` (`pub mod`, or `#[cfg(test)]` and `mod`); each directory between the crate's
/// `src/` and the file is a product module of its own parent (the crate's `lib.rs`, then each `<dir>/mod.rs`). The
/// `crates/` directory.
pub(crate) fn declared_tree(
    root: &Path,
    file: &str,
    declaration: &str,
    text: &str,
) -> Result<PathBuf, String> {
    let (krate, path) = file
        .split_once("/src/")
        .ok_or_else(|| format!("{file}: not under a crate's src/"))?;
    let parts: Vec<&str> = path.split('/').collect();
    let mut files: Vec<(String, String)> = Vec::new();
    let mut parent = format!("{krate}/src/lib.rs");
    let mut dir = format!("{krate}/src");
    for (k, part) in parts.iter().enumerate() {
        let name = part.strip_suffix(".rs").unwrap_or(part);
        if k + 1 == parts.len() {
            files.push((parent.clone(), format!("{declaration} {name};\n")));
            files.push((format!("{dir}/{part}"), text.to_owned()));
        } else {
            files.push((parent.clone(), format!("pub mod {name};\n")));
            dir = format!("{dir}/{name}");
            parent = format!("{dir}/mod.rs");
        }
    }
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    write_tree(root, &files)
}

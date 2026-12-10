//! Which `.rs` files of a crate's `src/` tree are product code: the one classifier of the source guards that read the
//! product sources (GUARD-TESTMOD, docs/cr/CR-058-source-guards-test-modules.md). A file is test code, left out of the
//! product sources, exactly when it is compiled only under `cfg(test)`:
//! 1. it is named `tests.rs` (this by-name rule alone: a module named `tests` is not test code unless a cfg says so);
//! 2. it is the file of a module its parent's file declares by `mod <name>;` under exactly `#[cfg(test)]` (or
//!    `#[cfg(all(test, ...))]`, which implies test), or inside an inline module that is test code, found where Rust's
//!    standard layout puts it (a parent `lib.rs`, `main.rs` or `mod.rs` in `<dir>/`: `<dir>/<name>.rs` or
//!    `<dir>/<name>/mod.rs`; a parent `a.rs`: `a/<name>.rs` or `a/<name>/mod.rs`);
//! 3. it lies under the directory of such a module (all its submodules).
//!
//! An out-of-line declaration without a test cfg marks that module's file and directory as product code. A file or a
//! directory reachable through any such declaration is never test code, even when another declaration of the same
//! module is under `cfg(test)`. A `#[cfg(test)]` module nested inside that product module stays test code. `tests.rs`
//! stays test code by rule 1; when a product declaration names it, the file is still read, so its `#[cfg(test)]`
//! children stay test code and its other children follow their own declarations. Rule 1 is the same by-name rule as
//! on main, a known limit this change does not relax.
//!
//! A `.rs` file is test code only when every declaration that can make rustc compile it in a normal build has been
//! seen, and each of them is test-only (DC-GTM-1). The classifier never drops a declaration. An out-of-line
//! `mod <name>;` it cannot place at module level -- inside a non-module block such as a `macro_rules!` body, a macro
//! invocation's arguments, or a `fn`, `const`, `impl` or `trait` block -- is an error naming the file and the line,
//! whether or not that declaration carries a test cfg. An `include!(...)` in code is the same kind of error: the file
//! it compiles is not one the classifier read. A comment or a string literal stays text.
//!
//! One front end reads every file (DC-GTM-3). At byte 0 a leading BOM is stripped, and a shebang is skipped when
//! `#!` is not followed, after pattern whitespace and comments, by `[`. Whitespace is Rust's Pattern_White_Space
//! (U+0009–U+000D, U+0020, U+0085, U+200E, U+200F, U+2028 and U+2029) wherever it is skipped. The declaration loop,
//! the `include!` check and attribute reading consume that one token stream: comments and whitespace are trivia, and
//! `r#` is removed from an identifier's name. An attribute is the tokens from `#` `[` through the matching `]`;
//! `path` and `cfg_attr(..., path = ...)` are recognised from those tokens, and an attribute that does not reach its
//! closing bracket is an error. Every `mod` keyword token must be followed by an identifier and then `;` or `{`;
//! anything else, including a macro fragment such as `$n`, is an error naming the file and the line, wherever the
//! `mod` stands. A character outside a comment or a literal that is neither pattern whitespace nor a token is an
//! error naming the file and the line.
//!
//! Comments and the string, character, byte and C-string literals follow the Rust 2024 lexical grammar (DC-GTM-2).
//! An identifier glued to `"`, `'` or `#` must be a literal prefix of the edition (`b`, `r`, `br`, `c`, `cr`, a raw
//! form, or `r#name`); anything else is a reserved prefix. A `#"` or `##` outside a comment or a literal is a
//! reserved guarded string. An unterminated string, character, raw string or block comment is an error naming the
//! line it opens. `r#include` is the identifier `include`. `r#mod` and `r#pub` are not the keywords. A proc-macro
//! attribute that generates a module is out of reach; the real tree has none.
//!
//! `#[cfg(any(test, ...))]`, `#[cfg(feature = ...)]` or `#[cfg(not(test))]` do not make a module test code. The
//! declarations are read as code through that one token stream ([`tokenize`]): an attribute or a
//! declaration inside a comment or a string literal is text. The classifier fails closed: a module declaration with a
//! `path` attribute (also inside `cfg_attr`, a comment or an `r#` name included), a test module whose file is missing
//! or has two candidate files, an out-of-line `mod` inside a block that is not a module, a `mod` not followed by an
//! identifier and then `;` or `{`, an `include!` in code, an attribute that does not parse to its closing bracket, a
//! character that is not a token, and an unbalanced bracket are an error naming the file and line, never a guess. A
//! product module whose file is missing is not an error: there is nothing to read. A product module with two
//! candidate files records both (stricter than guessing; rustc rejects that tree with E0761).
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
    let mut parsed = Vec::with_capacity(all.len());
    for file in &all {
        let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
        parsed.push((file.clone(), module_decls(file, &text)?));
    }
    let mut sets = Sets::default();
    for (file, decls) in &parsed {
        if file.file_stem().is_some_and(|n| n == "tests") {
            sets.test_files.insert(file.clone());
        }
        for decl in decls {
            if decl.test {
                sets.test_files.insert(decl.file.clone());
                sets.test_dirs.insert(decl.dir.clone());
            }
        }
    }
    // A declaration is product code only in a file a normal build compiles: not test code, or `tests.rs` named by a
    // product declaration (rule 1 still leaves that file out of the result). The set only grows. Marks from one
    // pass become visible on the next, so a module file that sorts after the declaration (`zoo.rs` after `lib.rs`)
    // is still unseen for the rest of this pass (GTM-R-302). One pass is not enough in either name order.
    let mut applied = BTreeSet::new();
    loop {
        let mut grew = false;
        let mut add_files = Vec::new();
        let mut add_dirs = Vec::new();
        for (file, decls) in &parsed {
            if applied.contains(file) {
                continue;
            }
            if sets.is_test_code(file) && !sets.product_files.contains(file) {
                continue;
            }
            applied.insert(file.clone());
            for decl in decls {
                if decl.test {
                    continue;
                }
                add_files.push(decl.file.clone());
                add_dirs.push(decl.dir.clone());
            }
        }
        for file in add_files {
            grew |= sets.product_files.insert(file);
        }
        for dir in add_dirs {
            grew |= sets.product_dirs.insert(dir);
        }
        if !grew {
            break;
        }
    }
    Ok(all
        .into_iter()
        .filter(|f| f.starts_with(dir) && !sets.is_test_code(f))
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

/// The modules a normal build compiles and the modules only `cfg(test)` compiles.
#[derive(Default)]
struct Sets {
    test_files: BTreeSet<PathBuf>,
    test_dirs: BTreeSet<PathBuf>,
    product_files: BTreeSet<PathBuf>,
    product_dirs: BTreeSet<PathBuf>,
}

impl Sets {
    /// Whether `file` is test code. Rule 1 (`tests.rs`) wins outright. Any other file a product declaration reaches
    /// is product code, including one a test declaration also names. A `#[cfg(test)]` module nested inside that
    /// product module stays test code.
    fn is_test_code(&self, file: &Path) -> bool {
        if file.file_stem().is_some_and(|n| n == "tests") {
            return true;
        }
        let in_test_file = self.test_files.contains(file);
        let in_test_dir = self.test_dirs.iter().any(|d| file.starts_with(d));
        if !in_test_file && !in_test_dir {
            return false;
        }
        if self.product_files.contains(file) {
            return false;
        }
        if !self.product_dirs.iter().any(|d| file.starts_with(d)) {
            return true;
        }
        if in_test_file {
            return true;
        }
        self.test_dirs.iter().any(|td| {
            file.starts_with(td)
                && self
                    .product_dirs
                    .iter()
                    .any(|pd| td != pd && td.starts_with(pd))
        })
    }
}

/// One out-of-line module declared at module level: a file that exists for it, the directory of its submodules, and
/// whether the declaration is test code.
struct Decl {
    file: PathBuf,
    dir: PathBuf,
    test: bool,
}

/// A block the scan of one file is inside: an inline module (its name, and whether it is test code), or any other
/// bracketed group (the token that closes it).
enum Block {
    Module(String, bool),
    Other(TokKind),
}

/// One token of the single stream every reader consumes (DC-GTM-3). Whitespace is not a token: it is skipped with
/// [`is_pattern_whitespace`]. A comment is trivia. A literal's spelling is empty, so a comma inside a string is not
/// a comma in an attribute.
struct Tok<'a> {
    kind: TokKind,
    at: usize,
    spelling: &'a str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TokKind {
    Trivia,
    Ident,
    Literal,
    Pound,
    Bang,
    Semi,
    Comma,
    Eq,
    Dollar,
    OpenParen,
    CloseParen,
    OpenBrace,
    CloseBrace,
    OpenBracket,
    CloseBracket,
    Other,
}

/// Pattern_White_Space, the Reference's whitespace (U+0009–U+000D, U+0020, U+0085, U+200E, U+200F, U+2028, U+2029).
fn is_pattern_whitespace(c: char) -> bool {
    matches!(
        c,
        '\u{0009}'
            | '\u{000A}'
            | '\u{000B}'
            | '\u{000C}'
            | '\u{000D}'
            | '\u{0020}'
            | '\u{0085}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

/// The first byte of the token stream: a leading BOM is stripped, and a shebang skips its line.
fn input_front(text: &str) -> usize {
    let mut i = 0;
    if text.starts_with('\u{feff}') {
        i = '\u{feff}'.len_utf8();
    }
    // A shebang skips the first line when `#!` is not an inner attribute (DC-GTM-3).
    if text[i..].starts_with("#!") && !shebang_is_inner_attribute(text, i + 2) {
        let rest = &text[i + 2..];
        let nl = rest.find('\n').map_or(rest.len(), |n| n + 1);
        return i + 2 + nl;
    }
    i
}

/// Whether `#!` at the front is `#![...]`: pattern whitespace and comments, then `[`. A literal or a lexical fault
/// is not that `[`, so the line is a shebang and the fault is not reported from the shebang line.
fn shebang_is_inner_attribute(text: &str, mut i: usize) -> bool {
    loop {
        if i >= text.len() || !text.is_char_boundary(i) {
            return false;
        }
        match lex_skip(text, i) {
            Ok(Some(next))
                if next > i && (text[i..].starts_with("//") || text[i..].starts_with("/*")) =>
            {
                i = next;
            }
            Ok(Some(_)) | Err(_) => return false,
            Ok(None) => {
                let Some(ch) = text[i..].chars().next() else {
                    return false;
                };
                if is_pattern_whitespace(ch) {
                    i += ch.len_utf8();
                    continue;
                }
                return ch == '[';
            }
        }
    }
}

/// The token stream of `text`, or the first lexical fault. Offsets stay in the original text, shebang line included.
fn tokenize(text: &str) -> Result<Vec<Tok<'_>>, LexFault> {
    let mut tokens = Vec::new();
    let mut i = input_front(text);
    while i < text.len() {
        let (tok, next) = next_token(text, i)?;
        if next <= i {
            return Err(LexFault {
                at: i,
                kind: "unknown start of token",
            });
        }
        if let Some(tok) = tok {
            tokens.push(tok);
        }
        i = next;
    }
    Ok(tokens)
}

/// The token at `i`, or `None` when `i` is pattern whitespace, and the offset after it.
fn next_token(text: &str, i: usize) -> Result<(Option<Tok<'_>>, usize), LexFault> {
    if !text.is_char_boundary(i) {
        return Err(LexFault {
            at: i,
            kind: "unknown start of token",
        });
    }
    match lex_skip(text, i) {
        Err(fault) => return Err(fault),
        Ok(Some(next)) => {
            let comment = text[i..].starts_with("//") || text[i..].starts_with("/*");
            let tok = Tok {
                kind: if comment {
                    TokKind::Trivia
                } else {
                    TokKind::Literal
                },
                at: i,
                spelling: if comment { &text[i..next] } else { "" },
            };
            return Ok((Some(tok), next));
        }
        Ok(None) => {}
    }
    let Some(ch) = text[i..].chars().next() else {
        return Ok((None, text.len()));
    };
    if is_pattern_whitespace(ch) {
        return Ok((None, i + ch.len_utf8()));
    }
    if let Some((spelling, next)) = identifier(text, i) {
        return Ok((
            Some(Tok {
                kind: TokKind::Ident,
                at: i,
                spelling,
            }),
            next,
        ));
    }
    if ch.is_ascii_digit() {
        return Ok((
            Some(Tok {
                kind: TokKind::Literal,
                at: i,
                spelling: "",
            }),
            number_end(text, i),
        ));
    }
    if ch == '\'' {
        // A normal lifetime `'a` / `'_`. A char literal and a raw lifetime were taken by `lex_skip`.
        return if let Some((_, next)) = identifier(text, i + 1) {
            Ok((
                Some(Tok {
                    kind: TokKind::Other,
                    at: i,
                    spelling: "",
                }),
                next,
            ))
        } else {
            Err(LexFault {
                at: i,
                kind: "unterminated char",
            })
        };
    }
    if let Some(kind) = punct_kind(ch) {
        let next = i + ch.len_utf8();
        return Ok((
            Some(Tok {
                kind,
                at: i,
                spelling: &text[i..next],
            }),
            next,
        ));
    }
    Err(LexFault {
        at: i,
        kind: "unknown start of token",
    })
}

/// The offset after the number that starts at `i`. A `.` joins it only when a digit follows (`1.0`, not `1.foo`).
fn number_end(text: &str, i: usize) -> usize {
    let b = text.as_bytes();
    let mut j = i + 1;
    while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
        j += 1;
    }
    if j + 1 < b.len() && b[j] == b'.' && b[j + 1].is_ascii_digit() {
        j += 1;
        while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
            j += 1;
        }
    }
    j
}

/// The token kind of one punctuation character, or `None` when `c` cannot start a token.
fn punct_kind(c: char) -> Option<TokKind> {
    Some(match c {
        '#' => TokKind::Pound,
        '!' => TokKind::Bang,
        ';' => TokKind::Semi,
        ',' => TokKind::Comma,
        '=' => TokKind::Eq,
        '$' => TokKind::Dollar,
        '(' => TokKind::OpenParen,
        ')' => TokKind::CloseParen,
        '{' => TokKind::OpenBrace,
        '}' => TokKind::CloseBrace,
        '[' => TokKind::OpenBracket,
        ']' => TokKind::CloseBracket,
        ':' | '.' | '<' | '>' | '-' | '&' | '|' | '+' | '*' | '/' | '^' | '%' | '@' | '?' | '~' => {
            TokKind::Other
        }
        _ => return None,
    })
}

/// The closing token of an opening bracket.
fn opener(kind: TokKind) -> Option<TokKind> {
    match kind {
        TokKind::OpenParen => Some(TokKind::CloseParen),
        TokKind::OpenBrace => Some(TokKind::CloseBrace),
        TokKind::OpenBracket => Some(TokKind::CloseBracket),
        _ => None,
    }
}

fn is_closer(kind: TokKind) -> bool {
    matches!(
        kind,
        TokKind::CloseParen | TokKind::CloseBrace | TokKind::CloseBracket
    )
}

/// The first index at or after `i` that is not trivia.
fn skip_to(tokens: &[Tok<'_>], mut i: usize) -> usize {
    while i < tokens.len() && tokens[i].kind == TokKind::Trivia {
        i += 1;
    }
    i
}

/// `file:line` of the byte `at`.
fn line_of(file: &Path, text: &str, at: usize) -> String {
    format!(
        "{}:{}",
        file.display(),
        text[..at].matches('\n').count() + 1
    )
}

/// The out-of-line modules `file` (`text`) declares at module level, or the error that refuses to guess. A test
/// module with no file or with two candidate files is an error. A product module with no file is omitted; one with
/// two candidate files records both (the guards then read both, which is stricter than guessing).
fn module_decls(file: &Path, text: &str) -> Result<Vec<Decl>, String> {
    let tokens = tokenize(text).map_err(|fault| fault_line(file, text, fault))?;
    let at = |i: usize| line_of(file, text, i);
    let mut blocks: Vec<Block> = Vec::new();
    // The outer attributes of the item ahead, rendered from the token stream.
    let mut attrs: Vec<String> = Vec::new();
    let mut found = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let kind = tokens[i].kind;
        let at_byte = tokens[i].at;
        let spelling = tokens[i].spelling;
        if kind == TokKind::Trivia {
            i += 1;
            continue;
        }
        if kind == TokKind::Pound {
            i = apply_attr(file, text, &tokens, i, &mut attrs)?;
            continue;
        }
        if let Some(close) = opener(kind) {
            blocks.push(Block::Other(close));
            attrs.clear();
            i += 1;
            continue;
        }
        if is_closer(kind) {
            pop_block(&mut blocks, kind, spelling, &at(at_byte))?;
            attrs.clear();
            i += 1;
            continue;
        }
        if kind != TokKind::Ident {
            attrs.clear();
            i += 1;
            continue;
        }
        // `r#include` is the identifier `include` (DC-GTM-2). `r#mod` and `r#pub` are not the keywords, so the
        // `r#` is stripped only for this comparison.
        let word = spelling;
        let bare = word.strip_prefix("r#").unwrap_or(word);
        let word = if bare == "include" { bare } else { word };
        // `include!(...)` splices a file this scan never reads. A comment or a string is trivia or a literal.
        // `include != ...` is not that macro: the `!` must open a macro delimiter.
        if word == "include" && include_macro(&tokens, i) {
            return Err(format!(
                "{}: `include!` in code: the file it compiles is not in this tree",
                at(at_byte)
            ));
        }
        if word == "pub" {
            // A visibility keeps the attributes ahead: `pub`, `pub(crate)`, `pub(in path)`.
            i = match visibility_end(&tokens, i) {
                Some(next) => next,
                None => {
                    return Err(format!("{}: an unclosed visibility", at(at_byte)));
                }
            };
            continue;
        }
        if word != "mod" {
            attrs.clear();
            i += 1;
            continue;
        }
        let mod_at = at_byte;
        let Some((name, delim, inline)) = mod_shape(&tokens, i) else {
            return Err(format!(
                "{}: a `mod` is not followed by an identifier and then `;` or a brace",
                at(mod_at)
            ));
        };
        if attrs.iter().any(|a| names_path(a)) {
            return Err(format!(
                "{}: `mod {name}` has a path attribute: its file is not where the standard layout puts it",
                at(mod_at)
            ));
        }
        let test = item_is_test(&attrs, &blocks);
        attrs.clear();
        if inline {
            blocks.push(Block::Module(name, test));
        } else if blocks.iter().any(|block| matches!(block, Block::Other(_))) {
            // Test cfg or not: a declaration this scan cannot place at module level is one it has not seen
            // (DC-GTM-1). The test-cfg wording stays, so the existing fail-closed pin still matches.
            let i = mod_at;
            return Err(if test {
                format!(
                    "{}: test module `{name}` declared out of line inside a block that is not a module",
                    at(i)
                )
            } else {
                format!(
                    "{}: `mod {name}` declared out of line inside a block that is not a module",
                    at(i)
                )
            });
        } else {
            record_mod(file, &at(mod_at), &name, &blocks, test, &mut found)?;
        }
        i = delim + 1;
    }
    if !blocks.is_empty() {
        return Err(format!("{}: an unclosed bracket", file.display()));
    }
    Ok(found)
}

/// Whether the item ahead is test code: one of its attributes implies `test`, or it sits in an inline test module.
fn item_is_test(attrs: &[String], blocks: &[Block]) -> bool {
    attrs.iter().any(|a| implies_test(a))
        || blocks
            .iter()
            .any(|block| matches!(block, Block::Module(_, true)))
}

/// `include` at `i` is the `include!` macro when `!` and a delimiter follow, trivia aside.
fn include_macro(tokens: &[Tok<'_>], i: usize) -> bool {
    let bang = skip_to(tokens, i + 1);
    if tokens.get(bang).map(|t| t.kind) != Some(TokKind::Bang) {
        return false;
    }
    let delim = skip_to(tokens, bang + 1);
    matches!(
        tokens.get(delim).map(|t| t.kind),
        Some(TokKind::OpenParen | TokKind::OpenBrace | TokKind::OpenBracket)
    )
}

/// The index after `pub` at `i`, including a `pub(...)` group. `None` is an unclosed group.
fn visibility_end(tokens: &[Tok<'_>], i: usize) -> Option<usize> {
    let next = skip_to(tokens, i + 1);
    if tokens.get(next).map(|t| t.kind) != Some(TokKind::OpenParen) {
        return Some(i + 1);
    }
    bracket_end(tokens, next).map(|close| close + 1)
}

/// The name, the index of `;` or `{`, and whether `{` opens an inline module. `None` is not that shape.
fn mod_shape(tokens: &[Tok<'_>], i: usize) -> Option<(String, usize, bool)> {
    let name_at = skip_to(tokens, i + 1);
    let name_tok = tokens.get(name_at)?;
    if name_tok.kind != TokKind::Ident {
        return None;
    }
    let name = name_tok
        .spelling
        .strip_prefix("r#")
        .unwrap_or(name_tok.spelling)
        .to_owned();
    let delim = skip_to(tokens, name_at + 1);
    let inline = match tokens.get(delim).map(|t| t.kind) {
        Some(TokKind::OpenBrace) => true,
        Some(TokKind::Semi) => false,
        _ => return None,
    };
    Some((name, delim, inline))
}

/// Pop the block that `kind` closes, or the unbalanced-bracket error.
fn pop_block(
    blocks: &mut Vec<Block>,
    kind: TokKind,
    spelling: &str,
    where_: &str,
) -> Result<(), String> {
    let expected = match blocks.pop() {
        Some(Block::Module(..)) => TokKind::CloseBrace,
        Some(Block::Other(close)) => close,
        None => {
            return Err(format!("{where_}: an unbalanced `{spelling}`"));
        }
    };
    if expected != kind {
        return Err(format!("{where_}: an unbalanced `{spelling}`"));
    }
    Ok(())
}

/// Read the attribute that starts at the `#` token `i`. An inner attribute is consumed and not recorded. A `#`
/// that does not open `[` is not an attribute. An attribute that does not reach its closing bracket is an error.
fn apply_attr(
    file: &Path,
    text: &str,
    tokens: &[Tok<'_>],
    i: usize,
    attrs: &mut Vec<String>,
) -> Result<usize, String> {
    let mut j = skip_to(tokens, i + 1);
    let mut inner = false;
    if tokens.get(j).map(|t| t.kind) == Some(TokKind::Bang) {
        inner = true;
        j = skip_to(tokens, j + 1);
    }
    if tokens.get(j).map(|t| t.kind) != Some(TokKind::OpenBracket) {
        attrs.clear();
        return Ok(i + 1);
    }
    let Some(close) = bracket_end(tokens, j) else {
        return Err(format!(
            "{}: an unclosed attribute",
            line_of(file, text, tokens[i].at)
        ));
    };
    if !inner {
        attrs.push(attr_text(&tokens[j + 1..close]));
    }
    Ok(close + 1)
}

/// The index of the bracket that closes the one at `open`, or `None` when it does not parse to that bracket.
fn bracket_end(tokens: &[Tok<'_>], open: usize) -> Option<usize> {
    let mut stack = vec![opener(tokens[open].kind)?];
    let mut k = open + 1;
    while k < tokens.len() {
        if let Some(close) = opener(tokens[k].kind) {
            stack.push(close);
        } else if is_closer(tokens[k].kind) {
            if stack.pop() != Some(tokens[k].kind) {
                return None;
            }
            if stack.is_empty() {
                return Some(k);
            }
        }
        k += 1;
    }
    None
}

/// The attribute's tokens with comments dropped and `r#` stripped. A literal is `""`, so its text cannot split a
/// cfg predicate or hide a `path`.
fn attr_text(tokens: &[Tok<'_>]) -> String {
    let mut out = String::new();
    for tok in tokens {
        match tok.kind {
            TokKind::Trivia => {}
            TokKind::Ident => {
                out.push_str(tok.spelling.strip_prefix("r#").unwrap_or(tok.spelling));
            }
            TokKind::Literal => out.push_str("\"\""),
            _ => out.push_str(tok.spelling),
        }
    }
    out
}

/// Record the out-of-line module `name` declared at `where_`. A test module with no file or with two candidate
/// files is an error. A product module with no file is omitted; one with two candidate files records both.
fn record_mod(
    file: &Path,
    where_: &str,
    name: &str,
    blocks: &[Block],
    test: bool,
    found: &mut Vec<Decl>,
) -> Result<(), String> {
    let mut dir = module_dir(file);
    for block in blocks {
        if let Block::Module(inline_name, _) = block {
            dir.push(inline_name);
        }
    }
    dir.push(name);
    let candidates = [
        dir.with_extension("rs"),
        dir.join("mod").with_extension("rs"),
    ];
    let present: Vec<&PathBuf> = candidates.iter().filter(|c| c.is_file()).collect();
    if test {
        match present[..] {
            [one] => found.push(Decl {
                file: one.clone(),
                dir,
                test: true,
            }),
            [] => {
                return Err(format!(
                    "{where_}: test module `{name}` has no file ({} or {})",
                    candidates[0].display(),
                    candidates[1].display()
                ));
            }
            _ => {
                return Err(format!(
                    "{where_}: test module `{name}` has two candidate files ({} and {})",
                    candidates[0].display(),
                    candidates[1].display()
                ));
            }
        }
    } else {
        for one in present {
            found.push(Decl {
                file: one.clone(),
                dir: dir.clone(),
                test: false,
            });
        }
    }
    Ok(())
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

/// A place the tokeniser will not guess (DC-GTM-2). `at` is the byte offset of the opening token.
/// Visible to the hold guards' test helper, which calls [`lex_skip`] and does not read these fields.
pub(crate) struct LexFault {
    at: usize,
    kind: &'static str,
}

fn fault_line(file: &Path, text: &str, fault: LexFault) -> String {
    let line = text[..fault.at].matches('\n').count() + 1;
    format!("{}:{}: {}", file.display(), line, fault.kind)
}

/// The next token if it can hide text, in the Rust 2024 lexical grammar. `Ok(None)` is not such a token.
/// [`next_token`] and [`shebang_is_inner_attribute`] call this as part of the one token stream. The hold
/// guards' test helper calls the same function so it does not keep a second copy of the grammar.
pub(crate) fn lex_skip(text: &str, i: usize) -> Result<Option<usize>, LexFault> {
    if i >= text.len() || !text.is_char_boundary(i) {
        return Ok(None);
    }
    let b = text.as_bytes();
    let n = b.len();
    // Line comment `// ...` up to but not past the newline. No newline at EOF is a finished comment.
    if b[i] == b'/' && i + 1 < n && b[i + 1] == b'/' {
        let mut j = i + 2;
        while j < n && b[j] != b'\n' {
            j += 1;
        }
        return Ok(Some(j));
    }
    // Nested block comment. Unterminated is an error, never a skip to the end of the file.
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
        if depth > 0 {
            return Err(LexFault {
                at: i,
                kind: "unterminated block comment",
            });
        }
        return Ok(Some(j));
    }
    // Edition 2024: `#"` is a guarded string, and `##` (two or more hashes) is a reserved token.
    if b[i] == b'#' && i + 1 < n && (b[i + 1] == b'"' || b[i + 1] == b'#') {
        return Err(LexFault {
            at: i,
            kind: "reserved guarded string",
        });
    }
    if b[i] == b'"' {
        return cooked_string(text, i).map(Some);
    }
    if b[i] == b'\'' {
        return char_or_raw_lifetime(text, i);
    }
    if let Some(end) = ident_end_at(text, i)
        && end < n
        && matches!(b[end], b'"' | b'\'' | b'#')
    {
        return prefix_literal(text, i, end);
    }
    Ok(None)
}

/// The end of the identifier that starts at `i`, or `None` when `i` is not an identifier start.
fn ident_end_at(text: &str, i: usize) -> Option<usize> {
    let ch = text[i..].chars().next()?;
    if !(ch == '_' || ch.is_alphabetic()) {
        return None;
    }
    if i > 0
        && text[..i]
            .chars()
            .next_back()
            .is_some_and(|c| c == '_' || c.is_alphanumeric())
    {
        return None;
    }
    let mut j = i + ch.len_utf8();
    while let Some(c) = text[j..].chars().next() {
        if c == '_' || c.is_alphanumeric() {
            j += c.len_utf8();
        } else {
            break;
        }
    }
    Some(j)
}

/// A literal introduced by the identifier `text[start..end]`, or a reserved prefix.
fn prefix_literal(text: &str, start: usize, end: usize) -> Result<Option<usize>, LexFault> {
    let word = &text[start..end];
    let reserved = LexFault {
        at: start,
        kind: "reserved prefix",
    };
    match (word, text.as_bytes()[end]) {
        ("b", b'\'') => byte_char(text, start, end),
        ("b" | "c", b'"') => cooked_string(text, end).map(Some),
        ("r" | "br" | "cr", b'"') => raw_body(text, start, end + 1, 0).map(Some),
        ("r" | "br" | "cr", b'#') => raw_hash(text, start, end, word),
        _ => Err(reserved),
    }
}

/// `r#` / `br#` / `cr#`: a raw string, a raw identifier (`r#name` only), or a reserved prefix.
fn raw_hash(text: &str, start: usize, end: usize, word: &str) -> Result<Option<usize>, LexFault> {
    let b = text.as_bytes();
    let n = b.len();
    let mut j = end;
    let mut hashes = 0usize;
    while j < n && b[j] == b'#' {
        hashes += 1;
        j += 1;
    }
    if j < n && b[j] == b'"' {
        return raw_body(text, start, j + 1, hashes).map(Some);
    }
    // A raw identifier is exactly one `#` and then an identifier. `br#` and `cr#` are not that.
    if word == "r" && hashes == 1 && ident_end_at(text, j).is_some() {
        return Ok(None);
    }
    Err(LexFault {
        at: start,
        kind: "reserved prefix",
    })
}

/// The offset after a raw string whose body starts at `body` and whose closer is `"` then `hashes` `#`.
fn raw_body(text: &str, at: usize, mut j: usize, hashes: usize) -> Result<usize, LexFault> {
    let b = text.as_bytes();
    let n = b.len();
    while j < n {
        if b[j] == b'"' {
            let mut k = j + 1;
            let mut got = 0usize;
            while got < hashes && k < n && b[k] == b'#' {
                got += 1;
                k += 1;
            }
            if got == hashes {
                return Ok(k);
            }
        }
        j += 1;
    }
    Err(LexFault {
        at,
        kind: "unterminated raw string",
    })
}

/// The offset after the cooked string whose opening quote is at `quote`.
fn cooked_string(text: &str, quote: usize) -> Result<usize, LexFault> {
    let b = text.as_bytes();
    let n = b.len();
    let mut j = quote + 1;
    while j < n {
        if b[j] == b'\\' {
            if j + 1 >= n {
                break;
            }
            j += 2;
        } else if b[j] == b'"' {
            return Ok(j + 1);
        } else {
            j += 1;
        }
    }
    Err(LexFault {
        at: quote,
        kind: "unterminated string",
    })
}

/// A char literal, including `'"'` and `'\''`, or a raw lifetime `'r#name` (consumed so its `#` is not a
/// token). A normal lifetime `'a` is left for the caller: it hides nothing.
fn char_or_raw_lifetime(text: &str, i: usize) -> Result<Option<usize>, LexFault> {
    let b = text.as_bytes();
    let n = b.len();
    let fault = LexFault {
        at: i,
        kind: "unterminated char",
    };
    if i + 1 >= n {
        return Err(fault);
    }
    if b[i + 1] == b'\\' {
        let Some(end) = escape_end(text, i + 1) else {
            return Err(fault);
        };
        return if end < n && b[end] == b'\'' {
            Ok(Some(end + 1))
        } else {
            Err(fault)
        };
    }
    let Some(ch) = text[i + 1..].chars().next() else {
        return Err(fault);
    };
    if matches!(ch, '\n' | '\r' | '\t') {
        return Err(fault);
    }
    let after = i + 1 + ch.len_utf8();
    if after < n && b[after] == b'\'' {
        return Ok(Some(after + 1));
    }
    if ch == 'r'
        && after < n
        && b[after] == b'#'
        && let Some(end) = ident_end_at(text, after + 1)
    {
        // `'r#name` is a raw lifetime. Consume it so the name is not an identifier on its own.
        return Ok(Some(end));
    }
    if ch == '_' || ch.is_alphabetic() {
        return Ok(None);
    }
    Err(fault)
}

/// A byte char `b'…'` whose quote is at `quote`. `at` is the `b`, for the error's line.
fn byte_char(text: &str, at: usize, quote: usize) -> Result<Option<usize>, LexFault> {
    let b = text.as_bytes();
    let n = b.len();
    let fault = LexFault {
        at,
        kind: "unterminated char",
    };
    if quote + 1 >= n {
        return Err(fault);
    }
    if b[quote + 1] == b'\\' {
        let Some(end) = escape_end(text, quote + 1) else {
            return Err(fault);
        };
        return if end < n && b[end] == b'\'' {
            Ok(Some(end + 1))
        } else {
            Err(fault)
        };
    }
    let ch = b[quote + 1];
    if ch.is_ascii()
        && !matches!(ch, b'\'' | b'\\' | b'\n' | b'\r' | b'\t')
        && quote + 2 < n
        && b[quote + 2] == b'\''
    {
        return Ok(Some(quote + 3));
    }
    Err(fault)
}

/// The index after the escape that starts at `i` (`\n`, `\xHH`, `\u{...}`, or one escaped byte).
fn escape_end(text: &str, i: usize) -> Option<usize> {
    let b = text.as_bytes();
    let n = b.len();
    if i + 1 >= n {
        return None;
    }
    match b[i + 1] {
        b'x' => (i + 4 <= n && b[i + 2].is_ascii_hexdigit() && b[i + 3].is_ascii_hexdigit())
            .then_some(i + 4),
        b'u' => {
            if i + 2 >= n || b[i + 2] != b'{' {
                return None;
            }
            let mut j = i + 3;
            if j >= n || b[j] == b'}' {
                return None;
            }
            while j < n && b[j] != b'}' {
                if b[j] != b'_' && !b[j].is_ascii_hexdigit() {
                    return None;
                }
                j += 1;
            }
            (j < n && b[j] == b'}').then_some(j + 1)
        }
        _ => Some(i + 2),
    }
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

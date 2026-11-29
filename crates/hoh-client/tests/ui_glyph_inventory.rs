//! The UI glyph inventory (CR-028 §4 rules 4 and 6): every non-ASCII glyph the client can draw from its own
//! production code, enumerated by this scanner rather than a hand-picked list, must equal the committed
//! `tests/fixtures/terminal-width/ui-glyphs.json`. A glyph added to the code and not to the file fails, and so does one
//! the file keeps after the code dropped it. The width slice checks each entry against the measured tables.
//!
//! Scanned: the production modules of `crates/hoh-client`, found by walking the module tree from `src/lib.rs`
//! (`mod name;` is `name.rs` or `name/mod.rs` beside a `lib.rs`/`mod.rs`, else in the module's own directory); every
//! string, raw string, byte string, C string, char and byte literal in them, escapes decoded; the files they
//! `include_str!`; and the ratatui border sets the TUI uses: a `Borders`, `bordered` or `border!` reference draws the
//! default `BorderType`, a `BorderType::X` or `border::X` reference that set, each read from the ratatui crate the
//! client is built with, never typed here. Excluded: comments (doc comments too, they are not drawn), whatever a
//! `#[cfg]` implying `test` applies to, and the module files such items declare (`#[cfg(test)] mod tests;`); such an
//! item ends where its kind ends: `const`, `static`, `let`, `type` and `use` at their own semicolon whatever blocks
//! the initializer holds, `fn`, `impl`, `mod`, `struct`, `enum`, `trait` at their balanced body. A glyph
//! is an extended grapheme cluster holding a non-ASCII code point; a cluster of whitespace or controls only (U+2028
//! in a JSON escape, say) is listed apart as `not_glyphs`, compared the same way.
//!
//! No Rust parser is a dependency (no syn), so a lexer finds the literals. It knows every token form a literal can
//! hide behind or be mistaken for (nested block comments, raw strings with any number of `#`, char literals beside
//! lifetimes and labels, raw identifiers, `\` line continuations), and it refuses what it cannot classify instead of
//! skipping it: a `#[cfg(test)]` on something other than an item or a match arm, `#[path]`, `include!`, an
//! `include_str!` of anything but one literal, an out-of-line module inside an inline one, a byte literal that is not
//! UTF-8, a source file the module walk does not reach, a ratatui widget or symbol set that draws glyphs of its own
//! other than the border sets, a glob import from ratatui, and a border set it does not know. Its limits: a glyph
//! made at run time (`char::from_u32`, code point arithmetic) or by a macro from non-literal tokens is not a literal
//! and is not seen; strings of other crates (hoh-core, hoh-agents) that reach the screen are outside this crate's
//! scan; any cfg predicate that does not imply `test` (features, `debug_assertions`) counts as production.

#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;

use ratatui::symbols::border;
use ratatui::widgets::BorderType;
use unicode_segmentation::UnicodeSegmentation;

const CRATE: &str = "crates/hoh-client";
const INVENTORY: &str = "tests/fixtures/terminal-width/ui-glyphs.json";
const ME: &str = "crates/hoh-client/tests/ui_glyph_inventory.rs";
/// The ratatui widgets that draw no symbol of their own beyond a block's border set.
const PLAIN_WIDGETS: &[&str] = &[
    "self",
    "Block",
    "Borders",
    "BorderType",
    "Clear",
    "Paragraph",
    "Wrap",
    "Padding",
    "TitlePosition",
    "Widget",
    "StatefulWidget",
    "WidgetRef",
    "StatefulWidgetRef",
];

// ---------------------------------------------------------------------------------------------------------------
// Lexer

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Ident(String),
    Punct(char),
    /// A literal's decoded text.
    Literal(String),
    /// A byte literal whose bytes are not UTF-8: refused where it is production code.
    NotUtf8,
    Lifetime,
    Number,
}

#[derive(Debug, Clone)]
struct Token {
    kind: Kind,
    line: usize,
    /// Byte offsets in the source: `=>` is two adjacent puncts.
    start: usize,
    end: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Quote {
    Str,
    Bytes,
    CStr,
}

struct Lexer {
    chars: Vec<(usize, char)>,
    at: usize,
    line: usize,
    len: usize,
}

impl Lexer {
    fn peek(&self, k: usize) -> Option<char> {
        self.chars.get(self.at + k).map(|&(_, c)| c)
    }

    fn offset(&self) -> usize {
        self.chars.get(self.at).map_or(self.len, |&(o, _)| o)
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek(0)?;
        self.at += 1;
        if c == '\n' {
            self.line += 1;
        }
        Some(c)
    }

    fn fail(&self, what: &str) -> String {
        format!("line {}: {what}", self.line)
    }

    fn block_comment(&mut self) -> Result<(), String> {
        let line = self.line;
        self.at += 2;
        let mut depth = 1;
        while depth > 0 {
            match (self.peek(0), self.peek(1)) {
                (Some('/'), Some('*')) => {
                    self.at += 2;
                    depth += 1;
                }
                (Some('*'), Some('/')) => {
                    self.at += 2;
                    depth -= 1;
                }
                (Some(_), _) => {
                    self.bump();
                }
                (None, _) => return Err(format!("line {line}: unterminated block comment")),
            }
        }
        Ok(())
    }

    fn ident_chars(&mut self) -> String {
        let mut s = String::new();
        while let Some(c) = self.peek(0).filter(|&c| c == '_' || c.is_alphanumeric()) {
            s.push(c);
            self.bump();
        }
        s
    }

    fn hex(&mut self, digits: usize) -> Result<u32, String> {
        let mut v = 0;
        for _ in 0..digits {
            let d = self
                .bump()
                .and_then(|c| c.to_digit(16))
                .ok_or_else(|| self.fail("bad \\x escape"))?;
            v = v * 16 + d;
        }
        Ok(v)
    }

    /// One escape after its backslash, appended to `out` as UTF-8 (or as a raw byte in byte and C strings).
    fn escape(&mut self, quote: Quote, out: &mut Vec<u8>) -> Result<(), String> {
        let c = self
            .bump()
            .ok_or_else(|| self.fail("unterminated escape"))?;
        let simple = match c {
            'n' => Some(b'\n'),
            'r' => Some(b'\r'),
            't' => Some(b'\t'),
            '\\' => Some(b'\\'),
            '0' => Some(0),
            '\'' => Some(b'\''),
            '"' => Some(b'"'),
            _ => None,
        };
        if let Some(b) = simple {
            out.push(b);
            return Ok(());
        }
        match c {
            'x' => {
                let v = self.hex(2)?;
                if quote == Quote::Str && v > 0x7f {
                    return Err(self.fail("\\x escape above 0x7f in a string"));
                }
                out.push(v as u8);
            }
            'u' if quote != Quote::Bytes => {
                if self.bump() != Some('{') {
                    return Err(self.fail("bad \\u escape"));
                }
                let mut v = 0u32;
                loop {
                    match self.bump() {
                        Some('}') => break,
                        Some('_') => {}
                        Some(d) if d.is_ascii_hexdigit() => {
                            v = v * 16 + d.to_digit(16).unwrap_or(0)
                        }
                        _ => return Err(self.fail("bad \\u escape")),
                    }
                }
                let ch = char::from_u32(v)
                    .ok_or_else(|| self.fail("\\u escape is not a scalar value"))?;
                out.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
            }
            '\n' => {
                while self
                    .peek(0)
                    .is_some_and(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
                {
                    self.bump();
                }
            }
            other => return Err(self.fail(&format!("unknown escape \\{other}"))),
        }
        Ok(())
    }

    fn text(bytes: Vec<u8>) -> Kind {
        String::from_utf8(bytes).map_or(Kind::NotUtf8, Kind::Literal)
    }

    /// The rest of a quoted literal after its opening `"`.
    fn quoted(&mut self, quote: Quote) -> Result<Kind, String> {
        let mut out = Vec::new();
        loop {
            match self.bump() {
                None => return Err(self.fail("unterminated string")),
                Some('"') => return Ok(Self::text(out)),
                Some('\\') => self.escape(quote, &mut out)?,
                Some(c) => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
            }
        }
    }

    /// The rest of a raw literal after its `r`: `#`s, `"`, verbatim text, `"` and as many `#`s.
    fn raw(&mut self) -> Result<Kind, String> {
        let mut hashes = 0;
        while self.peek(0) == Some('#') {
            self.bump();
            hashes += 1;
        }
        if self.bump() != Some('"') {
            return Err(self.fail("bad raw string"));
        }
        let mut s = String::new();
        loop {
            match self.bump() {
                None => return Err(self.fail("unterminated raw string")),
                Some('"') if (0..hashes).all(|k| self.peek(k) == Some('#')) => {
                    self.at += hashes;
                    return Ok(Kind::Literal(s));
                }
                Some(c) => s.push(c),
            }
        }
    }

    /// A char literal or a lifetime/label, at its `'`.
    fn quote_or_lifetime(&mut self, quote: Quote) -> Result<Kind, String> {
        self.bump();
        let mut out = Vec::new();
        match (self.peek(0), self.peek(1)) {
            (Some('\\'), _) => {
                self.bump();
                self.escape(quote, &mut out)?;
            }
            (Some(c), Some('\'')) => {
                self.bump();
                out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            }
            (Some(c), _) if quote == Quote::Str && (c == '_' || c.is_alphabetic()) => {
                self.ident_chars();
                return Ok(Kind::Lifetime);
            }
            _ => return Err(self.fail("unreadable char literal")),
        }
        if self.bump() != Some('\'') {
            return Err(self.fail("unterminated char literal"));
        }
        Ok(Self::text(out))
    }

    fn word(&mut self) -> Result<Kind, String> {
        let s = self.ident_chars();
        let next = self.peek(0);
        Ok(match (s.as_str(), next) {
            ("r", Some('#')) if self.peek(1).is_some_and(|c| c == '_' || c.is_alphabetic()) => {
                self.bump();
                Kind::Ident(self.ident_chars())
            }
            ("r" | "br" | "cr", Some('"' | '#')) => self.raw()?,
            ("b", Some('"')) => {
                self.bump();
                self.quoted(Quote::Bytes)?
            }
            ("c", Some('"')) => {
                self.bump();
                self.quoted(Quote::CStr)?
            }
            ("b", Some('\'')) => self.quote_or_lifetime(Quote::Bytes)?,
            _ => Kind::Ident(s),
        })
    }

    fn number(&mut self) {
        while let Some(c) = self.peek(0) {
            if c == '_'
                || c.is_ascii_alphanumeric()
                || (c == '.' && self.peek(1).is_some_and(|d| d.is_ascii_digit()))
            {
                self.bump();
            } else {
                break;
            }
        }
    }
}

fn lex(src: &str) -> Result<Vec<Token>, String> {
    let mut lx = Lexer {
        chars: src.char_indices().collect(),
        at: 0,
        line: 1,
        len: src.len(),
    };
    let mut out = Vec::new();
    while let Some(c) = lx.peek(0) {
        let (start, line) = (lx.offset(), lx.line);
        let kind = if c.is_whitespace() {
            lx.bump();
            continue;
        } else if c == '/' && lx.peek(1) == Some('/') {
            while lx.peek(0).is_some_and(|c| c != '\n') {
                lx.bump();
            }
            continue;
        } else if c == '/' && lx.peek(1) == Some('*') {
            lx.block_comment()?;
            continue;
        } else if c == '"' {
            lx.bump();
            lx.quoted(Quote::Str)?
        } else if c == '\'' {
            lx.quote_or_lifetime(Quote::Str)?
        } else if c.is_ascii_digit() {
            lx.number();
            Kind::Number
        } else if c == '_' || c.is_alphabetic() {
            lx.word()?
        } else {
            lx.bump();
            Kind::Punct(c)
        };
        out.push(Token {
            kind,
            line,
            start,
            end: lx.offset(),
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------------------------
// Items, attributes and cfg(test)

fn punct(t: &[Token], i: usize) -> Option<char> {
    match t.get(i).map(|t| &t.kind) {
        Some(Kind::Punct(c)) => Some(*c),
        _ => None,
    }
}

fn ident(t: &[Token], i: usize) -> Option<&str> {
    match t.get(i).map(|t| &t.kind) {
        Some(Kind::Ident(s)) => Some(s),
        _ => None,
    }
}

fn line(t: &[Token], i: usize) -> usize {
    t.get(i).or(t.last()).map_or(0, |t| t.line)
}

fn colons(t: &[Token], i: usize) -> bool {
    punct(t, i) == Some(':') && punct(t, i + 1) == Some(':') && t[i].end == t[i + 1].start
}

fn arrow(t: &[Token], i: usize) -> bool {
    punct(t, i) == Some('=') && punct(t, i + 1) == Some('>') && t[i].end == t[i + 1].start
}

/// The index of the bracket closing the one at `open`.
fn close(t: &[Token], open: usize) -> Result<usize, String> {
    let mut stack = Vec::new();
    for (k, token) in t.iter().enumerate().skip(open) {
        match token.kind {
            Kind::Punct(c @ ('(' | '[' | '{')) => stack.push(c),
            Kind::Punct(c @ (')' | ']' | '}')) => {
                let expected = match stack.pop() {
                    Some('(') => ')',
                    Some('[') => ']',
                    _ => '}',
                };
                if c != expected {
                    return Err(format!("line {}: unbalanced {c}", token.line));
                }
                if stack.is_empty() {
                    return Ok(k);
                }
            }
            _ => {}
        }
    }
    Err(format!("line {}: unclosed bracket", line(t, open)))
}

/// The attribute at `i` (`#[...]` or `#![...]`): its end, whether it is inner, and its content.
fn attribute(t: &[Token], i: usize) -> Option<(usize, bool, std::ops::Range<usize>)> {
    if punct(t, i) != Some('#') {
        return None;
    }
    let inner = punct(t, i + 1) == Some('!');
    let open = i + 1 + usize::from(inner);
    if punct(t, open) != Some('[') {
        return None;
    }
    let end = close(t, open).ok()?;
    Some((end + 1, inner, open + 1..end))
}

/// Whether a cfg predicate holds only under `test`.
fn implies_test(p: &[Token]) -> Result<bool, String> {
    let args = |p: &[Token]| -> Vec<Vec<Token>> {
        let mut out = vec![Vec::new()];
        let mut depth = 0;
        for token in &p[2..p.len() - 1] {
            match token.kind {
                Kind::Punct('(') => depth += 1,
                Kind::Punct(')') => depth -= 1,
                Kind::Punct(',') if depth == 0 => {
                    out.push(Vec::new());
                    continue;
                }
                _ => {}
            }
            if let Some(last) = out.last_mut() {
                last.push(token.clone());
            }
        }
        out.into_iter().filter(|a| !a.is_empty()).collect()
    };
    let call = p.len() >= 3 && punct(p, 1) == Some('(') && punct(p, p.len() - 1) == Some(')');
    match ident(p, 0) {
        Some("test") if p.len() == 1 => Ok(true),
        Some("all") if call => Ok(args(p)
            .iter()
            .map(|a| implies_test(a))
            .collect::<Result<Vec<_>, _>>()?
            .contains(&true)),
        Some("any") if call => {
            let each = args(p)
                .iter()
                .map(|a| implies_test(a))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(!each.is_empty() && each.iter().all(|&x| x))
        }
        Some("not") if call => Ok(false),
        Some(_) if p.len() == 1 || (p.len() == 3 && punct(p, 1) == Some('=')) => Ok(false),
        _ => Err(format!("line {}: unreadable cfg predicate", line(p, 0))),
    }
}

/// Whether an attribute's content makes what follows test-only; `#[path]` is refused.
fn attribute_is_test(t: &[Token], content: std::ops::Range<usize>) -> Result<bool, String> {
    let c = &t[content];
    if (0..c.len()).any(|k| ident(c, k) == Some("path") && punct(c, k + 1) == Some('=')) {
        return Err(format!("line {}: #[path] is refused", line(c, 0)));
    }
    if ident(c, 0) == Some("cfg") && punct(c, 1) == Some('(') && punct(c, c.len() - 1) == Some(')')
    {
        return implies_test(&c[2..c.len() - 1]);
    }
    Ok(false)
}

/// The end of the element a test-only attribute applies to (`i` is its first token after the attributes), and the
/// name of the module file it declares, if it is one.
fn skip_element(t: &[Token], i: usize) -> Result<(usize, Option<String>), String> {
    let unplaced = || {
        format!(
            "line {}: a #[cfg(test)] on something that is neither an item nor a match arm",
            line(t, i)
        )
    };
    let mut j = i;
    if ident(t, j) == Some("pub") {
        j += 1;
        if punct(t, j) == Some('(') {
            j = close(t, j)? + 1;
        }
    }
    // Qualifiers of a function, impl, trait or extern block (`const NAME` and `const _` are constants instead),
    // taken only when an item or a block follows them.
    let after_visibility = j;
    loop {
        match (ident(t, j), t.get(j + 1).map(|t| &t.kind)) {
            (Some("async" | "unsafe" | "safe" | "move"), _) => j += 1,
            (Some("const"), Some(Kind::Ident(w)))
                if matches!(w.as_str(), "fn" | "async" | "unsafe" | "extern") =>
            {
                j += 1
            }
            (Some("extern"), Some(Kind::Literal(_))) => j += 2,
            _ => break,
        }
    }
    const ITEMS: &[&str] = &[
        "const",
        "static",
        "let",
        "type",
        "use",
        "extern",
        "mod",
        "macro_rules",
        "fn",
        "impl",
        "struct",
        "enum",
        "union",
        "trait",
    ];
    match ident(t, j) {
        // A statement-like item: its initializer may hold any number of blocks (`if .. {} else {}`, `{} + {}`,
        // `let .. else {}`), so it ends at its own semicolon.
        Some("const" | "static" | "let" | "type" | "use") => {
            return Ok((semicolon(t, j)? + 1, None));
        }
        Some("extern") if ident(t, j + 1) == Some("crate") => {
            return Ok((semicolon(t, j)? + 1, None));
        }
        Some("mod") if punct(t, j + 2) == Some(';') => {
            return Ok((j + 3, ident(t, j + 1).map(str::to_owned)));
        }
        Some("macro_rules") if punct(t, j + 1) == Some('!') => {
            let open = j + 3;
            return match punct(t, open) {
                Some('{') => Ok((close(t, open)? + 1, None)),
                Some('(' | '[') => {
                    let end = close(t, open)? + 1;
                    Ok((end + usize::from(punct(t, end) == Some(';')), None))
                }
                _ => Err(unplaced()),
            };
        }
        // An item with a body ends at its balanced body, the first brace outside its generics, or at the semicolon
        // of a bodiless form (`struct S;`, `struct S(u8);`, `fn f();`).
        Some(w) if ITEMS.contains(&w) => return Ok((body_end(t, j)?, None)),
        _ if j > after_visibility && punct(t, j) == Some('{') => {
            // `unsafe { .. }`, `async move { .. }`, `extern "C" { .. }`.
            return Ok((close(t, j)? + 1, None));
        }
        _ => j = after_visibility,
    }
    let mut k = j;
    loop {
        if arrow(t, k) {
            break;
        }
        match t.get(k).map(|t| &t.kind) {
            None | Some(Kind::Punct(',' | ';' | ')' | ']' | '}')) => return Err(unplaced()),
            Some(Kind::Punct('(' | '[' | '{')) => k = close(t, k)? + 1,
            _ => k += 1,
        }
    }
    k += 2;
    if punct(t, k) == Some('{') {
        k = close(t, k)? + 1;
        return Ok((k + usize::from(punct(t, k) == Some(',')), None));
    }
    loop {
        match t.get(k).map(|t| &t.kind) {
            None => return Err(format!("line {}: unterminated match arm", line(t, i))),
            Some(Kind::Punct(',')) => return Ok((k + 1, None)),
            Some(Kind::Punct('(' | '[' | '{')) => k = close(t, k)? + 1,
            Some(Kind::Punct(')' | ']' | '}')) => return Ok((k, None)),
            _ => k += 1,
        }
    }
}

/// The semicolon ending a statement-like item that starts at `i`, every bracket on the way skipped whole.
fn semicolon(t: &[Token], i: usize) -> Result<usize, String> {
    let mut k = i;
    loop {
        match t.get(k).map(|t| &t.kind) {
            None => return Err(format!("line {}: unterminated item", line(t, i))),
            Some(Kind::Punct(';')) => return Ok(k),
            Some(Kind::Punct('(' | '[' | '{')) => k = close(t, k)? + 1,
            Some(Kind::Punct(')' | ']' | '}')) => {
                return Err(format!(
                    "line {}: an item without its semicolon",
                    line(t, i)
                ));
            }
            _ => k += 1,
        }
    }
}

/// The end of an item with a body that starts at `i`: past the first brace outside its generics (a brace inside
/// `<..>` is a const generic default, an arrow `->` closes no generics), or past a semicolon met first.
fn body_end(t: &[Token], i: usize) -> Result<usize, String> {
    let mut k = i;
    let mut angle = 0usize;
    loop {
        match t.get(k).map(|t| &t.kind) {
            None => return Err(format!("line {}: unterminated item", line(t, i))),
            Some(Kind::Punct('<')) => angle += 1,
            Some(Kind::Punct('>')) => {
                let arrow = k > 0
                    && matches!(punct(t, k - 1), Some('-' | '='))
                    && t[k - 1].end == t[k].start;
                if !arrow {
                    angle = angle.saturating_sub(1);
                }
            }
            Some(Kind::Punct('{')) if angle == 0 => return Ok(close(t, k)? + 1),
            Some(Kind::Punct(';')) if angle == 0 => return Ok(k + 1),
            Some(Kind::Punct('(' | '[' | '{')) => {
                k = close(t, k)? + 1;
                continue;
            }
            Some(Kind::Punct(')' | ']' | '}')) => {
                return Err(format!("line {}: an item without its body", line(t, i)));
            }
            _ => {}
        }
        k += 1;
    }
}

// ---------------------------------------------------------------------------------------------------------------
// One file

/// A flattened `use` path, the name it binds and its line.
type Use = (Vec<String>, String, usize);

/// An out-of-line module declaration (`mod name;`) and the inline modules it is declared in.
struct Module {
    inline: Vec<String>,
    name: String,
    test_only: bool,
    line: usize,
}

/// The braces open before a token: how many, and which of them are inline module bodies.
#[derive(Default)]
struct Nesting {
    depth: usize,
    inline: Vec<(String, usize)>,
}

impl Nesting {
    fn step(&mut self, t: &[Token], i: usize) -> Result<(), String> {
        match punct(t, i) {
            Some('{') => {
                self.depth += 1;
                if let (true, Some(name)) = (
                    i >= 2 && ident(t, i - 2) == Some("mod"),
                    i.checked_sub(1).and_then(|k| ident(t, k)),
                ) {
                    self.inline.push((name.to_owned(), self.depth));
                }
            }
            Some('}') => {
                if self.inline.last().is_some_and(|&(_, d)| d == self.depth) {
                    self.inline.pop();
                }
                self.depth = self
                    .depth
                    .checked_sub(1)
                    .ok_or_else(|| format!("line {}: unbalanced }}", line(t, i)))?;
            }
            _ => {}
        }
        Ok(())
    }

    /// A `mod name;` here, which only an inline module body or the file itself may hold.
    fn module(&self, name: &str, test_only: bool, line: usize) -> Result<Module, String> {
        if self.depth != self.inline.len() {
            return Err(format!(
                "line {line}: a module file declared inside a block"
            ));
        }
        Ok(Module {
            inline: self.inline.iter().map(|(n, _)| n.clone()).collect(),
            name: name.to_owned(),
            test_only,
            line,
        })
    }
}

#[derive(Default)]
struct Scan {
    literals: Vec<(String, usize)>,
    includes: Vec<(String, usize)>,
    modules: Vec<Module>,
    /// Flattened `use` paths with the name each binds, and every other path (`a::b::c`) as written.
    uses: Vec<Use>,
    paths: Vec<(Vec<String>, usize)>,
    idents: Vec<(String, usize)>,
}

/// A `use` tree at `*i`, flattened.
fn use_tree(
    t: &[Token],
    i: &mut usize,
    prefix: &[String],
    out: &mut Vec<Use>,
) -> Result<(), String> {
    let mut path = prefix.to_vec();
    loop {
        if colons(t, *i) {
            *i += 2;
            continue;
        }
        match t.get(*i).map(|t| &t.kind) {
            Some(Kind::Punct('{')) => {
                *i += 1;
                while punct(t, *i) != Some('}') {
                    use_tree(t, i, &path, out)?;
                    if punct(t, *i) == Some(',') {
                        *i += 1;
                    } else if punct(t, *i) != Some('}') {
                        return Err(format!("line {}: unreadable use tree", line(t, *i)));
                    }
                }
                *i += 1;
                return Ok(());
            }
            Some(Kind::Punct('*')) => {
                *i += 1;
                path.push("*".to_owned());
                out.push((path, "*".to_owned(), line(t, *i)));
                return Ok(());
            }
            Some(Kind::Ident(s)) => {
                let at = line(t, *i);
                *i += 1;
                if colons(t, *i) {
                    path.push(s.clone());
                    continue;
                }
                // `self` binds the module the tree is in, under its own name.
                let mut bound = if s == "self" {
                    path.last().cloned().unwrap_or_default()
                } else {
                    s.clone()
                };
                if s != "self" {
                    path.push(s.clone());
                }
                if ident(t, *i) == Some("as") {
                    bound = ident(t, *i + 1).unwrap_or_default().to_owned();
                    *i += 2;
                }
                out.push((path, bound, at));
                return Ok(());
            }
            _ => return Err(format!("line {}: unreadable use tree", line(t, *i))),
        }
    }
}

fn scan(t: &[Token]) -> Result<Scan, String> {
    let mut s = Scan::default();
    let mut i = 0;
    // Inner attributes lead the file; one implying test makes the whole file test-only.
    while let Some((end, true, content)) = attribute(t, i) {
        if attribute_is_test(t, content)? {
            s.modules = test_only_modules(t)?;
            return Ok(s);
        }
        i = end;
    }
    let mut nesting = Nesting::default();
    while i < t.len() {
        if let Some((_, inner, _)) = attribute(t, i) {
            let mut end = i;
            let mut test = false;
            while let Some((next, inner_here, content)) = attribute(t, end) {
                if inner_here != inner {
                    break;
                }
                test |= attribute_is_test(t, content)?;
                end = next;
            }
            if test {
                if inner {
                    return Err(format!(
                        "line {}: an inner #![cfg(test)] inside the file",
                        t[i].line
                    ));
                }
                let (after, module) = skip_element(t, end)?;
                if let Some(name) = module {
                    s.modules.push(nesting.module(&name, true, t[i].line)?);
                }
                i = after;
                continue;
            }
        }
        let token = &t[i];
        nesting.step(t, i)?;
        match &token.kind {
            Kind::Literal(text) => s.literals.push((text.clone(), token.line)),
            Kind::NotUtf8 => {
                return Err(format!(
                    "line {}: a byte literal that is not UTF-8",
                    token.line
                ));
            }
            Kind::Ident(w) => {
                if let (Some(name), "mod", Some(';')) =
                    (ident(t, i + 1), w.as_str(), punct(t, i + 2))
                {
                    s.modules.push(nesting.module(name, false, token.line)?);
                }
                if matches!(w.as_str(), "include_str" | "include_bytes" | "include")
                    && punct(t, i + 1) == Some('!')
                {
                    match (
                        w.as_str(),
                        punct(t, i + 2),
                        t.get(i + 3).map(|t| &t.kind),
                        punct(t, i + 4),
                    ) {
                        ("include", ..) => {
                            return Err(format!("line {}: include! is refused", token.line));
                        }
                        (_, Some('('), Some(Kind::Literal(path)), Some(')')) => {
                            s.includes.push((path.clone(), token.line))
                        }
                        _ => {
                            return Err(format!(
                                "line {}: {w}! of something other than one literal",
                                token.line
                            ));
                        }
                    }
                }
                if w == "use" {
                    let mut k = i + 1;
                    use_tree(t, &mut k, &[], &mut s.uses)?;
                }
                s.idents.push((w.clone(), token.line));
                if colons(t, i + 1) && !(i >= 2 && colons(t, i - 2)) {
                    let mut path = vec![w.clone()];
                    let mut k = i + 1;
                    while colons(t, k) {
                        match ident(t, k + 2) {
                            Some(next) => path.push(next.to_owned()),
                            None => break,
                        }
                        k += 3;
                    }
                    s.paths.push((path, token.line));
                }
            }
            _ => {}
        }
        i += 1;
    }
    Ok(s)
}

/// The module files a test-only file declares, all test-only.
fn test_only_modules(t: &[Token]) -> Result<Vec<Module>, String> {
    let mut nesting = Nesting::default();
    let mut out = Vec::new();
    for i in 0..t.len() {
        nesting.step(t, i)?;
        if let (Some("mod"), Some(name), Some(';')) =
            (ident(t, i), ident(t, i + 1), punct(t, i + 2))
        {
            out.push(nesting.module(name, true, t[i].line)?);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------------------------
// The crate

/// Source files by repository-relative path.
trait Tree {
    fn read(&self, path: &Path) -> Option<String>;
    /// Every `.rs` file under `dir`.
    fn rust_files(&self, dir: &Path) -> Vec<PathBuf>;
}

struct Disk(PathBuf);

impl Tree for Disk {
    fn read(&self, path: &Path) -> Option<String> {
        std::fs::read_to_string(self.0.join(path)).ok()
    }

    fn rust_files(&self, dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut todo = vec![dir.to_path_buf()];
        while let Some(d) = todo.pop() {
            for entry in std::fs::read_dir(self.0.join(&d))
                .into_iter()
                .flatten()
                .flatten()
            {
                let rel = d.join(entry.file_name());
                if entry.file_type().is_ok_and(|f| f.is_dir()) {
                    todo.push(rel);
                } else if rel.extension().is_some_and(|e| e == "rs") {
                    out.push(rel);
                }
            }
        }
        out
    }
}

struct Memory(BTreeMap<PathBuf, String>);

impl Tree for Memory {
    fn read(&self, path: &Path) -> Option<String> {
        self.0.get(path).cloned()
    }

    fn rust_files(&self, dir: &Path) -> Vec<PathBuf> {
        self.0
            .keys()
            .filter(|p| p.starts_with(dir) && p.extension().is_some_and(|e| e == "rs"))
            .cloned()
            .collect()
    }
}

/// `path` with `.` and `..` resolved lexically.
fn normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

#[derive(Debug, Default, PartialEq)]
struct Inventory {
    /// Glyph -> its sources ("literal", "include_str:<path>", "border:<set>").
    glyphs: BTreeMap<String, BTreeSet<String>>,
    /// Clusters of whitespace or controls only, with their sources.
    not_glyphs: BTreeMap<String, BTreeSet<String>>,
    /// Where each was first seen, for messages.
    places: BTreeMap<String, String>,
}

impl Inventory {
    fn add(&mut self, text: &str, source: &str, place: &str) {
        for g in text.graphemes(true).filter(|g| !g.is_ascii()) {
            let list = if g.chars().all(|c| c.is_whitespace() || c.is_control()) {
                &mut self.not_glyphs
            } else {
                &mut self.glyphs
            };
            list.entry(g.to_owned())
                .or_default()
                .insert(source.to_owned());
            self.places
                .entry(g.to_owned())
                .or_insert_with(|| place.to_owned());
        }
    }
}

/// The border sets the production code references, by name, from its ratatui paths.
fn border_sets(
    refs: &[(Vec<String>, String)],
) -> Result<BTreeMap<String, border::Set<'static>>, String> {
    let mut sets = BTreeMap::new();
    for (path, place) in refs {
        let rest: Vec<&str> = path.iter().skip(1).map(String::as_str).collect();
        match rest.as_slice() {
            ["prelude", ..] | [.., "*"] => {
                return Err(format!("{place}: a glob or prelude import from ratatui"));
            }
            ["widgets", "BorderType", variant, ..] if *variant != "default" => {
                let set = BorderType::from_str(variant)
                    .map_err(|_| format!("{place}: unknown BorderType::{variant}"))?;
                sets.insert(variant.to_string(), set.to_border_set());
            }
            ["widgets", "Borders", ..]
            | ["widgets", "Block", "bordered", ..]
            | ["widgets", "BorderType", "default"]
            | ["border", ..] => {
                let default = BorderType::default();
                sets.insert(default.to_string(), default.to_border_set());
            }
            ["widgets", widget, ..] if !PLAIN_WIDGETS.contains(widget) => {
                return Err(format!(
                    "{place}: ratatui::widgets::{widget} may draw symbols of its own; extend the inventory"
                ));
            }
            ["symbols"]
            | ["symbols", "self"]
            | ["symbols", "border"]
            | ["symbols", "border", "self" | "Set"] => {}
            ["symbols", "border", name, ..] => {
                sets.insert(
                    name.to_string(),
                    named_set(name).ok_or_else(|| format!("{place}: unknown border::{name}"))?,
                );
            }
            ["symbols", ..] => {
                return Err(format!(
                    "{place}: ratatui::{} draws symbols; extend the inventory",
                    rest.join("::")
                ));
            }
            _ => {}
        }
    }
    Ok(sets)
}

fn named_set(name: &str) -> Option<border::Set<'static>> {
    Some(match name {
        "PLAIN" => border::PLAIN,
        "ROUNDED" => border::ROUNDED,
        "DOUBLE" => border::DOUBLE,
        "THICK" => border::THICK,
        "LIGHT_DOUBLE_DASHED" => border::LIGHT_DOUBLE_DASHED,
        "HEAVY_DOUBLE_DASHED" => border::HEAVY_DOUBLE_DASHED,
        "LIGHT_TRIPLE_DASHED" => border::LIGHT_TRIPLE_DASHED,
        "HEAVY_TRIPLE_DASHED" => border::HEAVY_TRIPLE_DASHED,
        "LIGHT_QUADRUPLE_DASHED" => border::LIGHT_QUADRUPLE_DASHED,
        "HEAVY_QUADRUPLE_DASHED" => border::HEAVY_QUADRUPLE_DASHED,
        "QUADRANT_OUTSIDE" => border::QUADRANT_OUTSIDE,
        "QUADRANT_INSIDE" => border::QUADRANT_INSIDE,
        "ONE_EIGHTH_WIDE" => border::ONE_EIGHTH_WIDE,
        "ONE_EIGHTH_TALL" => border::ONE_EIGHTH_TALL,
        "PROPORTIONAL_WIDE" => border::PROPORTIONAL_WIDE,
        "PROPORTIONAL_TALL" => border::PROPORTIONAL_TALL,
        "FULL" => border::FULL,
        "EMPTY" => border::EMPTY,
        _ => return None,
    })
}

/// The inventory of the crate at `krate` (repository-relative), walking its module tree from `src/lib.rs`.
fn inventory(tree: &dyn Tree, krate: &Path) -> Result<Inventory, String> {
    let src = krate.join("src");
    let mut inv = Inventory::default();
    let mut seen: BTreeMap<PathBuf, bool> = BTreeMap::new();
    let mut todo = VecDeque::from([(src.join("lib.rs"), false)]);
    let mut ratatui_refs = Vec::new();
    while let Some((file, test_only)) = todo.pop_front() {
        if seen.insert(file.clone(), test_only).is_some() {
            return Err(format!("{}: declared twice", file.display()));
        }
        let text = tree
            .read(&file)
            .ok_or_else(|| format!("{}: missing", file.display()))?;
        let at = |line: usize| format!("{}:{line}", file.display());
        let tokens = lex(&text).map_err(|e| format!("{}: {e}", file.display()))?;
        let scanned = if test_only {
            Scan {
                modules: test_only_modules(&tokens)
                    .map_err(|e| format!("{}: {e}", file.display()))?,
                ..Scan::default()
            }
        } else {
            scan(&tokens).map_err(|e| format!("{}: {e}", file.display()))?
        };
        for (literal, line) in &scanned.literals {
            inv.add(literal, "literal", &at(*line));
        }
        for (target, line) in &scanned.includes {
            let path = normal(&file.parent().unwrap_or(Path::new("")).join(target));
            let body = tree
                .read(&path)
                .ok_or_else(|| format!("{}: include_str! of a missing file", at(*line)))?;
            inv.add(
                &body,
                &format!("include_str:{}", path.display()),
                &at(*line),
            );
        }
        let aliases: BTreeMap<&str, &Vec<String>> = scanned
            .uses
            .iter()
            .map(|(p, bound, _)| (bound.as_str(), p))
            .collect();
        for (path, _, line) in &scanned.uses {
            if path.first().is_some_and(|p| p == "ratatui") {
                ratatui_refs.push((path.clone(), at(*line)));
            }
            if ["include_str", "include_bytes", "include"]
                .contains(&path.last().map_or("", String::as_str))
            {
                return Err(format!("{}: an imported include macro", at(*line)));
            }
        }
        for (path, line) in &scanned.paths {
            let expanded = match aliases.get(path[0].as_str()) {
                Some(full) if full.first().is_some_and(|p| p == "ratatui") => {
                    full.iter().chain(path.iter().skip(1)).cloned().collect()
                }
                _ => path.clone(),
            };
            if expanded.first().is_some_and(|p| p == "ratatui") {
                ratatui_refs.push((expanded, at(*line)));
            }
        }
        if let Some((_, line)) = scanned.idents.iter().find(|(w, _)| w == "merge_borders") {
            return Err(format!(
                "{}: merged borders draw junction glyphs; extend the inventory",
                at(*line)
            ));
        }
        let name = file.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let dir = if matches!(name, "lib.rs" | "mod.rs" | "main.rs") {
            file.parent().unwrap_or(Path::new("")).to_path_buf()
        } else {
            file.with_extension("")
        };
        for m in scanned.modules {
            let base = m.inline.iter().fold(dir.clone(), |d, n| d.join(n));
            let name = &m.name;
            let candidates: Vec<PathBuf> = [
                base.join(format!("{name}.rs")),
                base.join(name).join("mod.rs"),
            ]
            .into_iter()
            .filter(|p| tree.read(p).is_some())
            .collect();
            match candidates.as_slice() {
                [one] => todo.push_back((one.clone(), test_only || m.test_only)),
                _ => {
                    return Err(format!(
                        "{}: mod {name}: not exactly one of {name}.rs and {name}/mod.rs",
                        at(m.line)
                    ));
                }
            }
        }
    }
    let orphans: Vec<String> = tree
        .rust_files(&src)
        .into_iter()
        .filter(|p| !seen.contains_key(p))
        .map(|p| p.display().to_string())
        .collect();
    if !orphans.is_empty() {
        return Err(format!(
            "source files outside the module tree: {}",
            orphans.join(", ")
        ));
    }
    for (name, set) in border_sets(&ratatui_refs)? {
        let source = format!("border:{name}");
        for glyph in [
            set.top_left,
            set.top_right,
            set.bottom_left,
            set.bottom_right,
            set.vertical_left,
            set.vertical_right,
            set.horizontal_top,
            set.horizontal_bottom,
        ] {
            inv.add(glyph, &source, "ratatui");
        }
    }
    Ok(inv)
}

// ---------------------------------------------------------------------------------------------------------------
// The inventory file

fn code_points(g: &str) -> Vec<String> {
    g.chars().map(|c| format!("{:04X}", u32::from(c))).collect()
}

fn json<T: serde::Serialize + ?Sized>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

/// The list as JSON, one entry a line; built by hand so no map ordering of serde_json decides the text.
fn entries(list: &BTreeMap<String, BTreeSet<String>>) -> String {
    let lines: Vec<String> = list
        .iter()
        .map(|(g, sources)| {
            format!(
                "\n    {{\"glyph\": {}, \"code_points\": {}, \"sources\": {}}}",
                json(g),
                json(&code_points(g)),
                json(sources)
            )
        })
        .collect();
    format!(
        "[{}{}]",
        lines.join(","),
        if lines.is_empty() { "" } else { "\n  " }
    )
}

const DESCRIPTION: &str = "Every non-ASCII glyph of crates/hoh-client's production string and char literals, the files \
    they include_str!, and the ratatui border sets the TUI uses (CR-028 §4 rules 4 and 6). Generated by the test \
    named in generated_by, never hand-picked; clusters of whitespace or controls only are listed apart as not_glyphs. The width slice \
    checks each glyph against the measured tables.";

fn render(inv: &Inventory) -> String {
    format!(
        "{{\n  \"schema_version\": \"1.0\",\n  \"description\": {},\n  \"generated_by\": {},\n  \"glyphs\": {},\n  \"not_glyphs\": {}\n}}\n",
        json(DESCRIPTION),
        json(ME),
        entries(&inv.glyphs),
        entries(&inv.not_glyphs),
    )
}

/// The differences of a committed inventory file from what the code holds, one line each.
fn differences(inv: &Inventory, committed: &str) -> Vec<String> {
    let parsed: serde_json::Value = match serde_json::from_str(committed) {
        Ok(v) => v,
        Err(e) => return vec![format!("{INVENTORY} is not JSON: {e}")],
    };
    let mut out = Vec::new();
    for (key, list) in [("glyphs", &inv.glyphs), ("not_glyphs", &inv.not_glyphs)] {
        let mut file: BTreeMap<String, (serde_json::Value, serde_json::Value)> = BTreeMap::new();
        for e in parsed[key].as_array().into_iter().flatten() {
            let g = e["glyph"].as_str().unwrap_or_default().to_owned();
            if file
                .insert(g.clone(), (e["code_points"].clone(), e["sources"].clone()))
                .is_some()
            {
                out.push(format!("{key}: {g:?} is listed twice"));
            }
        }
        for (g, sources) in list {
            match file.get(g) {
                None => out.push(format!(
                    "{key}: {g:?} ({}) from {} is not in {INVENTORY}",
                    code_points(g).join(" "),
                    inv.places.get(g).map_or("?", String::as_str)
                )),
                Some((cps, srcs)) => {
                    if *cps != serde_json::json!(code_points(g))
                        || *srcs != serde_json::json!(sources)
                    {
                        out.push(format!(
                            "{key}: {g:?} is listed with other code points or sources"
                        ));
                    }
                }
            }
        }
        for g in file.keys().filter(|g| !list.contains_key(*g)) {
            out.push(format!(
                "{key}: {g:?} is in {INVENTORY} but the code no longer holds it"
            ));
        }
    }
    if out.is_empty() && committed != render(inv) {
        out.push(format!("{INVENTORY} is not in the generated form"));
    }
    out
}

fn repository() -> PathBuf {
    normal(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
}

#[test]
fn the_ui_glyph_inventory_is_every_non_ascii_glyph_of_the_production_code_and_its_border_sets() {
    let root = repository();
    let inv = inventory(&Disk(root.clone()), Path::new(CRATE)).unwrap();
    // The plain border set the dialogs draw (`Borders::ALL`) and the arrows of the interface are in it.
    for g in ["┌", "┐", "└", "┘", "─", "│"] {
        assert!(inv.glyphs[g].contains("border:Plain"), "{g}");
    }
    let committed = std::fs::read_to_string(root.join(INVENTORY)).unwrap_or_default();
    let problems = differences(&inv, &committed);
    if !problems.is_empty() {
        let fresh = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ui-glyphs.json");
        std::fs::write(&fresh, render(&inv)).unwrap();
        panic!(
            "the UI glyph inventory differs from the code:\n{}\nThe generated file is {}: review it, then copy it to {INVENTORY}.",
            problems.join("\n"),
            fresh.display()
        );
    }
}

fn memory(files: &[(&str, &str)]) -> Memory {
    Memory(
        files
            .iter()
            .map(|(p, s)| (PathBuf::from(p), (*s).to_owned()))
            .collect(),
    )
}

fn glyphs_of(files: &[(&str, &str)]) -> Result<Vec<String>, String> {
    inventory(&memory(files), Path::new("k")).map(|inv| inv.glyphs.into_keys().collect())
}

#[test]
fn literals_are_decoded_and_comments_are_not_literals() {
    let src = r####"
        // ① line comment
        /* ② block /* ③ nested */ still ④ */
        /// ⑤ doc comment
        const A: &str = "↑ \u{2193} \x41 tab\t";
        const B: &str = r#"→ "quoted" ←"#;
        const C: &[u8] = b"\xe2\x94\x80";
        const D: char = '│';
        const E: char = '\u{2026}';
        const F: &str = "line \
                         continued ·";
        const G: &str = r##"★ "# still inside"##;
        const H: u8 = b'\'';
        const I: &core::ffi::CStr = c"é";
    "####;
    assert_eq!(
        glyphs_of(&[("k/src/lib.rs", src)]).unwrap(),
        ["·", "é", "…", "←", "↑", "→", "↓", "─", "│", "★"].map(str::to_owned)
    );
}

#[test]
fn char_literals_are_told_from_lifetimes_and_labels() {
    let src = "fn f<'a>(x: &'a str) -> &'a str { 'outer: loop { break 'outer; } let _ = ['✓', '\\'', 'a']; x }";
    assert_eq!(glyphs_of(&[("k/src/lib.rs", src)]).unwrap(), ["✓"]);
}

#[test]
fn test_only_items_and_modules_are_excluded_and_production_modules_are_scanned() {
    let lib = r#"
        mod ui;
        #[cfg(test)]
        mod tests;
        #[cfg(test)]
        #[derive(Debug)]
        pub(crate) enum Key { Up = { let _ = "①"; 0 } }
        #[cfg(all(test, unix))]
        fn helper() -> &'static str { "②" }
        #[cfg(not(test))]
        const SHOWN: &str = "↑";
        #[cfg(any(test, debug_assertions))]
        const DEBUG: &str = "↓";
        fn pick(x: Option<u8>) -> &'static str {
            match x {
                #[cfg(not(test))]
                None => "→",
                #[cfg(test)]
                None => "③",
                #[cfg(test)]
                Some(0) => { "④" }
                Some(_) => "←",
            }
        }
        #[cfg(test)]
        mod inline { const X: &str = "⑤"; }
    "#;
    let files = [
        ("k/src/lib.rs", lib),
        ("k/src/ui.rs", "mod parts; pub const T: &str = \"·\";"),
        (
            "k/src/ui/parts.rs",
            "pub const P: &str = \"…\"; #[cfg(test)] mod tests;",
        ),
        (
            "k/src/ui/parts/tests.rs",
            "const Q: &str = \"⑥\"; mod deeper;",
        ),
        ("k/src/ui/parts/tests/deeper.rs", "const R: &str = \"⑦\";"),
        ("k/src/tests.rs", "const S: &str = \"⑧\";"),
    ];
    assert_eq!(
        glyphs_of(&files).unwrap(),
        ["·", "…", "←", "↑", "→", "↓"].map(str::to_owned)
    );
}

#[test]
fn a_test_only_item_is_skipped_to_the_end_its_kind_gives_it() {
    // const, static and let end at their semicolon however many blocks the initializer holds; fn, impl, struct,
    // enum and the like at their balanced body, or at the semicolon of a bodiless form. The production items between
    // and after them are scanned.
    let lib = r#"
        #[cfg(test)]
        pub const REVIEW_201: &str = if true { "ascii" } else { "🦄" };
        #[cfg(test)]
        static CHAIN: &str = if cfg!(unix) { "①" } else if cfg!(windows) { "②" } else { "③" };
        #[cfg(test)]
        const SUM: usize = { "④".len() } + { "⑤".len() };
        #[cfg(test)]
        const fn constant() -> &'static str { "⑥" }
        const BETWEEN: &str = "→";
        #[cfg(test)]
        struct Unit;
        const NEXT: &str = "←";
        #[cfg(test)]
        struct Pair(&'static str, u8);
        #[cfg(test)]
        struct Gen<const N: usize = { 1 }> { x: [u8; { "⑦".len() }] }
        #[cfg(test)]
        impl<T: Fn() -> u8> Wrap<T> where T: Copy { fn f() -> &'static str { "⑧" } }
        #[cfg(test)]
        type Alias = [u8; { "⑨".len() }];
        fn body() -> usize {
            #[cfg(test)]
            let picked = if true { "⑩" } else { "⑪" };
            #[cfg(test)]
            let Some(x) = Some("⑫") else { return { "⑬" }.len() };
            match x {
                #[cfg(test)]
                "" => if true { "⑭" } else { "⑮" },
                _ => "·".len(),
            }
        }
        const AFTER: &str = "↑";
    "#;
    assert_eq!(
        glyphs_of(&[("k/src/lib.rs", lib)]).unwrap(),
        ["·", "←", "↑", "→"].map(str::to_owned)
    );
    let refuse = |src: &str, why: &str| {
        let e = glyphs_of(&[("k/src/lib.rs", src)]).unwrap_err();
        assert!(e.contains(why), "{e}");
    };
    refuse("#[cfg(test)] const X: &str = \"①\"", "unterminated item");
    refuse(
        "fn f() { #[cfg(test)] let x = if true { 1 } else { 2 } }",
        "an item without its semicolon",
    );
}

#[test]
fn modules_declared_inside_an_inline_module_are_found_in_its_directory() {
    let lib =
        "pub mod input { pub mod guard; #[cfg(test)] mod tests; pub mod deep { pub mod x; } }";
    let files = [
        ("k/src/lib.rs", lib),
        ("k/src/input/guard.rs", "const G: &str = \"↑\";"),
        ("k/src/input/tests.rs", "const T: &str = \"①\";"),
        ("k/src/input/deep/x.rs", "const X: &str = \"↓\";"),
    ];
    assert_eq!(glyphs_of(&files).unwrap(), ["↑", "↓"]);
}

#[test]
fn what_the_scanner_cannot_classify_fails_instead_of_being_skipped() {
    let refuse = |files: &[(&str, &str)], why: &str| {
        let e = glyphs_of(files).unwrap_err();
        assert!(e.contains(why), "{e}");
    };
    refuse(
        &[("k/src/lib.rs", "struct S { #[cfg(test)] x: u8, y: u8 }")],
        "neither an item nor a match arm",
    );
    refuse(
        &[("k/src/lib.rs", "#[path = \"x.rs\"] mod y;")],
        "#[path] is refused",
    );
    refuse(
        &[("k/src/lib.rs", "const X: &str = include!(\"x\");")],
        "include! is refused",
    );
    refuse(
        &[(
            "k/src/lib.rs",
            "const X: &str = include_str!(concat!(\"a\", \"b\"));",
        )],
        "other than one literal",
    );
    refuse(
        &[("k/src/lib.rs", "fn f() { mod b; }")],
        "a module file declared inside a block",
    );
    refuse(
        &[("k/src/lib.rs", "const X: &[u8] = b\"\\xff\";")],
        "not UTF-8",
    );
    refuse(
        &[
            ("k/src/lib.rs", "const X: u8 = 0;"),
            ("k/src/stray.rs", "const Y: &str = \"↑\";"),
        ],
        "outside the module tree",
    );
    refuse(
        &[("k/src/lib.rs", "use ratatui::widgets::Tabs;")],
        "Tabs may draw symbols",
    );
    refuse(
        &[("k/src/lib.rs", "use ratatui::widgets::*;")],
        "glob or prelude",
    );
    refuse(
        &[("k/src/lib.rs", "use ratatui::symbols::scrollbar;")],
        "draws symbols",
    );
    refuse(
        &[(
            "k/src/lib.rs",
            "use ratatui::widgets::BorderType; const B: BorderType = BorderType::Wavy;",
        )],
        "unknown BorderType::Wavy",
    );
}

#[test]
fn border_sets_come_from_ratatui_by_the_name_the_code_uses() {
    let plain = glyphs_of(&[("k/src/lib.rs", "use ratatui::widgets::{Block, Borders}; fn b() -> Block<'static> { Block::new().borders(Borders::ALL) }")]).unwrap();
    assert_eq!(plain, ["─", "│", "┌", "┐", "└", "┘"]);
    let rounded = glyphs_of(&[("k/src/lib.rs", "use ratatui::widgets::{Block, BorderType}; fn b() -> Block<'static> { Block::new().border_type(BorderType::Rounded) }")]).unwrap();
    assert_eq!(rounded, ["─", "│", "╭", "╮", "╯", "╰"]);
    let double = glyphs_of(&[(
        "k/src/lib.rs",
        "use ratatui::symbols::border; fn s() -> border::Set<'static> { border::DOUBLE }",
    )])
    .unwrap();
    assert_eq!(double, ["═", "║", "╔", "╗", "╚", "╝"]);
    assert_eq!(
        glyphs_of(&[(
            "k/src/lib.rs",
            "use ratatui::widgets::Block; fn b() -> Block<'static> { Block::new() }"
        )])
        .unwrap(),
        Vec::<String>::new()
    );
}

#[test]
fn a_glyph_new_to_the_code_or_gone_from_it_is_a_difference_from_the_inventory() {
    let before = inventory(
        &memory(&[("k/src/lib.rs", "const A: &str = \"↑\u{2028}\";")]),
        Path::new("k"),
    )
    .unwrap();
    let file = render(&before);
    assert_eq!(differences(&before, &file), Vec::<String>::new());
    assert_eq!(before.not_glyphs.keys().collect::<Vec<_>>(), ["\u{2028}"]);
    let added = inventory(
        &memory(&[(
            "k/src/lib.rs",
            "const A: &str = \"↑\u{2028}\"; const B: char = '↓';",
        )]),
        Path::new("k"),
    )
    .unwrap();
    let problems = differences(&added, &file);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].contains("\"↓\" (2193) from k/src/lib.rs:1 is not in"),
        "{problems:?}"
    );
    let dropped = inventory(
        &memory(&[("k/src/lib.rs", "const A: &str = \"\u{2028}\";")]),
        Path::new("k"),
    )
    .unwrap();
    let problems = differences(&dropped, &file);
    assert_eq!(
        problems,
        [format!(
            "glyphs: \"↑\" is in {INVENTORY} but the code no longer holds it"
        )]
    );
}

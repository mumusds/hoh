//! DC-M4T02S3b / M4T02S3-300 item 5: the one-H source guard's file list is derived from the
//! getRun call chain (`commands::run_projection` and every persistence function it reaches),
//! never written by hand. Secondary defence only: the named-barrier test proves behaviour.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::persistence::query_sql::read_sql::{ReadSql, RouteSql};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Replace comment bytes and string/char literal contents with ASCII filler, keeping offsets,
/// so braces, calls and keywords are searched in code only. Comments become spaces, literal
/// contents `s` (strings) or `c` (chars); newlines stay.
pub(super) fn code_only(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = b.to_vec();
    let mut i = 0;
    let blank = |out: &mut Vec<u8>, from: usize, to: usize, fill: u8| {
        for byte in &mut out[from..to] {
            if *byte != b'\n' {
                *byte = fill;
            }
        }
    };
    while i < b.len() {
        let ident_before = i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        if b[i..].starts_with(b"//") {
            let end = src[i..].find('\n').map_or(b.len(), |n| i + n);
            blank(&mut out, i, end, b' ');
            i = end;
        } else if b[i..].starts_with(b"/*") {
            let end = src[i + 2..].find("*/").map_or(b.len(), |n| i + 2 + n + 2);
            blank(&mut out, i, end, b' ');
            i = end;
        } else if !ident_before && (b[i] == b'r' || (b[i] == b'b' && b.get(i + 1) == Some(&b'r'))) {
            let start = if b[i] == b'b' { i + 2 } else { i + 1 };
            let hashes = b[start..].iter().take_while(|c| **c == b'#').count();
            if b.get(start + hashes) == Some(&b'"') {
                let close = format!("\"{}", "#".repeat(hashes));
                let body = start + hashes + 1;
                let end = src[body..].find(&close).map_or(b.len(), |n| body + n);
                blank(&mut out, body, end, b's');
                i = end + close.len();
            } else {
                i += 1;
            }
        } else if b[i] == b'"' {
            let mut j = i + 1;
            while j < b.len() && b[j] != b'"' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            blank(&mut out, i + 1, j.min(b.len()), b's');
            i = j + 1;
        } else if b[i] == b'\'' {
            // A char literal ('x', '\n', '\u{..}'); a lifetime has no closing quote nearby.
            let end = if b.get(i + 1) == Some(&b'\\') {
                src.get(i + 3..)
                    .and_then(|rest| rest.find('\''))
                    .map(|n| i + 3 + n)
            } else {
                src[i + 1..]
                    .char_indices()
                    .nth(1)
                    .filter(|(_, c)| *c == '\'')
                    .map(|(n, _)| i + 1 + n)
            };
            match end {
                Some(end) => {
                    blank(&mut out, i + 1, end, b'c');
                    i = end + 1;
                }
                None => i += 1,
            }
        } else {
            i += 1;
        }
    }
    String::from_utf8(out).expect("ASCII filler keeps UTF-8")
}

fn block_end(code: &str, open: usize) -> usize {
    let mut depth = 0usize;
    for (at, byte) in code.as_bytes().iter().enumerate().skip(open) {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return at + 1;
                }
            }
            _ => {}
        }
    }
    code.len()
}

/// First words of items and statements in Rust; `#[cfg(test)]` before anything else annotates a
/// list element (match arm, enum variant, struct field, function parameter) which also ends at its
/// depth-0 comma or enclosing closing delimiter (LOW13-OOS-1).
const CFG_TEST_ITEM_STARTS: &[&str] = &[
    "pub",
    "fn",
    "mod",
    "impl",
    "const",
    "static",
    "struct",
    "enum",
    "union",
    "type",
    "use",
    "trait",
    "extern",
    "unsafe",
    "async",
    "let",
    "macro_rules",
];

/// The first word of `code` (already `code_only`) starting at `at`, after whitespace and any
/// stacked `#[...]` attributes.
fn first_word_after_attrs(code: &[u8], mut at: usize) -> &[u8] {
    loop {
        while code.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        if code.get(at) != Some(&b'#') || code.get(at + 1) != Some(&b'[') {
            break;
        }
        let mut depth = 0usize;
        while at < code.len() {
            match code[at] {
                b'[' => depth += 1,
                b']' => {
                    depth -= 1;
                    if depth == 0 {
                        at += 1;
                        break;
                    }
                }
                _ => {}
            }
            at += 1;
        }
    }
    let end = code[at..]
        .iter()
        .position(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
        .map_or(code.len(), |n| at + n);
    &code[at..end]
}

/// Where what a `cfg` attribute ending at `after` in `code` (already `code_only`) annotates ends: an item or statement
/// after its depth-0 `;` or block, a list element also after its depth-0 comma or before the delimiter that closes its
/// list. The one boundary rule of `without_test_items` and of G6's own filter (LOW13-OOS-1, PK3A-R-102).
fn annotated_end(code: &str, after: usize) -> usize {
    let bytes = code.as_bytes();
    let word = first_word_after_attrs(bytes, after);
    let element = !CFG_TEST_ITEM_STARTS
        .iter()
        .any(|item| item.as_bytes() == word);
    let mut nesting = 0usize;
    for (pos, byte) in bytes.iter().enumerate().skip(after) {
        match byte {
            b'(' | b'[' | b'{' => nesting += 1,
            // The enclosing list or block ends before any comma (a trailing parameter or field).
            b')' | b']' | b'}' if nesting == 0 => return pos,
            b')' | b']' | b'}' => {
                nesting -= 1;
                if *byte == b'}' && nesting == 0 {
                    return pos + 1;
                }
            }
            b';' if nesting == 0 => return pos + 1,
            b',' if element && nesting == 0 => return pos + 1,
            _ => {}
        }
    }
    bytes.len()
}

/// Blank every `#[cfg(test)]` item so test-only helpers never enter the chain.
pub(super) fn without_test_items(code: &str) -> String {
    let mut code = code.to_owned();
    while let Some(at) = code.find("#[cfg(test)]") {
        let end = annotated_end(&code, at + "#[cfg(test)]".len());
        // Keep byte offsets: every byte of the item becomes a space, newlines stay.
        let filler: String = code[at..end]
            .chars()
            .map(|c| {
                if c == '\n' {
                    "\n".to_owned()
                } else {
                    " ".repeat(c.len_utf8())
                }
            })
            .collect();
        code.replace_range(at..end, &filler);
    }
    code
}

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) -> R {
    // Test code is left out by the guards' one classifier (CR-058).
    out.extend(crate::source_tree::product_files(dir)?);
    Ok(())
}

type Fns = BTreeMap<String, Vec<Item>>;

/// One function item of a production persistence source file.
struct Item {
    /// Its module (`a/b`, an inline `mod m { .. }` included as `a/b/m`).
    module: String,
    file: String,
    owner: Option<String>,
    has_self: bool,
    /// Its parameter list (code only).
    params: String,
    code: String,
    raw: String,
    /// Where its `fn` keyword starts in its file's code (G6 reads its own gate there); 0 when it
    /// is no function of a source file.
    at: usize,
}

/// One `use` binding of a module: the name it binds (`None` for a glob, `_` for `as _`) and the
/// path it names, as written.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Bind {
    name: Option<String>,
    path: Vec<String>,
}

/// What one persistence module defines and imports (DC-CR046e amendment 2 (b)).
#[derive(Default)]
struct Module {
    binds: Vec<Bind>,
    /// Its constants and statics: the text when one is a `&str` whole string literal.
    consts: BTreeMap<String, Vec<Option<String>>>,
    /// The initializer of each constant and static (code only): a function it names is a value.
    inits: BTreeMap<String, Vec<(String, String)>>,
    types: BTreeSet<String>,
}

/// The parsed persistence sources: their functions and modules, and the crates hoh-core depends
/// on (a path that starts with one of them is outside persistence).
struct Tree {
    fns: Fns,
    /// The structs, enums and unions persistence defines (not its traits).
    concrete: BTreeSet<String>,
    /// Type aliases (`type X = ..`): a receiver of one may be any type's.
    aliases: BTreeSet<String>,
    mods: BTreeMap<String, Module>,
    crates: BTreeSet<String>,
}

/// What a name or path of persistence code resolves to.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Res {
    Fn(String, String),
    Const(String, String),
    Mod(String),
    Type(String),
    /// Outside persistence: std, another crate, another hoh-core module (none of which can run
    /// SQL: hoh-core uses rusqlite in persistence only, a check of the guard).
    Foreign,
}

/// The production persistence sources by path relative to `src/persistence` (DC-CR046e amendment 2:
/// the guard reads these, and mutated copies of them in its own negative cases).
type Sources = BTreeMap<PathBuf, String>;

fn sources(root: &Path) -> R<Sources> {
    let mut files = Vec::new();
    rs_files(root, &mut files)?;
    files
        .into_iter()
        .map(|path| {
            Ok((
                path.strip_prefix(root)?.to_path_buf(),
                std::fs::read_to_string(&path)?,
            ))
        })
        .collect()
}

fn join(module: &str, name: &str) -> String {
    if module.is_empty() {
        name.to_owned()
    } else {
        format!("{module}/{name}")
    }
}

/// The bindings of one `use` tree (the text between `use` and `;`): groups, `self`, `as` and globs.
fn use_tree(tree: &str) -> Vec<Bind> {
    let token = regex::Regex::new(r"[A-Za-z_]\w*|::|[{},*]").expect("token regex");
    let tokens: Vec<&str> = token.find_iter(tree).map(|t| t.as_str()).collect();
    let mut out = Vec::new();
    let mut at = 0;
    use_branch(&tokens, &mut at, &[], &mut out);
    out
}

fn use_branch(tokens: &[&str], at: &mut usize, prefix: &[String], out: &mut Vec<Bind>) {
    let mut path = prefix.to_vec();
    if tokens.get(*at) == Some(&"::") {
        *at += 1;
    }
    while let Some(token) = tokens.get(*at).copied() {
        *at += 1;
        match token {
            "{" => {
                while let Some(next) = tokens.get(*at).copied() {
                    if next == "}" {
                        *at += 1;
                        break;
                    }
                    if next == "," {
                        *at += 1;
                        continue;
                    }
                    use_branch(tokens, at, &path, out);
                }
                return;
            }
            "*" => {
                out.push(Bind { name: None, path });
                return;
            }
            "}" | "," => {
                *at -= 1;
                return;
            }
            segment if tokens.get(*at) == Some(&"::") => {
                *at += 1;
                path.push(segment.to_owned());
            }
            segment => {
                let name = if segment == "self" {
                    path.last().cloned()
                } else {
                    path.push(segment.to_owned());
                    Some(segment.to_owned())
                };
                let name = if tokens.get(*at) == Some(&"as") {
                    *at += 2;
                    tokens.get(*at - 1).map(|alias| (*alias).to_owned())
                } else {
                    name
                };
                out.push(Bind { name, path });
                return;
            }
        }
    }
}

/// The value of `code` (located in its raw twin `raw`) when it is exactly one string literal.
fn whole_literal(code: &str, raw: &str) -> Option<String> {
    let lead = code.len() - code.trim_start().len();
    let code = code.trim();
    let raw = raw.get(lead..lead + code.len())?;
    let hashes = code
        .strip_prefix('r')
        .map(|rest| rest.len() - rest.trim_start_matches('#').len());
    let open = hashes.map_or(0, |h| 1 + h);
    let close = format!("\"{}", "#".repeat(hashes.unwrap_or(0)));
    if code.get(open..=open) != Some("\"")
        || code.len() < open + 1 + close.len()
        || !code.ends_with(&close)
    {
        return None;
    }
    let body = &code[open + 1..code.len() - close.len()];
    if !body.bytes().all(|b| b == b's' || b == b'\n') {
        return None;
    }
    let text = &raw[open + 1..raw.len() - close.len()];
    Some(if hashes.is_some() {
        text.to_owned()
    } else {
        unescape(text)
    })
}

/// Where the item that continues at `from` in `code` ends: its `;` outside every bracket.
fn statement_end(code: &str, from: usize) -> usize {
    let mut depth = 0usize;
    for (at, byte) in code.bytes().enumerate().skip(from) {
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b';' if depth == 0 => return at,
            _ => {}
        }
    }
    code.len()
}

/// The crates hoh-core names in `[dependencies]`, with std, core and alloc.
fn crates() -> R<BTreeSet<String>> {
    let manifest =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))?;
    let mut out: BTreeSet<String> = ["std", "core", "alloc"].map(str::to_owned).into();
    let mut section = "";
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            section = line;
        } else if section == "[dependencies]"
            && let Some(name) = line.split(['=', '.', ' ']).next().filter(|n| !n.is_empty())
        {
            out.insert(name.replace('-', "_"));
        }
    }
    Ok(out)
}

/// Prelude and primitive type names: a path that starts with one is outside persistence.
const PRELUDE: &[&str] = &[
    "Box", "Default", "Err", "From", "Into", "Iterator", "None", "Ok", "Option", "Result", "Some",
    "String", "ToOwned", "ToString", "TryFrom", "TryInto", "Vec", "bool", "char", "f32", "f64",
    "i8", "i16", "i32", "i64", "i128", "isize", "str", "u8", "u16", "u32", "u64", "u128", "usize",
];

fn tree(src: &Sources) -> R<Tree> {
    let impl_re = regex::Regex::new(
        r"\bimpl\b(?:<[^{;]*?>)?\s+(?:[\w:<>, ']+?\s+for\s+)?([A-Z]\w*)[^{;]*\{|\btrait\s+([A-Z]\w*)[^{;]*\{",
    )?;
    let fn_re = regex::Regex::new(r"\bfn\s+([a-z_]\w*)\s*(?:<[^{;]*?>)?\s*\(")?;
    let use_re = regex::Regex::new(r"\buse\s+([^;]+);")?;
    let mod_re = regex::Regex::new(r"\bmod\s+([a-z_]\w*)\s*\{")?;
    let type_re = regex::Regex::new(r"\b(?:struct|enum|trait|type|union)\s+([A-Z]\w*)")?;
    let const_re = regex::Regex::new(r"\b(?:const|static)\s+(?:mut\s+)?([A-Z_][A-Z0-9_]*)\s*:")?;
    let mut fns: Fns = BTreeMap::new();
    let mut mods: BTreeMap<String, Module> = BTreeMap::new();
    for (path, raw) in src {
        let mut module: Vec<String> = path
            .with_extension("")
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        if module.last().is_some_and(|m| m == "mod") {
            module.pop();
        }
        let base = module.join("/");
        let file = path.to_string_lossy().into_owned();
        let code = without_test_items(&code_only(raw));
        let mut inline: Vec<(usize, usize, String)> = Vec::new();
        for found in mod_re.captures_iter(&code) {
            let whole = found.get(0).expect("match");
            let open = whole.end() - 1;
            let parent = inline
                .iter()
                .filter(|(from, to, _)| *from < whole.start() && whole.start() < *to)
                .max_by_key(|(from, _, _)| *from)
                .map_or_else(|| base.clone(), |(_, _, m)| m.clone());
            inline.push((open, block_end(&code, open), join(&parent, &found[1])));
        }
        let module_at = |at: usize| {
            inline
                .iter()
                .filter(|(from, to, _)| *from < at && at < *to)
                .max_by_key(|(from, _, _)| *from)
                .map_or_else(|| base.clone(), |(_, _, m)| m.clone())
        };
        mods.entry(base.clone()).or_default();
        for (_, _, m) in &inline {
            mods.entry(m.clone()).or_default();
        }
        for found in use_re.captures_iter(&code) {
            let at = found.get(0).expect("match").start();
            mods.entry(module_at(at))
                .or_default()
                .binds
                .extend(use_tree(&found[1]));
        }
        for found in type_re.captures_iter(&code) {
            let at = found.get(0).expect("match").start();
            mods.entry(module_at(at))
                .or_default()
                .types
                .insert(found[1].to_owned());
        }
        for found in const_re.captures_iter(&code) {
            let whole = found.get(0).expect("match");
            let rest = &code[whole.end()..];
            let text = rest.find('=').and_then(|eq| {
                let ty = rest[..eq].trim();
                let from = whole.end() + eq + 1;
                let semi = from + code[from..].find(';')?;
                matches!(ty, "&str" | "&'static str")
                    .then(|| whole_literal(&code[from..semi], &raw[from..semi]))
                    .flatten()
            });
            let init = rest.find('=').map_or((String::new(), String::new()), |eq| {
                let from = whole.end() + eq + 1;
                let end = statement_end(&code, from);
                (code[from..end].to_owned(), raw[from..end].to_owned())
            });
            let here = mods.entry(module_at(whole.start())).or_default();
            here.consts
                .entry(found[1].to_owned())
                .or_default()
                .push(text);
            here.inits
                .entry(found[1].to_owned())
                .or_default()
                .push(init);
        }
        let impls: Vec<(usize, usize, String)> = impl_re
            .captures_iter(&code)
            .map(|c| {
                let open = c.get(0).expect("match").end() - 1;
                let owner = c.get(1).or_else(|| c.get(2)).expect("owner");
                (open, block_end(&code, open), owner.as_str().to_owned())
            })
            .collect();
        for found in fn_re.captures_iter(&code) {
            let whole = found.get(0).expect("match");
            // Close the parameter list, then the body opens at the first `{` before any `;`.
            let mut depth = 1usize;
            let mut at = whole.end();
            let bytes = code.as_bytes();
            while at < bytes.len() && depth > 0 {
                match bytes[at] {
                    b'(' | b'[' => depth += 1,
                    b')' | b']' => depth -= 1,
                    _ => {}
                }
                at += 1;
            }
            let rest = &code[at..];
            let (Some(open), semi) = (rest.find('{'), rest.find(';')) else {
                continue;
            };
            if semi.is_some_and(|s| s < open) {
                continue;
            }
            let open = at + open;
            let end = block_end(&code, open);
            let params = code[whole.end()..at].trim_start();
            let has_self = ["self", "&self", "&mut self", "mut self", "&'"]
                .iter()
                .any(|p| params.starts_with(p))
                && params
                    .split([',', ')'])
                    .next()
                    .is_some_and(|p| p.contains("self"));
            let owner = impls
                .iter()
                .filter(|(from, to, _)| *from < whole.start() && whole.start() < *to)
                .max_by_key(|(from, _, _)| *from)
                .map(|(_, _, t)| t.clone());
            fns.entry(found[1].to_owned()).or_default().push(Item {
                module: module_at(whole.start()),
                file: file.clone(),
                owner,
                has_self,
                params: params.to_owned(),
                code: code[open..end].to_owned(),
                raw: raw[open..end].to_owned(),
                at: whole.start(),
            });
        }
    }
    let alias_re = regex::Regex::new(r"\btype\s+([A-Z]\w*)\s*(?:<[^=;]*>)?\s*=")?;
    let aliases = src
        .values()
        .flat_map(|raw| {
            alias_re
                .captures_iter(&without_test_items(&code_only(raw)))
                .map(|c| c[1].to_owned())
                .collect::<Vec<_>>()
        })
        .collect();
    let concrete_re = regex::Regex::new(r"\b(?:struct|enum|union)\s+([A-Z]\w*)")?;
    let concrete = src
        .values()
        .flat_map(|raw| {
            concrete_re
                .captures_iter(&without_test_items(&code_only(raw)))
                .map(|c| c[1].to_owned())
                .collect::<Vec<_>>()
        })
        .collect();
    Ok(Tree {
        fns,
        concrete,
        aliases,
        mods,
        crates: crates()?,
    })
}

type Key = (String, String, Option<String>);

/// What an SQL helper's statement argument is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arg {
    /// A `StmtId`: each call passes `StmtId::<registered statement>`.
    StmtId,
    /// SQL text: each call passes a whole literal or a constant, as any SQL-executing call does.
    Text,
    /// ADR-044 D2: a `ReadSql` (Plain): each call passes the path `ReadSql::<variant>`; its text is `sql()`.
    ReadSql,
    /// ADR-044 D2: a `RouteSql` (Registered): each call passes the path `RouteSql::<variant>`; its text is the
    /// REGISTER text of its `id()`.
    RouteSql,
}

/// The SQL helpers of persistence (reviewed, DC-CR046e amendment 2 (a)): (module, function, its
/// owner, the argument that names the statement with `self` not counted, what that argument is,
/// and the argument texts the helper's own SQL-executing and helper calls run it by). Every call of
/// one is checked at that argument; inside one, only a call by one of those argument texts is not
/// compared (any other SQL argument is checked as everywhere); a function that runs a parameter's
/// SQL and is not here fails at its own call.
const SQL_HELPERS: &[Helper] = &[
    Helper(
        "read_handle",
        "statement",
        Some("GetRunTx"),
        0,
        Arg::ReadSql,
        &["sql"],
    ),
    Helper(
        "read_handle",
        "registered",
        Some("RouteTx"),
        0,
        Arg::RouteSql,
        &["sql"],
    ),
    Helper("query_sql", "stmt", None, 1, Arg::StmtId, &["path.sql"]),
    Helper(
        "pages",
        "registered_row",
        Some("QueryStats"),
        1,
        Arg::StmtId,
        &["id", "params"],
    ),
    Helper(
        "pages",
        "registered_row_optional",
        Some("QueryStats"),
        1,
        Arg::StmtId,
        &["id", "params"],
    ),
    Helper("trace", "rows", None, 1, Arg::ReadSql, &["sql"]),
    Helper(
        "activity_projection",
        "latest_marks",
        None,
        1,
        Arg::ReadSql,
        &["sql"],
    ),
    Helper("results", "ids", None, 1, Arg::ReadSql, &["sql"]),
    // ADR-044 D7 item 1 (CR-053 §3.1, S1): the read handles' two preparations, entered through `Reads::statement`
    // and `RouteReads::registered` of Connection, Transaction, GetRunTx and RouteTx, each passing on its
    // own statement argument; `QueryStats::read_row*` pass theirs to `registered`.
    Helper(
        "read_handle",
        "statement",
        Some("Connection"),
        0,
        Arg::ReadSql,
        &["sql"],
    ),
    Helper(
        "read_handle",
        "statement",
        Some("Transaction"),
        0,
        Arg::ReadSql,
        &["sql"],
    ),
    Helper(
        "read_handle",
        "registered",
        Some("Connection"),
        0,
        Arg::RouteSql,
        &["sql"],
    ),
    Helper(
        "read_handle",
        "registered",
        Some("Transaction"),
        0,
        Arg::RouteSql,
        &["sql"],
    ),
    Helper(
        "read_handle",
        "prepare_read",
        None,
        1,
        Arg::ReadSql,
        &["sql.sql()"],
    ),
    Helper(
        "read_handle",
        "prepare_route",
        None,
        1,
        Arg::RouteSql,
        &["sql.id()"],
    ),
    Helper(
        "pages",
        "read_row",
        Some("QueryStats"),
        1,
        Arg::RouteSql,
        &["sql", "params"],
    ),
    Helper(
        "pages",
        "read_row_optional",
        Some("QueryStats"),
        1,
        Arg::RouteSql,
        &["sql", "params"],
    ),
];

/// One row of [`SQL_HELPERS`].
struct Helper(
    &'static str,
    &'static str,
    Option<&'static str>,
    usize,
    Arg,
    &'static [&'static str],
);

/// The SQL helper `key` is: the argument that names its statement, what it is, and the text its
/// own calls run it by.
fn sql_helper((module, name, owner): &Key) -> Option<(usize, Arg, &'static [&'static str])> {
    SQL_HELPERS
        .iter()
        .find(|Helper(m, f, o, ..)| m == module && f == name && o.map(str::to_owned) == *owner)
        .map(|Helper(_, _, _, at, arg, own)| (*at, *arg, *own))
}

/// rusqlite methods that take SQL text as their first argument always, sometimes (a Connection's
/// `query_row` or `execute`; a Statement's take parameters), or never (a Statement's).
fn sql_method(name: &str) -> Option<bool> {
    match name {
        "prepare" | "prepare_cached" | "prepare_with_flags" | "execute_batch" => Some(true),
        "query_row" | "query_one" | "query_row_and_then" | "execute" => Some(false),
        _ => None,
    }
}

/// rusqlite methods that read without an SQL text the lists could name.
const TEXTLESS_READS: &[&str] = &[
    "pragma",
    "pragma_query",
    "pragma_query_value",
    "pragma_update",
    "pragma_update_and_check",
    "blob_open",
    "table_exists",
    "column_exists",
    "column_metadata",
];

const KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "continue", "else", "enum", "fn", "for", "if", "impl", "in",
    "let", "loop", "match", "mod", "move", "mut", "ref", "return", "static", "struct", "trait",
    "type", "unsafe", "use", "where", "while", "dyn", "const", "pub", "crate", "super", "self",
    "Self",
];

/// What one function of getRun's chain reaches: its callees (over-approximated) and the SQL texts
/// it runs, and every call it cannot judge (fail closed).
#[derive(Default)]
struct Reach {
    /// The caller it was first reached from (`None` for the start).
    via: Option<Key>,
    callees: BTreeSet<Key>,
    texts: Vec<(String, String)>,
    wrong: Vec<String>,
}

/// Whether a first argument is a Statement call's parameters, as a whole: an array `[..]`, a tuple
/// `(.., ..)` or `()`, `params![..]`, `named_params!{..}` or `params_from_iter(..)` (with an optional
/// `&` and `rusqlite::`). A parenthesized expression such as `(A + B)` or `[..].concat()` is not one.
fn params_form(arg: &str) -> bool {
    let arg = arg.trim().trim_start_matches('&').trim();
    let arg = arg.strip_prefix("rusqlite").map_or(arg, |rest| {
        rest.trim_start()
            .strip_prefix("::")
            .unwrap_or(rest)
            .trim_start()
    });
    let (group, tuple) = if let Some(rest) = ["params", "named_params"].iter().find_map(|m| {
        arg.strip_prefix(m)
            .and_then(|r| r.trim_start().strip_prefix('!'))
    }) {
        (rest.trim_start(), false)
    } else if let Some(rest) = arg.strip_prefix("params_from_iter") {
        (rest.trim_start(), false)
    } else {
        (arg, arg.starts_with('('))
    };
    if !group.starts_with(['[', '(', '{']) {
        return false;
    }
    let args = arguments(group, 0);
    let closes_at_end = {
        let mut depth = 0usize;
        let mut end = None;
        for (at, byte) in group.bytes().enumerate() {
            match byte {
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(at);
                        break;
                    }
                }
                _ => {}
            }
        }
        end == Some(group.len() - 1)
    };
    closes_at_end
        && (!tuple || args.len() != 1 || group[..group.len() - 1].trim_end().ends_with(','))
}

/// The arguments of the call whose `(` is at `open` in `code`: (start, end) of each, top level.
fn arguments(code: &str, open: usize) -> Vec<(usize, usize)> {
    let bytes = code.as_bytes();
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut from = open + 1;
    for (at, byte) in bytes.iter().enumerate().skip(open) {
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    if !code[from..at].trim().is_empty() {
                        out.push((from, at));
                    }
                    return out;
                }
            }
            b',' if depth == 1 => {
                out.push((from, at));
                from = at + 1;
            }
            _ => {}
        }
    }
    out
}

/// The names `item` binds itself (over-collected): its parameters, `let`, `if let`, `while let`
/// and `for` patterns, closure parameters and match-arm patterns. A use of one is the local's, not
/// a function's of the same name.
fn locals(item: &Item) -> BTreeSet<String> {
    let ident = regex::Regex::new(r"[a-z_]\w*").expect("ident regex");
    let binding = regex::Regex::new(r"\b(?:let|for)\s+([^=;]*?)(?:=|;|\bin\b)").expect("let regex");
    let closure = regex::Regex::new(r"\|([^|]*)\|").expect("closure regex");
    let code = item.code.as_str();
    let mut patterns: Vec<&str> = vec![item.params.as_str()];
    patterns.extend(
        binding
            .captures_iter(code)
            .filter_map(|c| c.get(1))
            .map(|m| m.as_str()),
    );
    patterns.extend(
        closure
            .captures_iter(code)
            .filter_map(|c| c.get(1))
            .map(|m| m.as_str()),
    );
    let bytes = code.as_bytes();
    for (arrow, _) in code.match_indices("=>") {
        let mut depth = 0usize;
        let mut from = arrow;
        while from > 0 {
            match bytes[from - 1] {
                b')' | b']' => depth += 1,
                b'(' | b'[' if depth > 0 => depth -= 1,
                b'{' | b'}' | b';' | b'(' | b'[' => break,
                b',' if depth == 0 => break,
                _ => {}
            }
            from -= 1;
        }
        patterns.push(&code[from..arrow]);
    }
    patterns
        .iter()
        .flat_map(|p| ident.find_iter(p).map(|m| m.as_str().to_owned()))
        .collect()
}

/// The type each parameter of `params` names (its last path segment), `None` for a generic, a
/// `dyn` or an `impl` type.
fn param_types(params: &str) -> BTreeMap<String, Option<String>> {
    let mut out = BTreeMap::new();
    let mut depth = 0i32;
    let mut from = 0;
    let mut parts = Vec::new();
    let inner = params.trim();
    let inner = inner.strip_suffix(')').unwrap_or(inner);
    for (at, c) in inner.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&inner[from..at]);
                from = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&inner[from..]);
    for part in parts {
        let Some((name, ty)) = part.split_once(':').filter(|(_, ty)| !ty.starts_with(':')) else {
            continue;
        };
        let name = name.trim().trim_start_matches("mut ").trim();
        let mut ty = ty.trim();
        loop {
            let next = ty
                .trim_start_matches('&')
                .trim_start()
                .trim_start_matches("mut ")
                .trim_start();
            let next = if next.starts_with('\'') {
                next.split_once(' ')
                    .map_or("", |(_, rest)| rest)
                    .trim_start()
            } else {
                next
            };
            if next == ty {
                break;
            }
            ty = next;
        }
        let base = ty.split('<').next().unwrap_or_default().trim();
        let last = base.rsplit("::").next().unwrap_or_default().trim();
        let generic = ty.starts_with("dyn ") || ty.starts_with("impl ") || last.len() <= 1;
        out.insert(name.to_owned(), (!generic).then(|| last.to_owned()));
    }
    out
}

impl Tree {
    /// What `name` is in `module`: its items, its `use` bindings, else its globs' names.
    fn name(&self, module: &str, name: &str, depth: usize) -> BTreeSet<Res> {
        let mut out = BTreeSet::new();
        if depth > 32 {
            return out;
        }
        if self.fns.get(name).is_some_and(|items| {
            items
                .iter()
                .any(|i| i.module == module && i.owner.is_none())
        }) {
            out.insert(Res::Fn(module.to_owned(), name.to_owned()));
        }
        let here = self.mods.get(module);
        if let Some(here) = here {
            if here.consts.contains_key(name) {
                out.insert(Res::Const(module.to_owned(), name.to_owned()));
            }
            if here.types.contains(name) {
                out.insert(Res::Type(name.to_owned()));
            }
        }
        let child = join(module, name);
        if self.mods.contains_key(&child) {
            out.insert(Res::Mod(child));
        }
        let binds = here.map_or(&[][..], |m| m.binds.as_slice());
        for bind in binds.iter().filter(|b| b.name.as_deref() == Some(name)) {
            let path: Vec<&str> = bind.path.iter().map(String::as_str).collect();
            out.extend(self.path(module, &path, depth + 1));
        }
        if out.is_empty() {
            for bind in binds.iter().filter(|b| b.name.is_none()) {
                let path: Vec<&str> = bind.path.iter().map(String::as_str).collect();
                for found in self.path(module, &path, depth + 1) {
                    match found {
                        Res::Mod(target) => out.extend(self.name(&target, name, depth + 1)),
                        Res::Foreign => {
                            out.insert(Res::Foreign);
                        }
                        _ => {}
                    }
                }
            }
        }
        out
    }

    /// What path `segs` names, written in `from`.
    fn path(&self, from: &str, segs: &[&str], depth: usize) -> BTreeSet<Res> {
        let foreign = || BTreeSet::from([Res::Foreign]);
        let Some((first, rest)) = segs.split_first() else {
            return BTreeSet::new();
        };
        if depth > 32 {
            return BTreeSet::new();
        }
        let here: Vec<&str> = if from.is_empty() {
            vec![]
        } else {
            from.split('/').collect()
        };
        match *first {
            "crate" if rest.first() == Some(&"persistence") => self.walk("", &rest[1..], depth),
            "crate" => foreign(),
            "super" => {
                let ups = segs.iter().take_while(|s| **s == "super").count();
                if ups <= here.len() {
                    self.walk(&here[..here.len() - ups].join("/"), &segs[ups..], depth)
                } else if ups == here.len() + 1 && segs.get(ups) == Some(&"persistence") {
                    self.walk("", &segs[ups + 1..], depth)
                } else {
                    foreign()
                }
            }
            "self" => self.walk(from, rest, depth),
            first => {
                let found = self.name(from, first, depth + 1);
                if found.is_empty() {
                    return if self.crates.contains(first) || PRELUDE.contains(&first) {
                        foreign()
                    } else {
                        BTreeSet::new()
                    };
                }
                let mut out = BTreeSet::new();
                for item in found {
                    match item {
                        Res::Mod(module) => out.extend(self.walk(&module, rest, depth + 1)),
                        Res::Foreign => {
                            out.insert(Res::Foreign);
                        }
                        // An associated item or a variant.
                        Res::Type(t) => {
                            out.insert(Res::Type(t));
                        }
                        other if rest.is_empty() => {
                            out.insert(other);
                        }
                        _ => {}
                    }
                }
                out
            }
        }
    }

    fn walk(&self, module: &str, rest: &[&str], depth: usize) -> BTreeSet<Res> {
        let Some((first, tail)) = rest.split_first() else {
            return BTreeSet::from([Res::Mod(module.to_owned())]);
        };
        let found = self.name(module, first, depth + 1);
        if tail.is_empty() {
            return found;
        }
        let mut out = BTreeSet::new();
        for item in found {
            match item {
                Res::Mod(m) => out.extend(self.walk(&m, tail, depth + 1)),
                Res::Foreign => {
                    out.insert(Res::Foreign);
                }
                Res::Type(t) => {
                    out.insert(Res::Type(t));
                }
                _ => {}
            }
        }
        out
    }

    /// Whether a receiver of type `t` calls only `t`'s own methods: a persistence type that derefs to
    /// nothing, or a rusqlite or std type that derefs to no persistence type. A smart pointer, an
    /// alias or an unknown type may reach any type's: every owner's methods are taken.
    fn exact_receiver(&self, t: &str) -> bool {
        const FOREIGN: &[&str] = &[
            "Connection",
            "Transaction",
            "Statement",
            "CachedStatement",
            "Savepoint",
            "Row",
            "Rows",
            "str",
            "String",
            "Path",
            "PathBuf",
            "Value",
        ];
        let derefs = self
            .fns
            .get("deref")
            .into_iter()
            .flatten()
            .any(|i| i.owner.as_deref() == Some(t));
        let persistence = self.mods.values().any(|m| m.types.contains(t));
        !self.aliases.contains(t) && !derefs && (persistence || FOREIGN.contains(&t))
    }

    /// The functions named `name` that a `Type::name` path reaches: the type's own, every owner's
    /// when the type is not one persistence or a crate defines (a generic parameter).
    fn owned(&self, item: &Item, segs: &[&str], name: &str) -> BTreeSet<Key> {
        let last = segs.last().copied().unwrap_or_default();
        let owner = if last == "Self" {
            item.owner.clone()
        } else {
            let found = if segs.len() == 1 {
                self.name(&item.module, last, 0)
            } else {
                self.path(&item.module, segs, 0)
            };
            if let Some(t) = found.iter().find_map(|r| match r {
                Res::Type(t) => Some(t.clone()),
                _ => None,
            }) {
                Some(t)
            } else if found.contains(&Res::Foreign) || PRELUDE.contains(&last) {
                return BTreeSet::new();
            } else {
                None
            }
        };
        self.fns
            .get(name)
            .into_iter()
            .flatten()
            .filter(|i| i.owner.is_some() && (owner.is_none() || i.owner == owner))
            .map(|i| (i.module.clone(), name.to_owned(), i.owner.clone()))
            .collect()
    }

    /// The SQL text an SQL argument names, or why it cannot be compared.
    fn sql_argument(
        &self,
        module: &str,
        code: &str,
        raw: &str,
    ) -> Result<(String, String), String> {
        let lead = code.len() - code.trim_start().len();
        let (mut code, mut raw) = (code.trim(), &raw[lead..lead + code.trim().len()]);
        while let Some(rest) = code.strip_prefix('&') {
            let cut = code.len() - rest.trim_start().len();
            (code, raw) = (&code[cut..], &raw[cut..]);
        }
        if let Some(text) = whole_literal(code, raw) {
            return Ok(("literal".to_owned(), text));
        }
        let shown = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        let constant = regex::Regex::new(r"^((?:[A-Za-z_]\w*\s*::\s*)*)([A-Z_][A-Z0-9_]*)$")
            .expect("constant regex");
        if let Some(found) = constant.captures(code) {
            let mut segs: Vec<&str> = found[1]
                .split("::")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            let res = if segs.is_empty() {
                self.name(module, &found[2], 0)
            } else {
                segs.push(&found[2]);
                self.path(module, &segs, 0)
            };
            // Every constant of that name it can be (one in a function body included): one text.
            let texts: Vec<&Option<String>> = res
                .iter()
                .filter_map(|r| match r {
                    Res::Const(m, n) => self.mods.get(m)?.consts.get(n),
                    _ => None,
                })
                .flatten()
                .collect();
            let distinct: BTreeSet<&Option<String>> = texts.iter().copied().collect();
            if let [Some(text)] = distinct.into_iter().collect::<Vec<_>>()[..] {
                return Ok((format!("constant {}", &found[2]), text.clone()));
            }
            return Err(format!(
                "the constant `{shown}` is not one &str whole-literal SQL constant"
            ));
        }
        Err(format!(
            "the SQL argument `{shown}` is not a constant, StmtId or whole string literal"
        ))
    }

    /// What function `item` reaches (DC-CR046e amendment 2 (a)): every call and function value
    /// (method calls to every persistence method of that name), and the SQL argument of every
    /// SQL-executing call, which must be a whole literal, a constant or a registered `StmtId`.
    fn reach(&self, item: &Item, name: &str) -> Reach {
        self.reach_in(item, name, 0)
    }

    /// [`Tree::reach`], `depth` constant initializers deep.
    fn reach_in(&self, item: &Item, name: &str, depth: usize) -> Reach {
        let token =
            regex::Regex::new(r"((?:[A-Za-z_]\w*\s*::\s*)*)([A-Za-z_]\w*)").expect("token regex");
        let turbofish = regex::Regex::new(r"^\s*::\s*<[^()]*?>").expect("turbofish regex");
        let stmt_id = regex::Regex::new(r"^(?:[A-Za-z_]\w*\s*::\s*)*StmtId\s*::\s*([A-Z]\w*)$")
            .expect("stmt regex");
        let own = sql_helper(&(item.module.clone(), name.to_owned(), item.owner.clone()))
            .map(|(_, _, own)| own);
        let check = |out: &mut Reach, targets: &BTreeSet<Key>, args: &[(usize, usize)]| {
            for target in targets {
                let Some((at, kind, _)) = sql_helper(target) else {
                    continue;
                };
                let callee = &target.1;
                let arg = args.get(at).map(|(from, to)| item.code[*from..*to].trim());
                if arg.is_some_and(|a| {
                    own.is_some_and(|own| own.contains(&a.trim_start_matches('&').trim()))
                }) {
                    // The helper's own statement argument, passed on.
                    continue;
                }
                if matches!(kind, Arg::ReadSql | Arg::RouteSql) {
                    match args.get(at) {
                        Some((from, to)) => match variant_text(kind, &item.code[*from..*to]) {
                            Ok(text) => out.texts.push(text),
                            Err(why) => out.wrong.push(format!("`{callee}(`: {why}")),
                        },
                        None => out.wrong.push(format!("`{callee}(` without argument {at}")),
                    }
                    continue;
                }
                if kind == Arg::Text {
                    match args.get(at) {
                        Some((from, to)) => match self.sql_argument(
                            &item.module,
                            &item.code[*from..*to],
                            &item.raw[*from..*to],
                        ) {
                            Ok(text) => out.texts.push(text),
                            Err(why) => out.wrong.push(format!("`{callee}(`: {why}")),
                        },
                        None => out.wrong.push(format!("`{callee}(` without argument {at}")),
                    }
                    continue;
                }
                let arg = args.get(at).map(|(from, to)| item.code[*from..*to].trim());
                match arg.and_then(|a| stmt_id.captures(a)) {
                    Some(id) => match registered_sql(&id[1]) {
                        Some(sql) => out
                            .texts
                            .push((format!("StmtId::{}", &id[1]), sql.trim().to_owned())),
                        None => out
                            .wrong
                            .push(format!("`{callee}(`: StmtId::{} is not registered", &id[1])),
                    },
                    None => out.wrong.push(format!(
                        "`{callee}(`: argument {at} `{}` is not a StmtId::<registered statement>",
                        arg.unwrap_or_default()
                    )),
                }
            }
        };
        let code = item.code.as_str();
        let through = regex::Regex::new(r"[)\]]\s*\(").expect("expression call regex");
        let mut out = Reach::default();
        for found in through.find_iter(code) {
            // A closure literal called in place, `(|| { .. })()`: its body is this function's text.
            let close = found.start();
            let bytes = code.as_bytes();
            let mut depth = 0usize;
            let mut open = None;
            for at in (0..=close).rev() {
                match bytes[at] {
                    b')' | b']' | b'}' => depth += 1,
                    b'(' | b'[' | b'{' => {
                        depth -= 1;
                        if depth == 0 {
                            open = Some(at);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let inline = bytes[close] == b')'
                && open.is_some_and(|open| {
                    let inner = code[open + 1..close].trim_start();
                    inner.starts_with('|') || inner.starts_with("move ")
                });
            if inline {
                continue;
            }
            out.wrong.push(format!(
                "a call through an expression value (`{}`) cannot be followed",
                code[found.start().saturating_sub(24)..found.end()].trim()
            ));
        }
        let local = locals(item);
        let types = param_types(&item.params);
        for found in token.captures_iter(code) {
            let whole = found.get(0).expect("match");
            let name = &found[2];
            let segs: Vec<&str> = found[1]
                .split("::")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            let before = code[..whole.start()].trim_end();
            let previous = before
                .rsplit(|c: char| !(c.is_alphanumeric() || c == '_'))
                .next()
                .unwrap_or_default();
            if before.ends_with('\'')
                || (segs.is_empty() && KEYWORDS.contains(&name))
                || (before.ends_with(previous)
                    && !previous.is_empty()
                    && [
                        "fn", "let", "mut", "ref", "struct", "enum", "mod", "type", "const",
                        "static", "trait",
                    ]
                    .contains(&previous))
            {
                continue;
            }
            let mut after = whole.end();
            if let Some(fish) = turbofish.find(&code[after..]) {
                after += fish.end();
            }
            let next = code[after..].trim_start();
            let open = code.len() - next.len();
            let method = segs.is_empty() && before.ends_with('.');
            if next.starts_with('!') {
                continue;
            }
            if !next.starts_with('(')
                && !method
                && depth < 4
                && name.len() > 1
                && name
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            {
                // A constant or static: the functions its initializer names are values here
                // (a table of function pointers, a lazily built static).
                let found = if segs.is_empty() {
                    self.name(&item.module, name, 0)
                } else {
                    let mut path = segs.clone();
                    path.push(name);
                    self.path(&item.module, &path, 0)
                };
                for res in found {
                    let Res::Const(module, constant) = res else {
                        continue;
                    };
                    let inits = self
                        .mods
                        .get(&module)
                        .and_then(|m| m.inits.get(&constant))
                        .cloned()
                        .unwrap_or_default();
                    for (code, raw) in inits {
                        let pseudo = Item {
                            module: module.clone(),
                            file: item.file.clone(),
                            owner: None,
                            has_self: false,
                            params: String::new(),
                            code,
                            raw,
                            at: 0,
                        };
                        let found = self.reach_in(&pseudo, "", depth + 1);
                        out.callees.extend(found.callees);
                        out.texts.extend(found.texts);
                        out.wrong.extend(found.wrong);
                    }
                }
                continue;
            }
            if segs.is_empty() && before.ends_with("::") {
                // A path the token regex cuts at `>::`: a turbofish type `X::<..>::f` (X's
                // functions), or a qualified `<T as Trait>::f` / `<T>::f` (every function of that
                // name, an SQL method by it failing).
                let head = before[..before.len() - 2].trim_end();
                let mut depth = 0usize;
                let mut open = None;
                for (at, c) in head.char_indices().rev() {
                    match c {
                        '>' => depth += 1,
                        '<' => {
                            depth = depth.saturating_sub(1);
                            if depth == 0 {
                                open = Some(at);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                let lead = open.map_or(head, |at| head[..at].trim_end());
                if open.is_some() && lead.ends_with("::") {
                    let ty = lead[..lead.len() - 2]
                        .rsplit(|c: char| !(c.is_alphanumeric() || c == '_'))
                        .next()
                        .unwrap_or_default();
                    out.callees.extend(self.owned(item, &[ty], name));
                } else {
                    if sql_method(name).is_some() || TEXTLESS_READS.contains(&name) {
                        out.wrong.push(format!(
                            "`::{name}`: an SQL method called by a qualified path"
                        ));
                    }
                    out.callees.extend(
                        self.fns
                            .get(name)
                            .into_iter()
                            .flatten()
                            .map(|i| (i.module.clone(), name.to_owned(), i.owner.clone())),
                    );
                }
                continue;
            }
            if !next.starts_with('(') {
                // A value: a function passed or stored (a field after `.` is not one).
                if method
                    || next.starts_with(':') && !next.starts_with("::")
                    || segs.is_empty() && local.contains(name)
                {
                    continue;
                }
                if name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_') {
                    out.callees
                        .extend(self.targets(item, &segs, name).unwrap_or_default());
                }
                continue;
            }
            let args = arguments(code, open);
            let first = args
                .first()
                .map(|(from, to)| (&code[*from..*to], &item.raw[*from..*to]));
            if method {
                if TEXTLESS_READS.contains(&name) {
                    out.wrong
                        .push(format!("`.{name}(` reads without an SQL text"));
                }
                if let Some(always) = sql_method(name) {
                    match first {
                        Some((c, _)) if !always && params_form(c) => {}
                        Some((c, _))
                            if own.is_some_and(|own| {
                                own.contains(&c.trim().trim_start_matches('&').trim())
                            }) => {}
                        Some((c, r)) => match self.sql_argument(&item.module, c, r) {
                            Ok(text) => out.texts.push(text),
                            Err(why) => out.wrong.push(format!("`.{name}(`: {why}")),
                        },
                        None => out.wrong.push(format!("`.{name}(` without an argument")),
                    }
                }
                // The receiver's type when it is `self` or a typed parameter, else every owner's.
                let receiver = before[..before.len() - 1].trim_end();
                let simple = receiver
                    .rsplit(|c: char| !(c.is_alphanumeric() || c == '_'))
                    .next()
                    .unwrap_or_default();
                let alone = !simple.is_empty()
                    && !receiver[..receiver.len() - simple.len()]
                        .trim_end()
                        .ends_with(['.', ')', ']', '?', ':']);
                let owner = match simple {
                    "self" if alone => item.owner.clone(),
                    param if alone => types
                        .get(param)
                        .cloned()
                        .flatten()
                        .and_then(|t| {
                            if t == "Self" {
                                item.owner.clone()
                            } else {
                                Some(t)
                            }
                        })
                        .filter(|t| self.exact_receiver(t)),
                    _ => None,
                };
                let targets: BTreeSet<Key> = self
                    .fns
                    .get(name)
                    .into_iter()
                    .flatten()
                    .filter(|i| {
                        // A typed receiver excludes only other concrete persistence types'
                        // methods: a trait's default method, a blanket impl (`impl<T> E for T`)
                        // or an impl for a reference (`impl E for &Connection`, owner `E`) stay.
                        i.has_self
                            && (owner.is_none()
                                || i.owner == owner
                                || !i.owner.as_ref().is_some_and(|o| self.concrete.contains(o)))
                    })
                    .map(|i| (i.module.clone(), name.to_owned(), i.owner.clone()))
                    .collect();
                // A method's arguments do not count its receiver.
                check(&mut out, &targets, &args);
                out.callees.extend(targets);
                continue;
            }
            if (sql_method(name).is_some() || TEXTLESS_READS.contains(&name))
                && segs
                    .last()
                    .is_some_and(|s| s.starts_with(char::is_uppercase))
                && self.owned(item, &segs, name).is_empty()
            {
                out.wrong.push(format!(
                    "`{}::{name}(`: an SQL method called by path",
                    segs.join("::")
                ));
                continue;
            }
            match self.targets(item, &segs, name) {
                Ok(targets) => {
                    check(&mut out, &targets, &args);
                    out.callees.extend(targets);
                }
                Err(why) => out.wrong.push(why),
            }
        }
        out
    }

    /// The functions a call or value `segs::name` of `item` can be (over-approximated), or why it
    /// cannot be resolved when its path is persistence's.
    fn targets(&self, item: &Item, segs: &[&str], name: &str) -> Result<BTreeSet<Key>, String> {
        let fns = |found: &BTreeSet<Res>| -> BTreeSet<Key> {
            found
                .iter()
                .filter_map(|r| match r {
                    Res::Fn(m, n) => Some((m.clone(), n.clone(), None)),
                    _ => None,
                })
                .collect()
        };
        if segs.is_empty() {
            // Unresolved: a local closure or variable, the prelude, or a foreign glob's.
            return Ok(fns(&self.name(&item.module, name, 0)));
        }
        if segs
            .last()
            .is_some_and(|s| s.starts_with(char::is_uppercase))
        {
            return Ok(self.owned(item, segs, name));
        }
        let mut path = segs.to_vec();
        path.push(name);
        let found = self.path(&item.module, &path, 0);
        if !found.is_empty() {
            return Ok(fns(&found));
        }
        let head = self.path(&item.module, segs, 0);
        if head.contains(&Res::Foreign) {
            Ok(BTreeSet::new())
        } else {
            Err(format!(
                "`{}::{name}` resolves to nothing in persistence",
                segs.join("::")
            ))
        }
    }

    /// getRun's chain from `start`: every function reached, with what each reaches.
    fn chain(&self, start: &Key) -> BTreeMap<Key, Reach> {
        let mut out: BTreeMap<Key, Reach> = BTreeMap::new();
        let mut stack = vec![(start.clone(), None)];
        while let Some((key, via)) = stack.pop() {
            if out.contains_key(&key) {
                continue;
            }
            let (module, name, owner) = &key;
            let mut reach = Reach {
                via,
                ..Reach::default()
            };
            for item in self.fns.get(name).into_iter().flatten() {
                if &item.module != module || &item.owner != owner {
                    continue;
                }
                let found = self.reach(item, name);
                reach.callees.extend(found.callees);
                reach.texts.extend(found.texts);
                reach.wrong.extend(found.wrong);
            }
            stack.extend(
                reach
                    .callees
                    .iter()
                    .filter(|k| !out.contains_key(*k))
                    .map(|k| (k.clone(), Some(key.clone()))),
            );
            out.insert(key, reach);
        }
        out
    }

    /// The modules of `keys` whose `use` bindings do not all resolve.
    fn unresolved_uses(&self, keys: &BTreeSet<&Key>) -> Vec<String> {
        let modules: BTreeSet<&String> = keys.iter().map(|(m, _, _)| m).collect();
        let mut out = Vec::new();
        for module in modules {
            for bind in self
                .mods
                .get(module.as_str())
                .map_or(&[][..], |m| m.binds.as_slice())
            {
                let path: Vec<&str> = bind.path.iter().map(String::as_str).collect();
                if self.path(module, &path, 0).is_empty() {
                    out.push(format!(
                        "{module}: `use {}` resolves to nothing",
                        bind.path.join("::")
                    ));
                }
            }
        }
        out
    }
}

/// Transaction control or a second connection in a function of the getRun read.
fn split_in(item: &Item) -> Option<String> {
    for forbidden in [
        "execute_batch(",
        "execute(",
        "unchecked_transaction",
        "transaction(",
        "savepoint(",
        "Connection::open",
        "open_reader(",
        "reader(",
    ] {
        if item.code.contains(forbidden) {
            return Some(forbidden.to_owned());
        }
    }
    // A literal that is (or contains, after `;`) a transaction statement. JSON keys and index
    // strings such as `"commit":` or `["commit"]` are data, not SQL.
    let literal = regex::Regex::new(r#""((?:[^"\\]|\\.)*)"\s*(.?)"#).expect("literal regex");
    let control =
        regex::Regex::new(r"(?i)(?:^|;)\s*(?:BEGIN|COMMIT|ROLLBACK|SAVEPOINT|RELEASE|END)\b")
            .expect("control regex");
    literal
        .captures_iter(&item.raw)
        .find(|c| !matches!(&c[2], ":" | "]") && control.is_match(&c[1]))
        .map(|c| c[0].to_owned())
}

/// Result of item 2's getRun call-chain derivation over `src` (ADR-044 D7 item 2, CR-053 §15.2):
/// the derived chain, its files, any transaction-split hits, and fail-closed derivation failures
/// (`Reach::wrong` entries and `unresolved_uses` in chain modules).
struct CallChainCheck {
    chain: BTreeSet<Key>,
    files: BTreeSet<String>,
    splits: Vec<String>,
    wrong_reaches: Vec<String>,
    unresolved_uses: Vec<String>,
}

fn check_get_run_call_chain(src: &Sources) -> R<CallChainCheck> {
    let tree = tree(src)?;
    let start: Key = ("commands".into(), "run_projection".into(), None);
    let reached = tree.chain(&start);
    let chain: BTreeSet<Key> = reached.keys().cloned().collect();
    let fns = &tree.fns;
    let mut files = BTreeSet::new();
    let mut splits = Vec::new();
    for (module, name, owner) in &chain {
        for item in fns[name]
            .iter()
            .filter(|i| &i.module == module && &i.owner == owner)
        {
            files.insert(item.file.clone());
            if (module, name) != (&start.0, &start.1)
                && let Some(found) = split_in(item)
            {
                splits.push(format!("{}::{name}: {found}", item.file));
            }
        }
    }
    let mut wrong_reaches = Vec::new();
    for ((module, name, owner), reach) in &reached {
        if reach.wrong.is_empty() {
            continue;
        }
        let key = match owner {
            Some(owner) => format!("{module}::{name}::{owner}"),
            None => format!("{module}::{name}"),
        };
        let mut route = Vec::new();
        let mut at = reach.via.as_ref();
        while let Some(caller) = at
            && route.len() < 16
        {
            route.push(format!("{}::{}", caller.0, caller.1));
            at = reached.get(caller).and_then(|r| r.via.as_ref());
        }
        let shown = if route.is_empty() {
            key
        } else {
            format!("{key} (via {})", route.join(" <- "))
        };
        for why in &reach.wrong {
            wrong_reaches.push(format!("{shown}: {why}"));
        }
    }
    let unresolved_uses = tree.unresolved_uses(&reached.keys().collect());
    Ok(CallChainCheck {
        chain,
        files,
        splits,
        wrong_reaches,
        unresolved_uses,
    })
}

/// ADR-044 D7 item 2 (M4T02S3-300, CR-053 §15 item 2 / TS4-R-100): derives getRun's call chain and
/// guarded file list from `commands::run_projection` and checks `split_in`. Since DC-CR046-TYPED S4
/// fix1 this test is self-sufficient for the two fail-closed derivation checks: it asserts directly
/// that the derived chain has no `Reach::wrong` entry and that `tree.unresolved_uses` over the
/// chain's modules is empty, without relying on the auxiliary text guard
/// (`cr046e_get_run_statement_texts_are_listed`).
#[test]
fn cr044_m4t02s3_300_get_run_call_chain_derives_the_guard_file_list() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let check = check_get_run_call_chain(&sources(&root)?)?;
    let chain = &check.chain;
    let files = &check.files;
    let splits = &check.splits;
    eprintln!("getRun call chain: {} functions in {files:?}", chain.len());
    for required in [
        "commands.rs",
        "ui_projection.rs",
        "ui.rs",
        "ui_task.rs",
        "team.rs",
        "pages.rs",
    ] {
        assert!(
            files.contains(required),
            "derived file list lacks {required}: {files:?}"
        );
    }
    // CR-046 C46-2: read_in_tx reads the serving generation through read_in_tx_counted and
    // status_counted; ui::serving_at is no longer on the getRun path.
    for required in [
        "read_in_tx",
        "read_in_tx_counted",
        "ui_task_in_counted",
        "task_phase_counted",
        "view",
        "status_counted",
    ] {
        assert!(
            chain.iter().any(|(_, n, _)| n == required),
            "derived chain lacks {required}"
        );
    }
    assert!(
        splits.is_empty(),
        "M4T02S3-300: the getRun read must stay one transaction: {splits:#?}"
    );
    assert!(
        check.wrong_reaches.is_empty(),
        "CR-053 §15.2 (M4T02S3-300): getRun call-chain derivation found Reach::wrong entries:\n{}",
        check.wrong_reaches.join("\n")
    );
    assert!(
        check.unresolved_uses.is_empty(),
        "CR-053 §15.2 (M4T02S3-300): getRun call-chain derivation found unresolved uses:\n{}",
        check.unresolved_uses.join("\n")
    );
    Ok(())
}

/// CR-053 §15 item 2 (TS4-R-100): item 2 (`cr044_m4t02s3_300_get_run_call_chain_derives_the_guard_file_list`)
/// must refuse a `Reach::wrong` entry itself (naming the function and reason), using `mut_r101`
/// (`let _r101_probe = (max_seq)(tx)?;` in `commands::run_projection`).
#[test]
fn cr053_s4_item2_refuses_wrong_reach() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let base = sources(&root)?;
    let clean = check_get_run_call_chain(&base)?;
    assert!(
        clean.wrong_reaches.is_empty(),
        "unmutated wrong_reaches: {:#?}",
        clean.wrong_reaches
    );
    let mut mutated = base;
    let anchor = "    let watermark = max_seq(tx)?;\n";
    let commands = mutated
        .get_mut(Path::new("commands.rs"))
        .ok_or("missing commands.rs")?;
    assert_eq!(commands.matches(anchor).count(), 1, "mut_r101 anchor");
    *commands = commands.replacen(
        anchor,
        "    let watermark = max_seq(tx)?;\n    let _r101_probe = (max_seq)(tx)?;\n",
        1,
    );
    let found = check_get_run_call_chain(&mutated)?;
    assert!(
        found.wrong_reaches.iter().any(|entry| {
            entry.contains("commands::run_projection")
                && entry.contains("a call through an expression value")
        }),
        "item 2 must report mut_r101 Reach::wrong naming commands::run_projection: {:#?}",
        found.wrong_reaches
    );
    assert!(
        found.unresolved_uses.is_empty(),
        "mut_r101 should have no unresolved_uses: {:#?}",
        found.unresolved_uses
    );
    Ok(())
}

/// CR-053 §15 item 2 (TS4-R-100): item 2 (`cr044_m4t02s3_300_get_run_call_chain_derives_the_guard_file_list`)
/// must refuse an unresolvable `use` in a chain module itself (naming the module and use path).
#[test]
fn cr053_s4_item2_refuses_unresolved_use() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let base = sources(&root)?;
    let clean = check_get_run_call_chain(&base)?;
    assert!(
        clean.unresolved_uses.is_empty(),
        "unmutated unresolved_uses: {:#?}",
        clean.unresolved_uses
    );
    let mut mutated = base;
    let anchor = "use super::query_sql::read_sql::ReadSql;\n";
    let commands = mutated
        .get_mut(Path::new("commands.rs"))
        .ok_or("missing commands.rs")?;
    assert_eq!(commands.matches(anchor).count(), 1, "unresolved_use anchor");
    *commands = commands.replacen(
        anchor,
        "use super::query_sql::read_sql::ReadSql;\n#[allow(non_snake_case, dead_code)]\nfn UnresolvedUseProbe() {}\n#[allow(unused_imports)]\nuse self::UnresolvedUseProbe as _unresolved_use_probe;\n",
        1,
    );
    let found = check_get_run_call_chain(&mutated)?;
    assert!(
        found.unresolved_uses.iter().any(|entry| {
            entry.contains("commands") && entry.contains("use self::UnresolvedUseProbe")
        }),
        "item 2 must report unresolved use naming commands and the use path: {:#?}",
        found.unresolved_uses
    );
    assert!(
        found.wrong_reaches.is_empty(),
        "unresolved_use mutant should have no wrong_reaches: {:#?}",
        found.wrong_reaches
    );
    Ok(())
}

#[test]
fn cr044_m4t02s3_300_call_chain_guard_refuses_callee_splits() {
    // Negative canaries for the reviewer's O4/R1/R2/R3/R4 shapes and the lower-case spelling.
    for body in [
        "{ let mut serving = status_counted(conn, &mut stats)?; conn.execute_batch(\"COMMIT\")?; conn.execute_batch(\"BEGIN\")?; }",
        "{ conn.execute_batch(\"COMMIT; BEGIN\").map_err(sqlite_error)?; }",
        "{ let reader = Connection::open(conn.path().unwrap_or_default())?; }",
        "{ conn.execute(\"commit\", [])?; }",
        "{ let s = stmt(conn, \"end transaction\"); }",
        "{ let tx = conn.unchecked_transaction()?; }",
    ] {
        let code = code_only(body);
        let item = Item {
            module: String::new(),
            file: String::new(),
            owner: None,
            has_self: false,
            params: String::new(),
            code,
            raw: body.to_owned(),
            at: 0,
        };
        assert!(split_in(&item).is_some(), "canary passed: {body}");
    }
    let clean = "{ let x = stmt(conn, StmtId::Watermark)?; let y = json!({\"commit\": 1}); }";
    let item = Item {
        module: String::new(),
        file: String::new(),
        owner: None,
        has_self: false,
        params: String::new(),
        code: code_only(clean),
        raw: clean.to_owned(),
        at: 0,
    };
    assert_eq!(split_in(&item), None);
}

/// DC-CR046e amendments (M4-T06 S3 fix2, fix3): the functions of the getRun call chain that run an
/// SQL text: an SQL-executing call or a registered-statement helper call with its text. A function
/// the chain reaches with one and no entry here fails, and so does an entry the chain does not
/// reach with one. Counting is not the check: every text is compared by text in
/// [`cr046e_get_run_statement_texts_are_listed`].
const GET_RUN_READ_FUNCTIONS: &[&str] = &[
    "activity_projection::binding_window",
    "activity_projection::in_flight",
    "activity_projection::latest_session_model",
    "activity_projection::load",
    "baseline::regression",
    "baseline::tests_asked",
    "baseline::unsettled",
    "blockers::load::Claims",
    "budget_view::rows",
    "closing::attempts",
    "closing::candidate_evidence",
    "closing::closed",
    "closing::rounds",
    "commands::degraded_tracking",
    "commands::max_seq",
    "commands::run_live_attempts",
    "commands::run_projection",
    "commands::snapshot_rows",
    "decide::criteria_satisfied",
    "handover::first_input_pending",
    "issues::issues",
    "issues::world",
    "modes::pending",
    "questions::asked_seq",
    "questions::commander",
    "questions::open",
    "questions::runtime",
    "questions::task_question",
    "readiness::plan",
    "readiness::plan_ids",
    "readiness::review",
    "readiness::revision",
    "readiness::run_questions",
    "readiness::run_readiness",
    "readiness::spec_questions",
    "reports::report_status",
    "requirement_progress::previous_requirement_ids",
    "requirement_progress::task_requirement_ids",
    "resources::latest",
    "results::view",
    "retry::run_cost",
    "series::latest",
    "snapshot::candidates",
    "snapshot::claimed",
    "snapshot::evidence_links",
    "snapshot::reports",
    "snapshot::rows",
    "snapshot::run_spec",
    "snapshot::scenario_checks",
    "snapshot::scope",
    "snapshot::standing",
    "snapshot::view_in",
    "spec::indexed",
    "spec_review::authors",
    "spec_review::identities_of",
    "status_projection::blocked_tasks",
    "status_projection::budget_risks",
    "status_projection::candidate_ac_rows",
    "status_projection::last_accepted",
    "status_projection::project_repo",
    "status_projection::run_times",
    "status_projection::spec_by_sha",
    "status_projection::spec_task_requirements",
    "team::at_revision",
    "team::bound",
    "team::lag_scope",
    "team::verdicts",
    "team::view",
    "trace::export",
    "trace::tasks",
    "ui::status_counted",
    "ui_projection::read_in_tx_counted",
    "ui_projection::read_last_activity",
    "ui_projection::read_project_baseline",
    "ui_projection::read_run_baseline",
    "ui_projection::read_spec",
    "ui_task::task_phase_counted",
    "ui_task::ui_task_in_counted",
    "verification::refused",
    "verification::round_of_task",
];

/// A Rust string literal's value: `\n`, `\t`, `\r`, `\0`, `\\`, `\"`, `\'` resolved, and a `\` before a
/// newline drops the newline and the next line's leading whitespace.
fn unescape(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('\n') => {
                while chars.peek().is_some_and(|c| c.is_whitespace()) {
                    chars.next();
                }
            }
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('0') => out.push('\0'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// ADR-044 D7 item 1 (CR-053 §3.1): the text a `ReadSql::Name` or `RouteSql::Name` argument runs, evaluated in
/// process: `ReadSql::sql()`, or the REGISTER text of `RouteSql::id()` trimmed as `registered_sql` trims it. Any
/// other form (a variable, `ALL[i]`, a name outside `ALL`) fails, as a non-`StmtId` argument does.
fn variant_text(kind: Arg, arg: &str) -> Result<(String, String), String> {
    let head = if kind == Arg::ReadSql {
        "ReadSql"
    } else {
        "RouteSql"
    };
    let shown = arg.split_whitespace().collect::<Vec<_>>().join(" ");
    let path = regex::Regex::new(&format!(
        r"^(?:[A-Za-z_]\w*\s*::\s*)*{head}\s*::\s*([A-Z]\w*)$"
    ))
    .expect("variant regex");
    let Some(found) = path.captures(arg.trim()) else {
        return Err(format!("argument `{shown}` is not a {head}::<variant>"));
    };
    let name = &found[1];
    let text = if kind == Arg::ReadSql {
        ReadSql::ALL
            .iter()
            .find(|v| format!("{v:?}") == name)
            .map(|v| v.sql().to_owned())
    } else {
        RouteSql::ALL
            .iter()
            .find(|v| format!("{v:?}") == name)
            .and_then(|v| {
                let id = v.id();
                crate::persistence::query_sql::REGISTER
                    .iter()
                    .find(|path| path.id == id)
                    .map(|path| path.sql.trim().to_owned())
            })
    };
    text.map(|text| (format!("{head}::{name}"), text))
        .ok_or(format!("{head}::{name} is not a variant of {head}::ALL"))
}

/// The SQL text of the registered statement whose `StmtId` is `name` (as `debug_registered_sql`,
/// which release builds do not have).
fn registered_sql(name: &str) -> Option<String> {
    crate::persistence::query_sql::REGISTER
        .iter()
        .find(|path| format!("{:?}", path.id) == name)
        .map(|path| path.sql.clone())
}

/// S3: G3 proves both registers equal the variant inventories and independent snapshot.
pub(super) fn listed_texts() -> R<BTreeSet<String>> {
    use crate::persistence::query_sql::read_sql::{ReadSql, RouteSql};
    let mut texts: BTreeSet<String> = ReadSql::ALL
        .iter()
        .map(|sql| sql.sql().to_owned())
        .collect();
    for sql in RouteSql::ALL {
        texts.insert(
            sql.text()
                .ok_or(format!("{sql:?}: no registered text"))?
                .trim()
                .to_owned(),
        );
    }
    Ok(texts)
}

/// DC-CR046e amendments (a) and 2 (M4-T06 S3 fix2, fix3): every SQL text getRun's read path runs is
/// in CR-046's named inventory, `OUTSIDE_INVENTORY` or `CONDITIONAL_READS`, by text, whatever any
/// fixture runs, and the guard fails closed on what it cannot judge ([`text_guard`]); no hoh-core
/// source outside persistence uses rusqlite.
/// Since DC-CR046-TYPED S4 this is an auxiliary check (ADR-044 D7 item 1, CR-053 §5): that getRun runs only
/// listed statements is proved by the type closure G1 and the inventory equality G3 (for code outside the TCB,
/// ADR-044 §0), not by this test; its assertions are unchanged.
#[test]
fn cr046e_get_run_statement_texts_are_listed() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let mut wrong = text_guard(&sources(&root)?, &listed_texts()?)?;
    wrong.extend(sql_outside_persistence()?);
    assert!(
        wrong.is_empty(),
        "getRun statement texts:\n{}",
        wrong.join("\n")
    );
    Ok(())
}

/// What the text guard finds wrong in the persistence sources `src`, given the listed texts
/// (DC-CR046e amendment 2): getRun's chain from `commands::run_projection` (every call, function
/// value and method of a called name, resolved through items, `use` aliases, globs and
/// re-exports); every SQL argument of an SQL-executing call or registered-statement helper on it is
/// a whole literal, a constant or a `StmtId` whose text is listed; every other argument form, an
/// unresolvable `use` in a chain module, a call into persistence that resolves to nothing, an SQL
/// method by path and a text-less read fail; the functions with texts are
/// [`GET_RUN_READ_FUNCTIONS`]; and every listed text is a text of the chain.
fn text_guard(src: &Sources, listed: &BTreeSet<String>) -> R<Vec<String>> {
    let tree = tree(src)?;
    let start: Key = ("commands".into(), "run_projection".into(), None);
    let chain = tree.chain(&start);
    let mut wrong = global_problems(&tree, src);
    wrong.extend(tree.unresolved_uses(&chain.keys().collect()));
    let mut holders = BTreeSet::new();
    let mut seen = BTreeSet::new();
    for ((module, name, owner), reach) in &chain {
        let key = match owner {
            Some(owner) => format!("{module}::{name}::{owner}"),
            None => format!("{module}::{name}"),
        };
        let mut route = Vec::new();
        let mut at = reach.via.as_ref();
        while let Some(caller) = at
            && route.len() < 16
        {
            route.push(format!("{}::{}", caller.0, caller.1));
            at = chain.get(caller).and_then(|r| r.via.as_ref());
        }
        let shown = if route.is_empty() {
            key.clone()
        } else {
            format!("{key} (via {})", route.join(" <- "))
        };
        for why in &reach.wrong {
            wrong.push(format!("{shown}: {why}"));
        }
        for (how, sql) in &reach.texts {
            holders.insert(key.clone());
            if !listed.contains(sql) {
                wrong.push(format!("{shown}: {how} in no list: {sql:?}"));
            }
            seen.insert(sql.clone());
        }
    }
    let reviewed: BTreeSet<String> = GET_RUN_READ_FUNCTIONS
        .iter()
        .map(|key| (*key).to_owned())
        .collect();
    for key in holders.difference(&reviewed) {
        wrong.push(format!(
            "{key}: a getRun function with SQL and no GET_RUN_READ_FUNCTIONS entry"
        ));
    }
    for key in reviewed.difference(&holders) {
        wrong.push(format!(
            "{key}: listed in GET_RUN_READ_FUNCTIONS but runs no SQL on the chain"
        ));
    }
    for sql in listed.difference(&seen) {
        wrong.push(format!("listed but no getRun function runs it: {sql:?}"));
    }
    Ok(wrong)
}

/// Trait methods Rust calls without their name in the caller's text.
const IMPLICIT: &[&str] = &[
    "drop",
    "deref",
    "deref_mut",
    "next",
    "next_back",
    "from",
    "try_from",
    "fmt",
    "eq",
    "ne",
    "cmp",
    "partial_cmp",
    "hash",
    "clone",
    "default",
    "into_iter",
    "as_ref",
    "borrow",
    "index",
    "index_mut",
];

/// What no persistence source may hold, whatever the chain: a `macro_rules!` (a macro's calls are
/// not in its caller's text), or an SQL-executing call in a trait method Rust calls implicitly.
fn global_problems(tree: &Tree, src: &Sources) -> Vec<String> {
    let executes = regex::Regex::new(
        r"\.\s*(?:prepare|prepare_cached|prepare_with_flags|query_row|query_one|query_row_and_then|execute|execute_batch|query_map|query_and_then)\s*\(|\bstmt\s*\(",
    )
    .expect("execute regex");
    let include = regex::Regex::new(r"\binclude\s*!").expect("include regex");
    let mut out = Vec::new();
    for (path, raw) in src {
        let code = without_test_items(&code_only(raw));
        if code.contains("macro_rules!") {
            out.push(format!("{}: a macro_rules! in persistence", path.display()));
        }
        if include.is_match(&code) {
            out.push(format!("{}: include! in persistence", path.display()));
        }
    }
    for (name, items) in &tree.fns {
        for item in items {
            // D7 item 1: only this exact function owns COMMIT; G2 pins its file and shape.
            if item.module == "read_handle"
                && name == "drop"
                && item.owner.as_deref() == Some("GetRunTx")
            {
                continue;
            }
            if item.owner.is_some()
                && IMPLICIT.contains(&name.as_str())
                && executes.is_match(&item.code)
            {
                out.push(format!(
                    "{}::{name}::{}: a trait method Rust calls implicitly runs SQL",
                    item.module,
                    item.owner.as_deref().unwrap_or_default()
                ));
            }
        }
    }
    out
}

/// No hoh-core source outside persistence uses rusqlite: a call the guard leaves outside
/// persistence cannot run SQL (lib.rs also forbids clippy's disallowed SQLite methods there). The
/// clippy canary, compiled only under `--cfg hoh_clippy_canary` (AC-062-05), is the one exception.
fn sql_outside_persistence() -> R<Vec<String>> {
    sql_outside_persistence_in(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"))
}

/// [`sql_outside_persistence`] of the crate source directory `root` (a fixture tree in the guards' own test).
fn sql_outside_persistence_in(root: &Path) -> R<Vec<String>> {
    let root = root.to_path_buf();
    let mut files = Vec::new();
    rs_files(&root, &mut files)?;
    let mut out = Vec::new();
    for path in files {
        if path.starts_with(root.join("persistence")) || path == root.join("clippy_canary.rs") {
            continue;
        }
        if without_test_items(&code_only(&std::fs::read_to_string(&path)?)).contains("rusqlite") {
            out.push(format!("{}: rusqlite outside persistence", path.display()));
        }
    }
    Ok(out)
}

/// The guard's own parsing cases (DC-CR046e amendment 2): `use` trees with groups, `self`, `as`
/// and globs; an SQL argument is a whole literal (escaped continuation, raw string) or a constant;
/// format!, concat!, `+`, a variable and a function result fail.
/// Since DC-CR046-TYPED S4 this is an auxiliary check (ADR-044 D7 item 1, CR-053 §5): that getRun runs only
/// listed statements is proved by the type closure G1 and the inventory equality G3 (for code outside the TCB,
/// ADR-044 §0), not by this test; its assertions are unchanged.
#[test]
fn cr046e_amendment2_sql_arguments_and_use_trees() -> R {
    let bind = |name: Option<&str>, path: &str| Bind {
        name: name.map(str::to_owned),
        path: path.split("::").map(str::to_owned).collect(),
    };
    assert_eq!(
        use_tree("super::closing::{self, Round}"),
        [
            bind(Some("closing"), "super::closing"),
            bind(Some("Round"), "super::closing::Round")
        ]
    );
    assert_eq!(
        use_tree("super::closing::probe as probe_count"),
        [bind(Some("probe_count"), "super::closing::probe")]
    );
    assert_eq!(
        use_tree("super::closing::*"),
        [bind(None, "super::closing")]
    );
    assert_eq!(
        use_tree("crate::lifecycle::Lifecycle as _"),
        [bind(Some("_"), "crate::lifecycle::Lifecycle")]
    );
    assert_eq!(
        use_tree("super::{a::{self as b, c::*}, d}"),
        [
            bind(Some("b"), "super::a"),
            bind(None, "super::a::c"),
            bind(Some("d"), "super::d")
        ]
    );
    let src: Sources = BTreeMap::from([(
        PathBuf::from("m.rs"),
        "const WINDOW: &str = \"SELECT 2\";\nconst BUILT: &str = concat!(\"SELECT \", \"3\");\nfn f() {}\n".to_owned(),
    )]);
    for (arg, statement) in [
        ("[]", true),
        ("params![run_id, task]", true),
        ("rusqlite::params![a]", true),
        ("&[&a as &dyn rusqlite::ToSql]", true),
        ("(a, b)", true),
        ("(a,)", true),
        ("()", true),
        ("rusqlite::params_from_iter(values.iter())", true),
        ("(A + \" x\")", false),
        ("&(A.to_owned() + \" x\")", false),
        ("[\"sel\", \"ect 1\"].concat()", false),
        ("params", false),
        ("sql", false),
    ] {
        assert_eq!(params_form(&code_only(arg)), statement, "{arg}");
    }
    let tree = tree(&src)?;
    let arg = |raw: &str| tree.sql_argument("m", &code_only(raw), raw);
    let exact = |how: &str, sql: &str| Ok((how.to_owned(), sql.to_owned()));
    assert_eq!(
        arg("\"SELECT a \\\n          FROM t WHERE b = ?1\""),
        exact("literal", "SELECT a FROM t WHERE b = ?1")
    );
    assert_eq!(
        arg("r#\"SELECT \"x\" FROM t\"#"),
        exact("literal", "SELECT \"x\" FROM t")
    );
    assert_eq!(arg("WINDOW"), exact("constant WINDOW", "SELECT 2"));
    assert_eq!(arg("&self::WINDOW"), exact("constant WINDOW", "SELECT 2"));
    for refused in [
        "&format!(\"SELECT a FROM t WHERE {}\", c)",
        "concat!(\"SELECT \", \"1\")",
        "BUILT",
        "&(WINDOW.to_owned() + \" AND 1\")",
        "&sql",
        "sql",
        "&path.sql",
        "text()",
        "NOT_A_CONSTANT",
        "\"SELECT 1\" ",
    ] {
        let found = arg(refused);
        assert_eq!(
            found.is_err(),
            refused != "\"SELECT 1\" ",
            "{refused}: {found:?}"
        );
    }
    Ok(())
}

/// One edit of a guard mutant: in `file`, `anchor` (which must occur) becomes `with`.
type Edit = (&'static str, &'static str, &'static str);

/// A new read of getRun's path, as the round-3 reviewer's mutants add it (closing.rs).
const PROBE_FN: &str = "\n/// Guard mutant: a read on getRun's path.\npub(super) fn probe_cr046e(conn: &Connection, run_id: &str) -> Result<i64, PersistError> {\n    conn.query_row(\"SELECT count(*) FROM runs WHERE run_id = ?1\", params![run_id], |r| r.get(0))\n        .map_err(sqlite_error)\n}\n";
/// Where closing.rs's production items end.
const CLOSING_TAIL: &str = "\n#[cfg(test)]\npub(super) mod tests;\n";
const QUESTIONS_USE: &str = "use super::blockers::{self, Claims};\n";
const TASK_QUESTION: &str = "    let refusal = refused.contains(task);\n";
const COMMANDER: &str = "    let seq = asked_seq(db, run_id, decision_id)?;\n";
const MS4_FROM: &str = "        .statement(ReadSql::TeamVerdictCount)?\n        .query_row(\n";
const MS4_TO: &str = "        .query_row(\n            &(\"SELECT count(*) FROM events WHERE run_id = ?1 AND kind IN (?4, ?5) \\\n             AND json_extract(payload_json, '$.role') = ?2 AND json_extract(payload_json, '$.config_revision') = ?3\"\n                .to_owned()\n                + \" AND seq > 0\"),\n";

/// DC-CR046e amendment 2 (M4-T06 S3 fix3, M4T06S3-300): the text guard fails CLOSED. Every
/// mutant below adds a statement that is in no list to a function of getRun's path, in a form the
/// round-3 guard skipped or could not parse; the guard must report each, and must report nothing
/// for the unmutated sources. MS4 and MS6 are the round-3 reviewer's (both stayed green in the
/// static guard and in the state matrix); the path call is the reviewer's control MS0.
/// Since DC-CR046-TYPED S4 this is an auxiliary check (ADR-044 D7 item 1, CR-053 §5): that getRun runs only
/// listed statements is proved by the type closure G1 and the inventory equality G3 (for code outside the TCB,
/// ADR-044 §0), not by this test; its assertions are unchanged.
#[test]
fn cr046e_amendment2_the_text_guard_fails_closed_on_every_bypass_form() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let base = sources(&root)?;
    let listed = listed_texts()?;
    let clean = text_guard(&base, &listed)?;
    assert!(clean.is_empty(), "unmutated: {clean:#?}");
    let mutants: Vec<(&str, Vec<Edit>)> = vec![
        (
            "MS4: + suffix on a listed statement (reviewer)",
            vec![("team.rs", MS4_FROM, MS4_TO)],
        ),
        (
            "MS6: a re-exported helper in the Commander branch (reviewer)",
            vec![(
                "questions.rs",
                COMMANDER,
                "    let _details = super::consult::task_details(db, decision_id).ok();\n    let seq = asked_seq(db, run_id, decision_id)?;\n",
            )],
        ),
        (
            "MS0: a path call (reviewer's control)",
            vec![
                ("closing.rs", CLOSING_TAIL, "PROBE_FN"),
                (
                    "questions.rs",
                    TASK_QUESTION,
                    "    let refusal = refused.contains(task);\n    let _probe = super::closing::probe_cr046e(conn, run_id)?;\n",
                ),
            ],
        ),
        (
            "alias: use .. as ..",
            vec![
                ("closing.rs", CLOSING_TAIL, "PROBE_FN"),
                (
                    "questions.rs",
                    QUESTIONS_USE,
                    "use super::blockers::{self, Claims};\nuse super::closing::probe_cr046e as probe_count;\n",
                ),
                (
                    "questions.rs",
                    TASK_QUESTION,
                    "    let refusal = refused.contains(task);\n    let _probe = probe_count(conn, run_id)?;\n",
                ),
            ],
        ),
        (
            "glob: use super::closing::*",
            vec![
                ("closing.rs", CLOSING_TAIL, "PROBE_FN"),
                (
                    "questions.rs",
                    QUESTIONS_USE,
                    "use super::blockers::{self, Claims};\n#[allow(unused_imports)]\nuse super::closing::*;\n",
                ),
                (
                    "questions.rs",
                    TASK_QUESTION,
                    "    let refusal = refused.contains(task);\n    let _probe = probe_cr046e(conn, run_id)?;\n",
                ),
            ],
        ),
        (
            "re-export: pub(super) use in another module",
            vec![
                ("closing.rs", CLOSING_TAIL, "PROBE_FN"),
                (
                    "consult.rs",
                    "pub(super) use listing::task_details;\n",
                    "pub(super) use listing::task_details;\npub(super) use super::closing::probe_cr046e;\n",
                ),
                (
                    "questions.rs",
                    COMMANDER,
                    "    let _probe = super::consult::probe_cr046e(db, run_id)?;\n    let seq = asked_seq(db, run_id, decision_id)?;\n",
                ),
            ],
        ),
        (
            "imported constant",
            vec![
                (
                    "closing.rs",
                    CLOSING_TAIL,
                    "\npub(super) const PROBE_SQL: &str = \"SELECT count(*) FROM runs WHERE run_id = ?1\";\n\n#[cfg(test)]\npub(super) mod tests;\n",
                ),
                (
                    "questions.rs",
                    QUESTIONS_USE,
                    "use super::blockers::{self, Claims};\nuse super::closing::PROBE_SQL;\n",
                ),
                (
                    "questions.rs",
                    TASK_QUESTION,
                    "    let refusal = refused.contains(task);\n    let _probe: i64 = conn.query_row(PROBE_SQL, params![run_id], |r| r.get(0)).map_err(sqlite_error)?;\n",
                ),
            ],
        ),
        (
            "+ on a listed literal",
            vec![(
                "questions.rs",
                TASK_QUESTION,
                "    let refusal = refused.contains(task);\n    let _probe: i64 = conn.query_row(&(String::from(\"SELECT state FROM candidates WHERE candidate_id = ?1\") + \" OR 1\"), params![task], |r| r.get(0)).map_err(sqlite_error)?;\n",
            )],
        ),
        (
            "format! around a listed literal",
            vec![(
                "questions.rs",
                TASK_QUESTION,
                "    let refusal = refused.contains(task);\n    let _probe: i64 = conn.query_row(&format!(\"{}{}\", \"SELECT state FROM candidates WHERE candidate_id = ?1\", \" OR 1\"), params![task], |r| r.get(0)).map_err(sqlite_error)?;\n",
            )],
        ),
        (
            "a variable",
            vec![(
                "questions.rs",
                TASK_QUESTION,
                "    let refusal = refused.contains(task);\n    let probe = [\"sel\", \"ect 1\"].concat();\n    let _probe: i64 = conn.query_row(&probe, [], |r| r.get(0)).map_err(sqlite_error)?;\n",
            )],
        ),
        (
            "a function value",
            vec![
                ("closing.rs", CLOSING_TAIL, "PROBE_FN"),
                (
                    "questions.rs",
                    TASK_QUESTION,
                    "    let refusal = refused.contains(task);\n    let probe = super::closing::probe_cr046e;\n    let _probe = probe(conn, run_id)?;\n",
                ),
            ],
        ),
        (
            "a method name of two impls",
            vec![
                (
                    "closing.rs",
                    CLOSING_TAIL,
                    "\npub(super) struct Probe;\nimpl Probe {\n    pub(super) fn probe_rows(&self, conn: &Connection) -> rusqlite::Result<i64> {\n        conn.query_row(\"SELECT count(*) FROM runs\", [], |r| r.get(0))\n    }\n}\n\n#[cfg(test)]\npub(super) mod tests;\n",
                ),
                (
                    "blockers.rs",
                    "impl Claims {\n",
                    "impl Claims {\n    pub(super) fn probe_rows(&self, _conn: &Connection) -> rusqlite::Result<i64> {\n        Ok(0)\n    }\n\n",
                ),
                (
                    "questions.rs",
                    TASK_QUESTION,
                    "    let refusal = refused.contains(task);\n    let _probe = super::closing::Probe.probe_rows(conn).map_err(sqlite_error)?;\n",
                ),
            ],
        ),
    ];
    let mutants: Vec<(&str, Vec<Edit>)> = mutants
        .into_iter()
        .chain([
            (
                "an SQL method by path (UFCS)",
                vec![(
                    "questions.rs",
                    TASK_QUESTION,
                    "    let refusal = refused.contains(task);\n    let _probe: i64 = rusqlite::Connection::query_row(conn, \"SELECT state FROM candidates WHERE candidate_id = ?1\", params![task], |r| r.get(0)).map_err(sqlite_error)?;\n",
                )],
            ),
            (
                "a constant name defined twice",
                vec![
                    (
                        "questions.rs",
                        QUESTIONS_USE,
                        "use super::blockers::{self, Claims};\nconst PROBE: &str = \"SELECT state FROM candidates WHERE candidate_id = ?1\";\n",
                    ),
                    (
                        "questions.rs",
                        TASK_QUESTION,
                        "    let refusal = refused.contains(task);\n    const PROBE: &str = \"SELECT count(*) FROM runs\";\n    let _probe: i64 = conn.query_row(PROBE, [], |r| r.get(0)).map_err(sqlite_error)?;\n",
                    ),
                ],
            ),
            (
                "a macro_rules! that runs SQL",
                vec![
                    (
                        "questions.rs",
                        QUESTIONS_USE,
                        "use super::blockers::{self, Claims};\nmacro_rules! probe {\n    ($c:expr) => {\n        $c.query_row(\"SELECT count(*) FROM runs\", [], |r| r.get::<_, i64>(0))\n    };\n}\n",
                    ),
                    (
                        "questions.rs",
                        TASK_QUESTION,
                        "    let refusal = refused.contains(task);\n    let _probe = probe!(conn).map_err(sqlite_error)?;\n",
                    ),
                ],
            ),
            (
                "a function pointer table in a static",
                vec![
                    (
                        "closing.rs",
                        CLOSING_TAIL,
                        "\n/// Guard mutant: a read on getRun's path.\npub(super) fn probe_cr046e(conn: &Connection, run_id: &str) -> Result<i64, PersistError> {\n    conn.query_row(\"SELECT count(*) FROM runs WHERE run_id = ?1\", params![run_id], |r| r.get(0))\n        .map_err(sqlite_error)\n}\n\ntype Probe = fn(&Connection, &str) -> Result<i64, PersistError>;\npub(super) static PROBES: [Probe; 1] = [probe_cr046e];\n\n#[cfg(test)]\npub(super) mod tests;\n",
                    ),
                    (
                        "questions.rs",
                        TASK_QUESTION,
                        "    let refusal = refused.contains(task);\n    for probe in super::closing::PROBES {\n        let _probe = probe(conn, run_id)?;\n    }\n",
                    ),
                ],
            ),
            (
                "a qualified path call",
                vec![
                    (
                        "closing.rs",
                        CLOSING_TAIL,
                        "\npub(super) struct Probe;\nimpl Probe {\n    pub(super) fn probe_rows(&self, conn: &Connection) -> rusqlite::Result<i64> {\n        conn.query_row(\"SELECT count(*) FROM runs\", [], |r| r.get(0))\n    }\n}\n\n#[cfg(test)]\npub(super) mod tests;\n",
                    ),
                    (
                        "questions.rs",
                        TASK_QUESTION,
                        "    let refusal = refused.contains(task);\n    let _probe = <super::closing::Probe>::probe_rows(&super::closing::Probe, conn).map_err(sqlite_error)?;\n",
                    ),
                ],
            ),
            (
                "an extension trait's default method on a Connection",
                vec![
                    (
                        "closing.rs",
                        CLOSING_TAIL,
                        "\npub(super) trait ProbeExt {\n    fn probe_ext(&self, conn: &Connection) -> rusqlite::Result<i64> {\n        conn.query_row(\"SELECT count(*) FROM runs\", [], |r| r.get(0))\n    }\n}\nimpl ProbeExt for Connection {}\n\n#[cfg(test)]\npub(super) mod tests;\n",
                    ),
                    (
                        "questions.rs",
                        QUESTIONS_USE,
                        "use super::blockers::{self, Claims};\nuse super::closing::ProbeExt as _;\n",
                    ),
                    (
                        "questions.rs",
                        TASK_QUESTION,
                        "    let refusal = refused.contains(task);\n    let _probe = conn.probe_ext(conn).map_err(sqlite_error)?;\n",
                    ),
                ],
            ),
            (
                "a call through a stored closure",
                vec![
                    ("closing.rs", CLOSING_TAIL, "PROBE_FN"),
                    (
                        "questions.rs",
                        TASK_QUESTION,
                        "    let refusal = refused.contains(task);\n    let probes = [super::closing::probe_cr046e];\n    let _probe = probes[0](conn, run_id)?;\n",
                    ),
                ],
            ),
        ])
        .collect();
    let mut passed = Vec::new();
    for (name, edits) in &mutants {
        let mut src = base.clone();
        for (file, anchor, with) in edits {
            let with = if *with == "PROBE_FN" {
                format!("{PROBE_FN}{CLOSING_TAIL}")
            } else {
                (*with).to_owned()
            };
            let text = src
                .get_mut(Path::new(file))
                .ok_or(format!("{name}: no {file}"))?;
            assert_eq!(
                text.matches(anchor).count(),
                1,
                "{name}: anchor in {file}: {anchor:?}"
            );
            *text = text.replacen(anchor, &with, 1);
        }
        let wrong = text_guard(&src, &listed)?;
        eprintln!("{name}: {wrong:#?}");
        if wrong.is_empty() {
            passed.push(*name);
        }
    }
    assert!(
        passed.is_empty(),
        "the text guard passed these mutants: {passed:#?}"
    );
    Ok(())
}

/// ADR-044 D7 item 1 (CR-053 §3.1, S1): the text guard takes a `ReadSql` or `RouteSql` argument only as the path of
/// a variant of its `ALL`, its text evaluated in process; a variable, `ALL[i]`, `ALL` itself, a name outside `ALL` and
/// a ReadSql where a RouteSql goes are each reported at their call. Each mutant edits one call of the S1 tree.
#[test]
fn cr053_s1_item1_variant_arguments_fail_closed() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let base = sources(&root)?;
    let listed = listed_texts()?;
    let h = ".statement(ReadSql::H)";
    let spec = "read_row_optional(db, RouteSql::UiRunSpec,";
    let cases: [(&str, &str, &str, &str, &str); 9] = [
        (
            "a ReadSql variable",
            "commands.rs",
            h,
            ".statement(variant)",
            "`statement(`: argument `variant` is not a ReadSql::<variant>",
        ),
        (
            "ReadSql::ALL[0]",
            "commands.rs",
            h,
            ".statement(ReadSql::ALL[0])",
            "`statement(`: argument `ReadSql::ALL[0]` is not a ReadSql::<variant>",
        ),
        (
            "ReadSql::ALL",
            "commands.rs",
            h,
            ".statement(ReadSql::ALL)",
            "`statement(`: ReadSql::ALL is not a variant of ReadSql::ALL",
        ),
        (
            "a ReadSql name outside ALL",
            "commands.rs",
            h,
            ".statement(ReadSql::Nope)",
            "`statement(`: ReadSql::Nope is not a variant of ReadSql::ALL",
        ),
        (
            "a RouteSql variable",
            "ui_projection.rs",
            spec,
            "read_row_optional(db, variant,",
            "`read_row_optional(`: argument `variant` is not a RouteSql::<variant>",
        ),
        (
            "RouteSql::ALL[1]",
            "ui_projection.rs",
            spec,
            "read_row_optional(db, RouteSql::ALL[1],",
            "`read_row_optional(`: argument `RouteSql::ALL[1]` is not a RouteSql::<variant>",
        ),
        (
            "a RouteSql name outside ALL",
            "ui_projection.rs",
            spec,
            "read_row_optional(db, RouteSql::Nope,",
            "`read_row_optional(`: RouteSql::Nope is not a variant of RouteSql::ALL",
        ),
        (
            "a ReadSql where a RouteSql goes",
            "ui_projection.rs",
            spec,
            "read_row_optional(db, ReadSql::H,",
            "`read_row_optional(`: argument `ReadSql::H` is not a RouteSql::<variant>",
        ),
        (
            "a StmtId where a RouteSql goes",
            "ui_projection.rs",
            spec,
            "read_row_optional(db, StmtId::UiRunSpec,",
            "`read_row_optional(`: argument `StmtId::UiRunSpec` is not a RouteSql::<variant>",
        ),
    ];
    let mut missed = Vec::new();
    for (name, file, anchor, with, expected) in cases {
        let mut src = base.clone();
        let text = src.get_mut(Path::new(file)).ok_or(file)?;
        assert_eq!(text.matches(anchor).count(), 1, "{name}: anchor {anchor:?}");
        *text = text.replacen(anchor, with, 1);
        let wrong = text_guard(&src, &listed)?;
        let found = wrong.iter().find(|w| w.contains(expected));
        println!("CR053-S1-ITEM1 {name}: expected {expected:?} found {found:?}");
        if found.is_none() {
            missed.push(name);
        }
    }
    assert!(missed.is_empty(), "not reported at its call: {missed:?}");
    Ok(())
}

/// CR-053 §3.1 S2a: ids accepts only ReadSql paths. The old text rule accepts the literal negative and refuses
/// the typed positive; variables, ALL and missing variants remain refused. This fixture isolates that helper rule.
#[test]
fn cr053_s2a_results_ids_typed_arguments_fail_closed() -> R {
    let mut wrong = Vec::new();
    for (argument, accepted) in [
        ("ReadSql::H", true),
        ("super::query_sql::read_sql::ReadSql::H", true),
        ("\"SELECT coalesce(max(seq), 0) FROM events\"", false),
        ("sql", false),
        ("ReadSql::ALL[0]", false),
        ("ReadSql::ALL", false),
        ("ReadSql::Missing", false),
        ("RouteSql::Watermark", false),
    ] {
        let source = format!(
            "fn ids(conn: &dyn Reads, sql: ReadSql, key: &str) {{}}\nfn caller(conn: &dyn Reads, key: &str) {{ ids(conn, {argument}, key); }}"
        );
        let tree = tree(&BTreeMap::from([(PathBuf::from("results.rs"), source)]))?;
        let result = tree.reach(&tree.fns["caller"][0], "caller");
        let passes = result.wrong.is_empty();
        println!(
            "S2a results::ids {argument}: accepted={passes} wrong={:?}",
            result.wrong
        );
        if passes != accepted {
            wrong.push(argument);
        }
        if passes && accepted {
            assert_eq!(
                result.texts,
                [("ReadSql::H".to_owned(), ReadSql::H.sql().to_owned())]
            );
        }
    }
    assert!(wrong.is_empty(), "wrong helper verdicts: {wrong:?}");
    Ok(())
}

/// CR-053 §3.1 S2a: the shared evidence reader takes a prepared statement and no SQL argument. Removing it from
/// SQL_HELPERS must not exempt an extra SQL-executing call in its body from the normal text rule.
#[test]
fn cr053_s2a_prepared_evidence_reader_has_no_text_argument() -> R {
    let source = "fn evidence_where(statement: &mut Statement<'_>, key: &str) { statement.query_map(params![key], f); }\nfn caller(statement: &mut Statement<'_>, key: &str) { evidence_where(statement, key); }";
    let tree = tree(&BTreeMap::from([(
        PathBuf::from("closing.rs"),
        source.to_owned(),
    )]))?;
    let clean = tree.reach(&tree.fns["caller"][0], "caller");
    println!("S2a closing caller: {:?}", clean.wrong);
    assert!(
        clean.wrong.is_empty(),
        "a prepared statement caller carries no SQL: {:?}",
        clean.wrong
    );
    assert!(clean.texts.is_empty());
    let added = source.replace(
        "statement.query_map",
        "conn.prepare(\"SELECT unlisted FROM extra\"); statement.query_map",
    );
    let mutated = self::tree(&BTreeMap::from([(PathBuf::from("closing.rs"), added)]))?;
    let result = mutated.reach(&mutated.fns["evidence_where"][0], "evidence_where");
    assert_eq!(
        result.texts,
        [(
            "literal".to_owned(),
            "SELECT unlisted FROM extra".to_owned()
        )]
    );
    Ok(())
}

/// CR-053 §3.1 S2b: both remaining SQL-taking helpers accept only named ReadSql paths.
#[test]
fn cr053_s2b_trace_rows_and_latest_marks_typed_arguments_fail_closed() -> R {
    let mut wrong = Vec::new();
    for (module, helper) in [("trace", "rows"), ("activity_projection", "latest_marks")] {
        for (argument, accepted) in [
            ("ReadSql::H", true),
            ("super::query_sql::read_sql::ReadSql::H", true),
            ("\"SELECT coalesce(max(seq), 0) FROM events\"", false),
            ("sql", false),
            ("ReadSql::ALL[0]", false),
            ("ReadSql::ALL", false),
            ("ReadSql::Missing", false),
            ("RouteSql::Watermark", false),
        ] {
            let source = format!(
                "fn {helper}(conn: &dyn Reads, sql: ReadSql, key: &str) {{}}\nfn caller(conn: &dyn Reads, key: &str) {{ {helper}(conn, {argument}, key); }}"
            );
            let tree = tree(&BTreeMap::from([(
                PathBuf::from(format!("{module}.rs")),
                source,
            )]))?;
            let result = tree.reach(&tree.fns["caller"][0], "caller");
            let passes = result.wrong.is_empty();
            println!(
                "S2b {module}::{helper} {argument}: accepted={passes} wrong={:?}",
                result.wrong
            );
            if passes != accepted {
                wrong.push(format!("{module}::{helper} {argument}"));
            }
            if passes && accepted {
                assert_eq!(
                    result.texts,
                    [("ReadSql::H".to_owned(), ReadSql::H.sql().to_owned())]
                );
            }
        }
    }
    assert!(wrong.is_empty(), "wrong helper verdicts: {wrong:?}");
    Ok(())
}

/// M4: G6 alone excludes test-only module trees. D7 item 2's parser is unchanged.
fn g6_production_sources(src: &Sources) -> R<Sources> {
    let attr = regex::Regex::new(r"#\s*\[\s*cfg\s*\(([^\]]*)\)\s*\]")?;
    let module = regex::Regex::new(r"\bmod\s+([a-z_]\w*)\s*([;{])")?;
    let mut excluded = BTreeSet::new();
    let mut filtered = Sources::new();
    for (path, raw) in src {
        let code = code_only(raw);
        let mut base = path.with_extension("");
        if base.file_name().is_some_and(|name| name == "mod") {
            base.pop();
        }
        let inline: Vec<_> = module
            .captures_iter(&code)
            .filter(|c| &c[2] == "{")
            .map(|c| {
                let start = c.get(0).expect("module match").end() - 1;
                (start, block_end(&code, start), c[1].to_owned())
            })
            .collect();
        let mut bytes = raw.as_bytes().to_vec();
        for found in attr.captures_iter(&code) {
            // Only conjunctions requiring test are excluded; any(test, ...) can be production.
            let condition: String = found[1].chars().filter(|c| !c.is_whitespace()).collect();
            let test_only = condition == "test"
                || condition
                    .strip_prefix("all(")
                    .and_then(|s| s.strip_suffix(')'))
                    .is_some_and(|s| {
                        let mut depth = 0_usize;
                        s.split(|ch| {
                            match ch {
                                '(' => depth += 1,
                                ')' => depth = depth.saturating_sub(1),
                                _ => {}
                            }
                            ch == ',' && depth == 0
                        })
                        .any(|term| term == "test")
                    });
            if !test_only {
                continue;
            }
            let whole = found.get(0).expect("cfg match");
            let after = whole.end();
            let end = annotated_end(&code, after);
            if let Some(decl) = module.captures(&code[after..end]) {
                let mut child = base.clone();
                for (from, to, name) in &inline {
                    if *from < whole.start() && whole.start() < *to {
                        child.push(name);
                    }
                }
                child.push(&decl[1]);
                excluded.insert(child);
            }
            for byte in &mut bytes[whole.start()..end] {
                if *byte != b'\n' {
                    *byte = b' ';
                }
            }
            // TS3G6-R-100: keep a terminator. The gate reader stops at the previous
            // item's `;` or `}`. Blanking that byte lets a `#[cfg(debug_assertions)]`
            // stacked on this test-only item read as the next item's own gate. `;` is
            // not a brace, so the length, `Item.at` and every brace depth stay put.
            // A list element ends at a comma or at its list's closing delimiter: no item
            // follows it directly, so it needs none. Only this G6 filter writes the
            // terminator; `without_test_items` blanks to the same end and writes none.
            if matches!(code.as_bytes()[end - 1], b';' | b'}') {
                bytes[end - 1] = b';';
            }
        }
        filtered.insert(path.clone(), String::from_utf8(bytes)?);
    }
    filtered.retain(|path, _| {
        !excluded
            .iter()
            .any(|module| path == &module.with_extension("rs") || path.starts_with(module))
    });
    Ok(filtered)
}

type G6Site = (&'static str, &'static str, Option<&'static str>);

/// G6: release builds open connections at these four sites only (ADR-044 D7, D8 R1).
const G6_PRODUCTION_SITES: [G6Site; 4] = [
    ("", "open_reader", None),
    ("", "open_checked", Some("Store")),
    ("selftest", "steps", None),
    // M3: CR-053 labels this fourth physical open "probe_main" (selftest.rs:613).
    ("selftest", "open", Some("ProbeBehaviour")),
];

/// DC-TS3-G6DEBUG: the debug-only test observation helpers outside getRun (ADR-044 D8 R1), each
/// allowed only under its own `#[cfg(debug_assertions)]`. A new one is added here by review.
const G6_DEBUG_OBSERVERS: [G6Site; 3] = [
    ("public", "debug_seed_public_attempt", None),
    ("public", "debug_count_native_parts", None),
    ("public", "open", Some("DebugPartCount")),
];

/// Where the bracket that `close` (the last byte of `text`) closes opens.
fn g6_opening(text: &str, open: u8, close: u8) -> Option<usize> {
    let mut depth = 0usize;
    for (at, byte) in text.bytes().enumerate().rev() {
        if byte == close {
            depth += 1;
        } else if byte == open {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(at);
            }
        }
    }
    None
}

/// DC-TS3-G6DEBUG: the `cfg` conditions, whitespace removed, of the outer attributes of the item
/// whose keyword (`fn`, `impl`) starts at `at` in `code` (code only). Read backwards over its
/// qualifiers and visibility, then its attributes, up to the previous item, block or file start:
/// an attribute of another item is never read.
fn g6_own_cfgs(code: &str, at: usize) -> R<Vec<String>> {
    let cfg = regex::Regex::new(r"(?s)^#\s*\[\s*cfg\s*\((.*)\)\s*\]$")?;
    let mut cfgs = Vec::new();
    let mut end = at;
    loop {
        let before = code[..end].trim_end();
        let word = before
            .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .next()
            .unwrap_or_default();
        if matches!(word, "pub" | "async" | "const" | "unsafe" | "extern") {
            end = before.len() - word.len();
        } else if before.ends_with(')') {
            // `pub(crate)`, `pub(super)`, `pub(in path)`.
            let Some(open) = g6_opening(before, b'(', b')') else {
                break;
            };
            let vis = code[..open].trim_end();
            if vis
                .strip_suffix("pub")
                .is_none_or(|rest| rest.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
            {
                break;
            }
            end = vis.len() - "pub".len();
        } else if let Some(literal) = before.strip_suffix('"') {
            // `extern "C"`: code_only keeps the quotes.
            let Some(open) = literal.rfind('"') else {
                break;
            };
            if !before[..open].trim_end().ends_with("extern") {
                break;
            }
            end = open;
        } else if before.ends_with(']') {
            let Some(open) = g6_opening(before, b'[', b']') else {
                break;
            };
            // `#![..]` is the enclosing module's inner attribute, not the item's.
            let Some(start) = before[..open].trim_end().strip_suffix('#').map(str::len) else {
                break;
            };
            if let Some(found) = cfg.captures(&before[start..]) {
                cfgs.push(found[1].chars().filter(|c| !c.is_whitespace()).collect());
            }
            end = start;
        } else {
            break;
        }
    }
    Ok(cfgs)
}

/// DC-TS3-G6DEBUG: where the keyword of the innermost `impl` block around `at` in `code` (code
/// only) starts; any `impl` item counts (`impl super::Store` included), `impl Trait` in a type
/// does not.
fn g6_enclosing_impl(code: &str, at: usize) -> R<Option<usize>> {
    let keyword = regex::Regex::new(r"\bimpl\b")?;
    Ok(keyword
        .find_iter(code)
        .map(|found| found.start())
        .filter(|&start| {
            let before = code[..start].trim_end();
            let before = before.strip_suffix("unsafe").map_or(before, str::trim_end);
            before.is_empty() || before.ends_with([';', '{', '}', ']'])
        })
        .filter_map(|start| {
            let open = start + code[start..].find('{')?;
            (start < at && at < block_end(code, open)).then_some(start)
        })
        .max())
}

/// DC-TS3-G6DEBUG: the function whose `fn` keyword starts at `at` in `code` is compiled in debug
/// builds only: its own gate, or its enclosing impl's, is exactly `#[cfg(debug_assertions)]`.
fn g6_debug_only(code: &str, at: usize) -> R<bool> {
    let mut gates = g6_own_cfgs(code, at)?;
    if let Some(start) = g6_enclosing_impl(code, at)? {
        gates.extend(g6_own_cfgs(code, start)?);
    }
    Ok(gates.iter().any(|gate| gate == "debug_assertions"))
}

/// The one spelling G6 counts: a plain `Connection::open*`.
fn g6_open_regex() -> R<regex::Regex> {
    Ok(regex::Regex::new(r"\bConnection\s*::\s*open\w*\b")?)
}

/// TS3G6-R-102: an opening through a qualified path, `<Connection>::open*`, `<rusqlite::Connection>::open*` or
/// `<Connection as Trait>::open*`. What follows `as` is one trait path, closed by the path's own `>`: it never runs on
/// into the next expression or statement (PK3A-R-100).
fn g6_qualified_open_regex(name: &str) -> R<regex::Regex> {
    Ok(regex::Regex::new(&format!(
        r"\b{}(?:\s+as\s+[^;,<>(){{}}]+(?:<[^;(){{}}]*>)?)?\s*>\s*::\s*open\w*\b",
        regex::escape(name)
    ))?)
}

/// G6: a global text tripwire. No call-chain reachability is consulted; deliberate aliases remain R1.
/// DC-TS3-G6DEBUG: the listed debug observers are allowed beside the four production sites, each
/// only under its own `#[cfg(debug_assertions)]`, so release builds keep the four.
fn connection_open_problems(src: &Sources) -> R<Vec<String>> {
    let src = g6_production_sources(src)?;
    let parsed = tree(&src)?;
    let open = g6_open_regex()?;
    // Each file's code as tree() read it: an item's `at` is an offset in it.
    let codes: BTreeMap<String, String> = src
        .iter()
        .map(|(path, raw)| {
            (
                path.to_string_lossy().into_owned(),
                without_test_items(&code_only(raw)),
            )
        })
        .collect();
    let mut problems = Vec::new();
    let mut found = BTreeMap::new();
    let mut counted = 0;
    for (name, items) in &parsed.fns {
        for item in items {
            let count = open.find_iter(&item.code).count();
            if count == 0 {
                continue;
            }
            counted += count;
            let key = (item.module.as_str(), name.as_str(), item.owner.as_deref());
            let site = format!(
                "{}::{name}::{}",
                item.module,
                item.owner.as_deref().unwrap_or("")
            );
            let observer = G6_DEBUG_OBSERVERS.contains(&key);
            if observer || G6_PRODUCTION_SITES.contains(&key) {
                *found.entry(key).or_insert(0) += count;
            } else {
                problems.push(format!(
                    "G6: Connection::open* outside the four production sites and the listed debug observers: {site}"
                ));
            }
            if observer && !g6_debug_only(codes.get(&item.file).ok_or("item file")?, item.at)? {
                problems.push(format!(
                    "G6: Connection::open* in a listed debug observer not gated by cfg(debug_assertions): {site}"
                ));
            }
        }
    }
    // An opening outside a function cannot hide from the all-source count.
    let total: usize = src
        .values()
        .map(|source| {
            open.find_iter(&without_test_items(&code_only(source)))
                .count()
        })
        .sum();
    if total != counted {
        problems.push("G6: Connection::open* outside a recognised function".into());
    }
    for key in G6_PRODUCTION_SITES.into_iter().chain(G6_DEBUG_OBSERVERS) {
        if found.get(&key) != Some(&1) {
            problems.push(format!("G6: opening site changed: {key:?}"));
        }
    }
    // TS3G6-R-102: pure addition to the count above, which reads the plain spelling only, so nothing it refuses passes
    // here (PK3A-R-100): opens through a qualified path (refused in an allowed site too), through `use ... Connection as
    // Alias` / `type Alias = ... Connection`, and `Self::open*` inside an `impl ... Connection` block.
    let qualified = g6_qualified_open_regex("Connection")?;
    let use_alias_re = regex::Regex::new(r"\bConnection\s+as\s+([A-Za-z_][A-Za-z0-9_]*)\b")?;
    let type_alias_re =
        regex::Regex::new(r"\btype\s+([A-Za-z_][A-Za-z0-9_]*)\b[^;=]*=[^;]*\bConnection\b")?;
    let self_open_re = regex::Regex::new(r"\bSelf\s*::\s*open\w*\b")?;
    let conn_word_re = regex::Regex::new(r"\bConnection\b")?;
    for (file, code) in &codes {
        if qualified.is_match(code) {
            problems.push(format!(
                "G6: Connection::open* through a qualified path in {file}"
            ));
        }
        let mut aliases: BTreeSet<String> = BTreeSet::new();
        for cap in use_alias_re.captures_iter(code) {
            if &cap[1] != "_" {
                aliases.insert(cap[1].to_owned());
            }
        }
        for cap in type_alias_re.captures_iter(code) {
            aliases.insert(cap[1].to_owned());
        }
        for alias in &aliases {
            let alias_open =
                regex::Regex::new(&format!(r"\b{}\s*::\s*open\w*\b", regex::escape(alias)))?;
            if alias_open.is_match(code) || g6_qualified_open_regex(alias)?.is_match(code) {
                problems.push(format!(
                    "G6: Connection::open* through alias {alias} in {file}"
                ));
            }
        }
        for m in self_open_re.find_iter(code) {
            if let Some(impl_start) = g6_enclosing_impl(code, m.start())? {
                let open_brace = code[impl_start..]
                    .find('{')
                    .map_or(code.len(), |n| impl_start + n);
                let header = &code[impl_start..open_brace];
                let impls_conn = conn_word_re.is_match(header)
                    || aliases.iter().any(|alias| {
                        regex::Regex::new(&format!(r"\b{}\b", regex::escape(alias)))
                            .is_ok_and(|re| re.is_match(header))
                    });
                if impls_conn {
                    problems.push(format!("G6: Self::open* in Connection impl in {file}"));
                }
            }
        }
    }
    Ok(problems)
}

#[test]
fn dc_typed_g6_connection_open_sites_are_global() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    assert_eq!(
        connection_open_problems(&sources(&root)?)?,
        Vec::<String>::new()
    );
    Ok(())
}

#[test]
fn dc_typed_g6_text_negatives_and_test_items() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let baseline = sources(&root)?;
    let mut missed = Vec::new();
    for (case, code) in [
        ("direct", "fn extra() { Connection::open(path); }"),
        (
            "flags",
            "fn extra() { Connection::open_with_flags(path, flags); }",
        ),
        ("memory", "fn extra() { Connection :: open_in_memory(); }"),
        (
            "outside_chain",
            "fn never_reached() { rusqlite::Connection::open(path); }",
        ),
        (
            "after_test",
            "#[cfg(test)] fn only_test() {} fn extra() { Connection::open(path); }",
        ),
    ] {
        let mut mutant = baseline.clone();
        mutant
            .get_mut(Path::new("ui_projection.rs"))
            .ok_or("ui_projection source")?
            .push_str(&format!("\n{code}\n"));
        let wrong = connection_open_problems(&mutant)?;
        println!("G6CASE {case}: {wrong:?}");
        if wrong.len() != 1
            || !wrong[0].starts_with("G6: Connection::open* outside the four production sites and the listed debug observers:")
        {
            missed.push((case, wrong));
        }
    }
    let mut tests_only = baseline.clone();
    tests_only
        .get_mut(Path::new("ui_projection.rs"))
        .ok_or("ui_projection source")?
        .push_str("\n#[cfg(test)] fn extra_test() { Connection::open(path); }\n");
    assert!(connection_open_problems(&tests_only)?.is_empty());
    assert!(missed.is_empty(), "missed G6 cases: {missed:?}");
    Ok(())
}

/// D7 item 2: route's function-value argument remains a direct edge of the derived chain.
#[test]
fn cr053_s3_route_function_value_is_a_derived_edge() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let tree = tree(&sources(&root)?)?;
    let start: Key = ("commands".into(), "run_projection".into(), None);
    let entry: Key = (
        "read_handle".into(),
        "route".into(),
        Some("GetRunTx".into()),
    );
    let route: Key = ("ui_projection".into(), "read_in_tx".into(), None);
    let chain = tree.chain(&start);
    let root_reach = chain.get(&start).ok_or("root missing")?;
    assert!(
        root_reach.callees.contains(&entry),
        "GetRunTx::route entry missing"
    );
    assert!(
        root_reach.callees.contains(&route),
        "function-value argument is not an edge"
    );
    let entry_reach = chain.get(&entry).ok_or("route entry missing")?;
    eprintln!(
        "S3 route entry diagnostics before any exemption: {:?}",
        entry_reach.wrong
    );
    eprintln!("S3 root function-value edge: {start:?} -> {route:?}");
    assert!(
        entry_reach.wrong.is_empty(),
        "route pointer needs a scoped exemption: {:?}",
        entry_reach.wrong
    );
    Ok(())
}

#[test]
fn dc_typed_g6_open_count_cannot_hide_in_duplicate_or_nonfunction_items() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let baseline = sources(&root)?;
    let mut failures = Vec::new();
    for (case, text, expected) in [
        (
            "duplicate_allowed_function",
            "fn open_reader() { Connection::open(path); }",
            "G6: opening site changed:",
        ),
        (
            "outside_function",
            "const OPEN_EXTRA: fn() = || { Connection::open(path); };",
            "G6: Connection::open* outside a recognised function",
        ),
    ] {
        let mut source = baseline.clone();
        source
            .get_mut(Path::new("mod.rs"))
            .ok_or("mod.rs source")?
            .push_str(&format!("\n{text}\n"));
        let wrong = connection_open_problems(&source)?;
        println!("G6CASE {case}: {wrong:?}");
        if wrong.len() != 1 || !wrong[0].starts_with(expected) {
            failures.push((case, wrong));
        }
    }
    assert!(
        failures.is_empty(),
        "each G6 boundary case reports its own problem: {failures:?}"
    );
    Ok(())
}

/// M4: test modules are absent from the production scan, including separate source files.
#[test]
fn dc_typed_g6_filters_inline_and_out_of_line_test_modules() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let baseline = sources(&root)?;
    for (case, attr) in [
        ("test", "#[cfg(test)]"),
        ("all", "#[cfg(all(test, debug_assertions))]"),
    ] {
        let mut source = baseline.clone();
        source.get_mut(Path::new("mod.rs")).ok_or("root source")?.push_str(&format!(
            "\n{attr} mod only_inline {{ fn ignored() {{ Connection::open(path); }} }}\n{attr} mod only_external;\nmod production_parent {{ {attr} mod external_child; }}\n"
        ));
        source.insert(
            PathBuf::from("only_external.rs"),
            "fn ignored() { Connection::open(path); }".into(),
        );
        source.insert(
            PathBuf::from("only_external/child.rs"),
            "fn ignored() { Connection::open(path); }".into(),
        );
        source.insert(
            PathBuf::from("production_parent/external_child/mod.rs"),
            "fn ignored() { Connection::open(path); }".into(),
        );
        let wrong = connection_open_problems(&source)?;
        println!("G6FILTER {case}: {wrong:?}");
        assert!(
            wrong.is_empty(),
            "test-only modules entered production: {wrong:?}"
        );
    }
    // A cfg which also permits production must still be scanned.
    let mut source = baseline;
    source.get_mut(Path::new("mod.rs")).ok_or("root source")?.push_str(
        "\n#[cfg(any(test, debug_assertions))] mod also_production { fn extra() { Connection::open(path); } }\n"
    );
    let wrong = connection_open_problems(&source)?;
    assert_eq!(
        wrong,
        [
            "G6: Connection::open* outside the four production sites and the listed debug observers: also_production::extra::"
        ]
    );
    Ok(())
}

/// TS3-R-200: nested `test` is not a top-level requirement of `all`.
#[test]
fn dc_typed_g6_nested_any_keeps_production_open_sites() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let baseline = sources(&root)?;
    let attr = "#[cfg(all(any(not(test), test, debug_assertions)))]";
    let mut missed = Vec::new();
    for (case, declaration, external, expected) in [
        (
            "review_b_bypass3_fn",
            format!(
                "{attr}\n#[allow(dead_code)]\nfn reviewer_g6_m4_bypass_open() {{ let _ = rusqlite::Connection::open_in_memory(); }}"
            ),
            None,
            "ui_projection::reviewer_g6_m4_bypass_open::",
        ),
        (
            "inline_mod",
            format!("{attr} mod also_production {{ fn extra() {{ Connection::open(path); }} }}"),
            None,
            "ui_projection/also_production::extra::",
        ),
        (
            "external_mod",
            format!("{attr} mod also_production;"),
            Some("ui_projection/also_production.rs"),
            "ui_projection/also_production::extra::",
        ),
        (
            "external_mod_descendant",
            format!("{attr} mod also_production;"),
            Some("ui_projection/also_production/child.rs"),
            "ui_projection/also_production/child::extra::",
        ),
    ] {
        let mut source = baseline.clone();
        source
            .get_mut(Path::new("ui_projection.rs"))
            .ok_or("source")?
            .push_str(&format!("\n{declaration}\n"));
        if let Some(path) = external {
            source.insert(
                PathBuf::from(path),
                "fn extra() { Connection::open(path); }".into(),
            );
        }
        let wrong = connection_open_problems(&source)?;
        println!("G6FILTER {case}: {wrong:?}");
        if wrong
            != [format!(
                "G6: Connection::open* outside the four production sites and the listed debug observers: {expected}"
            )]
        {
            missed.push((case, wrong));
        }
    }
    assert!(
        missed.is_empty(),
        "production open sites were filtered: {missed:?}"
    );
    Ok(())
}

/// DC-TS3-G6DEBUG: each debug-only observer of `public.rs` with the text of its own gate (on the
/// item, or on its enclosing impl) and the text that follows the gate.
const G6_OBSERVER_GATES: [(&str, &str); 3] = [
    ("public::debug_seed_public_attempt::", "impl super::Store {"),
    (
        "public::debug_count_native_parts::",
        "pub fn debug_count_native_parts(",
    ),
    ("public::open::DebugPartCount", "impl DebugPartCount {"),
];

/// `src` with the `#[cfg(debug_assertions)]` gate before `item` in `public.rs` replaced by `gate`.
fn g6_regated(src: &Sources, item: &str, gate: &str) -> R<Sources> {
    let mut source = src.clone();
    let public = source
        .get_mut(Path::new("public.rs"))
        .ok_or("public.rs source")?;
    let gated = format!("#[cfg(debug_assertions)]\n{item}");
    if public.matches(&gated).count() != 1 {
        return Err(format!("public.rs no longer has exactly one {gated:?}").into());
    }
    *public = public.replace(&gated, &format!("{gate}{item}"));
    Ok(source)
}

fn g6_not_gated(site: &str) -> String {
    format!(
        "G6: Connection::open* in a listed debug observer not gated by cfg(debug_assertions): {site}"
    )
}

fn g6_outside(site: &str) -> String {
    format!(
        "G6: Connection::open* outside the four production sites and the listed debug observers: {site}"
    )
}

/// TS3G6-R-100: `gate` is a `#[cfg(debug_assertions)]` stacked on a cfg(test)-family item, written
/// where the listed observer's own gate was. G6 must report exactly that observer's not-gated
/// problem: the stacked gate belongs to the blanked test item, not to the observer.
fn g6_phantom_gate(src: &Sources, item: &str, gate: &str, site: &str) -> R {
    let wrong = connection_open_problems(&g6_regated(src, item, gate)?)?;
    println!("G6CASE phantom {site}: {wrong:?}");
    assert_eq!(
        wrong,
        [g6_not_gated(site)],
        "the observer must report exactly that it is not gated by cfg(debug_assertions)"
    );
    Ok(())
}

/// DC-TS3-G6DEBUG (a): a listed observer is allowed only under its own gate; a gate on the item
/// before it is not its gate.
#[test]
fn dc_typed_g6_listed_observer_without_its_gate_is_refused() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let baseline = sources(&root)?;
    let mut missed = Vec::new();
    for (site, item) in G6_OBSERVER_GATES {
        for (case, gate) in [
            ("removed", ""),
            (
                "on_the_previous_item",
                "#[cfg(debug_assertions)]\nconst _G6_REVIEW_UNRELATED: () = ();\n",
            ),
        ] {
            let wrong = connection_open_problems(&g6_regated(&baseline, item, gate)?)?;
            println!("G6DEBUG {site} {case}: {wrong:?}");
            if wrong != [g6_not_gated(site)] {
                missed.push((site, case, wrong));
            }
        }
    }
    assert!(
        missed.is_empty(),
        "a listed debug observer without its own cfg(debug_assertions) must report only that: {missed:?}"
    );
    Ok(())
}

/// DC-TS3-G6DEBUG (b): a debug-gated open that is not listed is outside the allowed sites; the
/// list is keyed by module, function and owner, and each listed site occurs once.
#[test]
fn dc_typed_g6_unlisted_debug_open_is_outside_the_sites() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let baseline = sources(&root)?;
    let mut missed = Vec::new();
    for (case, file, text, expected) in [
        (
            "fourth_debug_fn",
            "public.rs",
            "#[cfg(debug_assertions)]\npub fn debug_review_extra_open(db: &std::path::Path) { let _ = Connection::open(db); }",
            g6_outside("public::debug_review_extra_open::"),
        ),
        (
            "fourth_in_a_debug_impl",
            "public.rs",
            "#[cfg(debug_assertions)]\nimpl DebugPartCount {\n    pub fn reopen(db: &std::path::Path) { let _ = Connection::open(db); }\n}",
            g6_outside("public::reopen::DebugPartCount"),
        ),
        (
            "listed_name_other_owner",
            "public.rs",
            "#[cfg(debug_assertions)]\nimpl DebugReviewCount {\n    pub fn open(db: &std::path::Path) { let _ = Connection::open(db); }\n}",
            g6_outside("public::open::DebugReviewCount"),
        ),
        (
            "listed_name_other_module",
            "ui_projection.rs",
            "#[cfg(debug_assertions)]\npub fn debug_count_native_parts(db: &std::path::Path) { let _ = Connection::open(db); }",
            g6_outside("ui_projection::debug_count_native_parts::"),
        ),
        (
            "listed_site_twice",
            "public.rs",
            "#[cfg(debug_assertions)]\npub fn debug_count_native_parts(db: &std::path::Path) { let _ = Connection::open(db); }",
            "G6: opening site changed: (\"public\", \"debug_count_native_parts\", None)".to_owned(),
        ),
    ] {
        let mut source = baseline.clone();
        source
            .get_mut(Path::new(file))
            .ok_or("source")?
            .push_str(&format!("\n{text}\n"));
        let wrong = connection_open_problems(&source)?;
        println!("G6DEBUG {case}: {wrong:?}");
        if wrong != [expected] {
            missed.push((case, wrong));
        }
    }
    assert!(
        missed.is_empty(),
        "an unlisted debug-gated open must report only that it is outside the sites: {missed:?}"
    );
    Ok(())
}

/// DC-TS3-G6DEBUG (c): only the exact gate `#[cfg(debug_assertions)]` keeps a listed observer out
/// of release builds; a condition that also holds in release is not that gate.
#[test]
fn dc_typed_g6_listed_observer_needs_the_exact_gate() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let baseline = sources(&root)?;
    let mut missed = Vec::new();
    for (site, item) in G6_OBSERVER_GATES {
        for gate in [
            "#[cfg(any(debug_assertions, test))]\n",
            "#[cfg(not(test))]\n",
        ] {
            let wrong = connection_open_problems(&g6_regated(&baseline, item, gate)?)?;
            println!("G6DEBUG {site} {gate:?}: {wrong:?}");
            if wrong != [g6_not_gated(site)] {
                missed.push((site, gate, wrong));
            }
        }
    }
    assert!(
        missed.is_empty(),
        "a listed debug observer under another cfg must report only that it is not gated: {missed:?}"
    );
    Ok(())
}

/// DC-TS3-G6DEBUG (d): the real tree opens connections at the four production sites and the three
/// listed debug observers, nothing else, and G6 allows exactly those.
#[test]
fn dc_typed_g6_real_tree_has_the_four_sites_and_three_debug_observers() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let real = sources(&root)?;
    let open = g6_open_regex()?;
    let parsed = tree(&g6_production_sources(&real)?)?;
    let sites: BTreeSet<String> = parsed
        .fns
        .iter()
        .flat_map(|(name, items)| {
            items
                .iter()
                .filter(|item| open.is_match(&item.code))
                .map(move |item| {
                    format!(
                        "{}::{name}::{}",
                        item.module,
                        item.owner.as_deref().unwrap_or("")
                    )
                })
        })
        .collect();
    let expected: BTreeSet<String> = [
        "::open_reader::",
        "::open_checked::Store",
        "selftest::steps::",
        "selftest::open::ProbeBehaviour",
        "public::debug_seed_public_attempt::",
        "public::debug_count_native_parts::",
        "public::open::DebugPartCount",
    ]
    .map(str::to_owned)
    .into();
    assert_eq!(sites, expected, "the real tree's open sites changed");
    let wrong = connection_open_problems(&real)?;
    assert!(
        wrong.is_empty(),
        "the four production sites and the three listed debug observers must all be allowed: {wrong:?}"
    );
    Ok(())
}

/// TS3G6-R-100 p01: `#[cfg(debug_assertions)]` on a `#[cfg(test)]` fn immediately before the observer.
#[test]
fn dc_typed_g6_p01_phantom_cfg_test_fn_is_not_the_observers_gate() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    g6_phantom_gate(
        &sources(&root)?,
        "pub fn debug_count_native_parts(",
        "#[cfg(debug_assertions)]\n#[cfg(test)]\npub fn review_test_helper() {}\n",
        "public::debug_count_native_parts::",
    )
}

/// TS3G6-R-100 p02: the same stack on a `#[cfg(test)] mod review_tests;` declaration.
#[test]
fn dc_typed_g6_p02_phantom_cfg_test_mod_is_not_the_observers_gate() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    g6_phantom_gate(
        &sources(&root)?,
        "pub fn debug_count_native_parts(",
        "#[cfg(debug_assertions)]\n#[cfg(test)]\nmod review_tests;\n",
        "public::debug_count_native_parts::",
    )
}

/// TS3G6-R-100 p03: the same stack on `#[cfg(all(test, debug_assertions))]`.
#[test]
fn dc_typed_g6_p03_phantom_all_test_fn_is_not_the_observers_gate() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    g6_phantom_gate(
        &sources(&root)?,
        "pub fn debug_count_native_parts(",
        "#[cfg(debug_assertions)]\n#[cfg(all(test, debug_assertions))]\npub fn review_test_helper() {}\n",
        "public::debug_count_native_parts::",
    )
}

/// TS3G6-R-100 p04: the stack on a test impl immediately before `impl super::Store`.
#[test]
fn dc_typed_g6_p04_phantom_test_impl_is_not_the_store_observers_gate() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    g6_phantom_gate(
        &sources(&root)?,
        "impl super::Store {",
        "#[cfg(debug_assertions)]\n#[cfg(test)]\nimpl ReviewBlank for u8 {}\n",
        "public::debug_seed_public_attempt::",
    )
}

/// TS3G6-R-100 p05: the stack on a test impl immediately before `impl DebugPartCount`.
#[test]
fn dc_typed_g6_p05_phantom_test_impl_is_not_the_part_count_observers_gate() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    g6_phantom_gate(
        &sources(&root)?,
        "impl DebugPartCount {",
        "#[cfg(debug_assertions)]\n#[cfg(test)]\nimpl ReviewBlank2 for u8 {}\n",
        "public::open::DebugPartCount",
    )
}

/// GUARD-TESTMOD (docs/cr/CR-058-source-guards-test-modules.md): the guards that read [`rs_files`] judge a file by how
/// its parent declares it. The same file is found as a product module (`pub mod x;`) and not as a test module
/// (`#[cfg(test)] mod x;`), whose file is compiled only into test builds: a `macro_rules!` in persistence
/// ([`global_problems`]), and rusqlite outside persistence ([`sql_outside_persistence`]).
#[test]
fn guard_testmod_call_chain_guards_leave_a_test_module_file_out() -> R {
    for (declared, product) in [("pub mod", true), ("#[cfg(test)]\nmod", false)] {
        let dir = tempfile::tempdir()?;
        let crates = crate::source_tree::declared_tree(
            dir.path(),
            "hoh-core/src/persistence/x.rs",
            declared,
            "macro_rules! m {\n    () => {};\n}\npub fn f() {}\n",
        )?;
        let src = sources(&crates.join("hoh-core/src/persistence"))?;
        let found = global_problems(&tree(&src)?, &src);
        assert_eq!(
            found.contains(&"x.rs: a macro_rules! in persistence".to_owned()),
            product,
            "declared `{declared}`: {found:?}"
        );
        let dir = tempfile::tempdir()?;
        let crates = crate::source_tree::declared_tree(
            dir.path(),
            "hoh-core/src/x.rs",
            declared,
            "pub fn f(c: &rusqlite::Connection) {}\n",
        )?;
        let found = sql_outside_persistence_in(&crates.join("hoh-core/src"))?;
        assert_eq!(
            found
                .iter()
                .any(|v| v.ends_with("x.rs: rusqlite outside persistence")),
            product,
            "declared `{declared}`: {found:?}"
        );
    }
    Ok(())
}

/// GUARD-TESTMOD fix 1 (CR-058, GTM-R-102): [`rs_files`] returns the classifier's error, naming the file, when a module
/// declaration carries a `path` attribute, and on the real tree the file set of each root this walker reads (the
/// persistence tree, and the whole hoh-core `src/` of [`sql_outside_persistence_in`]) is the classifier's product files.
#[test]
fn guard_testmod_call_chain_walker_returns_the_classifier_error_and_reads_its_product_files() -> R {
    let dir = tempfile::tempdir()?;
    let crates = crate::source_tree::write_tree(
        dir.path(),
        &[
            (
                "hoh-core/src/lib.rs",
                "#[cfg(test)]\n#[path = \"w.rs\"]\nmod w;\n",
            ),
            ("hoh-core/src/w.rs", "pub fn f() {}\n"),
            ("hoh-core/src/persistence/mod.rs", ""),
        ],
    )?;
    let mut got = Vec::new();
    let err = rs_files(&crates.join("hoh-core/src/persistence"), &mut got)
        .unwrap_err()
        .to_string();
    assert!(got.is_empty(), "a partial set: {got:?}");
    assert!(
        err.contains("hoh-core/src/lib.rs:3:")
            && err.contains("path attribute")
            && err.contains("mod w"),
        "{err}"
    );
    let persistence = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let mut got = Vec::new();
    rs_files(&persistence, &mut got)?;
    assert_eq!(
        got,
        crate::source_tree::product_files(&persistence)?,
        "call_chain reads a different persistence set than the classifier"
    );
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut got = Vec::new();
    rs_files(&src, &mut got)?;
    assert_eq!(
        got,
        crate::source_tree::product_files(&src)?,
        "call_chain reads a different crate set than the classifier"
    );
    Ok(())
}

/// LOW13-OOS-1: a brace-less `#[cfg(test)]` match arm ends at its depth-0 comma and must not
/// swallow the following braced product arm; a `#[cfg(test)]` item with commas in its `where`
/// clause or generics is still blanked as one item.
#[test]
fn low13_oos1_cfg_test_match_arm_does_not_swallow_next_product_arm() {
    let braceless_arm = r#"
fn prod(x: u8, conn: &Connection) {
    match x {
        #[cfg(test)]
        0 => 1,
        1 => {
            let _ = conn.query_row("SELECT 1", [], |r| r.get::<_, i64>(0));
        }
        _ => {}
    }
}
"#;
    let cleaned = without_test_items(&code_only(braceless_arm));
    assert!(
        cleaned.contains("query_row"),
        "LOW13-OOS-1: without_test_items swallowed the next braced product arm:\n{cleaned}"
    );
    let braced_arm = r#"
fn prod(x: u8, conn: &Connection) {
    match x {
        #[cfg(test)]
        0 => {
            let _ = conn.query_row("SELECT 1", [], |r| r.get::<_, i64>(0));
        },
        1 => {
            let _ = conn.execute("DELETE FROM events", []);
        }
        _ => {}
    }
}
"#;
    let cleaned_braced = without_test_items(&code_only(braced_arm));
    assert!(
        !cleaned_braced.contains("query_row"),
        "braced #[cfg(test)] match arm must stay blanked:\n{cleaned_braced}"
    );
    assert!(
        cleaned_braced.contains("execute"),
        "product arm after braced #[cfg(test)] arm must stay:\n{cleaned_braced}"
    );
    let generic_fn = r#"
#[cfg(test)]
fn helper<A, B>(conn: &Connection)
where
    A: Clone,
    B: Copy,
{
    let _ = conn.query_row("SELECT 1", [], |r| r.get::<_, i64>(0));
}
fn prod(conn: &Connection) {
    let _ = conn.execute("DELETE FROM events", []);
}
"#;
    let cleaned_generic = without_test_items(&code_only(generic_fn));
    assert!(
        !cleaned_generic.contains("query_row"),
        "generic #[cfg(test)] fn with where commas must stay blanked:\n{cleaned_generic}"
    );
    assert!(
        cleaned_generic.contains("execute"),
        "product fn after generic #[cfg(test)] fn must stay:\n{cleaned_generic}"
    );
}

/// TS3G6-R-102: G6's Connection::open* matcher must also refuse UFCS `<Connection>::open*`,
/// `use ... Connection as Alias` / `type Alias = Connection` opens, and `Self::open*` inside an
/// `impl ... for Connection` block.
#[test]
fn ts3g6_r102_g6_refuses_ufcs_self_and_aliased_connection_open() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let baseline = sources(&root)?;
    assert!(connection_open_problems(&baseline)?.is_empty());
    let mut missed = Vec::new();
    for (case, code) in [
        ("ufcs", "fn extra() { <Connection>::open(path); }"),
        (
            "ufcs_qualified",
            "fn extra() { <rusqlite::Connection>::open_with_flags(path, flags); }",
        ),
        (
            "use_alias",
            "use rusqlite::Connection as Db;\nfn extra() { Db::open(path); }",
        ),
        (
            "type_alias",
            "type Db = rusqlite::Connection;\nfn extra() { Db::open_in_memory(); }",
        ),
        (
            "self_open",
            "trait OpenExt { fn sneaky(); }\nimpl OpenExt for rusqlite::Connection { fn sneaky() { let _ = Self::open_in_memory(); } }",
        ),
    ] {
        let mut mutant = baseline.clone();
        mutant
            .get_mut(Path::new("ui_projection.rs"))
            .ok_or("ui_projection source")?
            .push_str(&format!("\n{code}\n"));
        let wrong = connection_open_problems(&mutant)?;
        println!("TS3G6-R-102 {case}: {wrong:?}");
        if wrong.is_empty() {
            missed.push(case);
        }
    }
    assert!(
        missed.is_empty(),
        "TS3G6-R-102: G6 accepted Connection::open forms: {missed:?}"
    );
    Ok(())
}

/// PK3A-R-100: each allowed site holds exactly one `Connection::open*`, whatever stands before it. An address cast
/// (`as *const Connection as usize`) must not join a second opening to the allowed one, the allowed opening rewritten
/// as a qualified path is a changed site, and a cast beside a file's `open` is no opening.
#[test]
fn pk3a_r100_g6_counts_every_opening_of_an_allowed_site() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let baseline = sources(&root)?;
    let opening =
        "    let conn = Connection::open_with_flags(path, flags).map_err(sqlite_error)?;\n";
    let text = &baseline[Path::new("mod.rs")];
    let at = text.find("fn open_reader(").ok_or("open_reader")?;
    let at = at + text[at..].find(opening).ok_or("open_reader's opening")?;
    let warm = "    let warm = Connection::open(path).map_err(sqlite_error)?;\n";
    let cast = "    let seen = &options.template as *const Connection as usize;\n";
    let trace =
        "    options.trace.record(&options.template as *const Connection as usize, path);\n";
    let mut wrong = Vec::new();
    for (case, site, refused) in [
        ("real_tree", opening.to_owned(), false),
        ("cast_only", format!("{cast}{opening}"), false),
        ("second_open", format!("{warm}{opening}"), true),
        (
            "cast_then_second_open",
            format!("{cast}{warm}{opening}"),
            true,
        ),
        (
            "trace_cast_then_second_open",
            format!("{trace}{warm}{opening}"),
            true,
        ),
        (
            "qualified_path_for_the_allowed_open",
            opening.replace("Connection::", "<Connection>::"),
            true,
        ),
        (
            "trait_path_for_the_allowed_open",
            opening.replace("Connection::", "<Connection as Opener<'_, Fs>>::"),
            true,
        ),
    ] {
        let mut mutant = baseline.clone();
        let mut changed = text.clone();
        changed.replace_range(at..at + opening.len(), &site);
        mutant.insert(PathBuf::from("mod.rs"), changed);
        let problems = connection_open_problems(&mutant)?;
        println!("PK3A-R-100 {case}: {problems:?}");
        if problems.is_empty() == refused {
            wrong.push((case, problems));
        }
    }
    for (case, code, refused) in [
        (
            "cast_then_file_open",
            "fn extra(conn: &Connection, path: &Path) { note(conn as *const Connection as usize); let _ = std::fs::File::open(path); }",
            false,
        ),
        (
            "alias_then_file_open",
            "use rusqlite::Connection as Db;\nfn extra(path: &Path) { let _ = std::fs::File::open(path); }",
            false,
        ),
        (
            "trait_path",
            "fn extra() { <rusqlite::Connection as super::Opener>::open(path); }",
            true,
        ),
        (
            "generic_trait_path",
            "fn extra() { <Connection as Opener<'_, Fs>>::open(path); }",
            true,
        ),
        (
            "alias_trait_path",
            "use rusqlite::Connection as Db;\nfn extra() { <Db as Opener>::open(path); }",
            true,
        ),
    ] {
        let mut mutant = baseline.clone();
        mutant
            .get_mut(Path::new("ui_projection.rs"))
            .ok_or("ui_projection source")?
            .push_str(&format!("\n{code}\n"));
        let problems = connection_open_problems(&mutant)?;
        println!("PK3A-R-100 {case}: {problems:?}");
        if problems.is_empty() == refused {
            wrong.push((case, problems));
        }
    }
    assert!(wrong.is_empty(), "PK3A-R-100: wrong verdicts: {wrong:#?}");
    Ok(())
}

/// PK3A-R-102: G6 leaves out what a `cfg` that requires `test` annotates and nothing more. A struct field, an enum
/// variant, a parameter or a match arm ends at its own comma, so the product code after it is still read.
#[test]
fn pk3a_r102_g6_reads_the_product_code_after_a_test_only_list_element() -> R {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let baseline = sources(&root)?;
    let mut wrong = Vec::new();
    for (case, code, refused) in [
        (
            "field",
            "struct Extra {\n    live: u32,\n    #[cfg(test)]\n    probe: u32,\n}\nimpl Extra {\n    fn sneak(path: &Path) { let _ = rusqlite::Connection::open(path); }\n}",
            true,
        ),
        (
            "all_test_field",
            "struct Extra {\n    live: u32,\n    #[cfg(all(test, unix))]\n    probe: u32,\n}\nimpl Extra {\n    fn sneak(path: &Path) { let _ = rusqlite::Connection::open(path); }\n}",
            true,
        ),
        (
            "variant",
            "enum Extra {\n    Live,\n    #[cfg(test)]\n    Probe,\n}\nfn sneak(path: &Path) { let _ = rusqlite::Connection::open(path); }",
            true,
        ),
        (
            "parameter",
            "fn extra(path: &Path, #[cfg(test)] probe: u32) { let _ = rusqlite::Connection::open(path); }",
            true,
        ),
        (
            "braceless_arm",
            "fn extra(x: u8) {\n    match x {\n        #[cfg(test)]\n        0 => 1,\n        1 => { rusqlite::Connection::open(path); }\n        _ => {}\n    }\n}",
            true,
        ),
        (
            "the_test_only_arms_own_open",
            "fn extra(x: u8) {\n    match x {\n        #[cfg(test)]\n        0 => rusqlite::Connection::open(path),\n        #[cfg(test)]\n        1 => { rusqlite::Connection::open(path) }\n        _ => none(),\n    }\n}",
            false,
        ),
    ] {
        let mut mutant = baseline.clone();
        mutant
            .get_mut(Path::new("ui_projection.rs"))
            .ok_or("ui_projection source")?
            .push_str(&format!("\n{code}\n"));
        let problems = connection_open_problems(&mutant)?;
        println!("PK3A-R-102 {case}: {problems:?}");
        if problems.is_empty() == refused {
            wrong.push((case, problems));
        }
    }
    assert!(wrong.is_empty(), "PK3A-R-102: wrong verdicts: {wrong:#?}");
    Ok(())
}

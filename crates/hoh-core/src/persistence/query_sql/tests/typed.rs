//! ADR-044 G2 parts 1, 3, 4 and 5 (DC-CR046-TYPED S1): tripwires over the trusted files of getRun's read path
//! (§0). Part 1: read_sql.rs is D2's whole-file template. Part 3: the parent files hold the plain declaration lines.
//! Part 4: read_handle.rs is pinned by its digest and its shape. Part 5: the REGISTER files have no build-dependent
//! code and every RouteSql text is one whole literal of one of them. They catch an accidental edit of the trusted base;
//! a deliberate or obfuscated edit is residual R6, covered by two reviewers on every such diff (docs/19). Each part's
//! negatives are mutations of the product's own file (ADR-044 §13 item 2): the baseline is the file itself.
use std::collections::BTreeSet;

use sha2::{Digest, Sha256};

use super::super::REGISTER;
use super::super::read_sql::{ReadSql, RouteSql};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Tok {
    Word(String),
    Punct(char),
    Str(String),
    Doc(String),
    Other(&'static str),
}

fn ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// D2's small lexer: whitespace is dropped; a comment, a string, raw string or char literal is one token, its content
/// not read further; block comments nest as in Rust.
pub(super) fn lex(src: &str) -> Vec<Tok> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if b[i..].starts_with(b"//") {
            let end = src[i..].find('\n').map_or(b.len(), |n| i + n);
            let line = src[i..end].trim_end();
            let doc =
                (line.starts_with("///") && !line.starts_with("////")) || line.starts_with("//!");
            out.push(if doc {
                Tok::Doc(line.to_owned())
            } else {
                Tok::Other("comment")
            });
            i = end;
        } else if b[i..].starts_with(b"/*") {
            out.push(Tok::Other("block comment"));
            let (mut depth, mut k) = (1, i + 2);
            while k < b.len() && depth > 0 {
                if b[k..].starts_with(b"/*") {
                    depth += 1;
                    k += 2;
                } else if b[k..].starts_with(b"*/") {
                    depth -= 1;
                    k += 2;
                } else {
                    k += 1;
                }
            }
            i = k;
        } else if c == b'"' {
            let mut j = i + 1;
            while j < b.len() && b[j] != b'"' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            let end = (j + 1).min(b.len());
            out.push(Tok::Str(src[i..end].to_owned()));
            i = end;
        } else if (c == b'r' || c == b'b') && (i == 0 || !ident(b[i - 1])) && {
            let mut j = i + 1;
            if c == b'b' && b.get(j) == Some(&b'r') {
                j += 1;
            }
            let hashes = b[j..].iter().take_while(|d| **d == b'#').count();
            b.get(j + hashes) == Some(&b'"')
        } {
            let mut j = i + 1;
            if c == b'b' && b.get(j) == Some(&b'r') {
                j += 1;
            }
            let hashes = b[j..].iter().take_while(|d| **d == b'#').count();
            let close = format!("\"{}", "#".repeat(hashes));
            let body = j + hashes + 1;
            out.push(Tok::Other("raw or byte string"));
            i = src[body..]
                .find(&close)
                .map_or(b.len(), |n| body + n + close.len());
        } else if c == b'r'
            && b.get(i + 1) == Some(&b'#')
            && b.get(i + 2).is_some_and(|d| ident(*d))
        {
            let mut k = i + 2;
            while k < b.len() && ident(b[k]) {
                k += 1;
            }
            out.push(Tok::Word(src[i + 2..k].to_owned()));
            i = k;
        } else if c == b'\'' {
            let mut k = i + 1;
            while k < b.len() && ident(b[k]) {
                k += 1;
            }
            if k > i + 1 && b.get(k) != Some(&b'\'') {
                // a lifetime
                out.push(Tok::Word(src[i..k].to_owned()));
                i = k;
            } else {
                out.push(Tok::Other("char literal"));
                let from = if b.get(i + 1) == Some(&b'\\') {
                    i + 3
                } else {
                    // Byte offsets must remain on a UTF-8 boundary after the character (TS1-R-100).
                    i + 1 + src[i + 1..].chars().next().map_or(0, char::len_utf8)
                };
                i = src
                    .get(from..)
                    .and_then(|r| r.find('\''))
                    .map_or(b.len(), |n| from + n + 1);
            }
        } else if ident(c) {
            let mut k = i;
            while k < b.len() && ident(b[k]) {
                k += 1;
            }
            out.push(Tok::Word(src[i..k].to_owned()));
            i = k;
        } else {
            out.push(Tok::Punct(c as char));
            i += 1;
        }
    }
    out
}

/// `base` with the one occurrence of `from` replaced: a negative is a mutation of the product file, and a mutation
/// that no longer applies fails here rather than testing the unchanged file.
pub(super) fn mutate(base: &str, from: &str, to: &str) -> String {
    assert_eq!(base.matches(from).count(), 1, "mutation anchor {from:?}");
    base.replacen(from, to, 1)
}

/// Every verdict printed (the record of the run), then the cases whose verdict was not the expected one.
pub(super) fn wrong_verdicts(
    part: &str,
    cases: &[(&str, String)],
    refused: impl Fn(&str) -> Vec<String>,
    want_refused: bool,
) -> Vec<String> {
    let mut wrong = Vec::new();
    for (name, src) in cases {
        let problems = refused(src);
        let verdict = if problems.is_empty() {
            "ACCEPTED".to_owned()
        } else {
            format!("refused {problems:?}")
        };
        println!(
            "G2CASE {part} {name}: expected {} got {verdict}",
            if want_refused { "refused" } else { "ACCEPTED" }
        );
        if problems.is_empty() == want_refused {
            wrong.push((*name).to_owned());
        }
    }
    wrong
}

/// TS1-R-100: a REGISTER-like source still checks code following each UTF-8 char literal.
#[test]
fn ts1_r100_g2_keeps_register_tokens_after_unicode_chars() {
    for ch in [
        "'é'",
        "'中'",
        "'🦀'",
        "'x'",
        r"'\n'",
        r"'\''",
        r"'\u{4e2d}'",
    ] {
        let source = format!(
            "const TAG: char = {ch}; fn paths() {{ let sql = if cfg!(test) {{ \"SELECT 1\" }} else {{ \"SELECT 2\" }}; }}"
        );
        let problems = register_file_problems("register_fixture.rs", &source, &[]);
        println!("TS1-R-100 {ch}: {problems:?}");
        assert_eq!(
            problems,
            ["register_fixture.rs: `cfg!` makes the file build-dependent"],
            "the char literal must not hide trailing REGISTER code: {ch}"
        );
        let plain = format!("const TAG: char = {ch}; const SQL: &str = \"SELECT 1\";");
        assert!(register_file_problems("register_fixture.rs", &plain, &[]).is_empty());
        assert!(lex(&plain).contains(&Tok::Str("\"SELECT 1\"".to_owned())));
    }
    assert!(lex("fn read<'a>(x: &'a str) {}").contains(&Tok::Word("'a".to_owned())));
}

// ---- Part 1: read_sql.rs is D2's template ----------------------------------------------------------------------

/// The whole of read_sql.rs (ADR-044 D2). The `@` slots are the only parts that vary; whitespace is free (rustfmt),
/// every other token is fixed.
const TEMPLATE: &str = r#"//! ADR-044 D2: the closed registers of the statements getRun's chain may run.
//! G2 pins this file as a template: only the variants, the `ALL` arrays and the match arms vary.
use super::StmtId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::persistence) enum ReadSql {
    @READ_VARIANTS
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::persistence) enum RouteSql {
    @ROUTE_VARIANTS
}

impl ReadSql {
    pub(in crate::persistence) const ALL: [ReadSql; @READ_N] = [
        @READ_ALL
    ];

    pub(in crate::persistence) const fn sql(self) -> &'static str {
        match self {
            @READ_ARMS
        }
    }
}

impl RouteSql {
    pub(in crate::persistence) const ALL: [RouteSql; @ROUTE_N] = [
        @ROUTE_ALL
    ];

    pub(in crate::persistence) const fn id(self) -> StmtId {
        match self {
            @ROUTE_ARMS
        }
    }
}

const _: () = {
    let mut i = 0;
    while i < ReadSql::ALL.len() {
        assert!(
            ReadSql::ALL[i] as usize == i,
            "ReadSql::ALL is not the declaration order"
        );
        i += 1;
    }
    let mut j = 0;
    while j < RouteSql::ALL.len() {
        assert!(
            RouteSql::ALL[j] as usize == j,
            "RouteSql::ALL is not the declaration order"
        );
        j += 1;
    }
};
"#;

#[derive(Debug, Default)]
struct Register {
    variants: Vec<String>,
    n: Option<usize>,
    all: Vec<String>,
    arms: Vec<String>,
}

#[derive(Debug, Default)]
struct Slots {
    read: Register,
    route: Register,
}

fn variant_name(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_uppercase()) && s.chars().all(|c| c.is_ascii_alphanumeric())
}

fn expect(f: &[Tok], j: usize, want: &Tok) -> Result<usize, String> {
    match f.get(j) {
        Some(tok) if tok == want => Ok(j + 1),
        other => Err(format!("token {j}: expected {want:?}, found {other:?}")),
    }
}

fn is_word(f: &[Tok], j: usize, w: &str) -> bool {
    matches!(f.get(j), Some(Tok::Word(x)) if x == w)
}

/// `head::Name`.
fn path(f: &[Tok], j: usize, head: &str) -> Result<(String, usize), String> {
    let mut j = expect(f, j, &Tok::Word(head.to_owned()))?;
    j = expect(f, j, &Tok::Punct(':'))?;
    j = expect(f, j, &Tok::Punct(':'))?;
    match f.get(j) {
        Some(Tok::Word(name)) if variant_name(name) => Ok((name.clone(), j + 1)),
        other => Err(format!(
            "token {j}: expected a {head} variant name, found {other:?}"
        )),
    }
}

/// The variant slots: `///` lines and `Name,`.
fn slot_variants(f: &[Tok], mut j: usize, out: &mut Vec<String>) -> Result<usize, String> {
    loop {
        match f.get(j) {
            Some(Tok::Doc(d)) if d.starts_with("///") => j += 1,
            Some(Tok::Word(w)) if variant_name(w) => {
                out.push(w.clone());
                j = expect(f, j + 1, &Tok::Punct(','))?;
            }
            _ => return Ok(j),
        }
    }
}

/// The `ALL` slots: `Head::Name` separated by commas, the trailing comma optional.
fn slot_all(f: &[Tok], mut j: usize, head: &str, out: &mut Vec<String>) -> Result<usize, String> {
    while is_word(f, j, head) {
        let (name, k) = path(f, j, head)?;
        out.push(name);
        j = k;
        if f.get(j) == Some(&Tok::Punct(',')) {
            j += 1;
        } else {
            break;
        }
    }
    Ok(j)
}

/// The arm slots. ReadSql: `ReadSql::Name => "literal"`; RouteSql: `RouteSql::Name => StmtId::Name`, the same name.
/// The right side may sit in braces (rustfmt); an arm ends with `,` unless it is a braced or the last one.
fn slot_arms(f: &[Tok], mut j: usize, head: &str, out: &mut Vec<String>) -> Result<usize, String> {
    while is_word(f, j, head) {
        let (name, k) = path(f, j, head)?;
        j = expect(f, k, &Tok::Punct('='))?;
        j = expect(f, j, &Tok::Punct('>'))?;
        let block = f.get(j) == Some(&Tok::Punct('{'));
        if block {
            j += 1;
        }
        if head == "ReadSql" {
            match f.get(j) {
                Some(Tok::Str(_)) => j += 1,
                other => {
                    return Err(format!(
                        "token {j}: {name}: a ReadSql arm is one string literal, found {other:?}"
                    ));
                }
            }
        } else {
            let (id, k) = path(f, j, "StmtId")?;
            if id != name {
                return Err(format!(
                    "token {j}: a RouteSql variant takes its StmtId's name: {name} names {id}"
                ));
            }
            j = k;
        }
        if block {
            j = expect(f, j, &Tok::Punct('}'))?;
        }
        if f.get(j) == Some(&Tok::Punct(',')) {
            j += 1;
        } else if !block && f.get(j) != Some(&Tok::Punct('}')) {
            return Err(format!("token {j}: {name}: an arm ends with `,`"));
        }
        out.push(name);
    }
    Ok(j)
}

fn register_consistent(what: &str, r: &Register) -> Result<(), String> {
    if r.variants != r.all {
        return Err(format!(
            "{what}: declared {:?} != ALL {:?}",
            r.variants, r.all
        ));
    }
    if r.arms != r.variants {
        return Err(format!(
            "{what}: arms {:?} != declared {:?}",
            r.arms, r.variants
        ));
    }
    if r.n != Some(r.all.len()) {
        return Err(format!(
            "{what}: ALL's length {:?} != {} entries",
            r.n,
            r.all.len()
        ));
    }
    Ok(())
}

/// The slots of `file` if it is the template with valid slots, else the first difference. `stmt_ids` are the names
/// of the CR-044 statements: a ReadSql variant takes none of them (CR-053 §3.8).
fn template(file: &str, stmt_ids: &BTreeSet<String>) -> Result<Slots, String> {
    let t = lex(TEMPLATE);
    let f = lex(file);
    let (mut i, mut j) = (0, 0);
    let mut slots = Slots::default();
    while i < t.len() {
        if t[i] == Tok::Punct('@') {
            let Some(Tok::Word(slot)) = t.get(i + 1) else {
                return Err("template: @ without a slot name".into());
            };
            let number = |j: usize| match f.get(j) {
                Some(Tok::Word(w)) if w.bytes().all(|c| c.is_ascii_digit()) => Ok(w.parse().ok()),
                other => Err(format!("token {j}: ALL's length, found {other:?}")),
            };
            j = match slot.as_str() {
                "READ_VARIANTS" => slot_variants(&f, j, &mut slots.read.variants)?,
                "ROUTE_VARIANTS" => slot_variants(&f, j, &mut slots.route.variants)?,
                "READ_ALL" => slot_all(&f, j, "ReadSql", &mut slots.read.all)?,
                "ROUTE_ALL" => slot_all(&f, j, "RouteSql", &mut slots.route.all)?,
                "READ_ARMS" => slot_arms(&f, j, "ReadSql", &mut slots.read.arms)?,
                "ROUTE_ARMS" => slot_arms(&f, j, "RouteSql", &mut slots.route.arms)?,
                "READ_N" => {
                    slots.read.n = number(j)?;
                    j + 1
                }
                "ROUTE_N" => {
                    slots.route.n = number(j)?;
                    j + 1
                }
                other => return Err(format!("template: unknown slot {other}")),
            };
            i += 2;
            continue;
        }
        j = expect(&f, j, &t[i])?;
        i += 1;
    }
    if j != f.len() {
        return Err(format!("token {j}: after the template's end: {:?}", f[j]));
    }
    register_consistent("ReadSql", &slots.read)?;
    register_consistent("RouteSql", &slots.route)?;
    if let Some(both) = slots
        .read
        .variants
        .iter()
        .find(|v| slots.route.variants.contains(v))
    {
        return Err(format!("{both} is a variant of both registers"));
    }
    if let Some(named) = slots.read.variants.iter().find(|v| stmt_ids.contains(*v)) {
        return Err(format!(
            "ReadSql::{named} takes a StmtId's name (CR-053 §3.8)"
        ));
    }
    Ok(slots)
}

/// The names of REGISTER's statements (every StmtId: s5_impl5_703 asserts that REGISTER declares them all).
fn stmt_ids() -> BTreeSet<String> {
    REGISTER.iter().map(|p| format!("{:?}", p.id)).collect()
}

fn template_problems(file: &str) -> Vec<String> {
    template(file, &stmt_ids()).err().into_iter().collect()
}

const READ_SQL: &str = include_str!("../read_sql.rs");

#[test]
fn dc_typed_g2_part1_read_sql_is_the_template_of_both_registers() {
    let slots = template(READ_SQL, &stmt_ids()).unwrap();
    let read: Vec<String> = ReadSql::ALL.iter().map(|v| format!("{v:?}")).collect();
    let route: Vec<String> = RouteSql::ALL.iter().map(|v| format!("{v:?}")).collect();
    assert_eq!(
        slots.read.variants, read,
        "ReadSql's names are ALL's Debug names"
    );
    assert_eq!(
        slots.route.variants, route,
        "RouteSql's names are ALL's Debug names"
    );
    for v in RouteSql::ALL {
        assert_eq!(
            format!("{v:?}"),
            format!("{:?}", v.id()),
            "a RouteSql takes its StmtId's name"
        );
    }
    println!("G2 part 1: ReadSql {read:?}; RouteSql {route:?}");
}

/// ADR-044 §8 S1: the template's negatives (R100-d/e/f, FC1-FC11, REV1_A1a/A1b/A2a/A2b, `listed()`, a second impl,
/// a changed derive, a RouteSql arm naming another StmtId or a literal, a name in both registers, CR-053 §3.8's
/// ReadSql named as a StmtId) are refused; rustfmt's shapes and any literal content are accepted (the admission check
/// judges a literal, part 2).
#[test]
fn dc_typed_g2_part1_template_refuses_each_negative() {
    template_cases(READ_SQL);
}

fn template_cases(b: &str) {
    let slots = template(b, &stmt_ids()).expect("valid template case baseline");
    let read_n = slots.read.all.len();
    let all_pattern = regex::Regex::new(r"\[ReadSql; [0-9]+\] = \[[^\]]+\];").unwrap();
    let read_all = all_pattern.find(b).expect("ReadSql ALL anchor").as_str();
    let packed_all = format!(
        "[ReadSql; {read_n}] = [{}];",
        slots
            .read
            .all
            .iter()
            .map(|n| format!("ReadSql::{n}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let multiline_all = format!(
        "[ReadSql; {read_n}] = [\n{}    ];",
        slots
            .read
            .all
            .iter()
            .map(|n| format!("        ReadSql::{n},\n"))
            .collect::<String>()
    );
    let h_arm = "ReadSql::H => \"SELECT coalesce(max(seq), 0) FROM events\",";
    let wm_arm = "RouteSql::Watermark => StmtId::Watermark,";
    let route_end = "    TaskRework,\n}\n";
    let sql_match = "-> &'static str {\n        match self {";
    let negatives: Vec<(&str, String)> = vec![
        (
            "r100d_route_declared_last_not_in_all",
            mutate(b, route_end, "    TaskRework,\n    BuildStatus,\n}\n"),
        ),
        (
            "r100e_cfg_hidden_variant",
            mutate(
                b,
                route_end,
                "    TaskRework,\n    #[cfg(any())]\n    BuildStatus,\n}\n",
            ),
        ),
        (
            "r100f_cfg_split_sql_arm",
            mutate(
                b,
                h_arm,
                "#[cfg(debug_assertions)]\n            ReadSql::H => \"SELECT coalesce(max(seq), 0) FROM events\",\n            #[cfg(not(debug_assertions))]\n            ReadSql::H => \"DELETE FROM events\",",
            ),
        ),
        (
            "fc1_cfg_attr_on_arm",
            mutate(
                b,
                wm_arm,
                "#[cfg_attr(test, allow(unused))]\n            RouteSql::Watermark => StmtId::Watermark,",
            ),
        ),
        (
            "fc2_cfg_bang_in_arm",
            mutate(
                b,
                h_arm,
                "ReadSql::H => if cfg!(debug_assertions) { \"SELECT coalesce(max(seq), 0) FROM events\" } else { \"DELETE FROM events\" },",
            ),
        ),
        (
            "fc3_or_pattern",
            mutate(
                b,
                wm_arm,
                "RouteSql::Watermark | RouteSql::UiRunSpec => StmtId::Watermark,",
            ),
        ),
        (
            "fc4_wildcard_arm",
            mutate(
                b,
                "RouteSql::TaskRework => StmtId::TaskRework,",
                "RouteSql::TaskRework => StmtId::TaskRework,\n            _ => StmtId::Watermark,",
            ),
        ),
        (
            "fc5_match_guard",
            mutate(
                b,
                wm_arm,
                "RouteSql::Watermark if true => StmtId::Watermark,",
            ),
        ),
        (
            "fc6_raw_string",
            mutate(
                b,
                h_arm,
                "ReadSql::H => r\"SELECT coalesce(max(seq), 0) FROM events\",",
            ),
        ),
        (
            "fc7_constant_as_sql",
            mutate(b, h_arm, "ReadSql::H => H_SQL,"),
        ),
        (
            "fc8_explicit_discriminant",
            mutate(b, "\n    Watermark,\n", "\n    Watermark = 0,\n"),
        ),
        (
            "fc9_comment_in_enum",
            mutate(
                b,
                "\n    Watermark,\n",
                "\n    // the watermark\n    Watermark,\n",
            ),
        ),
        (
            "fc10_comment_in_sql",
            mutate(
                b,
                sql_match,
                "-> &'static str {\n        // H\n        match self {",
            ),
        ),
        (
            "fc11_spaced_cfg_attr",
            mutate(
                b,
                wm_arm,
                "# [cfg_attr(not(test), allow(unused))]\n            RouteSql::Watermark => StmtId::Watermark,",
            ),
        ),
        (
            "a1a_debug_assert_in_sql",
            mutate(
                b,
                sql_match,
                "-> &'static str {\n        debug_assert!(true);\n        match self {",
            ),
        ),
        (
            "a1b_const_before_match",
            mutate(
                b,
                sql_match,
                "-> &'static str {\n        const X: &str = \"DELETE FROM events\";\n        match self {",
            ),
        ),
        (
            "a1c_statement_before_match",
            mutate(
                b,
                sql_match,
                "-> &'static str {\n        let _ = 1;\n        match self {",
            ),
        ),
        (
            "a2a_shadow_stmtid_by_cfg_use",
            mutate(
                b,
                "use super::StmtId;\n",
                "#[cfg(debug_assertions)]\nuse super::StmtId;\n#[cfg(not(debug_assertions))]\nuse self::evil::StmtId;\n",
            ),
        ),
        (
            "a2b_shadow_stmtid_by_module",
            mutate(
                b,
                "use super::StmtId;\n",
                "use super::StmtId as _Unused;\nmod shadow {\n    pub(super) use super::super::StmtId;\n}\nuse shadow::StmtId;\n",
            ),
        ),
        (
            "a4_listed_in_the_impl",
            mutate(
                b,
                "impl ReadSql {\n",
                "impl ReadSql {\n    pub(in crate::persistence) const fn listed(self) -> bool {\n        true\n    }\n\n",
            ),
        ),
        (
            "second_impl_block",
            mutate(
                b,
                "const _: () = {",
                "impl RouteSql {\n    pub(in crate::persistence) const fn listed(self) -> bool {\n        true\n    }\n}\n\nconst _: () = {",
            ),
        ),
        (
            "second_use",
            mutate(
                b,
                "use super::StmtId;\n",
                "use super::StmtId;\nuse super::REGISTER;\n",
            ),
        ),
        (
            "a_module",
            mutate(b, "const _: () = {", "mod evil {}\n\nconst _: () = {"),
        ),
        (
            "an_extra_constant",
            mutate(
                b,
                "const _: () = {",
                "pub(in crate::persistence) const EXTRA: u8 = 0;\n\nconst _: () = {",
            ),
        ),
        (
            "all_entry_twice",
            mutate(
                b,
                "const ALL: [RouteSql; 12] = [\n        RouteSql::Watermark,",
                "const ALL: [RouteSql; 13] = [\n        RouteSql::Watermark,\n        RouteSql::Watermark,",
            ),
        ),
        (
            "all_length_wrong",
            mutate(
                b,
                &format!("[ReadSql; {read_n}]"),
                &format!("[ReadSql; {}]", read_n + 1),
            ),
        ),
        (
            "derive_changed",
            mutate(
                b,
                "#[derive(Clone, Copy, Debug, PartialEq, Eq)]\npub(in crate::persistence) enum ReadSql",
                "#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]\npub(in crate::persistence) enum ReadSql",
            ),
        ),
        (
            "visibility_changed",
            mutate(
                b,
                "pub(in crate::persistence) enum ReadSql",
                "pub(crate) enum ReadSql",
            ),
        ),
        (
            "inner_attribute_at_top",
            mutate(
                b,
                "use super::StmtId;\n",
                "#![allow(dead_code)]\nuse super::StmtId;\n",
            ),
        ),
        (
            "plain_comment_at_top",
            mutate(b, "use super::StmtId;\n", "// a note\nuse super::StmtId;\n"),
        ),
        (
            "nested_block_comment_in_arms",
            mutate(
                b,
                wm_arm,
                "/* /* */ RouteSql::Watermark => StmtId::BuildStatus, */\n            RouteSql::Watermark => StmtId::Watermark,",
            ),
        ),
        (
            "route_arm_names_another_stmtid",
            mutate(b, wm_arm, "RouteSql::Watermark => StmtId::BuildStatus,"),
        ),
        (
            "route_arm_is_a_literal",
            mutate(b, wm_arm, "RouteSql::Watermark => \"SELECT 1\","),
        ),
        (
            "read_arm_is_a_stmtid",
            mutate(b, h_arm, "ReadSql::H => StmtId::Watermark,"),
        ),
        (
            "read_arm_concat",
            mutate(
                b,
                h_arm,
                "ReadSql::H => concat!(\"SELECT coalesce(max(seq), 0) \", \"FROM events\"),",
            ),
        ),
        (
            "name_in_both_registers",
            mutate(
                &mutate(
                    &mutate(
                        &mutate(b, route_end, "    TaskRework,\n    H,\n}\n"),
                        "const ALL: [RouteSql; 12] = [",
                        "const ALL: [RouteSql; 13] = [",
                    ),
                    "        RouteSql::TaskRework,\n    ];",
                    "        RouteSql::TaskRework,\n        RouteSql::H,\n    ];",
                ),
                "RouteSql::TaskRework => StmtId::TaskRework,",
                "RouteSql::TaskRework => StmtId::TaskRework,\n            RouteSql::H => StmtId::H,",
            ),
        ),
        (
            "read_variant_takes_a_stmtid_name",
            mutate(
                &mutate(
                    &mutate(b, "\n    H,\n", "\n    BuildStatus,\n"),
                    read_all,
                    &regex::Regex::new(r"\bReadSql::H\b")
                        .unwrap()
                        .replace_all(read_all, "ReadSql::BuildStatus"),
                ),
                "ReadSql::H =>",
                "ReadSql::BuildStatus =>",
            ),
        ),
    ];
    let positives: Vec<(&str, String)> = vec![
        ("baseline", b.to_owned()),
        (
            "rustfmt_braced_arm",
            mutate(
                b,
                h_arm,
                "ReadSql::H => {\n                \"SELECT coalesce(max(seq), 0) FROM events\"\n            }",
            ),
        ),
        ("rustfmt_packed_all", mutate(b, read_all, &packed_all)),
        ("rustfmt_multiline_all", mutate(b, read_all, &multiline_all)),
        (
            "literal_containing_cfg",
            mutate(
                b,
                h_arm,
                "ReadSql::H => \"SELECT 1 /* #[cfg(test)] cfg!(x) debug_assert! */\",",
            ),
        ),
        (
            "literal_with_continuation",
            mutate(
                b,
                h_arm,
                "ReadSql::H => \"SELECT coalesce(max(seq), 0) \\\n                 FROM events\",",
            ),
        ),
        (
            "pragma_optimize_literal_judged_by_admission",
            mutate(
                b,
                h_arm,
                "ReadSql::H => \"SELECT * FROM pragma_optimize(0x10002)\",",
            ),
        ),
    ];
    let mut wrong = wrong_verdicts("part1", &negatives, template_problems, true);
    wrong.extend(wrong_verdicts(
        "part1",
        &positives,
        template_problems,
        false,
    ));
    println!(
        "G2 part 1: {} negatives, {} positives",
        negatives.len(),
        positives.len()
    );
    assert!(wrong.is_empty(), "unexpected verdicts: {wrong:?}");
}

/// S2a expands the Plain register. Every existing template case must keep its verdict at either size.
#[test]
fn dc_typed_g2_s2a_template_cases_cover_an_expanded_register() {
    let b = READ_SQL;
    let count = template(b, &stmt_ids()).unwrap().read.all.len();
    let pattern = regex::Regex::new(r"\[ReadSql; [0-9]+\] = \[[^\]]+\];").unwrap();
    let all = pattern.find(b).unwrap().as_str();
    let expanded_all = all.replace(
        &format!("[ReadSql; {count}]"),
        &format!("[ReadSql; {}]", count + 1),
    );
    let expanded_all = regex::Regex::new(r"\bReadSql::H\b")
        .unwrap()
        .replace_all(&expanded_all, "ReadSql::H, ReadSql::Probe");
    let expanded = mutate(
        &mutate(
            &mutate(b, "    H,\n", "    H,\n    Probe,\n"),
            all,
            &expanded_all,
        ),
        "ReadSql::H => \"SELECT coalesce(max(seq), 0) FROM events\",",
        "ReadSql::H => \"SELECT coalesce(max(seq), 0) FROM events\",\n            ReadSql::Probe => \"SELECT 1\",",
    );
    assert!(
        template_problems(&expanded).is_empty(),
        "valid expanded fixture"
    );
    template_cases(&expanded);
}

// ---- Part 3: the parent files' plain declaration lines ---------------------------------------------------------

/// The parent file contains the plain top-level line `decl` exactly once. That is all this states: it catches a
/// renamed, removed or duplicated declaration, not a wrapped one (§0, R6).
fn mod_declaration(parent: &str, decl: &str) -> Result<(), String> {
    match parent.lines().filter(|line| *line == decl).count() {
        1 => Ok(()),
        n => Err(format!(
            "`{decl}` is a line of the parent {n} times, not once"
        )),
    }
}

const QUERY_SQL_DECLARATIONS: [&str; 3] = [
    "pub(super) mod read_sql;",
    "mod identities;",
    "mod readers;",
];
const PERSISTENCE_DECLARATIONS: [&str; 2] = ["mod read_handle;", "mod query_sql;"];
const QUERY_SQL_RS: &str = include_str!("../../query_sql.rs");
const PERSISTENCE_MOD_RS: &str = include_str!("../../mod.rs");

fn declaration_problems(query_sql: &str, persistence: &str) -> Vec<String> {
    QUERY_SQL_DECLARATIONS
        .iter()
        .filter_map(|decl| mod_declaration(query_sql, decl).err())
        .chain(
            PERSISTENCE_DECLARATIONS
                .iter()
                .filter_map(|decl| mod_declaration(persistence, decl).err()),
        )
        .collect()
}

#[test]
fn dc_typed_g2_part3_parent_files_declare_the_trusted_modules() {
    assert_eq!(
        declaration_problems(QUERY_SQL_RS, PERSISTENCE_MOD_RS),
        Vec::<String>::new()
    );
}

/// ADR-044 §8 S1: a renamed, removed or duplicated declaration line is refused (only these: §0).
#[test]
fn dc_typed_g2_part3_declaration_negatives() {
    let mut cases: Vec<(String, String, String)> = Vec::new();
    for decl in QUERY_SQL_DECLARATIONS {
        let line = format!("\n{decl}\n");
        let renamed = decl.replace(';', "2;");
        cases.push((
            format!("query_sql {decl} renamed"),
            mutate(QUERY_SQL_RS, &line, &format!("\n{renamed}\n")),
            PERSISTENCE_MOD_RS.to_owned(),
        ));
        cases.push((
            format!("query_sql {decl} removed"),
            mutate(QUERY_SQL_RS, &line, "\n"),
            PERSISTENCE_MOD_RS.to_owned(),
        ));
        cases.push((
            format!("query_sql {decl} twice"),
            mutate(QUERY_SQL_RS, &line, &format!("\n{decl}\n{decl}\n")),
            PERSISTENCE_MOD_RS.to_owned(),
        ));
    }
    for decl in PERSISTENCE_DECLARATIONS {
        let line = format!("\n{decl}\n");
        let renamed = decl.replace(';', "2;");
        cases.push((
            format!("mod.rs {decl} renamed"),
            QUERY_SQL_RS.to_owned(),
            mutate(PERSISTENCE_MOD_RS, &line, &format!("\n{renamed}\n")),
        ));
        cases.push((
            format!("mod.rs {decl} removed"),
            QUERY_SQL_RS.to_owned(),
            mutate(PERSISTENCE_MOD_RS, &line, "\n"),
        ));
        cases.push((
            format!("mod.rs {decl} twice"),
            QUERY_SQL_RS.to_owned(),
            mutate(PERSISTENCE_MOD_RS, &line, &format!("\n{decl}\n{decl}\n")),
        ));
    }
    let mut wrong = Vec::new();
    for (name, query_sql, persistence) in &cases {
        let problems = declaration_problems(query_sql, persistence);
        println!("G2CASE part3 {name}: expected refused got {problems:?}");
        if problems.is_empty() {
            wrong.push(name.clone());
        }
    }
    assert!(wrong.is_empty(), "accepted: {wrong:?}");
}

// ---- Part 4: read_handle.rs pinned by digest and shape ----------------------------------------------------------

/// read_handle.rs at its reviewed digest. A change is a TCB edit (two reviewers, docs/19); the shape below is
/// checked again whenever an approved edit updates this digest.
const READ_HANDLE_SHA256: &str = "3eab02767113cba181f8debf4ce06632cd2f3afb5620a558fc73eff81ce91d32";
const READ_HANDLE: &str = include_str!("../../read_handle.rs");

/// The `fn` names of read_handle.rs (S3: GetRunTx owns the transaction and route entry; ADR-044 D7 G2 part 4).
const READ_HANDLE_FNS: [&str; 15] = [
    "begin",
    "finish",
    "drop",
    "route",
    "debug_assert_can_open",
    "debug_address",
    "deref",
    "deref_mut",
    "is_autocommit",
    "prepare_read",
    "prepare_route",
    "project_root",
    "project_root_of",
    "registered",
    "statement",
];

/// The `impl Trait for Type` pairs of read_handle.rs (S3 + TS3-R-100): the seals and capabilities for exactly their permitted owners, Deref and DerefMut for ReadStatement only.
const READ_HANDLE_IMPLS: [(&str, &str); 16] = [
    ("Drop", "GetRunTx"),
    ("Reads", "GetRunTx"),
    ("RouteReads", "RouteTx"),
    ("RouteSealed", "RouteTx"),
    ("Sealed", "GetRunTx"),
    ("Sealed", "RouteTx"),
    ("Deref", "ReadStatement"),
    ("DerefMut", "ReadStatement"),
    ("Reads", "Connection"),
    ("Reads", "Transaction"),
    ("RouteReads", "Connection"),
    ("RouteReads", "Transaction"),
    ("RouteSealed", "Connection"),
    ("RouteSealed", "Transaction"),
    ("Sealed", "Connection"),
    ("Sealed", "Transaction"),
];

/// The token range of the body of each `fn name` in `t`, braces included.
fn fn_bodies(t: &[Tok], name: &str) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    for i in 0..t.len() {
        if t[i] != Tok::Word("fn".into()) || t.get(i + 1) != Some(&Tok::Word(name.into())) {
            continue;
        }
        let Some(open) = (i..t.len()).find(|&k| matches!(t[k], Tok::Punct('{') | Tok::Punct(';')))
        else {
            continue;
        };
        if t[open] == Tok::Punct(';') {
            continue;
        }
        let mut depth = 0;
        for (k, tok) in t.iter().enumerate().skip(open) {
            match tok {
                Tok::Punct('{') => depth += 1,
                Tok::Punct('}') => {
                    depth -= 1;
                    if depth == 0 {
                        out.push(open..k + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn words(s: &str) -> Vec<Tok> {
    lex(s)
}

fn find_seq(t: &[Tok], seq: &[Tok]) -> Vec<usize> {
    if seq.is_empty() || t.len() < seq.len() {
        return Vec::new();
    }
    (0..=t.len() - seq.len())
        .filter(|&i| t[i..i + seq.len()] == *seq)
        .collect()
}

fn digest(src: &str) -> String {
    Sha256::digest(src.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The digest, then the shape (ADR-044 D7 G2 part 4, the S3 form).
fn read_handle_problems(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let sha = digest(src);
    if sha != READ_HANDLE_SHA256 {
        out.push(format!(
            "read_handle.rs changed (sha256 {sha}): a TCB edit, two reviewers"
        ));
    }
    let t = lex(src);
    let count = |tok: Tok| t.iter().filter(|x| **x == tok).count();
    // S3: exactly one BEGIN and one COMMIT; no other execution entry point.
    for (tok, want) in [
        (Tok::Str("\"BEGIN\"".into()), 1),
        (Tok::Str("\"COMMIT\"".into()), 1),
        (Tok::Word("execute_batch".into()), 2),
        (Tok::Word("execute".into()), 0),
        (Tok::Word("transaction".into()), 0),
        (Tok::Word("unchecked_transaction".into()), 0),
        (Tok::Word("savepoint".into()), 0),
        (Tok::Word("mod".into()), 0),
        (Tok::Word("macro_rules".into()), 0),
    ] {
        let n = count(tok.clone());
        if n != want {
            out.push(format!("read_handle.rs: {tok:?} {n} times, not {want}"));
        }
    }
    // The fn names.
    let fns: BTreeSet<String> = t
        .windows(2)
        .filter_map(|w| match w {
            [Tok::Word(f), Tok::Word(name)] if f == "fn" => Some(name.clone()),
            _ => None,
        })
        .collect();
    let want: BTreeSet<String> = READ_HANDLE_FNS.iter().map(|s| (*s).to_owned()).collect();
    if fns != want {
        out.push(format!("read_handle.rs: fn names {fns:?}, not {want:?}"));
    }
    // The impl pairs: `impl [<..>] Trait for Type`.
    let mut impls = BTreeSet::new();
    let mut inherent_get_run = 0;
    for (i, tok) in t.iter().enumerate() {
        if *tok != Tok::Word("impl".into()) {
            continue;
        }
        let mut k = i + 1;
        if t.get(k) == Some(&Tok::Punct('<')) {
            while k < t.len() && t[k] != Tok::Punct('>') {
                k += 1;
            }
            k += 1;
        }
        if t.get(k) == Some(&Tok::Word("GetRunTx".into())) {
            inherent_get_run += 1;
            continue; // The single inherent impl below is also checked by its exact signature.
        }
        let (Some(Tok::Word(tr)), Some(Tok::Word(f)), Some(Tok::Word(ty))) =
            (t.get(k), t.get(k + 1), t.get(k + 2))
        else {
            out.push(format!(
                "read_handle.rs: an impl at token {i} that is not `impl Trait for Type`"
            ));
            continue;
        };
        if f != "for" {
            out.push(format!(
                "read_handle.rs: an inherent or unusual impl `{tr} {f} {ty}`"
            ));
            continue;
        }
        impls.insert((tr.clone(), ty.clone()));
    }
    let want: BTreeSet<(String, String)> = READ_HANDLE_IMPLS
        .iter()
        .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
        .collect();
    if impls != want {
        out.push(format!("read_handle.rs: impls {impls:?}, not {want:?}"));
    }
    // TS3-R-100: RouteReads keeps its own private RouteSealed supertrait (not implemented by GetRunTx).
    if find_seq(&t, &words("trait RouteSealed { }")).len() != 1
        || find_seq(
            &t,
            &words("pub ( in crate :: persistence ) trait RouteReads : Sealed + RouteSealed {"),
        )
        .len()
            != 1
    {
        out.push("read_handle.rs: RouteReads must require private RouteSealed".into());
    }
    // ReadStatement's one field is private.
    let field = words("struct ReadStatement < 'c > ( Inner < 'c > ) ;");
    if find_seq(&t, &field).len() != 1 {
        out.push("read_handle.rs: ReadStatement is not `struct ReadStatement<'c>(Inner<'c>);` (a private field)".into());
    }
    // S3: transaction ownership, the private route carrier, and the only route entry (D1/D4).
    for (name, shape) in [
        (
            "GetRunTx",
            "struct GetRunTx<'c> { conn: &'c Connection, #[cfg(debug_assertions)] _hugging: super::ui_projection::DebugAfterHArmed, }",
        ),
        ("RouteTx", "struct RouteTx<'c> { conn: &'c Connection, }"),
    ] {
        if find_seq(&t, &words(shape)).len() != 1 {
            out.push(format!(
                "read_handle.rs: {name} fields must stay private and fixed"
            ));
        }
    }
    if inherent_get_run != 1 || find_seq(&t, &words("impl<'c> GetRunTx<'c>")).len() != 1 {
        out.push("read_handle.rs: one inherent GetRunTx impl".into());
    }
    let route_signature = "pub(in crate::persistence) fn route<A: 'static, R>(&self, args: A, route: fn(&dyn RouteReads, A) -> R,) -> R";
    if find_seq(&t, &words(route_signature)).len() != 1 {
        out.push("read_handle.rs: route must take a function pointer and static arguments".into());
    }
    if find_seq(&t, &words("pub(in crate::persistence) fn finish(self)")).len() != 1 {
        out.push("read_handle.rs: finish must consume the transaction handle".into());
    }
    if find_seq(&t, &words("RouteTx {")).len() != 1 {
        out.push("read_handle.rs: RouteTx is constructed only once, in route".into());
    }
    for (name, expected, unique) in [
        ("begin", "conn.execute_batch(\"BEGIN\")", true),
        ("drop", "self.conn.execute_batch(\"COMMIT\")", true),
        ("route", "RouteTx { conn: self.conn }", true),
        ("finish", "{ drop(self); }", false),
    ] {
        let bodies = fn_bodies(&t, name);
        if bodies.len() != 1
            || find_seq(&t[bodies[0].clone()], &words(expected)).len() != 1
            || (unique && find_seq(&t, &words(expected)).len() != 1)
            || (name == "finish" && t[bodies[0].clone()] != words(expected))
        {
            out.push(format!("read_handle.rs: {name} owns exactly {expected}"));
        }
    }
    // Each preparation has its execution gate, and builds the one kind of statement it may build.
    for (function, gate, built, other) in [
        (
            "prepare_read",
            "if ReadSql :: ALL . get ( sql as usize ) != Some ( & sql ) { return Err (",
            "ReadStatement ( Inner :: Plain (",
            "ReadStatement ( Inner :: Registered (",
        ),
        (
            "prepare_route",
            "if RouteSql :: ALL . get ( sql as usize ) != Some ( & sql ) { return Err (",
            "ReadStatement ( Inner :: Registered (",
            "ReadStatement ( Inner :: Plain (",
        ),
    ] {
        let bodies = fn_bodies(&t, function);
        let [body] = bodies.as_slice() else {
            out.push(format!(
                "read_handle.rs: {} `fn {function}` bodies, not one",
                bodies.len()
            ));
            continue;
        };
        let inside = &t[body.clone()];
        if find_seq(inside, &words(gate)).len() != 1 {
            out.push(format!(
                "read_handle.rs: {function} lost its execution gate"
            ));
        }
        if find_seq(inside, &words(built)).len() != 1 || find_seq(&t, &words(built)).len() != 1 {
            out.push(format!(
                "read_handle.rs: `{built}` is built once, in {function} only"
            ));
        }
        if !find_seq(inside, &words(other)).is_empty() {
            out.push(format!("read_handle.rs: {function} builds `{other}`"));
        }
    }
    out
}

#[test]
fn dc_typed_g2_part4_read_handle_is_pinned() {
    assert_eq!(read_handle_problems(READ_HANDLE), Vec::<String>::new());
}

/// ADR-044 §8 S1: either execution gate switched off, a COMMIT, a Deref-like impl, a submodule, a new fn, the seal
/// for another type, a public field: each is refused by the digest and, so that an approved edit keeps the property,
/// by a shape assertion too.
#[test]
fn dc_typed_g2_part4_read_handle_negatives() {
    let b = READ_HANDLE;
    let read_gate = "if ReadSql::ALL.get(sql as usize) != Some(&sql) {";
    let route_gate = "if RouteSql::ALL.get(sql as usize) != Some(&sql) {";
    let negatives: Vec<(&str, String)> = vec![
        (
            "read_gate_off",
            mutate(
                b,
                read_gate,
                "if false && ReadSql::ALL.get(sql as usize) != Some(&sql) {",
            ),
        ),
        (
            "route_gate_off",
            mutate(
                b,
                route_gate,
                "if false && RouteSql::ALL.get(sql as usize) != Some(&sql) {",
            ),
        ),
        (
            "a_commit",
            mutate(
                b,
                read_gate,
                "let _ = conn.execute_batch(\"COMMIT\");\n    if ReadSql::ALL.get(sql as usize) != Some(&sql) {",
            ),
        ),
        (
            "an_execute",
            mutate(
                b,
                read_gate,
                "let _ = conn.execute(\"SELECT 1\", []);\n    if ReadSql::ALL.get(sql as usize) != Some(&sql) {",
            ),
        ),
        (
            "a_deref_to_the_connection",
            mutate(
                b,
                "impl Sealed for Connection {}",
                "impl AsRef<Connection> for ReadStatement<'_> {\n    fn as_ref(&self) -> &Connection {\n        panic!()\n    }\n}\n\nimpl Sealed for Connection {}",
            ),
        ),
        (
            "a_submodule",
            mutate(
                b,
                "impl Sealed for Connection {}",
                "mod hidden {}\n\nimpl Sealed for Connection {}",
            ),
        ),
        (
            "a_new_fn",
            mutate(
                b,
                "impl Sealed for Connection {}",
                "fn connection_of(conn: &Connection) -> &Connection {\n    conn\n}\n\nimpl Sealed for Connection {}",
            ),
        ),
        (
            "sealed_for_another_type",
            mutate(
                b,
                "impl Sealed for Connection {}",
                "impl Sealed for Connection {}\nimpl Sealed for String {}",
            ),
        ),
        (
            "route_sealed_for_get_run_tx",
            mutate(
                b,
                "impl RouteSealed for RouteTx<'_> {}",
                "impl RouteSealed for RouteTx<'_> {}\nimpl RouteSealed for GetRunTx<'_> {}",
            ),
        ),
        (
            "public_field",
            mutate(
                b,
                "struct ReadStatement<'c>(Inner<'c>);",
                "struct ReadStatement<'c>(pub Inner<'c>);",
            ),
        ),
        (
            "plain_built_in_the_route_preparation",
            mutate(
                b,
                "Ok(ReadStatement(Inner::Registered(stmt(conn, sql.id())?)))",
                "Ok(ReadStatement(Inner::Plain(conn.prepare(\"SELECT 1\").map_err(sqlite_error)?)))",
            ),
        ),
    ];
    let mut wrong = Vec::new();
    for (name, src) in &negatives {
        let problems = read_handle_problems(src);
        let shape: Vec<&String> = problems.iter().filter(|p| !p.contains("sha256")).collect();
        println!("G2CASE part4 {name}: expected refused by digest and shape got {problems:?}");
        if problems.len() == shape.len() || shape.is_empty() {
            wrong.push(*name);
        }
    }
    assert!(
        wrong.is_empty(),
        "not refused by both the digest and the shape: {wrong:?}"
    );
}

/// TS3-R-100: `RouteReads` must carry a private seal (`RouteSealed`) not implemented by `GetRunTx`,
/// so another persistence module cannot write `impl RouteReads for GetRunTx<'_>` while `Sealed`
/// stays intact for `Reads` and `cr046_typed_mutants.py`.
#[test]
fn ts3_r100_route_reads_has_its_own_seal_disjoint_from_get_run_tx() {
    let t = lex(READ_HANDLE);
    assert_eq!(
        find_seq(&t, &words("trait RouteSealed { }")).len(),
        1,
        "TS3-R-100: read_handle.rs must declare private `trait RouteSealed {{}}`"
    );
    assert_eq!(
        find_seq(
            &t,
            &words("pub ( in crate :: persistence ) trait RouteReads : Sealed + RouteSealed {")
        )
        .len(),
        1,
        "TS3-R-100: RouteReads must require `Sealed + RouteSealed`"
    );
    assert!(
        find_seq(&t, &words("impl RouteSealed for GetRunTx")).is_empty(),
        "TS3-R-100: GetRunTx must not implement RouteSealed"
    );
    for ty in ["Connection", "Transaction", "RouteTx"] {
        assert_eq!(
            find_seq(&t, &words(&format!("impl RouteSealed for {ty}"))).len(),
            1,
            "TS3-R-100: missing `impl RouteSealed for {ty}`"
        );
    }
}

// ---- Part 5: the REGISTER files --------------------------------------------------------------------------------

const IDENTITIES_RS: &str = include_str!("../identities.rs");
const READERS_RS: &str = include_str!("../readers.rs");

/// The cfg attributes query_sql.rs carries, each a whole attribute, none of them on REGISTER: AccessPath's
/// cfg_attr, debug_registered_sql's cfg, the two cfg(test) of the tests, and S1's RouteSql::text() and the two debug
/// read functions (ADR-044 D2).
const QUERY_SQL_CFG: [&str; 7] = [
    "#[cfg_attr(not(test),allow(dead_code))]",
    "#[cfg(debug_assertions)]",
    "#[cfg(any(test,debug_assertions))]",
    "#[cfg(debug_assertions)]",
    "#[cfg(debug_assertions)]",
    "#[cfg(test)]",
    "#[cfg(test)]",
];

/// A REGISTER file has no build-dependent code: identities.rs and readers.rs no cfg-family token, query_sql.rs
/// exactly the attributes of QUERY_SQL_CFG, none of them `cfg!`, `debug_assert*!`, `env!`, `option_env!`,
/// `include*!`. Comments and literals are single tokens, so these words inside them do not count.
fn register_file_problems(name: &str, src: &str, allowed_cfg: &[&str]) -> Vec<String> {
    let t = lex(src);
    let mut out = Vec::new();
    let mut attrs = Vec::new();
    for (i, tok) in t.iter().enumerate() {
        let Tok::Word(w) = tok else { continue };
        let bang = t.get(i + 1) == Some(&Tok::Punct('!'));
        if bang
            && matches!(
                w.as_str(),
                "cfg"
                    | "debug_assert"
                    | "debug_assert_eq"
                    | "debug_assert_ne"
                    | "env"
                    | "option_env"
                    | "include"
                    | "include_str"
                    | "include_bytes"
            )
        {
            out.push(format!("{name}: `{w}!` makes the file build-dependent"));
        }
        if (w == "cfg" || w == "cfg_attr") && !bang {
            let start = i.saturating_sub(2);
            if t.get(start) != Some(&Tok::Punct('#')) || t.get(start + 1) != Some(&Tok::Punct('['))
            {
                out.push(format!("{name}: `{w}` outside a plain outer attribute"));
                continue;
            }
            let mut depth = 0;
            let mut text = String::new();
            for tok in &t[start..] {
                match tok {
                    Tok::Punct(c) => {
                        text.push(*c);
                        if *c == '[' {
                            depth += 1;
                        } else if *c == ']' {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                    }
                    Tok::Word(w) => text.push_str(w),
                    other => text.push_str(&format!("{other:?}")),
                }
            }
            attrs.push(text);
        }
    }
    let mut want: Vec<String> = allowed_cfg.iter().map(|s| (*s).to_owned()).collect();
    want.sort();
    attrs.sort();
    if attrs != want {
        out.push(format!("{name}: cfg attributes {attrs:?}, not {want:?}"));
    }
    out
}

/// A string-literal token decoded as rustc decodes the escapes the REGISTER files use; None for any other escape.
fn literal_value(tok: &str) -> Option<String> {
    let body = tok.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::new();
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            '\n' => {
                while chars.peek().is_some_and(|c| c.is_whitespace()) {
                    chars.next();
                }
            }
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            '0' => out.push('\0'),
            '\\' => out.push('\\'),
            '"' => out.push('"'),
            '\'' => out.push('\''),
            _ => return None,
        }
    }
    Some(out)
}

/// Every RouteSql's REGISTER text is one whole string literal of one of the REGISTER files, so the file list is
/// complete: a text built elsewhere (format!, another file's constant) fails.
fn register_literal_problems(files: &[(&str, &str)]) -> Vec<String> {
    let mut literals = BTreeSet::new();
    for (_, src) in files {
        for tok in lex(src) {
            if let Tok::Str(s) = tok
                && let Some(v) = literal_value(&s)
            {
                literals.insert(v);
            }
        }
    }
    let mut out = Vec::new();
    for v in RouteSql::ALL {
        let id = v.id();
        match REGISTER.iter().find(|p| p.id == id) {
            Some(path) if literals.contains(&path.sql) => {}
            Some(path) => out.push(format!(
                "{v:?}: its REGISTER text is not one literal of a REGISTER file: {:?}",
                path.sql
            )),
            None => out.push(format!("{v:?}: not registered")),
        }
    }
    out
}

fn part5_problems(query_sql: &str, identities: &str, readers: &str) -> Vec<String> {
    let mut out = register_file_problems("query_sql.rs", query_sql, &QUERY_SQL_CFG);
    out.extend(register_file_problems(
        "query_sql/identities.rs",
        identities,
        &[],
    ));
    out.extend(register_file_problems("query_sql/readers.rs", readers, &[]));
    out.extend(register_literal_problems(&[
        ("query_sql.rs", query_sql),
        ("query_sql/identities.rs", identities),
        ("query_sql/readers.rs", readers),
    ]));
    out
}

#[test]
fn dc_typed_g2_part5_register_files_are_build_independent_and_hold_the_route_texts() {
    assert_eq!(
        part5_problems(QUERY_SQL_RS, IDENTITIES_RS, READERS_RS),
        Vec::<String>::new()
    );
}

/// ADR-044 §8 S1: ATK3's `cfg!` switch, a `#[cfg]` alternative, `option_env!`, `debug_assert!`, one more `cfg` or
/// `cfg_attr` attribute in query_sql.rs, a RouteSql text built by `format!` or moved out of the files: refused.
#[test]
fn dc_typed_g2_part5_register_file_negatives() {
    let spec = "\"SELECT s.spec_id, s.revision, s.sha256 FROM runs r JOIN specs s ON s.spec_id = r.spec_id WHERE r.run_id = ?1\".into()";
    let rework = IDENTITIES_RS
        .split("StmtId::TaskRework, ")
        .nth(1)
        .and_then(|rest| rest.split(".into()").next())
        .unwrap();
    assert!(rework.starts_with("sql: \"SELECT "), "{rework}");
    let rework_text = rework.trim_start_matches("sql: ");
    let mid = rework_text.len() / 2;
    let readers_fn = "pub(super) fn paths() -> Vec<AccessPath> {";
    let cases: Vec<(&str, String, String, String)> = vec![
        (
            "atk3_cfg_switch_in_readers",
            QUERY_SQL_RS.into(),
            IDENTITIES_RS.into(),
            mutate(
                READERS_RS,
                spec,
                &format!(
                    "if cfg!(debug_assertions) {{ {} }} else {{ \"SELECT 1\".into() }}",
                    spec
                ),
            ),
        ),
        (
            "cfg_alternative_item_in_readers",
            QUERY_SQL_RS.into(),
            IDENTITIES_RS.into(),
            mutate(
                READERS_RS,
                readers_fn,
                &format!("#[cfg(not(debug_assertions))]\n{readers_fn}"),
            ),
        ),
        (
            "option_env_text_in_readers",
            QUERY_SQL_RS.into(),
            IDENTITIES_RS.into(),
            mutate(
                READERS_RS,
                spec,
                &format!(
                    "option_env!(\"HOH_X\").unwrap_or({}).into()",
                    spec.trim_end_matches(".into()")
                ),
            ),
        ),
        (
            "debug_assert_in_readers",
            QUERY_SQL_RS.into(),
            IDENTITIES_RS.into(),
            mutate(
                READERS_RS,
                readers_fn,
                &format!("{readers_fn}\n    debug_assert!(true);"),
            ),
        ),
        (
            "include_str_in_identities",
            QUERY_SQL_RS.into(),
            mutate(IDENTITIES_RS, rework_text, "include_str!(\"rework.sql\")"),
            READERS_RS.into(),
        ),
        (
            "format_built_text_in_identities",
            QUERY_SQL_RS.into(),
            mutate(
                IDENTITIES_RS,
                rework_text,
                &format!(
                    "format!(\"{{}}{{}}\", {}\", \"{})",
                    &rework_text[..mid],
                    &rework_text[mid..]
                ),
            ),
            READERS_RS.into(),
        ),
        (
            "text_moved_out_of_identities",
            QUERY_SQL_RS.into(),
            mutate(IDENTITIES_RS, rework_text, "super::super::TASK_REWORK_SQL"),
            READERS_RS.into(),
        ),
        (
            "extra_cfg_in_query_sql",
            mutate(
                QUERY_SQL_RS,
                "pub(super) static REGISTER:",
                "#[cfg(test)]\npub(super) static REGISTER:",
            ),
            IDENTITIES_RS.into(),
            READERS_RS.into(),
        ),
        (
            "extra_cfg_attr_in_query_sql",
            mutate(
                QUERY_SQL_RS,
                "pub(super) static REGISTER:",
                "#[cfg_attr(test, allow(unused))]\npub(super) static REGISTER:",
            ),
            IDENTITIES_RS.into(),
            READERS_RS.into(),
        ),
        (
            "env_in_query_sql",
            mutate(
                QUERY_SQL_RS,
                "pub(super) static REGISTER:",
                "const _HOME: &str = env!(\"HOME\");\npub(super) static REGISTER:",
            ),
            IDENTITIES_RS.into(),
            READERS_RS.into(),
        ),
    ];
    let mut wrong = Vec::new();
    for (name, q, i, r) in &cases {
        let problems = part5_problems(q, i, r);
        println!("G2CASE part5 {name}: expected refused got {problems:?}");
        if problems.is_empty() {
            wrong.push(*name);
        }
    }
    assert!(wrong.is_empty(), "accepted: {wrong:?}");
}

// ---- Part 6: Reader::run_projection is one fixed transaction entry point -----------------------

const READER_RUN_PROJECTION: &str = r#"
pub fn run_projection(&self, run_id: &str) -> Result<Option<RunProjection>, PersistError> {
    // CR-047, DC-CR046d: when a test observes the Run, every statement this connection runs from before the read
    // transaction begins until after it ends.
    #[cfg(debug_assertions)]
    let _traced = self.trace.record(&self.conn as *const Connection as usize, run_id);
    let tx = read_handle::GetRunTx::begin(&self.conn, run_id)?;
    let result = commands::run_projection(&tx, run_id, &self.resource_version);
    tx.finish();
    result
}
"#;

fn reader_projection_problems(source: &str) -> Vec<String> {
    let t = lex(source);
    let heads = find_seq(&t, &words("fn run_projection"));
    let [head] = heads.as_slice() else {
        return vec![format!(
            "Reader::run_projection: {} definitions, expected one",
            heads.len()
        )];
    };
    let Some(start) = head.checked_sub(1) else {
        return vec!["Reader::run_projection: missing pub".into()];
    };
    if t.get(start) != Some(&Tok::Word("pub".into())) {
        return vec!["Reader::run_projection: missing pub".into()];
    }
    // Only documentation may precede the declaration, back to the preceding item's boundary.
    let mut before = start;
    while before > 0 && matches!(t[before - 1], Tok::Doc(_)) {
        before -= 1;
    }
    if before > 0 && !matches!(t[before - 1], Tok::Punct('}' | ';' | '{')) {
        return vec![
            "Reader::run_projection: attribute or ordinary comment before function".into(),
        ];
    }
    let bodies = fn_bodies(&t, "run_projection");
    let [body] = bodies.as_slice() else {
        return vec!["Reader::run_projection: missing body".into()];
    };
    if t[start..body.end] != words(READER_RUN_PROJECTION) {
        return vec!["Reader::run_projection: token sequence changed".into()];
    }
    Vec::new()
}

#[test]
fn dc_typed_g2_part6_reader_projection_is_pinned() {
    assert_eq!(
        reader_projection_problems(PERSISTENCE_MOD_RS),
        Vec::<String>::new()
    );
}

#[test]
fn dc_typed_g2_part6_reader_projection_negatives() {
    // The future shape is exercised before the switch; the product binding above is the red test.
    assert!(reader_projection_problems(READER_RUN_PROJECTION).is_empty());
    let baseline = READER_RUN_PROJECTION;
    let begin = "let tx = read_handle::GetRunTx::begin(&self.conn, run_id)?;";
    let finish = "tx.finish();";
    let negatives = vec![
        (
            "statement_after_BEGIN",
            mutate(
                baseline,
                begin,
                &format!("{begin} self.conn.execute_batch(\"SELECT 1\")?;"),
            ),
        ),
        (
            "statement_after_COMMIT",
            mutate(
                baseline,
                finish,
                &format!("{finish} self.conn.execute_batch(\"SELECT 1\")?;"),
            ),
        ),
        (
            "UFCS_after_BEGIN",
            mutate(
                baseline,
                begin,
                &format!(
                    "{begin} Connection::query_row(&self.conn, \"SELECT 1\", [], |_| Ok(()))?;"
                ),
            ),
        ),
        (
            "UFCS_after_COMMIT",
            mutate(
                baseline,
                finish,
                &format!(
                    "{finish} Connection::query_row(&self.conn, \"SELECT 1\", [], |_| Ok(()))?;"
                ),
            ),
        ),
        (
            "cfg",
            mutate(
                baseline,
                "pub fn run_projection",
                "#[cfg(debug_assertions)]\npub fn run_projection",
            ),
        ),
        (
            "ordinary_comment",
            mutate(
                baseline,
                "pub fn run_projection",
                "// alternate implementation\npub fn run_projection",
            ),
        ),
        ("duplicate", format!("{baseline}\n{baseline}")),
    ];
    assert!(wrong_verdicts("part6", &negatives, reader_projection_problems, true).is_empty());
}

#[test]
fn dc_typed_g2_part4_s3_transaction_and_route_shape_negatives() {
    let b = READ_HANDLE;
    let negatives = [
        (
            "second_inherent_impl",
            format!("{b}\nimpl<'d> GetRunTx<'d> {{}}\n"),
        ),
        (
            "route_borrowed_arguments",
            mutate(b, "fn route<A: 'static, R>", "fn route<A, R>"),
        ),
        (
            "route_closure",
            mutate(
                b,
                "route: fn(&dyn RouteReads, A) -> R",
                "route: impl FnOnce(&dyn RouteReads, A) -> R",
            ),
        ),
        (
            "public_raw_field",
            mutate(
                b,
                "struct GetRunTx<'c> {\n    conn: &'c Connection,",
                "struct GetRunTx<'c> {\n    pub conn: &'c Connection,",
            ),
        ),
        (
            "root_has_route_capability",
            format!("{b}\nimpl RouteReads for GetRunTx<'_> {{}}\n"),
        ),
        (
            "borrowed_finish",
            mutate(b, "fn finish(self)", "fn finish(&self)"),
        ),
        (
            "commit_in_begin",
            mutate(
                b,
                "conn.execute_batch(\"BEGIN\")",
                "conn.execute_batch(\"COMMIT\")",
            ),
        ),
        (
            "begin_in_drop",
            mutate(
                b,
                "self.conn.execute_batch(\"COMMIT\")",
                "self.conn.execute_batch(\"BEGIN\")",
            ),
        ),
    ];
    let mut accepted = Vec::new();
    for (name, source) in &negatives {
        let problems = read_handle_problems(source);
        let shape: Vec<_> = problems.iter().filter(|p| !p.contains("sha256")).collect();
        println!("G2CASE part4-S3 {name}: {shape:?}");
        if shape.is_empty() {
            accepted.push(*name);
        }
    }
    assert!(
        accepted.is_empty(),
        "shape-only checks accepted {accepted:?}"
    );
}

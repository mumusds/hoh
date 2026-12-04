//! ADR-044 G2 parts 1, 3, 4 and 5 (DC-CR046-TYPED S1): tripwires over the trusted files of getRun's read path
//! (§0). Part 1: read_sql.rs is D2's whole-file template. Part 3: the parent files hold the plain declaration lines.
//! Part 4: read_handle.rs is pinned by its digest and its shape. Part 5: the REGISTER files have no build-dependent
//! code and every RouteSql text is one whole literal of one of them. They catch an accidental edit of the trusted base;
//! a deliberate or obfuscated edit is residual R6, covered by two reviewers on every such diff (docs/19). Each part's
//! negatives are mutations of the product's own file (ADR-044 §13 item 2): the baseline is the file itself.
use std::collections::BTreeSet;

use super::super::REGISTER;
use super::super::read_sql::{ReadSql, RouteSql};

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

// ---- Part 1: read_sql.rs is D2's template ----------------------------------------------------------------------

#[derive(Debug, Default)]
struct Register {
    variants: Vec<String>,
}

#[derive(Debug, Default)]
struct Slots {
    read: Register,
    route: Register,
}

/// The slots of `file` if it is the template with valid slots, else the first difference. `stmt_ids` are the names
/// of the CR-044 statements: a ReadSql variant takes none of them (CR-053 §3.8).
fn template(file: &str, stmt_ids: &BTreeSet<String>) -> Result<Slots, String> {
    // S1 red: the template check is not written yet.
    let _ = (file, stmt_ids);
    Ok(Slots::default())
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
    let b = READ_SQL;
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
            mutate(b, "[ReadSql; 1]", "[ReadSql; 2]"),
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
                    &mutate(b, route_end, "    TaskRework,\n    H,\n}\n"),
                    "const ALL: [RouteSql; 12] = [",
                    "const ALL: [RouteSql; 13] = [\n        RouteSql::H,",
                ),
                "match self {\n            RouteSql::Watermark",
                "match self {\n            RouteSql::H => StmtId::H,\n            RouteSql::Watermark",
            ),
        ),
        (
            "read_variant_takes_a_stmtid_name",
            mutate(
                &mutate(
                    &mutate(b, "\n    H,\n", "\n    BuildStatus,\n"),
                    "[ReadSql::H]",
                    "[ReadSql::BuildStatus]",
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
        (
            "rustfmt_packed_all",
            mutate(
                b,
                "[ReadSql; 1] = [ReadSql::H];",
                "[ReadSql; 1] = [\n        ReadSql::H,\n    ];",
            ),
        ),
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

// ---- Part 3: the parent files' plain declaration lines ---------------------------------------------------------

/// The parent file contains the plain top-level line `decl` exactly once. That is all this states: it catches a
/// renamed, removed or duplicated declaration, not a wrapped one (§0, R6).
fn mod_declaration(parent: &str, decl: &str) -> Result<(), String> {
    // S1 red: the declaration check is not written yet.
    let _ = (parent, decl);
    Ok(())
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

const READ_HANDLE: &str = include_str!("../../read_handle.rs");

/// The digest, then the shape (ADR-044 D7 G2 part 4, the S1 form).
fn read_handle_problems(src: &str) -> Vec<String> {
    // S1 red: the digest and shape check is not written yet.
    let _ = src;
    Vec::new()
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
    // S1 red: the build-independence check is not written yet.
    let _ = (name, src, allowed_cfg);
    Vec::new()
}

/// Every RouteSql's REGISTER text is one whole string literal of one of the REGISTER files, so the file list is
/// complete: a text built elsewhere (format!, another file's constant) fails.
fn register_literal_problems(files: &[(&str, &str)]) -> Vec<String> {
    // S1 red: the whole-literal check is not written yet.
    let _ = files;
    Vec::new()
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

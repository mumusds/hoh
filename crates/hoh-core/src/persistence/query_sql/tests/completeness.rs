use super::*;

#[test]
fn s5_impl5_701_reviewers_four_canaries_and_normalised_arguments() {
    let mut missed = Vec::new();
    for source in [
        "fn route(conn: &Connection) { conn.query_one(SQL); }",
        "fn route(conn: &Connection) { conn.prepare_with_flags(SQL); }",
        "fn route(conn: &Connection) { conn.pragma_query_value(None, SQL, f); }",
        "fn route(conn: &Connection) { super::commands::max_seq(&*conn); }",
        "fn route(conn: &Connection) { conn.pragma(None, SQL, f); }",
        "fn route(conn: &Connection) { conn.pragma_query(None, SQL, f); }",
        "fn route(conn: &Connection) { conn.pragma_update(None, SQL, value); }",
        "fn route(conn: &Connection) { conn.some_future_query(SQL); }",
        "fn route(db: &Connection) { external::scan(((db))); }",
        "fn route(db: &Connection) { external::scan(&mut *db); }",
        "fn route(db: &Connection) { external::scan(db.deref()); }",
        "fn route(db: &Connection) { external::scan((db as &Connection)); }",
        "fn route(db: &Connection) { let alias = (&*db); external::scan(alias); }",
        "fn route(db: &Connection) { let tx = db.unchecked_transaction()?; external::scan(&*tx); }",
        "fn route(db: &Connection) { (&*db).some_future_query(SQL); }",
    ] {
        if !unregistered(source) {
            missed.push(source);
        }
    }
    assert!(missed.is_empty(), "guard missed: {missed:#?}");
}

/// The registered statements no production text references: by `StmtId::X`, or (ADR-044 D7 item 4, S1) by a
/// `RouteSql::X` whose `id()` is `StmtId::X`, evaluated in process (D2's same-name rule).
fn unreferenced(production: &str) -> Vec<StmtId> {
    let route = |id: StmtId| {
        read_sql::RouteSql::ALL
            .iter()
            .filter(|v| v.id() == id)
            .any(|v| {
                let path = format!("RouteSql::{v:?}");
                production.match_indices(&path).any(|(at, _)| {
                    !production[at + path.len()..]
                        .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                })
            })
    };
    REGISTER
        .iter()
        .filter(|p| !production.contains(&format!("StmtId::{:?}", p.id)) && !route(p.id))
        .map(|p| p.id)
        .collect()
}

/// ADR-044 D7 item 4 (CR-053 §3.4, S1): a `RouteSql::X` outside query_sql/ is a production reference of
/// `StmtId::X` when `RouteSql::X.id()` is `StmtId::X` in process; a variant nobody uses still fails (read_sql.rs is
/// under query_sql/, so `ALL` and the arms are not uses), and so does any other name.
#[test]
fn cr053_s1_item4_a_route_variant_references_its_statement() -> R {
    let reference =
        "fn route(db: &dyn RouteReads) { stats.read_row(db, RouteSql::UiRunSpec, [], f) }";
    let cases: [(&str, &str, bool); 6] = [
        ("RouteSql::UiRunSpec", reference, true),
        ("StmtId::UiRunSpec", "stmt(conn, StmtId::UiRunSpec)", true),
        ("no reference", "fn route() {}", false),
        (
            "ReadSql::UiRunSpec",
            "db.statement(ReadSql::UiRunSpec)",
            false,
        ),
        (
            "a name outside RouteSql::ALL",
            "stats.read_row(db, RouteSql::UiRunSpecs, [], f)",
            false,
        ),
        (
            "another variant",
            "stats.read_row(db, RouteSql::Watermark, [], f)",
            false,
        ),
    ];
    let mut wrong = Vec::new();
    for (name, production, referenced) in cases {
        let found = !unreferenced(production).contains(&StmtId::UiRunSpec);
        println!("CR053-S1-ITEM4 {name}: UiRunSpec referenced={found} (expected {referenced})");
        if found != referenced {
            wrong.push(name);
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
    Ok(())
}

#[test]
fn s5_impl5_703_every_stmtid_has_a_production_reference() -> R {
    fn visit(dir: &std::path::Path, text: &mut String) -> std::io::Result<()> {
        let owner = if dir.join("mod.rs").is_file() {
            dir.join("mod.rs")
        } else {
            dir.with_extension("rs")
        };
        if !owner.is_file() {
            return Ok(());
        }
        let source = std::fs::read_to_string(owner)?;
        let test_modules = regex::Regex::new(
            r"#\[cfg\(test\)\]\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*);",
        )
        .unwrap();
        let excluded: std::collections::BTreeSet<_> = test_modules
            .captures_iter(&source)
            .map(|c| c[1].to_owned())
            .collect();
        for e in std::fs::read_dir(dir)? {
            let p = e?.path();
            let name = p.file_name().unwrap().to_string_lossy();
            if name == "query_sql"
                || name == "query_sql.rs"
                || name == "tests"
                || name == "tests.rs"
                || excluded.contains(p.file_stem().unwrap().to_string_lossy().as_ref())
            {
                continue;
            }
            if p.is_dir() {
                visit(&p, text)?;
            } else if p.extension().is_some_and(|e| e == "rs") {
                let source = std::fs::read_to_string(&p)?;
                for line in source
                    .split("#[cfg(test)]\nmod tests {")
                    .next()
                    .unwrap()
                    .lines()
                {
                    if !line.trim_start().starts_with("//") {
                        text.push_str(line);
                        text.push('\n');
                    }
                }
            }
        }
        Ok(())
    }
    let mut production = String::new();
    visit(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence"),
        &mut production,
    )?;
    let mut missing = Vec::new();
    let enum_source = include_str!("../../query_sql.rs")
        .split("enum StmtId {")
        .nth(1)
        .unwrap()
        .split('}')
        .next()
        .unwrap();
    let variants: std::collections::BTreeSet<_> = enum_source
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let registered: std::collections::BTreeSet<_> =
        REGISTER.iter().map(|p| format!("{:?}", p.id)).collect();
    assert_eq!(
        variants,
        registered.iter().map(String::as_str).collect(),
        "every variant is registered"
    );
    missing.extend(unreferenced(&production));
    assert!(missing.is_empty(), "retire unused statements: {missing:?}");
    let references = regex::Regex::new(r"StmtId::([A-Za-z_][A-Za-z0-9_]*)")?;
    let ui = include_str!("../../ui.rs");
    let mut closure = [
        include_str!("../../timeline.rs"),
        include_str!("../../input_page.rs"),
        include_str!("../../evidence_page.rs"),
        include_str!("../../ui_task.rs"),
        include_str!("../../ui_projection.rs"),
        include_str!("../../pages.rs"),
    ]
    .iter()
    .map(|s| s.split("#[cfg(test)]").next().unwrap())
    .collect::<Vec<_>>();
    closure.push(
        ui.split("pub(super) fn status_counted(")
            .nth(1)
            .unwrap()
            .split("fn exact_one(")
            .next()
            .unwrap(),
    );
    closure.push(
        ui.split("pub(super) fn tail_hidden_counted")
            .nth(1)
            .unwrap()
            .split("#[cfg(test)]")
            .next()
            .unwrap(),
    );
    let guarded: std::collections::BTreeSet<_> = closure
        .iter()
        .flat_map(|s| references.captures_iter(s).map(|c| c[1].to_owned()))
        .collect();
    eprintln!(
        "S5D_REGISTER registered={} production_referenced={} guarded_distinct={} guarded={guarded:?}",
        REGISTER.len(),
        REGISTER.len(),
        guarded.len()
    );
    Ok(())
}

#[test]
fn s5_impl5_800_recovery_statements_are_registered() {
    let source = include_str!("../../ui.rs");
    let body = source
        .split("pub(super) fn recover_live_failure(")
        .nth(1)
        .unwrap()
        .split("pub(super) fn inserted(")
        .next()
        .unwrap();
    assert!(
        !body.contains("tx.execute("),
        "register recovery generation invalidation"
    );
    assert!(
        !body.contains("\"SELECT EXISTS"),
        "register recovery event identity lookup"
    );
    assert!(body.contains("StmtId::SourceEventById"));
}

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

/// The registered statements no production text references: by `StmtId::X` (whole identifier, M4T03S5-902),
/// or (ADR-044 D7 item 4, S1) by a `RouteSql::X` whose `id()` is `StmtId::X`, evaluated in process (D2's same-name rule).
fn unreferenced(production: &str) -> Vec<StmtId> {
    let has_path = |prefix: &str, name: &str| {
        let path = format!("{prefix}{name}");
        production.match_indices(&path).any(|(at, _)| {
            let before_ok =
                !production[..at].ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
            let after_ok = !production[at + path.len()..]
                .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
            before_ok && after_ok
        })
    };
    let route = |id: StmtId| {
        read_sql::RouteSql::ALL
            .iter()
            .filter(|v| v.id() == id)
            .any(|v| has_path("RouteSql::", &format!("{v:?}")))
    };
    REGISTER
        .iter()
        .filter(|p| !has_path("StmtId::", &format!("{:?}", p.id)) && !route(p.id))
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

/// The production text of the persistence sources under `dir` (`src/persistence`, or a fixture tree's in the guard's
/// own test) that [`s5_impl5_703_every_stmtid_has_a_production_reference`] reads: every product file but query_sql's,
/// in a directory whose module file exists, with comments, string literals and every `#[cfg(test)]` item stripped
/// (M4T03S5-902).
fn production_text(dir: &std::path::Path) -> R<String> {
    let mut text = String::new();
    for path in production_files(dir)? {
        let source = std::fs::read_to_string(&path)?;
        let code = call_chain::without_test_items(&call_chain::code_only(&source));
        text.push_str(&code);
        text.push('\n');
    }
    Ok(text)
}

/// The files [`production_text`] reads, in the same order: the classifier's product files, except query_sql's and
/// except a directory that has no module file of its own (CR-058 keeps both of those filters).
fn production_files(dir: &std::path::Path) -> R<Vec<std::path::PathBuf>> {
    // Test code is left out by the guards' one classifier (CR-058).
    let product: std::collections::BTreeSet<_> = crate::source_tree::product_files(dir)?
        .into_iter()
        .collect();
    let mut files = Vec::new();
    visit_files(dir, &product, &mut files)?;
    Ok(files)
}

fn visit_files(
    dir: &std::path::Path,
    product: &std::collections::BTreeSet<std::path::PathBuf>,
    files: &mut Vec<std::path::PathBuf>,
) -> std::io::Result<()> {
    let owner = if dir.join("mod.rs").is_file() {
        dir.join("mod.rs")
    } else {
        dir.with_extension("rs")
    };
    if !owner.is_file() {
        return Ok(());
    }
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        let name = p.file_name().unwrap().to_string_lossy();
        if name == "query_sql" || name == "query_sql.rs" {
            continue;
        }
        if p.is_dir() {
            visit_files(&p, product, files)?;
        } else if product.contains(&p) {
            files.push(p);
        }
    }
    Ok(())
}

#[test]
fn s5_impl5_703_every_stmtid_has_a_production_reference() -> R {
    let production =
        production_text(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence"))?;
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

/// GUARD-TESTMOD (docs/cr/CR-058-source-guards-test-modules.md): the guard judges a file by how its parent declares it.
/// The same file referencing a statement is a production reference as a product module (`pub mod x;`) and not as a
/// test module (`#[cfg(test)] mod x;`), whose file is compiled only into test builds.
#[test]
fn guard_testmod_stmtid_reference_guard_leaves_a_test_module_file_out() -> R {
    let id = REGISTER.first().ok_or("a registered statement")?.id;
    let text = format!("pub fn f() {{\n    let _ = StmtId::{id:?};\n}}\n");
    // Its old exclusion was a text search: it missed a doc comment between the attribute and `mod`, and took an
    // attribute in a comment for one.
    for (declared, product) in [
        ("pub mod", true),
        ("#[cfg(test)]\nmod", false),
        ("#[cfg(test)]\n/// Its tests.\nmod", false),
        ("// #[cfg(test)] mod x;\npub mod", true),
    ] {
        let dir = tempfile::tempdir()?;
        let crates = crate::source_tree::declared_tree(
            dir.path(),
            "hoh-core/src/persistence/x.rs",
            declared,
            &text,
        )?;
        let missing = unreferenced(&production_text(&crates.join("hoh-core/src/persistence"))?);
        assert_eq!(
            !missing.contains(&id),
            product,
            "declared `{declared}`: {id:?} missing {}",
            missing.contains(&id)
        );
    }
    Ok(())
}

/// GUARD-TESTMOD fix 1 (CR-058, GTM-R-102): [`production_files`] returns the classifier's error, naming the file, when
/// a module declaration carries a `path` attribute. On the real tree its file set is the classifier's product files
/// of `src/persistence`, minus the two filters this walker already had: query_sql, and a directory with no module file.
#[test]
fn guard_testmod_completeness_walker_returns_the_classifier_error_and_reads_its_product_files() -> R
{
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
    let err = production_files(&crates.join("hoh-core/src/persistence"))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("hoh-core/src/lib.rs:3:")
            && err.contains("path attribute")
            && err.contains("mod w"),
        "{err}"
    );
    let persistence = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let mut got = production_files(&persistence)?;
    got.sort();
    let product: std::collections::BTreeSet<_> = crate::source_tree::product_files(&persistence)?
        .into_iter()
        .collect();
    let mut expect = Vec::new();
    classified_except_query_sql(&persistence, &product, &mut expect)?;
    expect.sort();
    assert_eq!(
        got, expect,
        "completeness reads a different set than the classifier"
    );
    Ok(())
}

#[test]
fn m4t03s5_901_guard_refuses_container_destructuring_closure_and_macro_connection_escapes() {
    let mut missed = Vec::new();
    for source in [
        "fn route(conn: &Connection) { external::scan([conn]); }",
        "fn route(conn: &Connection) { external::scan(&[conn]); }",
        "fn route(conn: &Connection) { external::scan((conn,)); }",
        "fn route(conn: &Connection) { let c = { conn }; external::scan(c); }",
        "fn route(conn: &Connection) { let (c, _) = (conn, 0); external::scan(c); }",
        "fn route(conn: &Connection) { let v = vec![conn]; external::scan(v); }",
        "fn route(conn: &Connection) { (|c| external::scan(c))(conn); }",
        "fn route(conn: &Connection) { external::scan(Wrapper { conn }); }",
        "fn route(conn: &Connection) { external::scan(if ok { conn } else { conn }); }",
        "fn route(conn: &Connection) { external_query!(conn, SQL); }",
    ] {
        if !unregistered(source) {
            missed.push(source);
        }
    }
    assert!(missed.is_empty(), "M4T03S5-901 guard missed: {missed:#?}");
}

#[test]
fn m4t03s5_902_stmtid_reference_check_uses_word_boundaries_and_strips_cfg_test_items() -> R {
    // Word boundary: `StmtId::RunSpecAtH` and `StmtId::RunSpecAfterH` must not satisfy `StmtId::RunSpec`.
    let prefix_only = "pub fn f() { let _ = StmtId::RunSpecAtH; let _ = StmtId::RunSpecAfterH; }";
    let missing = unreferenced(prefix_only);
    assert!(
        missing.contains(&StmtId::RunSpec),
        "M4T03S5-902: RunSpecAtH/RunSpecAfterH must not count as a reference to StmtId::RunSpec"
    );
    assert!(!missing.contains(&StmtId::RunSpecAtH));
    assert!(!missing.contains(&StmtId::RunSpecAfterH));

    // Standalone #[cfg(test)] items outside `mod tests {` must not count as production references.
    let dir = tempfile::tempdir()?;
    let crates = crate::source_tree::write_tree(
        dir.path(),
        &[
            ("hoh-core/src/lib.rs", "pub mod persistence;\n"),
            ("hoh-core/src/persistence/mod.rs", "pub mod sample;\n"),
            (
                "hoh-core/src/persistence/sample.rs",
                "pub fn prod() {}\n\n#[cfg(test)]\npub(super) fn helper() { let _ = StmtId::RunSpec; }\n\n#[cfg(test)]\nimpl Helper {\n    fn f() { let _ = StmtId::RunSpec; }\n}\n",
            ),
        ],
    )?;
    let prod = production_text(&crates.join("hoh-core/src/persistence"))?;
    let missing_cfg = unreferenced(&prod);
    assert!(
        missing_cfg.contains(&StmtId::RunSpec),
        "M4T03S5-902: #[cfg(test)] fn/impl items must not count as production references; prod={prod:?}"
    );
    Ok(())
}

#[test]
fn m4t03s5_951_ui_writer_maintenance_statements_are_registered() {
    let source = include_str!("../../ui.rs");
    let slice = |start: &str, end: &str| {
        source
            .split(start)
            .nth(1)
            .unwrap_or_else(|| panic!("missing {start}"))
            .split(end)
            .next()
            .unwrap_or_else(|| panic!("missing {end}"))
    };
    let insert_live = slice("fn insert_live(", "pub(super) fn index_event(");
    assert!(
        insert_live.contains("StmtId::LiveBoundaryInvalidate"),
        "insert_live must use registered LiveBoundaryInvalidate"
    );
    assert!(
        !insert_live.contains("UPDATE ui_index_generations"),
        "insert_live must not run raw generation invalidation SQL"
    );

    let backfill = slice("pub(super) fn backfill(", "fn begin_new_generation(");
    assert!(
        !backfill.contains("UPDATE ui_index_generations"),
        "M4T03S5-951: backfill() must use registered StmtId::GenerationInvalidate"
    );
    assert!(
        backfill.contains("StmtId::GenerationInvalidate"),
        "M4T03S5-951: backfill() must reference StmtId::GenerationInvalidate"
    );

    let complete_boundaries = slice("fn complete_boundaries(", "fn validate(");
    assert!(
        !complete_boundaries.contains("UPDATE ui_index_generations"),
        "M4T03S5-951: complete_boundaries() must use registered StmtId::GenerationInvalidate"
    );
    assert!(
        !complete_boundaries.contains("SELECT EXISTS(SELECT 1 FROM events"),
        "M4T03S5-951: complete_boundaries() must use registered StmtId::SourceEventById"
    );
    assert!(complete_boundaries.contains("StmtId::GenerationInvalidate"));
    assert!(complete_boundaries.contains("StmtId::SourceEventById"));

    let diagnose = slice("fn diagnose(", "pub(super) fn tail_hidden(");
    assert!(
        !diagnose.contains("SELECT EXISTS(SELECT 1 FROM events"),
        "M4T03S5-951: diagnose() must use registered StmtId::SourceEventById"
    );
    assert!(
        !diagnose.contains("SELECT project_id FROM events"),
        "M4T03S5-951: diagnose() must use registered StmtId::LiveFailureProject"
    );
    assert!(diagnose.contains("StmtId::SourceEventById"));
    assert!(diagnose.contains("StmtId::LiveFailureProject"));
}

/// The classifier's product files under `dir` except query_sql and except a directory with no module file: the set
/// [`production_files`] is specified to read, computed here without calling it.
fn classified_except_query_sql(
    dir: &std::path::Path,
    product: &std::collections::BTreeSet<std::path::PathBuf>,
    files: &mut Vec<std::path::PathBuf>,
) -> std::io::Result<()> {
    let owner = if dir.join("mod.rs").is_file() {
        dir.join("mod.rs")
    } else {
        dir.with_extension("rs")
    };
    if !owner.is_file() {
        return Ok(());
    }
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        let name = p.file_name().unwrap().to_string_lossy();
        if name == "query_sql" || name == "query_sql.rs" {
            continue;
        }
        if p.is_dir() {
            classified_except_query_sql(&p, product, files)?;
        } else if product.contains(&p) {
            files.push(p);
        }
    }
    Ok(())
}

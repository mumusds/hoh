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
    production_text_for(dir, call_chain::Pipeline::Branch)
}

fn production_text_for(dir: &std::path::Path, pipeline: call_chain::Pipeline) -> R<String> {
    let mut text = String::new();
    for path in production_files(dir)? {
        let source = std::fs::read_to_string(&path)?;
        let code = pipeline.prod_code(&source);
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
    let persistence_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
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
    for pipeline in call_chain::Pipeline::BOTH {
        let production = production_text_for(&persistence_dir, pipeline)?;
        for id in unreferenced(&production) {
            if !missing.contains(&id) {
                missing.push(id);
            }
        }
    }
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

#[test]
fn low20_r100_r101_guard_detects_match_cond_let_closure_field_rename_uppercase_and_live_mutants() {
    let mut missed = Vec::new();
    for (name, source) in [
        (
            "tuple_nested",
            "fn tuple_nested(conn: &Connection, ok: bool) { let ((a,b),_) = ((0,conn),1); external::scan(b); }",
        ),
        (
            "tuple_projection",
            "fn tuple_projection(conn: &Connection, ok: bool) { let p = (conn, 0); let c = p.0; external::scan(c); }",
        ),
        (
            "captured_closure",
            "fn captured_closure(conn: &Connection, ok: bool) { let scan = || external::scan(conn); scan(); }",
        ),
        (
            "closure_return",
            "fn closure_return(conn: &Connection, ok: bool) { let pick = || conn; let c = pick(); external::scan(c); }",
        ),
        (
            "field_projection",
            "fn field_projection(conn: &Connection, ok: bool) { let w = Holder { db: conn }; external::scan(w.db); }",
        ),
        (
            "field_rename",
            "fn field_rename(conn: &Connection, ok: bool) { let w = Holder { db: conn }; let Holder { db: c } = w; external::scan(c); }",
        ),
        (
            "method_chain",
            "fn method_chain(conn: &Connection, ok: bool) { let c = [conn].first().copied().unwrap(); external::scan(c); }",
        ),
        (
            "method_tx",
            "fn method_tx(conn: &Connection, ok: bool) { let tx = conn.unchecked_transaction().unwrap(); external::scan(&tx); }",
        ),
        (
            "shadow_alias",
            "fn shadow_alias(conn: &Connection, ok: bool) { let c = 1; let c = &*conn; external::scan(c); }",
        ),
        (
            "if_let_ctor",
            "fn if_let_ctor(conn: &Connection, ok: bool) { if let Some(c) = Some(conn) { external::scan(c); } }",
        ),
        (
            "if_let_slice",
            "fn if_let_slice(conn: &Connection, ok: bool) { if let Some(c) = [conn].first().copied() { external::scan(c); } }",
        ),
        (
            "if_let_pair",
            "fn if_let_pair(conn: &Connection, ok: bool) { if let (true,c) = (ok,conn) { external::scan(c); } }",
        ),
        (
            "match_bare",
            "fn match_bare(conn: &Connection, ok: bool) { match conn { c => external::scan(c) } }",
        ),
        (
            "match_pair",
            "fn match_pair(conn: &Connection, ok: bool) { match (conn, ok) { (c,true) => external::scan(c), _=>{} } }",
        ),
        (
            "match_parentheses",
            "fn match_parentheses(conn: &Connection, ok: bool) { match (conn) { c => external::scan(c) } }",
        ),
        (
            "reborrow",
            "fn reborrow(conn: &Connection, ok: bool) { let c = &&(&*conn); external::scan(&**c); }",
        ),
        (
            "macro_nested",
            "fn macro_nested(conn: &Connection, ok: bool) { let alias = conn; escaped!{pass(&*alias)}; }",
        ),
        (
            "keyword_return",
            "fn keyword_return(conn: &Connection, ok: bool) { fn pick(db:&Connection)->&Connection { return (db); } external::scan(pick(conn)); }",
        ),
        (
            "uppercase_let",
            "fn uppercase_let(conn: &Connection, ok: bool) { let Alias = conn; external::scan(Alias); }",
        ),
        (
            "local_alias",
            "fn local_alias(conn: &Connection, ok: bool) { fn pick(db:&Connection)->&Connection { db } let c = pick(conn); external::scan(c); }",
        ),
        (
            "nested_block",
            "fn nested_block(conn: &Connection, ok: bool) { let outer = {let inner = &*conn; inner}; external::scan(outer); }",
        ),
    ] {
        if !unregistered(source) {
            missed.push(name);
        }
    }
    assert!(
        missed.is_empty(),
        "LOW20-R-100/R-101 guard missed escapes: {missed:?}"
    );

    // Reviewer live mutant canary 1 (LOW20-R-100): input_page::query_in_tx running an unregistered
    // super::user_version read through a match-tuple escape.
    let input_page_mutant = include_str!("../../input_page.rs").replacen(
        "let mut stats = QueryStats::default();",
        "let mut stats = QueryStats::default();\n    match (conn, limit) {\n        (review_db, 1..) => {\n            let _ = super::user_version(review_db)?;\n        }\n        _ => {}\n    }",
        1,
    );
    assert!(
        unregistered(&input_page_mutant),
        "LOW20-R-100 canary: input_page::query_in_tx match-tuple escape to super::user_version must be rejected"
    );

    // Reviewer live mutant canary 2 (LOW20-R-101, fixed per LOW20-R-204): anchor inside
    // insert_live, assert the unmutated slice gives false first, then assert the capitalised
    // `let Alias = conn;` pragma_query_value mutant is rejected.
    let ui_src = include_str!("../../ui.rs");
    let pristine_live_slice = insert_live_slice(ui_src);
    assert!(
        !forbidden_connection_method(&pristine_live_slice),
        "LOW20-R-204: unmutated insert_live slice must not be flagged by forbidden_connection_method"
    );
    assert!(
        cr046_501_live_path_raw_sql(ui_src).is_empty(),
        "LOW20-R-204: unmutated ui.rs must not be flagged by cr046_501_live_path_raw_sql"
    );
    let insert_live_mutant = inject_in_insert_live(
        ui_src,
        "\n        let Alias = conn;\n        let _ver: i64 = Alias.pragma_query_value(None, \"user_version\", |r| r.get(0)).map_err(sqlite_error)?;",
    );
    let mutated_live_slice = insert_live_slice(&insert_live_mutant);
    assert!(
        forbidden_connection_method(&mutated_live_slice),
        "LOW20-R-101 canary: insert_live capitalised `let Alias = conn` pragma_query_value must be rejected"
    );
    assert!(
        !cr046_501_live_path_raw_sql(&insert_live_mutant).is_empty(),
        "LOW20-R-101 canary: cr046_501_live_path_raw_sql must reject insert_live mutant"
    );

    // Narrowing preserved: typed `&dyn RouteReads` and unrelated call results are not flagged.
    for clean in [
        "fn clean_result(conn: &Connection, ok: bool) { let ok = conn.is_autocommit(); external::record(ok); }",
        "fn clean_local(conn: &Connection, ok: bool) { fn inspect(c:&Connection)->bool { c.is_autocommit() } let n = inspect(conn); external::record(n); }",
        "fn clean_route_reads(conn: &Connection) { let r: &dyn RouteReads = conn; let _ = r.registered(RouteSql::ServingGeneration); }",
    ] {
        assert!(
            !unregistered(clean),
            "LOW20-R-100/R-101 narrowing regression on clean source: {clean}"
        );
    }
}

#[test]
fn low20_r103_cfg_test_erasure_handles_array_semicolon_and_nested_block_comments() -> R {
    for (name, sample) in [
        (
            "test_array",
            "#[cfg(test)] fn t(data: [u8; 4]) { let _ = StmtId::RunSpec; }\n",
        ),
        (
            "nested_comment",
            "/* outer /* inner */ StmtId::RunSpec */\n",
        ),
    ] {
        let dir = tempfile::tempdir()?;
        let crates = crate::source_tree::write_tree(
            dir.path(),
            &[
                ("hoh-core/src/lib.rs", "pub mod persistence;\n"),
                ("hoh-core/src/persistence/mod.rs", "pub mod sample;\n"),
                ("hoh-core/src/persistence/sample.rs", sample),
            ],
        )?;
        let prod = production_text(&crates.join("hoh-core/src/persistence"))?;
        let missing = unreferenced(&prod);
        assert!(
            missing.contains(&StmtId::RunSpec),
            "LOW20-R-103 ({name}): must not count as a production reference to StmtId::RunSpec; prod={prod:?}"
        );
    }
    Ok(())
}

fn has_holes_outside_backfill(ui_source: &str) -> bool {
    call_chain::Pipeline::BOTH
        .iter()
        .any(|&pipeline| has_holes_outside_backfill_for(ui_source, pipeline))
}

fn has_holes_outside_backfill_for(ui_source: &str, pipeline: call_chain::Pipeline) -> bool {
    let code = pipeline.prod_code(ui_source);
    let mention_re = regex::Regex::new(
        r"\b(has_holes|missing_boundary|has_authoritative_close|complete_boundaries)\b",
    )
    .unwrap();
    let backfill_start = code
        .find("pub(super) fn backfill(")
        .expect("backfill definition in ui.rs");
    let backfill_end = code
        .find("fn begin_new_generation(")
        .expect("begin_new_generation in ui.rs");
    let cb_start = code
        .find("fn complete_boundaries(")
        .expect("complete_boundaries definition in ui.rs");
    let cb_open = code[cb_start..]
        .find('{')
        .map(|n| cb_start + n)
        .expect("complete_boundaries body");
    let mut depth = 0usize;
    let mut cb_end = code.len();
    for (offset, byte) in code.as_bytes()[cb_open..].iter().enumerate() {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    cb_end = cb_open + offset + 1;
                    break;
                }
            }
            _ => {}
        }
    }
    for m in mention_re.find_iter(&code) {
        let name = m.as_str();
        let before = code[..m.start()].trim_end();
        if before.ends_with("fn")
            && !before[..before.len() - 2]
                .ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        {
            continue;
        }
        let in_backfill = (backfill_start..backfill_end).contains(&m.start());
        let in_complete_boundaries =
            name == "missing_boundary" && (cb_start..cb_end).contains(&m.start());
        if !(in_backfill || in_complete_boundaries) {
            return true;
        }
    }
    false
}

/// LOW20-R-302: scan `ui.rs` AND every product file under `ui/` recursively (test files excluded
/// by the same CR-058 classifier the other guards use), on BOTH pipelines.
fn maintenance_helpers_outside_backfill_in(persistence_dir: &std::path::Path) -> R<Vec<String>> {
    let mut flagged = Vec::new();
    let ui_rs = persistence_dir.join("ui.rs");
    let ui_source = std::fs::read_to_string(&ui_rs)?;
    if has_holes_outside_backfill(&ui_source) {
        flagged.push(format!(
            "{}: maintenance helper used outside backfill()",
            ui_rs.display()
        ));
    }
    let ui_dir = persistence_dir.join("ui");
    if ui_dir.is_dir() {
        let mention_re = regex::Regex::new(
            r"\b(has_holes|missing_boundary|has_authoritative_close|complete_boundaries)\b",
        )?;
        for path in crate::source_tree::product_files(&ui_dir)? {
            let source = std::fs::read_to_string(&path)?;
            for pipeline in call_chain::Pipeline::BOTH {
                let code = pipeline.prod_code(&source);
                if let Some(m) = mention_re.find(&code) {
                    let msg = format!(
                        "{}: maintenance helper `{}` referenced in ui child module",
                        path.display(),
                        m.as_str()
                    );
                    if !flagged.contains(&msg) {
                        flagged.push(msg);
                    }
                }
            }
        }
    }
    Ok(flagged)
}

fn insert_live_slice(ui_src: &str) -> String {
    let start = ui_src
        .find("fn insert_live(")
        .expect("insert_live in ui.rs");
    let end = ui_src
        .find("pub(super) fn index_event(")
        .expect("index_event in ui.rs");
    assert!(start < end, "insert_live must precede index_event");
    ui_src[start..end].to_owned()
}

fn inject_in_insert_live(ui_src: &str, injection: &str) -> String {
    let start = ui_src
        .find("fn insert_live(")
        .expect("insert_live in ui.rs");
    let end = ui_src
        .find("pub(super) fn index_event(")
        .expect("index_event in ui.rs");
    let anchor = "    // A building generation is never a live target, even while it is the newest generation.\n    let active = status_counted(conn, &mut super::pages::QueryStats::default())?;\n    if active.index_ready {";
    let at = ui_src
        .find(anchor)
        .expect("insert_live active.index_ready anchor");
    assert!(
        (start..end).contains(&at),
        "LOW20-R-204: canary anchor must be inside insert_live (start={start}, end={end}, at={at})"
    );
    let mut out = String::with_capacity(ui_src.len() + injection.len());
    out.push_str(&ui_src[..at + anchor.len()]);
    out.push_str(injection);
    out.push_str(&ui_src[at + anchor.len()..]);
    out
}

#[test]
fn low20_r200_r201_guard_probe_table_and_canaries() {
    // DC-LOW20-GUARD G1 + G2: every round-1 escape sample (21), every round-2 sample (n1..n14),
    // the 5 clean samples, and an unknown literal prefix sample (fail closed), with expected
    // verdict and catching part ("baseline", "branch", "both", "prefix", "none").
    let catch_part = |src: &str| -> &'static str {
        if call_chain::unrecognised_literal_prefix(src).is_some() {
            return "prefix";
        }
        let base = main_baseline::forbidden_connection_method(src)
            || main_baseline::connection_escapes(src);
        let branch = forbidden_connection_method(src) || connection_escapes(src);
        match (base, branch) {
            (true, true) => "both",
            (true, false) => "baseline",
            (false, true) => "branch",
            (false, false) => "none",
        }
    };
    let table: &[(&str, &str, bool, &str)] = &[
        // Round-1 (21 escape samples)
        (
            "r1_tuple_nested",
            "fn tuple_nested(conn: &Connection, ok: bool) { let ((a,b),_) = ((0,conn),1); external::scan(b); }",
            true,
            "branch",
        ),
        (
            "r1_tuple_projection",
            "fn tuple_projection(conn: &Connection, ok: bool) { let p = (conn, 0); let c = p.0; external::scan(c); }",
            true,
            "branch",
        ),
        (
            "r1_captured_closure",
            "fn captured_closure(conn: &Connection, ok: bool) { let scan = || external::scan(conn); scan(); }",
            true,
            "both",
        ),
        (
            "r1_closure_return",
            "fn closure_return(conn: &Connection, ok: bool) { let pick = || conn; let c = pick(); external::scan(c); }",
            true,
            "branch",
        ),
        (
            "r1_field_projection",
            "fn field_projection(conn: &Connection, ok: bool) { let w = Holder { db: conn }; external::scan(w.db); }",
            true,
            "branch",
        ),
        (
            "r1_field_rename",
            "fn field_rename(conn: &Connection, ok: bool) { let w = Holder { db: conn }; let Holder { db: c } = w; external::scan(c); }",
            true,
            "branch",
        ),
        (
            "r1_method_chain",
            "fn method_chain(conn: &Connection, ok: bool) { let c = [conn].first().copied().unwrap(); external::scan(c); }",
            true,
            "branch",
        ),
        (
            "r1_method_tx",
            "fn method_tx(conn: &Connection, ok: bool) { let tx = conn.unchecked_transaction().unwrap(); external::scan(&tx); }",
            true,
            "both",
        ),
        (
            "r1_shadow_alias",
            "fn shadow_alias(conn: &Connection, ok: bool) { let c = 1; let c = &*conn; external::scan(c); }",
            true,
            "both",
        ),
        (
            "r1_if_let_ctor",
            "fn if_let_ctor(conn: &Connection, ok: bool) { if let Some(c) = Some(conn) { external::scan(c); } }",
            true,
            "both",
        ),
        (
            "r1_if_let_slice",
            "fn if_let_slice(conn: &Connection, ok: bool) { if let Some(c) = [conn].first().copied() { external::scan(c); } }",
            true,
            "branch",
        ),
        (
            "r1_if_let_pair",
            "fn if_let_pair(conn: &Connection, ok: bool) { if let (true,c) = (ok,conn) { external::scan(c); } }",
            true,
            "branch",
        ),
        (
            "r1_match_bare",
            "fn match_bare(conn: &Connection, ok: bool) { match conn { c => external::scan(c) } }",
            true,
            "branch",
        ),
        (
            "r1_match_pair",
            "fn match_pair(conn: &Connection, ok: bool) { match (conn, ok) { (c,true) => external::scan(c), _=>{} } }",
            true,
            "both",
        ),
        (
            "r1_match_parentheses",
            "fn match_parentheses(conn: &Connection, ok: bool) { match (conn) { c => external::scan(c) } }",
            true,
            "both",
        ),
        (
            "r1_reborrow",
            "fn reborrow(conn: &Connection, ok: bool) { let c = &&(&*conn); external::scan(&**c); }",
            true,
            "both",
        ),
        (
            "r1_macro_nested",
            "fn macro_nested(conn: &Connection, ok: bool) { let alias = conn; escaped!{pass(&*alias)}; }",
            true,
            "both",
        ),
        (
            "r1_keyword_return",
            "fn keyword_return(conn: &Connection, ok: bool) { fn pick(db:&Connection)->&Connection { return (db); } external::scan(pick(conn)); }",
            true,
            "both",
        ),
        (
            "r1_uppercase_let",
            "fn uppercase_let(conn: &Connection, ok: bool) { let Alias = conn; external::scan(Alias); }",
            true,
            "both",
        ),
        (
            "r1_local_alias",
            "fn local_alias(conn: &Connection, ok: bool) { fn pick(db:&Connection)->&Connection { db } let c = pick(conn); external::scan(c); }",
            true,
            "branch",
        ),
        (
            "r1_nested_block",
            "fn nested_block(conn: &Connection, ok: bool) { let outer = {let inner = &*conn; inner}; external::scan(outer); }",
            true,
            "branch",
        ),
        // Round-2 (n1..n14): n1..n5, n14 are G1/G2 regressions vs main (must be CAUGHT);
        // n13 is caught by branch; n6..n12 are R-202 backlog (both main and branch miss).
        (
            "n1_closure_paren_return",
            "fn n1(conn: &Connection, ok: bool) { let pick = || { return (conn, 0).0; }; let c = pick(); external::scan(c); }",
            true,
            "baseline",
        ),
        (
            "n2_alias_return_type",
            "fn n2(conn: &Connection, ok: bool) { type Db<'a> = &'a Connection; fn pick(db: &Connection) -> Db<'_> { return (db, 0).0; } external::scan(pick(conn)); }",
            true,
            "baseline",
        ),
        (
            "n3_nested_generic_return",
            "fn n3(conn: &Connection, ok: bool) { fn pick<T: Into<u8>>(db: &Connection, t: T) -> &Connection { return (db, t.into()).0; } external::scan(pick(conn, 0u8)); }",
            true,
            "baseline",
        ),
        (
            "n4_raw_c_string_hides_call",
            r##"fn n4(conn: &Connection, ok: bool) { let _x = cr"\"; external::scan(conn); let _q = '"'; }"##,
            true,
            "both",
        ),
        (
            "n5_raw_c_string_hides_alias",
            r##"fn n5(conn: &Connection, ok: bool) { let _x = cr"\"; let c = conn; let _q = '"'; external::scan(c); }"##,
            true,
            "both",
        ),
        (
            "n6_if_let_block_rhs",
            "fn n6(conn: &Connection, ok: bool) { if let (c, true) = { (conn, ok) } { external::scan(c); } }",
            false,
            "none",
        ),
        (
            "n7_match_block_scrutinee",
            "fn n7(conn: &Connection, ok: bool) { match { conn } { c => external::scan(c) } }",
            false,
            "none",
        ),
        (
            "n8_for_loop_binding",
            "fn n8(conn: &Connection, ok: bool) { for c in [conn, conn] { external::scan(c); } }",
            false,
            "none",
        ),
        (
            "n9_late_init",
            "fn n9(conn: &Connection, ok: bool) { let c; c = conn; external::scan(c); }",
            false,
            "none",
        ),
        (
            "n10_closure_param_iter",
            "fn n10(conn: &Connection, ok: bool) { [conn].iter().for_each(|c| external::scan(c)); }",
            false,
            "none",
        ),
        (
            "n11_raw_ident_alias",
            "fn n11(conn: &Connection, ok: bool) { let r#match = conn; external::scan(r#match); }",
            false,
            "none",
        ),
        (
            "n12_while_let_block_rhs",
            "fn n12(conn: &Connection, ok: bool) { while let (c, true) = { (conn, ok) } { external::scan(c); break; } }",
            false,
            "none",
        ),
        (
            "n13_let_else_alias",
            "fn n13(conn: &Connection, ok: bool) { let [c] = [conn] else { return; }; external::scan(c); }",
            true,
            "branch",
        ),
        (
            "n14_closure_paren_return_mid",
            "fn n14(conn: &Connection, ok: bool) { let pick = |k: bool| { if k { return (conn, 0).0; } unreachable!() }; let c = pick(ok); external::scan(c); }",
            true,
            "baseline",
        ),
        // G2 unknown literal prefix (fail closed)
        (
            "u1_unknown_literal_prefix",
            r#"fn u1(conn: &Connection) { let _x = foo"bar"; }"#,
            true,
            "prefix",
        ),
        // 5 clean samples (must not be flagged)
        (
            "c1_route_reads_typed",
            "fn c1(conn: &Connection) { let r: &dyn RouteReads = conn; let _ = r.registered(RouteSql::ServingGeneration); }",
            false,
            "none",
        ),
        (
            "c2_unrelated_result",
            "fn c2(conn: &Connection, ok: bool) { let ok = conn.is_autocommit(); external::record(ok); }",
            false,
            "none",
        ),
        (
            "c3_local_bool_fn",
            "fn c3(conn: &Connection, ok: bool) { fn inspect(c:&Connection)->bool { c.is_autocommit() } let n = inspect(conn); external::record(n); }",
            false,
            "none",
        ),
        (
            "c4_match_registered_row",
            "fn c4(conn: &Connection, run_id: &str) { let mut stats = QueryStats::default(); match stats.registered_row(conn, StmtId::RunExists, params![run_id], |r| r.get(0)) { Ok(true) => external::record(1), _ => {} } }",
            false,
            "none",
        ),
        (
            "c5_if_let_registered_row",
            "fn c5(conn: &Connection, run_id: &str) { let mut stats = QueryStats::default(); if let Ok(n) = stats.registered_row(conn, StmtId::Watermark, [], |r| r.get::<_, i64>(0)) { external::record(n); } }",
            false,
            "none",
        ),
    ];
    let mut mismatches = Vec::new();
    for (name, src, expected, expected_part) in table {
        let got = unregistered(src);
        let part = catch_part(src);
        if got != *expected || part != *expected_part {
            mismatches.push(format!(
                "{name}: expected=({expected},{expected_part}), got=({got},{part})"
            ));
        }
    }
    assert!(
        mismatches.is_empty(),
        "DC-LOW20-GUARD probe table mismatches: {mismatches:?}"
    );

    // Reviewer live mutants m-e1, m-e1b, m-e2, m-e3 as named canaries on input_page.rs.
    let pristine = include_str!("../../input_page.rs");
    assert!(
        !unregistered(pristine),
        "pristine input_page.rs must not be flagged"
    );
    let anchor = "let mut stats = QueryStats::default();";
    for (name, injection) in [
        (
            "m-e1",
            "\n    let review_pick = || { return (conn, 0).0; };\n    let review_db = review_pick();\n    let _review_v = super::user_version(review_db)?;",
        ),
        (
            "m-e1b",
            "\n    let review_pick = || { if limit < usize::MAX { return (conn, 0).0; } unreachable!() };\n    let review_db = review_pick();\n    let _review_v = super::user_version(review_db)?;",
        ),
        (
            "m-e2",
            "\n    type ReviewDb<'a> = &'a Connection;\n    fn review_pick(db: &Connection) -> ReviewDb<'_> { return (db, 0).0; }\n    let _review_v = super::user_version(review_pick(conn))?;",
        ),
        (
            "m-e3",
            "\n    let _review_x = cr\"\\\";\n    let _review_v = super::user_version(conn)?;\n    let _review_q = '\"';",
        ),
    ] {
        let mutated = pristine.replacen(anchor, &format!("{anchor}{injection}"), 1);
        assert!(
            unregistered(&mutated),
            "DC-LOW20-GUARD canary {name} must be rejected by unregistered()"
        );
    }
}

#[test]
fn low20_r203_cfg_test_const_generic_and_raw_c_string() -> R {
    // DC-LOW20-GUARD r2 H2: s7 (const generic block `{ 2 }` in a #[cfg(test)] return type) is
    // withdrawn to M4 low backlog LOW20-S7-PRECISION; without_test_items uses fix-1 terminators,
    // so s7 stops erasing at `{ 2 }` and leaves `{ let _ = StmtId::RunSpec; }` visible
    // (expect_missing == false, stricter as on fix 1). s8 keeps expect_missing == true.
    for (name, expect_missing, sample) in [
        (
            "s7_const_generic_block_return",
            false,
            "#[cfg(test)] fn t() -> Foo<{ 2 }> { let _ = StmtId::RunSpec; }\n",
        ),
        (
            "s8_raw_c_string_reveals_literal",
            true,
            "fn prod() { let _x = cr\"\\\"; let _y = \"StmtId::RunSpec\"; let _q = '\"'; }\n",
        ),
    ] {
        let dir = tempfile::tempdir()?;
        let crates = crate::source_tree::write_tree(
            dir.path(),
            &[
                ("hoh-core/src/lib.rs", "pub mod persistence;\n"),
                ("hoh-core/src/persistence/mod.rs", "pub mod sample;\n"),
                ("hoh-core/src/persistence/sample.rs", sample),
            ],
        )?;
        let prod = production_text(&crates.join("hoh-core/src/persistence"))?;
        let missing = unreferenced(&prod).contains(&StmtId::RunSpec);
        assert_eq!(
            missing, expect_missing,
            "LOW20-R-203 ({name}): expected missing={expect_missing}, got {missing}; prod={prod:?}"
        );
    }
    Ok(())
}

#[test]
fn low20_r105_has_holes_is_called_only_from_backfill() -> R {
    let persistence_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let flagged = maintenance_helpers_outside_backfill_in(&persistence_dir)?;
    assert!(
        flagged.is_empty(),
        "LOW20-R-105/R-205/R-302: maintenance helpers must only be used from backfill(): {flagged:?}"
    );
    let ui_src = include_str!("../../ui.rs");
    for (name, injection) in [
        (
            "m-105-has-holes",
            "\n        let _ = has_holes(conn, active.generation, active.indexed_through)?;",
        ),
        (
            "m-105mb",
            "\n        let _ = missing_boundary(conn, active.generation)?;",
        ),
        (
            "m-105ac",
            "\n        let _ = has_authoritative_close(conn, \"review-run\", 1)?;",
        ),
        (
            "m-105fp",
            "\n        let review_h = has_holes;\n        let _ = review_h(conn, active.generation, active.indexed_through)?;",
        ),
    ] {
        let mutant = inject_in_insert_live(ui_src, injection);
        assert!(
            has_holes_outside_backfill(&mutant),
            "LOW20-R-205 canary {name}: wiring maintenance helper into insert_live() must be flagged"
        );
    }
    Ok(())
}

#[test]
fn dc_low20_guard_r2_wti_overrun_table_and_canaries() -> R {
    // Table of o1..o9 (review3 ev/probe-matrix.txt): production code after a #[cfg(test)] item
    // containing `<`, `<<`, or `<=` must remain visible on BOTH pipelines (never erased to EOF).
    let wti_table: &[(&str, &str, bool, &str)] = &[
        (
            "o1_test_const_shift",
            "#[cfg(test)]\nconst SHIFT: u32 = 1 << 3;\nfn prod() { PROD_MARK(); }\n",
            true,
            "both",
        ),
        (
            "o2_test_const_lt",
            "#[cfg(test)]\nconst SMALL: bool = 1 < 2;\nfn prod() { PROD_MARK(); }\n",
            true,
            "both",
        ),
        (
            "o3_test_stmt_assert_lt",
            "fn prod(n: u32) {\n    #[cfg(test)]\n    assert!(n < 10);\n    PROD_MARK();\n}\nfn prod2() { PROD_MARK(); }\n",
            true,
            "both",
        ),
        (
            "o4_test_const_le",
            "#[cfg(test)]\nconst LE: bool = 1 <= 2;\nfn prod() { PROD_MARK(); }\n",
            true,
            "both",
        ),
        (
            "o5_s7_const_generic_block",
            "#[cfg(test)] fn t() -> Foo<{ 2 }> { TEST_MARK(); }\nfn prod() { PROD_MARK(); }\n",
            true,
            "both",
        ),
        (
            "o6_generic_return_balanced",
            "#[cfg(test)] fn t() -> Option<Vec<u8>> { TEST_MARK(); }\nfn prod() { PROD_MARK(); }\n",
            true,
            "both",
        ),
        (
            "o7_test_static_shift_then_macro",
            "#[cfg(test)]\nstatic S: usize = 1 << 20;\nmacro_rules! m { () => {}; }\n",
            true,
            "both",
        ),
        (
            "o8_test_let_lt_in_fn",
            "fn prod(n: u32) {\n    #[cfg(test)]\n    let _small = n < 10;\n    PROD_MARK();\n}\n",
            true,
            "both",
        ),
        (
            "o9_test_const_gt_then_lt",
            "#[cfg(test)]\nconst B: bool = 2 > 1 && 1 < 2;\nfn prod() { PROD_MARK(); }\n",
            true,
            "both",
        ),
    ];
    let visible = |t: &str| t.contains("PROD_MARK") || t.contains("macro_rules");
    for (name, src, expect_visible, expect_which) in wti_table {
        let main_vis = visible(&call_chain::Pipeline::Main.prod_code(src));
        let branch_vis = visible(&call_chain::Pipeline::Branch.prod_code(src));
        let which = match (main_vis, branch_vis) {
            (true, true) => "both",
            (true, false) => "main",
            (false, true) => "branch",
            (false, false) => "none",
        };
        assert_eq!(
            (main_vis || branch_vis, which),
            (*expect_visible, *expect_which),
            "LOW20-R-300 WTI table ({name}): expected ({expect_visible}, {expect_which}), got ({}, {which})",
            main_vis || branch_vis
        );
    }

    // R-103 overrun probes p3, p4 (review3 ev/probe-matrix.txt): production StmtId::RunSpec
    // after a #[cfg(test)] item with `<<` or `<` must remain visible (missing == false).
    for (name, sample) in [
        (
            "p3_production_after_test_shift_const",
            "#[cfg(test)]\nconst SHIFT: u32 = 1 << 3;\nfn prod() { let _ = StmtId::RunSpec; }\n",
        ),
        (
            "p4_production_after_test_assert_lt",
            "fn prod(n: u32) {\n    #[cfg(test)]\n    assert!(n < 10);\n    let _ = StmtId::RunSpec;\n}\n",
        ),
    ] {
        let dir = tempfile::tempdir()?;
        let crates = crate::source_tree::write_tree(
            dir.path(),
            &[
                ("hoh-core/src/lib.rs", "pub mod persistence;\n"),
                ("hoh-core/src/persistence/mod.rs", "pub mod sample;\n"),
                ("hoh-core/src/persistence/sample.rs", sample),
            ],
        )?;
        let prod = production_text(&crates.join("hoh-core/src/persistence"))?;
        assert!(
            !unreferenced(&prod).contains(&StmtId::RunSpec),
            "LOW20-R-300 ({name}): production StmtId::RunSpec must stay visible; prod={prod:?}"
        );
    }

    // Named canary m-300b: rusqlite outside persistence after `#[cfg(test)] const ... = 1 << 3;`.
    let shift = "#[cfg(test)]\n#[allow(dead_code)]\nconst REVIEW3C_SHIFT: u32 = 1 << 3;\n";
    {
        let dir = tempfile::tempdir()?;
        let text = format!(
            "{shift}\n#[allow(dead_code)]\nfn review3c_rusqlite(c: &rusqlite::Connection) -> bool {{ c.is_autocommit() }}\n"
        );
        let crates =
            crate::source_tree::declared_tree(dir.path(), "hoh-core/src/ids.rs", "pub mod", &text)?;
        let found = call_chain::sql_outside_persistence_in(&crates.join("hoh-core/src"))?;
        assert!(
            !found.is_empty(),
            "LOW20-R-300 canary m-300b: rusqlite outside persistence after 1 << 3 must be flagged"
        );
    }

    // Named canary m-300c: has_holes in try_index after `#[cfg(test)] const ... = 1 << 3;`.
    {
        let ui_src = include_str!("../../ui.rs");
        let cb_end = "    Ok(false)\n}\n\nfn validate(kind: &str, p: &Value)";
        let try_anchor =
            "    let classified = classification(conn, generation, seq, kind, p, run)?;\n";
        let mutated = ui_src
            .replacen(
                cb_end,
                &format!("    Ok(false)\n}}\n\n{shift}\nfn validate(kind: &str, p: &Value)"),
                1,
            )
            .replacen(
                try_anchor,
                &format!("{try_anchor}    let _ = has_holes(conn, generation, seq)?;\n"),
                1,
            );
        assert!(
            has_holes_outside_backfill(&mutated),
            "LOW20-R-300 canary m-300c: has_holes in try_index after 1 << 3 must be flagged"
        );
    }

    // Named canary m-300d: macro_rules! in persistence after `#[cfg(test)] const ... = 1 << 3;`.
    {
        let dir = tempfile::tempdir()?;
        let text = format!(
            "{shift}\n#[allow(unused_macros)]\nmacro_rules! review3c_m {{\n    () => {{}};\n}}\n"
        );
        let crates = crate::source_tree::declared_tree(
            dir.path(),
            "hoh-core/src/persistence/stream.rs",
            "pub mod",
            &text,
        )?;
        let src = call_chain::sources(&crates.join("hoh-core/src/persistence"))?;
        let found = call_chain::global_problems(&call_chain::tree(&src)?, &src);
        assert!(
            !found.is_empty(),
            "LOW20-R-300 canary m-300d: macro_rules! in persistence after 1 << 3 must be flagged"
        );
    }

    Ok(())
}

#[test]
fn dc_low20_guard_r2_r301_route_bindings_table() {
    // LOW20-R-301: u1, u3, u4 RouteReads alias samples must be caught by main_baseline::bindings
    // in both route_problems and unregistered_in.
    let table: &[(&str, &str)] = &[
        (
            "u1_route_tuple_alias",
            "fn u1(r: &dyn RouteReads) { let (x, _) = (r, 0); let mut statement = x.registered(RouteSql::ServingGeneration)?; statement.query_row([], f)?; }",
        ),
        (
            "u3_route_block_alias",
            "fn u3(r: &dyn RouteReads) { let x = { r }; let mut statement = x.registered(RouteSql::ServingGeneration)?; statement.query_row([], f)?; }",
        ),
        (
            "u4_route_match_alias",
            "fn u4(r: &dyn RouteReads) { match r { x => { x.registered(RouteSql::ServingGeneration)?.query_row([], f)?; } } }",
        ),
    ];
    for (name, src) in table {
        assert!(
            !route_problems("", src).is_empty(),
            "LOW20-R-301 ({name}): route_problems must flag alias via main_baseline::bindings"
        );
        assert!(
            unregistered(src),
            "LOW20-R-301 ({name}): unregistered must flag alias via main_baseline::bindings"
        );
    }
}

#[test]
fn dc_low20_guard_r2_r302_ui_child_canary() -> R {
    // LOW20-R-302 canary m-305child: super::has_holes in ui/reducer.rs::winners must be flagged
    // by the maintenance-helper guard scanning ui.rs and all ui/** product files.
    let real_persistence = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/persistence");
    let win_anchor = "pub(super) fn winners(conn: &Connection, g: i64, seq: i64) -> Result<(), PersistError> {\n";
    let dir = tempfile::tempdir()?;
    let mut entries: Vec<(String, String)> = vec![
        (
            "hoh-core/src/lib.rs".into(),
            "pub mod persistence;\n".into(),
        ),
        (
            "hoh-core/src/persistence/mod.rs".into(),
            "pub mod ui;\n".into(),
        ),
        (
            "hoh-core/src/persistence/ui.rs".into(),
            std::fs::read_to_string(real_persistence.join("ui.rs"))?,
        ),
    ];
    let mut stack = vec![real_persistence.join("ui")];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d)? {
            let p = entry?.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|e| e == "rs") {
                let rel = p.strip_prefix(&real_persistence)?;
                let mut content = std::fs::read_to_string(&p)?;
                if rel == std::path::Path::new("ui/reducer.rs") {
                    assert!(
                        content.contains(win_anchor),
                        "winners anchor must exist in ui/reducer.rs"
                    );
                    content = content.replacen(
                        win_anchor,
                        &format!("{win_anchor}    let _ = super::has_holes(conn, g, seq)?;\n"),
                        1,
                    );
                }
                entries.push((
                    format!("hoh-core/src/persistence/{}", rel.display()),
                    content,
                ));
            }
        }
    }
    let refs: Vec<(&str, &str)> = entries
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let crates = crate::source_tree::write_tree(dir.path(), &refs)?;
    let flagged =
        maintenance_helpers_outside_backfill_in(&crates.join("hoh-core/src/persistence"))?;
    assert!(
        !flagged.is_empty(),
        "LOW20-R-302 canary m-305child: super::has_holes in ui/reducer.rs must be flagged"
    );
    Ok(())
}

#[test]
fn dc_low20_guard_r2_every_guard_consults_both_pipelines() {
    // Structural test (DC-LOW20-GUARD r2): verify call_chain::main_baseline exists and every
    // guard entry point in query_sql/tests* consults both pipelines.
    let call_chain_src = include_str!("call_chain.rs");
    let completeness_src = include_str!("completeness.rs");
    let tests_src = include_str!("../tests.rs");

    assert!(
        call_chain_src.contains("pub(super) mod main_baseline {"),
        "DC-LOW20-GUARD r2: call_chain.rs must define pub(super) mod main_baseline"
    );
    assert!(
        call_chain_src.contains("pub(super) enum Pipeline"),
        "DC-LOW20-GUARD r2: call_chain.rs must define Pipeline::BOTH"
    );

    let extract_fn = |src: &str, sig: &str| -> String {
        let start = src
            .find(sig)
            .unwrap_or_else(|| panic!("missing guard entry point `{sig}`"));
        let open = src[start..].find('{').map(|n| start + n).expect("fn brace");
        let mut depth = 0usize;
        let mut end = src.len();
        for (offset, byte) in src.as_bytes()[open..].iter().enumerate() {
            match byte {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = open + offset + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        src[start..end].to_owned()
    };

    for (file, src, sig, required_token) in [
        (
            "call_chain.rs",
            call_chain_src,
            "pub(super) fn sql_outside_persistence_in(",
            "Pipeline::BOTH",
        ),
        (
            "call_chain.rs",
            call_chain_src,
            "pub(super) fn global_problems(",
            "Pipeline::BOTH",
        ),
        (
            "call_chain.rs",
            call_chain_src,
            "fn text_guard(",
            "Pipeline::BOTH",
        ),
        (
            "call_chain.rs",
            call_chain_src,
            "fn connection_open_problems(",
            "Pipeline::BOTH",
        ),
        (
            "completeness.rs",
            completeness_src,
            "fn s5_impl5_703_every_stmtid_has_a_production_reference(",
            "Pipeline::BOTH",
        ),
        (
            "completeness.rs",
            completeness_src,
            "fn has_holes_outside_backfill(",
            "Pipeline::BOTH",
        ),
        (
            "completeness.rs",
            completeness_src,
            "fn maintenance_helpers_outside_backfill_in(",
            "Pipeline::BOTH",
        ),
        (
            "tests.rs",
            tests_src,
            "fn route_problems(",
            "Pipeline::BOTH",
        ),
        (
            "tests.rs",
            tests_src,
            "fn unregistered_in(",
            "main_baseline::bindings",
        ),
        (
            "tests.rs",
            tests_src,
            "fn cr046_501_live_path_raw_sql(",
            "Pipeline::BOTH",
        ),
    ] {
        let body = extract_fn(src, sig);
        assert!(
            body.contains(required_token),
            "DC-LOW20-GUARD r2 structural check: `{sig}` in {file} must consult both pipelines (`{required_token}`)"
        );
    }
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

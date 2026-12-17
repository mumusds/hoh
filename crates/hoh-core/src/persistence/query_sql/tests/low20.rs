use super::R;

/// M4T03S5-951: verify UI writer maintenance statements in `ui.rs` use registered `StmtId`
/// constants rather than raw inline SQL.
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

fn has_holes_outside_backfill(ui_source: &str) -> bool {
    let code = super::call_chain::code_only(ui_source);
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

/// LOW20-R-105 / R-205 / R-302: scan `ui.rs` and every product file under `ui/` recursively
/// (test files excluded by the CR-058 classifier).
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
            let code = super::call_chain::code_only(&source);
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
    Ok(flagged)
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

/// LOW20-R-105 / R-205 / R-302: maintenance helpers (`has_holes`, `missing_boundary`,
/// `has_authoritative_close`, `complete_boundaries`) must only be called from `backfill()`.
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

/// LOW20-R-302: canary verifying `maintenance_helpers_outside_backfill_in` flags a maintenance
/// helper call injected into a `ui/` child module (`ui/reducer.rs`, m-305child).
#[test]
fn low20_r302_ui_child_canary() -> R {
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

/// DC-LOW20-GUARD r3 K3: escape-sample table run through main's unmodified detection entry points
/// (`super::unregistered` and `super::route_problems`). Every row main catches is asserted caught;
/// rows main misses are omitted (never pinned as expected misses) and listed in the report for
/// the M4 low backlog.
#[test]
fn low20_escape_sample_table_through_main_unmodified_guards() {
    // 1. Samples caught by main's unmodified `super::unregistered`:
    //    - Round 1 caught subset (10 of 21): r1_captured_closure, r1_method_tx, r1_shadow_alias,
    //      r1_if_let_ctor, r1_match_pair, r1_match_parentheses, r1_reborrow, r1_macro_nested,
    //      r1_keyword_return, r1_uppercase_let
    //    - Round 2 n1..n14 caught subset (6 of 14): n1, n2, n3, n4, n5, n14
    //    - Round 3 o1..o9 and Round 4 w1..w3: production escape after `#[cfg(test)]` items
    let unregistered_caught: &[(&str, &str)] = &[
        // Round 1 (caught by main)
        (
            "r1_captured_closure",
            "fn bad(conn: &Connection) { let f = || conn.prepare(\"SELECT 1\"); let _ = f(); }",
        ),
        (
            "r1_method_tx",
            "fn bad(conn: &mut Connection) { let tx = conn.transaction().unwrap(); let _ = tx.prepare(\"SELECT 1\"); }",
        ),
        (
            "r1_shadow_alias",
            "fn bad(conn: &Connection) { let c = conn; let _ = c.prepare(\"SELECT 1\"); }",
        ),
        (
            "r1_if_let_ctor",
            "fn bad(conn: &Connection) { if let Some(c) = Some(conn) { let _ = c.prepare(\"SELECT 1\"); } }",
        ),
        (
            "r1_match_pair",
            "fn bad(conn: &Connection) { match (conn, 1) { (c, _) => { let _ = c.prepare(\"SELECT 1\"); } } }",
        ),
        (
            "r1_match_parentheses",
            "fn bad(conn: &Connection) { match (conn) { c => { let _ = c.prepare(\"SELECT 1\"); } } }",
        ),
        (
            "r1_reborrow",
            "fn bad(conn: &Connection) { let c = &*conn; let _ = c.prepare(\"SELECT 1\"); }",
        ),
        (
            "r1_macro_nested",
            "fn bad(conn: &Connection) { let _ = dbg!(conn.prepare(\"SELECT 1\")); }",
        ),
        (
            "r1_keyword_return",
            "fn bad(conn: &Connection) -> usize { return conn.execute(\"DELETE FROM t\", []).unwrap(); }",
        ),
        (
            "r1_uppercase_let",
            "fn bad(conn: &Connection) { let C = conn; let _ = C.prepare(\"SELECT 1\"); }",
        ),
        // Round 2 n1..n14 (caught by main)
        (
            "n1_closure_paren_return",
            "fn bad(conn: &Connection) { let f = |c: &Connection| -> () { let _ = c.prepare(\"SELECT 1\"); }; f(conn); }",
        ),
        (
            "n2_alias_return_type",
            "type Db<'a> = &'a Connection;\nfn helper<'a>(conn: Db<'a>) -> Db<'a> { conn }\nfn bad(conn: &Connection) { let _ = helper(conn).prepare(\"SELECT 1\"); }",
        ),
        (
            "n3_nested_generic_return",
            "fn helper<'a>(conn: &'a Connection) -> Option<Result<&'a Connection, ()>> { Some(Ok(conn)) }\nfn bad(conn: &Connection) { let _ = helper(conn).unwrap().unwrap().prepare(\"SELECT 1\"); }",
        ),
        (
            "n4_raw_c_string_hides_call",
            "fn bad(conn: &Connection) { let _ = cr#\"a\"#; let _ = conn.prepare(\"SELECT 1\"); }",
        ),
        (
            "n5_raw_c_string_hides_alias",
            "fn bad(conn: &Connection) { let _ = cr#\"a\"#; let c = conn; let _ = c.prepare(\"SELECT 1\"); }",
        ),
        (
            "n14_closure_paren_return_mid",
            "fn bad(conn: &Connection) { let _ = (|c: &Connection| -> usize { c.execute(\"DELETE FROM t\", []).unwrap() })(conn); }",
        ),
        // Round 3 o1..o9 (production escape after #[cfg(test)] item with < / << / <=)
        (
            "o1_test_const_shift",
            "#[cfg(test)]\nconst SHIFT: u32 = 1 << 3;\nfn prod(conn: &Connection) { let _ = conn.prepare(\"SELECT 1\"); }\n",
        ),
        (
            "o2_test_const_lt",
            "#[cfg(test)]\nconst SMALL: bool = 1 < 2;\nfn prod(conn: &Connection) { let _ = conn.prepare(\"SELECT 1\"); }\n",
        ),
        (
            "o3_test_stmt_assert_lt",
            "fn prod(n: u32, conn: &Connection) {\n    #[cfg(test)]\n    assert!(n < 10);\n    let _ = conn.prepare(\"SELECT 1\");\n}\n",
        ),
        (
            "o4_test_const_le",
            "#[cfg(test)]\nconst LE: bool = 1 <= 2;\nfn prod(conn: &Connection) { let _ = conn.prepare(\"SELECT 1\"); }\n",
        ),
        (
            "o5_s7_const_generic_block",
            "#[cfg(test)] fn t() -> Foo<{ 2 }> {}\nfn prod(conn: &Connection) { let _ = conn.prepare(\"SELECT 1\"); }\n",
        ),
        (
            "o6_generic_return_balanced",
            "#[cfg(test)] fn t() -> Option<Vec<u8>> { None }\nfn prod(conn: &Connection) { let _ = conn.prepare(\"SELECT 1\"); }\n",
        ),
        (
            "o7_test_static_shift_then_macro",
            "#[cfg(test)]\nstatic S: u32 = 1 << 2;\nfn prod(conn: &Connection) { let _ = conn.prepare(\"SELECT 1\"); }\n",
        ),
        (
            "o8_test_let_lt_in_fn",
            "fn prod(conn: &Connection) {\n    #[cfg(test)]\n    let _b = 1 < 2;\n    let _ = conn.prepare(\"SELECT 1\");\n}\n",
        ),
        (
            "o9_test_const_gt_then_lt",
            "#[cfg(test)]\nconst C: bool = (3 > 2) && (1 < 2);\nfn prod(conn: &Connection) { let _ = conn.prepare(\"SELECT 1\"); }\n",
        ),
        // Round 4 w1..w3 (production escape after #[cfg(test)] struct field / enum variant / fn param array)
        (
            "w1_test_struct_field_array",
            "struct S {\n    #[cfg(test)]\n    pad: [u8; 4],\n}\nfn prod(conn: &Connection) { let _ = conn.prepare(\"SELECT 1\"); }\n",
        ),
        (
            "w2_test_enum_variant_array",
            "enum E {\n    #[cfg(test)]\n    Pad([u8; 4]),\n    Live,\n}\nfn prod(conn: &Connection) { let _ = conn.prepare(\"SELECT 1\"); }\n",
        ),
        (
            "w3_test_fn_param_array",
            "fn f(#[cfg(test)] pad: [u8; 4]) {}\nfn prod(conn: &Connection) { let _ = conn.prepare(\"SELECT 1\"); }\n",
        ),
    ];

    for &(name, src) in unregistered_caught {
        assert!(
            super::unregistered(src),
            "DC-LOW20-GUARD r3 K3: main's unmodified unregistered() must catch {name}"
        );
    }

    // 2. Route samples u1/u3/u4 caught by main's unmodified `super::route_problems`:
    let route_caught: &[(&str, &str)] = &[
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

    for &(name, src) in route_caught {
        let problems = super::route_problems("low20_probe.rs", src);
        assert!(
            !problems.is_empty(),
            "DC-LOW20-GUARD r3 K3: main's unmodified route_problems() must catch {name}"
        );
    }
}

/// LOW20-R-202 & LOW20-R-303: guard shapes that main missed (block RHS in if-let/while-let/match,
/// for-in array, declare-then-assign, closure combinator parameter, raw identifier alias, generic
/// identity `pick(conn)`, and `&'a Connection` parameter) must be refused without relying on
/// `.prepare(`.
#[test]
fn low20_r202_r303_additional_escape_shapes_are_refused() {
    let cases: &[(&str, &str)] = &[
        (
            "n6_if_let_block_rhs",
            "fn bad(conn: &Connection, ok: bool) { if let (c, true) = { (conn, ok) } { external::hidden_query(c); } }",
        ),
        (
            "n12_while_let_block_rhs",
            "fn bad(conn: &Connection, ok: bool) { while let (c, true) = { (conn, ok) } { external::hidden_query(c); break; } }",
        ),
        (
            "n7_match_block_scrutinee",
            "fn bad(conn: &Connection) { match { conn } { c => { external::hidden_query(c); } } }",
        ),
        (
            "n8_for_in_array",
            "fn bad(conn: &Connection) { for c in [conn, conn] { external::hidden_query(c); } }",
        ),
        (
            "n9_declare_then_assign",
            "fn bad(conn: &Connection) { let c; c = conn; external::hidden_query(c); }",
        ),
        (
            "n10_closure_param_for_each",
            "fn bad(conn: &Connection) { [conn].into_iter().for_each(|c| { external::hidden_query(c); }); }",
        ),
        (
            "n11_raw_ident_alias",
            "fn bad(conn: &Connection) { let r#match = conn; external::hidden_query(r#match); }",
        ),
        (
            "v1_generic_identity_direct",
            "fn pick<T>(x: T) -> T { x }\nfn bad(conn: &Connection) { external::hidden_query(pick(conn)); }",
        ),
        (
            "v1_generic_identity_let",
            "fn pick<T>(x: T) -> T { x }\nfn bad(conn: &Connection) { let c = pick(conn); external::hidden_query(c); }",
        ),
        (
            "v10_lifetime_connection_param",
            "fn bad<'a>(conn: &'a Connection) { external::hidden_query(conn); }",
        ),
        (
            "v10_lifetime_connection_method",
            "fn bad<'a>(conn: &'a Connection) { let _ = conn.changes(); }",
        ),
    ];
    let mut missed = Vec::new();
    for &(name, src) in cases {
        if !super::unregistered(src) {
            missed.push(name);
        }
    }
    assert!(
        missed.is_empty(),
        "LOW20-R-202/R-303: guard accepted escape shapes: {missed:?}"
    );
}

/// LOW20-R-500: exercise original non-`.prepare(` alias/escape forms (so alias propagation itself
/// is tested rather than the `.prepare(` substring rule), and route the `o1..o9` / `w1..w3`
/// `#[cfg(test)]` rows through `call_chain::without_test_items` before checking `unregistered`.
#[test]
fn low20_r500_original_alias_and_cfg_test_erasure_samples() {
    let alias_cases: &[(&str, &str)] = &[
        (
            "r1_captured_closure",
            "fn bad(conn: &Connection) { let f = || external::hidden_query(conn); f(); }",
        ),
        (
            "r1_shadow_alias",
            "fn bad(conn: &Connection) { let c = conn; external::hidden_query(c); }",
        ),
        (
            "r1_if_let_ctor",
            "fn bad(conn: &Connection) { if let Some(c) = Some(conn) { external::hidden_query(c); } }",
        ),
        (
            "r1_match_pair",
            "fn bad(conn: &Connection) { match (conn, 1) { (c, _) => { external::hidden_query(c); } } }",
        ),
        (
            "r1_match_parentheses",
            "fn bad(conn: &Connection) { match (conn) { c => { external::hidden_query(c); } } }",
        ),
        (
            "r1_reborrow",
            "fn bad(conn: &Connection) { let c = &*conn; external::hidden_query(c); }",
        ),
        (
            "r1_uppercase_let",
            "fn bad(conn: &Connection) { let C = conn; external::hidden_query(C); }",
        ),
        (
            "n1_closure_paren_return",
            "fn bad(conn: &Connection) { let f = |c: &Connection| -> () { external::hidden_query(c); }; f(conn); }",
        ),
        (
            "n2_alias_return_type",
            "type Db<'a> = &'a Connection;\nfn helper<'a>(conn: Db<'a>) -> Db<'a> { conn }\nfn bad(conn: &Connection) { external::hidden_query(helper(conn)); }",
        ),
        (
            "n3_nested_generic_return",
            "fn helper<'a>(conn: &'a Connection) -> Option<Result<&'a Connection, ()>> { Some(Ok(conn)) }\nfn bad(conn: &Connection) { external::hidden_query(helper(conn).unwrap().unwrap()); }",
        ),
        (
            "n5_raw_c_string_hides_alias",
            "fn bad(conn: &Connection) { let _ = cr#\"a\"#; let c = conn; external::hidden_query(c); }",
        ),
        (
            "n14_closure_paren_return_mid",
            "fn bad(conn: &Connection) { (|c: &Connection| -> () { external::hidden_query(c); })(conn); }",
        ),
    ];
    let mut missed = Vec::new();
    for &(name, src) in alias_cases {
        if !super::unregistered(src) {
            missed.push(name);
        }
    }
    assert!(
        missed.is_empty(),
        "LOW20-R-500: non-.prepare alias/escape samples accepted: {missed:?}"
    );

    let cfg_cases: &[(&str, &str)] = &[
        (
            "o1_test_const_shift",
            "#[cfg(test)]\nconst SHIFT: u32 = 1 << 3;\nfn prod(conn: &Connection) { external::hidden_query(conn); }\n",
        ),
        (
            "o2_test_const_lt",
            "#[cfg(test)]\nconst SMALL: bool = 1 < 2;\nfn prod(conn: &Connection) { external::hidden_query(conn); }\n",
        ),
        (
            "o3_test_stmt_assert_lt",
            "fn prod(n: u32, conn: &Connection) {\n    #[cfg(test)]\n    assert!(n < 10);\n    external::hidden_query(conn);\n}\n",
        ),
        (
            "o4_test_const_le",
            "#[cfg(test)]\nconst LE: bool = 1 <= 2;\nfn prod(conn: &Connection) { external::hidden_query(conn); }\n",
        ),
        (
            "o5_s7_const_generic_block",
            "#[cfg(test)] fn t() -> Foo<{ 2 }> {}\nfn prod(conn: &Connection) { external::hidden_query(conn); }\n",
        ),
        (
            "o6_generic_return_balanced",
            "#[cfg(test)] fn t() -> Option<Vec<u8>> { None }\nfn prod(conn: &Connection) { external::hidden_query(conn); }\n",
        ),
        (
            "o7_test_static_shift_then_macro",
            "#[cfg(test)]\nstatic S: u32 = 1 << 2;\nfn prod(conn: &Connection) { external::hidden_query(conn); }\n",
        ),
        (
            "o8_test_let_lt_in_fn",
            "fn prod(conn: &Connection) {\n    #[cfg(test)]\n    let _b = 1 < 2;\n    external::hidden_query(conn);\n}\n",
        ),
        (
            "o9_test_const_gt_then_lt",
            "#[cfg(test)]\nconst C: bool = (3 > 2) && (1 < 2);\nfn prod(conn: &Connection) { external::hidden_query(conn); }\n",
        ),
        (
            "w1_test_struct_field_array",
            "struct S {\n    #[cfg(test)]\n    pad: [u8; 4],\n}\nfn prod(conn: &Connection) { external::hidden_query(conn); }\n",
        ),
        (
            "w2_test_enum_variant_array",
            "enum E {\n    #[cfg(test)]\n    Pad([u8; 4]),\n    Live,\n}\nfn prod(conn: &Connection) { external::hidden_query(conn); }\n",
        ),
        (
            "w3_test_fn_param_array",
            "fn f(#[cfg(test)] pad: [u8; 4]) {}\nfn prod(conn: &Connection) { external::hidden_query(conn); }\n",
        ),
        (
            "low13_oos1_braceless_match_arm",
            "fn prod(x: u8, conn: &Connection) {\n    match x {\n        #[cfg(test)]\n        0 => 1,\n        1 => { external::hidden_query(conn); }\n        _ => {}\n    }\n}\n",
        ),
    ];
    let mut missed_cfg = Vec::new();
    for &(name, src) in cfg_cases {
        let stripped = super::call_chain::without_test_items(&super::call_chain::code_only(src));
        if !stripped.contains("hidden_query") || !super::unregistered(&stripped) {
            missed_cfg.push(name);
        }
    }
    assert!(
        missed_cfg.is_empty(),
        "LOW20-R-500: cfg(test)-stripped rows missed: {missed_cfg:?}"
    );
}

/// PK3A-R-101: a call that takes the connection and gives none back (a registered statement, a local helper) explains
/// its own argument only. The connection named beside it in the same value still makes the bound name a connection.
#[test]
fn pk3a_r101_a_safe_call_does_not_hide_the_connection_beside_it() {
    let ready = "fn ready(conn: &Connection) -> bool { conn.is_autocommit() }\n";
    let size = "fn size(n: i64) -> i64 { n }\n";
    let cases: &[(&str, &str, &str, bool)] = &[
        (
            "n6_if_let_tuple",
            ready,
            "fn bad(conn: &Connection) { if let (c, true) = (conn, ready(conn)) { external::hidden_query(c); } }",
            true,
        ),
        (
            "n6_if_let_block",
            ready,
            "fn bad(conn: &Connection) { if let (c, true) = { (conn, ready(conn)) } { external::hidden_query(c); } }",
            true,
        ),
        (
            "n12_while_let_block",
            ready,
            "fn bad(conn: &Connection) { while let (c, true) = { (conn, ready(conn)) } { external::hidden_query(c); } }",
            true,
        ),
        (
            "n7_match_tuple",
            ready,
            "fn bad(conn: &Connection) { match (conn, ready(conn)) { (c, true) => { external::hidden_query(c); } _ => {} } }",
            true,
        ),
        (
            "n8_for_in_array",
            size,
            "fn bad(conn: &Connection) { for (c, n) in [(conn, size(1)), (conn, size(2))] { external::hidden_query(c); } }",
            true,
        ),
        (
            "n9_assign_block",
            ready,
            "fn bad(conn: &Connection) { let c; c = { ready(conn); conn }; external::hidden_query(c); }",
            true,
        ),
        (
            "n10_closure_param",
            ready,
            "fn bad(conn: &Connection) { [(conn, ready(conn))].into_iter().for_each(|(c, _)| { external::hidden_query(c); }); }",
            true,
        ),
        (
            "let_if_condition",
            ready,
            "fn bad(conn: &Connection, other: &Connection) { let c = if ready(conn) { conn } else { other }; external::hidden_query(c); }",
            true,
        ),
        (
            "let_tuple_with_a_registered_statement",
            "",
            "fn bad(conn: &Connection) { let (c, s) = (conn, stmt(conn, StmtId::Watermark)?); external::hidden_query(c); }",
            true,
        ),
        (
            "argument_beside_the_safe_call",
            ready,
            "fn bad(conn: &Connection) { external::hidden_query((conn, ready(conn))); }",
            true,
        ),
        (
            "let_chain_value",
            ready,
            "fn bad(conn: &Connection, on: bool) { if on && let (c, true) = (conn, ready(conn)) { external::hidden_query(c); } }",
            true,
        ),
        (
            "ok_let_chain_body",
            ready,
            "fn ok(conn: &Connection, key: Option<i64>, on: bool) { if on && let Some(k) = key { if ready(conn) && conn.is_autocommit() { note::seen(k); } } }",
            false,
        ),
        (
            "ok_attribute_argument",
            ready,
            "#[derive(Serialize)] struct Row { #[serde(rename = \"a\")] a: i64 }\nfn ok(conn: &Connection) { if conn.is_autocommit() { note::seen(ready(conn)); } }",
            false,
        ),
        (
            "ok_safe_call_value",
            ready,
            "fn ok(conn: &Connection) { let on = ready(conn); note::seen(on, ready(conn)); }",
            false,
        ),
        (
            "ok_statement_value",
            "",
            "fn ok(conn: &Connection) { let n: i64 = stmt(conn, StmtId::Watermark)?.query_row([], |r| r.get(0))?; note::seen(n); }",
            false,
        ),
        (
            "ok_route_statement_value",
            "",
            "fn ok(db: &dyn RouteReads) { let n: i64 = db.registered(RouteSql::ServingGeneration)?.query_row([], |r| r.get(0))?; note::seen(n); }",
            false,
        ),
        (
            "ok_counted_read_value",
            "",
            "fn ok(db: &dyn RouteReads, stats: &mut QueryStats) { let n: i64 = stats.read_row(db, RouteSql::ServingGeneration, [], |r| r.get(0))?; note::seen(n); }",
            false,
        ),
    ];
    let mut wrong = Vec::new();
    for &(name, helper, src, refused) in cases {
        if super::unregistered(&format!("{helper}{src}")) != refused {
            wrong.push(name);
        }
    }
    assert!(wrong.is_empty(), "PK3A-R-101: wrong verdicts: {wrong:?}");
}

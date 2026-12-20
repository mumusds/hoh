//! The source guards' classifier of test code (GUARD-TESTMOD, docs/cr/CR-058-source-guards-test-modules.md), over
//! fixture trees written into a temporary directory and over the real tree; and its copies' bytes.

use crate::source_tree::{product_files, write_tree};
use std::path::{Path, PathBuf};

type R = Result<(), Box<dyn std::error::Error>>;

/// The product files of the fixture crate `hoh-core` written from `files`, relative to its `src/` and sorted, but its root
/// `lib.rs`, which must be one (a literal `lib.rs` in this file would name hoh-core's own root for the persistence
/// scan).
fn product(files: &[(&str, &str)]) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let crates = write_tree(dir.path(), files)?;
    let src = crates.join("hoh-core/src");
    let root = src.join("lib").with_extension("rs");
    let found = product_files(&src)?;
    if !found.contains(&root) {
        return Err("the crate root is no product file".into());
    }
    let mut names: Vec<String> = found
        .iter()
        .filter(|p| **p != root)
        .map(|p| relative(&src, p))
        .collect();
    names.sort();
    Ok(names)
}

/// The classifier's error for the fixture crate `hoh-core` written from `files`, with the temporary root cut off.
fn refusal(files: &[(&str, &str)]) -> Result<String, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let crates = write_tree(dir.path(), files)?;
    match product_files(&crates.join("hoh-core/src")) {
        Ok(found) => Err(format!("classified without an error: {found:?}").into()),
        Err(e) => Ok(e.replace(&format!("{}/", crates.display()), "")),
    }
}

fn relative(base: &Path, path: &Path) -> String {
    path.strip_prefix(base)
        .map_or_else(|_| path.display().to_string(), |p| p.display().to_string())
}

/// A file naming a guarded literal, as a fixture of a guard would.
const NAMES: &str = "pub const K: &str = \"candidate.stale\";\n";

#[test]
fn guard_testmod_a_cfg_test_module_file_is_test_code_and_a_plain_module_is_product() -> R {
    assert_eq!(
        product(&[
            (
                "hoh-core/src/lib.rs",
                "pub mod helper;\n#[cfg(test)]\nmod x_tests;\n"
            ),
            ("hoh-core/src/helper.rs", NAMES),
            ("hoh-core/src/x_tests.rs", NAMES),
        ])?,
        ["helper.rs"]
    );
    // A parent `a.rs` puts its modules under `a/`; a parent `mod.rs` beside itself.
    assert_eq!(
        product(&[
            ("hoh-core/src/lib.rs", "pub mod a;\npub mod m;\n"),
            (
                "hoh-core/src/a.rs",
                "pub mod plain;\n#[cfg(test)] mod a_tests;\n"
            ),
            ("hoh-core/src/a/plain.rs", NAMES),
            ("hoh-core/src/a/a_tests.rs", NAMES),
            ("hoh-core/src/m/mod.rs", "#[cfg(test)]\nmod m_tests;\n"),
            ("hoh-core/src/m/m_tests.rs", NAMES),
        ])?,
        ["a.rs", "a/plain.rs", "m/mod.rs"]
    );
    Ok(())
}

#[test]
fn guard_testmod_every_file_under_a_test_module_is_test_code() -> R {
    assert_eq!(
        product(&[
            (
                "hoh-core/src/lib.rs",
                "#[cfg(test)]\nmod t;\n#[cfg(test)]\nmod u;\npub mod keep;\n"
            ),
            ("hoh-core/src/t.rs", "mod a;\nmod b;\n"),
            ("hoh-core/src/t/a.rs", NAMES),
            ("hoh-core/src/t/b.rs", "mod c;\n"),
            ("hoh-core/src/t/b/c.rs", NAMES),
            ("hoh-core/src/u/mod.rs", "mod d;\n"),
            ("hoh-core/src/u/d.rs", NAMES),
            ("hoh-core/src/keep.rs", "#[cfg(test)]\nmod tests;\n"),
            ("hoh-core/src/keep/tests.rs", "mod deep;\n"),
            ("hoh-core/src/keep/tests/deep.rs", NAMES),
        ])?,
        ["keep.rs"]
    );
    // An inline test module's out-of-line children, and a test module inside an inline product module.
    assert_eq!(
        product(&[
            (
                "hoh-core/src/lib.rs",
                "pub mod inner {\n    pub mod p;\n    #[cfg(test)]\n    mod q;\n}\n#[cfg(test)]\nmod tests {\n    mod child;\n}\n"
            ),
            ("hoh-core/src/inner/p.rs", NAMES),
            ("hoh-core/src/inner/q.rs", NAMES),
            ("hoh-core/src/tests/child.rs", NAMES),
        ])?,
        ["inner/p.rs"]
    );
    Ok(())
}

#[test]
fn guard_testmod_only_a_cfg_that_implies_test_makes_test_code() -> R {
    assert_eq!(
        product(&[
            (
                "hoh-core/src/lib.rs",
                "#[cfg(any(test, feature = \"f\"))]\nmod u;\n#[cfg(feature = \"f\")]\nmod f;\n\
                 #[cfg(not(test))]\nmod n;\n#[cfg(debug_assertions)]\nmod d;\n#[cfg_attr(test, allow(dead_code))]\nmod c;\n\
                 #[cfg(all(test, unix))]\nmod at;\n#[cfg( test )]\nmod spaced;\n#[cfg(all(unix, all(test, target_os = \"linux\")))]\nmod nested;\n"
            ),
            ("hoh-core/src/u.rs", NAMES),
            ("hoh-core/src/f.rs", NAMES),
            ("hoh-core/src/n.rs", NAMES),
            ("hoh-core/src/d.rs", NAMES),
            ("hoh-core/src/c.rs", NAMES),
            ("hoh-core/src/at.rs", NAMES),
            ("hoh-core/src/spaced.rs", NAMES),
            ("hoh-core/src/nested.rs", NAMES),
        ])?,
        ["c.rs", "d.rs", "f.rs", "n.rs", "u.rs"]
    );
    Ok(())
}

#[test]
fn guard_testmod_an_attribute_in_a_comment_or_a_string_is_text() -> R {
    assert_eq!(
        product(&[
            (
                "hoh-core/src/lib.rs",
                "// #[cfg(test)]\nmod v;\n/* #[cfg(test)] */ mod v2;\nconst S: &str = \"#[cfg(test)]\";\nmod v3;\n\
                 const T: &str = r#\"#[cfg(test)]\"#;\nmod v4;\nconst M: &str = \"#[cfg(test)] mod v5;\";\nconst C: char = '#';\nmod v6;\n"
            ),
            ("hoh-core/src/v.rs", NAMES),
            ("hoh-core/src/v2.rs", NAMES),
            ("hoh-core/src/v3.rs", NAMES),
            ("hoh-core/src/v4.rs", NAMES),
            ("hoh-core/src/v5.rs", NAMES),
            ("hoh-core/src/v6.rs", NAMES),
        ])?,
        ["v.rs", "v2.rs", "v3.rs", "v4.rs", "v5.rs", "v6.rs"]
    );
    Ok(())
}

#[test]
fn guard_testmod_doc_comments_and_other_attributes_between_cfg_test_and_mod() -> R {
    assert_eq!(
        product(&[
            (
                "hoh-core/src/lib.rs",
                "#[cfg(test)]\n/// Its tests.\n#[allow(dead_code)]\npub(crate) mod w;\n\
                 #[cfg(test)] // why\n#[rustfmt::skip]\n/** more */\n#[doc = \"x\"]\npub(in crate) mod w2;\n\
                 #[allow(dead_code)]\n#[cfg(test)]\nmod w3;\npub mod keep;\n"
            ),
            ("hoh-core/src/w.rs", NAMES),
            ("hoh-core/src/w2.rs", NAMES),
            ("hoh-core/src/w3.rs", NAMES),
            ("hoh-core/src/keep.rs", NAMES),
        ])?,
        ["keep.rs"]
    );
    // An item between the attribute and the module takes the attribute.
    assert_eq!(
        product(&[
            (
                "hoh-core/src/lib.rs",
                "#[cfg(test)]\nfn f() {}\nmod after;\n#[cfg(test)]\nconst X: u8 = 1;\nmod also;\n"
            ),
            ("hoh-core/src/after.rs", NAMES),
            ("hoh-core/src/also.rs", NAMES),
        ])?,
        ["after.rs", "also.rs"]
    );
    Ok(())
}

#[test]
fn guard_testmod_the_classifier_fails_closed() -> R {
    for (what, lib, files, says) in [
        (
            "a path attribute on a test module",
            "#[cfg(test)]\n#[path = \"w.rs\"]\nmod w;\n",
            &[("hoh-core/src/w.rs", NAMES)][..],
            "hoh-core/src/lib.rs:3: `mod w` has a path attribute",
        ),
        (
            "a path attribute inside cfg_attr",
            "#[cfg_attr(test, path = \"y.rs\")]\nmod y;\n",
            &[("hoh-core/src/y.rs", NAMES)][..],
            "hoh-core/src/lib.rs:2: `mod y` has a path attribute",
        ),
        (
            "a path attribute on a product module",
            "#[path = \"elsewhere/tests.rs\"]\npub mod p;\n",
            &[("hoh-core/src/elsewhere/tests.rs", NAMES)][..],
            "hoh-core/src/lib.rs:2: `mod p` has a path attribute",
        ),
        (
            "a missing file",
            "#[cfg(test)]\nmod missing;\n",
            &[][..],
            "hoh-core/src/lib.rs:2: test module `missing` has no file",
        ),
        (
            "two candidate files",
            "#[cfg(test)]\nmod both;\n",
            &[
                ("hoh-core/src/both.rs", NAMES),
                ("hoh-core/src/both/mod.rs", NAMES),
            ][..],
            "hoh-core/src/lib.rs:2: test module `both` has two candidate files",
        ),
        (
            "a test module out of line in a function",
            "fn f() {\n    #[cfg(test)]\n    mod inside;\n}\n",
            &[("hoh-core/src/inside.rs", NAMES)][..],
            "hoh-core/src/lib.rs:3: test module `inside` declared out of line inside a block",
        ),
        (
            "an unbalanced bracket",
            "fn f() { (]\n",
            &[][..],
            "hoh-core/src/lib.rs:1: an unbalanced `]`",
        ),
    ] {
        let mut all = vec![("hoh-core/src/lib.rs", lib)];
        all.extend_from_slice(files);
        let error = refusal(&all)?;
        assert!(error.starts_with(says), "{what}: {error}");
    }
    Ok(())
}

#[test]
fn guard_testmod_tests_rs_is_test_code_and_a_directory_outside_src_is_refused() -> R {
    assert_eq!(
        product(&[
            ("hoh-core/src/lib.rs", "pub mod a;\n"),
            ("hoh-core/src/a.rs", "#[cfg(test)]\nmod tests;\n"),
            ("hoh-core/src/a/tests.rs", NAMES),
            ("hoh-core/src/b/tests.rs", NAMES),
        ])?,
        ["a.rs"]
    );
    let dir = tempfile::tempdir()?;
    let crates = write_tree(dir.path(), &[("hoh-core/other/x.rs", NAMES)])?;
    for not_src in [crates.join("hoh-core/other"), crates.join("hoh-core/none")] {
        assert!(product_files(&not_src).is_err(), "{}", not_src.display());
    }
    Ok(())
}

/// One classifier fixture: its name, the tree, and the product files relative to `src/` (`lib.rs` omitted).
struct Fixture {
    name: &'static str,
    files: &'static [(&'static str, &'static str)],
    expect: &'static [&'static str],
}

/// The fixtures in `cases` whose product files are not `expect`, each named.
fn mismatched(cases: &[Fixture]) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut wrong = Vec::new();
    for case in cases {
        let found = product(case.files)?;
        let expect: Vec<String> = case.expect.iter().map(|s| (*s).to_owned()).collect();
        if found != expect {
            wrong.push(format!(
                "{}: found {found:?}, expected {expect:?}",
                case.name
            ));
        }
    }
    Ok(wrong)
}

/// GUARD-TESTMOD fix 1 (CR-058, GTM-R-100): a module declared twice in one parent, once under a test cfg and once
/// without, is compiled in a normal build through the declaration without a test cfg. Its file and its directory are
/// product code, whatever the test declaration also names. A test module nested inside that product declaration stays
/// test code.
#[test]
fn guard_testmod_a_module_declared_without_a_test_cfg_is_product_whatever_else_names_it() -> R {
    // Each name is the fixture Pi checked with rustc.
    let cases = [
        Fixture {
            name: "C23 cfg(test) beside cfg(not(test)), and the product module's directory",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "#[cfg(test)]\nmod foo;\n#[cfg(not(test))]\nmod foo;\n",
                ),
                (
                    "hoh-core/src/foo.rs",
                    "pub mod child;\n#[cfg(test)]\nmod t;\n",
                ),
                ("hoh-core/src/foo/child.rs", NAMES),
                ("hoh-core/src/foo/t.rs", NAMES),
            ],
            expect: &["foo.rs", "foo/child.rs"],
        },
        Fixture {
            name: "C24 cfg(all(test, feature)) beside cfg(not(feature))",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "#[cfg(all(test, feature = \"f\"))]\nmod foo;\n#[cfg(not(feature = \"f\"))]\nmod foo;\n",
                ),
                ("hoh-core/src/foo.rs", NAMES),
            ],
            expect: &["foo.rs"],
        },
        Fixture {
            name: "C52 style_tests declared under cfg(test) and under cfg(not(test))",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "#[cfg(test)]\nmod style_tests;\n#[cfg(not(test))]\nmod style_tests;\n",
                ),
                ("hoh-core/src/style_tests.rs", NAMES),
            ],
            expect: &["style_tests.rs"],
        },
        Fixture {
            name: "C53 cfg(test) beside cfg(feature)",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "#[cfg(test)]\nmod helper;\n#[cfg(feature = \"f\")]\nmod helper;\n",
                ),
                ("hoh-core/src/helper.rs", NAMES),
            ],
            expect: &["helper.rs"],
        },
        Fixture {
            name: "C51 an out-of-line cfg(test) mod tests beside an inline product mod tests { mod x; }",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "#[cfg(test)]\nmod tests;\n#[cfg(not(test))]\npub mod tests {\n    mod x;\n}\n",
                ),
                ("hoh-core/src/tests.rs", "mod only;\n"),
                ("hoh-core/src/tests/only.rs", NAMES),
                ("hoh-core/src/tests/x.rs", NAMES),
            ],
            expect: &["tests/x.rs"],
        },
        // GTM-R-201. R216 and R217 are the fixpoint's second and third pass: a single pass never applies the
        // product declaration inside `foo.rs` (and then inside `foo/child.rs`), so `foo/child.rs` and
        // `foo/child/grand.rs` come back missing. That is the assertion that kills cls-single-pass.
        // `foo` sorts before `lib.rs`, so one pass meets the child before the declaration that marks it
        // product. GTM-R-302 adds `zoo`, which sorts after `lib.rs`. Product marks from a pass are applied
        // only after that pass, so one pass misses `zoo`'s child too. Either name kills cls-single-pass.
        Fixture {
            name: "R216 the fixpoint's second pass: child declared twice inside a twice-declared module",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "#[cfg(test)]\nmod foo;\n#[cfg(not(test))]\nmod foo;\n",
                ),
                (
                    "hoh-core/src/foo.rs",
                    "#[cfg(test)]\nmod child;\n#[cfg(not(test))]\nmod child;\n",
                ),
                ("hoh-core/src/foo/child.rs", NAMES),
            ],
            expect: &["foo.rs", "foo/child.rs"],
        },
        Fixture {
            name: "R217 the fixpoint's third pass: grand declared twice inside that child",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "#[cfg(test)]\nmod foo;\n#[cfg(not(test))]\nmod foo;\n",
                ),
                (
                    "hoh-core/src/foo.rs",
                    "#[cfg(test)]\nmod child;\n#[cfg(not(test))]\nmod child;\n",
                ),
                (
                    "hoh-core/src/foo/child.rs",
                    "#[cfg(test)]\nmod grand;\n#[cfg(not(test))]\nmod grand;\n",
                ),
                ("hoh-core/src/foo/child/grand.rs", NAMES),
            ],
            expect: &["foo.rs", "foo/child.rs", "foo/child/grand.rs"],
        },
        // GTM-R-302. `zoo` sorts after `lib.rs`. With product marks visible only on the next pass, one pass
        // reads `lib.rs`, marks `zoo.rs` product, and stops before reading `zoo.rs`, so the child is missing.
        // The correct fixpoint reads `zoo.rs` on the next pass. `foo` above is the order that sorts first.
        Fixture {
            name: "R216 zoo sorts after lib.rs: one pass must not be enough for its child",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "#[cfg(test)]\nmod zoo;\n#[cfg(not(test))]\nmod zoo;\n",
                ),
                (
                    "hoh-core/src/zoo.rs",
                    "#[cfg(test)]\nmod child;\n#[cfg(not(test))]\nmod child;\n",
                ),
                ("hoh-core/src/zoo/child.rs", NAMES),
            ],
            expect: &["zoo.rs", "zoo/child.rs"],
        },
        Fixture {
            name: "R217 zoo's grandchild when the module name sorts after lib.rs",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "#[cfg(test)]\nmod zoo;\n#[cfg(not(test))]\nmod zoo;\n",
                ),
                (
                    "hoh-core/src/zoo.rs",
                    "#[cfg(test)]\nmod child;\n#[cfg(not(test))]\nmod child;\n",
                ),
                (
                    "hoh-core/src/zoo/child.rs",
                    "#[cfg(test)]\nmod grand;\n#[cfg(not(test))]\nmod grand;\n",
                ),
                ("hoh-core/src/zoo/child/grand.rs", NAMES),
            ],
            expect: &["zoo.rs", "zoo/child.rs", "zoo/child/grand.rs"],
        },
        // R212: the directory is both a test dir and a product dir (`td == pd`). An undeclared sibling stays product.
        // Dropping the `td != pd` check (cls-equal-dirs-test) makes `foo/junk.rs` and `foo/junk/deeper.rs` test code.
        Fixture {
            name: "R212 an undeclared sibling under a directory declared both test and product",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "#[cfg(test)]\nmod foo;\n#[cfg(not(test))]\nmod foo;\n",
                ),
                ("hoh-core/src/foo.rs", NAMES),
                ("hoh-core/src/foo/junk.rs", NAMES),
                ("hoh-core/src/foo/junk/deeper.rs", NAMES),
            ],
            expect: &["foo.rs", "foo/junk.rs", "foo/junk/deeper.rs"],
        },
    ];
    let wrong = mismatched(&cases)?;
    assert!(
        wrong.is_empty(),
        "a product declaration must keep its file and directory: {wrong:#?}"
    );
    Ok(())
}

/// GUARD-TESTMOD fix 1 (CR-058, GTM-R-101): a module named `tests` declared without a test cfg is compiled in a normal
/// build. Its directory and its submodule files are product code. A file literally named `tests.rs` stays test code
/// (rule 1, the same by-name rule as on main). A `#[cfg(test)] mod tests;` still hides its directory.
#[test]
fn guard_testmod_a_tests_module_without_a_test_cfg_keeps_its_directory_product() -> R {
    let cases = [
        Fixture {
            name: "C25 mod tests without a cfg",
            files: &[
                ("hoh-core/src/lib.rs", "mod tests;\n"),
                (
                    "hoh-core/src/tests.rs",
                    "mod sub;\n#[cfg(test)]\nmod hidden;\n",
                ),
                ("hoh-core/src/tests/sub.rs", NAMES),
                ("hoh-core/src/tests/hidden.rs", NAMES),
            ],
            expect: &["tests/sub.rs"],
        },
        Fixture {
            name: "C26 cfg(not(test)) mod tests",
            files: &[
                ("hoh-core/src/lib.rs", "#[cfg(not(test))]\nmod tests;\n"),
                ("hoh-core/src/tests.rs", "mod sub;\n"),
                ("hoh-core/src/tests/sub.rs", NAMES),
            ],
            expect: &["tests/sub.rs"],
        },
        Fixture {
            name: "C28 an inline mod tests without a cfg",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "mod tests {\n    mod x;\n    #[cfg(test)]\n    mod hidden;\n}\n",
                ),
                ("hoh-core/src/tests.rs", NAMES),
                ("hoh-core/src/tests/x.rs", NAMES),
                ("hoh-core/src/tests/hidden.rs", NAMES),
            ],
            expect: &["tests/x.rs"],
        },
        Fixture {
            name: "a cfg(test) mod tests still hides its directory",
            files: &[
                ("hoh-core/src/lib.rs", "#[cfg(test)]\nmod tests;\n"),
                ("hoh-core/src/tests.rs", "mod sub;\n"),
                ("hoh-core/src/tests/sub.rs", NAMES),
            ],
            expect: &[],
        },
        // GTM-R-201. `tests.rs` is test code by rule 1 and is still read, because a product declaration names it.
        // Skipping that read (cls-tests-rs-unread) drops the product `mod sub` and leaves the `#[cfg(test)]` one,
        // so `tests/sub.rs` comes back missing. C25 does not kill that mutant: its `sub` has no test declaration,
        // and an unread file is then an orphan, which stays product.
        Fixture {
            name: "R220 tests.rs declares sub twice, once without a test cfg",
            files: &[
                ("hoh-core/src/lib.rs", "mod tests;\n"),
                (
                    "hoh-core/src/tests.rs",
                    "mod sub;\n#[cfg(test)]\nmod sub;\n",
                ),
                ("hoh-core/src/tests/sub.rs", NAMES),
            ],
            expect: &["tests/sub.rs"],
        },
    ];
    let wrong = mismatched(&cases)?;
    assert!(
        wrong.is_empty(),
        "mod tests without a test cfg is product code, and tests.rs stays test code: {wrong:#?}"
    );
    Ok(())
}

/// One declaration the classifier must refuse: its name, `lib.rs`, the other files, and the line the error names.
struct Refusal {
    name: &'static str,
    lib: &'static str,
    files: &'static [(&'static str, &'static str)],
    line: usize,
}

/// GUARD-TESTMOD fix 2 (CR-058, DC-GTM-1, GTM-R-200): an out-of-line `mod` inside a block that is not a module, and
/// an `include!` in code, are an error naming the file and the line. The classifier has not seen that declaration, so
/// it must not decide the file is test code. A comment or a string stays text.
#[test]
fn guard_testmod_an_unplaced_mod_or_an_include_in_code_is_an_error() -> R {
    // Pi's R230 and R231, then the same rule on a macro argument and on `fn` / `const` / `impl` / `trait` blocks.
    let cases = [
        Refusal {
            name: "R230 a macro_rules body declares cfg(not(test)) mod foo beside cfg(test) mod foo",
            lib: "macro_rules! m {\n    () => {\n        #[cfg(not(test))]\n        mod foo;\n    };\n}\n\
                  m!();\n#[cfg(test)]\nmod foo;\n",
            files: &[
                ("hoh-core/src/foo.rs", "pub mod child;\n"),
                ("hoh-core/src/foo/child.rs", NAMES),
            ],
            line: 4,
        },
        Refusal {
            name: "R231 a macro_rules body declares a product mod and nothing else names it",
            lib: "macro_rules! m {\n    () => {\n        mod foo;\n    };\n}\nm!();\n",
            files: &[("hoh-core/src/foo.rs", NAMES)],
            line: 3,
        },
        Refusal {
            name: "a macro invocation's argument is mod foo",
            lib: "m!(mod foo;);\n",
            files: &[("hoh-core/src/foo.rs", NAMES)],
            line: 1,
        },
        Refusal {
            name: "include! in code",
            lib: "include!(\"x.rs\");\npub mod keep;\n",
            files: &[
                ("hoh-core/src/x.rs", NAMES),
                ("hoh-core/src/keep.rs", NAMES),
            ],
            line: 1,
        },
        Refusal {
            name: "a product mod inside a function",
            lib: "fn f() {\n    mod foo;\n}\n",
            files: &[("hoh-core/src/foo.rs", NAMES)],
            line: 2,
        },
        Refusal {
            name: "a product mod inside a const block",
            lib: "pub fn g() {\n    const {\n        mod foo;\n    }\n}\n",
            files: &[("hoh-core/src/foo.rs", NAMES)],
            line: 3,
        },
        Refusal {
            name: "a product mod inside an impl",
            lib: "struct Foo;\nimpl Foo {\n    mod foo;\n}\n",
            files: &[("hoh-core/src/foo.rs", NAMES)],
            line: 3,
        },
        Refusal {
            name: "a product mod inside a trait",
            lib: "trait Foo {\n    mod foo;\n}\n",
            files: &[("hoh-core/src/foo.rs", NAMES)],
            line: 2,
        },
    ];
    // The same tokens inside a comment or a string are text: no error, and the real module stays product.
    // This already holds; the error cases below are what the fix adds.
    assert_eq!(
        product(&[
            (
                "hoh-core/src/lib.rs",
                "// include!(\"ghost.rs\");\n// mod ghost;\n/// include!(\"ghost.rs\");\n\
                 const S: &str = \"include!(\\\"ghost.rs\\\"); mod ghost;\";\n\
                 const R: &str = r#\"include!(\"ghost.rs\"); mod ghost;\"#;\n\
                 /* include!(\"ghost.rs\");\nmod ghost; */\n\
                 pub mod keep;\n"
            ),
            ("hoh-core/src/keep.rs", NAMES),
        ])?,
        ["keep.rs"]
    );
    let mut wrong = Vec::new();
    for case in cases {
        let mut files = vec![("hoh-core/src/lib.rs", case.lib)];
        files.extend_from_slice(case.files);
        let needle = format!("lib.rs:{}:", case.line);
        match refusal(&files) {
            Ok(error) => {
                if !error.contains(&needle) {
                    wrong.push(format!(
                        "{}: the error must name {needle}, got {error}",
                        case.name
                    ));
                }
            }
            Err(miss) => wrong.push(format!("{}: {miss}", case.name)),
        }
    }
    assert!(
        wrong.is_empty(),
        "an unplaced declaration or an include! in code must be an error naming file:line: {wrong:#?}"
    );
    Ok(())
}

/// GUARD-TESTMOD fix 3 (CR-058, DC-GTM-2, GTM-R-300, GTM-R-301, GTM-R-305): a literal or comment the hand-written
/// lexer does not read must not hide a declaration. A form the edition reserves is an error naming the file and the
/// line. A form the edition accepts is text, and the declaration after it is classified. `include!` is the macro only
/// when a `!` and a delimiter follow, in any of the three delimiters; `r#include` is that same macro.
#[test]
fn guard_testmod_a_literal_the_lexer_does_not_know_is_refused_or_is_text() -> R {
    // Pi's R340, then the same shape for the other prefixes: the product declaration after the literal stays.
    let seen = [
        Fixture {
            name: "R340 a raw C string with a quote does not hide the product mod",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "#[cfg(test)]\nmod foo;\nconst S: &core::ffi::CStr = cr#\"a \" b\"#;\n\
                     #[cfg(not(test))]\nmod foo;\nconst T: &str = \"end\";\n",
                ),
                ("hoh-core/src/foo.rs", NAMES),
            ],
            expect: &["foo.rs"],
        },
        Fixture {
            name: "a raw C string with two hashes does not hide the product mod",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "#[cfg(test)]\nmod foo;\nconst S: &core::ffi::CStr = cr##\"a \"# b\"##;\n\
                     #[cfg(not(test))]\nmod foo;\nconst T: &str = \"end\";\n",
                ),
                ("hoh-core/src/foo.rs", NAMES),
            ],
            expect: &["foo.rs"],
        },
        Fixture {
            name: "a C string with an escaped quote does not hide the product mod",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "#[cfg(test)]\nmod foo;\nconst S: &core::ffi::CStr = c\"a \\\" b\";\n\
                     #[cfg(not(test))]\nmod foo;\nconst T: &str = \"end\";\n",
                ),
                ("hoh-core/src/foo.rs", NAMES),
            ],
            expect: &["foo.rs"],
        },
        Fixture {
            name: "a char literal of a quote does not open a string",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "const C: char = '\"';\n#[cfg(not(test))]\nmod foo;\nconst END: &str = \"end\";\n\
                     #[cfg(test)]\nmod foo;\n",
                ),
                ("hoh-core/src/foo.rs", NAMES),
            ],
            expect: &["foo.rs"],
        },
        Fixture {
            name: "a byte char of a quote does not open a string",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "const C: u8 = b'\"';\n#[cfg(not(test))]\nmod foo;\nconst END: &str = \"end\";\n\
                     #[cfg(test)]\nmod foo;\n",
                ),
                ("hoh-core/src/foo.rs", NAMES),
            ],
            expect: &["foo.rs"],
        },
        Fixture {
            name: "a char of a quote and a raw lifetime are not a string and not include",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "fn f<'r#include>(_: &'r#include char) -> char { '\"' }\n#[cfg(not(test))]\nmod foo;\n\
                     const END: &str = \"end\";\n#[cfg(test)]\nmod foo;\n",
                ),
                ("hoh-core/src/foo.rs", NAMES),
            ],
            expect: &["foo.rs"],
        },
        Fixture {
            name: "include without a bang is a call, and the module stays product",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "const fn include(x: bool) -> bool { x }\nconst T: bool = include (true);\npub mod keep;\n",
                ),
                ("hoh-core/src/keep.rs", NAMES),
            ],
            expect: &["keep.rs"],
        },
    ];
    let mut wrong = mismatched(&seen)?;
    let refused = [
        Refusal {
            name: "an unknown prefix zz is reserved",
            lib: "zz\"#[cfg(not(test))]\\nmod foo;\";\n#[cfg(test)]\nmod foo;\n",
            files: &[("hoh-core/src/foo.rs", NAMES)],
            line: 1,
        },
        Refusal {
            name: "a guarded string #\"x\"# is reserved",
            lib: "#\"x\"#;\n#[cfg(not(test))]\nmod foo;\n",
            files: &[("hoh-core/src/foo.rs", NAMES)],
            line: 1,
        },
        Refusal {
            name: "a multi-hash ## is reserved",
            lib: "##\n#[cfg(not(test))]\nmod foo;\n",
            files: &[("hoh-core/src/foo.rs", NAMES)],
            line: 1,
        },
        Refusal {
            name: "an unterminated string names its opening line",
            lib: "#[cfg(test)]\nmod foo;\nconst S: &str = \"\n#[cfg(not(test))]\nmod foo;\n",
            files: &[("hoh-core/src/foo.rs", NAMES)],
            line: 3,
        },
        Refusal {
            name: "an unterminated raw string names its opening line",
            lib: "#[cfg(test)]\nmod foo;\nconst S: &str = r#\"\n#[cfg(not(test))]\nmod foo;\n",
            files: &[("hoh-core/src/foo.rs", NAMES)],
            line: 3,
        },
        Refusal {
            name: "an unterminated block comment names its opening line",
            lib: "#[cfg(test)]\nmod foo;\n/*\n#[cfg(not(test))]\nmod foo;\n",
            files: &[("hoh-core/src/foo.rs", NAMES)],
            line: 3,
        },
        Refusal {
            name: "an unterminated char of a quote does not open a string",
            lib: "const C: char = '\"\n#[cfg(not(test))]\nmod foo;\n#[cfg(test)]\nmod foo;\n",
            files: &[("hoh-core/src/foo.rs", NAMES)],
            line: 1,
        },
        Refusal {
            name: "include! with braces is include in code",
            lib: "include!{\"x.rs\"}\npub mod keep;\n",
            files: &[
                ("hoh-core/src/x.rs", NAMES),
                ("hoh-core/src/keep.rs", NAMES),
            ],
            line: 1,
        },
        Refusal {
            name: "include! with brackets is include in code",
            lib: "include![\"x.rs\"]\npub mod keep;\n",
            files: &[
                ("hoh-core/src/x.rs", NAMES),
                ("hoh-core/src/keep.rs", NAMES),
            ],
            line: 1,
        },
        Refusal {
            name: "r#include! is include in code, even when a macro shadows the name",
            lib: "macro_rules! include {\n    ($f:literal) => {};\n}\nr#include!(\"x.rs\");\npub mod keep;\n",
            files: &[
                ("hoh-core/src/x.rs", NAMES),
                ("hoh-core/src/keep.rs", NAMES),
            ],
            line: 4,
        },
    ];
    for case in refused {
        let mut files = vec![("hoh-core/src/lib.rs", case.lib)];
        files.extend_from_slice(case.files);
        let needle = format!("lib.rs:{}:", case.line);
        match refusal(&files) {
            Ok(error) => {
                if !error.contains(&needle) {
                    wrong.push(format!(
                        "{}: the error must name {needle}, got {error}",
                        case.name
                    ));
                }
            }
            Err(miss) => wrong.push(format!("{}: {miss}", case.name)),
        }
    }
    // GTM-R-405: one seen fixture each, before the twice-declared module. A mutant that
    // mis-reads a multi-byte char or a byte string fails here, not only on the real tree.
    let seen_more = [
        Fixture {
            name: "a multi-byte char literal does not hide the product mod",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "const C: char = '字';\n#[cfg(not(test))]\nmod foo;\n#[cfg(test)]\nmod foo;\n",
                ),
                ("hoh-core/src/foo.rs", NAMES),
            ],
            expect: &["foo.rs"],
        },
        Fixture {
            name: "a byte string does not hide the product mod",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "const S: &[u8] = b\"mod foo;\";\n#[cfg(not(test))]\nmod foo;\n#[cfg(test)]\nmod foo;\n",
                ),
                ("hoh-core/src/foo.rs", NAMES),
            ],
            expect: &["foo.rs"],
        },
        Fixture {
            name: "a raw byte string does not hide the product mod",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "const S: &[u8] = br\"mod foo;\";\n#[cfg(not(test))]\nmod foo;\n#[cfg(test)]\nmod foo;\n",
                ),
                ("hoh-core/src/foo.rs", NAMES),
            ],
            expect: &["foo.rs"],
        },
        Fixture {
            name: "a raw byte string with a hash does not hide the product mod",
            files: &[
                (
                    "hoh-core/src/lib.rs",
                    "const S: &[u8] = br#\"mod \" foo;\"#;\n#[cfg(not(test))]\nmod foo;\n#[cfg(test)]\nmod foo;\n",
                ),
                ("hoh-core/src/foo.rs", NAMES),
            ],
            expect: &["foo.rs"],
        },
    ];
    wrong.extend(mismatched(&seen_more)?);
    assert!(
        wrong.is_empty(),
        "a literal the lexer does not know must be an error naming file:line, or text: {wrong:#?}"
    );
    Ok(())
}

/// The workspace's crate source directories.
fn crate_sources() -> Vec<PathBuf> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    ["hoh-agents", "hoh-app", "hoh-client", "hoh-core"]
        .iter()
        .map(|c| crates.join(c).join("src"))
        .collect()
}

#[test]
fn guard_testmod_the_real_tree_classifies_and_its_moved_files_are_listed() -> R {
    // Every crate's tree classifies without an error (no path attribute, no missing or doubled test module file); the
    // files that were product under the old rule (every `.rs` but `tests.rs`) and are test code now are printed.
    for src in crate_sources() {
        let product = product_files(&src)?;
        assert!(
            product.iter().any(|p| p.parent() == Some(&src)
                && p.file_stem().is_some_and(|n| n == "lib" || n == "main")),
            "{}: its root is product code",
            src.display()
        );
        check_moved(&src, &product)?;
    }
    Ok(())
}

fn check_moved(src: &Path, product: &[PathBuf]) -> R {
    let mut old = Vec::new();
    let mut stack = vec![src.to_owned()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|e| e == "rs")
                && path.file_name().is_some_and(|n| n != "tests.rs")
            {
                old.push(path);
            }
        }
    }
    old.sort();
    for file in product {
        assert!(old.contains(file), "{} is product only now", file.display());
    }
    let name = src.parent().and_then(Path::file_name).unwrap_or_default();
    for moved in old.iter().filter(|f| !product.contains(f)) {
        let path = moved.strip_prefix(src)?;
        let label = format!("{}/src/{}", name.display(), path.display());
        eprintln!("moved to test code: {label}");
        // This checks only files the classifier already excluded. A test-looking name
        // never exempts a product file. New conventional test modules need no list edit.
        let conventional = path.iter().any(|part| {
            let name = part.to_string_lossy();
            let stem = name.strip_suffix(".rs").unwrap_or(&name);
            stem == "tests" || stem.ends_with("_tests")
        });
        // The two classifier copies, GC oracle and existing nonconventional test modules.
        let reviewed = matches!(
            label.as_str(),
            "hoh-agents/src/process/toolstream_c2b.rs"
                | "hoh-app/src/host/source_tree.rs"
                | "hoh-client/src/width/acceptance_pure.rs"
                | "hoh-core/src/persistence/activity_projection/history.rs"
                | "hoh-core/src/persistence/object_lifecycle/gc/reference.rs"
                | "hoh-core/src/persistence/spec_review/open.rs"
                | "hoh-core/src/persistence/ui/audit.rs"
                | "hoh-core/src/persistence/ui/cr046.rs"
                | "hoh-core/src/persistence/ui/producers.rs"
                | "hoh-core/src/source_tree.rs"
        );
        if !conventional && !reviewed {
            return Err(format!("unexpected file outside the product scan: {label}").into());
        }
    }
    Ok(())
}

// GTM-R-103: apply exactly the real-tree check to a module accidentally put behind a test cfg.
#[test]
fn guard_testmod_a_product_file_cannot_silently_move_out_of_the_scan() -> R {
    let dir = tempfile::tempdir()?;
    let crates = write_tree(
        dir.path(),
        &[
            ("hoh-core/src/lib.rs", "#[cfg(test)] mod persistence;\n"),
            ("hoh-core/src/persistence.rs", NAMES),
        ],
    )?;
    let src = crates.join("hoh-core/src");
    let product = product_files(&src)?;
    assert!(!product.contains(&src.join("persistence.rs")));
    let result = check_moved(&src, &product);
    assert!(
        result.is_err_and(|e| e.to_string().contains("hoh-core/src/persistence.rs")),
        "the guard accepted the loss of the persistence module"
    );
    Ok(())
}

#[test]
fn guard_testmod_the_classifier_copies_are_the_same_bytes() -> R {
    // One implementation in three files (CIRF-53's form); see the file's header for why there are three.
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let here = std::fs::read_to_string(crates.join("hoh-core/src/source_tree.rs"))?;
    for copy in [
        "hoh-app/src/host/source_tree.rs",
        "hoh-app/tests/common/source_tree.rs",
    ] {
        assert!(
            std::fs::read_to_string(crates.join(copy))? == here,
            "{copy} is not the same bytes as hoh-core/src/source_tree.rs"
        );
    }
    Ok(())
}

/// The product files of `lib` plus `extra`, or the mismatch with `expect` (`lib.rs` omitted).
fn product_is(name: &str, lib: &str, extra: &[(&str, &str)], expect: &[&str]) -> String {
    let mut files = vec![("hoh-core/src/lib.rs", lib)];
    files.extend_from_slice(extra);
    let expect: Vec<String> = expect.iter().map(|s| (*s).to_owned()).collect();
    match product(&files) {
        Ok(found) if found == expect => String::new(),
        Ok(found) => format!("{name}: found {found:?}, expected {expect:?}"),
        Err(e) => format!("{name}: {e}, expected {expect:?}"),
    }
}

/// The classifier's error for `lib` plus `extra` must name `needle`.
fn error_names(name: &str, lib: &str, extra: &[(&str, &str)], needle: &str) -> String {
    let mut files = vec![("hoh-core/src/lib.rs", lib)];
    files.extend_from_slice(extra);
    match refusal(&files) {
        Ok(error) if error.contains(needle) => String::new(),
        Ok(error) => format!("{name}: error {error}, expected {needle}"),
        Err(miss) => format!("{name}: {miss}"),
    }
}

/// GUARD-TESTMOD fix 4 (CR-058, DC-GTM-3, GTM-R-400..R-406). One front end: the Reference's input format and
/// pattern whitespace, one token stream, attributes read as tokens, and every `mod` followed by an identifier and
/// `;` or `{`. Each name is a case from Pi's round-4 battery. A hole is product code the old classifier called test
/// code; a false error is an error on a file rustc accepts. The designed refusals (`include!`, a `path` attribute,
/// a `mod` that is not an identifier) stay errors and name the file and the line.
#[test]
fn guard_testmod_one_front_end_reads_the_reference_input() -> R {
    let foo = &[("hoh-core/src/foo.rs", NAMES)][..];
    let x = &[("hoh-core/src/x.rs", NAMES)][..];
    let helper = &[
        ("hoh-core/src/tests.rs", NAMES),
        ("hoh-core/src/tests/helper.rs", NAMES),
    ][..];
    let twice = "#[cfg(not(test))]\nmod foo;\n#[cfg(test)]\nmod foo;\n";
    let mut wrong = Vec::new();
    // R-400. A shebang is not code. `#!"` must not open a string; `#!'` must not be an unterminated char.
    // `#![` is an inner attribute, not a shebang.
    wrong.push(product_is(
        "R510 shebang quote hides the product mod",
        "#!\"\n#[cfg(not(test))]\nmod foo;\nconst A: &str = \"\\\"\";\n#[cfg(test)]\nmod foo;\n",
        foo,
        &["foo.rs"],
    ));
    wrong.push(product_is(
        "R506 shebang apostrophe is not an unterminated char",
        "#!'\nmod foo;\n",
        foo,
        &["foo.rs"],
    ));
    wrong.push(product_is(
        "R513 shebang quote in a module file hides the child",
        "mod foo;\n",
        &[
            (
                "hoh-core/src/foo.rs",
                "#!\"\n#[cfg(not(test))]\nmod child;\nconst A: &str = \"\\\"\";\n#[cfg(test)]\nmod child;\n",
            ),
            ("hoh-core/src/foo/child.rs", NAMES),
        ],
        &["foo.rs", "foo/child.rs"],
    ));
    wrong.push(product_is(
        "R502 a benign shebang leaves the product mod",
        &format!("#!/usr/bin/env run-cargo\n{twice}"),
        foo,
        &["foo.rs"],
    ));
    wrong.push(product_is(
        "R504 an inner attribute is not a shebang",
        &format!("#![allow(dead_code)]\n{twice}"),
        foo,
        &["foo.rs"],
    ));
    wrong.push(product_is(
        "R505 a space before the bracket is still an inner attribute",
        &format!("#! [allow(dead_code)]\n{twice}"),
        foo,
        &["foo.rs"],
    ));
    wrong.push(product_is(
        "R500 a byte order mark at the start is not code",
        &format!("\u{feff}{twice}"),
        foo,
        &["foo.rs"],
    ));
    wrong.push(product_is(
        "R507 a shebang whose quote closes on the line leaves the product mod",
        &format!("#!/usr/bin/env -S \"x\"\n{twice}"),
        foo,
        &["foo.rs"],
    ));
    // R-401. Pattern_White_Space between the tokens of a declaration, an include, or an attribute.
    let pattern = [
        ('\u{0085}', "NEL"),
        ('\u{200e}', "LRM"),
        ('\u{2028}', "LS"),
        ('\u{2029}', "PS"),
        ('\u{000b}', "VT"),
        ('\u{200f}', "RLM"),
    ];
    for (ws, tag) in pattern {
        wrong.push(product_is(
            &format!("R530 {tag} between mod and the name"),
            &format!("#[cfg(not(test))]\nmod{ws}foo;\n#[cfg(test)]\nmod foo;\n"),
            foo,
            &["foo.rs"],
        ));
        wrong.push(product_is(
            &format!("R531 {tag} before the semicolon"),
            &format!("#[cfg(not(test))]\nmod foo{ws};\n#[cfg(test)]\nmod foo;\n"),
            foo,
            &["foo.rs"],
        ));
        wrong.push(error_names(
            &format!("R532 {tag} between include and the bang"),
            &format!("include{ws}!(\"x.rs\");\n#[cfg(test)]\nmod x;\n"),
            x,
            "lib.rs:1:",
        ));
        wrong.push(error_names(
            &format!("R533 {tag} between hash and the path attribute"),
            &format!("#[cfg(test)]\nmod tests;\n#{ws}[path = \"tests/helper.rs\"]\nmod helper;\n"),
            helper,
            "lib.rs:4:",
        ));
        wrong.push(product_is(
            &format!("R534 {tag} between cfg(test) and mod is test code"),
            &format!("#[cfg(test)]{ws}mod foo;\n"),
            foo,
            &[],
        ));
    }
    wrong.push(product_is(
        "R539 line separator between mod and a raw name",
        "#[cfg(not(test))]\nmod\u{2028}r#foo;\n#[cfg(test)]\nmod r#foo;\n",
        foo,
        &["foo.rs"],
    ));
    wrong.push(product_is(
        "R54A right-to-left mark between mod and the name",
        "#[cfg(not(test))]\nmod\u{200f}foo;\n#[cfg(test)]\nmod foo;\n",
        foo,
        &["foo.rs"],
    ));
    wrong.push(product_is(
        "R54E vertical tab between mod and the name",
        "#[cfg(not(test))]\nmod\u{000b}foo;\n#[cfg(test)]\nmod foo;\n",
        foo,
        &["foo.rs"],
    ));
    wrong.push(error_names(
        "R538 line separator between the bang and the delimiter",
        "include!\u{2028}(\"x.rs\");\n#[cfg(test)]\nmod x;\n",
        x,
        "lib.rs:1:",
    ));
    wrong.push(error_names(
        "R54F vertical tab between include and the bang",
        "include\u{000b}!(\"x.rs\");\n#[cfg(test)]\nmod x;\n",
        x,
        "lib.rs:1:",
    ));
    wrong.push(error_names(
        "R54G vertical tab between hash and the path attribute",
        "#[cfg(test)]\nmod tests;\n#\u{000b}[path = \"tests/helper.rs\"]\nmod helper;\n",
        helper,
        "lib.rs:4:",
    ));
    wrong.push(product_is(
        "R54C vertical tab and form feed between tokens keep cfg(test)",
        "#[cfg(test)]\u{000b}mod\u{000c}foo;\n",
        foo,
        &[],
    ));
    // A character that is not pattern whitespace and not a token is an error (rustc rejects it too).
    wrong.push(error_names(
        "R530 NBSP between mod and the name is not a token",
        "#[cfg(not(test))]\nmod\u{00a0}foo;\n#[cfg(test)]\nmod foo;\n",
        foo,
        "lib.rs:2:",
    ));
    // R-402. `mod` not followed by an identifier is an error, in a macro body too.
    wrong.push(error_names(
        "R520 mod dollar in a macro body beside a test mod",
        "macro_rules! m {\n    ($n:ident) => {\n        mod $n;\n    };\n}\n#[cfg(not(test))]\nm!(foo);\n#[cfg(test)]\nmod foo;\n",
        foo,
        "lib.rs:3:",
    ));
    wrong.push(error_names(
        "R521 mod dollar in a macro body alone",
        "macro_rules! m {\n    ($n:ident) => {\n        mod $n;\n    };\n}\nm!(foo);\n",
        foo,
        "lib.rs:3:",
    ));
    wrong.push(error_names(
        "R522 mod dollar repeated beside a test mod",
        "macro_rules! m {\n    ($($n:ident)*) => {\n        $(mod $n;)*\n    };\n}\nm!(foo bar);\n#[cfg(test)]\nmod foo;\n",
        &[
            ("hoh-core/src/foo.rs", NAMES),
            ("hoh-core/src/bar.rs", NAMES),
        ],
        "lib.rs:3:",
    ));
    // R-403. A path attribute is tokens: a comment is trivia, `r#path` is `path`. Seeing it fails closed.
    wrong.push(error_names(
        "R550 path with a block comment inside",
        "#[cfg(test)]\nmod tests;\n#[path /* c */ = \"tests/helper.rs\"]\nmod helper;\n",
        helper,
        "lib.rs:4:",
    ));
    wrong.push(error_names(
        "R552 path with a line comment inside",
        "#[cfg(test)]\nmod tests;\n#[path // why\n = \"tests/helper.rs\"]\nmod helper;\n",
        helper,
        "lib.rs:5:",
    ));
    wrong.push(error_names(
        "R553 cfg_attr path with a comment inside",
        "#[cfg(test)]\nmod tests;\n#[cfg_attr(not(test), path /* c */ = \"tests/helper.rs\")]\nmod helper;\n",
        helper,
        "lib.rs:4:",
    ));
    wrong.push(error_names(
        "R554 raw identifier path",
        "#[cfg(test)]\nmod tests;\n#[r#path = \"tests/helper.rs\"]\nmod helper;\n",
        helper,
        "lib.rs:4:",
    ));
    wrong.push(error_names(
        "R555 raw identifier cfg_attr path",
        "#[cfg(test)]\nmod tests;\n#[r#cfg_attr(not(test), path = \"tests/helper.rs\")]\nmod helper;\n",
        helper,
        "lib.rs:4:",
    ));
    // Designed refusals the round-4 summary calls false errors: `include!` with trivia between the tokens.
    wrong.push(error_names(
        "R540 include with a comment before the bang",
        "include/**/!(\"x.rs\");\n#[cfg(test)]\nmod x;\n",
        x,
        "lib.rs:1:",
    ));
    wrong.push(error_names(
        "R541 include with whitespace before the bang",
        "include \t ! ( \"x.rs\" );\n#[cfg(test)]\nmod x;\n",
        x,
        "lib.rs:1:",
    ));
    wrong.push(error_names(
        "R545 raw include with a comment before the bang",
        "r#include/**/!(\"x.rs\");\n#[cfg(test)]\nmod x;\n",
        x,
        "lib.rs:1:",
    ));
    wrong.retain(|s| !s.is_empty());
    assert!(
        wrong.is_empty(),
        "the front end must follow the reference, or fail closed naming file:line: {wrong:#?}"
    );
    Ok(())
}

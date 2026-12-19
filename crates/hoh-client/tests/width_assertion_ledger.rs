//! I7 assertion ledger (T07S4B2-R-454). Assertions are Rust tokens, not a text search.
//!
//! Red: `extract_assertions` returns nothing, so the brace-in-a-string fixture, the six
//! assertions the old ledger dropped, the 3b/3c pairs and the G6 provenance predicate are missed.

#![forbid(unsafe_code)]
#![forbid(clippy::disallowed_methods)]

use std::path::{Path, PathBuf};
use std::process::Command;

struct AssertSite {
    line: usize,
    text: String,
}

/// Red sentinel. The next commit walks Rust tokens.
fn extract_assertions(source: &str) -> Vec<AssertSite> {
    let _ = source;
    Vec::new()
}

fn normalize_assert(text: &str) -> String {
    let mut out = String::new();
    let mut spaced = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            spaced = true;
            continue;
        }
        if spaced && !out.is_empty() {
            out.push(' ');
        }
        spaced = false;
        out.push(ch);
    }
    out
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn git_show(rev: &str, path: &str) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo_root())
        .args(["show", &format!("{rev}:{path}")])
        .output()
        .ok()?;
    if output.status.success() {
        String::from_utf8(output.stdout).ok()
    } else {
        None
    }
}

fn sites_of(source: &str) -> Vec<AssertSite> {
    extract_assertions(source)
}

const LEDGER_PATHS: &[&str] = &[
    "crates/hoh-client/tests/width_boundary.rs",
    "crates/hoh-client/tests/width_oracle.rs",
    "crates/hoh-client/tests/ui_glyph_inventory.rs",
    "crates/hoh-client/tests/width_assertion_ledger.rs",
    "crates/hoh-client/src/width.rs",
    "crates/hoh-client/src/width/observed.rs",
    "crates/hoh-client/src/width/classify.rs",
    "crates/hoh-client/src/width/embedded.rs",
    "crates/hoh-client/src/width_cache/width_client_tests/observed.rs",
    "crates/hoh-client/src/width_cache/width_client_tests/rules.rs",
    "crates/hoh-client/src/width_cache/width_client_tests/embedded.rs",
];

fn sites_at(rev: &str) -> Vec<(String, AssertSite)> {
    let mut all = Vec::new();
    for path in LEDGER_PATHS {
        let Some(source) = git_show(rev, path) else {
            continue;
        };
        for site in sites_of(&source) {
            all.push(((*path).to_owned(), site));
        }
    }
    all
}

fn worktree_sites() -> Vec<(String, AssertSite)> {
    let root = repo_root();
    let mut all = Vec::new();
    for path in LEDGER_PATHS {
        let full = root.join(path);
        let Ok(source) = std::fs::read_to_string(&full) else {
            continue;
        };
        for site in sites_of(&source) {
            all.push(((*path).to_owned(), site));
        }
    }
    all
}

fn has_text(sites: &[(String, AssertSite)], needle: &str) -> bool {
    sites.iter().any(|(_, site)| site.text.contains(needle))
}

/// A `{` inside a string is not the end of an assertion group.
#[test]
fn test_015_i7_brace_inside_a_string_does_not_hide_the_next_assertion() {
    let source = "fn demo() {\n    let shown = \"assert!(not_real {\";\n    assert!(real_one);\n    assert_eq!(left, right);\n}\n";
    let sites = extract_assertions(source);
    assert!(
        sites.iter().any(|site| site.text.contains("real_one")),
        "rule=I7 file=ledger item=string-brace"
    );
    assert!(
        sites.iter().any(|site| site.text.contains("assert_eq!")),
        "rule=I7 file=ledger item=string-brace"
    );
    assert!(
        !sites.iter().any(|site| site.text.contains("not_real")),
        "rule=I7 file=ledger item=string-brace"
    );
}

/// The six assertions a brace-counting ledger dropped at 954353a20.
#[test]
fn test_015_i7_six_oracle_assertions_are_tokens() {
    let source =
        git_show("954353a20", "crates/hoh-client/tests/width_oracle.rs").expect("git show");
    let sites = extract_assertions(&source);
    let needles = [
        "oracle source names the library-internal classify path",
        "oracle source names the public classify path",
        "the classifier must not remain inside the library crate",
        "mod independent",
        "acceptance_pure",
        "still holds the independent classifier",
    ];
    for needle in needles {
        assert!(
            sites.iter().any(|site| site.text.contains(needle)),
            "rule=I7 file=width_oracle item=missed {needle}"
        );
    }
}

fn assert_kept(parent_rev: &str, child: &[(String, AssertSite)], label: &str) {
    let parent = sites_at(parent_rev);
    assert!(
        parent.len() > 40,
        "rule=I7 file=ledger item={label} parent {}",
        parent.len()
    );
    let child_norm: Vec<String> = child
        .iter()
        .map(|(_, site)| normalize_assert(&site.text))
        .collect();
    for (path, site) in &parent {
        let norm = normalize_assert(&site.text);
        assert!(
            child_norm.iter().any(|got| got == &norm),
            "rule=I7 file={path} item={label} line={} lost {}",
            site.line,
            norm
        );
    }
}

/// 3b, 3c and this fix keep every earlier assertion text. The G6 predicate is recorded.
#[test]
fn test_015_i7_versions_keep_assertions_and_the_g6_predicate() {
    let fix3b = sites_at("e9a1c6778");
    let fix3c = sites_at("3fec8b821");
    let now = worktree_sites();
    assert_kept("89de7dfe3", &fix3b, "3b");
    assert_kept("e9a1c6778", &fix3c, "3c");
    assert_kept("3fec8b821", &now, "4a");
    let old = sites_at("cbfa2f08d");
    assert!(
        old.iter().any(|(_, site)| {
            site.text.contains("reachable(")
                && site.text.contains("len=4")
                && site.text.contains("TMUX")
        }),
        "rule=I7 file=ui_glyph_inventory item=g6-before"
    );
    assert!(
        has_text(&now, "reachable(") && has_text(&now, "rule=G6") && has_text(&now, "len="),
        "rule=I7 file=ui_glyph_inventory item=g6-after"
    );
    let mut ledger = String::from(
        "# I7 assertion ledger\n\nExtracted by Rust tokens. Equivalent or stronger. Self-test, not acceptance.\n\n",
    );
    ledger.push_str("## G6 provenance predicate\n\n");
    for (path, site) in old.iter().filter(|(_, site)| {
        site.text.contains("reachable(")
            && site.text.contains("len=4")
            && site.text.contains("TMUX")
    }) {
        ledger.push_str(&format!(
            "- before `cbfa2f08d` `{path}:{}`: `{}`\n",
            site.line,
            site.text.replace('\n', " ")
        ));
    }
    for (path, site) in now
        .iter()
        .filter(|(_, site)| site.text.contains("reachable(") && site.text.contains("rule=G6"))
    {
        ledger.push_str(&format!(
            "- after `{path}:{}`: `{}` STRONGER\n",
            site.line,
            site.text.replace('\n', " ")
        ));
    }
    for (label, parent, child) in [
        ("3b", "89de7dfe3", "e9a1c6778"),
        ("3c", "e9a1c6778", "3fec8b821"),
    ] {
        ledger.push_str(&format!("\n## {label} `{parent}` -> `{child}`\n\n"));
        let left = sites_at(parent);
        let right = sites_at(child);
        ledger.push_str(&format!(
            "- assertions before {} after {}\n",
            left.len(),
            right.len()
        ));
        for (path, site) in &left {
            ledger.push_str(&format!("- before `{path}:{}`\n", site.line));
        }
        for (path, site) in &right {
            ledger.push_str(&format!(
                "- after `{path}:{}` {}\n",
                site.line,
                if left.iter().any(|(_, old_site)| {
                    normalize_assert(&old_site.text) == normalize_assert(&site.text)
                }) {
                    "IDENTICAL"
                } else {
                    "STRONGER"
                }
            ));
        }
    }
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("i7-ledger.md");
    std::fs::write(&out, ledger).expect("ledger");
}

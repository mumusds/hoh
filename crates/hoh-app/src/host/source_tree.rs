//! Which `.rs` files of a crate's `src/` tree are product code: the one classifier of the source guards that read the
//! product sources (GUARD-TESTMOD, docs/cr/CR-058-source-guards-test-modules.md). A file is test code, left out of the
//! product sources, exactly when it is compiled only under `cfg(test)`:
//! 1. it is named `tests.rs`;
//! 2. it is the file of a module its parent's file declares by `mod <name>;` under exactly `#[cfg(test)]` (or
//!    `#[cfg(all(test, ...))]`, which implies test), by `mod tests;`, or inside an inline module that is test code,
//!    found where Rust's standard layout puts it (a parent `lib.rs`, `main.rs` or `mod.rs` in `<dir>/`: `<dir>/<name>.rs`
//!    or `<dir>/<name>/mod.rs`; a parent `a.rs`: `a/<name>.rs` or `a/<name>/mod.rs`);
//! 3. it lies under the directory of such a module (all its submodules).
//!
//! `#[cfg(any(test, ...))]`, `#[cfg(feature = ...)]` or `#[cfg(not(test))]` do not make a module test code. The
//! declarations are read as code through the guards' lexer ([`skip_rust_literal_or_comment`]): an attribute or a
//! declaration inside a comment or a string literal is text. The classifier fails closed: a module declaration with a
//! `path` attribute (also inside `cfg_attr`), a test module whose file is missing or has two candidate files, a test
//! module declared out of line inside a block that is not a module, and an unbalanced bracket are an error naming the
//! file and line, never a guess.
//!
//! The same bytes are in three files: `crates/hoh-core/src/source_tree.rs` for hoh-core's unit tests,
//! `crates/hoh-app/src/host/source_tree.rs` for hoh-app's unit tests and `crates/hoh-app/tests/common/source_tree.rs`
//! for hoh-app's integration tests; a hoh-core unit test keeps them so (`source_tree_tests.rs`). An integration test
//! reaches only a crate's public interface, and the persistence scan refuses a `#[path]` or an `include!` (CIRF-53).

use std::path::{Path, PathBuf};

/// The `.rs` files under `dir`, recursively and sorted, that are product code: every one that is not test code. `dir`
/// is a crate's `src/` directory (the one holding its `lib.rs` or `main.rs`) or a directory under it; the whole `src/`
/// tree is read, since a module's parent may lie above `dir`.
///
/// (Red: the source guards' rule before CR-058, every `.rs` file but `tests.rs`.)
pub(crate) fn product_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut all = Vec::new();
    rs_files(dir, &mut all)?;
    all.sort();
    Ok(all
        .into_iter()
        .filter(|f| f.file_stem().is_some_and(|n| n != "tests"))
        .collect())
}

/// Every `.rs` file under `dir`, recursively.
fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry.map_err(|e| format!("{}: {e}", dir.display()))?.path();
        if path.is_dir() {
            rs_files(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
    Ok(())
}

/// Write a source tree for the guards' own tests: under `root`, `crates/<crate>/src/lib.rs` (empty) for each crate of
/// the workspace, then each (path under `crates/`, text) of `files` (one may replace a `lib.rs`). The `crates/`
/// directory.
pub(crate) fn write_tree(root: &Path, files: &[(&str, &str)]) -> Result<PathBuf, String> {
    let crates = root.join("crates");
    let write = |rel: &str, text: &str| {
        let path = crates.join(rel);
        let parent = path.parent().unwrap_or(&crates);
        std::fs::create_dir_all(parent)
            .and_then(|()| std::fs::write(&path, text))
            .map_err(|e| format!("{}: {e}", path.display()))
    };
    for name in ["hoh-agents", "hoh-app", "hoh-client", "hoh-core"] {
        write(&format!("{name}/src/lib.rs"), "")?;
    }
    for (rel, text) in files {
        write(rel, text)?;
    }
    Ok(crates)
}

/// Write a tree with [`write_tree`] in which `file` (`<crate>/src/<path>.rs` under `crates/`) holds `text` and its
/// parent declares it by `declaration` (`pub mod`, or `#[cfg(test)]` and `mod`); each directory between the crate's
/// `src/` and the file is a product module of its own parent (the crate's `lib.rs`, then each `<dir>/mod.rs`). The
/// `crates/` directory.
pub(crate) fn declared_tree(
    root: &Path,
    file: &str,
    declaration: &str,
    text: &str,
) -> Result<PathBuf, String> {
    let (krate, path) = file
        .split_once("/src/")
        .ok_or_else(|| format!("{file}: not under a crate's src/"))?;
    let parts: Vec<&str> = path.split('/').collect();
    let mut files: Vec<(String, String)> = Vec::new();
    let mut parent = format!("{krate}/src/lib.rs");
    let mut dir = format!("{krate}/src");
    for (k, part) in parts.iter().enumerate() {
        let name = part.strip_suffix(".rs").unwrap_or(part);
        if k + 1 == parts.len() {
            files.push((parent.clone(), format!("{declaration} {name};\n")));
            files.push((format!("{dir}/{part}"), text.to_owned()));
        } else {
            files.push((parent.clone(), format!("pub mod {name};\n")));
            dir = format!("{dir}/{name}");
            parent = format!("{dir}/mod.rs");
        }
    }
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    write_tree(root, &files)
}

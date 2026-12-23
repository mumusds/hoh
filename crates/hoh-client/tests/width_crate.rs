//! Amendment 7 checks for the `hoh-width` crate (DC-T07S4B2 W1–W5, W7) plus Amendment 9
//! W10–W13, R-506, R-552, R-553 and R-554. W9 and W12(a) live in `ui_glyph_inventory.rs`.
//!
//! Each product check names its bullet. On a tree with no `crates/hoh-width`, the check fails
//! because that crate does not exist. Each bullet also has a planted fixture that violates only
//! that bullet; the check must fail and name it. Nothing here is an acceptance result.
//!
//! W4 reads rustdoc JSON (`format_version` 61) from
//! `RUSTC_BOOTSTRAP=hoh_width cargo rustdoc --offline --locked -p hoh-width --lib -- -Z unstable-options --output-format json`,
//! and a second run with `--document-private-items` and `--document-hidden-items` (Amendment 10 C7).
//! `--offline` is not a selection flag; it keeps the check from downloading. The bootstrap value is
//! set only in the check's child environment.
//! `StructuralPartialEq` is allowed: rustc emits it beside `derive(PartialEq)` / `Eq` and it is
//! not `is_synthetic`. A body-only closure is not in this JSON; the closure bullet is an `Fn`,
//! `FnMut` or `FnOnce` bound in a public signature.

#![forbid(unsafe_code)]
#![forbid(clippy::disallowed_methods)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::Value;
use sha2::{Digest, Sha256};

const BULLET_NO_STD: &str = "W1 no_std";
const BULLET_ALLOC: &str = "W1 extern-crate-alloc";
const BULLET_UNSAFE: &str = "W1 forbid-unsafe";
const BULLET_STD: &str = "W1 extern-crate-std";
const BULLET_BUILD: &str = "W1 build-script";
const BULLET_FEATURES: &str = "W1 features";
const BULLET_TARGET: &str = "W1 target";
const BULLET_LINKS: &str = "W1 links";
const BULLET_PROC: &str = "W1 proc-macro";
const BULLET_DEPS: &str = "W1 dependencies";
const BULLET_DEV: &str = "W1 dev-dependencies";
const BULLET_LINTS: &str = "W1 lints";
const BULLET_PUBLISH: &str = "W1 publish";
const BULLET_LIB: &str = "W1 lib-name";
const BULLET_W2: &str = "W2 feature";
const BULLET_W3_FILES: &str = "W3 files";
const BULLET_W3_ENV: &str = "W3 env";

/// Plant value of `UNBOUNDED_PROBE`. The dep-info command sets the variable so rustc
/// prints `# env-dep:UNBOUNDED_PROBE=<this>`. Failure text names the variable only.
const W3_ENV_PROBE_VALUE: &str = "plant-env=literal";

fn dep_info_names_valued_probe(text: &str) -> bool {
    text.lines().any(|line| {
        line.trim()
            .strip_prefix("# env-dep:UNBOUNDED_PROBE=")
            .is_some_and(|rest| rest == W3_ENV_PROBE_VALUE)
    })
}

/// rustc prints a variable that `option_env!` reads and nobody set without `=`.
/// The dep-info command removes `UNSET_PROBE` (Amendment 17, R-1100).
fn dep_info_names_unset_probe(text: &str) -> bool {
    text.lines()
        .any(|line| line.trim() == "# env-dep:UNSET_PROBE")
}
const BULLET_W4: &str = "W4 rustdoc-json";
const BULLET_W5_ORACLE: &str = "W5 oracle";
const BULLET_W5_WIDTH: &str = "W5 width";

const TABLES: &[&str] = &["direct.json", "ssh.json", "tmux.json", "ssh-tmux.json"];

/// Dev-dependencies of `hoh-width`, from `cargo metadata --locked --offline`.
/// A workspace path crate is refused even if it were listed.
const DEV_DEPS: &[DepSpec] = &[
    DepSpec {
        name: "proptest",
        default_features: false,
        features: &["std"],
        req: "^1.12.0",
    },
    DepSpec {
        name: "sha2",
        default_features: true,
        features: &[],
        req: "^0.11.1",
    },
    DepSpec {
        name: "tempfile",
        default_features: true,
        features: &[],
        req: "^3.27.0",
    },
];

const NORMAL_DEPS: &[DepSpec] = &[
    DepSpec {
        name: "serde",
        default_features: false,
        features: &["alloc", "derive"],
        req: "^1.0.229",
    },
    DepSpec {
        name: "serde_json",
        default_features: false,
        features: &["alloc"],
        req: "^1.0.154",
    },
    DepSpec {
        name: "unicode-segmentation",
        default_features: true,
        features: &[],
        req: "^1.13.3",
    },
];

/// Feature pin of the planted workspace's normal closure, measured offline on this toolchain
/// (serde 1.0.229 / serde_json 1.0.154 / unicode-segmentation 1.13.3, alloc only).
const PLANT_PIN: &[(&str, &[&str])] = &[
    ("itoa", &[]),
    ("memchr", &[]),
    ("proc-macro2", &["proc-macro"]),
    ("quote", &["proc-macro"]),
    ("serde", &["alloc", "derive", "serde_derive"]),
    ("serde_core", &["alloc", "result"]),
    ("serde_derive", &["default"]),
    ("serde_json", &["alloc"]),
    (
        "syn",
        &["clone-impls", "derive", "parsing", "printing", "proc-macro"],
    ),
    ("unicode-ident", &[]),
    ("unicode-segmentation", &[]),
    ("zmij", &[]),
];

/// One expected table per build. `syn`'s `visit` and `visit-mut` are absent: no host build
/// enables them (`cargo tree` on the host triple; they appear only with `--target all`, via
/// `wasm-bindgen-macro-support`). Each table is that build's own compiled set, not a union.
/// `cargo tree --help` has no `--release`. Flags used by the resolve: `--workspace`,
/// `--edges`, `--target`, `--prefix depth`, `--format`, `--locked`, `--offline`,
/// `--all-features`.
const PIN_DEV: &[(&str, &[&str])] = &[
    ("itoa", &[]),
    ("memchr", &["alloc", "default", "std"]),
    ("proc-macro2", &["default", "proc-macro"]),
    ("quote", &["default", "proc-macro"]),
    (
        "serde",
        &["alloc", "default", "derive", "serde_derive", "std"],
    ),
    ("serde_core", &["alloc", "default", "result", "std"]),
    ("serde_derive", &["default"]),
    (
        "serde_json",
        &["alloc", "default", "float_roundtrip", "raw_value", "std"],
    ),
    (
        "syn",
        &[
            "clone-impls",
            "default",
            "derive",
            "extra-traits",
            "full",
            "parsing",
            "printing",
            "proc-macro",
        ],
    ),
    ("unicode-ident", &[]),
    ("unicode-segmentation", &[]),
    ("zmij", &[]),
];

/// Shipped build (`normal,build` on the host triple). Own table, not a union with `PIN_DEV`.
const PIN_SHIPPED: &[(&str, &[&str])] = &[
    ("itoa", &[]),
    ("memchr", &["alloc", "default", "std"]),
    ("proc-macro2", &["default", "proc-macro"]),
    ("quote", &["default", "proc-macro"]),
    (
        "serde",
        &["alloc", "default", "derive", "serde_derive", "std"],
    ),
    ("serde_core", &["alloc", "default", "result", "std"]),
    ("serde_derive", &["default"]),
    (
        "serde_json",
        &["alloc", "default", "float_roundtrip", "raw_value", "std"],
    ),
    (
        "syn",
        &[
            "clone-impls",
            "default",
            "derive",
            "extra-traits",
            "full",
            "parsing",
            "printing",
            "proc-macro",
        ],
    ),
    ("unicode-ident", &[]),
    ("unicode-segmentation", &[]),
    ("zmij", &[]),
];

/// Dev/test build again with `--all-features`. Own table.
const PIN_DEV_ALL: &[(&str, &[&str])] = &[
    ("itoa", &[]),
    ("memchr", &["alloc", "default", "std"]),
    ("proc-macro2", &["default", "proc-macro"]),
    ("quote", &["default", "proc-macro"]),
    (
        "serde",
        &["alloc", "default", "derive", "serde_derive", "std"],
    ),
    ("serde_core", &["alloc", "default", "result", "std"]),
    ("serde_derive", &["default"]),
    (
        "serde_json",
        &["alloc", "default", "float_roundtrip", "raw_value", "std"],
    ),
    (
        "syn",
        &[
            "clone-impls",
            "default",
            "derive",
            "extra-traits",
            "full",
            "parsing",
            "printing",
            "proc-macro",
        ],
    ),
    ("unicode-ident", &[]),
    ("unicode-segmentation", &[]),
    ("zmij", &[]),
];

/// Shipped build again with `--all-features`. Own table.
const PIN_SHIPPED_ALL: &[(&str, &[&str])] = &[
    ("itoa", &[]),
    ("memchr", &["alloc", "default", "std"]),
    ("proc-macro2", &["default", "proc-macro"]),
    ("quote", &["default", "proc-macro"]),
    (
        "serde",
        &["alloc", "default", "derive", "serde_derive", "std"],
    ),
    ("serde_core", &["alloc", "default", "result", "std"]),
    ("serde_derive", &["default"]),
    (
        "serde_json",
        &["alloc", "default", "float_roundtrip", "raw_value", "std"],
    ),
    (
        "syn",
        &[
            "clone-impls",
            "default",
            "derive",
            "extra-traits",
            "full",
            "parsing",
            "printing",
            "proc-macro",
        ],
    ),
    ("unicode-ident", &[]),
    ("unicode-segmentation", &[]),
    ("zmij", &[]),
];

struct DepSpec {
    name: &'static str,
    default_features: bool,
    features: &'static [&'static str],
    req: &'static str,
}

struct Scratch {
    path: PathBuf,
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap_or_else(|err| panic!("repo root: {err}"))
}

fn temp_parent() -> PathBuf {
    // R-554: the toolchain's target temp, as width_boundary.rs does. No hard-coded home path.
    PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
}

fn scratch_dir() -> Result<Scratch, String> {
    let output = Command::new("mktemp")
        .args(["-d", "-p"])
        .arg(temp_parent())
        .arg("s4b2f4b-XXXXXX")
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("mktemp: {err}"))?;
    if !output.status.success() {
        return Err(format!("mktemp: exit {}", output.status));
    }
    let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    // R-554. Compare canonical paths so a symlinked target temp still matches.
    let parent = temp_parent()
        .canonicalize()
        .map_err(|err| format!("mktemp: parent: {err}"))?;
    let canon = path
        .canonicalize()
        .map_err(|err| format!("mktemp: path: {err}"))?;
    if canon.parent() != Some(parent.as_path()) || !name.starts_with("s4b2f4b-") {
        return Err("mktemp: path is not under the task temp parent".into());
    }
    Ok(Scratch { path })
}

fn require_crate(root: &Path, bullet: &str) -> Result<PathBuf, String> {
    let dir = root.join("crates/hoh-width");
    if !dir.join("Cargo.toml").is_file() || !dir.join("src/lib.rs").is_file() {
        return Err(format!("{bullet}: crates/hoh-width does not exist"));
    }
    Ok(dir)
}

fn scrub(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some((key, _)) = trimmed
            .strip_prefix("# env-dep:")
            .unwrap_or(trimmed)
            .split_once('=')
            && key.chars().all(|c| c.is_ascii_uppercase() || c == '_')
            && !key.is_empty()
        {
            out.push_str(key);
            out.push_str("=<redacted>\n");
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    if out.len() > 600 {
        out.truncate(600);
        out.push_str("…\n");
    }
    out
}

fn cargo(
    root: &Path,
    target_dir: Option<&Path>,
    args: &[&str],
) -> Result<std::process::Output, String> {
    let mut cmd = Command::new("cargo");
    cmd.args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_BUILD_RUSTFLAGS")
        .env_remove("CLIPPY_ARGS")
        .env_remove("CLIPPY_CONF_DIR")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_RUSTC_WRAPPER");
    if let Some(dir) = target_dir {
        cmd.env("CARGO_TARGET_DIR", dir);
    }
    cmd.output().map_err(|err| format!("cargo spawn: {err}"))
}

fn cargo_success(
    root: &Path,
    target_dir: Option<&Path>,
    args: &[&str],
) -> Result<std::process::Output, String> {
    let output = cargo(root, target_dir, args)?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(format!(
            "cargo exit {}: {}",
            output.status,
            scrub(&output.stderr)
        ))
    }
}

fn metadata(root: &Path, extra: &[&str]) -> Result<Value, String> {
    let mut args = vec![
        "metadata",
        "--format-version",
        "1",
        "--offline",
        "--manifest-path",
    ];
    let manifest = root.join("Cargo.toml");
    let manifest = manifest.to_string_lossy().into_owned();
    args.push(manifest.as_str());
    if root.join("Cargo.lock").is_file() {
        args.push("--locked");
    }
    args.extend(extra);
    let output = cargo_success(root, None, &args)?;
    serde_json::from_slice(&output.stdout).map_err(|err| format!("metadata json: {err}"))
}

/// R-556. Plant notes stay under the target temp. The developer copies anything the report needs.
fn plant_record_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("s4b2f4d-plants")
}

fn record_plant(name: &str, text: &str) {
    let dir = plant_record_dir();
    if fs::create_dir_all(&dir).is_ok() {
        let _ = fs::write(dir.join(name), text);
    }
}

fn must_fail(result: Result<(), String>, exact: &str) -> String {
    let err = match result {
        Ok(()) => panic!("plant accepted: check returned Ok"),
        Err(err) => err,
    };
    assert_eq!(err, exact, "plant accepted: property text did not fire");
    err
}

fn workspace_toml(members: &str) -> String {
    format!(
        "[workspace]\nresolver = \"3\"\nmembers = [{members}]\n\n[workspace.lints.rust]\nunsafe_code = \"forbid\"\n"
    )
}

fn width_manifest() -> &'static str {
    "[package]\n\
     name = \"hoh-width\"\n\
     version = \"0.0.0\"\n\
     edition = \"2024\"\n\
     license = \"MIT\"\n\
     publish = false\n\
     \n\
     [lib]\n\
     name = \"hoh_width\"\n\
     path = \"src/lib.rs\"\n\
     \n\
     [dependencies]\n\
     serde = { version = \"1.0.229\", default-features = false, features = [\"derive\", \"alloc\"] }\n\
     serde_json = { version = \"1.0.154\", default-features = false, features = [\"alloc\"] }\n\
     unicode-segmentation = \"1.13.3\"\n\
     \n\
     [lints]\n\
     workspace = true\n"
}

fn width_lib() -> &'static str {
    "//! Planted width crate.\n#![no_std]\n#![forbid(unsafe_code)]\nextern crate alloc;\n\n#[cfg(test)]\nextern crate std;\n"
}

fn write_width_crate(root: &Path, manifest: &str, lib: &str) -> Result<(), String> {
    let dir = root.join("crates/hoh-width/src");
    fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    fs::write(root.join("crates/hoh-width/Cargo.toml"), manifest).map_err(|err| err.to_string())?;
    fs::write(dir.join("lib.rs"), lib).map_err(|err| err.to_string())?;
    Ok(())
}

fn plant_width() -> Result<Scratch, String> {
    let scratch = scratch_dir()?;
    fs::write(
        scratch.path.join("Cargo.toml"),
        workspace_toml("\"crates/hoh-width\""),
    )
    .map_err(|err| err.to_string())?;
    write_width_crate(&scratch.path, width_manifest(), width_lib())?;
    Ok(scratch)
}

fn strip_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut chars = src.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '/' && chars.peek() == Some(&'/') {
            chars.next();
            for next in chars.by_ref() {
                if next == '\n' {
                    out.push('\n');
                    break;
                }
            }
            continue;
        }
        if ch == '/' && chars.peek() == Some(&'*') {
            chars.next();
            let mut prev = '\0';
            for next in chars.by_ref() {
                if next == '\n' {
                    out.push('\n');
                }
                if prev == '*' && next == '/' {
                    break;
                }
                prev = next;
            }
            continue;
        }
        if ch == '"' {
            out.push(ch);
            while let Some(next) = chars.next() {
                out.push(next);
                if next == '\\' {
                    if let Some(escaped) = chars.next() {
                        out.push(escaped);
                    }
                    continue;
                }
                if next == '"' {
                    break;
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn paren_body(text: &str) -> Option<&str> {
    let text = text.trim_start();
    if !text.starts_with('(') {
        return None;
    }
    let mut depth = 0;
    for (index, ch) in text.char_indices() {
        if ch == '(' {
            depth += 1;
        }
        if ch == ')' {
            depth -= 1;
            if depth == 0 {
                return Some(&text[1..index]);
            }
        }
    }
    None
}

fn cfg_attr_mentions(code: &str, needle: &str) -> bool {
    let mut search = code;
    while let Some(pos) = search.find("cfg_attr") {
        let after = &search[pos + "cfg_attr".len()..];
        if let Some(body) = paren_body(after)
            && body.contains(needle)
        {
            return true;
        }
        search = &search[pos + "cfg_attr".len()..];
    }
    false
}

fn read_lib(dir: &Path) -> Result<String, String> {
    fs::read_to_string(dir.join("src/lib.rs")).map_err(|err| err.to_string())
}

fn check_attribute(root: &Path, bullet: &str, exact: &str, needle: &str) -> Result<(), String> {
    let dir = require_crate(root, bullet)?;
    let code = strip_comments(&read_lib(&dir)?);
    if cfg_attr_mentions(&code, needle) {
        return Err(format!("{bullet}: cfg_attr"));
    }
    if !code.contains(exact) {
        return Err(format!("{bullet}: missing"));
    }
    Ok(())
}

fn check_w1_no_std(root: &Path) -> Result<(), String> {
    check_attribute(root, BULLET_NO_STD, "#![no_std]", "no_std")
}

fn check_w1_alloc(root: &Path) -> Result<(), String> {
    let dir = require_crate(root, BULLET_ALLOC)?;
    let code = strip_comments(&read_lib(&dir)?);
    if cfg_attr_mentions(&code, "extern crate alloc") {
        return Err(format!("{BULLET_ALLOC}: cfg_attr"));
    }
    let Some(pos) = code.find("extern crate alloc;") else {
        return Err(format!("{BULLET_ALLOC}: missing"));
    };
    let before = code[..pos].trim_end();
    if before.ends_with(']')
        && let Some(start) = before.rfind("#[")
        && !before[start..].starts_with("#![")
    {
        return Err(format!("{BULLET_ALLOC}: cfg"));
    }
    Ok(())
}

fn check_w1_unsafe(root: &Path) -> Result<(), String> {
    check_attribute(
        root,
        BULLET_UNSAFE,
        "#![forbid(unsafe_code)]",
        "unsafe_code",
    )
}

fn check_w1_std(root: &Path) -> Result<(), String> {
    let dir = require_crate(root, BULLET_STD)?;
    let code = strip_comments(&read_lib(&dir)?);
    let mut search = code.as_str();
    while let Some(pos) = search.find("extern crate std") {
        let after = &search[pos + "extern crate std".len()..];
        let boundary_ok = after.starts_with(';') || after.starts_with(char::is_whitespace);
        if !boundary_ok {
            search = &search[pos + "extern crate std".len()..];
            continue;
        }
        let abs = code.len() - search.len() + pos;
        let before = code[..abs].trim_end();
        if !before.ends_with("#[cfg(test)]") {
            return Err(format!(
                "{BULLET_STD}: extern crate std is not under #[cfg(test)]"
            ));
        }
        search = &search[pos + "extern crate std".len()..];
    }
    Ok(())
}

fn manifest_text(dir: &Path) -> Result<String, String> {
    fs::read_to_string(dir.join("Cargo.toml")).map_err(|err| err.to_string())
}

fn package_metadata(root: &Path, bullet: &str) -> Result<Value, String> {
    let _dir = require_crate(root, bullet)?;
    let mut args = vec![
        "metadata",
        "--format-version",
        "1",
        "--offline",
        "--no-deps",
        "--manifest-path",
    ];
    let manifest = root.join("crates/hoh-width/Cargo.toml");
    let manifest = manifest.to_string_lossy().into_owned();
    args.push(manifest.as_str());
    if root.join("Cargo.lock").is_file() {
        args.push("--locked");
    }
    let output = cargo_success(root, None, &args)?;
    let meta: Value = serde_json::from_slice(&output.stdout)
        .map_err(|err| format!("{bullet}: metadata json: {err}"))?;
    meta["packages"]
        .as_array()
        .and_then(|packages| packages.iter().find(|pkg| pkg["name"] == "hoh-width"))
        .cloned()
        .ok_or_else(|| format!("{bullet}: package hoh-width missing from metadata"))
}

fn check_w1_build(root: &Path) -> Result<(), String> {
    let dir = require_crate(root, BULLET_BUILD)?;
    if dir.join("build.rs").is_file() {
        return Err(format!("{BULLET_BUILD}: build.rs"));
    }
    let text = manifest_text(&dir)?;
    if text.lines().any(|line| {
        let trimmed = line.trim();
        trimmed.starts_with("build ") || trimmed.starts_with("build=")
    }) {
        return Err(format!("{BULLET_BUILD}: build key"));
    }
    let pkg = package_metadata(root, BULLET_BUILD)?;
    let targets = pkg["targets"]
        .as_array()
        .ok_or_else(|| format!("{BULLET_BUILD}: no targets"))?;
    for target in targets {
        let kinds = target["kind"].as_array().cloned().unwrap_or_default();
        if kinds.iter().any(|kind| kind == "custom-build") {
            return Err(format!("{BULLET_BUILD}: custom-build target"));
        }
    }
    let deps = pkg["dependencies"].as_array().cloned().unwrap_or_default();
    for dep in deps {
        if dep["kind"] == "build" {
            let name = dep["name"].as_str().unwrap_or("?");
            return Err(format!("{BULLET_BUILD}: build dependency {name}"));
        }
    }
    Ok(())
}

fn check_w1_features(root: &Path) -> Result<(), String> {
    let pkg = package_metadata(root, BULLET_FEATURES)?;
    let features = pkg["features"]
        .as_object()
        .ok_or_else(|| format!("{BULLET_FEATURES}: no features object"))?;
    if let Some((name, _)) = features.iter().next() {
        return Err(format!("{BULLET_FEATURES}: {name}"));
    }
    Ok(())
}

fn check_w1_target(root: &Path) -> Result<(), String> {
    let dir = require_crate(root, BULLET_TARGET)?;
    let text = manifest_text(&dir)?;
    if text.contains("[target.") {
        return Err(format!("{BULLET_TARGET}: [target.*] table"));
    }
    let pkg = package_metadata(root, BULLET_TARGET)?;
    let deps = pkg["dependencies"].as_array().cloned().unwrap_or_default();
    for dep in deps {
        if !dep["target"].is_null() {
            let name = dep["name"].as_str().unwrap_or("?");
            return Err(format!("{BULLET_TARGET}: dependency {name}"));
        }
    }
    Ok(())
}

fn check_w1_links(root: &Path) -> Result<(), String> {
    // Cargo refuses to load a package that sets `links` and has no build script
    // ("does not have a custom build script"), so metadata never reports the key.
    // W1 reads the committed file.
    let dir = require_crate(root, BULLET_LINKS)?;
    let text = manifest_text(&dir)?;
    if let Some(links) = package_links_key(&text) {
        return Err(format!("{BULLET_LINKS}: {links}"));
    }
    Ok(())
}

/// Package `links` key from a committed Cargo.toml. Comment text is ignored.
fn package_links_key(text: &str) -> Option<String> {
    for line in text.lines() {
        let code = strip_inline_comment(line).trim().to_string();
        let Some(rest) = code.strip_prefix("links") else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let value = rest.trim().trim_matches(|ch| ch == '"' || ch == '\'');
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

fn strip_inline_comment(line: &str) -> &str {
    let mut in_string = false;
    let mut quote = '\0';
    for (index, ch) in line.char_indices() {
        if in_string {
            if ch == quote {
                in_string = false;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            in_string = true;
            quote = ch;
            continue;
        }
        if ch == '#' {
            return &line[..index];
        }
    }
    line
}

fn check_w1_proc_macro(root: &Path) -> Result<(), String> {
    let pkg = package_metadata(root, BULLET_PROC)?;
    let targets = pkg["targets"]
        .as_array()
        .ok_or_else(|| format!("{BULLET_PROC}: no targets"))?;
    for target in targets {
        let kinds = target["kind"].as_array().cloned().unwrap_or_default();
        if kinds.iter().any(|kind| kind == "proc-macro") {
            return Err(format!("{BULLET_PROC}: proc-macro target"));
        }
    }
    Ok(())
}

fn check_w1_publish(root: &Path) -> Result<(), String> {
    let pkg = package_metadata(root, BULLET_PUBLISH)?;
    match &pkg["publish"] {
        Value::Array(registries) if registries.is_empty() => Ok(()),
        other => Err(format!("{BULLET_PUBLISH}: {other}")),
    }
}

fn check_w1_lib_name(root: &Path) -> Result<(), String> {
    let pkg = package_metadata(root, BULLET_LIB)?;
    if pkg["name"] != "hoh-width" {
        return Err(format!("{BULLET_LIB}: package name"));
    }
    let targets = pkg["targets"]
        .as_array()
        .ok_or_else(|| format!("{BULLET_LIB}: no targets"))?;
    let lib = targets.iter().find(|target| {
        target["kind"]
            .as_array()
            .is_some_and(|kinds| kinds.iter().any(|kind| kind == "lib"))
    });
    match lib {
        Some(target) if target["name"] == "hoh_width" => Ok(()),
        Some(target) => Err(format!(
            "{BULLET_LIB}: {}",
            target["name"].as_str().unwrap_or("?")
        )),
        None => Err(format!("{BULLET_LIB}: no lib target")),
    }
}

fn feature_set(value: &Value) -> BTreeSet<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn expected_features(spec: &DepSpec) -> BTreeSet<String> {
    spec.features
        .iter()
        .map(|enabled| (*enabled).to_owned())
        .collect()
}

fn check_dep_list(
    pkg: &Value,
    bullet: &str,
    kind: Option<&str>,
    specs: &[DepSpec],
    root: &Path,
) -> Result<(), String> {
    let deps = pkg["dependencies"]
        .as_array()
        .ok_or_else(|| format!("{bullet}: no dependencies"))?;
    let mut seen = BTreeSet::new();
    for dep in deps {
        let dep_kind = dep["kind"].as_str();
        let matches_kind = match kind {
            None => dep["kind"].is_null(),
            Some(expected) => dep_kind == Some(expected),
        };
        if !matches_kind {
            continue;
        }
        let name = dep["name"].as_str().unwrap_or("?");
        if let Some(path) = dep["path"].as_str() {
            let path = PathBuf::from(path);
            if path.starts_with(root) {
                return Err(format!("{bullet}: workspace crate {name}"));
            }
        }
        let Some(spec) = specs.iter().find(|spec| spec.name == name) else {
            return Err(format!("{bullet}: crate={name} not in the fixed list"));
        };
        seen.insert(name.to_owned());
        if dep["uses_default_features"].as_bool() != Some(spec.default_features) {
            return Err(format!("{bullet}: crate={name} feature=default-features"));
        }
        if dep["req"].as_str() != Some(spec.req) {
            return Err(format!("{bullet}: crate={name} req"));
        }
        let got = feature_set(&dep["features"]);
        let want = expected_features(spec);
        if let Some(enabled) = got.difference(&want).next() {
            return Err(format!("{bullet}: crate={name} feature={enabled}"));
        }
        if let Some(enabled) = want.difference(&got).next() {
            return Err(format!("{bullet}: crate={name} feature={enabled} missing"));
        }
    }
    for spec in specs {
        if !seen.contains(spec.name) {
            return Err(format!("{bullet}: crate={} missing", spec.name));
        }
    }
    Ok(())
}

fn check_w1_deps(root: &Path) -> Result<(), String> {
    let pkg = package_metadata(root, BULLET_DEPS)?;
    check_dep_list(&pkg, BULLET_DEPS, None, NORMAL_DEPS, root)
}

fn check_w1_dev_deps(root: &Path) -> Result<(), String> {
    let pkg = package_metadata(root, BULLET_DEV)?;
    check_dep_list(&pkg, BULLET_DEV, Some("dev"), DEV_DEPS, root)
}

fn check_w1_lints(root: &Path) -> Result<(), String> {
    let dir = require_crate(root, BULLET_LINTS)?;
    let text = manifest_text(&dir)?;
    let mut in_lints = false;
    let mut workspace_true = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            if in_lints {
                break;
            }
            in_lints = trimmed == "[lints]";
            continue;
        }
        if in_lints && trimmed.replace(' ', "") == "workspace=true" {
            workspace_true = true;
        }
    }
    if workspace_true {
        Ok(())
    } else {
        Err(format!("{BULLET_LINTS}: workspace = true missing"))
    }
}

fn pin_map(rows: &[(&str, &[&str])]) -> BTreeMap<String, BTreeSet<String>> {
    rows.iter()
        .map(|(name, features)| {
            (
                (*name).to_owned(),
                features
                    .iter()
                    .map(|enabled| (*enabled).to_owned())
                    .collect(),
            )
        })
        .collect()
}

struct DepthNode {
    depth: usize,
    name: String,
    version: String,
    enabled: BTreeSet<String>,
    starred: bool,
}

fn feature_diff(
    build: &str,
    actual: &BTreeMap<String, BTreeSet<String>>,
    pin: &BTreeMap<String, BTreeSet<String>>,
) -> Result<(), String> {
    let mut lines = Vec::new();
    for (name, features) in actual {
        match pin.get(name) {
            None => lines.push(format!(
                "{BULLET_W2}: build={build} crate={name} feature=<unexpected crate>"
            )),
            Some(expected) => {
                for enabled in features.difference(expected) {
                    lines.push(format!(
                        "{BULLET_W2}: build={build} crate={name} feature={enabled}"
                    ));
                }
                for enabled in expected.difference(features) {
                    lines.push(format!(
                        "{BULLET_W2}: build={build} crate={name} feature={enabled} missing"
                    ));
                }
            }
        }
    }
    for name in pin.keys() {
        if !actual.contains_key(name) {
            lines.push(format!(
                "{BULLET_W2}: build={build} crate={name} feature=<missing crate>"
            ));
        }
    }
    if lines.is_empty() {
        Ok(())
    } else {
        Err(lines.join("\n"))
    }
}

/// `host:` from `rustc -vV`. Pins are this triple only, never a union of targets.
fn host_triple() -> Result<String, String> {
    let output = Command::new("rustc")
        .args(["-vV"])
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("{BULLET_W2}: rustc -vV: {err}"))?;
    if !output.status.success() {
        return Err(format!("{BULLET_W2}: rustc -vV exit {}", output.status));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        if let Some(triple) = line.strip_prefix("host: ") {
            let triple = triple.trim();
            if !triple.is_empty() {
                return Ok(triple.to_owned());
            }
        }
    }
    Err(format!("{BULLET_W2}: rustc -vV has no host line"))
}

fn toml_table_keys(text: &str, section: &str) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    let mut in_section = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_section = trimmed == section;
            continue;
        }
        if !in_section || trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, _)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let key = key.split(['.', ' ']).next().unwrap_or(key);
        if !key.is_empty() {
            keys.insert(key.to_owned());
        }
    }
    keys
}

/// Dev-dependencies of `hoh-width` that are not also normal dependencies.
/// A dev-edge resolve skips those direct edges so the pin stays the compiled set.
fn dev_only_names(root: &Path) -> Result<BTreeSet<String>, String> {
    let path = root.join("crates/hoh-width/Cargo.toml");
    let text = fs::read_to_string(&path).map_err(|err| format!("{BULLET_W2}: {err}"))?;
    let mut names = toml_table_keys(&text, "[dev-dependencies]");
    for normal in toml_table_keys(&text, "[dependencies]") {
        names.remove(&normal);
    }
    Ok(names)
}

fn parse_depth_line(line: &str) -> Option<DepthNode> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let depth: usize = line[..digits].parse().ok()?;
    let rest = &line[digits..];
    let mut parts = rest.split_whitespace();
    let name = parts.next()?.to_owned();
    let version = parts.next()?.strip_prefix('v')?.to_owned();
    let tail = parts.collect::<Vec<_>>().join(" ");
    let starred = tail.contains("(*)");
    let mut cleaned = String::new();
    let mut paren: usize = 0;
    for ch in tail.chars() {
        if ch == '(' {
            paren += 1;
            continue;
        }
        if ch == ')' {
            paren = paren.saturating_sub(1);
            continue;
        }
        if paren == 0 {
            cleaned.push(ch);
        }
    }
    let mut enabled = BTreeSet::new();
    for token in cleaned.split(|ch: char| ch == ',' || ch.is_whitespace()) {
        if !token.is_empty() {
            enabled.insert(token.to_owned());
        }
    }
    Some(DepthNode {
        depth,
        name,
        version,
        enabled,
        starred,
    })
}

fn find_expanded(nodes: &[DepthNode], name: &str, version: &str) -> Result<usize, String> {
    let mut found = Vec::new();
    for (index, node) in nodes.iter().enumerate() {
        if node.name == name && node.version == version && !node.starred {
            found.push(index);
        }
    }
    if found.is_empty() {
        return Err(format!(
            "{BULLET_W2}: crate={name} feature=<no expanded node>"
        ));
    }
    let features = &nodes[found[0]].enabled;
    for index in &found[1..] {
        if &nodes[*index].enabled != features {
            return Err(format!(
                "{BULLET_W2}: crate={name} feature=<tree disagreement>"
            ));
        }
    }
    Ok(found[0])
}

fn record_crate(
    out: &mut BTreeMap<String, (String, BTreeSet<String>)>,
    build: &str,
    name: &str,
    version: &str,
    enabled: &BTreeSet<String>,
) -> Result<(), String> {
    if name == "hoh-width" {
        return Ok(());
    }
    match out.get(name) {
        None => {
            out.insert(name.to_owned(), (version.to_owned(), enabled.clone()));
            Ok(())
        }
        Some((previous, _)) if previous != version => Err(format!(
            "{BULLET_W2}: build={build} crate={name} feature=<duplicate>"
        )),
        Some((_, previous)) if previous != enabled => {
            let mut actual = BTreeMap::new();
            actual.insert(name.to_owned(), enabled.clone());
            let mut expected = BTreeMap::new();
            expected.insert(name.to_owned(), previous.clone());
            feature_diff(build, &actual, &expected)
        }
        Some(_) => Ok(()),
    }
}

fn direct_children(nodes: &[DepthNode], parent: usize) -> Vec<usize> {
    let depth = nodes[parent].depth;
    let mut children = Vec::new();
    for (index, node) in nodes.iter().enumerate().skip(parent + 1) {
        if node.depth <= depth {
            break;
        }
        if node.depth == depth + 1 {
            children.push(index);
        }
    }
    children
}

fn walk_expanded(
    nodes: &[DepthNode],
    index: usize,
    build: &str,
    dev_skip: bool,
    dev_only: &BTreeSet<String>,
    out: &mut BTreeMap<String, (String, BTreeSet<String>)>,
    walked: &mut BTreeSet<usize>,
) -> Result<(), String> {
    if !walked.insert(index) {
        return Ok(());
    }
    for child in direct_children(nodes, index) {
        let node = &nodes[child];
        if dev_skip && dev_only.contains(&node.name) {
            continue;
        }
        if node.starred {
            let expanded = find_expanded(nodes, &node.name, &node.version)?;
            let enabled = &nodes[expanded].enabled;
            if &node.enabled != enabled {
                return Err(format!(
                    "{BULLET_W2}: build={build} crate={} feature=<tree disagreement>",
                    node.name
                ));
            }
            record_crate(out, build, &node.name, &node.version, enabled)?;
            walk_expanded(nodes, expanded, build, false, dev_only, out, walked)?;
        } else {
            record_crate(out, build, &node.name, &node.version, &node.enabled)?;
            walk_expanded(nodes, child, build, false, dev_only, out, walked)?;
        }
    }
    Ok(())
}

fn closure_of_tree(
    text: &str,
    build: &str,
    dev_only: &BTreeSet<String>,
) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    let mut nodes = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let Some(node) = parse_depth_line(line) else {
            let brief = line.split(" (").next().unwrap_or(line).trim();
            return Err(format!(
                "{BULLET_W2}: build={build} crate=<unparsed> feature={brief}"
            ));
        };
        nodes.push(node);
    }
    let roots: Vec<usize> = nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| node.name == "hoh-width" && !node.starred)
        .map(|(index, _)| index)
        .collect();
    if roots.is_empty() {
        return Err(format!(
            "{BULLET_W2}: build={build} crate=hoh-width feature=<missing crate>"
        ));
    }
    let mut resolved = BTreeMap::new();
    let mut walked = BTreeSet::new();
    for root in roots {
        walk_expanded(
            &nodes,
            root,
            build,
            true,
            dev_only,
            &mut resolved,
            &mut walked,
        )?;
    }
    Ok(resolved
        .into_iter()
        .map(|(name, (_version, enabled))| (name, enabled))
        .collect())
}

fn cargo_tree(root: &Path, build: &str, edges: &str, all_features: bool) -> Result<String, String> {
    let host = host_triple()?;
    let manifest = root.join("Cargo.toml");
    let manifest = manifest.to_string_lossy().into_owned();
    let mut args = vec![
        "tree",
        "--offline",
        "--workspace",
        "--edges",
        edges,
        "--target",
        host.as_str(),
        "--prefix",
        "depth",
        "--format",
        "{p} {f}",
        "--manifest-path",
        manifest.as_str(),
    ];
    if root.join("Cargo.lock").is_file() {
        args.push("--locked");
    }
    if all_features {
        args.push("--all-features");
    }
    let output = cargo_success(root, None, &args).map_err(|err| format!("build={build} {err}"))?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn check_w2_build(
    root: &Path,
    build: &str,
    edges: &str,
    all_features: bool,
    pin: &BTreeMap<String, BTreeSet<String>>,
) -> Result<(), String> {
    let _ = require_crate(root, BULLET_W2)?;
    let dev_only = dev_only_names(root)?;
    let text = cargo_tree(root, build, edges, all_features)?;
    let actual = closure_of_tree(&text, build, &dev_only)?;
    feature_diff(build, &actual, pin)
}

fn closure_against_pin(
    root: &Path,
    all_features: bool,
    pin: &BTreeMap<String, BTreeSet<String>>,
) -> Result<(), String> {
    check_w2_build(root, "plant", "normal,build", all_features, pin)
}

/// Selection flags of the shipped invocation. Anything else (`--message-format`, `--offline`)
/// is not a selection flag. Names come from the ruling and from `cargo build --help`.
const REQUIRED_SELECTION: &[&str] = &["--workspace", "--release", "--locked"];
const FORBIDDEN_SELECTION: &[&str] = &[
    "--target",
    "--features",
    "--all-features",
    "-p",
    "--package",
    "--exclude",
    "-F",
    "--no-default-features",
];

fn selection_name(token: &str) -> &str {
    token.split('=').next().unwrap_or(token)
}

/// R-552 deviation, recorded for the lead (option A). Amendment 9 asks for words that are
/// exactly `cargo build --workspace --release --locked`. `scripts/product/release-exe.sh` is
/// outside this fix and also passes `--message-format=json-render-diagnostics`. This check
/// allows that one shipped word and no other extra word. Every other word, a second cargo
/// command, a quoted selection flag, `--config`, `-Z` and a `CARGO_*` assignment fail by name.
const W2_EXACT: &[&str] = &["cargo", "build", "--workspace", "--release", "--locked"];
const W2_DIAGNOSTIC: &str = "--message-format=json-render-diagnostics";

struct ShWord {
    text: String,
    quoted: bool,
}

struct ShCmd {
    words: Vec<ShWord>,
}

fn lex_shell(src: &str) -> Result<Vec<ShCmd>, String> {
    let mut i = 0usize;
    parse_shell_region(src.as_bytes(), &mut i, false)
}

fn parse_shell_region(b: &[u8], i: &mut usize, stop_paren: bool) -> Result<Vec<ShCmd>, String> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        Normal,
        Single,
        Double,
    }
    let mut mode = Mode::Normal;
    let mut finished = Vec::new();
    let mut cur = ShCmd { words: Vec::new() };
    let mut word = String::new();
    let mut quoted = false;
    let mut in_word = false;
    let finish_word =
        |word: &mut String, quoted: &mut bool, in_word: &mut bool, cur: &mut ShCmd| {
            if *in_word {
                cur.words.push(ShWord {
                    text: std::mem::take(word),
                    quoted: *quoted,
                });
                *quoted = false;
                *in_word = false;
            }
        };
    let finish_cmd = |cur: &mut ShCmd, finished: &mut Vec<ShCmd>| {
        if !cur.words.is_empty() {
            finished.push(std::mem::replace(cur, ShCmd { words: Vec::new() }));
        }
    };
    while *i < b.len() {
        let c = b[*i];
        match mode {
            Mode::Single => {
                if c == b'\'' {
                    mode = Mode::Normal;
                    *i += 1;
                } else {
                    word.push(c as char);
                    in_word = true;
                    quoted = true;
                    *i += 1;
                }
            }
            Mode::Double => {
                if c == b'\\' && *i + 1 < b.len() {
                    let n = b[*i + 1];
                    if matches!(n, b'"' | b'\\' | b'$' | b'`' | b'\n') {
                        if n != b'\n' {
                            word.push(n as char);
                            in_word = true;
                            quoted = true;
                        }
                        *i += 2;
                        continue;
                    }
                }
                if c == b'"' {
                    mode = Mode::Normal;
                    *i += 1;
                    continue;
                }
                if c == b'$' && *i + 1 < b.len() && b[*i + 1] == b'(' {
                    *i += 2;
                    let inner = parse_shell_region(b, i, true)?;
                    finished.extend(inner);
                    in_word = true;
                    quoted = true;
                    continue;
                }
                word.push(c as char);
                in_word = true;
                quoted = true;
                *i += 1;
            }
            Mode::Normal => {
                if stop_paren && c == b')' {
                    finish_word(&mut word, &mut quoted, &mut in_word, &mut cur);
                    finish_cmd(&mut cur, &mut finished);
                    *i += 1;
                    return Ok(finished);
                }
                if c == b'\\' && *i + 1 < b.len() && b[*i + 1] == b'\n' {
                    *i += 2;
                    continue;
                }
                if c == b'\\' && *i + 1 < b.len() {
                    word.push(b[*i + 1] as char);
                    in_word = true;
                    *i += 2;
                    continue;
                }
                if c == b'#' && !in_word {
                    while *i < b.len() && b[*i] != b'\n' {
                        *i += 1;
                    }
                    continue;
                }
                if c == b'\'' {
                    mode = Mode::Single;
                    in_word = true;
                    quoted = true;
                    *i += 1;
                    continue;
                }
                if c == b'"' {
                    mode = Mode::Double;
                    in_word = true;
                    quoted = true;
                    *i += 1;
                    continue;
                }
                if c == b'$' && *i + 1 < b.len() && b[*i + 1] == b'(' {
                    *i += 2;
                    let inner = parse_shell_region(b, i, true)?;
                    finished.extend(inner);
                    in_word = true;
                    quoted = true;
                    continue;
                }
                if c == b'\n' || c == b';' {
                    finish_word(&mut word, &mut quoted, &mut in_word, &mut cur);
                    finish_cmd(&mut cur, &mut finished);
                    *i += 1;
                    continue;
                }
                if c == b'|' || c == b'&' {
                    finish_word(&mut word, &mut quoted, &mut in_word, &mut cur);
                    finish_cmd(&mut cur, &mut finished);
                    if *i + 1 < b.len() && b[*i + 1] == c {
                        *i += 2;
                    } else {
                        *i += 1;
                    }
                    continue;
                }
                if c.is_ascii_whitespace() {
                    finish_word(&mut word, &mut quoted, &mut in_word, &mut cur);
                    *i += 1;
                    continue;
                }
                word.push(c as char);
                in_word = true;
                *i += 1;
            }
        }
    }
    if mode != Mode::Normal || stop_paren {
        return Err("W2 selection: unbalanced quote".into());
    }
    finish_word(&mut word, &mut quoted, &mut in_word, &mut cur);
    finish_cmd(&mut cur, &mut finished);
    Ok(finished)
}

fn is_env_assignment(word: &ShWord) -> bool {
    let Some((name, _)) = word.text.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {
            chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        }
        _ => false,
    }
}

fn command_after_assignments(cmd: &ShCmd) -> &[ShWord] {
    let skip = cmd
        .words
        .iter()
        .take_while(|w| is_env_assignment(w))
        .count();
    &cmd.words[skip..]
}

fn cargo_commands(cmds: &[ShCmd]) -> Vec<&ShCmd> {
    cmds.iter()
        .filter(|cmd| {
            command_after_assignments(cmd)
                .first()
                .is_some_and(|w| w.text == "cargo")
        })
        .collect()
}

fn judge_cargo_cmd(cmd: &ShCmd) -> Result<(), String> {
    for word in &cmd.words {
        if is_env_assignment(word) {
            let name = word.text.split('=').next().unwrap_or("");
            if name.starts_with("CARGO_") {
                return Err(format!("W2 selection: {name}"));
            }
        }
    }
    let words = command_after_assignments(cmd);
    if words.first().is_none_or(|w| w.text != "cargo") {
        return Err("W2 selection: cargo".into());
    }
    for word in words {
        if !word.quoted {
            continue;
        }
        let name = selection_name(&word.text);
        if name.starts_with('-')
            || REQUIRED_SELECTION.contains(&name)
            || FORBIDDEN_SELECTION.contains(&name)
        {
            return Err(format!("W2 selection: quoted {name}"));
        }
    }
    let mut kept: Vec<&str> = Vec::new();
    let mut lines = Vec::new();
    let mut diagnostic = 0u32;
    for word in words {
        let text = word.text.as_str();
        if text == W2_DIAGNOSTIC {
            diagnostic += 1;
            continue;
        }
        if W2_EXACT.contains(&text) {
            kept.push(text);
        } else {
            lines.push(format!("W2 selection: {}", selection_name(text)));
        }
    }
    if diagnostic > 1 {
        lines.push(format!("W2 selection: {W2_DIAGNOSTIC}"));
    }
    for flag in W2_EXACT {
        if !kept.contains(flag) {
            lines.push(format!("W2 selection: {flag}"));
        }
    }
    if kept != W2_EXACT && lines.is_empty() {
        lines.push("W2 selection: order".into());
    }
    if lines.is_empty() {
        Ok(())
    } else {
        Err(lines.join("\n"))
    }
}

fn shipped_invocation(text: &str) -> Result<String, String> {
    let extra = c4_word_hits(text);
    if !extra.is_empty() {
        return Err(extra.join("\n"));
    }
    let cmds = lex_shell(text)?;
    let cargo = cargo_commands(&cmds);
    if cargo.len() != 1 {
        return Err(format!("W2 selection: cargo build count {}", cargo.len()));
    }
    judge_cargo_cmd(cargo[0])?;
    let rendered = command_after_assignments(cargo[0])
        .iter()
        .map(|word| word.text.clone())
        .collect::<Vec<_>>()
        .join(" ");
    Ok(rendered)
}

fn judge_selection(invocation: &str) -> Result<(), String> {
    let cmds = lex_shell(invocation)?;
    let cargo = cargo_commands(&cmds);
    if cargo.len() != 1 {
        return Err(format!("W2 selection: cargo build count {}", cargo.len()));
    }
    judge_cargo_cmd(cargo[0])
}

fn other_target_manifest(cfg: &str) -> String {
    format!(
        "[package]\nname = \"other\"\nversion = \"0.0.0\"\nedition = \"2024\"\nlicense = \"MIT\"\npublish = false\n\n\
         [dependencies]\nhoh-width = {{ path = \"../hoh-width\" }}\n\n\
         [target.'{cfg}'.dependencies]\n\
         serde_json = {{ version = \"1.0.154\", default-features = false, features = [\"alloc\", \"unbounded_depth\"] }}\n\n\
         [lints]\nworkspace = true\n"
    )
}

fn check_w2_product(all_features: bool) -> Result<(), String> {
    let root = repo_root();
    require_crate(&root, BULLET_W2)?;
    let script = fs::read_to_string(root.join("scripts/product/release-exe.sh"))
        .map_err(|err| format!("W2 selection: {err}"))?;
    judge_selection(&shipped_invocation(&script)?)?;
    let mut errors = Vec::new();
    let run = |build: &str, edges: &str, pin: &[(&str, &[&str])], errors: &mut Vec<String>| {
        if let Err(err) = check_w2_build(&root, build, edges, all_features, &pin_map(pin)) {
            errors.push(err);
        }
    };
    if all_features {
        run(
            "dev-all-features",
            "normal,build,dev",
            PIN_DEV_ALL,
            &mut errors,
        );
        run(
            "shipped-all-features",
            "normal,build",
            PIN_SHIPPED_ALL,
            &mut errors,
        );
    } else {
        run("dev", "normal,build,dev", PIN_DEV, &mut errors);
        run("shipped", "normal,build", PIN_SHIPPED, &mut errors);
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

fn parse_dep_info(text: &str) -> (BTreeSet<String>, Vec<String>) {
    let mut logical = String::new();
    for line in text.lines() {
        if let Some(stripped) = line.strip_suffix('\\') {
            logical.push_str(stripped);
            logical.push(' ');
        } else {
            logical.push_str(line);
            logical.push('\n');
        }
    }
    let mut files = BTreeSet::new();
    let mut envs = Vec::new();
    for line in logical.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("# env-dep:") {
            let name = rest.split('=').next().unwrap_or(rest).trim();
            if !name.is_empty() {
                envs.push(name.to_owned());
            }
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((left, right)) = trimmed.split_once(':') else {
            continue;
        };
        if left.contains('#') {
            continue;
        }
        for dep in right.split_whitespace() {
            files.insert(dep.to_owned());
        }
    }
    (files, envs)
}

fn judge_files(got: &BTreeSet<String>, allowed: &BTreeSet<String>) -> Result<(), String> {
    let mut lines = Vec::new();
    for path in got.difference(allowed) {
        lines.push(format!("{BULLET_W3_FILES}: {path}"));
    }
    for path in allowed.difference(got) {
        lines.push(format!("{BULLET_W3_FILES}: missing {path}"));
    }
    if lines.is_empty() {
        Ok(())
    } else {
        Err(lines.join("\n"))
    }
}

fn judge_envs(envs: &[String]) -> Result<(), String> {
    if envs.is_empty() {
        Ok(())
    } else {
        let names = envs.join(",");
        Err(format!("{BULLET_W3_ENV}: {names}"))
    }
}

fn walk_rs(dir: &Path, out: &mut BTreeSet<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|err| err.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        if path.is_dir() {
            walk_rs(&path, out)?;
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.insert(path.canonicalize().map_err(|err| err.to_string())?);
        }
    }
    Ok(())
}

fn allowed_inputs(root: &Path) -> Result<BTreeSet<String>, String> {
    let mut paths = BTreeSet::new();
    walk_rs(&root.join("crates/hoh-width/src"), &mut paths)?;
    for name in TABLES {
        let path = root
            .join("tests/fixtures/terminal-width/ubuntu-26.04-x86_64")
            .join(name);
        paths.insert(
            path.canonicalize()
                .map_err(|err| format!("{BULLET_W3_FILES}: table {name}: {err}"))?,
        );
    }
    Ok(paths
        .into_iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect())
}

fn find_dep_info(target: &Path, profile: &str) -> Result<PathBuf, String> {
    let deps = target.join(profile).join("deps");
    let mut found = Vec::new();
    let entries = fs::read_dir(&deps).map_err(|err| format!("{BULLET_W3_FILES}: deps: {err}"))?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("hoh_width-") && name.ends_with(".d") {
            found.push(entry.path());
        }
    }
    if found.len() != 1 {
        return Err(format!(
            "{BULLET_W3_FILES}: dep-info count {} in {profile}",
            found.len()
        ));
    }
    Ok(found.remove(0))
}

struct W3Verdict {
    files: Result<(), String>,
    env: Result<(), String>,
    /// R-506. The set actually entered, mapped so `dev` is `test`.
    jobs: Result<(), String>,
}

fn w3_incomplete(files: String, env: String) -> W3Verdict {
    W3Verdict {
        files: Err(files),
        env: Err(env),
        jobs: Err("W3 jobs: missing lib,test,release".into()),
    }
}

fn judge_w3_jobs(ran: &[&str]) -> Result<(), String> {
    let mut got = BTreeSet::new();
    for label in ran {
        got.insert(if *label == "dev" { "test" } else { *label });
    }
    let need = ["lib", "test", "release"];
    let missing: Vec<&str> = need.iter().copied().filter(|n| !got.contains(n)).collect();
    let extra: Vec<&str> = got.iter().copied().filter(|n| !need.contains(n)).collect();
    if missing.is_empty() && extra.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "W3 jobs: missing {} extra {}",
            missing.join(","),
            extra.join(",")
        ))
    }
}

fn compute_w3(root: &Path) -> W3Verdict {
    let missing_files = require_crate(root, BULLET_W3_FILES).err();
    let missing_env = require_crate(root, BULLET_W3_ENV).err();
    if missing_files.is_some() || missing_env.is_some() {
        return w3_incomplete(
            missing_files
                .unwrap_or_else(|| format!("{BULLET_W3_FILES}: crates/hoh-width does not exist")),
            missing_env
                .unwrap_or_else(|| format!("{BULLET_W3_ENV}: crates/hoh-width does not exist")),
        );
    }
    let scratch = match scratch_dir() {
        Ok(scratch) => scratch,
        Err(err) => {
            return w3_incomplete(
                format!("{BULLET_W3_FILES}: {err}"),
                format!("{BULLET_W3_ENV}: {err}"),
            );
        }
    };
    let allowed = match allowed_inputs(root) {
        Ok(allowed) => allowed,
        Err(err) => {
            return w3_incomplete(err.clone(), err);
        }
    };
    let mut ran: Vec<&str> = Vec::new();
    let jobs = [
        (
            "lib",
            "debug",
            vec!["build", "-p", "hoh-width", "--lib", "--offline", "--locked"],
        ),
        (
            "dev",
            "debug",
            vec![
                "test",
                "-p",
                "hoh-width",
                "--lib",
                "--no-run",
                "--offline",
                "--locked",
            ],
        ),
        (
            "release",
            "release",
            vec![
                "build",
                "-p",
                "hoh-width",
                "--lib",
                "--release",
                "--offline",
                "--locked",
            ],
        ),
    ];
    let mut file_errs = Vec::new();
    let mut env_errs = Vec::new();
    for (label, profile, args) in jobs {
        ran.push(label);
        let target = scratch.path.join(label);
        let arg_refs: Vec<&str> = args.clone();
        if let Err(err) = cargo_success(root, Some(&target), &arg_refs) {
            file_errs.push(format!("{BULLET_W3_FILES}: {label}: {err}"));
            env_errs.push(format!("{BULLET_W3_ENV}: {label}: {err}"));
            continue;
        }
        let dep = match find_dep_info(&target, profile) {
            Ok(dep) => dep,
            Err(err) => {
                file_errs.push(err);
                continue;
            }
        };
        let text = match fs::read_to_string(&dep) {
            Ok(text) => text,
            Err(err) => {
                file_errs.push(format!("{BULLET_W3_FILES}: {err}"));
                continue;
            }
        };
        let (files, envs) = parse_dep_info(&text);
        let mut canonical = BTreeSet::new();
        for file in files {
            let path = PathBuf::from(&file);
            let absolute = if path.is_absolute() {
                path
            } else {
                root.join(path)
            };
            match absolute.canonicalize() {
                Ok(path) => {
                    canonical.insert(path.to_string_lossy().into_owned());
                }
                Err(_) => {
                    canonical.insert(file);
                }
            }
        }
        if let Err(err) = judge_files(&canonical, &allowed) {
            file_errs.push(format!("{label}: {err}"));
        }
        if let Err(err) = judge_envs(&envs) {
            env_errs.push(format!("{label}: {err}"));
        }
    }
    W3Verdict {
        files: if file_errs.is_empty() {
            Ok(())
        } else {
            Err(file_errs.join("\n"))
        },
        env: if env_errs.is_empty() {
            Ok(())
        } else {
            Err(env_errs.join("\n"))
        },
        jobs: judge_w3_jobs(&ran),
    }
}

fn w3_product() -> Arc<W3Verdict> {
    static CELL: OnceLock<Arc<W3Verdict>> = OnceLock::new();
    Arc::clone(CELL.get_or_init(|| Arc::new(compute_w3(&repo_root()))))
}

const W4_FORMAT_VERSION: u64 = 61;
const W4_BOOTSTRAP: &str = "hoh_width";

/// Trait impls the surface allows. `StructuralPartialEq` is the compiler marker rustc emits
/// beside `derive(PartialEq)` / `Eq`. `TrivialClone` is the `#[doc(hidden)]` marker rustc emits
/// beside `derive(Clone)` (Amendment 10 C7 reads `--document-hidden-items`). Neither is a
/// behaviour impl and neither is `is_synthetic`.
const W4_TRAIT_ALLOW: &[&str] = &[
    "Debug",
    "Clone",
    "Copy",
    "PartialEq",
    "Eq",
    "PartialOrd",
    "Ord",
    "Hash",
    "Default",
    "Display",
    "Error",
    "Serialize",
    "Deserialize",
    "StructuralPartialEq",
    "TrivialClone",
];

const W4_TYPE_ALLOW: &[&str] = &["Result", "Option", "Vec", "String", "BTreeMap", "BTreeSet"];

fn id_key(id: &Value) -> Option<String> {
    match id {
        Value::Number(number) => Some(number.to_string()),
        Value::String(text) => Some(text.clone()),
        _ => None,
    }
}

fn item_name(item: &Value) -> String {
    item.get("name")
        .and_then(Value::as_str)
        .unwrap_or("?")
        .to_owned()
}

fn is_public_item(item: &Value) -> bool {
    item.get("visibility").and_then(Value::as_str) == Some("public")
}

fn index_of(doc: &Value) -> Result<&serde_json::Map<String, Value>, String> {
    doc.get("index")
        .and_then(Value::as_object)
        .ok_or_else(|| "W4 rustdoc-json: index missing".to_owned())
}

fn is_local_id(index: &serde_json::Map<String, Value>, id: &Value) -> bool {
    let Some(key) = id_key(id) else {
        return false;
    };
    index
        .get(&key)
        .and_then(|item| item.get("crate_id"))
        .and_then(Value::as_u64)
        == Some(0)
}

fn last_segment(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path)
}

fn trait_paths(value: &Value) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(value: &Value, out: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                if let Some(Value::String(path)) = map.get("path") {
                    out.push(path.clone());
                }
                for child in map.values() {
                    walk(child, out);
                }
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, out);
                }
            }
            _ => {}
        }
    }
    walk(value, &mut out);
    out
}

fn closure_trait(paths: &[String]) -> bool {
    paths
        .iter()
        .any(|path| matches!(last_segment(path), "Fn" | "FnMut" | "FnOnce"))
}

fn serializer_only(type_kind: &Value) -> bool {
    let Some(bounds) = type_kind.get("bounds").and_then(Value::as_array) else {
        return false;
    };
    if bounds.is_empty() {
        return false;
    }
    bounds.iter().all(|bound| {
        let path = bound
            .pointer("/trait_bound/trait/path")
            .and_then(Value::as_str)
            .unwrap_or("");
        matches!(last_segment(path), "Serializer" | "Deserializer")
    })
}

/// `S: Serializer` / `D: Deserializer` on the parameter, or the same bound written
/// as a where-predicate. A bare `__S` / `__D` name is not enough (R-504): that
/// shape is accepted only on an `#[automatically_derived]` serde impl.
fn where_serde_only(generics: &Value, name: &str) -> bool {
    let Some(preds) = generics.get("where_predicates").and_then(Value::as_array) else {
        return false;
    };
    let mut saw = false;
    for pred in preds {
        let Some(bound) = pred.get("bound_predicate") else {
            continue;
        };
        let ty_name = bound
            .pointer("/type/generic")
            .and_then(Value::as_str)
            .unwrap_or("");
        if ty_name != name {
            continue;
        }
        saw = true;
        let Some(bounds) = bound.get("bounds").and_then(Value::as_array) else {
            return false;
        };
        if bounds.is_empty() {
            return false;
        }
        for one in bounds {
            let path = one
                .pointer("/trait_bound/trait/path")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !matches!(last_segment(path), "Serializer" | "Deserializer") {
                return false;
            }
        }
    }
    saw
}

fn serde_param_ok(name: &str, type_kind: &Value, generics: &Value, derived: bool) -> bool {
    if serializer_only(type_kind) || where_serde_only(generics, name) {
        return true;
    }
    if !derived {
        return false;
    }
    let empty = type_kind
        .get("bounds")
        .and_then(Value::as_array)
        .is_some_and(|bounds| bounds.is_empty());
    empty && matches!(name, "__S" | "__D")
}

/// Rustdoc JSON stores the trait's last segment in `trait.path` (`Serialize`). The full
/// path lives in `paths[id]` (`serde_core::ser::Serialize`). Accept that resolved crate,
/// and the four full strings in case a dump spells them out.
fn serde_trait_allowed(doc: &Value, trait_obj: &Value) -> bool {
    let path = trait_obj.get("path").and_then(Value::as_str).unwrap_or("");
    if matches!(
        path,
        "serde::ser::Serialize"
            | "serde::de::Deserialize"
            | "serde::Serialize"
            | "serde::Deserialize"
    ) {
        return true;
    }
    let Some(id) = trait_obj.get("id").and_then(id_key) else {
        return false;
    };
    let Some(entry) = doc
        .get("paths")
        .and_then(Value::as_object)
        .and_then(|paths| paths.get(&id))
    else {
        return false;
    };
    let segs: Vec<&str> = entry
        .get("path")
        .and_then(Value::as_array)
        .map(|parts| parts.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let Some(last) = segs.last().copied() else {
        return false;
    };
    if !matches!(last, "Serialize" | "Deserialize") {
        return false;
    }
    let crate_name = entry
        .get("crate_id")
        .and_then(Value::as_u64)
        .and_then(|cid| {
            doc.get("external_crates")
                .and_then(Value::as_object)
                .and_then(|crates| crates.get(&cid.to_string()))
                .and_then(|one| one.get("name"))
                .and_then(Value::as_str)
        });
    matches!(crate_name, Some("serde" | "serde_core"))
}

fn item_derived(item: &Value) -> bool {
    let Some(attrs) = item.get("attrs").and_then(Value::as_array) else {
        return false;
    };
    attrs.iter().any(|attr| {
        attr.as_str()
            .is_some_and(|text| text.contains("automatically_derived"))
            || attr.to_string().contains("automatically_derived")
    })
}

fn blanket_or_synthetic(body: &Value) -> bool {
    if body.get("is_synthetic") == Some(&Value::Bool(true)) {
        return true;
    }
    match body.get("blanket_impl") {
        None | Some(Value::Null) => false,
        Some(_) => true,
    }
}

fn type_path_of(value: &Value) -> String {
    if let Some(path) = value.pointer("/resolved_path/path").and_then(Value::as_str) {
        return path.to_owned();
    }
    if let Some(path) = value.get("path").and_then(Value::as_str) {
        return path.to_owned();
    }
    "?".to_owned()
}

fn walk_type(
    ty: &Value,
    item: &str,
    unknown: bool,
    index: &serde_json::Map<String, Value>,
    lines: &mut BTreeSet<String>,
) {
    let Some(obj) = ty.as_object() else {
        return;
    };
    let mut keys = obj.iter();
    let Some((kind, body)) = keys.next() else {
        return;
    };
    if keys.next().is_some() {
        return;
    }
    match kind.as_str() {
        "primitive" => {}
        "generic" => {
            let name = body.as_str().unwrap_or("");
            if unknown && name != "Self" {
                lines.insert(format!("W4 unknown-type: item={item} type={name}"));
            }
        }
        "borrowed_ref" | "array" => {
            if let Some(inner) = body.get("type") {
                walk_type(inner, item, unknown, index, lines);
            }
        }
        "slice" => walk_type(body, item, unknown, index, lines),
        "tuple" => {
            if let Some(elements) = body.as_array() {
                for element in elements {
                    walk_type(element, item, unknown, index, lines);
                }
            }
        }
        "resolved_path" => {
            let path = body.get("path").and_then(Value::as_str).unwrap_or("");
            let local = body.get("id").is_some_and(|id| is_local_id(index, id));
            // Amendment 10 R-603. alloc::sync::Arc is allowed only on Measure::UnsafeCases.
            let arc = path == "alloc::sync::Arc" && arc_is_measure_unsafe_cases(item);
            if unknown && !arc && !W4_TYPE_ALLOW.contains(&last_segment(path)) && !local {
                lines.insert(format!("W4 unknown-type: item={item} type={path}"));
            }
            if let Some(args) = body.get("args") {
                walk_generic_args(args, item, unknown, index, lines);
            }
        }
        "impl_trait" | "dyn_trait" => {
            let bullet = if closure_trait(&trait_paths(body)) {
                "closure"
            } else if kind == "impl_trait" {
                "impl-trait"
            } else {
                "dyn-trait"
            };
            lines.insert(format!("W4 {bullet}: item={item}"));
        }
        "function_pointer" => {
            lines.insert(format!("W4 fn-pointer: item={item}"));
        }
        other => {
            if unknown {
                lines.insert(format!("W4 unknown-type: item={item} type={other}"));
            }
        }
    }
}

fn walk_generic_args(
    args: &Value,
    item: &str,
    unknown: bool,
    index: &serde_json::Map<String, Value>,
    lines: &mut BTreeSet<String>,
) {
    if let Some(list) = args
        .pointer("/angle_bracketed/args")
        .and_then(Value::as_array)
    {
        for arg in list {
            if let Some(ty) = arg.get("type") {
                walk_type(ty, item, unknown, index, lines);
            }
        }
    }
    if let Some(inputs) = args
        .pointer("/parenthesized/inputs")
        .and_then(Value::as_array)
    {
        for ty in inputs {
            walk_type(ty, item, unknown, index, lines);
        }
    }
    if let Some(output) = args.pointer("/parenthesized/output")
        && !output.is_null()
    {
        walk_type(output, item, unknown, index, lines);
    }
}

fn walk_signature(
    sig: &Value,
    item: &str,
    unknown: bool,
    index: &serde_json::Map<String, Value>,
    lines: &mut BTreeSet<String>,
) {
    if let Some(inputs) = sig.get("inputs").and_then(Value::as_array) {
        for input in inputs {
            let Some(pair) = input.as_array() else {
                continue;
            };
            if let Some(ty) = pair.get(1) {
                walk_type(ty, item, unknown, index, lines);
            }
        }
    }
    if let Some(output) = sig.get("output")
        && !output.is_null()
    {
        walk_type(output, item, unknown, index, lines);
    }
}

fn judge_generics(
    generics: &Value,
    item: &str,
    allow_serde: bool,
    derived: bool,
    lines: &mut BTreeSet<String>,
) {
    let Some(params) = generics.get("params").and_then(Value::as_array) else {
        return;
    };
    for param in params {
        let Some(kind) = param.get("kind").and_then(Value::as_object) else {
            continue;
        };
        if kind.contains_key("lifetime") {
            continue;
        }
        if kind.contains_key("const") {
            lines.insert(format!("W4 generic: item={item}"));
            continue;
        }
        let Some(type_kind) = kind.get("type") else {
            lines.insert(format!("W4 generic: item={item}"));
            continue;
        };
        if type_kind.get("is_synthetic") == Some(&Value::Bool(true)) {
            continue;
        }
        let param_name = param.get("name").and_then(Value::as_str).unwrap_or("");
        if allow_serde && serde_param_ok(param_name, type_kind, generics, derived) {
            continue;
        }
        lines.insert(format!("W4 generic: item={item}"));
    }
}

fn judge_function(
    item: &Value,
    body: &Value,
    unknown: bool,
    allow_serde: bool,
    derived: bool,
    index: &serde_json::Map<String, Value>,
    lines: &mut BTreeSet<String>,
) {
    let name = item_name(item);
    if let Some(generics) = body.get("generics") {
        judge_generics(generics, &name, allow_serde, derived, lines);
    }
    if let Some(sig) = body.get("sig") {
        walk_signature(sig, &name, unknown, index, lines);
    }
}

/// Fields, variants, aliases, consts and statics. Skips generics, bounds and
/// where-predicates so a `Debug` bound is not an unknown type. Type parameters
/// that appear in a type position are still walked.
fn json_contains_id(value: &Value, key: &str) -> bool {
    match value {
        Value::Array(items) => items.iter().any(|item| json_contains_id(item, key)),
        Value::Object(map) => map.values().any(|child| json_contains_id(child, key)),
        Value::Number(number) => number.to_string() == key,
        Value::String(text) => text == key,
        _ => false,
    }
}

fn find_parent_key(index: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    for (parent_key, item) in index {
        if parent_key == key || item.get("crate_id").and_then(Value::as_u64) != Some(0) {
            continue;
        }
        let Some(inner) = item.get("inner") else {
            continue;
        };
        let kind = inner
            .as_object()
            .and_then(|map| map.keys().next().map(String::as_str));
        if !matches!(kind, Some("enum" | "struct" | "union" | "variant")) {
            continue;
        }
        if json_contains_id(inner, key) {
            return Some(parent_key.clone());
        }
    }
    None
}

/// Tuple fields are named `0` in rustdoc. Walk up to the enum or struct that owns them
/// so a fn-pointer variant is reported as that type, not as `item=0`.
fn rooted_item_label(index: &serde_json::Map<String, Value>, key: &str, name: &str) -> String {
    let mut label = name.to_owned();
    let mut current = key.to_owned();
    for _ in 0..8 {
        let Some(parent_key) = find_parent_key(index, &current) else {
            break;
        };
        let parent_name = index
            .get(&parent_key)
            .map(item_name)
            .unwrap_or_else(|| "?".to_owned());
        if !parent_name.is_empty() && parent_name != "?" && parent_name != label {
            if label.is_empty() || label.chars().all(|ch| ch.is_ascii_digit()) {
                label = parent_name;
            } else {
                label = format!("{parent_name}.{label}");
            }
        }
        current = parent_key;
    }
    label
}

fn walk_owned_types(
    body: &Value,
    item: &str,
    index: &serde_json::Map<String, Value>,
    lines: &mut BTreeSet<String>,
) {
    fn walk(
        value: &Value,
        item: &str,
        index: &serde_json::Map<String, Value>,
        lines: &mut BTreeSet<String>,
    ) {
        match value {
            Value::Array(items) => {
                for one in items {
                    if let Some(key) = id_key(one)
                        && let Some(resolved) = index.get(&key)
                    {
                        let name = item_name(resolved);
                        let label = if name.is_empty() || name == "?" {
                            item.to_owned()
                        } else {
                            format!("{item}.{name}")
                        };
                        if let Some(inner) = resolved.get("inner").and_then(Value::as_object)
                            && let Some((_, body)) = inner.iter().next()
                        {
                            walk(body, &label, index, lines);
                        }
                        continue;
                    }
                    walk(one, item, index, lines);
                }
            }
            Value::Object(map) => {
                if map.len() == 1
                    && map.keys().next().is_some_and(|key| {
                        matches!(
                            key.as_str(),
                            "primitive"
                                | "generic"
                                | "borrowed_ref"
                                | "array"
                                | "slice"
                                | "tuple"
                                | "resolved_path"
                                | "impl_trait"
                                | "dyn_trait"
                                | "function_pointer"
                                | "qualified_path"
                                | "raw_pointer"
                                | "pat"
                                | "infer"
                        )
                    })
                {
                    walk_type(value, item, true, index, lines);
                    return;
                }
                for (key, child) in map {
                    if matches!(
                        key.as_str(),
                        "span"
                            | "id"
                            | "crate_id"
                            | "source"
                            | "docs"
                            | "attrs"
                            | "impls"
                            | "generics"
                            | "bounds"
                            | "where_predicates"
                            | "trait"
                            | "provided_trait_methods"
                    ) {
                        continue;
                    }
                    if key == "type" || key == "output" {
                        walk_type(child, item, true, index, lines);
                    } else {
                        walk(child, item, index, lines);
                    }
                }
            }
            _ => {}
        }
    }
    walk(body, item, index, lines);
}

fn judge_format_version(doc: &Value) -> Result<(), String> {
    match doc.get("format_version").and_then(Value::as_u64) {
        Some(W4_FORMAT_VERSION) => Ok(()),
        Some(other) => Err(format!(
            "W4 format_version: expected {W4_FORMAT_VERSION} got {other}"
        )),
        None => Err(format!(
            "W4 format_version: expected {W4_FORMAT_VERSION} got missing"
        )),
    }
}

/// Amendment 10 C7. A where-predicate that is not a lifetime form fails closed.
fn judge_where_predicates(preds: Option<&Value>, item: &str) -> Vec<String> {
    let Some(preds) = preds else {
        return vec![format!("rule=C7 item=impl-form where={item}")];
    };
    let Some(list) = preds.as_array() else {
        return vec![format!("rule=C7 item=impl-form where={item}")];
    };
    let mut lines = Vec::new();
    for pred in list {
        let Some(obj) = pred.as_object() else {
            lines.push(format!("rule=C7 item=impl-form where={item}"));
            continue;
        };
        let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        keys.sort_unstable();
        match keys.as_slice() {
            ["lifetime_predicate"] | ["region_predicate"] => {}
            ["bound_predicate"] | ["eq_predicate"] => {
                lines.push(format!("W4 generic: item={item}"));
            }
            _ => lines.push(format!("rule=C7 item=impl-form where={item}")),
        }
    }
    lines
}

fn judge_w4_doc(doc: &Value, private_items: bool) -> Result<(), String> {
    judge_format_version(doc)?;
    if private_items && doc.get("includes_private") != Some(&Value::Bool(true)) {
        return Err("W4 private-static: document-private-items".to_owned());
    }
    let index = index_of(doc)?;
    // method id -> (serde Serialize/Deserialize, automatically_derived)
    let mut method_meta: BTreeMap<String, (bool, bool)> = BTreeMap::new();
    let mut lines = BTreeSet::new();
    for item in index.values() {
        if item.get("crate_id").and_then(Value::as_u64) != Some(0) {
            continue;
        }
        let Some(inner) = item.get("inner").and_then(Value::as_object) else {
            continue;
        };
        let Some((kind, body)) = inner.iter().next() else {
            continue;
        };
        if kind != "impl" {
            continue;
        }
        if blanket_or_synthetic(body) {
            continue;
        }
        let Some(path) = body.pointer("/trait/path").and_then(Value::as_str) else {
            continue;
        };
        if !W4_TRAIT_ALLOW.contains(&last_segment(path)) {
            continue;
        }
        let derived = item_derived(item);
        let allow_serde = body
            .get("trait")
            .is_some_and(|trait_obj| serde_trait_allowed(doc, trait_obj));
        if let Some(items) = body.get("items").and_then(Value::as_array) {
            for id in items {
                if let Some(key) = id_key(id) {
                    method_meta.insert(key, (allow_serde, derived));
                }
            }
        }
    }
    for (key, item) in index {
        if item.get("crate_id").and_then(Value::as_u64) != Some(0) {
            continue;
        }
        let Some(inner) = item.get("inner").and_then(Value::as_object) else {
            continue;
        };
        let Some((kind, body)) = inner.iter().next() else {
            continue;
        };
        let name = item_name(item);
        match kind.as_str() {
            "trait" if is_public_item(item) => {
                lines.insert(format!("W4 public-trait: item={name}"));
            }
            "macro" if is_public_item(item) => {
                lines.insert(format!("W4 public-macro: item={name}"));
            }
            "static" => {
                if is_public_item(item) {
                    lines.insert(format!("W4 public-static: item={name}"));
                }
                if private_items || !is_public_item(item) {
                    lines.insert(format!("W4 private-static: item={name}"));
                }
                walk_owned_types(body, &name, index, &mut lines);
            }
            "impl" => {
                // Amendment 10 C7. Blanket and synthetic impls stay out. Every other impl
                // is judged: generics, where-predicates and trait arguments. Only an
                // automatically derived serde Serialize/Deserialize impl skips that walk.
                if blanket_or_synthetic(body) {
                    continue;
                }
                let generics = body.get("generics");
                for line in judge_where_predicates(
                    generics.and_then(|one| one.get("where_predicates")),
                    &name,
                ) {
                    lines.insert(line);
                }
                let Some(path) = body.pointer("/trait/path").and_then(Value::as_str) else {
                    if let Some(generics) = generics {
                        judge_generics(generics, &name, false, false, &mut lines);
                    } else {
                        lines.insert(format!("rule=C7 item=impl-form name={name}"));
                    }
                    continue;
                };
                let segment = last_segment(path);
                if !W4_TRAIT_ALLOW.contains(&segment) {
                    let for_path = type_path_of(body.get("for").unwrap_or(&Value::Null));
                    lines.insert(format!("W4 trait-impl: item={path} for {for_path}"));
                }
                let derived = item_derived(item);
                let trait_obj = body.get("trait");
                let allow_serde = trait_obj.is_some_and(|obj| serde_trait_allowed(doc, obj));
                if derived && allow_serde && matches!(segment, "Serialize" | "Deserialize") {
                    continue;
                }
                if let Some(generics) = generics {
                    judge_generics(generics, &name, allow_serde && derived, derived, &mut lines);
                } else {
                    lines.insert(format!("rule=C7 item=impl-form name={name}"));
                }
                if let Some(args) = trait_obj.and_then(|obj| obj.get("args")) {
                    walk_generic_args(args, &name, true, index, &mut lines);
                }
            }
            "function" => {
                let public = is_public_item(item);
                let trait_method = method_meta.contains_key(key);
                if !public && !trait_method {
                    continue;
                }
                let allow_serde = method_meta.get(key).is_some_and(|(flag, _)| *flag);
                let derived =
                    method_meta.get(key).is_some_and(|(_, flag)| *flag) || item_derived(item);
                judge_function(item, body, public, allow_serde, derived, index, &mut lines);
            }
            "struct" | "union" | "enum" | "type_alias" if is_public_item(item) => {
                if let Some(generics) = body.get("generics") {
                    judge_generics(generics, &name, false, false, &mut lines);
                }
                walk_owned_types(body, &name, index, &mut lines);
            }
            "struct_field" | "variant" => {
                let label = rooted_item_label(index, key, &name);
                walk_owned_types(body, &label, index, &mut lines);
            }
            "struct" | "union" | "enum" | "type_alias" | "constant" | "assoc_type"
            | "assoc_const" => {
                walk_owned_types(body, &name, index, &mut lines);
            }
            _ => {}
        }
    }
    if lines.is_empty() {
        Ok(())
    } else {
        Err(lines.into_iter().collect::<Vec<_>>().join("\n"))
    }
}

fn rustdoc_json(root: &Path, target: &Path, private: bool) -> Result<Value, String> {
    let manifest_path = root.join("Cargo.toml");
    let manifest = manifest_path.to_string_lossy().into_owned();
    let mut args = vec![
        "rustdoc",
        "--offline",
        "-p",
        "hoh-width",
        "--lib",
        "--manifest-path",
        manifest.as_str(),
    ];
    if root.join("Cargo.lock").is_file() {
        args.push("--locked");
    }
    args.push("--");
    args.extend(rustdoc_unstable_args(private));
    let mut cmd = Command::new("cargo");
    cmd.args(args)
        .current_dir(root)
        .stdin(Stdio::null())
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_BUILD_RUSTFLAGS")
        .env_remove("CLIPPY_ARGS")
        .env_remove("CLIPPY_CONF_DIR")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
        .env_remove("RUSTC_BOOTSTRAP")
        .env("RUSTC_BOOTSTRAP", W4_BOOTSTRAP)
        .env("CARGO_TARGET_DIR", target);
    let output = cmd
        .output()
        .map_err(|err| format!("{BULLET_W4}: cargo spawn: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "{BULLET_W4}: cargo exit {}: {}",
            output.status,
            scrub(&output.stderr)
        ));
    }
    let path = target.join("doc").join("hoh_width.json");
    let text = fs::read_to_string(&path).map_err(|err| format!("{BULLET_W4}: {err}"))?;
    serde_json::from_str(&text).map_err(|err| format!("{BULLET_W4}: json: {err}"))
}

fn load_rustdoc_pair(root: &Path) -> Result<(Value, Value), String> {
    let scratch = scratch_dir()?;
    let target = scratch.path.join("rustdoc");
    let public = rustdoc_json(root, &target, false)?;
    let private = rustdoc_json(root, &target, true)?;
    Ok((public, private))
}

/// One public and one private rustdoc of the real crate. Plants keep their own pair.
fn rustdoc_pair(root: &Path) -> Result<(Value, Value), String> {
    if root == repo_root() {
        static CELL: OnceLock<Arc<Result<(Value, Value), String>>> = OnceLock::new();
        let cached = CELL.get_or_init(|| Arc::new(load_rustdoc_pair(root)));
        return match cached.as_ref() {
            Ok(pair) => Ok(pair.clone()),
            Err(err) => Err(err.clone()),
        };
    }
    load_rustdoc_pair(root)
}

fn check_w4(root: &Path) -> Result<(), String> {
    require_crate(root, BULLET_W4)?;
    let (public, private) = rustdoc_pair(root)?;
    judge_w4_doc(&public, false)?;
    judge_w4_doc(&private, true)
}

fn plant_w4(source: &str) -> Result<Scratch, String> {
    let scratch = scratch_dir()?;
    fs::write(
        scratch.path.join("Cargo.toml"),
        workspace_toml("\"crates/hoh-width\""),
    )
    .map_err(|err| err.to_string())?;
    let manifest = "[package]\n\
         name = \"hoh-width\"\n\
         version = \"0.0.0\"\n\
         edition = \"2024\"\n\
         license = \"MIT\"\n\
         publish = false\n\
         \n\
         [lib]\n\
         name = \"hoh_width\"\n\
         path = \"src/lib.rs\"\n\
         \n\
         [lints]\n\
         workspace = true\n";
    let lib = format!("#![no_std]\n{source}");
    write_width_crate(&scratch.path, manifest, &lib)?;
    Ok(scratch)
}

fn check_w4_plant(bullet: &str, source: &str) -> Result<(), String> {
    let scratch = plant_w4(source)?;
    match check_w4(&scratch.path) {
        Ok(()) => Err(format!("W4 {bullet}: accepted")),
        Err(err) => Err(err),
    }
}

fn walk_closure(meta: &Value, root_name: &str) -> Result<BTreeSet<String>, String> {
    let packages = meta["packages"]
        .as_array()
        .ok_or("metadata has no packages")?;
    let mut names = BTreeMap::new();
    for package in packages {
        if let (Some(id), Some(name)) = (package["id"].as_str(), package["name"].as_str()) {
            names.insert(id.to_owned(), name.to_owned());
        }
    }
    let nodes = meta["resolve"]["nodes"]
        .as_array()
        .ok_or("metadata has no resolve")?;
    let mut by_id = BTreeMap::new();
    for node in nodes {
        if let Some(id) = node["id"].as_str() {
            by_id.insert(id.to_owned(), node);
        }
    }
    let roots: Vec<_> = names
        .iter()
        .filter(|(_, name)| name.as_str() == root_name)
        .map(|(id, _)| id.clone())
        .collect();
    if roots.len() != 1 {
        return Err(format!("crate={root_name} count {}", roots.len()));
    }
    let mut stack = vec![roots[0].clone()];
    let mut seen_ids = BTreeSet::new();
    let mut seen_names = BTreeSet::new();
    while let Some(id) = stack.pop() {
        if !seen_ids.insert(id.clone()) {
            continue;
        }
        let Some(node) = by_id.get(&id) else {
            continue;
        };
        if let Some(name) = names.get(&id) {
            seen_names.insert(name.clone());
        }
        let deps = node["deps"].as_array().cloned().unwrap_or_default();
        for dep in deps {
            if let Some(pkg) = dep["pkg"].as_str() {
                stack.push(pkg.to_owned());
            }
        }
    }
    seen_names.remove(root_name);
    Ok(seen_names)
}

fn workspace_member_names(meta: &Value) -> Result<BTreeSet<String>, String> {
    let packages = meta["packages"]
        .as_array()
        .ok_or("metadata has no packages")?;
    let mut by_id = BTreeMap::new();
    for package in packages {
        if let (Some(id), Some(name)) = (package["id"].as_str(), package["name"].as_str()) {
            by_id.insert(id.to_owned(), name.to_owned());
        }
    }
    let mut names = BTreeSet::new();
    let members = meta["workspace_members"]
        .as_array()
        .ok_or("metadata has no workspace_members")?;
    for member in members {
        let Some(id) = member.as_str() else {
            continue;
        };
        if let Some(name) = by_id.get(id) {
            names.insert(name.clone());
        }
    }
    Ok(names)
}

fn check_w5(root: &Path) -> Result<(), String> {
    if let Err(err) = require_crate(root, BULLET_W5_ORACLE) {
        return Err(format!(
            "{err}\n{BULLET_W5_WIDTH}: crates/hoh-width does not exist"
        ));
    }
    // Before metadata: a [patch] that changes the lock must still name the crate
    // when `cargo metadata --locked` refuses to rewrite Cargo.lock.
    check_w5_patch(root)?;
    let meta = metadata(root, &["--all-features"])?;
    let oracle = walk_closure(&meta, "hoh-width-oracle")
        .map_err(|err| format!("{BULLET_W5_ORACLE}: {err}"))?;
    for name in [
        "hoh-width",
        "hoh-client",
        "hoh-app",
        "hoh-core",
        "hoh-agents",
    ] {
        if oracle.contains(name) {
            return Err(format!("{BULLET_W5_ORACLE}: crate={name}"));
        }
    }
    let width =
        walk_closure(&meta, "hoh-width").map_err(|err| format!("{BULLET_W5_WIDTH}: {err}"))?;
    let mut members = workspace_member_names(&meta)?;
    members.remove("hoh-width");
    for name in members {
        if width.contains(&name) {
            return Err(format!("{BULLET_W5_WIDTH}: crate={name}"));
        }
    }
    if width.contains("hoh-width-oracle") {
        return Err(format!("{BULLET_W5_WIDTH}: crate=hoh-width-oracle"));
    }
    check_w5_sources(root, &meta)?;
    Ok(())
}

const W5_DIRECT_DEPS: &[&str] = &["serde", "serde_json", "unicode-segmentation"];
const W5_REGISTRY: &str = "registry+https://github.com/rust-lang/crates.io-index";

/// `[patch]` / `[replace]` keys. A `#` comment starts at the first unquoted `#`.
fn patched_crate_names(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut section = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with('[')
            && let Some(end) = line.find(']')
        {
            let header = &line[1..end];
            section = header.starts_with("patch") || header.starts_with("replace");
            continue;
        }
        if !section || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, _)) = line.split_once('=') else {
            continue;
        };
        let name = name.trim().trim_matches('"');
        if !name.is_empty() && !name.starts_with('[') {
            names.push(name.to_owned());
        }
    }
    names
}

fn check_w5_patch(root: &Path) -> Result<(), String> {
    // Direct-dep wording stays first so existing W5 tests still see `W5 source: patch crate=`.
    let path = root.join("Cargo.toml");
    let text = fs::read_to_string(&path).map_err(|err| format!("W5 source: {err}"))?;
    let names = patched_crate_names(&text);
    for name in &names {
        if W5_DIRECT_DEPS.contains(&name.as_str()) {
            return Err(format!("W5 source: patch crate={name}"));
        }
    }
    // Amendment 10 C5. Header, subtable and .cargo checks live in this call so a mutant
    // that deletes it (M3) no longer names those plants.
    c5_closed_world(root)?;
    Ok(())
}

fn accepted_sources(root: &Path) -> BTreeSet<String> {
    let mut ok = BTreeSet::new();
    ok.insert(W5_REGISTRY.to_owned());
    if let Ok(text) = fs::read_to_string(root.join("Cargo.lock"))
        && text.contains("sparse+https://index.crates.io/")
    {
        ok.insert("sparse+https://index.crates.io/".to_owned());
    }
    ok
}

fn check_w5_sources(root: &Path, meta: &Value) -> Result<(), String> {
    let packages = meta["packages"]
        .as_array()
        .ok_or("W5 source: metadata has no packages")?;
    let mut by_id: BTreeMap<&str, &Value> = BTreeMap::new();
    for package in packages {
        if let Some(id) = package["id"].as_str() {
            by_id.insert(id, package);
        }
    }
    let nodes = meta["resolve"]["nodes"]
        .as_array()
        .ok_or("W5 source: metadata has no resolve")?;
    let mut deps_of: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut root_id: Option<&str> = None;
    for node in nodes {
        let Some(id) = node["id"].as_str() else {
            continue;
        };
        if by_id.get(id).and_then(|pkg| pkg["name"].as_str()) == Some("hoh-width") {
            root_id = Some(id);
        }
        let mut deps = Vec::new();
        if let Some(list) = node["deps"].as_array() {
            for dep in list {
                if let Some(pkg) = dep["pkg"].as_str() {
                    deps.push(pkg);
                }
            }
        }
        deps_of.insert(id, deps);
    }
    let Some(root_id) = root_id else {
        return Err("W5 source: crate=hoh-width count 0".into());
    };
    let allowed = accepted_sources(root);
    let mut stack = vec![root_id];
    let mut seen = BTreeSet::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        if id != root_id {
            let pkg = by_id.get(id).copied();
            let name = pkg.and_then(|pkg| pkg["name"].as_str()).unwrap_or(id);
            let source = pkg.and_then(|pkg| pkg["source"].as_str());
            match source {
                Some(source) if allowed.contains(source) => {}
                Some(source) => {
                    return Err(format!("W5 source: crate={name} source={source}"));
                }
                None => return Err(format!("W5 source: crate={name} source=path")),
            }
        }
        if let Some(deps) = deps_of.get(id) {
            stack.extend(deps.iter().copied());
        }
    }
    let seen_names: BTreeSet<&str> = seen
        .iter()
        .filter_map(|id| by_id.get(*id).and_then(|pkg| pkg["name"].as_str()))
        .collect();
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap_or_default();
    for name in patched_crate_names(&manifest) {
        if seen_names.contains(name.as_str()) {
            return Err(format!("W5 source: patch crate={name}"));
        }
    }
    Ok(())
}

fn check_w5_oracle_only(root: &Path) -> Result<(), String> {
    // Same check; a failure that names the oracle bullet is the oracle half.
    match check_w5(root) {
        Ok(()) => Ok(()),
        Err(err) if err.contains(BULLET_W5_ORACLE) || err.contains("does not exist") => Err(err),
        Err(err) => Err(err),
    }
}

fn other_manifest(features: &str) -> String {
    format!(
        "[package]\nname = \"other\"\nversion = \"0.0.0\"\nedition = \"2024\"\nlicense = \"MIT\"\npublish = false\n\n\
         [dependencies]\nserde_json = {{ version = \"1.0.154\", default-features = false, features = [{features}] }}\n\
         hoh-width = {{ path = \"../hoh-width\" }}\n\n[lints]\nworkspace = true\n"
    )
}

fn plant_feature_workspace(other: &str) -> Result<Scratch, String> {
    let scratch = scratch_dir()?;
    fs::write(
        scratch.path.join("Cargo.toml"),
        workspace_toml("\"crates/hoh-width\", \"crates/other\""),
    )
    .map_err(|err| err.to_string())?;
    write_width_crate(&scratch.path, width_manifest(), width_lib())?;
    fs::create_dir_all(scratch.path.join("crates/other/src")).map_err(|err| err.to_string())?;
    fs::write(scratch.path.join("crates/other/Cargo.toml"), other)
        .map_err(|err| err.to_string())?;
    fs::write(scratch.path.join("crates/other/src/lib.rs"), "#![no_std]\n")
        .map_err(|err| err.to_string())?;
    Ok(scratch)
}

#[test]
fn test_015_w1_no_std() -> Result<(), String> {
    check_w1_no_std(&repo_root())
}

#[test]
fn test_015_w1_extern_crate_alloc() -> Result<(), String> {
    check_w1_alloc(&repo_root())
}

#[test]
fn test_015_w1_forbid_unsafe() -> Result<(), String> {
    check_w1_unsafe(&repo_root())
}

#[test]
fn test_015_w1_extern_crate_std_only_under_cfg_test() -> Result<(), String> {
    check_w1_std(&repo_root())
}

#[test]
fn test_015_w1_no_build_script() -> Result<(), String> {
    check_w1_build(&repo_root())
}

#[test]
fn test_015_w1_no_features() -> Result<(), String> {
    check_w1_features(&repo_root())
}

#[test]
fn test_015_w1_no_target_tables() -> Result<(), String> {
    check_w1_target(&repo_root())
}

#[test]
fn test_015_w1_no_links() -> Result<(), String> {
    check_w1_links(&repo_root())
}

#[test]
fn test_015_w1_not_proc_macro() -> Result<(), String> {
    check_w1_proc_macro(&repo_root())
}

#[test]
fn test_015_w1_dependencies_match_the_mirror() -> Result<(), String> {
    check_w1_deps(&repo_root())
}

#[test]
fn test_015_w1_dev_dependencies_are_the_fixed_list() -> Result<(), String> {
    check_w1_dev_deps(&repo_root())
}

#[test]
fn test_015_w1_lints_workspace() -> Result<(), String> {
    check_w1_lints(&repo_root())
}

#[test]
fn test_015_w1_publish_false() -> Result<(), String> {
    check_w1_publish(&repo_root())
}

#[test]
fn test_015_w1_lib_name() -> Result<(), String> {
    check_w1_lib_name(&repo_root())
}

#[test]
fn test_015_w2_resolved_features() -> Result<(), String> {
    check_w2_product(false)
}

#[test]
fn test_015_w2_all_features() -> Result<(), String> {
    check_w2_product(true)
}

#[test]
fn test_015_w3_dep_info_files() -> Result<(), String> {
    w3_product().files.clone()
}

#[test]
fn test_015_w3_no_env_dep() -> Result<(), String> {
    w3_product().env.clone()
}

#[test]
fn test_015_w4_rustdoc_json_surface() -> Result<(), String> {
    // Amendment 8 Q2: the stop success path is replaced by a judgement.
    check_w4(&repo_root())
}

#[test]
fn test_015_w5_oracle_closure() -> Result<(), String> {
    check_w5_oracle_only(&repo_root())
}

#[test]
fn test_015_w5_width_closure() -> Result<(), String> {
    let err = match check_w5(&repo_root()) {
        Ok(()) => return Ok(()),
        Err(err) => err,
    };
    if err.contains("does not exist") || err.contains(BULLET_W5_WIDTH) {
        return Err(err);
    }
    Err(err)
}

#[test]
fn test_015_w1_planted_valid_crate_passes() -> Result<(), String> {
    let plant = plant_width()?;
    let manifest = plant.path.join("crates/hoh-width/Cargo.toml");
    let text = fs::read_to_string(&manifest)
        .map_err(|err| err.to_string())?
        .replace(
            "[lints]\n",
            "[dev-dependencies]\n\
         proptest = { version = \"1.12.0\", default-features = false, features = [\"std\"] }\n\
         sha2 = \"0.11.1\"\n\
         tempfile = \"3.27.0\"\n\
         \n\
         [lints]\n",
        );
    fs::write(&manifest, text).map_err(|err| err.to_string())?;
    check_w1_no_std(&plant.path)?;
    check_w1_alloc(&plant.path)?;
    check_w1_unsafe(&plant.path)?;
    check_w1_std(&plant.path)?;
    check_w1_build(&plant.path)?;
    check_w1_features(&plant.path)?;
    check_w1_target(&plant.path)?;
    check_w1_links(&plant.path)?;
    check_w1_proc_macro(&plant.path)?;
    check_w1_deps(&plant.path)?;
    check_w1_dev_deps(&plant.path)?;
    check_w1_lints(&plant.path)?;
    check_w1_publish(&plant.path)?;
    check_w1_lib_name(&plant.path)?;
    Ok(())
}

#[test]
fn test_015_w1_planted_no_std_under_cfg_attr() {
    let plant = plant_width().expect("plant");
    let lib = plant.path.join("crates/hoh-width/src/lib.rs");
    let text = fs::read_to_string(&lib)
        .expect("read")
        .replace("#![no_std]\n", "#![cfg_attr(not(test), no_std)]\n");
    fs::write(&lib, text).expect("write");
    let err = must_fail(check_w1_no_std(&plant.path), "W1 no_std: cfg_attr");
    record_plant("w1-no_std.txt", &err);
}

#[test]
fn test_015_w1_planted_alloc_under_cfg_attr() {
    let plant = plant_width().expect("plant");
    let lib = plant.path.join("crates/hoh-width/src/lib.rs");
    let text = fs::read_to_string(&lib).expect("read").replace(
        "extern crate alloc;\n",
        "#[cfg(not(test))]\nextern crate alloc;\n",
    );
    fs::write(&lib, text).expect("write");
    let err = must_fail(check_w1_alloc(&plant.path), "W1 extern-crate-alloc: cfg");
    record_plant("w1-alloc.txt", &err);
}

#[test]
fn test_015_w1_planted_forbid_unsafe_under_cfg_attr() {
    let plant = plant_width().expect("plant");
    let lib = plant.path.join("crates/hoh-width/src/lib.rs");
    let text = fs::read_to_string(&lib).expect("read").replace(
        "#![forbid(unsafe_code)]\n",
        "#![cfg_attr(not(test), forbid(unsafe_code))]\n",
    );
    fs::write(&lib, text).expect("write");
    let err = must_fail(check_w1_unsafe(&plant.path), "W1 forbid-unsafe: cfg_attr");
    record_plant("w1-forbid-unsafe.txt", &err);
}

#[test]
fn test_015_w1_planted_extern_crate_std_outside_cfg_test() {
    let plant = plant_width().expect("plant");
    let lib = plant.path.join("crates/hoh-width/src/lib.rs");
    let mut text = fs::read_to_string(&lib).expect("read");
    text.push_str("extern crate std;\n");
    fs::write(&lib, text).expect("write");
    let err = must_fail(
        check_w1_std(&plant.path),
        "W1 extern-crate-std: extern crate std is not under #[cfg(test)]",
    );
    record_plant("w1-extern-crate-std.txt", &err);
}

#[test]
fn test_015_w1_planted_build_script() {
    let plant = plant_width().expect("plant");
    fs::write(
        plant.path.join("crates/hoh-width/build.rs"),
        "fn main() {}\n",
    )
    .expect("write");
    let err = must_fail(check_w1_build(&plant.path), "W1 build-script: build.rs");
    record_plant("w1-build-script.txt", &err);
}

#[test]
fn test_015_w1_planted_features_table() {
    let plant = plant_width().expect("plant");
    let manifest = plant.path.join("crates/hoh-width/Cargo.toml");
    let mut text = fs::read_to_string(&manifest).expect("read");
    text.push_str("\n[features]\nunbounded = []\n");
    fs::write(&manifest, text).expect("write");
    let err = must_fail(check_w1_features(&plant.path), "W1 features: unbounded");
    record_plant("w1-features.txt", &err);
}

#[test]
fn test_015_w1_planted_target_table() {
    let plant = plant_width().expect("plant");
    let manifest = plant.path.join("crates/hoh-width/Cargo.toml");
    let mut text = fs::read_to_string(&manifest).expect("read");
    text.push_str("\n[target.'cfg(unix)'.dependencies]\n");
    fs::write(&manifest, text).expect("write");
    let err = must_fail(check_w1_target(&plant.path), "W1 target: [target.*] table");
    record_plant("w1-target.txt", &err);
}

#[test]
fn test_015_w1_planted_links() {
    let plant = plant_width().expect("plant");
    let manifest = plant.path.join("crates/hoh-width/Cargo.toml");
    let text = fs::read_to_string(&manifest)
        .expect("read")
        .replace("publish = false\n", "publish = false\nlinks = \"z\"\n");
    fs::write(&manifest, text).expect("write");
    let err = must_fail(check_w1_links(&plant.path), "W1 links: z");
    record_plant("w1-links.txt", &err);
}

#[test]
fn test_015_w1_planted_proc_macro() {
    let plant = plant_width().expect("plant");
    let manifest = plant.path.join("crates/hoh-width/Cargo.toml");
    let text = fs::read_to_string(&manifest).expect("read").replace(
        "path = \"src/lib.rs\"\n",
        "path = \"src/lib.rs\"\nproc-macro = true\n",
    );
    fs::write(&manifest, text).expect("write");
    let err = must_fail(
        check_w1_proc_macro(&plant.path),
        "W1 proc-macro: proc-macro target",
    );
    record_plant("w1-proc-macro.txt", &err);
}

#[test]
fn test_015_w1_planted_dependency_feature() {
    let plant = plant_width().expect("plant");
    let manifest = plant.path.join("crates/hoh-width/Cargo.toml");
    let text = fs::read_to_string(&manifest).expect("read").replace(
        "serde_json = { version = \"1.0.154\", default-features = false, features = [\"alloc\"] }",
        "serde_json = { version = \"1.0.154\", default-features = false, features = [\"alloc\", \"unbounded_depth\"] }",
    );
    fs::write(&manifest, text).expect("write");
    let err = must_fail(
        check_w1_deps(&plant.path),
        "W1 dependencies: crate=serde_json feature=unbounded_depth",
    );
    record_plant("w1-dependencies.txt", &err);
}

#[test]
fn test_015_w1_planted_dev_dependency_workspace_crate() {
    let plant = plant_width().expect("plant");
    fs::create_dir_all(plant.path.join("crates/other/src")).expect("dir");
    fs::write(
        plant.path.join("crates/other/Cargo.toml"),
        "[package]\nname = \"other\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n[lints]\nworkspace = true\n",
    )
    .expect("write");
    fs::write(plant.path.join("crates/other/src/lib.rs"), "#![no_std]\n").expect("write");
    fs::write(
        plant.path.join("Cargo.toml"),
        workspace_toml("\"crates/hoh-width\", \"crates/other\""),
    )
    .expect("workspace");
    let manifest = plant.path.join("crates/hoh-width/Cargo.toml");
    let mut text = fs::read_to_string(&manifest).expect("read");
    text.push_str("\n[dev-dependencies]\nother = { path = \"../other\" }\n");
    fs::write(&manifest, text).expect("write");
    let err = must_fail(
        check_w1_dev_deps(&plant.path),
        "W1 dev-dependencies: workspace crate other",
    );
    record_plant("w1-dev-dependencies.txt", &err);
}

#[test]
fn test_015_w1_planted_lints_not_workspace() {
    let plant = plant_width().expect("plant");
    let manifest = plant.path.join("crates/hoh-width/Cargo.toml");
    let text = fs::read_to_string(&manifest)
        .expect("read")
        .replace("[lints]\nworkspace = true\n", "");
    fs::write(&manifest, text).expect("write");
    let err = must_fail(
        check_w1_lints(&plant.path),
        "W1 lints: workspace = true missing",
    );
    record_plant("w1-lints.txt", &err);
}

#[test]
fn test_015_w1_planted_publish_true() {
    let plant = plant_width().expect("plant");
    let manifest = plant.path.join("crates/hoh-width/Cargo.toml");
    let text = fs::read_to_string(&manifest)
        .expect("read")
        .replace("publish = false\n", "");
    fs::write(&manifest, text).expect("write");
    let err = must_fail(check_w1_publish(&plant.path), "W1 publish: null");
    record_plant("w1-publish.txt", &err);
}

#[test]
fn test_015_w2_planted_baseline_matches_pin() -> Result<(), String> {
    let plant = plant_feature_workspace(&other_manifest("\"alloc\""))?;
    closure_against_pin(&plant.path, false, &pin_map(PLANT_PIN))
}

#[test]
fn test_015_w2_planted_unbounded_depth() {
    let plant =
        plant_feature_workspace(&other_manifest("\"alloc\", \"unbounded_depth\"")).expect("plant");
    let err = must_fail(
        closure_against_pin(&plant.path, false, &pin_map(PLANT_PIN)),
        "W2 feature: build=plant crate=serde_json feature=unbounded_depth",
    );
    assert!(!err.contains("secret"), "{err}");
    record_plant("w2-unbounded-depth.txt", &err);
}

#[test]
fn test_015_w2_planted_all_features_unbounded_depth() {
    let manifest = "[package]\nname = \"other\"\nversion = \"0.0.0\"\nedition = \"2024\"\nlicense = \"MIT\"\npublish = false\n\n\
[features]\ndefault = []\nbad = [\"serde_json/unbounded_depth\"]\n\n\
[dependencies]\nserde_json = { version = \"1.0.154\", default-features = false, features = [\"alloc\"] }\n\
hoh-width = { path = \"../hoh-width\" }\n\n[lints]\nworkspace = true\n";
    let plant = plant_feature_workspace(manifest).expect("plant");
    closure_against_pin(&plant.path, false, &pin_map(PLANT_PIN))
        .expect("default features stay pinned");
    let err = must_fail(
        closure_against_pin(&plant.path, true, &pin_map(PLANT_PIN)),
        "W2 feature: build=plant crate=serde_json feature=unbounded_depth",
    );
    record_plant("w2-all-features.txt", &err);
}

#[test]
fn test_015_w2_shipped_invocation_is_the_release_script() -> Result<(), String> {
    let path = repo_root().join("scripts/product/release-exe.sh");
    let bytes = fs::read(&path).map_err(|err| format!("W2 selection: {err}"))?;
    // Amendment 10 C4. The pin is the closed world; the word check rejects the named bypasses.
    release_exe_pin(&bytes)?;
    let text = String::from_utf8(bytes).map_err(|err| format!("W2 selection: {err}"))?;
    let hits = c4_word_hits(&text);
    if !hits.is_empty() {
        return Err(hits.join("\n"));
    }
    judge_selection(&shipped_invocation(&text)?)
}

#[test]
fn test_015_w2_planted_added_selection_flag() {
    let err = must_fail(
        judge_selection(
            "cargo build --workspace --release --locked --target x86_64-unknown-linux-gnu",
        ),
        "W2 selection: --target\nW2 selection: x86_64-unknown-linux-gnu",
    );
    record_plant("w2-selection-target.txt", &err);
}

#[test]
fn test_015_w2_planted_removed_selection_flag() {
    let err = must_fail(
        judge_selection("cargo build --workspace --release"),
        "W2 selection: --locked",
    );
    record_plant("w2-selection-locked.txt", &err);
}

#[test]
fn test_015_w2_planted_unix_cfg_unbounded_depth() {
    let plant = plant_feature_workspace(&other_target_manifest("cfg(unix)")).expect("plant");
    let err = must_fail(
        check_w2_build(
            &plant.path,
            "shipped",
            "normal,build",
            false,
            &pin_map(PLANT_PIN),
        ),
        "W2 feature: build=shipped crate=serde_json feature=unbounded_depth",
    );
    record_plant("w2-unix-cfg.txt", &err);
}

#[test]
fn test_015_w2_planted_wasm32_cfg_does_not_fail() -> Result<(), String> {
    let plant = plant_feature_workspace(&other_target_manifest("cfg(target_arch = \"wasm32\")"))?;
    check_w2_build(
        &plant.path,
        "shipped",
        "normal,build",
        false,
        &pin_map(PLANT_PIN),
    )
}

#[test]
fn test_015_w3_planted_extra_file() {
    // Command: cargo generate-lockfile --offline --manifest-path <plant>/Cargo.toml
    // Command: cargo rustc --quiet --offline --locked --manifest-path <plant>/Cargo.toml
    //   --lib --target-dir <own> -- --cap-lints=allow --emit=dep-info=<file>
    // The crate is `const PLANT: &str = include_str!("extra.txt");` plus
    // `option_env!` of UNBOUNDED_PROBE and UNSET_PROBE inside `fn probe`. The manifest starts
    // with an empty `[workspace]` so the plant, which lives under the repo
    // target temp, is not a member of the HoH workspace.
    // Absolute paths stay in the producer output; the assertion names the path
    // the producer printed, and the source does not embed one.
    // R-1005. The shared producer keeps the plant directory. The dep-info path
    // and the file set are the producer's, exactly.
    let info = g3e_dep_info().expect("dep-info");
    assert_eq!(info.dep_info, info.root.join("hoh_width.d"));
    assert!(info.dep_info.is_file(), "dep-info path missing");
    let (files, _) = parse_dep_info(&info.text);
    let mut expected = BTreeSet::new();
    expected.insert("src/extra.txt".to_owned());
    expected.insert("src/lib.rs".to_owned());
    assert_eq!(files, expected);
    let extra = "src/extra.txt".to_owned();
    let mut allowed = files.clone();
    allowed.remove(&extra);
    let err = judge_files(&files, &allowed).expect_err("plant accepted: extra.txt passed W3 files");
    assert_eq!(err, format!("{BULLET_W3_FILES}: {extra}"));
    record_plant("w3-files.txt", &err);
}

#[test]
fn test_015_w3_planted_env_dep() {
    // Same dep-info producer as `test_015_w3_planted_extra_file`. Amendment 15 G4b
    // (R-1000): the command sets UNBOUNDED_PROBE to the plant literal. rustc prints
    // `# env-dep:UNBOUNDED_PROBE=<literal>`. The parsed name and the W3 line keep
    // the name only. Amendment 17 (R-1100): it removes UNSET_PROBE, for which rustc
    // prints `# env-dep:UNSET_PROBE`; a variable nobody set is an env-dep as well.
    let text = g3e_dep_info_text().expect("dep-info");
    assert!(
        dep_info_names_valued_probe(&text),
        "plant accepted: dep-info omitted the valued UNBOUNDED_PROBE line"
    );
    assert!(
        dep_info_names_unset_probe(&text),
        "plant accepted: dep-info omitted the bare UNSET_PROBE line"
    );
    let (_, envs) = parse_dep_info(&text);
    assert!(
        envs.iter()
            .all(|name| !name.contains('=') && !name.contains(W3_ENV_PROBE_VALUE)),
        "parsed env name contains the planted value"
    );
    assert_eq!(envs, ["UNBOUNDED_PROBE", "UNSET_PROBE"]);
    let err = judge_envs(&envs).expect_err("plant accepted: both probes passed W3 env");
    assert!(
        !err.contains('=') && !err.contains(W3_ENV_PROBE_VALUE),
        "W3 env text contains the planted value"
    );
    assert_eq!(err, format!("{BULLET_W3_ENV}: UNBOUNDED_PROBE,UNSET_PROBE"));
    record_plant("w3-env.txt", &err);
}

#[test]
fn test_015_w4_planted_bullets_name_the_item() {
    // Exact lines are the rustdoc JSON verdict recorded from `check_w4_plant`
    // (command on `G3E_ITEM_R6_HOOK`). A fragment an item name can satisfy is not enough.
    let cases = [
        (
            "public-trait",
            "W4 public-trait: item=Behaviour",
            "pub trait Behaviour { fn go(&self); }\n",
        ),
        (
            "public-static",
            "W4 public-static: item=FLAG",
            "pub static FLAG: u8 = 0;\n",
        ),
        (
            "public-macro",
            "W4 public-macro: item=width_plant",
            "#[macro_export]\nmacro_rules! width_plant { () => {}; }\n",
        ),
        (
            "generic",
            "W4 generic: item=generic_item\nW4 unknown-type: item=generic_item type=T",
            "pub fn generic_item<T>(value: T) -> T { value }\n",
        ),
        (
            "impl-trait",
            "W4 impl-trait: item=impl_trait_item",
            "pub fn impl_trait_item(value: impl core::fmt::Debug) { let _ = value; }\n",
        ),
        (
            "dyn-trait",
            "W4 dyn-trait: item=dyn_trait_item",
            "pub fn dyn_trait_item(value: &dyn core::fmt::Debug) { let _ = value; }\n",
        ),
        (
            "fn-pointer",
            "W4 fn-pointer: item=fn_pointer_item",
            "pub fn fn_pointer_item(value: fn()) { value(); }\n",
        ),
        (
            "closure",
            "W4 closure: item=closure_item",
            "pub fn closure_item(value: impl Fn() -> u8) { let _ = value; }\n",
        ),
        (
            "unknown-type",
            "W4 unknown-type: item=unknown_item type=core::time::Duration",
            "pub fn unknown_item(value: core::time::Duration) { let _ = value; }\n",
        ),
        (
            "trait-impl",
            "W4 trait-impl: item=Write for Plant",
            "pub struct Plant;\nimpl core::fmt::Write for Plant {\n    fn write_str(&mut self, _: &str) -> core::fmt::Result { Ok(()) }\n}\n",
        ),
        (
            "private-static",
            "W4 private-static: item=PRIVATE_FLAG",
            "static PRIVATE_FLAG: u8 = 0;\n",
        ),
    ];
    for (bullet, exact, source) in cases {
        let err = must_fail(check_w4_plant(bullet, source), exact);
        assert!(!err.contains("STOP"), "W4 {bullet} was not judged: {err}");
        record_plant(&format!("w4-{bullet}.txt"), &err);
    }
}

/// Amendment 8 Q2. A document whose `format_version` is not 61 fails naming both numbers.
#[test]
fn test_015_w4_planted_format_version_names_both() {
    // format_version 60 is not emitted by this toolchain. The item bytes are
    // the rustdoc producer line (item 57); only this one field is planted.
    // Command: the rustdoc command on `G3E_ITEM_R6_HOOK`.
    let mut doc = g3e_doc(G3E_ITEM_R6_HOOK);
    doc["format_version"] = Value::from(60u64);
    let err = judge_w4_doc(&doc, false).expect_err("plant accepted: format_version 60 passed W4");
    assert_eq!(err, "W4 format_version: expected 61 got 60");
    record_plant("w4-format-version.txt", &err);
}

#[test]
fn test_015_w5_planted_oracle_depends_on_client() {
    let plant = plant_width().expect("plant");
    fs::create_dir_all(plant.path.join("crates/hoh-client/src")).expect("dir");
    fs::write(
        plant.path.join("crates/hoh-client/Cargo.toml"),
        "[package]\nname = \"hoh-client\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n[lints]\nworkspace = true\n",
    )
    .expect("client");
    fs::write(
        plant.path.join("crates/hoh-client/src/lib.rs"),
        "#![no_std]\n",
    )
    .expect("lib");
    fs::create_dir_all(plant.path.join("tools/width-oracle/src")).expect("dir");
    fs::write(
        plant.path.join("tools/width-oracle/Cargo.toml"),
        "[package]\nname = \"hoh-width-oracle\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n\
         [dependencies]\nhoh-client = { path = \"../../crates/hoh-client\" }\n\n[lints]\nworkspace = true\n",
    )
    .expect("oracle");
    fs::write(
        plant.path.join("tools/width-oracle/src/lib.rs"),
        "#![no_std]\n",
    )
    .expect("lib");
    fs::write(
        plant.path.join("Cargo.toml"),
        workspace_toml("\"crates/hoh-width\", \"crates/hoh-client\", \"tools/width-oracle\""),
    )
    .expect("workspace");
    let err = must_fail(check_w5(&plant.path), "W5 oracle: crate=hoh-client");
    record_plant("w5-oracle.txt", &err);
}

#[test]
fn test_015_w5_planted_width_depends_on_oracle() {
    let plant = plant_width().expect("plant");
    fs::create_dir_all(plant.path.join("tools/width-oracle/src")).expect("dir");
    fs::write(
        plant.path.join("tools/width-oracle/Cargo.toml"),
        "[package]\nname = \"hoh-width-oracle\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n[lints]\nworkspace = true\n",
    )
    .expect("oracle");
    fs::write(
        plant.path.join("tools/width-oracle/src/lib.rs"),
        "#![no_std]\n",
    )
    .expect("lib");
    let manifest = plant.path.join("crates/hoh-width/Cargo.toml");
    let mut text = fs::read_to_string(&manifest).expect("read");
    text.push_str(
        "\n[dev-dependencies]\nhoh-width-oracle = { path = \"../../tools/width-oracle\" }\n",
    );
    fs::write(&manifest, text).expect("write");
    fs::write(
        plant.path.join("Cargo.toml"),
        workspace_toml("\"crates/hoh-width\", \"tools/width-oracle\""),
    )
    .expect("workspace");
    let err = must_fail(check_w5(&plant.path), "W5 width: crate=hoh-width-oracle");
    record_plant("w5-width.txt", &err);
}

// --- Amendment 9 W10 (T4/G4). Tokens, not text. Strings and comments are not tokens. ---

fn tokenize(src: &str) -> Vec<String> {
    let bytes = src.as_bytes();
    let mut index = 0;
    let mut tokens = Vec::new();
    while index < bytes.len() {
        if let Some(next) = skip_trivia_or_literal(src, index) {
            index = next;
            continue;
        }
        let byte = bytes[index];
        if byte.is_ascii_alphabetic() || byte == b'_' {
            let start = index;
            index += 1;
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric() || bytes[index] == b'_')
            {
                index += 1;
            }
            tokens.push(src[start..index].to_owned());
            continue;
        }
        let ch = src[index..].chars().next().unwrap_or('\u{FFFD}');
        let len = ch.len_utf8();
        tokens.push(src[index..index + len].to_owned());
        index += len;
    }
    tokens
}

fn skip_trivia_or_literal(src: &str, index: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    if index >= bytes.len() {
        return None;
    }
    // R-750. rustc strips a first-line `#!` that is not `#![`. Leaving the line for the
    // string lexer lets `#!/ "` swallow the rest of the file, including `cfg!`.
    if index == 0
        && bytes.first() == Some(&b'#')
        && bytes.get(1) == Some(&b'!')
        && bytes.get(2) != Some(&b'[')
    {
        let mut next = 0;
        while next < bytes.len() && bytes[next] != b'\n' {
            next += 1;
        }
        if next < bytes.len() && bytes[next] == b'\n' {
            next += 1;
        }
        return Some(next);
    }
    if bytes[index] == b'#'
        && bytes.get(index + 1) == Some(&b'!')
        && bytes.get(index + 2) != Some(&b'[')
    {
        return Some(index + 2);
    }
    if bytes[index].is_ascii_whitespace() {
        return Some(index + 1);
    }
    if bytes[index] == b'/' && index + 1 < bytes.len() && bytes[index + 1] == b'/' {
        let mut next = index + 2;
        while next < bytes.len() && bytes[next] != b'\n' {
            next += 1;
        }
        return Some(next);
    }
    if bytes[index] == b'/' && index + 1 < bytes.len() && bytes[index + 1] == b'*' {
        let mut next = index + 2;
        while next + 1 < bytes.len() && !(bytes[next] == b'*' && bytes[next + 1] == b'/') {
            next += 1;
        }
        return Some((next + 2).min(bytes.len()));
    }
    if bytes[index] == b'\'' {
        return Some(skip_lifetime_or_char(src, index));
    }
    skip_string(src, index)
}

fn skip_lifetime_or_char(src: &str, index: usize) -> usize {
    let bytes = src.as_bytes();
    let next = index + 1;
    if next >= bytes.len() {
        return bytes.len();
    }
    if bytes[next] == b'\\' {
        let mut end = next + 2;
        while end < bytes.len() && bytes[end] != b'\'' {
            end += 1;
        }
        return (end + 1).min(bytes.len());
    }
    let Some(ch) = src[next..].chars().next() else {
        return bytes.len();
    };
    let after = next + ch.len_utf8();
    if bytes.get(after) == Some(&b'\'') {
        return after + 1;
    }
    if ch.is_ascii_alphabetic() || ch == '_' {
        let mut end = after;
        while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
            end += 1;
        }
        return end;
    }
    after
}

fn skip_string(src: &str, index: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut cursor = index;
    if bytes.get(cursor) == Some(&b'b') || bytes.get(cursor) == Some(&b'c') {
        cursor += 1;
    }
    let raw = bytes.get(cursor) == Some(&b'r');
    if raw {
        cursor += 1;
    }
    if !raw && bytes.get(cursor) != Some(&b'"') {
        return None;
    }
    let mut hashes = 0;
    if raw {
        while bytes.get(cursor) == Some(&b'#') {
            hashes += 1;
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b'"') {
            return None;
        }
    }
    cursor += 1;
    if raw {
        let closer = format!("\"{}", "#".repeat(hashes));
        let rest = src.get(cursor..)?;
        let at = rest.find(&closer)?;
        return Some(cursor + at + closer.len());
    }
    while cursor < bytes.len() {
        if bytes[cursor] == b'\\' {
            cursor += 2;
            continue;
        }
        if bytes[cursor] == b'"' {
            return Some(cursor + 1);
        }
        cursor += 1;
    }
    Some(bytes.len())
}

const FORBIDDEN_TOKENS: &[&str] = &[
    "cfg",
    "cfg_attr",
    "cfg_select",
    "debug_assertions",
    "overflow_checks",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
];

const ITEM_KEYWORDS: &[&str] = &[
    "fn",
    "struct",
    "enum",
    "mod",
    "impl",
    "trait",
    "type",
    "const",
    "static",
    "use",
    "union",
    "extern",
    "async",
    "unsafe",
    "macro_rules",
];

fn is_item_keyword(token: &str) -> bool {
    ITEM_KEYWORDS.contains(&token)
}

fn is_ident_token(token: &str) -> bool {
    let mut chars = token.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {
            chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        }
        _ => false,
    }
}

fn t4_item_name(tokens: &[String], index: usize, enclosing: &str) -> String {
    let mut paren = 0i32;
    let mut bracket = 0i32;
    let mut brace = 0i32;
    let mut cursor = index + 1;
    while cursor < tokens.len() {
        match tokens[cursor].as_str() {
            "(" => paren += 1,
            ")" if paren > 0 => paren -= 1,
            "[" => bracket += 1,
            "]" if bracket > 0 => bracket -= 1,
            "{" if paren == 0 && bracket == 0 && brace == 0 => return enclosing.to_owned(),
            "{" => brace += 1,
            "}" if brace == 0 => return enclosing.to_owned(),
            "}" => brace -= 1,
            ";" if paren == 0 && bracket == 0 && brace == 0 => return enclosing.to_owned(),
            token if paren == 0 && bracket == 0 && brace == 0 && is_item_keyword(token) => {
                return tokens
                    .get(cursor + 1)
                    .filter(|name| is_ident_token(name))
                    .map_or_else(|| enclosing.to_owned(), Clone::clone);
            }
            _ => {}
        }
        cursor += 1;
    }
    enclosing.to_owned()
}

fn accepted_cfg_test(tokens: &[String], hash_at: usize) -> Option<usize> {
    let pattern = ["#", "[", "cfg", "(", "test", ")", "]"];
    let window = tokens.get(hash_at..hash_at + pattern.len())?;
    if window
        .iter()
        .map(String::as_str)
        .zip(pattern)
        .any(|(got, want)| got != want)
    {
        return None;
    }
    let mut cursor = hash_at + pattern.len();
    loop {
        if tokens.get(cursor).map(String::as_str) == Some("#")
            && tokens.get(cursor + 1).map(String::as_str) == Some("[")
        {
            cursor += 2;
            let mut depth = 1;
            while cursor < tokens.len() && depth > 0 {
                match tokens[cursor].as_str() {
                    "[" => depth += 1,
                    "]" => depth -= 1,
                    _ => {}
                }
                cursor += 1;
            }
            continue;
        }
        break;
    }
    if tokens.get(cursor).map(String::as_str) == Some("pub") {
        cursor += 1;
        if tokens.get(cursor).map(String::as_str) == Some("(") {
            let mut depth = 0;
            while cursor < tokens.len() {
                match tokens[cursor].as_str() {
                    "(" => depth += 1,
                    ")" => {
                        depth -= 1;
                        cursor += 1;
                        if depth == 0 {
                            break;
                        }
                        continue;
                    }
                    _ => {}
                }
                cursor += 1;
            }
        }
    }
    if tokens
        .get(cursor)
        .is_some_and(|token| is_item_keyword(token))
    {
        Some(hash_at + 2)
    } else {
        None
    }
}

fn enclosing_items(tokens: &[String]) -> Vec<String> {
    let mut enclosing = vec!["unknown".to_owned(); tokens.len()];
    let mut current = "unknown".to_owned();
    for (at, token) in tokens.iter().enumerate() {
        if is_item_keyword(token)
            && let Some(name) = tokens.get(at + 1).filter(|name| is_ident_token(name))
        {
            current = (*name).clone();
        }
        enclosing[at] = current.clone();
    }
    enclosing
}

fn token_violations(file: &str, src: &str) -> Vec<String> {
    let tokens = tokenize(src);
    let mut accepted = vec![false; tokens.len()];
    let mut index = 0;
    while index < tokens.len() {
        if let Some(cfg_at) = accepted_cfg_test(&tokens, index) {
            accepted[cfg_at] = true;
        }
        index += 1;
    }
    let enclosing = enclosing_items(&tokens);
    let mut hits = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if accepted[index] || !FORBIDDEN_TOKENS.contains(&token.as_str()) {
            continue;
        }
        let item = t4_item_name(&tokens, index, &enclosing[index]);
        hits.push(format!("rule=T4 file={file} item={item}"));
    }
    // Amendment 10 C1. The old tokenizer still names T4; the closed lexer adds anything it refuses.
    hits.extend(c1_hits(file, src));
    hits
}

/// `cfg!`, `cfg_attr` and `cfg_select` name G4. A bare `cfg` token is still T4.
fn g4_hits(file: &str, src: &str) -> Vec<String> {
    let tokens = tokenize(src);
    let enclosing = enclosing_items(&tokens);
    let mut hits = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let next = tokens.get(index + 1).map(String::as_str);
        let hit =
            (token == "cfg" && next == Some("!")) || token == "cfg_attr" || token == "cfg_select";
        if !hit {
            continue;
        }
        let item = t4_item_name(&tokens, index, &enclosing[index]);
        hits.push(format!("rule=G4 file={file} item={item}"));
    }
    hits.extend(c1_hits(file, src));
    hits
}

fn width_sources(root: &Path) -> Result<Vec<PathBuf>, String> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
        let entries = fs::read_dir(dir).map_err(|err| err.to_string())?;
        for entry in entries {
            let entry = entry.map_err(|err| err.to_string())?;
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out)?;
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                out.push(path);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(&root.join("crates/hoh-width/src"), &mut out)?;
    out.sort();
    Ok(out)
}

#[test]
fn test_015_t4_token_rule_accepts_only_cfg_test() {
    let ok = token_violations("sample.rs", "#[cfg(test)]\npub(crate) fn kept() {}\n");
    assert!(ok.is_empty(), "{ok:?}");
    let crate_root = token_violations("sample.rs", "#![cfg(test)]\nfn kept() {}\n");
    assert!(
        crate_root
            .iter()
            .any(|hit| hit == "rule=T4 file=sample.rs item=kept"),
        "plant accepted: rule=T4 file=sample.rs item=kept did not fire ({crate_root:?})"
    );
    let variant = token_violations("sample.rs", "enum E { #[cfg(test)] Hidden, Shown }\n");
    assert!(
        variant
            .iter()
            .any(|hit| hit == "rule=T4 file=sample.rs item=E"),
        "plant accepted: rule=T4 file=sample.rs item=E did not fire ({variant:?})"
    );
    // Amendment 15 G4d (R-1002). The whole hit list. An extra hit of any rule fails.
    let other = token_violations("sample.rs", "#[cfg(debug_assertions)]\nfn kept() {}\n");
    assert_eq!(
        other,
        vec![
            "rule=T4 file=sample.rs item=kept".to_owned(),
            "rule=T4 file=sample.rs item=kept".to_owned(),
        ]
    );
    let hidden = token_violations("sample.rs", "pub fn f() { debug_assert!(true); }\n");
    assert!(
        hidden
            .iter()
            .any(|hit| hit == "rule=T4 file=sample.rs item=f"),
        "plant accepted: rule=T4 file=sample.rs item=f did not fire ({hidden:?})"
    );
    let inside_string = token_violations("sample.rs", "pub fn f() -> &'static str { \"cfg\" }\n");
    assert!(inside_string.is_empty(), "{inside_string:?}");
}

#[test]
fn test_015_t4_committed_width_sources_use_only_cfg_test() -> Result<(), String> {
    let root = repo_root();
    for path in width_sources(&root)? {
        let text = fs::read_to_string(&path).map_err(|err| err.to_string())?;
        let file = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .to_string_lossy()
            .into_owned();
        let hits = token_violations(&file, &text);
        if !hits.is_empty() {
            return Err(hits.join("\n"));
        }
    }
    Ok(())
}

/// The mirror harness stays retired. W1's text scan does not name this plant; T4 does.
#[test]
fn test_015_t4_only_t4_catches_cfg_debug_assertions() -> Result<(), String> {
    let plant = plant_width()?;
    let lib = plant.path.join("crates/hoh-width/src/lib.rs");
    let mut text = fs::read_to_string(&lib).map_err(|err| err.to_string())?;
    text.push_str("\n#[cfg(debug_assertions)]\npub fn t4_cfg_plant() -> u8 {\n    1\n}\n");
    fs::write(&lib, &text).map_err(|err| err.to_string())?;
    let tokens = token_violations("width.rs", &text);
    if !tokens
        .iter()
        .any(|hit| hit == "rule=T4 file=width.rs item=t4_cfg_plant")
    {
        return Err(format!(
            "plant accepted: rule=T4 file=width.rs item=t4_cfg_plant did not fire ({tokens:?})"
        ));
    }
    let w1 = check_w1_std(&plant.path);
    if let Err(err) = &w1
        && err.contains("t4_cfg_plant")
    {
        return Err(err.clone());
    }
    w1
}

#[test]
fn test_t07s4b2_g4_cfg_bang_is_rejected() {
    let hits = g4_hits(
        "synthetic.rs",
        "pub fn adopts() -> bool { cfg!(not(debug_assertions)) }\n",
    );
    assert!(
        hits.iter()
            .any(|hit| hit == "rule=G4 file=synthetic.rs item=adopts"),
        "plant accepted: rule=G4 file=synthetic.rs item=adopts did not fire ({hits:?})"
    );
    assert!(
        hits.iter()
            .all(|h| !h.contains("rule=G1") && !h.contains("rule=G6")),
        "{hits:?}"
    );
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|err| err.to_string())?;
    let entries = fs::read_dir(from).map_err(|err| err.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let dest = to.join(entry.file_name());
        let kind = entry.file_type().map_err(|err| err.to_string())?;
        if kind.is_dir() {
            copy_dir(&entry.path(), &dest)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), &dest).map_err(|err| err.to_string())?;
        } else {
            return Err(format!("copy: {}", entry.path().display()));
        }
    }
    Ok(())
}

const W11_WIDTH_MANIFEST: &str = "\
[package]\n\
name = \"hoh-width\"\n\
version = \"0.0.0\"\n\
edition = \"2024\"\n\
rust-version = \"1.99\"\n\
license = \"MIT\"\n\
publish = false\n\
\n\
[lib]\n\
name = \"hoh_width\"\n\
path = \"src/lib.rs\"\n\
\n\
[dependencies]\n\
serde = { version = \"1.0.229\", default-features = false, features = [\"derive\", \"alloc\"] }\n\
serde_json = { version = \"1.0.154\", default-features = false, features = [\"alloc\"] }\n\
unicode-segmentation = \"1.13.3\"\n\
\n\
[workspace]\n";

fn w11_probe_source() -> &'static str {
    r#"#![forbid(unsafe_code)]
use std::io::{BufWriter, Write};
use std::process::ExitCode;

use hoh_width::classify::CaseResult;
use hoh_width::{
    fallback, ADOPTS_LAST_COLUMN_EXCEPTION, Cell, Drawn, Intersection, Measure, PathTable, Placed,
    TerminalPath,
};
use serde_json::Value;

fn main() -> ExitCode {
    match write_payload() {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => {
            let _ = std::io::stderr().write_all(reason.as_bytes());
            let _ = std::io::stderr().write_all(b"\n");
            ExitCode::from(1u8)
        }
    }
}

fn write_payload() -> Result<(), &'static str> {
    let mut args = std::env::args_os();
    let _argv0 = args.next();
    let corpus_path = args.next().ok_or("usage")?;
    if args.next().is_some() {
        return Err("usage");
    }
    let corpus_bytes = std::fs::read(corpus_path).map_err(|_| "corpus")?;
    let corpus: Value = serde_json::from_slice(&corpus_bytes).map_err(|_| "corpus")?;
    let intersection = Intersection::embedded().map_err(|_| "intersection")?;
    let tables = hoh_width::embedded::load_embedded_tables().map_err(|_| "tables")?;
    let stdout = std::io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    writeln!(
        out,
        "adopts {flag}",
        flag = if ADOPTS_LAST_COLUMN_EXCEPTION { "true" } else { "false" }
    )
    .map_err(|_| "write")?;
    write_tables(&mut out, &tables, &intersection)?;
    write_corpus(&mut out, &corpus, &intersection)?;
    write_lines(&mut out, &corpus, &intersection)?;
    write_last_column(&mut out, &tables, &intersection)?;
    write_scalars(&mut out, &tables, &intersection)?;
    out.flush().map_err(|_| "write")
}

fn write_scalars(
    out: &mut impl Write,
    tables: &[PathTable],
    intersection: &Intersection,
) -> Result<(), &'static str> {
    let mut count = 0u32;
    let mut point = 0u32;
    loop {
        if !(0xD800..0xE000).contains(&point) {
            let cluster = scalar(point)?;
            let cells = intersection.cells(&cluster);
            let columns = intersection.columns(&cluster);
            let el = intersection.last_column_eligible_cells(&cluster);
            let drawn = drawn_text(&intersection.draw(&cluster));
            let mut cases = 0u32;
            for table in tables {
                if table.case_results(&cluster).is_some() {
                    cases += 1;
                }
            }
            let fb = fallback(&cluster);
            writeln!(
                out,
                "scalar {point:06X} cells={cells:?} columns={columns} el={el:?} drawn={drawn} cases={cases} fb={fb:?}"
            )
            .map_err(|_| "write")?;
            count += 1;
        }
        if point == 0x10FFFF {
            break;
        }
        point += 1;
    }
    if count != 1112064 {
        return Err("scalars");
    }
    writeln!(out, "scalars 1112064").map_err(|_| "write")?;
    let check = intersection.check_fallback();
    let eligible_count = intersection.last_column_eligible_count();
    writeln!(out, "scalar-fns check={} count={eligible_count}", check.len()).map_err(|_| "write")?;
    Ok(())
}

fn write_tables(
    out: &mut impl Write,
    tables: &[PathTable],
    intersection: &Intersection,
) -> Result<(), &'static str> {
    for table in tables {
        let path = path_name(&table.path);
        for range in &table.ranges {
            let cluster = scalar(range.first)?;
            writeln!(
                out,
                "table {path} {first:04X}..{last:04X} {cluster} {measure} {drawn}",
                first = range.first,
                last = range.last,
                measure = measure_text(&range.measure),
                drawn = drawn_text(&intersection.draw(&cluster))
            )
            .map_err(|_| "write")?;
        }
        for (cluster, measure) in &table.sequences {
            writeln!(
                out,
                "table {path} {cluster} {measure} {drawn}",
                measure = measure_text(measure),
                drawn = drawn_text(&intersection.draw(cluster))
            )
            .map_err(|_| "write")?;
        }
    }
    Ok(())
}

fn write_corpus(
    out: &mut impl Write,
    corpus: &Value,
    intersection: &Intersection,
) -> Result<(), &'static str> {
    let ranges = corpus
        .get("single_code_point_ranges")
        .and_then(Value::as_array)
        .ok_or("corpus")?;
    for range in ranges {
        let pair = range.as_array().ok_or("corpus")?;
        let first = hex_point(pair.first().ok_or("corpus")?)?;
        let last = hex_point(pair.get(1).ok_or("corpus")?)?;
        if last < first {
            return Err("corpus");
        }
        let mut at = first;
        loop {
            let cluster = scalar(at)?;
            writeln!(
                out,
                "corpus {cluster} {drawn}",
                drawn = drawn_text(&intersection.draw(&cluster))
            )
            .map_err(|_| "write")?;
            if at == last {
                break;
            }
            at += 1;
        }
    }
    let sequences = corpus
        .get("sequences")
        .and_then(Value::as_array)
        .ok_or("corpus")?;
    for sequence in sequences {
        let points = sequence
            .get("code_points")
            .and_then(Value::as_array)
            .ok_or("corpus")?;
        let mut cluster = String::new();
        for point in points {
            let scalar = char::from_u32(hex_point(point)?).ok_or("corpus")?;
            cluster.push(scalar);
        }
        writeln!(
            out,
            "corpus {cluster} {drawn}",
            drawn = drawn_text(&intersection.draw(&cluster))
        )
        .map_err(|_| "write")?;
    }
    Ok(())
}

fn write_lines(
    out: &mut impl Write,
    corpus: &Value,
    intersection: &Intersection,
) -> Result<(), &'static str> {
    let named = corpus
        .get("named_clusters")
        .and_then(Value::as_array)
        .ok_or("corpus")?;
    for group in named {
        let id = group.get("id").and_then(Value::as_str).ok_or("corpus")?;
        let phrase = group.get("phrase").and_then(Value::as_str).ok_or("corpus")?;
        for width in [1_usize, 2, 4, 8, 16, 40, 80] {
            write!(out, "line {id} {width}").map_err(|_| "write")?;
            for (row_at, row) in intersection.layout(phrase, width).iter().enumerate() {
                write!(out, " r{row_at}").map_err(|_| "write")?;
                for placed in row {
                    write!(out, " {}", placed_text(placed)).map_err(|_| "write")?;
                }
            }
            writeln!(out).map_err(|_| "write")?;
        }
    }
    Ok(())
}

fn write_last_column(
    out: &mut impl Write,
    tables: &[PathTable],
    intersection: &Intersection,
) -> Result<(), &'static str> {
    let mut points = std::collections::BTreeSet::<u32>::new();
    let mut sequences = std::collections::BTreeSet::<String>::new();
    for table in tables {
        for range in &table.ranges {
            if range.last < range.first {
                return Err("range");
            }
            let mut at = range.first;
            loop {
                points.insert(at);
                if at == range.last {
                    break;
                }
                at += 1;
            }
        }
        for cluster in table.sequences.keys() {
            sequences.insert(cluster.clone());
        }
    }
    let mut clusters = Vec::new();
    for point in points {
        clusters.push(scalar(point)?);
    }
    clusters.extend(sequences);
    for cluster in &clusters {
        match intersection.last_column_eligible_cells(cluster) {
            Some(span) => writeln!(out, "last-column {cluster} eligible={span}"),
            None => writeln!(out, "last-column {cluster} eligible=none"),
        }
        .map_err(|_| "write")?;
    }
    Ok(())
}

fn path_name(path: &TerminalPath) -> &'static str {
    match path {
        TerminalPath::Direct => "direct",
        TerminalPath::Ssh => "ssh",
        TerminalPath::Tmux => "tmux",
        TerminalPath::SshTmux => "ssh-tmux",
    }
}

fn scalar(point: u32) -> Result<String, &'static str> {
    char::from_u32(point).map(|ch| ch.to_string()).ok_or("corpus")
}

fn hex_point(value: &Value) -> Result<u32, &'static str> {
    let text = value.as_str().ok_or("corpus")?;
    u32::from_str_radix(text, 16).map_err(|_| "corpus")
}

fn measure_text(measure: &Measure) -> String {
    match measure {
        Measure::Cells(cells) => format!("cells({cells})"),
        Measure::Unsafe => "unsafe".to_owned(),
        Measure::UnsafeCases(cases) => format!(
            "unsafe-cases({start},{non_zero},{concatenation},{last})",
            start = case_text(&cases.start),
            non_zero = case_text(&cases.non_zero),
            concatenation = case_text(&cases.concatenation),
            last = case_text(&cases.last_column)
        ),
    }
}

fn case_text(case: &CaseResult) -> String {
    match case {
        CaseResult::Safe(cells) => format!("safe({cells})"),
        CaseResult::Unsafe(reasons) => format!("unsafe[{list}]", list = reasons.join("+")),
    }
}

fn drawn_text(drawn: &Drawn<'_>) -> String {
    match drawn {
        Drawn::Itself { cluster, span } => format!("itself({cluster},cells={span})"),
        Drawn::Fallback(text) => format!("fallback({text})"),
    }
}

fn placed_text(placed: &Placed<'_>) -> String {
    let at = placed.at;
    match &placed.cell {
        Cell::Head { cluster, span } => format!("H({cluster},cells={span})@{at}"),
        Cell::Continuation => format!("C@{at}"),
        Cell::Fallback(ch) => format!("F{ch}@{at}"),
    }
}
"#
}

fn stage_w11(root: &Path) -> Result<Scratch, String> {
    let scratch = scratch_dir()?;
    // `include_bytes!` is three levels above `src/` (`crates/hoh-width/src` in the repo).
    // A crate placed directly under the scratch root would resolve one directory too high.
    let width = scratch.path.join("crates/hoh-width");
    copy_dir(&root.join("crates/hoh-width/src"), &width.join("src"))?;
    fs::write(width.join("Cargo.toml"), W11_WIDTH_MANIFEST).map_err(|err| err.to_string())?;
    let tables = scratch
        .path
        .join("tests/fixtures/terminal-width/ubuntu-26.04-x86_64");
    fs::create_dir_all(&tables).map_err(|err| err.to_string())?;
    for name in ["direct.json", "ssh.json", "tmux.json", "ssh-tmux.json"] {
        let from = root
            .join("tests/fixtures/terminal-width/ubuntu-26.04-x86_64")
            .join(name);
        fs::copy(&from, tables.join(name)).map_err(|err| format!("{name}: {err}"))?;
    }
    let probe = scratch.path.join("probe");
    fs::create_dir_all(probe.join("src")).map_err(|err| err.to_string())?;
    fs::write(
        probe.join("Cargo.toml"),
        "\
[package]\n\
name = \"w11_probe\"\n\
version = \"0.0.0\"\n\
edition = \"2024\"\n\
rust-version = \"1.99\"\n\
license = \"MIT\"\n\
publish = false\n\
\n\
[[bin]]\n\
name = \"w11_probe\"\n\
path = \"src/main.rs\"\n\
\n\
[dependencies]\n\
hoh-width = { path = \"../crates/hoh-width\" }\n\
serde_json = { version = \"1.0.154\", default-features = false, features = [\"alloc\"] }\n\
\n\
[workspace]\n",
    )
    .map_err(|err| err.to_string())?;
    fs::write(probe.join("src/main.rs"), w11_probe_source()).map_err(|err| err.to_string())?;
    Ok(scratch)
}

fn build_w11(probe: &Path, target: &Path, release: bool) -> Result<(), String> {
    let mut args = vec!["build", "--offline", "--manifest-path"];
    let manifest = probe.join("Cargo.toml");
    let manifest = manifest.to_string_lossy().into_owned();
    args.push(manifest.as_str());
    if release {
        args.push("--release");
    }
    let output = cargo(probe, Some(target), &args)?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first = stderr
            .lines()
            .find(|line| line.contains("error"))
            .unwrap_or("build failed");
        Err(format!("rule=T6 file=width_digest item=build {first}"))
    }
}

fn payload_of(bin: &Path, corpus: &Path) -> Result<Vec<u8>, String> {
    let output = Command::new(bin)
        .arg(corpus)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("rule=T6 file=width_digest item=spawn {err}"))?;
    if !output.status.success() {
        return Err("rule=T6 file=width_digest item=run".to_owned());
    }
    Ok(output.stdout)
}

#[test]
fn test_015_t6_dev_and_release_digests_match() -> Result<(), String> {
    let root = repo_root();
    let staged = stage_w11(&root)?;
    let target = staged.path.join("target");
    let probe = staged.path.join("probe");
    build_w11(&probe, &target, false)?;
    build_w11(&probe, &target, true)?;
    let corpus = root.join("tests/fixtures/terminal-width/corpus.json");
    let dev_started = std::time::Instant::now();
    let dev_bytes = payload_of(&target.join("debug/w11_probe"), &corpus)?;
    let dev_secs = dev_started.elapsed().as_secs_f64();
    let release_started = std::time::Instant::now();
    let release_bytes = payload_of(&target.join("release/w11_probe"), &corpus)?;
    let release_secs = release_started.elapsed().as_secs_f64();
    eprintln!("c2-time dev_s={dev_secs:.3} release_s={release_secs:.3}");
    let dev_hash = sha256_hex(&dev_bytes);
    let release_hash = sha256_hex(&release_bytes);
    if dev_hash != release_hash {
        return Err(format!(
            "rule=T6 file=width_digest item=profile dev={dev_hash} release={release_hash}"
        ));
    }
    let text = String::from_utf8_lossy(&dev_bytes);
    let needle = "itself(\u{4e00},cells=2)";
    if !text.contains(needle)
        || !text.contains("..")
        || !text.contains("H(")
        || !text.contains("cells=")
    {
        return Err("rule=T6 file=width_digest item=grapheme".to_owned());
    }
    // Amendment 10 C2. M4 on the real payload fails here when a section is missing.
    w11_self_check(&text)?;
    let mutated = text.replacen(needle, "itself(\u{4e8c},cells=2)", 1);
    if mutated == text || sha256_hex(mutated.as_bytes()) == dev_hash {
        return Err("rule=T6 file=width_digest item=same-width".to_owned());
    }
    Ok(())
}

fn std_crate_name(name: &str) -> bool {
    name.trim().trim_start_matches("r#") == "std"
}

fn collect_json_strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => out.push(text.clone()),
        Value::Array(items) => {
            for item in items {
                collect_json_strings(item, out);
            }
        }
        Value::Object(map) => {
            for child in map.values() {
                collect_json_strings(child, out);
            }
        }
        _ => {}
    }
}

/// W12(b). Private rustdoc has no `extern crate std` (any rename) and `external_crates` has no std.
fn check_w12_doc(doc: &Value) -> Result<(), String> {
    let mut lines = BTreeSet::new();
    if let Some(map) = doc.get("external_crates").and_then(Value::as_object) {
        for (id, entry) in map {
            let name = entry.get("name").and_then(Value::as_str).unwrap_or("");
            if std_crate_name(name) {
                lines.insert(format!("W12 std: external_crates id={id} name={name}"));
            }
        }
    }
    if let Some(index) = doc.get("index").and_then(Value::as_object) {
        for (key, item) in index {
            let Some(body) = item.pointer("/inner/extern_crate") else {
                continue;
            };
            let name = item.get("name").and_then(Value::as_str).unwrap_or("");
            let mut texts = vec![name.to_owned()];
            collect_json_strings(body, &mut texts);
            if texts.iter().any(|text| std_crate_name(text)) {
                lines.insert(format!("W12 std: extern_crate item={key} name={name}"));
            }
        }
    }
    if lines.is_empty() {
        Ok(())
    } else {
        Err(lines.into_iter().collect::<Vec<_>>().join("\n"))
    }
}

fn external_crate_names(doc: &Value) -> Vec<String> {
    doc.get("external_crates")
        .and_then(Value::as_object)
        .map(|map| {
            map.values()
                .filter_map(|entry| entry.get("name").and_then(Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn path_segments<'a>(paths: &'a serde_json::Map<String, Value>, id: &str) -> Option<Vec<&'a str>> {
    let parts = paths.get(id)?.get("path")?.as_array()?;
    Some(parts.iter().filter_map(Value::as_str).collect())
}

fn joined_path(paths: &serde_json::Map<String, Value>, id: &str) -> Option<String> {
    path_segments(paths, id).map(|segs| segs.join("::"))
}

fn stable_type_path(ty: &Value, paths: &serde_json::Map<String, Value>) -> String {
    if let Some(id) = ty.pointer("/resolved_path/id").and_then(id_key)
        && let Some(text) = joined_path(paths, &id)
    {
        return text;
    }
    ty.pointer("/resolved_path/path")
        .and_then(Value::as_str)
        .unwrap_or("?")
        .to_owned()
}

fn stable_trait_path(trait_obj: &Value, paths: &serde_json::Map<String, Value>) -> String {
    if let Some(id) = trait_obj.get("id").and_then(id_key)
        && let Some(text) = joined_path(paths, &id)
    {
        return text;
    }
    trait_obj
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

fn surface_item_path(
    item: &Value,
    key: &str,
    paths: &serde_json::Map<String, Value>,
) -> Option<String> {
    if let Some(text) = joined_path(paths, key) {
        return Some(text);
    }
    let inner = item.get("inner").and_then(Value::as_object)?;
    if let Some(body) = inner.get("impl") {
        let for_path = stable_type_path(body.get("for").unwrap_or(&Value::Null), paths);
        let trait_path = body
            .get("trait")
            .map(|trait_obj| stable_trait_path(trait_obj, paths))
            .unwrap_or_default();
        if trait_path.is_empty() {
            return Some(format!("impl {for_path}"));
        }
        return Some(format!("impl {trait_path} for {for_path}"));
    }
    if let Some(body) = inner.get("use") {
        let source = body.get("source").and_then(Value::as_str).unwrap_or("?");
        return Some(format!("use {source}"));
    }
    None
}

fn keep_surface_attr(attr: &Value) -> bool {
    let text = attr
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| attr.to_string());
    !text.contains("doc")
}

fn sort_json(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(sort_json).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = serde_json::Map::new();
            for key in keys {
                if let Some(child) = map.get(key) {
                    out.insert(key.clone(), sort_json(child));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn scrub_surface(
    value: &Value,
    index: &serde_json::Map<String, Value>,
    paths: &serde_json::Map<String, Value>,
    depth: usize,
) -> Value {
    if depth > 24 {
        return Value::String("W13-depth".to_owned());
    }
    match value {
        Value::Array(items)
            if !items.is_empty()
                && items
                    .iter()
                    .all(|item| id_key(item).is_some_and(|key| index.contains_key(&key))) =>
        {
            Value::Array(
                items
                    .iter()
                    .map(|id| inline_surface_id(id, index, paths, depth + 1))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| scrub_surface(item, index, paths, depth + 1))
                .collect(),
        ),
        Value::Object(map) => {
            if map.len() == 1
                && let Some(body) = map.get("resolved_path")
            {
                let mut out = serde_json::Map::new();
                out.insert(
                    "resolved_path".to_owned(),
                    scrub_resolved_path(body, index, paths, depth + 1),
                );
                return Value::Object(out);
            }
            let mut out = serde_json::Map::new();
            for (key, child) in map {
                if matches!(
                    key.as_str(),
                    "span"
                        | "id"
                        | "crate_id"
                        | "source"
                        | "docs"
                        | "links"
                        | "deprecation"
                        | "stability"
                        | "const_stability"
                        | "impls"
                ) {
                    continue;
                }
                if key == "attrs" {
                    let Some(attrs) = child.as_array() else {
                        continue;
                    };
                    let kept: Vec<Value> = attrs
                        .iter()
                        .filter(|attr| keep_surface_attr(attr))
                        .cloned()
                        .collect();
                    if !kept.is_empty() {
                        out.insert(key.clone(), Value::Array(kept));
                    }
                    continue;
                }
                if key == "parent" && id_key(child).is_some() {
                    let id = id_key(child).unwrap_or_default();
                    let text = joined_path(paths, &id).unwrap_or(id);
                    out.insert(key.clone(), Value::String(text));
                    continue;
                }
                out.insert(key.clone(), scrub_surface(child, index, paths, depth + 1));
            }
            sort_json(&Value::Object(out))
        }
        other => other.clone(),
    }
}

fn scrub_resolved_path(
    body: &Value,
    index: &serde_json::Map<String, Value>,
    paths: &serde_json::Map<String, Value>,
    depth: usize,
) -> Value {
    let mut out = serde_json::Map::new();
    if let Some(path) = body.get("path") {
        out.insert("path".to_owned(), path.clone());
    }
    if let Some(args) = body.get("args") {
        out.insert("args".to_owned(), scrub_surface(args, index, paths, depth));
    }
    Value::Object(out)
}

fn inline_surface_id(
    id: &Value,
    index: &serde_json::Map<String, Value>,
    paths: &serde_json::Map<String, Value>,
    depth: usize,
) -> Value {
    let key = id_key(id).unwrap_or_default();
    let Some(item) = index.get(&key) else {
        return Value::String(joined_path(paths, &key).unwrap_or(key));
    };
    if item.get("crate_id").and_then(Value::as_u64) != Some(0) {
        return Value::String(joined_path(paths, &key).unwrap_or_else(|| item_name(item)));
    }
    let kind = item
        .get("inner")
        .and_then(Value::as_object)
        .and_then(|map| map.keys().next().cloned())
        .unwrap_or_else(|| "?".to_owned());
    let body = item
        .get("inner")
        .and_then(Value::as_object)
        .and_then(|map| map.values().next());
    let inner = body
        .map(|body| scrub_surface(body, index, paths, depth))
        .unwrap_or(Value::Null);
    let path = joined_path(paths, &key).unwrap_or_else(|| item_name(item));
    serde_json::json!({ "path": path, "kind": kind, "inner": inner })
}

fn render_surface(doc: &Value) -> Result<Value, String> {
    let index = index_of(doc)?;
    let paths = doc
        .get("paths")
        .and_then(Value::as_object)
        .ok_or_else(|| "W13 surface: paths missing".to_owned())?;
    let mut items = Vec::new();
    for (key, item) in index {
        if item.get("crate_id").and_then(Value::as_u64) != Some(0) {
            continue;
        }
        let Some(path) = surface_item_path(item, key, paths) else {
            continue;
        };
        let kind = item
            .get("inner")
            .and_then(Value::as_object)
            .and_then(|map| map.keys().next().cloned())
            .unwrap_or_else(|| "?".to_owned());
        let body = item
            .get("inner")
            .and_then(Value::as_object)
            .and_then(|map| map.values().next());
        let inner = body
            .map(|body| scrub_surface(body, index, paths, 0))
            .unwrap_or(Value::Null);
        items.push(serde_json::json!({
            "path": path,
            "kind": kind,
            "inner": sort_json(&inner),
        }));
    }
    items.sort_by(|left, right| {
        let left_key = format!(
            "{}|{}|{}",
            left.get("path").and_then(Value::as_str).unwrap_or(""),
            left.get("kind").and_then(Value::as_str).unwrap_or(""),
            left.get("inner")
                .map(|value| value.to_string())
                .unwrap_or_default()
        );
        let right_key = format!(
            "{}|{}|{}",
            right.get("path").and_then(Value::as_str).unwrap_or(""),
            right.get("kind").and_then(Value::as_str).unwrap_or(""),
            right
                .get("inner")
                .map(|value| value.to_string())
                .unwrap_or_default()
        );
        left_key.cmp(&right_key)
    });
    Ok(Value::Array(items))
}

const W13_LOCK_HEADER: &str = "\
# Amendment 9
# command: HOH_W13_LOCK_PRINT=1 <width_crate-test> --exact test_t07s4b2_w13_print_surface_lock --nocapture
";

fn surface_lock_text(doc: &Value) -> Result<String, String> {
    let rendered = render_surface(doc)?;
    let folded = fold_long_const_strings(&rendered);
    let json =
        serde_json::to_string_pretty(&folded).map_err(|err| format!("W13 surface: {err}"))?;
    Ok(format!("{W13_LOCK_HEADER}{json}\n"))
}

fn surface_rows(text: &str) -> Result<Vec<Value>, String> {
    let json = text
        .lines()
        .filter(|line| !line.starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    serde_json::from_str(&json).map_err(|err| format!("W13 surface: json: {err}"))
}

fn diff_json(item: &str, field: &str, left: &Value, right: &Value, out: &mut Vec<String>) {
    if left == right {
        return;
    }
    match (left, right) {
        (Value::Object(left_map), Value::Object(right_map)) => {
            let mut keys = BTreeSet::new();
            keys.extend(left_map.keys().cloned());
            keys.extend(right_map.keys().cloned());
            for key in keys {
                diff_json(
                    item,
                    &format!("{field}.{key}"),
                    left_map.get(&key).unwrap_or(&Value::Null),
                    right_map.get(&key).unwrap_or(&Value::Null),
                    out,
                );
            }
        }
        (Value::Array(left_items), Value::Array(right_items))
            if left_items.len() == right_items.len() =>
        {
            for (index, (left_item, right_item)) in
                left_items.iter().zip(right_items.iter()).enumerate()
            {
                diff_json(
                    item,
                    &format!("{field}[{index}]"),
                    left_item,
                    right_item,
                    out,
                );
            }
        }
        _ => out.push(format!("W13 surface: item={item} field={field}")),
    }
}

fn diff_surface(found_text: &str, locked_text: &str) -> Result<(), String> {
    let found = surface_rows(found_text)?;
    let locked = surface_rows(locked_text)?;
    let group = |rows: &[Value]| {
        let mut map: BTreeMap<(String, String), Vec<Value>> = BTreeMap::new();
        for row in rows {
            let path = row
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let kind = row
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            map.entry((path, kind)).or_default().push(row.clone());
        }
        for list in map.values_mut() {
            list.sort_by_key(std::string::ToString::to_string);
        }
        map
    };
    let found_map = group(&found);
    let locked_map = group(&locked);
    let mut keys = BTreeSet::new();
    keys.extend(found_map.keys().cloned());
    keys.extend(locked_map.keys().cloned());
    let mut errors = Vec::new();
    for key in keys {
        let left = found_map.get(&key).map(Vec::as_slice).unwrap_or(&[]);
        let right = locked_map.get(&key).map(Vec::as_slice).unwrap_or(&[]);
        let item = format!("{} {}", key.0, key.1);
        if left.len() != right.len() {
            errors.push(format!("W13 surface: item={item} field=presence"));
            continue;
        }
        for (left_row, right_row) in left.iter().zip(right.iter()) {
            diff_json(
                &item,
                "inner",
                left_row.get("inner").unwrap_or(&Value::Null),
                right_row.get("inner").unwrap_or(&Value::Null),
                &mut errors,
            );
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

fn between_sentinels(text: &str, begin: &str, end: &str, rule: &str) -> Result<String, String> {
    let Some(start) = text.find(begin) else {
        return Err(format!("{rule}: missing {begin}"));
    };
    let rest = &text[start + begin.len()..];
    let Some(stop) = rest.find(end) else {
        return Err(format!("{rule}: missing {end}"));
    };
    let mut body = rest[..stop].trim_matches('\n').to_owned();
    body.push('\n');
    Ok(body)
}

#[test]
fn test_015_w12_private_rustdoc_has_no_std() -> Result<(), String> {
    let (_, private) = rustdoc_pair(&repo_root())?;
    check_w12_doc(&private)?;
    let names = external_crate_names(&private);
    if !names.iter().any(|name| name == "alloc") {
        return Err("W12 std: external_crates missing alloc".to_owned());
    }
    Ok(())
}

#[test]
fn test_t07s4b2_w13_print_surface_lock() -> Result<(), String> {
    if std::env::var_os("HOH_W13_LOCK_PRINT").is_none() {
        return Ok(());
    }
    // Amendment 10 C7. The lock is the private and hidden rustdoc, not the public one.
    let (_, private) = rustdoc_pair(&repo_root())?;
    let body = surface_lock_text(&private)?;
    println!("HOH_W13_LOCK_BEGIN");
    print!("{body}");
    println!("HOH_W13_LOCK_END");
    Ok(())
}

#[test]
fn test_t07s4b2_w13_surface_lock_matches() -> Result<(), String> {
    let path = repo_root().join("tests/fixtures/terminal-width/hoh-width-surface.json");
    if !path.is_file() {
        return Err("W13 surface: lock missing".to_owned());
    }
    // Amendment 10 C7. Same private and hidden document the print test emits.
    let (_, private) = rustdoc_pair(&repo_root())?;
    let rendered = surface_lock_text(&private)?;
    let locked = fs::read_to_string(&path).map_err(|err| format!("W13 surface: {err}"))?;
    if !locked.starts_with(W13_LOCK_HEADER) {
        return Err("W13 surface: header".to_owned());
    }
    diff_surface(&rendered, &locked)?;
    let exe = std::env::current_exe().map_err(|err| format!("W13 surface: {err}"))?;
    let output = Command::new(exe)
        .args([
            "--exact",
            "test_t07s4b2_w13_print_surface_lock",
            "--nocapture",
        ])
        .env("HOH_W13_LOCK_PRINT", "1")
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("W13 surface: regen {err}"))?;
    if !output.status.success() {
        return Err(format!("W13 surface: regen exit {}", output.status));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let regenerated = between_sentinels(
        &stdout,
        "HOH_W13_LOCK_BEGIN",
        "HOH_W13_LOCK_END",
        "W13 surface",
    )?;
    if regenerated != locked {
        return Err("W13 surface: command output differs from the lock file".to_owned());
    }
    Ok(())
}

#[test]
fn test_015_w3_jobs_are_lib_test_release() -> Result<(), String> {
    w3_product().jobs.clone()
}

/// Amendment 10 C6 (R-657). A copy of `hoh-width` whose release build includes one extra file.
/// `compute_w3` already rejects a dep-info file outside the allowed set. The old test called
/// `release_only_dep` (a direct `cargo rustc --emit=dep-info`) and never entered `compute_w3`.
fn stage_w3_release_only(root: &Path) -> Result<Scratch, String> {
    let scratch = scratch_dir()?;
    fs::write(
        scratch.path.join("Cargo.toml"),
        "\
[workspace]\n\
resolver = \"3\"\n\
members = [\"crates/hoh-width\"]\n\
\n\
[workspace.package]\n\
version = \"0.0.0\"\n\
edition = \"2024\"\n\
rust-version = \"1.99\"\n\
license = \"MIT\"\n\
publish = false\n\
\n\
[workspace.lints.rust]\n\
unsafe_code = \"forbid\"\n\
missing_debug_implementations = \"warn\"\n\
unexpected_cfgs = { level = \"warn\", check-cfg = [\"cfg(hoh_clippy_canary)\"] }\n\
\n\
[workspace.lints.clippy]\n\
unwrap_used = \"deny\"\n\
expect_used = \"deny\"\n\
todo = \"deny\"\n\
unimplemented = \"deny\"\n\
dbg_macro = \"deny\"\n\
",
    )
    .map_err(|err| err.to_string())?;
    copy_dir(
        &root.join("crates/hoh-width"),
        &scratch.path.join("crates/hoh-width"),
    )?;
    let tables = scratch
        .path
        .join("tests/fixtures/terminal-width/ubuntu-26.04-x86_64");
    fs::create_dir_all(&tables).map_err(|err| err.to_string())?;
    for name in TABLES {
        let from = root
            .join("tests/fixtures/terminal-width/ubuntu-26.04-x86_64")
            .join(name);
        fs::copy(&from, tables.join(name)).map_err(|err| format!("{name}: {err}"))?;
    }
    let manifest = scratch.path.join("Cargo.toml");
    let manifest_text = manifest.to_string_lossy().into_owned();
    cargo_success(
        &scratch.path,
        Some(&scratch.path.join("lock-target")),
        &[
            "generate-lockfile",
            "--offline",
            "--manifest-path",
            manifest_text.as_str(),
        ],
    )?;
    let lib = scratch.path.join("crates/hoh-width/src/lib.rs");
    let mut text = fs::read_to_string(&lib).map_err(|err| err.to_string())?;
    text.push_str(
        "\n#[cfg(not(debug_assertions))]\nconst _: &[u8] = include_bytes!(\"release-only.bin\");\n",
    );
    fs::write(&lib, text).map_err(|err| err.to_string())?;
    fs::write(
        scratch.path.join("crates/hoh-width/src/release-only.bin"),
        b"x",
    )
    .map_err(|err| err.to_string())?;
    Ok(scratch)
}

/// R-506 / Amendment 10 C6. `compute_w3`'s release job is
/// `cargo build -p hoh-width --lib --release --offline --locked`. Its file
/// verdict prefixes the bullet with the job label, so the line is
/// `release: W3 files: <canonical path>`. The path is the producer's and is
/// not embedded; the rule and the file name are.
#[test]
fn test_015_w3_release_only_include_is_in_release_dep_info() -> Result<(), String> {
    let scratch = stage_w3_release_only(&repo_root())?;
    let verdict = compute_w3(&scratch.path);
    let err = verdict
        .files
        .err()
        .ok_or_else(|| "plant accepted: release dep-info matched the allow-list".to_owned())?;
    // G5b: only the release job may report the file. Comparing the entire
    // verdict also catches extra lib or dev lines with noncanonical paths.
    let bin = scratch.path.join("crates/hoh-width/src/release-only.bin");
    let canon = bin.canonicalize().map_err(|err| err.to_string())?;
    assert_eq!(err, format!("release: W3 files: {}", canon.display()));
    Ok(())
}

#[test]
fn test_015_w2_b3_forms_name_the_bypass() {
    let forms: &[(&str, &str, &str)] = &[
        (
            "continuation",
            "cargo build --workspace --release --locked \\\n --all-features --target wasm32-unknown-unknown\n",
            "W2 selection: --all-features\nW2 selection: --target\nW2 selection: wasm32-unknown-unknown",
        ),
        (
            "quoted",
            "cargo build --workspace --release --locked \"--features=foo\"\n",
            "W2 selection: quoted --features",
        ),
        (
            "double-space",
            "cargo build --workspace --release --locked\ncargo  build --workspace --release --locked\n",
            "W2 selection: cargo build count 2",
        ),
        (
            "cargo-b",
            "cargo b --workspace --release --locked\n",
            "W2 selection: b\nW2 selection: build",
        ),
        (
            "toolchain",
            "cargo +nightly build --workspace --release --locked\n",
            "W2 selection: +nightly",
        ),
        (
            "config",
            "cargo build --workspace --release --locked --config profile.release.lto=true\n",
            "W2 selection: --config\nW2 selection: profile.release.lto",
        ),
        (
            "cargo-env",
            "CARGO_BUILD_TARGET=wasm32-unknown-unknown cargo build --workspace --release --locked\n",
            "W2 selection: CARGO_BUILD_TARGET",
        ),
        (
            "unbalanced",
            "cargo build --workspace --release --locked '\n",
            "W2 selection: unbalanced quote",
        ),
    ];
    for (name, script, exact) in forms {
        let err = must_fail(judge_selection(script), exact);
        record_plant(&format!("w2-b3-{name}.txt"), &err);
    }
}

#[test]
fn test_015_w13_type_grammar_names_the_item() {
    let cases = [
        (
            "alias",
            "pub type R5Hook = fn() -> bool;\n",
            "W4 fn-pointer: item=R5Hook",
        ),
        (
            "field",
            "pub struct R5Hooks { pub adopt: fn() -> bool }\n",
            "W4 fn-pointer: item=R5Hooks.adopt",
        ),
        (
            "variant",
            "pub enum R5Choice { Ask(fn() -> bool) }\n",
            "W4 fn-pointer: item=R5Choice.Ask",
        ),
        (
            "boxed",
            "extern crate alloc;\npub struct R5Boxed(pub alloc::boxed::Box<dyn Fn() -> bool>);\n",
            "W4 closure: item=R5Boxed\nW4 unknown-type: item=R5Boxed type=alloc::boxed::Box",
        ),
        (
            "generic-struct",
            "pub struct R5Hooked<F>(F);\n",
            "W4 generic: item=R5Hooked",
        ),
        (
            "hash",
            "pub struct R5H2;\nimpl core::hash::Hash for R5H2 {\n    fn hash<__S>(&self, state: &mut __S) where __S: core::hash::Hasher { state.write_u8(0); }\n}\n",
            "W4 generic: item=hash",
        ),
    ];
    for (bullet, source, exact) in cases {
        let err = must_fail(check_w4_plant(bullet, source), exact);
        record_plant(&format!("w13-{bullet}.txt"), &err);
    }
}

#[test]
fn test_015_w4_const_generic_names_the_item() {
    let err = check_w4_plant("const-generic", "pub fn f<const A: bool>() {}\n")
        .expect_err("plant accepted: const generic passed W4");
    assert_eq!(err, "W4 generic: item=f");
}

#[test]
fn test_015_r554_temp_parent_is_target_tmpdir() {
    assert_eq!(temp_parent(), PathBuf::from(env!("CARGO_TARGET_TMPDIR")));
}

const W6_RETIREMENT: &[(&str, &str)] = &[
    (
        "tests/fixtures/terminal-width/s4b2-fix1-guard-cases",
        "R-510: dead after the source guard retired; exclusion removed",
    ),
    ("tools/width-nostd", "W6: mirror and width_digest"),
    ("T1-T6/G1/G2", "W1-W5 and W9-W13"),
];

#[test]
fn test_015_r510_guard_fixture_is_retired() {
    let root = repo_root();
    let fixture = root.join("tests/fixtures/terminal-width/s4b2-fix1-guard-cases");
    assert!(
        !fixture.exists(),
        "R-510: fixture still present at {}",
        fixture.display()
    );
    assert!(
        W6_RETIREMENT
            .iter()
            .any(|(path, _)| path.contains("s4b2-fix1-guard-cases")),
        "R-510: retirement table does not name the fixture"
    );
    let embedded = fs::read_to_string(root.join("crates/hoh-width/src/client_tests/embedded.rs"))
        .expect("embedded.rs");
    assert!(
        !embedded.contains("s4b2-fix1-guard-cases"),
        "R-510: exclusion still present"
    );
}

// --- Amendment 10 (DC-T07S4B2 C1–C7, C3+, R-603). Red stubs accept; the tests name the plant. ---

/// Amendment 10. Token forms the C1 lexer accepts in `crates/hoh-width`.
const C1_ACCEPTED_FORMS: &[&str] = &[
    "identifier",
    "keyword",
    "lifetime",
    "punctuation",
    "numeric",
    "string",
    "byte-string",
    "char",
    "byte-char",
    "line-comment",
    "doc-comment",
];

/// Amendment 10. `pub fn` / `pub const` items the C1 lexer finds, qualified by module and impl.
const C2_API_CENSUS: &[&str] = &[
    "ADOPTS_LAST_COLUMN_EXCEPTION",
    "FALLBACK_ASCII",
    "Intersection::cells",
    "Intersection::check_fallback",
    "Intersection::columns",
    "Intersection::draw",
    "Intersection::embedded",
    "Intersection::last_column_eligible_cells",
    "Intersection::last_column_eligible_count",
    "Intersection::layout",
    "Intersection::of",
    "PATHS",
    "PathTable::case_results",
    "classify::CANONICAL_CASES",
    "classify::COLUMNS",
    "classify::CaseResults::all_safe",
    "classify::CaseResults::has_any_unsafe",
    "classify::CaseResults::is_well_formed",
    "classify::CaseResults::union_reasons",
    "classify::ROWS",
    "classify::RULER",
    "classify::classify",
    "classify::classify_cases",
    "classify::decode",
    "classify::encode",
    "classify::live_differs",
    "classify::outer_line",
    "classify::text",
    "compress",
    "embedded::EMBEDDED_PLATFORMS",
    "embedded::build_intersection_adopting",
    "embedded::build_production_intersection",
    "embedded::embedded_table_bytes",
    "embedded::load_embedded_tables",
    "expand",
    "fallback",
    "observed::PathTable::from_measurements_json",
];

/// Amendment 10 C4. sha256 of `scripts/product/release-exe.sh` at 3f10cb185.
const RELEASE_EXE_SHA256: &str = "edd242ed86791f050a70d0a7d80bb5f487ea26ae2f324328cb46c29b43ffcb4c";

/// Amendment 10 C5. Root `Cargo.toml` table headers.
const C5_ROOT_HEADERS: &[&str] = &[
    "workspace",
    "workspace.package",
    "workspace.lints.rust",
    "workspace.lints.clippy",
];

/// Amendment 10 C5. `crates/hoh-width/Cargo.toml` table headers.
const C5_WIDTH_HEADERS: &[&str] = &[
    "package",
    "lib",
    "dependencies",
    "dev-dependencies",
    "lints",
];

// Amendment 10 green bodies. Copied into width_crate.rs after the red commit.

#[derive(Clone)]
struct C1Token {
    line: usize,
    text: String,
    depth: i32,
}

fn c1_ident_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn c1_ident_start(ch: char) -> bool {
    ch.is_ascii_alphabetic() || ch == '_'
}

fn c1_is_ident(text: &str) -> bool {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) if c1_ident_start(first) => chars.all(c1_ident_char),
        _ => false,
    }
}

const C1_SUFFIXES: &[&str] = &[
    "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize", "f32",
    "f64",
];

fn c1_hits(file: &str, src: &str) -> Vec<String> {
    let (tokens, found) = c1_scan(src);
    found
        .into_iter()
        .map(|(line, item)| format!("rule=C1 file={file}:{line} item={item}"))
        .chain(c1_post(&tokens, file))
        .collect()
}

fn c1_pub_items(file: &str, src: &str) -> Result<BTreeSet<String>, String> {
    let (mut tokens, _) = c1_scan(src);
    c1_assign_depth(&mut tokens);
    c1_public_items(file, &tokens)
}

/// Amendment 12 R-752. RED: the open-world census, which never fails an unmodelled `pub`.
fn c2_closed_pub(file: &str, src: &str) -> Result<BTreeSet<String>, String> {
    c1_pub_items(file, src)
}

fn e1_lock() -> std::sync::MutexGuard<'static, ()> {
    static GATE: Mutex<()> = Mutex::new(());
    GATE.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn e1_clip(text: &str) -> String {
    text.chars().take(160).collect()
}

fn e1_first_diff(dev: &[u8], rel: &[u8]) -> String {
    let dev_s = String::from_utf8_lossy(dev);
    let rel_s = String::from_utf8_lossy(rel);
    let mut dev_lines = dev_s.lines();
    let mut rel_lines = rel_s.lines();
    let mut line = 1usize;
    loop {
        match (dev_lines.next(), rel_lines.next()) {
            (None, None) => {
                return format!(
                    "dev_bytes={} rel_bytes={} text_equal_bytes_differ",
                    dev.len(),
                    rel.len()
                );
            }
            (left, right) if left == right => line += 1,
            (left, right) => {
                return format!(
                    "line={line} dev_bytes={} rel_bytes={} dev={:?} rel={:?}",
                    dev.len(),
                    rel.len(),
                    e1_clip(left.unwrap_or("")),
                    e1_clip(right.unwrap_or(""))
                );
            }
        }
    }
}

/// `cargo rustc -p hoh-width --lib --profile {dev|release} -- -Zunpretty=expanded`,
/// with the same nightly mechanism as `ui_glyph_inventory::cargo_rustc`: `RUSTC` is the
/// sibling of `CARGO`, and `RUSTC_BOOTSTRAP` names only `hoh_width`.
fn e1_expand(
    manifest_dir: &Path,
    target_dir: &Path,
    profile: &str,
    locked: bool,
) -> Result<(bool, Vec<u8>, String), String> {
    let cargo = std::env::var_os("CARGO").ok_or("E1 harness: CARGO is not set")?;
    let cargo = PathBuf::from(cargo);
    let rustc = cargo.with_file_name("rustc");
    let manifest = manifest_dir.join("Cargo.toml");
    let mut cmd = Command::new(&cargo);
    cmd.current_dir(manifest_dir)
        .args(["rustc", "--quiet", "--offline", "--manifest-path"])
        .arg(&manifest)
        .args([
            "-p",
            "hoh-width",
            "--lib",
            "--profile",
            profile,
            "--target-dir",
        ])
        .arg(target_dir)
        .args(["--config", "build.rustc-wrapper=\"\""])
        .args(["--config", "build.rustc-workspace-wrapper=\"\""]);
    if locked {
        cmd.arg("--locked");
    }
    cmd.arg("--")
        .arg("--cap-lints=allow")
        .arg("-Zunpretty=expanded")
        .env("RUSTC", &rustc)
        .env("RUSTC_BOOTSTRAP", "hoh_width")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("CARGO_BUILD_RUSTFLAGS")
        .stdin(Stdio::null());
    let output = cmd
        .output()
        .map_err(|err| format!("E1 harness: cargo spawn: {err}"))?;
    let stderr = scrub(&output.stderr);
    let lines: Vec<&str> = stderr.lines().collect();
    let start = lines.len().saturating_sub(12);
    Ok((
        output.status.success(),
        output.stdout,
        lines[start..].join("\n"),
    ))
}

fn e1_compare(
    plant: &str,
    dev: (bool, Vec<u8>, String),
    rel: (bool, Vec<u8>, String),
) -> Result<(), String> {
    let (dev_ok, dev_out, dev_err) = dev;
    let (rel_ok, rel_out, rel_err) = rel;
    // Difference only (R-900). Emptiness and module markers are product premises
    // in `e1_product_judge`, which the product entry calls. Equality is the success.
    if dev_ok && rel_ok && dev_out == rel_out {
        return Ok(());
    }
    if dev_out != rel_out || dev_ok != rel_ok {
        return Err(format!(
            "rule=E1 item={plant} {}",
            e1_first_diff(&dev_out, &rel_out)
        ));
    }
    Err(format!(
        "E1 harness: item={plant} both profiles failed\ndev:\n{dev_err}\nrel:\n{rel_err}"
    ))
}

/// Product premises, then the shared comparison. Plants do not call this.
fn e1_product_judge(
    plant: &str,
    dev: (bool, Vec<u8>, String),
    rel: (bool, Vec<u8>, String),
) -> Result<(), String> {
    let (dev_ok, dev_out, _) = &dev;
    let (rel_ok, rel_out, _) = &rel;
    if *dev_ok && *rel_ok && (dev_out.is_empty() || rel_out.is_empty()) {
        return Err(format!("rule=E1 item={plant} empty expansion"));
    }
    if *dev_ok && *rel_ok && dev_out == rel_out {
        let text = String::from_utf8_lossy(dev_out);
        for marker in E1_MODULE_MARKERS {
            if !text.contains(marker) {
                return Err(format!("rule=E1 item={plant} expansion missing {marker}"));
            }
        }
    }
    e1_compare(plant, dev, rel)
}

const E1_PLANT_MANIFEST: &str = "\
[workspace]\n\
\n\
[package]\n\
name = \"hoh-width\"\n\
version = \"0.0.0\"\n\
edition = \"2024\"\n\
\n\
[lib]\n\
name = \"hoh_width\"\n\
path = \"src/lib.rs\"\n";

fn e1_expansion_difference(plant: &str, src: &str) -> Result<(), String> {
    let _guard = e1_lock();
    let safe: String = plant
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("s4b2f4g-e1-{safe}"));
    fs::create_dir_all(root.join("src")).map_err(|err| format!("E1 harness: {err}"))?;
    fs::write(root.join("Cargo.toml"), E1_PLANT_MANIFEST)
        .map_err(|err| format!("E1 harness: {err}"))?;
    fs::write(root.join("src/lib.rs"), src).map_err(|err| format!("E1 harness: {err}"))?;
    let dev_dir = root.join("target-dev");
    let rel_dir = root.join("target-rel");
    let dev = e1_expand(&root, &dev_dir, "dev", false)?;
    let rel = e1_expand(&root, &rel_dir, "release", false)?;
    e1_compare(plant, dev, rel)
}

fn e1_product_expansion(root: &Path, plant: &str) -> Result<(), String> {
    let _guard = e1_lock();
    let locked = root.join("Cargo.lock").is_file();
    let safe: String = plant
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let base =
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("s4b2f4i-e1-product-{safe}"));
    let dev = e1_expand(root, &base.join("dev"), "dev", locked)?;
    let rel = e1_expand(root, &base.join("release"), "release", locked)?;
    e1_product_judge(plant, dev, rel)
}

fn c1_scan(src: &str) -> (Vec<C1Token>, Vec<(usize, &'static str)>) {
    let chars: Vec<char> = src.chars().collect();
    let mut line_of = vec![1usize; chars.len() + 1];
    let mut line = 1usize;
    for (idx, ch) in chars.iter().enumerate() {
        line_of[idx] = line;
        if *ch == '\n' {
            line += 1;
        }
    }
    line_of[chars.len()] = line;
    let mut tokens = Vec::new();
    let mut hits = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        let at = line_of[i];
        // R-750. A `#!` that is not `#![` is a shebang, at column 0 (consume the line so a
        // quote cannot open a string) and anywhere else (consume the two characters).
        if ch == '#' && chars.get(i + 1) == Some(&'!') && chars.get(i + 2) != Some(&'[') {
            hits.push((at, "shebang"));
            if i == 0 {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                if i < chars.len() && chars[i] == '\n' {
                    i += 1;
                }
            } else {
                i += 2;
            }
            continue;
        }
        if ch.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if ch.is_whitespace() {
            hits.push((at, "non-ascii-ws"));
            i += 1;
            continue;
        }
        if ch == '/' && chars.get(i + 1) == Some(&'/') {
            i += 2;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if ch == '/' && chars.get(i + 1) == Some(&'*') {
            hits.push((at, "block-comment"));
            i = c1_skip_block(&chars, i, &line_of, &mut hits);
            continue;
        }
        if ch == '\'' {
            i = c1_char_or_life(&chars, i, at, &mut hits);
            continue;
        }
        if ch == '"' {
            i = c1_cooked(&chars, i, false, &line_of, &mut hits);
            continue;
        }
        if c1_ident_start(ch) {
            if let Some(next) = c1_prefixed(&chars, i, at, &line_of, &mut hits) {
                i = next;
                continue;
            }
            let start = i;
            i += 1;
            while i < chars.len() && c1_ident_char(chars[i]) {
                i += 1;
            }
            tokens.push(C1Token {
                line: at,
                text: chars[start..i].iter().collect(),
                depth: 0,
            });
            continue;
        }
        if ch.is_ascii_digit() {
            i = c1_number(&chars, i, at, &mut tokens, &mut hits);
            continue;
        }
        if ch == '$' {
            hits.push((at, "dollar"));
            i += 1;
            continue;
        }
        if !ch.is_ascii() {
            hits.push((at, "non-ascii"));
            i += 1;
            continue;
        }
        if let Some(next) = c1_punct(&chars, i, at, &mut tokens) {
            i = next;
            continue;
        }
        hits.push((at, "unknown"));
        i += 1;
    }
    (tokens, hits)
}

fn c1_skip_block(
    chars: &[char],
    mut i: usize,
    line_of: &[usize],
    hits: &mut Vec<(usize, &'static str)>,
) -> usize {
    let mut depth = 0i32;
    while i + 1 < chars.len() {
        if chars[i] == '/' && chars[i + 1] == '*' {
            if depth > 0 {
                hits.push((line_of[i], "block-comment"));
            }
            depth += 1;
            i += 2;
            continue;
        }
        if chars[i] == '*' && chars[i + 1] == '/' {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return i;
            }
            continue;
        }
        i += 1;
    }
    hits.push((line_of[i.min(chars.len())], "unterminated"));
    chars.len()
}

fn c1_prefixed(
    chars: &[char],
    i: usize,
    at: usize,
    line_of: &[usize],
    hits: &mut Vec<(usize, &'static str)>,
) -> Option<usize> {
    let c0 = chars[i];
    let c1 = chars.get(i + 1).copied();
    let c2 = chars.get(i + 2).copied();
    if c0 == 'b' && c1 == Some('r') && matches!(c2, Some('"' | '#')) {
        hits.push((at, "raw-string"));
        return Some(c1_skip_raw(chars, i + 2, line_of, hits));
    }
    if c0 == 'b' && c1 == Some('\'') {
        return Some(c1_one_char(chars, i + 1, at, true, hits));
    }
    if c0 == 'b' && c1 == Some('"') {
        return Some(c1_cooked(chars, i + 1, true, line_of, hits));
    }
    if c0 == 'c' && c1 == Some('r') && matches!(c2, Some('"' | '#')) {
        hits.push((at, "c-string"));
        return Some(c1_skip_raw(chars, i + 2, line_of, hits));
    }
    if c0 == 'c' && c1 == Some('"') {
        hits.push((at, "c-string"));
        return Some(c1_cooked(chars, i + 1, false, line_of, hits));
    }
    if c0 == 'r' && c1 == Some('#') && c2.is_some_and(c1_ident_start) {
        hits.push((at, "raw-ident"));
        let mut j = i + 2;
        while j < chars.len() && c1_ident_char(chars[j]) {
            j += 1;
        }
        return Some(j);
    }
    if c0 == 'r' && matches!(c1, Some('"' | '#')) {
        hits.push((at, "raw-string"));
        return Some(c1_skip_raw(chars, i + 1, line_of, hits));
    }
    None
}

fn c1_skip_raw(
    chars: &[char],
    mut i: usize,
    line_of: &[usize],
    hits: &mut Vec<(usize, &'static str)>,
) -> usize {
    let mut hashes = 0usize;
    while chars.get(i) == Some(&'#') {
        hashes += 1;
        i += 1;
    }
    if chars.get(i) != Some(&'"') {
        hits.push((line_of[i.min(chars.len())], "raw-string"));
        return i.min(chars.len());
    }
    i += 1;
    while i < chars.len() {
        if chars[i] == '"' && (0..hashes).all(|h| chars.get(i + 1 + h) == Some(&'#')) {
            return i + 1 + hashes;
        }
        i += 1;
    }
    hits.push((line_of[chars.len()], "unterminated"));
    chars.len()
}

fn c1_cooked(
    chars: &[char],
    mut i: usize,
    byte: bool,
    line_of: &[usize],
    hits: &mut Vec<(usize, &'static str)>,
) -> usize {
    if chars.get(i) != Some(&'"') {
        hits.push((line_of[i.min(chars.len())], "unterminated"));
        return (i + 1).min(chars.len());
    }
    i += 1;
    while i < chars.len() {
        if chars[i] == '"' {
            return i + 1;
        }
        if chars[i] == '\\' {
            i = c1_escape(chars, i, line_of[i], byte, hits);
            continue;
        }
        i += 1;
    }
    hits.push((line_of[chars.len()], "unterminated"));
    chars.len()
}

fn c1_escape(
    chars: &[char],
    i: usize,
    at: usize,
    byte: bool,
    hits: &mut Vec<(usize, &'static str)>,
) -> usize {
    let Some(next) = chars.get(i + 1).copied() else {
        hits.push((at, "unterminated"));
        return chars.len();
    };
    if next == '\n' {
        return i + 2;
    }
    if next == 'u' {
        if byte {
            hits.push((at, "escape"));
        }
        if chars.get(i + 2) != Some(&'{') {
            hits.push((at, "escape"));
            return i + 2;
        }
        let mut j = i + 3;
        let start = j;
        while j < chars.len() && chars[j].is_ascii_hexdigit() {
            j += 1;
        }
        if j == start || chars.get(j) != Some(&'}') {
            hits.push((at, "escape"));
            return (j + 1).min(chars.len());
        }
        return j + 1;
    }
    if matches!(next, '\\' | '"' | '\'' | 'n' | 'r' | 't' | '0') {
        i + 2
    } else {
        hits.push((at, "escape"));
        i + 2
    }
}

fn c1_char_or_life(
    chars: &[char],
    i: usize,
    at: usize,
    hits: &mut Vec<(usize, &'static str)>,
) -> usize {
    let Some(next) = chars.get(i + 1).copied() else {
        hits.push((at, "unterminated"));
        return chars.len();
    };
    let closed = chars.get(i + 2) == Some(&'\'');
    // R-751. `'r#...` is a raw lifetime. An ordinary `'r` is not.
    if next == 'r' && chars.get(i + 2) == Some(&'#') {
        hits.push((at, "raw-lifetime"));
        let mut j = i + 3;
        while j < chars.len() && c1_ident_char(chars[j]) {
            j += 1;
        }
        return j;
    }
    if next == '\\' || closed || !c1_ident_start(next) {
        return c1_one_char(chars, i, at, false, hits);
    }
    let mut j = i + 1;
    while j < chars.len() && c1_ident_char(chars[j]) {
        j += 1;
    }
    j
}

fn c1_one_char(
    chars: &[char],
    i: usize,
    at: usize,
    byte: bool,
    hits: &mut Vec<(usize, &'static str)>,
) -> usize {
    if chars.get(i) != Some(&'\'') {
        hits.push((at, "unterminated"));
        return (i + 1).min(chars.len());
    }
    let mut j = i + 1;
    if chars.get(j) == Some(&'\\') {
        j = c1_escape(chars, j, at, byte, hits);
    } else if j < chars.len() {
        j += 1;
    }
    if chars.get(j) == Some(&'\'') {
        j + 1
    } else {
        hits.push((at, "unterminated"));
        (j + 1).min(chars.len())
    }
}

fn c1_number(
    chars: &[char],
    i: usize,
    at: usize,
    tokens: &mut Vec<C1Token>,
    hits: &mut Vec<(usize, &'static str)>,
) -> usize {
    let mut j = i;
    if chars.get(i) == Some(&'0') && matches!(chars.get(i + 1), Some('x' | 'b' | 'o')) {
        let kind = chars[i + 1];
        j = i + 2;
        while j < chars.len() {
            let c = chars[j];
            let ok = c == '_'
                || (kind == 'x' && c.is_ascii_hexdigit())
                || (kind == 'b' && (c == '0' || c == '1'))
                || (kind == 'o' && c.is_ascii_digit() && c < '8');
            if !ok {
                break;
            }
            j += 1;
        }
    } else {
        while j < chars.len() && (chars[j].is_ascii_digit() || chars[j] == '_') {
            j += 1;
        }
        if chars.get(j) == Some(&'.') && chars.get(j + 1).is_some_and(|c| c.is_ascii_digit()) {
            j += 1;
            while j < chars.len() && (chars[j].is_ascii_digit() || chars[j] == '_') {
                j += 1;
            }
        }
    }
    if j < chars.len() && c1_ident_start(chars[j]) {
        let start = j;
        while j < chars.len() && c1_ident_char(chars[j]) {
            j += 1;
        }
        let suffix: String = chars[start..j].iter().collect();
        if !C1_SUFFIXES.contains(&suffix.as_str()) {
            hits.push((at, "unknown"));
        }
    }
    tokens.push(C1Token {
        line: at,
        text: chars[i..j].iter().collect(),
        depth: 0,
    });
    j
}

fn c1_punct(chars: &[char], i: usize, at: usize, tokens: &mut Vec<C1Token>) -> Option<usize> {
    let three: String = chars[i..].iter().take(3).collect();
    let two: String = chars[i..].iter().take(2).collect();
    let op = if three == "..=" {
        Some("..=")
    } else if matches!(
        two.as_str(),
        "::" | "->"
            | "=>"
            | ".."
            | "<="
            | ">="
            | "=="
            | "!="
            | "&&"
            | "||"
            | "+="
            | "-="
            | "<<"
            | ">>"
            | "|="
    ) {
        Some(two.as_str())
    } else if "!#%&()*+,-./:;<=>?[]{|}".contains(chars[i]) {
        None
    } else {
        return None;
    };
    let (text, len) = match op {
        Some(text) => (text.to_owned(), text.chars().count()),
        None => (chars[i].to_string(), 1),
    };
    tokens.push(C1Token {
        line: at,
        text,
        depth: 0,
    });
    Some(i + len)
}

fn c1_assign_depth(tokens: &mut [C1Token]) {
    let mut depth = 0i32;
    for tok in tokens.iter_mut() {
        if tok.text == "}" {
            depth -= 1;
        }
        tok.depth = depth;
        if tok.text == "{" {
            depth += 1;
        }
    }
}

fn c1_window(tokens: &[C1Token], at: usize, pattern: &[&str]) -> bool {
    tokens.get(at..at + pattern.len()).is_some_and(|window| {
        window
            .iter()
            .zip(pattern)
            .all(|(tok, want)| tok.text == *want)
    })
}

fn c1_post(tokens: &[C1Token], file: &str) -> Vec<String> {
    let mut owned = tokens.to_vec();
    c1_assign_depth(&mut owned);
    let mut hits = Vec::new();
    for idx in 0..owned.len() {
        if c1_window(&owned, idx, &["#", "[", "cfg", "(", "test", ")", "]"])
            && owned[idx].depth != 0
        {
            hits.push(format!(
                "rule=C1 file={file}:{} item=cfg-test",
                owned[idx].line
            ));
        }
        // R-751. hoh-width has no `#[doc(` attribute, so every `#[doc(` / `#![doc(` is refused.
        if c1_window(&owned, idx, &["#", "[", "doc", "("])
            || c1_window(&owned, idx, &["#", "!", "[", "doc", "("])
        {
            hits.push(format!(
                "rule=C1 file={file}:{} item=doc-hidden",
                owned[idx].line
            ));
        }
    }
    hits
}

fn c1_file_module(file: &str) -> String {
    let norm = file.replace('\\', "/");
    let rest = norm
        .rsplit_once("hoh-width/src/")
        .map(|(_, rest)| rest)
        .unwrap_or(norm.as_str());
    let rest = rest.trim_end_matches(".rs");
    if rest.is_empty() || rest == "lib" {
        String::new()
    } else {
        rest.replace('/', "::")
    }
}

fn c1_scope_name(tokens: &[C1Token], brace: usize) -> Option<String> {
    let depth = tokens[brace].depth;
    let mut buf = Vec::new();
    let mut idx = brace;
    while idx > 0 {
        idx -= 1;
        if tokens[idx].depth != depth {
            break;
        }
        if matches!(tokens[idx].text.as_str(), ";" | "{" | "}") {
            break;
        }
        buf.push(tokens[idx].text.as_str());
    }
    buf.reverse();
    if let Some(at) = buf.iter().position(|tok| *tok == "mod") {
        return buf
            .get(at + 1)
            .copied()
            .filter(|name| c1_is_ident(name))
            .map(str::to_owned);
    }
    let at = buf.iter().position(|tok| *tok == "impl")?;
    if let Some(for_at) = buf.iter().rposition(|tok| *tok == "for") {
        let mut name = None;
        for tok in &buf[for_at + 1..] {
            if c1_is_ident(tok) {
                name = Some((*tok).to_owned());
            }
        }
        return name;
    }
    buf[at + 1..]
        .iter()
        .find(|tok| c1_is_ident(tok))
        .map(|tok| (*tok).to_owned())
}

fn c1_unmodelled_pub(file: &str, line: usize, what: &str) -> String {
    let what = if what.is_empty() { "end" } else { what };
    format!("rule=C2 file={file}:{line} item=unmodelled pub {what}")
}

/// What a `pub` item contributes to the census. `Ok(Some(name))` is a fn or const.
/// `Ok(None)` is a modelled form that is not a census item (struct, enum, mod, use, field).
/// Anything else is an unmodelled token after `pub` (R-752).
fn c1_pub_recorded_name(
    tokens: &[C1Token],
    file: &str,
    idx: usize,
) -> Result<Option<String>, String> {
    let line = tokens[idx].line;
    if tokens[idx].text != "pub" || tokens.get(idx + 1).is_some_and(|next| next.text == "(") {
        return Ok(None);
    }
    let mut cursor = idx + 1;
    let text_at = |at: usize| tokens.get(at).map(|next| next.text.as_str()).unwrap_or("");
    let fail = |at: usize| Err(c1_unmodelled_pub(file, line, text_at(at)));
    if text_at(cursor) == "extern" {
        cursor += 1;
        if text_at(cursor) != "fn" {
            return fail(cursor);
        }
        cursor += 1;
        let name = text_at(cursor);
        if c1_is_ident(name) {
            return Ok(Some(name.to_owned()));
        }
        return fail(cursor);
    }
    if text_at(cursor) == "const" {
        cursor += 1;
        if text_at(cursor) == "unsafe" || text_at(cursor) == "async" {
            cursor += 1;
            if text_at(cursor) == "unsafe" || text_at(cursor) == "async" {
                cursor += 1;
            }
            if text_at(cursor) != "fn" {
                return fail(cursor);
            }
            cursor += 1;
        } else if text_at(cursor) == "fn" {
            cursor += 1;
        }
        let name = text_at(cursor);
        if c1_is_ident(name) {
            return Ok(Some(name.to_owned()));
        }
        return fail(cursor);
    }
    if text_at(cursor) == "unsafe" || text_at(cursor) == "async" {
        while text_at(cursor) == "unsafe" || text_at(cursor) == "async" {
            cursor += 1;
        }
        if text_at(cursor) != "fn" {
            return fail(cursor);
        }
        cursor += 1;
        let name = text_at(cursor);
        if c1_is_ident(name) {
            return Ok(Some(name.to_owned()));
        }
        return fail(cursor);
    }
    match text_at(cursor) {
        "fn" => {
            let name = text_at(cursor + 1);
            if c1_is_ident(name) {
                Ok(Some(name.to_owned()))
            } else {
                fail(cursor + 1)
            }
        }
        "struct" | "enum" | "mod" | "use" => Ok(None),
        other if c1_is_ident(other) => {
            let after = text_at(cursor + 1);
            if matches!(after, ":" | "," | ")" | "<" | ";" | "=") {
                Ok(None)
            } else {
                fail(cursor)
            }
        }
        _ => fail(cursor),
    }
}

fn c1_public_items(file: &str, tokens: &[C1Token]) -> Result<BTreeSet<String>, String> {
    let module = c1_file_module(file);
    let mut scopes: Vec<(String, i32)> = Vec::new();
    let mut items = BTreeSet::new();
    for (idx, tok) in tokens.iter().enumerate() {
        if tok.text == "{"
            && let Some(name) = c1_scope_name(tokens, idx)
        {
            scopes.push((name, tok.depth));
        } else if tok.text == "}" {
            scopes.retain(|scope| scope.1 != tok.depth);
        }
        let Some(name) = c1_pub_recorded_name(tokens, file, idx)? else {
            continue;
        };
        let mut parts = Vec::new();
        if !module.is_empty() {
            parts.push(module.as_str());
        }
        for (scope, outer) in &scopes {
            if tok.depth > *outer {
                parts.push(scope.as_str());
            }
        }
        parts.push(&name);
        items.insert(parts.join("::"));
    }
    Ok(items)
}

fn c5_header_set(text: &str) -> Vec<String> {
    let mut headers = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        let Some(rest) = line.strip_prefix('[') else {
            continue;
        };
        let Some(end) = rest.find(']') else {
            continue;
        };
        headers.push(rest[..end].to_owned());
    }
    headers
}

fn c5_canon(path: &Path) -> Option<PathBuf> {
    path.canonicalize().ok()
}

/// Directories C5 does not enter: canonical `CARGO_TARGET_DIR`, canonical
/// `CARGO_TARGET_TMPDIR`, and the workspace `target/` (cargo's default artifact
/// directory when the variable is unset). A directory that is merely named `target`
/// is not in this list.
fn c5_build_dirs(root: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(value) = std::env::var_os("CARGO_TARGET_DIR")
        && let Some(canon) = c5_canon(Path::new(&value))
    {
        dirs.push(canon);
    }
    if let Some(value) = std::env::var_os("CARGO_TARGET_TMPDIR")
        && let Some(canon) = c5_canon(Path::new(&value))
    {
        dirs.push(canon);
    }
    let workspace_target = root.join("target");
    if let Some(canon) = c5_canon(&workspace_target) {
        dirs.push(canon);
    }
    dirs
}

fn c5_skipped(path: &Path, skip: &[PathBuf]) -> bool {
    if skip.is_empty() {
        return false;
    }
    let canon = c5_canon(path);
    skip.iter()
        .any(|dir| Some(dir) == canon.as_ref() || dir == path)
}

fn c5_walk(root: &Path, skip: &[PathBuf]) -> Result<(), String> {
    fn walk(dir: &Path, skip: &[PathBuf]) -> Result<(), String> {
        let entries =
            fs::read_dir(dir).map_err(|err| format!("rule=C5 item=.cargo/config.toml {err}"))?;
        for entry in entries {
            let entry = entry.map_err(|err| format!("rule=C5 item=.cargo/config.toml {err}"))?;
            let path = entry.path();
            let kind = entry
                .file_type()
                .map_err(|err| format!("rule=C5 item=.cargo/config.toml {err}"))?;
            if kind.is_symlink() {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if kind.is_dir() {
                if name == ".git" || c5_skipped(&path, skip) {
                    continue;
                }
                walk(&path, skip)?;
                continue;
            }
            if (name == "config" || name == "config.toml")
                && path
                    .parent()
                    .and_then(|parent| parent.file_name())
                    .and_then(|parent| parent.to_str())
                    == Some(".cargo")
            {
                return Err("rule=C5 item=.cargo/config.toml".to_owned());
            }
        }
        Ok(())
    }
    walk(root, skip)
}

fn c5_closed_world(root: &Path) -> Result<(), String> {
    c5_walk(root, &c5_build_dirs(root))?;
    let check = |rel: &str, allowed: &[&str]| -> Result<(), String> {
        let text = fs::read_to_string(root.join(rel))
            .map_err(|err| format!("rule=C5 item={rel} {err}"))?;
        for header in c5_header_set(&text) {
            if !allowed.contains(&header.as_str()) {
                return Err(format!("rule=C5 item=[{header}]"));
            }
        }
        Ok(())
    };
    check("Cargo.toml", C5_ROOT_HEADERS)?;
    check("crates/hoh-width/Cargo.toml", C5_WIDTH_HEADERS)?;
    Ok(())
}

fn release_exe_pin(bytes: &[u8]) -> Result<(), String> {
    let got = sha256_hex(bytes);
    if got == RELEASE_EXE_SHA256 {
        Ok(())
    } else {
        Err(format!(
            "rule=C4 file=scripts/product/release-exe.sh item=pin sha256={got}; re-judge the cargo invocation and update the pin"
        ))
    }
}

fn c4_word_hits(text: &str) -> Vec<String> {
    let Ok(cmds) = lex_shell(text) else {
        return Vec::new();
    };
    let mut hits = Vec::new();
    for cmd in &cmds {
        if cmd.words.first().is_some_and(|word| word.text == "export") {
            hits.push("rule=C4 item=export".to_owned());
        }
        if cmd.words.first().is_some_and(|word| word.text == "env") {
            hits.push("rule=C4 item=env".to_owned());
        }
        // `RUSTFLAGS=--cfg plant cargo build` is not a contiguous assignment prefix:
        // the value is split on the space, and `cargo` is a later word. Any assignment
        // in a command that also names cargo is the bypass.
        let mentions_cargo = cmd.words.iter().any(|word| word.text == "cargo");
        if mentions_cargo {
            for word in &cmd.words {
                if !is_env_assignment(word) {
                    continue;
                }
                let name = word.text.split('=').next().unwrap_or("");
                hits.push(format!("rule=C4 item=assignment {name}"));
            }
        }
        let Some(first) = command_after_assignments(cmd).first() else {
            continue;
        };
        if first.text != "cargo" {
            continue;
        }
        for word in command_after_assignments(cmd) {
            if word.quoted {
                hits.push(format!("rule=C4 item=quoted {}", word.text));
            }
        }
    }
    hits
}

/// Section headers and the scalar count the W11 payload must carry (Amendment 12 R-752).
const W11_SELF_CHECK_NEEDLES: &[&str] = &[
    "adopts ",
    "table ",
    "corpus ",
    "line ",
    "last-column ",
    "scalar ",
    "scalars 1112064",
    "scalar-fns ",
    "eligible=",
    "itself(\u{4e00},cells=2)",
    "..",
    "H(",
    "cells=",
];

fn w11_self_check(payload: &str) -> Result<(), String> {
    let mut missing = Vec::new();
    for needle in W11_SELF_CHECK_NEEDLES.iter().copied() {
        if !payload.contains(needle) {
            missing.push(needle);
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "rule=C2 item=self-check missing {}",
            missing.join(",")
        ))
    }
}

fn rustdoc_unstable_args(private: bool) -> Vec<&'static str> {
    let mut args = vec!["-Z", "unstable-options", "--output-format", "json"];
    if private {
        args.push("--document-private-items");
        args.push("--document-hidden-items");
    }
    args
}

/// Amendment 10 R-603. Arc is allowed only on the field Measure::UnsafeCases.
fn arc_is_measure_unsafe_cases(item: &str) -> bool {
    let parts: Vec<&str> = item
        .split(['.', ':'])
        .filter(|part| !part.is_empty() && !part.chars().all(|ch| ch.is_ascii_digit()))
        .collect();
    parts.last().copied() == Some("UnsafeCases") && parts.contains(&"Measure")
}

fn c1_must(file: &str, src: &str, item: &str) -> Vec<String> {
    let prefix = format!("rule=C1 file={file}:");
    let suffix = format!(" item={item}");
    let hits: Vec<String> = c1_hits(file, src)
        .into_iter()
        .filter(|hit| hit.starts_with(&prefix) && hit.ends_with(&suffix))
        .collect();
    assert!(
        hits.iter()
            .any(|hit| hit.starts_with("rule=C1 ") && hit.ends_with(&suffix)),
        "plant accepted: rule=C1 item={item} did not fire ({hits:?})"
    );
    hits
}

#[test]
fn test_t07s4b2_c1_accepted_forms_name_amendment_10() {
    // The lexer does not read `C1_ACCEPTED_FORMS`. Set equality is the pin:
    // dropping, adding or renaming an entry fails by that entry's name.
    let literals = [
        "identifier",
        "keyword",
        "lifetime",
        "punctuation",
        "numeric",
        "string",
        "byte-string",
        "char",
        "byte-char",
        "line-comment",
        "doc-comment",
    ];
    let pinned: BTreeSet<&str> = C1_ACCEPTED_FORMS.iter().copied().collect();
    let want: BTreeSet<&str> = literals.into_iter().collect();
    assert_eq!(literals.len(), C1_ACCEPTED_FORMS.len());
    assert_eq!(want, pinned, "rule=C1 item=accepted-forms");
}

#[test]
fn test_t07s4b2_c1_block_comment_fails() {
    let src = "pub fn cells(&self) {\n    /* /* */ \" */\n    if cfg!(not(debug_assertions)) {}\n    /* \" */\n}\n";
    let hits = c1_must("lib.rs:1", src, "block-comment");
    assert!(
        hits.iter()
            .any(|hit| hit.starts_with("rule=C1 ") && hit.ends_with(" item=block-comment")),
        "plant accepted: rule=C1 item=block-comment did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_c1_cfg_test_inside_item_fails() {
    let src = "impl Intersection {\n    pub fn columns(&self) {\n        #[cfg(test)]\n        const _: () = ();\n        #[cfg(test)]\n        fn r650_shadow() -> bool { false }\n    }\n}\n";
    let hits = c1_must("lib.rs:1", src, "cfg-test");
    assert!(
        hits.iter()
            .any(|hit| hit.starts_with("rule=C1 ") && hit.ends_with(" item=cfg-test")),
        "plant accepted: rule=C1 item=cfg-test did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_c1_raw_string_fails() {
    let src = "const PLANT: &str = r#\"cfg!(not(debug_assertions))\"#;\n";
    let hits = c1_must("lib.rs:1", src, "raw-string");
    assert!(
        hits.iter()
            .any(|hit| hit.starts_with("rule=C1 ") && hit.ends_with(" item=raw-string")),
        "plant accepted: rule=C1 item=raw-string did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_c1_doc_block_comment_fails() {
    let src = "/** hidden */\npub fn f() {}\n";
    let hits = c1_must("lib.rs:1", src, "block-comment");
    assert!(
        hits.iter()
            .any(|hit| hit.starts_with("rule=C1 ") && hit.ends_with(" item=block-comment")),
        "plant accepted: rule=C1 item=block-comment did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_c1_doc_hidden_fails() {
    let src = "#[doc(hidden)]\npub fn r6_cells_with() {}\n";
    let hits = c1_must("lib.rs:1", src, "doc-hidden");
    assert!(
        hits.iter()
            .any(|hit| hit.starts_with("rule=C1 ") && hit.ends_with(" item=doc-hidden")),
        "plant accepted: rule=C1 item=doc-hidden did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_c1_dollar_fails() {
    let src = "macro_rules! mutation_test { ($name:ident) => {}; }\n";
    let hits = c1_must("observed.rs:139", src, "dollar");
    assert!(
        hits.iter()
            .any(|hit| hit.starts_with("rule=C1 ") && hit.ends_with(" item=dollar")),
        "plant accepted: rule=C1 item=dollar did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_c2_probe_lists_scalars_and_cluster_fns() {
    let src = w11_probe_source();
    let mut missing = Vec::new();
    if !src.contains("scalars 1112064") {
        missing.push("scalars 1112064");
    }
    for needle in [
        ".cells(",
        ".columns(",
        ".check_fallback(",
        ".case_results(",
        ".last_column_eligible_count(",
        "fallback(",
    ] {
        if !src.contains(needle) {
            missing.push(needle);
        }
    }
    assert!(
        missing.is_empty(),
        "rule=C2 item=probe missing {}",
        missing.join(",")
    );
}

#[test]
fn test_t07s4b2_c2_self_check_requires_last_column_section() {
    let payload = "scalars 1112064\nitself(\u{4e00},cells=2)\n..\nH(\ncells=\n";
    match w11_self_check(payload) {
        Ok(()) => panic!("plant accepted: payload without eligible= passed the self-check"),
        Err(err) => {
            assert_eq!(
                err,
                "rule=C2 item=self-check missing adopts ,table ,corpus ,line ,last-column ,scalar ,scalar-fns ,eligible="
            );
        }
    }
}

#[test]
fn test_t07s4b2_c2_census_matches_lexer() -> Result<(), String> {
    let root = repo_root();
    let mut found = BTreeSet::new();
    for path in width_sources(&root)? {
        let text = fs::read_to_string(&path).map_err(|err| err.to_string())?;
        let file = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .to_string_lossy()
            .into_owned();
        found.extend(c1_pub_items(&file, &text)?);
    }
    let literals = [
        "ADOPTS_LAST_COLUMN_EXCEPTION",
        "FALLBACK_ASCII",
        "Intersection::cells",
        "Intersection::check_fallback",
        "Intersection::columns",
        "Intersection::draw",
        "Intersection::embedded",
        "Intersection::last_column_eligible_cells",
        "Intersection::last_column_eligible_count",
        "Intersection::layout",
        "Intersection::of",
        "PATHS",
        "PathTable::case_results",
        "classify::CANONICAL_CASES",
        "classify::COLUMNS",
        "classify::CaseResults::all_safe",
        "classify::CaseResults::has_any_unsafe",
        "classify::CaseResults::is_well_formed",
        "classify::CaseResults::union_reasons",
        "classify::ROWS",
        "classify::RULER",
        "classify::classify",
        "classify::classify_cases",
        "classify::decode",
        "classify::encode",
        "classify::live_differs",
        "classify::outer_line",
        "classify::text",
        "compress",
        "embedded::EMBEDDED_PLATFORMS",
        "embedded::build_intersection_adopting",
        "embedded::build_production_intersection",
        "embedded::embedded_table_bytes",
        "embedded::load_embedded_tables",
        "expand",
        "fallback",
        "observed::PathTable::from_measurements_json",
    ];
    let pinned: BTreeSet<&str> = C2_API_CENSUS.iter().copied().collect();
    let want: BTreeSet<&str> = literals.into_iter().collect();
    if literals.len() != C2_API_CENSUS.len() || want != pinned {
        return Err(format!(
            "rule=C2 item=census literals={want:?} pinned={pinned:?}"
        ));
    }
    let got: BTreeSet<&str> = found.iter().map(String::as_str).collect();
    for name in literals {
        if !got.contains(name) {
            return Err(format!("rule=C2 item=census missing {name}"));
        }
    }
    if got != want {
        return Err(format!(
            "rule=C2 item=census found={got:?} literals={want:?}"
        ));
    }
    Ok(())
}

/// Amendment 10 C2. Half B's combined U+E000 plant: `cells` returns `Some(2)` only in release.
/// The exhaustive probe must change the release digest. W10 is not consulted.
#[test]
fn test_t07s4b2_c2_e000_release_only_cells_mismatch() -> Result<(), String> {
    let root = repo_root();
    let staged = stage_w11(&root)?;
    let cells = staged.path.join("crates/hoh-width/src/lib.rs");
    let text = fs::read_to_string(&cells).map_err(|err| err.to_string())?;
    let needle = "pub fn cells(&self, cluster: &str) -> Option<u16> {";
    if !text.contains(needle) {
        return Err("rule=C2 item=U+E000 cells signature missing".to_owned());
    }
    let planted = text.replacen(
        needle,
        "pub fn cells(&self, cluster: &str) -> Option<u16> {\n        if cluster == \"\\u{E000}\" && cfg!(not(debug_assertions)) { return Some(2); }\n",
        1,
    );
    fs::write(&cells, planted).map_err(|err| err.to_string())?;
    let target = staged.path.join("target");
    let probe = staged.path.join("probe");
    build_w11(&probe, &target, false)?;
    build_w11(&probe, &target, true)?;
    let corpus = root.join("tests/fixtures/terminal-width/corpus.json");
    let dev = sha256_hex(&payload_of(&target.join("debug/w11_probe"), &corpus)?);
    let release = sha256_hex(&payload_of(&target.join("release/w11_probe"), &corpus)?);
    if dev == release {
        return Err(
            "plant accepted: U+E000 release-only Some(2) left dev and release digests equal"
                .to_owned(),
        );
    }
    let line =
        format!("rule=T6 file=width_digest item=profile dev={dev} release={release} plant=U+E000");
    eprintln!("{line}");
    Ok(())
}

#[test]
fn test_t07s4b2_c4_pin_rejects_a_changed_script() {
    let bytes = fs::read(repo_root().join("scripts/product/release-exe.sh")).expect("script");
    assert_eq!(
        sha256_hex(&bytes),
        RELEASE_EXE_SHA256,
        "pin is not the bytes at 3f10cb185"
    );
    let mut planted = bytes.clone();
    planted.extend(b"\nexport CARGO_BUILD_TARGET=x86_64-unknown-linux-gnu\n");
    match release_exe_pin(&planted) {
        Ok(()) => panic!("plant accepted: export line passed the release-exe pin"),
        Err(err) => {
            let got = sha256_hex(&planted);
            assert_eq!(
                err,
                format!(
                    "rule=C4 file=scripts/product/release-exe.sh item=pin sha256={got}; re-judge the cargo invocation and update the pin"
                )
            );
        }
    }
}

#[test]
fn test_t07s4b2_c4_word_check_rejects_shell_plants() {
    let plants = [
        (
            "export",
            "export CARGO_BUILD_TARGET=x86_64-unknown-linux-gnu\n",
            "rule=C4 item=export",
        ),
        (
            "command-sub",
            "cargo build$(printf \" --all-features\") --workspace --release --locked\n",
            "rule=C4 item=quoted build",
        ),
        (
            "rustflags",
            "RUSTFLAGS=--cfg plant cargo build --workspace --release --locked\n",
            "rule=C4 item=assignment RUSTFLAGS",
        ),
        (
            "env",
            "env cargo build --workspace --release --locked\n",
            "rule=C4 item=env",
        ),
    ];
    let mut accepted = Vec::new();
    for (name, text, item) in plants {
        let hits = c4_word_hits(text);
        if !hits.iter().any(|hit| hit == item) {
            accepted.push(name);
        }
    }
    assert!(
        accepted.is_empty(),
        "plant accepted: word check missed {}",
        accepted.join(",")
    );
}

#[test]
fn test_t07s4b2_c5_real_headers_are_the_listed_set() {
    let root_literals = [
        "workspace",
        "workspace.package",
        "workspace.lints.rust",
        "workspace.lints.clippy",
    ];
    let width_literals = [
        "package",
        "lib",
        "dependencies",
        "dev-dependencies",
        "lints",
    ];
    let root_pinned: BTreeSet<&str> = C5_ROOT_HEADERS.iter().copied().collect();
    let width_pinned: BTreeSet<&str> = C5_WIDTH_HEADERS.iter().copied().collect();
    assert_eq!(root_literals.len(), C5_ROOT_HEADERS.len());
    assert_eq!(width_literals.len(), C5_WIDTH_HEADERS.len());
    assert_eq!(
        BTreeSet::from(root_literals),
        root_pinned,
        "rule=C5 item=headers file=Cargo.toml"
    );
    assert_eq!(
        BTreeSet::from(width_literals),
        width_pinned,
        "rule=C5 item=headers file=crates/hoh-width/Cargo.toml"
    );
    let root = fs::read_to_string(repo_root().join("Cargo.toml")).expect("root toml");
    let width =
        fs::read_to_string(repo_root().join("crates/hoh-width/Cargo.toml")).expect("width toml");
    let owned =
        |headers: &[&str]| -> Vec<String> { headers.iter().map(|s| (*s).to_owned()).collect() };
    assert_eq!(
        c5_header_set(&root),
        owned(&root_literals),
        "rule=C5 item=headers file=Cargo.toml"
    );
    assert_eq!(
        c5_header_set(&width),
        owned(&width_literals),
        "rule=C5 item=headers file=crates/hoh-width/Cargo.toml"
    );
    // `check_w5` calls `check_w5_patch`, which refuses a real header missing from the allowlist.
    check_w5_patch(&repo_root())
        .unwrap_or_else(|err| panic!("plant accepted: real headers failed the W5 entry ({err})"));
}

fn c5_plant_root(extra_root: &str, cargo_config: bool) -> Result<Scratch, String> {
    let scratch = scratch_dir()?;
    let mut root = workspace_toml("\"crates/hoh-width\"");
    root.push_str(extra_root);
    fs::write(scratch.path.join("Cargo.toml"), root).map_err(|err| err.to_string())?;
    write_width_crate(&scratch.path, width_manifest(), "#![no_std]\n")?;
    if cargo_config {
        let dir = scratch.path.join(".cargo");
        fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
        fs::write(
            dir.join("config.toml"),
            "[source.crates-io]\nreplace-with = \"vendored\"\n",
        )
        .map_err(|err| err.to_string())?;
    }
    Ok(scratch)
}

#[test]
fn test_t07s4b2_c5_subtable_header_fails() -> Result<(), String> {
    let scratch = c5_plant_root(
        "\n[patch.crates-io.unicode-segmentation]\npath = \"missing-vendor\"\n",
        false,
    )?;
    let err = check_w5(&scratch.path).expect_err("plant accepted: subtable header passed C5");
    assert_eq!(err, "rule=C5 item=[patch.crates-io.unicode-segmentation]");
    Ok(())
}

#[test]
fn test_t07s4b2_c5_replace_header_fails() -> Result<(), String> {
    let scratch = c5_plant_root(
        "\n[replace]\n\"unicode-segmentation:1.13.3\" = { path = \"missing-vendor\" }\n",
        false,
    )?;
    let err = check_w5(&scratch.path).expect_err("plant accepted: [replace] passed C5");
    assert_eq!(err, "rule=C5 item=[replace]");
    Ok(())
}

#[test]
fn test_t07s4b2_c5_cargo_config_fails() -> Result<(), String> {
    let scratch = c5_plant_root("", true)?;
    let err = check_w5(&scratch.path).expect_err("plant accepted: .cargo/config.toml passed C5");
    assert_eq!(err, "rule=C5 item=.cargo/config.toml");
    Ok(())
}

#[test]
fn test_t07s4b2_c7_rustdoc_reads_hidden_items() {
    let args = rustdoc_unstable_args(true);
    assert!(
        args.contains(&"--document-private-items"),
        "rule=C7 item=document-private-items {args:?}"
    );
    assert!(
        args.contains(&"--document-hidden-items"),
        "rule=C7 item=document-hidden-items {args:?}"
    );
}

#[test]
fn test_t07s4b2_c7_assoc_const_fn_pointer_fails() {
    // Command: RUSTC_BOOTSTRAP=hoh_width cargo rustdoc --quiet --offline --locked
    //   --manifest-path <plant>/Cargo.toml --lib --target-dir <own> --
    //   --cap-lints=allow -Z unstable-options --output-format json
    //   --document-private-items --document-hidden-items
    // Verbatim index item 57 (assoc const R6_HOOK). format_version 61 is the
    // producer document; this toolchain does not emit 60.
    let doc = g3e_doc(G3E_ITEM_R6_HOOK);
    let err = judge_w4_doc(&doc, false)
        .expect_err("plant accepted: rule=W4 item=R6_HOOK fn-pointer did not fire");
    assert_eq!(err, "W4 fn-pointer: item=R6_HOOK");
}

#[test]
fn test_t07s4b2_c7_impl_generic_fn_bound_fails() {
    // Same rustdoc command as `G3E_ITEM_R6_HOOK`. Verbatim index item 94
    // (impl<F: Fn() -> bool> PartialEq<F> for Intersection). The producer
    // prints `name: null`, so the item in the diagnostic is `?`.
    let doc = g3e_doc(G3E_ITEM_PARTIAL_EQ);
    let err =
        judge_w4_doc(&doc, false).expect_err("plant accepted: rule=W4 item=? generic did not fire");
    assert_eq!(err, "W4 generic: item=?\nW4 unknown-type: item=? type=F");
}

#[test]
fn test_t07s4b2_r603_arc_only_on_measure_unsafe_cases() {
    // Same rustdoc command as `G3E_ITEM_R6_HOOK`. The Arc type is the verbatim
    // `sig.inputs` object of item 97 (`takes_arc`). Id 98 is nested in that
    // object and is not an index key, so `local` stays false.
    let item: Value = serde_json::from_str(G3E_ITEM_TAKES_ARC).expect("item 97");
    let ty = item
        .pointer("/inner/function/sig/inputs/0/1")
        .expect("verbatim Arc type")
        .clone();
    let index = serde_json::Map::new();
    for name in ["Measure.UnsafeCases", "Measure.UnsafeCases.0"] {
        let mut lines = BTreeSet::new();
        walk_type(&ty, name, true, &index, &mut lines);
        assert!(
            lines.is_empty(),
            "Measure::UnsafeCases must stay allowed ({name}): {lines:?}"
        );
    }
    assert!(
        !arc_is_measure_unsafe_cases("takes_arc"),
        "rule=C7 item=takes_arc exemption widened"
    );
    let mut lines = BTreeSet::new();
    walk_type(&ty, "takes_arc", true, &index, &mut lines);
    assert!(
        lines
            .iter()
            .any(|hit| hit == "W4 unknown-type: item=takes_arc type=alloc::sync::Arc"),
        "plant accepted: rule=W4 item=takes_arc unknown-type alloc::sync::Arc did not fire ({lines:?})"
    );
}

/// Amendment 11 D4. A constant `expr` or `value` longer than 256 bytes is stored as
/// `{"sha256","len"}` of that exact string. Shorter strings and other keys stay.
fn fold_long_const_strings(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(fold_long_const_strings).collect()),
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, child) in map {
                let folded = fold_long_const_strings(child);
                if (key == "expr" || key == "value")
                    && let Value::String(text) = &folded
                    && text.len() > 256
                {
                    out.insert(
                        key.clone(),
                        serde_json::json!({
                            "sha256": sha256_hex(text.as_bytes()),
                            "len": text.len(),
                        }),
                    );
                } else {
                    out.insert(key.clone(), folded);
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn d4_planted_rustdoc(expr: &str) -> Value {
    // Planted rustdoc JSON for item 99. The bytes of `expr` are the real rustdoc
    // string quoted under D4_LONG_EXPR. The surface rows are not hand-built:
    // `surface_lock_text` calls `render_surface` and `fold_long_const_strings`,
    // so a long expr is stored at inner.const.expr.
    serde_json::json!({
        "format_version": 61,
        "index": {
            "99": {
                "id": 99,
                "crate_id": 0,
                "name": "UBUNTU_26_04_X86_64_DIRECT",
                "inner": {
                    "constant": {
                        "type": {"primitive": "str"},
                        "const": {
                            "expr": expr,
                            "value": null,
                            "is_literal": true
                        }
                    }
                }
            }
        },
        "paths": {
            "99": {"path": ["hoh_width", "embedded", "UBUNTU_26_04_X86_64_DIRECT"]}
        }
    })
}

fn d4_surface_text(expr: &str) -> String {
    let doc = d4_planted_rustdoc(expr);
    match surface_lock_text(&doc) {
        Ok(text) => text,
        Err(err) => panic!("surface json: {err}"),
    }
}

/// Command: RUSTC_BOOTSTRAP=hoh_width cargo rustdoc --quiet --offline --locked
///   --manifest-path <plant>/Cargo.toml --lib --target-dir <own> --
///   --cap-lints=allow -Z unstable-options --output-format json
///   --document-private-items --document-hidden-items
/// Item LONG (rustdoc id 99) `expr`. 300 `A` bytes between the quotes.
const D4_LONG_EXPR: &str = "b\"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\"";

fn d4_long_expr() -> String {
    D4_LONG_EXPR.to_owned()
}

#[test]
fn test_t07s4b2_d4_long_expr_is_hashed() {
    let expr = d4_long_expr();
    let text = d4_surface_text(&expr);
    let rows = surface_rows(&text).unwrap_or_else(|err| panic!("surface json: {err}"));
    let stored = &rows[0]["inner"]["const"]["expr"];
    let sha = stored.get("sha256").and_then(Value::as_str);
    let len = stored.get("len").and_then(Value::as_u64);
    assert!(
        sha.is_some() && len == Some(expr.len() as u64),
        "plant accepted: rule=D4 item=hoh_width::embedded::UBUNTU_26_04_X86_64_DIRECT stored={stored}"
    );
    assert_eq!(sha.unwrap_or(""), sha256_hex(expr.as_bytes()));
}

#[test]
fn test_t07s4b2_d4_one_byte_expr_fails_naming_the_item() {
    let expr = d4_long_expr();
    let mut changed = expr.clone();
    let at = expr.find('A').expect("plant byte");
    changed.replace_range(at..at + 1, "B");
    let err = diff_surface(&d4_surface_text(&changed), &d4_surface_text(&expr))
        .expect_err("one-byte plant matched the lock");
    assert_eq!(
        err,
        "W13 surface: item=hoh_width::embedded::UBUNTU_26_04_X86_64_DIRECT constant field=inner.const.expr.sha256"
    );
}

// --- Amendment 12 E1 / E2 (R-750..R-753). RED: the plants are still accepted. ---

const E1_SHEBANG: &str = "#!/ \"\nfn prod() {\n    let _ = \"x\";\n    if cfg!(not(debug_assertions)) { let _ = 1; }\n}\n// \"\n";
const E1_NESTED_COMMENT: &str = "fn prod() {\n    /* /* */ \" */\n    if cfg!(not(debug_assertions)) { let _ = 1; }\n    /* \" */\n}\n";
const E1_CFG_FN: &str = "#[cfg(debug_assertions)]\nfn only_dev() {}\nfn caller() { only_dev(); }\n";
const E1_DEBUG_ASSERT: &str = "fn prod() { debug_assert!(true); }\n";
const E1_CFG_ATTR: &str = "#[cfg_attr(not(debug_assertions), inline)]\nfn prod() {}\n";
const E1_GEN2: &str = "const ADOPTS_LAST_COLUMN_EXCEPTION: bool = false;\nfn build_production_intersection() {\n    build_with::<{ ADOPTS_LAST_COLUMN_EXCEPTION == cfg!(debug_assertions) }>();\n}\nfn build_with<const A: bool>() { let _ = A; }\n";

fn e1_must_differ(plant: &str, src: &str) {
    match e1_expansion_difference(plant, src) {
        Err(err) if e1_names_first_difference(&err, plant) => eprintln!("{err}"),
        Err(_) if e1_expected_difference(plant).is_none() => {
            panic!("unregistered E1 plant: {plant} has no expected difference")
        }
        other => panic!("plant accepted: {plant} passed E1 ({other:?})"),
    }
}

#[test]
fn test_t07s4b2_e1_shebang_differs_with_w10_c1_skipped() {
    e1_must_differ("shebang", E1_SHEBANG);
}

#[test]
fn test_t07s4b2_e1_nested_comment_differs_with_w10_c1_skipped() {
    e1_must_differ("nested-comment", E1_NESTED_COMMENT);
}

#[test]
fn test_t07s4b2_e1_cfg_debug_assertions_fn_differs() {
    e1_must_differ("cfg-debug-assertions", E1_CFG_FN);
}

#[test]
fn test_t07s4b2_e1_debug_assert_differs() {
    e1_must_differ("debug-assert", E1_DEBUG_ASSERT);
}

#[test]
fn test_t07s4b2_e1_gen2_differs() {
    e1_must_differ("gen2", E1_GEN2);
}

#[test]
fn test_t07s4b2_e1_cfg_attr_reports() {
    e1_must_differ("cfg-attr", E1_CFG_ATTR);
}

/// Amendment 15 R-1011. Each line is the product error from the red-head run
/// of that plant (`fix4j/slot1-test_t07s4b2_e1_*.log`).
fn e1_expected_difference(plant: &str) -> Option<&'static str> {
    match plant {
        "shebang" => Some(
            r##"rule=E1 item=shebang line=6 dev_bytes=158 rel_bytes=157 dev="fn prod() { let _ = \"x\"; if false { let _ = 1; } }" rel="fn prod() { let _ = \"x\"; if true { let _ = 1; } }""##,
        ),
        "nested-comment" => Some(
            r##"rule=E1 item=nested-comment line=7 dev_bytes=168 rel_bytes=167 dev="    if false { let _ = 1; }" rel="    if true { let _ = 1; }""##,
        ),
        "cfg-debug-assertions" => Some(
            r##"rule=E1 item=cfg-debug-assertions line=5 dev_bytes=141 rel_bytes=124 dev="fn only_dev() {}" rel="fn caller() { only_dev(); }""##,
        ),
        "debug-assert" => Some(
            r##"rule=E1 item=debug-assert line=6 dev_bytes=204 rel_bytes=205 dev="    if true {" rel="    if false {""##,
        ),
        "gen2" => Some(
            r##"rule=E1 item=gen2 line=7 dev_bytes=294 rel_bytes=295 dev="    build_with::<{ ADOPTS_LAST_COLUMN_EXCEPTION == true }>();" rel="    build_with::<{ ADOPTS_LAST_COLUMN_EXCEPTION == false }>();""##,
        ),
        "cfg-attr" => Some(
            r##"rule=E1 item=cfg-attr line=5 dev_bytes=109 rel_bytes=119 dev="fn prod() {}" rel="#[inline]""##,
        ),
        _ => None,
    }
}

fn e1_names_first_difference(err: &str, plant: &str) -> bool {
    e1_expected_difference(plant).is_some_and(|line| err == line)
}

#[test]
fn test_t07s4b2_g3a_e1_plants_name_the_first_difference() {
    let plants = [
        ("shebang", E1_SHEBANG),
        ("nested-comment", E1_NESTED_COMMENT),
        ("cfg-debug-assertions", E1_CFG_FN),
        ("debug-assert", E1_DEBUG_ASSERT),
        ("gen2", E1_GEN2),
        ("cfg-attr", E1_CFG_ATTR),
    ];
    for (plant, src) in plants {
        let err = match e1_expansion_difference(plant, src) {
            Err(err) => err,
            Ok(()) => panic!("plant accepted: {plant} passed E1 (Ok(()))"),
        };
        assert!(
            e1_names_first_difference(&err, plant),
            "plant accepted: {plant} did not name the first difference ({err})"
        );
    }
}

/// A plant with no dev/release difference must not satisfy the E1 negative.
/// On the pre-G3b head the marker premise produces an E1 error and
/// `e1_must_differ` accepts it.
#[test]
fn test_t07s4b2_g3a_no_difference_must_not_satisfy_e1_must_differ() {
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        e1_must_differ("nodiff-helper", "fn prod() {}\n");
    }));
    let payload = caught.expect_err("e1_must_differ accepted a no-difference plant");
    let text = payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .unwrap_or("");
    assert_eq!(text, "plant accepted: nodiff-helper passed E1 (Ok(()))");
}

#[test]
fn test_t07s4b2_g3b_no_difference_plant_is_equal() {
    // A plant with no dev/release difference is not an E1 failure. On the
    // pre-G3b head the marker premise rejects it anyway.
    match e1_expansion_difference("no-diff", "fn prod() {}\n") {
        Ok(()) => {}
        Err(err) => panic!("no-difference plant failed E1 ({err})"),
    }
}

/// Module markers of the unplanted hoh-width expansion, one line each.
/// Command: `RUSTC_BOOTSTRAP=hoh_width cargo rustc --quiet --offline --locked -p hoh-width --lib --profile dev -- --cap-lints=allow -Zunpretty=expanded`
/// (release is the same command with `--profile release`; both are `e1_expand`).
const E1_MODULE_MARKERS: [&str; 5] = [
    "pub mod classify {",
    "pub mod embedded {",
    "pub mod observed {",
    "mod width_serde {",
    "mod client_tests {",
];

#[test]
fn test_t07s4b2_e1_empty_expansion_is_refused() {
    let err = e1_product_judge(
        "blank-side",
        (true, Vec::new(), String::new()),
        (true, Vec::new(), String::new()),
    )
    .expect_err("plant accepted: two empty expansions passed E1");
    assert_eq!(err, "rule=E1 item=blank-side empty expansion");
    let err = e1_product_judge(
        "blank-dev",
        (true, Vec::new(), String::new()),
        (true, b"fn prod() {}\n".to_vec(), String::new()),
    )
    .expect_err("plant accepted: an empty dev expansion passed E1");
    assert_eq!(err, "rule=E1 item=blank-dev empty expansion");
}

#[test]
fn test_t07s4b2_e1_module_markers_are_required() {
    let literals = [
        "pub mod classify {",
        "pub mod embedded {",
        "pub mod observed {",
        "mod width_serde {",
        "mod client_tests {",
    ];
    let pinned: BTreeSet<&str> = E1_MODULE_MARKERS.iter().copied().collect();
    let want: BTreeSet<&str> = literals.into_iter().collect();
    assert_eq!(literals.len(), E1_MODULE_MARKERS.len());
    assert_eq!(want, pinned, "rule=E1 item=module-markers");
    // Amendment 15 G4c (R-1001). One planted copy per marker. Each copy is
    // missing exactly that module. Each goes through e1_product_expansion.
    // The decls are the modules whose expanded text contains the markers.
    let decls = [
        "pub mod classify {}",
        "pub mod embedded {}",
        "pub mod observed {}",
        "mod width_serde {}",
        "mod client_tests {}",
    ];
    assert_eq!(decls.len(), E1_MODULE_MARKERS.len());
    for (skip, marker) in E1_MODULE_MARKERS.iter().enumerate() {
        let scratch = scratch_dir().expect("scratch");
        fs::create_dir_all(scratch.path.join("src")).expect("src");
        fs::write(scratch.path.join("Cargo.toml"), E1_PLANT_MANIFEST).expect("toml");
        let lib: String = decls
            .iter()
            .enumerate()
            .filter(|(index, _)| *index != skip)
            .map(|(_, decl)| format!("{decl}\n"))
            .collect();
        fs::write(scratch.path.join("src/lib.rs"), lib).expect("lib");
        let plant = format!("drop-{skip}");
        let err = e1_product_expansion(&scratch.path, &plant).expect_err(&format!(
            "plant accepted: expansion missing {marker} passed E1"
        ));
        assert_eq!(
            err,
            format!("rule=E1 item={plant} expansion missing {marker}")
        );
    }
}

#[test]
fn test_t07s4b2_r850_w5_direct_deps_are_literals() {
    let literals = ["serde", "serde_json", "unicode-segmentation"];
    let pinned: BTreeSet<&str> = W5_DIRECT_DEPS.iter().copied().collect();
    let want: BTreeSet<&str> = literals.into_iter().collect();
    assert_eq!(literals.len(), W5_DIRECT_DEPS.len());
    assert_eq!(want, pinned, "rule=W5 item=direct-deps");
    for name in literals {
        let scratch = scratch_dir().expect("scratch");
        let mut root_toml = workspace_toml("\"crates/hoh-width\"");
        root_toml.push_str(&format!(
            "\n[patch.crates-io]\n{name} = {{ path = \"missing\" }}\n"
        ));
        fs::write(scratch.path.join("Cargo.toml"), &root_toml).expect("toml");
        write_width_crate(&scratch.path, width_manifest(), width_lib()).expect("width");
        let err = check_w5(&scratch.path)
            .expect_err(&format!("plant accepted: patch of {name} passed check_w5"));
        assert_eq!(
            err,
            format!("W5 source: patch crate={name}"),
            "mutant dropping {name} was not killed through check_w5"
        );
    }
}

#[test]
fn test_t07s4b2_r851_check_w5_refuses_non_registry_source() {
    // `evil` stays outside the workspace directory. Cargo treats an in-workspace
    // path dependency as a member, and that fails the closure bullet before sources.
    let scratch = scratch_dir().expect("scratch");
    let root = scratch.path.join("ws");
    fs::create_dir_all(&root).expect("ws");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = \"3\"\nmembers = [\"crates/hoh-width\", \"tools/width-oracle\"]\n\n[workspace.lints.rust]\nunsafe_code = \"forbid\"\n",
    )
    .expect("workspace");
    let manifest = width_manifest().replacen(
        "[lints]\n",
        "evil = { path = \"../../../evil\" }\n\n[lints]\n",
        1,
    );
    write_width_crate(&root, &manifest, width_lib()).expect("width");
    let oracle = root.join("tools/width-oracle");
    fs::create_dir_all(oracle.join("src")).expect("oracle dir");
    fs::write(
        oracle.join("Cargo.toml"),
        "[package]\nname = \"hoh-width-oracle\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[lib]\npath = \"src/lib.rs\"\n",
    )
    .expect("oracle toml");
    fs::write(oracle.join("src/lib.rs"), "#![no_std]\n").expect("oracle lib");
    let evil = scratch.path.join("evil");
    fs::create_dir_all(evil.join("src")).expect("evil dir");
    fs::write(
        evil.join("Cargo.toml"),
        "[package]\nname = \"evil\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[lib]\npath = \"src/lib.rs\"\n",
    )
    .expect("evil toml");
    fs::write(evil.join("src/lib.rs"), "#![no_std]\n").expect("evil lib");
    let err =
        check_w5(&root).expect_err("plant accepted: non-registry path source passed check_w5");
    assert_eq!(err, "W5 source: crate=evil source=path");
}

#[test]
fn test_t07s4b2_e1_unplanted_library_matches() {
    match e1_product_expansion(&repo_root(), "unplanted") {
        Ok(()) => {}
        Err(err) => panic!("plant accepted: unplanted E1 did not match ({err})"),
    }
}

#[test]
fn test_t07s4b2_r750_shebang_fails_c1_and_does_not_hide_cfg() {
    let hits = token_violations("embedded.rs", E1_SHEBANG);
    assert!(
        hits.iter()
            .any(|hit| hit == "rule=C1 file=embedded.rs:1 item=shebang"),
        "plant accepted: rule=C1 file=embedded.rs:1 item=shebang did not fire ({hits:?})"
    );
    assert!(
        hits.iter()
            .any(|hit| hit == "rule=T4 file=embedded.rs item=prod"),
        "plant accepted: rule=T4 file=embedded.rs item=prod did not fire ({hits:?})"
    );
    eprintln!("{}", hits.join("\n"));
}

#[test]
fn test_t07s4b2_r750_inner_attribute_is_not_a_shebang() {
    let src = "#![no_std]\n#![forbid(unsafe_code)]\npub fn f() {}\n";
    let hits = c1_hits("lib.rs", src);
    assert!(
        hits.iter().all(|hit| !hit.contains("item=shebang")),
        "#![ was refused ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_r750_mid_file_hash_bang_fails_c1() {
    let src = "fn f() { let _ = 1; #! let _ = 2; }\n";
    let hits = c1_must("lib.rs", src, "shebang");
    assert!(
        hits.iter()
            .any(|hit| hit.starts_with("rule=C1 ") && hit.ends_with(" item=shebang")),
        "plant accepted: rule=C1 item=shebang did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_r751_nbsp_outside_string_fails_c1() {
    let src = "fn f() { let\u{00a0}x = 1; }\n";
    let hits = c1_must("lib.rs", src, "non-ascii-ws");
    assert!(
        hits.iter()
            .any(|hit| hit.starts_with("rule=C1 ") && hit.ends_with(" item=non-ascii-ws")),
        "plant accepted: rule=C1 item=non-ascii-ws did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_r751_line_separator_outside_string_fails_c1() {
    let src = "fn f() { let\u{2028}x = 1; }\n";
    let hits = c1_must("lib.rs", src, "non-ascii-ws");
    assert!(
        hits.iter()
            .any(|hit| hit.starts_with("rule=C1 ") && hit.ends_with(" item=non-ascii-ws")),
        "plant accepted: rule=C1 item=non-ascii-ws did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_r751_raw_lifetime_fails_c1() {
    let src = "fn f<'r#a>(_: &'r#a u8) {}\n";
    let hits = c1_must("lib.rs", src, "raw-lifetime");
    assert!(
        hits.iter()
            .any(|hit| hit.starts_with("rule=C1 ") && hit.ends_with(" item=raw-lifetime")),
        "plant accepted: rule=C1 item=raw-lifetime did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_r751_doc_hidden_trailing_comma_fails_c1() {
    let src = "#[doc(hidden,)]\npub fn f() {}\n";
    let hits = c1_must("lib.rs", src, "doc-hidden");
    assert!(
        hits.iter()
            .any(|hit| hit.starts_with("rule=C1 ") && hit.ends_with(" item=doc-hidden")),
        "plant accepted: rule=C1 item=doc-hidden did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_r751_doc_alias_hidden_fails_c1() {
    let src = "#[doc(alias = \"x\", hidden)]\npub fn f() {}\n";
    let hits = c1_must("lib.rs", src, "doc-hidden");
    assert!(
        hits.iter()
            .any(|hit| hit.starts_with("rule=C1 ") && hit.ends_with(" item=doc-hidden")),
        "plant accepted: rule=C1 item=doc-hidden did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_r751_inner_doc_hidden_fails_c1() {
    let src = "#![doc(hidden)]\n";
    let hits = c1_must("lib.rs", src, "doc-hidden");
    assert!(
        hits.iter()
            .any(|hit| hit.starts_with("rule=C1 ") && hit.ends_with(" item=doc-hidden")),
        "plant accepted: rule=C1 item=doc-hidden did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_r752_extern_and_const_unsafe_are_modelled() {
    let src = "pub extern \"C\" fn exported() {}\npub extern fn plain() {}\npub const unsafe fn both() {}\n";
    let items =
        c2_closed_pub("lib.rs", src).expect("plant accepted: modelled pub forms were refused");
    assert!(
        items.contains("exported"),
        "plant accepted: pub extern \"C\" fn passed C2 ({items:?})"
    );
    assert!(
        items.contains("plain"),
        "plant accepted: pub extern fn passed C2 ({items:?})"
    );
    assert!(
        items.contains("both"),
        "plant accepted: pub const unsafe fn passed C2 ({items:?})"
    );
    assert!(
        !items.iter().any(|name| name == "unsafe"),
        "plant accepted: pub const unsafe fn recorded as unsafe ({items:?})"
    );
}

#[test]
fn test_t07s4b2_r752_unmodelled_pub_type_fails() {
    match c2_closed_pub("lib.rs", "pub type Alias = u8;\n") {
        Err(err) => {
            assert_eq!(err, "rule=C2 file=lib.rs:1 item=unmodelled pub type");
        }
        other => panic!("plant accepted: pub type passed C2 ({other:?})"),
    }
}

#[test]
fn test_t07s4b2_r752_unmodelled_pub_static_fails() {
    match c2_closed_pub("lib.rs", "pub static VALUE: u8 = 1;\n") {
        Err(err) => {
            assert_eq!(err, "rule=C2 file=lib.rs:1 item=unmodelled pub static");
        }
        other => panic!("plant accepted: pub static passed C2 ({other:?})"),
    }
}

fn w11_complete_payload() -> String {
    [
        "adopts false",
        "table direct 004E00..004E00 x Safe Itself",
        "corpus x Itself",
        "line demo 1",
        "last-column x eligible=1",
        "scalar 004E00 cells=Some(2) columns=2 el=None drawn=Itself cases=1 fb=\"<U+4E00>\"",
        "scalars 1112064",
        "scalar-fns check=0 count=1",
        "itself(\u{4e00},cells=2)",
        "..",
        "H(",
        "cells=",
    ]
    .join("\n")
}

#[test]
fn test_t07s4b2_r752_self_check_one_mutant_per_assertion() {
    let literals = [
        "adopts ",
        "table ",
        "corpus ",
        "line ",
        "last-column ",
        "scalar ",
        "scalars 1112064",
        "scalar-fns ",
        "eligible=",
        "itself(\u{4e00},cells=2)",
        "..",
        "H(",
        "cells=",
    ];
    let pinned: BTreeSet<&str> = W11_SELF_CHECK_NEEDLES.iter().copied().collect();
    let want: BTreeSet<&str> = literals.into_iter().collect();
    assert_eq!(literals.len(), W11_SELF_CHECK_NEEDLES.len());
    assert_eq!(want, pinned, "rule=C2 item=self-check needles");
    let payload = w11_complete_payload();
    w11_self_check(&payload).unwrap_or_else(|err| {
        panic!("plant accepted: complete W11 payload failed the self-check ({err})")
    });
    for needle in literals {
        let mutated = payload.replace(needle, "REMOVED");
        assert_ne!(mutated, payload, "needle absent from the fixture: {needle}");
        let err = match w11_self_check(&mutated) {
            Err(err) => err,
            Ok(()) => {
                panic!("plant accepted: mutant dropping {needle:?} passed the self-check")
            }
        };
        // R-1008. The expected missing list is the test's own literals, not the
        // constant under test. The literal order matches the needle order, so the
        // error text stays the product's.
        let missing: Vec<&str> = literals
            .iter()
            .copied()
            .filter(|one| !mutated.contains(one))
            .collect();
        assert_eq!(
            err,
            format!("rule=C2 item=self-check missing {}", missing.join(",")),
            "mutant dropping {needle:?} was not killed"
        );
    }
}

#[test]
fn test_t07s4b2_r752_write_scalars_records_fallback_text() {
    let src = w11_probe_source();
    assert!(
        src.contains("fb={fb:?}"),
        "plant accepted: write_scalars records only the fallback length"
    );
    assert!(
        !src.contains("fallback(&cluster).len()"),
        "plant accepted: write_scalars records only the fallback length"
    );
}

#[test]
fn test_t07s4b2_r753_non_registry_source_fails() {
    // Command: git init -q && git add && git -c user.email=hoh-width@example.invalid
    //   -c user.name=hoh-width commit -q -m plant
    // Command: cargo metadata --format-version 1 --manifest-path <plant>/Cargo.toml
    //   (no --offline: a fresh file:// git dependency is not in the cargo git db)
    // The source field cargo prints is the property. It is not copied into this file.
    let scratch = scratch_dir().expect("scratch");
    let meta = g3e_evil_git_metadata(&scratch.path).expect("git metadata");
    let source = meta["packages"]
        .as_array()
        .and_then(|packages| {
            packages
                .iter()
                .find(|pkg| pkg["name"].as_str() == Some("evil"))
        })
        .and_then(|pkg| pkg["source"].as_str())
        .expect("producer source for evil");
    let err = check_w5_sources(&scratch.path.join("ws"), &meta)
        .expect_err("plant accepted: non-registry git source passed W5");
    assert_eq!(err, format!("W5 source: crate=evil source={source}"));
}

#[test]
fn test_t07s4b2_r753_nested_directory_named_target_is_not_skipped() {
    let scratch = scratch_dir().expect("scratch");
    let dir = scratch.path.join("nested/target/.cargo");
    fs::create_dir_all(&dir).expect("dir");
    fs::write(dir.join("config.toml"), "[build]\n").expect("config");
    let err =
        c5_walk(&scratch.path, &[]).expect_err("plant accepted: nested target config passed C5");
    assert_eq!(err, "rule=C5 item=.cargo/config.toml");
}

#[test]
fn test_t07s4b2_r753_canonical_build_dir_is_skipped() {
    let scratch = scratch_dir().expect("scratch");
    let build = scratch.path.join("in-repo-target");
    fs::create_dir_all(build.join(".cargo")).expect("dir");
    fs::write(build.join(".cargo/config.toml"), "[build]\n").expect("config");
    let canon = build.canonicalize().expect("canon");
    c5_walk(&scratch.path, &[canon])
        .unwrap_or_else(|err| panic!("plant accepted: canonical build dir was walked ({err})"));
}

fn g3e_doc(item_json: &str) -> Value {
    let item: Value =
        serde_json::from_str(item_json).unwrap_or_else(|err| panic!("rustdoc item json: {err}"));
    let id = item
        .get("id")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .to_string();
    // Amendment 15 R-1012. judge_w4_doc reads includes_private only when
    // private_items is true, and every caller here passes false. paths is read
    // only by serde_trait_allowed. These items spell Deref, PartialEq and Arc
    // inline, and none of them is Serialize or Deserialize, so a missing paths
    // object is the same refusal as {}.
    serde_json::json!({
        "format_version": 61,
        "index": { id: item }
    })
}

/// Command: `RUSTC_BOOTSTRAP=hoh_width cargo rustdoc --quiet --offline --locked --manifest-path <plant>/Cargo.toml --lib --target-dir <own> -- --cap-lints=allow -Z unstable-options --output-format json --document-private-items --document-hidden-items`
/// Verbatim rustdoc index item 55 (`impl Deref for Plant`).
const G3E_ITEM_DEREF: &str = r#"{"id":55,"crate_id":0,"name":null,"span":{"filename":"src/lib.rs","begin":[6,1],"end":[11,2]},"visibility":"default","docs":null,"links":{},"attrs":[],"deprecation":null,"stability":null,"const_stability":null,"inner":{"impl":{"is_unsafe":false,"generics":{"params":[],"where_predicates":[]},"provided_trait_methods":[],"trait":{"path":"Deref","id":42,"args":null},"for":{"resolved_path":{"path":"Plant","id":0,"args":null}},"items":[53,54],"is_negative":false,"is_synthetic":false,"blanket_impl":null}}}"#;

/// Same command. Verbatim rustdoc index item 57 (assoc const `R6_HOOK`).
const G3E_ITEM_R6_HOOK: &str = r#"{"id":57,"crate_id":0,"name":"R6_HOOK","span":{"filename":"src/lib.rs","begin":[16,5],"end":[16,37]},"visibility":"public","docs":null,"links":{},"attrs":[],"deprecation":null,"stability":null,"const_stability":null,"inner":{"assoc_const":{"type":{"function_pointer":{"sig":{"inputs":[],"output":null,"is_c_variadic":false},"generic_params":[],"header":{"is_const":false,"is_unsafe":false,"is_async":false,"abi":"Rust"}}},"value":"dummy","default_unstable":null}}}"#;

/// Same command. Verbatim rustdoc index item 94 (`impl<F: Fn() -> bool> PartialEq<F>`).
const G3E_ITEM_PARTIAL_EQ: &str = r#"{"id":94,"crate_id":0,"name":null,"span":{"filename":"src/lib.rs","begin":[23,1],"end":[27,2]},"visibility":"default","docs":null,"links":{},"attrs":[],"deprecation":null,"stability":null,"const_stability":null,"inner":{"impl":{"is_unsafe":false,"generics":{"params":[{"name":"F","kind":{"type":{"bounds":[{"trait_bound":{"trait":{"path":"Fn","id":95,"args":{"parenthesized":{"inputs":[],"output":{"primitive":"bool"}}}},"generic_params":[],"modifier":"none"}}],"default":null,"is_synthetic":false}}}],"where_predicates":[]},"provided_trait_methods":["ne"],"trait":{"path":"PartialEq","id":96,"args":{"angle_bracketed":{"args":[{"type":{"generic":"F"}}],"constraints":[]}}},"for":{"resolved_path":{"path":"Intersection","id":76,"args":null}},"items":[93],"is_negative":false,"is_synthetic":false,"blanket_impl":null}}}"#;

/// Same command. Verbatim rustdoc index item 97 (`fn takes_arc`).
const G3E_ITEM_TAKES_ARC: &str = r#"{"id":97,"crate_id":0,"name":"takes_arc","span":{"filename":"src/lib.rs","begin":[29,1],"end":[31,2]},"visibility":"public","docs":null,"links":{},"attrs":[],"deprecation":null,"stability":null,"const_stability":null,"inner":{"function":{"sig":{"inputs":[["value",{"resolved_path":{"path":"alloc::sync::Arc","id":98,"args":{"angle_bracketed":{"args":[{"type":{"primitive":"u8"}}],"constraints":[]}}}}]],"output":null,"is_c_variadic":false},"generics":{"params":[],"where_predicates":[]},"header":{"is_const":false,"is_unsafe":false,"is_async":false,"abi":"Rust"},"has_body":true,"default_unstable":null}}}"#;

fn g3e_cargo() -> Result<PathBuf, String> {
    let cargo = std::env::var_os("CARGO").ok_or("harness: CARGO is not set")?;
    Ok(PathBuf::from(cargo))
}

fn g3e_output(cmd: &mut Command) -> Result<std::process::Output, String> {
    let output = cmd
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("harness spawn: {err}"))?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(format!(
            "harness exit {}: {}",
            output.status,
            scrub(&output.stderr)
        ))
    }
}

struct G3eDepInfo {
    text: Arc<String>,
    dep_info: PathBuf,
    root: PathBuf,
    /// Keeps the plant directory alive so the dep-info path still exists.
    _keep: Scratch,
}

fn g3e_build_dep_info() -> Result<G3eDepInfo, String> {
    let scratch = scratch_dir()?;
    let root = scratch.path.clone();
    fs::create_dir_all(root.join("src")).map_err(|err| err.to_string())?;
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\n\n[package]\nname = \"hoh_width\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[lib]\npath = \"src/lib.rs\"\n",
    )
    .map_err(|err| err.to_string())?;
    fs::write(
        root.join("src/lib.rs"),
        "const PLANT: &str = include_str!(\"extra.txt\");\nfn probe() { let _ = (PLANT, option_env!(\"UNBOUNDED_PROBE\"), option_env!(\"UNSET_PROBE\")); }\n",
    )
    .map_err(|err| err.to_string())?;
    fs::write(root.join("src/extra.txt"), "plant\n").map_err(|err| err.to_string())?;
    let cargo = g3e_cargo()?;
    let manifest = root.join("Cargo.toml");
    let target = root.join("target");
    // Command: cargo generate-lockfile --offline --manifest-path <plant>/Cargo.toml
    g3e_output(
        Command::new(&cargo)
            .args(["generate-lockfile", "--offline", "--manifest-path"])
            .arg(&manifest)
            .current_dir(&root)
            .env("CARGO_TARGET_DIR", &target)
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("CARGO_BUILD_RUSTFLAGS"),
    )?;
    let dep_info = root.join("hoh_width.d");
    // Command: cargo rustc --quiet --offline --locked --manifest-path <plant>/Cargo.toml
    //   --lib --target-dir <own> -- --cap-lints=allow --emit=dep-info=<plant>/hoh_width.d
    // UNBOUNDED_PROBE is set to W3_ENV_PROBE_VALUE so rustc prints
    // `# env-dep:UNBOUNDED_PROBE=<literal>`. UNSET_PROBE is removed: `# env-dep:UNSET_PROBE`.
    g3e_output(
        Command::new(&cargo)
            .args([
                "rustc",
                "--quiet",
                "--offline",
                "--locked",
                "--manifest-path",
            ])
            .arg(&manifest)
            .args(["--lib", "--target-dir"])
            .arg(&target)
            .arg("--")
            .arg("--cap-lints=allow")
            .arg(format!("--emit=dep-info={}", dep_info.display()))
            .current_dir(&root)
            .env("CARGO_TARGET_DIR", &target)
            .env("UNBOUNDED_PROBE", W3_ENV_PROBE_VALUE)
            .env_remove("UNSET_PROBE")
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("CARGO_BUILD_RUSTFLAGS")
            .env_remove("RUSTC_WRAPPER")
            .env_remove("RUSTC_WORKSPACE_WRAPPER"),
    )?;
    let text = fs::read_to_string(&dep_info).map_err(|err| err.to_string())?;
    Ok(G3eDepInfo {
        text: Arc::new(text),
        dep_info,
        root,
        _keep: scratch,
    })
}

fn g3e_dep_info() -> Result<&'static G3eDepInfo, String> {
    static CELL: OnceLock<Result<G3eDepInfo, String>> = OnceLock::new();
    match CELL.get_or_init(g3e_build_dep_info) {
        Ok(info) => Ok(info),
        Err(err) => Err(err.clone()),
    }
}

fn g3e_dep_info_text() -> Result<Arc<String>, String> {
    g3e_dep_info().map(|info| Arc::clone(&info.text))
}

fn g3e_git(dir: &Path, args: &[&str]) -> Result<(), String> {
    g3e_output(
        Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env_remove("GIT_DIR"),
    )?;
    Ok(())
}

fn g3e_evil_git_metadata(scratch_path: &Path) -> Result<Value, String> {
    let evil = scratch_path.join("evil");
    fs::create_dir_all(evil.join("src")).map_err(|err| err.to_string())?;
    fs::write(
        evil.join("Cargo.toml"),
        "[package]\nname = \"evil\"\nversion = \"1.0.0\"\nedition = \"2024\"\n\n[lib]\npath = \"src/lib.rs\"\n",
    )
    .map_err(|err| err.to_string())?;
    fs::write(evil.join("src/lib.rs"), "pub fn plant() {}\n").map_err(|err| err.to_string())?;
    g3e_git(&evil, &["init", "-q"])?;
    g3e_git(&evil, &["add", "Cargo.toml", "src/lib.rs"])?;
    g3e_git(
        &evil,
        &[
            "-c",
            "user.email=hoh-width@example.invalid",
            "-c",
            "user.name=hoh-width",
            "commit",
            "-q",
            "-m",
            "plant",
        ],
    )?;
    let ws = scratch_path.join("ws");
    let width = ws.join("crates/hoh-width");
    fs::create_dir_all(width.join("src")).map_err(|err| err.to_string())?;
    fs::write(
        ws.join("Cargo.toml"),
        "[workspace]\nresolver = \"3\"\nmembers = [\"crates/hoh-width\"]\n",
    )
    .map_err(|err| err.to_string())?;
    let evil_toml = evil.join("Cargo.toml");
    let git_url = format!("file://{}", evil_toml.parent().unwrap_or(&evil).display());
    fs::write(
        width.join("Cargo.toml"),
        format!(
            "[package]\nname = \"hoh-width\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[lib]\npath = \"src/lib.rs\"\n\n[dependencies]\nevil = {{ git = \"{git_url}\" }}\n"
        ),
    )
    .map_err(|err| err.to_string())?;
    fs::write(
        width.join("src/lib.rs"),
        "pub fn plant() { let _ = evil::plant; }\n",
    )
    .map_err(|err| err.to_string())?;
    let cargo = g3e_cargo()?;
    let manifest = ws.join("Cargo.toml");
    let target = ws.join("target");
    // R-1004. CARGO_HOME and CARGO_TARGET_DIR are both inside this scratch.
    // The git db for `evil` is created there, not under the user's CARGO_HOME.
    let cargo_home = scratch_path.join("cargo-home");
    fs::create_dir_all(&cargo_home).map_err(|err| err.to_string())?;
    let output = g3e_output(
        Command::new(&cargo)
            .args(["metadata", "--format-version", "1", "--manifest-path"])
            .arg(&manifest)
            .current_dir(&ws)
            .env("CARGO_TARGET_DIR", &target)
            .env("CARGO_HOME", &cargo_home)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("CARGO_BUILD_RUSTFLAGS"),
    )?;
    let meta: Value = serde_json::from_slice(&output.stdout).map_err(|err| err.to_string())?;
    Ok(meta)
}

fn g3d_str_set(label: &str, pinned: &[&str], literals: &[&str]) {
    let want: BTreeSet<&str> = literals.iter().copied().collect();
    let got: BTreeSet<&str> = pinned.iter().copied().collect();
    assert_eq!(literals.len(), pinned.len(), "{label}");
    assert_eq!(want, got, "{label}");
}

fn g3d_dep_specs(label: &str, specs: &[DepSpec], rows: &[(&str, bool, &[&str], &str)]) {
    assert_eq!(specs.len(), rows.len(), "{label}");
    for (spec, (name, default_features, features, req)) in specs.iter().zip(rows) {
        assert_eq!(spec.name, *name, "{label}");
        assert_eq!(spec.default_features, *default_features, "{label} {name}");
        assert_eq!(spec.features, *features, "{label} {name}");
        assert_eq!(spec.req, *req, "{label} {name}");
    }
}

fn g3d_pin_rows(rows: &[(&str, &[&str])]) -> BTreeSet<(String, String)> {
    rows.iter()
        .map(|(name, features)| ((*name).to_owned(), features.join(",")))
        .collect()
}

fn g3d_registry_meta() -> Result<(Scratch, Value), String> {
    // Planted workspace member crates/hoh-width depending on serde =1.0.230
    // with default features off. Ids are whatever this cargo prints.
    // Command: cargo generate-lockfile --offline --manifest-path <plant>/Cargo.toml
    // Command: cargo metadata --format-version 1 --offline --locked --manifest-path <plant>/Cargo.toml
    // CARGO_TARGET_DIR is <plant>/target. CARGO_HOME is not overridden: --offline
    // reads the caller's registry cache and does not write a new git db.
    let scratch = scratch_dir()?;
    let root = scratch.path.clone();
    let width = root.join("crates/hoh-width");
    fs::create_dir_all(width.join("src")).map_err(|err| err.to_string())?;
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nresolver = \"3\"\nmembers = [\"crates/hoh-width\"]\n",
    )
    .map_err(|err| err.to_string())?;
    fs::write(
        width.join("Cargo.toml"),
        "[package]\nname = \"hoh-width\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\nserde = { version = \"=1.0.230\", default-features = false }\n",
    )
    .map_err(|err| err.to_string())?;
    fs::write(width.join("src/lib.rs"), "#![no_std]\n").map_err(|err| err.to_string())?;
    let cargo = g3e_cargo()?;
    let manifest = root.join("Cargo.toml");
    let target = root.join("target");
    g3e_output(
        Command::new(&cargo)
            .args(["generate-lockfile", "--offline", "--manifest-path"])
            .arg(&manifest)
            .current_dir(&root)
            .env("CARGO_TARGET_DIR", &target)
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("CARGO_BUILD_RUSTFLAGS"),
    )?;
    let output = g3e_output(
        Command::new(&cargo)
            .args([
                "metadata",
                "--format-version",
                "1",
                "--offline",
                "--locked",
                "--manifest-path",
            ])
            .arg(&manifest)
            .current_dir(&root)
            .env("CARGO_TARGET_DIR", &target)
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("CARGO_BUILD_RUSTFLAGS"),
    )?;
    let meta = serde_json::from_slice(&output.stdout).map_err(|err| err.to_string())?;
    Ok((scratch, meta))
}

#[test]
fn test_t07s4b2_g3d_w4_trait_allow() {
    let literals = [
        "Debug",
        "Clone",
        "Copy",
        "PartialEq",
        "Eq",
        "PartialOrd",
        "Ord",
        "Hash",
        "Default",
        "Display",
        "Error",
        "Serialize",
        "Deserialize",
        "StructuralPartialEq",
        "TrivialClone",
    ];
    g3d_str_set("rule=W4 item=W4_TRAIT_ALLOW", W4_TRAIT_ALLOW, &literals);
    let doc = g3e_doc(G3E_ITEM_DEREF);
    let err = judge_w4_doc(&doc, false)
        .expect_err("plant accepted: rule=W4 item=Deref trait-impl did not fire");
    assert_eq!(err, "W4 trait-impl: item=Deref for Plant");
}

#[test]
fn test_t07s4b2_g3d_w4_type_allow() {
    let literals = ["Result", "Option", "Vec", "String", "BTreeMap", "BTreeSet"];
    g3d_str_set("rule=W4 item=W4_TYPE_ALLOW", W4_TYPE_ALLOW, &literals);
    let doc = g3e_doc(G3E_ITEM_TAKES_ARC);
    let err = judge_w4_doc(&doc, false)
        .expect_err("plant accepted: rule=W4 item=takes_arc unknown-type did not fire");
    assert_eq!(err, "W4 unknown-type: item=takes_arc type=alloc::sync::Arc");
}

#[test]
fn test_t07s4b2_g3d_required_selection() {
    // `judge_cargo_cmd` consults this list only for a quoted word, and that
    // branch is already true for every word that starts with `-`. Set equality
    // is what a mutant of the list fails. The entry still runs.
    let literals = ["--workspace", "--release", "--locked"];
    g3d_str_set(
        "rule=W2 item=REQUIRED_SELECTION",
        REQUIRED_SELECTION,
        &literals,
    );
    let err = judge_selection("cargo build --workspace --release \"--locked\"")
        .expect_err("plant accepted: quoted --locked passed W2");
    assert_eq!(err, "W2 selection: quoted --locked");
}

#[test]
fn test_t07s4b2_g3d_forbidden_selection() {
    // Same shadow as REQUIRED_SELECTION: every listed word starts with `-`,
    // so the quoted branch does not read the list. Set equality kills a mutant.
    let literals = [
        "--target",
        "--features",
        "--all-features",
        "-p",
        "--package",
        "--exclude",
        "-F",
        "--no-default-features",
    ];
    g3d_str_set(
        "rule=W2 item=FORBIDDEN_SELECTION",
        FORBIDDEN_SELECTION,
        &literals,
    );
    let err = judge_selection("cargo build --workspace --release --locked --target")
        .expect_err("plant accepted: --target passed W2");
    assert_eq!(err, "W2 selection: --target");
}

#[test]
fn test_t07s4b2_g3d_forbidden_tokens() {
    let literals = [
        "cfg",
        "cfg_attr",
        "cfg_select",
        "debug_assertions",
        "overflow_checks",
        "debug_assert",
        "debug_assert_eq",
        "debug_assert_ne",
    ];
    g3d_str_set("rule=T4 item=FORBIDDEN_TOKENS", FORBIDDEN_TOKENS, &literals);
    let hits = token_violations("sample.rs", "fn kept() { overflow_checks; }\n");
    assert!(
        hits.iter()
            .any(|hit| hit == "rule=T4 file=sample.rs item=kept"),
        "plant accepted: rule=T4 file=sample.rs item=kept did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_g3d_item_keywords() {
    let literals = [
        "fn",
        "struct",
        "enum",
        "mod",
        "impl",
        "trait",
        "type",
        "const",
        "static",
        "use",
        "union",
        "extern",
        "async",
        "unsafe",
        "macro_rules",
    ];
    g3d_str_set("rule=T4 item=ITEM_KEYWORDS", ITEM_KEYWORDS, &literals);
    let hits = token_violations("sample.rs", "fn kept() { debug_assert!(true); }\n");
    assert!(
        hits.iter()
            .any(|hit| hit == "rule=T4 file=sample.rs item=kept"),
        "plant accepted: rule=T4 file=sample.rs item=kept did not fire ({hits:?})"
    );
}

#[test]
fn test_t07s4b2_g3d_w2_exact() {
    let literals = ["cargo", "build", "--workspace", "--release", "--locked"];
    g3d_str_set("rule=W2 item=W2_EXACT", W2_EXACT, &literals);
    judge_selection("cargo build --workspace --release --locked")
        .unwrap_or_else(|err| panic!("plant accepted: shipped words failed W2 ({err})"));
    let err = judge_selection("cargo build --workspace --release")
        .expect_err("plant accepted: missing --locked passed W2");
    assert_eq!(err, "W2 selection: --locked");
}

#[test]
fn test_t07s4b2_g3d_w5_registry() {
    let literal = "registry+https://github.com/rust-lang/crates.io-index";
    assert_eq!(W5_REGISTRY, literal, "rule=W5 item=W5_REGISTRY");
    let (scratch, meta) = g3d_registry_meta().expect("registry metadata");
    let package_id = |name: &str| -> String {
        meta["packages"]
            .as_array()
            .and_then(|packages| {
                packages
                    .iter()
                    .find(|pkg| pkg["name"].as_str() == Some(name))
            })
            .and_then(|pkg| pkg["id"].as_str())
            .unwrap_or("")
            .to_owned()
    };
    let serde_id = package_id("serde");
    assert!(
        serde_id.starts_with("registry+https://github.com/rust-lang/crates.io-index#serde@"),
        "plant accepted: cargo registry id is not registry+...#serde@<version>"
    );
    let width_id = package_id("hoh-width");
    assert!(
        width_id.starts_with("path+file://") && width_id.ends_with("#0.0.0"),
        "plant accepted: cargo path id is not path+file://...#0.0.0"
    );
    check_w5_sources(&scratch.path, &meta)
        .unwrap_or_else(|err| panic!("plant accepted: registry source failed W5 ({err})"));
}

#[test]
fn test_t07s4b2_g3d_c1_suffixes() {
    let literals = [
        "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize",
        "f32", "f64",
    ];
    g3d_str_set("rule=C1 item=C1_SUFFIXES", C1_SUFFIXES, &literals);
    let hits = c1_hits("lib.rs", "const N: u8 = 1u8;\n");
    assert!(
        hits.iter().all(|hit| !hit.ends_with(" item=unknown")),
        "plant accepted: 1u8 was refused ({hits:?})"
    );
    let unknown = c1_hits("lib.rs", "const N: u8 = 1zzz;\n");
    assert!(
        unknown
            .iter()
            .any(|hit| hit == "rule=C1 file=lib.rs:1 item=unknown"),
        "plant accepted: rule=C1 file=lib.rs:1 item=unknown did not fire ({unknown:?})"
    );
}

#[test]
fn test_t07s4b2_g3d_tables() {
    let literals = ["direct.json", "ssh.json", "tmux.json", "ssh-tmux.json"];
    g3d_str_set("rule=W3 item=TABLES", TABLES, &literals);
    allowed_inputs(&repo_root())
        .unwrap_or_else(|err| panic!("plant accepted: TABLES failed allowed_inputs ({err})"));
}

#[test]
fn test_t07s4b2_g3d_dev_deps() {
    g3d_dep_specs(
        "rule=W1 item=DEV_DEPS",
        DEV_DEPS,
        &[
            ("proptest", false, &["std"], "^1.12.0"),
            ("sha2", true, &[], "^0.11.1"),
            ("tempfile", true, &[], "^3.27.0"),
        ],
    );
    check_w1_dev_deps(&repo_root())
        .unwrap_or_else(|err| panic!("plant accepted: DEV_DEPS failed check_w1_dev_deps ({err})"));
}

#[test]
fn test_t07s4b2_g3d_normal_deps() {
    g3d_dep_specs(
        "rule=W1 item=NORMAL_DEPS",
        NORMAL_DEPS,
        &[
            ("serde", false, &["alloc", "derive"], "^1.0.229"),
            ("serde_json", false, &["alloc"], "^1.0.154"),
            ("unicode-segmentation", true, &[], "^1.13.3"),
        ],
    );
    check_w1_deps(&repo_root())
        .unwrap_or_else(|err| panic!("plant accepted: NORMAL_DEPS failed check_w1_deps ({err})"));
}

fn g3d_host_pin_literals() -> Vec<(&'static str, &'static [&'static str])> {
    vec![
        ("itoa", &[]),
        ("memchr", &["alloc", "default", "std"]),
        ("proc-macro2", &["default", "proc-macro"]),
        ("quote", &["default", "proc-macro"]),
        (
            "serde",
            &["alloc", "default", "derive", "serde_derive", "std"],
        ),
        ("serde_core", &["alloc", "default", "result", "std"]),
        ("serde_derive", &["default"]),
        (
            "serde_json",
            &["alloc", "default", "float_roundtrip", "raw_value", "std"],
        ),
        (
            "syn",
            &[
                "clone-impls",
                "default",
                "derive",
                "extra-traits",
                "full",
                "parsing",
                "printing",
                "proc-macro",
            ],
        ),
        ("unicode-ident", &[]),
        ("unicode-segmentation", &[]),
        ("zmij", &[]),
    ]
}

#[test]
fn test_t07s4b2_g3d_pin_tables() {
    // PIN_DEV, PIN_SHIPPED, PIN_DEV_ALL and PIN_SHIPPED_ALL are the same host
    // triple set. One literal pins all four. `check_w2_product` is the entry
    // (`pin_map` of each table). PLANT_PIN is a different planted-workspace set
    // and is not this list.
    let literals = g3d_host_pin_literals();
    let want = g3d_pin_rows(&literals);
    assert_eq!(want, g3d_pin_rows(PIN_DEV), "rule=W2 item=PIN_DEV");
    assert_eq!(want, g3d_pin_rows(PIN_SHIPPED), "rule=W2 item=PIN_SHIPPED");
    assert_eq!(want, g3d_pin_rows(PIN_DEV_ALL), "rule=W2 item=PIN_DEV_ALL");
    assert_eq!(
        want,
        g3d_pin_rows(PIN_SHIPPED_ALL),
        "rule=W2 item=PIN_SHIPPED_ALL"
    );
    check_w2_product(false)
        .unwrap_or_else(|err| panic!("plant accepted: host pins failed W2 ({err})"));
    check_w2_product(true)
        .unwrap_or_else(|err| panic!("plant accepted: all-features pins failed W2 ({err})"));
}

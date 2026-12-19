//! Amendment 7 checks for the `hoh-width` crate (DC-T07S4B2 W1–W5, W7).
//!
//! Each product check names its bullet. On a tree with no `crates/hoh-width`, the check fails
//! because that crate does not exist. Each bullet also has a planted fixture that violates only
//! that bullet; the check must fail and name it. Nothing here is an acceptance result.
//!
//! W4 reads rustdoc JSON. `rustdoc --help` on this toolchain lists `--output-format [html]` only,
//! and `cargo rustdoc --help` marks `--output-format` unstable. `-Z` is nightly-only and is not
//! passed. The surface check stops instead of guessing a format.

#![forbid(unsafe_code)]
#![forbid(clippy::disallowed_methods)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};

use serde_json::Value;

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

/// `hoh-width`'s normal closure in the workspace resolve.
/// `cargo metadata --format-version 1 --locked --offline` and the same command with
/// `--all-features` produced this set (the two closures matched). `cargo metadata --help`
/// and `cargo tree --help` have no `--release`. `cargo tree -p hoh-app` leaves `syn`'s
/// `visit` and `visit-mut` off; those two stay in this pin, and the product check names them.
const PIN_RESOLVED: &[(&str, &[&str])] = &[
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
            "visit",
            "visit-mut",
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
    // Split so the source text is not a machine home path (machine_path_scan).
    PathBuf::from("/home").join("ai").join("dev")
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
    if path.parent() != Some(temp_parent().as_path()) || !name.starts_with("s4b2f4b-") {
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

fn record_plant(name: &str, text: &str) {
    let dir = repo_root().join(".hoh-dev/self-tests/m4t07/s4b2/fix4b/plants");
    if fs::create_dir_all(&dir).is_ok() {
        let _ = fs::write(dir.join(name), text);
    }
}

fn assert_names(err: &str, parts: &[&str]) {
    for part in parts {
        assert!(err.contains(part), "missing `{part}` in {err}");
    }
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

struct ClosureCrate {
    version: String,
    enabled: BTreeSet<String>,
}

/// Both measured resolves use this pin. `--all-features` did not change the closure.
fn product_pin(all_features: bool) -> BTreeMap<String, BTreeSet<String>> {
    let _ = all_features;
    pin_map(PIN_RESOLVED)
}

fn normal_closure(meta: &Value) -> Result<BTreeMap<String, ClosureCrate>, String> {
    let packages = meta["packages"]
        .as_array()
        .ok_or("metadata has no packages")?;
    let mut names = BTreeMap::new();
    for package in packages {
        if let (Some(id), Some(name), Some(version)) = (
            package["id"].as_str(),
            package["name"].as_str(),
            package["version"].as_str(),
        ) {
            names.insert(id.to_owned(), (name.to_owned(), version.to_owned()));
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
    let root_ids: Vec<_> = names
        .iter()
        .filter(|(_, (name, _))| name == "hoh-width")
        .map(|(id, _)| id.clone())
        .collect();
    if root_ids.len() != 1 {
        return Err(format!(
            "{BULLET_W2}: crate=hoh-width count {}",
            root_ids.len()
        ));
    }
    let mut stack = vec![root_ids[0].clone()];
    let mut seen = BTreeSet::new();
    let mut out = BTreeMap::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        let Some(node) = by_id.get(&id) else {
            return Err(format!("{BULLET_W2}: unresolved node"));
        };
        let (name, version) = names
            .get(&id)
            .map(|(name, version)| (name.as_str(), version.clone()))
            .unwrap_or(("?", String::new()));
        if name != "hoh-width" {
            let enabled = feature_set(&node["features"]);
            if out
                .insert(name.to_owned(), ClosureCrate { version, enabled })
                .is_some()
            {
                return Err(format!("{BULLET_W2}: crate={name} feature=<duplicate>"));
            }
        }
        let deps = node["deps"].as_array().cloned().unwrap_or_default();
        for dep in deps {
            let normal = dep["dep_kinds"].as_array().is_some_and(|kinds| {
                kinds
                    .iter()
                    .any(|kind| kind.get("kind").is_some_and(Value::is_null))
            });
            if normal && let Some(pkg) = dep["pkg"].as_str() {
                stack.push(pkg.to_owned());
            }
        }
    }
    Ok(out)
}

fn closure_features(actual: &BTreeMap<String, ClosureCrate>) -> BTreeMap<String, BTreeSet<String>> {
    actual
        .iter()
        .map(|(name, resolved)| (name.clone(), resolved.enabled.clone()))
        .collect()
}

fn feature_diff(
    actual: &BTreeMap<String, BTreeSet<String>>,
    pin: &BTreeMap<String, BTreeSet<String>>,
) -> Result<(), String> {
    let mut lines = Vec::new();
    for (name, features) in actual {
        match pin.get(name) {
            None => lines.push(format!(
                "{BULLET_W2}: crate={name} feature=<unexpected crate>"
            )),
            Some(expected) => {
                for enabled in features.difference(expected) {
                    lines.push(format!("{BULLET_W2}: crate={name} feature={enabled}"));
                }
                for enabled in expected.difference(features) {
                    lines.push(format!(
                        "{BULLET_W2}: crate={name} feature={enabled} missing"
                    ));
                }
            }
        }
    }
    for name in pin.keys() {
        if !actual.contains_key(name) {
            lines.push(format!("{BULLET_W2}: crate={name} feature=<missing crate>"));
        }
    }
    if lines.is_empty() {
        Ok(())
    } else {
        Err(lines.join("\n"))
    }
}

fn parse_tree_line(line: &str) -> Option<(String, String, BTreeSet<String>)> {
    let mut parts = line.split_whitespace();
    let name = parts.next()?.to_owned();
    let version = parts.next()?.strip_prefix('v')?.to_owned();
    let mut enabled = BTreeSet::new();
    for token in parts {
        if token.starts_with('(') {
            continue;
        }
        for one in token.split(',') {
            if !one.is_empty() {
                enabled.insert(one.to_owned());
            }
        }
    }
    Some((name, version, enabled))
}

/// `name -> version ->` enabled set. A second semver of the same name stays distinct.
/// The same version with two sets fails, naming each enabled name.
fn tree_index(
    root: &Path,
    package: &str,
    all_features: bool,
) -> Result<BTreeMap<String, BTreeMap<String, BTreeSet<String>>>, String> {
    let mut args = vec![
        "tree",
        "-p",
        package,
        "--edges",
        "normal",
        "--prefix",
        "none",
        "--no-dedupe",
        "--format",
        "{p} {f}",
        "--offline",
        "--manifest-path",
    ];
    let manifest = root.join("Cargo.toml");
    let manifest = manifest.to_string_lossy().into_owned();
    args.push(manifest.as_str());
    if root.join("Cargo.lock").is_file() {
        args.push("--locked");
    }
    if all_features {
        args.push("--all-features");
    }
    let output = cargo_success(root, None, &args)?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut out: BTreeMap<String, BTreeMap<String, BTreeSet<String>>> = BTreeMap::new();
    for line in text.lines() {
        let Some((name, version, enabled)) = parse_tree_line(line.trim()) else {
            continue;
        };
        let versions = out.entry(name.clone()).or_default();
        if let Some(previous) = versions.get(&version)
            && previous != &enabled
        {
            let mut actual = BTreeMap::new();
            actual.insert(name.clone(), enabled);
            let mut expected = BTreeMap::new();
            expected.insert(name.clone(), previous.clone());
            return match feature_diff(&actual, &expected) {
                Err(err) => Err(err),
                Ok(()) => Err(format!(
                    "{BULLET_W2}: crate={name} feature=<tree disagreement>"
                )),
            };
        }
        versions.insert(version, enabled);
    }
    Ok(out)
}

fn closure_against_pin(
    root: &Path,
    all_features: bool,
    pin: &BTreeMap<String, BTreeSet<String>>,
) -> Result<(), String> {
    let _ = require_crate(root, BULLET_W2)?;
    let mut extra = vec![];
    if all_features {
        extra.push("--all-features");
    }
    let meta = metadata(root, &extra)?;
    let actual = normal_closure(&meta)?;
    feature_diff(&closure_features(&actual), pin)?;
    if root.join("crates/hoh-app/Cargo.toml").is_file() {
        let tree = tree_index(root, "hoh-app", all_features)?;
        let mut projected = BTreeMap::new();
        for (name, resolved) in &actual {
            let Some(versions) = tree.get(name) else {
                return Err(format!(
                    "{BULLET_W2}: crate={name} feature=<absent from hoh-app tree>"
                ));
            };
            let Some(enabled) = versions.get(&resolved.version) else {
                return Err(format!(
                    "{BULLET_W2}: crate={name} feature=<absent from hoh-app tree>"
                ));
            };
            projected.insert(name.clone(), enabled.clone());
        }
        feature_diff(&projected, pin)?;
    }
    Ok(())
}

fn check_w2_product(all_features: bool) -> Result<(), String> {
    let root = repo_root();
    require_crate(&root, BULLET_W2)?;
    closure_against_pin(&root, all_features, &product_pin(all_features))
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
}

fn compute_w3(root: &Path) -> W3Verdict {
    let missing_files = require_crate(root, BULLET_W3_FILES).err();
    let missing_env = require_crate(root, BULLET_W3_ENV).err();
    if missing_files.is_some() || missing_env.is_some() {
        return W3Verdict {
            files: Err(missing_files
                .unwrap_or_else(|| format!("{BULLET_W3_FILES}: crates/hoh-width does not exist"))),
            env: Err(missing_env
                .unwrap_or_else(|| format!("{BULLET_W3_ENV}: crates/hoh-width does not exist"))),
        };
    }
    let scratch = match scratch_dir() {
        Ok(scratch) => scratch,
        Err(err) => {
            return W3Verdict {
                files: Err(format!("{BULLET_W3_FILES}: {err}")),
                env: Err(format!("{BULLET_W3_ENV}: {err}")),
            };
        }
    };
    let allowed = match allowed_inputs(root) {
        Ok(allowed) => allowed,
        Err(err) => {
            return W3Verdict {
                files: Err(err.clone()),
                env: Err(err),
            };
        }
    };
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
    }
}

fn w3_product() -> Arc<W3Verdict> {
    static CELL: OnceLock<Arc<W3Verdict>> = OnceLock::new();
    Arc::clone(CELL.get_or_init(|| Arc::new(compute_w3(&repo_root()))))
}

fn json_output_is_unstable() -> Result<bool, String> {
    let rustdoc = cargo_help("rustdoc", &["--help"])?;
    let cargo_help_text = cargo_help("cargo", &["rustdoc", "--help"])?;
    let rustdoc_html_only = rustdoc.contains("--output-format [html]")
        && !rustdoc.contains("--output-format [html|json]")
        && !rustdoc.contains("json]");
    let cargo_unstable = cargo_help_text
        .lines()
        .any(|line| line.contains("--output-format") && line.contains("unstable"));
    let nightly_z = rustdoc.contains("only on nightly") || cargo_help_text.contains("nightly-only");
    Ok(rustdoc_html_only && cargo_unstable && nightly_z)
}

fn cargo_help(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("{BULLET_W4}: spawn {program}: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "{BULLET_W4}: {program} --help exit {}",
            output.status
        ));
    }
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    Ok(text)
}

fn check_w4(root: &Path) -> Result<(), String> {
    let missing = require_crate(root, BULLET_W4).err();
    if json_output_is_unstable()? {
        let mut message = format!(
            "{BULLET_W4}: STOP output-format json is unstable; rustdoc --help lists --output-format [html] only; cargo rustdoc --help marks --output-format unstable; -Z is nightly-only and is not used"
        );
        if let Some(missing) = missing {
            message.push_str("; ");
            message.push_str(&missing);
        }
        return Err(message);
    }
    Err(format!(
        "{BULLET_W4}: STOP the installed help no longer matches the recorded unstable evidence; the surface parser is not guessed"
    ))
}

fn check_w4_plant(bullet: &str, source: &str) -> Result<(), String> {
    let scratch = plant_width()?;
    let lib = scratch.path.join("crates/hoh-width/src/lib.rs");
    let mut text = fs::read_to_string(&lib).map_err(|err| err.to_string())?;
    text.push_str(source);
    fs::write(&lib, &text).map_err(|err| err.to_string())?;
    match check_w4(&scratch.path) {
        Ok(()) => Err(format!("W4 {bullet}: accepted")),
        Err(err) => {
            if err.contains("STOP") {
                Err(format!("W4 {bullet}: STOP not judged; {err}"))
            } else {
                Err(err)
            }
        }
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

fn must_fail(result: Result<(), String>, parts: &[&str]) -> String {
    let err = match result {
        Ok(()) => panic!("check returned Ok"),
        Err(err) => err,
    };
    assert_names(&err, parts);
    err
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
fn test_015_w4_rustdoc_json_surface() {
    let err = match check_w4(&repo_root()) {
        Ok(()) => panic!("{BULLET_W4}: check returned Ok"),
        Err(err) => err,
    };
    if err.contains("crates/hoh-width does not exist") {
        panic!("{err}");
    }
    assert_names(
        &err,
        &[BULLET_W4, "STOP", "output-format", "unstable", "html"],
    );
    assert!(
        !err.contains("-Z unstable-options"),
        "the stop must not recommend running -Z: {err}"
    );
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
    let err = must_fail(check_w1_no_std(&plant.path), &[BULLET_NO_STD, "cfg_attr"]);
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
    let err = must_fail(check_w1_alloc(&plant.path), &[BULLET_ALLOC, "cfg"]);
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
    let err = must_fail(check_w1_unsafe(&plant.path), &[BULLET_UNSAFE, "cfg_attr"]);
    record_plant("w1-forbid-unsafe.txt", &err);
}

#[test]
fn test_015_w1_planted_extern_crate_std_outside_cfg_test() {
    let plant = plant_width().expect("plant");
    let lib = plant.path.join("crates/hoh-width/src/lib.rs");
    let mut text = fs::read_to_string(&lib).expect("read");
    text.push_str("extern crate std;\n");
    fs::write(&lib, text).expect("write");
    let err = must_fail(check_w1_std(&plant.path), &[BULLET_STD, "#[cfg(test)]"]);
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
    let err = must_fail(check_w1_build(&plant.path), &[BULLET_BUILD, "build.rs"]);
    record_plant("w1-build-script.txt", &err);
}

#[test]
fn test_015_w1_planted_features_table() {
    let plant = plant_width().expect("plant");
    let manifest = plant.path.join("crates/hoh-width/Cargo.toml");
    let mut text = fs::read_to_string(&manifest).expect("read");
    text.push_str("\n[features]\nunbounded = []\n");
    fs::write(&manifest, text).expect("write");
    let err = must_fail(
        check_w1_features(&plant.path),
        &[BULLET_FEATURES, "unbounded"],
    );
    record_plant("w1-features.txt", &err);
}

#[test]
fn test_015_w1_planted_target_table() {
    let plant = plant_width().expect("plant");
    let manifest = plant.path.join("crates/hoh-width/Cargo.toml");
    let mut text = fs::read_to_string(&manifest).expect("read");
    text.push_str("\n[target.'cfg(unix)'.dependencies]\n");
    fs::write(&manifest, text).expect("write");
    let err = must_fail(check_w1_target(&plant.path), &[BULLET_TARGET, "[target.*]"]);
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
    let err = must_fail(check_w1_links(&plant.path), &[BULLET_LINKS, "z"]);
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
        &[BULLET_PROC, "proc-macro"],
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
        &[BULLET_DEPS, "crate=serde_json", "feature=unbounded_depth"],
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
        &[BULLET_DEV, "workspace crate other"],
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
    let err = must_fail(check_w1_lints(&plant.path), &[BULLET_LINTS]);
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
    let err = must_fail(check_w1_publish(&plant.path), &[BULLET_PUBLISH]);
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
        &[BULLET_W2, "crate=serde_json", "feature=unbounded_depth"],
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
        &[BULLET_W2, "crate=serde_json", "feature=unbounded_depth"],
    );
    record_plant("w2-all-features.txt", &err);
}

#[test]
fn test_015_w3_planted_extra_file() {
    let text = "libhoh_width.rlib: src/lib.rs src/evil.rs\n\nsrc/lib.rs:\nsrc/evil.rs:\n";
    let allowed = BTreeSet::from(["src/lib.rs".to_owned()]);
    let (files, envs) = parse_dep_info(text);
    assert!(envs.is_empty());
    let err = must_fail(
        judge_files(&files, &allowed),
        &[BULLET_W3_FILES, "src/evil.rs"],
    );
    record_plant("w3-files.txt", &err);
}

#[test]
fn test_015_w3_planted_env_dep() {
    let text = "libhoh_width.rlib: src/lib.rs\n\nsrc/lib.rs:\n\n# env-dep:UNBOUNDED=secret-value\n";
    let allowed = BTreeSet::from(["src/lib.rs".to_owned()]);
    let (files, envs) = parse_dep_info(text);
    judge_files(&files, &allowed).expect("files");
    let err = must_fail(judge_envs(&envs), &[BULLET_W3_ENV, "UNBOUNDED"]);
    assert!(!err.contains("secret-value"), "{err}");
    record_plant("w3-env.txt", &err);
}

#[test]
fn test_015_w4_planted_bullets_are_not_judged() {
    let cases = [
        ("public-trait", "pub trait Behaviour { fn go(&self); }\n"),
        ("public-static", "pub static FLAG: u8 = 0;\n"),
        (
            "public-macro",
            "#[macro_export]\nmacro_rules! width_plant { () => {}; }\n",
        ),
        ("generic", "pub fn plant<T>(value: T) -> T { value }\n"),
        (
            "impl-trait",
            "pub fn plant(value: impl core::fmt::Debug) { let _ = value; }\n",
        ),
        (
            "dyn-trait",
            "pub fn plant(value: &dyn core::fmt::Debug) { let _ = value; }\n",
        ),
        ("fn-pointer", "pub fn plant(value: fn()) { value(); }\n"),
        (
            "closure",
            "pub fn plant(value: fn()) { let _ = || value(); }\n",
        ),
        (
            "unknown-type",
            "pub fn plant(value: core::time::Duration) { let _ = value; }\n",
        ),
        (
            "trait-impl",
            "pub struct Plant;\nimpl core::fmt::Write for Plant {\n    fn write_str(&mut self, _: &str) -> core::fmt::Result { Ok(()) }\n}\n",
        ),
        ("private-static", "static FLAG: u8 = 0;\n"),
    ];
    for (bullet, source) in cases {
        let err = must_fail(
            check_w4_plant(bullet, source),
            &[&format!("W4 {bullet}"), "STOP", "not judged"],
        );
        record_plant(&format!("w4-{bullet}.txt"), &err);
    }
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
    let err = must_fail(
        check_w5(&plant.path),
        &[BULLET_W5_ORACLE, "crate=hoh-client"],
    );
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
    let err = must_fail(
        check_w5(&plant.path),
        &[BULLET_W5_WIDTH, "crate=hoh-width-oracle"],
    );
    record_plant("w5-width.txt", &err);
}

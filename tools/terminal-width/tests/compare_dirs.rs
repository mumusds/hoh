//! The measurer's own `compare` (examples/measure/main.rs, `compare_dirs`), the verdict of tui-pty's regeneration phase, on
//! copies of the committed tables (T07S1F1-001; AC-015-01 "重生成版本/表与提交表逐项相等"). The unit tests of model.rs hold the
//! parts; this holds the command: which directories it reads, its exit code and what it names. It starts no terminal, and
//! it is no source of the measurer's identity.
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::{fs, io};

type R<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PATHS: [&str; 4] = ["direct", "ssh", "tmux", "ssh-tmux"];
const PLATFORM: &str = "ubuntu-26.04-x86_64";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn committed() -> PathBuf {
    root().join("tests/fixtures/terminal-width").join(PLATFORM)
}

/// The example as the cargo running this test builds it: the path of its artifact line. Release, as tui-pty runs it: a debug
/// build takes about a minute for one comparison of 158,821 items.
fn measurer() -> R<PathBuf> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let out = Command::new(cargo)
        .args(["build", "-p", "hoh-terminal-width", "--locked", "--offline"])
        .args(["--release", "--example", "terminal-width"])
        .arg("--message-format=json-render-diagnostics")
        .current_dir(root())
        .stdin(Stdio::null())
        .output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into());
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|m| m["reason"] == "compiler-artifact" && m["target"]["name"] == "terminal-width")
        .find_map(|m| m["executable"].as_str().map(PathBuf::from))
        .ok_or_else(|| "cargo named no terminal-width executable".into())
}

/// A directory of this test's own with a copy of the committed tables and identity.
struct Copy(PathBuf);

impl Copy {
    fn new(name: &str) -> R<Self> {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("compare-dirs-{}-{name}", std::process::id()));
        fs::create_dir(&dir)?;
        let copy = Self(dir);
        for file in PATHS.into_iter().chain(["identity"]) {
            fs::write(
                copy.file(file),
                fs::read(committed().join(format!("{file}.json")))?,
            )?;
        }
        Ok(copy)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(format!("{name}.json"))
    }

    fn edit(&self, name: &str, change: impl FnOnce(&mut Value)) -> R {
        let mut value = serde_json::from_slice(&fs::read(self.file(name))?)?;
        change(&mut value);
        fs::write(self.file(name), serde_json::to_vec(&value)?)?;
        Ok(())
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn compare(measurer: &Path, expected: &Path, actual: &Path) -> io::Result<Output> {
    Command::new(measurer)
        .arg("compare")
        .args([expected, actual])
        .stdin(Stdio::null())
        .output()
}

/// One more than the first number of the table's first observation, wherever the path keeps it.
fn one_value(table: &mut Value) {
    fn first(value: &mut Value) -> Option<&mut Value> {
        match value {
            Value::Number(_) => Some(value),
            Value::Array(items) => items.iter_mut().find_map(first),
            Value::Object(fields) => fields.values_mut().find_map(first),
            _ => None,
        }
    }
    if let Some(seen) = first(&mut table["observations"][0]) {
        *seen = json!(seen.as_i64().map_or(-1, |n| n + 1));
    }
}

#[test]
fn t07s4b2c_the_real_compare_accepts_equal_tables_and_names_each_difference() -> R {
    let measurer = measurer()?;
    let equal = Copy::new("equal")?;
    let out = compare(&measurer, &committed(), &equal.0)?;
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        String::from_utf8(out.stdout)?,
        "version/config/corpus and every expanded observation match\n"
    );

    // One comparison reads up to eight tables of 158,821 items, so each difference is given once: every path has one (direct
    // and ssh-tmux a value, ssh another path's table, tmux an item short), and both sides only where one argument read twice
    // would pass (a value, a missing file, the identity).
    #[derive(Clone, Copy)]
    enum Side {
        Expected,
        Actual,
    }
    use Side::{Actual, Expected};
    let refused = |changed: &Copy, sides: &[Side], names: &str| -> R {
        for side in sides {
            let out = match side {
                Expected => compare(&measurer, &changed.0, &committed())?,
                Actual => compare(&measurer, &committed(), &changed.0)?,
            };
            let said = String::from_utf8(out.stderr)?;
            assert_eq!(out.status.code(), Some(1), "{names}: {said}");
            assert!(said.contains(names), "{names}: {said}");
            assert_eq!(out.stdout, b"", "{names}");
        }
        Ok(())
    };
    for (path, sides) in [
        ("direct", &[Expected, Actual][..]),
        ("ssh-tmux", &[Expected]),
    ] {
        let changed = Copy::new(&format!("value-{path}"))?;
        changed.edit(path, one_value)?;
        refused(&changed, sides, &format!("terminal-width: {path}/"))?;
    }
    let changed = Copy::new("raw")?;
    changed.edit("direct", |table| {
        table["raw_file"] = json!("raw/other.jsonl.gz")
    })?;
    refused(&changed, &[Actual], "direct: client rejects table")?;

    let changed = Copy::new("missing")?;
    fs::remove_file(changed.file("ssh-tmux"))?;
    refused(&changed, &[Expected, Actual], "missing or extra path")?;

    let changed = Copy::new("identity")?;
    changed.edit("identity", |identity| {
        identity["corpus_sha256"] = json!("0")
    })?;
    refused(&changed, &[Expected, Actual], "identity.corpus_sha256")?;

    let changed = Copy::new("swapped")?;
    fs::write(
        changed.file("ssh"),
        fs::read(committed().join("direct.json"))?,
    )?;
    refused(
        &changed,
        &[Actual],
        "table path/platform differs from identity",
    )?;

    // The same item gone from both sides: nothing differs, and the corpus still says so.
    let (left, right) = (Copy::new("short-left")?, Copy::new("short-right")?);
    for side in [&left, &right] {
        side.edit("tmux", |table| {
            if let Some(items) = table["sequences"].as_array_mut() {
                items.pop();
            }
        })?;
    }
    let out = compare(&measurer, &left.0, &right.0)?;
    let said = String::from_utf8(out.stderr)?;
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(
        said.contains("tmux: expanded items differ from the complete corpus"),
        "{said}"
    );
    Ok(())
}

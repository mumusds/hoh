//! The compat suite's definition (docs/adr/ADR-030.md decision 10, "套件集摘要"): `compat::DEFINITION_SHA256` covers
//! every file under this crate's src/ (the request builders, the suite, the validator, the replays, the embedded
//! fixtures), its Cargo.toml, the frame registries the replays judge by and the digest of the workspace's Cargo.lock
//! (src/compat/definition/cargo-lock.sha256), each embedded as it is on disk. A file added under src/ without an entry
//! in src/compat/definition.rs fails here, and so does a Cargo.lock whose digest file was not refreshed. Refresh it,
//! from the workspace root, with:
//! `sha256sum Cargo.lock | cut -d' ' -f1 > crates/hoh-agents/src/compat/definition/cargo-lock.sha256`

// No SQLite outside hoh-core::persistence (AC-062-05; see clippy.toml), and no unsafe code (no FFI way around it).
#![forbid(clippy::disallowed_methods)]
#![forbid(unsafe_code)]

use hoh_agents::compat::{DEFINITION_FILES, DEFINITION_SHA256, definition_files};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

type R = Result<(), Box<dyn std::error::Error>>;

/// The lock digest file, by its path in the workspace.
const LOCK_DIGEST: &str = "crates/hoh-agents/src/compat/definition/cargo-lock.sha256";

/// The refresh command of the lock digest file, run from the workspace root.
const REFRESH: &str = "sha256sum Cargo.lock | cut -d' ' -f1 > crates/hoh-agents/src/compat/definition/cargo-lock.sha256";

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn sha256(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Every file under `dir`, recursively, by its path relative to `base` joined with `/`.
fn files_under(base: &Path, dir: &Path, out: &mut BTreeSet<String>) -> R {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            files_under(base, &entry.path(), out)?;
        } else {
            let path = entry.path();
            let name = path
                .strip_prefix(base)?
                .components()
                .map(|c| {
                    c.as_os_str()
                        .to_str()
                        .ok_or("a file name that is not UTF-8")
                })
                .collect::<Result<Vec<_>, _>>()?
                .join("/");
            out.insert(name);
        }
    }
    Ok(())
}

#[test]
fn the_definition_embeds_every_file_under_src_as_it_is_on_disk() -> R {
    let workspace = workspace();
    let files = definition_files();
    let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    // The listed names, sorted and unique, are DEFINITION_FILES; a name has no space or line break (it is one
    // `<name> <digest>` line of the digest).
    let mut sorted = names.clone();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(names, sorted, "definition files listed twice or unsorted");
    assert_eq!(*DEFINITION_FILES, sorted);
    for name in &names {
        assert!(!name.contains([' ', '\n', ';']), "{name:?}");
    }
    // Every file under src/ on disk has an entry, and every entry under src/ is a file there.
    let mut on_disk = BTreeSet::new();
    files_under(
        &workspace,
        &workspace.join("crates/hoh-agents/src"),
        &mut on_disk,
    )?;
    let listed: BTreeSet<String> = names
        .iter()
        .filter(|name| name.starts_with("crates/hoh-agents/src/"))
        .map(|name| (*name).to_owned())
        .collect();
    let missing: Vec<&String> = on_disk.difference(&listed).collect();
    assert!(
        missing.is_empty(),
        "files under crates/hoh-agents/src without an entry in src/compat/definition.rs (or, for a fixture, \
         src/compat/fixtures.rs): {missing:?}"
    );
    let gone: Vec<&String> = listed.difference(&on_disk).collect();
    assert!(gone.is_empty(), "entries without a file: {gone:?}");
    // Beyond src/ (CR049-208): the crate's manifest, the family table, every known-frames.json under
    // tests/fixtures/protocol and every reviewed definition the table names, and nothing else.
    let others: BTreeSet<String> = names
        .iter()
        .filter(|name| !name.starts_with("crates/hoh-agents/src/"))
        .map(|name| (*name).to_owned())
        .collect();
    assert_eq!(others, expected_outside_src(&workspace)?);
    assert!(names.contains(&LOCK_DIGEST), "{LOCK_DIGEST}");
    // Each entry's bytes are the file's, and the digest is the tree digest of them: sha256 over the sorted lines
    // `<name> <sha256>\n`.
    let mut lines = Vec::new();
    for (name, bytes) in &files {
        let disk = std::fs::read(workspace.join(name))?;
        assert!(
            *bytes == disk.as_slice(),
            "{name}: the embedded bytes differ from the file"
        );
        lines.push(format!("{name} {}\n", sha256(&disk)));
    }
    lines.sort();
    assert_eq!(*DEFINITION_SHA256, sha256(lines.concat().as_bytes()));
    Ok(())
}

/// The family table, by its path in the workspace.
const FAMILIES: &str = "tests/fixtures/protocol/families.json";

/// What the definition must embed beyond src/ (docs/adr/ADR-043.md decision 2, CR049-208), read from the disk and the
/// family table by this test's own reader: Cargo.toml, the family table, every `known-frames.json` found under
/// tests/fixtures/protocol, and every known-frames registry, reviewed-key table and schema snapshot the table names.
fn expected_outside_src(workspace: &Path) -> Result<BTreeSet<String>, Box<dyn std::error::Error>> {
    let mut out = BTreeSet::from([
        "crates/hoh-agents/Cargo.toml".to_owned(),
        FAMILIES.to_owned(),
    ]);
    let mut protocol = BTreeSet::new();
    files_under(
        workspace,
        &workspace.join("tests/fixtures/protocol"),
        &mut protocol,
    )?;
    out.extend(
        protocol
            .iter()
            .filter(|name| name.ends_with("/known-frames.json"))
            .cloned(),
    );
    let table: serde_json::Value =
        serde_json::from_slice(&std::fs::read(workspace.join(FAMILIES))?)?;
    for family in table["families"].as_array().ok_or("no families")? {
        for registry in family["known_frames"].as_array().ok_or("no known_frames")? {
            out.insert(
                registry["path"]
                    .as_str()
                    .ok_or("a registry without a path")?
                    .to_owned(),
            );
        }
        for key in ["reviewed_keys", "schema_snapshot"] {
            if let Some(path) = family[key]["path"].as_str() {
                out.insert(path.to_owned());
            }
        }
    }
    // ADR-043 decision 2 / CR049-208: new unregistered family definitions must fail, even when no table entry
    // refers to them. Keep the on-disk walk independent of the embedded definition list. A reference recording
    // remains a reference, not a product embedding: collect paths from the whole table, not only embedded members.
    let mut named = BTreeSet::new();
    let mut pending = vec![&table];
    while let Some(value) = pending.pop() {
        match value {
            serde_json::Value::Object(object) => {
                if let Some(path) = object.get("path").and_then(serde_json::Value::as_str) {
                    named.insert(path);
                }
                pending.extend(object.values());
            }
            serde_json::Value::Array(values) => pending.extend(values),
            _ => {}
        }
    }
    let unreferenced: Vec<&String> = protocol
        .iter()
        .filter(|name| name.starts_with("tests/fixtures/protocol/families/"))
        .filter(|name| !named.contains(name.as_str()))
        .collect();
    if !unreferenced.is_empty() {
        return Err(format!("unreferenced family definitions: {unreferenced:?}").into());
    }
    Ok(out)
}

/// T11S1C-105(d), ADR-043 decision 2 / CR049-208: an unregistered definition is refused even if no family names it.
#[test]
fn test_027_01_low12_definition_refuses_unreferenced_family_files() -> R {
    let dir = tempfile::Builder::new().prefix("low12-family-").tempdir()?;
    let protocol = dir.path().join("tests/fixtures/protocol");
    std::fs::create_dir_all(protocol.join("families/unused"))?;
    std::fs::write(protocol.join("families.json"), r#"{"families":[]}"#)?;
    assert!(expected_outside_src(dir.path()).is_ok());
    let extra = "tests/fixtures/protocol/families/unused/unreviewed.json";
    std::fs::write(dir.path().join(extra), "{}")?;
    let why = expected_outside_src(dir.path())
        .expect_err("an unreferenced family definition must be refused")
        .to_string();
    assert!(why.contains(extra), "{why}");
    Ok(())
}

/// A table-named recording is already registered, but ADR-043 keeps recording originals out of product embeddings.
#[test]
fn test_027_01_low12_definition_keeps_named_recordings_out_of_embeddings() -> R {
    let dir = tempfile::Builder::new()
        .prefix("low12-recording-")
        .tempdir()?;
    let protocol = dir.path().join("tests/fixtures/protocol");
    std::fs::create_dir_all(protocol.join("families/reference"))?;
    let recording = "tests/fixtures/protocol/families/reference/recording.json";
    std::fs::write(dir.path().join(recording), "{}")?;
    let mut table: serde_json::Value =
        serde_json::from_slice(hoh_agents::compat::embedded(FAMILIES).ok_or("embedded families")?)?;
    table["families"][0]["reference_versions"][0]["recordings"]
        .as_array_mut()
        .ok_or("recordings")?
        .push(serde_json::json!({"path": recording, "sha256": sha256(b"{}")}));
    std::fs::write(protocol.join("families.json"), serde_json::to_vec(&table)?)?;
    assert!(!expected_outside_src(dir.path())?.contains(recording));
    Ok(())
}

#[test]
fn every_hash_the_family_table_records_is_its_files() -> R {
    // The family table binds each file it names (reviewed definitions, fixtures, registries, provenance and the
    // recordings the reviewed mapping rests on) by sha256; a file changed without its hash fails here.
    let workspace = workspace();
    let table: serde_json::Value =
        serde_json::from_slice(&std::fs::read(workspace.join(FAMILIES))?)?;
    let mut refs: Vec<&serde_json::Value> = Vec::new();
    for family in table["families"].as_array().ok_or("no families")? {
        for key in ["public_fixture", "reviewed_keys", "schema_snapshot"] {
            if family.get(key).is_some_and(|v| !v.is_null()) {
                refs.push(&family[key]);
            }
        }
        for key in ["fixtures", "public_derived_from"] {
            refs.extend(family[key].as_array().ok_or(key)?);
        }
        for version in family["reference_versions"]
            .as_array()
            .ok_or("no versions")?
        {
            for key in ["provenance", "known_frames"] {
                if !version[key].is_null() {
                    refs.push(&version[key]);
                }
            }
            refs.extend(version["recordings"].as_array().ok_or("no recordings")?);
        }
    }
    assert!(refs.len() > 40, "{} references", refs.len());
    for reference in refs {
        let path = reference["path"]
            .as_str()
            .ok_or("a reference without a path")?;
        let recorded = reference["sha256"]
            .as_str()
            .ok_or("a reference without a sha256")?;
        assert_eq!(
            sha256(&std::fs::read(workspace.join(path))?),
            recorded,
            "{path}"
        );
    }
    Ok(())
}

#[test]
fn the_lock_digest_is_the_workspace_lock() -> R {
    // The definition covers the dependencies through the digest of the workspace's Cargo.lock.
    let workspace = workspace();
    let lock = std::fs::read(workspace.join("Cargo.lock"))?;
    let recorded = std::fs::read_to_string(workspace.join(LOCK_DIGEST))?;
    assert_eq!(
        recorded,
        format!("{}\n", sha256(&lock)),
        "{LOCK_DIGEST} is not the digest of the workspace's Cargo.lock; refresh it from the workspace root: {REFRESH}"
    );
    assert!(DEFINITION_FILES.iter().any(|f| f == LOCK_DIGEST));
    Ok(())
}

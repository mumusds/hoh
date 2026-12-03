//! Committed per-platform four-path width tables embedded into the binary at build time
//! (CR-028 §4 rule 3, CR-048 decision 3).
//!
//! No `build.rs` is used (the workspace forbids build scripts under AC-062-05). Instead, the
//! committed canonical JSON tables are embedded directly via `include_bytes!` into `static` slices
//! (keeping every allocation visible to the MIR UI glyph inventory, and preserving one single
//! source of truth with `tests/fixtures/terminal-width/`). Production always takes the complete
//! intersection across every embedded platform and every path, with zero runtime path detection.

use super::{ADOPTS_LAST_COLUMN_EXCEPTION, Intersection, PathTable, TableError, TerminalPath};
use std::sync::OnceLock;

/// Every platform whose four path tables are embedded in this binary.
pub const EMBEDDED_PLATFORMS: &[&str] = &["ubuntu-26.04-x86_64"];

static UBUNTU_26_04_X86_64_DIRECT: &[u8] =
    include_bytes!("../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/direct.json");
static UBUNTU_26_04_X86_64_SSH: &[u8] =
    include_bytes!("../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/ssh.json");
static UBUNTU_26_04_X86_64_TMUX: &[u8] =
    include_bytes!("../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/tmux.json");
static UBUNTU_26_04_X86_64_SSH_TMUX: &[u8] =
    include_bytes!("../../../../tests/fixtures/terminal-width/ubuntu-26.04-x86_64/ssh-tmux.json");

/// Raw bytes of every embedded `(platform, path, json_bytes)` table.
pub fn embedded_table_bytes() -> [(&'static str, TerminalPath, &'static [u8]); 4] {
    [
        (
            "ubuntu-26.04-x86_64",
            TerminalPath::Direct,
            UBUNTU_26_04_X86_64_DIRECT,
        ),
        (
            "ubuntu-26.04-x86_64",
            TerminalPath::Ssh,
            UBUNTU_26_04_X86_64_SSH,
        ),
        (
            "ubuntu-26.04-x86_64",
            TerminalPath::Tmux,
            UBUNTU_26_04_X86_64_TMUX,
        ),
        (
            "ubuntu-26.04-x86_64",
            TerminalPath::SshTmux,
            UBUNTU_26_04_X86_64_SSH_TMUX,
        ),
    ]
}

/// Parse and validate every embedded table into `PathTable`s.
pub fn load_embedded_tables() -> Result<Vec<PathTable>, TableError> {
    embedded_table_bytes()
        .iter()
        .map(|(_, _, bytes)| PathTable::from_measurements_json(bytes))
        .collect()
}

pub(super) fn build_intersection<const ADOPT_LAST_COLUMN: bool>() -> Result<Intersection, TableError>
{
    let tables = load_embedded_tables()?;
    Intersection::build::<ADOPT_LAST_COLUMN>(EMBEDDED_PLATFORMS, &tables)
}

static EMBEDDED_INTERSECTION: OnceLock<Result<Intersection, TableError>> = OnceLock::new();

pub(super) fn intersection() -> Result<&'static Intersection, &'static TableError> {
    EMBEDDED_INTERSECTION
        .get_or_init(build_intersection::<ADOPTS_LAST_COLUMN_EXCEPTION>)
        .as_ref()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .find(|p| {
                p.join("Cargo.lock").is_file() && p.join("tests/fixtures/terminal-width").is_dir()
            })
            .unwrap()
            .to_path_buf()
    }

    /// Discover every committed platform directory under `fixtures_dir` and cross-check against
    /// `manifest.json` `measurements` keys and `embedded_platforms`.
    fn verify_embedded_matches_committed(
        fixtures_dir: &Path,
        embedded_platforms: &[&str],
    ) -> Result<(), String> {
        let mut on_disk = BTreeSet::new();
        for entry in std::fs::read_dir(fixtures_dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "ucd" {
                continue;
            }
            on_disk.insert(name);
        }
        let manifest: serde_json::Value = serde_json::from_slice(
            &std::fs::read(fixtures_dir.join("manifest.json")).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let in_manifest: BTreeSet<String> = manifest["measurements"]
            .as_object()
            .ok_or("manifest missing measurements object")?
            .keys()
            .cloned()
            .collect();
        let embedded: BTreeSet<String> =
            embedded_platforms.iter().map(|s| (*s).to_owned()).collect();
        if on_disk != in_manifest {
            return Err(format!(
                "committed platform directories {on_disk:?} differ from manifest.json {in_manifest:?}"
            ));
        }
        if embedded != on_disk {
            return Err(format!(
                "embedded platforms {embedded:?} differ from committed platform directories {on_disk:?}"
            ));
        }
        Ok(())
    }

    #[test]
    fn embedded_intersection_loads_all_committed_platforms_and_paths() {
        let x = Intersection::embedded().unwrap();
        let opt_a = Intersection::embedded_with::<false>().unwrap();
        let opt_b = Intersection::embedded_with::<true>().unwrap();
        assert_eq!(x, &opt_a);
        assert_eq!(x.cells("a"), Some(1));
        assert_eq!(x.cells("中"), Some(2));
        assert_eq!(opt_a.cells("✈\u{fe0f}"), None);
        assert_eq!(opt_b.cells("✈\u{fe0f}"), Some(2));
        assert!(x.check_fallback().is_empty());
        assert_eq!(
            embedded_table_bytes().len(),
            EMBEDDED_PLATFORMS.len() * crate::width::PATHS.len()
        );
    }

    #[test]
    fn embedded_platforms_match_all_committed_platform_directories_and_manifest() {
        let fixtures = repo_root().join("tests/fixtures/terminal-width");
        verify_embedded_matches_committed(&fixtures, EMBEDDED_PLATFORMS).unwrap();

        // Also confirm every embedded slice is byte-identical to its committed file and manifest sha256.
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(fixtures.join("manifest.json")).unwrap())
                .unwrap();
        for (platform, path, bytes) in embedded_table_bytes() {
            let path_name = match path {
                TerminalPath::Direct => "direct",
                TerminalPath::Ssh => "ssh",
                TerminalPath::Tmux => "tmux",
                TerminalPath::SshTmux => "ssh-tmux",
            };
            let on_disk =
                std::fs::read(fixtures.join(platform).join(format!("{path_name}.json"))).unwrap();
            assert_eq!(bytes, on_disk.as_slice(), "{platform}/{path_name}.json");
            let digest: String = Sha256::digest(bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            assert_eq!(
                digest,
                manifest["measurements"][platform]["tables"][path_name]["sha256"]
                    .as_str()
                    .unwrap(),
                "sha256 mismatch for {platform}/{path_name}.json"
            );
        }

        // Negative proof: adding a new platform directory (as M7 will for Ubuntu 24.04) MUST fail.
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("ucd")).unwrap();
        std::fs::create_dir(tmp.path().join("ubuntu-26.04-x86_64")).unwrap();
        std::fs::create_dir(tmp.path().join("ubuntu-24.04-x86_64")).unwrap();
        std::fs::write(
            tmp.path().join("manifest.json"),
            serde_json::json!({
                "measurements": {
                    "ubuntu-26.04-x86_64": {},
                    "ubuntu-24.04-x86_64": {}
                }
            })
            .to_string(),
        )
        .unwrap();
        let err =
            verify_embedded_matches_committed(tmp.path(), &["ubuntu-26.04-x86_64"]).unwrap_err();
        assert!(
            err.contains("ubuntu-24.04-x86_64"),
            "drift check did not name the new platform directory: {err}"
        );
    }

    /// Strip `#[cfg(test)] mod ... { ... }` blocks and comments from Rust source so only
    /// production code and production string literals are checked.
    fn strip_test_modules_and_comments(source: &str) -> String {
        let bytes = source.as_bytes();
        let mut out = String::with_capacity(source.len());
        let mut i = 0;
        let n = bytes.len();
        while i < n {
            // Line comment
            if i + 1 < n && bytes[i] == b'/' && bytes[i + 1] == b'/' {
                while i < n && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            // Block comment (nested)
            if i + 1 < n && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                let mut depth = 1usize;
                i += 2;
                while i + 1 < n && depth > 0 {
                    if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                        depth += 1;
                        i += 2;
                    } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                continue;
            }
            // String literal (preserve verbatim so forbidden string hints are still caught)
            if bytes[i] == b'"' {
                out.push('"');
                i += 1;
                while i < n {
                    let ch = source[i..].chars().next().unwrap();
                    out.push(ch);
                    i += ch.len_utf8();
                    if ch == '\\' && i < n {
                        let next = source[i..].chars().next().unwrap();
                        out.push(next);
                        i += next.len_utf8();
                    } else if ch == '"' {
                        break;
                    }
                }
                continue;
            }
            // Skip inline `#[cfg(test)]` blocks (attr + following braced item).
            if source[i..].starts_with("#[cfg(test)]") {
                i += "#[cfg(test)]".len();
                // Skip any additional attributes (e.g. `#[allow(...)]`) before the item.
                loop {
                    while i < n && bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    if i < n && bytes[i] == b'#' {
                        while i < n && bytes[i] != b'\n' {
                            i += 1;
                        }
                    } else {
                        break;
                    }
                }
                // Advance to opening `{` or `;`
                while i < n && bytes[i] != b'{' && bytes[i] != b';' {
                    i += 1;
                }
                if i < n && bytes[i] == b';' {
                    i += 1;
                    continue;
                }
                if i < n && bytes[i] == b'{' {
                    let mut depth = 1usize;
                    i += 1;
                    while i < n && depth > 0 {
                        if bytes[i] == b'"' {
                            i += 1;
                            while i < n {
                                if bytes[i] == b'\\' {
                                    i += 2;
                                } else if bytes[i] == b'"' {
                                    i += 1;
                                    break;
                                } else {
                                    i += 1;
                                }
                            }
                        } else if i + 1 < n && bytes[i] == b'/' && bytes[i + 1] == b'/' {
                            while i < n && bytes[i] != b'\n' {
                                i += 1;
                            }
                        } else if bytes[i] == b'{' {
                            depth += 1;
                            i += 1;
                        } else if bytes[i] == b'}' {
                            depth -= 1;
                            i += 1;
                        } else {
                            i += 1;
                        }
                    }
                }
                continue;
            }
            let ch = source[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        out
    }

    fn check_no_env_or_path_hints(rel_path: &str, source: &str) -> Vec<String> {
        let prod = strip_test_modules_and_comments(source);
        let forbidden = [
            "std::env",
            "env::var",
            "env::vars",
            "env!(",
            "option_env!(",
            "\"TERM\"",
            "\"TMUX\"",
            "\"SSH_",
            "\"TERM_PROGRAM\"",
            "\"COLORTERM\"",
            "\"LC_ALL\"",
            "\"LC_CTYPE\"",
            "\"LANG\"",
        ];
        let mut hits = Vec::new();
        for pat in forbidden {
            if prod.contains(pat) {
                hits.push(format!("{rel_path}: forbidden path/env hint {pat}"));
            }
        }
        hits
    }

    fn scan_width_tree(root: &Path) -> (usize, Vec<String>) {
        let mut files = vec![root.join("crates/hoh-client/src/width.rs")];
        for entry in std::fs::read_dir(root.join("crates/hoh-client/src/width")).unwrap() {
            let p = entry.unwrap().path();
            if p.extension().is_some_and(|e| e == "rs") {
                files.push(p);
            }
        }
        files.sort();
        let mut hits = Vec::new();
        for path in &files {
            let rel = path.strip_prefix(root).unwrap().to_string_lossy();
            let text = std::fs::read_to_string(path).unwrap();
            hits.extend(check_no_env_or_path_hints(&rel, &text));
        }
        (files.len(), hits)
    }

    #[test]
    fn width_layer_reads_no_env_or_runtime_path_hints() {
        let root = repo_root();
        let (count, hits) = scan_width_tree(&root);
        assert!(count >= 4, "expected width.rs + submodules");
        assert!(
            hits.is_empty(),
            "width layer must not read TERM/TMUX/SSH_*/env hints:\n{}",
            hits.join("\n")
        );

        // Negative proofs: implanted env or path hints MUST fail the guard.
        for sample in [
            "pub fn f() { let _ = std::env::var(\"TMUX\"); }",
            "pub fn f() { let _ = option_env!(\"TERM\"); }",
            "pub fn f() -> &'static str { \"SSH_CONNECTION\" }",
            "pub fn f() -> &'static str { std::env::consts::OS }",
            "pub fn f() -> Option<String> { env::var(\"TERM\").ok() }",
        ] {
            assert!(
                !check_no_env_or_path_hints("synthetic.rs", sample).is_empty(),
                "guard missed forbidden sample: {sample}"
            );
        }
    }

    #[test]
    fn no_path_hint_guard_catches_aliased_env_concat_char_brace_and_nested_dirs() {
        let mut missed = Vec::new();
        for (label, sample) in [
            (
                "mutJ aliased std::{env as host} + concat + TMUX_PANE",
                "use std::{env as host, sync::OnceLock};\npub fn path_hint() -> bool {\n    host::var_os(concat!(\"TM\", \"UX\")).is_some() || host::var_os(\"TMUX_PANE\").is_some()\n}\n",
            ),
            (
                "concat split literal",
                "pub fn f() -> &'static str { concat!(\"TM\", \"UX\") }",
            ),
            (
                "TMUX_PANE literal",
                "pub fn f() -> &'static str { \"TMUX_PANE\" }",
            ),
            ("STY literal", "pub fn f() -> &'static str { \"STY\" }"),
            (
                "/proc/self/environ read",
                "pub fn f() -> bool { std::fs::read(\"/proc/self/environ\").is_ok() }",
            ),
            (
                "char literal open brace in cfg(test) before production env read",
                "#[cfg(test)]\nmod tests {\n    fn brace() { let _ = '{'; }\n}\npub fn prod() { let _ = std::env::var(\"TMUX\"); }\n",
            ),
        ] {
            if check_no_env_or_path_hints("synthetic.rs", sample).is_empty() {
                missed.push(label);
            }
        }

        // Recursive scan proof: a nested file under width/sub/deep/hint.rs must be scanned.
        let tmp = tempfile::tempdir().unwrap();
        let width_root = tmp.path().join("crates/hoh-client/src");
        std::fs::create_dir_all(width_root.join("width/sub/deep")).unwrap();
        std::fs::write(width_root.join("width.rs"), "pub fn clean() {}\n").unwrap();
        std::fs::write(
            width_root.join("width/sub/deep/hint.rs"),
            "pub fn hint() -> Option<String> { std::env::var(\"TMUX\").ok() }\n",
        )
        .unwrap();
        if scan_width_tree(tmp.path()).1.is_empty() {
            missed.push("recursive width/sub/deep/hint.rs");
        }

        assert!(
            missed.is_empty(),
            "no-path-hint guard missed bypass cases: {missed:?}"
        );
    }
}

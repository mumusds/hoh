#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::prelude::rust_2024::panic;
    use std::prelude::rust_2024::*;

    use crate::embedded::*;
    use crate::*;
    use sha2::{Digest, Sha256};
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    fn repo_root() -> PathBuf {
        let mut dir = std::env::current_dir().unwrap();
        loop {
            if dir.join("Cargo.lock").is_file()
                && dir.join("tests/fixtures/terminal-width").is_dir()
            {
                return dir;
            }
            if !dir.pop() {
                panic!("repo root not found from current_dir");
            }
        }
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
            // `ucd` is locked Unicode data, not a measured platform.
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
        let owned = Intersection::embedded().unwrap();
        let x = &owned;
        let opt_a = build_intersection::<false>().unwrap();
        let opt_b = build_intersection::<true>().unwrap();
        assert_eq!(x, &opt_b);
        assert_ne!(x, &opt_a);
        assert_eq!(x.cells("a"), Some(1));
        assert_eq!(x.cells("中"), Some(2));
        assert_eq!(opt_a.cells("✈\u{fe0f}"), None);
        assert_eq!(opt_b.cells("✈\u{fe0f}"), Some(2));
        assert!(x.check_fallback().is_empty());
        assert_eq!(
            embedded_table_bytes().len(),
            EMBEDDED_PLATFORMS.len() * crate::PATHS.len()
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
        // A count alone can hide a duplicated path in place of another one.
        let mut missing = BTreeSet::new();
        for (platform, entry) in manifest["measurements"].as_object().unwrap() {
            assert_eq!(entry["tables"].as_object().unwrap().len(), 4);
            for name in ["direct", "ssh", "tmux", "ssh-tmux"] {
                missing.insert((platform.as_str(), name));
            }
        }
        assert!(!missing.is_empty());
        for (platform, path, bytes) in embedded_table_bytes() {
            let path_name = match path {
                TerminalPath::Direct => "direct",
                TerminalPath::Ssh => "ssh",
                TerminalPath::Tmux => "tmux",
                TerminalPath::SshTmux => "ssh-tmux",
            };
            assert!(
                missing.remove(&(platform, path_name)),
                "unexpected or repeated {platform}/{path_name}"
            );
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

        assert!(missing.is_empty(), "missing embedded tables: {missing:?}");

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

    /// CR048-001 layout of a span-2 cluster under the `<true>` builder (was `embedded_with::<true>`).
    #[test]
    fn exception_builder_lays_out_vs16_on_the_boundary() {
        use crate::{Cell, Placed};

        let ix = build_intersection::<true>().unwrap();
        let cluster = "✈\u{fe0f}";
        let span: u16 = 2;
        let s = usize::from(span);
        assert_eq!(ix.cells(cluster), Some(span));
        for width in [s, s + 1, s + 5, 80, 120, 180] {
            let prefix_len = width - s;
            let line_fit = format!("{}{cluster}Z", "a".repeat(prefix_len));
            let rows = ix.layout(&line_fit, width);
            assert_eq!(rows.len(), 2, "C={width} at C-s");
            assert_eq!(rows[0].len(), width, "C={width} at C-s row 0");
            assert_eq!(
                rows[0][prefix_len],
                Placed {
                    at: prefix_len,
                    cell: Cell::Head { cluster, span },
                }
            );
            assert!(rows[0][(prefix_len + 1)..width].iter().all(|cell| {
                *cell
                    == Placed {
                        at: prefix_len,
                        cell: Cell::Continuation,
                    }
            }));
            assert_eq!(
                rows[1],
                vec![Placed {
                    at: prefix_len + cluster.len(),
                    cell: Cell::Head {
                        cluster: "Z",
                        span: 1,
                    },
                }]
            );

            let prefix_over = width - s + 1;
            let line_wrap = format!("{}{cluster}Z", "a".repeat(prefix_over));
            let rows = ix.layout(&line_wrap, width);
            assert_eq!(rows[0].len(), prefix_over, "C={width} at C-s+1");
            assert!(rows[0].iter().all(|placed| matches!(
                placed.cell,
                Cell::Head {
                    cluster: "a",
                    span: 1
                }
            )));
            assert_eq!(
                rows[1][0],
                Placed {
                    at: prefix_over,
                    cell: Cell::Head { cluster, span },
                }
            );
            assert!(rows[1][1..s].iter().all(|cell| {
                *cell
                    == Placed {
                        at: prefix_over,
                        cell: Cell::Continuation,
                    }
            }));
            let trailing = Placed {
                at: prefix_over + cluster.len(),
                cell: Cell::Head {
                    cluster: "Z",
                    span: 1,
                },
            };
            if width > s {
                assert_eq!(rows[1][s], trailing, "C={width} marker follows the span");
            } else {
                assert_eq!(rows[2][0], trailing, "C={width} marker starts the next row");
            }
            let narrow = s - 1;
            let narrow_rows = ix.layout(cluster, narrow);
            assert!(
                narrow_rows.iter().all(|row| row.len() <= narrow),
                "C={width} narrow row wider than {narrow}"
            );
            let rendered: String = narrow_rows
                .iter()
                .flatten()
                .map(|placed| match placed.cell {
                    Cell::Fallback(ch) => ch,
                    ref other => panic!("expected Fallback, got {other:?}"),
                })
                .collect();
            let hand = {
                let parts: Vec<String> = cluster
                    .chars()
                    .map(|c| format!("U+{:04X}", u32::from(c)))
                    .collect();
                format!("<{}>", parts.join(" "))
            };
            assert_eq!(rendered, hand);
        }
    }
}

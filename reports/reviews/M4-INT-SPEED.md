# Review record: M4 INT-SPEED, four slow test targets of the integration check

Tests only: `crates/hoh-client/tests/ui_glyph_inventory.rs`, `width_oracle.rs`, `crates/hoh-app/tests/spec_source/inputs/matrix.rs`, `tools/terminal-width/tests/compare_dirs.rs`, and the inventory's entry in `docs/22-tooling.md`. Author: Claude. No case, clause, target, profile or expected text is taken away; no limit changes.

**What changed.** The glyph inventory lets cargo build the dependencies only, takes over the rustc command that cargo has for each of the workspace's targets, and runs these commands itself beside each other. Before, cargo's lock ran them one after the other. The other three targets run their cases on several threads and count that each case ran once. Developer's times, single thread and cold unless said: glyph inventory 1039 s to 239 s (117 to 160 s warm, by load), `width_oracle` 154 s to 19 s, `compare_dirs` 113 s to 88 s, the `spec_source` matrix 334 s to about 110 s.

**Proof that the inventory reads the same.** The facts of the product scan (102,672,345 bytes, normalised) are the same bytes as main's, compared by the author and by the reviewers with tools of their own.

## Round 1 (reviewer Codex): FAIL

| Finding | Severity | Disposition |
|---|---|---|
| INTSPD-R-100 | high | Fixed: the wrapper was a shell script and lost environment names that no shell takes (`UI-CAPTION`), so a glyph from such a variable was missed |
| INTSPD-R-101 | high | Fixed: two targets could get one file name and read each other's MIR; the files are now named by the target's number, and the scan refuses two equal paths |
| INTSPD-R-102 | low | Fixed: docs/22 |
| INTSPD-R-103 | low | Fixed: what the wrapper writes lies in a directory of the scan's own, mode 0700 |

`width_oracle`, `compare_dirs` and the matrix passed in this round and are unchanged since.

## Round 2 (Codex, fix diff only): FAIL

| Finding | Severity | Disposition |
|---|---|---|
| INTSPD-R-150 | high | Fixed: after an upgrade the dependencies that the OLD wrapper had built were reused; the wrapper's file name now has a digest of its text |
| INTSPD-R-151 | medium | Fixed: an empty or cut dep-info file passed; the unit's own rule and the root file's checksum are now required |
| INTSPD-R-152 | medium | Fixed: the second patch on a shell was one too many; the wrapper is a small Python program that runs a command in its own place |
| INTSPD-R-153, R-154 | low | Fixed |

## Round 3 (fix diff only)

Codex's session was ended by its provider before a report and counts for nothing; its programs were given to the next reviewer as leads.

Reviewer Grok: PASS, no critical, high or medium. R-150 to R-154 are closed, each reproduced again; three mutants, each found; the wrapper compared with a direct run for arguments, environment, input, descriptors, status and signals; reuse by cargo looked at by inode in both profiles, there and back. The product scan's facts equal those of main's scanner on the same sources: 102,672,345 bytes, sha256 `0cf2b580…`, 905 glyphs.

| Finding | Severity | Disposition |
|---|---|---|
| INTSPD-R-250 | low | Backlog: the root file is looked for among all arguments of rustc, so the crate's name `a` passes for a root file `a`. It takes another unit's record at this unit's path, which a scan with its own directory and numbered files does not produce |
| INTSPD-R-251 | low | Backlog, outside the diff: a crate that is `rlib` and `cdylib` at once cannot be scanned; the scan fails loudly and the workspace has none |

Known limits, stated in the code: a line taken out of the middle of a dep-info file is not noticed; a SIGXFSZ that the starter ignored is at its default in a command that the wrapper lets through; a scan's own rustc leaves one library file in its target directory (backlog).

Reports: `.hoh-dev/int-speed/`.

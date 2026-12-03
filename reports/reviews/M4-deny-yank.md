# Review record: pin-project-lite 0.2.17 yanked upstream (PR #170)

Why: `pin-project-lite 0.2.17` was yanked upstream on 2026-12-02, so `cargo deny` advisories (`deny.toml`
`yanked = "deny"`) failed on main and on every open branch (first seen on PR #169's CI). PR #170 moved only that crate
to 0.2.19 with `cargo update -p pin-project-lite` and refreshed the compat suite's Cargo.lock digest
(`crates/hoh-agents/src/compat/definition/cargo-lock.sha256`), as `compat/definition.rs` says. The lock-digest test was
red with the old digest, then green; full `cargo deny`, the hoh-agents tests, bundle, static and pre-pr passed before
the push, and CI passed (12 of 12) before the rebase merge.

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 | Grok, attempt `c947d909`, YANK-100..199 | PASS, no findings |

What the review checked:
- The Cargo.lock diff is this one package (version and checksum), with no other package or feature changed, and the
  digest file equals the sha256 of the new lock.
- 0.2.19 is a declarative-macro crate with no build script, proc-macro or dependencies, and no file, network or
  process use. Its CHANGELOG says 0.2.17 and 0.2.18 were both yanked for the defect 0.2.19 fixes: `project_replace`
  together with `PinnedDrop` broke the drop guarantee, and 0.2.19 now rejects the syntax pin-project rejects. The index
  marks 0.2.18 yanked too, so moving straight to 0.2.19 is right.
- MSRV (1.37) and the license (Apache-2.0 OR MIT) are unchanged. No workspace crate uses the macro, and none of the
  eight dependent crates uses a tightened form; tokio's `#[project(!Unpin)]` expands as before.

Lesson recorded for docs/24 (candidate 18): an upstream registry event turns every branch red at once; it is fixed
once on main by one owner, and the other branches take the fix by rebase.

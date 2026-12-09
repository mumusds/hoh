# Review record: serde, serde_core and serde_derive 1.0.229 yanked upstream

Why: `serde`, `serde_core` and `serde_derive` 1.0.229 were yanked upstream on 2026-12-08, so `cargo deny` advisories
(`deny.toml` `yanked = "deny"`) failed on main and on every open branch (first seen on PR #208's CI, product-static).
As for PR #170 (reports/reviews/M4-deny-yank.md), the lead moved only these three crates to 1.0.230 with
`cargo update -p serde -p serde_core -p serde_derive` and refreshed the compat suite's Cargo.lock digest
(`crates/hoh-agents/src/compat/definition/cargo-lock.sha256`), as `compat/definition.rs` says. The lock-digest test
`the_lock_digest_is_the_workspace_lock` was red with the old digest, then green; full `cargo deny`, static, the
hoh-agents tests and bundle passed before the commit, and pre-pr before the push. Lead evidence:
.hoh-dev/deny-yank-serde/lead/.

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 | Claude, attempt `a84e3850`, YANK2-R-001..099 (read-only content review of the two files before the commit) | PASS; lows 001, 002 |

What the review checked:
- The Cargo.lock diff is these three packages (version and checksum), with no other package, dependency edge or
  feature changed; the three new checksums equal the sha256 of the cached `.crate` files; the digest file is the new
  lock's sha256 plus a newline, the format the test asserts.
- 1.0.230 is the newest release and not yanked (local index cache). Between 1.0.229 and 1.0.230: serde_derive drops
  `#[automatically_derived]` only on the inherent impl generated for `#[serde(remote = ...)]`; serde and serde_core
  declare rust-version 1.71 instead of 1.56 and remove cfgs needed only by compilers older than 1.71 (no behaviour
  change on 1.99), with formatting-only edits elsewhere (error texts unchanged). The workspace's 228 derives use no
  `remote`, so no derive output we rely on changes.
- MSRV (1.71) stays below the workspace's 1.99; the license stays `MIT OR Apache-2.0`.

Lead decisions:
- Round 1 has no critical, high or medium finding: passed.
- YANK2-R-001 (the manifests keep `serde = "1.0.229"` as the floor): kept. A fresh resolve of `^1.0.229` cannot pick
  a yanked version, builds are `--locked`, the workspace is `publish = false`, and a floor below the locked version is
  existing practice (serde_json); raising it would touch five manifests, one of them a compat definition file, for no
  observable gain.
- YANK2-R-002: the upstream reason for the yank is not verified (no changelog shipped); the reviewer's inference (an
  understated rust-version) is recorded as an inference only. It does not change the choice of 1.0.230.

## Amendment 2026-12-09 (after the merge)

- Round 2 (independent): the fix and this record were written by the lead (Claude) and round 1 was a Claude session; by
  the owner's rule of 2026-12-09 (a change is never reviewed by the agent that wrote it) agy reviewed the commit.

| Round | Reviewer, session | Verdict |
|---|---|---|
| 2 | agy, attempt `2f54db1c`, YANK2-R-100..199 (the committed fix and record, frozen copy) | PASS; medium 100, low 101 |

- YANK2-R-100 (medium): line 9 said "and pre-pr before the push" in the past tense when the commit was made, before
  pre-pr had run. The branch was pushed only after that pre-pr finished: `bash scripts/dev/pre-pr.sh` on the fix commit
  exited 0 ("== pre-pr: all ok": deny, static, build, workspace 2197 s, both fault matrices, deployment, bundle;
  .hoh-dev/deny-yank-serde/lead/pre-pr.log). Records state only checks that have finished.
- YANK2-R-101 (low): the commit subject tags REQ-062; the requirement this change serves is REQ-027 (the compat suite's
  lock digest), as in #170. The merged commit is not rewritten; this amendment names the right tag.

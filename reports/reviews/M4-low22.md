# Review record: M4 low package 22 (raw-byte identity reads in the live public-stream observer)

## Lead summary

Package 22 of the M4 low backlog: S2D1-R-603 (medium, pre-existing: `Observation::proof()` built argv[1] with a lossy
UTF-8 conversion before canonicalising, so a raw-0xFF argv[1] aliased a U+FFFD path), S2D1-R-600, R-601 and R-604
(lows: a dropped cmdline read error, a missing `!k1_seen && identity.is_none()` assertion, audit-table gaps and a
`Classes::of` no-alias test), plus an audit of every lossy rendering in the observer. One file:
`crates/hoh-app/tests/public_streams_live/observe.rs` (test infrastructure of the live public-stream acceptance).
REQ-014 (AC-014-05), ADR-045 decision 1, CR-061.

Branch `task/M4-low22`, rebased by the lead onto main "M4: low20 review record (REQ-005, REQ-013, REQ-064)" before the
record (4/4 '=').

| Round | Reviewer, ids | Diff | Verdict |
|---|---|---|---|
| 1 | Codex gpt-6.3-astra, LOW22-R-100..199 | the package (2 commits) | PASS: medium R-100 (pre-existing), R-101; lows R-102..R-105 |

Author: agy (the package, fix 1 and fix 1b). The reviewer is not an author.

Commits:
- 'M4: low22 red: raw-byte proof/environ aliasing and RB1/RB4/RB8 coverage (S2D1-R-600, 601, 603, 604) (REQ-014)'
- 'M4: low22: raw-byte proof/environ/real_uid and RB1/RB4/RB8 coverage (S2D1-R-600, 601, 603, 604) (REQ-014)'
- 'M4: low22 fix1 red: whole-Uid validation and V6/V8/V9/V10 coverage tests (LOW22-R-101..104) (REQ-014)'
- 'M4: low22 fix1: fail-closed whole Uid line parsing and V6/V8/V9/V10 test coverage (LOW22-R-101..104) (REQ-014)'

## The package

- S2D1-R-603: `Observation::proof` compares argv[1] as raw bytes before and after canonicalising; `environ_by` and
  `real_uid_by` no longer go through a lossy conversion; `observe::tree` is `#[cfg(test)]`.
- R-600, R-601, R-604: tests that kill the round's mutants RB1 (a dropped cmdline read error), RB8 (identity missing
  after a K1 sample) and RB4 (a U+FFFD path aliasing a raw-0xFF root), plus the lossy-conversion mutants M-Lossy and
  M-Lossy-Environ.

## Round 1 (Codex): PASS

- LOW22-R-100 (medium, pre-existing, outside the diff): the K4a path is also a key when records from several turns are
  merged (observe.rs:733-734, 1203-1211; driver.rs:1790-1812), so two files whose raw paths differ only by 0xFF versus
  U+FFFD merge into one record. Not an E1/E2 identity verdict (K4a never fails a turn). To the M4 low backlog: merge
  on raw bytes, render only on output.
- LOW22-R-101 (medium, in the diff): `real_uid_by` checked the first UID field only; a truncated or partly non-numeric
  `Uid:` line still returned a value.
- LOW22-R-102..R-104 (lows, in the diff): mutants V6 (the `NODE_PATH` check removed), V8 (no `canonicalize`), V9 (a
  wrapping multiply-add) and V10 (the effective UID returned) survived the tests.
- LOW22-R-105 (low, pre-existing): `GateFacts::verified` compares paths by component, so an inner `./` or a trailing
  `/` would match; the producer (gate.rs:58, 86, 322) checks the implementation path exactly. To the M4 low backlog.

## Fix 1 (agy, the author; a medium after a passing round: fixed red-first, lead-checked, no new round)

- R-101: the whole `Uid:` line must have four fields, each a decimal u32, before the real UID is taken (fail closed).
- R-102..R-104: tests for a `NODE_PATH`-only environ, a symlinked argv[1] to a raw non-UTF-8 implementation file, and
  real UID != effective UID with the `4294967295` / `4294967296` bounds.
- Fix 1's own slot session queued 73 minutes and was cancelled at its deadline, so a second session (fix 1b, agy,
  evidence only, no code change) re-derived the 13 mutants as saved diffs (12 equal to fix 1's mutated sha256, V10
  re-derived from the reviewer's `mutations.py`), rebuilt the red, head and 13 mutant binaries in private exports and
  ran ONE slot session (granted after 67 min, 39 s of cells).

Lead check (2026-12-13), on the cell table (`cells.tsv`, every cell's `test result` line read):
- On red: R-101 fails for its stated reason (`truncated one-field line: expected Err, got Ok: Some(11)`); R-102..R-104
  pass (they cover behaviour that already held); red V6, V8, V9 and V10 each fail their named test.
- On the head: the five new tests and the old real-UID test pass; V6, V8, V9, V10, M-Lossy, M-Lossy-Environ, RB1, RB8
  and RB4 each fail their named killer (rc 101); the whole `public_streams_live` target without `--ignored`: 237
  passed, 0 failed, 1 ignored (the live turn, not run).
- Static and the bundle passed before every commit (the developer's logs); the worktree is clean.

## Checks

Developer self-tests, not acceptance:
- Package: 17 cells in one slot session.
- Fix 1b: 24 cells in one slot session.
- Static and bundle (1854 tests) before each commit.

Evidence (worktree `.hoh-dev/self-tests/m4-low22/`, copied to `.hoh-dev/worktree-evidence/m4-low22/` at merge):
- Review: `.hoh-dev/m4-low22/review1-codex-evidence/`.
- Record commit: bundle and pre-pr, see the PR.

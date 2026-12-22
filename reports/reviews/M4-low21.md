# Review record: M4 low package 21 with pre-QA PK6a part 1 (test helpers that own processes and read screens)

## What

Package 21 of the M4 low backlog and, on the same branch, part 1 of the pre-QA package PK6a. No AC, TEST, gate, threshold,
migration or fixture changes.

- **Low 21** (12 commits): the test world stops only hosts it can prove it owns (raw command line bytes, pid and start time);
  a scroll step answers from the first complete frame drawn after the program read the key and waits for input again; every
  outcome of `scroll_step_checked`, `World::stop` and ATTACH-106's guard is a typed answer. Product code: the statusline gives the
  "omitted field" hint a row of its own when the last row is full, and `ui_save` ties the rename to the lock its recheck ran
  under (a type, no new behaviour); a source comment and two ADR notes.
- **PK6a part 1** (4 commits): LOW21-R-304 (a program polling another descriptor counted as "waiting for input"), LOW21-R-305 (a
  frame seen after the deadline was accepted) and FLAKE-89 (a page turn was judged from the event count, before the body moved).
  Test helpers only: `crates/hoh-app/tests/pty/mod.rs`, `world_smoke.rs`, `tui_pty.rs`, `tests/keyboard/`.

## Low 21 rounds

The author is Claude (a fresh session per fix). Reviewers: Codex (half A) and Pi (half B).

| Round | Half A, Codex | Half B, Pi | Answer |
|---|---|---|---|
| 1 | FAIL: R-100, R-102 critical; R-101, R-103..R-106 high | PASS; lows R-150, R-151 | Fix 1: signal or delete only on positive proof of ownership; the leftover-dir sweeper withdrawn |
| 2 | FAIL: R-200 critical; R-201, R-202 high | PASS | Design correction DC-LOW21-OWN-FRAME (identity by bytes, the frame after a fence); fix 2 |
| 3 | FAIL: R-300 high | PASS | Design correction DC-LOW21-MUT; fix 3 |
| 4 (cap) | FAIL: R-400..R-402 high | - | Root-cause correction DC-LOW21-OUTCOMES (closed outcome contracts); fix 4 |
| Final | FAIL: R-500..R-504 high | PASS; low R-550 | LOW21-FINAL-A: fix 5 red-first, then a mutant replay instead of another round |

Every critical/high of the final round is fixed by fix 5, and all 15 of its mutants are killed. The replay (Codex) of the older
inventories found 68 of 335 definitions surviving. LOW21-FINAL-C, under the owner's directive of 2026-12-14 (mainline first, no
tests added only to raise kill counts), put them into the backlog: they concern the strength of tests of test helpers, not a
product defect. **Limit:** the outcome contracts are proved to the extent of fix 5's own mutants and the replay's 267 killed rows,
not beyond.

## PK6a part 1 rounds

The author is Codex.

| Round | Reviewers | Verdict |
|---|---|---|
| 1 | Claude (input wait, frame deadline; PK6A1-R-100..149); agy (FLAKE-89, regressions; R-150..199) | FAIL (Claude): R-100 high, R-101..R-104; PASS (agy): R-150..R-152 |
| 2 (fix diff) | fresh Claude (R-200..249) | PASS: lows R-200..R-202; five own mutants killed; no assertion loosened |

| Finding | Severity | Disposition |
|---|---|---|
| R-100: a program that ends after reading the key, before it is reaped, was called "not waiting"; an old test failed 23 of 60 times | high | Fixed: a failed `/proc` read is a sample, not a verdict; a gone, Z or X process is named as ended |
| R-102: one transient read error of a live process ended the wait | medium | Fixed by the same rule |
| R-101, R-103, R-150 | low | Tests added in fix 1 |
| R-152: a second page-up call site judged the turn by the event count | low | Fixed: the shared `workspace_page_up` |
| R-104 (`death_watch` treats every poll error as "not ended"), R-151 (narrow terminal sizes, no caller) | low | Backlog |
| R-200: at the deadline the wait can report an old read error although later reads worked | low | Backlog (text only, the verdict is right) |
| R-201: a pane program reaped between two reads gives an error without its pid | low | Backlog |
| R-202 (question): another PageUp loop in `tui_pty.rs` stops when the screen does not change | low | Backlog, to check with the flake batch |

## Verification

- Lead check of fix 1 (`.hoh-dev/m4-preqa/pk6a1-fix1-lead/steps.log`): `world_smoke` 83 passed; both new tests fail on the red commit
  for the stated reasons; the two mutants (Z/X answer dropped; state check dropped in `scroll_step`) are each killed by the named
  test; the formerly failing test 60 of 60; the late-reap, table and FLAKE-89 tests 20 of 20; TEST-010-01 passes.
- LOW21-R-409 and R-410 (command line prefix, start-time error) are not reproducible on this head: `bound_claim` returns the error;
  fix 1 adds the two missing error cases.
- Evidence: `.hoh-dev/m4-low21/`, `.hoh-dev/m4-preqa/pk6a1-*`. The developers' self-tests are copied to
  `.hoh-dev/m4-low21/worktree-self-tests-final/` at merge.
- Pre-pr runs on the commit that carries this record. The result is in the PR description.

## Open items (M4 low backlog)

LOW21-R-550, the 68 surviving helper mutants (LOW21-R-600..619), PK6A1-R-104, PK6A1-R-151, PK6A1-R-200..R-202, and the leftover-dir half of
T07S3B-A-104.

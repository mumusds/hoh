# Review record: M4 pre-QA package PK3b (hoh-core object lifecycle, source-tree guard, spawn tests)

## What

PK3b is a package of the M4 pre-QA program. The lead's rulings are in `.hoh-dev/m4-preqa/lead-rulings.md` (R3, R4, and
the sections 'PK3b started' and 'PK3b delivered -> rulings -> review'); the items come from Pi's inventory,
`.hoh-dev/m4-preqa/inventory.md` row PK3b. It changes `crates/hoh-core` only: one product fix in
`persistence/object_lifecycle/roots.rs` and tests. No gate, threshold, locked contract, migration or recorded fixture
changes.

| Item | Class | Change |
|---|---|---|
| LOW9-R-104 | (a) | The refresh's re-read of late documents shares one 16 MiB byte budget, checked before each read (nested documents included through the one `Resolver` of a refresh). At the budget the sweep runs; one byte over defers the whole sweep (no object deleted, candidates cleared) and the next full mark, which has no total budget, recovers. Results otherwise unchanged ("manifest digest mismatch" as before). |
| GTM-R-103 | (b) | The moved-test-file guard fails on any moved file outside `tests`/`*_tests` paths and the ten listed, reviewed exceptions; every old sample and assertion kept (74 moved entries equal). |
| FLK3639-R-300 / R-301 | (b) | New spawn tests in a child process: a status the reaper consumes after a pidfd open failure; ECHILD and registration at `spawn_by`'s return. Each fails on a mutant the old test passed. |
| LOW9-R-105, BATCH10-R-100, r1_local_alias | (d) | Closed with evidence: 746b9928f (indexed diagnostics); the low13 record's mutant rows; the low20 record's withdrawal. |
| M4T03S4-209 | design note | Not cancellable GC mark: options A (stop token through Store, paged scan, discard an unfinished mark) and B (resumable shards); recommendation A. Code later. |

Moved out of PK3b by the lead's rulings (P3B-Q2..Q4): S5B0-R-204 (both reds reproduced, commit kept at the local tag
`keep/pk3b-s5b0-r204-red`) and GTM-R-104/501 to a new package PK3c; FLAKER-101..104 to PK5b.

Commits (by subject):
- 'M4: preqa-pk3b red: exercise late manifest overflow, hidden product files and pidfd failure waits (LOW9-R-104,
  GTM-R-103, FLK3639-R-300/301) (REQ-036, REQ-062, REQ-064)'
- 'M4: preqa-pk3b: bound late manifest bytes and flag unexpected test-only moves, verify pidfd regressions (LOW9-R-104,
  GTM-R-103, FLK3639-R-300/301) (REQ-036, REQ-062, REQ-064)'

Author: Codex (gpt-6.3-astra). Self-tests: hoh-core lib 1769 passed / 19 ignored, ui_glyph_inventory 35, clippy,
static, bundle (2916) green; its pre-pr stopped at the report deadline inside workspace (52 targets, 2188 passed, 0
failed), so the lead runs pre-pr once on the rebased head.

## Independent review (fresh Claude; author differs): PASS

Frozen read-only checkout at the pre-rebase head (base 386c2d17c), ids PK3B-R-100..149, evidence
`.hoh-dev/m4-preqa/pk3b-review-claude-evidence/` (SHA256SUMS). The reviewer confirmed the budget covers every read
(the only file read is `object()`, charged before reading; recursion shares the refresh's one Resolver), that an
over-budget refresh deletes nothing and the next full mark recovers, opened each of the ten exceptions (each declared
under `#[cfg(test)]` or `cfg(all(test, debug_assertions))` by its parent), found no loosened assertion (the
source_tree_tests.rs change is six non-whitespace lines, each equivalent), and ran the new spawn tests 147 times (max
0.07 s, 100 of them beside the whole lib). hoh-core lib 1769/0/19 on the head. Eight mutants of its own: six killed,
two survived (findings R-100, R-101).

| Finding | Severity | Disposition |
|---|---|---|
| PK3B-R-100: no test of a NESTED late document sharing the budget (mutant 'refund after a nested parse' survives) | low | PK3c (test-only addition) |
| PK3B-R-101: check_moved's failing branch tested only with a file at a crate's src root (mutant 'root-level only' survives) | low | PK3c |
| PK3B-R-102: the exception list is closed in one direction only (a listed file that stops being moved is not reported) | low | PK3c |
| PK3B-R-103: FLK3639-R-301 relies on the one-second END_WAIT; 147 runs green; judged not flaky | low | FLAKE observation table; adjust only on a recorded failure |
| PK3B-R-104: a deferred sweep logs one host stderr line per round; no cumulative signal if every round defers | low | M4 low batch (same class as the existing 64-document cap; deletion safety unaffected) |

Pass condition met: no critical, high or medium finding.

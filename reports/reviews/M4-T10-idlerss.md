# Review record: M4-T10 idle RSS (IDLERSS-01, IDLERSS-02; DC-IDLERSS)

## What

The S2CPROBE-01 investigation (fresh Claude, no commit; `.hoh-dev/m4t10/idle-rss/claude-final.txt`, reproduced 3x)
found why an idle host plus TUI kept 138 MiB RSS: glibc keeps freed heap.

- IDLERSS-01: the object GC's mark phase at every host start held the whole reference closure as Strings (42.2 MiB of
  references for 79,604 rows, 12.4 MiB of artifact paths). That left 73.3 MiB free but not returned after one round.
- IDLERSS-02: short-lived SQLite read connections without a `cache_size` leave about 2.2 MiB per thread arena.

The lead's design DC-IDLERSS (rules I1-I7, `.hoh-dev/m4t10/lead-notes.md`) made the slice A + C:
- A: compact mark structures: 32-byte digests, owner-table ids, artifact rowids, and `ArtifactPaths` holding only the
  paths looked up. The set of objects GC deletes must be element-wise equal to the old mark's (I2). A path the walk never
  looked up fails closed with a diagnostic, and the collection deletes nothing.
- C: `PRAGMA cache_size=-256` on every non-writer connection. The writer's cache is unchanged.

Commits (in order):
- 'M4-T10: idlerss red: what one object collection and closed read connections leave on the heap, the mark against the resolver before it (IDLERSS-01, IDLERSS-02) (REQ-064)'
- 'M4-T10: idlerss: a compact object GC mark and a 256 KiB page cache on read connections (DC-IDLERSS; IDLERSS-01, IDLERSS-02) (REQ-064)'
- 'M4-T10: idlerss fix1: a test for the path no walk looked up: its diagnostic stops the whole collection (IDLERSS-R-100) (REQ-064)'

Authors:
- The slice and fix 1: fresh Claude sessions.
- Design and rulings: the lead.
- Reviewers: agy and Pi, never Claude.

## Round 1 (two complementary reviewers, at 5a02c4779 on main 1a42e3648)

| Half, reviewer, ids | Verdict |
|---|---|
| A: the mark, roots and reference equality, agy, IDLERSS-R-100..149 | PASS. Medium R-100; lows R-101..R-103. |
| B: reader cache and the RSS tests, Pi, IDLERSS-R-150..199 | PASS (lead reading of Pi's cells against Pi's pass condition). Lows R-150..R-155. |

Half A (agy) covered:
- Audit: all 11 owner tables and every event kind with paths against 1a42e3648; the digest and rowid keys; the
  fail-closed guard for unregistered paths; the in-place refresh in the writer transaction; the `reference.rs` sha256
  pin and its independence.
- Equivalence: on the synthetic store and on a copy of the fx-184c7b7b fixture.
- Cost claims, measured: an off-writer scan of 1M events took 119.62 ms median at `cache_size=-256`.
- Mutants: 4, of which 3 were killed.
- Whole suites: hoh-core --lib; hoh-app observability, host and ui_queries.

The finding:
- IDLERSS-R-100 (medium): the surviving mutant ra4 replaces the guard for a path not looked up (`roots.rs` ~282-285)
  with `unwrap_or_default()`. No test caught it, because every mark test refreshes `ArtifactPaths` first.

Half B (Pi) prepared its cells as scripts and the lead ran them (`.hoh-dev/m4t10/idlerss-review-b-pi-lead-run2/`). The
lead's reading is in `LEAD-VERDICT.md`:
- 63 valid cells, each with its expected rc.
- 9 rows came out "UNEXPECTED" only because Pi's summary regex expected "left N KiB, over X". The tests print "left N
  KiB behind, over X", and each log fails at the stated line for the stated reason.
- Whole targets on the head: hoh-core --lib 1725, host 57, ui_queries 99.
- RSS runs: plain 10/10 and under load 20/20.
- Mutants mb1..mb4 behaved as stated.
- A first run without `.hoh-dev/env.sh` (rc 127) is kept as `*.noenv.*` and is void.

## Fix 1 (lead-checked; a PASS round's medium, no further round)

The test is `mark_tests.rs` `idlerss_r100_a_path_not_looked_up_stops_the_collection`, test only:
- It resolves an `attempts` row and a path-only `run.baseline_process_ended` event, whose paths were never looked up.
- It asserts:
  - both diagnostics, naming the paths;
  - no candidate;
  - no deletion;
  - every object file still present;
  - `ui_object_references` unchanged.
- On the product code it passes. On ra4 it fails with diagnostics `[]` instead of the two "was not looked up" lines,
  while the 4 older mark tests still pass on ra4.
- Four probes on a private copy show that each later assertion fails on ra4 on its own. ra4 deletes the object the
  event's path protects.

Other checks: hoh-core --lib 1726 passed; `static.sh` rc 0; bundle 2269 OK.

The lead read the test and the logs (`.hoh-dev/self-tests/m4t10/idlerss/fix1/results.tsv`). R-100 is RESOLVED.

## Deferred (low backlog, `.hoh-dev/m4-low-backlog-lead.md` "idle-RSS round 1 lows")

- IDLERSS-R-101: the sweep test's late path is shared by an event that protects a sha.
- IDLERSS-R-102: `every_root` omits `team.binding_change_pending` and the fallback.
- IDLERSS-R-103: IDLERSS-COST omits the rowid seeks of `gc::index()` in the writer transaction (~86 ms for 80k).
- IDLERSS-R-150 and R-151: the two-openers tripwire is narrower than G6; `cache_size` also lowers the sorter spill
  floor, which S2-C must confirm in its p95 budgets.
- IDLERSS-R-152: the connection diagnostics lack `cache_size`.
- IDLERSS-R-153: I5 is one run per side; S2-C must show at least 3 rounds and the worst case.
- IDLERSS-R-154 and R-155: Linux/glibc assumptions; `split_once` on the first `RssAnon `.

## Round 2: CI's RSS failure, fix 2 and fix 2b (DC-IDLERSS Amendments 1-2)

CI on PR #300 failed `idlerss_01_a_collection_leaves_little_heap_behind` deterministically on both runs: 'left 11996
KiB behind, over 11622'. On this VM, 20 runs had given 7,720-7,748 KiB. The bound had been derived from one
environment only. That was a defect of the derivation, not of the product. Amendment 1 (`.hoh-dev/m4t10/lead-notes.md`)
requires the bound to be derived over every environment the gate runs in.

Fix 2 (fresh Claude, `.hoh-dev/m4t10/idlerss-fix2-claude-final.txt`) reported BLOCKED, with the root cause found by
env-only experiments:
- The cause is the glibc version. The same binary on the same kernel leaves 7.7 MiB on glibc 2.43 (this VM) and 12.0
  MiB on glibc 2.39 (an ubuntu:24.04 container with 4 CPUs: 11,992-12,024 KiB, CI's 11,996 reproduced within 0.2 %).
- CPU count, arena_max and the kernel do not move the residue.
- The partial regression m7 (the refresh keeps every artifact path) leaves 9,768-9,800 KiB on glibc 2.39. That is less
  than the fixed code, so no RSS bound can kill it there.

Amendment 2 sets the design:
- The bound is 18,036 KiB, which is 1.5 x 12,024. The old code's minimum over both environments is 60,488, and 2 x
  18,036 = 36,072 stays below it.
- m7 is killed by a deterministic structural test instead of by RSS.
- REQ-064's budget (idle core RSS <= 150 MiB, measured in S2-C) is unchanged; the bound is the test's own.

Fix 2b (fresh Claude, `.hoh-dev/m4t10/idlerss-fix2b-claude-final.txt`) made one commit, test files only:
- Commit: 'M4-T10: idlerss fix2b: the RSS bound is derived over this VM and the CI runner, and a structural test keeps
  only the registered artifact paths (DC-IDLERSS Amendments 1-2) (REQ-064)'.
- `idle_rss_gc.rs`: `LEFT_BEHIND_KIB` 18,036, with the derivation in its comment.
- `roots.rs`: a new `#[cfg(test)]` module with `idlerss_01_a_refresh_keeps_only_the_registered_paths`.
- Checks: static rc 0, bundle 2274 OK (skipped=3).

Fix-diff review (round 2) by Pi, ids IDLERSS-R-200..249, frozen at the fix 2b head on main 1a42e3648. The report is
`.hoh-dev/m4t10/idlerss-review2-pi-final.txt`; the evidence is `idlerss-review2-pi-evidence/`.

Pi re-derived the bound from the raw cell logs with its own script (`rederive.py`):

| Code | VM, glibc 2.43 (KiB) | Container, glibc 2.39 (KiB) |
|---|---|---|
| Fixed | 7,720-7,748 (n=40) | 11,992-12,024 (n=45) |
| Old mark | 60,784-60,812 | 60,488-60,516 |
| m7 | 14,336-14,364 | 9,768-9,800 |

Pi's findings from the re-derivation:
- 18,036 follows from these numbers.
- The old code fails in both environments, and the fixed code passes every run.
- Amendment 2's claim holds: m7 cannot be killed by RSS on glibc 2.39.

Pi's structural reading:
- The expected values are hand-written literals over rows the test itself inserts.
- The test drives the real `ArtifactPaths::refresh` in both of the forms `gc.rs` uses.

Pi's harness cannot hold the slot, so Pi prepared its cells as a script. The lead ran it detached (`slot-r2.sh`, pid
358274), and all 9 cells ran:

| Cell | Result |
|---|---|
| Structural test on the head | Green |
| Structural test on m7 | Red (5 vs 3) |
| Structural test on ownA (a tail refresh keeps an unregistered path) | Red (4 vs 3) |
| Structural test on ownB (rows merged across paths) | Red (registration map) |
| Structural test on ownC (only the rescan branch keeps every path) | Green, as predicted |
| `idle_rss_gc` whole | rc 0 |
| `idle_rss_readers` whole | rc 0 |
| `--lib object_lifecycle` | 6 passed |
| RSS run on the head | grew by 7,724 KiB, against a bound of 18,036 |

ownC was informational and is R-202 below. Pi's summary script printed one row as wrong, for the RSS run: that row
expected the whole-target count, while the cell ran one test with `--exact`. Pi's own table rules on that cell, and the
cell meets it. The lead's note is `LEAD-NOTE-r2.md`.

Verdict: PASS, with no critical, high or medium finding.

Lows and questions, all deferred to the low backlog:
- IDLERSS-R-200: the comment's "8 CPUs" is the test session's affinity on a 12-CPU VM.
- IDLERSS-R-201: the comment's "4 CPUs" for the CI runner cites no evidence. The bound does not depend on it.
- IDLERSS-R-202: the structural test does not cover the rescan branch (`roots.rs` 161-168). A partial regression
  limited to that branch, like ownC, survives. Pi suggests adding a third registered path after the tail and refreshing
  again.
- IDLERSS-R-203 (question), answered by the lead: agy's round-1 mutants ra1-ra3 were killed by `mark_tests`, not by an
  RSS test. ra1 and ra3 fell to `idlerss_01_mark_equals_the_reference_on_every_owner_and_path`, ra2 to
  `idlerss_01_sweep_deletes_what_the_reference_lets_go` (`idlerss-review-a-agy-final.txt` lines 51-53). The wider bound
  lets none of them through.

## Result

Round 1 passed with no critical or high finding, and its medium was fixed and lead-checked. CI's RSS failure was
traced to the glibc version, and fixes 2 and 2b handled it under DC-IDLERSS Amendments 1-2. Round 2, Pi's fix-diff
review, passed with lows only.

Before the first push the branch was rebased onto main 678ea35a7 with equal patch-ids. The fix 2b commit and this
record are new commits on PR #300. Merge after the bundle, pre-pr and green CI. The RSS budget's formal acceptance stays
with M4-T10's formal measurement (S2-C).

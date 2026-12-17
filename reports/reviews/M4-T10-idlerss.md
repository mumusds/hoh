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

## Result

Round 1 passed with no critical or high finding, and its medium was fixed and lead-checked. The branch was rebased onto
main 52d157fca with equal patch-ids. Merge after the bundle, pre-pr and green CI. The RSS budget's formal acceptance
stays with M4-T10's formal measurement (S2-C).

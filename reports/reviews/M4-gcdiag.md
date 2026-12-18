# Review record: M4-T10 GCDIAG-01 (FLAKE-98; DC-GCDIAG)

## What

FLAKE-98: two `hoh-app --test host` replay tests (`a_blocked_stream_is_ended_after_the_grace`, Elapsed;
`a_replaying_stream_ends_with_the_stop`, no end of response after 30 s) failed under load in STALL-VERIFY's pre-pr runs.
Their logs carried 200,000 and 400,000 "missing event resolver" lines.

Root cause (lead, DC-GCDIAG):
- The host schedules the object GC after reconcile.
- `host_with_a_long_replay` inserts 200,000 `test.fill` events right after `Host::start`.
- When the insert lands between the GC's mark and its sweep, the sweep refreshes the mark inside the writer transaction
  (`gc.rs` -> `roots::resolve_after`). The refresh diagnoses every unknown-kind event.
- `Resolver::diagnostic` deduplicated each refresh line with `Vec::contains` on the growing list. For 200,000 distinct
  lines that is about 2 * 10^10 comparisons, made while the writer transaction is held.
- The replay's writes waited behind it, and the tests timed out.

The design DC-GCDIAG has two rules:
- D1: O(1) dedupe; the diagnostics list's content and order stay unchanged.
- D2: nothing else changes.

Commits (in order):
- 'M4-T10: gcdiag red: bound the sweep refresh after a long replay (GCDIAG-01, FLAKE-98) (REQ-064)'
- 'M4-T10: gcdiag: index diagnostic lines during mark and sweep refresh (GCDIAG-01, FLAKE-98) (REQ-064)'

Authors:
- The fix: a Codex developer session.
- Design and rulings: the lead.
- Reviewer: Claude, never Codex.

## The fix

`Closure` gains a private `HashSet<String>` index next to the ordered `diagnostics` list.
- In the mark phase every line is indexed and appended unconditionally, so mark-phase duplicates are kept as before.
- In the refresh phase a line is appended only when its index insert succeeds. A line already present, from the mark or
  from an earlier refresh, is suppressed, as `contains` did.
- Output is never read from the set, so the order is the traversal order as before.

The test reference resolver (`gc/reference.rs`) had the same linear scan and was given its own index. Its sha256 pin
now checks two things:
- The new file's digest.
- The exact reversal of the three hunks, which must give back the original `REFERENCE_SHA256` bytes. That constant is
  unchanged.

The regression is `gc::mark_tests::gcdiag_01_sweep_refreshes_200000_unknown_events_within_ten_seconds`. It marks
through the real scan, commits 200,000 unknown events on another connection, then sweeps. It asserts the 200,000 lines
in content and order, then a 10 s bound on the sweep.

| Build | Result |
|---|---|
| Red commit | 89.9 s, fails only on the bound |
| Fix | 1.2 s for the whole test (the sweep itself is about 0.4 s) |
| Mutant: `contains` restored | 85.1 s, killed |

The developer's self-tests on the unrebased head:
- hoh-core --lib: 1759 passed.
- host: 57/0, three times.
- ui_glyph_inventory: 35 passed.
- static: OK.

Its two bundle runs failed identically (187 failures, 33 errors). The cause was the lead's worktree setup: it lacked
`.hoh-dev/env.sh` and `test-infra.json`, so the bundle ran without the venv (no jsonschema date-time check). The files
were copied and the lead's bundle on the rebased head is recorded below.

The branch was rebased by the lead onto main f68306535 (2 commits, patch-ids equal; tag bak/m4-gcdiag-pre-rebase).

## Round 1 (one reviewer, at 602a1713c on main f68306535)

There is one reviewer: the change adds no deletion, process-lifetime or concurrency change. It adds a dedupe index
inside the existing writer transaction.

| Reviewer, ids | Verdict |
|---|---|
| Claude, GCDIAG-R-100..149 | PASS, no critical/high. Lows R-100..R-103. |

The reviewer covered:
- Equivalence, by an invariant argument: set(diagnostics) == index at every write, so each decision equals the old
  `!(after_mark && contains)`.
- Equivalence, by two independent probes:
  - 20,000 random call sequences through the real `Resolver::diagnostic` against the old rule.
  - An end-to-end traversal with colliding `kind/id` lines across the product's refresh, full rescan and the
    reference's `extend`.
  - Both probes agree with the old rule.
- The reference's independence and the double digest. Each reversal pattern occurs once, and the reversed bytes equal
  the original.
- The regression's determinism and margin: about 25x on this VM, an estimated 5x or more on the CI runner.
- A same-flaw sweep of roots.rs, gc.rs, gc/*.rs and object_gc.rs: no other linear membership check on lists that grow
  with events.
- Three mutants, all killed.

Runs on the head:
- red regression: rc 101.
- hoh-core --lib: 1765 passed.
- hoh-app --test host: 57 passed. The two FLAKE-98 tests passed.

Lows, deferred to the M4 low backlog (`.hoh-dev/m4-low-backlog-lead.md`):
- GCDIAG-R-100: `Closure.diagnostics` stays `pub` while the index is private. A future direct push would bypass the
  index.
- GCDIAG-R-101: the reference was changed with a double pin although no test needs it faster. Revert it in the low
  cleanup or accept it.
- GCDIAG-R-102 (backlog): `gc.rs:405-406` drains 32 candidates from the Vec head per batch inside the writer
  transaction. That is O(n^2/32) over orphan candidates.
- GCDIAG-R-103: passing host runs capture GC stderr. So 0 "missing event resolver" lines in a passing run do not show
  that the race was absent. The deterministic regression is the root-cause evidence.

## Lead checks

- Bundle on the rebased head 602a1713c (lane 2, after the env files were copied): `Ran 2614 tests`,
  `OK (skipped=3)`, rc 0.
- pre-pr runs on this record's commit; its result is in the PR description.

## Evidence

- Developer: `.hoh-dev/gcdiag/gcdiag-codex-final.txt`; self-tests under the worktree's `.hoh-dev/self-tests/m4-gcdiag/`,
  archived after the merge.
- Review: `.hoh-dev/gcdiag/review-claude-final.txt`, `.hoh-dev/gcdiag/review-claude-evidence/`.
- Lead chain: `.hoh-dev/gcdiag/rebase-bundle/`.

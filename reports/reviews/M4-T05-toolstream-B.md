# Review record: M4-T05 TOOLSTREAM slice B (activity: a full window without an attempt boundary never reports idle)

## What

DC-T05-TOOLSTREAM (draft 4 under r4 final, r5 and r5 final; `.hoh-dev/m4t05/`) slice B, rule BR-11 (REQ-014
AC-014-04). A binding's activity is `idle` after a tool end, a compaction end or a terminal attempt with nothing left
open only when the binding's window is not full, or an attempt boundary was applied inside it. A full window (the
projection's `covered` flag: at least `WINDOW` = 256 of the binding's own facts, the LIMIT of the window read) with no
boundary falls through to `unknown`/`process_alive`: an older tool start may lie outside the window.

Files: `crates/hoh-core/src/verification/activity_view.rs`, `crates/hoh-core/src/persistence/activity_projection.rs`
and its tests, one sentence of ADR-041 (the activity window). No CR, no contract, SQL or client change.

Developer: Grok (runs 1-2, then fix 1 runs 1-2). Commits: 'M4-T05: toolstream B red: a full activity window without
an attempt boundary never reports idle (REQ-014)', 'M4-T05: toolstream B: a full activity window without an attempt
boundary never reports idle (REQ-014)', 'M4-T05: toolstream B fix1 red: monotone full window, boundary states and
per-binding isolation (TSB-R-100, R-101, R-103) (REQ-014)', 'M4-T05: toolstream B fix1: a full window stays full at
and above WINDOW (REQ-014)'.

## Round 1 (one reviewer)

| Reviewer, ids | Verdict |
|---|---|
| agy gemini-4-neon-high, TSB-R-100..199 (classification, the covered flag, boundaries, mutants, hoh-core) | PASS. No critical or high. Mediums 100 and 101; lows 102 and 103. |

Findings and lead decisions (`.hoh-dev/m4t05/s5b-lead-decisions.md`):
- **100 (medium) FIX:** `window_full` was `count() == WINDOW`, so 255, 256 and 257 facts through the public
  `project`/`project_with` gave idle, full, idle. Fix 1: `>= WINDOW`. The loader never passes more than `WINDOW` rows of
  one binding (the read's LIMIT), so on the product path this is the same predicate as the loader's `covered`; a test
  pins the constant to the SQL `LIMIT 256`. Red on the pre-fix code (257 facts gave `idle`).
- **101 (medium) FIX:** four reviewer mutants survived (threshold 255, a boundary only for RUNNING, a boundary or a fact
  count taken from another binding). Fix 1 adds named tests; the boundary set is STARTING, RUNNING, SETTLED, FAILED,
  CANCELLED (UNKNOWN_EFFECT sets none). Green on the pre-fix code (regression pins); all nine mutants of the developer
  and the reviewer are killed.
- **103 (low) FIX:** B1 and B3 assert `(state, reason)`, not the state alone.
- **102 (low) BACKLOG:** the per-binding boundary ignores `attempt_id` (a concurrent attempt of the same binding). This
  is the existing per-binding model, kept and stated; M4 low backlog T05TSB-R-102.

Fix 1 was lead-checked without a new round (docs/19: mediums after a passing round). Lead check (2026-12-13): the
production change is the one comparison and its comments in the two files; no other behaviour changes; ADR-041's
sentence ("a full window without that boundary no longer reports idle") stays accurate.

Fix 1 run 1 timed out on its own wait script after its red cells had run; run 2 reused those red results (the source
files predate the red slot) and ran green, the mutants and the whole crate.

## Checks

Fix 1 run 2 (Grok, `.hoh-dev/self-tests/m4t05/ts-b/fix1/` of the worktree): red monotone rc 101 (257 facts gave
`idle`); green 7 named tests 1 passed each; 9 mutants rc 101; `cargo test -p hoh-core --locked` 1736 passed, 0 failed,
20 ignored; static rc 0; bundle 1843 OK (skipped 3). Branch rebased by the lead onto main b0041606 (4/4 '='). Pre-pr
on this record commit.

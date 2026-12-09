# Review record: FLAKE-31 (test_007_01: the input marker is not the SetMode commit)

## Lead summary

Why: PR #207's CI (product-app) failed `test_007_01_slash_and_shift_tab_submit_one_setmode_shape` once: after `/plan`
or Shift+Tab the test typed a marker `sync<i>`, waited until the input line showed `> sync<i>` and read the SetMode
count at once; CI saw 0 where 1 was expected with '你：/plan' and '> sync0' on screen. The marker only fences terminal
input; the client's POST may not have committed yet. Test-only change (crates/hoh-app/tests/tui_pty.rs); the product is
not changed.

Developer: Codex (brief .hoh-dev/dev-tasks/flake31-codex.json), report INCOMPLETE: red and green written, single-test
iterations green, but no commits (its bundle cell hit its own 900 s bound and its second slot session was never
granted). The lead finished the chain with the developer's saved snapshots (hash-checked): commit "M4: FLAKE-31 red:
the input marker is drawn before the mode command commits, so an immediate SetMode count can read 0 (REQ-007)" (the held
variant fails with count 0 vs 1; bundle) and commit "M4: FLAKE-31 the mode-switch shape test waits for exactly one more
SetMode and the expected mode, never reading at the marker (REQ-007)" (M1 `==` -> `>=` killed by
test_007_01_mode_effect_wait_rejects_a_second_setmode; the original and the held variant 20 of 20 each; the whole tui_pty
binary; bundle). Lead evidence: .hoh-dev/flake31/lead/ (developer evidence .hoh-dev/worktree-evidence/flake31/dev/).

The held variant `test_007_01_mode_marker_precedes_store_commit` holds the store's write lock (BEGIN IMMEDIATE from a
python helper) across each switch, so the window the CI hit happens every time; the green wait
(`wait_setmode_effect`) polls one SQL snapshot within the test's WAIT until the SetMode count is exactly i + 1 and the
run's mode is the expected one, and fails at once on a count above it.

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 | agy, attempt `9b84c020`, FLAKE31-R-001..099 (on the green file's content, sha256 8fb2b2a9, before the commits) | PASS; medium 001, lows 002-004 |
| 2 | agy, attempt `11c91c1c`, FLAKE31-R-100..199 (fix diff only: the green commit plus fix1's tui_pty.rs, sha256 7ee3d697, and this record's draft) | PASS; medium 100 (this record), lows 101-102 |

Lead decisions:
- Round 1 has no critical or high finding: passed. Round 2 (fix1) has no critical or high finding: passed.
- FLAKE31-R-001 (medium): the helper's two-second hold bound spanned the key send, the TUI's draw, the screen poll and a
  python read; a loaded runner could exceed it and fail the held variant without a defect. Fixed by the lead (commit
  "M4: FLAKE-31 fix1: the held variant's lock bound is four seconds, the effect wait's mode check has its killer, and the
  held variant's screen files are its own (REQ-007)"): the hold bound is four seconds (still below the writer's five-second busy budget, so the
  product never takes its DB_BUSY retry path) and the helper's own lock wait is ten seconds like World::query's.
  Fix1 was written by the lead, so it went to round 2 with agy instead of a lead check (owner rule 2026-12-09: a
  change is never reviewed by the agent that wrote it).
- FLAKE31-R-002 (low, the mode predicate had no killer: the reviewer's M2 survived): fixed in fix1 -- the guard test also
  requires the wait for mode BUILD to fail when two SetMode commands left the run in PLAN; M2 is killed.
- FLAKE31-R-003 (low, under HOH_EVIDENCE_DIR the original and the held variant wrote the same screen file names in
  parallel): fixed in fix1 (the held variant's files carry `-held`).
- FLAKE31-R-004 (low, a failed handshake dropped the helper's exit status and stderr): fixed in fix1 (reaped and named in
  the error).
- The developer's site audit (.hoh-dev/worktree-evidence/flake31/dev/site-audit.md) found no other marker site with the
  same mechanism; the reviewer's check of it raised no finding.
- Round 2 evidence (reviewer slot session, .hoh-dev/flake31/review-fix1-agy-evidence/cells.txt): the guard test passes on
  fix1 (1 passed, 10.4 s: its wrong-mode case waits the full WAIT) and fails under the reviewer's M2 (mode predicate
  dropped); the held variant 10 of 10 while a second copy of the whole tui_pty binary ran beside it (held runs 1.8 s
  each, inside the four-second bound); the original 5 of 5; the -held file names checked; two handshake-failure probes
  fail with the helper's status and stderr in the message. The load copy itself reported 2 failures, both s3b_checks
  tests that need the test infrastructure's ssh/sshd, which the review export did not configure (environmental: "ssh: No
  such file or directory").
- FLAKE31-R-100 (medium): this record still said "Lead-checked" and listed only part of fix1. Fixed here (round 2 row,
  the dispositions above).
- FLAKE31-R-101 (low, the guard's wrong-mode case waits the full ten-second WAIT; a shorter limit would keep the kill)
  and FLAKE31-R-102 (low, the handshake-failure message leaves out the helper's stdout line and relies on
  wait_with_output closing stdin): to the M4 low package.

# Review record: FLAKE-26/27/28/29 (one instant per draw cycle; the stubborn grandchild's pid file; the writers' lock)

## Lead summary

- FLAKE-26: the TUI's real draw and its debug TestBackend frame each read the clock, so a draw cycle straddling a
  second showed 'elapsed 3s' in one and 'elapsed 4s' in the other (tui_pty test_010_01 and
  s5_workspace_decisions_baseline_team_palette_and_drawers_on_a_real_host, PR #203 CI twice). Change (developer agy,
  finished and rebased onto main by the lead): one instant per draw cycle for both. Commits "M4: FLAKE-26 add
  deterministic red tests for draw/debug-frame clock straddle (REQ-010, REQ-014)" and "M4: FLAKE-26 one instant per draw
  cycle for the real draw and the debug frame (REQ-010, REQ-014)".
- FLAKE-27 (bootstrap kit test): ProcessLifecycle.test_termination_kills_stubborn_grandchild read the grandchild's pid
  file between its creation and its write (ValueError ''). The grandchild writes pid.tmp and renames it. Lead fix,
  red/green by a delay variant. Commit "M4: FLAKE-27 the stubborn grandchild's pid file appears whole or not at all
  (bootstrap kit test)".
- FLAKE-28: hoh-core test_016_03_writers_lock_is_held_exclusively_at_rename probed the writers' lock right after the
  save returned; a child another test thread forked while the save held the lock kept a copy of the lock's open file
  description until its exec (PR #206 CI). Lead fix: the test judged the save's own descriptors and freedom within 2 s.
  Commit "M4: FLAKE-28 the writers' lock is free once the save returns, judged by the save's own descriptors
  (REQ-016)".
- FLAKE-29 (review finding FLAKE26-R-001, the same mechanism in test_016_03_noop_restore_recheck_takes_the_writers_lock):
  the second occurrence of one class, so the root cause is fixed instead of a second test patch. ADR-022 decision 10
  already sets the rule (a lock that must be free is unlocked explicitly, `flock(LOCK_UN)` acts on every copy of the
  open file description; tests keep a `try_clone` copy so the window is walked every time), and the product's other
  guards follow it (hoh-app DirLock and RecordLock; the client's start lock unlocks explicitly; the installation's
  shared lock is held for the process's life). WritersLock was the one guard released by close alone. Change (lead):
  WritersLock's Drop unlocks explicitly; a new deterministic test keeps a `try_clone` copy of the guard's descriptor
  across the drop; FLAKE-28's test asserts again that the lock is free at once (its 2 s allowance removed, the
  descriptor check kept). Red: the new test fails on the red commit (the copy keeps the lock); green: it passes, and
  the three lock tests pass 20 of 20 each. Commits "M4: FLAKE-29 red: the writers' lock stays held while a copy of the
  guard's descriptor is open (REQ-016)" and "M4: FLAKE-29 the writers' lock guard unlocks explicitly when dropped, so a
  forked copy of its descriptor never holds it (REQ-016)". Lead evidence: .hoh-dev/flake26/flake29/ (main checkout).

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 | Pi, FLAKE26-R-001..099 (FLAKE-26/27/28 on the rebased head) | PASS; medium 001 (the same fork-copy race in test_016_03_noop_restore_recheck_takes_the_writers_lock); lows 002 (the FLAKE-26 red commit also failed a cfg guard, said in its message and moved by the fix), 003 (WritersLock relies on close; explicit LOCK_UN as ADR-022 decision 10), 004 (ui_glyph_inventory NOT_RUN in the review harness: CARGO unset for a prebuilt binary) |

Lead decisions:
- Round 1 has no critical or high finding: passed (docs/19 审查收敛).
- 001 (medium) fixed at the root as FLAKE-29 together with 003, checked by the lead red-first (no further round: the
  fix follows an existing ADR rule and the product's other lock guards).
- 002: no change (history only; the candidate tree's guard passes). 004: the lead's cargo run on the rebased head
  passed ui_glyph_inventory (35 passed); the pre-pr and CI run it again.

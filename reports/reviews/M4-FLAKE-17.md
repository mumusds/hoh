# Review record: M4 flaky test FLAKE-17 (test_011_02: host supervision under the test's revision reads)

## Lead summary

test_011_02_team_pending_historical_focus_and_reused_session failed in PR #185's and #186's CI and in T07-S1's first
pre-pr, two ways: the focus-navigation counts went (5,10,10) -> (5,11,11) while the client wrote nothing, and
'wake t3' got 409 STALE_REVISION. Both are the host's own supervision, not client writes: the passable join writes
iteration.completed, milestone_ready and release_request, each a Commander wake with its own task and attempt
(wakes.rs:1081); after those, the stall detector (stall.rs: K=2 STALLED re-triggers, then the runtime:stalled
question) blocks the run and moves its revision. Developer: Grok (parts 1 and 2), Pi (fix 2). A test defect, no
product change.

| Step | Who | Result |
|---|---|---|
| Part 1 | Grok | counts taken after supervision settles; red made deterministic with gates, then gated green + 10 ungated green |
| Part 2 | Grok | 'wake t3' read the revision after the three join turns settled with the run RUNNING |
| Review | Codex, FLAKE17-100..149 | PASS; medium 100: 'settled and RUNNING' is momentary, a later STALLED turn can still move the revision between GET and POST (reproduced gated: 409) -- part 2 narrowed the race, did not remove it |
| Fix 2 | Pi | the stall detector's own turn ('stalled/' wakes) is held in flight by the fixture's commander hold gate in every run while 'wake t3' does its one GET and one POST; released after the 202; the join-turn wait (which could deadlock behind the held turn) replaced by 'a stalled/ attempt RUNNING'. Red with the reviewer's request gate on the part-2 binary (409 at revision 14 after the stall question); green gated (one state in 200 samples), 10 ungated, the whole tui_pty suite |

Lead decisions:
- Medium 100 fixed, not deferred (a CI flake blocks merges). Fix 2 lead-checked: every assertion kept (no 409 retry,
  counts unchanged), and the hold covers the only spontaneous writer of the run revision in that window (the stall
  question's Change::Run(Blocked) in blockers.rs). test_011_03's PauseRun read-then-POST was judged free of the race
  (two IMPLEMENTED tasks keep retry::in_flight, so the detector returns Nothing; a 20 s hold saw no stall event).
- The developer's pre-pr on the fix-2 commit passed every stage.

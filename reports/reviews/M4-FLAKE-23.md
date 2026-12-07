# Review record: M4 flaky test FLAKE-23 (test_014_01 hung in its r2 quiescence wait)

## Lead summary

`tui_pty` `test_014_01_status_focus_candidate_spec_budget_facts` timed out once in CI (PR #196, product-app job) in
the wait for quiescence after spec revision r2. A scenario defect, no product change in this PR.

Mechanism (developer's evidence from a run's own events, confirmed by the reviewer against the CI log): the scenario
gives `blk1` `on_retry_complete=true`, which applies to every non-first attempt, not only the answered one. After r2
supersedes candidate C6, `blk1` becomes READY again. Its attempt 3 commits and completes, a new candidate is frozen and
a new verification round opens. Its verifiers take the last scripted turn, C6's `hold_gate`, which the test releases
only after the r2 quiescence wait. Whether attempt 3 is dispatched before the wait depends on the order of the r2 spec
review, the cancellation and the readiness step, hence the flakiness.

| Step | Who | Result |
|---|---|---|
| Session 1 | Codex | Analysis of the CI log and the class-c hypothesis; no runs (the test slot was not available) |
| Session 2 | Codex | Deterministic red: after r2's review PASS, wait (bounded) for `blk1`'s attempt 3 to exist, or for the Run to be parked BLOCKED by readiness and then wake it with a real `AnswerQuestion` on `blk2`; assert the retry did not commit and no round opened after C6. Red twice in about 62 s on the HEAD assertion, before the racy wait (two earlier reds that only timed out are recorded as invalid). Fix: `blk1.on_retry_complete=false` after C6's assertions. One file, `tui_pty.rs` +96/-0; the 29 original assertions kept, 3 added. Green 10/10 (3 under CPU contention), regressions `test_014_03`, `test_011_04`, `m4t06_s4`, `host` green; static and bundle before each commit |
| Review | Pi, FLAKE23-R-001..003 | PASS; medium 001 (a pre-existing product gap the test works around, see below); lows 002 (the scenario comment "Resumption remains controlled by the unanswered question" is only partly true), 003 (the wake uses the question id from a snapshot taken before C6; stable across r2's migration today). Five target runs and four regressions green; mutants (fix line removed, HEAD assertion removed, wake removed) each caught or hang as expected |

Lead decisions:
- FLAKE23-R-001 is confirmed against ADR-035: decision 8 says the readiness step releases a planned Task
  BLOCKED(READINESS_NOT_MET, spec_review) once the review passes, but the step settles only Runs in SPECIFYING, READY,
  RUNNING or VERIFYING, so a Run already parked BLOCKED waits for another user action. The gap predates this PR.
  The test's wake is a real user action and hides nothing. It becomes the product task READY-01 (medium, red first with
  a product test, before M4-T04); the lows 002 and 003 are handled with it.
- The fix weakens no assertion: every original check runs on the same schedule; the added ones pin that the r2 retry
  of `blk1` neither commits nor opens a verification round.

## Verification

- Developer reports: `.hoh-dev/flake23/flake23-codex-final.txt` and `.hoh-dev/flake23/flake23-r2-codex-final.txt`
  (main repo); evidence under the worktree's `.hoh-dev/self-tests/flake23/session2/` (moved to
  `.hoh-dev/worktree-evidence/flake23/` after the merge).
- Review: `.hoh-dev/flake23/review-pi-report.json`, `review-pi-evidence/`.
- CI log of the failure: `.hoh-dev/flake23/pr196-product-app.log`.

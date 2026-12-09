# Review record: FLAKE-30 (a failed start is told apart by an owner of its own)

## Lead summary

- FLAKE-30: hoh-core spawn::tests::every_start_is_registered_until_the_wait_that_consumes_its_status checked that a
  start that fails registers nothing by comparing the number of registrations before and after it; the binary's other
  tests start children on parallel threads, so a registration made in that window was counted as the failed start's
  (seen failing in the lead's FLAKE-29 slot run). Change (lead, test-only, crates/hoh-core/src/spawn/tests.rs): the
  check moves into failed_start_registers_nothing; the start that must fail gets an owner (HOH_ATTEMPT_ID) no other
  start of the binary has, and the check is that no registration carries it. A new test starts another registered
  child inside the window. Commits "M4: FLAKE-30 red: a failed start's check counts every registration, so another
  test's start in the window fails it (REQ-016)" and "M4: FLAKE-30 a failed start is told apart by an owner of its own,
  not by the number of registrations (REQ-016)".
- Lead evidence (main checkout .hoh-dev/flake30/): run2/ red (the new test fails with --exact, the old passes, spawn::
  exactly one failure, bundle 0); run3/ green (the new test 1/1, spawn:: 20 passed, the whole hoh-core lib 1520 passed,
  the old and the new test 20 of 20 each, mutant M1 -- a failed start that still registers -- killed by both, bundle
  0). Attempt 1 ran no cell (a lead scripting error, rc 127; kept in run-attempt1/).

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 | Pi, FLAKE30-R-001..099 (frozen copy at the green commit) | PASS; lows 001-006 |

Round 1 detail: the reviewer read the owner path (spawn.rs owner_of / ledger.rs register), scanned hoh-core and hoh-app
tests for other count-around-a-window checks (none), and ran the whole hoh-core lib three times under the slot
(twice plain, once under an inherited HOH_ATTEMPT_ID: 1520 passed each). Its own red, mutant and 20x-under-load cells
did not run (a reviewer scripting error, rc 127; NOT_RUN), so the mutant evidence is the lead's run2/run3 logs, which
the reviewer read and checked. Its bundle in a `git archive` export failed 5 test_m4measure cases with "not a git
repository" (no .git in the export); the lead's bundle in the git worktree passed.

Lead decisions:
- Round 1 has no critical, high or medium finding: passed (docs/19 审查收敛). Author lead (Claude), reviewer Pi.
- 001 (assert that the other registration exists before the negative check), 002 (a positive control of the owner
  marker on the Direct child path): lows, to the M4 low package.
- 003, 004, 005: no action (the reviewer's own conclusion).
- 006: the lead's slot evidence (run3: M1 rc 101 under both tests, NEW/OLD 20/20) is accepted for the mutant cells;
  the pre-pr and CI run the whole workspace again on the rebased head.

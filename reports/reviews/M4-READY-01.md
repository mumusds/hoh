# Review record: M4 READY-01 (a review PASS releases the readiness block of a parked Run)

## Lead summary

Origin: FLAKE23-R-001 (medium, pre-existing product gap found by the FLAKE-23 review, lead-verified against ADR-035).
ADR-035 decision 8 says a task blocked `READINESS_NOT_MET` on the spec review is released when the review PASSes. The
readiness step judged only Runs in SPECIFYING, READY, RUNNING or VERIFYING. A Run that the pace step had parked BLOCKED
(for another task's question, say) before the PASS arrived was never judged again, so its released-to-be task stayed
blocked until some other event woke the Run. The FLAKE-23 test worked around it with an extra AnswerQuestion.

| Step | Who | Result |
|---|---|---|
| Developer | Claude | Red `test_031_04_a_review_pass_releases_the_readiness_block_of_a_parked_run` (rc 101 for the expected reason: "the review's PASS released nothing"). Fix in `persistence/readiness.rs`: a BLOCKED Run whose `resume_state` is one of the four working states is `parked` and judged too; for it the step only releases tasks judged Ready, never sets a new BLOCKED and never moves the Run (the pace step brings the Run back by its declared-reason recompute, ADR-025 decision 5); nothing to release opens no write transaction. Product negatives: question, BUDGET_UNENFORCEABLE, budget stop (INCOMPLETE), BLOCKED_AUTH; unit test `a_parked_run_has_only_its_ready_tasks_released` (DISCOVERING excluded, Run state/resume/revision/reasons unchanged, a second settle writes nothing). The FLAKE-23 test drops its AnswerQuestion workaround (FLAKE23-R-002/R-003 close). ADR-035 S5 annotated (l.90) |
| Review | Grok, READY01-R-001..099 | No critical/high/medium. Decision 8 verified by reading (`judged`, the `!parked` guard, the four-state list, SPECIFYING->READY unchanged, pace before readiness before schedule in one tick, BLOCKED Runs dispatch only retries) and by runs: readiness 16, hoh-app lib 313, spec_review 12, drafting 37, commander_readonly 23, recovery 76, tui_pty `test_014_01` 3/3; its own probes (missing AC stays blocked, FAIL/expired review releases nothing, cancel between PASS and step releases nothing) pass. Lows R-001 (its mutants were not run: no slot) and R-002 (no product negatives for COMMANDER_UNAVAILABLE and BLOCKED_CAPABILITY) |
| Lead mutant check | lead | The reviewer's mutants m1-m8 run by the lead against the candidate's own tests (`persistence::readiness` unit tests; `--test readiness` with the matching `hoh` binary for m5 and m7): base 7/7 and 16/16 pass; m1 (no `!parked` guard), m2 (any resume_state parks), m3 (release on any judgement), m4 (always open the transaction), m6 (bump the Run revision), m8 (the step unblocks the Run) each fail the unit tests; m7 (select every BLOCKED task) fails three product tests; m5 (drop the `run_id` predicate) survives both |

Lead decisions:
- Verdict PASS (no critical/high). READY01-R-001 closes with the lead's mutant run.
- m5's survival is a pre-existing test gap, not this change: the `run_id = ?1 AND spec_id = ?2` task query is unchanged
  from main. Two Runs that share a spec_id are needed to see it. Goes to the M4 low package with R-002 / developer F4.
- READY01-F1 (tui_pty `test_010_01` frame comparison races on the status line's elapsed second) is pre-existing and
  unrelated: registered as FLAKE-26, fixed separately.
- F2 (a Run parked before its review opened, or after a review ended without a report, gets no new review while BLOCKED;
  recorded in ADR-035 l.90) and F3 (ADR-035 decision 8 vs S5's state list, followed decision 8) are recorded, no change.

Deviations (accepted):
- The developer ran one bundle for the three gate-committed commits and none for the intermediate tree d180144a; the
  intermediate commits d180144a and e27bfd7b are not green on their own in hoh-core `--lib` (the new unit test's
  question anchor, fixed by the fourth commit). The branch is merged as a whole; the final head is green.
- The branch was rebased by the lead onto e1a9887d before the PR, `git range-diff` all four `=`; pre-pr ran on both
  the original head and the rebased head.

## Verification

- Developer report: `.hoh-dev/ready01/ready01-claude-final.txt` (main repo); evidence under the worktree's
  `.hoh-dev/self-tests/ready01/` (moved to `.hoh-dev/worktree-evidence/ready01/` after the merge).
- Review: `.hoh-dev/ready01/ready01-review-grok-final.txt`, `ready01-review-grok-report.json`, `review-grok-evidence/`.
- Lead mutant check: `.hoh-dev/ready01/lead-mutants/` (`build.txt`, `slot.txt`, `run-*.log`), script
  `.hoh-dev/lead-tools/ready01_mutants.sh`.
- Lead rulings: `.hoh-dev/m4t06/s3-r1-lead-decisions.md` (entries naming READY-01).
- Pre-pr (`bash scripts/dev/pre-pr.sh`): all ok on the original head and on the rebased head (logs `prepr/` and
  `prepr2/` under the worktree's `.hoh-dev/self-tests/ready01/`).

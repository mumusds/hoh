# Review record: M4 FLAKE-41 (the bundle CI job's hang guard)

## Lead summary

Why: bundle CI jobs were cancelled at the 20-minute job limit while their tests were still passing: PR #238 run
48865267399 bundle (3.12) at 20m15s, and PR #241 run 48931400532 bundle (3.12) twice (20m14s, 20m15s). Passing bundle
jobs then took about 13-19 minutes. Each cancellation cost a re-run and blocked a merge.

Ruling DC-FLAKE41 (lead, 2026-12-12T07:22Z, `.hoh-dev/m4-low-backlog-lead.md`): the job's `timeout-minutes` guards
against a hung job; it is not an acceptance gate or threshold. Acceptance is release_gate v1 and the check plan;
`bundle-ci.yml` is not baseline-locked; every check of the bundle still runs with its failure rules and existing
conditional skips unchanged. Change: 20 -> 30, and the workflow contract bounds it to 30..45 so it can neither fall
back into the range that was cancelled nor grow without limit. Not an owner hard-list item (no gate or acceptance
threshold lowered); reported to the owner after the fact.

Task: M4 FLAKE-41 (REQ-062: the bundle's CI contract). Branch `task/M4-flake41`. Author: the lead (Claude), so the
review went to Codex (gpt-6.3-astra).

| Round | Reviewer, ids | Diff | Verdict |
|---|---|---|---|
| 1 | Codex, FLAKE41-R-100..199 | the one commit | PASS: lows R-100, R-101 |

What changed:
- `.github/workflows/bundle-ci.yml`: the `bundle` job's `timeout-minutes` 20 -> 30, with a comment stating its purpose.
- `tests/bundle/test_ci_workflow.py`: `check_timeouts_and_rerun_doc_comment` requires an int in 30..45 for the bundle
  job; `test_mutant_flake41_bundle_job_timeout_outside_30_to_45` (missing, 20, 29, 46, the string '30'); the
  workflow digest pin refreshed.

## Review (Codex, round 1): PASS

- Gate or guard: the reviewer checked CONTRACT.md, the baseline lock (the workflow and its contract test are not
  locked), release-policy.json (no bundle CI check among the 14 required), tests/check-plan.json, release_gate.py,
  docs/10, docs/19, docs/22 (branch protection requires the four bundle checks to pass, not a duration), CR-028 and
  ADR-023 (which sets the deployment job's 45 minutes; nothing sets the bundle's 20). The 20 came from the initial
  import. Conclusion: a hang guard, as ruled; no owner condition triggered.
- Value: 99 passing bundle jobs across 25 workflow runs (2026-12-10..12): median 15:28, P95 18:27, longest 19:46; three
  cancelled attempts in two runs, each in the bundle step at 20:14-20:15. 30 minutes leaves 10:14 above the longest
  passing job; 45 caps it at about 2.3x. Other jobs' longest passing durations are 2-52 % of their limits: no change.
- Contract test: existing assertions byte-identical to the parent (cmp after removing only the new blocks); the digest
  pin equals the workflow bytes; the red reproduces on the parent workflow with only the new bound failing ("got 20");
  mutants "check deleted" and "lower bound 20" are killed.
- FLAKE41-R-100 (low): the comments' "13-18 min" sample is narrower than the 25-run range, and "every test still runs
  and must pass" reads stronger than the bundle's three existing conditional skips -> M4 low backlog.
- FLAKE41-R-101 (low): mutants "upper bound 44" and "float allowed" survive; add positive cases 30 and 45 and negatives
  True, False, 30.0, 30.5, 45.0 -> M4 low backlog.
- Note: the brief named the lead's red log under the main checkout; it is in the branch worktree
  (`.hoh-dev/self-tests/flake41/red.log`, the same "got 20" failure). The reviewer reproduced the red independently.

## Verification (self-test, not acceptance; no live agent started)

- Red on the 20-minute workflow, green after (44 tests); static 0 and the bundle 1700 OK (3 skipped) on the exact
  committed diff (`.hoh-dev/flake41/commit1/`: the diff digest before and after the checks equals the commit's diff,
  confirmed by the reviewer with cmp).
- Reviewer: one bundle-lane session, parent 43/43, head 44/44, four mutants; evidence
  `.hoh-dev/flake41/review1-codex-evidence/` (SHA256SUMS). pre-pr on the record commit: see the PR.

## Commits (cite by subject)

- M4: FLAKE-41 the bundle CI job's hang guard is 30 minutes, bounded to 30..45 by the workflow contract (REQ-062)
- M4: FLAKE-41 review record (REQ-062)

# Review record: M4 FLAKE-90 (the bundle CI job's hang guard, second time)

## Lead summary

Why: bundle CI jobs were cancelled at the 30-minute job limit while their tests were still running: PR #297 runs
50141087653 bundle (3.14) at 30m10s and 50141131877 bundle (3.13) at 30m11s, and main run 49916792713 bundle (3.13) on
2026-12-16. Passing bundle jobs of the last 12 main runs took 20-30 minutes (48 jobs), against 13-24 minutes when
FLAKE-41 set the guard to 30 (2026-12-12).

Same class twice (FLAKE-41, FLAKE-90), so a design correction first: ruling DC-FLAKE90 (lead, `.hoh-dev/m4-low-backlog-lead.md`,
section "FLAKE-90 ruling"). DC-FLAKE41's reasoning holds: the job's `timeout-minutes` guards against a hung job; it is
not an acceptance gate or threshold; `bundle-ci.yml` and its contract test are not baseline-locked; every check of the
bundle still runs under its own rules. Change: 30 -> 60 (2x the longest passing job), and the workflow contract requires
an int (bool and float refused) in 45..90 (1.5x..3x), so the guard can neither fall back into the cancelled range nor grow
without limit. FLAKE41-R-101 (bounds accepted, bool/float refused) is folded in. Not an owner hard-list item; reported to
the owner after the fact.

Task: M4 FLAKE-90 (REQ-062: the bundle's CI contract). Branch `task/M4-flake90-ci-bundle-guard`. Author: the lead
(Claude), so the review went to Pi.

| Round | Reviewer, ids | Diff | Verdict |
|---|---|---|---|
| 1 | Pi, FLAKE90-R-100..199 | red + green (base main "M4: ctxhist review record: round 3 passed, ...") | PASS: lows R-100..R-104 |

What changed:
- `.github/workflows/bundle-ci.yml`: the `bundle` job's `timeout-minutes` 30 -> 60, the comment with both measurement
  windows.
- `tests/bundle/test_ci_workflow.py`: `check_timeouts_and_rerun_doc_comment` requires `type(x) is int` in 45..90;
  `test_mutant_flake90_bundle_job_timeout_outside_45_to_90` replaces the FLAKE-41 test (refuses None, 20, 29, 30, 44, 91,
  '60', True, 60.0, 45.5; accepts 45, 60, 90); the workflow digest pin refreshed.

## Review (Pi, round 1): PASS

- Guard, not gate: the baseline lock (rev 46) holds neither file; release policy and check plan have no CI job; docs/22
  requires the four bundle checks to pass, not a duration; ADR-023 decision 13 sets only the deployment job's 45; CR-029..066
  bind no bundle duration.
- Value: 48 bundle jobs of the last 12 main runs, 47 passed in 20.43-29.73 min (median 23.22, P95 29.22), one cancelled at
  30.28; PR #297's cancelled job had printed "Ran 2269 tests ... OK" 0.5 s before the cancel (it finished, no hang). 60 is
  2.02x the longest passing job; 45..90 is 1.51x..3.03x.
- Contract test: digest equals the workflow bytes; the replaced test's old and new value sets checked; the rest of the file
  unchanged.
- FLAKE90-R-100, R-101 (low): the comments' samples were narrower than stated (13-19 vs 12.63-23.98 min over 146 jobs of
  38 runs; "2026-12-15..17" vs the last 12 runs). Applied by the lead after the review (comments only; digest refreshed;
  contract tests and the bundle re-run).
- FLAKE90-R-102 (low): the trend rule reads only the longest passing job; read the median and P95 too, and schedule a
  structural speed-up of the bundle now (daily median 13.8 -> 23.4 min in a week). -> M4 backlog (CI-BUNDLE-SPEED).
- FLAKE90-R-103 (low): the reviewer's own red/green/mutant cells did not run (lane busy, Pi's 9-minute limit); the lead's
  red, green and four mutants are in the self-test below.
- FLAKE90-R-104 (low, outside the diff): main run 49916792713 bundle (3.13) ran on a runner about 4x slower and had two
  FAILs before its cancel (test_live_adapter AdapterLiveInterrupted test_053_05_low11_fix1_i4/_i5, FLAKE-44 class fixed
  timeouts): no guard value makes such a job pass. -> flake backlog.

## Verification (self-test, not acceptance; no live agent started)

- Red on the 30-minute workflow ("must be 45..90 (FLAKE-90), got 30"), green after (44 tests); four mutants of the bound
  (lower bound 30, upper 91, type check dropped, 46..89) each killed by the new test (`.hoh-dev/self-tests/flake90/` in
  the branch worktree); the bundle 2269 OK (3 skipped) on the exact committed diff. pre-pr on the record commit: see the
  PR.

## Commits (cite by subject)

- M4: FLAKE-90 red: the bundle CI job's hang guard must be 45..90 minutes, ints only, bounds accepted (REQ-062)
- M4: FLAKE-90 the bundle CI job's hang guard is 60 minutes, bounded to 45..90 by the workflow contract (REQ-062)
- M4: FLAKE-90 review record; the guard's comments name their samples (FLAKE90-R-100, R-101) (REQ-062)

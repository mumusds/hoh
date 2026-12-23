# Review record: M4 FLAKE-111 (the hang guard of CI's hoh-client test step)

Why: PR #335's product-client job (run 51261120742) was cancelled at the step's 45 minutes. Every test that had finished was green and the next
ones were progressing. The same step passed on the same commit in 2692 s, 8 s below the limit, and on main (939eeacae) in 2696 s.

Cause of the growth: M4-T07 step 1 (the hoh-width crate, its call-graph checks in `ui_glyph_inventory`, `width_crate`, `width_oracle`). The step took
941 s on 0abe0c067, 1601 s on 81c950dc5, and 1908-2696 s (seven passing runs) since.

Rule: as for FLAKE-41 and FLAKE-90, a CI `timeout-minutes` guards against a hung job. It is no acceptance gate or threshold, and neither the workflow
nor its contract test is baseline-locked. No check is removed or changed. Reported to the owner.

Task: REQ-062 (CI contract). It goes into PR #335, because that PR and every later one needs it. Author: the lead (Claude), so the review went to Pi.

What changed:
- `.github/workflows/bundle-ci.yml`: the step's limit 45 -> 90 min (2x the longest pass), the job's 55 -> 100 min, the comment with the measurements.
- `tests/bundle/test_ci_workflow.py`: the contract requires exactly one test step in product-client with an int in 70..135 (1.5x..3x); a mutant
  test (None, 45, 69, 136, '90', True, 90.0 refused; 70, 90, 135 accepted); the digest pin.

## Round 1 (Pi, 2026-12-23): PASS, five lows

| Id | Disposition |
|---|---|
| FLAKE111-R-100 | Fixed: the comments' numbers (31.8-44.9 min; the seventh run is main 0d9716fd8, 1908 s) |
| FLAKE111-R-101 | Accepted: the job's limit has no upper bound of its own; it covers about 25 s of set-up steps |
| FLAKE111-R-102 | Accepted: the mutant test does not compare messages; the deciding values (45, 69, True, 70, 135) are covered |
| FLAKE111-R-103 | Backlog CI-CLIENT-SPEED (medium, before M4-T04): make the inventory cheaper or split the shard |
| FLAKE111-R-104 | This record and a commit of its own |

Verification: red 10 failures (the 45 refused), green 48 tests; the reviewer's 18 mutants all as expected; the bundle before the commit. The first run
under the new limit is PR #335's own CI.

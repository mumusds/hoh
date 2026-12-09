# Review record: M4 low package 6 (static scan precision and tool scripts; CR-059)

## Lead summary

**Scope.** Inventory packages P-A9 (static scan precision) and P-A8b (tool scripts), 14 items
(`.hoh-dev/evidence/m4-low-inventory/inventory.md`). CR-059 covers the eight items that change a static check rule
(`persistence_scan.py`, `machine_path_scan.py`) or the per-test evidence parser (`test_results.py`). CR-059 tightens
only and is not entered in the baseline lock (precedent CR-057).

**Outcome of the 14 items.**
- 12 are fixed red-first, one commit each. The commits are listed below.
- SCANGIT-102 got a test only.
- SCANGIT-100 is left fail-closed as a stated limit (see "Lead decisions").

Developer: Claude, for the package and fix round 1. Reviewer: agy, for both rounds (not an author). Commits (Claude),
on main "M4: INTEG-SEL review record; CR-057 approved by the CTO under CR-003 D1":
- "M4: low6 CR-059 draft: scan and evidence parser precision, tightening only"
- "M4: low6 red: tests for the 14 items of P-A9 and P-A8b"
- one commit per item: CR046I-502, CR045-103, CR045-105, SCANGIT-101, M4T03S5-954, M4L3-205 (two commits),
  M4L3-203/204, TASKBOARD-SET, EXCERPT-NARGS, CHECK-JSONSCHEMA, CR045-102
- "M4: low6 fix1 red: a failure report keeps every FAILED row and ends at its block's boundary; ..."
- "M4: low6 fix1 a failure report drops PASS and SKIPPED rows only and ends at its block's boundary; ..."
- this record together with the CR-059 approval

| Round | Diff | Reviewer, ids | Verdict |
|---|---|---|---|
| 1 | the package (main..d15c5f04) | agy, LOW6-R-100..199 | PASS with one high: **LOW6-R-100**, CR-059 rule 7. A failure report region left only on an exact count match, so a leaked or broken result line, a second `cargo test` segment, or a concurrent `failures:` line kept the region open and swallowed later real FAILED rows. Lows R-101..R-104; R-105 is the SCANGIT-100 judgement. |
| 2 | fix 1 (d15c5f04..8ae9055a) | agy, LOW6-R-200..299 | PASS, no critical, high or medium. Three lows: R-200, R-201, R-202 (below). |

## Lead decisions

**Round 1.** The round had a high, so it had to be fixed and reviewed again.
- R-100 got a monotone redesign of rule 7. A FAILED line always gives its row, and only ok/ignored lines inside a
  report region are dropped.
- So the FAIL rows equal those of the main parser ("M4: INTEG-SEL review record; ..." `results()`) on every input. The
  developer compared 24010 logs: 16/16 probes and fixtures, 9485/9485 rows on the seed-59 corpus, and 48013/48013 on
  seed 7.
- The region ends at the block's own summary line, at the end of a failure-name list naming all of the block's FAILED
  tests, or at a cargo binary header.
- R-101..R-104 were fixed in the same round. Fix 1 ran a lane bundle (1477 OK); mutants A-G were all killed.
- SCANGIT-100 (R-105) stays fail-closed as a stated limit in CR-059 "不改". Option (a) loosens the scan, which only the
  owner may decide. Option (b) tightens it and is preferred if the limit is ever closed. The reviewer agreed.

**Round 2.** The round passes (docs/19): no critical or high finding.
- **R-202 (CR-059 text): fixed in the approval commit, as the reviewer stated.**
  - Rule 3's example now names the decomposed `e` + U+0301. The precomposed U+00E9 reads the same under both rules.
  - Rule 7's residual names the two further boundary cases.
  - The checks are "the five checks of the four scripts (unit, integration, recovery, deployment, tui-pty)". The lead
    checked that none of them is degradable in `tests/check-plan.json`.
- **R-200 (CARGO_BINARY is broader than cargo's header):** handled as the reviewer's doc option. The CR now states
  the implemented regex `^\s+(?:Running|Doc-tests) \S` and an example (`  Running migration 1`).
  - Effect: the region can end early, and the extra rows are ok/ignored rows that main's parser produced anyway. No
    FAIL row is lost and no gate verdict changes.
  - Tightening the regex goes to the M4 low package.
- **R-201 (four reviewer mutants I/J/L/M of rule 7's secondary exits survive):** these exits do not bear on the FAIL
  guarantee, which mutants A-H pin. Goes to the M4 low package with the reviewer's test directions.
- **CR-059 is approved by the CTO under CR-003 D1.** It tightens only: round 1 checked each rule for loosenings and
  round 2 the fix.

## Verification

- Reports:
  - developer: `.hoh-dev/m4-low6/developer-claude-final.txt` and `fix1-claude-final.txt`;
  - reviews: `review1-agy-report.json` and `review2-agy-report.json`, with evidence `review1-agy-evidence/` and
    `review2-agy-evidence/`.
- Self-tests: the worktree's `.hoh-dev/self-tests/m4-low6/` (items.md, fix1/old-vs-new-stats.txt,
  mutants-8ae9055a.log).
- Pre-pr runs on the commit that adds this record. Its result goes in the PR description; the log is
  `.hoh-dev/m4-low6/final/pre-pr.log`.

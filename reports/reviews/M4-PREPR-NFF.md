# Review record: PREPR-NFF (pre-pr's workspace step runs every test binary past a failure)

## Lead summary

Why: in the typed S3 pre-pr cycle, run 1 failed at a flaky hoh-app test binary (FLAKE-33) and stopped there.
`scripts/dev/pre-pr.sh`'s workspace step was `cargo test --workspace --locked`, and without `--no-fail-fast` cargo
stops at the first failing test binary. The hoh-core lib binary therefore never ran in run 1, and its real G6 failure
(DC-TS3-G6DEBUG) showed only in run 2, a whole pre-pr cycle later.

Change: the workspace step is now `cargo test --workspace --locked --no-fail-fast`, so a failure in one binary
cannot hide a failure in a later one. Nothing else in pre-pr changes. A failing binary still makes cargo exit 101,
and pre-pr still stops at that step with that exit code. Red-first bundle test:
`test_tools.PrePr.test_prepr_nff_the_workspace_step_runs_every_test_binary_past_a_failure` asserts the recorded
workspace command exactly.

Author: the lead (Claude), so the review went to agy.

| Round | Reviewer, ids | Verdict |
|---|---|---|
| 1 | agy, PREPRNFF-R-100..199, frozen candidate "M4: PREPR-NFF pre-pr's workspace step passes --no-fail-fast, ..." | PASS; no critical, high or medium; lows 100 and 101 |

The reviewer's checks:
- **Exit-code chain.** Traced from `set -euo pipefail` through `locked`, `shared` and `run` to m4measure's exec of
  cargo. A probe showed that a workspace failure exits 101, skips every later step and frees the slot.
- **cargo semantics.** Four runs of a throwaway offline workspace:
  - without the flag, cargo stops after the first failing target;
  - with it, cargo runs every lib, bin, integration and doc-test target and exits 101;
  - with the flag after `--`, libtest refuses it.
- **Red and green.** Confirmed on exports of both commits.
- **Mutants.** Seven of ten were caught. The three that survived are additive: the flag added to another step while
  kept on the workspace step, and `locked` changed to `shared`, which is equivalent here because `take_slot` already
  holds the slot.
- **Docs.** Nothing in docs/19 or docs/22 is made stale.

Lead decisions:
- Round 1 passes (docs/19).
- R-100 (low) goes to the M4 low package. The multi-binary CI shards (`product-app`, `product-client`,
  `product-core-agents`), `recovery.sh`'s two-binary run and `check.sh --product` lack `--no-fail-fast` for the same
  reason. Adding it to CI also needs `tests/bundle/test_ci_workflow.py`'s `_parse_cargo_test_line` to accept the flag.
- R-101 (low) goes to the M4 low package: pin the whole list of recorded cargo commands, not only the workspace one.

## Rebase

The branch was rebased onto main "M4-T03: S-plan review record". There was no conflict, and `range-diff` shows every
commit "=".

## Verification

- Lead self-test: `.hoh-dev/prepr-nff/redgreen/`. The bundle on the red commit fails exactly the new test; the bundle
  on the fix ran 1459 tests, OK.
- Review: `.hoh-dev/prepr-nff/review1-agy-final.txt` and `review1-agy-report.json`, with evidence in
  `review1-agy-evidence/`.
- Pre-pr runs on the commit that adds this record, with this change in effect (result in the PR description; log
  `.hoh-dev/prepr-nff/final/pre-pr.log`).

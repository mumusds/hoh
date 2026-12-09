# Review record: M4-T03 S-plan (ADR-042 §8: the integration check collects the three M4 files)

## Lead summary

ADR-042 §8 (S-plan, after C5 step 2 passed): `tests/check-plan.json` `checks.integration.artifacts` gains
`m4-measurements.json`, `m4-environment.json` and `m4-samples.jsonl`, the files the EXIT collector of
`scripts/product/cargo-tests.sh` already writes. `mode`, `argv`, `timeout_seconds` and every other check are unchanged.
The plan file is outside the baseline lock, so there is no relock and no CR (ADR-042 §8).

A third commit came out of attempt 1. `test_the_repository_environment_has_no_prefilled_limits` held before C5
(CR-028: no guessed numbers). After C5 it fails in every checkout whose `.hoh-dev/environment.json` holds the frozen
C5 reference (ADR-042 decision 7). The test now accepts either no `phase_limits`, or `phase_limits` only together with
the whole frozen reference: valid limits, declared_cgroups, fixture identity and old_schema_producer,
`0 < wrapper_reserve_seconds < 300`, and a non-empty `hard_match`. A new table test refuses guessed limits, a sixth
phase and each missing reference field.

Commits (the lead's, Claude-authored), on main "M4: INTEG-SEL review record; CR-057 approved by the CTO under CR-003
D1":
1. "M4-T03: S-plan red: the integration check's artifacts name the three M4 files (REQ-064)". Bundle with the pre-C5
   environment: exactly that test fails.
2. "M4-T03: S-plan the integration check collects the three M4 measurement files (REQ-064)". Bundle 1459 OK.
3. "M4-T03: S-plan the repository-environment test follows C5: limits stand only with the whole frozen reference
   (REQ-064)". Bundle with the frozen environment: 1460 OK. The developer's three helper mutants were killed.

Lead run log: `.hoh-dev/m4t03/splan/run.txt` (attempt 3, bundle lane, DC-SLOT-LANE). Attempt 1 is in `attempt1/`.
Attempt 2 waited in the test slot from 15:48 to 18:00 UTC and was stopped before it ran; it is in `attempt2/`.

| Round | Reviewer, ids | Verdict |
|---|---|---|
| 1 | Grok (not an author), SPLAN-R-100..199 | PASS, no critical, high or medium finding. One low: SPLAN-R-100. |

What round 1 checked:
- **The three files exist at EXIT on every exit-0 path.** The EXIT trap runs derive and then `collect`. `collect`
  refuses an existing or symlinked target and returns 0 only after all three regular files are written. So exit 0
  implies the files exist. Probes on a synthetic evidence directory covered: collect only, a target already present,
  an invalid phase identity, no locks, a failing suite, an incomplete reference, SIGTERM and SIGKILL. A missing file
  can only add `missing_artifacts` to a run that has already failed (124, 1, 78 or a kill).
- **Only `artifacts` changed in the plan.** The plan minus `checks.integration.artifacts` is byte-identical to main's.
  The check id set is unchanged. The plan validates against `contracts/check-plan.schema.json`. Only
  `tests/bundle/test_bundle.py` reads the product plan's integration entry.
- **The limits test is the post-C5 rule, not a loosening.** The old test fails on the frozen environment. The new
  helper accepts the frozen file and the pre-C5 file, and refuses the absence of each reference field, limits alone,
  and a reserve of 0, 300, a bool or a negative number. The developer's three mutants and the reviewer's `<= 300`
  mutant were killed.
- **Bundle cells in the lane.** On the red commit with the pre-C5 environment: exactly the S-plan FAIL. On HEAD with
  either environment: no FAIL. Their ERRORs came from a `git archive` export that could not see a pinned commit's
  objects; with alternates the red cell had 0 ERRORs.

Lead decisions:
- Round 1 passes (docs/19).
- SPLAN-R-100 (low) goes to the M4 low package (`.hoh-dev/m4-low-backlog-lead.md`):
  - **What it is:** `environment_limits_problem` takes any non-empty `hard_match` as the whole reference. A shell
    missing one `HARD_KEYS` member is accepted, and the table has no `{}` case.
  - **Why it can wait:** the formal path's `reference.compare` still fails closed with `REFERENCE_INCOMPLETE`.
  - **Fix direction:** require the key set to equal `HARD_KEYS` (or call the product's completeness check), and add
    `{}`, 0 and bool rows.
- M4-T03's done evidence is the formal frozen-candidate integration `run_check` on main after this merge. This record
  does not claim it.

## Verification

- Review: `.hoh-dev/m4t03/splan-review1-grok-final.txt`, `splan-review1-grok-report.json`, evidence
  `.hoh-dev/m4t03/splan-review1-grok-evidence/` (probe-results.txt, partial.txt, mutants.txt, lane.log, the three
  bundle cells).
- Pre-pr runs on the commit that adds this record (result in the PR description; log
  `.hoh-dev/m4t03/splan-final/pre-pr.log`).

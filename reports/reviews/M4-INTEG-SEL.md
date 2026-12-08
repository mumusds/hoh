# Review record: INTEG-SEL (CR-057, the integration check's `--test '*'` and required-features)

## Lead summary

Why: C5 attempt 10 (the ADR-042 measurement of the release paths) failed at once: the integration check runs
`cargo test --workspace --locked --no-fail-fast --test '*'` (CR-028 CR28D-205), and cargo refuses that glob before any
build when a test target has required-features; M4-T07 S3b had registered tui_matrix with
`required-features = ["tui-acceptance"]` under CR-045's scan exception. Default `cargo test` skips such a target
silently, so CI, pre-pr and the bundle stayed green. Change (lead, CR-057): tui_matrix drops its `[[test]]` entry and
starts with `#![cfg(feature = "tui-acceptance")]` (CR-045's second allowed form), so without the feature it is an empty
test crate; persistence_scan.py drops the required-features exception, so the same conflict fails static instead of a
measurement. The selector, CR-028 and ADR-042 are unchanged. Red: commit "M4: INTEG-SEL red: a hoh-app test target with
required-features is a scan hit (CR-057) (REQ-062, REQ-015)" (bundle: exactly that subtest fails). Green: commit "M4:
INTEG-SEL the matrix crate is gated by its crate-level cfg, so the integration check's --test '*' resolves again; no
required-features exception in the scan (CR-057) (REQ-062, REQ-015)": bundle 1458 OK; `cargo-tests.sh integration`
unwrapped 1785 tests passed (rc 78, the debug run's measurement-noise code); tui-pty 151 passed and the four-path
matrix 4 path tests. Lead evidence: .hoh-dev/integ-sel/verify/ (main checkout).

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 | Grok, INTEGSEL-R-001..099 (the glob before/after, CR-028 kept, the test set unchanged, the scan only stricter, other callers, the same hole elsewhere, mutants m1-m3) | PASS; lows 001 (CR-045 l.33/53 still describe the exception), 002 (a persistence_scan.py comment still allowed required-features) |

Lead decisions:
- Round 1 has no critical, high or medium finding: passed. The reviewer confirmed the change only tightens (a scan grid
  of 1152 inputs: one old-pass/new-fail, no reverse), so CR-057 is approved by the CTO under CR-003 D1.
- 001: CR-057's 影响 section records that CR-045's sentence is superseded; CR-045 is a locked file and is not edited.
  002: the comment fixed. Both in the approval commit.
- The reviewer's m2 (the `#![cfg]` line removed, no required-features): the scan does not see it, but default
  `cargo test` then runs the matrix tests without HOH_CHECK_ID and they fail (no silent pass); kept as is.

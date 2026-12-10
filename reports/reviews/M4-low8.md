# Review record: M4 low package 8 (CI, bundle hermeticity, test helpers, two doc alignments)

## Low package 8 (lead summary)

Scope: lows from the lead backlog and one PREPR-NFF follow-up (REQ-062, REQ-064). Developer: Claude (a delegated
session). Reviewer: agy (not the author). Fixer: agy, checked by the lead (who is not the fixer).

- CI-APT-HANG: product-app's apt step fails on its own 10-minute step timeout, so a hung mirror no longer burns the
  100-minute job. The workflow contract test requires a timeout of 1 to 15 minutes on every package installation step.
- PREPRNFF-R-100: `--no-fail-fast` on CI's multi-target cargo test runs (product-app, product-client,
  product-core-agents), on recovery.sh's two-binary run and on `check.sh --product`, so one failing binary cannot hide
  another. A failing binary still fails the step. The cargo-test-line parser accepts the flag only as a cargo option.
- S2B-CI-M1 (medium): SetupAndLedger runs bootstrap and start.sh with a stub PATH of stand-in agents and a HOME and
  CARGO_HOME of its own, so the bundle never probes the session's real executables.
- FLAKE24-R-001 and R-002: the fragmented-record test releases and joins its writer before its readers close and
  checks the fresh FIFO at the first EOF; the meta-test looks only at its inner test's own thread and FIFO descriptors;
  `retire_fifo` replaces a stale `.next` left by an interrupted retire.
- T07S3B-R-302 and CR045-106: tests for behaviour that was already correct (TERM and HUP during the step-2 restore;
  `[[bench]]` and `[[example]]` targets with required-features are persistence-scan hits); a mutant turns each red.
- C5-ADR-TEXT: ADR-042's C5-FIX3 revision note now says what the feasibility backfill does not read (the frozen
  `phase_limits.backfill`). INT2-R5 was already fixed on main by "CR-044: approve under CR-003 D1 and relock baseline
  rev 34; review record (REQ-064)".
- CARGO-TESTS-MKTEMP: lead decision B (keep the m4-integration directory, which can hold the only
  m4-measurements.json; a later package re-prints its path with a removal hint at exit). Not in this package.

| Round | Reviewer | Verdict |
|---|---|---|
| 1 | agy, LOW8-R-100..199, frozen candidate "M4: low8 FLAKE24-R-001: the meta-test looks only at its inner test's writer thread and FIFO descriptors (REQ-062)" | PASS, no critical or high. One medium and two lows, listed after this table. |

Round 1 findings:
- **LOW8-R-100 (medium, a defect in this package's S2B-CI-M1 fix):** `SetupAndLedger.shell()` did not strip
  `HOH_AGENT_SNAPSHOT`, which `tools/preflight.py` reads when `--agent-snapshot` is absent. An exported snapshot
  variable sent bootstrap's preflight to the snapshot branch instead of the stand-in PATH.
- **LOW8-R-101 (low):** the "unpacked test sshd" step runs `apt-get download` against the same mirror and had no step
  timeout.
- **LOW8-R-102 (low):** the no-fail-fast contract skipped every `--ignored` run before counting its targets, so a future
  multi-target ignored run could omit the flag.
- The reviewer's 12 mutants were all caught: the coverage-only items (T07S3B-R-302 two, CR045-106 one), the apt
  timeout (dropped, 16), `--no-fail-fast` dropped from each shard and from the two scripts or added to a single-target
  step, and the two FLAKE24 fixes reverted. A probe with `HOH_AGENT_SNAPSHOT` exported found R-100.

Lead decisions (`.hoh-dev/m4-low8/lead-decisions.md`):
- Round 1 passes (docs/19). R-100 is fixed red-first in fix round 1. R-101 and R-102 touch the same files and are folded
  into the same round.
- Fix round 1 (agy), commits "M4: low8 fix1 red: ..." and "M4: low8 fix1 SetupAndLedger strips HOH_AGENT_SNAPSHOT;
  ...". The fixer is not Claude, so the lead checked it:
  - **R-100:** `HOH_AGENT_SNAPSHOT` joins the strip set. The new test exports it and asserts that preflight.json is
    written, has no `agent_snapshot` key, resolves every probe inside the stand-in PATH and runs every stand-in probe.
    It was red on the red commit for exactly "preflight.json not written". The developer audited the other `HOH_*`
    variables that bootstrap.sh and preflight.py read; none diverts the stand-ins.
  - **R-101:** `timeout-minutes: 10` on the sshd step. The apt-step contract also matches `extract-test-sshd.sh`. It was
    red on the unchanged workflow, and a mutant test rejects missing, 0, 16, 100, boolean and string timeouts.
  - **R-102:** only `--no-run` is skipped. A multi-target `--ignored` run without the flag is refused; with the flag, or
    with a single target, it passes. The real workflow's two `--ignored` steps are single-target.
  - **Runs:** red 3 of 3 for the stated reasons, green, test_bundle, test_ci_workflow and test_snapshot whole, static.sh
    exit 0 and the bundle on the fix head (1493 tests, OK). Nothing loosened.
  - Accepted; no further round.
- LOW8-02 (developer, low: `tests/bundle/helpers.py` puts tools/ first on sys.path, so a mixed unittest run can resolve
  test_bundle to tools/test_bundle.py; `check.sh --bundle` is not affected) goes to the M4 low backlog.

## Rebase

The branch was rebased onto main before review ("M4: FLAKE-32 review record (REQ-014)", range-diff 11 of 11 "=") and
again before this record (see the PR description).

## Verification

- Developer reports: `.hoh-dev/m4-low8/developer-claude-final.txt`, `fix1-agy-final.txt`. Self-tests are under the
  worktree's `.hoh-dev/self-tests/m4-low8/` (items.md, s1/, s1b/, s2/, fix1/), moved to
  `.hoh-dev/worktree-evidence/m4-low8/` after the merge.
- Review: `.hoh-dev/m4-low8/review1-agy-final.txt`, `review1-agy-report.json`, evidence `review1-agy-evidence/`.
- Pre-pr runs on the commit that adds this record (result in the PR description).

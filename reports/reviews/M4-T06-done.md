# Review record: M4-T06 done (Timeline navigation and factual statusline)

## Lead summary

M4-T06 (REQ-013, REQ-014; acceptance AC-013-01..04 and AC-014-01..04; done_when in `contracts/development-tasks.json`)
is done. The seven planned product checks ran on one frozen candidate, and all seven exited 0. Every TEST-013-01..04 and
TEST-014-01..04 row passed in every check that carries it. So did the full TEST-011-04 (`test_011_04`, no longer
`#[ignore]`) in tui-pty and integration (M4A-500, M4A-1504). No review of any M4-T06 slice has an open critical or high
finding.

The formal integration ran twice on the same candidate. Run 1 exited 1: its measure phase failed one step of the
M4-T05 gate (`T05_STEP_FAILED step=handoff.payload`, ten TEST-012-01/TEST-064-05 release rows). Every M4-T06 row passed
in that run too. Run 2, with no re-freeze, passed every phase. The failure is registered as FLAKE-108 and is under
diagnosis (section "Integration run 1 and FLAKE-108"). This record does not choose the passing run silently: both
runs' evidence is kept and listed.

### Frozen candidate

- `CAND-fcbd7db00bcb6348b3a75f584e20b26ddacaf295b410534f250a1232a8909846`, frozen at 2026-12-22T00:03:25Z at main
  d03716b69 "M4-T05: done record: seven product checks on a frozen candidate, every TEST-012 row PASS, no open
  critical/high (REQ-012)", with `tools/candidate.py freeze --spec contracts/requirements.json --environment
  .hoh-dev/environment.json --test-plan tests/check-plan.json`.
  - Where: the lead's warm worktree `hoh-wt/m4t05-s5b4-c5`, checked out detached at that commit.
  - Run 2 used the same file: `cmp` of `.hoh-dev/m4t06/done/candidate.json` and `done2/candidate.json` is equal.
- The environment is the one M4-T05's done run used: the frozen C5 reference with the lead's Q3 phase limits,
  2090/160/20/400/330 s (the 3000 s total is unchanged), and the same fixture.
- Every check's `execution.json` names this candidate and records `source_unchanged: true`, `timed_out: false` and no
  missing artifact.

### Checks

| Check | Command | Exit | Duration | Rows |
|---|---|---|---|---|
| integration (run 1) | `m4measure exclusive --out <dir> --formal --environment <env> -- python3 tools/run_check.py --check-id integration --candidate-file <cand> --out .hoh-dev/evidence/m4t06-done/integration-1` (ADR-042 §3), under the operator's CPU isolation | **1** | 2642.0 s | 691: 673 PASS, 8 SKIPPED, 10 FAIL (all M4-T05/M4-T03 release rows, see below) |
| integration (run 2) | the same, `--out .hoh-dev/evidence/m4t06-done/integration-r2-1` | 0 | 2607.4 s | 689: 681 PASS, 8 SKIPPED |
| recovery | `flock -o <slot> m4measure shared -- run_check.py --check-id recovery ...`, one slot session for recovery through deployment | 0 | 196.9 s | 88 PASS |
| build | the same, `--check-id build` | 0 | 49.5 s | (release tar) |
| static | `--check-id static` | 0 | 382.4 s | 1 PASS |
| unit | `--check-id unit` | 0 | 498.6 s | 930 PASS |
| tui-pty | `--check-id tui-pty` | 0 | 910.7 s | 103 PASS |
| deployment | `--check-id deployment` | 0 | 60.8 s | 4 PASS |

Times (UTC, 2026-12-22):
- Run 1: the measure marker was set at 00:04:07; the admission window opened at 00:25:30; integration ran from
  00:25:31 to 01:09:33.
- Run 2: the marker was set at 01:12:03; the window opened at 01:33:05, once the slot and the D4 lock were free twice,
  5 s apart; integration ran from 01:33:06 to 02:16:33.
- The other checks ran from 02:16:35 to 02:51:38 in one slot session.

Measured phases of the formal integration (`m4-measurements.json`; the frozen limits in parentheses):

| Phase | Run 1 (s) | Run 2 (s) | Limit (s) | Run 2 result |
|---|---|---|---|---|
| debug_integration | 1921.8 | 1882.9 | 2090 | PASS |
| release_build | 134.7 | 136.7 | 160 | PASS |
| fixture_verify | 11.7 | 11.9 | 20 | PASS |
| backfill | 316.3 | 299.9 | 400 | PASS |
| measure | 254.1 (FAIL, exit 1) | 271.8 | 330 | PASS |

- Run 2's work was 2605.1 s of the 3000 s budget, leaving a margin of 994.9 s.
- Run 2's admission verdict is OK over 2561 windows: 0 unregistered workload, 0 observation gaps, 0 unverifiable lock
  coverage, 0 changed declared identities. Run 1's was OK over 2597 windows with the same zero counts.
- Run 2's T05 gate record is PASS: gate on, driver exit 0, barrier_ok. The replay record is valid, with 8 captures and
  replay exit 0.

### Acceptance evidence

| AC | Test | Rows on the candidate (run 2 and the other checks) | Run 1 |
|---|---|---|---|
| AC-013-01 | TEST-013-01 | integration 4 PASS; tui-pty 4 PASS | integration 4 PASS |
| AC-013-02 | TEST-013-02 | integration 7 PASS | 7 PASS |
| AC-013-03 | TEST-013-03 | integration 1 PASS | 1 PASS |
| AC-013-04 | TEST-013-04 | unit 34 PASS | - |
| AC-014-01 | TEST-014-01 | integration 1 PASS; tui-pty 1 PASS | 1 PASS |
| AC-014-02 | TEST-014-02 | integration 3 PASS; unit 27 PASS | 3 PASS |
| AC-014-03 | TEST-014-03 | integration 8 PASS; unit 2 PASS; tui-pty 8 PASS | 8 PASS |
| AC-014-04 | TEST-014-04 | integration 3 PASS; unit 9 PASS | 3 PASS |

The 34 unit rows of TEST-013-04 include the two `kinds::test_013_04_doctests` rows (the compile_fail,E0004 doctest at
`kinds.rs` line 378 and its compiling pair at line 385), the registry enumeration and dynamic-branch rows, the
`candidate_ready` rows (an Iteration fact with its real references, never a diagnostic class), the token-level source
guards with their bypass negatives, and the client Timeline fold.

The done_when items and where they are proven:
- **F13 with every filter and reference, consuming T09's attribution and public activity and T03's classification
  API:** TEST-013-01 and TEST-013-02 (slices S2 and S5).
- **The progress aggregation, the three statusline levels with their fields, and the watermark probe:** TEST-014-02 and
  TEST-014-03 (S3, S4). The aggregation is the one the T02 status page and the Timeline/statusline share (C3).
- **Config and example in the same commit:** S4 (`ui.view` and the statusline config with atomic save); TEST-018-01
  regresses in unit (1 PASS).
- **M3 trace labels, whole-spec invalidation and the AC count of the old acceptance kept:** S2 (the M3 trace export is
  byte-identical over 270 serialisations; a non-current label never counts as accepted).
- **013-04 exhausted from the constrained production types, bypass negatives detectable, the compile_fail doctest from
  the production definition:** the unit rows above (S1, and the low-12 guard rows).
- **Unknown cost and context shown as unknown, never 0:** TEST-014-04.
- **Regression of TEST-018-01 and REQ-032/033/053:** unit TEST-018-01 ×1, TEST-033 ×4, TEST-053 ×4; integration
  TEST-032 ×6, TEST-033 ×24, TEST-053 ×7; recovery TEST-033 ×18; all PASS.
- **The adapter's activity sources are not described as provided by M2:** S3's round 1 ruling on 102 names them as
  host facts (schedule.round waits, task.retry_scheduled, run.waiting, attempt.provider_reset, Pi auto_retry_start).
- **M4A-500 and M4A-1504, the full TEST-011-04 on the same frozen candidate:**
  `test_011_04_progress_facts_requirements_blocked_open_reopened` passed in tui-pty and in both integration runs, with
  the shared progress, the real status page and the four fact groups asserted field by field (S4, T06S4-201). The
  tui-pty check's two ignored tests are other tests: `s3b_checks::s3b_record_delivery_tables` (the manifest recorder)
  and `t10tx_pty::diagnostic::t10tx_large_attach_debug_rss_plateaus_with_complete_history` (a debug diagnostic).
  AC-011-04 stays with M4-T02; M4-T12 verifies the small-screen facts.

### tui-pty

- The `tui_pty` target: 221 passed, 0 failed, 2 ignored (named above).
- The formal four-path matrix `tui_matrix`: 30 passed, 0 failed. The tmux rows that failed in the M4-T05 done run pass
  now, because TUI-MATRIX-TMUX-01 (PR #325) re-recorded the manifest before this run.

### Integration run 1 and FLAKE-108

- Run 1 passed all 2662 tests of the debug phase and the release_build, fixture_verify and backfill phases. The
  measure phase then failed: `t05: T05_STEP_FAILED step=handoff.payload`.
  - `scripts/product/m4measure/t05_setup.py` `_handoff` compares the `handoff.prepared` payload with the checkpoint
    inputs it expects. The differing fields are not logged, by design (`_PublicFailure`).
  - The ten FAIL rows are the eight release block rows `m4_measure::test_012_01_blocks_<kind>[t05-blocks]` and
    `m4_measure::phase_measure` for TEST-012-01 and TEST-064-05. They are M4-T05 and M4-T03 rows. Every M4-T06 row in
    the table above passed in run 1.
  - The same gate passed in the M4-T05 done run on 192d85ebc, and the debug test
    `t05::test_012_01_seventh_role_and_eight_product_blocks` passed in run 1 itself. The product diff since 192d85ebc
    is the PK4c package.
- Run 2 on the same candidate passed every phase, so the failure does not reproduce on every run.
- It is registered as **FLAKE-108** in the lead backlog. A fresh Claude session is diagnosing it read-only. Its
  classification (a product defect, a harness premise, or undetermined) and any fix go to the flake batch with M4-T05's
  owner area, before QA. A product defect found there gets its own fix and review; it does not change the M4-T06 rows.

## Review convergence

No critical or high finding is open in any slice. Every record's last round passed, or its last findings were fixed
red-first and checked by the lead at or after the round cap, as docs/19 allows.

| Slice | Developer(s) | Rounds (reviewer: verdict) | Record |
|---|---|---|---|
| S1 (produced-kind registry proofs, H13 member sets, client Timeline fold; AC-013-04) | see the record | r1 agy FAIL; r2 Grok PASS | `reports/reviews/M4.md` "M4-T06 S1" |
| S2 (timeline and evidence routes, trace labels; AC-013-02, AC-013-03) | see the record (fix 1-5, fix 6 Claude) | R1 agy FAIL; R2-R3 Codex FAIL; R4 (cap) Codex PASS, medium 500 fixed in fix 6 and lead-checked; integration Pi PASS | `M4-T06-S2.md` |
| S3 (requirement progress and per-role activity in getRun; AC-014-02, AC-014-04) | Grok, then Claude (fixes) | R1 Pi FAIL; R2 Grok FAIL; R3-R4 (cap) Claude FAIL; round-cap decision DC-CR046-TYPED; final Codex FAIL with high 500, fixed red-first in fix 5 and lead-checked under the owner's standing instruction | `M4-T06-S3.md` |
| S4 (status/activity fields, statusline, Focus, status page; AC-014-01, AC-014-03, TEST-011-04) | agy, Grok (fixes 2-5) | R1 Codex UNKNOWN (brief wording); R1b-R4 (cap) Codex FAIL; final fresh Claude PASS | `M4-T06-S4.md` |
| T06S4-201 (the status page wraps a fact wider than the page) | Codex, Pi (fix 1) | R1 fresh Claude PASS; fix 1 lead-checked | `M4-T06-S4-201.md` |
| S5 (Timeline entry, levels, reconnect, ref details; AC-013-01) | Codex, Claude, agy (fix 3) | R1-R3 agy PASS; DC-T06S5-RO after the same class twice; fix 3 lead-checked | `M4-T06-S5.md` |

Mediums were fixed red-first and lead-checked after a passing round or at the round cap, or deferred with a named owner.
Lows are in the M4 low packages or the lead backlog.

## Open items carried by other owners

- **FLAKE-108:** above; the flake batch before QA.
- **DC-CR046-TYPED (ADR-044):** typed read access, the root-cause correction for the getRun statement guard; its own
  design stream. S3's guard stays a best-effort check that fails closed for the forms it models, with M1-M9 as named
  gaps in ADR-041.
- **M4T06S3-500-L1 (low):** activity per binding, not per Attempt; in the M4 low package.
- **The T06 slices' lows** are in the M4 low packages and the lead backlog, as each slice record lists them.
- **NOT_DELIVERED rows of other tasks in the integration:** TEST-015-03 (M4-T07); TEST-015-05, TEST-064-01, TEST-064-02
  (M4-T10).
- **The integration's four other SKIPPED rows are by design:** TEST-047-03, TEST-005-06 and TEST-029-03 run in the
  deployment check; TEST-017-02 is live only.
- **M4-T11:** its done record (PR #308) waited only for M4-T05 and M4-T06 in the ledger order (M4-T11 depends on
  M4-T06). The ledger marks it done right after this record merges.

## Verification

- **Evidence:** `hoh-wt/m4t05-s5b4-c5/.hoh-dev/evidence/m4t06-done/{integration-1,integration-r2-1,recovery-1,build-1,
  static-1,unit-1,tui-pty-1,deployment-1}`, with the candidate `.hoh-dev/candidates/m4t06-done.json` beside them.
- **Logs:**
  - `.hoh-dev/m4t06/done/`: freeze, prewarm, run 1's admission window, run log and the wrapper's record;
  - `.hoh-dev/m4t06/done2/`: run 2 (the same candidate, no re-freeze);
  - `.hoh-dev/m4t06/done-rest/`: one log per check;
  - `.hoh-dev/m4t06/done-all/`, `done-all2/`.
- **Scripts:** `.hoh-dev/lead-tools/m4t06_done_all.sh`, `m4t06_done_integration.sh`, `m4t06_done_rest.sh` (copies of
  the M4-T05 ones with the M4-T06 paths), and `m4t06_done_all2.sh`, `m4t06_done_integration2.sh` for run 2.
- **README:** the record commit updates the delivery status (M4-T06 and M4-T11 accepted).
- **Pre-pr:** runs on the commit that adds this record. The result is in the PR description.

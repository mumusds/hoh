# Review record: M4-T02 done (Workspace, Team and Focus clients)

## Lead summary

M4-T02 (REQ-010, REQ-011; acceptance AC-010-01..04 and AC-011-01..04; done_when in
`contracts/development-tasks.json`) is done. The full proof of AC-011-04 is not claimed here: done_when (C3) gives it to
M4-T12, which collects it after M4-T06's shared progress. All seven planned product checks ran on one frozen candidate
and exited 0. This record lists the candidate, the commands, the exit codes and the per-test evidence, and it collects
the review convergence of every slice. Five slices were reviewed without a tracked record (the early client, P0 with
S1/S2, S3, the CR-046 implementation and its integration, FLAKE-7); their tables are below, reconstructed from the
reviewers' reports and the lead's notes.

### Frozen candidate

- `CAND-3f0327ee839bfe0d565943c00cc882eb2144a3dc3abb395c2e87c2e703e0d2c7`, frozen at main 83091baa "M4-T05:
  toolstream C2a review record (REQ-011, REQ-027)" in a fresh detached worktree, with `tools/candidate.py freeze --spec
  contracts/requirements.json --environment .hoh-dev/environment.json --test-plan tests/check-plan.json`.
- The environment holds the frozen C5 reference (ADR-042 decision 7: phase limits, declared cgroups) with a new fixture.
  FLAKE-52 ("M4: FLAKE-52 read /proc stat ... as bytes", 2026-12-12) edited `fixture/prepare.py`, one of the fixture's
  identity files, so `fixture_verify` would have refused fx-dfd9ef7e. The lead prepared fx-184c7b7b at main 184c7b7b
  (manifest sha256 `ad9d10bb...`, read-only). Only the reference's `fixture` and `fixture_root` fields changed; the
  previous files are kept in `.hoh-dev/m4t02/backup-20261214T220144Z/`.
- Every check's `execution.json` names this candidate and records `source_unchanged: true`, `timed_out: false` and no
  missing artifact.

### Checks

| Check | Command | Exit | Duration | Rows |
|---|---|---|---|---|
| integration | `m4measure exclusive --out <dir> --formal --environment <env> -- python3 tools/run_check.py --check-id integration --candidate-file <cand> --out .hoh-dev/evidence/m4t02-done/integration-1` (ADR-042 §3) | 0 | 2517.4 s | 634: 625 PASS, 9 SKIPPED |
| recovery | `flock <slot> m4measure shared -- run_check.py --check-id recovery ...` | 0 | 223.8 s | 88 PASS |
| build | the same, `--check-id build`, one slot session for build to deployment | 0 | 79.8 s | (release tar) |
| static | `--check-id static` | 0 | 445.8 s | 1 PASS |
| unit | `--check-id unit` | 0 | 436.0 s | 839 PASS |
| tui-pty | `--check-id tui-pty` | 0 | 843.0 s | 90 PASS |
| deployment | `--check-id deployment` | 0 | 64.8 s | 4 PASS |

Integration ran from 22:14:08 to 22:56:05 UTC on 2026-12-14, the others from 22:56:07 to 23:33:03 UTC on the same day.

Measured phases of the formal integration (`m4-measurements.json`; the frozen limits in parentheses): debug_integration
1838.7 s (2050), release_build 131.9 s (220), fixture_verify 11.3 s (40), backfill 306.5 s (430), measure 225.9 s (255).
Work 2516.0 s of the 3000 s budget, margin 1084.0 s. The wrapper's result is DONE, exit 0, cleanup by the guardian with
proof_ok. The noise verdict is OK over 2474 windows, with 0 unregistered workload, 0 observation gaps and 125 adopted
scopes; the declared cgroup bindings stayed frozen.

### Acceptance evidence

| AC | Test | Rows on the candidate |
|---|---|---|
| AC-010-01 | TEST-010-01 | integration 1 PASS, tui-pty 1 PASS |
| AC-010-02 | TEST-010-02 | integration 1 PASS, tui-pty 1 PASS |
| AC-010-03 | TEST-010-03 | integration 17 PASS, tui-pty 17 PASS |
| AC-010-04 | TEST-010-04 | unit 4 PASS |
| AC-011-01 | TEST-011-01 | integration 1 PASS, tui-pty 1 PASS |
| AC-011-02 | TEST-011-02 | integration 1 PASS, tui-pty 1 PASS |
| AC-011-03 | TEST-011-03 | integration 1 PASS |
| AC-011-04 | TEST-011-04 | integration 1 PASS, tui-pty 1 PASS (`test_011_04_progress_facts_requirements_blocked_open_reopened`). M4-T02 delivers the small-screen display and its own part; the full four-fact proof is M4-T12's evidence (done_when C3), so this row is not counted as AC-011-04's acceptance here. |

Regressions named by done_when, rows on the candidate:

| REQ | integration | recovery | unit | tui-pty | deployment |
|---|---|---|---|---|---|
| REQ-001 | 3 PASS | - | - | 2 PASS | - |
| REQ-005 | 6 PASS, 1 SKIPPED | 2 PASS | - | 2 PASS | 1 PASS |
| REQ-007 | 9 PASS | 2 PASS | 3 PASS | 6 PASS | - |
| REQ-017 | 39 PASS, 1 SKIPPED | 15 PASS | 30 PASS | 2 PASS | - |
| REQ-018 | 4 PASS | - | 1 PASS | - | - |

The REQ-005 SKIPPED row (TEST-005-06) runs in the deployment check by design and passes there. The REQ-017 SKIPPED row
is TEST-017-02 (`steer_live`), live profile only.

The 9 SKIPPED integration rows:
- 4 by design in another check or profile: TEST-047-03, TEST-005-06 and TEST-029-03 (deployment); TEST-017-02 (live
  only).
- 5 NOT_DELIVERED (`m4_measure::not_delivered`) with their owning task: TEST-012-01 (M4-T05), TEST-015-03 (M4-T07),
  TEST-015-05, TEST-064-01 and TEST-064-02 (M4-T10).

## Review convergence

No critical or high finding is open in any slice.

| Slice | Record |
|---|---|
| Early client (task/M4-T02-early) | this record, below |
| P0 port, P0 fixes, S1 (registry unknown kinds), S2 (anchors) | this record, below; P0 lows 005/007/008 in `reports/reviews/M4-T02.md` |
| Port onto task/M4-T02-main and S3 (projection.ui at one H) | this record, below |
| CR-046 design rounds 1-4 | `reports/reviews/M4.md`, "CR-046: M4-T02 getRun projection.ui read access paths" |
| CR-046 implementation and its integration | this record, below |
| FLAKE-7 | this record, below |
| S4, S5, S5b, S6 | `reports/reviews/M4-T02-S4.md`, `-S5.md`, `-S5b.md`, `-S6.md` |
| CR-049, CR-051 | `reports/reviews/M4-CR-049.md`, `M4-CR-051.md` |
| FLAKE-2 | `reports/reviews/M4-T06-S2.md` (covered by the T06 S2 integration review) |
| FLAKE-8, FLAKE-9, FLAKE-17 | `reports/reviews/M4-FLAKE-8.md`, `-9.md`, `-17.md` |

The tracked records report no open critical or high: S4 round 3, S5 and S5b round 1, S6 round 1, CR-049 round 2,
CR-051 round 1, the CR-046 design rounds at the cap.

### Early client (S1 AC-010-04, S2 AC-011-01, S4 AC-010-02, S5 shell AC-011-04)

Developer: Grok (the slices and fix rounds 1-6).

| Round | Reviewer, ids | Verdict |
|---|---|---|
| 1 | Codex, M4A-001.. | FAIL: highs 001 (input states drawn before messages without a cap: the latest answer and command error disappear, no body scroll), 002 (Team takes Enter and arrows while the Slash menu is drawn above it); medium 003 |
| 2 | Codex, 050.. | FAIL: 001-003 resolved. High 050 (the body budget counts messages, not wrapped rows; class of 001); medium 051 (class of 002) |
| 3 | Codex, 100.. | FAIL: 050, 051 resolved. High 100 (the run-list prefix takes the whole body); mediums 101-103 |
| 4 (cap) | Codex, 150.. | FAIL: 100-103 fixed. High 150 (the latest exchange protected by position); mediums 151, 152 |
| final fresh | Claude, 200.. | FAIL: DC-c mechanisms verified (6 of 7 DC tests red on round-4 code). High 200 (host refusals written with say() bypass the exchange); mediums 201-205 |
| fresh after DC-d | Claude, 250.. | PASS: no critical or high; mediums 250-254 |

Design corrections (recorded in `docs/adr/ADR-041.md`):
- DC-M4T02 (after round 2): one body layout built from wrapped heights; one layer stack for drawing and keys.
- DC-M4T02b (after round 3): every size class and body prefix goes through that layout, every input event through the
  stack (a combinatorial test and a source pin).
- DC-M4T02c (after round 4): the latest exchange is a reserved block found by identity; the layout is computed once per
  frame.
- DC-M4T02d (after the final round): every submission gets an Exchange with a stable id, every response goes through
  one `App::outcome`, say() is pinned out of response paths.

Lead decisions: DC-c and DC-d were taken by the lead under the owner's standing instruction of 2026-11-23 (review
escalations: execute the lead's recommendation and report afterwards; `.hoh-dev/evidence/m4-t02-prep/cto-decisions.md`).
This record is that report. Mediums 250-254 were fixed red-first by Grok and checked by the lead without another round.
The branch did not merge; it reached main through the P0 port ("M4-T02: port the early Workspace/Team/Focus client onto
CR-028 main"). No report names M4A-150 as resolved by id; the final round verified DC-c's mechanisms and found only the
next same-class gap (200), which DC-d closed.

### P0 port, P0 fixes, S1 and S2

Developer: Grok.

| Round | Reviewer, ids | Verdict |
|---|---|---|
| 1 | Pi, M4T02P-001..099 | FAIL: high 001 (the input-line cap taken from the longest notice ever: the input-state row disappears for good); mediums 002, 003; lows 004-009 |
| 2 | Pi, 101..199 (fix re-review of P0, first review of S1/S2) | PASS: 001-004 and 006 resolved at the root (mutants killed); mediums 105 (S2 anchor identity changes within one Ctrl+N), 106 (S1 shows an accepted user input twice); lows 101-104, 107-110 |

Lead decisions: 105 and 106 fixed red-first ("M4-T02: M4T02P-105 pin the anchor to the resolved folded block", "M4-T02:
M4T02P-106 fold one accepted user input into a single row") and checked by the lead without another round. Low 009 fixed
by the lead. Deferred: 005, 007, 008 (`M4-T02.md`); 101-104, 108, 109, 110 and L01 in the M4 low inventory; 107 added to
the lead backlog with this record.

### Port onto task/M4-T02-main and S3

Developers: agy (port, S3, fix 1), Codex (fix 2), Claude (fix 3). Each re-review was by an agent other than that fix's
developer.

| Round | Reviewer, ids | Verdict |
|---|---|---|
| 1 | Pi, M4T02S3-100..199 (also the 14-commit port) | PASS: mediums 100 (the one-H read only structural), 101 (getRun baseline reads grow with history, against CR-044 §7), 102; lows 103-106 |
| 2 | Codex, 200..299 | FAIL: highs 200 (the guard misses lower-case commit/begin and the window from H to the first read; class of 100), 201 (a newer-H first page clears seeded inputs); mediums 202, 203 |
| 3 | Claude, 300..399 (the first attempt timed out in the slot queue with no report; the retry reported) | FAIL: 200-203 resolved. High 300 (the behavioural one-H proof cannot see baseline/task splits; third time); medium 301; lows 302, 303 |
| 4 (cap) | Pi, 400..499 | PASS: inventory, same-H writer, self-check and mutants G01-G20/O4/R2/R4 verified; lows 400-403 |

Design corrections: DC-M4T02S3a (100 then 200: prove one-H by behaviour at every barrier, the text guard only as a
case-insensitive secondary check, one invariant for the inputs store with a model-based property test). DC-M4T02S3b
(third occurrence: an inventory of the mutable state each read touches, a barrier write that changes the answer at the
same H, a same-H self-check, the guard's file list derived from the call chain).

Lead decisions: 101 was not deferred (CR-044 §7 binds every new read statement): it became CR-046. 301 was deferred by
AC and folded into M4-T10 (T10S2-A-01, DC-T10-TRANSCRIPT, the ADR-041 revision in "M4-T10: CR-062 align TUI history,
input residency and coverage notes"). 403 accepted (G19/G20 equivalence verified in code). 302 fixed ("M4-T02: S3
M4T02S3-302 put every named barrier before a real read"). 400 fixed in T06 S3 fix 2; 401 and 402 closed as accepted
residuals (`M4-low12.md`); 103-106 and 303 in the M4 low inventory. `docs/cr/CR-046-m4t02-read-paths.md` calls 101 high;
the review report calls it medium (the CR's wording stands as history; the review's severity is the record).

### CR-046 implementation and its integration

Developer: Claude (implementation, fix rounds 3-8, integration).

| Round | Reviewer, ids | Verdict |
|---|---|---|
| 1 | Codex, CR046I-100..199 | FAIL: high 100 (the one-H proof judges only results); medium 101; low 102 |
| 1 | agy, 200..299 | PASS: medium 200 (no populated 004 to 005 upgrade test); lows 201, 202 |
| 2 | Codex, 300..399 | FAIL: 100-102, 200-202 resolved. High 300 (ownership sampled at prepare time); medium 301 |
| 3 | Codex, 400..499 | FAIL: 29 required mutants red. High 400 (the team value from a raw second connection passes) |
| 3 | Pi, 500..599 (CR-047, the scan rule) | PASS: lows 500-503 |
| 4 (cap) | Codex, 600..699 | FAIL: 400 resolved. High 600 (the whole-body oracle maps a missing key to null) |
| 4 (cap) | Pi, 700..799 | PASS: lows 700 (= FLAKE-2), 701-703 |
| final fresh | Codex, 800..899 | PASS: no critical, high or medium; 600, 701 resolved; low 800 |
| integration | Pi, CR046INTR-100..199 | PASS: lows 101-104 |

Design corrections: DC-CR046c (100 then 300: observe getRun's whole statement stream with a debug-only trace),
DC-CR046d (the trace installed when the reader opens; owner option A on 2026-12-01 became CR-047), DC-CR046e (one
class: prove on the output with B-pre/B-post barriers and a whole-body oracle), DC-CR046f (the verdict is exact status
and body equality, with an oracle meta-test over every JSON path). Lead decisions are in
`.hoh-dev/m4t02/cr046-lead-decisions.md`: CR046INT-04 ruled pre-existing (= M4T02S4-400, closed in S4 round 3); the work
landed as PR #168. Deferred lows: 502 (fixed in low 6), 700 (FLAKE-2, fixed in T06 S2), 702 and 703 (low 5), 800 (low
14), CR046INT-05 / INTR-103 (M4 low inventory); CR046I-501 added to the lead backlog with this record.

### FLAKE-7 (the in-flight edit test assumed a single POST)

Developer: the lead (test-only, on PR #168).

| Round | Reviewer, ids | Verdict |
|---|---|---|
| 1 | Grok, FLAKE7R-100..199 | FAIL: high 100 (a second `s4_sends(..).len() == 1` after the 500 ms sleep); medium 101 |
| 2 | Grok, 200..299 (fix diff) | PASS, no findings; 100 resolved |

101 was deferred by AC-010-03 to S5 and fixed there.

## Open items

- Lows of every slice are in the M4 low packages or the lead backlog (`.hoh-dev/m4-low-backlog-lead.md`); M4T02P-107
  and CR046I-501 were added there with this record.
- The full AC-011-04 proof is M4-T12's. TEST-012-01 (M4-T05), TEST-015-03 (M4-T07), TEST-015-05, TEST-064-01 and
  TEST-064-02 (M4-T10) are NOT_DELIVERED rows owned by other tasks.

## Verification

- Evidence: `.hoh-dev/evidence/m4t02-done/{integration-1,recovery-1,build-1,static-1,unit-1,tui-pty-1,deployment-1}`,
  the candidate `candidate.json` and `SHA256SUMS.key` (sha256 of every execution.json and test-results.jsonl) beside
  them. Logs: `.hoh-dev/m4t02/done/` (freeze, prewarm, the admission window, the run log, the wrapper's record),
  `.hoh-dev/m4t02/done-recovery/`, `.hoh-dev/m4t02/done-rest/`, `.hoh-dev/m4t02/done-all/`; the evidence summary
  `.hoh-dev/m4t02/done-record/rows.txt` (`.hoh-dev/m4t02/done_rows.py`).
- Scripts: `.hoh-dev/lead-tools/m4t02_done_all2.sh` (the chain), `m4t02_done_integration2.sh`, `m4t02_done_recovery.sh`,
  `m4t02_done_rest.sh`.
- The record commit also updates the delivery status in README, docs/03, docs/04, docs/06 and docs/12 (M4-T01, M4-T02,
  M4-T03 and M4-T09 accepted).
- Pre-pr runs on the commit that adds this record (result in the PR description).

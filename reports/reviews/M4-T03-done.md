# Review record: M4-T03 done (typed UI queries, object lifecycle and bounded SSE)

## Lead summary

M4-T03 (REQ-064; acceptance AC-064-03, AC-064-04, AC-064-05; done_when in `contracts/development-tasks.json`) is done.
All seven planned product checks ran on one frozen candidate and exited 0. This record lists the candidate, the
commands, the exit codes and the per-test evidence. It also lists the review convergence of every slice. Five slices
were reviewed before this record without a tracked record (streams A and B, the A+B integration, slice 4 and its
integration, the second integration, the closing-cost fix, the CI fix); their tables are below, from the lead's notes.

### Frozen candidate

- `CAND-600fcf619b6d4f02079402bf447c3b5379f11c78b9d95185772913f35a4b8ba0`, frozen at main d67d6f15 "M4-T03: S-plan
  review record (REQ-064)" in a fresh detached worktree, with `tools/candidate.py freeze --spec
  contracts/requirements.json --environment .hoh-dev/environment.json --test-plan tests/check-plan.json`. The
  environment holds the frozen C5 reference (ADR-042 decision 7: phase limits, declared cgroups, fixture fx-dfd9ef7e).
- Every check's `execution.json` names this candidate and records `source_unchanged: true`, `timed_out: false` and no
  missing artifact.

### Checks

| Check | Command | Exit | Duration | Rows |
|---|---|---|---|---|
| integration | `m4measure exclusive --out <dir> --formal --environment <env> -- python3 tools/run_check.py --check-id integration --candidate-file <cand> --out .hoh-dev/evidence/m4t03-done/integration-1` (ADR-042 §3: formal integration only through m4measure exclusive), under the operator's CPU isolation (`measure_isolation.py apply`, restored after) | 0 | 2412.5 s | 531: 522 PASS, 9 SKIPPED |
| recovery | `flock <slot> m4measure shared -- run_check.py --check-id recovery ...` | 0 | 218.8 s | 87 PASS |
| build | the same, `--check-id build`, one slot session for build to deployment | 0 | 91.2 s | (release tar) |
| static | `--check-id static` | 0 | 431.3 s | 1 PASS |
| unit | `--check-id unit` | 0 | 391.9 s | 686 PASS |
| tui-pty | `--check-id tui-pty` | 0 | 836.2 s | 55 PASS |
| deployment | `--check-id deployment` | 0 | 68.6 s | 4 PASS |

Integration ran from 01:58:34 to 02:38:47 UTC on 2026-12-10, the others from 03:20 to 04:42 UTC on the same day.

Measured phases of the formal integration (`m4-measurements.json`; the frozen limits in parentheses): debug_integration
1758.4 s (2050), release_build 127.1 s (220), fixture_verify 11.6 s (40), backfill 287.3 s (430), measure 225.2 s (255).
Work 2411.6 s of the 3000 s budget, margin 1188.4 s (done_when: at least 600 s). The wrapper's result is DONE, exit 0,
cleanup by the guardian with proof_ok; the noise verdict is OK over 2370 windows with 0 unregistered workload, 0
observation gaps and 126 adopted scopes; the declared cgroup bindings stayed frozen.

### Acceptance evidence

| AC | Test | Rows on the candidate |
|---|---|---|
| AC-064-03 | TEST-064-03 | integration 30 PASS, unit 3 PASS |
| AC-064-04 | TEST-064-04 | integration 11 PASS, recovery 22 PASS (including `real_enospc_loop_ext4`) |
| AC-064-05 | TEST-064-05 | integration 12 PASS (debug and the release SSE sub-scenarios on the service and scope paths), unit 11 PASS |

Regressions named by done_when: TEST-018-01 PASS (unit). REQ-005, 035, 036, 037, 042, 043 and 062 rows all PASS in the
checks that carry them; the one REQ-005 SKIPPED row in integration (TEST-005-06) runs in the deployment check by design.
REQ-058 has one test, TEST-058-01 (`hoh web`), owned by M6-T02; no REQ-058 code exists yet, so there is nothing to
regress.

The 9 SKIPPED integration rows: 4 by design in another check or profile (TEST-047-03, TEST-005-06 and TEST-029-03 in
deployment; TEST-017-02 live only), 5 NOT_DELIVERED with their owning task: TEST-012-01 (M4-T05), TEST-015-03 (M4-T07),
TEST-015-05, TEST-064-01 and TEST-064-02 (M4-T10). TEST-064-01 and 064-02 are not M4-T03's acceptance: M4-T03 delivers
their infrastructure and component sub-cases (done_when, M4A-1502), and M4-T10 collects the gate evidence.

## Review convergence

No critical or high finding is open in any slice. Process lifetime and concurrency slices had two complementary
reviewers (docs/19).

| Slice | Record |
|---|---|
| Stream A (measurement infrastructure), stream B (typed kinds, STORAGE_LOW_SPACE), A+B integration | this record, below |
| Slice 4 (object references, GC, tombstones) and its integration | this record, below |
| Slice 5 and CR-044 (query identity access paths) | `reports/reviews/M4.md`, "CR-044 and M4-T03 slice 5" |
| Second integration (int2), closing-cost fix, CI fix | this record, below |
| ADR-042, R0, F1, F2, R1, R2, R3, release port | `reports/reviews/M4.md`, "M4-T03 release measurement" |
| C5-FIX, C5-FIX3, C5-PERF, C5-SSE, S-plan | `reports/reviews/M4-T03-C5FIX.md`, `-C5FIX3.md`, `-C5PERF.md`, `-C5SSE.md`, `-splan.md` |
| FLAKE-22 | `reports/reviews/M4-FLAKE-22.md` |

### Stream A: release measurement infrastructure (two locks, guardian, phases, ENOSPC facility)

Developer: Claude. Lead fix: M4T03A-600 (the test keeps the registered lock so its inode really changes).

| Round | Reviewer, ids | Verdict |
|---|---|---|
| 1 | Grok, M4T03A-100..199 | FAIL: highs 100 (a guardian SIGKILL left the wrapper holding both locks), 101 |
| 1 | Pi, 001..099 | FAIL: high 001 (test_064_01_cleanup always failed with HOH_EVIDENCE_DIR); mediums |
| 2 | Grok, 300..399 | FAIL: high 300 (a group member that forked and exited before the 1 s sample escaped cleanup) |
| 2 | Pi, 200..299 | PASS: mediums 200-202, 210; lows |
| 3 | Grok, 500..599 | PASS: mediums 500, 502, 503; lows 501, 504 |
| 3 | Pi, 400..499 | PASS: lows 400-405 |
| 4 (cap) | Codex, 600..699 | PASS: medium 600 outside the fix diff, fixed by the lead (red 10/10 on ext4) |
| 4 (cap) | Grok, 700..799 | PASS, no findings |

Design corrections: DC-M4T03A (round 1: the lock FDs are released only after a cleanup proof; the wrapper arms its own
deadlines and takes over cleanup when the guardian dies; registered processes end only through identity-checked
pidfds). DC-M4T03B (the same escape twice, 101 then 300: the workload and each phase run in a registered transient
scope; cleanup is cgroup.kill plus an inode-checked empty proof; double death is bounded by the work scope's
RuntimeMaxSec). Lead decisions: 203 (a cgroup at the registered path with another inode counts as the recorded object
deleted, ADR-021); 502 (same-user cgroup migration out of the work scope is a documented residual, classified as
unregistered load, so a formal measurement fails closed: NOISE/78). Deferred then: 009 and 211 (formal environment
binding; carried into ADR-042), 013, 113, 404 and the round lows (M4 low packages).

### Stream B: typed produced event kinds (slice 2) and STORAGE_LOW_SPACE (slice 3)

Developer: agy. Lead fix: M4T03B-L1 (CancelRun under low space reads the current revision; it repeats only on
STALE_REVISION).

| Round | Reviewer, ids | Verdict |
|---|---|---|
| 1 | Claude, M4T03B-001..099 (slice 2) | PASS: mediums 001 (empty layer set), 002 (release string kind path), 003 (public.diagnostic); lows 004-007 |
| 1 | Grok, 100..199 (slice 3) | FAIL: highs 100 (min_free hard-coded), 101 (object low space reported as DB_FULL retryable), 102 (QUEUED stall band), 103 (no real ENOSPC); mediums 104-106 |
| 2 | Claude, 200..299 | PASS: lows 200-203 |
| 2 | Grok, 300..399 | PASS, no findings (real loop ext4 ENOSPC 11/11; FACILITY_MISSING without the mount) |

Lead decisions: 001 an empty layer set falls back to P; 003 public.diagnostic is classified by the Unknown row.
Deferred: 007 (to M4-T06's test_013_04), lows 200-203.

### Integration of streams A and B

Developer: Claude. Lead fix: M4T03I-001/002 (no allowlist admits a shell default word; home words that name no literal
user), red first.

| Round | Reviewer, ids | Verdict |
|---|---|---|
| 1 | Claude (not an author of the integration commits), M4T03I-001..099 | PASS: mediums 001, 002 (fixed by the lead); low 003 deferred |

### Slice 4: object references, GC and tombstones

Developer and fixer: Codex.

| Round | Reviewer, ids | Verdict |
|---|---|---|
| 1 | Claude, M4T03S4-100..199 | FAIL: high 100 (the root parser required findings[].evidence, which the schemas make optional: one valid report blocked every GC); mediums 101 (per-batch full refresh under the writer and pins mutex), 102 (first GET classification write answered 503 when the writer was busy); lows 103, 104 |
| 1 | Pi, 200..299 | FAIL: high 200 (the pin-lock-through-unlink invariant untested; a mutant stayed green); medium 201 (= 101); lows 202-213 |
| 2 (fix diff) | Claude, 300..399 | PASS: lows 300-304 |
| 2 (fix diff) | Pi, 400..499 | PASS: lows 400-402; medium 403 outside the fix diff (a schema-rejected report stays a root whose body never parses, so that project's GC keeps everything) |

M4T03S4-403 (medium): deferred by the lead to the M4 low packages, then decided in low package 9
(`.hoh-dev/m4-low9/lead-decisions.md`): today's behaviour is the specification's conservative reading (AC-064-03 keeps
an object whose parse fails and diagnoses it; CR-028 §5; REQ-064's failure mode "GC keeps what it cannot prove safe").
The docs/05 note lands with low package 9; a CR that would narrow the protected set is in the lead backlog.

### Slice 4 integration

Developer: Claude; fixer: Grok.

| Round | Reviewer, ids | Verdict |
|---|---|---|
| 1 | Claude, M4T03I-200..299 | PASS: lows 200 (roots match 18 hand-written wire kinds), 201 (startup GC mark during the backfill; carried into R3/C5 as a measurement item) |
| 1 | Pi, 300..399 | PASS: lows 301 (test_064_03_tombstone_kill_reopen failed once under load), 302, 303 (no public path x GC interleaving tests) |

The lead required 301 fixed before any candidate: Grok fixed 301 (KillAtGc is armed only when this sweep's transaction
inserts the target tombstone; root cause: two collectors, a pinned sweep committed empty and was killed; 1 failure in
30 before, 50/50 after) and 303 (two public x GC tests, each red under its own mutant). The lead checked the logs and
accepted it without another round; 302 stays in the M4 low package.

### Second integration (int2: integration, slice 5, closing cost) and CR-044 approval

Developer: Claude; CR-044 approved by the lead under CR-003 D1 (baseline rev 34).

| Round | Reviewer, ids | Verdict |
|---|---|---|
| 1 | Codex, M4T03I2-100..199 | ended early on a usage limit, no verdict; replaced by agy |
| 1 | agy, 100..199 (merge correctness) | PASS: lows 101-103 |
| 1 | Pi, 200..299 (worker lifetime, GC vs search, approval commit) | PASS: lows 200-206 |

Lead checks on the integration head: pre-pr, unit, integration, recovery, tui-pty and deployment all exit 0. Merged as
PR #146 and PR #147 (split for GitHub's rebase-merge limit).

### Closing-cost fix (reconcile maps once per transaction)

Developer: Codex. Review r1 agy, M4T03CL-001..099: PASS, lows 001, 002 (M4 low package).

### CI fix (stacked block device backend, fail-closed sysfs reads)

Developer: Grok. Review Codex, M4T03CI-100..199: PASS, medium 100 (a sysfs OSError or RuntimeError aborted observe
instead of recording null), low 101 (member order unpinned); both fixed red first by Grok (commit "M4-T03: CI
M4T03CI-100 M4T03CI-101 fail closed sysfs reads, pin member order"), lead-checked.

## Open items

- Lows of every slice are in the M4 low packages 4-9 or the lead backlog (`.hoh-dev/m4-low-backlog-lead.md`), among
  them M4T03S4-209 (the GC mark is not cancellable) and the M4T03S4-403 CR follow-up.
- TEST-064-01 and TEST-064-02 gate evidence is M4-T10's.

## Verification

- Evidence: `.hoh-dev/evidence/m4t03-done/{integration-1,recovery-1,build-1,static-1,unit-1,tui-pty-1,deployment-1}`,
  the candidate `candidate.json` and `SHA256SUMS.key` (sha256 of every execution.json and test-results.jsonl) beside
  them. Logs: `.hoh-dev/m4t03/done/` (freeze, prewarm, the admission window, the run log, the wrapper's record),
  `.hoh-dev/m4t03/done-recovery/`, `.hoh-dev/m4t03/done-rest/`.
- Scripts: `.hoh-dev/lead-tools/m4t03_done_integration.sh`, `m4t03_done_recovery.sh`, `m4t03_done_rest.sh`.
- Pre-pr runs on the commit that adds this record (result in the PR description).

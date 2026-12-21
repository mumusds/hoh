# Review record: M4 pre-QA package PK4d (adapter-live and live-harness lows stopped at PK4b's file boundary)

## What

PK4d is a package of the M4 pre-QA program. The lead created it by ruling P4B-Q1: PK4b stopped at its file boundary on
six items. The rulings are in `.hoh-dev/m4-preqa/lead-rulings.md` (R3, R4, 'PK4d started' and P4D-Q1..Q3). The
inventory row is PK4d in `.hoh-dev/m4-preqa/inventory.md`. The package changes three files:
`scripts/product/adapter-live.sh`, `tests/bundle/test_live_adapter.py` and `crates/hoh-app/tests/verification_live.rs`.
It changes no gate, threshold, locked contract, migration or recorded fixture. The live scenarios (real agents,
`--ignored`) were not run.

| Item | Class | Change |
|---|---|---|
| LOW11-R-302 | (a) | After an M5 drain, `adapter-live.sh` clears `scenario_pid` and resets `ending` to "no running scenario" in the same command. Before the fix, an interrupt between scenarios reported the previous group's ending. The failing-drain path still keeps its reason and exits 1. |
| LOW11-R-300 | (b) | Test I2 pins where the bound is measured from. A new `late` case waits 1.6 s after the member is ready before the TERM and asserts the same five things as the original `delay` case. |
| LOW11-R-403 | (b) | New `normal-deadline` case: an M5 scenario whose process group is still present at the deadline. The test checks that the directory is kept, the exit is 1, the leftover-PID diagnostic is written and no next scenario starts. |
| S2D0F-L1 | (b) | The default `HOME/.cache` sub-case uses the same short-path selector as the XDG case and counts the `.cache` suffix. A new long-HOME sub-case covers it. The 107/108-byte bounds are unchanged. |
| S2D0-R-201 | (b) | The forwarding test takes the Executor method list from the product trait's source, not a hand-written list. It checks every built-in role. Commander's `start` and `cancel` are refused locally (`NOT_SUPERVISION`) and never reach the product. |
| S2D3-RCA-006 | STOP, closed by ruling | The PATH entry was removed before the check started, by the untracked outer lead wrappers `.hoh-dev/lead-tools/s2d_run3.sh`..`s2d_run7.sh`, which already log the removal to the run directory's `path.txt`. That is outside any product or tracked file (P4D-Q1, wrapper name corrected per PK4D-R-132). |

Commits (by subject):
- 'M4: preqa-pk4d red: exercise Commander routing and a new Executor default (S2D0-R-201) (REQ-053, REQ-014)'
- 'M4: preqa-pk4d red: expose stale drain state between scenarios and oversized default cache (LOW11-R-302, S2D0F-L1)
  (REQ-053, REQ-017)'
- 'M4: preqa-pk4d: reset drained scenario state and cover signal timing, M5 expiry and short HOME (LOW11-R-300,
  LOW11-R-302, LOW11-R-403, S2D0F-L1) (REQ-053, REQ-014, REQ-017)'
- 'M4: preqa-pk4d: derive forwarded calls from Executor and check each role (S2D0-R-201) (REQ-053, REQ-014)'
- 'M4: preqa-pk4d lead: the M5 deadline test asserts the kept directory's group and ending, and the cache test counts
  the '.cache' suffix at a 37-byte HOME (PK4D-R-100, PK4D-R-101; REQ-053, REQ-017)'

Author of the first four commits: Codex (gpt-6.3-astra). The developer's self-tests are not acceptance:
- `test_live_adapter.py`: 125 passed (122 on the base).
- `verification_live`: 5 passed, 1 ignored.
- Each red shown failing on the red commit.
- Clippy, static and bundle (2920 OK, 3 skipped) green.
- ShellCheck: the three info-level notes on the base (SC1091, SC2329 twice) are unchanged. pre-pr runs `-S warning`, and
  the lead accepted the notes as baseline (P4D-Q2).

Author of the fifth commit: the lead (Claude). Its review is the non-Claude re-review below.

## Independent review, round 1 (two fresh non-Codex reviewers, disjoint halves; P4D-Q3): PASS

Both reviewed the frozen read-only checkout at f303186b9 (base ee80950ec). Adapter-live's drain state is process
lifetime, so the halves were split by file.

**Half A, agy** (`.hoh-dev/m4-preqa/pk4d-review-agy-final.txt`, evidence `pk4d-review-agy-evidence/`).
- Scope: `adapter-live.sh` and `test_live_adapter.py`: LOW11-R-302/300/403, S2D0F-L1 and a check that no assertion
  was loosened.
- Four whole-module runs, 125/125 each. Eight mutants (M1..M8).

**Half B, fresh Claude** (`.hoh-dev/m4-preqa/pk4d-review-claude-final.txt`, evidence `pk4d-review-claude-evidence/`).
- Scope: `verification_live.rs` (S2D0-R-201), checked against `runner.rs:193-266` and `tests/live_executor/mod.rs`.
  It also read line 297 of `adapter-live.sh` and the S2D3-RCA-006 STOP.
- Slot cells: whole target 5 passed and 1 ignored; each new test 1 passed; 20 repeats.

| Finding | Severity | Disposition |
|---|---|---|
| PK4D-R-100: the R-403 test did not assert the kept-directory line; mutants M1/M2 (the reset misplaced into the failing-drain branch) passed every test | medium | Fixed by the lead, red first: commit 5 asserts the kept line names the undrained group and its ending; the committed test passes under M1 (rc 0), the new test fails under M1 and M2 (rc 1) (`.hoh-dev/m4-preqa/pk4d-lead-fix1/`) |
| PK4D-R-101: no 37-byte HOME sample, so a selector ignoring the `.cache` suffix (mutant M5) passed | low | Fixed by the lead in the same commit: a 37-byte HOME sub-case (101 bytes without `.cache`, 108 with it); M5 fails (rc 1) |
| PK4D-R-130: the trait-body extractor stops at the first column-0 `}` (a multi-line default string could hide later methods) | low | M4 low batch |
| PK4D-R-131: mutant M8 (drop commander from the test's own role loop) survives, as any edit to a test's own oracle does | low | M4 low batch (no change recommended) |
| PK4D-R-132: the P4D-Q1 ruling named the wrong wrapper (`s2d_rerun.sh`) | low | Fixed in the ruling (`s2d_run3.sh`..`s2d_run7.sh`) |
| PK4D-R-133: in the per-role loop, only the final list comparison names the role | low | M4 low batch |

Pass condition met: no critical or high finding, and the only medium is fixed.

## Re-review of the lead's fix (agy; author Claude, reviewer differs): PASS

Narrow review of the fix diff f303186b9..7fd1c3291 (only `tests/bundle/test_live_adapter.py`, +4/-1). The reviewer used
a frozen read-only checkout at 7fd1c3291 and ids PK4D-R-150..159. Report: `.hoh-dev/m4-preqa/pk4d-rereview-agy-final.txt`.
Evidence: `pk4d-rereview-agy-evidence/`.

The reviewer confirmed:
- PK4D-R-100 closed: the head passes, and mutants M1, M2 and mterm were checked.
- PK4D-R-101 closed: the head passes, mutant M5 fails, and the TMPDIR choice is deterministic.
- No assertion deleted or loosened against f303186b9.
- Two whole-module runs on the head, 125/125 OK each.

| Finding | Severity | Disposition |
|---|---|---|
| PK4D-R-150: the new regex accepts `not empty after TERM`, a branch the deadline case cannot reach (mutant mterm passes), and `\S+` does not pin the exact TMPDIR | low | M4 low batch (exact-substring assertion) |
| PK4D-R-151: the 79-byte and the new 37-byte sub-cases print the same subTest label | low | M4 low batch |

Pass condition met: no critical, high or medium finding.

## Verification (self-test, not acceptance; no live agent started)

The lead rebases the branch onto current main (patch-ids checked) and runs `scripts/dev/pre-pr.sh` once on the rebased
head with this record. The PR's CI is the last gate before the rebase merge.

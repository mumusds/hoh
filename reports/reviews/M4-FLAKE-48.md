# Review record: FLAKE-48/54 (a service the manager collected between cleanup passes is recorded stopped from evidence)

## Lead summary

Why: `tests/bundle/test_m4measure.py` (the m4measure retry case) failed three times on bundle lanes and once in CI with a
service recorded `stopped False` / `not_loaded` in the final `cleanup.json`, while the cleanup proof held. The flake
cost a bundle or pre-pr rerun on mainline each time, so it was fixed ahead of the pre-QA flake batch (the owner,
2026-12-15: a green rerun is not a fix; fix root causes).

Root cause (developer, reproduced red): the guardian's first cleanup pass fails its proof and retries
(`scripts/product/m4measure/guardian.py` ~600-626). The first pass's `stop_service` saw the unit loaded and queued
`systemctl stop --no-block`; the manager then collected the transient unit (`LoadState not-found`, no InvocationID, the
cgroup empty or gone). The retry pass read not-loaded and recorded `not_loaded`, `stopped False` without looking at
the recorded cgroup or MainPID. The test's `manager.stopped` assertion is unchanged.

Lead ruling (brief): the per-service cleanup outcome comes from process evidence, never from timing; STOP instead of
editing an assertion if only the test pins a timing.

Developer: Grok (Codex's first attempt ended on the provider's content filter after reproducing the cause and leaving
three uncommitted red tests; the fleet rule hands such a task to Grok or Claude).
- "M4: FLAKE-48 red: a collected service stays not_loaded (REQ-064)": the retry case for an empty and a removed cgroup
  fails `(False, 'not_loaded') != (True, 'gone_before_stop')` on 6367681e.
- "M4: FLAKE-48: a collected service is stopped from evidence (REQ-064)": `lifecycle.py` `service_instance_gone`: the
  collected-unit shape `not_loaded` already uses, MainPID 0, and the recorded cgroup (path and dev/ino) empty, removed
  or replaced -> `stopped True`, `gone_before_stop`; anything else stays `not_loaded`. Stop issuance unchanged.
- Fix 1 (review mediums and lows, Grok): "M4: FLAKE-48 fix1 red: a unit collected between show and stop, a failed
  cgroup read (FL48-R-100, R-101) (REQ-064)" and "M4: FLAKE-48 fix1: show again after a non-zero stop and record a
  failed cgroup read (FL48-R-100..R-105) (REQ-064)": a stop that exits non-zero is shown once more and decided the same
  way (a gone instance is stopped, a live one stays `stop_failed`); the decision's cgroup read enters its faults in the
  stop stage (DC-LOW24-CLEANUP-2 D1: the existing unreadable sub-case now requires the proof to FAIL, stricter); the
  row records the ControlGroup, MainPID and cgroup read it used (ADR-042 decision 10 lists them); a retry prints
  `passes_failed` and the first pass's problems (output only).

| Round | Reviewer | Verdict |
|---|---|---|
| 1 | Claude (fresh; author Grok), FL48-R-100..149, frozen checkout at the first green commit | PASS; mediums R-100, R-101; lows R-102..R-105 |
| Fix 1 | lead check (mediums fixed by a non-Claude author; no further round) | accepted |

Review evidence: `.hoh-dev/flake48/review-claude-final.txt`, `.hoh-dev/flake48/review-claude-evidence/`.

Lead decisions:
- Round 1 has no critical or high finding: passed. All six findings fixed now in fix 1 (cheap, same object).
- Lead check of fix 1 (`.hoh-dev/flake48/fix1-grok-final.txt`): the re-show runs only after a completed manager call
  that exited non-zero, decides with the same `service_instance_gone`, and a unit loaded again (a new instance) stays
  `stop_failed`; the cgroup read's fault is entered in the stop stage, never dropped for a later read; the only edited
  existing expectation (the unreadable sub-case of `test_flake48_not_found_without_process_proof_is_not_stopped`) moved
  to the stricter D1 outcome. 4 red sub-cases failed on the first green commit for the stated reasons; 13 named tests
  OK; the whole `tests/bundle/test_m4measure.py` 602 OK; bundle 2064 OK; a real systemd retry run (first pass
  `stop_queued`, retry `gone_before_stop`, proof held); 21 mutants (13 review, 2 developer, 6 fix) all killed, sources
  restored byte-identical (sha256 recorded).

## Self-tests (not acceptance)

The developer's self-tests: `hoh-wt/m4-flake48/.hoh-dev/self-tests/m4-flake48/` (red, green, repeats, mutants, the
whole test file, the bundle; `fix1/` for fix 1). The branch was rebased onto main 04facedd before its first push
(range-diff all "="). The final run of this PR (bundle, record commit, pre-pr) is in `.hoh-dev/flake48/final/`.

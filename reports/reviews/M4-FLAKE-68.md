# Review record: FLAKE-68 (a probe's lifetime and the snapshot tool's signal handling)

## Lead summary

FLAKE-68 began as a flaky bundle test:
`test_snapshot.Make.test_t11s2b_fix1_a_second_signal_while_a_probe_group_is_terminated_still_kills_it`. Its root
cause was signal windows in `tools/agent_snapshot.py` (`run_probe` A/B and `_observe_once` B): a second signal could
arrive while a probe group was being terminated. REQ-014 applies; the live adapter's agent snapshots depend on the
tool.

Round 1 closed the original windows. Both halves then found further instances of one class: a lifetime cleanup that
a signal or an exit path can skip. The lead fixed that class by rules rather than window by window. The binding design
is DC-FLAKE68 with Amendments 1-4 (`.hoh-dev/flake68/dc-flake68.md`). Round 4 was the cap (docs/19). Its findings got a
root-cause correction (Amendment 4) and one final fresh round.

Authors:
- The slice and fixes 1-3: agy.
- Fixes 4, 4b and 4c: fresh Claude sessions, none of which reviewed a round.
- The lead's one-line commit in fix 4 (`test_snapshot_faults` imports helpers first).
- Reviewers never wrote the code they reviewed: Claude and Codex in rounds 1-4 (agy's code); Pi and Grok in the final
  round (Claude's fixes 4/4b).

Commits (in order):
- 'M4: FLAKE-68 red: deterministic probe-group and observe-trace signal-window reds (FLAKE-68) (REQ-014)'
- 'M4: FLAKE-68: shield probe spawn, poll wait and group cleanup in run_probe and _observe_once (FLAKE-68) (REQ-014)'
- 'M4: FLAKE-68 fix1 red: group ownership, two-phase shield, retry cleanups, failure notes and test handshakes (FL68-R-100..R-105, R-150..R-156) (REQ-014)'
- 'M4: FLAKE-68 fix1: a probe group is owned until proved empty, cleanups complete when interrupted, the shield restores then replays every signal (DC-FLAKE68 S1-S4) (REQ-014)'
- 'M4: FLAKE-68 fix2 red: signal masking, ownership registration, session pidfd termination, cleanup retries and half B findings (FL68-R-200..R-209, R-250..R-257) (REQ-014)'
- 'M4: FLAKE-68 fix2: the snapshot tool blocks termination signals while it owns anything, terminates the probe session through pidfds and runs every cleanup step (DC-FLAKE68 Amendment 1) (REQ-014)'
- 'M4: FLAKE-68 fix2b red: bundle helpers leak accept threads (FL68-F2-STOP-001) (REQ-014)'
- 'M4: FLAKE-68 fix2b: the bundle's socket helpers stop their accept threads (DC-FLAKE68 Amendment 2) (REQ-014)'
- 'M4: FLAKE-68 fix3 red: round-3 counterexamples and C8 fault matrix with independent oracle (FL68-R-300..R-306, FL68-R-350..R-360) (REQ-014)'
- 'M4: FLAKE-68 fix3: C1-C14 lifetime, signal-mask, leader-state, retry-window, and error-preservation rules (DC-FLAKE68 Amendment 3) (REQ-014)'
- 'M4: FLAKE-68 fix4 red: round-4 counterexamples under D1-D5 and the matrix's own proof (FL68-R-400..R-412, FL68-R-450..R-455) (REQ-014)'
- 'M4: FLAKE-68 fix4: one root owner, one deadline per step, kept errors, and a generated fault matrix (DC-FLAKE68 Amendment 4) (REQ-014)'
- 'M4: FLAKE-68 fix4: test_snapshot_faults imports helpers first, so the module also runs on its own (lead check) (REQ-014)'
- 'M4: FLAKE-68 fix4b red: an untraced process no pidfd pins is killed or left by when the scan came, and lost from the failure (FL68-F4-LEAD-2) (REQ-014)'
- 'M4: FLAKE-68 fix4b: a refused pidfd no longer ends the run, and no error hides an untraced process (DC-FLAKE68 Amendment 4 D1, D4) (REQ-014)'
- 'M4: FLAKE-68 fix4c red: a /proc listing error in the observe run's own scans ends observe as a bare OSError (FL68-R-500) (REQ-014)'
- 'M4: FLAKE-68 fix4c: the observe run retries a transient /proc listing error and names a permanent one (DC-FLAKE68 C2; FL68-R-500) (REQ-014)'

## Rounds 1-4 (agy's slice and fixes 1-3)

| Round | Half A | Half B | Design response |
|---|---|---|---|
| 1 | Claude: FAIL, high R-100, mediums R-101..R-103, R-105 | Codex: FAIL, critical R-150, highs R-151, R-152, mediums R-153..R-156 | DC-FLAKE68 rules S1-S5 |
| 2 | Codex: FAIL, criticals and highs R-200..R-207 | Claude: FAIL, highs R-250, R-251 | Amendment 1, "mask, don't shield"; Amendment 2, the bundle helpers' accept threads |
| 3 | Claude: FAIL, highs R-300..R-303 | Codex: FAIL, criticals and highs R-350..R-357 | Amendment 3: C1-C14 and a C8 fault matrix with an independent oracle |
| 4 (cap) | Codex: FAIL, critical R-400, highs R-403..R-408, R-412, mediums R-409..R-411 | Claude: FAIL, highs R-450..R-452, mediums R-453..R-455 | Amendment 4: the root-cause correction |

Reports are in `.hoh-dev/flake68/`: `review{,2,3,4}-{a,b}-*-final.txt`. The class kept returning because each fix
closed the windows it was shown and stated the rule only for them. Amendment 4 replaced C8's sentence with rules:
- D1: a bounded boundary; every survivor is named and never signalled unverified.
- D2: one root owner, with RUNNING, EXITED_UNREAPED, REAPED and LOST states.
- D3: one deadline per step, measured from creation.
- D4: kept errors; the first error comes first.
- D5: a generated fault matrix that proves its own reach.

Fix 4 (fresh Claude, `.hoh-dev/flake68/fix4-claude-final.txt`):
- R-400..R-455 went from red to green, and 20/20 mutants were killed.
- The bundle ran 2601 tests, OK.
- The whole modules were green under CPython 3.11-3.14, and the original flaky test passed 30/30.

The lead checked the round-4 mediums (cap rule), in `.hoh-dev/flake68/fix4-lead-check/`. Each has a named red and a
green. The lead also found two issues:
- FL68-F4-LEAD-1: `test_snapshot_faults` did not import on its own. The lead fixed it with a one-line commit.
- FL68-F4-LEAD-2, reproduced 1/20 alone: a permanent pidfd error ended the run, and which members died depended on
  when the scan came.

Fix 4b (fresh Claude, `fix4b-claude-final.txt`):
- It root-caused and fixed LEAD-2: a refused pin is kept, not fatal, and the failure leads with the kept error.
- It also fixed FL68-F4B-1 (high): a swallowed start-time read error let observe pass a probe with an untraced
  descendant.

## Final round (round 5, after the cap; critical/high only; at 9a48a8cfe)

| Half, reviewer, ids | Verdict |
|---|---|
| A, process lifetime D1-D3, Pi, FL68-R-500..549 | PASS. Medium R-500; lows R-501, R-502; infos R-503, R-504 |
| B, the tests, fault matrix, fix 4b C23 table and mutants, Pi, FL68-R-550..599, with Grok's follow-up FL68-R-460..499 | PASS. Pi reviewed statically and wrote resumable cells; the lead ran them; Grok gave the cell-by-cell verdict. Lows R-460, R-461, R-551..R-554 |

Half A (`review5-a-pi-final.txt`) verified D1-D3 path by path:
- the stated totals;
- no kill by number after LOST;
- the signal-0 re-check before SIGKILL.

Its runs:
- three whole modules under four interpreters, all OK;
- the flaky case 30 times per interpreter, all OK;
- its own mutants M1 and M2, both killed.

Half B:
- Pi's static report is `review5-b-pi-final.txt`. Its 28 cells were NOT_RUN, because its harness cannot hold a lane:
  that is R-550.
- The lead ran Pi's unchanged cell scripts, fixing only paths (`LEAD-NOTE-r2.md`, `LEAD-NOTE-r3.md`).
- Grok's follow-up (`review5-b-followup-grok-final.txt`, table `review5-b-pi-evidence/FOLLOWUP-grok.md`) gives every
  cell a result: 26 MATCH, and 4 MISMATCH that are explained.
  - mut-L1 on observe: observe ends foreign members through `_signal_untraced` (R-461).
  - mut-L2: equivalent on the 42 probe_copy cells, and killed by the make cells through ORACLE-6 (R-460).
- The bundle's 5 errors on the git-less export are `git` exit 128 in archive copies. None is a failure.

### FL68-R-500 (medium): fixed red first, lead-checked, no further round

`_Trace.run` did not catch a `/proc` listing error raised by its own scans, in the loop and in the deadline branch.
One transient EMFILE ended observe with a bare OSError, against C2's in-step retry. `_round` already handled it.

Fix 4c (fresh Claude, `fix4c-claude-final.txt`) added `_Trace._listed()`:
- A transient error is listed again by the next pass.
- A permanent error fails the run, named.
- At the deadline, the last look names what it could not read after the tracees.

The fix's evidence:
- Four new tests in `Flake68Fix4c` fail on 9a48a8cfe for their stated reason under CPython 3.11-3.14, and pass on the
  head.
- Mutants m1-m4 were each killed.
- Pi's probe p5 `test_d` passes.
- `test_snapshot` 227, `test_snapshot_faults` 257 and `test_record` 108 pass under the four interpreters.
- The bundle ran 2609 tests, OK.

The lead's check (`.hoh-dev/flake68/fix4c-lead-check/`, one lane session, `steps.log`):
- `Flake68Fix4c` (4 tests) under CPython 3.11.18, 3.12.16, 3.13.18 and 3.14.4: OK on the fix 4c head. On 9a48a8cfe's
  tool, each interpreter gives 4 failures, for the stated reason: a bare `OSError` ([Errno 24] or [Errno 5]) leaves
  observe.
- On the head, under 3.14: `test_snapshot` ran 227 tests, OK; `test_snapshot_faults` ran 257, OK.
- The original flaky test, 10 runs: 0 failures.

## Deferred (lows; `.hoh-dev/m4-low-backlog-lead.md`)

- FL68-R-501: the cleanup-reason dedup compares substrings. A pid prefix such as 'for pid 123' inside
  'for pid 1234' would drop a reason. Unreachable by today's callers; R-554 is the same.
- FL68-R-502: `begin()` says 'no exec stop' for a root that never stopped; wording only.
- FL68-R-503 and FL68-R-504 (info): stale probe expectations from rounds 3 and 4; D1's declared boundary when the
  root's start time is unknown.
- FL68-R-460, FL68-R-461: mutant reach notes from the final round's cells.
- FL68-R-551: the r450 fixture's caller handler stops raising after the outcome is captured, so the second signal's
  arrival at the caller is not shown.
- FL68-R-552: `_remove_registered`'s close error is neither raised nor recorded (R-452's "every close reported").
- FL68-R-553: on two paths the probe's own exit status is not attached to the result.
- FL68-R-456 (from round 4, pre-existing): a defunct node child is kept until the test process ends.
- Fix 4c's own note: on a permanent listing error, the cleanup text repeats the listing failure once (R-501's dedup).

## Result

Rounds 1-4 failed. The round-4 cap got a root-cause design correction (Amendment 4) and one final fresh round. The
final round passed both halves with no critical or high finding. Its one medium, FL68-R-500, was fixed red first by
fix 4c and checked by the lead, with no further round. The lows are deferred. The branch was rebased by the lead onto
main e96d76efe (17 commits, patch-ids equal) before the push. Formal acceptance stays with the owning task's checks and
M4-T04.

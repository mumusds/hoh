# Review record: M4 flaky test FLAKE-9 (W4/T5 detach probe section)

## FLAKE-9 fix (lead summary)

Why: the product job of PR #174's pull_request run (47048846813) failed in tui_pty
`test_010_03_detach_completes_before_the_writer_releases_or_times_out` with "the writer timed out before detach". The
first fix (Claude) took the probe section before the Enter that sends the pause and added a late-probe variant; its
quick review found that the host's own periodic writer jobs (the 200 ms input sweep, and as the design-correction
experiment showed, the runner's VerificationReconcile/Pace/Round/Supervise about every 220 ms) enter the held lock
like any job: in CI the first `entered` after the lock was taken fitted a host job, not the pause, and the test could
measure detach against such a job and pass. Same class as M4T02S4-502 (a test's probe section identified by position),
so the lead wrote design correction DC-FLAKE9: the debug-only writer probe names its job on every line
(`entered <millis> <job>`, `waiting <job>`, `released <job>`, `timeout <job>`, for example `Command:PauseRun`,
`Outbox:InputSweep`); every test that reads the probe finds its own job by identity; the W4/T5 premise holds whether a
host job or the pause enters the lock first (the pause is sent 2.5-4 s into the host job's wait, so it keeps budget
for the detach measurement). A poll-off debug switch was tried and withdrawn: the runner's jobs also enter the lock.
Red first: a host job waits in the held lock before the Enter: rc 101 with CI's message on the first fix's code. Green:
the red case 3/3, W4/T5 10/10, the late variant 10/10, G2, e2, e3 and the unit tests; release builds contain none of
the probe strings. No W4/T5 assertion was removed or loosened. ADR-041 decisions 34 and 54 updated.

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 | Claude (quick review of the first fix), FLAKE9-100..149 | FAIL; highs 100 (the race stays: a host writer job can be first in the held lock), 101 (the test can measure detach against a host job and pass while the pause never entered); lows 102 (the late variant's wait matches any `waiting`), 103 (agrees with the developer's lows FLAKE9-3/4; e2/e3's waits can be satisfied by a sweep) |
| 2 | Claude (fresh session, re-review of the DC-FLAKE9 fix diff), FLAKE9-200..249 | PASS; lows 200-203 |

Lead decisions:
- Round 1's highs were the same class twice in a row: design correction DC-FLAKE9 before any further patch, then a
  re-review of the fix diff. Round 2 has no critical, high or medium: passed. Round 1's lows close with the
  identity-based probe reading.
- Lows FLAKE9-200..203 go to the M4 low package (LEAD-LOW-19): 200 the detach margin rests on every host submitter
  blocking within one cadence (assert or measure it), 201 drop the unreachable 1 s fallback, 202 reword "each waits its
  full busy_timeout" (each job leaves at its own deadline), 203 merge the now identical Plain/Late paths or document
  Late as a marker.

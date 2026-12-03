# Review record: lead process correction DC-SLOT-2 (pre-pr holds the test slot once)

## DC-SLOT-2 (lead summary)

Why: pre-pr took the machine-wide test slot separately for each of its four locked steps (workspace about 35 min, the
two fault-matrix steps about 40 s each, deployment about 6 min) and released it in between. On 2026-12-03, with 4-12
waiters, each requeue waited 50-80 minutes, so one pre-pr needed about four queue cycles and several delegated
sessions reached their report deadline with fault-matrix or deployment still queued. Change (developer agy): the
`sudo -n` check and the `deny` step run before the first locked step, outside the slot; the slot is taken once before
`workspace` and released after the last locked step (`deployment`, or `fault-matrix-selftest` with
`--no-deployment`), on a failure or when pre-pr is killed. Kept: every locked step takes the shared measurement lock
per step (slot first), no step inherits descriptor 9 (PPS-02), the fixture-lock seam rule (M4T03A-010), the output
lines tests parse, and CI (which does not call pre-pr). Red first: on main's pre-pr.sh a contender took the slot
between `workspace` and the next locked step (4 failures in tests/bundle/test_tools.py PrePr); green 7 of 7; bundle
exit 0.

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 | Grok (one session with M4 low package 5), DCSLOT2-100..149 | PASS; no findings. The reviewer's mutants (descriptor 9 inherited by `run`, a release and retake between steps, the `ok` line changed) were each caught |

Lead decisions:
- Round 1 has no finding: passed. Lead checks before the push: the diff touches only scripts/dev/pre-pr.sh and
  tests/bundle/test_tools.py, so the bundle self-test and shellcheck are the stages it can affect; CI runs the rest.

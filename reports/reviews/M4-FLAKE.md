# Review record: M4 flaky tests FLAKE-1..6

## FLAKE-4, FLAKE-6 and FLAKE-1 fixes (lead summary)

Why: between 2026-11-30 and 2026-12-02 six tests failed intermittently on CI and in pre-pr runs (FLAKE-1..6). A
triage on task/M4-flake-triage (from main 30079036; Codex first, then Claude) classified each: FLAKE-4 is a product
defect (native stderr that stopped mid-line was followed by the client's notice on the same line, REQ-004, ADR-031
design correction 2 C); FLAKE-6 and FLAKE-1 are test timing assumptions (a 500 ms probe window, REQ-006; a live
manager round trip inside the client's 1 s bound, REQ-005); FLAKE-3/5 are the ADR-021 decision 8d residual (a later
non-dumpable same-uid process holds a proc-mode proof), reproduced deterministically and sent to a design correction
(DC-FLAKE35, its own stream); FLAKE-2 belongs to a test that is not on main yet (static cause recorded for the stream
that owns it). Three commits: the stderr writer starts a client entry with a newline after native bytes that stopped
mid-line (not counted in the entry's offset, units stay within PIPE_BUF); the probe test waits for events and stops
the probe instead of racing a 500 ms window; the service test's manager stand-in answers with a reply taken from the
real manager before the client starts. No assertion was removed or loosened.

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 | Claude, `2f2e869e-82b8-4b57-bcb0-3e97aa28f57e`, FLAKER-100..199 (writer) | PASS: the inserted newline is neither lost nor repeated after short writes, a writer replacement or the exit path; units <= PIPE_BUF; 8 mutants, 6 caught by the new tests; lows 101 (partial native write then exit untested, mutant M5 survives), 102 (PIPE_BUF bound with the inserted newline untested, mutant M7 survives), 103 (ADR-031 C lacks the sentence), 104 (panic hook ignores the mid-line state; pre-existing, backlog) |
| 1 | Grok, `01a23633-1bf8-7b02-ad6d-e8f641ca7fd6`, FLAKER-200..299 (tests) | No critical/high on the code: FLAKE-6 and FLAKE-1 keep every assertion, waits are bounded, three FLAKE-1 mutants caught; "question high" 200 (its own runs of the new writer tests used a bare `--exact` name and ran 0 tests, so it had no execution evidence); lows 201 (FLAKE-1 test name/comment claim a slow answer that the stand-in no longer gives; the 1 s bound stays pinned by the unchanged sibling test), 202 (= 102) |

Lead decisions:
- FLAKER-200 is a gap in that reviewer's execution, not a finding against the change: the other reviewer ran the same
  tests (21 passed on the candidate, 30/30 repeats) and the separator, offset and mid-line mutants (M1-M4, M8, M9 red);
  logs `/home/ai/dev/flaker-review-ea329b38.G5okr8/evidence/slot2.log` and `s2/`. Closed by the lead.
- Round 1 has no critical/high and no medium: passed. Lows FLAKER-101, 102/202, 103, 104 and 201 go to the M4 low
  package (LEAD-LOW-12).
- FLAKE-3/5: design correction DC-FLAKE35 (host as child subreaper, verified parent chain, holders named in getRun),
  reviewed and implemented in its own stream. Until it lands, no Codex session runs while slot tests run.

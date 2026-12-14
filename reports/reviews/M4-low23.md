# Review record: M4 low package 23 (flake batch: bundle test races)

## Lead summary

Package 23 of the M4 low backlog, a flake batch (test races only; REQ-064 evidence reliability). Items fixed:
FLAKE-34 (the Exclusive tests in `tests/bundle/test_m4measure.py` read `wrapper.json`'s `work_scope` before the wrapper
writes it), FLAKE-57 (the bounded registry wait measured against the wrong clock), FLAKE-58 (`tests/bundle/test_tools.py`
read `/proc/<pid>/stat` with `exists()` then `read_bytes()`, racing the reap). Items triaged: FLAKE-60, S4PRE-01 and
S4PRE-02 stay in the M4 low backlog with the developer's readings until a second occurrence (lead decision of
2026-12-14T00:08:27Z); in review round 1 the S4PRE-01 reading was refuted and that test race fixed (R-101), and the
S4PRE-02 assertion message gained the run's output (R-104).
Slice: `tests/bundle/{test_m4measure,test_tools,test_record}.py`, `tests/fixtures/protocol/record.py`. No product code.

Branch `task/M4-low23` from main "M4: low20 review record (REQ-005, REQ-013, REQ-064)", rebased by the lead after round 2
onto main "M4-T05: toolstream A: FLAKE-59 fix review record (REQ-011)" (range-diff 4/4 '=').

| Round | Reviewer, ids | Diff | Verdict |
|---|---|---|---|
| 1 | agy (gemini-4-neon-high) half A (assertion strength), LOW23-R-100..149; Pi half B (process lifetime), LOW23-R-150..199 | the package (2 commits) | FAIL: high R-100; medium R-101; lows R-102, R-103, R-104 (half B PASS, no findings) |
| 2 | agy half A, LOW23-R-200..249; Pi half B, LOW23-R-250..299 | fix 1 | PASS: lows R-200, R-201 (half B no findings) |

Authors: the package and fix 1 by Grok. No reviewer is an author.

## Package

- Red "M4: low23 red: reproduce work_scope, registry clock and proc reap races (FLAKE-34, FLAKE-57, FLAKE-58) (REQ-064)":
  each race made deterministic with an injected delay in a copy of the test.
- Fix "M4: low23: wait for the work_scope record, the caller's clock and one proc read (FLAKE-34, FLAKE-57, FLAKE-58)
  (REQ-064)": the tests wait for the record they read, measure the wait on the caller's clock, and treat one read's
  ENOENT/ESRCH as gone.

## Round 1: FAIL

- LOW23-R-100 (high): the FLAKE-57 fix dropped the `waited_s` assertion's strength: mutant M-57-2 (`locks.py:173`
  `rec['waited_s'] = 0.0`) survived both Facility tests, while a race-free full-strength bound exists.
- LOW23-R-101 (medium): the S4PRE-01 reading ("an escaped descendant may outlive the group") is refuted: the sleeper only
  calls `setsid()` and never leaves the cgroup, `cgroup_exit()` empties the cgroup before `exit_notify()`, and
  `record.alive()` reported `'X'` (EXIT_DEAD) as alive.
- Lows: R-102 (the FLAKE-58 reproduction did not cover the live test's loop), R-103 (`work_scope_written` polled the
  process before reading the record), R-104 (the S4PRE-02 `is_file` assertion printed no output; the FLAKE-60 note on
  `HostConfig.backfill_after` went to the backlog).

Lead rulings: R-100 fix; R-101 fix here as a proven test race (`alive()` treats `'X'` as dead, plus a bounded,
loudly failing reap poll after `stop()`; the kill guarantee is unchanged); R-102 and R-103 fix (in the diff, small);
R-104 the S4PRE-02 part fix, the FLAKE-60 part stays in the backlog.

## Fix 1

- Red "M4: low23 fix1 red: registry clock, exit-dead X, reap loop, work_scope read (LOW23-R-100, R-101, R-102)
  (REQ-064)".
- Fix "M4: low23 fix1: registry record, exit-dead reap, one proc read (REQ-064)": both Facility tests and the
  `REGISTRY_WAIT` sub-block bound `waited_s` from both sides against the deadline and the caller's clock; `alive()`
  treats `'X'` as dead and `_wait_killed_proc` polls for ESRCH/ENOENT, `'Z'` or `'X'` with a 2.0 s bound that fails
  loudly; the live test and the reproduction share `_wait_proc_gone_or_zombie`; `work_scope_written` reads the record
  before failing on `poll()`; the S4PRE-02 assertion carries stdout and stderr.

## Round 2: PASS

- Half A (agy): R-100 resolved: M-57-2 is killed at all three sites, and the bounds were derived again from
  `locks.py`/`deadline.py` as race-free, IEEE-754 rounding included (5040 adversarial points). R-102 resolved (M-58-2 on
  the live loop killed). Lows to the backlog: LOW23-R-200 (the reproduction also checks the live test's source text with
  `inspect.getsource`, which a harmless comment fails and a renamed variable passes; a behavioural `Path` seam is the
  better guard), LOW23-R-201 (no `PermissionError` case for `_wait_proc_gone_or_zombie`).
- Half B (Pi): no findings: R-101 checked against the kernel exit order (a never-killed sleeper stays `'S'` and still
  fails; `'D'` is not dead; every caller of `record.alive()` keeps its meaning), R-103's 1.5 s delay inside
  `--scope-max-s 4` sound, 10 repetitions of each changed test with process scans before and after (no leaks), own
  mutants on the reap path killed.

## Evidence

Reports and evidence under `.hoh-dev/m4-low23/` in the main checkout (review1-agy, review1-pi, fix1-grok, review2-agy,
review2-pi with their evidence directories; lead-decisions.md). The developer's self-tests are copied to
`.hoh-dev/worktree-evidence/m4-low23/` when the worktree is removed.

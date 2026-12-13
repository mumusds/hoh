# Review record: FLAKE-51 and FLAKE-52 (a cleanup's signal to a process already gone; a process name that is not UTF-8)

## Lead summary

Two test-harness flakes that stopped the T10 client developer's bundle runs, fixed by the lead on one branch:
- FLAKE-51 (T10 client run 2): `test_record.BoundedStop`'s cleanup checked `record.alive()` and then sent SIGKILL; the
  escaped process exited in between and `ProcessLookupError` errored the test. The same check-then-kill pattern sat in
  13 places of `tests/bundle`. One helper, `sigkill_gone_ok` (`tests/bundle/test_snapshot.py`), sends SIGKILL and treats
  ESRCH as done (every other error still raises); every such cleanup uses it.
- FLAKE-52 (T10 client run 3): two Rust tests name a process `b'w\xffr'` on purpose (`hoh-agents` identity tests,
  `hoh-app` control tests); when the test slot runs them while a bundle runs in a lane, Python code that decodes
  ANOTHER process's `/proc/<pid>/stat`, `comm` or `status` as UTF-8 raised `UnicodeDecodeError`
  (`test_live_adapter`'s subreaper scan). The m4measure proc helpers (`stat_fields`, new `comm_of`, `status_lines`) and
  every other Python reader of another process's stat/comm/status read bytes; the fields after the name's last `)` are
  ASCII, the name keeps odd bytes as backslash escapes. The lead reproduced the failure on main with a live `b'w\xffr'`
  process and saw the fixed branch pass.

Fix 1 (after round 1, below) adds an AST guard for the FLAKE-51 class, three more cleanup sites, and the product half of
FLAKE-52: `crates/hoh-app/src/host/processes.rs` `marked_tri` (`Uid:`) and `processes/lineage.rs` `ns_pids` (`NSpid:`)
read `/proc/<pid>/status` as bytes through `status_value`, which decodes only the requested ASCII line.

Branch `task/M4-FLAKE-51` from main "M4: FLAKE-42 review record (REQ-015)"; rebased by the lead onto main "M4: low16
ASCII signs in two test comments for the UI glyph inventory (REQ-011)" before this record. Two conflicts, both in
`tests/bundle/test_m4measure.py`, both from low 18 moving the M4T03A-502 case's workload into a `t502()` helper: the
FLAKE-51 edit (`sigkill_gone_ok` in its cleanup) and the FLAKE-52 edit (the embedded stat read as bytes) were applied
to the same lines at their new place in `t502()`; the end-of-file conflict kept both new classes (`Low18`,
`Flake52ProcNames`). Range-diff: fix 1 '='; the two earlier commits differ only by that relocation. Both guards
(`Flake51CleanupKill`, `Flake52ProcNameText`) pass on the rebased tree, which includes low 18's new tests. REQ-064.

| Round | Reviewers, ids | Diff | Verdict |
|---|---|---|---|
| 1 | agy gemini-4-neon-high (half A: cleanup and lifetime), FLK5152-R-100..199; Grok (half B: FLAKE-52 semantics), FLK5152-R-200..299 | FLAKE-51 and FLAKE-52 (2 commits) | PASS: mediums R-100..R-103, R-200; lows R-104, R-201, R-202 |
| 2 | agy (half A), FLK5152-R-300..349; Grok (half B), FLK5152-R-350..399 | fix 1 (1 commit) | PASS: lows R-300, R-301, R-350, R-351 |

Authors: Claude (the lead) wrote all three commits, so the reviewers are not Claude. Two complementary reviewers in
each round: the change touches process-kill cleanups and the product's termination proof.

## Round 1: PASS

- FLK5152-R-100 (medium): `test_record`'s interrupt test probed with `kill(pid, 0)` and then sent a bare SIGKILL.
- FLK5152-R-101 (medium): `end_sampler` (`test_m4measure_tui.py`) and `end_poller` (`test_m4measure.py`) sent SIGTERM
  after their `ended()` check without tolerating ESRCH.
- FLK5152-R-102 (medium): the live-adapter fixture's cleanup called `signal_owned`, which asserts the identity again, so
  a grandchild that ended between the check and the signal failed the cleanup with an AssertionError.
- FLK5152-R-103 (medium): the FLAKE-51 substring guard missed a check kept in a name, the `kill(pid, 0)` probe,
  `ended()`, `killpg`, calls split over lines, and matched comments and `is_alive`.
- FLK5152-R-200 (medium, product): `marked_tri` and `ns_pids` read another process's status with `read_to_string`; a
  non-UTF-8 Name made the Uid/NSpid line unreadable, so an unreadable process of another user stayed unknown (the tools
  scan never proved the attempt's processes gone) and the lineage rule counted the process unverified.
- FLK5152-R-104 (low): the `Flake52ProcNames` child's cleanup was one tuple (a raising step skipped the rest).
- FLK5152-R-201 (low): no test name contained `)`, so a split at the first `)` survived.
- FLK5152-R-202 (low): the `/proc/self/` exemption of the FLAKE-52 text guard also passed `/proc/self/../<pid>/`.

## Fix 1 (lead) and round 2: PASS

Fix 1, red first: R-100 `sigkill_gone_ok` after the probe; R-101 `ProcessLookupError` -> return; R-102 a plain `os.kill`
after `same_process`; R-103 `check_then_signal_lines`, an AST check over every Python file of `tests/bundle` and
`tests/fixtures` (a check = `alive`, `alive_as`, `same_process`, `ended` by exact name or an `os.kill(pid, 0)` probe,
outside an assertion; a signal = `os.kill`/`os.killpg` not tolerated by a ProcessLookupError/OSError handler or
`contextlib.suppress`, or `signal_owned` not under an AssertionError handler), with unit cases for each pattern; R-104
three `addCleanup` calls; R-200 `status_value`; R-201 a child named `b'a) Z 1 (b'`; R-202 `/..` voids the exemption.
Red: the guard listed the four sites; the R-202 rule's absence and the first-`)` mutant failed the new tests; the two
Rust tests returned `None` on the old reads. 11 guard and site mutants killed.

Round 2 half A (agy) verified each changed site is a cleanup whose wanted outcome is "gone", that the plain `os.kill`
after `same_process` has the same pid-reuse window as `signal_owned` and signals no unrelated process (probe: a
recycled pid fails `same_process`), R-104's cleanup order on six paths, and ran the guard over 111 files (0 parse
errors, 0 in-scope hits); 18 mutants. Half B (Grok) verified `status_value` against the old path for UTF-8 names,
probed real kernel status files with forged names, re-ran `host::processes` (51 passed) and the new tests, and killed
2 of its 3 Rust mutants.

Lows, to the M4 low backlog (no live defect in the tree):
- FLK5152-R-300: the guard accepts a `signal_owned` cleanup under an AssertionError handler alone; a ProcessLookupError
  after the assertion still escapes.
- FLK5152-R-301: `tolerated()`'s body and function-boundary branches are untested; a re-raising handler counts as
  tolerated; `asserted()` climbs past a Lambda. Also `scripts/dev/m4_lifecycle_experiment.py:248` (a dev fault-injection
  step outside the guard's scope).
- FLK5152-R-350: the `/..` rule misses `Path('/proc/self/', '..', ...)`, adjacent literals and f-string pieces.
- FLK5152-R-351: the new Rust fixtures' Name holds no `Uid:`/`NSpid:` text, so a find-anywhere mutant of
  `status_value` survives (the code uses `strip_prefix`, which the reviewer's kernel probe confirmed correct).

## Lead decisions

- Both rounds pass (no critical or high); round 1's mediums and lows fixed in fix 1; round 2's four lows deferred.
- The rebase conflicts were a relocation of two edits into low 18's `t502()` helper, applied unchanged; both guards
  confirm the rebased tree.

## Verification (self-test, not acceptance; no live agent started)

- Lead: FLAKE-51 red/green and 2 mutants (`.hoh-dev/self-tests/m4-flake51/` of the worktree); FLAKE-52 red guard (26
  sites), reproduction on main and the fix, 7 mutants (`.hoh-dev/self-tests/m4-flake52/`); fix 1 red, green, 11 mutants,
  the two Rust tests red and green, clippy (`.hoh-dev/self-tests/m4-flake52/fix1/`); the bundle before each commit
  (`.hoh-dev/m4-flake51/fix/`, `fix52/`, `fix1/`). The worktree's self-tests move to
  `.hoh-dev/worktree-evidence/m4-flake51/` after the merge.
- Reviews: `.hoh-dev/m4-flake5152/review1-a-agy-evidence/`, `review1-b-grok-evidence/`, `review2-a-agy-evidence/`,
  `review2-b-grok-evidence/`; rulings `.hoh-dev/m4-flake5152/lead-decisions.md`.
- Record commit: bundle and pre-pr, see the PR.

## Commits (cite by subject)

- M4: FLAKE-51 a test cleanup's SIGKILL after an alive() check tolerates a process already gone (REQ-064)
- M4: FLAKE-52 read /proc stat, comm and status as bytes: a process name need not be UTF-8 (REQ-064)
- M4: FLAKE-51/52 fix1: every check-then-signal cleanup tolerates a process gone, an AST guard finds them, product
  status reads take bytes (FLK5152-R-100..104, R-200..202) (REQ-064)
- M4: FLAKE-51/52 review record (REQ-064)

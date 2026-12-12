# Review record: M4 low package 15 (m4measure cleanup flake, fixture build/prepare scripts)

## Low package 15 (lead summary)

Scope: package P-A10a of the M4 low inventory (`.hoh-dev/evidence/m4-low-inventory/inventory.md`) without M4T07CI-100
(it edits a digest-bound measurer source and is folded into the next formal measurement): FLAKE-15 and S4FIX1-NOTE-3
(the cgroup cleanup test saw members still present under load) and M4T03F1-103..108 (the fixture build and prepare
scripts). Branch `task/M4-low15` from main "M4-T10: S1 a torn cmdline read of an exiting git is the prefix of its
complete argv, never a different process (T10S1-CI-TORN)", rebased onto main "M4-T08: S3a review record (REQ-016)"
before the record (no conflicts). REQ-064. Files: `tests/bundle/test_m4measure.py`, `tests/bundle/test_m4_r0_spike.py`.

| Role | Agent | Work |
|---|---|---|
| Developer | Claude | run 1 (the eight items) |
| Reviewer, round 1 | Grok (not the author) | LOW15-R-100..199, frozen read-only worktree `hoh-wt/m4-low15-review` |

One reviewer: the diff changes two bundle test files; it deletes no file and changes no product process lifetime or
concurrency (docs/19).

DIGEST RULE (brief): a file whose sha256 the fixture record binds is not changed. `scripts/product/m4measure/fixture/`
(build.py, prepare.py, disk.py) is the fixture identity set: `prepare.py` writes each file's sha256 into the build
record and `fixture_verify.py` compares them with HEAD's blobs (FIXTURE_PROVENANCE); a change would make the prebuilt
million-event fixture fail its verification (owner decision of 2026-11-28: prebuilt, digest-bound).

What run 1 delivered (per item: the worktree's `.hoh-dev/self-tests/m4-low15/items.md`):
- **FLAKE-15 and S4FIX1-NOTE-3, fixed:** the cleanup test read the scope's members once right after the cleanup's
  proof; it now reads them until the test's existing 8 s bound (no new tolerance). Basis: a 300-run probe of the same
  scene (150 at load 2.3-4.3, 150 with the member pinned to a saturated CPU at nice 19, load 4.3-6.6): cleanup
  0.50-0.56 s; at the proof members were gone 588 times and zombies 12 times, never running or X; the lag to no live
  member at most 0.212 ms. A failure now reports each member's state. Tests: the cleanup test plus
  `Outliving.test_flake15_a_process_whose_exit_lags_the_proof_is_waited_for_within_the_bound` and
  `..._a_process_that_outlives_the_bound_is_reported_with_its_state_at_the_bound`.
- **M4T03F1-107, fixed (tests):** the lock, header and migration-name checks run against the production
  `fixture/build.py` and `prepare.py`, not only the spike copies (`ProductionLocks`, `ProductionNames`); mutants
  107-M1..M6 killed.
- **M4T03F1-108, partly:** a bundle guard finds every m4-sqlite call in `prepare.py` that opens the fixture root's
  store and requires `--immutable` alone; its corpus tells `--readonly`, `integrity` and no mode apart; mutants
  108-M7, M8 killed. The in-file comment or a runtime re-check needs the identity file (below).
- **M4T03F1-103, -104, -105, -106 and 108's in-file part: needs a decision** (identity files; each still applies:
  `Children.stop()` blocks no signal and the `Interrupted` branch has no `stop_all()`; `DISK_PARENT = REPO.parent`
  differs from ADR-042 decision 3's project disk parent in a worktree; `call_of` scans linearly; `files` is shadowed).

## Review (Grok, round 1): PASS

The two files are outside the identity set. The reviewer confirmed the binding and that each deferred item still
applies, that the production modules are really imported (not copies: 107's mutants fail only when wired to them),
and that 108's corpus is not vacuous.
- LOW15-R-100 (low): the poll waits for any non-zombie member until the 8 s bound, so a member still running or
  sleeping at the proof that exits within the bound now passes (a `sleep 1` member, state R, passed after 1.003 s).
  ADR-042's cleanup proof is the registered pidfds ended and the cgroup at populated=0 or removed; the test still
  asserts `r['ok']` and the scope result at once, and its `sleep 600` member cannot exit by itself within 8 s, so a
  member that was not killed, or a cgroup still populated, still fails. Stricter form: at the first read after the
  proof allow only gone, Z or X. -> M4 low backlog.
- LOW15-R-101 (low): seven other single-read `alive()` sites after a cleanup or lock-release proof (base lines 515, 539,
  685, 738, 784, 866, 1071) share FLAKE-15's mechanism; no failure recorded. -> backlog (apply the stricter first read
  if one recurs).
- LOW15-R-102 (low): the 108 guard reads list literals of string constants only; a variable command word, a
  concatenated `--readonly`, a tuple argv, `append` or a starred `--readonly` beside the valid readback escape it.
  Today's one call is a literal list with `--immutable`. -> backlog.
- LOW15-R-103 (low): M4T03F1-103..106 and 108's in-file part stand; fix them with the next fixture preparation.

## Lead decisions

- The identity-bound items are not changed for lows: re-preparing the digest-bound fixture for them is out of
  proportion and the owner chose the prebuilt fixture. They stay recorded limits (M4 low backlog), fixed when the
  fixture is next prepared.
- LOW15-R-100: accepted as a low. The cleanup's contract (pidfds ended, cgroup empty or removed) is still asserted at
  once; the poll only absorbs the reap lag of the members' /proc entries. The stricter first read goes to the backlog
  with R-101.
- One reviewer, one round: PASS with lows only; no fix round.

## Verification (self-test, not acceptance; no live agent started)

- Developer (lane 2): red cells failed for the stated reasons (single read saw `R` 0.3 s before exit; no wait; the
  guard found nothing); green 4/4; mutants 8/8 killed after, survived before; `test_m4_r0_spike.py` whole 26 OK;
  `test_m4measure.py` whole 557 OK (462 s); static 0 x2; bundle 1708 OK (3 skipped) on the final head.
- Reviewer (one lane session, evidence `.hoh-dev/m4-low15/review-grok-evidence/`): `test_m4_r0_spike.py` 26 OK;
  `test_m4measure.py` 557 run, 0 assertion failures, 4 errors from the export's shallow clone missing a pinned
  `Cargo.lock` blob (before any build; not this diff); the developer's mutants and its own.
- pre-pr on the record commit: see the PR.

## Commits (cite by subject)

- M4: low15 red: FLAKE-15 a process whose exit lags the cleanup's proof is read once, not waited for within the bound (REQ-064)
- M4: low15 red: M4T03F1-108 the guard sees no m4-sqlite call opening the fixture root's store other than immutable (REQ-064)
- M4: low15 M4T03F1-107: the lock, header and migration-name checks also run against fixture/build.py and prepare.py, the production copies (REQ-064)
- M4: low15 FLAKE-15: the members are read until the cleanup test's own 8 s bound, not once at the proof (S4FIX1-NOTE-3) (REQ-064)
- M4: low15 M4T03F1-108: a guard finds every m4-sqlite call that opens the fixture root's store in prepare.py and requires --immutable alone (REQ-064)
- M4: low15 review record (REQ-064)

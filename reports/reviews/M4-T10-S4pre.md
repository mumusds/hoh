# Review record: M4-T10 S4-pre (the scale probe's two entry conditions)

## What

M4-T10 (REQ-064 AC-064-01, the scale probe of the million-event acceptance). The lead split S4's two entry conditions
off S4 so they land early (ruling 'S4 ENTRY CONDITIONS' in `.hoh-dev/m4t10/lead-notes.md`); S4 itself, which wires the
clauses into the verdict under ruling Q11, is not this package. Python only (`scripts/product/m4measure/`), fixtures and
the scale section of `docs/m4-fixture-verification.md`. Still record-only under Q11: no phase status, exit code,
release obligation, gate or threshold changes; `derive.py` is untouched (`REQUIRED['TEST-064-01']['release']` stays
`None`).

- S4-E1: clause (4) explain exempts only the exact detail line `SCAN CONSTANT ROW`. That is SQLite's line for a SELECT
  with no table (here the `EXISTS` wrapper of `RunExists`). The source is the bundled SQLite 3.54.1 that this
  repository builds (libsqlite3-sys 0.39.1), where `sqlite3WhereBegin` emits it with `nTabList==0` and no multi-row
  VALUES. Every other `SCAN ` line, a missing registered SEARCH, a wrong index and TEMP B-TREE still FAIL.
- S4-E2: clause (2) backfill is judged right after the backfill phase record `m4/phases/backfill.json` is published.
  The result goes into a new bound record `m4/scale/backfill-clause.json`, which binds the sha256 of every source read:
  the run marker, the phase record, the scale record, the fixture record and its manifest, and the two clone records.
  No record is rewritten, an existing clause record is never overwritten, and a write failure is a warning only.

Developer: Codex gpt-6.3-astra (S4-pre and fix 1). Commits:
- 'M4-T10: S4-pre red: replay S1 query plans and backfill phase publication (S4-E1, S4-E2) (REQ-064)'
- 'M4-T10: S4-pre: distinguish constant rows and judge backfill after phase publication (REQ-064)'
- 'M4-T10: S4-pre fix1 red: cover every backfill publication and the run marker (T10S4P-R-100, R-101) (REQ-064)'
- 'M4-T10: S4-pre fix1: judge every backfill phase publication and bind both timeout observations (REQ-064)'

## Round 1 (one reviewer: Python judging, no file deletion, process lifetime or concurrency change)

| Reviewer, ids | Verdict |
|---|---|
| Grok, T10S4P-R-100..199 | PASS. Medium R-100 and low R-101, both in the diff. |

What the review verified:
- **E1.** The exemption is whole-line equality, confirmed against `sqlite3.c`: the literal occurs once, at line 176670.
  A table literally named `CONSTANT ROW` with no suffix would produce the same detail; neither the register nor the
  plans contain one. This is the adopted rule, not a defect.
- **The explain fixture.** It equals both S1 originals: 93,386 bytes, same sha256.
- **E2.** It runs through the production sequence (backfill `release_phase`, then `scale_probe.finish`, then
  `phases.run_phase`, then the judging point).
- **S1 replays.** Reproduced on copies: `s1-final2` PASS at 310.042 s; `s1-final` FAIL `BACKFILL_CLONE_FAILURES`.
- **Mutants.** All 10 killed (the developer's 6 and the reviewer's 4).
- **Out-of-scope FLAKY cases.** S4PRE-01 and S4PRE-02 each passed 5 of 5 runs in the lane and are not reached by this
  diff.
- **Whole bundle on the export.** 5 errors, all git commands run on a git-archive export that has no `.git`; known.

Findings:
- **T10S4P-R-100 (medium).** `finish_backfill` ran only after the command-returned phase write. The timeout, residue,
  refused, unregistered, skipped and not-executed paths published `m4/phases/backfill.json` without the judgement.
- **T10S4P-R-101 (low).** The required source set of the binding test lacked `.m4-run.json`.

## Fix 1 (Codex, the author; a lead check, no new round: docs/19 for a medium after a passing round)

Lead ruling: one function publishes a phase record and, for the backfill phase, judges right after every write. A
structural test makes sure no write point bypasses it.

- **R-100.** `phases._publish_phase` holds the only phase-record write and the only `finish_backfill` call, and every
  former write point goes through it (10 paths).
  - The timeout path publishes twice, as before: first at once with the elapsed time, then again with the stop details.
    Both observations are judged. The first is kept as an exclusively created snapshot
    `m4/scale/backfill-timeout-phase.json` with its own clause record `backfill-timeout-clause.json`; the final record
    is bound by `backfill-clause.json`. Neither overwrites anything.
  - Red tests on the pre-fix head cover the timeout path (clause FAIL `BACKFILL_ELAPSED` at 601 s > 600 s), the residue
    path (the clause is judged on its own facts while the phase stays FAIL), a refused path and `not_executed` (both
    NOT_RUN `SOURCE_MISSING`, never PASS), plus a structural one-publisher test.
  - The mutants 'no-timeout', 'no-residue' and 'direct-write' are each killed by name.
- **R-101.** `.m4-run.json` is now in the required set. The test passed on the unmutated pre-fix code, which already
  bound the marker; its red is the 'no-marker' mutant, killed.

Lead check (2026-12-13):
- The diff is 4 files: `phases.py`, `scale_probe.py`, the test file and the doc section.
- The phase record's own write stays outside the warning-only handler, so a failed phase write still propagates.
- Exit codes and phase statuses are unchanged on every path.
- The unused `write_json` import was removed.
- The snapshot is created with `open('xb')`.

## Checks

Developer self-tests (`.hoh-dev/self-tests/m4t10/s4pre/` and `fix1/` of the worktree):
- **S4-pre.** 20 focused tests and 6 mutants killed. Static rc 0. Bundle rc 0 (1871 tests).
- **Fix 1.** Red cells as stated; `test_m4measure_scale.py` 22 of 22; 10 component edge checks; 4 of 4 mutants killed.
  Static rc 0. Bundle rc 0 (1876 tests).

Evidence:
- Review: `.hoh-dev/m4t10/s4pre-review1-grok-evidence/`.
- Rebase: the branch was rebased by the lead onto main "M4-T05: S5b-P review record (REQ-012, REQ-064)" before the
  review, with 2 of 2 commits identical.
- Record commit: bundle and pre-pr, see the PR.

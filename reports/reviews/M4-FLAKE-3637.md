# Review record: FLAKE-36..39 (a refused start, a second watchdog episode, a torn JSONL line, a consumed status)

## Lead summary

Why: four flakes, three from CI and one from a pre-pr run. All four are test assumptions, not product defects: Pi's
triage, and both round-1 reviewers confirmed the root causes.
- **FLAKE-36** (REQ-035, CI): `a_developers_completed_result_is_frozen_accepted_and_settled_in_one_commit` read the
  reviewer's handoff as PENDING once its verifier attempt had left STARTING. Under load a refused start (run dir,
  GIT_LIMIT 5 s) fails that attempt as transient, and the retry delivers the handoff in its own RUNNING commit.
  RUNNING with a PENDING handoff is unreachable (`deliver_handoff` runs in `running()`'s transaction). Fix, tests only:
  wait by the handoff message; every verifier attempt has `{a}/RUNNING` iff `{a}/handoff`, no foreign event between
  (R-100, R-103), read in one SQL snapshot (R-400). The regression test
  `a_verifier_attempts_legitimate_start_commit_is_observed_in_one_snapshot` lands a real commit between the reads
  through a one-shot hook in `common::world::query` (R-500, R-600, DC-FLK3639-ENTRY) installed with a guard (R-700).
- **FLAKE-37** (REQ-042, CI): `a_silent_turn_is_inactive_once_only_with_no_tool_running_and_its_output_clears_it` saw
  a second watchdog episode. That is specified: after a clear, a quiet past the bound with no tool opens a new episode
  (ADR-022 d19 items 5-6), and a slow test wrote `watch-end` late. Fix: the WATCH stand-in (`common/world.rs`) keeps a
  second tool running from its clearing frame until `watch-end`, so "once only" holds by construction.
- **FLAKE-38** (REQ-027, CI run 48609699980, "EOF while parsing a string" at column 7979):
  `a_codex_replaced_during_its_turn_is_recorded_and_settles`. The fake writes each line with one write(2) and the
  kernel publishes it page by page, so a poll found `turn/start` cut at 8192 (213 + 7979). Fix: `received()` and
  `World::log` read only LF-terminated lines. R-200 then made every polled reader of an appended file read bytes first
  (cut at the last LF, then strict UTF-8 and JSON): `World::log`, `s4::parked`, `received()` and the m4_setup driver's
  `fixture_rows` (REQ-021, REQ-014, REQ-027). R-401 did the same for `steer_live`'s raw-chunk reader.
- **FLAKE-39** (REQ-043, REQ-042; fix 1 REQ-041; pre-pr run 1 of 2026-12-10): hoh-core
  `spawn::tests::a_registration_goes_when_nobody_will_wait` found no zombie after 10 s: the kill path's closing
  `try_wait` can consume the killed child's status. Fix: the premise restated (gone, or a zombie the next pass reaps);
  then DC-FLAKE39-INJECT: a `cfg(test)` seam `CHILD_OUTLIVES` keeps a start's child alive at the closing wait by
  construction for this test, its sibling and row 9 (`:261`); row 6 (`:130`) waits up to 5 s for `reaped(leader)`.

Product: no release behaviour change. `spawn.rs`'s new logic is `cfg(test)` only (the non-test build has the constants
`kill_now = true`, `exited_unconsumed = false`); the release machine code of `<Direct as Spawner>::helper` is identical
(389 instructions; round 2 A redid it with relocations). Branch: 9 files, +1229/-93. Pi developed all eight runs; Claude
and Codex reviewed, neither of them the author.

| Step | Who, ids (FLK3639-) | Diff (pre-merge branch hashes, commits) | Verdict |
|---|---|---|---|
| Runs 1, 2 | Pi: FLAKE-37, -36; FLAKE-38, -39 | fe0547b3d..29754cda5 (8) | delivered, red first |
| Round 1 A | Claude, R-100..199 (FLAKE-39, -36) | fe0547b3d..29754cda5 | FAIL: high R-100; med 101/102; low 103/104 |
| Round 1 B | Codex, R-200..299 (FLAKE-38, -37) | fe0547b3d..29754cda5 | FAIL: high R-200 |
| Fix 1 | Pi run 3 (step A), run 4 (step B: the DC) | 29754cda5..a59f0cdd8 (5) | DC and DEV-1..3 lead-checked |
| Round 2 A | Claude, R-300..399 (seam, DC, DEV-1..3) | 29754cda5..a59f0cdd8 | PASS; lows R-300..R-302 |
| Round 2 B | Codex, R-400..499 (readers, FLAKE-36 test) | 29754cda5..a59f0cdd8 | FAIL: high R-400; med R-401 |
| Fix 2 | Pi run 5 (red), lead (green, bytes unchanged) | a59f0cdd8..208040c7c (2) | green lead-checked |
| Round 3 B | Codex, R-500..599 | a59f0cdd8..208040c7c | FAIL: high R-500 |
| Fix 3 | Pi run 6 | 208040c7c..478774cf9 (1) | delivered |
| Round 4 (cap) | Codex, R-600..699 | 208040c7c..478774cf9 | FAIL: high R-600 -> escalation |
| Fix 4 | Pi run 7 (DC-FLK3639-ENTRY E1-E5) | 478774cf9..104fcfefa (1) | decided by the final round |
| Final round | Codex, fresh session, R-700..799 | 478774cf9..104fcfefa | PASS; med R-700 |
| Fix 5 | Pi run 8; lead check, no round (cap) | after 104fcfefa (2) | ACCEPTED |

## Lead decisions (`.hoh-dev/flake3637/lead-decisions.md`)

- **Run 1** accepted with a note: its commits were assembled from trees checked in clones, each tree passing static
  and the bundle before its commit. Run 2 was told to run its checks in the worktree.
- **Round 1:** two complementary reviewers (docs/19): FLAKE-39 is process lifetime, FLAKE-38 concurrent readers.
- **R-200 (high):** fixed red-first with multibyte-boundary tests for `World::log` and `parked()`. Every reader of an
  appended file was audited (run 3's `reader-audit.md`: 19 rows kept unchanged, each with its reason).
- **R-100 (high):** fixed by the every-attempt iff assertion; R-103 (low, wording) fixed too; R-104 deferred.
- **R-101, R-102 (medium):** the third occurrence of this class, so a design correction came first. Pi drafted
  DC-FLAKE39-INJECT in run 3; the lead (Claude) ACCEPTED it on conditions: C1, row 6's M39-1..6 matrix measured before
  and after; C2, the seam `cfg(test)` only; C3, red first (M39-6 hangs into the 60 s bound; probe P1 no longer fails
  the sibling); C4, rows 4 and 24 to the FLAKE watchlist; and a seam start for row 9.
- **Run 4 deviations ACCEPTED:** DEV-1, the seam also guards the closing `try_wait` (every new line is `cfg(test)`,
  so the release condition is the old one); DEV-2, the seam's child is `sh -c 'read x'` on a test-held socket, not
  `sleep 30`; DEV-3, row 9 is an outer test plus an ignored inner test, run in a child. Every M39 mutant is caught;
  M39-5 now only by rows 6 and 9. C1-C4 are met.
- **R-400 (high):** one read snapshot returns the attempt list, both counts and the interval check. Every assertion
  is kept; the red is the reviewer's probe. **R-401 (medium, outside the fix diff):** fixed in the same round as
  R-200's class. Note: the reviewer proposed deferring R-401; the lead log rules it fixed; round 3 confirms the fix.
- **Run 5 (Pi):** killed by the 17400 s task timeout while waiting for the bundle lane, with its red committed. The
  lead checked the green diff, ran the bundle on its exact bytes and committed it unchanged ("M4: FLAKE-36 fix2: …").
- **R-500 (high):** the green had changed the red test's schedule, which the lead's check missed. Lesson: a lead
  check of a green diff compares the red test's bytes between the red and green commits. Fix 3 calls a hook right
  after the reader's first observation; the red test's bytes stay the same from the red-proof cell to the commit.
- **R-600 (high) at round 4, the cap:** the same class as R-500 (the point that controls the interleaving lived in
  the code under test). The lead wrote the root-cause design correction DC-FLK3639-ENTRY:
  - E1: one one-shot, project-keyed hook in `common::world::query`, removed and then called after a statement
    succeeds, its error propagated; with no hook, `query` is unchanged (a named unit test pins this);
  - E2: the regression test calls the one reader entry, `assert_verifier_attempts_one_snapshot`; `_with_hook` goes;
  - E3: the hook body, the schedule, the assertions and the product stay as they are;
  - E4: red proofs in one slot session: (a) the reviewer's `original-round3-plain.diff`, (b)
    `old-split-late-hook.diff`, (c) the hook before the statement, (d) the hook never called; (e) the head green;
  - E5: stop and report if the hook needs more than E1, or if (a) or (b) is green.

  The final round is one fresh-session reviewer, neither Pi nor Claude (the DC is lead-written), confined to R-600
  and the fix diff. A remaining critical/high would be an owner blocker.
- **Final round PASS:** no critical/high, so the escalation ends with no owner blocker. R-600 is RESOLVED: four
  historical or rebuilt split readers are RED 3/3 for the reader result. The round-4 reviewer had kept R-500 OPEN and
  recorded its new evidence as R-600; the final report does not name R-500 separately.
- **R-700 (medium):** a pending hook outlived an owner that returned early or panicked. Rule: `after_next_query`
  returns a `#[must_use]` guard whose drop removes this registration (by id) if it is still pending. Red first with
  the reviewer's probes; then a lead check and no further round (round cap).
- **Fix 5 ACCEPTED** by the lead's check: the four red tests and their helper are byte-identical between the red and
  green commits, the green is the rule exactly, and the two existing call sites only bind the guard.

## Deferred items

- **FLK3639-R-104** (low): `first_qa_prompt` (`product.rs:1486`) shares FLAKE-36's trigger but fails with an accurate
  message; M4 low backlog.
- **Entered in the M4 low backlog** (`.hoh-dev/m4-low-backlog-lead.md`):
  - R-300 (low): DEV-1's exited-unconsumed branch is reached only by the uncommitted probe P1.
  - R-301 (low, pre-existing): no test checks that the pidfd-failure path reaps the leader within END_WAIT.
  - R-302 (low, evidence practice): compare machine code with `objdump -dr`, and fail on an empty listing.
  - C4, the FLAKE watchlist: rows 4 (`spawn/tests.rs:95`, END_WAIT) and 24 (`:1078`, 2 x REAPER_WAIT) are
    performance bounds.
- **Coverage limits** the final round recorded (not findings): an interval-only split reader that keeps the atomic
  counts survives, outside E4(a)/(b), and the static check shows the reader is one SQL statement; the E1 unit test
  does not kill a global-key hook, an independent two-project probe does (fix 5 then added
  `flk3639_r700_hook_project_isolation`; no source runs it against that mutant).
- **Carry-overs entered by the lead while writing this record** (M4 low backlog): FLAKE-45 (medium, watch): run 2's
  OUT-OF-SCOPE-1, `test_011_05_db_full_drops_body_…` failed once in a whole product run under load (its DB_FULL hook
  picks the N-th Public job; inject by frame content instead); RUN3-LEFT-1 (low): `world::appended_records`' doc comment
  claims every reader goes through it (the fake Commander's Python `written()` does not).

## Evidence (self-test, not acceptance)

- **Developer:** the worktree's `.hoh-dev/self-tests/flake3637/` (run 1 at its root with `INDEX.md`, then
  `run2/` .. `run8/`); the lead's finish of run 5 is `.hoh-dev/flake3637/run5-lead/run.txt`.
- **Results:** each FLAKE test 20/20 at delivery. `--test product` whole: 103/0/1 (run 1), 107/0/1 (fixes 2 and 3),
  108/0/1 (fix 4), 113/0/1 (fix 5). Run 4: hoh-core lib 1578/0/16, `spawn::` 20/0/7. Static exit 0 on each delivered
  head; developer and lead bundles exit 0 (1526 tests, 3 skipped, where counted from the R-200 fix on). Gaps: run 2
  bundled only its committed head; run 3's committed-head bundle was NOT_RUN (the same tree passed pre-commit).
- **Reports** in `.hoh-dev/flake3637/`: `pi-final.txt`, `pi-run{2,3,4,6}-final.txt`, `run{7,8}-pi-final.txt`
  (`pi-run5-final.txt` has no report); reviews `review-a-claude-`, `review-b-codex-`, `review2-a-claude-`,
  `review2-b-codex-`, `review3-b-codex-`, `review4-codex-` and `review5-codex-final.txt`, each with `*-evidence/`;
  DCs `dc-flk3639-entry.md` and the worktree's `.hoh-dev/self-tests/flake3637/run3/dc-flake39-inject.md`.

## Commits (19, cited by subject prefix; the rebase merge rewrites hashes)

Runs 1-2: "M4: FLAKE-37 red" / "fix", "M4: FLAKE-36 red" / "fix", "M4: FLAKE-38 red" / "fix", "M4: FLAKE-39 red" /
"fix". Run 3: "M4: FLAKE-36..39 R-200 red" / "R-200 fix", "M4: FLAKE-36 R-100/R-103 fix". Run 4: "M4: FLAKE-39 fix1
red" / "fix1". Fix 2: "M4: FLAKE-36 fix2 red" (Pi) / "fix2" (the lead, Pi's bytes). Then "M4: FLAKE-36 fix3" (run 6),
"M4: FLAKE-36 fix4" (run 7), "M4: FLAKE-36 fix5 red" / "fix5" (run 8).

## Pre-PR

The branch stays on main fe0547b3d (a local `git merge-tree` against current main is clean). The lead runs the
bundle and then `bash scripts/dev/pre-pr.sh` on this record commit before the PR; the result is in the PR.

Self-test, not acceptance; no live agent was started.

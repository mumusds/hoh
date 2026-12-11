# Review record: M4 low package 11 (the public-stream live check's driver, judge and adapter-live interrupt path)

## Low package 11 (lead summary)

Scope: packages P-A4a and P-A4b of the M4 low inventory. These are 15 lows from M4-T11 S2-c (S2C) and S2-c3 (S2C3)
in the public-stream live check (`crates/hoh-app/tests/public_streams_live/**`, `scripts/product/adapter-live.sh`,
`scripts/product/adapter_live.py`), REQ-014 and REQ-053.

| Role | Agent | Sessions or ids |
|---|---|---|
| Developer | Claude | the package |
| Fixer | Codex | fix rounds 1, 1b, 1c, 1d |
| Reviewers, round 1 | Pi (A), Grok (B) | LOW11-R-100..299 |
| Reviewers, round 2 | Pi (A), Grok (B) | LOW11-R-300..499 |

Two complementary reviewers ran each round because the change touches process lifetime (adapter-live.sh's signal
traps and its background scenario). No reviewer reviewed its own work.

### What was delivered

The developer's item table is `.hoh-dev/self-tests/m4-low11/items.md` in the branch worktree.

**Fixed red-first:**
- S2C-R-206(a): the developer's result file needs its two markers, in order.
- S2C-R-305: a driver stopped before its host started keeps K0 under its own name.
- S2C-R-504: attempts are read by their number, not by their ids' string order.
- S2C3-R-104: `public_text` reads segments through `objects::read_regular` and checks every body against its digest,
  including the inline and the empty one.
- S2C-R-403: a cancel turn that ends before its tool still cancels its run and asserts `run_terminal`.
- S2C-R-106: an interrupted adapter-live.sh keeps and names the E-live TMPDIR.
- S2C-R-107: `post` ends a results file's unterminated last line before writing its own rows.

**Refactor with test pins:**
- S2C-R-401 is two commits. The IO loops hand their reads to pure helpers, so every verdict stays the same. Round 1 B
  checked this: 142 pre-refactor tests pass on the old driver, and 4 mutants at moved points are killed. The helpers
  are pinned at the surviving mutant sites.

**Test gaps filled:**
- S2C-R-402: R-300's own-family latch; `cancel_accepted` is None on a controlled cancel.
- S2C-R-502: the first deciding attempt among two BLOCKED ones.
- S2C-R-505: R-451's edge cases.
- S2C3-R-103: the cancel E2E accepts the closure's failure only for the scripted agent's own reasons, on a sampled
  turn.

**No behaviour change:**
- S2C-R-108: dead code removed.

**Deferred with rulings (M4 low backlog):**
- S2C-R-104: option 1, a three-state observe; it changes an asserted E2E verdict path.
- S2C-R-503: DC-S2C-R503; the verdict follows the recorded terminal cause.
- The rest of S2C-R-502: information only.

| Round | Reviewers, ids | Diff | Verdict |
|---|---|---|---|
| 1 | A Pi, LOW11-R-100..199 (process lifetime, signals); B Grok, LOW11-R-200..299 (verdict, judge) | 2e568891..397a043d | PASS; mediums R-100, R-103, R-200; lows R-101, R-102, R-104..R-107 |
| fix 1, 1b, 1c, 1d | Codex | 397a043d..2e38e766 | delivered by fix1d |
| 2 | A Pi, LOW11-R-300..399 (signals, drain, lock, exit codes); B Grok, LOW11-R-400..499 (tests, R-200, docs, mutant evidence) | 397a043d..2e38e766 | PASS; lows R-300..R-302, R-400..R-403 |

## Lead decisions (`.hoh-dev/m4-low11/lead-decisions.md`)

### Round 1

Round 1 passes: no finding is critical or high.

**LOW11-R-100 (medium):** an interrupted adapter-live.sh left its background scenario running unsignalled and released
the snapshot lock at exit.

**LOW11-R-103 (medium):** `wait "$!" || true` was pinned by no test.

R-100 and R-103 are the same class as S2C-R-106 (the interrupt path), found again after its fix. Per docs/19 the lead
therefore wrote a design correction first: DC-LIVE-INTR (`.hoh-dev/m4-low11/dc-live-intr.md`). It sets invariants
I1-I6 and the drain mechanism. The fixer verified the mechanism by probes before implementing.
- Revision 1: the recommended M2 failed I2 once (a KILLed member not yet reaped).
- The fixer's alternative was a group drain. It met I1-I6 in 24 of 24 runs, but had no bound.
- The lead's revision 1 is a bounded M2': drain after `wait`, up to 1.4 s from the handler's start; a leftover is named
  on stderr past it.
- M5: the normal path drains too, and a scenario that leaves processes in its group fails.

R-101, R-102 and R-106 were fixed under the same design correction.

**LOW11-R-200 (medium):** `scripted_closure` accepted every `exe_unclassified ... (K4b)` line. It is now accepted only
on the runner Python prefix. Red first, with the reviewer's crafted input.

**R-104, R-105 and R-107 (low):** M4 low backlog.

### Fix rounds

**Fix 1:** stopped by the design correction's own stop condition (the probe result above).

**Fix 1b:** INCOMPLETE. The measurement gate held the machine 13:03-16:33 UTC.

**Fix 1c:** BLOCKED. The session wrapped the bundle in a TMPDIR of its own, which made the fixture's socket path 125
bytes long. Ruling: the "mktemp under /home/ai/dev" rule covers only the developer's own directories; the bundle runs
with the environment it inherits.

**Fix 1d:** COMPLETED.
- The green is byte-identical to the prepared diff.
- Bundles: red 2 failed with 31 expected failures; every later commit and the head passed (1560 OK).
- `public_streams_live`: 150 passed, 1 ignored. `test_live_adapter`: 102 OK.
- The no-drain, no-deadline, no-interrupt and no-wait mutants are killed.

### Round 2

Round 2 passes: both halves passed, with lows only.

**Half A (Pi)** reproduced:
- every DC-LIVE-INTR revision 1 invariant: 128+n per signal; traps installed before the TMPDIR and before any scenario;
  re-entry ignored during the drain; the bound measured from the handler; fd 9 held until the drain ends;
- M5;
- the four mutant kills, plus two mutants of its own.

**Half B (Grok)** confirmed:
- R-200: the red commit's predicate fails with rc 101, and the head passes;
- the docs and the mutant evidence.

**Lows (M4 low backlog):**
- R-300: the I2 test does not pin where the bound is measured from.
- R-301: docs/22 omits the setsid limit.
- R-302: a stale `ending` string after an M5 drain.
- R-400: ADR-045 decision 6 puts adapter-live's drain sentence in the t014-05 fixture paragraph.
- R-401: `scripted_closure` takes `.`/`..` paths under the runner prefix.
- R-402: no negative test where the prefix appears mid-path.
- R-403: no M5 scenario whose group is still present after the deadline.

## Verification (self-test, not acceptance; no live agent started)

- Developer: slot 45 of 45 as expected; `public_streams_live` whole, 142 -> 149; bundle 1528 OK; static 0 on both
  heads.
- Fixer: the numbers above. The candidate was frozen; `run_check static` 0.
- Reviewers: round 1 A ran 22 slot cells and 9 probes. Round 2 A and B re-ran the red cells and mutants (evidence in
  `.hoh-dev/m4-low11/review*-evidence/`).

- Rebase: the 26 commits rebased onto main 68a686c2 (36 commits newer, after T11 S2-e's base and DC-CR046-TYPED S5) without conflict; range-diff all "=" (`.hoh-dev/m4-low11/final/range-diff.txt`). pre-pr on the record commit: see the PR.

## Commits (cite by subject; the rebase merge rewrites hashes)

- M4: low11 S2C-R-108: drop the dead COMPAT constant; LOOP bounds the compat suites (REQ-014)
- M4: low11 red: S2C-R-206(a): the developer's result file with its two markers reversed passes (REQ-014)
- M4: low11 S2C-R-206(a): the developer's result file needs its two markers in their order (REQ-014)
- M4: low11 red: S2C-R-305: a driver error before Host::start keeps K0 as 'host.shutdown returned false' (REQ-014)
- M4: low11 S2C-R-305: a driver stopped before its host started keeps K0 under its own name (REQ-014)
- M4: low11 S2C-R-402: pin R-300's own-family latch with a refusal and a foreign auth frame, and cancel_accepted None on a controlled cancel (REQ-014)
- M4: low11 S2C-R-502: pin worst()'s first deciding attempt among two BLOCKED ones with different causes (REQ-014)
- M4: low11 red: S2C-R-504: a task's attempt-10 is read before its attempt-2 (the ids' string order) (REQ-014)
- M4: low11 S2C-R-504: read each task's attempts by their number (REQ-014)
- M4: low11 S2C-R-505: R-451's edges: Pi fullOutputError null, a non-string aggregatedOutput and exec's absent or null aggregated_output (REQ-014)
- M4: low11 red: S2C3-R-104: public_text accepts an inline text against another digest and waits on a FIFO segment (REQ-014)
- M4: low11 S2C3-R-104: public_text reads segments through objects::read_regular and checks every body against its digest, the inline and the empty one too (REQ-014)
- M4: low11 S2C3-R-103: the cancel E2E accepts the closure's failure only for a scripted agent's own reasons, on a sampled turn (REQ-014)
- M4: low11 red: S2C-R-403: a cancel turn that ends before its tool leaves its run uncancelled and unasserted (REQ-014)
- M4: low11 S2C-R-403: a cancel turn that ends before its tool still cancels its run and asserts run_terminal (REQ-014)
- M4: low11 red: S2C-R-106: an interrupted adapter-live.sh removes the E-live TMPDIR a scenario still writes in (REQ-053)
- M4: low11 S2C-R-106: an interrupted adapter-live.sh keeps and names the E-live TMPDIR; a normal exit still removes it (REQ-053)
- M4: low11 red: S2C-R-107: post glues its first row onto a results file whose last line has no newline (REQ-053)
- M4: low11 S2C-R-107: post ends a results file's unterminated last line before its own rows (REQ-053)
- M4: low11 S2C-R-401 (1/2): the IO loops hand their reads to pure helpers: login_probe, role_binding, refused_before_wait, take_fault, cleanup_round, check_verdicts (REQ-014)
- M4: low11 S2C-R-401 (2/2): pin the pure helpers at the surviving mutant sites A3-M06, A3-M11, A3-M02, RA-M9, A3-M04, N2, A3-M10, A3-M05 (REQ-014)
- M4: low11 S2C-R-106: the interrupted-run test starts the script with the signals it traps at their defaults (REQ-053)
- M4: low11 fix1 red: pin interrupt groups and scripted closure (LOW11-R-100, R-101, R-102, R-103, R-200) (REQ-053, REQ-014)
- M4: low11 fix1 red 2: pin delayed reaping, drain deadline and normal leftovers (LOW11-R-100, R-101) (REQ-053, REQ-014)
- M4: low11 fix1 restrict scripted K4b to the runner Python prefix (LOW11-R-200) (REQ-014)
- M4: low11 fix1 drain scenario groups before releasing the snapshot lock (DC-LIVE-INTR; LOW11-R-100, R-101, R-102, R-103, R-106) (REQ-053, REQ-014)

# Review record: M4 low package 24 (m4measure cgroup reads and forced cleanup)

## Lead summary

Package 24 of the M4 low backlog (REQ-064 measurement reliability). Items fixed: FLAKE-64 (`cgroup_signal` skipped
every `cgroup.procs` open error and did not catch the read, so an ENODEV between open and read crashed `--reap`
through `reap_pass`), T10S2B-R-613 (`private.py` `subtree_pids` read any `cgroup.procs` OSError as an empty member
list), LOW23-R-200 (the live FLAKE-58 test now reads `/proc` through a `proc_stat` seam) and LOW23-R-201
(`_wait_proc_gone_or_zombie` no longer swallows `PermissionError`). ENOENT/ENODEV means removed; any other OSError is
raised or recorded. The rounds widened it to the forced cleanup's error handling and process identity reads.
Slice: `scripts/product/m4measure/{lifecycle,prepare_wrap,proc,private,setup,envelope,scopes,guardian,wrapper}.py`,
`tests/bundle/{test_m4measure_low24 (new),test_m4measure,test_tools}.py`. No Rust.

Branch `task/M4-low24` from main "M4-T05: toolstream A: FLAKE-59 fix review record (REQ-011)", rebased by the lead
after round 1 (R-108) onto main "M4: low23 review record (REQ-064)"; `test_tools.py` takes low 24's versions.
Before this record the lead rebased it again onto main "M4-T11: S2-b4 review record (REQ-014, REQ-006, REQ-011,
REQ-027)" (range-diff 16/16 '=').

| Round | Reviewer, ids | Diff | Verdict |
|---|---|---|---|
| 1 | Claude half A, LOW24-R-100..149; Pi half B, R-150..199 | package | PASS: mediums R-100..102, R-150 |
| 2 | Claude half A, R-200..249; Codex half B, R-250..299 | fix 1, rebase | FAIL: high R-250, R-251 |
| 3 | Claude half A, R-300..349; Codex half B, R-350..399 | fix 2 | FAIL: high R-300 = R-350 |
| 4 (cap) | Codex half A, R-400..449; Pi half B, R-450..499 | fix 3 | FAIL: high R-400, R-401, R-402 |
| 5 (final) | Codex half A, R-500..549; Pi half B, R-550..599 | fix 4 | FAIL: critical R-500; high R-501..504 |
| 6 | agy half A, R-600..649; Pi half B, R-650..699 | fixes 5, 5c | PASS: mediums R-600..604 |
| Fix 6 check | lead (Claude) and Pi (review 7), R-700..749 | fix 6 | checked; review 7 PASS: lows R-700, R-701 |

Round cap: round 4 was the cap. Its highs led, under the cap rule, to the root-cause DC-LOW24-CLEANUP-2, fix 4 by a
fresh developer and one final fresh round (5). Round 5's critical/high led to a lead ruling (owner 2026-11-23:
execute, report after): root-cause DC-LOW24-CLEANUP-3, fix 5 and round 6 under a stop rule (a critical/high after
fix 5 parks low 24 unmerged, its findings to the M4 pre-QA batch for M4-T04, and main keeps the cleanup code the
M4-T02 formal measurement used). Round 6 passed; its mediums were fixed in fix 6, lead-checked, no further round.
Because fix 6's author and the lead are both Claude, the lead's check was not independent (owner 2026-12-09: the
reviewer differs from the author), so one non-Claude fix-diff check (Pi, review 7) followed; it is a check of fix 6
only, not a seventh full round.

Authors: the package and fixes 1-3 by Grok; fix 4 by Claude; fix 5 first by Codex (ended on a provider content
filter, no commit), then a fresh Claude session (its red commit keeps Codex's GroupTeardown identity change); fixes
5c and 6 by Claude. No reviewer reviewed its own agent's work: Grok's went to Claude, Pi and Codex; Claude's to
Codex, Pi and agy (fix 6 also to Pi). Codex ran as gpt-6.3-astra, agy as gemini-4-neon-high.

## Package

- Red "M4: low24 red: cgroup.procs read errors and the proc-stat seam (FLAKE-64, T10S2B-R-613, LOW23-R-200, R-201)
  (REQ-064)".
- Fix "M4: low24: a removed cgroup.procs is gone and any other read error is not an empty list (REQ-064)": cleanup
  and `reap_pass` record the raise in `problems`, `subtree_pids` callers wrap it into `SetupError`. Bundle 1894 OK.

## Round 1: PASS

Half A (Claude: assertion strength, error semantics, audit completeness); half B (Pi: process lifetime).
- LOW24-R-100 = R-150 (medium): the callers' catches and `SetupError` wraps that make the new raise safe had no test.
- LOW24-R-101 (medium): the walk-level GONE branches and ENODEV at open had no test (M1e, M3j-M3l survived).
- LOW24-R-102 (medium, pre-existing): an empty ControlGroup made `subtree_pids('')` walk the whole cgroup root.
- Lows: R-103 (`cgroup_state` ENODEV at open), R-104 (any /proc OSError read as ended), R-105 (same in other
  modules), R-106 (seam not asserted), R-107 = R-152 (wrong verdict code; two path forms), R-108 (collision with PR
  #270), R-109 (walk stops at the first error), R-151 (`Wrap.reap` spins under a persistent error), R-153 (dead
  import), R-154 (question: root removed during `fwalk`), R-155 (`pidfd_open` PermissionError counted ended).

Lead rulings (2026-12-14T15:38:53Z): fix R-100 = R-150 (each surviving mutant is the red), R-101, R-102 (refuse
with `IDENTITY_UNREAD`, "holding nothing" only for a unit not loaded/active), R-103, R-104, R-106, R-107, R-153;
R-151 docs only; R-108 rebase after PR #270 merges. Backlog: R-105, R-109, R-154 (answered by a probe), R-155.

## Fix 1

- Red "M4: low24 fix1 red: pins for every catch, empty ControlGroup, cgroup_state ENODEV, proc OSError, path form,
  errno import (LOW24-R-100..107, R-150, R-152, R-153) (REQ-064)".
- Fix "M4: low24 fix1: empty ControlGroup is never walked, ENODEV at open is removed, other proc OSError is recorded
  (REQ-064)": R-100/R-101 tests only (14 mutants killed in all); `PROC_GONE` = ENOENT, ESRCH. Bundle 1948 OK.

## Round 2: FAIL

- Half A (Claude), PASS, lows: R-200 (docs say `--reap` loops), R-201 (the rebase resolution lost main's
  `getsource` assertions), R-202 (fix 1 dropped `SeamPath`), R-203 (non-GONE `cgroup_state` opens untested), R-204
  (/proc error chain unpinned), R-205 (R-102's branches indistinct), R-206 (17 tests run twice).
- Half B (Codex; Pi was busy on C2a), FAIL: R-250 (high, pre-existing): a non-GONE `cgroup.events` error aborts the
  remaining forced cleanup and standalone `--reap`. R-251 (high): the R-104 tests never fail the second /proc read.
  R-252 (medium): `judge` drops the pid. R-253 (medium, = R-203). Lows R-254 (= R-200), R-255 (transient states).

Lead rulings (17:18:44Z, 17:36:04Z): R-201 and R-202 each weaken an existing detection; "never pass by weakening"
applies whatever the severity, so both are restored. Round 2 FAIL; fix 2 (Grok) fixes R-200..R-206 and R-250..R-255
red-first, each red the reviewer's own mutant or probe.

## Fix 2

- Red "M4: low24 fix2 red: per-object cleanup and reap, both proc reads, judge pid, reap docs, transient identity, seam
  and pins (LOW24-R-200..206, R-250..255) (REQ-064)".
- Fix "M4: low24 fix2: a non-GONE cgroup read is recorded per object, judge keeps the pid, standalone reap returns 1,
  transient identity is unconfirmed (REQ-064)". Bundle 1950 OK. Developer residual: `group_teardown`'s
  `cgroup_state` calls still raise a non-GONE error (outside the slice; no ruling recorded).

## Round 3: FAIL

- Half B (Codex): R-350 (high): `cgroup_kill`'s directory open raises a persistent EACCES from cleanup's `except`
  branch, later scopes get no `cgroup.kill`. R-351 (medium): `recorded_gone=true` after a skipped identity check.
  R-352 (medium, pre-existing): `tracked.add` outside the release guard. R-353 (low): a skipped wait as a timeout.
- Half A (Claude): R-300 = R-350 (high, found independently); R-301 (low: main's `getsource` assertions not restored
  as ruled); R-302 = R-351; R-303 (low: `refreshing` missing from the transient set); R-304 (low: `--reap`'s early
  refusals write no `reap.json` while the docs say it always does).

Lead rulings (19:16:16Z, 19:26:13Z): the same class twice, so DC-LOW24-CLEANUP (root cause: each primitive picks
the OSErrors it raises, each caller guards some calls): C1 primitives only in a caught form; C2 one guard per object,
kill on unreadable state only with confirmed identity; C3 claims only from completed checks (R-351, R-353); C4
release and record cover registration (R-352); C5 one fault matrix per entry point. R-301, R-304 to fix 3; R-303
to the backlog.

## Fix 3

- Red "M4: low24 fix3 red: the cleanup and reap fault matrix (DC-LOW24-CLEANUP; LOW24-R-300, R-301, R-304,
  R-350..353) (REQ-064)": 72 matrix cells plus three tests, 75 failures on fix 2's head.
- Fix "M4: low24 fix3: one guard per registered object, caught primitives, claims from completed checks
  (DC-LOW24-CLEANUP) (REQ-064)": C1-C4 (one mutant per clause killed), R-301, R-304. Bundle 1955 OK.

## Round 4: FAIL (the cap)

- Half A (Codex: C1/C2): R-400 (high, pre-existing): `Tracked.scan`'s path identity stat escapes `reap_pass`. R-401
  (high, fix-3 regression): a historical error vetoes the current kill/stop. R-402 (high, fix-3 regression): a SIGTERM
  directory-open error left out of `problems`, so `ok=true`. Mediums R-403 (one `kill_fault` slot overwritten), R-404
  (step mislabels; GONE rule not per primitive), R-405 (the reap matrix misses the failing object's kill file).
- Half B (Pi: C3, C4, R-301, R-304), PASS, lows: R-450 (`alive_as` swallows EACCES/EIO), R-451 (C3 half untested),
  R-452 (pid without start not named), R-453 (malformed records: traceback, docs claim a record), R-454 (failed
  registration not named), R-455 (loose pid assertion), R-456 (wrapper scan unguarded).

Lead ruling (21:31:38Z, cap rule): root-cause DC-LOW24-CLEANUP-2 (fix 3 kept three ad-hoc channels for one fact, so
history and the current observation shared slots): D1 one append-only fault ledger per object; D2 actions from the
current observation, history never vetoes; D3 every per-object fs call caught with its true step; D4 an AST
tripwire; D5 the matrix extended with Codex's probes as rows. Half B folded in as D6 (21:35:33Z), except R-453's
refusals beyond the scope fields (backlog; docs narrowed).

## Fix 4

- Red "M4: low24 fix4 red: the fault ledger, current-observation and tripwire rows (DC-LOW24-CLEANUP-2;
  LOW24-R-400..405, R-450..456) (REQ-064)": 183 new cells red on fix 3's head (179 F + 4 E).
- Fix "M4: low24 fix4: one fault ledger per object, actions from the current observation, every primitive caught
  (DC-LOW24-CLEANUP-2) (REQ-064)": mutants D1-D3, D6 killed; bundle 1975 OK. FIX4-N1 (medium: unit stop after a
  confirmed fault, untested) and N2-N5 flagged to the reviewers.

## Round 5: FAIL (the final fresh round)

- Half A (Codex: D1-D4): R-500 (critical, fix-4 regression): the reap stop rule `confirmed or decision.fault is None`
  plus the `''` InvocationID default permit a stop without proven ownership (lead-checked). R-501 (high): cleanup
  stops a group unit without an InvocationID check. R-502 (high): a `systemctl` exec error escapes cleanup. R-503
  (high, pre-existing): a pidfd poll ENOMEM escapes three entry points. R-504 (high): `pidfd_open` EACCES counted
  ended, /proc cgroup and start re-check EIO swallowed. Mediums R-505 (removed observation drops the confirmation),
  R-506 (close EINTR replaces the read's fault), R-507 (ledger order), R-508 (open failure named "read"); low R-509.
- Half B (Pi: D5-D6), PASS, lows: R-550 (= R-509), R-551 (dedup drops a second member), R-552 (errno asserted, not the
  step), R-553 (FIX4-N1 has no named test), R-554 (= R-500's disjunct).

Lead ruling (23:46:19Z, owner 2026-11-23: execute, report after): root-cause DC-LOW24-CLEANUP-3 (DC-2 listed instead
of bounding): E1 one stop predicate `ours_to_stop` (show exit 0, loaded, a non-empty equal InvocationID or a
service's mark) for every stop by name; E2 a per-object fault boundary in the four entry points; E3 three-valued
process identity (GONE only on ESRCH/ENOENT or a differing start); E4 ledger order, close faults, open/read steps,
dedup by subject; E5 a call-site sweep as the proof. Pi's lows folded in; the stop rule above; one backlog line.

## Fix 5

The Codex attempt ended NATIVE_FAILED on a provider content filter (2026-12-15T00:03Z) with no commit; its
uncommitted red tests are saved as `fix5-codex-partial.patch`. Per the fleet rule a fresh Claude session took over.
- Red "M4: low24 fix5 red: the call-site sweep and the final-round rows (DC-LOW24-CLEANUP-3; LOW24-R-500..509,
  R-551..553) (REQ-064)": sweep rows cleanup 176 / reap 164 / scan 65; 315 F + 43 E on fix 4's head.
- Fix "M4: low24 fix5: one stop predicate, a per-object fault boundary, three-valued process identity
  (DC-LOW24-CLEANUP-3) (REQ-064)": mutants E1/E2/E3 killed; bundle 2013 OK; static 0.

STOPPED item: reading E1 as the only stop rule (D2's descriptor confirmation dropped) flips 13 pinned D2 cells. Lead
ruling on E1 (02:05:14Z): the implemented conjunction stands (`ours_to_stop` necessary AND D2's confirmation where D2
required it: stricter, every existing assertion kept; "nothing else permits" = no other condition is sufficient).
The lead's check found four `pidfd_for` callers not adapted to its three values (restore with the takeover register,
`Manifest.register` from `guardian.handle`, the guardian handshake, the wrapper init) and `group_teardown`'s
`stop_unit` stopping by name without `ours_to_stop`; found by a reviewer they would park the package, so fix 5c first.

## Fix 5c

- Red "M4: low24 fix5c red: unchecked processes in restore, register and the handshakes; the group teardown stop
  (DC-LOW24-CLEANUP-3) (REQ-064)".
- Fix "M4: low24 fix5c: pidfd_for's callers keep an unchecked process unchecked; group_teardown stops through
  ours_to_stop (DC-LOW24-CLEANUP-3) (REQ-064)": bundle 2019 OK; static 0. FIX5C-ADD-1 (medium: `own_cleanup`
  restores again after a failed pass) to the reviewers; N1-N4 to the backlog unless a reviewer shows a critical/high.
- Fixes 5 and 5c: `test_m4measure.py` GroupTeardown fixtures record the unit's InvocationID; no assertion changed.

## Round 6: PASS

- Half B (Pi: E4-E5), PASS, no critical/high/medium: sweep real (126 sites counted independently), E4 verified, no
  weakened assertion or leftover process, FIX5C-ADD-1 reasonable; own probe p6-e4 NOT_RUN (reviewer error). Lows:
  R-650 (ADD-1's close loop stops at the first failed close), R-651 (wording), R-652 (order unasserted), R-653
  (`fwalk` unswept), R-654 (unparsable stat as GONE), R-655 (= R-601), R-656 (malformed records), R-657 (service).
- Half A (agy: E1-E3), PASS: round-5 R-500..R-509 closed; E1 with the ruling, E2, E3, fix 5c and ADD-1 accepted.
  Mediums: R-600 (`reap_pass` drops poll faults in settle/readback), R-601 (cleanup step 7 roots outside the
  boundary), R-602 (`Tracked.update`/`signal` unbounded per member), R-603 (`stop_service` records no missing
  identity), R-604 (three clauses without a killing row).

Decision LOW24-R6 (2026-12-15T04:02:43Z): both halves PASS, so the package passes (the stop rule did not trigger).
Fix 6 (fresh Claude) fixes R-600..R-604 red-first plus the fix-diff lows that touch DC-3 contracts (R-650, R-654),
lead-checked, no further round; the other lows (R-651..R-653, R-655..R-657) stay in the backlog.

## Fix 6 (lead-checked, review 7)

- Red "M4: low24 fix6 red: review 6 mediums and the E3/close lows (LOW24-R-600..604, R-650, R-654) (REQ-064)": 14
  tests, tests only; the R-604 rows are green on fix 5c's head and their red is agy's mutants M1-M3.
- Fix "M4: low24 fix6: per-root and per-member boundaries, poll faults in the ledger, the service identity check,
  every close attempted, stat parse errors unchecked (REQ-064)": poll faults per phase (R-600); per-root (R-601 =
  R-655) and per-member (R-602) boundaries; `identity_unrecorded` in `stop_service` (R-603); `Manifest.close` closes
  every row and returns its faults (R-650); an unparsable stat is a `process stat` fault (R-654, FIX6-ADD-1).
- Developer self-test: 15 mutants killed (agy M1-M3 included); bundle 2033 OK; static 0; no existing test changed.

Lead check (2026-12-15T06:30:09Z, lane 2, granted 06:29:12Z) on 7723427a, worktree clean before and after:
`test_m4measure_low24` Ran 150 OK, `test_m4measure_guard` Ran 34 OK. The lead read the diff and found no loosening:
`pidfd_for` raises `process stat` on a parse error; `stop_service` records `identity_unrecorded`; cleanup step 7 has
a per-root boundary; `Manifest.close` closes every row. FIX6-ADD-2 (guardian teardown fails the proof on a close
fault, guardian.py:292) keeps the proof fail-closed.

## Review 7: PASS (Pi, fix 6 diff)

Diff 83e23223..7723427a (5 files; the red commit adds 507 test lines and deletes none). The reviewer checked:
- every named test is red on 5cd9aefe for its stated reason and green on the head (R-600 x6, R-601 x7, R-602 x4,
  R-603 x2, R-650 x5, R-654 x11), and agy's M1-M3 die by their R-604 rows;
- fail-closed is kept at all four production callers of `Manifest.close`, and no path turns a failed or unproved
  cleanup into ok;
- no caller maps a `process stat` parse error to GONE;
- the per-root and per-member boundaries and the step markers (probe P1: root 1 fails, root 2 is still removed);
- `stop_service`'s `not ours_to_stop` branch sends no stop.

Its runs (lane 1): Low24Fix6 14 OK; the red commit 25 failures + 11 errors; `test_m4measure_low24` 150 OK;
`test_m4measure_guard` 34 OK; `test_m4measure` 592 OK (587 in the export, the 5 git-dependent cells in a clone);
mutants M1-M3 and MC1-MC3, MC6-MC9 killed; MC10 survived.

Findings, both low (M4 low backlog):
- LOW24-R-700: no test pins the `closed()` reset at lifecycle.py:1964-1966, 1998-2000, 2047. Without it (MC10) a
  stat EIO inside `_rm_fd` is named `step=root entry close`; the proof still fails, only the diagnostic is wrong.
- LOW24-R-701: when an entry close fails after a body fault in the same `finally`, the root result names only the
  close (Python's `finally` replacement); fail-closed, the next pass completes.

## Deferred to the M4 low backlog

- Round 1: LOW24-R-105, R-109, R-154, R-155. Round 3: R-303.
- Round 4: R-453 (malformed wrapper/descendants records the code does not refuse; = FIX4-N5).
- DC-LOW24-CLEANUP-3: `aborted()` on cancel returns only the generic reason and drops the ledger.
- Fix 5c: FIX5C-N1 (group unit register reads `start_time(MainPID)` raw), N2 (`on_hello`'s `cgroup_of` None on any
  error), N3 (`group_teardown`'s raw `ended`/`send`), N4 (info: phase label `restore` for the takeover).
- Fix 2: `group_teardown`'s `cgroup_state` calls raise a non-GONE error (fail-closed; with FIX6-N2).
- Round 6: R-651, R-652, R-653, R-656, R-657. R-655 equals R-601 and is fixed in fix 6 (the lead's 04:02 backlog
  list wrongly kept it).
- Fix 6: FIX6-N1 (`Tracked.close` and `forget_group` stop at the first failed close), N2 (`group_teardown` removes
  roots without a per-root boundary), N3 (info: an R-603 row's `readback_result` still says `stopped`).
- Review 7: LOW24-R-700, R-701; outside the fix diff: `_one_mount` reports any scan OSError as "mount boundary
  inside the root" (lifecycle.py:1941-1949), `proc.alive_as` reads IndexError as gone.

## Evidence

Under `.hoh-dev/m4-low24/` in the main checkout: lead-decisions.md; dc-low24-cleanup{,-2,-3}.md; developer reports
dev-grok, fix{1,2,3}-grok, fix{4,5b,5c,6}-claude (`*-final.txt`); fix5-codex-partial.patch and fix5-codex-mktemp/;
reviewer reports with evidence directories review1-{claude,pi}, review2-{claude,codex}, review3-{claude,codex},
review4-{codex,pi}, review5-{codex,pi}, review6-{agy,pi}, review7-pi; lead-check-fix6/. Briefs: `.hoh-dev/dev-tasks/m4-low24-*`.
The developer's self-tests are in the worktree's `.hoh-dev/self-tests/m4-low24/` (fix5 is the Codex attempt's) and
are copied to `.hoh-dev/worktree-evidence/m4-low24/` when the worktree is removed.

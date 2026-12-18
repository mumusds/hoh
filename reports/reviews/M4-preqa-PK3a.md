# Review record: M4 pre-QA package PK3a (persistence and query_sql guards, the getRun seal)

## What

PK3a is the first package of the M4 pre-QA program (lead rulings R1-R8, `.hoh-dev/m4-preqa/lead-rulings.md`, on Pi's
inventory `.hoh-dev/m4-preqa/inventory.md`). Every row was classified under ruling R3: (a) product defect, (b) a guard
that cannot fail as written or misses a realistic form, (c) a surviving mutant with no reachable behaviour difference,
(d) fixed or withdrawn.

| Item | Class | Change |
|---|---|---|
| S2BP-R-305 | (a) | `public::withheld` reads the ended blocks in one pass, not once per registration |
| S2BP-R-502 | (b) | the R-304 rollback test now fails when `forget_reads` is emptied (mutant MC3) |
| LOW17-R-153 | (b) | the guard shares `hold::stopped_query` instead of a hand-inverted copy |
| LOW12-R-100, LOW12-R-101 | (b) | the hold guard sees turbofish struct literals, escaped quotes and `concat!` SQL |
| LOW13-OOS-1 | (b) | the `cfg(test)` erasure no longer swallows the next braced product match arm |
| TS3G6-R-102 | (b) | G6 sees `<Connection>::open*`, `use`/`type` aliases and `Self::open*` inside `impl ... Connection` |
| LOW20-R-202, LOW20-R-303, LOW20-R-500 | (b) | the query_sql escape guard follows block, match, loop, deferred-assignment, closure, generic-identity and lifetime forms, and its alias/escape rows pass through the test-item erasure |
| TS3-R-100 | (a)/(b) | getRun TCB seal: a private `RouteSealed` supertrait on `RouteReads`, so `GetRunTx` can no longer implement `RouteReads`; the G2 digest and shape are updated |
| INT1-01, M4T03S5-203..206, 802, 803, 954, 956 | (d) | already fixed on main (commits cited in the developer report) |
| M4T03S5-806 | (d) | not applicable, closed in its review record |

Commits (in order):
- 'M4: preqa-pk3a red: withheld single-pass scan and shared hold::stopped guard (S2BP-R-305, LOW17-R-153) (REQ-027, REQ-062, REQ-064)'
- 'M4: preqa-pk3a: batch public::withheld ended blocks, strengthen R-304 rollback test, share hold::stopped_query (S2BP-R-305, S2BP-R-502, LOW17-R-153) (REQ-027, REQ-062, REQ-064)'
- 'M4: preqa-pk3a red: hold turbofish/escaped-SQL, call_chain cfg(test) arm, G6 open forms and query_sql alias/generic escapes (LOW12-R-100, LOW12-R-101, LOW13-OOS-1, TS3G6-R-102, LOW20-R-202, LOW20-R-303, LOW20-R-500) (REQ-013, REQ-027, REQ-062)'
- 'M4: preqa-pk3a: harden hold turbofish/escaped-SQL, call_chain cfg(test) erasure, G6 open matcher and pure-addition query_sql escape guard (LOW12-R-100, LOW12-R-101, LOW13-OOS-1, TS3G6-R-102, LOW20-R-202, LOW20-R-303, LOW20-R-500) (REQ-013, REQ-027, REQ-062)'
- 'M4: preqa-pk3a red: require disjoint RouteReads seal so GetRunTx cannot implement RouteReads (TS3-R-100) (REQ-027, REQ-062)'
- 'M4: preqa-pk3a: add private RouteSealed supertrait on RouteReads and update G2 digest/shape (TS3-R-100) (REQ-027, REQ-062)'
- 'M4: preqa-pk3a fix1 red: an opening hidden by an address cast, a connection beside a safe call, product code after a cfg(test) list element, and an attempt's end that reads its whole history (PK3A-R-100, PK3A-R-101, PK3A-R-102, PK3A-R-103) (REQ-027, REQ-062, REQ-064)'
- 'M4: preqa-pk3a fix1: count plain openings only and refuse qualified ones beside them, share one cfg(test) boundary rule, keep the alias beside a safe call, read the registered blocks' events only (PK3A-R-100, PK3A-R-101, PK3A-R-102, PK3A-R-103) (REQ-027, REQ-062, REQ-064)'

Authors:
- The package: agy.
- Fix 1: a fresh Claude session.
- Rulings and the post-rebase check: the lead (Claude).
- Reviewers: Claude and Pi in round 1 (neither wrote the package); Pi in round 2 (fix 1 is Claude-authored); Pi's cell
  scripts were run by the lead where Pi's harness could not hold the slot.

The package was rebased by the lead onto main 1a42e3648 (patch-ids equal). Because its guards then scan P1/P2's code,
the lead ran hoh-core --lib (1729 passed) and hoh-app ui_queries (99 passed, including the two s3_one_h tests the
developer left NOT_RUN) on the rebased head before review (`.hoh-dev/m4-preqa/pk3a-rebase-check/`).

## Round 1 (two complementary reviewers, TS3-R-100 touches the getRun TCB, at 4ae2d7fe0)

| Half, reviewer, ids | Verdict |
|---|---|
| A, persistence guards and withheld, Claude, PK3A-R-100..149 | FAIL. High R-100; mediums R-101, R-102 (pre-existing), R-103; lows R-104, R-105. |
| B, the getRun TCB seal (TS3-R-100, G2 digest/shape, INT1-01's evidence), Pi, PK3A-R-150..199 | PASS. Lows R-150, R-151 (pre-existing, outside PK3a). |

The findings:
- PK3A-R-100 (high): G6's `(?:\s+as\s+[^>]*)?` crossed semicolons and merged several `Connection::open*`, so the
  "exactly once per allowed site" count accepted an extra opening that main refused (an address cast before the real
  opening).
- PK3A-R-101 (medium): a right-hand side with any "safe" local call stopped the connection alias from propagating.
- PK3A-R-102 (medium, pre-existing): G6 kept its own old `cfg(test)` erasure, so LOW13-OOS-1's defect lived on there.
- PK3A-R-103 (medium): the new withheld scan read and parsed the attempt's whole history instead of the registered
  blocks' events.

Half B's cells (`.hoh-dev/m4-preqa/pk3a-review-b-pi-lead-run3`): all 14 named cells and the 5 whole/int cells as
predicted; the red TS3-R-100 fails for its reason; mutant m2 is killed by the named test and the digest, m1/m3/m5 only
by the digest (R-150).

## Fix 1 (fresh Claude, red first)

R-100..R-103 were fixed red first, and 4 of 4 mutants were killed. hoh-core --lib passed 1734, and ui_queries passed 99.
The lead ruled the developer's questions:
- Q1: `ready(conn) && conn.is_autocommit()` is now refused. It goes with R-104 (low backlog) unless round 2 showed a
  realistic product form.
- Q2: an alias of an alias is accepted as on main. This is the G6 comment's declared R1 residual (ADR-044), recorded.

## Round 2 (fix diff 4ae2d7fe0..ef1da1461, two halves, both Pi, at ef1da1461)

| Half, reviewer, ids | Verdict |
|---|---|
| A, G6 and the query_sql guard, Pi, PK3A-R-200..249 (follow-up PK3A-R-210..249) | PASS after the follow-up. R-100, R-101 and R-102 RESOLVED; lows R-200, R-201, R-210. |
| B, R-103 and its regressions, Pi, PK3A-R-250..299 | PASS. R-103 RESOLVED; lows R-250, R-251. |

Half A, in two steps:
- Pi's report (`.hoh-dev/m4-preqa/pk3a-review2-a-pi-final.txt`) resolved R-100..R-102 statically, and 12 of its 13
  cells ran as stated. Those cells were the reds, the green guards, mutants MA1/MA2/MA3/MA5 killed, and hoh-core --lib
  1734.
- The 13th cell, probe-verdicts, needed two lead re-runs. Pi's probe anchored a match wrongly, and a slot script lacked
  its execute bit. Both are lead or probe defects. The void results are kept, and LEAD-NOTE-r2.md says why.
- Its r2 result was rc 101, with 5 RV2_LOST entries. The lead did not adjudicate it, because fix 1 is Claude-authored.
- Pi's read-only follow-up (`.hoh-dev/m4-preqa/pk3a-review2-a-followup-pi-final.txt`, table in `FOLLOWUP-pi.md`)
  adjudicated the 5 entries. All 5 are refusals head-4ae made only by accident, through the unbounded `[^>]*` that
  R-100 removed:
  - two open no SQLite connection;
  - three are two-level aliases that head-4ae accepted in the equivalent type-first spelling (the declared R1 residual).
- In the r2 log no row is refused by main and accepted by the fix (106 rows). No dedicated check was removed.
- The 10 unmarked oracle misses are existing lows (R-104, Q1, R-200, R-201), the new low R-210, or errors in the
  probe's own samples.

Half B (`.hoh-dev/m4-preqa/pk3a-review2-b-pi-final.txt`):
- The R-103 red fails at 1160 against 560 VM steps and passes on the head.
- The equivalence test passes on the head and on main's own function.
- The SQL differential on the bundled SQLite 3.54.1 shows 0 mismatches.
- Mutants m1, ma, mb and mc are killed in-tree.
- The cost at 1 registration is 22.70 ms against main's 20.02 ms; the previous head took 119.95 ms.
- hoh-core --lib passed 1734, and ui_queries passed 99.

Six supplementary probe cells were not run (R-251). The lead queued them with Pi's unchanged script. It then stopped
the waiter before any grant, because the slot queue had six waiters and mainline sessions had waited about an hour
(`LEAD-NOTE-r3.md`). The in-tree tests already kill the same mutants.

## Deferred (low backlog, `.hoh-dev/m4-low-backlog-lead.md`)

- PK3A-R-104: the guards still falsely reject a few legal forms: if-let Err COMMIT, passing `is_autocommit()`'s value,
  a registered generic local helper. There are 0 hits in the product tree. Q1 and R-210 are the same family.
- PK3A-R-105: the closure-combinator list lacks `find_map` and `map_or`.
- PK3A-R-150: the TS3-R-100 named test's token match misses `pub(crate)` and lifetime forms. The G2 digest catches both.
- PK3A-R-151 (pre-existing, outside PK3a): a ui_queries lower bound uses the product's `sse_event_bytes`.
- PK3A-R-200: aliases resolve one level only; this is the R1 residual.
- PK3A-R-201: `annotated_end` does not count angle brackets, so generic items over-report.
- PK3A-R-210: a bool tuple element is taken for a connection; this is the conservative direction.
- PK3A-R-250: the withheld statement range-scans the attempt's parts rows. It is an S2-C budget item.
- PK3A-R-251: the six supplementary probe cells.

## Result

Round 1 failed on R-100 (high). Fix 1 resolved R-100 and the three mediums red first. Round 2, the fix-diff round,
passed both halves with no critical or high finding and no open medium. Merge after the rebase onto main, the bundle,
pre-pr and green CI. Formal acceptance of the affected ACs stays with the owning tasks' formal checks and M4-T04.

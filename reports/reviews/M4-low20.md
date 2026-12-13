# Review record: M4 low package 20 (persistence and host query lows)

## Lead summary

Package 20 of the M4 low backlog: M4T03S5-801, -804, -805, -901, -902, -951, -952, M4LOW4-101..104, LEAD-LOW-7,
T10H-R-100 and T10H-R-200 (backfill errors and boundaries, query registration and the query_sql guard, the H13
extractor, openat/reread/query/FIFO/fan-out fixes in the host's artifact search, input and event page guards).
Slice: `crates/hoh-core/src/persistence/**`, `crates/hoh-app/src/host/{artifact_search,query,mod}.rs`,
`crates/hoh-app/tests/ui_queries*`, one paragraph of `docs/05-data-api.md`. REQ-005, REQ-013, REQ-064.

Branch `task/M4-low20`, rebased by the lead before each round (every range-diff all '='), last onto main "M4-T05: S5b-P
review record (REQ-012, REQ-064)" (10/10 '=').

| Round | Reviewer, ids | Diff | Verdict |
|---|---|---|---|
| 1 | Codex gpt-6.3-astra half A (persistence), LOW20-R-100..149; Grok half B (host), LOW20-R-150..199 | the package (3 commits) | FAIL: high R-100, R-101, R-150; medium R-102, R-103, R-104; lows R-105, R-151 |
| 2 | Claude half A, LOW20-R-200..249 (Codex stopped by its content filter after 2 min); Grok half B, LOW20-R-250..299 | fix 1 | FAIL: high R-200, R-201; lows R-202..R-208, R-250 |
| 3 | Claude, LOW20-R-300..349 | fix 2 | FAIL: high R-300; medium R-301; lows R-302, R-303 |
| 4 (cap) | Claude, fresh session, LOW20-R-400..449 | fix 3 | FAIL: high R-400; medium R-401; lows R-402, R-403 |
| 5 (final fresh round after the root-cause DC) | Grok, fresh session, LOW20-R-500..549 | fix 4 | PASS: lows R-500, R-501 |

Authors: the package (runs 1 and 2) by agy, fixes 1-4 by Pi. No reviewer is an author.

## Round 1: FAIL

- LOW20-R-100, R-101 (high): the package's query_sql guard changes lost escapes main's guard caught (a match-tuple
  binding; a capitalised `let` alias; destructuring cut at a field colon): a mutated `input_page::query_in_tx` ran an
  unregistered `user_version` read with every guard green.
- LOW20-R-150 (high): `with_fifo_host` had no unwind boundary; on a panic a begun blocking search could outlive the test
  and the guard was disarmed before shutdown was asserted.
- LOW20-R-102 (medium): a failed hole-repair commit on a ready generation cleared this round's error. R-103 (medium):
  the cfg(test) erasure stopped at a `;` inside array arguments and nested block comments. R-104 (medium): a lost derived
  `close_seq` with the authoritative `iteration.completed` present no longer rebuilt (main did).
- Lows R-105 (`has_holes` reachable from `insert_live`), R-151 (socket budget from a fixed name): fixed in the package.

Lead rulings: every escape main caught is caught again and the reviewers' mutants become canaries; R-104 restores main's
recovery (no AC conflict found).

## Rounds 2-4: the same class four times, root-cause design correction

Fix 1 (Pi) fixed all round-1 findings red-first. Round 2 found more guard escapes main catches (`return(`, closures,
type aliases, nested generics, early returns; `cr"` literals unknown to `code_only`): the binding DC-LOW20-GUARD (main's
detection as a byte-identical baseline beside the branch analysis; unknown literal prefixes fail closed). Round 3 found
that fix 2's angle tracking erased to EOF after an unpaired `<` in a cfg(test) item (DC r2: main's text pipeline joins
the baseline; every guard runs on both pipelines). Round 4 (the cap) found guards still running the branch pipeline only
and the branch's erasure skipping `;` inside `[]`/`()`, so a cfg(test) `[u8; 4]` field erased the next production item
(m-400e passed every head guard; main's CR044 failed it).

Per the cap rule the lead wrote the root-cause design correction DC-LOW20-GUARD r3: the package stops modifying the
guard. Main's three query_sql guard files are restored byte-identical (one `mod low20;` line added), the branch's guard
analysis is removed, and what stays is a pure addition in `query_sql/tests/low20.rs` (the package's non-guard tests and
an escape-sample table asserted through main's unmodified entry points). Alias propagation (M4T03S5-901) returns to the
backlog with the requirement that any strengthened guard be a pure addition beside main's.

## Final round (Grok): PASS

Fix 4 (Pi) implemented r3: K1 the guard blobs equal main's; K2 no branch analysis left in production; K3 `low20.rs`
calls only main's entry points. 31 escape samples asserted, 19 samples main misses listed for the backlog; 18 canaries
with the head's verdict equal to main's or stricter.

The fresh Grok round verified K1-K3 by blob ids and by mutation (a probe removing the registration or the `prepare`
flips the result; a `r1_shadow_alias` mutant stops at its assertion), re-ran the 12 main-missed originals (all still
missed, none asserted) and the 6 main-caught originals (all caught), and 13 canaries on both trees (head == main or
stricter). No critical, high or medium.
- LOW20-R-500 (low): the escape table's rows are rewritten text and the o/w rows reach only `unregistered` -> M4 low
  backlog.
- LOW20-R-501 (low): `has_authoritative_close` (added by the package) is a raw `query_row` outside the cr044 and 951 scan
  slices -> M4 low backlog.

## Lead decisions

- The package passes on the final fresh round (no critical/high/medium). R-500 and R-501 deferred as lows.
- Backlog from this package: M4T03S5-702 and -955 (need a CR on the locked `contracts/sql/004`), M4T03S5-901 reopened
  with the 19 main-missed samples, LOW20-R-202, R-250, R-303, LOW20-S7-PRECISION, R-500, R-501. M4T03S5-805 accepted as a
  documented cost; -806 not applicable. R-401..R-403 lapsed with the removed guard analysis.
- `has_holes` moved out of the status slice in run 2: it is a backfill maintenance helper (like `missing_boundary`),
  bounded by R-205's guard and R-206's test (ruling on R-208).
- Records per round: `.hoh-dev/m4-low20/lead-decisions.md` and the DCs `dc-low20-guard.md`, `-r2.md`, `-r3.md`.

## Verification (self-test, not acceptance; no live agent started)

- Fix 4 (Pi): `persistence::` 1115 passed; canaries 18/18 head == main or stricter; static and bundle rc 0.
- Final round (Grok): `persistence::` green from the crate directory (the golden-file test needs the crate cwd; one run
  from the repo root failed only that test); escape table 1 passed; K3 mutants and probes above. Evidence
  `.hoh-dev/m4-low20/review5-grok-evidence/`; earlier rounds in `review*-evidence/`; developer logs
  `.hoh-dev/self-tests/m4-low20/` of the worktree (moved to `.hoh-dev/worktree-evidence/m4-low20/` after the merge).
- Record commit: bundle and pre-pr, see the PR.

## Commits (cite by subject)

- M4: low20 red: add failing tests and guards for M4T03S5-801/804/901/902/951/952, M4LOW4-101..104, LEAD-LOW-7,
  T10H-R-100/200 (REQ-005, REQ-013, REQ-064)
- M4: low20 M4T03S5-801/804/805/901/902/951/952 M4LOW4-101..104 LEAD-LOW-7 T10H-R-100/200: backfill
  error/boundary/registration/guards, H13 extractor, openat/reread/query/FIFO/fanout fixes, input/event guards
- M4: low20 run2: narrow M4T03S5-901 bindings, move has_holes, update M4T03S5-951 InvalidEnd multiset, kill M4T03S5-952
  and M4LOW4-104 mutants
- M4: low20 fix1 red / fix1: fix round-1 findings (LOW20-R-100..105, R-150, R-151)
- M4: low20 fix2 red / fix2: implement DC-LOW20-GUARD G1/G2 and low20 round-2 lows (LOW20-R-200..207)
- M4: low20 fix3 red / fix3: implement DC-LOW20-GUARD r2 two-pipeline union and R-300..302 fixes
- M4: low20 fix4: main's query_sql guard restored byte-identical, the package's guard tests as a pure addition
  (DC-LOW20-GUARD r3, LOW20-R-400..403)

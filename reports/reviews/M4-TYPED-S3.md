# Review record: M4 DC-CR046-TYPED slice S3 (the switch: getRun's root on `GetRunTx`)

## What

ADR-044 §8 row S3. `GetRunTx` (`begin`/`finish`; the B-pre read moves in; `Drop` is the only `COMMIT`) and its route
entry `route` with the private `RouteTx` (D1). The root takes `&GetRunTx` and enters the routes through
`tx.route(…, ui_projection::read_in_tx)`, with `read_in_tx` on `'static` arguments. The inline active_roles read
becomes a variant. `Reader::run_projection` is rewritten and pinned by G2 part 6. The `read_handle.rs` digest is
updated. G3 lists variant names and takes a text snapshot. G6 includes the selftest's two sites. The S3 parts of D7
transition items 1, 3, 6 and 8 are applied. The red-light script and its `persistence-whitelist.json` entry (D9) are
added.

STEP 0 came first. T06 S4's `status_projection.rs` was merged after S2b and holds 11 read functions on `&Connection`.
It is converted under S2b's rules with a byte comparison. Its budget read `budget_view::rows` moves into `read_sql.rs`
under CR-056, a supplement CR: an exact-text exception in the budget call-site guard. A fresh Claude session reviewed
CR-056 and the CTO approved it under CR-003 D1 (record `reports/reviews/M4-CR-056.md`).

Developer: Codex, in runs 1 to 7. Run 1 stopped at the CR-056 conflict, as the brief required. Lead rulings between
runs are recorded in `.hoh-dev/m4t06/s3-r1-lead-decisions.md`:
- M1-M5 (run 5);
- the E11 closed-enum ruling and the one-H fixture repair (run 6; the ADR-044 l.839 addendum);
- the review fixes (run 7).

S3 changes existing checks, so ADR-044 §8 calls for two reviewers with complementary coverage and disjoint finding ids.

Commits, on main "M4: INTEG-SEL review record; CR-057 approved by the CTO under CR-003 D1":
1. "M4: CR-056 budget call-site guard exception for budget_view::rows in read_sql.rs, approved under CR-003 D1"
2. "M4: DC-CR046-TYPED S3 red STEP 0 comparison coverage"
3. "M4: DC-CR046-TYPED S3 red STEP 0 budget guard cases"
4. "M4: DC-CR046-TYPED S3 green STEP 0 budget read guard"
5. "M4: DC-CR046-TYPED S3 red guard and transaction lifecycle cases"
6. "M4: DC-CR046-TYPED S3 switch with red guard transition"
7. "M4: DC-CR046-TYPED S3 expose classifier, comparison and G6 regressions"
8. "M4: DC-CR046-TYPED S3 finish typed switch guards and diagnostic probes"
9. "M4: DC-CR046-TYPED S3 apply E11 ruling and repair one-H fixture"
10. "M4: DC-CR046-TYPED S3 expose review B regressions"
11. "M4: DC-CR046-TYPED S3 reject nested cfg and unrelated diagnostics"

## Round 1 (two complementary reviewers, frozen candidate "apply E11 ruling and repair one-H fixture")

| Half | Reviewer, ids | Verdict |
|---|---|---|
| A: TCB (GetRunTx lifecycle, RouteTx/route, root signature, G2 part 6, D8 residuals, four bypass attempts) | Grok, TS3-R-100..199 | PASS. One low, 100: `RouteReads` can be implemented for `GetRunTx` by another module of hoh-core (`Sealed` is crate-visible). No unregistered SQL is reachable that way. |
| B: check changes (G3, M4T02S3-100, G2 part 6 negatives, G6, budget guard + CR-056, D7 transition, whitelist entry, red-light classifier incl. E11 and the 161-pair argument, one-H) | agy, TS3-R-200..299 | PASS, no critical or high. Every changed check has a before/after record, and the reviewer reran each one independently: G3 13, core guards 58, CR-056 20, whitelist 0->1->0, the M5 comparators, real `--pairs` E11/C1 on both trees MATCH, one-H. Bypasses 1 and 2 were refused. Two mediums and one low, listed after this table. |

Review B's findings:
- **200 (medium):** G6's `cfg(all(...))` filter splits on every comma, so `#[cfg(all(any(not(test), test, debug_assertions)))]`, which is on in production, is read as test-only (bypass 3 passed).
- **201 (medium):** under E11, an unrelated E0599 falls through to the default path. The method-class forms' receiver and method were not checked, nor the carrier's E0308.
- **202 (low):** a single diagnostic's classification is not gated by `in_insertion`.

Lead decisions:
- Both halves passed with no critical or high finding, so round 1 passes (docs/19).
- Mediums 200 and 201 and low 202 were fixed in run 7 by Codex, red first:
  - **200:** G6 now splits a `cfg(all(...))` at paren depth 0. Bypass 3's function, inline, external and descendant shapes go red, then green. New test `dc_typed_g6_nested_any_keeps_production_open_sites`.
  - **201:** E11's non-closed-enum E0599 is MALFORMED. Each REFUSAL form's diagnostic is matched to the form's expected receiver type, method or variant. Probes P1, P2, P3 and P6 are MALFORMED.
  - **202:** fixed with 201 (P5's span outside the insertion is not REFUSAL).
  - Offline re-classification of the recorded run-5 and run-6 diagnostics (both trees, 334 pairs): all MATCH. No verdict changed except the six E11 pairs that changed in run 6 by ruling, which is disclosed.
- The lead (not the fix's author) checked the fix: the G6 change and its red read (call_chain.rs, around l.2674), and the classifier branches. Accepted; no further round.
- Low 100 goes to the M4 low package (`.hoh-dev/m4-low-backlog-lead.md`).
- Follow-up recorded for GUARD-TESTMOD (CR-058), not a blocker for either slice: G6's `g6_production_sources` has its own cfg(test)-module filter. Once both are on main, G6 moves to the shared classifier.

## Rebase and the m4_measure re-measurement (ADR-044 §8 S3 green column)

The branch was rebased onto main "M4: INTEG-SEL review record; CR-057 approved by the CTO under CR-003 D1". There was
no conflict, and `range-diff` shows all 11 commits "=".

ADR-044 §8 asks for "N/16N 与 `m4_measure` 复测". The N/16N axes run in the debug integration phase and in pre-pr. The
m4_measure re-measurement was the ADR-042 release-path measurement, run by the lead on the rebased head in `--formal`
mode. It used the phase limits frozen by C5 step 2 attempt 11 (`.hoh-dev/m4t03/c5-lead-decisions.md`), on the same
main commit, with the operator's CPU isolation as in C5 step 2 (tool `.hoh-dev/lead-tools/typed_s3_measure.sh`).

Result on the rebased head "M4: DC-CR046-TYPED S3 reject nested cfg and unrelated diagnostics", 2026-12-09
14:52-15:32 UTC: wrapper DONE, normal, `proof_ok` true, exit 0, formal. Admission verdict OK (0 unregistered
workload, 0 observation gap, 0 unverifiable lock coverage, 0 changed declared identity). Integration: 1822 tests
passed.

| Phase | Frozen limit (s) | C5 attempt 11, same main (s) | typed S3 (s) |
|---|---|---|---|
| debug_integration | 2050 | 1753.1 | 1742.9 PASS |
| release_build | 220 | 124.8 | 125.0 PASS |
| fixture_verify | 40 | 11.8 | 11.7 PASS |
| backfill | 430 | 373.5 | 290.2 PASS |
| measure | 255 | 224.8 | 225.7 PASS |

Work 2396.5 s of 3000 s; schedule margin 1201.7 s. The eight SSE release rows (`m4_measure::test_064_05_sse_*`,
service and scope) PASS. The not-yet-delivered rows of TEST-012-01, 015-03, 015-05, 064-01 and 064-02 are SKIPPED
as on main. The measure phase, whose driver reads getRun (`GET /v1/runs/{run}`) before each command, took 0.9 s
(0.4%) longer than on main. The SSE latency medians are 9.9 ms here and 11.0 ms on main; their p95 is dominated by
the paused slow stream by design and is the same, 20.0 s. The switch shows no measurable getRun cost.

The N/16N axes are hoh-core library tests ("16n 9" in run 5); they run in pre-pr's workspace step. ADR-044 l.649
says the axes count SQLite VM steps and are unchanged by design.

## Pre-pr runs 1 and 2, DC-TS3-G6DEBUG and its fix-diff round

Pre-pr on the record commit "M4: DC-CR046-TYPED S3 review record and m4_measure re-measurement (REQ-013, REQ-014)":
- **Run 1** failed in the workspace step on FLAKE-33, a doctor test outside this diff (`identity::start_id` maps only
  ENOENT; a `/proc` stat read racing the process's exit gives ESRCH). FLAKE-33 is fixed in its own slice. The
  workspace step stopped at that binary, which hid the next failure for a whole cycle; PREPR-NFF has since added
  `--no-fail-fast` to it.
- **Run 2** failed on G6: the five `dc_typed_g6_*` tests saw three `Connection::open` sites that main had added after
  the rebase: C5-SSE's `public::Store::debug_seed_public_attempt`, and FLAKE-25's `public::debug_count_native_parts`
  and `public::DebugPartCount::open`. This is a semantic conflict of the rebase, not a G6 defect.

Ruling DC-TS3-G6DEBUG (`.hoh-dev/m4t06/s3-r1-lead-decisions.md`; ADR-044 addendum after the l.839 one): release builds
still open connections in exactly the four production sites. G6's allowed list adds an exact list of the three
debug-only observers, keyed by (module, function, owner). Each is allowed only when its own item, or its enclosing
impl, carries exactly `#[cfg(debug_assertions)]`. A listed site without that gate is a problem, and so is an open
outside the list, with or without a debug gate.

| Round | Author, reviewer | Result |
|---|---|---|
| fix 1 | Claude (Codex, the S3 author, was out of quota): "M4: DC-CR046-TYPED S3 red: G6 knows the debug observers only under their own gate ..." and "M4: DC-CR046-TYPED S3 G6 allows the listed debug-only observers under cfg(debug_assertions) (DC-TS3-G6DEBUG) ..." | red 9 of 9 for the stated reasons, green 9 of 9, mutants m1-m5 killed, hoh-core lib 1544 passed |
| fix-diff review | Pi (not an author), TS3G6-R-100..199 | PASS, no critical or high. One medium and two lows, listed after this table. |
| fix 2 | Grok: "M4: DC-CR046-TYPED S3 G6 red: a debug gate stacked on a blanked test item is not the observer's own (TS3G6-R-100) ..." and "M4: DC-CR046-TYPED S3 G6 a blanked test item keeps its terminator, so the gate reader stops at it (TS3G6-R-100, R-101) ..." | checked by the lead (not the fixer); accepted, no further round |

Pi checked red and green on exports of both commits and ran 23 negatives and three allowed cases of its own; 8
mutants were killed. Its findings:
- **TS3G6-R-100 (medium):** a `#[cfg(debug_assertions)]` stacked on a cfg(test) item right before a listed observer
  was read as the observer's own gate. G6 blanks the test item to spaces, including its closing `;` or `}`, so the
  gate reader ran past it. Pi's probes p01-p05 showed it.
- **TS3G6-R-101 (low):** the ADR line on where the gate reader stops. Fixed with R-100.
- **TS3G6-R-102 (low):** G6's open pattern misses `<Connection>::open`, `Self::open` and aliases. This is the declared
  D8 R1 bypass class and outside this diff, so it goes to the M4 low backlog.

The lead's check of fix 2:
- `g6_production_sources` writes the last blanked byte of a cfg(test)-family item back as `;`. Length, `Item.at` and
  brace depth stay the same. `without_test_items`, which the other guards read, is unchanged.
- The tests are p01-p05 (a test fn, a `mod x;` declaration, `cfg(all(test, debug_assertions))` and two test impls).
  Each reports exactly its observer's "not gated" problem.
- In one slot session (`.hoh-dev/self-tests/typed-s3/g6fix1/slot/cells.tsv`, every cell checked to run exactly one
  test):
  - p01-p05 fail on the red binary and pass on the green one.
  - The 19 existing call_chain tests pass.
  - Pi's two probe tests pass.
  - The terminator mutant m0 is killed by p01-p05; the gate mutants m1-m5 and rm6-rm8 are killed.
  - hoh-core lib: 1549 passed, 0 failed, 15 ignored.
- static.sh and the bundle (1458 tests, OK) passed on both commits.

The branch was then rebased onto main "M4: PREPR-NFF review record (REQ-062)" (range-diff all "="). Main had changed
nothing under `crates/hoh-core/src/persistence` except `candidates.rs` and its tests; there is no new `open` site.

## Verification

- Developer reports: `.hoh-dev/m4t06/typed-s3-codex-final.txt` and `typed-s3-codex-run{2,3,4,5,6}-final.txt`,
  `typed-s3-run7-codex-final.txt`; full reports under the worktree's `.hoh-dev/self-tests/typed-s3/run*/`.
- Reviews: `.hoh-dev/m4t06/typed-s3-review-a-grok-final.txt`, `typed-s3-review-b-agy-final.txt` with evidence
  `typed-s3-review-b-agy-evidence/`; CR-056 `cr056-review-claude-final.txt`.
- Pre-pr before the rebase, on "apply E11 ruling and repair one-H fixture": all ok (run6/pre-pr-lead.log).
- Re-measurement: `.hoh-dev/m4t06/typed-s3-measure/` (out/, integration/, run logs).
- Pre-pr runs 1 and 2 on the record commit: `.hoh-dev/m4t06/typed-s3-final/`, `typed-s3-final2/`. DC-TS3-G6DEBUG:
  `.hoh-dev/m4t06/typed-s3-g6debug-claude-final.txt`, review `typed-s3-g6debug-review-pi-final.txt` with evidence
  `typed-s3-g6debug-review-pi-evidence/`, fix 2 `typed-s3-g6fix1-grok-final.txt`; worktree self-tests
  `.hoh-dev/self-tests/typed-s3/g6debug/`, `g6fix1/`.
- Pre-pr run 3 runs on the commit that amends this record (result in the PR description; log
  `.hoh-dev/m4t06/typed-s3-final3/pre-pr.log`).

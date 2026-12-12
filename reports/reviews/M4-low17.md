# Review record: M4 low package 17 (host public stream end gaps and public storage)

## Low package 17 (lead summary)

Scope: package P-A2 of the M4 low inventory (`.hoh-dev/evidence/m4-low-inventory/inventory.md`, 10 items):
FLAKE25-R-101, FLAKE25-R-102, C5SSE-R-355, C5SSE-R-400, C5SSE-R-402, C5SSE-R-454, C5SSE-R-500, C5SSE-R-501,
M4T09R-702 and M4T03I-302. Branch `task/M4-low17` from main "M4-T08: S3a review record (REQ-016)", rebased before
this record onto main "M4-T10: S2-A review record (REQ-064)" (range-diff 4/4 '=', none of the three files changed on
main in between). REQ-011, REQ-014, REQ-064. Files: `crates/hoh-core/src/persistence/public.rs`,
`crates/hoh-core/src/persistence/public/tests.rs`, `crates/hoh-app/src/host/public_stream.rs`.

| Role | Agent | Work |
|---|---|---|
| Developer | Pi | run 1 (red, green), completion run (the slot cells the first run's queue did not serve), fix 1, fix 2 |
| Reviewer, round 1 half A | agy gemini-4-neon-high | LOW17-R-100..149: product semantics of the three fixes |
| Reviewer, round 1 half B | Claude (not the author) | LOW17-R-150..199: the guards, plans and test strength |

Two complementary reviewers: the package changes the public store's group commit path (counting and fallback) and
the drain's reconciliation; both read the same frozen head with disjoint id ranges.

What run 1 delivered (per item: the worktree's `.hoh-dev/self-tests/m4-low17/items.md`):
- **M4T03I-302, fixed:** `public::body()` no longer re-writes `ui_object_metadata` with `INSERT OR REPLACE` (the
  register statement's timestamp is kept); test `test_011_05_m4t03i_302_public_body_keeps_register_metadata_timestamp`.
- **C5SSE-R-355, fixed:** a group commit that met `Busy` and then fell back on a non-`Busy` error records the
  `public_storage_backpressure` diagnostic; test `test_064_05_c5sse_r355_busy_then_non_busy_group_records_backpressure`.
- **C5SSE-R-454, fixed:** `public_drain_lost` (a drain panic) reconciles the committed parts; the executor-loss path
  already finishes the public stream with its store since S2BP-R-303; test
  `test_064_05_c5sse_r454_drain_panic_reconciles_committed_parts`.
- **FLAKE25-R-102, C5SSE-R-400, R-402, R-500, R-501, fixed (tests):** the ended() count guards (same epoch not landed,
  wrong epoch landed, eviction), the group path's EXPLAIN set completed (`hold::not_held`, `ui::insert_live`), the
  live-index meter guard sees `.execute_batch(` and indented methods, the host's upper-bound line pinned to its
  attempt and to stderr, an all-stored group skips `writer::commit`.
- **M4T09R-702: already fixed** on main by "M4-T03: C5-SSE fix2 incremental group count, new-byte preflight, bounded
  reconciliation (REQ-064)" and "M4-T03: C5-SSE fix3 green: the committed end gap carries unrecorded_upper_bound and
  the host logs it (R-450) (REQ-064)".
- **FLAKE25-R-101: needs a decision** (not changed): omitting an all-zero `public_output_lost` gap in `ended()` needs
  its caller in `persistence/runner.rs` (outside the package); omitting it earlier in `public_stream.rs` would lose the
  gap when the kept unwritten part is evicted later.

The completion run (one slot session at the committed green head) found the shared-object row-bound test still
calibrated to the old 8 rows per part (M4T03I-302 makes every part after the first 7 rows: the 63 parts the test
expected refused at 504 rows change 8 + 62 x 7 = 442 rows and were accepted) and FLAKE25-R-102's mutant rm5 surviving (case 3 evicted before the snapshot). Fix 1 (Pi, tests only): the
test measures the first part (8 rows, the object's registration included) and each further part (7, pinned), and
derives the bounds next to the 500-row limit (71 parts = 498 rows accepted, 72 = 504 and 100 = 701 refused); case 3
snapshots first, then evicts, then ends (rm5, rm6, rm7 killed).

## Round 1 half A (agy): PASS

The red cells of the three product fixes reproduced on the red commit; whole `persistence::public` 37,
`host::public_stream` 28 (3 ignored), `host::runner` 4; 4 of its 5 mutants killed; M4T03I-302's paths 1-3 keep their
metadata (its path 4 was a probe setup error, not a product defect).
- LOW17-R-100 (medium): the R-355 test has no no-`Busy` negative and asserts only `diagnostics >= 1`; mutant M2b
  (backpressure recorded on every fallback) survives the whole module.
- LOW17-R-101 (low): the backpressure diagnostics are committed before the per-part fallback stores (order).
- LOW17-R-102 (low): `executor_lost` drops its `PublicEndGap`; `public::interrupted` writes no gap when no part
  committed.

## Round 1 half B (Claude): PASS

The row-bound recalibration is not a loosening (72 parts refused at 504 rows, the tightest 7-row step); R-102's three
cases pin the guards (rm5, rm6, rm7 killed).
- LOW17-R-150 (medium): the history-cost guard flags only `SCAN ` plan lines; a min/max loop without an index is a
  `SEARCH <alias>` line with no `USING` (mutant r400sub passes).
- LOW17-R-151 (low): `first_part_rows == 8` not pinned (mutant reg4).
- LOW17-R-152 (low): the `ui::insert_live` literal extraction in `group_path_sql` adds no statement.
- LOW17-R-153 (low): hold.rs statement text, outside the package's files.
- LOW17-R-154 (low): the `unmetered_rows` runtime backstop is not pinned (mutant nounmetered).
- LOW17-R-155 (low): FLAKE25-R-101's second option (fix `first_dropped_offset` in `ended()`).

## Fix 2 (Pi, tests only), lead-checked

Round 1 passes (no critical/high); the two mediums and three cheap lows of the same files were fixed by Pi, the
non-Claude author, and lead-checked without another round (docs/19 审查收敛).
- R-100: the R-355 test asserts exactly two diagnostics, each with `attempt_id`, `role_epoch` and a `blocked_ms` of at
  least the 50 ms backoff, and both parts stored; new negative
  `test_064_05_c5sse_r355_non_busy_fallback_without_busy_records_zero_backpressure` (0 diagnostics, both parts stored)
  kills M2b.
- R-150: the guard also flags `SEARCH` lines without ` USING `; the 28 statements give no hit; kills r400sub.
- R-151: `first_part_rows == 8` pinned; kills reg4. R-152: the dead literal scan removed; the group path's registered
  statements asserted present in `query_sql::REGISTER`, their plans covered by the registered-plan test.
- R-154: new `test_064_05_group_backstop_refuses_unmetered_rows` (a TEMP trigger adds an unmetered row; `native_group`
  returns `BatchLimit { unmetered_rows > 0 }` and nothing is committed); kills nounmetered.

Lead check: the fix diff touches the two test files only (163+/15-), no product line; every existing assertion kept or
tightened (the list in the fix 2 report); the four mutants survived the reviewers' runs before and are killed by the
named tests at the fix head.

## Lead decisions

- Round 1 passes; fix 2 accepted by the lead check; no further round.
- Backlog (M4 low backlog): LOW17-R-101 (a product order change; its own package and review), R-102, R-153, R-155
  with FLAKE25-R-101 (stays a decision with both options).

## Verification (self-test, not acceptance; no live agent started)

- Developer run 1: red cells failed for the stated reasons (M4T03I-302, R-355, R-454); green; static 0; bundle 1704
  OK (3 skipped) before each of the two commits (lane 2).
- Completion run (one slot session): 23 cells; whole `persistence::public` 36/1 failed (the row-bound test, fixed by
  fix 1), `host::public_stream` 28/3 ignored, `host::runner` 4; the item tests green; mutants as listed in its report.
- Fix 1: green cells, rm5/rm6/rm7 and the 8-row mutant killed; bundle 1704 OK (3 skipped).
- Fix 2: fmt, clippy, static 0; bundle 1704 OK (3 skipped, lane 2); slot cells: five green, four mutants killed,
  whole `persistence::public` 38 passed, `host::public_stream` 29 passed (3 ignored). Evidence
  `.hoh-dev/self-tests/m4-low17/` of the worktree, moved to `.hoh-dev/worktree-evidence/m4-low17/` after the merge.
- Reviewers: `.hoh-dev/m4-low17/review-a-agy-evidence/`, `.hoh-dev/m4-low17/review-b-claude-evidence/`.
- Record commit: bundle and pre-pr, see the PR.

## Commits (cite by subject)

- M4: low17 red: add failing tests and guards for M4T03I-302, C5SSE-R-355, C5SSE-R-454, FLAKE25-R-102, C5SSE-R-400, C5SSE-R-402, C5SSE-R-500, C5SSE-R-501 (REQ-011, REQ-014, REQ-064)
- M4: low17 M4T03I-302 C5SSE-R-355 C5SSE-R-454: drop redundant ui_object_metadata write, record backpressure on Busy->non-Busy fallback, reconcile on public_drain_lost (REQ-011, REQ-014, REQ-064)
- M4: low17 fix1: the shared-object row bound follows the per-part row count after M4T03I-302; R-102 case 3 evicts between the snapshot and the end (REQ-011, REQ-064)
- M4: low17 fix2: tighten R-355/R-400/shared-object/unmetered-rows tests and drop dead insert_live literal scan (LOW17-R-100, R-150..152, R-154) (REQ-011, REQ-064)
- M4: low17 review record (REQ-011, REQ-014, REQ-064)

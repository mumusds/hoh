# Review record: M4 low package 13 (CR-046 mutant evidence, the S2a recheck count, the budget star-read guard)

## Low package 13 (lead summary)

Scope: the 3 items of package P-A15 of the M4 low inventory (`.hoh-dev/evidence/m4-low-inventory/inventory.md`),
branch `task/M4-low13` from main 68a686c2 ("M4: DC-CR046-TYPED S5 review record"), after typed S5 merged:
- **BATCH10-R-100:** run the batch10 reviewer's prebuilt runtime mutants M1, M3, M4, M5, M7 and M2b against the
  CR-046 guards.
- **BATCH10-R-101 (REQ-013, REQ-014):** the recheck mode of `scripts/dev/cr046_s2a_sql_compare.py` asserts the
  OUTSIDE count.
- **CR056-R-106 (REQ-023, AC-023-01):** the budget call-site guard `crates/hoh-app/tests/m3t10_fixes/budget_sites.rs`
  refuses star reads of budgets (`b.*`, `*, kind`, `main.budgets`, `"budgets"`), and `product()` handles a
  `#[cfg(test)]` on a brace-less match arm.

| Role | Agent | Work |
|---|---|---|
| Developer | Claude | run 1 (the three items) |
| Reviewer, round 1 | agy (not the author) | LOW13-R-100..199, frozen read-only worktree `hoh-wt/m4-low13-review` |
| Fixer | agy (not the author; it wrote the findings) | fix 1 (LOW13-R-100..R-102) and fix 1b (LOW13-LC-1) |
| Lead check | lead | the fix 1 and fix 1b diffs; non-Claude fixer, so no further review round |

One reviewer: the diff touches one test guard file and one dev script with its test. It deletes no files and
changes no process lifetime, concurrency or getRun TCB file (docs/19).

What run 1 delivered (per-item record: the worktree's `.hoh-dev/self-tests/m4-low13/items.md`; each item was first
checked to still apply on the tree):
- **BATCH10-R-100, evidence only (no commit):** the prebuilt binaries were gone with the batch10 reviewer's export
  directory (removed 2026-12-07), so the developer rebuilt the mutants on this tree from the recipes in
  `harness/mutants.sh` and ran them in one slot session (cells under Verification).
  - M1, M3, M4 and M5 killed.
  - **M2b not applicable:** the type system refuses it (E0308 at `crates/hoh-core/src/persistence/commands.rs:1089`:
    getRun passes `&GetRunTx`, not `&Connection`).
  - **M7 not applicable:** its site no longer exists. The literal moved to the `ReadSql::StatusLastAcceptedCandidate`
    arm (`read_sql.rs:606`) in "M4: DC-CR046-TYPED S3 red STEP 0 budget guard cases". An extra M7r makes the same
    LIMIT 1 -> 2 change on the relocated arm; it is killed.
  - **LOW13-OBS-1 (info):** the batch10 review attributed M1 and M7 to the text guard
    `cr046e_get_run_statement_texts_are_listed`. Since typed S3 that guard lists variants, not texts, and stays green on
    M1 and M7r. G3 (`cr046_typed_lists_are_the_read_registry`) and G4
    (`s3_cr046_get_run_stream_has_no_unlisted_statement`) in ui_queries kill them. No guard gap.
- **BATCH10-R-101, fixed red-first** (`cr046_s2a_sql_compare.py:278-296,380`): a recheck without `--outside N` fails,
  and `--outside N` must equal the number of ReadSql variants added outside S2a. The existing case at test line 80 now
  states each case's true count and expects its own reason (`assertRaisesRegex`). Red: "AssertionError not raised"
  and "unrecognized arguments: --outside 3".
- **CR056-R-106, fixed red-first** (`budget_sites.rs`):
  - the star check refuses `b.*`, `*, kind`, `main.budgets`, `"budgets"`, a JOIN and a comma join (N11-N17; the comma
    join is one form more than the brief listed). Red: N11-N17 "CR056 Nxx: escaped audit".
  - in `product()`, a `#[cfg(test)]` element that does not start with an item or statement keyword (`ITEM_STARTS`,
    `first_word`), such as a match arm or an enum variant, ends at its depth-0 comma and no longer swallows the next
    braced product arm. Red: `cfg_test_list_element_ends_at_its_comma` fails 'product text "SELECT limit_value FROM
    budgets" missing'.
  - P3 (a star read of another table) is the positive control and passes on red. The real-tree test
    `test_023_01_dc_budget_call_sites_use_one_view` stays green.
- **LOW13-OOS-1 (low, out of scope, reported):** `without_test_items` in
  `crates/hoh-core/src/persistence/query_sql/tests/call_chain.rs:99-123` blanks the next braced product arm after a
  brace-less `#[cfg(test)]` match arm, the same class as CR056-R-106 part 2. Found by reading; no such arm exists on
  today's tree. The reviewer confirmed it by reading.

| Round | Reviewer | Diff | Verdict |
|---|---|---|---|
| 1 | agy, LOW13-R-100..199 | 68a686c23..b3e88d22f (3 commits, 3 files) | PASS, no critical/high; mediums R-100..R-102, lows R-103, R-104 |

| Finding | Severity | Finding in short | Disposition |
|---|---|---|---|
| LOW13-R-100 | medium | `star_budget_read` binds a star to the nearest substring "select" | fixed in fix 1 (statement rule), lead-checked |
| LOW13-R-101 | medium | comments, parens, quotes, `;` in a literal and Rust escapes split the tokens | fixed in fix 1 (statement rule), lead-checked |
| LOW13-R-102 | medium | the `ITEM_STARTS` / `first_word` path has no test | fixed in fix 1 (two test-gap tests), lead-checked |
| LOW13-R-103 | low | `product()` list-element edge cases, none on today's tree | M4 low backlog |
| LOW13-R-104 | low | M4's query_sql cell in the developer's evidence | record correction only (stated below) |
| LOW13-LC-1 | medium | the lead check of fix 1: a loosening for SQL split over adjacent literal pieces | fixed in fix 1b, lead-checked, accepted |

Round 1 findings:
- **LOW13-R-100 (medium):** `star_budget_read` (`budget_sites.rs:220-242`) bound a star to `sql[..at].rfind("select")`
  on whitespace-stripped text, with no paren depth or word boundary. Derived tables
  (`FROM (SELECT ...) r JOIN budgets b` and its comma-join form), a scalar subquery in the select list and identifiers
  containing "select" (`t.selected = 1`, `AS selected`) escaped. SQLite runs each and returns the budget amount columns.
- **LOW13-R-101 (medium):** SQL comments between tokens (`/* keep */`, `-- note\n`), a parenthesized table
  (`FROM (budgets)`), a single-quoted `'budgets'`, a `;` inside a SQL literal and Rust `\n` / `\t` escapes (the `:273`
  normalization drops `\` and keeps `n`) escaped the guard.
- **LOW13-R-102 (medium):** the new `ITEM_STARTS` / `first_word` path had no test: the reviewer's mutants R4_miss_fn
  (drop "fn") and R7_drop_element_flag (drop `element &&`) passed all 31 budget_sites tests.
- **LOW13-R-103 (low):** `product()` list-element edge cases, none on today's tree. Weak keywords `union` and
  `macro_rules` used as match-arm patterns still swallow the next braced arm (behaviour from before the diff). A
  trailing `#[cfg(test)]` element with no comma and `#[cfg(test)] pub field: u8,` fail closed with "unbalanced test
  item". Braced patterns and generic commas in a `#[cfg(test)]` element leak test text into the product text.
- **LOW13-R-104 (low):** the developer's M4 query_sql cell (69/2) was an artifact of a binary/disk mismatch (below).
- The reviewer confirmed BATCH10-R-101 as strictly tighter (no old assertion weakened), the BATCH10-R-100 claim
  (M1, M4, M7r killed by G3/G4; M2b refused by rustc), that no pre-diff refusal became an acceptance and that
  `product()` removes strictly less text, and LOW13-OOS-1.

## Lead decisions

Recorded in `.hoh-dev/m4-low13/lead-decisions.md`; the briefs are `.hoh-dev/dev-tasks/m4-low13-claude.json`,
`m4-low13-fix1-agy.json` and `m4-low13-fix1b-agy.json`.

- **Plan:** for every item, first verify on the tree that it still applies; then fix red-first, or record already
  fixed / not applicable (with evidence) / needs a decision. Guards only get stricter: the real tree stays green, and
  a guard that would fail on the real tree is a finding, not a reason to relax it.
- **Run 1 (Claude) accepted.** Process deviation, accepted for this run: the developer created temporary git
  worktrees of each state's exact tree in its own mktemp dir, so that three bundle-lane waits could overlap. It removed
  them by exact path (`git worktree list` shows none left), committed each state with `read-tree` after its static and
  bundle passed, and checked the tree id. A first lane wait was killed by the 10-minute harness limit while still
  queued. "One writer" held: the branch worktree only has the developer's commits.
- **LOW13-OOS-1:** to the M4 low backlog; low 12 fix1 is told to make no other change.
- **Round 1 passes** (docs/19: no critical/high, every medium handled):
  - **LOW13-R-100 + R-101: fix, one rule instead of more positions.** Normalize for this check (lower case; Rust
    `\n`, `\t`, `\r` escapes and a line continuation to a space; SQL comments removed; quotes, brackets and parens as
    separators) and tokenize with word boundaries. Refuse a statement in which the word budgets is read (after from,
    join, a comma or `main.`) and a star projection (`*` or `<alias>.*`) appears in a select list of the same
    statement at any depth. Every escape the reviewer probed becomes a negative test, red first; every current
    negative stays refused; the real tree stays green. Stated limit (doc comment): SQL assembled by `format!` /
    `concat!` pieces is outside a text guard.
  - **LOW13-R-102: fix.** Tests for a `#[cfg(test)] fn helper<A, B>()` and a `#[cfg(test)]` item with a two-bound
    `where` clause, each holding budget SQL and followed by a product item that must stay; R4_miss_fn and
    R7_drop_element_flag killed by name.
  - **LOW13-R-103:** to the M4 low backlog.
  - **LOW13-R-104, record correction, stated here:** the developer's mutant table (`items.md`,
    `slot-a/M4-core-query_sql.log`) gives M4's hoh-core query_sql cell as 69/2, killed by
    `cr046e_get_run_statement_texts_are_listed` and `cr046e_amendment2_the_text_guard_fails_closed_on_every_bypass_form`.
    That cell ran the M4 binary with the clean `activity_projection.rs` restored on disk, under a guard that reads the
    source. With M4's diff on disk, the reviewer's run gives query_sql 71/0 (as for M1 and M7r: `listed_texts()` at
    `call_chain.rs:2003` reads `ReadSql::ALL`). M4 is killed by activity_projection (11/1) and ui_queries s3_one_h
    (8/4, G3/G4). The verdict (M4 killed, no guard gap) stands; the killing tests are corrected.
- **Fix 1 (agy),** commits "M4: low13 fix1 red: 14 SQL star-read escapes and Rust escape tests (LOW13-R-100, R-101)
  (REQ-023)" and "M4: low13 fix1 statement star-read guard and cfg(test) item comma coverage (LOW13-R-100, R-101,
  R-102) (REQ-023)", `budget_sites.rs` only:
  - 16 negatives (the reviewer's SQL escapes and the Rust escape cases), each red on the round-1 head for "budget
    mutant escaped audit";
  - `star_budget_read` now applies the statement rule to each Rust string literal of the product source; the `:273`
    normalization used by the other inventory checks is unchanged; the doc comment states the limit;
  - the green commit also adds `test_023_01_low13_r101_rust_line_continuation` and the two LOW13-R-102 tests.
- **Lead check of fix 1:**
  - The 16 red tests' bodies and the shared helpers `cr056_r106_raw_refused` / `cr056_r106_refused` are
    byte-identical between the red and the green commit. The green deletes only guard code (the old body of
    `star_budget_read` and audit's variable naming); no existing test or assertion changed. OK.
  - LOW13-R-102's two tests are test-gap tests (no red expected): accepted; they kill R4_miss_fn and
    R7_drop_element_flag.
  - **LOW13-LC-1 (medium, a loosening against the ruling's "stricter only"):** the new check inspects each string
    literal on its own (`rust_string_literals(..).find_map`). The old check ran on audit's whole product text with
    whitespace, `\` and quotes removed, so SQL split over adjacent literal pieces of one call, such as
    `concat!("SELECT * ", "FROM budgets")` or `format!("SELECT * {}", "FROM budgets")`, became
    `concat!(select*,frombudgets)` and was refused. The new check sees the pieces apart and accepts both. The
    ruling's stated limit named what stays out of reach; it did not license dropping refusals the old check had.
    Fix 1b (agy): keep the old whole-text check byte-identical but for its name (`legacy_star_budget_read`, on the same
    stripped text) and refuse when either check refuses (new ∪ old, as low 12 did); red first with adjacent-piece
    negatives; amend the doc comment's limit; and show whether `test_023_01_low13_r101_rust_line_continuation` was red
    on the round-1 head.
- **Fix 1b (agy),** commits "M4: low13 fix1b red: star reads split over adjacent literal pieces (LOW13-LC-1)
  (REQ-023)" and "M4: low13 fix1b the legacy whole-text star check stays beside the statement rule (LOW13-LC-1)
  (REQ-023)", `budget_sites.rs` only (+72/-3 over fix 1):
  - five negatives `test_023_01_low13_lc1_*` (`concat!` and `format!` forms with `*`, `b.*`, a JOIN, and `main.`
    split from `budgets`). The brief's `concat!("SELECT b.* ", "FROM main.budgets b")` was already refused on the fix 1
    head by the separate `main.budgets` window of `star_budget_read_sql` (a slot probe: refused as "main.budgets"), so
    the fixer split the pieces between `main.` and `budgets` to make that test red;
  - audit refuses on `star_budget_read(..).or_else(|| legacy_star_budget_read(&text))` (`budget_sites.rs:850`); the
    doc comment now says that SQL pieces assembled across separate items or at runtime stay outside a text guard.
- **Lead check of fix 1b: ACCEPTED.**
  - The five `test_023_01_low13_lc1_*` bodies are byte-identical between the red and the green commit.
  - `legacy_star_budget_read`'s body is byte-identical to the round-1 head's `star_budget_read` body (diff empty) and
    runs on the same stripped, statement-removed text as at the base; audit refuses when either check refuses.
  - The doc comment's limit names what stays outside.
  - Runs under Verification.
  - **Requirement 3:** `test_023_01_low13_r101_rust_line_continuation` is NOT red on the round-1 head b3e88d22f (rc 0,
    1 passed): the old whole-text check refused it as "star read of budgets (frombudgets)", because `:273` strips
    whitespace and `\`. It is a regression pin for the new statement rule, not a red test.

## Rebase

The lead rebased the branch on 2026-12-12 from main 68a686c2 ("M4: DC-CR046-TYPED S5 review record") onto main at
"M4: low11 review record (REQ-014, REQ-053)", with no conflicts: range-diff 7 of 7 "=", 3 files, +1031/-21.

## Verification (self-test, not acceptance; layer: product)

- **Developer, run 1** (logs in the worktree's `.hoh-dev/self-tests/m4-low13/`):
  - static.sh exit 0 on the red state (and again after N17 was added), the R-101 green state and the final state;
  - bundle lane exit 0 on each of the three committed trees, 1526 tests, OK (skipped=3); the final tree equals the
    head's tree;
  - whole targets: m3t10 113 passed, 1 ignored; the CR-046 script tests 18 OK;
  - end to end, `cr046_s2a_sql_compare.py 90fb0990 8507d6c5`: no count exit 1, `--outside 62` exit 0, `--outside 61`
    exit 1;
  - mutant cells, slot session A (`slot-a/slot.txt`): base activity_projection 12/0, query_sql 71/0, s3_one_h 12/0,
    m4t06_s4 13/0. M1: activity_projection 10/2, s3_one_h 6/6. M3: activity_projection 11/1
    (`every_read_of_the_module_is_measured`). M4: activity_projection 11/1, s3_one_h 8/4 (its query_sql cell:
    LOW13-R-104). M5: query_sql 68/3 (the three G2 template tests). M7r: s3_one_h 8/4. M2b's build exited 101
    (refused by the compiler);
  - 8 of 30 single-test iteration runs used.
- **Reviewer, round 1** (evidence `.hoh-dev/m4-low13/review-agy-evidence/`):
  - one batched slot session: budget_sites 31/0, m3t10 113/0/1, activity_projection 12/0, query_sql 71/0,
    s3_one_h 12/0 on the frozen head;
  - M1, M4 and M7r rebuilt from the developer's recipe and re-run with each diff on disk: M1 activity_projection 10/2,
    s3_one_h 6/6; M4 activity_projection 11/1, s3_one_h 8/4; M7r s3_one_h 8/4; query_sql 71/0 and m4t06_s4 13/0
    stay green. M2b's build is refused by rustc (E0308 at `commands.rs:1089`);
  - the reviewer's mutants on `budget_sites.rs`: R1_drop_join, R2_drop_dquote, R3_any_comma, R5_drop_main and
    R6_drop_comma_join killed; R4_miss_fn and R7_drop_element_flag survived (LOW13-R-102);
  - probes: 22 SQLite checks, 11 `product()` checks and 4 newline/rustc checks: 14 SQL escapes, 2 weak-keyword
    swallows, 3 fail-closed errors, 3 test-text leaks;
  - bundle lane: the CR-046 script tests 18 OK; the end-to-end cells exit 1 / 0 / 1 as expected.
  - The reviewer's own bundle runs are not counted as passes (the bundle passes of record are the developer's and the
    fixers' on each committed tree): on the read-only worktree, 1526 ran with 1 failure and 236 errors (the reviewer
    attributes the 236 PermissionErrors to the read-only tree: `shutil.copytree` kept 0444; the same read-only-copy
    class is the backlog item BUNDLE-SCRATCH-RO); on its writable export, 4 `test_m4measure` tests errored, which
    passed in the worktree run.
- **Fixer, fix 1** (logs under `fix1/`): red 16/16 exit 101 on the round-1 head for "budget mutant escaped audit";
  green budget_sites 50/0; m3t10 whole 132/0/1; five mutants killed: R4_miss_fn (49/1), R7_drop_element_flag (48/2),
  M_norm_dropped (44/6), M_word_boundary_dropped (48/2), M_depth_ignored (46/4). static.sh exit 0 on red and green
  (the first green run exited 101 on `clippy::unwrap_used` / `expect_used`; replaced by `let ... else`, rerun 0);
  bundle lane exit 0 on the red and the green tree (1526 tests, OK, skipped=3).
- **Fixer, fix 1b** (logs under `fix1b/`): red 5/5 exit 101 on the fix 1 head for "budget mutant escaped audit";
  green budget_sites 55/0; M_drop_legacy (drop the legacy pass) killed by exactly the five lc1 tests (50/5); m3t10
  whole 137/0/1; the requirement-3 build of the round-1 head with only the line-continuation test exit 0 (1 passed);
  static.sh exit 0 and bundle lane 2 exit 0 (1526 tests, OK, skipped=3) on the red and the green tree.
- Reports: `.hoh-dev/m4-low13/developer-claude-final.txt`, `review-agy-final.txt` (prompt `review-agy-prompt.md`,
  evidence `review-agy-evidence/`), `fix1-agy-final.txt`, `fix1b-agy-final.txt`, `lead-decisions.md`. Self-tests are
  under the worktree's `.hoh-dev/self-tests/m4-low13/` (items.md, slot-a/, mutants/, fix1/, fix1b/).

## Commits (cite by subject; the rebase merge rewrites hashes)

- M4: low13 red: S2a recheck OUTSIDE count, budget star reads and cfg(test) list elements (REQ-013, REQ-014, REQ-023)
- M4: low13 BATCH10-R-101: the S2a recheck asserts its OUTSIDE count (REQ-013, REQ-014)
- M4: low13 CR056-R-106: refuse star reads of budgets and end a cfg(test) list element at its comma (REQ-023)
- M4: low13 fix1 red: 14 SQL star-read escapes and Rust escape tests (LOW13-R-100, R-101) (REQ-023)
- M4: low13 fix1 statement star-read guard and cfg(test) item comma coverage (LOW13-R-100, R-101, R-102) (REQ-023)
- M4: low13 fix1b red: star reads split over adjacent literal pieces (LOW13-LC-1) (REQ-023)
- M4: low13 fix1b the legacy whole-text star check stays beside the statement rule (LOW13-LC-1) (REQ-023)

## Pre-PR

The formal checks run at the milestone. pre-pr runs on the record commit before the PR.

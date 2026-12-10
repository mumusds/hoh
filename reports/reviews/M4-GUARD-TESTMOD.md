# Review record: GUARD-TESTMOD (one source-tree classifier for the source guards' test-code rule; CR-058)

## Lead summary

Scope (REQ-062, REQ-015): the source guards that read "product source" used to exclude test code only by the file name
`tests.rs` and by an inline `#[cfg(test)]\nmod tests {`. A test module declared out of line under another name
(`#[cfg(test)] mod style_tests;`, `mouse_tests`, `ui/cr046.rs`, ...) and every file under a test module's directory were
read as product code, so a test that writes a guarded literal made the guard fail (T08-S2's developer pre-pr:
`the_recovery_facts_are_named_only_by_their_module` reported `crates/hoh-client/src/tui/style_tests.rs`). CR-058 gives
every walker one classifier: a `.rs` file is test code only when it is compiled only under `cfg(test)`, and the
classifier fails closed, naming file:line, wherever it cannot follow the declarations rustc would follow.

Developer: Claude (the original slice). Fixer: Grok (fix rounds 1-4). Reviewer: Pi, rounds 1-4. Pi wrote nothing, so
it is not an author; the owner rule of 2026-12-09 holds (the reviewer differs from every author). The lead checked fix
round 4, whose fixer is not Claude.

What was delivered:
- One implementation, `crates/hoh-core/src/source_tree.rs`, compiled only under `cfg(test)`, with byte-identical copies
  in `crates/hoh-app/src/host/source_tree.rs` and `crates/hoh-app/tests/common/source_tree.rs` (CIRF-53 precedent;
  `guard_testmod_the_classifier_copies_are_the_same_bytes` fails if one copy changes alone).
- Every source walker (hold, need, admission, public, results, call_chain, completeness, the spawn scan, the hook
  guard, the acceptance-producer guard, the budget sites) reads its product files through `product_files` and is split
  into a walker and its check, so a fixture tree takes the same path as the real tree. Real-tree assertions, allow
  lists, counts and messages are unchanged.
- The rule, after four design corrections:
  - a module declared with a test-implying cfg is test code; one declared without a test cfg keeps its file and
    directory product, even beside a test declaration (fix 1);
  - the classifier never drops a declaration: an out-of-line `mod` it cannot place and an `include!` in code are errors
    (DC-GTM-1, fix 2);
  - the lexer follows the Rust 2024 grammar for comments, literals and raw identifiers, or fails closed (DC-GTM-2,
    fix 3);
  - one front end reads every file: BOM and shebang at byte 0, Pattern_White_Space, attributes as token sequences, and
    every `mod` followed by an identifier and `;` or a brace, else an error naming file:line (DC-GTM-3, fix 4).
- On the real tree 29 files moved from "product" to "test code" on the base the rounds reviewed; the product sets are
  otherwise unchanged (hoh-core 162, hoh-app 43, hoh-agents 31, hoh-client 48 product lines). After the final rebase
  the real tree has 30 moved files and 50 hoh-client product files, only from files main gained (see "Rebase").
- Named limits, not loosening (CR-058 "不放宽"): `tests.rs` stays test code by name only (GTM-R-202); an `include!` inside
  test code is refused (GTM-R-304); proc-macro generated modules are out of reach.

| Round | Reviewer | Diff | Verdict |
|---|---|---|---|
| 1 | Pi, GTM-R-100..199 (attempt 74612e29) | the slice (red, green, CR draft) | PASS, no critical or high. Two mediums, R-100 and R-102. |
| 2 | Pi, GTM-R-200..299 (attempt 55fc5e8a) | fix 1 (it changed the design, so a round, not a lead check) | PASS. Medium R-200, the second instance of the class; DC-GTM-1. |
| 3 | Pi, GTM-R-300..399 (attempt a3f16064) | fix 2 | PASS. Medium R-300, the third instance; DC-GTM-2. |
| 4 (cap) | Pi, GTM-R-400..499 (attempt 7f96a713) | fix 3 | PASS. Mediums R-400..R-403, instances 4-7; DC-GTM-3; fix 4 lead-checked. |
| rebase | Pi, GTM-R-500..599 (attempt fbb6725a) | the conflict resolution of the final rebase | PASS. Lows R-500..R-502. |

Findings and dispositions (lead decisions in `.hoh-dev/guard-testmod/r1-lead-decisions.md`):
- **Round 1.**
  - R-100 (medium): a module declared under both a test cfg and a non-test cfg was test code, though rustc compiles it
    in a normal build. Fixed in fix 1, red first.
  - R-101 (low, same class): a `mod tests` without a test cfg excluded its directory. Fixed with R-100.
  - R-102 (medium): no test pinned that each walker returns the classifier's error and reads exactly its product set;
    mutants R4/R5 survived. Fixed: one test per walker.
  - R-103 (low, assert the moved list): M4 low backlog (needs a stable assertion, not an exact list).
  - R-104 (low, typed S3's G6 keeps its own filter): M4 low backlog; G6 moves onto the shared classifier once typed S3
    and this slice are both on main.
  - R-105 (low, CR commit references stale after a rebase): handled at approval; branch commits are cited by subject.
- **Round 2.** R-200 (medium): a product `mod foo;` inside a `macro_rules!` body was dropped, so beside
  `#[cfg(test)] mod foo;` product code escaped (rustc compiles it). This was the second instance of the class "a
  declaration the classifier does not see lets product code escape", so per docs/19 the design correction came first
  (DC-GTM-1). R-201 (three classifier mutants survived) was fixed in fix 2. R-205 and R-206 were CR text.
- **Round 3.** R-300 (medium): the lexer did not know the raw C string `cr#"..."`. Its quotes were read as two plain
  strings, which hid every declaration in between. Third instance; DC-GTM-2. R-301 and R-302 (mutants that survived)
  and R-303 (CR wording) were fixed in fix 3; R-304 is a named fail-closed limit; R-305 was answered by DC-GTM-2 (5).
- **Round 4 (the cap).** These were instances 4-7 of the class, none of them on the real tree, each with rustc 1.99.1
  ground truth per fixture:
  - R-400: a shebang line read as code;
  - R-401: ASCII-only whitespace;
  - R-402: a `mod` not followed by an identifier;
  - R-403: attributes matched as text.

  The round passed under the cap rule. DC-GTM-3 (one front end, the Reference's lexical rules for every reader) came
  before fix 4. The lows R-404..R-406 were fixed in the same round.

Fix round 4 lead check (Grok; red "M4: GUARD-TESTMOD fix4 red: one front end must read shebang, pattern whitespace, token
attributes and every mod", green "M4: GUARD-TESTMOD fix4 green: one token stream reads the reference input or fails
closed naming file:line"):
- **Pi's fixture battery** was re-run against its recorded rustc ground truth.
  - HOLE (rustc compiles a file the classifier calls test code): 26 to 0 in the main battery, 5 to 0 in the path
    battery, 0 in the dev battery.
  - New FALSE-ERROR cases (fixtures4 4 to 21, path 4 to 9): the lead grouped them by message. They are 9 `include!` in
    code, 9 `mod <name>` with a path attribute and 3 a `mod` not followed by an identifier, all designed refusals. None
    is a shape the real tree uses. The probe runner refuses any new HOLE and any new FALSE-ERROR that is not a designed
    refusal.
- **Real tree:** product sets unchanged; moved list 29, identical to round 1's.
- **Code:** the hold guard's literal-or-comment helper moved into `hold/tests.rs`, so the classifier keeps one token
  stream and has no dead code. The diff has no `allow`/`expect(dead_code)`. The three copies are byte-identical.
- **Slot session:** static 0; hoh-core lib 1548, hoh-client lib 534, hoh-app lib 336, host 50, verification 67, m3t10
  fixes 56, every guard test (28+2+2+2+2) and the moved-list test. 43 mutants were rebuilt on the new base: 42 were
  killed, including the four DC-GTM-3 mutants. hold-R5 survives by design, as in every round. The bundle ran 1458 tests,
  OK. The red slot was RED_PHASE_OK.
- Accepted; no further round.

CR-058: approved by the CTO under CR-003 D1. Four Pi rounds found no critical or high finding, and the "不放宽" section
names the limits. No locked file changes and there is no relock (precedents CR-020, CR-034, CR-051, CR-053).

## Rebase

The branch was rebased onto main before round 2 (onto "M4: serde, serde_core and serde_derive 1.0.229 were yanked
upstream: the lock moves them to 1.0.230 (REQ-062)", range-diff "="). The final rebase, onto "M4: DC-CR046-TYPED S3
review record: pre-pr runs 1-2, DC-TS3-G6DEBUG and its fix-diff round", stopped once:
- Commit 1 met two append/append conflicts, in `crates/hoh-core/src/persistence/query_sql/tests/call_chain.rs` and
  `crates/hoh-app/tests/m3t10_fixes/budget_sites.rs`. Main's typed S3 had added tests at the end of both files, where
  GUARD-TESTMOD adds its own.
- The resolution (a Claude session) keeps main's block byte for byte, then GUARD-TESTMOD's block byte for byte.
- Commit 1 shows "!" in the range-diff, for hunk headers and context only. Commits 2-11 are "=".
- The per-file and per-commit +/- lines are identical to those of the reviewed head.
- On the rebased tree, typed S3's guard G6 receives its files through GUARD-TESTMOD's `product_files`.

The author of the resolution is Claude, so Pi (not an author of any GUARD-TESTMOD commit) reviewed it, ids
GTM-R-500..599, report `.hoh-dev/guard-testmod/review5-pi-final.txt`. Verdict: PASS.
- Every line of both sides is present, unchanged and not duplicated. Main's 94 and 38 top-level items are all there,
  in order. No test of main was lost: hoh-core 1564 -> 1592 tests and hoh-app 1755 -> 1763, the new ones all
  `guard_testmod_*`.
- G6 covers what it covered on main. Main's walker and the classifier agree after G6's own filter: 96 = 96 files on
  both heads. A planted `Connection::open_in_memory` in a product file fails all 14 `dc_typed_g6_*` tests on both
  heads. A planted one in a cfg(test) module file is not counted on either head.
- Product sets on the rebased tree: hoh-core 162, hoh-app 43, hoh-agents 31 (unchanged). hoh-client went 48 -> 50 with
  `timeline/detail.rs` and `tui/app/timeline_view.rs`, both main's and declared without cfg. The moved list went
  29 -> 30 with `tui/app/timeline_input_tests.rs`, declared `#[cfg(test)]`.
- One slot session ran 34 cells:
  - hoh-core lib whole 1577 passed;
  - call_chain 26, budget_sites 22, `test_023_01_cr056_*` 14;
  - the GTM guards, and the hoh-app lib, host, verification and moved-list tests, all green;
  - the same tests with TMPDIR unset, green;
  - the red light of commits 1-11, as in the earlier rounds.

  Pi reports three of its own cells invalid because of its script, not the candidate: a mistyped name, a wrong
  expected count, and a cell that ran 0 tests (NOT_RUN). The tests those cells meant are green in the whole-target
  cells.

Dispositions:
- R-500 (low): CR-058's moved-file table and its line references describe the tree the CR was written on (29 files,
  hoh-client 48). This record states the rebased numbers above, and the table stays as the CR's dated snapshot.
- R-501 (low): G6 keeps its own test-module filter beside the classifier. The two agree on the real tree; they differ
  only on nested `all(all(test, ..), ..)`, where the classifier is stricter. This is GTM-R-104, already in the M4 low
  backlog.
- R-502 (low): main's other guards that read the same walkers no longer scan the four cfg(test) module files that the
  classifier moves out of hoh-core's persistence tree:
  - `spec_review/open.rs`;
  - `ui/audit.rs`;
  - `ui/cr046.rs`;
  - `ui/producers.rs`.

  Those guards are `global_problems`, `sql_outside_persistence_in`, the budget `audit` and `consult_writers`, and
  CR-056. All four files compile only under test, and this is CR-058's reviewed rule. They are listed here as the
  actual moved set for those guards.

Pi's process notes (recorded, not findings):
- Switching trees inside one private CARGO_TARGET_DIR let cargo report a stale binary as fresh. Pi checked all 22 of
  its binaries by their embedded manifest path. This is the known reason for one target directory per export.
- Pi created and at once removed an empty `/tmp/.x`, against its brief's "never /tmp".

## Verification

- Developer and fixer reports: `.hoh-dev/guard-testmod/developer-claude-final.txt`, `fix1-grok-final.txt` ..
  `fix4b-grok-final.txt`. Self-tests are under the worktree's `.hoh-dev/self-tests/guard-testmod/` (fix1/ .. fix4/,
  each with slot-red/ and slot-green/), moved to `.hoh-dev/worktree-evidence/guard-testmod/` after the merge.
- Reviews: `.hoh-dev/guard-testmod/review-pi-evidence/`, `review2-pi-evidence/`, `review3-pi-evidence/`,
  `review4-pi-evidence/`, `review4-pi-final.txt`; the attempt records named in the table.
- Rebase: `.hoh-dev/guard-testmod/rebase-claude-final.txt` (resolution session); its review
  `review5-pi-final.txt`, `review5-pi-evidence/`.
- Pre-pr runs on the commit that adds this record (result in the PR description).

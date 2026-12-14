# Review record: M4-T10 client slice (DC-T10-TRANSCRIPT: bounded transcript, paged Run history, priced rows)

## Lead summary

Slice: the TUI client part of M4-T10, under DC-T10-TRANSCRIPT. REQ-005, REQ-010 and REQ-064 (AC-064-02's client side).

Branch `task/M4-T10-client`, from main "M4-T05: toolstream C1: u8 joins the glyph inventory's numeric external constants (REQ-027)". It was rebased onto main "M4: low22 review
record (REQ-014)" before the first push, with all 16 commits unchanged in range-diff.

Developer: Codex (C1-C3 and fixes 1-4). Reviewers: agy (half A of every round) and Grok (half B). Neither wrote code
in this slice. Two complementary reviewers were used in every round because the slice changes concurrency (live
events while paging, asynchronous pages) and resource lifetime (body and metadata ledgers, eviction).

| Round | Half A (agy) | Half B (Grok) | Diff | Verdict |
|---|---|---|---|---|
| 1 | T10C-R-100..199: FAIL. High R-100 (a live event while browsing evicted history), R-101 (attempt rows at the Iteration layer missed; unbounded bootstrap), R-102 (palette index after the rebase). Medium R-103. Low R-104. | T10C-R-200..299: PASS. Mediums R-200 (= R-102) and R-201 (a summary over 4 MiB admitted). | C1..C3 | FAIL |
| 2 | T10C-R-300..349: FAIL. High R-300 (reading() over notice rows), R-301 (a gap straddled by the viewport is unreachable). Low R-302. | T10C-R-350..399: PASS. Medium R-350 (uncharged row text). Low R-351. | fix 1 | FAIL |
| 3 | T10C-R-400..449: FAIL. High R-400 (page installs evict interior rows), R-401 (gap-only viewport), R-402 (slot walk not de-duplicated). Medium R-403, R-404. | T10C-R-450..499: PASS. Low R-450. | fix 2, fix 2b | FAIL |
| 4 (cap) | T10C-R-500..549: PASS. H4-H6 and Amendment 1 verified; 20/20 mutants killed by the property test. Low R-500. | T10C-R-550..599: PASS. Medium R-550 (no test of a failed non-empty plan). | fix 3 | PASS |

## Design corrections (docs/19: the same class twice)

- **DC-T10-CLIENT-R2**, after round 2 (`.hoh-dev/m4t10/dc-t10-client-r2.md`). It addressed the history/viewport class
  (R-100, then R-300/R-301) and the body-ledger class (R-201, then R-350):
  - H1: the reading window is computed over transcript rows.
  - H2: one page-choice function and one eviction function, with invariants I1-I3.
  - H3: a proptest model over a fake E server.
  - B1: one charged row. B2: one cut. B3: a completeness test over the kinds table.
- **Ruling H2-LATE**, during fix 2. A page that arrives after the viewport moved is admitted only as its near-edge
  prefix. This ruling was later superseded by I4.
- **DC-T10-CLIENT-R3**, after round 3 (`.hoh-dev/m4t10/dc-t10-client-r3.md`), the class's third occurrence:
  - H4: one distance order I4 for every admission.
  - H5: I3 holds over every reachable viewport, and each message index is visited once.
  - H6: the model reaches every UI state and kills every named mutant itself.
  - Amendment 1 made I4 exact. Fix 3's first attempt had correctly stopped, because the strict wording contradicted
    two existing assertions. The amendment includes the lead's desk computation of every resident expectation. Two
    assertions were changed under the DC's ruling, each with its d values in the fix 3 commit and report.

## Fixes

| Fix | Commits | Content |
|---|---|---|
| 1 | "M4-T10: client fix1 red: reproduce live paging, binding and body budget regressions ..."; "M4-T10: client fix1: anchor history at the viewport, bound Focus and body bytes, select actions by label ..."; "M4-T10: client fix1: mark the summary prefix with existing client glyphs ..." | R-100..R-104, R-200, R-201 |
| 2 | "M4-T10: client fix2 red: exercise paging invariants and charged rows ..."; "M4-T10: client fix2: protect paging windows and price rendered rows ..."; "M4-T10: client fix2: route priced event results through outcome ..." | DC-R2 (H1-H3, B1-B3), R-300..R-302, R-350 |
| 2b | "M4-T10: client fix2b: document late-page protection for a moved viewport ..." | the H2-LATE doc sentence; the RSS diagnostic root cause |
| 3 | "M4-T10: client fix3 red: exercise distance, delayed pages and viewport reachability ..."; "M4-T10: client fix3: rank admissions by resident distance and keep gaps reachable ..." | DC-R3 H4-H6 with Amendment 1, R-400..R-404 |
| 4 | "M4-T10: client fix4: pin the failed-plan refusal and the I4 tie (T10C-R-550, T10C-R-500) ..." | tests only, see below |

Fix 3's evidence:
- 9 named reds and the property test were red; 19/19 named tests and the property test (256 cases, ChaCha seed
  [42; 32]) were green.
- 17/17 mutants were killed by the property test, and each also by a named test.
- Test counts: hoh-client lib 768, attach 53, focus_query 13, t10tx_pty 9, tui_pty 196, glyph inventory 35.

## Round 4 (the cap) and fix 4

Round 4 had no critical or high finding, so it passes. Under docs/19's round cap, its medium is fixed red-first and
checked by the lead without another round.

R-550 (medium) and R-500 (low, folded in because the fix is a test in the same file) were fixed by fix 4 (Codex). Only
`crates/hoh-client/src/tui/app/transcript_tests/paging/round3.rs` changed:
- `t10tx_failed_live_plan_preserves_residents_and_edges` and `t10tx_failed_page_plan_preserves_residents_and_edges`.
  The reviewer's mutant N2 survives the old paging module (15 passed) and fails both new tests (rc 101, "refused 10
  applied evictions: [(10, 1) .. (10, 8)]").
- `t10tx_i4_equal_distance_evicts_opposite_before_beyond`. The reviewer's mutant r4_m13 survives the 19 named tests
  and fails the new test (left `[(2, 1)]`, right `[(2, 4)]`).
- Green: paging 18 passed, row_budget 7 passed, glyph inventory 35 passed. Static and the bundle were green before the
  commit.

The lead's check read the logs in the worktree's `.hoh-dev/self-tests/m4t10/client/fix4/`. The diff is one test file;
each mutant log shows survival on the old suite and a kill by the new test; N2's patch matches the reviewer's
mutate.py definition.

## Deferred (M4 low backlog)

- R-302 is resolved by fix 2.
- R-351: three default-parallel tui_pty failures that pass with `--exact`.
- R-450: segment=true read two more event pages than the developer's records; a question, not a regression proof.
- The question_id receipt note from round 3 half B.

## RSS diagnostic (debug, not release acceptance)

The debug long-attach diagnostic samples the idle Host+TUI simultaneous peak against 150 MiB. On fix 3's head, round 4
half B measured all four groups under the limit. The smallest margin was 1,765,376 bytes, at N=96000 with
segment=true; fix 3's own run had 5,423,104. The TUI is flat at 45-47 MB, and the host process is the bulk at
103-109 MB.

This goes to the AC-064-02 RSS watch before M4 QA. The release measurement of AC-064-02 belongs to T10 S2-C/S4 with
the out-of-process host (T10C-RSS-01).

## Limits

- The paging and eviction rules are proven by the named tests and by a property model over a fake E server.
- The release-path numbers of AC-064-02 and AC-015-05 are not part of this slice. They are measured by T10 S2-C/S4.

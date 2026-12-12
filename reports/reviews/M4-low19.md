# Review record: M4 low package 19 (P-A4c: T11 S2-c judge rule-table lows)

## Lead summary

Package P-A4c of the M4 low backlog: S2C-R-550..556 (the verdict and parity seams of the public-streams live check) and
S2C2-FIX1-GUARD-RR, S2C2-FIX1-MEMBER (the judge's reuse count and the unrecognised-diagnostic member check). Slice:
`crates/hoh-app/tests/public_streams_live/**` (test-side judge, driver, verdict and parity of the live check), plus
`scripts/product/adapter_live.py` and `tests/bundle/test_live_adapter.py` for R-553..R-555. No product code. REQ-014,
REQ-006, REQ-011, REQ-027.

Branch `task/M4-low19` from main "M4: low15 review record (REQ-064)"; the lead folded the developer's unpublished
stand-in fix into its parent (tree identical; bundles on both folded commits) and rebased the branch onto main "M4: low17
review record (REQ-011, REQ-014, REQ-064)" before round 2 (range-diff 5/5 '=').

| Round | Reviewer, ids | Diff | Verdict |
|---|---|---|---|
| 1 | agy gemini-4-neon-high, LOW19-R-100..199 | the package (3 commits) | FAIL: high R-100, R-101, R-102; medium R-103; lows R-104, R-105 |
| 2 | agy gemini-4-neon-high, LOW19-R-200..299 | fix 1 (2 commits) | PASS: lows R-200, R-201 |

Authors: the package by Grok, fix 1 by Claude (a fresh session; Grok was busy). The reviewer is neither. One reviewer:
test-side judge rules with no file deletion, process lifetime or concurrency change.

## Round 1 (agy): FAIL

An 18-scenario base-against-head probe and a 184-case differential (no case looser than the base outside the ruled
direction) found:
- LOW19-R-100 (high): GUARD-RR's per-frame reuse count was broader than ruled: a reused frame on an UNTAINTED named
  block with no reuse gap was accepted (S05, S06).
- LOW19-R-101, LOW19-R-102 (high, one design): the member-leak check scrubbed revision numbers from the whole
  diagnostic, so a leaked number inside the reason could pass, and product-produced diagnostics (display version 2, a
  numeric 54) were mishandled.
- LOW19-R-103 (medium): `reused_offsets` did not mirror the product's insertion rule (agentMessage start and delta
  update the id state only behind a clean guard), and UNREVIEWED frames were counted twice.
- LOW19-R-104 (low): the Verdict privacy guard missed `pub(`.
- LOW19-R-105 (low) -> M4 low backlog: `adapter_live.py` accepts a self-cascade and a cascade 2-cycle as BLOCKED
  (stricter, not a loosening; changes a pre-existing fixture).

Lead rulings: a reused frame is exempt from its own reuse gap only where the product writes none ((a) a block already
tainted by an earlier gap; (b) a block-less kind, only with product citations); the leak check runs on the variable
reason clause only and the fixed template envelope is validated exactly against the product's template; no scrubbing
loop anywhere.

## Fix 1 (Claude) and round 2 (agy): PASS

Fix 1 adopted (b) with the product citations (block-less kinds write no reuse gap: `public_stream.rs:548-573`,
`:1059-1075`); `first_at` no longer counts a gapless frame on an untainted block (stricter); the envelope is exact
including `rev == mapping_revision`; the reuse state machine records agentMessage starts and deltas only behind a clean
guard and never as UNREVIEWED; the guard refuses `pub(`. Round 2 verified R-100..R-104 resolved against the product
citations; the red commit's 10 tests fail on the base for the stated reasons; the fixer's 10 mutants are killed; a
25-scenario differential across the base, round 1 and the head.
- LOW19-R-200 (low): two of the fix's tightenings have no killing unit test (the reviewer's mutants rv01 and rv02
  survive `judge::held`; the code is correct, shown by probes S19a, S19b, S20) -> M4 low backlog.
- LOW19-R-201 (low, pre-existing, stricter): `private_or_unmapped_native_frame` is counted without excluding reused
  offsets, so one legal shape is rejected (S24) -> M4 low backlog.

## Lead decisions

- Round 2 passes (no critical, high or medium); R-200 and R-201 deferred as lows; R-105 and the fixer's note
  LOW19-F1-N1 (S10's `judged()` false on the base too) are in the backlog.
- The fixer's flags: a leaf equal to an envelope token is accepted, which is the ruled design (nothing can hide outside
  the exact envelope); the old member test's bool check is carried by the envelope test (its mutant is killed).

## Verification (self-test, not acceptance; no live agent started)

- Package (Grok): `public_streams_live` non-ignored 211 passed, 1 ignored; `test_live_adapter` 109 OK; bundle 1717 OK on
  the final tree and on both folded intermediate commits (lane, `.hoh-dev/m4-low19/fold-bundles/`).
- Fix 1 (Claude): 10 mutants killed; `public_streams_live` 226 passed, 1 ignored; bundle 1717 OK on both commits.
- Round 2 (agy): `public_streams_live` whole 226 passed, 1 ignored; the 17 new and changed tests by full path; red 10/10
  on the red commit; mutants and probes above. Evidence `.hoh-dev/m4-low19/review-agy-evidence/`,
  `.hoh-dev/m4-low19/rereview-agy-evidence/`; developer logs `.hoh-dev/self-tests/m4-low19/` of the worktree (moved to
  `.hoh-dev/worktree-evidence/m4-low19/` after the merge).
- Record commit: bundle and pre-pr, see the PR.

## Commits (cite by subject)

- M4: low19 R-553 R-554 R-555: a fieldless BLOCKED or NOT_RUN passes through only for the driver's three check-level
  reasons and the shell's not-installed sentences, the stand-in uses a check-level reason, a driver-stopped FAIL keeps
  its detail on (a), and own or cascade causes must match the field (REQ-014, REQ-006, REQ-011)
- M4: low19 R-550 R-551 R-552 R-556: direct verdict calls cross the parity hook, Verdict fields are private, an (e)
  cause stays F's frame, and parity compares one hand-named middle set (REQ-014, REQ-006, REQ-011)
- M4: low19 S2C2-FIX1-GUARD-RR S2C2-FIX1-MEMBER: reuse is counted per frame, and an unrecognised diagnostic refuses
  every leaf except the words show, hide and block (REQ-014, REQ-006, REQ-011)
- M4: low19 fix1 red: the reviewer's scenarios S01, S03, S05-S07, S09-S14, S16, S17b and the exact envelope as judge
  tests; S05, S06, S09-S14, S16 and the envelope fail on b17a501b's judge (LOW19-R-100..103) (REQ-014, REQ-011, REQ-027)
- M4: low19 fix1: a reused frame is counted with its reuse gap or only where the product writes none (its block tainted
  by an earlier gap, or a block-less kind), the unrecognised diagnostic's envelope is the product's template exactly
  with the leak check on its reason clause only, the reuse state machine records agentMessage starts and deltas only
  behind a clean guard and is never unreviewed, and the Verdict privacy guard refuses pub( (LOW19-R-100..104) (REQ-014,
  REQ-011, REQ-027)
- M4: low19 review record (REQ-014, REQ-006, REQ-011, REQ-027)

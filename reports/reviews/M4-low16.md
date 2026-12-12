# Review record: M4 low package 16 (P-A3b: T11 S1-e/S1-f/S2-b3 hardening)

## Lead summary

Package P-A3b of the M4 low backlog: T11S1E-107, T11S1E-109, T11S1F-200, T11S1F-201, T11S1F-202, S2B3-R-304,
S2B3-R-351, FIX1-LIM-1 and the unnamed S1-b items (`reports/reviews/M4-T11-S1b.md` l.29, given the ids LOW16-S1B-1..3).
Slice: `crates/hoh-agents/src/compat/**`, `crates/hoh-agents/src/probe/**`, `docs/m4-native-public-streams.md` (the
sentences an item names), `tests/fixtures/protocol/record_faults.py` and its bundle test. Every item was first verified
on the tree, then fixed red-first or recorded with evidence. REQ-011, REQ-027, REQ-042.

| Item | Outcome |
|---|---|
| S2B3-R-351 | fixed: `display_decision` compares the normalised subgraph, so a decision nested in a `$ref` definition or on `ItemCompletedNotification` is seen |
| FIX1-LIM-1 | fixed: `record_faults.py`'s `case()` saves the frames before the pi isolation check |
| T11S1E-107, T11S1E-109 | documented (the items allow it): the block-key fallbacks without `uuid`/`message.id`, and one gap per tainted streaming block |
| LOW16-S1B-1, LOW16-S1B-2 | already fixed by T11 S1-c ("M4-T11: S1-c document the protocol family table and the S1-b recordings' family decisions (REQ-027, REQ-011)"; "M4-T11: S1-c protocol family table, public-stream case groups, schema_closed and family classification (REQ-027, REQ-011)") |
| T11S1F-200, T11S1F-201, T11S1F-202, S2B3-R-304, LOW16-S1B-3 | outside the slice (`public_stream.rs`, `product_public_streams/chain.rs`, `record.py`, `tools/agent_task.py`): back to the M4 low backlog |

Branch `task/M4-low16` from main "M4: low15 review record (REQ-064)"; rebased onto main "M4: low17 review record
(REQ-011, REQ-014, REQ-064)" before this record (range-diff 8/8 '='; main changed no file of the package). Files:
`crates/hoh-agents/src/probe/closed.rs`, `docs/m4-native-public-streams.md`, `tests/fixtures/protocol/record_faults.py`,
`tests/bundle/test_record_faults.py`.

| Round | Reviewer, ids | Diff | Verdict |
|---|---|---|---|
| 1 | Claude (fresh session), LOW16-R-100..199 | the package (3 commits) | FAIL: high R-100, medium R-101, lows R-102..107 |
| 2 | Claude (fresh session), LOW16-R-200..299 | fix 1 (3 commits) | PASS: medium R-200, lows R-201..203 |
| - | lead check (no further round) | fix 2 (2 commits) | ACCEPTED |

Authors: the code by Grok (package, fix 1, fix 2). The reviewers are fresh Claude sessions, not the author. One
reviewer per round: no file deletion, process lifetime or concurrency change.

## Round 1 (Claude): FAIL

- LOW16-R-100 (high): the new nested walk recursed once per followed `$ref`; a 5,000-definition chain that passes
  `json_values` and `draft7_well_formed` overflowed the hoh-schema thread's stack and aborted the host in release (rc
  134).
- LOW16-R-101 (medium): the edited T11S1B-102 test lost the good-report check (mutant pym4 survived).
- LOW16-R-104..107 (low, same files, fixed with them): the visited set untested (self and mutual refs); the docs
  sentence on member-name comparison stale and silent on what is not walked; two T11S1E sentences imprecise (rejected
  frames only; the second rejected frame counted in the aggregate); the pi report check passed as a closure attribute.
- LOW16-R-102, LOW16-R-103 (low) -> M4 low backlog: a decision behind a `$ref` to `ThreadItem` (or in its base members),
  and one named only in a nested `required`, are not seen. No regression: the base walked nothing nested, and the docs
  now name what is not walked (R-105).

## Fix 1 (Grok) and round 2 (Claude): PASS

Fix 1: the nested walk is an explicit stack with a REF_DEPTH bound per followed definition (red: rc 134 on the default
stack), self and mutual ref tests, the good-report subcases with the check after the save, the docs. Round 2 found R-100,
R-101 and R-104..107 resolved, no critical or high, and:
- LOW16-R-200 (medium): every stack frame copied the full path and all children were pushed at once (peak RSS 38.8 MB ->
  1.48 GB / 2.9 GB on inputs within `json_values` and `draft7_well_formed`; the M1T07R-50 memory bound).
- LOW16-R-201 (low): each step re-normalised the definition. LOW16-R-202 (low): the walk order was not pinned
  (order-reversal mutants survived). LOW16-R-203 (low, docs): REF_DEPTH is a discovery depth, and the first finding in
  walk order decides FAIL or NOT_RUN.

## Fix 2 (Grok): lead-checked

A medium fixed by a non-Claude fixer after a passing round: lead check, no further round (docs/19 审查收敛). One shared
path per followed definition and lazily expanded children (peak path bytes at most (REF_DEPTH + 2) x path length; red
64,836,027 bytes / 4,005 frames against a cap of 1,069,794); one normalisation per followed definition (red 3,723,952
steps, green exactly 60,228); a walk-order test; the docs sentence. The lead read the diff: only `closed.rs` and the
docs sentence; no assertion removed; the one changed assertion tightens R-201's bound (`<= one + 200` in the red commit
to `== one + 106`). Mutants mA, mA2, mA3 (order), mB, mC, mE (depth), mD (`seen`), mPath (a path per child) and mRenorm
(per-step normalisation) are each killed by a named test.

## Lead decisions

- Round 2 passes; LOW16-R-200..203 fixed in fix 2 and accepted by the lead check.
- LOW16-R-102, LOW16-R-103 and the items outside the slice stay in the M4 low backlog.

## Verification (self-test, not acceptance; no live agent started)

- Package (Grok): S2B3-R-351 red (`(Yes, Yes, Yes)` against `(No, No, Unknown)`) and green; FIX1-LIM-1 red (no frames
  saved) and green; static and bundle before each commit.
- Fix 1 (Grok): mutants m1-m6, recursion, depth, pym1/3/4 killed; `hoh-agents` lib 444 passed, 3 ignored;
  `record_faults` 46, `record` 106; bundle 1705 OK on both commits.
- Fix 2 (Grok): `hoh-agents` lib 447 passed, 3 ignored; the release cells; a differential probe of the old and new
  walks with 0 mismatches; 9 mutants killed; bundle 1705 OK on both commits.
- Evidence: `.hoh-dev/m4-low16/review-claude-evidence/`, `.hoh-dev/m4-low16/review2-claude-evidence/`; developer logs
  `.hoh-dev/self-tests/m4-low16/` of the worktree (moved to `.hoh-dev/worktree-evidence/m4-low16/` after the merge).
- Record commit: bundle and pre-pr, see the PR.
- Record-time fix (lead, comment-only, no review round): the first pre-pr on the record commit failed
  `ui_glyph_inventory` because two new test comments in `probe/closed.rs` used the non-ASCII sign U+00D7, which the
  inventory counts as a hoh-agents glyph; both became ASCII `x` (no code or test change). The same pre-pr also failed
  `tui_pty` `lifecycle::test_015_04_signal_plus_io_keeps_the_signal_code` once under five concurrent pre-prs (the TUI
  is not touched by this package; FLAKE-50 in the lead backlog). Bundle and pre-pr re-run on the fix commit.

## Commits (cite by subject)

- M4: low16 red: S2B3-R-351 a nested display decision is still yes (REQ-011, REQ-027)
- M4: low16 S2B3-R-351: a nested display decision is seen (REQ-011, REQ-027)
- M4: low16 FIX1-LIM-1: save pi frames before the isolation check (REQ-042)
- M4: low16 fix1 red: a long $ref chain aborts on the default stack (LOW16-R-100, LOW16-R-104) (REQ-011, REQ-027)
- M4: low16 fix1: an iterative bounded ref walk, and the pi check is returned (LOW16-R-100, LOW16-R-101, LOW16-R-104,
  LOW16-R-107) (REQ-011, REQ-027, REQ-042)
- M4: low16 fix1 docs: nested walk and rejected-frame aggregate (LOW16-R-105, LOW16-R-106) (REQ-011, REQ-027)
- M4: low16 fix2 red: wide child frames copy the path and re-normalise (LOW16-R-200, LOW16-R-201, LOW16-R-202)
  (REQ-011, REQ-027)
- M4: low16 fix2: one path per definition and one normalisation (LOW16-R-200..203) (REQ-011, REQ-027)
- M4: low16 review record (REQ-011, REQ-027, REQ-042)
- M4: low16 ASCII signs in two test comments for the UI glyph inventory (REQ-011)

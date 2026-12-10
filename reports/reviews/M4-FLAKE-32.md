# Review record: FLAKE-32 (the S4 hold was entered before the pre-gate public facts were committed)

## Lead summary

Why: `test_014_03` failed with `hold broken by #619 public.diagnostic`. A new candidate's qa and reviewer attempts each
write their first native frame before they block at their verifier gate. The product publishes the frame's diagnostic
from its asynchronous public drain. The test's quiescence wait (`s4_await_quiescent_tasks`) proved RUNNING and a
caught-up cursor, but not that those pre-gate facts were committed. The hold therefore captured `max_seq` too early, and
the late diagnostic broke it. The product order is correct and documented (RUNNING is committed before the start gate
opens; public output is committed by the drain). The change is in the tests only: `crates/hoh-app/tests/s4/mod.rs`,
`world/mod.rs` and `tui_pty.rs`.

The design extension of DC-T06S4-HOLD, written before the fix (`.hoh-dev/self-tests/flake32/dc-hold-ext.md`), allows
the hold only when every in-flight attempt of the World meets three conditions, each proven from facts the wait reads,
not from time:
- (a) it is RUNNING;
- (b) its scripted agent recorded in `parked.jsonl` that it is parked at a closed test gate, with the shape of every
  native frame it wrote before the gate, and it has not left that gate;
- (c) with L the receive offset of its last pre-gate frame of a kind new to the attempt, every later pre-gate frame is
  one the product provably publishes nothing for on repeat, and its committed parts reach L.

`S4Hold::capture` refuses otherwise, with a named reason.

Developer: Claude (red, green and fix round 1). Fix round 2: Grok.

| Round | Reviewer, ids | Verdict |
|---|---|---|
| 1 A | Grok, FLAKE32-R-100..199 (proof soundness against the product's drain) | PASS; mediums 100, 101; lows 102, 103 |
| 1 B | agy, FLAKE32-R-200..299 (the call-site sweep and the other World binaries) | PASS; mediums 200, 201; low 202 |
| 2 | Grok, FLAKE32-R-300..399 (fix diff of round 1) | PASS; medium 300; lows 301, 302 |

The change concerns concurrency (a hold against asynchronous producers), so round 1 had two complementary reviewers,
both not Claude.

Lead decisions (`.hoh-dev/flake32/lead-decisions.md`):
- Round 1 passes: neither half has a critical or high finding.
  - R-100 = R-201: the comment over-claimed, and the boundary (a repeated mapped frame after the last new kind) was
    only a convention.
  - R-101 = R-200: rule (b) had no killer, and the probe captured before both verifiers had parked.
  - Fix round 1 (Claude, the author): `start_facts` fails closed. A tail frame outside the proven-silent set refuses
    the capture; L is not moved, because a repeated mapped frame may publish nothing at its offset while the 50 ms
    coalescing timer can publish earlier-offset text later. The probe waits for both parks and asserts both refusal
    reasons. New negatives cover an unparked RUNNING attempt and an open gate, and kill m-drop-b and
    m-ignore-gate-file by name.
  - R-102 (low, same function) was folded in: `park` writes a `left` record, and a left park no longer satisfies (b).
  - R-103 and R-202 (lows) go to the M4 low package.
- Round 2 (Grok, who did not write fix 1) passes.
  - R-300 (medium): the silent set keyed on (agent, kind) only. A Pi `response` with `success: false` publishes its
    error on every frame, and one with an unreviewed key publishes a gap on every frame.
  - Fix round 2 (Grok): the predicate `silent_repeat` reads the recorded shape. It requires a Pi `response` with
    `success` true, every top-level key reviewed (`type`, `success` and `error` mapped; `command`, `data` and `id`
    ignored, per pi-rpc-v1 `reviewed-keys.json`), and `error`, when present, a string. A tail frame with no recorded
    shape is not silent.
  - R-301 (the comment on the window between seeing the gate file and writing `left`) and R-302 (a later attempt's park
    after A left) were folded in.
  - The fixer is not Claude, so the lead (not a fix-2 author) checked it:
    - **The predicate against the product.** Checked against `public_stream.rs`: the error branch at :1093 fires only
      for `success == false`; the key check rejects non-reviewed keys and wrongly typed mapped keys; the ignored keys
      carry no type. The predicate covers every mapped key of a Pi response.
    - **Runs.** The red test admits both bad shapes on the red commit and refuses both on the fix. Ten mutants were
      killed by named assertions. `test_014_03` ran 10/10 and `test_014_04` 5/5. The `tui_pty` target passed 141 and
      the `m4t06_s4` target passed 13. The bundles on red and green ran 1458 tests, OK.
  - Accepted; no further round.

## Rebase

The branch was rebased onto main "M4-T11: S2-c4 review record: PR #215's CI failure, DC-S2C4-WINDOW and round 3". There
was no conflict, and `range-diff` shows every commit "=".

## Verification

- Developer reports: `.hoh-dev/flake32/developer-claude-final.txt`, `fix1-claude-final.txt`,
  `fix2-grok-report-msg.txt`. Self-tests are under the worktree's `.hoh-dev/self-tests/flake32/` (fix2/slot/summary.txt
  and the mutant logs), moved to `.hoh-dev/worktree-evidence/flake32/` after the merge.
- Reviews: `.hoh-dev/flake32/review-a-grok-final.txt`, `review-b-agy-report.json` and `review2-grok-final.txt`, with
  their evidence directories.
- Pre-pr runs on the commit that adds this record (result in the PR description; log
  `.hoh-dev/flake32/final/pre-pr.log`).

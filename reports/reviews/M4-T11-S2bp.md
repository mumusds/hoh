# Review record: M4-T11 S2-b' (codex App Server 0.174.0's final-answer hold, CR-054)

## Lead summary

S2-b' implements CR-054 (owner option A, 2026-12-05): a codex App Server final answer whose display decision is not yet
known is held until its `item/completed` decides it, and is published whole or withheld (a `final_answer_withheld`
gap and a notice), never in pieces. The slice adds a new family `codex-app-server-v2` (mapping revision 1, reference
0.174.0) beside v1 (0.166.0 keeps its streaming family; selection predicates are complementary and checked at table
load), hold state per item id in the normaliser, a body-less first-frame registration with the gap written at the
attempt's end, and the exec path's final text gated on a proven absent display decision. Zero live turns.

| Round | Reviewers (ids) | Verdict and findings |
|---|---|---|
| 1 | B agy (S2BP-R-200..299); A Codex (100..199) stopped by its provider's content filter before a report | B PASS: medium 200 (a schema reader that skips `closed_object`: second occurrence of S2-b3's B-350 class), lows 201 (to the M4 low package), 202. A's interim probes (held text in diagnostic heads over SSE, a hidden answer as the input's final text, a lost first-frame gap on cancel, id reuse) were taken as leads. The developer's pre-pr failed on `ui_glyph_inventory` |
| Fix 1 | Claude | glyph inventory (扣, 拦), design correction DC-S2BP-CLOSED (every ThreadItem variant reader through `closed_object`; non-closed selects no family), R-202, A's probes (a)-(f) each red first or refuted; pre-pr ok |
| 2 | A3 Claude (300..399), B2 agy (400..449) | both PASS. Mediums 300 (a final answer reusing a completed streamed id published under the stale class), 301 (the final text ignored the reviewed-keys guard), 302 (exec fallback on 0.174.0 took the raw answer), 400 (the ThreadItem base object read without `closed_object`: third occurrence of the class); lows 303, 304 (fixed), 305, 306 |
| Fix 2 | Claude, then lead | design correction DC-S2BP-REUSE (an item id's hold state is terminal once completed and alone decides what later frames publish), R-301, R-302, R-303, R-304, R-400 (base object through `closed_object`); lead commits DC-S2BP-REUSE-DUP (an identical replay of a processed item frame is a duplicate, per CR-054 3.8 and AC-011-05) |
| 3 | A4 Claude (500..549), B3 agy (550..599) | FAIL: high 550 (`display_decision_absent` fail-open mutants survive); mediums 551 (legal branch and family-selection status not checked), 552 = 500 (a repeated replay of an earlier completion re-decided the final text), 501 (the driver's per-item verdict was not the stream's: same class as R-301); low 502 |
| Fix 3 | Claude | design correction DC-S2BP-ONE-VERDICT (the normaliser's own per-item verdict, `hold::Verdict` Decided / Withheld(why) / Repeated, travels with the frame from the stdout reader; the driver's copy removed; replays use the same normaliser), R-550 (mutants M5-M8 killed), R-551 |
| 4 (cap) | A5 Claude (600..649), B4 agy (650..699) | both PASS (no critical/high). Mediums 600 (verdict branches not pinned: mutants A5M6/7/8/9/13 survive), 650, 651, 652 (paths without a test: b4m11, b4m8, b4m10 survive); lows 601, 602, 653, 654. Lead finding S2BP-LEAD-01: the developer's pre-pr failed hoh-app's begun spawn scan (two spawns in the cfg(test) helper `read_stdout_for_test`) |
| Final | Claude, lead-checked | named tests killing A5M6/7/8/9/13, b4m8, b4m10, b4m11 (all eight killed); S2BP-LEAD-01 fixed by driving the helper's futures with `tokio::join!` (no spawn, allowlist unchanged; red scan rc 101, then green) |

Lead decisions:
- Round 4 is the cap: no critical/high, so it passes; its mediums and S2BP-LEAD-01 were fixed red-first in the final
  package and checked by the lead without a round 5 (diff read, mutant diffs and failure logs checked).
- Three design corrections were made where a class came back: DC-S2BP-CLOSED (schema readers, extended to the base
  object at R-400), DC-S2BP-REUSE (+ -DUP) for id reuse, DC-S2BP-ONE-VERDICT for the driver's verdict.
- Accepted by reading: a completion snapshot that differs from the published deltas is Decided with the snapshot as the
  final text (CR-054 3.4/3.8: the completion's own display decision, every frame through the guard).
- To the M4 low package: S2BP-R-201, 305, 306, 502, 601, 602, 653, 654, and the A4 note that the normaliser does not
  filter by thread/turn.
- PR #194 CI fix (2026-12-06, merged with S2-b2/S2-b3): the ELF stand-ins copy the system python3 instead of the tests'
  interpreter, and `agent_snapshot.py probe` splits at the first `--` itself; lead-checked, no review round (a CI-only
  test-environment fix plus a CLI parse fix with its own red test). Medium S2B-CI-M1 (bundle preflight runs real agent
  CLIs) went to the M4 low package.

Deviations (accepted):
- Fix 3 and the final package ran one bundle after both commits instead of one per commit.
- The final package queued for the test slot before committing; only committed or digest-checked content ran.
- The final package's pre-pr on 7f27c7cb failed only at `cargo deny` (RUSTSEC-2026-0649/0650 on serde_json, fixed on
  main by PR #199); the branch was rebased onto that main (`git range-diff`: every commit `=` except the reviewed glyph
  inventory, where the union of main's and this branch's sources for 量 was taken) and the pre-pr rerun on the rebased head.
- The slot bundle in the final package failed only `test_c5fix_551` (the known load-sensitive case T07S3B-R-208); the
  pre-pr bundle on the same head passed.

## Verification

- Developer reports (main repo `.hoh-dev/m4t11/`): `s2bp-impl-claude-final.txt`, `s2bp-fix1-claude-final.txt`,
  `s2bp-fix2-claude-final.txt`, `s2bp-fix3-claude-final.txt`, `s2bp-final-claude-final.txt`.
- Reviews: `s2bp-review-b-agy-*`, `s2bp-review-a-codex-interim.txt`, `s2bp-review-a3-claude-final.txt`,
  `s2bp-review-b2-agy-*`, `s2bp-review-a4-claude-*`, `s2bp-review-b3-agy-report.json`, `s2bp-review-a5-claude-*`,
  `s2bp-review-b4-agy-report.json`, each with its evidence directory.
- Lead rulings: `.hoh-dev/m4t11/s2-lead-decisions.md` (entries naming S2-b').
- Self-test logs: the worktree's `.hoh-dev/self-tests/m4t11/` (moved to `.hoh-dev/worktree-evidence/m4t11-s2bp/` after
  the merge).

# Review record: M4 TOKACCT (a task's token consumption by each agent's native accounting)

## What

REQ-042 bounds a task's token consumption (AC-042-01, -02, -04, -06, -07; AC-023-01 related). The owner's directive of
2026-12-15 asks that accumulated consumption be checked against each agent's native semantics and kept separate from
the current context occupancy, with independently derived expected values. This branch makes an attempt's consumption
the attempt's own cumulative work by the agent's native accounting:
- Claude: the last result's `modelUsage`, summed, minus the resumed session's earlier total.
- Codex app-server and exec: the thread total, minus the same thread's clean predecessor, on one comparable scale.
- Pi: unknown (production stores no usage).

The binding design is DC-TOKACCT (`.hoh-dev/m4t11/dc-tokacct.md`: rules T1-T7, Amendments 1-4 with T8-T22). ADR-037
records the decisions and the known limits. No REQ-042 threshold, consequence or gate changed; unknown stays unknown and
stops a consult (fail closed).

Commits (in order):
- 'M4: BOUNDS-TOK-1 red: a task's token consumption counts one Codex response (REQ-042)'
- 'M4: BOUNDS-TOK-1: a task's token consumption is each attempt's cumulative total (REQ-042)'
- 'M4: TOKACCT red: an attempt's consumption counts one Claude turn and a resumed thread's earlier work (BNTK-R-100..R-104) (REQ-042)'
- 'M4: TOKACCT: an attempt's consumption is its own cumulative work by the agent's native accounting (DC-TOKACCT; BNTK-R-100..R-105) (REQ-042)'
- 'M4: TOKACCT fix2 red: a resumed attempt's baseline comes from another native session, a killed predecessor, a sub-agent thread or a rejected request (BNTK-R-200..R-207) (REQ-042)'
- 'M4: TOKACCT fix2: each attempt records its native id, raw total and clean exit, and a resume subtracts the latest clean predecessor on the same id (DC-TOKACCT Amendment 1; BNTK-R-200..R-207) (REQ-042)'
- 'M4: TOKACCT fix2 tests: an attempt in flight without a pid, and a resume that ran on another attempt's session, leave the count unknown (DC-TOKACCT T8, T9) (REQ-042)'
- 'M4: TOKACCT fix2b red: a refused resume hides the clean predecessor and stops the consult after the quota wait (TOKACCT-FIX2-Q1) (REQ-042)'
- 'M4: TOKACCT fix2b: a provider-rejected zero is transparent to the resume baseline; parallel, overlapping and id-less predecessors stay unknown (DC-TOKACCT Amendment 2 T14-T17) (REQ-042)'
- 'M4: TOKACCT fix3 red: a Codex rewrite mixes total and component scales and admits an over-limit consult; early predecessor overlap, stale rejection and a mismatched refused resume give a zero (BNTK-R-300..R-303) (REQ-042)'
- 'M4: TOKACCT fix3: one comparable scale per baseline, a rewrite seen per notification, the whole predecessor order, per-result rejection and identity before the zero (DC-TOKACCT Amendment 3 T18-T22) (REQ-042)'
- 'M4: TOKACCT fix3 test: the exec unit test that pins a whole native block names its scale too (DC-TOKACCT T18) (REQ-042)'

Authors: BOUNDS-TOK-1 and the first TOKACCT fix by Grok sessions; fix 2, fix 2b and fix 3 by fresh Claude sessions.
Reviewers: rounds 1 and 2 by fresh Claude sessions (the author was Grok); rounds 3 and 4 by fresh Codex sessions (the
authors were Claude).

## Round 1 (Claude, BOUNDS-TOK-1): FAIL

- BNTK-R-100 (high, pre-existing): every Claude `result` overwrote the usage with one turn's, so an attempt's
  consumption was heavily under-counted and an over-limit task could start another attempt.
- R-101 (medium): a resumed Codex thread's total already holds earlier attempts' work and was summed again (a false
  `budget_exhausted`).
- R-102 (medium): the Codex context-window rewrite lowers the total.
- R-103, R-104 (low): missing two-attempt and last-only test shapes; Pi's per-message usage shape.
- R-105 (low): the resumed Claude `total_cost_usd` double count (unreachable while `price_known` is false).

Lead: DC-TOKACCT T1-T7 (the definition by native accounting, T5 the same baseline for USD, T6 independent expected
values from recorded frames). Fix by Grok; evidence `.hoh-dev/boundstok/fix-grok-final.txt`.

## Round 2 (Claude): FAIL

- BNTK-R-200 (high): the resume baseline came from the mutable `sessions.native_id`. Reproduced on the product path: a
  task that spent 14M against a 10M limit was counted 9M and admitted (8M expected for the resumed attempt, 3M
  counted).
- R-201..R-203 (medium): a killed predecessor's usage in the baseline; Codex sub-agent threads outside the parent
  total; surviving mutants (negative delta clamped, unknown predecessor skipped, first model only, ...).
- R-204..R-207 (low): field shape, the 429 zero, the version floor, frames rebuilt instead of recorded.

Lead: Amendment 1 (T8 each attempt records its native id, raw total and clean exit; T9 the baseline is the latest clean
predecessor on the same native id; T10 the Claude version floor 2.1.277; T11 Codex sub-agents unknown; T12 a typed
provider rejection is a zero; T13 tests from the recorded `claude/2.1.318/{success,resume}` frames). Fix 2 by a fresh
Claude: 24 mutants killed. Its question Q1 (a refused resume would leave the next resume unknown, so a consult could
stop after the quota wait) led to Amendment 2 (T14 a provider-rejected zero is transparent to the baseline; T15-T17
accepted as fail-closed) and fix 2b: 11 mutants killed; the product-path consult test waits and counts 3,000,000.

## Round 3 (Codex): FAIL

- BNTK-R-300 (high), reproduced through the real adapters, the store and `budget_view::task_stop`: after a Codex
  context-window rewrite, an exec resume subtracted the app-server thread total from its component sum. 1,000,000
  tokens were counted as 741,600, and a 900,000 limit admitted the consult. The lead checked the upstream
  `fill_to_context_window` (rust-v0.177.3).
- R-301 (medium): only the latest predecessor's order was checked.
- R-302 (medium): a stale rejection carried to a later result.
- R-303 (medium): a refused resume skipped the id and version checks.
- R-304 (low): goes to the backlog as TOKACCT-L4.

This was the third round on the resume baseline, so the lead wrote a design correction before the fix: Amendment 3.
- T18: scale-tagged raw cumulatives; a baseline is subtracted only on an equal tag. The Codex consumption scale is
  S = input + output on both transports.
- T19: rewrite detection per notification, from a table of upstream paths.
- T20: the whole predecessor set is ordered.
- T21: rejection evidence per result.
- T22: identity and version are checked before the zero.

Fix 3 by a fresh Claude:
- The upstream facts were written before the reds (rust-v0.166.0 and rust-v0.177.3).
- 23 mutants in 33 cells were killed.
- Round 3's probes give the hand values.
- The bundle passed before each commit (2176 OK).

Its questions were ruled in Amendment 4:
- Q1 A: a compacted app-server turn is unknown, because a remote compaction's own call is in no thread total.
- Q2 A: the exec 128-event queue-drop residual is accepted and stated in ADR-037.
- O1: exec cannot see a remote compaction. This is pre-existing and deferred by AC with an ADR-037 known-limits line;
  backlog TOKACCT-L5.
- N1: round 4 reruns `rv3_window` with the rewrite frame's input tokens zeroed.

## Round 4, the cap (Codex): PASS

The reviewer had the frozen checkout at 'M4: TOKACCT fix3 test: the exec unit test that pins a whole native block
names its scale too (DC-TOKACCT T18) (REQ-042)'.
- No critical, high or medium. BNTK-R-300..R-303 are RESOLVED.
- The cross-transport handoff counts 1,000,000 and stops at a 900,000 limit. Reintroducing the wrong scale reproduces
  741,600.
- Eleven independent probes pass, and five product mutants were caught by seven exact runs.
- The upstream paths and the Amendment 4 premises were checked against both tags.
- Recorded frames by hand: Claude resume 17,129; Codex app-server 14,672; exec 14,642.
- Every reader of `attempts.usage_json` was checked; no meaning changed.
- No conflict with `task/M4-ctxuse` or `task/M4-ctxhist`.

Cells on the frozen head:
- hoh-core lib: 1681 passed.
- hoh-agents, all targets: 741 passed.
- hoh-app team 27, m3t10 141, product 121.
- glyph inventory: 35 passed.
- Bundle (lane 2): 2176 OK. The first archive run's five git-metadata errors are kept as an environment history line.

Lows, to the M4 low backlog:
- BNTK-R-400: a detected rewrite also nulls the diagnostic `codex_thread_total`; the consumption stays correctly
  unknown.
- BNTK-R-401: a stale test comment on exec's thread filtering.

Evidence: `.hoh-dev/boundstok/review4-codex-final.txt`, `.hoh-dev/boundstok/review4-codex-evidence/`.

## Deferred, with reasons

| Item | Severity | Where | Reason |
|---|---|---|---|
| TOKACCT-L4 (BNTK-R-304) | low | backlog | Known exit facts are lost when no native id is attributable; the consumption stays unknown. |
| TOKACCT-L5 (TOKACCT-FIX3-O1) | medium, deferred by AC | backlog; ADR-037 known limits | REQ-042 counts the agent's native total, and a remote compaction's call is outside it on both transports. App-server marks such a turn unknown; exec cannot see it. |
| TOKACCT-FIX3-Q2 | residual | ADR-037 | The exec queue may drop the R3 rewrite notification (off-by-default compaction, providers without remote compaction). |
| BNTK-R-400, R-401 | low | backlog | Diagnostics and comment only; the counting and the bound are correct. |

## Status

Reviewed and self-tested on the branch; not accepted. The formal acceptance of the context and consumption display
comes with the new candidate after P1 (ctxuse), P2 (ctxhist) and this branch merge: the affected checks and adapter-live
run 6.

# Review record: M4 ctxhist (P2) — only the current attempt's facts drive the current projection (DC-CTXUSE Part 2; CR-064, CR-066)

## What

The owner's directive of 2026-12-15, item 2: history events with current=false, a new Attempt of the same role,
a completed compaction and a reconnect must not leak an old attempt's data into the current context, model, cost,
activity state or time. The binding design is DC-CTXUSE Part 2 (H1-H6) with Amendments 1, 3, 10, 11 and 13
(`.hoh-dev/m4t11/dc-ctxuse.md`).

- The binding's current attempt comes from the attempts table, never from the 256-row activity window (F3'). A newer
  attempt outside the window becomes current; a measurement the window cannot supply is unknown, never another
  attempt's value.
- **CR-064** (approved under CR-003 D1): migration 7, the derived table `attempt_bindings` with its index and triggers,
  backfilled in O(attempts). The bounded lookup takes the newest attempt of the Run, role and epoch by its `seq`.
- **CR-066** (approved under CR-003 D1): the triggers re-admit an attempt whose task returns or appears later, and
  follow `REPLACE INTO tasks` with recursive triggers on or off. 007's SQL sha256 846d8487...; relock revision 46.
- Late moves and provider resets of another attempt are gated by identity (F1). Activity time: starts give no time,
  and a superseded attempt's terminal time never enters the binding (E-F2).
- Queueing: a `schedule.round`'s waited is queueing only while the binding has no STARTING/RUNNING attempt
  (ADR-041:474), decided over the binding's unfiltered in-flight attempts; pid and process_alive stay owner-only.
- The session lookup also requires the attempt's own Run and role.

This branch was stacked on P1 (`task/M4-ctxuse`): its first four commits were P1's
'M4: context usage red: ...', 'M4: context usage: context_used per producer, ...', 'M4: context usage fix1 red: ...'
and 'M4: context usage fix1: ...', patch-identical to P1's. P1's round 2 found a producer high in that state
(CTXUSE-R-200, fixed on P1 by 'M4: context usage fix2: identity before measurement keyed by session, ...'). P1 merged
first (PR #295, main 'M4: context usage review record: the verification round passed, its mediums fixed by fix 5c and
lead-checked'). The lead then moved P2's own 19 commits onto that main with `git rebase --onto main <P1's fix 1 head>`:
the four shared commits are not re-applied, and `git diff <base> <head> | git patch-id --stable` is equal before and
after (0fc1f3a1cc17). The trial rebase onto P1's pre-merge head was clean with range-diff '=' for all 19.

## Reviews

The reviewer of every round differs from the author (Codex). Rounds cover P2's own commits, from P1's fix 1 on.

| Round | Reviewer | Result |
|---|---|---|
| 1 | Pi | PASS. Medium CTXHIST-R-100 (late moves/provider resets not identity-gated); lows R-101..R-104, R-106, R-107 |
| Fix 1 | Codex | F1, E-F2, F3, F4, F5 (R-100..R-103, R-107) |
| 2 | Grok | FAIL. High CTXHIST-R-200 (with no session match, the current attempt was picked inside the 256-row window; a newer attempt outside it never became current). R-100/101/102/107 RESOLVED; R-104/R-106 not worse |
| Fix 2 | Codex | Attempt 1 STOP-05 (F3' not boundable on migrations 1-6) -> DC Amendment 11 + CR-064; attempt 2 STOP-06 (plan pin erratum); attempt 3 COMPLETED |
| 3 | Claude half A, Pi half B | Both PASS. R-200 RESOLVED (two independent probes). Medium R-300; lows R-301..R-303, R-350..R-352 |
| Fix 3 | Codex | Amendment 13 L1-L4 and CR-066; lead-checked, no round 4 (convergence rule: a medium in a PASS round) |

Round reports: `.hoh-dev/ctxuse/ctxhist-review-pi-final.txt`, `ctxhist-review2-grok-final.txt`,
`ctxhist-review3-A-claude-final.txt`, `ctxhist-review3-B-pi-final.txt`; the half B cells were run by the lead
(`ctxhist-review3-B-pi-evidence/session-lead-addendum.md`: 23/23 slot cells as expected; the bundle cell's 5 errors
are 'git exit 128' in a non-git export, environmental).

## Lead check of fix 3 (DC-CTXUSE Amendment 13)

Evidence: `.hoh-dev/ctxuse/ctxhist-fix3-lead-check/`.
- **Diff.** activity_projection.rs: `in_flight` returns the owner rows plus two role sets (any started attempt of the
  binding; a started owner). A queue mark is dropped only when another attempt of the binding has started and the
  owner has not; when the owner itself has started, `state_of` already excludes queued and keeps the M4T06S3-500 time.
  read_sql.rs `ActivityLatestSessionModel`: the `matched` branch joins `attempt_bindings` by `attempt_id` and requires
  the Run and role. Both follow ADR-041:474 and Amendment 13 L1/L3.
- **Both reviewers' CR-066 probes on 9ffb47e46.** `probe_triggers.py`: failed_checks=4, the same four documented
  exclusions as the lead validation (recursive-off REPLACE, FK-off task delete, two rebuild scenarios). `mirror_fuzz.py`:
  no disagreement. 007's sha256 equals the approved 846d8487....
- **Half A's probe_r3a on a private export of 9ffb47e46** (11 passed):
  - p11 after the round: idle at 2026-12-03T00:50:00Z (on 79c046534: queued at 00:55:00Z);
  - p07, the same scenario after a round: idle at 00:50:00Z;
  - p06, another Run's and another role's attempt with the same session: model-a with a's 25/100 and $1.25 at
    00:30:00Z (on 79c046534: model-x, unknown), equal to the other-epoch case.
- **hoh-core lib** on the same export: see the cell log `cells-core-lib.log`.
- Developer self-tests (not acceptance): `.hoh-dev/self-tests/m4-ctxhist/fix3/` (7 red/green pairs, 4 mutants killed,
  37 slot cells, bundle x3, candidate CAND-76bfc9a7...).

## Deferred

M4 low backlog (`.hoh-dev/m4-low-backlog-lead.md`, "CTXHIST lows"):
- **CTXHIST-R-104** (low): targets that read projection.activity were in no review cell (product,
  product_public_streams, public_streams_live, hoh-agents and hoh-client libs). pre-pr's workspace run covers them on
  the merged head.
- **CTXHIST-R-106** (low): PTY assertions are not role-bound (`Observation::check`). It joins P1's terminal-view work
  (DC-CTXUSE Amendment 14 M3), which makes the terminal view an input with role-bound focus.
- Resolved on this branch: R-100..R-103, R-107, R-200, R-300..R-303, R-350..R-352.

## Self-tests (not acceptance)

The final run of this PR (bundle, record commit, pre-pr on the rebased head) is in `.hoh-dev/ctxuse/ctxhist-final/`.

## Status

This merges P2 after P1. Formal acceptance of REQ-014's history ACs needs a new candidate with P1 and P2, the affected
checks and adapter-live run 6.

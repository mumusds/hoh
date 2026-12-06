# Review record: M4-T03 slice C5-PERF (the open-consult sweep starts at the pending outbox)

## Why this slice

C5 step 2 attempt 7 ran in a quiet window with the operator's CPU isolation: the noise verdict was OK (no unregistered
sample), debug_integration 1505 s, release_build 123 s and fixture_verify 11.4 s passed, and the backfill phase timed
out at its 600 s bound again: the uninterrupted clone's upgrade backfill alone took about 385 s, so the two clones
could not share CR-028's 600 s (line ~317). Not noise: a product performance defect of the upgrade backfill (REQ-013,
REQ-064, AC-064-01). The bound was not raised. Developer: Grok.

## Root cause and fix

Between two `ui.backfill.progress` batches the single writer spent about 190 ms, of which about 119 ms was
`consult::sweep_open`: the open-consult poll of each input sweep started at the project's events (`events_project_seq`,
about a million rows in the 002 fixture) with `kind='task.consult'` as a residual filter. About 2000 batches times
190 ms gave the 385 s. The poll now starts at `outbox INDEXED BY outbox_dispatch` (PENDING/DELIVERING rows only) and
joins the consult event by `event_seq`, keeping `message_id = waiting_id`, the kind, the project/run filter and
`hold::not_held`; a quiet project's poll does not touch `events`. The backfill itself is unchanged (<= 500 rows /
1 MiB per batch, yield between batches, durable checkpoint, `synchronous=FULL`). One clone on a private copy of the
fixture: 65.27 s (diagnostic, not acceptance). The red test was committed with the fix (its failure on the old SQL is
recorded in the developer's red log and reproduced by the reviewer): accepted for a one-function query change.

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 | Codex, C5PERF-R-100..199 | PASS, no findings |

Lead decisions:
- Review scope: the new join adds `o.event_seq = e.seq`, so equivalence needs every outbox row whose `message_id` is a
  consult's `waiting_id` to carry that consult event's seq. The reviewer traced every producer and consumer (consult
  children/request/end/recovery, the writer, claim/settlement, retry/reconcile, handover, verification, migrations
  001-006): none writes another seq; 452 old/new comparisons run inside the consult lifecycle tests were identical
  (124 non-empty); `INDEXED BY outbox_dispatch` prepares on every schema (migrations run before the writer starts); the
  vm-step bound is stable (119/117 steps on SQLite 3.54.1 and 3.46.1 at 4k and 40k events, the old SQL 24k to 240k);
  the old SQL and two predicate mutants fail the test.
- The formal acceptance of AC-064-01's backfill phase is C5 step 2 attempt 8 on the merged main, not this slice.

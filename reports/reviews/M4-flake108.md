# Review record: FLAKE-108 (the M4-T05 handoff check and a dispatch notice pending at the checkpoint)

## Lead summary

FLAKE-108 is the failure of the formal M4-T06 integration run 1, which is disclosed in `reports/reviews/M4-T06-done.md`.
- Its measure phase failed one step of the M4-T05 gate: `T05_STEP_FAILED step=handoff.payload`, on ten
  TEST-012-01/TEST-064-05 release rows.
- Run 2 on the same candidate passed.

REQ-012 (AC-012-01) applies: the T05 measurement harness `scripts/product/m4measure/t05_setup.py`.

**Diagnosis.** A fresh read-only Claude session wrote it (`.hoh-dev/m4t06/handoff-diag-claude-final.txt`, evidence
`.hoh-dev/m4t06/handoff-diag-evidence/`).
- The only differing field was the handoff package's `state.unacked_message_ids`.
- The product listed the Commander's second supervision dispatch notice, still PENDING at the CTO checkpoint.
- The harness expected `[]`.

**The product is right.** ADR-024 decision 1 lists every non-ACKED outbox row of the run, runtime notices included
(`crates/hoh-core/src/persistence/handover.rs`, pinned by `team/tests.rs`).

**Class (b): a harness premise.** This is the same class as FLAKE-103. The window became reachable in the formal
environment from formal3, where the reader settles 1-1.5 s later than locally. A forced interleaving fails the same way
on two earlier mains, so PK4c is not the cause.

The lead's rulings are `.hoh-dev/m4t06/flake108-lead-rulings.md`: F108-Q1..Q4, F108-R1 and F108-R1b.
- F108-Q1 = A: the harness derives the expected set from the public events before the checkpoint H, binds each
  derived dispatch to its resolution after H, and fails closed on every other kind.
- F108-Q2 = A: run 1's failure stays on record.
- F108-Q3 = A: the reader slowdown is an observation, not investigated now.
- F108-Q4 = A: ADR-024 decision 1 stays; no CR.

The package changes no product code, gate, threshold, locked contract, ADR, migration or recorded fixture. Files:
- `scripts/product/m4measure/t05_setup.py`
- `tests/bundle/test_m4measure_t05_setup.py`
- `crates/hoh-app/tests/t05/mod.rs` (the `rejected` replay)

Commits (by subject; author Codex, gpt-6.3-astra; fix 1 in a new session):
- 'M4: flake108 red: the T05 handoff check must accept a dispatch notice pending at the checkpoint (FLAKE-108)
  (REQ-012)'
- 'M4: flake108: derive the expected unacked dispatch notices from the events before the handoff (FLAKE-108; ADR-024
  decision 1) (REQ-012)'
- 'M4: flake108 fix1 red: the handoff check waits for every dispatch pending at the checkpoint and pins foreign runs
  (FLAKE108-R-100, R-101, R-102) (REQ-012)'
- 'M4: flake108 fix1: wait for the resolution of every dispatch pending at the checkpoint before the watermark
  (FLAKE108-R-100) (REQ-012)'

## The fix

- `_handoff` expects `attempt_id + '/dispatch'` for every `supervisor.allocated` of the load run with seq < H that has no
  `runner.received` or `supervisor.withdrawn` before H. Each one must be received or withdrawn after H. Every other
  field stays exactly equal, and `open_issue_ids` and `queued_input_ids` stay `[]`.
- **Fix 1 (FLAKE108-R-100):** `build()` waits, through the existing 80 s `_await` and step name `handoff.payload`,
  until every dispatch pending at H is resolved. Only then does it take the snapshot and the watermark.
  - `_handoff` and the wait share one helper (`_dispatches`).
  - `_handoff` uses only events <= the watermark, as the Rust replay does (`t05/mod.rs` keeps `seq <= watermark`).
- The Rust `rejected` replay injects the C-shaped event pair. It is accepted with the id in the payload, and rejected
  with `handoff.payload` when the events are removed or the payload is `[]`.

The developer's self-tests, which are not acceptance:
- **Fix:** forced release interleaving, base 5/5 `handoff.payload` failures and head 5/5 PASS. Python module, clippy,
  fmt, static and bundle green.
- **Fix 1:**
  - Python 16/16, the three new tests red on the base for their stated reasons;
  - R-101/R-102 mutants killed on both versions;
  - static, clippy, fmt and bundle (2958) green.
- **Fix 1b (F108-R1b: one extra slot session, no code change):** eleven forced cells, all as expected.
  - With a 2500 ms delay before the second supervision dispatch's `runner_received`, scratch product only:
    - base D < R red 3/3 at `handoff.payload`, with W = 410 < R = 412;
    - head 3/3 PASS, with R = 412 <= W in {420, 416, 422}.
  - Head with the original C-shaped interleaving 3/3 PASS.
  - Head debug replay 3/3 PASS.

## Independent review, round 1 (agy; one reviewer: a harness change with no deletion or process-lifetime change): FAIL

- Report: `.hoh-dev/m4t06/flake108-review-agy-final.txt`. Evidence: `flake108-review-agy-evidence/`. Ids
  FLAKE108-R-100..199.
- The reviewer is neither Codex (the author) nor Claude (the diagnosis and the rulings).
- Accepted:
  - the product semantics: only the supervision dispatch can be non-ACKED at the CTO checkpoint in the T05 round;
    `runner.received` and `supervisor.withdrawn` ACK the row in their own transaction; the id is always
    `attempt_id + '/dispatch'`;
  - no loosening;
  - the replay's private copy shares no mutated state;
  - the lead's surviving mutant m3 is equivalent, because event seqs are unique.

| Finding | Severity | Disposition |
|---|---|---|
| FLAKE108-R-100: `build()` took the snapshot and the watermark after `handoff.delivered` without waiting for the post-H resolution that `_handoff` requires. The product commits `runner.received` from a spawned task, so a correct product could fail `handoff.payload`, or the replay could drop the resolution. This is the fix's own new timing dependence. | high | Fixed in fix 1 (F108-R1) |
| FLAKE108-R-101: allocated not filtered by seq < H (mutant escape) | medium | Fixed in fix 1 |
| FLAKE108-R-102: the foreign-run filter could be dropped (mutant escape) | medium | Fixed in fix 1 |

## Fix 1, the lead's check and the re-review (agy, the fix diff only): PASS

- **The lead's check** (`.hoh-dev/m4t06/flake108-fix1-lead/steps.log`):
  - Python module 16/16 on a clean export of the fix head.
  - Lead mutant m1 (`build()` without the `_await`) is killed by
    `test_012_01_handoff_waits_for_every_dispatch_after_delivery` and `test_012_01_handoff_dispatch_timeout`.
  - Lead mutant m2 (`_handoff` without the watermark filter) is killed by
    `test_012_01_handoff_resolution_after_watermark`.
  - The lead read the six forced-cell `trace.json` files: on the base, the receipt is outside the watermark; on the
    head, it is inside.
- **The re-review:** report `.hoh-dev/m4t06/flake108-rereview-agy-final.txt`, evidence `flake108-rereview-agy-evidence/`
  (sha256sums.txt). Diff from the first fix's head to the fix-1 head. Ids FLAKE108-R-200..249. PASS, no critical, high
  or medium finding.
  - **The wait:** it can wait only for dispatches of the load run allocated before H. Every product path resolves
    them: receipt in the runner's spawned task, or withdrawal on preemption or turn timeout. The other withdrawal paths
    (blocked, pause, cancel, run end) cannot happen during `build()`. A timeout reports the existing step name with
    `deadline`.
  - **The watermark:** the resolution is committed before the snapshot's new read transaction takes
    `max(events.seq)`, so W >= R. `caught_up` then holds the captured events to W. A committed resolution cannot fall
    outside the watermark.
  - **The Rust replay** (unchanged) sees the same events and reaches the same verdict, the injected C-shaped pair
    included.
  - **Runs:**
    - Python 16/16 on the head, and the three new tests red on the base for their stated reasons;
    - 14 mutants of the reviewer's own: 12 killed, M3 equivalent (unique seqs), and M8 escaped (R-200);
    - the Rust replay once on the head, 1 passed.
  - **The forced evidence** was re-checked from the raw logs and traces. The delay patch is confined to the scratch
    product and to the second supervision dispatch.

| Finding | Severity | Disposition |
|---|---|---|
| FLAKE108-R-200: `build_fixture()` places `handoff.prepared` and `handoff.delivered` at adjacent seqs, so mutant M8 (the wait's checkpoint `delivered['seq']` instead of `prepared['seq']`) escapes. The production code is right. | low | M4 low batch (`.hoh-dev/m4-low-backlog-lead.md`) |

Pass condition met: no open critical or high finding. The round-1 high and both mediums are fixed and re-reviewed.

## Open items

- FLAKE108-R-200 (low): M4 low batch.
- T06DIAG-3 (observation): the formal environment's reader settles 1-1.5 s later than locally. Not investigated
  (F108-Q3).
- The next formal integration run (the M4-T07 and M4-T10 done runs, M4-T04 QA) runs with this fix.

## Verification

- The developer's evidence, `.hoh-dev/self-tests/m4-flake108/` in the developer's worktree (the fix, `fix1/`, `fix1b/`),
  is copied to `.hoh-dev/m4t06/flake108-worktree-self-tests-final/` at merge.
- Rebased onto main 'M4-T06: done record: ...' before the record commit: 4 patch-ids equal.
- Pre-pr runs on the commit that carries this record. The result is in the PR description.

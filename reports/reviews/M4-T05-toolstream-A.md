# Review record: M4-T05 TOOLSTREAM slice A (a public completion needs its committed prefix and no gap of its block)

## What

DC-T05-TOOLSTREAM (draft 4 under r4 final, r5 and r5 final; binding lead design, `.hoh-dev/m4t05/`) slice A, rules
BR-9 and BR-10 with r4-final Q4/Q6/Q9 and r5 R-400 (REQ-011 AC-011-05; groundwork for REQ-027 AC-027-06 and REQ-012
AC-012-01). A needs-coverage public part (a block's end) is stored `complete=true` only when the block's prefix is
committed and contiguous and no gap fact of the block exists when the part is written (DC-T05-TSA-COVER, below).

Files: `crates/hoh-agents/src/public_stream.rs` (the drain's coverage, the queued-gap horizon, the downgrade count,
a debug-only `debug_try_publish` test seam), `crates/hoh-app/src/host/public_stream.rs` (re-prepare before every
store attempt), `crates/hoh-core/src/persistence/public.rs` (the in-transaction gap read; the Prior-ordering rollback
removed), `crates/hoh-core/src/public_output.rs` (`Row.complete`), `crates/hoh-core/src/persistence/writer.rs` and
`persistence/mod.rs` (the writer replies with the committed rows: `NativeHit`), their tests (one-line fixture updates
in `compat/public.rs`, `f13/mod.rs`, `activity_projection/tests.rs` and `tests/delivery_public/mod.rs`), and
`docs/m4-native-public-streams.md`. No CR, contract or SQL change (the gap read uses the existing `events_run_kind`
index).

Developer: Codex gpt-6.3-astra (run, fix 1, fix 2). Commits: 'M4-T05: toolstream A red: prove missing prefix, replay
and handover failures (REQ-011)', 'M4-T05: toolstream A: require committed prefixes for public completions (REQ-011)',
'M4-T05: toolstream A fix1 red: expose block gaps and missing writer rows (TSA-R-100..102, R-150..152) (REQ-011)',
'M4-T05: toolstream A fix1: break coverage across block gaps and return committed rows directly (REQ-011)', 'M4-T05:
toolstream A fix2 red: expose completion gaps across drain and writer orderings (TSA-R-250, R-251) (REQ-011)',
'M4-T05: toolstream A fix2: check all queued and committed block gaps before completion (REQ-011)'.

## Round 1 (two complementary reviewers: concurrency and write path / semantics)

| Reviewer, ids | Verdict |
|---|---|
| agy gemini-4-neon-high, half A (concurrency, write path, receipt), TSA-R-100..149 | FAIL. High 100; mediums 101, 102. |
| Grok, half B (BR-9/BR-10 semantics, R-400, nothing loosened), TSA-R-150..199 | PASS. Lows 150-152. |

- **100 (high) FIX:** a gap did not break the block's coverage on four paths (a gap committed before the first body; a
  queued uncommitted gap at reconciliation or handover; a gap dropped, lost or cancelled in `store_one`; a Prior(gap)
  hit of another stream in the same group): a block with a persisted `public.gap` stored its end `complete=true`.
- **101 (medium) FIX:** the receipt side channel (`PublicPart.write_receipt`, set after commit) replaced: `writer.rs`
  returns the committed rows (`NativeHit` / `Vec<NativeHit>`); scope extended by the lead.
- **102 (medium) FIX:** a real commit-then-abort test (`WritePoint::Committed`); A7(b) decoupled; the
  `[Gap(stderr), End(text)]` stash case.
- **150-152 (low) FIX:** the handover downgrade count, R-400's bytes conjunct and the segmented body's coverage are
  asserted.

## Round 2 (fix diff 053ccfee..d1b0cf85)

| Reviewer, ids | Verdict |
|---|---|
| agy, half A, TSA-R-200..249 | PASS, no findings. |
| Grok, half B, TSA-R-250..299 | FAIL. High 250, 251. |

- **250 (high):** `Coverage::covers` read only committed gaps: a later gap of the same block in the batch, or still in
  the channel, was unseen (`[body, end, gap]` stored the end `complete=true`).
- **251 (high):** `native_group` rejected a Fresh completion only after an EARLIER Prior(gap) of its block; a later
  Prior(gap), and the single fallback, stored the end `complete=true`.

Round 1's R-100 is the same class ("completeness decided from the facts seen in one ordering"), so the lead wrote the
binding design correction DC-T05-TSA-COVER (`.hoh-dev/m4t05/dc-t05-ts-a-cover.md`): a completion is decided against
every gap fact existing when it is written: (1) the store, read inside the writing transaction (replacing the
Prior-ordering rollback); (2) the drain's horizon: the batch at any position, the stash, every queued part and every
lost or cancelled gap; (3) the ledger. A downgrade is counted once; the writer never upgrades. Proof: one table test
over the orderings and four named mutants.

## Fix 2 and round 3 (fix diff d1b0cf85..7cd6c073)

Fix 2 (Codex): `Loss::queued` keeps an entry from send reservation to drain settlement, so `Pending::prepare` scans
the batch, the stash, the channel and waiting tickets under one state lock; `store_group` and `store_one` re-prepare
before every attempt (Busy retries included); `native_in` reads `BLOCK_HAS_GAP` inside the transaction and stores
`part.complete && !has_gap`; the drain counts a writer downgrade once by comparing the prepared and the stored
`complete`. The table test `test_011_05_completion_against_every_known_gap` covers 14 orderings at group limits 8
and 1 (28 rows): on the red tree 17 rows stored `(true, 0)`; on the fix only the two Late rows (the gap sent after the
end committed) are `(true, 0)`, the rest `(false, 1)`. Mutants no-read, only-before, no-queue and double are killed by
it.

| Reviewer, ids | Verdict |
|---|---|
| agy, half A (concurrency and ordering), TSA-R-300..349 | PASS, no findings; 17 probes and own interleavings. |
| Grok, half B (the write path and the table), TSA-R-350..399 | PASS, no findings; round-2 probes now `(false, 1)`. |

Both reviewers judged the debug-only `debug_try_publish` seam (`#[cfg(debug_assertions)]`, `#[doc(hidden)]`, callers
only in host tests) the workspace's established cross-crate test seam, not a finding. Grok reported one timing
failure outside the fix diff (`test_011_05_queue_accounts_for_inflight_body_and_marks_only_actual_backpressure`,
`delay < 20ms` once under parallel threads, passed with `--test-threads=1`): M4 low backlog FLAKE-59.

## Checks

Fix 2 (Codex, `.hoh-dev/self-tests/m4t05/ts-a/fix2/` of the worktree): four reds rc 101 for their stated reasons;
green; four mutants rc 101; `hoh-core persistence::` 1104 passed, `hoh-agents` 619 passed, hoh-app
`host::public_stream::` 64 passed, db_faults 22 passed, f13 1 passed; static and bundle rc 0. Branch rebased by the
lead onto main 1b355a1f (6/6 '='). Pre-pr on this record commit.

## Pre-pr failure and lead fix

The first pre-pr on the record commit failed (`.hoh-dev/m4t05/tsa-final/pre-pr.log`, workspace step):
`hoh-client --test ui_glyph_inventory` refused the dev MIR of `persistence::public::GAP_KIND` ("computed text
constant: MIR contains its computation, not the evaluated text; make it a static or a literal"). Fix 1 had extracted
main's inline `PublicKind::Gap.produced_kind()` into a `const` evaluated by a `const fn`; the inventory, which scans
every product crate's MIR, cannot evaluate such a constant and fails closed. Neither the developer's crate-local runs
nor the reviews ran that hoh-client target (the same gap as slice C1's). The lead's first fix (the constant removed,
`PublicKind::Gap.produced_kind()` called at its two uses) passed the inventory but failed the DC-M4T09c source guard
`test_011_05_public_gap_events_have_one_builder` (it allows exactly one `PublicKind::Gap.produced_kind()` and three
`.produced_kind()` in persistence/public.rs; `.hoh-dev/m4t05/tsa-leadfix/`). The kept fix declares `GAP_KIND` a
`static` instead of a `const` (the inventory's own advice; `ProducedEventKind` is `Copy`): the text the source guard
counts is the reviewed one, the uses are unchanged, behaviour unchanged. Checks: fmt, clippy and the guard test
(`.hoh-dev/m4t05/tsa-leadfix2/`); the inventory and the whole suite run in pre-pr on that commit.

## CI flake FLAKE-59 and lead fix

PR #266's push-event CI run failed `product-core-agents` twice on the same head (first run and the failed-job re-run;
the pull_request run of that head passed), each time on the pre-existing
`test_011_05_queue_accounts_for_inflight_body_and_marks_only_actual_backpressure` (`delay.0 >= 20ms`), the test round
3 had already logged as FLAKE-59. Three occurrences, all on this branch: its added tests load the same test binary,
which widens the race. Chain: the test created its 30 ms sleep before the spawned send was first polled; on a
current-thread runtime, a stall of the thread between the sleep's creation and that poll moves
`Backpressure::blocked()`'s start later while the sleep's deadline stays, so the accounted blocked interval shrinks
below 20 ms. The product's accounting is unchanged and correct.

The lead's test-only fix (this branch, `crates/hoh-agents/src/public_stream/tests.rs`): the test waits (yielding,
bounded at 10 s) until the block is registered, times its 30 ms hold from that instant, and keeps every assertion
(not finished while held, backpressure flagged, cleared after the release, at least 20 ms), adding that the
accounted delay covers the whole hold. A second named test,
`test_011_05_flake59_a_stall_before_the_block_registers_does_not_shorten_the_interval`, runs the same protocol with a
25 ms blocking stall at the racy point. The old ordering restored under that stall fails exactly as CI did
(`delay.0 >= 20ms`, rc 101); both tests pass on the fix, 50 of 50 runs each. Checks: fmt, clippy (hoh-agents, all
targets) and the runs in `.hoh-dev/m4t05/flake59/`; bundle and pre-pr on the commit. Review of the fix commit:
a non-Claude reviewer (the fix is lead-written).

Review (Grok, TSA-F59-R-100..149, `.hoh-dev/m4t05/flake59-review-grok-evidence/`): PASS, no findings. It confirmed the
chain against tokio-macros 2.7.2 (`#[tokio::test]` is current-thread) and tokio 1.53.3 (`Sleep` fixes its deadline when
created; a spawned task is first polled after the test yields) and the product's accounting (`since` written under the
same lock as the first holder, added on the last drop). Every original assertion keeps its strength and `delay >= held`
cannot fail spuriously. Mutants: the old ordering under the stall, `Drop` adding nothing, `Drop` adding a fixed 25 ms
(only `delay >= held` catches it) and the guard dropped before the await are each killed; `since` rewritten on every
`blocked()` call survives (one holder only) and goes to the M4 low backlog as a two-holder test. Runs: each named test 50
of 50; `cargo test -p hoh-agents --lib` 465 passed. Pre-pr on the fix commit: all ok.

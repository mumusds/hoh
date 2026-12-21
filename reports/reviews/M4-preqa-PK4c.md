# Review record: M4 pre-QA package PK4c (public-stream and adapter lows)

## What

PK4c is a package of the M4 pre-QA program: public-stream and adapter lows in `crates/hoh-agents` and the
hoh-app host. Sources:
- the inventory row PK4c in `.hoh-dev/m4-preqa/inventory.md`;
- the lead's rulings in `.hoh-dev/m4-preqa/lead-rulings.md`: R3, R4, 'PK4b MERGED; PK4c and PK8b started', 'PK4c
  delivered -> rulings -> review', 'PK4c review half B ...', 'PK4c review half A ...' and 'PK4c fix 1 delivered ...'.

The package changes no gate, threshold, locked contract, migration or recorded fixture. It changes six files:
- `crates/hoh-agents/src/process.rs`
- `crates/hoh-agents/src/codex/app_server.rs`
- `crates/hoh-app/src/host/public_stream.rs`
- `crates/hoh-app/src/host/product.rs`
- `crates/hoh-app/src/host/product/tests.rs`
- `crates/hoh-app/src/host/runner.rs`

| Item | Class | Change |
|---|---|---|
| LOW17-R-101 | (a) | When the group write meets Busy and then a non-Busy refusal, the host stores every part of the group before it writes one backpressure diagnostic per part. The waits of one part are merged. |
| S2D0-R-100 | (a) | The ProductExecutor backpressure registry is removed. The runner counts pressure on the gate's receiver, and the watchdog is passed that count. |
| S2D0-R-101 | (b) | `Gate::with_public_stream` is `pub(super)`. A `compile_fail` doc test pins it (E0624 only). |
| TS4-H3 | (a) | On abandon, the pending non-candidate frame is delivered to the driver with the never-abandoning send before the read loop breaks. This is option 1 of P4A-Q6. |
| PK4A-R-101 | (b) | Start and end frames are judged per mode. 12 cross-protocol negatives are added, and unknown frames still fail closed. |
| PK4A-R-150 | (a) | Codex app-server usage growth that cannot be attributed to this turn is unknown. The pre-turn baseline is kept, and a repeated equal total is accepted. |
| PK4C-R-130 (round 1) | (a) | One fallback path. Every pending part is stored, or its gap recorded, before any diagnostic. This now also holds when the group write is refused without a prior Busy. Delay per part: the group wait, the single wait, their sum, or none (no diagnostic). |
| PK4C-R-131, R-100, R-101 (round 1) | (b) | Test pins on PK4c's own new code: the merged `blocked_ms` lower bounds, the end gap's offset after an abandoned delivered frame, and the delivered frame's verdict. |
| LOW17-R-155 / FLAKE25-R-101, LOW17-R-102 | STOP | Both reproduced by the developer and confirmed by half B. Rulings P4C-Q1 and P4C-Q2 (option 1 each) go to the follow-on package PK4e. That package also touches `host/runner.rs`. |

Commits (by subject):
- 'M4: preqa-pk4c red: pin pending frame delivery, protocol ends and turn usage (TS4-H3, PK4A-R-101, PK4A-R-150)
  (REQ-011, REQ-027, REQ-042)'
- 'M4: preqa-pk4c red: pin fallback commit order and stream ownership at start (LOW17-R-101, S2D0-R-100, S2D0-R-101)
  (REQ-011, REQ-027, REQ-064)'
- 'M4: preqa-pk4c: deliver pending frames on abandon, scope turn ends and reject unattributed usage growth (TS4-H3,
  PK4A-R-101, PK4A-R-150) (REQ-011, REQ-027, REQ-042)'
- 'M4: preqa-pk4c: store fallback parts before diagnostics and track pressure with the gate receiver (LOW17-R-101,
  S2D0-R-100, S2D0-R-101) (REQ-011, REQ-027, REQ-064)'
- 'M4: preqa-pk4c fix1 red: pin fallback ordering, merged waits and abandoned frame delivery (PK4C-R-130, PK4C-R-131,
  PK4C-R-100, PK4C-R-101) (REQ-011, REQ-027)'
- 'M4: preqa-pk4c fix1: store all fallback parts before reporting backpressure (PK4C-R-130) (REQ-011, REQ-027)'

The author of every commit is Codex (gpt-6.3-astra); fix 1 was written in a fresh session. The developer's self-tests,
which are not acceptance:
- Package: 4 × 20 concurrency repeats green; fmt, clippy, static and bundle green (2927 OK).
- Fix 1, each new or changed test 20/20; mutants M2, m4 and m9 killed:
  - hoh-agents lib 627;
  - hoh-app host modules 124;
  - `--test product` 128;
  - doc 1.

Fix 1's one pre-pr was cut short: it met the lead's measure marker for the M4-T05 done run, and the developer ended
its own run (exit 143). Ruling P4C-F1-Q1: the lead runs pre-pr once, on the rebased head that carries this record.

## Independent review, round 1 (two non-Codex reviewers, disjoint halves; process lifetime and concurrency): PASS

Both halves reviewed the frozen read-only checkout at 1d910a4b2 (base 0e8d1e939).

**Half A, fresh Claude** (`.hoh-dev/m4-preqa/pk4c-review-claude-final.txt`, evidence `pk4c-review-claude-evidence/`).
- Scope: hoh-agents. `process.rs` (TS4-H3, PK4A-R-101) and `codex/app_server.rs` (PK4A-R-150). Ids PK4C-R-100..129.
- PASS, no critical, high or medium.
- TS4-H3 accepted:
  - Abandon is set only after the leader exited plus `drain_grace`.
  - Exit already needs the same never-abandoning send.
  - Every abandon path ends.
  - No frame is duplicated, reordered or delivered after EOF.
  - Loss accounting is unchanged.
- The two concurrency tests passed 50/50 each on the head and are red on the red commit.
- PK4A-R-101 matches the spec and the recordings for all four modes.
- PK4A-R-150 is consistent with both schema versions.
- Nothing is loosened. Eight mutants: five killed, three survive (lows R-100..R-102).

**Half B, agy** (`.hoh-dev/m4-preqa/pk4c-review-agy-final.txt`, evidence `pk4c-review-agy-evidence/`).
- Scope: hoh-app host. `public_stream.rs` (LOW17-R-101) and `product.rs`/`runner.rs` (S2D0-R-100/101). It also read the
  two STOP reproductions, read-only. Ids PK4C-R-130..149.
- PASS: the reds fail on their red commit, and each new test passed 30/30 on the head.
- Module runs: public_stream 65, runner 4, watchdog 10, product 44, doc 1 (E0624 only).
- The STOP reproductions are confirmed and consistent with P4C-Q1/Q2. Nothing is loosened.

| Finding | Severity | Disposition |
|---|---|---|
| PK4C-R-130: with no group Busy before the non-Busy refusal, the per-part `store_one` loop can commit a part's diagnostic before later parts are stored. An 800 ms drain abort at that await leaves them behind the diagnostic. The lead verified this at `public_stream.rs:358-362`. | medium | Fixed in fix 1 (Codex), red first |
| PK4C-R-131: the merged `blocked_ms` was not asserted (mutant M2 survived) | low | Pinned in fix 1 |
| PK4C-R-100: the abandoned frame's end-gap offset was not pinned (mutant m4) | low | Pinned in fix 1 |
| PK4C-R-101: the delivered frame's verdict was not asserted (mutant m9) | low | Pinned in fix 1 |
| PK4C-R-102: the new break is shadowed by the break at `:1353` | low | M4 low batch |
| PK4C-R-132: the gate/receiver wiring is covered only by `tests/product.rs` `product_public_streams::test_011_05_db_busy_pauses_inactivity_and_cancel_still_reaches_process` | low | M4 low batch. pre-pr's workspace section runs that test. |
| PK4C-R-133 | low | M4 low batch |

Pass condition met: no critical or high finding. The only medium went to fix 1.

## Re-review of fix 1 (agy, fix diff only; author Codex, reviewer differs): PASS

- Diff: 1d910a4b2..111912163 (two files, +86/-22).
- Frozen read-only checkout at 111912163. Ids PK4C-R-200..229.
- Report: `.hoh-dev/m4-preqa/pk4c-review2-agy-final.txt`. Evidence: `pk4c-review2-agy-evidence/`.

Verdict: PASS, with no critical, high, medium or low finding.

- **PK4C-R-130 accepted.**
  - Both fallback paths now run one loop that stores every part before any diagnostic. Each part is handled exactly
    once, and no event id is reused.
  - The delay table matches the code.
  - The diagnostic names `parts[i]`, not `pending.part` after `store_pending`. The two give the same event id and
    payload: `Pending::prepare` can only lower `complete`, never the four identity fields that `record_backpressure`
    reads.
  - `store_one` still serves the single-part path, and its other callers are unchanged.
- **PK4C-R-131 accepted.** The lower bounds follow from the two 50 ms retries and the single sampled group delay, so
  the test cannot flake under load. Mutant M2 fails with `[54, 54]`.
- **PK4C-R-100 and R-101 accepted.** Both assert real state, and mutants m4 and m9 are killed.
- **No assertion loosened** against 1d910a4b2.
- **Runs:**
  - the red is red on 62c7842db;
  - on the head, public_stream 66 passed / 3 ignored and process::tests 23 passed;
  - each of the four tests passed 30/30;
  - all 8 of the reviewer's own mutants were killed.

## Open items

- **PK4e:** P4C-Q1 (omit the all-zero public_output_lost end gap in the end transaction) and P4C-Q2 (carry the
  executor_lost PublicEndGap into the reconcile end transaction). Codex, after this package merges.
- **Lows** PK4C-R-102, R-132, R-133: M4 low batch (`.hoh-dev/m4-low-backlog-lead.md`).
- **PK4C-FIX1-PREPR (low):** `scripts/dev/pre-pr.sh` takes the test slot without re-checking the measure marker. This
  causes a delay only. Lead backlog.

## Verification

- The developer's evidence: `.hoh-dev/self-tests/m4-preqa/pk4c/` in the developer's worktree, copied to
  `.hoh-dev/m4-preqa/pk4c-worktree-self-tests-final/` at merge.
- Pre-pr runs on the rebased head that carries this record. The result is in the PR description.

# Review record: M4-T05 S5b-P (the parametric message block producer, its component test and Step B)

## What

M4-T05 slice S5b-P (the S5b plan's producer part; REQ-012 AC-012-01 groundwork, REQ-064 measurement input; lead
decisions in `.hoh-dev/m4t05/s5b-lead-decisions.md`). It touches no client file, so it ran ahead of S5b-1/2/3:
- `crates/hoh-app/examples/m4_measure/block.rs` and `main.rs`: `m4_measure agent --mode block --kind message`, a Pi RPC
  message block producer with an exact byte length `N`, a delta size `D`, three markers at exact offsets (start,
  `floor(N/2)`, end), multi-byte UTF-8 filler, every frame within the 1 MiB + LF limit (refused before any byte is
  written), a refused marker prefix the product's redaction would change, and an atomic run record;
- `crates/hoh-app/tests/m4t05_s5b.rs`: 5 MiB component tests (small deltas stored as inline parts, large deltas as
  `public_segments`) proving the reassembled body byte-identical from public HTTP reads only, bound to the block's one
  `complete=true` end event;
- `docs/m4-t05-s5b.md`: the producer interface, the Step B table and the Tool-kind status.

Step B (release binaries, product path: approved spec through StartRun + ApproveSpec APPROVE_ONLY, bootstrap Run
cancelled and verified CANCELLED, no SQL seeding of the measured block) confirmed plan Q4: deltas <= 16 KiB give
bodies over 4 MiB stored entirely as inline parts (20 MiB: 1,280 parts of 16,384 B; 100 MiB: 6,400), so the E-based
seek over inline parts is on the critical path; `D = 5000` coalesces past 16 KiB and spills to 262 segments. The
producer is reused at 100 MiB for M4-T10 (P3). No CR, contract, SQL or product source change.

Developer: Pi (runs 1-4, fix 1, fix 2). Commits: 'M4-T05: S5b-P red: parametric message block producer stub and tests
(REQ-012, REQ-064)', 'M4-T05: S5b-P: parametric Pi RPC message block producer and 5 MiB component tests (REQ-012,
REQ-064)', 'M4-T05: S5b-P M3: exercise every UTF-8 residue in delta boundary test (REQ-012, REQ-064)', 'M4-T05: S5b-P
docs: producer interface, Step B table, and Tool pending note (REQ-012, REQ-064)', the fix-1 red, fix and docs commits
('M4-T05: S5b-P fix1 red: ...', 'M4-T05: S5b-P fix1: ...', 'M4-T05: S5b-P fix1 docs: ...') and the fix-2 red and fix
commits ('M4-T05: S5b-P fix2 red: ...', 'M4-T05: S5b-P fix2: ...').

Run 1 stopped BLOCKED before any change (no Tool block over 1 MiB on the product path; the lead re-scoped the slice to
the message kind, the Tool kind stays with S5b-3). Run 3 stopped at Step B on `no_spec` (an empty scratch project is
BLOCKED by design); run 4 prepares the spec through the product.

## Round 1 (one reviewer)

| Reviewer, ids | Verdict |
|---|---|
| Codex gpt-6.3-astra, S5BP-R-100..199 (producer exactness, the component test's public-read proof, Step B method and numbers, own mutants, docs) | FAIL. 1 critical, 6 high, 6 medium, 2 low. |

Lead rulings:
- **100 (critical -> medium, docs):** plan §3.1's "never SQL seeding" binds the measured block's bytes, which reach
  the store through adapter, normaliser and host writer; the component test's approved spec comes from the shared
  world fixture, Step B's through the product. The docs say exactly that.
- **101-106 (high) FIX:** the component test builds from a fresh `CARGO_TARGET_DIR` with no example binary and no
  nested cargo (101); Step B binds THE block's `complete=true` end event and the producer's own first-line clocks
  (102, re-measured); tests kill M8 (one end at `N`, contiguous offsets, one watermark), M5 (independent marker
  derivation), M6 (4-byte cut positions), M7 (LF counted at the exact limit).
- **107-112 (medium), 113-114 (low) FIX:** the coalesced-part rule and the `D = 5000` row; unplaceable or overlapping
  markers refused; a redaction-changed prefix refused; SQL scoped to run and block with BLOB lengths and segment refs;
  the cancel verified; an `O_EXCL` temporary record; a real record example; failure paths still await shutdown.

Fix 1 (Pi): M1-M8 killed (source restored byte-identical), the fresh-target component test 14 passed, Step B
re-measured (five rows).

## Round 2 (fix diff, the 'fix1' commits)

| Reviewer, ids | Verdict |
|---|---|
| agy gemini-4-neon-high, S5BP-R-200..299 | PASS. R-100..R-114 resolved. Mediums 200, 201; low 202. |

Mediums after a passing round are fixed red-first and lead-checked, with no new round (docs/19):
- **200 (medium):** the host-commit seconds subtracted a sub-second realtime from `events.created_at`, which is floored
  to whole seconds (`crates/hoh-core/src/time.rs`): 4 of 5 rows were below the producer's own elapsed time. FIX: the
  monotonic client-observed time is the primary metric; the host commit is reported as the 1 s interval intersected
  with [producer elapsed, client observed], recomputed from the recorded results (no re-measurement).
- **201 (medium):** the component test's in-test generator used an ASCII filler, so U+2014 never crossed the product
  path. FIX: the generator mirrors `block.rs`'s `BodyStream` and filler; one `(byte length, sha256)` per `D` for a fixed
  input is pinned in BOTH `block.rs`'s and the component test's unit tests, so drift on either side fails.
- **202 (low):** `message_start` was written before a frame-limit refusal. FIX: both frame envelopes are checked before
  the first byte; a refusal writes 0 bytes.

Lead check of fix 2 (2026-12-13): the diff is the three files the report lists. The component test's assertions are
unchanged apart from the generator (no part-size assertion existed to loosen); the pinned constants are equal in the
two tests; the red run failed for the stated reasons (component digest mismatch on the old generator; 101 bytes
written before the refusal); the Step B intervals follow from the recorded results. Accepted.

## Checks

Fix 2 (Pi, `.hoh-dev/self-tests/m4t05/s5bp/fix2/` of the worktree): red build, static and bundle rc 0; one slot
session: red cells rc 101 as stated, the block-side pin 1 passed on red; green `m4_measure` example tests 18 passed,
`m4t05_s5b` 15 passed; green static and bundle rc 0. Branch rebased by the lead onto main 726cbd98 (9/9 '='). Pre-pr on
this record commit.

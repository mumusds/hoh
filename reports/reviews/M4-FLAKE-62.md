# Review record: FLAKE-62 (5 MiB small-delta message: an early text flush is a legal storage shape)

## Lead summary

Why: `crates/hoh-app/tests/m4t05_s5b.rs` `s5bp_five_mib_message_small_deltas_reassembles_byte_identically` failed four
times in CI and local runs with "expected 4 KiB deltas to be stored as inline parts, got inline=317 segments=2"; reruns
passed. The owner's context review of 2026-12-15 gave the deterministic lead: one timer-due flush of the 50 ms
coalescing window (`crates/hoh-agents/src/public_stream.rs` COALESCE_WINDOW) after the first delta changes where the
published parts are cut, so 4 KiB input deltas can legally publish parts above the 16 KiB inline bound
(`crates/hoh-core/src/persistence/public.rs:20, ~587`), which the store keeps as segments. The reassembled body is
byte-identical either way. The old assertion pinned a timing, not a product property.

Lead ruling (binding for the developer): the timing-pinned branch is replaced by STRICTER checks, never loosened: both
storage shapes pinned with a controllable clock through the real Normalizer and Store, and the host test checks each
stored part's class against its actual published length. Test-only change; the product is not changed.

Developer: Codex (brief `.hoh-dev/dev-tasks/m4-flake62-codex.json`, report `.hoh-dev/flake62/fix-codex-final.txt`).
- Commit "M4: FLAKE-62 red: an early text flush is a legal shape the host test rejects (REQ-012)":
  `controlled_flush::s5bp_early_flush_after_first_delta_reproduces_inline_only_failure` drives the real
  `Normalizer::admitted_coalescing` with a fixed clock, flushes once after delta 1, persists through the real file
  `Store::record_public` and applies the old host assertion: it fails with CI's exact text (inline=317 segments=2,
  parts 20480 and 28672 bytes).
- Commit "M4: FLAKE-62: both storage shapes pinned with a controllable clock, the host test checks each part against its
  published length (REQ-012)": the pure-inline shape (320/0) and the early-flush shapes after delta 1, 2 and 3 (317 + two
  segments: 20/28, 24/24, 28/20 KiB) are pinned through the real store, each with byte-identical reassembly (sha256),
  markers at their offsets once, contiguous offsets and exactly one complete event; the host test keeps every other
  assertion and replaces only `inline_parts == 0 || segment_parts != 0` with the per-part class check against the
  published length and the byte sum. Ten host runs in one slot session all showed 320/0; the whole target 20 passed.

| Round | Reviewer | Verdict |
|---|---|---|
| 1 | Pi (fresh; author Codex), FL62-R-100..149, frozen checkout at the green commit | PASS; lows R-100..R-103 |

Review evidence: `.hoh-dev/flake62/review-pi-report.txt` (the report), `.hoh-dev/flake62/review-pi-evidence/` (130 logs:
the red reproduction with CI's exact text; the whole m4t05_s5b target 20 passed; the host test 10 of 10; product-side
mutants P1-P4 killed; the bundle in lane 1, 2054 tests OK after a first run on a git-less export with 5 environment
errors). P5 (a second end event, product side) NOT_RUN: the reviewer's last slot request was not granted in time.

Lead decisions:
- Round 1 has no critical or high finding: passed.
- FL62-R-100 (low): the new host check alone accepts a coalescing-size regression where every published part exceeds
  16 KiB, which the old assertion rejected; the deterministic pinned-shape tests (pure inline 320/0) kill it and run in
  every gate (debug test profile: CI, pre-pr, the frozen check plan). Deferred to the M4 low backlog with R-101.
- FL62-R-101 (low): the deterministic tests are `#[cfg(debug_assertions)]`; a release-profile run lists 17 of 20 tests.
  Every current gate runs the debug profile. Deferred.
- FL62-R-102 (low, an implied assertion) and FL62-R-103 (low, the developer's mutants were test-side; the reviewer's
  product-side P1-P4 were killed): deferred.
- Note for M4-T10 (from the developer): `crates/hoh-app/examples/m4_measure/block.rs` mirrors this generator; a
  measurement must record the storage shape actually committed (inline and segment counts and bytes), since a 4 KiB
  delta input can produce either shape.

## Self-tests (not acceptance)

The developer's self-tests: `hoh-wt/m4-flake62/.hoh-dev/self-tests/m4-flake62/` (red, green, mutants, ten host runs,
the whole target, the bundle). The branch was rebased onto main 04facedd before its first push (range-diff all "=").
The final run of this PR (bundle, record commit, pre-pr) is in `.hoh-dev/flake62/final/`.

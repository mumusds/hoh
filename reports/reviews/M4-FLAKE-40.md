# Review record: FLAKE-40 (a test SSE reader returned a live event cut at its 16 KiB read boundary)

## Lead summary

Why: PR #237 (typed S5, which touches no host stream code) failed its pull_request CI run 48829471016, job product-app
(17:15 UTC, 2026-12-11), in
`product_public_streams::test_011_05_adapter_item_raw_http_sse_withholds_unredacted_adapter_content` with
`Error("EOF while parsing a string", line: 1, column: 536)` (104 passed, 1 failed, 1 ignored). The push run 48829456616
of the same head passed; the failed job was re-run green and PR #237 merged. The log is
`.hoh-dev/flake-ci/pr237-run48829471016-failed.log`. REQ-011, AC-011-05.

Root cause, as the lead's records finally state it (FLAKE40-R-102): the test helper `hold::client_sse` read
`/v1/events` from a raw TCP socket in 16 KiB reads and returned the raw HTTP/1.1 bytes as soon as they held `: upto`,
the replay mark. The host serves the stream with axum's `Sse` over HTTP/1.1 chunked transfer encoding. hyper encodes one
chunk per body frame (hyper-1.12.0 `encode.rs:128-141`) and axum makes one body frame per Event (axum-0.8.9
`sse.rs:129`), so the framing never splits an event. But the bytes the old reader returned could include a live event
after the mark that was cut where the 16 KiB read ended. The caller parses every `data: ` line strictly with
`serde_json::from_str`, so the cut event failed. The reviewer's probe P13 reproduces this on the red commit. The first
backlog entry and run 1's report named a chunk boundary inside a data line (a partial write under load); that cannot
happen with this framing. The lead accepted the correction and added it to the backlog (2026-12-11T21:54:49Z). The
first two commit subjects keep run 1's wording ("chunk-split SSE data line"); this record carries the corrected
mechanism.

The change is in the test file `crates/hoh-app/tests/product_public_streams/hold.rs` only (no product code):
- Run 1: `client_sse` reads through a new `read_sse_stream`. It decodes the HTTP/1.1 chunked framing
  (`drain_sse_body`), searches for the mark in the decoded bytes, and returns only complete events, those ended by a
  blank line, LF or CRLF (`complete_sse_prefix_len`). A complete but invalid JSON event is still returned and fails at
  the caller. A non-200 response and a malformed chunk size are refused.
- Fix round 1 (R-100, R-101): `read_sse_stream` succeeds only once the decoded body holds a complete line-anchored
  replay mark (`has_complete_replay_mark`: `: upto ` at the start of a line, one or more ASCII digits, then a blank
  line, LF or CRLF). A final chunk or an EOF before the mark is an error, "SSE ended before the replay mark".

The trailing cut covers the real mechanism: the reviewer's mutant M2 (the cut keeps a half event) is killed by the unit
test `test_011_05_flake40_sse_reader_drops_incomplete_trailing_event`.

Developer: Pi (red and fix in run 1; fix round 1).

| Round | Reviewer, ids | Verdict |
|---|---|---|
| 1 | Claude, FLAKE40-R-100..199 (decoder, event cut, leak scan, other readers) | PASS; medium 100; lows 101-103 |

The change is one test reader in one file, so round 1 had one reviewer, not Pi.

Lead decisions (`.hoh-dev/flake40/lead-decisions.md`):
- Round 1 passes: no critical or high finding.
  - R-100 (medium), fixed red-first in fix round 1: `read_sse_stream` returned Ok without a complete replay mark in
    three cases: a final chunk before the mark, an EOF, and data text that contains `: upto`. The s2bp no-leak tests
    `fix1_b`, `fix1_d` and `fix2_reuse` make no positive SSE assertion, so they would then pass on an incomplete replay
    (the reviewer's M5 and M6 pass them). The fix succeeds only on a line-start mark followed by its blank line and
    fails otherwise.
  - R-101 (low) was folded into the same fix, because its tests prove R-100: the run 1 unit tests read a
    `std::io::Cursor`, which reaches EOF, so the mark search was never observed (M3 and M4 passed both, M5 too). The
    new test reads a `tokio::io::duplex` whose writer stays open, with the mark split across chunks and reads, and
    asserts every complete event is returned.
  - R-102 (low) was accepted as a record correction by the lead: the mechanism stated above, not a chunk boundary
    inside a data line. The backlog entry and this record state it.
  - R-103 (low) goes to the backlog (hoh-app test-reader low package): `verification_dispatch.rs:913` `streamed()` is
    correct only while one event is one chunk, and slicing its lossy UTF-8 `String` by byte counts is a latent panic on
    invalid UTF-8 mid-stream. The reviewer judged it not the FLAKE-40 class: it appends a chunk only once fully
    received, each chunk is one whole event, and `from_utf8_lossy` can only touch the incomplete tail chunk. So the
    developer's "medium" is not confirmed.
- Same flaw elsewhere (docs/19 root cause): the developer audited the other `/v1/events` readers beyond the brief's
  scope and named `streamed()` (medium in its view) and `host.rs:3569` `replay_begun()` (low). The reviewer found
  `replay_begun()` not a defect: a substring match with no strict parse. `host.rs:3466` (the 409 path) and
  `m4_setup/driver.py` (`http.client` decodes chunked itself) are not affected. The readers that already decode
  chunked (`host.rs` `Subscriber`, `ui_queries.rs` `SseClient`) are not affected. The lead's earlier plan to fix
  `streamed()` and `replay_begun()` in a run 2 is withdrawn; only R-103 stays, in the backlog.
- Fix round 1 (Pi, the author, not Claude) was checked by the lead, with no further round: the round passed on no
  critical or high, and the finding fixed was a medium (R-100, with the low R-101 folded in). Following the docs/24
  lesson, the lead diffed the red tests' bytes between red and green:
  - The green diff touches only `read_sse_stream` (a `saw_replay_mark` flag; a break on a complete mark; the error
    "SSE ended before the replay mark" when the stream ends without one) and the new `has_complete_replay_mark`. All
    green hunks are inside those two functions; no test byte changes between red and green.
  - The red commit changed the input of one existing test,
    `test_011_05_flake40_sse_reader_drops_incomplete_trailing_event`: it gains `: upto 1\n\n` between the complete
    event 1 and the cut event 2, and its comment says so. This was needed because the reader now requires the mark. The
    test still asserts that the incomplete trailing event is dropped, and every assertion is unchanged: not a
    loosening.
  - Red: the three R-100 tests fail for their stated reasons. R-101's live-open duplex test passes on red (run 1
    already searched the decoded bytes) and kills M3, M4 and M5. M6 and R100-A, R100-B and R100-C are killed by named
    tests (below).
  - Accepted.

## Rebase

The branch `task/M4-flake40` (from main "M4-T08: S2 review record (REQ-016)") was rebased onto main "M4: DC-CR046-TYPED
S5 review record (REQ-013, REQ-014)". `range-diff` shows all four commits "=" (`.hoh-dev/flake40/range-diff.txt`). The
branch changes one file: `hold.rs`, 315 insertions and 9 deletions.

## Verification

- Run 1 (Pi, `.hoh-dev/flake40/developer-pi-final.txt`; self-tests under the worktree's `.hoh-dev/self-tests/flake40/`):
  - red: the two new unit tests failed (rc 101) with `EOF while parsing a string`, line 1, column 37
    (`test_011_05_flake40_sse_reader_decodes_chunk_split_data_line`) and column 19
    (`test_011_05_flake40_sse_reader_drops_incomplete_trailing_event`);
  - green: both pass; the adapter test x20: 20/20; `cargo test -p hoh-app --test product`: 107 passed, 0 failed,
    1 ignored (78.68 s); static rc 0 on red and fix; no leftover `__host` process;
  - bundle NOT_RUN: the lane waits timed out (3600 s on the final head; 600 s + 3600 s on red), both logs empty. The
    developer used a bounded wait, against the brief; the lead ruled that only the bundle was blocked.
- Review round 1 (Claude, `.hoh-dev/flake40/review-claude-final.txt`; evidence in `review-claude-evidence/`), one slot
  session (queued 21:43:14Z, granted 21:44:59Z, done 21:50:38Z):
  - red: both unit tests fail (rc 101), columns 37 and 19, the stated reason; head: both pass (1 passed each);
  - the adapter test x20: 20/20; the product target whole: 107 passed, 0 failed, 1 ignored; `cargo fmt --check` and
    clippy `-D warnings` on the product test target rc 0 (`fmt-clippy-head.log`);
  - six mutants: M1 (the decoder ignores chunk sizes) killed by both unit tests; M2 (the cut keeps a half event) by the
    trailing-event test; M3 (the mark searched in the raw per-read buffer) by neither unit test nor the adapter test;
    M4 (the mark never matched) only by the adapter test, at its 31 s timeout (`Elapsed`); M5 (only the first complete
    event kept) only by the adapter test (no `adapter.item`); M6 (`client_sse` returns "") only by the adapter test
    and `fix1_a`. M3 to M5 passing the unit tests is R-101; M5 and M6 passing `fix1_b`, `fix1_d` and
    `fix2_reuse` is part of R-100;
  - 13 edge probes of the reader on head and red (`slot/probe-head.log`, `slot/probe-red.log`); the framing sources in
    `upstream-framing.txt`.
- Fix round 1 (Pi, `.hoh-dev/flake40/fix1-pi-final.txt`; self-tests under the worktree's
  `.hoh-dev/self-tests/flake40/fix1/`):
  - red: the three R-100 tests fail (rc 101) on their own messages:
    `test_011_05_flake40_sse_reader_errors_on_final_chunk_before_replay_mark` ("final chunk before replay mark must
    fail"), `..._errors_on_eof_mid_event_before_replay_mark` ("EOF mid-event before replay mark must fail") and
    `..._ignores_upto_inside_data_line` ("`: upto` inside a data line must not satisfy the replay mark"). The R-101 test
    `..._observes_split_replay_mark_and_all_events_without_eof` and the two run 1 unit tests pass;
  - green: all six FLAKE-40 unit tests pass (1 passed each); the adapter test x20: 20/20; the product target whole:
    111 passed, 0 failed, 1 ignored (79.02 s);
  - seven mutants, the file restored byte-identical after each (sha256
    `5c095733a99ef750f3de66ff47857e0c688055a03fb48dfb88c1135529233f6b`): M3 (the mark searched in the raw read
    buffer), M4 (the mark never matches) and M5 (only the first complete event kept) killed by the R-101 test (M3 and
    M4 at its 30 s timeout); M6 (`client_sse` returns "") by the adapter test; R100-A (a final chunk before the mark
    succeeds), R100-B (an EOF before the mark succeeds) and R100-C (the mark matched anywhere, not line-anchored) by the
    three R-100 tests in that order (`mutants-slot.log`);
  - static rc 0 on red and green; the bundle rc 0 on red and green (green: 1526 tests in 632.959 s, OK, skipped=3; the
    red log reads 1526 tests, OK, skipped=3); no leftover `__host` process; the worktree clean.
- The lead check above (the red and green diffs of fix round 1).
- Self-tests move to `.hoh-dev/worktree-evidence/flake40/` after the merge.

## Not run here

- The live checks: no live agent ran (no agent change).
- The lead's own bundle on run 1's head was stopped before its lane grant (`.hoh-dev/flake40/bundle-head/run.txt`);
  the fix round's bundles on its red and green commits cover that code (lead ruling).
- pre-pr runs on the commit that adds this record, before the PR (result in the PR description).

## Commits (cite by subject; the rebase merge rewrites hashes)

- M4: FLAKE-40 red: chunk-split SSE data line and incomplete trailing event fail client_sse reader (REQ-011)
- M4: FLAKE-40 fix: decode HTTP/1.1 chunked framing and return only complete SSE events in client_sse (REQ-011)
- M4: FLAKE-40 fix1 red: require line-anchored replay mark and live-open SSE tests (FLAKE40-R-100, R-101) (REQ-011)
- M4: FLAKE-40 fix1: require complete line-anchored replay mark in read_sse_stream (FLAKE40-R-100, R-101) (REQ-011)

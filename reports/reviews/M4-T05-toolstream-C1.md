# Review record: M4-T05 TOOLSTREAM slice C1 (reader provenance, frame offset and raw copy)

## What

DC-T05-TOOLSTREAM (draft 4 under r4 final, r5 and r5 final; binding lead design, `.hoh-dev/m4t05/`) slice C1, rules
BR-1, BR-2, BR-5, R-403 and R-404 (REQ-027 AC-027-06, REQ-011). Code under `crates/hoh-agents/src` only:
- the reader's provenance tracker: the JSON reducer records which watched tool frame a string value belongs to
  (`frame/reduce.rs`, `frame.rs`), bounded in depth and key length, without keeping the value;
- the frame's byte offset in the attempt's stdout;
- the raw stdout copy handle (`process.rs`): opened `O_RDONLY|O_NOFOLLOW|O_CLOEXEC`, regular files only, none when no
  kind is watched.

C1 changes no product behaviour by itself: C2a/C2b consume the tracker, D the raw copy. No CR.

Developer: Grok (C1 run, then fix 1). Commits: 'M4-T05: toolstream C1 red: reader provenance stubs and failing
tests (REQ-027)', 'M4-T05: toolstream C1: reader provenance tracker, frame offset and raw copy (REQ-027, REQ-011)',
'M4-T05: toolstream C1 fix1 red: cloexec, kind, depth and peak guards (TSC1-R-100..103) (REQ-027)', 'M4-T05:
toolstream C1 fix1: count the tracker on string close and stack the unit (REQ-027, REQ-011)'.

## Round 1 (one reviewer: r5 final names two only for slices A, C2a and C2b)

| Reviewer, ids | Verdict |
|---|---|
| agy gemini-4-neon-high, TSC1-R-100..199 (reducer privacy and exactness, bounds, the surviving mutant, the raw copy handle, hoh-agents whole) | PASS. No critical or high. Medium 100; lows 101-103. hoh-agents whole 627 passed. The 'before drain' mutant is equivalent: `frame.rs:270` requires `start == 0` on every reachable path. |

Findings and lead decisions (`.hoh-dev/m4t05/s5b-lead-decisions.md`), all fixed in fix 1 (Grok, the author; a lead
check, no new round: docs/19 for a medium after a passing round):
- **100 (medium) FIX:** the C4 test did not assert that the raw copy fd stays out of a child, `RawCopy::len()`, the
  refusal of a non-regular file or that `watched=None` opens nothing; a drop-`CLOEXEC` mutant survived C4. New test
  `test_027_06_raw_copy_fd_is_not_inherited_and_unwatched_opens_none` (`process.rs`); the drop-`CLOEXEC` mutant now
  fails it (the child reads the copy's path). Green on the pre-fix code: the production open was already correct.
- **101 (low) FIX:** a `fileChange` frame carrying `aggregatedOutput` is not watched; a 65-deep plain array gives no
  candidate. The 'no kind check' and 'lose keeps watched' mutants fail them.
- **102 (low) FIX:** at a string close the peak now counts the live tracker (`reduce.rs`); red on the pre-fix code by
  exactly `tracker.bytes()` (496 B).
- **103 (low) FIX:** `Unit::push` returns a stack value `([u8; 4], u8)` instead of a `Vec` per byte; red on the
  pre-fix code (a 24-byte `Vec`).

Lead check of fix 1 (2026-12-13): the diff is the five files the report lists; the decode path keeps serde's escape
and surrogate validation and refuses a unit over 4 bytes; the peak change only adds a live term. Fix 1 re-exported
`Unit` from `frame` for C2b under `#[allow(unused_imports)]` (the lib build has no caller yet). The lead removed the
re-export and its lint exception in this record commit; C2b adds the re-export together with its first caller. The
R-103 test reaches `Unit` by its module path. After that edit: `cargo clippy -p hoh-agents --all-targets -D warnings`
rc 0, the R-103 test 1 passed (`.hoh-dev/m4t05/tsc1-leadcheck/`).

C3 (200 MiB reduction) took 23.87 s before fix 1 and 28.75 s after it, both under the test's bound, in slot sessions
shared with builds of other sessions: a timing under load, not a claim about R-103's effect.

## Checks

Fix 1 (Grok, `.hoh-dev/self-tests/m4t05/ts-c1/fix1/` of the worktree): reds 102 and 103 rc 101 as stated; green slot
rc 0; three mutants rc 101; `cargo test -p hoh-agents --locked --no-fail-fast` 632 passed, 0 failed, 17 ignored;
static and bundle (1843 OK) rc 0 on the red and green trees. Branch rebased by the lead onto main b0041606 (4/4 '=').

## Pre-pr failure and lead fix

The first pre-pr on the record commit failed (`.hoh-dev/m4t05/tsc1-final/pre-pr.log`, workspace step):
`hoh-client --test ui_glyph_inventory` refused the release MIR of `frame/reduce.rs` `Tracker::on_key_byte`
(`u8::try_from(end).unwrap_or(u8::MAX)`, C1's key buffer length): `u8::MAX is not listed in EXTERNAL_CONSTS`. The
inventory scans every product crate's MIR; neither the developer's hoh-agents runs nor the review ran that hoh-client
target. `u8::MAX` is the only production use of a `u8` constant path. The lead added `u8` to `EXTERNAL_CONSTS` with
the text of its siblings `i32`, `i64`, `u16`, `u32`, `u64` and `usize` ("primitive integer MIN/MAX boundaries;
numeric, no text"): a numeric constant cannot carry a UI glyph, and the inventory still refuses every other new
external prefix. Pre-pr re-run on that commit.

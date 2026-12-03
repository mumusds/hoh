# Review record: M4 flaky test FLAKE-8 (torn debug draft and command log)

## FLAKE-8 fix (lead summary)

Why: the product job of PR #172's push run (47002635492) failed in tui_pty: `s4_recorded_draft` read the debug draft
(`HOH_DEBUG_TUI_DRAFT`, a ~32 KiB JSON body the TUI rewrites after every draw with `std::fs::write`) while it was being
rewritten, saw an empty file or a page-sized prefix and mapped the parse failure to Null. The developer (Grok)
reproduced the cause on the product writer with a race test (red 10 of 10 on `std::fs::write`: about 1,000-1,500 torn
reads of about 90,000 per run) and found the same class in the debug command log (`HOH_DEBUG_TUI_COMMAND_LOG`), where
the draw thread and the worker both appended with `writeln!` and two JSON records merged into one line. Fix (debug
builds only, release compiles none of it): the draft is written to `<file>.tmp` in the same directory and renamed over
the target; command-log lines go through one `append_line` (a process-local lock, read, publish whole). Both race tests
green 10 of 10, `test_010_03_*` 10 of 10 in the slot, pre-pr exit 0. No assertion was removed or loosened.

| Round | Reviewer, session | Verdict |
|---|---|---|
| 1 | Pi, attempt `c9ca1adb`, FLAKE8-100..199 | PASS; lows 100 (append_line's comment says writeln! splits the JSON and the newline in two writes; serde_json's Display writes per fragment: wording only), 101 (the temp name `<file>.tmp` has no pid or counter: two publishers of one file would tear it; unreachable today: one draft writer, the log serialised by the lock, no tui_pty test shares a path between two processes, all ten sites checked), 102 (pre-existing, outside the diff: `HOH_DEBUG_TUI_SEQS` is still an O_APPEND `writeln!` and a link switch can overlap the old and new SSE threads, merging two seq lines; no current test hits it), 103 (append_line rewrites the whole log per line, O(n^2) bytes; logs are at most about 20 lines in tui_pty), 104 (the log race test's writers stop at 300 appends, so 150 ms is an upper bound, not a window) |

Lead decisions:
- Round 1 has no critical, high or medium: passed. The reviewer's six mutants (the old fs::write draft, two forms of
  the old writeln! log, the lock removed, an in-place publish, no newline) were each caught 10 of 10.
- Lows FLAKE8-100..104 go to the M4 low package (LEAD-LOW-16). 102 is the same class as FLAKE-8 (a debug trace a test
  parses while another writer appends): the low package moves every debug trace writer that a test parses onto one
  atomic append path rather than fixing the seq trace alone.

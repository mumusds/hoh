# Review record: M4 flaky tests FLAKE-11, FLAKE-12 and FLAKE-13

## Lead summary

All three were reproduced deterministically before the fix, found to be test defects rather than product defects,
and fixed without removing or loosening what the tests prove. Developer: agy.

- FLAKE-11 (tui_pty `wide_glyphs_typed_into_the_editor_take_two_cells_and_are_erased_whole`: cursor (28, 10) instead
  of (28, 6)). strace showed that ratatui writes a frame in two write(2) calls 38-71 microseconds apart (the cells and
  the cursor show, then the cursor move), as FLK-16 found before; the client positions the cursor on every frame, so
  the product is correct. The test waited for the editor text only and read the cursor of the first write. Fix: the
  waits require the text and the cursor position. A PTY reader pause hook in the test harness splits each frame after
  the cursor show, which reproduces the failure deterministically; that regression test stays. No other test reads
  the cursor after a text-only wait.
- FLAKE-12 (test_m4measure OutboxInvariants and CloneProject under load). The 3 s and 0.3 s deadlines were the
  tests' own and clamped 55 and 4 spawns of a Python helper; the product's budget (600 s) was not involved. Fix: the
  tests wait on the host.log event they need. Loaded loops green.
- FLAKE-13 (tui_pty `test_005_01_a_detached_run_survives_the_hangup_and_attach_sees_what_happened`: one Commander
  turn more after the attach). The extra turn came from the stall detector's supervisor.retrigger (STALLED) with its
  2 s debounce; a probe without any attach shows the same turn, and attach and detach use read-only routes. Under load
  the attach took more than 2 s and the turn fell inside the comparison. Fix: the comparison of the Run's work
  excludes Commander tasks (the codebase's pattern) and asserts exactly one in-flight Developer attempt, still
  RUNNING; a deterministic test triggers a Commander turn inside the attach window.

| Fix | Reviewer, session | Verdict |
|---|---|---|
| FLAKE-11, FLAKE-12 | Grok, FLAKE1112-100..149 | PASS; low 100 (the regression test's split counter covers the whole run, not the erase frame) |
| FLAKE-13 | Grok, FLAKE13-100..149 | PASS; low 100 (with Commander tasks excluded, a supervision turn an attach caused without a commands row would pass: allow only Commander turns whose trigger precedes the attach watermark) |

Lead decisions:
- Both reviews have no critical, high or medium: passed. Lows FLAKE1112-100 and FLAKE13-100 go to the M4 low package
  (LEAD-LOW-24).

# M4-T07 S4b-2 step 2a: every TUI cell comes from one measured canvas

Scope: CR-048 decisions 1 to 3, AC-015-01; design `.hoh-dev/m4t07/dc-s4b2-step2.md` (P1 to P8, Amendment 1). Slice 2b (the draw-path
guard, the four-path PTY cases, the tui-pty regeneration and the flip of `ADOPTS_LAST_COLUMN_EXCEPTION`) is not part of it:
the constant stays `false` and AC-015-01 is not accepted by this step.

Authors: Codex (the step), Claude (the lead's rebase onto PK5a: its 4-cell gutter is a parameter of the canvas walk, and its
tests expect what the measured table draws).

## Round 1 (2026-12-23, head 'its tests expect what the measured table draws', two complementary halves)

| Half | Reviewer | Verdict |
|---|---|---|
| Canvas, spans, rows, editor (R-1300..1349) | Pi | PASS: no critical, high or medium; 927 lib tests pass; five mutants, all caught |
| Startup order, terminal lifetime, locks, tests (R-1350..1399) | Grok | PASS: no critical, high or medium; the two attach regressions 10 of 10 each; two of three mutants caught (R-1352) |

Grok's whole `tui_pty` run had one failure, `FACILITY_MISSING: HOH_ENOSPC_MOUNT is unset`: the review shell had no facility
variable. The test passed with the recorded mount.

## Findings

| Id | Severity | Disposition |
|---|---|---|
| R-1300 | low | Accepted and stated: on the pages that ratatui wrapped before (drawer, baseline, key bindings) a line may break at U+00A0. Display only; the Timeline body did so before. M4 T07 low batch |
| R-1301 | low | Fixed: the wide-head test starts behind heads of two columns again |
| R-1302 | low | Noted: on a very long logical line the multi-line editor's window owns its wrap origin. It has no product caller yet |
| R-1303 | low | Noted: process deviations of the review session, no product effect |
| R-1350 | low | Slice 2b: a PTY case with a table that fails to load, on every way into the TUI |
| R-1351 | low | M4 T07 low batch: the assertion joins rows without blanks; `viewport_counts_and_resumes_inside_a_fallback` holds the fallback's blanks |
| R-1352 | low | Slice 2b: a test that fails without the first-frame yield, or the yield goes |

## Verification

- The author's self-tests on the older base: `tui_pty` 221, `tui_matrix` 30, glyph inventory 72, `width_*` 160, bundle OK; draw time per
  frame 0.19 ms at 80x24 (0.36 before) and 0.43 ms at 180x40 (0.38 before), within P7.
- The lead's checks on the reviewed head: client lib 927, glyph inventory with the edge lock 72, `width_*` 161, Clippy and `static.sh` rc 0.
- Reports and evidence: `.hoh-dev/m4t07/s4b2-step2a-review*`. The pre-pr runs on the branch that carries this record; its result is in the
  PR description.

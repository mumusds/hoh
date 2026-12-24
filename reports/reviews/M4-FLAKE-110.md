# Review record: M4 FLAKE-110, the T05 driver clicked a row that had moved

Harness only: `crates/hoh-app/examples/m4_measure/tui.rs`, `tui/t05.rs` and the script of `crates/hoh-app/tests/m4t05_s5b/driver_chain.py`. One structure test follows it: `tests/bundle/test_m4measure_driver_structure.py`. No product code, bound or sample rule changes. Author: Codex.

**Failure.** `m4t05_s5b`, case `normal`, stopped twice in CI (PR #334 job 158283702823, PR #342 job 159274551403) with `predicate: required input neighbor not seen`.

**Cause.** The driver took the coordinates of the neighbouring row from a frame while a history page, or the rest of a redraw, was still coming. The page moved the rows and the click selected another one. The red commit reproduces both on a scripted terminal: a click at y = 4 selects `#218`, and the driver stops with the CI's own words.

**Fix.** After a wheel step that makes hoh ask for the next history page the driver waits for that page; before every press it reads the row's position again from a frame that is complete. Both waits end after 2 s with a stop, never with a sample. They lie after a sample's hit and before the next input, so no measured interval contains them.

## Round 1 (2026-12-24, commit 'wait for history and recheck T05 row positions before each press', reviewer Claude)

PASS: no critical, high or medium. The reviewer applied the new rule to 27 stored captures (384 or 404 events a Run): it never asks for a page that does not come. Seven runs of the real driver passed (291 samples, 16 openings, 8 copies each), three of them on two CPUs. A click on a wrong row can only fail a round: neighbour, M1 and opening each demand the named row or block.

| Finding | Severity | Disposition |
|---|---|---|
| FL110-R-100 | low | Backlog: the rule takes the number of loaded events; a fixture Run with an exact multiple of 100 events would stop a healthy round after 2 s. Put the Run's event count into the plan |
| FL110-R-101 | low | Backlog: three of the new lines have no test that fails without them |
| FL110-R-102 | low | Backlog: the two new stops write no `timeout` line, so the failure record lacks the time waited |
| FL110-R-103 | low | Accepted: between the driver's last look (median 25 us before the press) and hoh's read a redraw can still come. It can only fail a round, not pass one |

## After the round: a structure test (2026-12-24, author the lead (Claude), reviewer Pi)

The bundle found what the round had not run: `test_s2c_a_call_past_the_env_in_a_scenario_is_a_named_hit` plants nine forbidden calls before the one place where a scenario asks `env.term()`, and the fix has a second such place. The test now plants each call at every such place, so it asks for more than before; the scan it tests is unchanged.
PASS: no critical, high or medium. Pi's probe: each of the 27 plants stands whole on its line and in its method; a scan that misses `confirm`, `row_update` or `check` fails the test.

| Finding | Severity | Disposition |
|---|---|---|
| FL110-R-110 | low | Backlog, older than this change: the loop has no guard against an empty list of plants |
| FL110-R-111 | low | Backlog: `position` and `history_page` have no such place and so no plant; the scan covers every function of both files (44 of 44, 56 of 56) |

The bundle and pre-pr are the lead's; their result is in the PR description. Reports: `.hoh-dev/flake110/`.

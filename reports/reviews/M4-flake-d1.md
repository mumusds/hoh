# Review record: M4 flake batch D, part 1 (FLAKE-100, FLAKE-114, FLAKE-115)

Test code only: `crates/hoh-app/tests/tui_pty.rs`, `crates/hoh-app/tests/t10tx_pty/mod.rs`, `crates/hoh-app/tests/keyboard/s3a/s3b.rs`. No product behaviour, bound or limit changes. FLAKE-115 changes what one step looks at; no other assertion changes. Author: the lead (Claude).

| Id | Cause | Fix |
|---|---|---|
| FLAKE-100 | `flbr100_test_010_03_…` put its FIFO up after the writer probe's `waiting` line. A job of the host's own that waits in the held lock first uses up the send's 5 s in the queue; the send then enters, waits and times out in one millisecond, and its answer is written before the FIFO stands | The FIFO goes up after the draw thread's `bound` line, about 5 s before the first answer |
| FLAKE-114 | `t10tx_focus_active_attempt_known_…` waited for the padding's last line on the screen. A commander turn of the host's own can put more than a screen of events behind it before the TUI attaches | The test waits until the view says it follows the Run to the padding's last sequence number or beyond |
| FLAKE-115 | `test_016_01_keyboard_traversal_blocks_…` waited for an empty block anchor after `connection.reconnect`. The reset remembers the anchor and the new window brings it back, so it is empty only for a moment, shorter still since FLAKE-113's fix | The step looks at the block action layers: the search that the reset closes stays closed |

Cells (one test, one thread): FLAKE-100 old 2 of 4 failed, the host's probe showing the cause; new 0 of 20. FLAKE-114 with the events made late: old 2 of 2 failed, new 0 of 3; new as it is 0 of 5.
FLAKE-115: a reconnect that does nothing fails the new step; with the look 1.5 s late old 2 of 2 failed, new 0 of 3; new as it is 0 of 8.
FLAKE-114 failed twice and FLAKE-115 once in CI on PR #340 (run 51453242526), so the fixes went into that PR.

## Round 1 (2026-12-23, commit 'flake batch D part 1', reviewer Pi)

PASS: no critical, high or medium.

| Finding | Severity | Disposition |
|---|---|---|
| FLKD-R-100-B1 | low | Backlog, flake batch D: `flbr103` puts its silent host up after the same `waiting` line and has about 180 ms for it; it would fail loudly, never pass wrongly |
| FLKD-R-100-B2 to B5 | low | Backlog: the other waits for that line; no real race found |
| FLKD-R-100-B6 to B8 | low | Backlog: three waits for a padding's last line; their hosts have no bound role and so no events of their own |
| FLKD-R-100-S1 | low | Backlog: assert the second attempt's own probe lines around the release of the lock |

## Round 1 of FLAKE-115 (2026-12-23, commit 'the reconnect step looks at what stays', reviewer Pi)

PASS: no critical, high or medium.

| Finding | Severity | Disposition |
|---|---|---|
| FLKE-R-100 | low | Backlog: after the record, wait for the settled frame too (block back, layers `["expand"]`) |
| FLKE-R-101 | low | Backlog, product question: a block that moved on to a new version while the connection was refused is said to be unavailable and nothing is selected; AC-012-04 names the nearest earlier one |
| FLKE-R-102 | low | Backlog, product question: the notice "已重新连接" is cleared by the new window; a likely cause of FLAKE-61 |
| FLKE-R-103 | low | Backlog: a sentence in docs/m4-t05-s5a.md |

Pi read the product code and the lead's logs and ran no test (as asked). The bundle and pre-pr are the lead's; their result is in the PR description. Reports: `.hoh-dev/flake100/`, `.hoh-dev/flake115/`, `.hoh-dev/m4-preqa/flake-d1-review1-pi-*`, `.hoh-dev/m4-preqa/flake115-review1-pi-*`.

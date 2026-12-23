# M4 tui-backlog-wait: the TUI does not sit out its idle wait with events queued (FLAKE-113)

Scope: REQ-015, `crates/hoh-client/src/tui.rs` and `tui/feed.rs`. A round of the loop takes queued events for at most 25 ms, draws, and then waited a whole tick (100 ms) for input
although events were still queued. With slow events the screen fell seconds behind the host. Now a round that took events and left some only looks at its input and goes on.
Found by M4-T10 S2-C's `m4measure_tui` row "the screen did not settle within 5 s"; the 5 s stay as they are.

Author: Claude (lead session). Reviewer: Pi.

| Round | Reviewer | Result |
|---|---|---|
| 1 (2026-12-23), 8d3da7915's content | Pi | FAIL: R-101 high, R-102 medium, R-103 to R-106 low |
| 2 (2026-12-23), the fix diff | Pi | PASS: R-101 closed, R-102 handled; two new lows |

| Id | Severity | Disposition |
|---|---|---|
| TBW-R-101 | high | Fixed, red first: with the connection refused and no run attached no message is ever taken, so "go on" never ended. `Round.behind` is set only in a round that took a message and left one |
| TBW-R-102 | medium | Fixed: the loop's two lines of wiring have a test; cutting either half fails it |
| TBW-R-103, R-104, R-105, R-106 | low | Backlog: a lone Esc settles up to one round late under a backlog; a pending read queued without a key waits for the next turn, as before; the workers' results have no wake-up; a comment |
| TBW-R-201, R-202 | low | Backlog: the wiring test does not see where `behind` is declared; the refused-connection test could also compare the budget |

## Verification

- hoh-client's library, 931 tests, and the glyph inventory, 72 tests, on the fix. Two lead mutants (go on whenever events wait; the wiring cut) and Pi's three all fail a test.
- On the row that found it, debug build, load 12 to 18, 180 by 40: the screen was quiet 0.51 to 0.69 s after the last event; in 16 recorded runs before the change it took 1.57 to 4.28 s. All 44 tests of `m4measure_tui` passed.
- Reports and evidence: `.hoh-dev/m4-tui-backlog/`, `.hoh-dev/m4t10/c1-settle/`.

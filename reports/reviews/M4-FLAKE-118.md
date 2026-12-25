# Review record: M4 FLAKE-118, a fullscreen block was laid out again for every live event

Product: `App::history_layout()` in `crates/hoh-client/src/tui/app/transcript.rs` (author Codex). Harness: `burst()` in `crates/hoh-app/tests/m4measure_t10/component.py` (author the lead, Claude). No bound, clause or public interface changes.

**Failure.** `t10s2c_reaches_in_workspace_and_focus_on_a_real_pty` stopped in CI with `SCREEN_NOT_SETTLED` at 180x40, on slow runners only.

**Cause, a product defect.** While a block fills the pane and the history below it is scrolled, each live event asked twice where the history's rows are (`reading()`, `reanchor()`), and each time the whole block was laid out, although no history row is in it. In a debug build that is 7.5 ms of processor time an event at 180x40; at 40 events a second a slow processor falls behind, and the screen does not come to rest within 5 s.

**Fix.** A known fullscreen block owns the pane, so there is no layout to look into: 0.22 ms an event. The red test counts the rows that an event prepares.

**A second flake on the same road, in the harness.** Two of 20 slowed runs failed with `LOAD_NOT_COVERING`: the component said "the load is on" at the first event of its own stream, and the driver's proxy, which has another stream, had forwarded none before the first input. It now says so at the third event, as the round's own component on the S2-C branch does. The red test counts events on a clock of its own.

**Slowed runs** (two processors, three busy processes at one processor each, 40 bursts of 400 events in each set): with the product fix alone 18 of 20 passed, no screen that did not settle; with both 20 of 20.

## Round 1 (2026-12-25, commits 'red: count rows laid out during a live event in fullscreen' to 'the component signals a burst at its third event', reviewer Grok)

PASS: no critical, high or medium. The reviewer ran one probe on main and on the candidate: 80 events of history, a block opened in full, more live events than the window holds, then back. Reading window, evicted events, the next history request, the last event and the screen after it are the same on both; only the layouts differ (2 an event before, none now). Resize, Focus, the timeline, an overlay and an unknown block were probed too.

| Finding | Severity | Disposition |
|---|---|---|
| FLK118-R-100 | low | Accepted: the condition also asks for the block's descriptor, the drawing only for its facts. No reached state has one without the other; there the cost would be main's |
| FLK118-R-101 | low | Accepted: the third event leaves about 50 ms and is no proof that the proxy forwarded one. The clause is unchanged: such a run fails, it never passes |
| FLK118-R-102 | low | Accepted: the red test counts prepared rows; the time to settle is the PTY test's |

Seen by the probe on main and candidate alike, not part of this change: a reader who opens a block in full while more events arrive than the window holds does not find the old place on the way back. Backlog.

The bundle and pre-pr are the lead's; their result is in the PR description. Reports: `.hoh-dev/flake118/`.

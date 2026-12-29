# Review record: M4, two defects of the TUI closed before M4-T04

Component work for REQ-012 (AC-012-04) and the reader's place of ADR-041 decision 45. It closes no AC: M4-T04 judges AC-012-04 on its own candidate. Reds: Pi. Product code: Claude, a fresh session for each fix. Rulings: the lead. Reviewer: Codex, five rounds. `CI green` or a self-test here is no acceptance.

## The defects
- **FLKE-R-101 (medium).** After a renewed attachment a selected block that had a newer version, or that could not be brought back, was reported unavailable and nothing was selected. AC-012-04 names both cases.
- **FLK118-OBS (medium).** While a block covered the pane, the place that was being read in history was lost, and its rows were the first to leave.

## What the code does now (ADR-041, decision 45)
- A renewed attachment leaves one bookmark: the Run, the block, the newest version this client has seen, folded or expanded, and the place in the body. It ends when the block is selected again, is known to be gone, another block is selected, or another Run is attached.
- "Seen" is decided by the thread that reads: every reader of a Run's events or Timeline notes the version as soon as the answer has passed its checks, whatever becomes of the answer afterwards.
- One function ends the bookmark as back or gone, and it asks that note at the place where it judges. If the note knows a newer version, the bookmark waits with it and has one more exact read.
- An answer to a page that is not on the screen changes that page's own data only.
- The place under a block that covers the pane is the place read when it was covered.

## Rounds
| Round | Diff | Result | Findings and what became of them |
|---|---|---|---|
| 1 | first fix | FAIL | R-100, R-101, R-102 high; R-103, R-104, R-105, R-106 medium; R-107, R-108 low. All fixed (Amendment 1) but R-106, which is no matter of the restore: live and restored windows draw a replaced version's older row by the same code (backlog D-03) |
| 2 | fix 2 | FAIL | R-150 high, R-152, R-153, R-155 medium: fixed (Amendment 3). R-151, R-154 medium: deferred, below |
| 3 | fix 3 | FAIL | R-200, R-201 high. Third time the same class (a newer version was received and nobody looked), so a design correction in place of a third patch: the readers note (Amendment 4) |
| 4, the cap | fix 4 | FAIL | R-300 high (the App judged by a copy of the note taken earlier), R-301 medium (the source test could be passed by an import). Final design correction (Amendment 6): the note decides at the place of the judgement; the source test goes by bare names |
| 5, final, fresh session | fix 5 | PASS, no critical or high | R-300 closed (96 combinations of state and answer, the round-4 probes unchanged). Two mediums, fixed red first and checked by the lead, without another round (round cap). R-400: an old text that had been read back could show again, after a page of history brought the newer version and that version's row had left the window; the text now leaves by its own version, not by the version the App holds. R-401: the source test passed a function pointer in a module constant; what stands in no function is now a place of its own (`item`) and fails |

## Deferred, with what a person meets
| Id | Severity | What | When |
|---|---|---|---|
| R-151 (M4T04-PRE-D-06) | medium | One plan of about 940 tasks fills the window and a late page of another view comes in while it is read: the reader is moved; nothing is lost or wrong | M4-T04's QA looks at it |
| R-154 (M4T04-PRE-D-07) | medium | A body over 4 MiB whose new version ends one or two bytes after the remembered window start, inside its last character: the pane is empty until the reader scrolls | the same |
| M4T04-PRE-D-03, D-04, D-05 | D-03 low, D-04 low to medium, D-05 medium candidate | The older row of a replaced block stays drawn; a new version of a body over 4 MiB inside one attachment starts at its beginning; an answer that comes while the Timeline is on the screen moves the shared scroll value | the same |
| M4T04-PRE-D-08 | low | Another block is selected between the read of an attempt's Timeline and the installation of that window: the version known before stays until the block's next fact | backlog |
| T04PRE5-D-01 | low | While the connection is refused (403), an older preview leaves only at the reconnect | accepted |

## Self-tests on fix 5
All 18 mutants of the author are killed; the reds are red for the reason given, the order of events is set by two seams in the round and by no sleep. hoh-client's whole library: 1081 passed, 1 failed, `signals::owned::tests::the_sweep_counts_a_zombie_as_ended…` (FLAKE-136, known before this work, outside this diff; its part of the library passed on a rerun and the test alone 20 of 20). hoh-app's library, the whole `tui_pty`, the glyph inventory, the client integration tests, `static.sh` and the bundle: rc 0. `tui_matrix` and `pre-pr.sh` were not run at this point.

The lead's fix of R-400 and R-401: both reds failed for the reason given, two mutants are killed; hoh-client's whole library 1083 passed, clippy for its targets, the glyph inventory 116 and the whole `tui_pty` 231 passed, the bundle on this commit. (A first run of the last two failed because the reviewed checkout was still partly read-only and the tests copied that mode; it is kept in `m4t04-pre6/readonly/`.)

## On top of M4-T07 S5 part B, fixes 8 and 9
The 26 commits were replayed on them. Two places had to be put together by hand, both in the client: where the Timeline's list and a page of the Focus are placed. T04PRE-R-102 (an answer for a page that is not on the screen changes that page's own data only) comes first; only when that view is on the screen does the pane move, and then the protection of T07S5B-R-560 ends with it. So T07S5B-R-580 (medium, deferred there) is closed by this rule: the S5b reviewer's own probe `late_timeline_refresh`, red on fix 9, is green here, and `s5b_r580_an_answer_for_another_view_leaves_the_opening_and_its_screen` keeps it (two mutants, one per place, killed). One S5b test called the two answers without their view on the screen; it opens the view first now, its assertions are as they were. T07S5B-R-581 is unchanged and stays deferred.

Limited review of this join by Codex, on the tree of the commit before this record: PASS, no critical or high. It found R-580 closed on every path of the Timeline (list, level, detail) and of the Focus but the one of R-450, no assertion, bound or count weaker (26 commits compared pair by pair), and its six mutants were killed. Three mediums, each red on S5b's fix 9 too, so none comes from the join. They are deferred with that rating; the owner decides on one more change of S5b's opening rules:

| Id | Severity | What a person meets | The smallest fix |
|---|---|---|---|
| T04PRE-R-450 | medium | A Focus page that arrives while a fullscreen block covers the Focus moves the shared place and ends the protection, though nothing changes on the screen | The shared place changes only when the Focus is really seen |
| T04PRE-R-451 | medium | The connection is renewed while an opened block still waits for its body: the block comes back open and loads, and the last rows that were on the screen before Enter leave. One PageDown brings them back byte for byte | The restored opening of the same block keeps what was protected |
| T04PRE-R-452 | medium | A block is opened in history, refused, and then shown fullscreen: its body may take the whole window of events, and no page key asks for more. `/resume` of the same Run brings everything back | A fullscreen opening keeps the rows under it, at least one event to page from |

Evidence: `.hoh-dev/m4t04/` (ruling `dc-t04-pre.md`, prompts, finals, probes), `.hoh-dev/self-tests/m4t04-pre*/`.

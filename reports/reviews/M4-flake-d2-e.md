# Review record: M4 flake batches D (part 2) and E

Tests, and one product change (FLKE-R-102). No bound, limit or assertion is loosened; no retry stands around a test. Each fix has a red commit in which the cause is forced, not waited for. Author: Claude (two developer sessions). Reviewer of both: Grok.

| Id | Cause | Fix |
|---|---|---|
| FLAKE-45 | The fault hook counts Public jobs of all attempts. The Commander's own turn replays the same recorded frames, so its body could be the one refused, and the body under test was stored | DB_FULL meets the write that asks for an object (a body over 16 KiB), and the frames belong to the attempt FULL alone |
| FLAKE-61 | The notice "已重新连接" was wiped by the reconnect's own window, so it stood on the screen for a moment only | The test's proxy keeps the first page of that window until the notice was seen; since FLKE-R-102 the test asks for it after the window too |
| FLAKE-93 | The stand-in command hung 2 s from its own start; a late signal found it ended, and the intent file was removed as it should be | The command hangs until the tool has ended (a release file) |
| FLKD-R-100-B1 | `flbr103` put its silent host up about 180 ms before the second attempt | The worker is parked at its first answer by a FIFO until the silent host is up |
| FLAKE-107 | Enter on Detach ends hoh. Under tmux and ssh the pane reaps it at once, and `deliver` then opened `/proc/<pid>/fd/0` of a process that is gone | Choice 0 uses `Client::leave`; the other choices stay on `deliver`, so an unexpected exit there still fails. The order is forced in the test |
| FLAKE-120 | As FLAKE-45: the diagnostics' commits were counted with the Commander's jobs among them | The frames are DIAG's alone, and every other attempt's public drain is held at the existing test gate |
| FLKE-R-102 (product) | `install_window` clears the messages, and with them the notice of the reconnect that asked for the window | The Run remembers the notice's row until the reconnect's own window is in and writes it again as the newest row. The next window clears it as every other; a new refusal or another Run forgets it |
| FLAKED2-OOS-2 | Two cases of `test_c5fix_400` and `test_c5fix_500` hung for 4 to 8 s from the command's start | Held by the release file, as FLAKE-93 |

PK6A1-R-202 was answered without a change: the client asks for a history page only when the Run has an older one or its events have a gap, and that fixture has neither.

## Batch D, round 1 (2026-12-25, up to the commit 'FLKD-R-100-B1: flbr103 parks the worker …')

PASS: no critical, high or medium. Grok ran each fix green, its red, and one mutant of its own per fix; all four were killed.

| Finding | Severity | Disposition |
|---|---|---|
| FLKD2-R-100 | low | Fixed in batch E: the second wait of FLAKE-61's test asks for the notice and for the refusal's row to be gone, which no frame from before the window meets |
| FLKD2-R-101 | low | Backlog: a test killed before it writes the release file leaves the stand-in for at most 60 s |
| FLKD2-R-102 | low | Backlog: a test process killed by SIGKILL leaves a TUI at the FIFO |

## Batch E, round 1 (2026-12-25, up to the commit 'FLAKED2-OOS-2: the hanging commands …')

PASS: no critical, high or medium. Again green, red and one mutant of the reviewer's own per item: detach that exits with 7, a public drain that takes nothing, a mark that is not taken by the window, a group judged as ended while it lives; all killed. For the product change the reviewer went through a second reconnect, a failed one, paging, a change of the workspace, another Run and a late window; none brings an old notice back or keeps another message.

| Finding | Severity | Disposition |
|---|---|---|
| FLKE2-R-100 | low | Backlog, with FLKD2-R-101: `test_c5fix_500` writes the release file after an assertion, so a failure leaves the stand-in for at most 60 s |

Found by the author outside the batch, in the backlog (low): FLAKEE-OOS-1 (four timed `test_live_adapter` tests over their limit by 4 to 9 ms on a loaded machine), FLAKEE-OOS-2 (the first case of `test_c5fix_400` still hangs for 2 s only).

Self-tests on the final head of batch E: each changed test ten times (40 of 40 and 30 of 30), the ctrl-c case on the four matrix paths, `product` 128, `tui_pty` 232, hoh-client's lib 965, the glyph inventory 116. The bundle and pre-pr are the lead's; their result is in the PR description.

## FLAKE-121 (added 2026-12-26; author: the lead, reviewer: Grok)

The first pre-pr of these batches had one red test, outside their diff: `test_033_04_deleted_requirement_cancels_unfinished_writer_attempts` did not see CANCELLED within 5 s. Its Attempt is written by SQL without a launcher record or a cgroup, so any younger process of the user whose environment cannot be read holds the termination proof (DC-FLAKE35: fail closed, as designed). Other sessions on the machine start such processes. Forced with such processes for 12 s the old test fails and the new one passes; while they stay, the new one fails too and names them. The wait is 30 s now, like the other waits for CANCELLED (15 to 60 s); no AC or document has the 5 s.

PASS, no findings: the cause is proven, a cancel that never ends still fails, and the file has no second wait of this kind.

## FLAKE-14, FLAKE-125 (added 2026-12-26; author: the lead, reviewer: Grok)

- FLAKE-125 (`a_group_that_churns_is_never_seen_empty_until_it_is`) and FLAKE-14 (`a_group_is_watched_through_its_settle_however_slow_the_writes`): the machine did not run the watching thread for longer than HELD_FOR, so the product lost track of the group, as ADR-019 decision 8 means it to. Such a try, measured by the test (or named by `lease.lost_track`), says nothing and is made again, ten and three in all; every other outcome fails at once.

PASS, no findings. A `look` that always answers Lost fails at once; a settle that stops for 200 ms between two looks loses track in all three tries and fails.

## FLAKE-129 (added 2026-12-27; product; author: the lead, reviewers: Codex, and agy in the final round)

The whole pre-pr of this branch had one red test, not caused by its diff: in step 6 of `test_011_02_team_pending_historical_focus_and_reused_session` the Focus on developer epoch 2 had neither an attempt nor content for 10 s. The defect is on main too. An attempt's end had come by the event stream, the snapshot that still named its role active was not renewed yet: the Focus pinned in that moment could not tell its attempt, asked for no read, and nothing asked again (AC-011-02).

Four patches failed their review by Codex (FLK129-R-100 to R-105, R-200 to R-204, R-300 to R-305, R-400 to R-406). Two rebuilt in the client, from a window of events, which attempt was under way at a watermark: events may be behind the snapshot or ahead of it, a move names no binding, a session is used again. Two asked the host in a second read, which became a protocol of its own (when to ask again, for which question, what a new window does to it, where the scan ends). A fifth, a read of the binding's timeline, was dropped by its author before a review: that route filters inside a window of 768 rows and can say a false 'none'.

Root-cause correction after the cap: getRun already found these attempts for `active_roles` and kept only the role. The same statement now gives role, role epoch and attempt; the projection has `active_attempts` beside `active_roles` (a free object, ADR-036 S5), from the read that says the bindings. `App::focus_attempt` takes what the events suggest if the snapshot lists it too or the events prove it (they have reached the snapshot and name the binding), else the attempt the snapshot lists under the member's binding. No request, no waiting state.

The one final round, two fresh sessions on the frozen patch (sha256 4e308f09...): **Codex PASS**, no critical, high or medium, one low (R-500); **agy PASS**, no critical or high, one medium (R-550), one low (R-551). All three name one gap of the tests: the proof by the session alone, by role and epoch alone, and at the snapshot's own point were not told apart; both reviewers showed with probes of their own that the product does it right. Fixed by the lead in the tests alone (`test_011_02_an_attempt_under_way_proves_its_binding_by_session_or_by_role_and_epoch`); the reviewers' three surviving mutants fail now.

Self-tests: `transcript_tests/focus_attempt.rs` (ten orders of events and snapshot; another binding's attempts; each proof alone), `test_011_02_get_run_lists_the_attempts_that_run_under_the_present_bindings` by HTTP, a component of the one-H matrix (`s3_one_h.rs`); 12 mutants of `focus_attempt` all fail. Before the final round: hoh-core 1775, ui_queries 102, hoh-client's lib, tui_pty `test_011_02` 2, glyph inventory 116, clippy of the workspace, all rc 0.

Base, not made worse, in the backlog (FLK129-OOS-1 to OOS-5): an idle snapshot with newer events that name the role alone; a Focus body request that meets a new window or a 503 is not made again by itself.

# Review record: M4-T08 S3BF1-D-001 (the Timeline anchor stays on a row the window shows)

## What

S3BF1-D-001 (medium, from the S3b final audit) under REQ-016 (AC-016-03, AC-016-04): on a long project the Timeline
follow view showed the tail with no `>` row, because a tail-first load selected event #1 above the window. The rule
adopted for the fix (S3BF1-Q1, S3BF1-Q2, lead rulings) is: exactly one `>`, on a block of the current fold, on a row the
window shows. A load selects the newest event, AUTO, and follows the tail. A user's selection (Up/Down/Home/End, a
click, a page's re-selection, a detail read) pins it.

The binding design after round 2 is DC-T08ANC-2 (lead, `.hoh-dev/m4t08/dc-t08anc-2.md`), in three parts.
- **D1:** intent (Follow / Pin / Paged), not position, is what events set.
- **D2, D2a:** one reconcile step per frame, on that frame's measure, is the only code that moves the window to the
  anchor or derives the anchor from the window (ADR-041 decision 13: the body is laid out once per frame).
- **D3:** the anchor always belongs to the current fold.
- **D4:** the marker row of a block is its first row when that row is in the window, else the top row of a window
  inside one tall block.
- **D5:** a detail is a user's reading.
- **D6:** a frame-by-frame test matrix.
- **Addendum 1, D7:** the logical page position is kept apart from the drawn window.
- **Addendum 2:** the logical position serves moves toward older content only (PageUp, Home, the top-edge test, an
  older seek). PageDown, End and a newer seek step from the drawn window. After a resize the logical position follows
  the drawn window.

No CR, contract, check plan, gate or threshold change. Files: `crates/hoh-client/src/tui/app.rs`, `timeline_view.rs` and
its new test module `timeline_view/tests/anchor.rs`, `viewport.rs`, `click_tests.rs`;
`crates/hoh-app/tests/keyboard/s3a/s3b.rs`, `keyboard/click.rs`, `tui_pty.rs`.

## Authors and reviewers (the reviewer differs from the author in every round)

| Step | Agent | Commits (by subject) |
|---|---|---|
| fix | Grok | 'M4-T08: S3BF1-D-001 red: the tail window has no selected row (REQ-016)'; 'M4-T08: S3BF1-D-001: the selected Timeline row stays inside the window (REQ-016)' |
| round 1 | Pi | FAIL |
| fix 1 | Grok | 'M4-T08: S3BF1-D-001 fix1 red: the follow view, wrapped rows, a dropped selection and paging from a pinned window (T08ANC-R-100..103) (REQ-016)'; 'M4-T08: S3BF1-D-001 fix1: a load follows unless the user selected, visibility by the first row (S3BF1-Q2) (REQ-016)' |
| round 2 | Codex | FAIL -> DC-T08ANC-2 (the same class twice) |
| fix 2 | Claude (fresh) | 'M4-T08: S3BF1-D-001 fix2 red: the anchor matrix, frame by frame (DC-T08ANC-2; T08ANC-R-200..203) (REQ-016)'; 'M4-T08: S3BF1-D-001 fix2: one reconcile step for the Timeline anchor (DC-T08ANC-2) (REQ-016)' |
| round 3 | Codex | FAIL -> Addendum 1 |
| fix 3 | Claude (fresh) | 'M4-T08: S3BF1-D-001 fix3 red: one lay-out per frame and paging to older pages by real keys (DC-T08ANC-2 addendum 1; T08ANC-R-300, R-301) (REQ-016)'; 'M4-T08: S3BF1-D-001 fix3: measure, reconcile and lay out once; the logical page position apart from the drawn window (DC-T08ANC-2 addendum 1) (REQ-016)' |
| round 4 (the cap) | Codex (fresh) | PASS, one medium |
| fix 4 | Codex | 'M4-T08: S3BF1-D-001 fix4 red: a page difference does not survive a resize (T08ANC-R-400) (REQ-016)'; 'M4-T08: S3BF1-D-001 fix4: a page difference is bound to the size it was computed for (DC-T08ANC-2 D7; T08ANC-R-400) (REQ-016)' |
| fix 4 check | lead (Claude) | no further round (round-4 rule) |

Reports and evidence (not in git): `.hoh-dev/m4t08/anchor-*-final.txt` and `anchor-review*-evidence/`.

## Findings and decisions

| ID | Severity | Round | Finding | Decision |
|---|---|---|---|---|
| T08ANC-R-100 | high | 1 | a live reload re-pinned any surviving anchor: the follow view froze during a run | fixed in fix 1 (S3BF1-Q2: a load follows unless the user selected) |
| T08ANC-R-101 | high | 1 | visibility judged by any row of the block, while `>` is drawn on its first row only | fixed in fix 1, then D4 |
| T08ANC-R-102 | medium | 1 | a selection absent from a new page kept the old anchor | fixed in fix 1, then D3 |
| T08ANC-R-103 | medium | 1 | no committed test paged from a pinned window (two mutants survived) | fixed in fix 1 (tests), then D6 |
| T08ANC-R-104 | low | 1 | the one tui_pty failure (`an_attached_tui_goes_on_with_its_run_through_a_host_started_again`) | = FLAKE-69; M4 flake batch |
| T08ANC-R-105 | low | 1 | an empty filter page still shows the old anchor line (outside the diff) | M4 low backlog |
| T08ANC-R-200 | high | 2 | AUTO + Enter (detail) + live reload re-selected the tail and closed the detail | DC-T08ANC-2 D5; fixed in fix 2 |
| T08ANC-R-201 | high | 2 | a page's re-selection, then a resize, left the anchor outside the window | DC-T08ANC-2 D1/D2; fixed in fix 2 |
| T08ANC-R-202 | medium | 2 | an older page arriving without a valid layout kept an anchor of the old fold | DC-T08ANC-2 D3; fixed in fix 2 |
| T08ANC-R-203 | medium | 2 | a window inside one tall block had no `>` row | DC-T08ANC-2 D4; fixed in fix 2 |
| T08ANC-R-301 | critical (lead: high) | 3 | Home/End/PageUp laid the main body out twice in one frame (ADR-041 decision 13) | Addendum 1 D2a; fixed in fix 3 |
| T08ANC-R-300 | high | 3 | at 40x8 / 40x5 the window correction undid every PageUp: older pages unreachable | Addendum 1 D7; fixed in fix 3 |
| T08ANC-R-302 | low | 3 | a page inside a tall block stays AUTO and returns to the tail on the next live event (allowed by S3BF1-Q2) | M4 low backlog (usability pass) |
| T08ANC-R-303 | medium | 3 | pre-existing: a continuation row whose public summary itself starts with `> #` looks like a marker | outside the diff; M4 low backlog |
| T08ANC-R-400 | medium | 4 | a non-zero page difference survived a detail round trip and a shrink; the next PageUp skipped a row and repeated a window | fixed in fix 4, lead-checked |

## Fix 4 lead check (round-4 rule: the medium is fixed red-first and checked by the lead, no further round)

Report: `.hoh-dev/m4t08/anchor-fix4-codex-final.txt`; self-tests `.hoh-dev/self-tests/m4t08/anchor/fix4/` (worktree).

- **Red.** The new test `t08anc_r400_page_up_after_detail_and_shrink_skips_no_rows` drives a real local endpoint
  through `load_timeline` and `App::key`. On the fix 3 head it failed at its own assertion: the window right end was 7,
  expected 8 (the old 5-row difference skipped document row 7). Green: `[6,8)` then `[4,6)`.
- **Change.** `page_above` becomes `Cell<Option<(usize, blocks::Room)>>`.
  - It records the list width (`pane`, set by `pane_lines` for this frame) and the measured body rows
    (`reveal.room`), only when the difference is non-zero.
  - `page_position()` uses it only when the last drawn frame has the same size. In every layout class (tiny, compact,
    standard) `frame.main.width` is the width `pane_lines` received, so the two sizes compare like with like.
  - On any other size, PageUp and the top test start from the drawn window (Addendum 2). Selection, `place_list` and
    PageDown clear it as before.
  - A temporary resize and return with no page key in between keeps the difference.
- **Mutant.** Ignoring the recorded size is killed by the new test (rc 101). The source was restored byte-identical
  (sha256 recorded).
- **Results.**
  - `cargo test -p hoh-client --lib`: 809 passed (timeline_view 38, anchor 32).
  - artifact_012: 1 passed. s4_ac012_03: 4 passed. ui_glyph_inventory: 35 passed.
  - fmt, clippy, static, and the bundle before each commit: all 0.
- **tui_pty (one run): 197 passed, 1 failed:** `test_016_01_palette_resume_keeps_the_draft_and_a_choice_only_attaches`
  ("no palette row carries /resume (the last row is 切换焦点)").
  - The lead read the helper (`keyboard/s3a/s3b.rs` `palette_resume`). It ends the search when two consecutive screen
    reads show the same selected label, so a read taken before the DOWN key is processed ends it early. That is a
    test-side race.
  - The test does not open the Timeline, and fix 4 changes only the Timeline page difference.
  - Registered as FLAKE-72 (first occurrence) in the M4 flake batch. The pre-PR run covers tui_pty again.

## Deferred

T08ANC-R-104 (FLAKE-69), R-105, R-302, R-303 and FLAKE-72: M4 low/flake backlog
(`.hoh-dev/m4-low-backlog-lead.md`). ADR-041's text is synchronised with DC-T08ANC-2 D4 at the M4-T08 done record.

# Review record: M4 pre-QA package PK5a, part 1 (Timeline and Focus rows, empty pages, the status row)

## What

Part 1 of PK5a carries four items of the M4 low backlog and one defect the lead found in the first version.

| Item | Change |
|---|---|
| T08ANC-R-303, PK5A-L-1, PK5A-R-100, PK5A-R-200, PK5A-R-300 | A continuation row of a Timeline or Focus list starts with a gutter of 4 blank cells that the wrapping writes (`Content::walk`), so public text never stands where an event's number does. A window inside one block marks its first row `> … text` (ASCII `> ... text`). |
| T08ANC-R-105, T06S5-R-004 | An empty filter or page shows no anchor line, and Enter opens nothing. |
| T06S4201-R-102 | The status page clears the status row even when its facts fit. |
| T06S4201-R-104 | TEST-011-04 checks the task rows on one raw frame. |
| PK5A-R-101 | The Timeline keyboard traversal names its two empty Agent pages and checks Enter there. |

No gate, threshold, locked contract or recorded fixture changes.

Authors: Grok wrote the first version (six commits). Claude (the lead) wrote every fix. Reviewer of every round: Codex
(gpt-6.3-astra), each time a fresh session on a frozen read-only checkout.

## Rounds

| Round | Verdict | Findings and what was done |
|---|---|---|
| 1 | FAIL | PK5A-R-100 (high): public text on a continuation reads as another event's row; R-101 (medium): the traversal's empty pages; both fixed. R-102, R-103 (low): backlog. |
| 2 | FAIL | PK5A-R-200 (high): a blank joined with U+200D passes the content rule of fix 2; R-201 (medium): the ASCII mark is lost at 2 and 3 columns; both fixed. R-202, R-203 (low): backlog. |
| 3 | FAIL | R-200 and R-201 resolved. PK5A-R-300 (high, brought by fix 3): a grapheme of 3 or more cells does not fit behind the gutter and vanishes; fixed. R-301 (medium): deferred. R-302 (low): fixed. |
| 4 | **PASS** | R-300 and R-302 resolved. R-400 (medium): the limit written for R-301 was incomplete; corrected below. R-401, R-402 (low): backlog. |

The class "public text reads as an event row" came back in rounds 1 and 2 after a first fix, so fix 3 is a design
correction: the rule looks at the place of the text, never at the text.

- W1: an event row is the first row of a block: `  #<n>` (Focus `#<n>`), marked `> #<n>`.
- W2: every other row starts with the gutter; text starts in column 5. The gutter is part of the one walk that measures,
  draws and splits rows.
- W3: the mark of a window inside one block takes the gutter's place. `>` is written first; only what follows is cut.
- W4: in a list narrower than 6 columns the gutter is `width - 2` cells.
- W5: a grapheme that does not fit behind the gutter takes what it needs of it. No other grapheme with a width shares its
  row, and a digit is a grapheme of its own, so the row never reads as `#<n>`.

Cost: 4 cells fewer per continuation row, so a long summary can take one more row.

## Round 4 in numbers

- Fix diff: 2 files, +70/-10. The red commit fails for the stated reason (48 of 96 combinations not drawn).
- Round 3's 16 groups: 16 of 16 drawn. 59,280 combinations and 1,792 real frames: no grapheme lost, no row wider than the
  list, no false number.
- Callers without a gutter: 360,192 comparisons with main are byte-for-byte equal.
- Whole hoh-client lib: 907 passed, 0 failed, 2 ignored.
- Two mutants: the repository's tests kill one; the reviewer's probe kills both (R-401).

## Deferred, with the limit

**PK5A-R-301 and PK5A-R-400 (medium).** Let d be the digits of the largest event number shown.
- The Timeline shows whole numbers apart from public text from max(5, 3 + d) columns. Below that, a number or a piece of
  it can look like public text of another row.
- The single-column Focus list cuts a long row for its ellipsis, so a marked row needs 1 more column (ASCII 3 more) to show
  its whole number.

Why this is deferred:
- Every open went to the block of the row that was hit, at every width tried (Enter and double click).
- No such look-alike exists from 40 columns up (every width from 40 to 180, and 200, 255, 320, with numbers up to
  `i64::MAX`).
- Below 40 columns the program already says 窗口过小. AC-013-01, AC-014-03, AC-016-01 and AC-016-04 use 80, 120 and 180
  columns.

Lows in the M4 low batch: PK5A-R-102, R-103, R-202, R-203, R-401, R-402.

## Verification

- Reports: `.hoh-dev/m4-preqa/pk5a1-review-codex-final.txt`, `pk5a1-rereview-codex-final.txt`,
  `pk5a1-round3-codex-final.txt`, `pk5a1-round4-codex-final.txt`, each with its evidence directory. Design:
  `.hoh-dev/m4-preqa/dc-pk5a-rows.md`. Rulings: `.hoh-dev/m4-preqa/lead-rulings.md`.
- The lead's runs on fix 3: hoh-client lib 906/0/2, glyph inventory 72/0; on fix 4: hoh-client lib 907/0/2.
- Rebased onto main 'M4-T07: S4b-2 CI fix: ...' before round 3: every patch equal.
- No PTY test ran in rounds 2 to 4 (the test slot was busy). The pre-pr on the commit that carries this record runs the
  whole workspace with them; its result is in the PR description.

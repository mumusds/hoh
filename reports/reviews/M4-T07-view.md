# Review record: M4-T07, what a reader sees of a selected block stays (T05-VIEW-1 and four mediums)

Component work for REQ-012 and AC-064-02, before the next formal run. It accepts no AC. The owner approved the five items on 2026-12-30. A finding keeps the rating its reviewer gave it. "Lead" means a Claude session.

## The defect and the rule
While the list showed its end and the selected block above it was open, the body of a block below that arrived late pushed the selected block out of the window (T05-VIEW-1, high, agy's rating). The rule now (ADR-041 decision 45, V8): at the end of the list a selected block whose first row was in the last painted window keeps it, whatever body, receipt or observation arrives. A new receipt of the reader's own copy of a block taller than the window shows the block's end instead. New events are followed by a pane that the list's keys do not pin.

The four mediums concern when the protection of an opened block ends: T07S5B-R-581 (one page key of the Timeline is one step), T04PRE-R-450 (an answer for a Focus that a fullscreen block covers), R-451 (a renewed connection to the same run), R-452 (a fullscreen body leaves an event to page on from).

## Rounds
| Round | Written by | Checked by | Result |
|---|---|---|---|
| 1: the five items | Claude | Codex | FAIL: the five closed; new T07S5B-R-600 to R-603 high, R-604 medium |
| 2: one page step, one home of the protection; the lead's rule for End | Claude, lead | Codex, fix diff | FAIL: R-600 to R-604 closed; new R-650 to R-653, R-656, R-657 high, R-654, R-655 medium |
| 3: what the last painted frame decides | Claude | Codex, fix diff | FAIL: R-650 to R-656 closed, R-657 partly; new R-700, R-701, R-705 to R-707 high, R-702 to R-704, R-708 medium |
| 4 (the cap): to follow is a state, fewer promises | Claude, lead | Codex, fix diff | FAIL: R-701 to R-704, R-706, R-708 closed; new R-750 to R-755 high, R-756 low; R-657, R-700, R-705, R-707 open through them |
| Final, after the root-cause correction: computed from the reader's own acts | Claude, lead | Codex, fresh session, fix diff | FAIL: R-750 to R-752, R-755, R-756, R-657, R-700, R-705 and the owner's five closed; new R-800 to R-803 high, R-804 to R-807 medium |
| Fix 7, allowed by the owner on 2026-12-31: take away, do not add | Claude | Codex, fresh session, the diff only | FAIL: R-800, R-805 to R-807, R-750 to R-756 and the owner's five closed; new R-850, R-851 (the walk), R-852 (product) high |
| Fix 8, allowed by the owner on 2027-01-01: those three only | Claude (lead) | Codex, fresh session, the three only | PASS: R-850 to R-852 closed, no critical/high that blocks; new R-900, R-901 high (the walk), not blocking by the owner's rule |

Round 1. R-600: Enter on a tall last block lost its first row; this was the lead's own exception, against the owner's words, and it is withdrawn. R-601, R-602, R-603: a wheel step, a refresh of the Focus and a late answer each met the protection in a place that did not know what another place had decided. R-604: End did not let the kept window go. One class, so a design correction: one page step that says whether it moved, one state that holds the protection, one function that ends it.

Round 2. R-650: a fullscreen block stopped panes that were seen. R-651, R-652: page keys and End judged by the page that was laid out, not by the rows that were painted. R-653: new events beside a late body stayed out of sight. R-654, R-655: Tab and the number of the last receipt. R-656, R-657: test matrices that took what they expected from the same inner numbers. Again one class: the correction records once per paint what was painted.

Round 3. R-700: a body that came one frame after new events took the newest one off the screen. R-701: End at the end of the list with the block out of sight. R-703: the room of a Focus that a small frame did not draw. R-702, R-704, R-708: the lead's paper promised more than the product does or the owner asked for; the paper and the ADR are corrected, the product is unchanged there. R-705 to R-707: test gaps. The cause lies in the lead's design: two of its rules contradicted each other. The correction makes "the pane follows" a state and takes promises back.

Round 4. R-750: with the keys in the list, new events that did not fit took the first row away. R-751: a Tab and an event in one frame or in two ended on two screens. R-752: a renewed connection forgot what the reader had seen. R-753 to R-755: the walk and one matrix repeated the product's own mistake or did not press the real key. One cause, again the lead's design: "the pane follows" was written down by paints, so the end screen depended on which frame came between two facts. The root-cause correction writes down two facts, each only by an act of the reader: the newest row they had seen when they selected, and whether they went to the end of the list since. Whether the first row stays is computed from these and from where the keys are; no paint, event or renewal changes them.

Final round. R-800: PageUp left lines out after a resize or beside a question; the lead's own rule for joining this package with package A, a page step remembered from an older page. R-801: a PageDown, a wheel step or an End that moved nothing ended the protection; the lead's wording "at the end of the list" lacked the owner's condition that something really moved. R-802, R-803: the walk forgot what it could know after an End, and did not judge page keys over a folded block beside a question. The owner allowed one more fix, by taking away.

Fix 7. The remembered step is gone: PageUp goes back the rows that were painted. A step counts as a way to the end only when that whole step moved the window; one comparison decides it for keys, wheel and End, and it now also sees which rows of the document the window shows, because a pinned order that lets go can end on other rows at the same distance from the end. The product code is four lines shorter. R-805: one scan of the window a frame instead of two. R-806: two keys without a frame between them end where they began; with a frame between, PageDown from a page that already shows the last line stays there (no line is left out; deferred with T04GA-F1-001). R-804 is deferred (medium, not shown to be reachable in the terminal).

Check of fix 7. R-852: End inside the open last block turned to its last page, which was shorter, and so reached the end of the list; the comparison of the whole step was not applied to keys inside a block, so the protection stayed, and a line that was appended and read in with Enter stayed out of sight until PageDown. main shows it at once. R-850: after the Timeline the walk went on holding the reader for away from the end while the screen showed the end. R-851: the walk forgot that a block was folded once it was out of sight. The two faults the reviewer planted to show this were each red by other permanent tests.

Fix 8. The keys inside a block use the same comparison of the whole step. (The lead's first form of this let End do nothing over a tall last block whose first row was kept; the PTY scene of IAUD-004 caught it before the commit, and a unit test holds it now.) The walk takes its place from the screen when a list longer than its pane shows its end, and keeps the fold of a block out of sight until a step that selects or opens one. Each counterexample is a permanent test. Because the walk had blind spots in five rounds in a row, the owner ruled on 2027-01-01: a new one keeps its rating, but it blocks only when no other permanent test catches the same fault; product defects block as before.

Check of fix 8 (Codex, 146bba8b1). The 16 and 52 cases of R-852, the six of R-850 and the twelve of R-851 are right, 330 and 160 further cases too, and no case is left of the lead's withdrawn first form. Two new blind spots of the walk, both rated high: R-900 (a step that presses nothing makes the walk forget a known fold) and R-901 (a list that stays whole on the screen after the Timeline keeps the walk's old place). Codex planted the same faults and saw them caught by the permanent tests of R-803 and R-851, and of R-802 and R-850. By the owner's rule they keep their rating and do not block.

## Joined with package A
Package A had changed PageUp too (T04GA-F1-001, a whole page back from a short last page). Both forms of a common rule left lines out (R-651, R-800), so by the owner's answer that change left package A again and the finding waits as a medium: from a short last page PageUp repeats some lines.

## Changed by the lead, checked by Codex with round 4
- A step of the reader laid the pane out twice; two cases need no layout to be decided. The client's unit tests: 900 s before, about 300 s after.
- The wheel in the Timeline runs the step of the page keys (CR-028 section 4). Red first.

## Tests
Three matrices (every movement against every protected state; the orders of late answers; what grows), a table of every order of ten acts up to length three (length five by hand) with an oracle written from the rule, and a walk of random steps judge what is drawn on the screen. 41 mutants, each red by a permanent test. No assertion of an older test is changed. Two older scenes have another key. `m4t04_pre_flk118_obs_the_place_is_back_when_the_covering_block_is_lost` relied on a full window of events pushing the selected block out, which the rule now prevents; it goes to the end by End first. IAUD-004's PTY scene opened a last block far taller than the window and read its last line because the screen went to the end by itself; it presses End now, its expectation is the same.

## Open
Nothing open blocks by docs/19 and the owner's rule of 2027-01-01. Kept in the backlog with the reviewer's rating:
- High, blind spots of the random walk, each fault caught by other permanent tests: T07S5B-R-900, R-901.
- Medium: T04GA-F1-001 (PageUp from a short last page repeats lines, none is left out; as on main) and T07S5B-R-804, both deferred by the owner on 2026-12-31; T04GA-F1-003 (a search result under the edge; as on main); VIEW1-STOP-3 (a question is open and another block above grows by a copy receipt: the selected block leaves the window).
- Low: VIEW1-WALK-LIMIT, VIEW1-OBS-INPUT-ROW, VIEW1-O1, VIEW1-O2, VIEW1-FIX5-OBS-1, VIEW1-FIX5-OBS-2. Note VIEW1-FIX8-M3: one mutant of the new line is red only in the long walk, which the suite ignores by default.

## Runs
On the tree of 146bba8b1 (the commit itself stood on another base then; the trees are equal), 2027-01-01: `scripts/product/static.sh` rc 0; `cargo test -p hoh-client --lib` 1241 passed in two parts; `--test ui_glyph_inventory` 118 passed; `cargo test -p hoh-app --lib` 430 passed, `--test m4t05_s5b` 32 passed, `--test tui_pty` 255 passed; `scripts/check.sh --bundle` rc 0. The long walk by hand: 1683 walks of 60 steps, none failed. Codex ran 74 permanent tests of its choice, all passed. `scripts/dev/pre-pr.sh` runs on 146bba8b1 before the push; the pull request names its result. After that commit only this record is added.

Evidence: `.hoh-dev/m4t10/tailview/` (dc-view1.md, briefs, finals, evidence directories, lead4, lead5, lead7, fix8, land).

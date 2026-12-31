# Review record: M4, the evidence gaps closed before the acceptance of M4-T07, T08 and T10

Component work for REQ-011, REQ-013, REQ-015 and REQ-064. It accepts no AC: the formal run and M4-T04 judge on their own candidate. An audit of the clauses of REQ-010 to REQ-014 and AC-064-04 (Codex and agy, with a second opinion of another agent) named 40 clauses that no planned check would turn red. They were given to three packages of tests, two of which are in this change; where a test showed a defect of the product, the red test came first and the product was corrected. A finding keeps the rating its reviewer gave it. "Lead" means a Claude session, so a non-Claude agent checked the lead's work.

## Parts
| Part | Written by | Checked by | Result |
|---|---|---|---|
| FLAKE-140: the paste scene's high-water mark is read in a process of its own | lead | agy | PASS; FLK140-R-100, R-101 low, backlog |
| Package B2: REQ-013 and the storage clause of AC-064-04 | Codex | Claude, then agy on the fix | round 1 FAIL, round 2 PASS |
| CR-071: identity of F13's row 6; FLAKE-141: a digest contained the letters "ok" | lead | agy | PASS; two mediums and two lows, all taken in before the commit |
| Package A: REQ-010, REQ-012, AC-014-01 | Claude | Codex | FAIL after the final round; NOT in this change |
| Package B1: AC-011-05 with the real runner | Claude | Codex | rounds 1 to 3 FAIL, round 4 PASS |
| Budget 3: a stopped clone's readback asks 1000 ranges in a statement | lead | agy | PASS; two mediums and a low, all fixed; re-check PASS, T10BUD3-R-150, R-151 low, backlog |

## Package A is not here
Its last independent round found two high defects of the product in how the client shows a change of mode that still waits (T04GA-R-300, R-301), and two high gaps in rewritten test judges (T04GA-R-350, R-351), so it stays out and comes with its own change. Known on main until then: under load an older answer of the host can put the shown state back (T04GA-R-255), and a late event or answer can leave a wrong waiting mode, so that Shift+Tab asks for the wrong one. AC-010-02 therefore cannot be accepted yet. AC-015, AC-016 and AC-064 do not rest on it.

## Package B2
T04GB2-R-100 (high): a test that starts itself again wrote a second "running 1 test" to the log, and the integration check would have refused a green run. The child's stdout is dropped now; the re-check found it closed. T04GB2-R-101 (low): the wait asks for the whole first page. T04GB2-R-150 (low): backlog. T04GB2-R-151 (medium, on the fix of FLAKE-141): the pattern now also refuses "OK".

## Package B1
Round 1: T04GB1-R-100 to R-106 high, R-107 and R-108 medium, R-109 low. Round 2: R-150 to R-153 high. The second round was the first one's class again: the expected value and the seen value came from one source, or a neighbouring refusal hid the mutant. So the third delivery followed a design correction in place of a patch: for each assertion a table names both sources, and no single wrong line of the product changes both. The table found twelve more dependent assertions; all were changed. 23 mutants are red.

Round 3 (on that delivery): FAIL, R-200 to R-204 high, R-205 and R-206 low. All nine older highs are red now. What was left is of three kinds: an instant taken for another one near it, a fact recorded after the product had turned it into an answer, a text of which only a piece was looked for (rulings R24 to R30).

Round 4 (the cap): PASS, no critical or high. R-200 to R-204 are closed against the reviewer's own mutants, five new wrong products are red, and 65 places with a scheduling gap of 250 ms left a healthy product green. R-250 (medium): the debug witness counted processes that had ended while they were waited for. R-251 (medium): the exact count over the whole Attempt had been narrowed to one block. R-252 (low): the manifest on disk was no longer read back in one scene. All three were fixed by the lead on the joint branch, R-250 red first, the two older assertions as they were; agy's check of that commit: PASS, T04GB1-R-300 low, backlog. R-253, R-254 low: backlog.

## Budget 3
The formal five phases must end in 3000 s together. The readback of a stopped million-event clone took 76 s, and a first design (two readers at once, reviewed by Claude and agy, corrected by Codex) saved nothing when it was measured; it was withdrawn and nothing of it is in this change. The cause was one loop that started a process for each of 23,113 ranges. The readback takes 7 to 8 s now, with the same numbers: all rows equal the manifest that the Rust helper wrote by its own code. Component round 4 (no acceptance): both clones and the full-disk round PASS, the backfill phase 187 s.

agy ran the old loop and the new statement beside each other through the real helper: 226 cases, no difference. T10BUD3-R-100 (medium): a malformed row of the answer was an exception of another kind or went on to the comparison; each row is checked whole now and the error names it. R-101 (medium): no test held the clamp to the fixture's last event nor the longest numbers; both have one. R-102 (low): the note says that the full-disk round has a start rule of its own. After the fix the 23,113 rows equal the manifest on all three prepared fixtures; seven mutants are red.

## Self-tests of the joined branch
On the commit "M4-T04: gaps B1: what a look met counts the processes left at its end, …", 2026-12-30, all exit code 0:
- `scripts/product/static.sh`;
- lib tests of hoh-client (1095 passed) and hoh-app (430 passed); glyph inventory (116 passed);
- `scripts/check.sh --bundle` (3928 tests);
- the whole workspace in one run: 7286 passed, 0 failed, 194 ignored (these belong to planned checks and to the fault matrix); its stdout alone passed the planned checks' stdout guard;
- the two changed bundle modules on four CPUs (697 tests), run before package A was joined and taken out again; their files are the same in this change.

An earlier run of the whole workspace with package A in it had one failure, T04GA-R-255 again.

## Two red jobs of the first CI run
FLAKE-143 (bundle, Python 3.14): the test that each part of the scale probe keeps its reserves used a fixed end of 1000 s against the machine's clock. With budget 3's smaller reserves it failed on any machine up for less than 14 minutes, as the runner was. The end is counted from the clock now; at five ages of the machine the product is green, and four wrong bounds are red at each of three.

T05-VIEW-1 (tui_pty, the check block that counts its observations): a defect of the product, on main before this change and not touched by it. While the list shows its end and the selected block above it is open, the body of a block below it that arrives late pushes the selected block out of the window; Enter then shows the end of its lines, not their start. With that read delayed by 1.5 s it fails each time, with CI's screen. Nothing is lost, and moving the selection or a page up brings the block back. The test stays as it is. The lead first rated it medium; agy, the independent reviewer, rates it **high**, and that rating stands. The fix belongs to its own change (package V).

Evidence: `.hoh-dev/m4t04/gaps/` (rulings.md, prompts, finals), `.hoh-dev/m4t10/{dc-budget3.md,compround3,compround4}`.

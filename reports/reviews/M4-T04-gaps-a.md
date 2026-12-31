# Review record: M4-T04, evidence gaps, package A (REQ-010, REQ-011, REQ-012, REQ-014, AC-064-04)

Component work. It accepts no AC: the formal run and M4-T04 judge on their own candidate. The package makes the numbered PTY and query scenes assert what their clauses say (docs of the audit: `M4-T04-evidence.md`), and it corrects three faults of the product that the stricter scenes and the reviewers found.

## What changes in the product
- A block whose own body cannot be read says no outcome in its error view, in all eight kinds of block (AC-012-03).
- An older getRun answer or a late event takes nothing back that a newer one wrote (AC-010-01, AC-010-02).
- getRun's `projection` says which change of mode the Run waits for (`mode_pending`: target and seq, or null), read in the transaction that reads the watermark and the mode. The client guesses nothing any more. Shift+Tab takes its target and its `expected_revision` from one answer; without such an answer nothing is submitted (ADR-036).

## Rounds
Author: Claude in every round. The reviewers' ratings stand as they gave them.

| Round | By | Result |
|---|---|---|
| 1 | Codex | FAIL: T04GA-R-100 to R-112, 11 high and 2 medium |
| 2 | Codex | FAIL: R-150 to R-155 high, R-156 to R-160 medium, R-161 low |
| 3, after a design correction | Codex | FAIL: R-200 high, R-201 to R-203 medium |
| 4 (the cap) | Codex | FAIL: R-250, R-255 high, R-251 to R-254 medium |
| Final, after the root-cause correction | Codex, agy | FAIL: R-250, R-255 closed; R-300, R-301 high (product), R-350, R-351 high (judges) |
| Fix 5, allowed by the owner on 2026-12-30 | Codex, agy | R-300, R-301, R-350, R-351 closed; agy PASS; Codex FAIL: R-400 high, R-401 medium |
| Fix 6, allowed by the owner on 2026-12-31 | Codex | PASS: R-400, R-401 closed; no critical or high; R-500 to R-502 medium |

Two causes came back until each was removed as a whole. The judges: a rewritten judge lost a condition of the one before it (R-200, R-250, R-350, R-351); since then an older judge stays as it stood and is called beside the new one, and a frame has to pass both. The product: the waiting mode was guessed from five sources in the client (R-255, R-300, R-301), and one key press took its target from one read and its revision from another (R-400); now the host says the waiting mode and one answer decides.

## The three mediums of the last round
They were handled by the lead, red first, without another round (docs/19).
- **T04GA-R-501, fixed.** The changed PTY helper presses the key once with a revision that is refused, which refreshes the screen's state, so a target computed from the drawn state was no longer seen. Two scenes now press the first key on a stale screen and read the submitted target from the database. With the reviewer's mutant M10 both are red (`AUTO`, right is `PLAN`) and the two older scenes stay green; without it all nine `test_010_02_*` scenes pass.
- **T04GA-R-502, fixed.** An answer whose mode or waiting mode is the empty string made Shift+Tab ask for the first mode of the cycle. It counts as no mode now and nothing is submitted. Two cases of `test_010_02_shift_tab_takes_nothing_that_its_answer_does_not_say` were red before. The real host never sends one.
- **T04GA-R-500, no change of the product.** When a GET gets no answer at all, the client looks for the host again and sends that GET once more (ADR-021, decision 10); this holds for the read of Shift+Tab as well. The reviewer saw the target, the revision and the refusal right in that case: only one answer ever arrives, and it alone decides. An exception for one read would make this key fail after a restart of the host where every other request goes on. ADR-036 says it in these words now.

## After the rebase
main counts every read of the environment in the client by name and body (`t07s4b2b_client_environment_reads_are_accounted_for`). The debug-only record of times that this package adds (`debug_hold::timed`, `HOH_DEBUG_TUI_TIMES`) was missing there and is listed now; the same test holds that a release build has no such read.

## The first CI run
`test_010_02_a_window_that_comes_after_a_newer_answer_takes_nothing_back` failed in both runs of PR #358: `hoh did not exit within 10s`. The fault is the scene's own way out. It pressed Ctrl+C with an empty editor, which opens the menu, and then called the helper that leaves, which presses Ctrl+C itself and so closed the menu again when the first paint came late; Enter then went to the editor. The extra key is gone, no assertion is changed. On four CPUs beside eight busy loops: 2 of 6 red before, 12 of 12 green after. `ioracle_pty_a_check_block_counts_its_bytes_and_observations` failed in one of the two runs: a block below the selected one loaded late and took it off the screen. That is T05-VIEW-1, open on main and corrected by the change of the transcript's view that follows this one.

## PageUp from a short last window: taken out again (T04GA-F1-001)
The package first changed one line of `Blocks::rows`, so that PageUp went back a whole window from a last window of a few rows. That line and its own test are out again; the file pages as on main. Beside a question or after a resize the page that PageUp comes to has less room than the step assumed, and rows are left out. Of 200 walks upwards with a question on the screen, 29 left rows out on main and 39 with the line; after a resize 16 and 16; with neither, none. The owner decided this on 2026-12-31. T04GA-F1-001 stays open as a medium: PageUp from such a window repeats rows and leaves none out.

The line had another reader, which the lead overlooked and CI found: since T04GA-R-108 the Task block of the T05 scenes depends on X alone, its body was 22 rows for pages of 12, and one step back from its last page no longer ended at the head (`missing M3 up`, twice). R-108 stands as it is. The body now has two whole pages, 24 rows, by two further requirements of the target Task; the work Task has them too and the scene's check reports them, so the work Task is accepted with all of its requirements, as before. No assertion and no measured step is changed. A trial that gave them to the target alone left them unaccepted; the Run then ended otherwise, the Tool block stood at the foot of the pane, and the line that names a search hit was under the edge (T04GA-F1-003, backlog).

## Left for later
T04GA-F1-001 (medium, above). T04GA-R-157 (medium: a smaller terminal and PageUp before the next draw skip rows; older than this package, shown on the base), T04GA-F1-002 (medium: End in a large block at the pane's foot; belongs to the change of the transcript's view), T04GA-F4-001 (what an error view shows while its body is read again; put before the QA of M4-T04), T04GA-F5-LEAD-1 (low). After an event that ends the Run the waiting mode stays on the screen until the read which that event asks for. When every answer to a POST is lost, the screen says that the mode was not switched although the host may have accepted it; the last reviewer saw this on the base too and gave it no number.

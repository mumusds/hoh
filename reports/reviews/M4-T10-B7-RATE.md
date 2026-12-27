# M4-T10 B7-RATE: how the A/B of the measuring instrument judges the input rate

Scope: AC-064-02, the check that the instrument itself does not slow what it measures (rate drop at most 5 %, input p95 at most 10 ms more; neither bound was moved). Six commits. This record is about the instrument and its judge only:
no judging run of the loaded row has been made, and nothing here is a formal result.

Authors: Codex (the rule, Amendments 1 to 3); the last commit (7000 inputs) by the lead (Claude). Design: DC-B7-RATE with Amendments 1 to 3 (`.hoh-dev/m4t10/b7/dc-b7-rate.md`), lead.

| Round | Reviewer | Result |
|---|---|---|
| 1 (2026-12-25) | Claude | FAIL -> Amendment 2 (the units of the loaded bound are the six processes; the scale is the log ratio) |
| 2, fix diff | Claude | PASS: R-100 to R-105 closed |
| Amendment 3 (longer unpaced attaches, Thue-Morse order of the pairs) | Claude | FAIL on one medium (R-200), no critical or high -> one constant, one test |
| Recheck of that commit | Codex | PASS: R-200, R-201 closed |

| Id | Severity | Disposition |
|---|---|---|
| B7R-R-100 | high | Fixed: the loaded bound took the pairs of one process for independent (WITHIN in up to 17 % of runs at a true drop of 5.01 %); now six process means with t(5), 4.86 to 5.24 % with normal noise |
| B7R-R-101 | medium | Fixed: the stop rule is gone; a judge that reads one size only fails a test |
| B7R-R-102 | medium | Fixed: arms and records carry their `design`; the judge refuses the arms of a study; the two records have their own names and are never overwritten |
| B7R-R-103 | medium | Fixed: the mean of ln(off/on) is judged against -ln 0.95 |
| B7R-R-104, R-105 | low | Fixed: the attach path and the time stamps are checked; arms that repeat or overlap are refused |
| B7R-R-200 | medium | Fixed: 7000 unpaced inputs an attach (9500 left 3.4 % over the slowest attach seen; 7000 leaves 28.7 %) |
| B7R-R-201 | low | Fixed: a test fails when the reader takes another number than the driver |
| B7R-R-150, R-151, R-250 | low | Backlog: a missing case for the end stamps (the code is right); the text on the limit of six samples when the processes differ in a very skewed way; one phrase in the document that reads like a fixed rate limit |

## Verification and what is open

- The first variance study (2026-12-25, a quiet machine, k = 8, 1000 inputs a size; feasibility) showed that the loaded row at 180x40 would mostly say UNDECIDED. That is the reason for Amendment 3.
- The quiet row of the same session: WITHIN for both sizes (mean drop 0.6 % and 0.7 %, upper ends 2.7 % and 2.8 %).
- `LOADED_REPEATS` is None: the loaded row refuses to run. Open: a second study with the longer attaches, then the number of repeats in a commit of its own, then ONE judging run. If the study says that the row has less than an even chance
  at a true drop of 2 %, it is not run and the design is corrected first.
- CI: see the PR.

# Review record: M4-T10, the driver refused a right attach at 80 columns

Harness only: `crates/hoh-app/examples/m4_measure/tui.rs`, `tui/t05.rs`, `tui/t10.rs`. Author: the lead (Claude). Reviewer: agy (Gemini).

**Failure.** The lead's diagnosis round at the real scale (2026-12-24) stopped in the scenario `t10-block` with `T10 attach identity`: the driver asked for `run <id> ` with a blank after it, and with the fixture's project name and the mode AUTO the first row ends in column 80 with the last character of the id.

**Rule now.** The first row's Run field is read. It has to be the Run's id, whole. Only at the row's edge at 80 columns a part of at least 16 characters is taken; at the wide size of the same session the whole id has to show, or the session stops. T05 has one size, 240 columns, and asks for the whole id.

## Round 1 (commit 'the Run's id may end the first row at 80 columns'): FAIL

| Finding | Severity | Disposition |
|---|---|---|
| T10AR-R-100 | high | Fixed: in BUILD, and while a mode waits, the id is clipped inside; the first fix took only a whole one |
| T10AR-R-101 | medium | Fixed: a longer id clipped to the same text was taken; the wide size tells them apart. The field is no longer looked for anywhere in the row |
| T10AR-R-102 | medium | Fixed: the test clips its rows as the client does, with the round's project name and every kind of mode; a longer id, another id and a project name that holds the text are refused |

## Round 2 (commit 'the Run's id may be clipped at 80 columns; the wide size of the session names it whole'): PASS

No critical, high or medium. T10AR-R-120 and T10AR-R-121 (low) are in the backlog. Mutants of the lead, each killed: no check at the wide size, no least length, a cut id away from the edge taken, the first `run` field in place of the last.

Reports: `.hoh-dev/m4t10/attach-row/`.

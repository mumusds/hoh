# Review record: M4-T07 / M4-T08, the gaps of the completeness audit

Tests, the matrix gate and ADR-041; no product code. Before the acceptance run of M4-T07 and M4-T08 Codex compared every clause of their ACs with the assertions of the frozen tree. This package closes what the lead took as a gap outside AC-015-03 (that one is M4-T07-S5b.md). Author: Codex. Reviewer: Claude.

| Audit row | What is asserted now |
|---|---|
| T07AU-R-003 | The docs/03 paragraph and the glyph list contain no fallback, each checked against its own source before the terminal opens |
| T07AU-R-004 | Every cluster drawn as itself and two or more columns wide (123,032: 122,757 of two and 275 of four columns) also starts at C - s on each of the four paths: its cells, the pending wrap, the ruler in the first column of the next row, both answers of the terminal |
| T07AU-R-005 | The Esc timing in the real list scope (the body's list, a folded block); the Team page stays as a case of its own. A plain Enter there expands the block and sends nothing |
| T07AU-R-006 | Ctrl+J alone re-arms. In every case the first Attempt lives and no command exists after Esc and after the edit |
| T07AU-R-007 | The 500 ms of an unfinished sequence as the test's own number, and a report completed at 505 ms is a key |
| T08AU-R-001 | No read of Run B before it is chosen; then its snapshot, its stream from the project's watermark, and an event made after the switch arrives on it and is on the screen |
| T08AU-R-002 | Pause, cancel and detach are compared with the whole list of requests and of new command rows |
| T08AU-R-003 | After the restore `c` changes nothing on the list and has no binding |

All new assertions passed on their first run: no product defect. 22 mutants pass the old tests and fail the new ones. The corpus on the four paths took 102.5 s against 90.7 s before in one paired session (+13 %).

The other rows of the audit (T07AU-R-001, R-002, R-015, T08AU-R-004 to R-006) need no new test: other checks of the same candidate assert them; the done records name which.

## Round 1 (2026-12-26, at the commit 'judge every wide corpus item at the right edge on all four paths')

PASS: no critical or high, one medium, four low. The reviewer counted the 123,032 items from the four committed tables without HoH's code, and ran three mutants of its own against the assertions it trusted least.

| Finding | Severity | Disposition |
|---|---|---|
| T07AG-R-100 | medium | Fixed: the list of requests came from the senders that trace themselves, so a refused command of another sender passed. The client's command log, one line for each answer, must be the expected list too. The reviewer's mutant (a refused AnswerQuestion after Pause) now fails |
| T07AG-R-101 | low | Fixed: the plan and what was judged came from one predicate. The gate holds 123,032 as its own number for the four counts of each path |
| T07AG-R-102 | low | Backlog: the pending wrap and the ruler behind an exact fit have no standing negative case |
| T07AG-R-103 | low | Fixed: a line of the transport trace that is half written is read again |
| T07AG-R-104 | low | Accepted: the ssh path takes about 4 s more (+29 % over two pairs). The bound was set for the sum of the paths; the whole tui-pty check is judged by its own limit in the acceptance run |

Remark for the backlog: a connection of Run A left open after the choice of B is not seen by any test; no AC asks for it.

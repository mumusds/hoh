# Review record: M4 pre-QA package PK10 (run_check records an unproved group, CR-070; the route parity test)

## What

PK10 is a package of the M4 pre-QA program. Sources: COMMON-TERMGROUP-RECORD (left open by CR-069, with PK9-R-250),
M4-OPENAPI-SPECS and CR062-OBS-1; the lead's rulings CRB-1 and CRB-2, the PK10 sections of
`.hoh-dev/m4-preqa/lead-rulings.md`, and the design correction `.hoh-dev/m4-preqa/dc-pk10-record.md` (D1-D4 and
Amendment 1, A1-A5).

The package changes the baseline-locked `tools/run_check.py` under **CR-070** (approved and relocked in the commit that
carries this record). It changes no AC, TEST, gate, threshold, check plan, migration or recorded fixture. Files:
- `tools/run_check.py` (locked; CR-070)
- `docs/cr/CR-070-run-check-unproved-group-record.md`
- `tests/bundle/test_tools_pk9.py`
- `tests/bundle/test_openapi_routes.py` (new)
- `docs/24-dev-lessons-to-product.md` (lessons 6.17-6.19, in the record commit)

| Item | Change |
|---|---|
| COMMON-TERMGROUP-RECORD, PK9-R-250 | When a check command's process group is not proved empty, run_check writes a non-PASS execution record (124, 127 or 130) with every cleanup note in stderr.log, instead of a traceback and no record. |
| DC-PK10-RECORD | The outcome is held before any I/O; both logs are published as snapshots before any hash; if the evidence cannot be completed, run_check says `EVIDENCE INCOMPLETE` with the outcome and exits with the outcome's non-zero code. The group's state is read once and fails closed. |
| M4-OPENAPI-SPECS, CR062-OBS-1 | A bundle test compares the operations of `contracts/openapi.json` with the router of `crates/hoh-app/src/host/http.rs`, with a deferral list that names an owner for each missing route. |

The author of every commit is Claude (three fresh sessions, one parallel session for R-150, and the lead for the last
red/fix pair, PK10-F3-1). Every reviewer is another agent.

## Rounds

**Round 1** (head 'the unproved-timeout test gives the member 5 s ...'): half A Codex FAIL, half B agy PASS.
**Round 2** (fix 1 and R-150): half A Codex FAIL, half B Grok PASS.
**Round 3** (fix 2): half A Codex FAIL, half B agy PASS.
**Round 4** (fix 3 and PK10-F3-1; the cap): half A Grok PASS, no findings (in place of Codex, whose session its provider ended); half B agy PASS.

| Finding | Severity | Disposition |
|---|---|---|
| R-100: a surviving member overwrites the appended note through its inherited descriptor; the hash still verifies | high | Fixed (fix 1: snapshot and replace); re-verified in rounds 2 and 3 |
| R-101: another in-flight exception with a GroupNotProved note leaves no record | medium | Fixed (fix 1) |
| R-103, R-104 (test for two notes; CR text) | low | Fixed (fix 1) |
| R-102 (the premise that only the timeout cleanup raises GroupNotProved directly) | low | Backlog; the premise is stated in CR-070 |
| R-150: the route reader is not fail closed | medium | Fixed (R-150 session) |
| R-151, R-152, R-153 | low | Fixed |
| R-200: a survivor that opens the log by name can change it | high, re-ranked medium by the lead | A boundary, not a promise the code can keep: CR-070 states it (D4). The record is never a PASS |
| R-201 (a FIFO blocks the snapshot), R-202 (a snapshot error loses the record), R-203 (an exception text that raises) | high | Fixed (fix 2, D1-D3) |
| R-204, R-205, R-206, R-250 | low | Fixed (fix 2) |
| R-251 (router forms http.rs does not use) | low | Backlog |
| R-252 (three tests exist only in the fix commit) | low | Accepted, no change |
| R-300, R-301 (notes or a type name that cannot be read count as "proved" or lose the outcome) | high | Fixed (fix 3, A1, A2) |
| R-302, R-303 (a full stderr pipe blocks; a broken stderr turns the exit status into 120) | high | Fixed (fix 3, A3) |
| R-304 (files left by a failed removal, against the text) | high | Fixed (fix 3, A4) |
| R-350 (REQ-052 clause number) | low | Fixed (fix 3) |
| F3-1 (developer's STOP: an exception that refuses a note) | medium | Fixed by the lead, red first |
| F3-2 (another writer fills the stderr pipe between poll and write) | low | Accepted limit, outside the fault model |
| R-450: a test helper duplicates fd 2 before its `try`; the copy leaks if the temporary file cannot be made | low | Backlog |

The same class ("after an unproved group the record or its logs are lost or changed") came back in round 2, so the lead
wrote a design correction instead of single patches; round 3 led to its Amendment 1, which also fixes the fault model
that round 4 is judged against (CR-070, "故障模型").

## Verification

- Lead checks, each with the modules, a relock proof in a scratch clone and the full relocked bundle:
  - fix 1 (`.hoh-dev/m4-preqa/pk10-fix1-lead/`): 3035 tests OK;
  - fix 2 (`pk10-fix2-lead/`): 3046 tests OK;
  - fix 3 with PK10-F3-1 (`pk10-fix3-lead/`): 3053 tests OK.
- A proved group is byte for byte unchanged: compared by the developers and by the round 3 reviewer in nine scenarios, and by the round 4 reviewer in ten.
- Reviewer evidence: `.hoh-dev/m4-preqa/pk10-review-{codex,agy}-*`, `pk10-review2-{codex,grok}-*`,
  `pk10-review3-{codex,agy}-*`, `pk10-review4-{grok,agy}-*`. Codex's round 4 session was ended by its provider's content
  filter after four minutes, without a report; Grok reviewed that half.
- The developers' self-tests are copied to `.hoh-dev/m4-preqa/pk10-worktree-self-tests-final/` at merge.
- Pre-pr runs on the commit that carries this record. The result is in the PR description.

## Open items

R-102, R-251 and R-450: M4 low batch. `GET /v1/capabilities` stays in the deferral list with "owner decision pending".

# Review record: M4 flake batch C (FLAKE-109, FLAKE-110, PK6A1-R-104)

Test code only: `crates/hoh-app/src/host/public_stream.rs` (test module), `crates/hoh-app/tests/m4t05_s5b/driver_chain.py`,
`crates/hoh-app/tests/world_smoke.rs`. No product behaviour, limit or budget changes.

Author: Codex. The lead made the last three commits from Codex's patches, unchanged, after its session ended without a bundle lane.

| Id | Cause | State |
|---|---|---|
| FLAKE-109 | The test's premise: it slept 850 ms and assumed that the first group had been handed to the writer. A late first drain or a late release broke that. `finish_within` keeps its budget in both reproductions | Fixed: the gate holds the first public group at the writer before the budget starts; every former assertion stays, the gap's reason is asserted too; 50 of 50 runs; the mutant in which the drain takes the whole budget is caught |
| PK6A1-R-104 | `death_watch` took any poll error for "never ended" | Fixed: an interrupted poll is repeated in the time left, any other error is reported with its errno; 50 of 50 runs. The errno of the old failure was not recorded, so EINTR is the likely cause, not a proven one |
| FLAKE-110 | Not decided. Two early stops were reproduced (`reveal` with a paused proxy, `draft` with a paused TUI); the log of the failed CI run cannot tell which it was | **Open.** Diagnosis only: the failure now names the predicate and the inputs that timed out |

## Round 1 (2026-12-23, commit 'FLAKE-110 diagnosis: the driver chain's required case names the predicate', reviewer Pi)

PASS: no critical or high.

| Finding | Severity | Disposition |
|---|---|---|
| FLKC-R-101 | medium | Deferred: the fixed test still runs the real 800 ms share and 1 s budget, so a stall of about 190 ms between the abort and the reconciliation can still fail it. It can only fail wrongly, never pass wrongly. If it does, count with a scaled budget and leave the real 1 s to the neighbour test that states it |
| FLKC-R-102, R-103 | low | Backlog: count the calls of the fatal-error case; cover the `revents` check |
| FLKC-R-104 | low | Accepted: stated above |
| FLKC-R-110 to R-113 | low | Backlog: four neighbours in `public_stream.rs` take a sleep for a handover; `failed_reconciliation_is_never_silent` is the tightest and goes first |
| FLKC-R-114 | low | FLAKE-110 stays open |
| FLKC-R-115 | low | Backlog: run the mutant on the product constant |

Pi read the code and the author's logs and ran the unit test, two mutants and a probe that shows `ppoll` returning EINTR under a handler with SA_RESTART. The bundle and
pre-pr are the lead's; their result is in the PR description. Reports: `.hoh-dev/m4-preqa/flake-c-*`.

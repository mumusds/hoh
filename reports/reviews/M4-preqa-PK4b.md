# Review record: M4 pre-QA package PK4b (public_streams_live harness lows and FLAKE-88)

## What

PK4b is a package of the M4 pre-QA program. The lead's rulings are in `.hoh-dev/m4-preqa/lead-rulings.md` (R3, R4, and
the sections 'PK4b started' and 'PK4b delivered -> rulings -> review'); the items come from Pi's inventory,
`.hoh-dev/m4-preqa/inventory.md` row PK4b. It changes tests only: `crates/hoh-app/tests/public_streams_live/**` (the
live acceptance harness's driver, judge, observer and offline E2E) and
`crates/hoh-app/tests/product_public_streams/chain.rs` (FLAKE-88). No product code, gate, threshold, locked contract,
migration or recorded fixture changes. The live rows (real agents, `--ignored`) were not run.

| Item | Class | Change |
|---|---|---|
| LOW11-R-104 / R-107 | (b) | The driver records the real shutdown outcome before the log save; a start failure is injected through the real driver path. A log-save error still keeps K0 and still fails. |
| LOW11-R-105 | (b) | The cancel-after-end E2E case asserts an explicit null `cancel_seq` and no cancel ladder. |
| LOW11-R-401 / R-402 | (b) | `scripted_closure` refuses `.` and `..` components and a valid prefix in the middle of a path. |
| LOW19-R-201 | (b) | S24: only the offset that was really reused is excluded; a forged summary/3 is still refused. |
| LOW19-F1-N1 | (b) | Only the first message frame that passes the guard is registered; a refused frame still raises K2. |
| LOW25-R-101 / R-102 / R-103 | (b) | memfd names compared by their raw bytes and the deleted flag; unreadable records grouped by state with each attempt's `hash_error` kept; an A/B/A digest sequence across attempts kept apart. |
| TSD-R-100 | (b) | A Reduced frame's part 1 takes the accepted branch and part 0 gets no reread verdict. |
| S2C-R-104 | (b) | `pid_gone` with no start time proves exit only by a fresh absence of the pid; no pid is not proof. |
| S2D1-LC-1 | (b) | `NonDumpable::drop` checks the wait result on the normal path (no second panic while unwinding). |
| S2D3-RCA-003 | (b) | Before/after prefix: an explicit null `iteration_id` is accepted only for the same run, a committed later `run.cancelled`, after the last iteration closed, with the correctly derived open id (CR-028 D3's hidden tail; ruling P4B-Q2). |
| S2D3-RCA-004 / R-005 | (b) | A sibling turn the driver cancelled (`0 < cancel_seq < terminal_seq`) with an empty native id is NOT_OBSERVED (still a FAIL verdict); its raw-usage check applies the committed cancel boundary. A wrong non-empty id still fails. |
| FLAKE-88 | (b) | `test_011_05`'s last-activity query is bounded by the developer attempt's committed SETTLED seq (the product read model's `seq <= H`), still compared exactly; the delayed reproduction is red before and green after. |
| LOW25-R-200, S2C4-R-300 | (c) | Only surviving mutants with no reachable behaviour difference (records M4-low25.md:107-109, M4-T11-S2c4.md:113-115). |
| LOW19-R-200, S2C4F1-RES-1, S2C2-R-100..105 | (d) | Closed with their citations (the S2-c4 and context-usage fix commits; M4-T11-S2c4.md:15-21, :120). |

Moved out of PK4b by the lead's ruling P4B-Q1 (the developer stopped at its file boundary): LOW11-R-300/302/403,
S2D0F-L1, S2D3-RCA-006 and S2D0-R-201 to a new package PK4d; LOW11-R-301/400, the ADR-045 wording for S2D3-RCA-003 and
S2C2-R-105's drifted line numbers to a docs package PK8b.

Commits (by subject):
- 'M4: preqa-pk4b red: read last activity after a later Commander wake (FLAKE-88) (REQ-011)'
- 'M4: preqa-pk4b red: pin stream identity, driver failures and cancellation evidence (LOW11-R-104/105/107/401/402,
  LOW19-F1-N1/R-201, LOW25-R-101..103, TSD-R-100, S2C-R-104, S2D1-LC-1, S2D3-RCA-003..005) (REQ-014, REQ-027, REQ-043)'
- 'M4: preqa-pk4b: check the exact last current fact through the developer settle (FLAKE-88) (REQ-011)'
- 'M4: preqa-pk4b: preserve stream identities, shutdown outcomes and the committed cancel prefix (LOW11-R-104/105/107/
  401/402, LOW19-F1-N1/R-201, LOW25-R-101..103, TSD-R-100, S2C-R-104, S2D1-LC-1, S2D3-RCA-003..005) (REQ-014,
  REQ-027, REQ-043)'

Author: Codex (gpt-6.3-astra). Self-tests (not acceptance): public_streams_live 345 passed / 1 ignored, product 128
passed / 1 ignored; each red shown failing (rc 101) on the red commit, the seven old-test mutant probes passing on the
base and failing on the red tree; clippy, static and bundle (2917) green; its pre-pr on the pre-rebase head all ok
(workspace 6519 passed).

## Independent review (fresh Claude; author differs): PASS

Frozen read-only checkout at the pre-rebase head 6c2bbef02 (base cececd71d), ids PK4B-R-100..149, evidence
`.hoh-dev/m4-preqa/pk4b-review-claude-evidence/` (evidence.sha256). The reviewer read all four commits line by line;
confirmed the D3 null rule is exactly the hidden open tail (closed iteration, other run, wrong id, missing field, other
cancel kind, changed text or complete all still refused; the rule is narrower than D3, failing toward FAIL), that the
sibling NOT_OBSERVED path needs a driver-labelled cancel with `0 < c < t` and never yields PASS (verdict.rs (g)
turn_not_observed), that `pid_gone` never reports a live process gone, and that no assertion was loosened (61 deleted
lines judged one by one; test count 369 -> 381; `low11_r305`'s expectations unchanged). Cells: public_streams_live 345
passed, product 128 passed, FLAKE-88 12/12 plus a 6-second-delayed control 3/3 green and the bound removed under the
delay 2/2 red. 25 mutant or probe binaries: the developer's seven probes killed on the head, 15 of the reviewer's own
killed or as expected, three survived (findings R-101..R-103).

| Finding | Severity | Disposition |
|---|---|---|
| PK4B-R-100: a cancelled sibling with an empty product native id is NOT_OBSERVED even when the raw log holds an identity frame (the verdict is still FAIL; the attribution of a visible-but-unpersisted session id is lost) | low | M4 low batch |
| PK4B-R-101: D3's `seq > lower` guard is not pinned (mutant survives; the reviewer's probe kills it) | low | M4 low batch |
| PK4B-R-102: `NonDumpable::drop`'s wiring to `finish_wait` is not pinned (mutant survives) | low | M4 low batch |
| PK4B-R-103: LOW19-R-200 closed as (d), but the rv01 analogue mutant survives: close as (c) citing the owner directive, or add the S19b case | low | M4 low batch |

Pass condition met: no critical, high or medium finding.

## Verification (self-test, not acceptance; no live agent started)

The lead rebased the branch onto current main (patch-ids checked) and runs `scripts/dev/pre-pr.sh` once on the rebased
head with this record; the PR's CI is the last gate before the rebase merge.

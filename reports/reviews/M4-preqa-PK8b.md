# Review record: M4 pre-QA package PK8b (docs items stopped at PK4b's and PK3b's file boundaries)

## What

PK8b is a documentation package of the M4 pre-QA program. The lead created it by rulings P4B-Q1..Q3 and P3B-Q5 in
`.hoh-dev/m4-preqa/lead-rulings.md` (see also its 'PK8b delivered' section). The inventory row is PK8b in
`.hoh-dev/m4-preqa/inventory.md`.

It changes `docs/22-tooling.md`, `docs/adr/ADR-045.md`, `docs/05-data-api.md` and two comments in
`crates/hoh-app/tests/public_streams_live/judge.rs`. It changes no code, test logic, decision, rule, AC, locked
contract or generated view.

| Item | Change |
|---|---|
| LOW11-R-301 | `docs/22-tooling.md` names adapter-live's limit (DC-LIVE-INTR M4). The scenario's group drain and `run_check`'s group termination do not reach a descendant outside the scenario's process group. That includes every native agent turn (its own group, `process_group(0)`) and the host (it calls `setsid` itself). Only the `publicstreams` and `qa` scenarios sweep by the `HOH_ATTEMPT_ID` marker at their own normal end. |
| LOW11-R-400 | ADR-045 decision 6: adapter-live's drain sentences leave the t014-05 fixture paragraph and sit with the environment description. Same meaning; the reviewer confirmed they are kept, not dropped. |
| S2D3-RCA-003 | ADR-045's before/after-read rule now states the adopted CR-028 D3 reading (P4B-Q2) that judge.rs applies. An explicit null `iteration_id` is accepted only for the hidden open tail of a run cancelled after its last iteration closed. |
| S2C2-R-105 | The two judge.rs comments cite `docs/m4-native-public-streams.md` by its section and quoted text, not by line numbers that drift. |
| P3B-Q5 / LOW9-R-104 | `docs/05-data-api.md` notes the shared 16 MiB re-read byte budget per GC round. Going over it defers the whole sweep: no tombstone, no deletion. |

Commits (by subject):
- 'M4: preqa-pk8b: align docs and judge comment anchors with code (LOW11-R-301, LOW11-R-400, S2D3-RCA-003, S2C2-R-105,
  P3B-Q5/LOW9-R-104) (REQ-014, REQ-027, REQ-043, REQ-053, REQ-062, REQ-064)' (author: agy)
- 'M4: preqa-pk8b lead: the adapter-live limit names every descendant outside the scenario's process group (each agent
  turn's own group, the setsid host) and both scenarios that sweep by attempt marker (PK8B-R-100, PK8B-R-101; REQ-053)'
  (author: the lead, Claude)

Developer self-tests (not acceptance): `cargo fmt --check`, `static.sh` and the bundle (2927 OK, 3 skipped) green.
Lead fix: the bundle is green.

## Independent review (fresh Claude; author agy): PASS

The review used a frozen read-only checkout at 47ab007d5 (base 0e8d1e939), ids PK8B-R-100..149. Report:
`.hoh-dev/m4-preqa/pk8b-review-claude-final.txt`. Evidence: `pk8b-review-claude-evidence/`.

The reviewer checked each sentence against the code it describes. Cells:
- `test_record_faults` (which parses ADR-045): 49 OK.
- `test_live_adapter`: 122 OK.
- `machine_path_scan`: clean.
- A probe: a `setpgid` child survives the group drain.

| Finding | Severity | Disposition |
|---|---|---|
| PK8B-R-100: the limit named only `setsid` descendants, which is narrower than the code: every native agent turn is its own process group and the host calls `setsid` itself | medium | Fixed by the lead (commit 2); citations checked: `crates/hoh-core/src/spawn.rs` `process_group(0)`, `crates/hoh-app/src/main.rs` `setsid` |
| PK8B-R-101: the `HOH_ATTEMPT_ID` sweep exists in the `qa` scenario too (`verification_live.rs` `kill_marked`) | low | Fixed in the same sentence |
| PK8B-R-102: ADR-045 l.134 and l.179 hold the same drain sentence | low | M4 low batch |
| PK8B-R-103: ADR-045:48's historical DC-S2C-SEQ line numbers drifted; the text anchors are unique (the lead's ruling P8B-Q1 keeps the historical record) | low | M4 low batch |

The comment in `scripts/product/adapter-live.sh` near line 93 has R-100's narrowing too. That file is outside this
package, so it is in the backlog as PK8B-R-100-SH.

## Re-review of the lead's fix (agy; author Claude, reviewer differs): PASS

Fix diff 47ab007d5..c1c6b43cf (one sentence of `docs/22-tooling.md`), reviewed on a frozen read-only checkout, ids
PK8B-R-150..169. Report: `.hoh-dev/m4-preqa/pk8b-rereview-agy-final.txt`.

The reviewer confirmed:
- each new claim against `spawn.rs`, `main.rs`, `adapter-live.sh`'s group drain and `run_check`'s group termination;
- that of the eight adapter-live scenarios, only `publicstreams` and `qa` sweep by the marker;
- that nothing else changed.

No findings.

## Verification (self-test, not acceptance; no live agent started)

The lead rebases the branch onto current main (patch-ids checked) and runs `scripts/dev/pre-pr.sh` once on the rebased
head with this record. The PR's CI is the last gate before the rebase merge.

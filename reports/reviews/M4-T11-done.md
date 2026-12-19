# Review record: M4-T11 done (live native stream persistence across three agents)

## Lead summary

M4-T11 (REQ-014; acceptance AC-014-05; done_when in `contracts/development-tasks.json`) is done. Formal adapter-live
run 7 ran its planned check on one frozen candidate and exited 0, with every test row PASS. An independent read-only
audit (Pi) found no critical or high. Its one medium is deferred with its reason below.

### Frozen candidate

- `CAND-0ed0218f7242b3fea26c87b57d17fd3eef5dba9ae231f41fbffb1e8728f111db`.
  - Frozen at main fcc3a0012 "M4-T10: gcdiag review record ..." in a fresh detached worktree `hoh-wt/m4t11-s2d7`.
  - Command: `tools/candidate.py freeze --spec contracts/requirements.json --environment <worktree>/.hoh-dev/environment.json
    --test-plan tests/check-plan.json`, run by `.hoh-dev/lead-tools/s2d_run7.sh`.
- Environment: preflight on the check-only agent snapshot C'' (`snap-20261214-42be009140b6`), plus the frozen C5
  reference merged from the main checkout's environment.
- The agent CLIs come from that snapshot: claude 2.1.346, codex App Server 0.177.3, pi 1.10.0. The models are
  claude-opus-5-5, gpt-6.3-astra and glm-5.4.

### Check

| Check | Command | Exit | Duration | Rows |
|---|---|---|---|---|
| adapter-live | `flock <slot> python3 tools/run_check.py --check-id adapter-live --candidate-file <cand> --out .hoh-dev/evidence/s2d7` (DC-S2D-RUN: not under `m4measure exclusive`; adapter-live.sh runs itself under `m4measure shared`) | 0 | 1654.5 s | 8 PASS |

- The run started at 2026-12-19T04:58:15Z and ended at 05:25:49Z.
- `execution.json` records `source_unchanged: true`, `timed_out: false` and no missing artifact.
- Every digest in `execution.json` was recomputed by the auditor and matches:
  - candidate manifest `ad5725d8...`;
  - environment `a4b484f8...`;
  - check plan `6f126504...`;
  - requirements `efa868d4...`;
  - git tree `89ee73ac...` = the tree of fcc3a0012.

### Acceptance evidence

`artifacts/test-results.jsonl` holds eight rows, all PASS, all `mode` live. Each detail begins
`verdict=PASS: snapshot=snap-20261214-42be009140b6`. The rows: TEST-025-04, TEST-024-04, TEST-017-02, TEST-026-04,
TEST-006-03, TEST-053-05, TEST-021-07 and **TEST-014-05** (AC-014-05, publicstreams).

done_when, item by item (from the audit's checks 3, 4 and 8):
- **The real chain host -> native -> public persisted facts, for three agents.** The publicstreams reads
  (`publicstreams-live/reads/reviewer-after.json`) give:
  - developer = claude: context limit 1,000,000, used 39,198;
  - qa = pi: context limit null, recorded as unknown, never guessed;
  - reviewer = codex: limit 258,400, used 38,758.

  Each role has `session.native`, `public.tool_started`/`public.tool_completed` (10/10, 24/24, 13/13) and
  `public.message`. Cost is either known or missing with its reason (`no_usage`, `no_cost_usd`).
- **The T09 producer, no second parser.** The test reads the product database's committed `public.%` events
  (`crates/hoh-app/tests/public_streams_live/driver.rs:489-493`). The producer is
  `crates/hoh-agents/src/public_stream.rs`.
- **Unknown capabilities are recorded as unknown.** They are null in the compat manifest.
- **Missing auth is never a PASS.** The three login probes say LoggedIn. The logs show no api_retry, 429, quota,
  authentication failure or fallback; claude's `rate_limit_event`s are all `allowed`.
- **No change to the live check's owner or scope.** The command and artifacts equal the check plan's adapter-live
  entry.
- **Sessions.** `live-sessions.json` has 25 rows (codex 9, claude 8, pi 8) for 22 distinct native sessions. The
  commander's round 2 reuses its round-1 native session.
  - It validates against `contracts/live-session.schema.json` with 0 errors, under jsonschema and under
    `tools/release_gate.py::schema_errors`.
  - Every session binds to the snapshot and to a native session id found in the scenario artifacts.
- **Why publicstreams passes now.** Run 6 failed there. The product's tables and, separately, the judge's tables now
  review the live frames. S2-b5 (`reports/reviews/M4-T11-S2b5.md`, PR #306) merged them, and no judge or guard was
  loosened elsewhere.
  - In run 7's publicstreams streams, product and judge both have 0 gaps.
  - The reads carry no `unreviewed_native_shape`.
  - The raw_usage verdict was reached for every attempt.
  - The four turns' E2 identity is verified.

### Independent audit

- Pi, read-only, finding ids T11S2D7-R-100..149: **PASS**, no critical or high.
- Report: `.hoh-dev/m4t11/s2d7-audit-pi-final.txt`. Scripts and notes: `.hoh-dev/m4t11/s2d7-audit-pi-evidence/`.
- The auditor scanned 269 evidence files for secrets:
  - 0 hits on the 11 concrete key patterns;
  - 37 hits on the broad heuristic, all candidate ids or paths.

| Finding | Severity | Ruling |
|---|---|---|
| T11S2D7-R-100: run 7's **qa-live** pi stream (TEST-053-05, not TEST-014-05) has 15 frames withheld as `unreviewed_native_shape`, plus 5 diagnostics. They are pi 1.10.0's nested tool calls: `tool_execution_start`/`_end.parentToolCallId` x14 and `toolResult.nestedCalls` x1. The lead's L6 census read only the publicstreams turns. | medium | DEFERRED, follow-up **T11-NESTED-01**. See the note after this table. |
| R-101: three duplicate session rows in `live-sessions.json` (the commander's round 2 continues round 1's native session) | low | recorded here (22 distinct native sessions in 25 rows); a scenario/round field -> low batch |
| R-102: codex App Server logs `failed to record rollout items` at the cancel instant | low | recorded; the cancel PASSed in 41 ms |
| R-103: pi's first turn warns "No project session found ... creating a new session with that id" | low | expected: the pre-allocated session id is created by pi's first turn |
| R-104: concurrent load when the slot was granted (load 5.5-7.1) | low | recorded; the measurement gate is the marker, and every timing assertion passed |

Why R-100 is deferred:
- The product behaves as DC-LIVESHAPE requires: an unreviewed shape is withheld with a diagnostic, never published.
- AC-014-05's own streams have 0 gaps.
- What the deferral leaves open:
  - In a live QA turn, pi's nested tool calls are missing from the public stream, and a gap diagnostic is shown instead.
  - The census tool reads only the publicstreams turns.
- T11-NESTED-01 closes both, as S2-b5 did for the publicstreams gaps:
  1. review `parentToolCallId` and `toolResult.nestedCalls` in the product tables and, independently, in the judge's
     tables, from recordings;
  2. extend the lead's census to every scenario stream.

  It is in the pre-QA batch (`.hoh-dev/m4-low-backlog-lead.md`).

## Review convergence

Every slice of M4-T11 was reviewed under docs/19's rounds. Their records are tracked:

| Record | Slice |
|---|---|
| `M4-T11-S1b.md` | public-stream recordings |
| `M4-T11-S1c.md` | family table, case groups, `schema_closed` and `reviewed_keys` |
| `M4-T11-S1d.md` | authorization wiring |
| `M4-T11-S1e.md` | runtime reviewed-keys guard |
| `M4-T11-S1f.md` | persistence chain |
| `M4-T11-S1g.md` | upgrade handling |
| `M4-T11-S2a-design.md` | ADR-045 |
| `M4-T11-S2b1.md`..`S2b4.md` | snapshot and live recordings |
| `M4-T11-S2bp.md` | CR-054 final-answer hold |
| `M4-T11-S2b5.md` | live stream shapes |
| `M4-T11-S2c.md`, `S2c2.md`, `S2c4.md` | live judge |
| `M4-T11-S2d0.md`, `S2d1.md` | live drivers and closure check |
| `M4-T11-S2e.md` | skills index, portable prompts, environment |
| `M4-T11-cmdro.md` | commander code mode and judge |

The formal runs before run 7 were runs 1-6. They are recorded in `.hoh-dev/m4t11/s2d-lead-decisions.md` and
`.hoh-dev/m4t11/dc-liveshape.md`:
- Run 5 passed under the judge as it was then.
- Run 6 failed in publicstreams only. Its cause was fixed by S2-b5 (DC-LIVESHAPE).

## Evidence locations

- Durable copy of the run: `.hoh-dev/m4t11/s2d-run7/`, holding:
  - the run log: `run.txt`, `path.txt`, `preflight.log`, `prewarm.log`, `window.txt`;
  - the candidate: `candidate.json`, identical to `candidate-wt.json`;
  - `environment.json`;
  - `evidence/`: `execution.json` and `artifacts/` with `test-results.jsonl`, `live-sessions.json`,
    `agent-snapshot.json` and the per-check logs.
- The run's worktree `hoh-wt/m4t11-s2d7` holds the same tree as fcc3a0012.
- The lead's L6 census on main fcc3a0012 over runs 5 and 6: `.hoh-dev/m4t11/l6census/census-main-fcc3a0012.txt`
  (product 0, judge 0).

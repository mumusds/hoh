# m4_fixture: the old-tree call chain (R0)

What `m4_fixture.rs` calls, element by element, in the old-schema producer `cc2c2df6fb2d5dccfdefc0af5d4170093f2223c2`
(tree `0a76ea48c6cef443956de61a17e5dc9a9c57c59d`; docs/adr/ADR-042.md decision 3, slice R0). Every `file:line` is at
that commit. `mod.rs` means `crates/hoh-core/src/persistence/mod.rs`; `host/` means `crates/hoh-app/src/host/`.
The driver writes no SQL, uses no `#[cfg(test)]` code, no fault hook and no candidate code. It opens the store
exactly once and closes it exactly once. Every call below is one request to the old single writer, with its own
transaction, ACK and fsync. The values it passes are built the way the cited host code builds them; where the host
reads something from a real agent, git or the filesystem, the driver supplies a fixture value (the table says which).

R0 found **no element without a callable old production interface**. R0b (this version) puts the events inside the
iterations, on the old runner's path for an adapter's events, and the chain does **not** fit the 600 s `fixture_build`
cap at full size; see "Cost" below and the R0b report.

## Store

| Step | Call (old tree) | What the driver passes |
| --- | --- | --- |
| open | `Store::open` `mod.rs:1053`, `Options::new` `mod.rs:173` | `wal_probe: Some(ProbeCommand { program: <old hoh>, args: [PROBE_ARG] })` (`persistence/selftest.rs:26,33`), spawner `spawn::Direct::shared()` (`crates/hoh-core/src/spawn.rs:74`); other options at their defaults, so `journal_mode=WAL`, `synchronous=2`, `foreign_keys=1` as `Store::open` sets them (read back with `writer_pragmas` `mod.rs:2395`) |
| close | drop, then `writer_ended` `mod.rs:2412` | the writer thread ends after its last write and closes the connection; a panic fails the build |

## Fixture elements

| Element | Calls, in order | Notes |
| --- | --- | --- |
| project | `begin_host` `mod.rs:2384` (`commands.rs:823`) | project row and host epoch 1, as a host start makes them (`host/mod.rs:445`) |
| team | `.hoh/config.toml` written, read by `config::load_file` (`config.rs:348`), then `submit_command` ConfigureTeam with `RunTarget::Team(TeamChange { file: Some(FileTeam) })` (`team.rs:169-192`, `commands.rs:291`) | as the host applies the project's file when it starts (`host/http.rs:478-536`). Fixture value: the file staffs developer, qa and reviewer with codex (reviewer `independent_session = true`), so every attempt is a codex attempt whose end can carry `adapter.item` events |
| Run | `submit_command` `mod.rs:2375` with `RunTarget::Start` (`commands.rs:49`) | built as `POST /v1/commands` builds StartRun (`host/http.rs:861-892, 1080-1129`) with the loaded configuration. In a project with no approved specification the run is BLOCKED on `runtime:no_spec` (`adoption.rs:63-85`) |
| specification | `submit_command` with `RunTarget::Specification(SpecRequest { origin: Origin::User, action: SpecAction::Approve(..) })` (`spec.rs:18,67,72`; `host/http.rs:968-1014`), then `submit_command` AnswerQuestion `adopt` with `RunTarget::Input(Input::Answer)` (`questions.rs:796-806`) | the Markdown is the old tests' template (`crates/hoh-app/tests/common/spec.rs:12-37`), indexed by `specindex::generate_index` (`specindex.rs:122`). Fixture value: `Origin::User` is what the host observes for a local user (`origin.rs:4`); the driver is that user. Later runs of the project adopt the approved revision at StartRun (`adoption.rs:23-55`) |
| sessions | `bind_session` `mod.rs:1646` (`team.rs:855, 1198-1258`) for developer, qa and reviewer | the roles' bound agent, codex (the binding's agent must equal the team's, `team.rs:1225-1229`); fixture value: the agent identity paths and digests (no agent CLI runs) |
| run moves | `decide` `mod.rs:1906` with `DecisionPayload::TransitionRun` (CREATED -> DISCOVERING, DISCOVERING -> SPECIFYING, READY -> RUNNING, RUNNING -> FAILED) and `record_baseline` `mod.rs:1735` between the first two; each run ends (FAILED) right after its last iteration, before the next run starts | the Commander path at epoch 1 (`decision.rs:17`). Fixture value: the baseline payload `{}` (the host's comes from `discovery::discover`, `host/control.rs:311`) |
| specification review | `reader().spec_review_due` `mod.rs:2901`, `open_spec_review` `mod.rs:2058`, then one dispatched attempt (below), `reader().spec_review_work` `mod.rs:2911`, `finish_spec_review` `mod.rs:2042` with a `SpecReviewIntake` (`spec_review.rs:325`), `settle_readiness` `mod.rs:1626` | report and native record built with `verification::spec_report::{native, build}` (`verification/spec_report.rs:49,70`) exactly as `host/completion.rs:318-427` builds them; status PASS. Only the project's first run has one due |
| task | `import_plan` `mod.rs:2118` (`plan.rs:69-245`) | one developer writer task for REQ-900 |
| attempt (every role) | `schedule_round` `mod.rs:2128` (`rounds.rs:52-335`), `runner_waiting` `mod.rs:1312` (`runner.rs:571`) for its `DispatchNotice`, `runner_received` `mod.rs:1345` (`runner.rs:781`), `runner_running` `mod.rs:1374` (`runner.rs:1222`), `runner_effect` `mod.rs:1355` work STARTED -> OBSERVED -> COMMITTED (`runner.rs:1002-1135`) | the host runner's order (`host/runner.rs:1368-1612, 1812-1823`); `workspace_start` as `host/runner.rs:1611`. A verifier's handoff package is kept and delivered by its RUNNING commit as `host/runner.rs:1370-1390, 2297-2314` do (`runner.rs:1137`) |
| registered objects | `objects::put` `crates/hoh-core/src/objects.rs:201`, then the work effect's OBSERVED detail `artifacts`, registered by `runner::register` `runner.rs:360` at `runner.rs:1077` with its `attempt.artifacts` event | each developer attempt keeps its share of the 16 KiB objects as raw logs (`kind=raw_log`), as the host keeps raw logs on a blocking thread (`host/product.rs:1435-1440, 1600-1640`): the next developer attempt's objects are kept on 4 threads while the writer serves the current iteration, then registered by that attempt's OBSERVED. Fixture value: the bytes (a SHA-256 chain per object named by run, iteration and number, so no two are equal) |
| iteration (developer) | `complete_writer_attempt` `mod.rs:1953` with `WriterOutcome::Freeze { Freeze, TaskResult, SelfTests }` (`completion.rs:20-176`, `candidates.rs:13`) | sealed with `verification::Manifest::seal` (`verification.rs:38`); the export and inputs kept and named as `crates/hoh-app/src/verify/freeze.rs:389-460` does. Fixture values: `git_commit`/`git_tree` (40 hex digits, a new pair per iteration; no git repository is read by these calls), the environment and test plan bytes |
| iteration (verifiers) | `complete_verifier_attempt` `mod.rs:2024` with `VerifierOutcome::Settle { VerifierReport }` (`completion.rs:182-460`) for qa and reviewer | report and native record by `verification::report::{native_attempt, build, verify}` (`verification/report.rs:172,54,101`) as `host/completion.rs:230-311`. QA FAIL with one medium finding naming the iteration, reviewer PASS |
| iteration close | `reconcile_verification` `mod.rs:2013` (`closing.rs:372`) | the round closes `repair`; `closing::iteration` `closing.rs:1759` writes the `iterations` row and `iteration.completed`; `closing::consume` `closing.rs:1149` sends the task back to READY for the next iteration. The driver fails unless every iteration closes `repair` |
| events | `Ending.observed.events` of each attempt's end (`complete_writer_attempt`, `complete_verifier_attempt`), made into events by `runner::finished_in` `runner.rs:1729-1738` in the end's own transaction, inside the iteration | the old runner's path for what an adapter records: the codex adapter records one `adapter.item` per `item.started`/`item.completed` line of `codex exec --json` (`crates/hoh-agents/src/codex/exec.rs:230-243`), the runner collects them (`adapter.rs:741-760`, `host/product.rs:414-438`) and the attempt's end writes them. Key `exec-item-N`, payload `{attempt_id, method, threadId, turnId: null, itemId, itemType: "agent_message"}` as `exec.rs:234` builds it; `Observed.native_session` is the same thread. Each end carries an even share of what the store's watermark still lacks, at most 400 (`FILLER_MAX`, under the 500-row and 1 MiB batch). The pin has no per-line event of the claude or pi adapters (their stream lines stay in raw logs), hence the codex team above |
| run end | `decide` TransitionRun RUNNING -> FAILED | right after the run's last iteration (no pause or resume) |

Not reached (not needed for the CR elements, listed so nobody assumes them): `record_evidence` (no check evidence;
the rounds close on the reports alone), `accept_task_result` (the developer's TaskResult rides
`complete_writer_attempt`), the outbox consumer (`claim_outbox`/`settle_outbox`), COMPLETED runs. RUNNING -> COMPLETED
passes the old evidence gate only when the run's one live candidate has passing acceptance evidence for every
criterion of REQ-900 (`decision.rs:337-375, 903-916`), and that evidence is a `record_evidence` `Recording` the old host
builds only from a real check run's execution record (`crates/hoh-app/src/verify/check.rs:1586`); the driver would have
to run a check per run. Every run ends FAILED.

## Cost (development VM, 12 vCPU, release build)

Measured in `.hoh-dev/self-tests/m4t03/r0b-*` (spike runs) and `r0b-study/` (a copy of the pin with a per-statement
SQLite profile, `study_prof.rs`, diagnosis only). See the R0b report for the extrapolation.

- **Why the cost grows.** About 68 statements per iteration in the old writer scan the whole `events` table: they filter
  on `kind` and `json_extract(payload_json, ...)` without `run_id`, and the pin's only `events` indexes are
  `(project_id, seq)` and `(run_id, kind, seq)` (`contracts/sql/001_initial.sql:51-52`); EXPLAIN QUERY PLAN gives
  `SCAN events`. The largest are the `task.consult` checks (`SELECT EXISTS(... kind='task.consult' ...)` and the task
  state UPDATE's `NOT EXISTS`) in `schedule_round`, `runner_running`, `complete_*` and `reconcile_verification`; the
  `spec_id` lookups and the drafting `WITH roles(...)` in `schedule_round`; `attempt.workspace_start` and the process
  lookup in `runner_waiting`. Each costs about 100 ns per row of `events`, so an iteration costs about 7-8.5 us per
  event already in the store. With the events inside the iterations the build is quadratic in events; R0's `ends`
  placement was slow for this reason, not for anything in the end's own write.
- **What the build order changed.** Ending each run before the next (no PAUSED runs) removed the per-live-run loops of
  `runner_waiting`/`schedule_round` (with 39 paused runs, 7,200 live-attempt checks and 14,646 binding reads per run;
now 180 and about 600). Structure alone (the CR's
  runs and iterations, no fixture events) now grows by 0.052 s per earlier run instead of 0.088 s, all of it the
  same scans over the structure's own 639 events per run. Keeping the large objects on 4 threads leaves under 2 ms of
  waiting on the build's path (10-run fixture), against 9.2 s in R0.
- **What it cannot change.** The old API has no call that skips those scans, and the old schema has no index that
  serves them; the driver writes no SQL. The 500-row batch makes at least about 1,900 of the 3,000 attempt ends carry
  events, so most of the build runs with a large table, whatever the order.

# m4_fixture: the old-tree call chain (R0)

What `m4_fixture.rs` calls, element by element, in the old-schema producer `cc2c2df6fb2d5dccfdefc0af5d4170093f2223c2`
(tree `0a76ea48c6cef443956de61a17e5dc9a9c57c59d`; docs/adr/ADR-042.md decision 3, slice R0). Every `file:line` is at
that commit. `mod.rs` means `crates/hoh-core/src/persistence/mod.rs`; `host/` means `crates/hoh-app/src/host/`.
The driver writes no SQL, uses no `#[cfg(test)]` code, no fault hook and no candidate code. It opens the store
exactly once and closes it exactly once. Every call below is one request to the old single writer, with its own
transaction, ACK and fsync. The values it passes are built the way the cited host code builds them; where the host
reads something from a real agent, git or the filesystem, the driver supplies a fixture value (the table says which).

R0 found **no element without a callable old production interface**. R0 did **not** show that the chain fits the
600 s `fixture_build` cap at full size; see "Cost" below and the R0 report.

## Store

| Step | Call (old tree) | What the driver passes |
| --- | --- | --- |
| open | `Store::open` `mod.rs:1053`, `Options::new` `mod.rs:173` | `wal_probe: Some(ProbeCommand { program: <old hoh>, args: [PROBE_ARG] })` (`persistence/selftest.rs:26,33`), spawner `spawn::Direct::shared()` (`crates/hoh-core/src/spawn.rs:74`); other options at their defaults, so `journal_mode=WAL`, `synchronous=2`, `foreign_keys=1` as `Store::open` sets them (read back with `writer_pragmas` `mod.rs:2395`) |
| close | drop, then `writer_ended` `mod.rs:2412` | the writer thread ends after its last write and closes the connection; a panic fails the build |

## Fixture elements

| Element | Calls, in order | Notes |
| --- | --- | --- |
| project | `begin_host` `mod.rs:2384` (`commands.rs:823`) | project row and host epoch 1, as a host start makes them (`host/mod.rs:445`) |
| Run | `submit_command` `mod.rs:2375` with `RunTarget::Start` (`commands.rs:49`) | built as `POST /v1/commands` builds StartRun (`host/http.rs:861-892, 1080-1129`) with `Config::default()`. In a project with no approved specification the run is BLOCKED on `runtime:no_spec` (`adoption.rs:63-85`) |
| specification | `submit_command` with `RunTarget::Specification(SpecRequest { origin: Origin::User, action: SpecAction::Approve(..) })` (`spec.rs:18,67,72`; `host/http.rs:968-1014`), then `submit_command` AnswerQuestion `adopt` with `RunTarget::Input(Input::Answer)` (`questions.rs:796-806`) | the Markdown is the old tests' template (`crates/hoh-app/tests/common/spec.rs:12-37`), indexed by `specindex::generate_index` (`specindex.rs:122`). Fixture value: `Origin::User` is what the host observes for a local user (`origin.rs:4`); the driver is that user. Later runs of the project adopt the approved revision at StartRun (`adoption.rs:23-55`) |
| sessions | `bind_session` `mod.rs:1646` (`team.rs:855, 1198-1258`) for developer, qa and reviewer | the roles' bound agents (claude, pi, codex); fixture value: the agent identity paths and digests (no agent CLI runs) |
| run moves | `decide` `mod.rs:1906` with `DecisionPayload::TransitionRun` (CREATED -> DISCOVERING, DISCOVERING -> SPECIFYING, READY -> RUNNING, RUNNING -> FAILED) and `record_baseline` `mod.rs:1735` between the first two | the Commander path at epoch 1 (`decision.rs:17`). Fixture value: the baseline payload `{}` (the host's comes from `discovery::discover`, `host/control.rs:311`) |
| specification review | `reader().spec_review_due` `mod.rs:2901`, `open_spec_review` `mod.rs:2058`, then one dispatched attempt (below), `reader().spec_review_work` `mod.rs:2911`, `finish_spec_review` `mod.rs:2042` with a `SpecReviewIntake` (`spec_review.rs:325`), `settle_readiness` `mod.rs:1626` | report and native record built with `verification::spec_report::{native, build}` (`verification/spec_report.rs:49,70`) exactly as `host/completion.rs:318-427` builds them; status PASS. Only the project's first run has one due |
| task | `import_plan` `mod.rs:2118` (`plan.rs:69-245`) | one developer writer task for REQ-900 |
| attempt (every role) | `schedule_round` `mod.rs:2128` (`rounds.rs:52-335`), `runner_waiting` `mod.rs:1312` (`runner.rs:571`) for its `DispatchNotice`, `runner_received` `mod.rs:1345` (`runner.rs:781`), `runner_running` `mod.rs:1374` (`runner.rs:1222`), `runner_effect` `mod.rs:1355` work STARTED -> OBSERVED -> COMMITTED (`runner.rs:1002-1135`) | the host runner's order (`host/runner.rs:1368-1612, 1812-1823`); `workspace_start` as `host/runner.rs:1611`. A verifier's handoff package is kept and delivered by its RUNNING commit as `host/runner.rs:1370-1390, 2297-2314` do (`runner.rs:1137`) |
| registered objects | `objects::put` `crates/hoh-core/src/objects.rs:201`, then the work effect's OBSERVED detail `artifacts`, registered by `runner::register` `runner.rs:360` at `runner.rs:1077` with its `attempt.artifacts` event | each developer attempt keeps its share of the 16 KiB objects as raw logs (`kind=raw_log`), as the host keeps raw logs (`host/product.rs:1600-1640`). Fixture value: the bytes (a SHA-256 chain per object, so no two are equal) |
| iteration (developer) | `complete_writer_attempt` `mod.rs:1953` with `WriterOutcome::Freeze { Freeze, TaskResult, SelfTests }` (`completion.rs:20-176`, `candidates.rs:13`) | sealed with `verification::Manifest::seal` (`verification.rs:38`); the export and inputs kept and named as `crates/hoh-app/src/verify/freeze.rs:389-460` does. Fixture values: `git_commit`/`git_tree` (40 hex digits, a new pair per iteration; no git repository is read by these calls), the environment and test plan bytes |
| iteration (verifiers) | `complete_verifier_attempt` `mod.rs:2024` with `VerifierOutcome::Settle { VerifierReport }` (`completion.rs:182-460`) for qa and reviewer | report and native record by `verification::report::{native_attempt, build, verify}` (`verification/report.rs:172,54,101`) as `host/completion.rs:230-311`. QA FAIL with one medium finding naming the iteration, reviewer PASS |
| iteration close | `reconcile_verification` `mod.rs:2013` (`closing.rs:372`) | the round closes `repair`; `closing::iteration` `closing.rs:1759` writes the `iterations` row and `iteration.completed`; `closing::consume` `closing.rs:1149` sends the task back to READY for the next iteration. The driver fails unless every iteration closes `repair` |
| events | `tail` placement (default): `Store::commit` `mod.rs:1169` with `Commit.events`, batches of at most 500 rows and 1 MiB, each event as the old `attempt_event` makes one (`attempts.rs:331-352`: `Intent::Progress`, the attempt's run, id `child_id(attempt, name)`); `ends` placement: `Ending.observed.events` of each attempt's end, made into events by `runner::finished_in` `runner.rs:1729-1738`, at most 400 per end | the events still lacking after the iterations (the store's watermark against `--events`), spread evenly over the ended developer, QA and reviewer attempts in their order. Kind `attempt.fixture_line`: the old tree has no per-line event producer before M4-T09 (CR-028 §1 item 5), so this kind names what it is |
| pause and resume (`tail` only) | `submit_command` PauseRun (`RunTarget::To(PauseRequested)`, with its commander notice as `host/http.rs:1112-1127`), `pause_step` `mod.rs:1832`; after every run's iterations `submit_command` ResumeRun (`RunTarget::Resume`, `commands.rs:358-406`) | a finished run waits PAUSED while the others are built, so the runner's polls of the later runs do not read it; the user's PauseRun and ResumeRun paths |
| run end | `decide` TransitionRun RUNNING -> FAILED | in `tail`, after the events (a stopped run takes no Progress event: `writer.rs:90-101`) |

Not reached by R0 (not needed for the CR elements, listed so nobody assumes them): `record_evidence` (no check
evidence; the rounds close on the reports alone), `accept_task_result` (the developer's TaskResult rides
`complete_writer_attempt`), the outbox consumer (`claim_outbox`/`settle_outbox`: the commander notices stay PENDING),
COMPLETED runs (they need an accepted candidate and the join).

## Cost (development VM, release build, `tail` unless noted)

Measured per call in `.hoh-dev/self-tests/m4t03/r0-*` (see the R0 report for the runs). Several old writer jobs read
the whole project:

- `ends` placement: at 10 runs, 100,000 events, `complete_*`, `reconcile_verification`, `schedule_round` and
  `runner_waiting` cost 50-90 ms per call, against 10-15 ms with 6,000 events. The build is quadratic in events.
- `tail` placement: the per-call cost still grows with the number of runs built before (40 runs: about 1.6x the
  10-run cost per iteration, with the finished runs PAUSED).

The R0 report gives the extrapolation to 100 x 10 x 1,000,000 x 10,000 and its method.

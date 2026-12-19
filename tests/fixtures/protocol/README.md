# Native protocol fixtures (M0-T04)

Replay inputs for adapter tests (REQ-024/025/026/027), recorded on the development VM against the
versions and binaries pinned in `compat-manifest.json`. Never edit them by hand. Re-record with

    python3 tests/fixtures/protocol/record.py [--agents claude,codex,pi]

which runs every case in a fresh temporary Git repository outside this checkout (removed afterwards),
strips the parent agent-session variables (`tools/agent_task.py` `PARENT_SESSION_VARS`) and stores the
exact stdin, raw stdout/stderr and `meta.json` (`valid`, `problems`, and `stopped`: how the process
ended). Each case has its own check of the outcome it claims (`VALIDATORS` in `record.py`; for example
only agent-written messages count, a steer must complete, a Pi turn must not end in error). An agent
version is recorded into a staging directory and replaces `<agent>/<version>/` in one rename only when
every case is valid and the binary did not change meanwhile; otherwise the published fixtures stay as
they were, the staging directory moves to `.hoh-dev/protocol-failed/` and the recorder exits 1 (also
when an agent is not logged in). `provenance.json` holds the binary and help hashes and the auth state
measured while recording; the manifest is rebuilt from those files and never re-measures binaries.
Every child, including version/help/schema/auth probes, runs in its own transient systemd user scope
(`systemd-run --user --scope`, i.e. its own cgroup v2), so the recorder needs a systemd user manager
(`loginctl enable-linger`) and refuses to run without one (exit 69). The kernel keeps every descendant
in that cgroup whatever it does (fork, setsid, closed stdio, non-dumpable), `cgroup.kill` kills all of
them at once and `cgroup.events` reports when none is left. Children are stopped with bounded
escalation: close stdin, SIGTERM to the process group, then kill the scope. Descendants still in the
scope after the CLI exited get 5 s to end by themselves (`meta.json` `descendants_lingered`); those the
kernel still lists as members when that period ends outlived it (`descendants_outlived`): they are
killed and the case is invalid, as is one whose process needed SIGKILL. The verdict is that single
observation (over the whole scope subtree, child cgroups included); the recorder never claims which
process it killed. A descendant that starts its own systemd unit (e.g. `systemd-run --user`) or moves
itself into a cgroup outside the scope is not tracked; agent CLIs are not known to do either.
Children get default SIGINT/SIGTERM/SIGHUP dispositions even when the recorder runs with SIGINT ignored.
SIGINT/SIGTERM/SIGHUP at any point of a run stop every child before the temporary directories are
removed (directories of a child that could not be confirmed gone are kept), and the manifest is still
rebuilt. Publishing swaps the directories atomically (`renameat2`).
Keep the previous version directory until the compat suite has been rerun.

`--cases` (M4-T11 S1-b, ADR-043) runs only the named cases and publishes them into a version directory that must not
exist yet, so older recordings stay byte-identical; the legacy cases above depend on each other and run only together,
without `--cases`. The selectable cases are one authenticated, read-only file-tool turn per transport:
`claude/read-file-success`, `codex/app-server-read-file-success`, `codex/exec-read-file-success` and
`pi/rpc-read-file-success`. Each writes a file of task-unique random content into its temporary repository, asks the
agent to read it with its file tool and reply with the content, and is valid only with the tool's start and successful
completion for that file and exactly one reply equal to the content, the last (the prompt never carries the content).
`meta.json` keeps the file name, content, prompt and what the stream showed (`observed`: session, models, usage,
native retries). Such a run measures the implementation and every help output before and after (a change fails it),
writes `known-frames.json` from the version's own recordings and sources (rules in `record.py`:
`claude_known_frames`, `codex_known_frames`, `pi_known_frames`) and records how each agent was started under
`provenance.json` `launch`. Claude children run with `DISABLE_AUTOUPDATER=1` and `DISABLE_UPDATES=1`. Pi never runs
through the user's launcher, which exports `PI_MANAGED_INSTALL_ROOT` and so makes Pi clean the managed install's
staging under its update lock at start: its package entry runs under `node` with an environment written by the recorder
(no inherited `PI_*`; own `PI_CODING_AGENT_DIR` and `TMPDIR`; `PI_SKIP_VERSION_CHECK=1`, `PI_OFFLINE=1`,
`PI_TELEMETRY=0`), inside `sudo -n unshare --mount --propagation private` where the user's `auth.json` is bound
read-only onto the task's agent dir (never copied or read by the recorder) and `~/.pi` is read-only, then
`setpriv --no-new-privs` back to the caller. Every Pi child reports its real/effective/saved uids and gids, effective
capabilities, `no_new_privs`, those mounts and its environment's names; a child without its own report, or with any
of these wrong, stops the run at once as an isolation error (BLOCKED, never `unknown` or BLOCKED_AUTH), and so does a
probe that exits non-zero or prints a version other than the resolved release. The turn runs only after Pi's own
read-only `auth check --no-refresh` reports an API key (no refresh or rewrite path); only its documented answers
count (`ready`/`not_ready`/`invalid` with exit 0/1/2), `not_ready` and `invalid` being BLOCKED_AUTH. The running
entry's pid must be in the case's scope. A process group the recorder may not signal (the root `sudo` leading a Pi
child) is killed through `cgroup.kill` at once, and the case is still saved (`stopped: SIGKILL+SIGTERM-denied`). The
pi 1.6.1 recording predates these checks (2026-12-02 fix round: explicit propagation, `--no-new-privs`, the extra
report fields and the scope check); it was not re-recorded, and its validators pass unchanged.

**On the agent snapshot (ADR-045, S2-b3).** `record.py --cases <case>,... --agent-snapshot <C'>` (or
`HOH_AGENT_SNAPSHOT=<C'>`) records the selected cases with the copies in a registered agent snapshot, resolved by the
same `Snapshot` class `record_faults.py` uses (it now lives in `record.py`): `tools/agent_snapshot.py verify` must say OK
before anything starts (else exit 69, nothing started) and again before publishing (a change fails the recording);
claude and codex run as `<C'>/bin/<agent>`, pi as `<C'>/node/bin/node <C'>/<implementation_relpath>` through the same
helper and namespace, never `pi_entry()` or a user launcher; every child gets `PATH=<C'>/bin:<C'>/node/bin:/usr/bin:/bin`;
the version line must be the registered one and the version directory is the registered semver. Only the executables
change: claude and codex use the operator's login as above, pi's settings defaults and read-only `auth.json` bind come
from the user's agent dir at Pi's default location `$HOME/.pi/agent` (the directory S1-b derived from the managed
launcher), with `~/.pi` read-only and, since S2-b3 fix 1, `<C'>` itself bound read-only in Pi's namespace too (each
child reports its mount). `provenance.json` carries the snapshot identity (`agent_snapshot`: path, id, closure,
`snapshot.json` sha256; relpaths and hashes of the launcher, implementation and node, equal before and after).
Without `--cases` (or `--add-cases`, below) the option is refused (the legacy cases start the names on PATH). The recorder holds the snapshot's
use lock -- `tools/agent_snapshot.py`'s own LOCK_SH on `<root>/.locks/<snapshot_id>.lock`, `<root>` the realpath of
the snapshot's parent and the verified snapshot its child -- from before the first verify until after the last one: a
concurrent `agent_snapshot.py delete` is refused meanwhile, and a snapshot a delete holds is refused at once (exit 69,
nothing started). The lock is the recorder's own descriptor, opened `O_CLOEXEC`: no child the recorder starts and no
descendant of one has it open (`tests/bundle/test_record.py`, S2B3-R-302), and the children must not inherit it, or
the snapshot would stay "in use" for as long as any of them lives. A recorder killed by SIGKILL cannot stop its
children: the kernel releases its lock at once while agent children it started may live on in their scopes, and a
delete may then remove the C' under them. That is the same-user residual ADR-021 records (without privileges nothing
contains a process of the same uid), accepted by design (S2B3-R-303). The live directories' provenance is checked
against the fault re-recordings' snapshot binding and against itself (identity before == after, help hashes == the
committed help files, `help_argv` the block's launcher -- Pi's shown entry -- with the help probe of the hashed file,
every case directory one of `recorded_cases` and run by the block's launcher or node, Pi's package path and release
those of its executed entry, Pi's isolation reports) by `tests/bundle/test_record_faults.py` (S2B3-R-100, -300, -301).

**More cases for a recorded version (M4-T11 S2-b5).** `record.py --agents <agent>,... --add-cases <case>,... --agent-snapshot <C'>`
records cases into the version directory an earlier `--cases` run recorded from the same agent snapshot. `--agents` names
exactly the agents of the cases: the default selects claude, codex and pi, and each selected agent needs a case (for
example `--agents claude --add-cases thinking-background-success`, or `--agents claude,pi --add-cases
thinking-background-success,rpc-tool-details-success`). Before anything starts it
refuses a version that is not recorded yet, one whose `provenance.json` does not bind that snapshot (`snapshot_id`,
`closure_sha256`, `snapshot_json_sha256`), one recorded with another implementation, and a case the version already has (as
a directory or in `recorded_cases`); a changed help output is refused before the turn. The new cases run and are judged as
with `--cases`. The published directory is then replaced, in one rename, by itself plus the new case directories: every
earlier file is byte-identical but `known-frames.json` (derived again over all cases; a recorded key or source that would
get lost fails the run) and `provenance.json`, which keeps every earlier member, gains the cases in `recorded_cases` and
this run's own measurement as one block in `additions` (auth state and report, times, identity and help before and after,
launch, observed). The report (`auth_status`), like every `auth-status.json`, is built by one allowlist,
`auth_status_record` (M4-T11 S2-b5 fix 2, S2B5-R-101): `checked_at`, `command`, `exit_code` and `state`; Pi's `result`
with only `status`, `authType` and `provider`; codex's login output only when it is a reviewed fixed text
(`CODEX_LOGIN_OUTPUTS`), else its `output_sha256` and `output_bytes`. Anything else a status prints (an account hint, an
e-mail, a free-text login line) is never written; every committed record maps to itself. Each kept value is also checked
against its source (fix 2b, S2B5-R-200): `checked_at` in `now()`'s form (UTC, `+00:00`, to the second or microsecond);
`command` one of the argv the recorder builds (`codex login status`, or `pi auth check --provider <P> --json
--no-refresh`); Pi's `result.provider` equal to that command's `--provider` (the operator's `defaultProvider`),
`result.status` one of `ready`, `not_ready`, `invalid` (`pi auth --help`) and `result.authType`, if present, `api_key`;
`state` one of the recorder's own states for that agent; no member of the other agent's record. A value that fails is
refused before anything is written, staging included: the producers and `Addition.merge` end the run as a failed auth
check (`BLOCKED_AUTH`, the reason naming the member, never its value). Pi's `launch.children` also gains each added case's child report after the earlier cases' (one report
per recorded case); the block keeps that run's complete list. A failed run changes nothing. Two cases show what the
read-only turns never do: `claude/thinking-background-success` (the model works out a count, prints a file of task-unique
content with a background Bash command and replies with both; valid only with `thinking_display` and `thinking_duration_ms`
on a thinking frame and with `system/thinking_tokens`, `system/background_tasks_changed` and `system/task_updated`) and
`pi/rpc-tool-details-success` (the bash tool prints a file of 2101 lines, more than it keeps, so the toolResult
`message_end` carries `details`; the content is the file's last line).

The legacy pi cases (`record.py --agents pi` without `--cases`) still start pi through the user's launcher, so they
refuse to run (`LegacyPiRefused`, nothing started) until they are ported to the package entry; their recordings stay
as they are. Record pi with `--cases rpc-read-file-success` instead.

Provenance limits: the operator's user-level agent configuration (plugins, hooks, account, rate-limit
state) applies to live runs and appears in the raw frames (local paths, plugin inventory, rate-limit
and overage metadata). No credentials are present. Fixtures stay byte-exact because adapter tests
compare raw bytes; the repository is private.

| Agent | Case | Status | What adapters must honor |
|---|---|---|---|
| claude 2.1.317 | `success` | live | `system:init` carries `session_id` and `model`; an undocumented `rate_limit_event` frame precedes `result` and must be kept as an unknown/auxiliary event |
| claude 2.1.317 | `resume` | live | `--resume <session_id>` continues the same session id |
| claude 2.1.317 | `max-turns-error` | live | `result` subtype `error_max_turns`, exit code 1 |
| claude 2.1.317 | `sigint-cancel` | live | SIGINT while a foreground tool runs yields `result` subtype `error_during_execution`, `is_error: true`, **exit code 0** — success must come from the result frame, never from the exit code. The CLI may exit before the cancelled tool's last child ends (`sleep 2` outlived it in several M0-T06 runs; `meta.json` `descendants_lingered`), so the adapter must reap the attempt's whole process tree |
| pi 1.5.0 | `rpc-prompt` | live | `prompt` response `disposition: "started"`; `agent_start` … `agent_end` → `agent_settled` |
| pi 1.5.0 | `rpc-resume` | live | a new process with the same `--session-dir` and `--session-id` reports the same `sessionId` and remembers the previous turn |
| pi 1.5.0 | `rpc-abort` | live | `abort` during streaming ends the assistant message with `stopReason: "aborted"` and still emits `agent_settled` |
| pi 1.5.0 | `rpc-no-provider` | live, reproducible | empty `PI_CODING_AGENT_DIR`, no key variables: `get_state` succeeds, `prompt` returns `success:false` "No API key found" → REJECTED / BLOCKED_AUTH, nothing to wait for |
| pi 1.5.0 | `rpc-invalid-model` | live | `set_model` with an unknown provider/model returns `success:false` "Model not found" |
| codex 0.166.0 | `exec-unauthenticated` | live, empty `CODEX_HOME` | `thread.started`, `turn.started`, repeated `error` frames and an `item.completed` error item, terminal `turn.failed`, exit code 1 |
| codex 0.166.0 | `exec-turn-failed` | live, logged in, `--model hoh-invalid-model` | the model is not available to the account: `item.completed` error item, `turn.started`, `error`, terminal `turn.failed`, exit code 1 (MODEL_UNAVAILABLE surface) |
| codex 0.166.0 | `exec` | live, logged in | `thread.started`, `turn.started`, `item.completed`, `turn.completed`, exit code 0 |
| codex 0.166.0 | `app-server-handshake` | live, logged in | `initialize` and `thread/start` results, then `thread/started`, `mcpServer/startupStatus/updated`, `account/updated` notifications |
| codex 0.166.0 | `app-server-turn` | live, logged in | `turn/start` result, `turn/started`, `item/started`, `item/agentMessage/delta`, `item/completed`, `turn/completed` with `turn.status: "completed"`; auxiliary `thread/tokenUsage/updated`, `account/rateLimits/updated` |
| codex 0.166.0 | `app-server-resume` | live, logged in | a new process `thread/resume`s the thread and the next turn recalls the previous token |
| codex 0.166.0 | `app-server-interrupt` | live, logged in | `turn/interrupt` during a command execution item returns a result, then `turn/completed` with `turn.status: "interrupted"` |
| codex 0.166.0 | `app-server-steer` | live, logged in | `turn/steer` with a stale `expectedTurnId` → JSON-RPC error `-32600` "expected active turn id … but found …"; with the active turn id → result, and the turn completes |
| codex 0.166.0 | `app-server-handshake-unauthenticated` | live, empty `CODEX_HOME` | `initialize` and `thread/start` still succeed (`thread/started`); stderr already logs a Responses WebSocket connection error |
| codex 0.166.0 | `app-server-schema/` | offline | JSON Schema from `codex app-server generate-json-schema` (tree hash in the manifest) |
| claude 2.1.333 | `read-file-success` | live, logged in, updater disabled (`--cases`) | a `Read` tool_use for the file, its `tool_result` (string `content`, no `is_error` on this successful Read; 2.1.318's Bash result had `is_error: false`), one assistant text equal to the file content and a `result` success carrying it; `rate_limit_event` still precedes `result` |
| pi 1.6.1 | `rpc-read-file-success` | live, API key, package entry run outside the launcher (`--cases`) | `tool_execution_start` (`toolName: "read"`, `args.path`) and `tool_execution_end` (`isError: false`, `durationMs`, `result.content` and `structuredContent`), `toolcall_start/delta/end` message updates and a `toolResult` message, then the final assistant `message_end` with the content and one `agent_settled` |
| codex 0.171.0 | `app-server-read-file-success` | live, logged in (`--cases`, under the test slot) | `item/started` and `item/completed` of a `commandExecution` whose `commandActions` has a `type: "read"` for the file, `exitCode: 0` and the content in `aggregatedOutput`; a commentary then a `final_answer` agentMessage equal to the content, both with `moderation: null`; `configWarning`/`warning` notifications caused by the operator's config |
| codex 0.171.0 | `exec-read-file-success` | live, logged in (`--cases`, under the test slot) | two `item.completed` items of `type: "error"` (the same config deprecation warning) before `turn.started`, then `command_execution` start and completion (`exit_code: 0`), a final `agent_message` equal to the content, `turn.completed` with usage, exit code 0 |
| codex 0.171.0 | `app-server-schema/` | offline | 331 files (0.166.0: 321); tree hash in the manifest |
| codex 0.174.0 | `app-server-read-file-success` | live on the agent snapshot, logged in (`--cases --agent-snapshot`, under the test slot) | the 0.171.0 shapes (a `commandExecution` with a `read` action, `exitCode: 0`, a commentary and a `final_answer` agentMessage with `moderation: null`, `configWarning`/`warning`); new: `durationMs` on `mcpServer/startupStatus/updated`, `daybreakProgramPropagationEnrolled` on the thread |
| codex 0.174.0 | `exec-read-file-success` | live on the agent snapshot, logged in (`--cases --agent-snapshot`, under the test slot) | the same frame kinds, order and key paths as 0.171.0 (two config-warning error items before `turn.started`) |
| codex 0.174.0 | `app-server-schema/` | offline | 332 files (0.171.0: 331, adds `v2/StartupGatewayOAuthChangedNotification.json`); tree hash in the manifest |
| pi 1.8.0 | `rpc-read-file-success` | live on the agent snapshot, API key, entry under the snapshot's node (`--cases --agent-snapshot`) | the 1.6.1 shapes (system, user, assistant and toolResult messages, `tool_execution_start/end`), plus assistant `thinking` content blocks and `thinking_*` message events, which 1.6.1's turn at the same thinking level `max` did not have |
| codex 0.177.3 | `app-server-read-file-success` | live on the agent snapshot C'', logged in (`--cases --agent-snapshot`, under the test slot; no exec turn: exec stays withdrawn) | the 0.174.0 shapes (a `commandExecution` with a `read` action, a commentary and a `final_answer` agentMessage with `moderation: null`); new: `skills/changed`, `turn.clientTurnId` on `turn/started`, `turn/completed` and the `turn/start` response |
| codex 0.177.3 | `app-server-schema/` | offline | 333 files (0.174.0: 332, adds `v2/ThreadSampleTextDeltaNotification.json`); the reviewed App Server subgraph equals 0.174.0's; tree hash in the manifest |
| claude 2.1.346 | `read-file-success` | live on the agent snapshot C'', logged in, updater disabled (`--cases --agent-snapshot`) | the 2.1.333 shapes; new: the assistant envelope's `wire_tool_inputs` (tool_use id to that call's input), objects in `result.usage.iterations`, `system/commands_changed`. The executable is Bun bytecode: the known-frames rule finds no `type:"system",subtype:"..."` literal in it, so its registry holds the recorded keys only: six from this case, eleven since `thinking-background-success` |
| pi 1.10.0 | `rpc-read-file-success` | live on the agent snapshot C'', API key, entry under the snapshot's node (`--cases --agent-snapshot`) | the 1.8.0 shapes; new: `sections.model` in the system message (and in `agent_end`'s messages) |
| claude 2.1.346 | `thinking-background-success` | live on the agent snapshot C'', logged in, updater disabled (`--add-cases --agent-snapshot`, under the test slot) | a thinking block's assistant frame with `thinking_display` and `thinking_duration_ms` (line 7), `system/thinking_tokens` before it (lines 3-6), a background Bash call with `system/background_tasks_changed` (lines 11, 17), `system/task_started`, `system/task_updated` (line 15) and `system/task_notification`, then the Read of its output file and the reply |
| pi 1.10.0 | `rpc-tool-details-success` | live on the agent snapshot C'', API key, entry under the snapshot's node (`--add-cases --agent-snapshot`, under the test slot) | one `bash` call whose output pi truncates to its last 2000 lines: `tool_execution_end` `result.details` and the toolResult `message_end`'s `details` (line 85) carry `truncation` and `fullOutputPath` |

Claude Code updates itself on the development VM: 2.1.318 replaced 2.1.317 on 2026-11-04 and was recorded
with the same four cases (same frame types after SIGINT and in `success`, identical `--help`); the 2.1.317
directory is kept until the compat suite has been rerun. Re-record after every CLI update.

Since M0-T06 every case is reproducible on each run: the unauthenticated surfaces use an empty
`CODEX_HOME` and the model-unavailable surface an invalid `--model`, so a re-recording never mixes cases
from different login states.

## Protocol families (`families.json`, M4-T11 S1-c)

`families.json` is the reviewed protocol family table of docs/adr/ADR-043.md decision 3: per transport one family
(`claude-stream-json-v1`, `codex-app-server-v1`, `codex-exec-v1`, `pi-rpc-v1`) with its reference versions and their
provenance, known-frames and recordings (each by path and sha256), the replay fixtures it declares, its synthetic
public-stream fixture, its reviewed key table (`families/<id>/reviewed-keys.json`) and, for the App Server, the reviewed
closed schema subgraph (`families/<id>/schema-snapshot.json`, written from the 0.166.0 export by an independent reader).
Recordings stay where they are; a newer version joins a family's source table only when its fields share the reviewed
mapping (2.1.333 and 1.6.1 did, and in S2-b3 1.8.0; App Server 0.171.0 and 0.174.0 did not: unreviewed
`agentMessage.moderation`; S2-b' added `codex-app-server-v2` for 0.174.0, and S2-b4 joined the versions of the agent
snapshot C'' (claude 2.1.346, pi 1.10.0 and App Server 0.177.3, the last into `codex-app-server-v2`). Exec 0.171.0 and 0.174.0 joined and were withdrawn in S2-b3 fix 1 (role `withdrawn`): exec
drops the final-answer display decision (`AgentMessage { text, .. }` in `event_processor_with_jsonl_output.rs`), so
`codex-exec-v1`'s `display_decision_absent` case reads the same implementation's App Server schema and fails when its
`agentMessage` carries `moderation`; it reads only a closed object variant (type `object`, `properties`, `required`
naming them, annotations without a schema or instance as value), any other keyword on it (`allOf`, `$ref`,
`additionalProperties`, ...) leaves the case NOT_RUN (S2B3-R-350). A change that adds only reviewed_ignored members keeps `mapping_revision` (nothing
new is projected; the suite digest changes with the files), as `Usage.imageOutput` in S2-b3.
The table and everything it names for classification and review are part of the compat suite's digest
(`crates/hoh-agents/tests/compat_definition.rs` checks the coverage and every recorded hash). Edit them only with a
review of the mapping; never edit the recordings. A reviewed key table covers every frame key of its family's
known-frames registries: a projected frame has a spec, any other is listed in `unprojected` (reviewed as never
projected); a discriminated object lists its never-projected tags the same way. Anything the table does not cover is
a finding of the check, never silently skipped (S1-c fix 1).

## Provider faults (`_provider-faults/`, M2T07R-256)

What each CLI writes on the stream HoH reads when its provider answers 429, 503 or a usage limit, recorded with

    python3 tests/fixtures/protocol/record_faults.py [--agents claude,codex,pi]

against a fake provider (`FakeProvider`, 127.0.0.1) inside a sealed network namespace: the script re-executes itself
as `sudo -n unshare -n`, brings only `lo` up, returns to the calling user and refuses to start any CLI unless the
namespace has no other interface and no route out. Every run has a fresh HOME (and CODEX_HOME or
PI_CODING_AGENT_DIR) holding only the fake provider's configuration and a dummy key; no model, account or credential
is involved, and no live verification is claimed. Pi never runs through the user's launcher: with pi selected the
namespace is also `--mount --propagation private` with `~/.pi` bind-mounted read-only, and each pi child is
`setpriv --no-new-privs` and `record.py`'s helper exec'ing pi's package entry under pi's own node with a
recorder-written environment (no inherited `PI_*`, own agent dir and TMPDIR); its report is checked like a `--cases`
child's. The 1.5.0 and 1.6.0 sets below were recorded through the launcher before this change (2026-12-02, T11S1B-102)
and are kept as they are. Processes, scopes, staging and all-or-nothing publication are
`record.py`'s; each case keeps `stdin.txt`, `stdout.jsonl`, `stderr.log` and `meta.json` (`mode: fake-provider`, the
scenario the provider answered with, and its log of every request: time, path, status, headers sent). The leading `_`
keeps the directory out of `compat-manifest.json` and of the live recorder's cases. Validators: `VALIDATORS` in
`record_faults.py`; bundle test `tests/bundle/test_record_faults.py`.

| Agent | Case | What the stream shows |
|---|---|---|
| claude 2.1.325 | `fault-429-retry-after-long` | API key, 429 `retry-after: 120`: one request, no `system/api_retry`, assistant `error: "rate_limit"` and a failed result; the 120 s appears nowhere |
| claude 2.1.325 | `fault-429-retry-after-short` | 429 `retry-after: 3`, `CLAUDE_CODE_MAX_RETRIES=2`: two `system/api_retry` frames with `retry_delay_ms: 3000` (Claude waits itself), then the same failure with no value |
| claude 2.1.325 | `fault-503-retry-after-long` | 503 `overloaded_error`, `retry-after: 120`: one request, assistant `error: "server_error"`, no value |
| claude 2.1.325 | `fault-usage-limit` | OAuth (subscriber), 429 with a rejected 5-hour `anthropic-ratelimit-unified-*`: `rate_limit_event` `status: "rejected"`, `resetsAt`; assistant `api_error: "usage_limit_reached"` with `api_error_params.rate_limit_info.resetsAt` |
| codex 0.166.0 | `app-server-fault-429-retry-after` | 429 `retry-after: 2`: six requests 2 s apart, five `error` notifications `willRetry: true`, then `turn/completed` failed with `responseTooManyFailedAttempts {httpStatusCode: 429}`; no value |
| codex 0.166.0 | `app-server-fault-503-retry-after` | 503 `server_is_overloaded`, `retry-after: 2`: thirty requests 2 s apart, then `serverOverloaded`; no value |
| codex 0.166.0 | `app-server-fault-usage-limit` | 429 `usage_limit_reached` with `x-codex-*` window headers: `account/rateLimits/updated` (primary `usedPercent: 100`, `resetsAt`), then `usageLimitExceeded` |
| codex 0.166.0 | `exec-fault-usage-limit` | the same through `exec --json`: `turn.failed` with message text only |
| pi 1.5.0 | `rpc-fault-429-retry-after` | 429 `retry-after: 3`: pi's own `auto_retry_start` delays 2/4/8 s, `auto_retry_end` `success: false`, then a text `errorMessage`; nothing structured; `agent_settled` `aborted: false` as the last record |
| pi 1.5.0 | `rpc-fault-503-retry-after` | 503 `overloaded_error`, `retry-after: 3`: the same retries and end, a text `errorMessage` `503 …` (PI16-B1) |
| pi 1.5.0 | `rpc-fault-usage-limit` | 429 with a rejected 5-hour `anthropic-ratelimit-unified-*`: retried as a rate limit (2/4/8 s), the same end; no reset on the stream (PI16-B1) |
| pi 1.5.0 | `rpc-fault-billing-no-retry` | 400 billing: one request, no `auto_retry_*`, `agent_end`, then `agent_settled` (PI16-B1) |
| pi 1.6.0 | `rpc-fault-429-retry-after` | the same as 1.5.0: four requests, `auto_retry_start` 2/4/8 s, `auto_retry_end` `success: false`, then `agent_settled` `aborted: false` as the last record (PI16-01) |
| pi 1.6.0 | `rpc-fault-503-retry-after` | 503 `overloaded_error`, `retry-after: 3`: the same retries and end, a text `errorMessage` `503 …`; nothing structured |
| pi 1.6.0 | `rpc-fault-usage-limit` | 429 with a rejected 5-hour `anthropic-ratelimit-unified-*` (the claude case's answer): pi retries it as a rate limit (2/4/8 s) and ends the same way; no reset on the stream |
| pi 1.6.0 | `rpc-fault-billing-no-retry` | 400 `invalid_request_error` "credit balance is too low … Billing": one request, no `auto_retry_*` (pi's retry rule excludes billing), `agent_end`, then `agent_settled` |

**On the agent snapshot (ADR-045 S2-b, 2026-12-05).** `record_faults.py --agent-snapshot <C'>` (or `HOH_AGENT_SNAPSHOT`)
records only the copies in a registered snapshot C': `tools/agent_snapshot.py verify` must say OK before anything starts
(again inside the namespace and after each agent), every agent is the copy `snapshot.json` registers (claude and codex
run as `<C'>/bin/<agent>`, pi as `<C'>/node/bin/node <C'>/<implementation_relpath>` through the helper), PATH is
`<C'>/bin:<C'>/node/bin:/usr/bin:/bin`, both update switches are set, nothing under `~/.pi` is read or bound (the
namespace bind-mounts `<C'>` itself read-only instead) and `provenance.json` carries the snapshot identity (id, closure,
`snapshot.json` sha256, relpaths and hashes, equal before and after). The outer process holds the snapshot's use lock
(LOCK_SH, as `record.py` does) from its verify until the inner run has ended, and the inner run its own from its first
verify to its last. The recorder's own temporary directories follow `TMPDIR`. The sets `claude/2.1.333`, `codex/0.174.0` and `pi/1.8.0` were recorded this way on
`snap-20261205-ac36c23c147a`, every existing case plus the shapes ADR-045 decision 6's rule table had no recording of:

| Agent | Case | What the stream shows |
|---|---|---|
| claude 2.1.333 | the four cases above | the same shapes as 2.1.325 (`rate_limit` / `server_error` assistant errors with `api_error_status`, failed results); `retry_delay_ms` of the 3 s case is jittered above 3000 |
| claude 2.1.333 | `fault-401-authentication` | 401 `authentication_error`: claude retries a 401 itself (`system/api_retry` `error: "authentication_failed"`, `error_status: 401`; 10 times with backoff by default, `CLAUDE_CODE_MAX_RETRIES=2` here), then assistant `error: "authentication_failed"`, `api_error_status: 401` and a failed result with 401 |
| claude 2.1.333 | `fault-403-permission` | 403 `permission_error`: one request, assistant `authentication_failed` with `api_error_status: 403`, failed result with 403 |
| claude 2.1.333 | `fault-unauthenticated` | no key, token or login: no request; assistant `authentication_failed` (`Not logged in`) without a status, result `api_error_status: null` |
| pi 1.8.0 | the four cases above | the same as 1.6.0, with a system message (`message_start`/`message_end` role `system`) before the user message and an `entry_appended` after each `auto_retry_start`, so the line numbers differ |
| pi 1.8.0 | `rpc-fault-401-authentication`, `rpc-fault-403-permission`, `rpc-fault-402-payment` | one request, not retried, an assistant `errorMessage` `401 {…authentication_error…}` / `403 {…permission_error…}` / `402 {…billing_error…}`, `agent_end` `willRetry: false`, one `agent_settled` |
| pi 1.8.0 | `rpc-fault-no-api-key` | empty agent dir, no key variables, no `--provider`: `get_state` succeeds, `prompt` `success: false` "No API key found…", no request |
| codex 0.174.0 | the four cases above | the same shapes as 0.166.0 (`responseTooManyFailedAttempts{429}`, `serverOverloaded` after 30 requests, `usageLimitExceeded`, exec's text-only `turn.failed`) at the same line numbers |
| codex 0.174.0 | `app-server-fault-401-invalid-key` | a configured provider refusing the key (401): five `error` `willRetry: true` `responseStreamDisconnected{httpStatusCode: 401}`, then `httpConnectionFailed{httpStatusCode: 401}` (not `unauthorized`) |
| codex 0.174.0 | `app-server-fault-500-retry-after` | 500 `server_error`: five retries `{httpStatusCode: null}`, 30 requests, then `internalServerError` |
| codex 0.174.0 | `app-server-fault-502-retry-after` | 502 without an error code: five retries `{httpStatusCode: 502}`, 30 requests, then `httpConnectionFailed{httpStatusCode: 502}`; no recorded 5xx gives `responseTooManyFailedAttempts{5xx}` |
| codex 0.174.0 | `app-server-fault-unauthenticated` | empty `CODEX_HOME` (no login, config file or key), the built-in provider at the fake provider by `-c openai_base_url=...` (0.174.0 does not read `OPENAI_BASE_URL`): the WebSocket upgrade and, after the fallback, HTTP requests all answered 401 and retried, then `httpConnectionFailed{httpStatusCode: 401}` |
| codex 0.174.0 | `exec-fault-unauthenticated` | the same through `exec --json`: `Reconnecting... N/5 (unexpected status 401 Unauthorized …)` frames, the WebSocket fallback item, then the terminal `error` and `turn.failed` starting with `unexpected status 401 Unauthorized`, exit code 1 |

The pi 1.5.0 set was re-recorded whole on 2026-11-24 (PI16-B1; the 2026-11-16 set had only the 429 case) after the
VM's managed pi moved to 1.6.0: `record_faults.py --agents pi` ran with `PATH` starting at a private copy of the managed
launcher whose `install/current-version` is 1.5.0 and whose release directory was installed by `npm ci --prefix` from
the managed 1.5.0 release's own `package.json` and `package-lock.json` (private npm cache; the operator's `~/.pi` was
not changed). `provenance.json` names that private, since removed, location; its `entry_sha256` and
`package_tree_sha256` equal the 2026-11-16 recording's, so the same launcher and package produced both. The 429 case
has the same frame types as before.

## Probes of the agent snapshot (`_snapshot-probes/`, ADR-045 S2-b)

Help texts recorded from a registered agent snapshot's copies, offline, by

    python3 tools/agent_snapshot.py probe <C'> <agent> --out _snapshot-probes/<agent>/<version>/<file> -- <args>

which verifies the snapshot (OK before and after), runs `<C'>/<launcher_relpath> <args>` in the E-probe environment
(both update switches on, `PI_*`/`NODE_*`/`LD_*`/`CODEX_MANAGED_*`/`HOH_*` and parent-session variables removed, HOME, the
XDG directories, CODEX_HOME, CLAUDE_CONFIG_DIR, PI_CODING_AGENT_DIR and TMPDIR one fresh empty directory under
`<root>/.staging`, removed afterwards) and writes the stdout byte-exact with `provenance.json` (snapshot id, closure,
`snapshot.json` sha256, argv relative to C', exit code, the environment by names only). It never overwrites a file.
`codex/0.174.0/exec-resume-help.txt` is codex's real `exec resume --help`: the compat suite's fakes answer that
command with it (it replaced the hand-written `tests/fixtures/synthetic/codex/exec-resume-help.synthetic.txt`, S1-d Q2).
The leading `_` keeps the directory out of `compat-manifest.json` and of the live recorder's cases.

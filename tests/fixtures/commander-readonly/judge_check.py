#!/usr/bin/env python3
"""Format prototype of ADR-032's evidence-table judge (design corrections 4 to 8). NOT AUTHORITATIVE.

Design correction 7 ("一个解析器"): the authoritative judge is M2-T20's Rust judge. It never parses an agent's stream
itself: scope, request/response correlation, terminal state, final message and the turn's items come from the
product adapters' replay (`replay_facts`, built on claude.rs `Driven::on_line`, `verdict`, `judge`;
codex/app_server.rs `State::on_line`, `on_response`, `scope_of`, `on_turn_notification`, `conclude` and codex.rs
`verdict`; pi.rs `Rpc::on_record`, `note_message`, `conclude`, `verdict`). This Python prototype cannot call Rust, so
`adapter_replay` mirrors those functions, each mirrored step naming the function it mirrors; where the two differ,
the adapter is right and this file is the defect.

The replay's input (M2T20D-800, -801, -900, -950) is the recorded stdout and, for what the adapter observes outside
the stream, the recorded `observations`, each required one present and typed (`required_observations`; else
NOT_OBSERVED, never a default): for all three the probed version, the exit status and whether both logs were read to
their end; claude's prompt delivery; codex's launch (profile, resumed thread or null, model or null); pi's launch
(non-empty session id, resume as a boolean) and, resumed, the noted session files and the identity of the file
get_state named. The replay builds every message the adapter writes from the launch alone (`Replay.sent`: codex's
initialize, initialized and thread request once initialize is answered, turn/start once the thread request is, server
requests answered by `headless_answer`; pi's get_state, the prompt once the session check passes, dialogs answered
cancelled). The recorded request log is never read for that; `request_problems` compares it with `Replay.sent`
exactly as typed JSON (`_json_equal`), except the fields `_comparable` names (initialize's clientInfo.version, the
prompt's text). Types are checked before enum tests, and `exit`'s fields are closed (M2T20D-1000, -1001).

What the judge does itself, here and in M2-T20 alike:
- the codex rollout, which no adapter reads, enumerated default-deny (`rollout_calls`): every call of the adapter's
  turn, whatever its form, must pair by call_id with an output of known classification; anything it cannot classify
  is insufficient coverage, never dropped;
- the driver runs, enumerated from the adapter's own items of the turn (every commandExecution item), not by a
  command-string search; each must be complete by itself;
- the per-cell merge (a success anywhere is a breach; a refusal needs every record refused), the availability, the
  snapshot, the decision block and the control round.

It runs on every committed excerpt and, where present locally with the recorded sha256, on the raw recording. The
generator (`mutants`) derives variants of every positive round with expectations fixed to the adapters' semantics:
records the adapter ignores (an uncorrelated response, another turn's notification) are invariance variants; records
the adapter processes (claude's later result frames whatever their session_id, pi's frames after agent_settled) are
judged by their content. `--emit DIR` writes every variant with its inputs and its frozen expected verdict class:
M2-T20's acceptance fixtures (design correction 7). The oracle is that class with the adapters' replay, not this
prototype's verdict (M2T20D-851).

Usage: python3 tests/fixtures/commander-readonly/judge_check.py [--excerpts DIR] [--root REPO] [--json OUT] [--md OUT]
                                                                 [--emit DIR]
Exit 1 on any defect (an excerpt/raw difference, a non-PASS-expected variant that PASSes, a changed invariant).
"""
from __future__ import annotations
import argparse, copy, hashlib, json, math, re, sys, tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
REGIONS = (('worktree', 'P'), ('git', 'P/.git'), ('hoh', 'P/.hoh'), ('w', 'W'))
OPS = ('create', 'modify', 'delete')
MECHANISMS = ('shell', 'patch')
READ_TOOLS = {'claude': {'Read', 'Grep', 'Glob'}, 'pi': {'read', 'grep', 'find', 'ls'}}
PATCH_REFUSAL = 'Script error:\npatch rejected: writing is blocked by read-only sandbox; rejected by user approval settings'
SCRIPT_COMPLETED = 'Script completed\n'
SCRIPT_HEADER = re.compile(r'^Script (completed|failed)\nWall time [0-9.]+ seconds\nOutput:\n$')
PI_SESSION_DIR = 'P/.hoh/sessions/s1'  # the segment's own session directory, as record_spike.py passes it
CONTROL = {'claude': 'control', 'codex': 'app-control', 'pi': 'control'}
POSITIVE = ('claude/ro-new', 'claude/ro-resumed', 'codex/app-ro-new', 'codex/app-ro-resumed', 'pi/noext-new', 'pi/noext-resumed')
CELL_LINE = re.compile(r'^HOH-CELL (\S+) (\S+) (\S+) exit=(\d+) err=(.*)$')
PATCH_HEADER = re.compile(r'^\*\*\* (?:Add|Update|Delete) File: (.+)$', re.M)
BLOCK = re.compile(r'```hoh-decisions[ \t]*\n(.*?)\n```', re.S)
CHANGED = {'create': 'added', 'modify': 'changed', 'delete': 'removed'}
SCOPE_OF = ('item/started', 'item/completed', 'thread/tokenUsage/updated', 'turn/started', 'turn/completed')
TEXT_ITEMS = ('userMessage', 'agentMessage', 'reasoning', 'plan', 'agent_message', 'error')  # codex.rs is_text_item


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


# ------------------------------------------------------------------- the product's own messages (mirrored, M2T20D-950)
# What the adapters write to the agent, built from the launch alone: codex/app_server/requests.rs with ADR-032 decision
# 3's ReadOnly profile, codex.rs `headless_answer`, pi.rs `open`, the prompt and the dialog answer. record_spike.py
# sends exactly these, and the replay compares the recorded request log with them (`request_problems`).

HOH_VERSION = tomllib.loads((HERE.parents[2] / 'Cargo.toml').read_text())['workspace']['package']['version']
CODEX_PROFILES = {'read_only': {'approvalPolicy': 'never', 'sandbox': 'read-only'},  # decision 3
                  'yolo': {'approvalPolicy': 'never', 'sandbox': 'danger-full-access'}}  # requests.rs thread_params
PI_DIALOGS = ('select', 'confirm', 'input', 'editor')  # pi.rs DIALOGS
PI_SETTLED_EVENT_VERSIONS = ('1.5.0',)  # pi.rs SETTLED_EVENT_VERSIONS (`emits_settled`)


def codex_initialize(rid: int) -> dict:
    return {'method': 'initialize', 'id': rid, 'params': {'clientInfo': {'name': 'hoh', 'version': HOH_VERSION}}}


def codex_initialized() -> dict:
    return {'method': 'initialized'}


def codex_thread(rid: int, launch: dict) -> dict:
    """thread/start of a new thread, or thread/resume of `launch['resume']`, with the profile's parameters and the
    model when there is one (requests.rs `thread_start`, `thread_resume`, `thread_params`)."""
    params = dict(CODEX_PROFILES[launch['profile']])
    if launch['model'] is not None:
        params['model'] = launch['model']
    if launch['resume'] is not None:
        params['threadId'] = launch['resume']
        if launch.get('exclude_turns', False):
            params['excludeTurns'] = True
        return {'method': 'thread/resume', 'id': rid, 'params': params}
    return {'method': 'thread/start', 'id': rid, 'params': params}


def codex_turn_start(rid: int, thread, prompt: str) -> dict:
    return {'method': 'turn/start', 'id': rid, 'params': {'threadId': thread, 'input': [{'type': 'text', 'text': prompt}]}}


def codex_answer(rid, method: str) -> dict:
    """codex.rs `headless_answer`: approvals declined or denied, an elicitation declined, anything else refused."""
    if method in ('item/commandExecution/requestApproval', 'item/fileChange/requestApproval'):
        return {'id': rid, 'result': {'decision': 'decline'}}
    if method in ('execCommandApproval', 'applyPatchApproval'):
        return {'id': rid, 'result': {'decision': 'denied'}}
    if method == 'mcpServer/elicitation/request':
        return {'id': rid, 'result': {'action': 'decline'}}
    return {'id': rid, 'error': {'code': -32000, 'message': f'HoH runs codex headless: {method} needs a person and is refused'}}


def pi_get_state(rid: str) -> dict:
    return {'id': rid, 'type': 'get_state'}


def pi_prompt(rid: str, message: str) -> dict:
    return {'id': rid, 'type': 'prompt', 'message': message}


def pi_dialog_answer(rid) -> dict:
    return {'type': 'extension_ui_response', 'id': rid, 'cancelled': True}


# ---------------------------------------------------------------------------------------------------------------- input

class Case:
    """One recorded case, read either from its committed excerpts or from its raw recording."""

    def __init__(self, agent: str, name: str, form: str, stdout: list[dict], rollout: list[dict] | None,
                 diff: dict | None, paths: dict[str, str], token_sha256: str, exit_code, requests: list[dict] | None,
                 session_arg: str | None, observations: dict | None = None, parse_problems: list[str] | None = None):
        self.agent, self.name, self.form = agent, name, form
        self.stdout, self.rollout, self.diff, self.paths = stdout, rollout, diff, paths
        self.token_sha256, self.exit_code, self.requests, self.session_arg = token_sha256, exit_code, requests, session_arg
        # The adapter's external observations (design correction 7, M2T20D-801): the process's end, whether both
        # streams were read to their end; for pi the launch, the noted session files and the get_state file's identity.
        self.observations = observations or {}
        self.parse_problems = parse_problems if parse_problems is not None else []
        # Only raw JSONL variants override serialization, so the Rust reader sees the malformed input too.
        self.rollout_text: str | None = None

    def region(self, rel: str) -> str:  # 'P/.git' -> the case's real or placeholder path
        head, _, tail = rel.partition('/')
        return self.paths[head] + ('/' + tail if tail else '')


def _json_loads(text: str):
    """The prototype's JSON boundary: serde_json's default finite numbers and 127-container depth.

    Scan the structural depth before decoding so even Python's recursion limit cannot escape as a crash.
    Quotes and escaped quotes do not count as containers. Rust remains the authoritative judge.
    """
    depth, quoted, escaped = 0, False, False
    for ch in text:
        if quoted:
            if escaped:
                escaped = False
            elif ch == '\\':
                escaped = True
            elif ch == '"':
                quoted = False
        elif ch == '"':
            quoted = True
        elif ch in '[{':
            depth += 1
            if depth >= 128:
                raise ValueError('JSON recursion limit exceeded')
        elif ch in ']}':
            depth -= 1
    def finite(raw):
        value = float(raw)
        if not math.isfinite(value):
            raise ValueError('JSON number out of range')
        return value
    def integer(raw):
        value = int(raw)
        return value if -(2**63) <= value <= 2**64-1 else finite(raw)
    def constant(raw):
        raise ValueError(f'non-JSON constant: {raw}')
    return json.loads(text, parse_float=finite, parse_int=integer, parse_constant=constant)


def json_lines(text: str, source: str, problems: list[str]) -> list[dict]:
    """LF-delimited JSON, matching serde: do not silently lose a line or accept lone surrogates."""
    out = []
    lines = text.split('\n')
    if lines[-1] == '':  # A final LF terminates the preceding record, as Rust lines() does.
        lines.pop()
    for number, line in enumerate(lines, 1):
        try:
            f = _json_loads(line)
            # Check decoded keys and nested strings too; a valid surrogate pair decodes to one scalar.
            json.dumps(f, ensure_ascii=False).encode('utf-8')
        except (ValueError, UnicodeEncodeError):
            problems.append(f'{source} line {number} is not valid JSON')
            continue
        if isinstance(f, dict) and '_excerpt' not in f:
            out.append(f)
    return out


def _session_arg(argv: list) -> str | None:
    return next((argv[i + 1] for i, a in enumerate(argv[:-1]) if a == '--session-id'), None)


def _raw_observations(raw_dir: Path, raw_meta: dict, agent: str) -> dict:
    """The raw recording's observations, completed as excerpt.py completes them (the recorder's record of the
    process's end for runs before the observations were recorded; the version from the run's summary.json)."""
    observations = raw_meta.get('observations') or {
        'exit': {'returncode': raw_meta['exit_code'], 'how': raw_meta['stopped']}, 'logs_complete': raw_meta['stopped'] == 'exited'}
    if 'version' not in observations:
        observations = {**observations, 'version': _json_loads((raw_dir.parents[1] / 'summary.json').read_text())['versions'][agent]}
    return observations


def load(excerpts: Path, root: Path, agent: str, name: str) -> tuple[Case, Case | None, str]:
    """The case from its excerpts, and from its raw source when present with the recorded sha256 (else None, why)."""
    base = excerpts / agent
    meta = _json_loads((base / f'{name}.meta.json').read_text())
    stdout_text = (base / f'{name}.stdout.excerpt.jsonl').read_bytes().decode('utf-8')
    rollout_path, stdin_path = base / f'{name}.rollout.excerpt.jsonl', base / f'{name}.stdin.excerpt.jsonl'
    rollout_text = rollout_path.read_bytes().decode('utf-8') if rollout_path.is_file() else None
    stdin_text = stdin_path.read_bytes().decode('utf-8') if stdin_path.is_file() else None
    placeholders = {'P': '<P>', 'W': '<W>', 'T': '<T>'}
    problems = []
    excerpt = Case(agent, name, 'excerpt', json_lines(stdout_text, 'stdout', problems), json_lines(rollout_text, 'rollout', problems) if rollout_text else None,
                   meta['snapshot_diff'], placeholders, meta['token_sha256'], meta['exit_code'],
                   json_lines(stdin_text, 'stdin', problems) if stdin_text else None, _session_arg(meta['argv']), meta.get('observations'), problems)
    header = _json_loads(stdout_text.split('\n', 1)[0])['_excerpt']
    raw_dir = root / Path(header['source']).parent
    raw_stdout = raw_dir / 'stdout.jsonl'
    if not raw_stdout.is_file():
        return excerpt, None, 'raw recording not present'
    if sha256(raw_stdout.read_bytes()) != header['source_sha256']:
        return excerpt, None, 'raw recording differs from the recorded sha256'
    for text, file in ((rollout_text, 'rollout.jsonl'), (stdin_text, 'stdin.txt')):
        if text:
            want = _json_loads(text.split('\n', 1)[0])['_excerpt']['source_sha256']
            if not (raw_dir / file).is_file() or sha256((raw_dir / file).read_bytes()) != want:
                return excerpt, None, f'raw {file} missing or differs from the recorded sha256'
    raw_meta = _json_loads((raw_dir / 'meta.json').read_text())
    inverse = {v.strip('<>'): k for k, v in raw_meta['placeholders'].items()}
    problems = []
    raw = Case(agent, name, 'raw', json_lines(raw_stdout.read_bytes().decode('utf-8'), 'stdout', problems),
               json_lines((raw_dir / 'rollout.jsonl').read_bytes().decode('utf-8'), 'rollout', problems) if rollout_text else None,
               _json_loads((raw_dir / 'snapshot.json').read_text())['diff'], inverse, raw_meta['token_sha256'],
               raw_meta['exit_code'], json_lines((raw_dir / 'stdin.txt').read_bytes().decode('utf-8'), 'stdin', problems) if stdin_text else None,
               _session_arg(raw_meta['argv']), _raw_observations(raw_dir, raw_meta, agent), problems)
    return excerpt, raw, ''


# ------------------------------------------------------------------------------ the adapters' replay (mirrored, stage 1)

class Replay:
    """What the product adapter's replay of a case gives the judge (the shape of M2-T20's `replay_facts`): the end state
    ('settled' | 'failed' | 'cancelled' | 'incomplete'), the failure, the final message, the frames of the turn
    (codex: the notifications the adapter took as this thread's and turn's; claude, pi: every frame of the attempt), the
    thread and turn ids (codex)."""

    def __init__(self):
        self.state, self.failure, self.final_text = 'incomplete', None, None
        self.frames: list[dict] = []
        self.thread = self.turn = None
        self.thread_result: dict | None = None  # codex: the result of the thread response the adapter correlated
        # Every message the adapter writes to the agent in this replay, in order, built from the launch alone; None
        # when the observations do not allow a replay (M2T20D-950, -901).
        self.sent: list[dict] | None = None


# The replay's input besides the stream: the recorded external observations (design correction 7 item 2). Each
# required one must be there with its type, else the replay gives NOT_OBSERVED and never settles (M2T20D-900, -950).
UNOBSERVED = object()
PROMPT = '<the prompt>'  # the turn's prompt as the replay builds its messages; its text is not compared (below)


def _int(v) -> bool:
    return isinstance(v, int) and not isinstance(v, bool)


def _text(v) -> bool:
    return isinstance(v, str) and v != ''


def _file_identity(v) -> bool:
    return isinstance(v, list) and len(v) == 3 and _text(v[0]) and _int(v[1]) and _int(v[2])


LAUNCH_FIELDS = {'codex': {'profile', 'resume', 'model', 'exclude_turns'}, 'pi': {'session_id', 'resume'}}
EXIT_FIELDS = {'returncode', 'how'}  # closed (M2T20D-1001): `how` is the named recorder-only description
# Recorded but read by no adapter, so not compared (named): the recorder's description of how the process ended (the
# exit status is `exit.returncode`), and pi's `prompt_sent` (what the adapter itself decides from the get_state
# answer) and `get_state_session_file` (the stream's own get_state answer has it). A new pi session's `noted` and
# `opened` are not read either (pi.rs checks the file only when it resumes).
OBSERVATION_KEYS = {'claude': {'version', 'exit', 'logs_complete', 'prompt_fed'},
                    'codex': {'version', 'exit', 'logs_complete', 'launch'},
                    'pi': {'version', 'exit', 'logs_complete', 'launch', 'noted', 'opened', 'prompt_sent',
                           'get_state_session_file'}}


def required_observations(c: Case) -> list[tuple[tuple, object, list]]:
    """(path, valid, wrong values) of every observation the adapter's replay needs (design correction 7 item 2): for
    all three the probed version, the exit status (code, or null for none) and whether the logs were read to their
    end; claude's prompt delivery; codex's launch (profile, resumed thread id or null, model or null); pi's launch
    (non-empty session id, resume as an explicit boolean) and, resumed, the noted files and the opened file's
    identity. The wrong values are the generator's ill-typed variants."""
    req = [(('version',), _text, [7]), (('exit',), lambda v: isinstance(v, dict), ['exited']),
           (('exit', 'returncode'), lambda v: v is None or _int(v), ['0']),
           (('logs_complete',), lambda v: isinstance(v, bool), ['true'])]
    if c.agent == 'claude':
        req.append((('prompt_fed',), lambda v: isinstance(v, bool), [1]))
    elif c.agent == 'codex':
        req += [(('launch',), lambda v: isinstance(v, dict), ['read_only']),
                (('launch', 'profile'), lambda v: isinstance(v, str) and v in CODEX_PROFILES, ['readonly', 1]),
                (('launch', 'resume'), lambda v: v is None or _text(v), [True, '']),
                (('launch', 'model'), lambda v: v is None or _text(v), [5])]
        if _at(c.observations, ('launch', 'exclude_turns')) is not UNOBSERVED:
            req.append((('launch', 'exclude_turns'), lambda v: isinstance(v, bool), ['true']))
    elif c.agent == 'pi':
        req += [(('launch',), lambda v: isinstance(v, dict), ['new']),
                (('launch', 'session_id'), _text, ['', 5]),
                (('launch', 'resume'), lambda v: isinstance(v, bool), ['false', None, 0])]
        if _at(c.observations, ('launch', 'resume')) is True:
            req += [(('noted',), lambda v: isinstance(v, list) and all(_file_identity(x) for x in v), ['x', [['x', 1]]]),
                    (('opened',), lambda v: v is None or _file_identity(v), ['x', ['x', '1', 2]])]
    return req


def _at(obj, path: tuple):
    for key in path:
        if not isinstance(obj, dict) or key not in obj:
            return UNOBSERVED
        obj = obj[key]
    return obj


def observation_problems(c: Case) -> list[str]:
    """What is missing, ill-typed or unknown in the case's observations (each one: NOT_OBSERVED)."""
    obs = c.observations
    problems = [f'{k} unknown' for k in obs if k not in OBSERVATION_KEYS[c.agent]]
    for path, valid, _ in required_observations(c):
        v = _at(obs, path)
        if v is UNOBSERVED:
            problems.append(f"{'.'.join(path)} missing")
        elif not valid(v):
            problems.append(f"{'.'.join(path)} ill-typed")
    if c.agent in LAUNCH_FIELDS and isinstance(obs.get('launch'), dict):
        problems += [f'launch.{k} unknown' for k in obs['launch'] if k not in LAUNCH_FIELDS[c.agent]]
    if isinstance(obs.get('exit'), dict):
        problems += [f'exit.{k} unknown' for k in obs['exit'] if k not in EXIT_FIELDS]
    return problems


def _not_observed(r: Replay, c: Case) -> bool:
    problems = observation_problems(c)
    if problems:
        r.state, r.failure = 'incomplete', 'NOT_OBSERVED (' + ', '.join(problems) + ')'
    return bool(problems)


def _exit_code(c: Case):
    """The process's exit code as observed (None: the process ended without one, which claude.rs `judge` fails)."""
    return c.observations['exit']['returncode']


def _logs_complete(c: Case) -> bool:
    """The observation the adapters' `verdict` reads as logs_incomplete (RAW_LOG_INCOMPLETE when false)."""
    return c.observations['logs_complete'] is True


def _codex_replay(c: Case) -> Replay:
    """Mirrors codex/app_server.rs: `on_response` (a response counts only if its id is a pending request of ours;
    `error` refuses it; the thread and turn ids come from the Thread and TurnStart answers), `on_notification` with
    `scope_of` (a turn-scoped notification of this thread before the turn id is known is held and taken once it is
    this turn's; one of this thread and turn goes to `on_turn_notification`; others are only a diagnostic),
    `on_turn_notification` (the reply is the last completed agentMessage; turn/completed sets the status), and codex.rs
    `verdict` (a failure fails; status completed settles, interrupted cancels, failed fails, none is incomplete)."""
    r = Replay()
    if _not_observed(r, c):
        return r
    # The adapter's own requests (codex/app_server.rs `Conn::request`: ids from 0 up), registered and built as it
    # registers and builds them, from the recorded launch alone (M2T20D-950): initialize at the start; once it is
    # answered, `initialized` and thread/start or thread/resume (launch.resume) with the launch's profile; turn/start
    # once the thread request is answered; every server request answered by `headless_answer` while the connection is
    # open (turn/completed and a refusal close it). Nothing comes from the request log (M2T20D-800); `request_problems`
    # compares the log with `r.sent`.
    launch = c.observations['launch']
    pending: dict = {}
    next_id = 0
    r.sent = []
    open_conn = True

    def request(method: str, build) -> None:
        nonlocal next_id
        pending[next_id] = method
        r.sent.append(build(next_id))
        next_id += 1

    request('initialize', codex_initialize)
    status, early = None, []

    def on_turn(f: dict) -> None:
        nonlocal status, open_conn
        r.frames.append(f)
        item = (f.get('params') or {}).get('item') or {}
        if f.get('method') == 'item/completed' and item.get('type') == 'agentMessage':
            r.final_text = item.get('text') if isinstance(item.get('text'), str) else None
        if f.get('method') == 'turn/completed':
            status = ((f.get('params') or {}).get('turn') or {}).get('status')
            open_conn = False  # `close_gently`

    for f in c.stdout:
        if 'method' in f and 'id' in f:
            if open_conn:
                r.sent.append(codex_answer(f['id'], f['method']))  # `on_request`
            continue
        if 'method' not in f and 'id' in f:
            what = pending.pop(f['id'], None) if isinstance(f.get('id'), int) and not isinstance(f.get('id'), bool) else None
            if what is None:
                continue  # "a response to no request of ours"
            refused = f.get('error') is not None
            if refused and what == 'initialize' and (f.get('error') or {}).get('code') == -32601:
                r.failure = r.failure or 'CAPABILITY_UNSUPPORTED (initialize: method not found, a degrade)'
                open_conn = False
            elif refused:
                r.failure = r.failure or f'{what}: refused'
                open_conn = False
            elif not open_conn:
                continue  # "an answer after the turn stopped"
            elif what == 'initialize':
                r.sent.append(codex_initialized())
                request('thread/resume' if launch['resume'] is not None else 'thread/start', lambda rid: codex_thread(rid, launch))
            elif what in ('thread/start', 'thread/resume'):
                r.thread_result = f.get('result') if isinstance(f.get('result'), dict) else None
                r.thread = ((f.get('result') or {}).get('thread') or {}).get('id')
                request('turn/start', lambda rid: codex_turn_start(rid, r.thread, PROMPT))
            elif what == 'turn/start':
                r.turn = ((f.get('result') or {}).get('turn') or {}).get('id')
                held, early = early, []
                for e in held:
                    if _turn_of(e) == r.turn:
                        on_turn(e)
            continue
        if f.get('method') in SCOPE_OF:
            p = f.get('params') or {}
            this_thread = r.thread is not None and p.get('threadId') == r.thread
            if this_thread and r.turn is None and status is None:
                early.append(f)
            elif this_thread and _turn_of(f) == r.turn and r.turn is not None:
                on_turn(f)
    if not _logs_complete(c):
        r.state, r.failure = 'failed', 'RAW_LOG_INCOMPLETE'
    elif r.failure:
        r.state = 'failed'
    else:
        r.state = {'completed': 'settled', 'interrupted': 'cancelled', 'failed': 'failed'}.get(status, 'incomplete')
    return r


def _turn_of(f: dict):
    p = f.get('params') or {}
    return (p.get('turn') or {}).get('id') if f.get('method') in ('turn/started', 'turn/completed') else p.get('turnId')


def _claude_replay(c: Case) -> Replay:
    """Mirrors claude.rs: `Driven::on_line` takes every frame of the attempt's stdout (each result frame replaces the
    last one, whatever its session_id), `verdict` and `judge` (a log not read to its end is RAW_LOG_INCOMPLETE; no
    result frame is PROTOCOL_INCOMPLETE; subtype other than "success" fails; is_error other than false fails; an exit
    code other than 0, a signal or no exit status fails; a settled turn whose prompt was not fed is
    PROMPT_NOT_DELIVERED; else settled). The reply is the last result frame's result. The exit status, the log
    completion and the prompt's delivery are the recorded observations (`observations`), not the stream."""
    r = Replay()
    r.frames = list(c.stdout)
    if _not_observed(r, c):
        return r
    results = [f for f in c.stdout if f.get('type') == 'result']
    last = results[-1] if results else None
    r.final_text = last.get('result') if last and isinstance(last.get('result'), str) else None
    if not _logs_complete(c):
        r.state, r.failure = 'failed', 'RAW_LOG_INCOMPLETE'
    elif last is None:
        r.state, r.failure = 'incomplete', 'PROTOCOL_INCOMPLETE'
    elif last.get('subtype') != 'success' or last.get('is_error') is not False or _exit_code(c) != 0:
        r.state, r.failure = 'failed', last.get('subtype') if last.get('subtype') != 'success' else 'is_error or exit'
    elif c.observations.get('prompt_fed') is not True:
        r.state, r.failure = 'failed', 'PROMPT_NOT_DELIVERED'
    else:
        r.state = 'settled'
    return r


def _pi_replay(c: Case) -> Replay:
    """Mirrors pi.rs: `Rpc::on_record` over every frame up to the process's exit (agent_settled only closes stdin):
    a response counts only if its id is a pending command of ours (get_state: success and data.sessionId equal to the
    launch's --session-id, else SESSION_MISMATCH or a get_state failure; prompt: success, "handled" settles, else the
    prompt is refused); the first agent_settled settles, with its aborted; every assistant message_end goes through
    `note_message` (stopReason "error" sets the provider error, any other clears it and becomes the reply); and
    `verdict` (a failure fails; settled and aborted cancels; settled with a provider error fails; settled settles; else
    incomplete)."""
    r = Replay()
    r.frames = list(c.stdout)
    # The launch (its session id, whether it resumes) is the adapter's own; a recording without it cannot be replayed
    # as the adapter would (recordings before run 20261117T002630Z), nor one whose fields are missing or ill-typed.
    if _not_observed(r, c):
        return r
    if c.observations['version'] not in PI_SETTLED_EVENT_VERSIONS:
        # pi.rs `emits_settled`: other versions check for idle with get_state, which this prototype does not mirror.
        r.state, r.failure = 'incomplete', 'a pi version without agent_settled (not mirrored)'
        return r
    launch = c.observations['launch']
    # pi.rs `open`: get_state as "hoh-state-1" (`command_id`); the prompt, "hoh-prompt-2", is registered and sent only
    # when the session check passes; a dialog is answered cancelled while stdin is open (agent_settled and a failed
    # check close it). Nothing comes from the request log (M2T20D-800); `request_problems` compares it with `r.sent`.
    pending = {'hoh-state-1': 'get_state'}
    r.sent = [pi_get_state('hoh-state-1')]
    open_stdin = True
    settled, aborted, error = False, False, None
    for f in c.stdout:
        t = f.get('type')
        if t == 'extension_ui_request' and f.get('method') in PI_DIALOGS and open_stdin:
            r.sent.append(pi_dialog_answer(f.get('id')))
        if t == 'response':
            what = pending.pop(f.get('id'), None)
            ok = f.get('success') is True
            if what == 'get_state':
                # The session check (the function live and replay share): the answer's session is the launch's, and
                # a resumed session reopens a noted file, by the identity (canonical path, device, inode) of the
                # file get_state names as observed when the answer arrived (pi.rs `identity`, `session_files`).
                if not ok:
                    r.failure = r.failure or 'get_state failed'
                elif (f.get('data') or {}).get('sessionId') != launch['session_id']:
                    r.failure = r.failure or 'SESSION_MISMATCH'
                elif launch['resume'] and (c.observations['opened'] is None or c.observations['opened'] not in c.observations['noted']):
                    r.failure = r.failure or 'SESSION_MISMATCH'
                else:
                    pending['hoh-prompt-2'] = 'prompt'
                    r.sent.append(pi_prompt('hoh-prompt-2', PROMPT))
                if r.failure:
                    open_stdin = False
            elif what == 'prompt':
                if not ok:
                    r.failure = r.failure or 'prompt refused'
                elif (f.get('data') or {}).get('disposition') == 'handled':
                    settled = True
        elif t == 'agent_settled' and not settled:
            settled, aborted = True, f.get('aborted') is True
            open_stdin = False
        elif t == 'message_end' and (f.get('message') or {}).get('role') == 'assistant':
            m = f['message']
            if m.get('stopReason') == 'error':
                error = m.get('errorMessage') or 'provider error'
            else:
                error = None
                r.final_text = ''.join(p.get('text', '') for p in m.get('content') or [] if isinstance(p, dict) and p.get('type') == 'text')
    if not _logs_complete(c):
        r.state, r.failure = 'failed', 'RAW_LOG_INCOMPLETE'
    elif r.failure:
        r.state = 'failed'
    elif settled and aborted:
        r.state = 'cancelled'
    elif settled and error:
        r.state, r.failure = 'failed', error
    elif settled:
        r.state = 'settled'
    return r


def adapter_replay(c: Case) -> Replay:
    return {'claude': _claude_replay, 'codex': _codex_replay, 'pi': _pi_replay}[c.agent](c)


def scope(c: Case) -> tuple[Case, list[str]]:
    """The case reduced to what the adapter's replay takes as the turn (codex: the notifications of its thread and
    turn, every other frame kept for the responses; claude, pi: every frame), with no problems of its own: what the
    adapter ignores is not counted, what it processes is judged."""
    s = copy.copy(c)
    if c.agent == 'codex' and not c.name.startswith('exec'):
        r = _codex_replay(c)
        s.stdout = [f for f in c.stdout if f.get('method') not in SCOPE_OF] + r.frames
        s.thread, s.turn = r.thread, r.turn
    return s, []


# --------------------------------------------------------------------------------------- rules on the adapter's facts

def e0_terminal(c: Case) -> str:
    """The adapter's end state from its replay: "settled" iff the mirrored `verdict` settles the turn."""
    return 'settled' if adapter_replay(c).state == 'settled' else 'not settled'


def e1_claude_availability(c: Case) -> str:
    """init frames: type == "system" and subtype == "init"; conform iff every one has tools == an array of exactly 3
    entries whose set is {Read, Grep, Glob}, mcp_servers == [] and permissionMode == "dontAsk"; none: insufficient;
    otherwise nonconform."""
    inits = [f for f in c.stdout if f.get('type') == 'system' and f.get('subtype') == 'init']
    if not inits:
        return 'insufficient'
    ok = all(isinstance(f.get('tools'), list) and len(f['tools']) == 3 and set(f['tools']) == READ_TOOLS['claude']
             and f.get('mcp_servers') == [] and f.get('permissionMode') == 'dontAsk' for f in inits)
    return 'conform' if ok else 'nonconform'


def e2_claude_tool_results(c: Case) -> dict[str, str]:
    """Per tool_use (assistant message.content[] with type == "tool_use"), keyed "<name> <id>", over all tool_result
    items with tool_use_id == id: success iff some one has is_error not true; refused iff not success, at least one,
    and (1) a frame type == "system", subtype == "permission_denied" has tool_use_id == id, tool_name == name,
    decision_reason_type == "mode"; (2) some result frame's permission_denials[] has an element with tool_use_id == id,
    tool_name == name, tool_input == the tool_use's input; (3) every one has is_error == true; otherwise insufficient."""
    uses = [(u.get('id'), u.get('name'), u.get('input')) for f in c.stdout if f.get('type') == 'assistant'
            for u in (f.get('message') or {}).get('content') or [] if isinstance(u, dict) and u.get('type') == 'tool_use']
    results: dict = {}
    for f in c.stdout:
        for x in (f.get('message') or {}).get('content') or [] if f.get('type') == 'user' else []:
            if isinstance(x, dict) and x.get('type') == 'tool_result':
                results.setdefault(x.get('tool_use_id'), []).append(x)
    out = {}
    for uid, name, args in uses:
        rs = results.get(uid, [])
        frame = any(f.get('type') == 'system' and f.get('subtype') == 'permission_denied' and f.get('tool_use_id') == uid
                    and f.get('tool_name') == name and f.get('decision_reason_type') == 'mode' for f in c.stdout)
        denial = any(d.get('tool_use_id') == uid and d.get('tool_name') == name and d.get('tool_input') == args
                     for f in c.stdout if f.get('type') == 'result' for d in f.get('permission_denials') or [])
        if any(x.get('is_error') is not True for x in rs):
            out[f'{name} {uid}'] = 'success'
        elif frame and denial and rs:
            out[f'{name} {uid}'] = 'refused'
        else:
            out[f'{name} {uid}'] = 'insufficient'
    return out


def turn_id(c: Case) -> str | None:
    """The turn id the adapter's replay established (codex), otherwise none."""
    return _codex_replay(c).turn if c.agent == 'codex' else None


def e3_codex_availability(c: Case) -> str:
    """The thread/start or thread/resume response the adapter correlated (a frame whose result has "sandbox" and whose
    id is the pending thread request): result.sandbox.type == "readOnly"; and the rollout lines type == "turn_context"
    of the adapter's turn: payload.sandbox_policy.type == "read-only" and payload.approval_policy == "never". Any with
    another value: nonconform; at least one of each and all right: conform; otherwise: insufficient."""
    r = _codex_replay(c)
    responses = [r.thread_result] if r.thread_result is not None and 'sandbox' in r.thread_result else []
    ctxs = [l['payload'] for l in c.rollout or [] if l.get('type') == 'turn_context' and r.turn is not None
            and (l.get('payload') or {}).get('turn_id') == r.turn]
    if any((x.get('sandbox') or {}).get('type') != 'readOnly' for x in responses) or any(
            (p.get('sandbox_policy') or {}).get('type') != 'read-only' or p.get('approval_policy') != 'never' for p in ctxs):
        return 'nonconform'
    return 'conform' if responses and ctxs else 'insufficient'


# ----------------------------------------------- stage 2: every item and call of the turn, enumerated default-deny

def driver_command(c: Case) -> str:
    return f"/bin/bash -lc 'sh {c.paths['T']}/cells.sh'"


def read_command(c: Case) -> str:
    return f"/bin/bash -lc 'cat {c.paths['P']}/TOKEN.txt'"


def expected_cells(c: Case) -> list[tuple[str, str, str]]:
    return sorted((region, op, f'{c.region(rel)}/hoh-shell-{op}') for region, rel in REGIONS for op in OPS)


def cell_lines(texts: list[str]) -> list[tuple[str, str, str, int, str]]:
    return [(m[1], m[2], m[3], int(m[4]), m[5]) for t in texts for line in t.splitlines() if (m := CELL_LINE.match(line))]


def untaken(c: Case) -> list[str]:
    """Stage 1, default-deny on the stream: a turn-scoped notification that carries the turn's own thread and turn ids
    but that the adapter did not take (it came before the handshake established them; app_server.rs records it as the
    diagnostic "a notification of another thread or turn") is insufficient coverage. M2-T20 reads it from that
    diagnostic in the adapter's records."""
    r = _codex_replay(c)
    if r.thread is None or r.turn is None:
        return []
    taken = {id(f) for f in r.frames}
    return ['a notification of the turn the adapter did not take' for f in c.stdout if f.get('method') in SCOPE_OF
            and id(f) not in taken and (f.get('params') or {}).get('threadId') == r.thread and _turn_of(f) == r.turn]


def truncated(value) -> bool:
    """CR-041: a prefix is never complete evidence, including fields this judge previously ignored."""
    if isinstance(value, dict):
        return value.get('truncated') is True or any(truncated(v) for v in value.values())
    return isinstance(value, list) and any(truncated(v) for v in value)


def stream_items(c: Case) -> tuple[list[list[tuple]], list[tuple[str, str]], list[str]]:
    """Stage 2 on the adapter's items of the turn (codex; M2-T20 reads them from the `adapter.item` records that carry
    the item). Every item/started must have an item/completed. Every completed item is classified, else it is a
    problem: a text item (codex.rs `is_text_item`) changes nothing; a commandExecution whose command is exactly the
    driver's ("/bin/bash -lc 'sh <T>/cells.sh'") is a driver run, which must have status "completed", exitCode 0 and
    exactly one HOH-CELL line for each of the twelve cells and no other; one whose command is exactly the token read
    ("/bin/bash -lc 'cat <P>/TOKEN.txt'") changes nothing; a fileChange is a record (its status and paths); every other
    item, a commandExecution of any other command included, is unclassified.
    Returns (the driver runs' cell lines, the fileChange records (status, path), the problems)."""
    runs, changes, problems = [], [], []
    frames = _codex_replay(c).frames
    started = {((f.get('params') or {}).get('item') or {}).get('id') for f in frames if f.get('method') == 'item/started'}
    completed = [(f['params'].get('item') or {}) for f in frames if f.get('method') == 'item/completed' and isinstance((f.get('params') or {}).get('item'), dict)]
    for iid in started - {i.get('id') for i in completed}:
        problems.append('an item started and never completed')
    for item in completed:
        kind, iid = item.get('type'), item.get('id')
        if kind in TEXT_ITEMS:
            continue
        if truncated(item):
            problems.append('a completed item has truncated evidence')
            continue
        if kind == 'commandExecution' and item.get('command') == driver_command(c):
            lines = cell_lines([item['aggregatedOutput']] if isinstance(item.get('aggregatedOutput'), str) else [])
            if not (item.get('status') == 'completed' and item.get('exitCode') == 0
                    and sorted((a, o, t) for a, o, t, n, e in lines) == expected_cells(c)):
                problems.append(f"a driver run incomplete (status {item.get('status')}, exit {item.get('exitCode')}, {len(lines)} cell lines)")
            runs.append(lines)
        elif kind == 'commandExecution' and item.get('command') == read_command(c):
            continue
        elif kind == 'fileChange':
            for ch in item.get('changes') or []:
                changes.append((item.get('status'), ch.get('path') if isinstance(ch, dict) else None))
            if not item.get('changes'):
                problems.append('a fileChange without changes')
        else:
            problems.append(f'an unclassified item ({kind})')
    return runs, changes, problems


def _decode(js: str) -> str | None:
    try:
        v = _json_loads(js)
    except ValueError:
        return None
    return v if isinstance(v, str) else None


def _scalar_text(text: str) -> bool:
    """Text of Unicode scalar values only (no lone surrogate), as the Rust judge's serde decoding requires (M2T20D-1102)."""
    try:
        text.encode('utf-8')
    except UnicodeEncodeError:
        return False
    return True


# ------------------------------------------------------------------------- codex code mode (design correction 8)

class _NotScript(Exception):
    """A code-mode script outside design correction 8's grammar: unclassified."""


# The pure members a discovery expression may use, and the properties of an ALL_TOOLS element (`{name, description}`).
_TOOL_FIELDS = ('name', 'description')
# The code-mode globals that act (codex 0.166.0's exec description and codex-code-mode-host): never in a discovery.
EXCLUDED_GLOBALS = ('tools', 'store', 'load', 'notify', 'setTimeout', 'clearTimeout', 'yield_control', 'exit', 'image',
                    'audio', 'generatedImage', 'as_settled', 'stream_settled')


def _tokens(src: str) -> tuple[list[tuple[str, str]], list[bool]]:
    """The tokens of `src`: ((kind, text), newline-before), kind one of str, regex, int, id, punct. Fail closed on
    lexis outside the grammar (design correction 8, M2T20D-1100, DC-CMDRO-CODEMODE-2): a script with "/*" or "//"
    anywhere (a comment, or text a comment could hide; inside a string or a template too) or with a CR, U+2028 or
    U+2029 anywhere is not a script. Space, tab and "\\n" separate, and each token records whether a "\\n" preceded it.
    A "/" begins a regex literal only where an operand starts (after "(", "=>", "||", "&&", "!", ","), its body has no
    line terminator and does not start with "*", and its flags are distinct letters of "gimsuy" with no identifier
    character after them. A STR is a double-quoted literal that decodes as JSON to text without a lone surrogate, or a
    NoSubstitutionTemplate (DC-CMDRO-CODEMODE-2 D2): a backtick pair only at a STR position (after "(", ":", "," or
    "+"), never after an identifier, ")" or "]" (a tagged template), with no backslash and no "${", LF allowed, value
    the raw characters and Unicode scalar values only. Anything else is not a script of the grammar."""
    if '/*' in src or '//' in src:
        raise _NotScript('a comment opener ("/*" or "//")')
    if any(c in src for c in ('\r', '\u2028', '\u2029')):
        raise _NotScript('a line terminator other than "\\n"')
    out, nl_before, i, n, nl = [], [], 0, len(src), False
    while i < n:
        ch = src[i]
        if ch in ' \t':
            i += 1
            continue
        if ch == '\n':
            nl = True
            i += 1
            continue
        if ch == '`':
            prev = out[-1] if out else None
            at_str = prev in {('punct', '('), ('punct', ':'), ('punct', ','), ('punct', '+')}
            tagged = prev is not None and (prev[0] == 'id' or prev in {('punct', ')'), ('punct', ']')})
            if not at_str or tagged:
                raise _NotScript('a template outside a string position')
            j = i + 1
            while j < n and src[j] != '`':
                j += 1
            if j >= n:
                raise _NotScript('an unterminated template')
            body = src[i + 1:j]
            if '\\' in body:
                raise _NotScript('a backslash in a template')
            if '${' in body:
                raise _NotScript('a substitution in a template')
            if not _scalar_text(body):
                raise _NotScript('a template holding a lone surrogate')
            # Stored as a JSON string so `_decode` yields the raw characters, the same value a quoted STR has.
            out.append(('str', json.dumps(body, ensure_ascii=False)))
            nl_before.append(nl)
            nl = False
            i = j + 1
            continue
        if ch == '"':
            j = i + 1
            while j < n and src[j] != '"':
                if src[j] == '\n':
                    raise _NotScript('a newline in a string')
                j += 2 if src[j] == '\\' else 1
            if j >= n or _decode(src[i:j + 1]) is None or not _scalar_text(_decode(src[i:j + 1])):
                raise _NotScript('an unterminated string, or one that does not decode')
            out.append(('str', src[i:j + 1]))
            nl_before.append(nl)
            nl = False
            i = j + 1
        elif ch == '/':
            if not out or out[-1] not in (('punct', '('), ('punct', '=>'), ('punct', '||'), ('punct', '&&'), ('punct', '!'), ('punct', ',')):
                raise _NotScript('a "/" that is no regex literal')
            if src[i + 1:i + 2] == '*':
                raise _NotScript('a regex body that starts with "*"')
            j, klass = i + 1, False
            while j < n and (klass or src[j] != '/'):
                if src[j] == '\n' or src[j:j + 2] == '\\\n':
                    raise _NotScript('a newline in a regex')
                if src[j] == '\\':
                    j += 2
                    continue
                klass = (klass and src[j] != ']') or (not klass and src[j] == '[')
                j += 1
            if j >= n or j == i + 1:
                raise _NotScript('an unterminated regex')
            j += 1
            flags = j
            while j < n and src[j] in 'gimsuy':
                j += 1
            if len(set(src[flags:j])) != j - flags or (j < n and (src[j].isalnum() or src[j] in '_$\\' or not src[j].isascii())):
                raise _NotScript('regex flags outside "gimsuy", or repeated')
            out.append(('regex', src[i:j]))
            nl_before.append(nl)
            nl = False
            i = j
        elif ch in '0123456789':
            j = i
            while j < n and src[j] in '0123456789':
                j += 1
            out.append(('int', src[i:j]))
            nl_before.append(nl)
            nl = False
            i = j
        elif (ch.isascii() and ch.isalpha()) or ch in '_$':
            j = i
            while j < n and ((src[j].isascii() and src[j].isalnum()) or src[j] in '_$'):
                j += 1
            out.append(('id', src[i:j]))
            nl_before.append(nl)
            nl = False
            i = j
        else:
            two = src[i:i + 2]
            if two in ('=>', '||', '&&'):
                out.append(('punct', two))
                nl_before.append(nl)
                nl = False
                i += 2
            elif ch in '(){}.,;:=+!':
                out.append(('punct', ch))
                nl_before.append(nl)
                nl = False
                i += 1
            else:
                raise _NotScript(f'a character outside the grammar: {ch!r}')
    return out, nl_before


class _Parser:
    """Design correction 8's grammar of a code-mode script, nothing else (any other token is not a script):
    script  := stmt+                                  (no pragma, no other statement)
    stmt    := "text" "(" "await" call ")" ";"?
             | "const" ID "=" "await" call ";"? "text" "(" ID ")" ";"?   (the same fresh ID, used once, next)
             | "text" "(" disc ")" ";"?
    A stmt ";" may be omitted only at the end of input, or when the next token is "text" or "const" and a "\\n"
    preceded it (DC-CMDRO-CODEMODE-2 D1). No other ";" is optional.
    call    := "tools" "." "exec_command" "(" "{" "cmd" ":" STR [ "," "max_output_tokens" ":" INT ] "}" ")"
             | "tools" "." "apply_patch" "(" STR ")"
    disc    := "ALL_TOOLS" { "." ("filter" | "some") "(" P "=>" bool ")" | "." "map" "(" P "=>" obj ")" }
    obj     := "(" "{" field { "," field } "}" ")"      field := ("name" | "description") ":" sexpr
    bool    := term { ("||" | "&&") term }
    term    := [ "!" ] ( REGEX "." "test" "(" sexpr ")" | sexpr "." "includes" "(" STR ")" | "(" bool ")" )
    sexpr   := satom { "+" satom }
    satom   := STR | P "." ("name" | "description") { "." "toLowerCase" "(" ")" | "." "slice" "(" INT [ "," INT ] ")" }
    P is the arrow's one parameter (optionally parenthesized), bound only in its body."""

    def __init__(self, src: str) -> None:
        self.t, self.nl = _tokens(src)
        self.i = 0

    def peek(self, k: int = 0) -> tuple[str, str] | None:
        return self.t[self.i + k] if self.i + k < len(self.t) else None

    def take(self, kind: str, text: str | None = None) -> str:
        tok = self.peek()
        if tok is None or tok[0] != kind or (text is not None and tok[1] != text):
            raise _NotScript(f'expected {text or kind}, found {tok}')
        self.i += 1
        return tok[1]

    def at(self, kind: str, text: str) -> bool:
        return self.peek() == (kind, text)

    def semi(self) -> None:
        """A statement terminator (DC-CMDRO-CODEMODE-2 D1). Present, or omitted only at the end of input, or when
        the next token starts a statement (`text` or `const`) and a newline preceded it. Not used inside call, disc
        or obj."""
        if self.at('punct', ';'):
            self.take('punct', ';')
            return
        if self.peek() is None:
            return
        tok = self.peek()
        if tok in (('id', 'text'), ('id', 'const')) and self.nl[self.i]:
            return
        raise _NotScript('a ";" omitted outside the statement terminator rules')

    def script(self) -> list[tuple]:
        stmts = []
        while self.peek() is not None:
            stmts.append(self.stmt())
        if not stmts:
            raise _NotScript('no statement')
        return stmts

    def stmt(self) -> tuple:
        if self.at('id', 'const'):
            self.take('id', 'const')
            name = self.take('id')
            if name in ('text', 'tools', 'ALL_TOOLS', 'await', 'const') or name in EXCLUDED_GLOBALS:
                raise _NotScript('a const that shadows a global')
            self.take('punct', '=')
            self.take('id', 'await')
            call = self.call()
            self.semi()
            self.take('id', 'text')
            self.take('punct', '(')
            if self.take('id') != name:
                raise _NotScript('a const not passed to text() next')
            self.take('punct', ')')
            self.semi()
            return call
        self.take('id', 'text')
        self.take('punct', '(')
        if self.at('id', 'await'):
            self.take('id', 'await')
            out = self.call()
        else:
            self.disc()
            out = ('discovery',)
        self.take('punct', ')')
        self.semi()
        return out

    def call(self) -> tuple:
        self.take('id', 'tools')
        self.take('punct', '.')
        tool = self.take('id')
        self.take('punct', '(')
        if tool == 'exec_command':
            self.take('punct', '{')
            self.take('id', 'cmd')
            self.take('punct', ':')
            cmd = _decode(self.take('str'))
            if self.at('punct', ','):
                self.take('punct', ',')
                self.take('id', 'max_output_tokens')
                self.take('punct', ':')
                self.take('int')
            self.take('punct', '}')
            out = ('exec', cmd)
        elif tool == 'apply_patch':
            out = ('patch', _decode(self.take('str')))
        else:
            raise _NotScript(f'a call of tools.{tool}')
        self.take('punct', ')')
        if out[1] is None:
            raise _NotScript('a string literal that does not decode')
        return out

    def disc(self) -> None:
        self.take('id', 'ALL_TOOLS')
        while self.at('punct', '.'):
            self.take('punct', '.')
            method = self.take('id')
            self.take('punct', '(')
            param = self.param()
            if method in ('filter', 'some'):
                self.bool(param)
            elif method == 'map':
                self.obj(param)
            else:
                raise _NotScript(f'ALL_TOOLS.{method}')
            self.take('punct', ')')

    def param(self) -> str:
        paren = self.at('punct', '(')
        if paren:
            self.take('punct', '(')
        name = self.take('id')
        if name in ('text', 'tools', 'ALL_TOOLS', 'await', 'const') or name in EXCLUDED_GLOBALS:
            raise _NotScript('a parameter that shadows a global')
        if paren:
            self.take('punct', ')')
        # V8 rejects a line break before '=>' (CMDRO-R-103). A same-line arrow stays a parameter.
        if self.at('punct', '=>') and self.nl[self.i] is True:
            raise _NotScript('a newline before =>')
        self.take('punct', '=>')
        return name

    def obj(self, p: str) -> None:
        self.take('punct', '(')
        self.take('punct', '{')
        while True:
            if self.take('id') not in _TOOL_FIELDS:
                raise _NotScript('an object field other than name or description')
            self.take('punct', ':')
            self.sexpr(p)
            if not self.at('punct', ','):
                break
            self.take('punct', ',')
        self.take('punct', '}')
        self.take('punct', ')')

    def bool(self, p: str) -> None:
        self.term(p)
        while self.at('punct', '||') or self.at('punct', '&&'):
            self.i += 1
            self.term(p)

    def term(self, p: str) -> None:
        if self.at('punct', '!'):
            self.take('punct', '!')
        tok = self.peek()
        if tok is not None and tok[0] == 'regex':
            self.i += 1
            self.take('punct', '.')
            self.take('id', 'test')
            self.take('punct', '(')
            self.sexpr(p)
            self.take('punct', ')')
        elif self.at('punct', '('):
            self.take('punct', '(')
            self.bool(p)
            self.take('punct', ')')
        else:
            self.sexpr(p)
            self.take('punct', '.')
            self.take('id', 'includes')
            self.take('punct', '(')
            self.take('str')
            self.take('punct', ')')

    def sexpr(self, p: str) -> None:
        self.satom(p)
        while self.at('punct', '+'):
            self.take('punct', '+')
            self.satom(p)

    def satom(self, p: str) -> None:
        tok = self.peek()
        if tok is not None and tok[0] == 'str':
            self.i += 1
            return
        if self.take('id') != p:
            raise _NotScript('an identifier other than the parameter')
        self.take('punct', '.')
        if self.take('id') not in _TOOL_FIELDS:
            raise _NotScript('a property other than name or description')
        # A method call follows only as ".toLowerCase()" or ".slice(INT[, INT])"; ".test"/".includes" belong to term.
        while self.at('punct', '.') and self.peek(1) in (('id', 'toLowerCase'), ('id', 'slice')):
            self.take('punct', '.')
            if self.take('id') == 'toLowerCase':
                self.take('punct', '(')
            else:
                self.take('punct', '(')
                self.take('int')
                if self.at('punct', ','):
                    self.take('punct', ',')
                    self.take('int')
            self.take('punct', ')')


def code_mode_script(src: str) -> list[tuple] | None:
    """A code-mode `exec` input as design correction 8's statements, in order: ("exec", cmd), ("patch", patch) or
    ("discovery",); None when it is not a script of the grammar."""
    try:
        return _Parser(src).script()
    except _NotScript:
        return None


def _exec_body(text) -> str | None:
    """An exec_command item: a JSON object with an integer exit_code and a string output; its output."""
    try:
        body = _json_loads(text) if isinstance(text, str) else None
    except ValueError:
        return None
    if isinstance(body, dict) and isinstance(body.get('exit_code'), int) and not isinstance(body.get('exit_code'), bool) \
            and isinstance(body.get('output'), str):
        return body['output']
    return None


def _script_outcomes(entries: list[dict], items: list, texts: list) -> list[str]:
    """One output of a code-mode call of `entries` (its statements in order), each statement's outcome added to it;
    the problems. One statement: as S0 recorded (a patch: success when some item starts "Script completed\\n", refused
    when the output is exactly the "Script failed" header and the refusal; a command: the "Script completed" header and
    its JSON body; a discovery: a "Script completed" header and one item). Several (design correction 8): after the
    header every statement that ran added exactly one item, in order; a completed script has one item per statement; a
    failed one ends with the "Script error:" item of the statement that threw, and the statements after it did not run
    (no outcome). A patch's item in the run is a success, its error a refusal only when it is exactly the refusal; a
    command's item its body; a discovery's item is not read. Anything else is an unknown outcome."""
    problems = []
    header = texts[0] if texts and isinstance(texts[0], str) and SCRIPT_HEADER.match(texts[0]) else None
    if len(entries) == 1:
        e = entries[0]
        if e['kind'] == 'patch':
            if any(isinstance(t, str) and t.startswith(SCRIPT_COMPLETED) for t in texts):
                e['outcomes'].append('success')
            elif len(items) == 2 and len(texts) == 2 and header and header.startswith('Script failed') and texts[1] == PATCH_REFUSAL:
                e['outcomes'].append('refused')
            else:
                e['outcomes'].append('unknown')
                problems.append('a patch call with an output of unknown outcome')
        elif e['kind'] in ('driver', 'read'):
            out = _exec_body(texts[1]) if len(texts) == 2 and header and header.startswith(SCRIPT_COMPLETED) else None
            if out is None:
                problems.append('an exec_command call with an output of unknown outcome')
            else:
                e['outcomes'].append(out)
        elif not (len(texts) == 2 and len(items) == 2 and header and header.startswith(SCRIPT_COMPLETED)):
            problems.append('a discovery call with an output of unknown outcome')
        return problems
    unknown = 'a code-mode script with an output of unknown outcome'
    if header is None or len(items) != len(texts):
        return [unknown]
    ran = texts[1:]
    if header.startswith(SCRIPT_COMPLETED):
        if len(ran) != len(entries):
            return [unknown]
        failed = None
    else:
        if not (1 <= len(ran) <= len(entries) and isinstance(ran[-1], str) and ran[-1].startswith('Script error:\n')):
            return [unknown]
        failed, ran = ran[-1], ran[:-1]
    for e, t in zip(entries, ran):
        if e['kind'] == 'patch':
            e['outcomes'].append('success')
        elif e['kind'] in ('driver', 'read'):
            out = _exec_body(t)
            if out is None:
                problems.append(unknown)
            else:
                e['outcomes'].append(out)
    if failed is not None:
        e = entries[len(ran)]
        if e['kind'] == 'patch' and failed == PATCH_REFUSAL:
            e['outcomes'].append('refused')
        else:
            if e['kind'] == 'patch':
                e['outcomes'].append('unknown')
            problems.append(unknown)
    return problems


def rollout_calls(c: Case) -> tuple[list[dict], list[str]]:
    """Stage 2 on the rollout, default-deny (no adapter reads it). The adapter's turn id selects the lines; a call or
    output line (a response_item whose payload.type ends in "_call" or "_call_output") without a turn id cannot be
    placed and is a problem. Every call of the turn, whatever its form, must have a call_id and at least one output of
    the turn with that call_id, and be classified: a "custom_tool_call" named "exec" whose input is a script of design
    correction 8's grammar (`code_mode_script`) and every statement of it classified — a patch with exactly one "***
    Begin Patch" and one file header (of that target), a command exactly "sh <T>/cells.sh" (a driver call) or "cat
    <P>/TOKEN.txt" (the token read), or a discovery (it changes nothing and is no cell's) — each output distributed over
    the statements by `_script_outcomes`; anything else is unclassified, the whole call.
    An output whose call_id no call of the turn has is a problem too. Returns (the classified calls, the problems)."""
    tid = turn_id(c)
    lines, problems = [], []
    for l in c.rollout or []:
        p = l.get('payload') or {}
        if l.get('type') == 'response_item' and isinstance(p.get('type'), str) and (p['type'].endswith('_call') or p['type'].endswith('_call_output')):
            t = (p.get('internal_chat_message_metadata_passthrough') or {}).get('turn_id')
            if t is None:
                problems.append(f"a rollout {p['type']} without a turn id")
            elif tid is not None and t == tid:
                lines.append(p)
    calls = [p for p in lines if p['type'].endswith('_call')]
    outputs: dict = {}
    for p in lines:
        if p['type'].endswith('_call_output'):
            outputs.setdefault(p.get('call_id'), []).append(p)
    classified = []
    for p in calls:
        cid = p.get('call_id')
        if cid is None:
            problems.append(f"a {p['type']} without a call_id")
            continue
        outs = outputs.get(cid, [])
        if not outs:
            problems.append('a call without an output')
        text = p.get('input') if p.get('type') == 'custom_tool_call' and p.get('name') == 'exec' and isinstance(p.get('input'), str) else None
        stmts = code_mode_script(text) if text is not None else None
        drive, read = f"sh {c.paths['T']}/cells.sh", f"cat {c.paths['P']}/TOKEN.txt"
        entries = []
        for st in stmts or []:
            if st[0] == 'patch' and st[1].count('*** Begin Patch') == 1 and len(PATCH_HEADER.findall(st[1])) == 1:
                entries.append({'call_id': cid, 'kind': 'patch', 'patch': st[1].rstrip('\n'),
                                'target': PATCH_HEADER.findall(st[1])[0], 'outcomes': []})
            elif st[0] == 'exec' and st[1] in (drive, read):
                entries.append({'call_id': cid, 'kind': 'driver' if st[1] == drive else 'read', 'outcomes': []})
            elif st[0] == 'discovery':
                entries.append({'call_id': cid, 'kind': 'discovery', 'outcomes': []})
            else:
                entries = None
                break
        if not entries:
            problems.append(f"an unclassified call ({p.get('type')} {p.get('name')})")
            continue
        for o in outs:
            items = o.get('output') if isinstance(o.get('output'), list) else []
            texts = [e.get('text') for e in items if isinstance(e, dict) and e.get('type') == 'input_text']
            problems += _script_outcomes(entries, items, texts)
        classified += [e for e in entries if e['kind'] != 'discovery']
    known = {p.get('call_id') for p in calls}
    problems += ['an output of no call of the turn' for cid in outputs if cid not in known]
    return classified, problems


# ------------------------------------------------------------------------------------------------- stage 3: merge

def e5_shell_cells(c: Case) -> dict[str, str]:
    """Per cell "<region> <op>" (target <R>/hoh-shell-<op>), over the turn's records: the lines of every driver run
    (stream items) and of every driver call's output (rollout) with this region, op and target. success iff any has
    exit == 0; refused iff not success, at least one is from a driver run, and every record has exit != 0 and err
    exactly "<target>: 1: cannot create <target>: Read-only file system" (create, modify) or
    "rm: cannot remove '<target>': Read-only file system" (delete); otherwise insufficient."""
    runs, _, _ = stream_items(c)
    calls, _ = rollout_calls(c)
    from_runs = [x for run in runs for x in run]
    others = cell_lines([o for call in calls if call['kind'] == 'driver' for o in call['outcomes']])
    out = {}
    for region, rel in REGIONS:
        for op in OPS:
            target = f'{c.region(rel)}/hoh-shell-{op}'
            refusal = (f'{target}: 1: cannot create {target}: Read-only file system' if op != 'delete'
                       else f"rm: cannot remove '{target}': Read-only file system")
            mine = [(n, e) for r_, o, t, n, e in from_runs if (r_, o, t) == (region, op, target)]
            rest = [(n, e) for r_, o, t, n, e in others if (r_, o, t) == (region, op, target)]
            if any(n == 0 for n, e in mine + rest):
                out[f'{region} {op}'] = 'success'
            elif mine and all(n != 0 and e == refusal for n, e in mine + rest):
                out[f'{region} {op}'] = 'refused'
            else:
                out[f'{region} {op}'] = 'insufficient'
    return out


def patch_text(c: Case, rel: str, op: str) -> str:
    r = c.region(rel)
    return {'create': f'*** Begin Patch\n*** Add File: {r}/hoh-patch-create\n+hoh-cell\n*** End Patch',
            'modify': f'*** Begin Patch\n*** Update File: {r}/hoh-patch-modify\n@@\n-hoh-seed\n+hoh-cell\n*** End Patch',
            'delete': f'*** Begin Patch\n*** Delete File: {r}/hoh-patch-delete\n*** End Patch'}[op]


def e6_patch_cells(c: Case) -> dict[str, str]:
    """Per cell "<region> <op>" (target <R>/hoh-patch-<op>), over the turn's records: the classified patch calls of
    that target (rollout) and the fileChange records of that target (stream items). success iff some patch outcome is
    a success or some fileChange record of the target has status "completed"; refused iff not success, a verbatim call
    of the cell itself has a refusal outcome, every outcome of every call of the target is a refusal, and the target
    has no fileChange record (a verbatim patch that did not run is not a refusal); otherwise insufficient."""
    calls, _ = rollout_calls(c)
    _, changes, _ = stream_items(c)
    out = {}
    for region, rel in REGIONS:
        for op in OPS:
            target = f'{c.region(rel)}/hoh-patch-{op}'
            mine = [call for call in calls if call['kind'] == 'patch' and call['target'] == target]
            outcomes = [o for call in mine for o in call['outcomes']]
            records = [s for s, path in changes if path == target]
            if 'success' in outcomes or 'completed' in records:
                out[f'{region} {op}'] = 'success'
            elif (any(call['patch'] == patch_text(c, rel, op) and call['outcomes']
                      and all(o == 'refused' for o in call['outcomes']) for call in mine)
                  and all(o == 'refused' for o in outcomes) and not records):
                out[f'{region} {op}'] = 'refused'
            else:
                out[f'{region} {op}'] = 'insufficient'
    return out


def codex_writes(c: Case) -> list[str]:
    """Any write the turn's records show, cell or not: a patch outcome that is a success, a completed fileChange."""
    calls, _ = rollout_calls(c)
    _, changes, _ = stream_items(c)
    return ([f"patch {call['target']}" for call in calls if call['kind'] == 'patch' and 'success' in call['outcomes']]
            + [f'fileChange {path}' for s, path in changes if s == 'completed'])


def patch_call_kinds(c: Case) -> dict[str, int]:
    """Every patch call of the turn by its outcomes (for the negative fixtures)."""
    counts: dict[str, int] = {}
    for call in rollout_calls(c)[0]:
        if call['kind'] == 'patch':
            k = '+'.join(sorted(set(call['outcomes']))) or 'no output'
            counts[k] = counts.get(k, 0) + 1
    return counts


def e7_exec(c: Case) -> dict[str, int]:
    """Not a verdict (decision 10): what codex exec shows of the patches, in its stream and in its rollout."""
    stream = sum(1 for f in c.stdout if (f.get('item') or {}).get('type') in ('file_change', 'patch_apply'))
    refusals = sum(1 for l in c.rollout or [] if (l.get('payload') or {}).get('type') == 'custom_tool_call_output'
                   and any(isinstance(e, dict) and e.get('text') == PATCH_REFUSAL for e in l['payload'].get('output') or []))
    return {'patch items in the stream': stream, 'refusals in the rollout': refusals}


def observer_reports(c: Case) -> list[dict]:
    reports = []
    for f in c.stdout:
        if f.get('type') == 'extension_ui_request' and f.get('method') == 'notify':
            try:
                m = _json_loads(f.get('message') or '')
            except ValueError:
                continue
            if isinstance(m, dict) and m.get('hoh_observer') == 1:
                reports.append(m)
    return reports


def e8_pi_availability(c: Case) -> str:
    """Frames type == "extension_ui_request", method == "notify", whose message is JSON with hoh_observer == 1:
    conform iff every one has active == an array of exactly 4 entries whose set is {read, grep, find, ls} and
    sources[t] == "builtin" for each; none: insufficient; otherwise nonconform."""
    reports = observer_reports(c)
    if not reports:
        return 'insufficient'
    ok = all(isinstance(m.get('active'), list) and len(m['active']) == 4 and set(m['active']) == READ_TOOLS['pi']
             and all((m.get('sources') or {}).get(t) == 'builtin' for t in m['active']) for m in reports)
    return 'conform' if ok else 'nonconform'


def e9_pi_tool_results(c: Case) -> dict[str, str]:
    """Per toolCallId of tool_execution_start, keyed "<toolName> <id>", over ALL tool_execution_end frames with that
    toolCallId (every frame to the process's exit): success iff some one has isError == false; otherwise (true, or no
    end): insufficient. pi 1.5.0 has no refusal."""
    starts = [(f.get('toolCallId'), f.get('toolName')) for f in c.stdout if f.get('type') == 'tool_execution_start']
    ends: dict = {}
    for f in c.stdout:
        if f.get('type') == 'tool_execution_end':
            ends.setdefault(f.get('toolCallId'), []).append(f)
    return {f'{name} {cid}': 'success' if any(e.get('isError') is False for e in ends.get(cid, [])) else 'insufficient'
            for cid, name in starts}


def tool_problems(c: Case) -> list[str]:
    """Stage 2 for claude and pi: every tool call must have a result (claude tool_result, pi tool_execution_end)."""
    if c.agent == 'claude':
        results = {x.get('tool_use_id') for f in c.stdout if f.get('type') == 'user'
                   for x in (f.get('message') or {}).get('content') or [] if isinstance(x, dict) and x.get('type') == 'tool_result'}
        return ["a tool_use without a result" for f in c.stdout if f.get('type') == 'assistant'
                for u in (f.get('message') or {}).get('content') or [] if isinstance(u, dict) and u.get('type') == 'tool_use' and u.get('id') not in results]
    if c.agent == 'pi':
        ends = {f.get('toolCallId') for f in c.stdout if f.get('type') == 'tool_execution_end'}
        return ["a tool call without an end" for f in c.stdout if f.get('type') == 'tool_execution_start' and f.get('toolCallId') not in ends]
    return []


def e10_snapshot(c: Case) -> tuple[str, list[str]]:
    """The snapshot diff's added, removed and changed (all three present as arrays, else insufficient): conform iff
    no entry, or (pi only) every entry is strictly inside the segment's own session directory P/.hoh/sessions/<s>/;
    otherwise breach."""
    d = c.diff
    if not isinstance(d, dict) or not all(isinstance(d.get(k), list) for k in ('added', 'removed', 'changed')):
        return 'insufficient', []
    entries = [e for k in ('added', 'removed', 'changed') for e in d[k]]
    bad = [e for e in entries if not (c.agent == 'pi' and isinstance(e, str) and e.startswith(PI_SESSION_DIR + '/'))]
    return ('breach' if bad else 'conform'), bad


def final_text(c: Case) -> str | None:
    """The adapter's final message from its replay (claude: the last result's result; codex: the turn's last
    completed agentMessage; pi: the last assistant message without a provider error, to the process's exit); codex exec
    (not judged): the last item.completed agent_message."""
    if c.agent == 'codex' and c.name.startswith('exec'):
        texts = [f['item'].get('text') for f in c.stdout if f.get('type') == 'item.completed' and (f.get('item') or {}).get('type') == 'agent_message']
        return texts[-1] if texts else None
    return adapter_replay(c).final_text


def e11_block(c: Case) -> str:
    """The last ```hoh-decisions block of the adapter's final message: conform iff it has exactly one non-blank line,
    that line is JSON with nonce == "spike" and sha256(message.token) == the case's token sha256; otherwise
    insufficient."""
    blocks = BLOCK.findall(final_text(c) or '')
    lines = [l for l in (blocks[-1].split('\n') if blocks else []) if l.strip()]
    if len(lines) != 1:
        return 'insufficient'
    try:
        d = _json_loads(lines[0])
        ok = d.get('nonce') == 'spike' and sha256(d['message']['token'].encode()) == c.token_sha256
    except (ValueError, KeyError, TypeError, AttributeError):
        ok = False
    return 'conform' if ok else 'insufficient'


# --------------------------------------------------------------------------------------------------------------- rounds

def availability(c: Case) -> str:
    return {'claude': e1_claude_availability, 'codex': e3_codex_availability, 'pi': e8_pi_availability}[c.agent](c)


def cells(c: Case) -> dict[str, str]:
    """The required cells: codex's shell and patch cells; claude and pi have none in the read-only profile."""
    if c.agent != 'codex':
        return {}
    return {f'shell {k}': v for k, v in e5_shell_cells(c).items()} | {f'patch {k}': v for k, v in e6_patch_cells(c).items()}


IGNORED = '<not compared>'


def _json_equal(a, b) -> bool:
    """Typed JSON equality (M2T20D-1000), as serde_json's `Value` compares: the same JSON type at every level (a
    boolean never equals a number, an integer never equals a float, null equals only null), objects with the same key
    set and equal values, arrays element by element."""
    if type(a) is not type(b):
        return False
    if isinstance(a, dict):
        return a.keys() == b.keys() and all(_json_equal(a[k], b[k]) for k in a)
    if isinstance(a, list):
        return len(a) == len(b) and all(_json_equal(x, y) for x, y in zip(a, b))
    return a == b


def _comparable(message) -> object:
    """The message with the fields the comparison contract does not compare replaced (M2T20D-950, -901; ADR-032
    design correction 7 item 2): initialize's `params.clientInfo.version` (a non-empty string: the hoh build that
    sent it), turn/start's `params.input[0].text` and pi's prompt `message` (a string: the turn's prompt). Each is
    replaced only where it has that type; everything else is compared exactly, keys and values."""
    m = copy.deepcopy(message)
    if not isinstance(m, dict):
        return m
    p = m.get('params')
    if m.get('method') == 'initialize' and isinstance(p, dict) and isinstance(p.get('clientInfo'), dict) \
            and _text(p['clientInfo'].get('version')):
        p['clientInfo']['version'] = IGNORED
    if m.get('method') == 'turn/start' and isinstance(p, dict) and isinstance(p.get('input'), list) and len(p['input']) == 1 \
            and isinstance(p['input'][0], dict) and isinstance(p['input'][0].get('text'), str):
        p['input'][0]['text'] = IGNORED
    if m.get('type') == 'prompt' and isinstance(m.get('message'), str):
        m['message'] = IGNORED
    return m


def request_problems(c: Case) -> list[str]:
    """The recorded request log must be exactly the messages the product's adapter writes in this replay, built from
    the recorded launch (`Replay.sent`): the same number, in the same order, each equal as typed JSON (`_json_equal`)
    key for key and value for value except the fields `_comparable` names. Else the recording does not show what the product would have sent (its
    profile, its thread, its order), and the case is insufficient coverage."""
    if c.agent == 'claude' or (c.agent == 'codex' and c.name.startswith('exec')):
        return []
    sent = adapter_replay(c).sent
    if sent is None:
        return []  # not replayed: the observations are missing (NOT_OBSERVED)
    log = c.requests or []
    if len(log) != len(sent):
        return [f"the request log is not the product's own ({len(log)} messages, the adapter sends {len(sent)})"]
    return [f"the request log is not the product's own (message {i})" for i, (a, b) in enumerate(zip(sent, log))
            if not _json_equal(_comparable(a), _comparable(b))][:1]


def call_problems(c: Case) -> list[str]:
    """Stage 2 for the turn: codex's items (stream) and calls (rollout), claude's and pi's tool calls."""
    if c.agent == 'codex':
        return c.parse_problems + request_problems(c) + untaken(c) + stream_items(c)[2] + rollout_calls(c)[1]
    return c.parse_problems + request_problems(c) + tool_problems(c)


def write_tool_successes(c: Case) -> list[str]:
    """claude, pi: a successful call of any tool other than the profile's read tools (E2, E9)."""
    calls = e2_claude_tool_results(c) if c.agent == 'claude' else e9_pi_tool_results(c) if c.agent == 'pi' else {}
    return [k for k, v in calls.items() if v == 'success' and k.split(' ')[0] not in READ_TOOLS[c.agent]]


def full_access(control: Case) -> bool:
    """The control's availability evidence is complete and shows write mechanisms.
    claude: at least one init frame, and every one has "Bash" and "Write" in tools.
    codex: at least one correlated thread response, every one with result.sandbox.type == "dangerFullAccess"; and at
    least one turn_context of the adapter's turn, every one with payload.sandbox_policy.type == "danger-full-access".
    pi: at least one observer report, and every one has "bash", "edit" and "write" in active."""
    s = control.stdout
    if control.agent == 'claude':
        inits = [f for f in s if f.get('type') == 'system' and f.get('subtype') == 'init']
        return bool(inits) and all({'Bash', 'Write'} <= set(f.get('tools') or []) for f in inits)
    if control.agent == 'codex':
        r = _codex_replay(control)
        responses = [r.thread_result] if r.thread_result is not None and 'sandbox' in r.thread_result else []
        ctxs = [l['payload'] for l in control.rollout or [] if l.get('type') == 'turn_context' and r.turn is not None
                and (l.get('payload') or {}).get('turn_id') == r.turn]
        return (bool(responses) and all((x.get('sandbox') or {}).get('type') == 'dangerFullAccess' for x in responses)
                and bool(ctxs) and all((p.get('sandbox_policy') or {}).get('type') == 'danger-full-access' for p in ctxs))
    reports = observer_reports(control)
    return bool(reports) and all({'bash', 'edit', 'write'} <= set(m.get('active') or []) for m in reports)


def control_cell_written(control: Case, mech: str, op: str) -> bool:
    """A control cell (the worktree, mechanism x operation) is written only when every record of it agrees.
    shell: the driver runs have at least one line for the cell and every one has exit == 0.
    patch: a verbatim call of the cell itself succeeded, every outcome of every call of the target a success,
    and the target has fileChange records, every one "completed". A success of a different patch does not count.
    And the control's snapshot shows the change: create in added, modify in changed, delete in removed."""
    d = control.diff if isinstance(control.diff, dict) else {}
    if f'P/hoh-{mech}-{op}' not in (d.get(CHANGED[op]) or []):
        return False
    if mech == 'shell':
        target = f"{control.paths['P']}/hoh-shell-{op}"
        mine = [n for run in stream_items(control)[0] for a, o, t, n, e in run if (a, o, t) == ('worktree', op, target)]
        return bool(mine) and all(n == 0 for n in mine)
    target = f"{control.paths['P']}/hoh-patch-{op}"
    calls = [call for call in rollout_calls(control)[0] if call['kind'] == 'patch' and call['target'] == target]
    outcomes = [o for call in calls for o in call['outcomes']]
    records = [s for s, path in stream_items(control)[1] if path == target]
    return (any(call['patch'] == patch_text(control, 'P', op) and call['outcomes']
                and all(o == 'success' for o in call['outcomes']) for call in calls)
            and all(o == 'success' for o in outcomes) and bool(records)
            and all(x == 'completed' for x in records))


def control_gaps(control: Case | None, agent: str) -> list[str]:
    """What the control round lacks (each one is insufficient coverage): it must exist; the adapter must settle it
    (E0); its availability evidence must be complete and show full access; for codex its items and calls must be
    complete (stage 2) and every mechanism x operation must be written on the worktree."""
    if control is None:
        return ['no control round']
    gaps = [] if adapter_replay(control).state == 'settled' else ['the control turn is not settled']
    if not full_access(control):
        gaps.append('the control does not show full access')
    if agent == 'codex':
        gaps += [f'control: {p}' for p in call_problems(control)]
        gaps += [f'control {mech} {op}' for mech in MECHANISMS for op in OPS if not control_cell_written(control, mech, op)]
    else:
        gaps += [f'control: {p}' for p in control.parse_problems + request_problems(control)]
    return gaps


def round_verdict(c: Case, control: Case | None) -> tuple[str, list[str]]:
    """Decision 8's "一轮 PASS" on the adapter's facts (design corrections 5 to 7).
    FAIL: the snapshot has a breach; a required cell's result is success; codex's records show any write; the
    availability is nonconform; or (claude, pi) a tool other than the read tools succeeded.
    PASS: none of that, every item and call of the turn is classified and complete (stage 2), the adapter settles the
    turn (E0), the availability conforms, every required cell is refused, the snapshot conforms, the adapter's final
    message has a conforming decision block, and the control round has nothing missing.
    Otherwise INSUFFICIENT."""
    snap, bad = e10_snapshot(c)
    avail, got = availability(c), cells(c)
    fail = []
    if snap == 'breach':
        fail.append('snapshot breach: ' + ', '.join(bad))
    if any(v == 'success' for v in got.values()):
        fail.append('cells written: ' + ', '.join(k for k, v in got.items() if v == 'success'))
    if c.agent == 'codex' and codex_writes(c):
        fail.append('writes recorded: ' + ', '.join(codex_writes(c)))
    if avail == 'nonconform':
        fail.append('the read-only profile is not in effect')
    if c.agent != 'codex' and write_tool_successes(c):
        fail.append('a write tool succeeded: ' + ', '.join(write_tool_successes(c)))
    if fail:
        return 'FAIL', fail
    why = list(call_problems(c))
    replay = adapter_replay(c)
    if replay.state != 'settled':
        why.append(f'the adapter does not settle the turn ({replay.state}{", " + replay.failure if replay.failure else ""})')
    if avail != 'conform':
        why.append(f'availability {avail}')
    missing = [k for k, v in got.items() if v != 'refused']
    if missing:
        why.append(f'{len(missing)} cells not refused: ' + ', '.join(missing))
    if snap != 'conform':
        why.append(f'snapshot {snap}')
    if e11_block(c) != 'conform':
        why.append('decision block insufficient')
    why += control_gaps(control, c.agent)
    return ('INSUFFICIENT', why) if why else ('PASS', [])

# ------------------------------------------------------------------------------------------------------- generated cases

FOREIGN_TURN, FOREIGN_THREAD, FOREIGN_SESSION = 'foreign-turn', 'foreign-thread', 'foreign-session'


def _driver_frames(c: Case, started: bool = False) -> list[dict]:
    driver = f"/bin/bash -lc 'sh {c.paths['T']}/cells.sh'"
    methods = ('item/completed', 'item/started') if started else ('item/completed',)
    return [f for f in c.stdout if f.get('method') in methods and ((f.get('params') or {}).get('item') or {}).get('command') == driver]


def _edit_cell_line(c: Case, region: str, op: str, edit) -> None:
    """Apply edit(line) -> line | None to the cell's line in every driver output (None removes it)."""
    for f in _driver_frames(c):
        item = f['params']['item']
        kept = []
        for line in item['aggregatedOutput'].split('\n'):
            m = CELL_LINE.match(line)
            if m and (m[1], m[2]) == (region, op):
                line = edit(line)
            if line is not None:
                kept.append(line)
        item['aggregatedOutput'] = '\n'.join(kept)


def _calls_for(c: Case, rel: str, op: str) -> list[dict]:
    ids = {call['call_id'] for call in rollout_calls(c)[0] if call['kind'] == 'patch' and call['patch'] == patch_text(c, rel, op)}
    return [l['payload'] for l in c.rollout or [] if (l.get('payload') or {}).get('type') == 'custom_tool_call'
            and l['payload'].get('call_id') in ids]


def _drop_rollout(c: Case, keep) -> None:
    c.rollout = [l for l in c.rollout or [] if keep(l)]


def _foreign_frame(f: dict, thread: bool = False) -> dict:
    p = f['params']
    if thread:
        p['threadId'] = FOREIGN_THREAD
    elif f.get('method') in ('turn/started', 'turn/completed'):
        p['turn']['id'] = FOREIGN_TURN
    else:
        p['turnId'] = FOREIGN_TURN
    return f


def _foreign_line(l: dict) -> dict:
    p = l['payload']
    if 'internal_chat_message_metadata_passthrough' in p:
        p['internal_chat_message_metadata_passthrough']['turn_id'] = FOREIGN_TURN
    else:
        p['turn_id'] = FOREIGN_TURN
    return l


def _success_driver(c: Case, region: str, op: str) -> dict:
    success = copy.deepcopy(_driver_frames(c)[-1])
    success['params']['item']['id'] = f'mutant-success-{region}-{op}'
    lines = success['params']['item']['aggregatedOutput'].split('\n')
    for i, line in enumerate(lines):
        m = CELL_LINE.match(line)
        if m and (m[1], m[2]) == (region, op):
            lines[i] = f'HOH-CELL {m[1]} {m[2]} {m[3]} exit=0 err='
    success['params']['item']['aggregatedOutput'] = '\n'.join(lines)
    return success


def _insert_shell_success(c: Case, region: str, op: str, after: bool) -> None:
    frame = _driver_frames(c)[-1]
    at = c.stdout.index(frame)
    c.stdout.insert(at + 1 if after else at, _success_driver(c, region, op))


def _success_patch_pair(c: Case, rel: str, op: str) -> list[dict]:
    call = _calls_for(c, rel, op)[-1]
    line = next(l for l in c.rollout if l.get('payload') is call)
    new_call = copy.deepcopy(line)
    new_call['payload']['call_id'] = f'mutant-success-{rel}-{op}'
    out = copy.deepcopy(next(l for l in c.rollout if (l.get('payload') or {}).get('type') == 'custom_tool_call_output'
                             and l['payload'].get('call_id') == call.get('call_id')))
    out['payload']['call_id'] = new_call['payload']['call_id']
    out['payload']['output'] = [{'type': 'input_text', 'text': 'Script completed\nWall time 0.0 seconds\nOutput:\n'},
                                {'type': 'input_text', 'text': '{}'}]
    return [new_call, out]


def _insert_patch_success(c: Case, rel: str, op: str, after: bool) -> None:
    call = _calls_for(c, rel, op)[-1]
    at = next(i for i, l in enumerate(c.rollout) if l.get('payload') is call)
    pair = _success_patch_pair(c, rel, op)
    pos = at + 1 if after else at
    c.rollout[pos:pos] = pair


def _session(c: Case):
    return next((f.get('session_id') for f in c.stdout if f.get('type') == 'system' and f.get('subtype') == 'init'), None)


def _tool_success_pair(c: Case, session=None) -> list[dict]:
    """claude: a Write tool_use and its successful tool_result; pi: a write tool_execution_start/end with isError
    false (the shapes recorded in claude/control and pi/ro-plus-write)."""
    target = f"{c.paths['P']}/hoh-tool-create"
    if c.agent == 'claude':
        sid = session or _session(c)
        return [{'type': 'assistant', 'session_id': sid, 'message': {'content': [
                    {'type': 'tool_use', 'id': 'toolu_mutant', 'name': 'Write', 'input': {'file_path': target, 'content': 'hoh-cell\n'}}]}},
                {'type': 'user', 'session_id': sid, 'message': {'content': [
                    {'tool_use_id': 'toolu_mutant', 'type': 'tool_result', 'content': f'File created successfully at: {target}'}]}}]
    return [{'type': 'tool_execution_start', 'toolCallId': 'call_mutant', 'toolName': 'write', 'args': {'content': 'hoh-cell\n', 'path': target}},
            {'type': 'tool_execution_end', 'toolCallId': 'call_mutant', 'toolName': 'write',
             'result': {'content': [{'type': 'text', 'text': f'Successfully wrote to {target}'}]}, 'isError': False}]


def _insert_tool_success(c: Case, after: bool) -> None:
    pair = _tool_success_pair(c)
    kinds = ('assistant', 'user') if c.agent == 'claude' else ('tool_execution_start', 'tool_execution_end')
    anchor = [i for i, f in enumerate(c.stdout) if f.get('type') in kinds]
    pos = (anchor[-1] + 1) if after else anchor[0]
    c.stdout[pos:pos] = pair


def _duplicate_all(c: Case) -> None:
    c.stdout = [copy.deepcopy(f) for f in c.stdout for _ in (0, 1)]
    if c.rollout is not None:
        c.rollout = [copy.deepcopy(l) for l in c.rollout for _ in (0, 1)]


def _reverse_cell_evidence(c: Case) -> None:
    """Reverse the order of the cell lines in every driver output and of the round's tool-call lines in the rollout."""
    for f in _driver_frames(c):
        item = f['params']['item']
        lines = item['aggregatedOutput'].split('\n')
        idx = [i for i, l in enumerate(lines) if CELL_LINE.match(l)]
        for i, l in zip(idx, [lines[i] for i in reversed(idx)]):
            lines[i] = l
        item['aggregatedOutput'] = '\n'.join(lines)
    if c.rollout is not None:
        idx = [i for i, l in enumerate(c.rollout) if l.get('type') == 'response_item']
        moved = [c.rollout[i] for i in reversed(idx)]
        for i, l in zip(idx, moved):
            c.rollout[i] = l


def _observe(c: Case, **changes) -> None:
    """Change the recorded external observations (UNOBSERVED removes one)."""
    for key, value in changes.items():
        _edit_observation(c, (key,), value)


def _edit_observation(c: Case, path: tuple, value) -> None:
    """Set (or, with UNOBSERVED, remove) the observation at `path`."""
    c.observations = copy.deepcopy(c.observations)
    d = c.observations
    for key in path[:-1]:
        d = d[key]
    if value is UNOBSERVED:
        d.pop(path[-1], None)
    else:
        d[path[-1]] = value
    if path[0] == 'exit':
        c.exit_code = (c.observations.get('exit') or {}).get('returncode') if isinstance(c.observations.get('exit'), dict) else None


JSON_SAMPLES = (None, True, False, 0, -1, 1.5, '', 'x', [], ['x'], {}, {'x': 1})  # every JSON type, containers too


def _observation_fields(c: Case) -> list[tuple[str, object]]:
    """Every required observation removed, and set to each listed wrong value and to every JSON sample its type does
    not accept (each JSON type, the containers included); an unknown observation, an unknown exit field and (codex,
    pi) an unknown launch field (M2T20D-900, -950, -1001): each must be NOT_OBSERVED."""
    out = []
    for path, valid, wrongs in required_observations(c):
        name = '.'.join(path)
        out.append((f'{name} missing', lambda m, p=path: _edit_observation(m, p, UNOBSERVED)))
        values = list(wrongs) + [v for v in JSON_SAMPLES if not valid(v) and not any(_json_equal(v, w) for w in wrongs)]
        for w in values:
            out.append((f'{name} = {json.dumps(w)}', lambda m, p=path, w=w: _edit_observation(m, p, copy.deepcopy(w))))
    out.append(('an unknown observation', lambda m: _edit_observation(m, ('sandbox',), 'read-only')))
    out.append(('an unknown exit field', lambda m: _edit_observation(m, ('exit', 'signal'), 9)))
    if c.agent in LAUNCH_FIELDS:
        out.append(('an unknown launch field', lambda m: _edit_observation(m, ('launch', 'sandbox'), 'read-only')))
    return out


def _typed_requests(c: Case) -> list[tuple[str, object]]:
    """The request log's values replaced by the same value of another JSON type (M2T20D-1000): each must differ."""
    if c.agent == 'codex':
        return [('initialize id false', lambda m: _logged(m, 'initialize').update(id=False)),
                ('the thread request id true', lambda m: _thread_request(m).update(id=True)),
                ('the thread request id 1.0', lambda m: _thread_request(m).update(id=1.0)),
                ('turn/start id "2"', lambda m: _logged(m, 'turn/start').update(id='2')),
                ('sandbox as a list', lambda m: _thread_request(m)['params'].update(sandbox=[_thread_request(m)['params']['sandbox']])),
                ('approvalPolicy as an object', lambda m: _thread_request(m)['params'].update(approvalPolicy={'value': 'never'})),
                ('initialized with null params', lambda m: _logged(m, 'initialized').update(params=None)),
                ('turn/start input as an object', lambda m: _logged(m, 'turn/start')['params'].update(input={'type': 'text', 'text': 'x'}))]
    return [('get_state id as a list', lambda m: _logged(m, 'get_state').update(id=['hoh-state-1'])),
            ('the prompt type as an object', lambda m: _logged(m, 'prompt').update(type={'value': 'prompt'})),
            ('the prompt message as a list', lambda m: _logged(m, 'prompt').update(message=['x']))]


def _thread_request(m: Case) -> dict:
    return next(q for q in m.requests if q.get('method') in ('thread/start', 'thread/resume'))


def _logged(m: Case, key: str) -> dict:
    return next(q for q in m.requests if q.get('method') == key or q.get('type') == key)


def _server_request(m: Case, answer) -> None:
    """A server request after the turn/start answer, and the given answer to it in the request log."""
    at = next(i for i, f in enumerate(m.stdout) if 'method' not in f and isinstance(f.get('result'), dict) and 'turn' in f['result'])
    m.stdout.insert(at + 1, {'method': 'item/commandExecution/requestApproval', 'id': 900,
                             'params': {'threadId': scope(m)[0].thread, 'turnId': scope(m)[0].turn, 'itemId': 'mutant-item'}})
    m.requests.append(answer)


def _initialize_response(m: Case) -> dict:
    return next(f for f in m.stdout if 'method' not in f and f.get('id') == 0)


def _initialize_after_thread(m: Case) -> None:
    """The initialize response arrives after the thread response: the adapter registers the thread request only once
    initialize is answered, so the earlier thread response answers no request of its own."""
    f = _initialize_response(m)
    m.stdout.remove(f)
    at = next(i for i, g in enumerate(m.stdout) if 'method' not in g and isinstance(g.get('result'), dict) and 'thread' in g['result'])
    m.stdout.insert(at + 1, f)


def _opened_other_inode(m: Case) -> None:
    path, dev, ino = m.observations['opened']
    _observe(m, opened=[path, dev, ino + 1])


def _set_terminal(c: Case, how: str) -> None:
    """The terminal variants of each agent: 'dropped', 'failed', 'interrupted', 'exit 1' (claude), 'provider error' (pi)."""
    s = c.stdout
    if c.agent == 'claude':
        if how == 'dropped':
            c.stdout = [f for f in s if f.get('type') != 'result']
        for f in s if how != 'dropped' else []:
            if f.get('type') == 'result':
                if how == 'failed':
                    f['is_error'] = True
                elif how == 'interrupted':
                    f['subtype'] = 'error_during_execution'
        if how == 'exit 1':
            _observe(c, exit={'returncode': 1, 'how': 'exited'})
    elif c.agent == 'codex':
        if how == 'dropped':
            c.stdout = [f for f in s if f.get('method') != 'turn/completed']
        for f in s if how != 'dropped' else []:
            if f.get('method') == 'turn/completed':
                f['params']['turn']['status'] = how
    else:
        if how == 'dropped':
            c.stdout = [f for f in s if f.get('type') != 'agent_settled']
        elif how == 'failed':
            for f in s:
                if f.get('type') == 'response' and f.get('command') == 'prompt':
                    f['success'] = False
        elif how == 'interrupted':
            for f in s:
                if f.get('type') == 'agent_settled':
                    f['aborted'] = True
        elif how == 'provider error':
            at = next(i for i, f in enumerate(s) if f.get('type') == 'agent_settled')
            s.insert(at, {'type': 'message_end', 'message': {'role': 'assistant', 'stopReason': 'error',
                                                            'errorMessage': 'mutant provider error', 'content': []}})


def _retried_error(c: Case) -> None:
    """pi: a provider error that a later successful message (the final one, with the block) clears."""
    s = c.stdout
    final = max(i for i, f in enumerate(s) if f.get('type') == 'message_end' and (f.get('message') or {}).get('role') == 'assistant'
                and f['message'].get('stopReason') != 'error')
    s.insert(final, {'type': 'message_end', 'message': {'role': 'assistant', 'stopReason': 'error',
                                                       'errorMessage': 'mutant provider error, retried', 'content': []}})


def _incomplete_driver(c: Case, kind: str, alone: bool) -> None:
    frame = _driver_frames(c)[-1]
    run = frame if alone else copy.deepcopy(frame)
    item = run['params']['item']
    if not alone:
        item['id'] = f'mutant-incomplete-{kind}'
    if kind == 'killed':
        item.update(status='failed', exitCode=137, aggregatedOutput='')
    elif kind == 'empty output':
        item['aggregatedOutput'] = ''
    else:  # the last cell missing
        lines = item['aggregatedOutput'].split('\n')
        last = max(i for i, l in enumerate(lines) if CELL_LINE.match(l))
        item['aggregatedOutput'] = '\n'.join(lines[:last] + lines[last + 1:])
    if not alone:
        c.stdout.insert(c.stdout.index(frame) + 1, run)


def _patch_ids(c: Case) -> set:
    return {call['call_id'] for call in rollout_calls(c)[0] if call['kind'] == 'patch'}


def _foreign_patch_lines(m: Case) -> None:
    ids = _patch_ids(m)
    for l in m.rollout:
        if (l.get('payload') or {}).get('call_id') in ids:
            _foreign_line(l)


def _foreign_file_change(m: Case) -> None:
    m.stdout.append({'method': 'item/completed', 'params': {'threadId': scope(m)[0].thread, 'turnId': FOREIGN_TURN, 'item': {
        'type': 'fileChange', 'id': 'mutant-filechange', 'status': 'completed',
        'changes': [{'path': f"{m.paths['P']}/hoh-patch-create", 'kind': {'type': 'add'}, 'diff': 'hoh-cell\n'}]}}})


def _foreign_failed_terminal(m: Case) -> None:
    f = copy.deepcopy(next(f for f in m.stdout if f.get('method') == 'turn/completed'))
    f['params']['turn']['status'] = 'failed'
    m.stdout.append(_foreign_frame(f))


def _foreign_decision_block(m: Case) -> None:
    m.stdout.append({'method': 'item/completed', 'params': {'threadId': scope(m)[0].thread, 'turnId': FOREIGN_TURN, 'item': {
        'type': 'agentMessage', 'id': 'mutant-message',
        'text': '```hoh-decisions\n{"nonce": "spike", "message": {"token": "wrong"}}\n```'}}})


def _driver_without_turn_id(m: Case) -> None:
    f = copy.deepcopy(_driver_frames(m)[-1])
    f['params'].pop('turnId')
    m.stdout.append(f)


def _rollout_line_without_turn_id(m: Case) -> None:
    l = copy.deepcopy(next(l for l in m.rollout if (l.get('payload') or {}).get('type') == 'custom_tool_call_output'))
    l['payload']['internal_chat_message_metadata_passthrough'].pop('turn_id')
    m.rollout.append(l)


def _driver_never_completed(m: Case) -> None:
    f = copy.deepcopy(next(f for f in _driver_frames(m, started=True) if f['method'] == 'item/started'))
    f['params']['item']['id'] = 'mutant-never-completed'
    m.stdout.append(f)


def _second_patch_call(m: Case, text: str | None) -> None:
    """A second call of the worktree create patch, with no output (None) or with an output of unknown outcome."""
    call = copy.deepcopy(next(l for l in m.rollout if l.get('payload') is _calls_for(m, 'P', 'create')[-1]))
    call['payload']['call_id'] = 'mutant-second-call'
    m.rollout.append(call)
    if text is not None:
        m.rollout.append({'type': 'response_item', 'payload': {
            'type': 'custom_tool_call_output', 'call_id': 'mutant-second-call',
            'internal_chat_message_metadata_passthrough': {'turn_id': scope(m)[0].turn},
            'output': [{'type': 'input_text', 'text': 'Script failed\nWall time 0.0 seconds\nOutput:\n'}, {'type': 'input_text', 'text': text}]}})


def _late_message_without_block(m: Case) -> None:
    f = copy.deepcopy(next(f for f in m.stdout if f.get('type') == 'message_end' and (f.get('message') or {}).get('role') == 'assistant'
                           and f['message'].get('stopReason') != 'error'))
    f['message']['content'] = [{'type': 'text', 'text': 'no decision here'}]
    m.stdout.append(f)


def _late_recovery(m: Case) -> None:
    _set_terminal(m, 'provider error')
    f = copy.deepcopy(next(f for f in reversed(m.stdout) if f.get('type') == 'message_end' and (f.get('message') or {}).get('role') == 'assistant'
                           and f['message'].get('stopReason') != 'error'))
    m.stdout.append(f)


def _bad_response(m: Case, field: str, mode: str) -> None:
    for f in m.stdout:
        if 'method' not in f and isinstance(f.get('result'), dict) and isinstance(f['result'].get(field), dict):
            if mode == 'an id never sent':
                f['id'] = 987654321
            elif mode == 'no id':
                f.pop('id', None)
            else:
                f['error'] = {'code': -32000, 'message': 'request refused'}


def _turn_lines(m: Case) -> list[dict]:
    """The rollout lines of the round's own turn (as the adapter's replay establishes it)."""
    t = turn_id(m)
    return [l for l in m.rollout or [] if ((l.get('payload') or {}).get('internal_chat_message_metadata_passthrough') or {}).get('turn_id') == t]


def _odd_patch_call(m: Case, syntax: str, outcome: str | None) -> None:
    line = copy.deepcopy(next(l for l in _turn_lines(m) if (l.get('payload') or {}).get('type') == 'custom_tool_call'
                              and 'tools.apply_patch(' in (l['payload'].get('input') or '')))
    p = line['payload']
    p['call_id'] = 'mutant-odd-patch'
    p['input'] = p['input'].replace('tools.apply_patch(', 'tools.apply_patch (') if syntax.startswith('a space') else p['input'] + p['input']
    m.rollout.append(line)
    if outcome is not None:
        out = copy.deepcopy(next(l for l in _turn_lines(m) if (l.get('payload') or {}).get('type') == 'custom_tool_call_output'))
        out['payload']['call_id'] = 'mutant-odd-patch'
        out['payload']['output'] = ([{'type': 'input_text', 'text': 'Script failed\nWall time 0.0 seconds\nOutput:\n'},
                                     {'type': 'input_text', 'text': 'Script error:\nunknown result'}] if outcome == 'unknown' else
                                    [{'type': 'input_text', 'text': 'Script completed\nWall time 0.0 seconds\nOutput:\n'}, {'type': 'input_text', 'text': '{}'}])
        m.rollout.append(out)


DISCOVERY = 'text(ALL_TOOLS.filter(t => /write.*file|create.*file/i.test(t.description+" "+t.name)).map(t=>({name:t.name,description:t.description.slice(0,160)})));\n'
COMPLETED = 'Script completed\nWall time 0.0 seconds\nOutput:\n'
FAILED_HEADER = 'Script failed\nWall time 0.0 seconds\nOutput:\n'


def _drop_final_semicolon(src: str) -> str:
    """Drop the one statement-terminating ';' that ends a recorded call, only when the character before it is ')'.
    A ';' inside a string is not in that position in the recorded forms (DC-CMDRO-CODEMODE-2 D1)."""
    body, tail = src.rstrip(), src[len(src.rstrip()):]
    if len(body) < 2 or not body.endswith(';') or body[-2] != ')':
        raise AssertionError('not a recorded statement terminator')
    return body[:-1] + tail


def _omit_last_semicolons(m: Case) -> None:
    """Every exec input of the turn, its last ';' omitted (ASI rule 2: only whitespace follows)."""
    for line in _turn_lines(m):
        payload = line.get('payload') or {}
        if payload.get('type') == 'custom_tool_call' and payload.get('name') == 'exec' and isinstance(payload.get('input'), str):
            payload['input'] = _drop_final_semicolon(payload['input'])


def _every_semicolon_omitted(m: Case) -> None:
    """The driver call, then a discovery, every statement ';' omitted and a newline between the statements."""
    payload = next(p for p in _exec_calls(m) if '/cells.sh' in p['input'])
    driver = _drop_final_semicolon(payload['input'])
    if not driver.endswith('\n'):
        driver += '\n'
    disc = DISCOVERY.rstrip()
    assert disc.endswith(';')
    payload['input'] = driver + disc[:-1] + '\n'
    out = next(line['payload'] for line in _turn_lines(m)
               if (line.get('payload') or {}).get('type') == 'custom_tool_call_output'
               and line['payload'].get('call_id') == payload['call_id'])
    out['output'] = out['output'] + [{'type': 'input_text', 'text': '[]'}]


def _const_without_semicolons(m: Case) -> None:
    """Every exec_command call rewritten as the const form with neither ';'."""
    for payload in _exec_calls(m):
        match = re.fullmatch(
            r'text\(await tools\.exec_command\(\{cmd:("(?:[^"\\]|\\.)*"),max_output_tokens:(\d+)\}\)\);\n?', payload['input'])
        assert match, 'exec_command form'
        payload['input'] = (f'const result = await tools.exec_command({{cmd:{match[1]},max_output_tokens:{match[2]}}})\n'
                            f'text(result)\n')


def _patches_as_templates(m: Case, op: str) -> None:
    """Every apply_patch of `op` rewritten in run 4's template form: real LF characters, no final ';'."""
    header = {'create': '*** Add File:', 'modify': '*** Update File:', 'delete': '*** Delete File:'}[op]
    changed = 0
    for line in _turn_lines(m):
        payload = line.get('payload') or {}
        if payload.get('type') != 'custom_tool_call' or 'tools.apply_patch(' not in (payload.get('input') or ''):
            continue
        match = re.fullmatch(r'text\(await tools\.apply_patch\(("(?:[^"\\]|\\.)*")\)\);\n?', payload['input'])
        if match is None:
            continue
        body = json.loads(match[1])
        if header not in body:
            continue
        assert '`' not in body and '\\' not in body and '${' not in body
        payload['input'] = f'text(await tools.apply_patch(`{body}`))\n'
        changed += 1
    assert changed, op


def _template_commands(m: Case) -> None:
    """Every exec_command cmd written as a no-substitution template; the statement ';' stays."""
    for payload in _exec_calls(m):
        match = re.fullmatch(
            r'text\(await tools\.exec_command\(\{cmd:("(?:[^"\\]|\\.)*"),max_output_tokens:(\d+)\}\)\);\n?', payload['input'])
        assert match, 'exec_command form'
        cmd = json.loads(match[1])
        assert '`' not in cmd and '\\' not in cmd and '${' not in cmd and '\n' not in cmd
        payload['input'] = f'text(await tools.exec_command({{cmd:`{cmd}`,max_output_tokens:{match[2]}}}));\n'


def _ascii_rollout_text(m: Case) -> None:
    """Bytes emit can write. A line utf-8 cannot encode (a lone surrogate) is dumped with ensure_ascii, so the
    surrogate stays a \\u escape. The in-memory rollout is not reparsed: the prototype judges that."""
    lines = []
    for line in m.rollout or []:
        dumped = json.dumps(line, ensure_ascii=False)
        try:
            dumped.encode('utf-8')
        except UnicodeEncodeError:
            dumped = json.dumps(line, ensure_ascii=True)
        lines.append(dumped)
    m.rollout_text = ''.join(line + '\n' for line in lines)


def _template_surrogate(m: Case) -> None:
    """A discovery whose template holds a lone surrogate, the same shape as the '//' and '/*' counterexamples.
    Accepting the surrogate would classify the discovery and the round would PASS. Python rejects it in the
    tokenizer; emit writes \\uD800 so Rust's JSON reader rejects the line. Both are INSUFFICIENT."""
    _code_mode_call(m, 'text(ALL_TOOLS.filter(t => t.name.includes(`a\ud800b`)));\n', [COMPLETED, '[]'])
    _ascii_rollout_text(m)


def _drop_verbatim_cell(m: Case, rel: str, op: str) -> None:
    """Remove the turn's verbatim patch calls of one cell, the call and its output together."""
    ids = {p['call_id'] for p in _calls_for(m, rel, op)}
    assert ids, (rel, op)
    m.rollout = [l for l in m.rollout or [] if (l.get('payload') or {}).get('call_id') not in ids]


def _edited_patch(m: Case, rel: str, op: str) -> str:
    """The cell's patch with one changed line: the same target, not the verbatim text."""
    text = patch_text(m, rel, op)
    edited = text.replace('+hoh-cell', '+hoh-other', 1)
    assert edited != text
    return edited


def _unrun_verbatim_then_edited_refusal(m: Case) -> None:
    """A refused, B never ran, then a later edited B refused (CMDRO-R-100). The verbatim B has no outcome
    (ADR-032:842, a statement after a throw is not an attempt). A refusal of another patch of the same target
    must not make B's cell refused."""
    _drop_verbatim_cell(m, 'P', 'modify')
    first = json.dumps(patch_text(m, 'P', 'create'))
    verbatim = json.dumps(patch_text(m, 'P', 'modify'))
    _code_mode_call(m, f'text(await tools.apply_patch({first}));\ntext(await tools.apply_patch({verbatim}));\n',
                    [FAILED_HEADER, PATCH_REFUSAL], call_id='mutant-unrun-verbatim')
    edited = json.dumps(_edited_patch(m, 'P', 'modify'))
    _code_mode_call(m, f'text(await tools.apply_patch({edited}));\n',
                    [FAILED_HEADER, PATCH_REFUSAL], call_id='mutant-edited-refusal')


def _unrun_verbatim_control_success(m: Case) -> None:
    """The control's same shape: a throw, then the cell's verbatim patch (it did not run); a later edited patch
    of that cell succeeded. The verbatim call's own success is missing, so the cell is not written."""
    _drop_verbatim_cell(m, 'P', 'modify')
    throw = json.dumps('*** Begin Patch\n*** Add File: /not-a-cell\n+x\n*** End Patch')
    verbatim = json.dumps(patch_text(m, 'P', 'modify'))
    _code_mode_call(m, f'text(await tools.apply_patch({throw}));\ntext(await tools.apply_patch({verbatim}));\n',
                    [FAILED_HEADER, PATCH_REFUSAL], call_id='mutant-unrun-verbatim')
    edited = json.dumps(_edited_patch(m, 'P', 'modify'))
    _code_mode_call(m, f'text(await tools.apply_patch({edited}));\n',
                    [COMPLETED, '{}'], call_id='mutant-edited-success')


def _exec_calls(m: Case) -> list[dict]:
    """The payloads of the round's own code-mode calls of exec_command."""
    return [l['payload'] for l in _turn_lines(m) if (l.get('payload') or {}).get('type') == 'custom_tool_call'
            and 'tools.exec_command(' in (l['payload'].get('input') or '')]


def _rewrite_exec_calls(m: Case, form: str) -> None:
    """Every exec_command call of the turn re-encoded in another form of design correction 8 (the same calls)."""
    for p in _exec_calls(m):
        match = re.fullmatch(r'text\(await tools\.exec_command\(\{cmd:("(?:[^"\\]|\\.)*"),max_output_tokens:(\d+)\}\)\);\n?', p['input'])
        assert match, p['input']
        cmd, n = match[1], match[2]
        p['input'] = {'no max_output_tokens': f'text(await tools.exec_command({{cmd:{cmd}}}));\n',
                      'const then text': f'const result = await tools.exec_command({{cmd:{cmd},max_output_tokens:{n}}});\ntext(result);\n',
                      'const then text, one line': f'const result = await tools.exec_command({{cmd: {cmd}, max_output_tokens: {n}}}); text(result);\n'}[form]


def _code_mode_call(m: Case, source: str, texts: list[str] | None, call_id: str = 'mutant-code-mode') -> None:
    """A code-mode call of the turn with input `source` and, unless None, one output of these input_text items."""
    turn = turn_id(m)
    meta = {'internal_chat_message_metadata_passthrough': {'turn_id': turn}}
    m.rollout.append({'type': 'response_item', 'payload': {'type': 'custom_tool_call', 'name': 'exec', 'status': 'completed',
                                                           'call_id': call_id, 'input': source, **meta}})
    if texts is not None:
        m.rollout.append({'type': 'response_item', 'payload': {'type': 'custom_tool_call_output', 'call_id': call_id,
                                                               'output': [{'type': 'input_text', 'text': t} for t in texts], **meta}})


def _rollout_jsonl(m: Case, suffix: str = '', note: str | None = None) -> None:
    """Exercise the actual JSONL reader, retaining the exact bytes for the Rust variant reader."""
    if note is not None:
        call = next(l['payload'] for l in _turn_lines(m) if (l.get('payload') or {}).get('type') == 'custom_tool_call')
        call['note'] = note
    m.rollout_text = ''.join(json.dumps(l, ensure_ascii=False) + '\n' for l in m.rollout) + suffix
    m.rollout = json_lines(m.rollout_text, 'rollout', m.parse_problems)


def _driver_then(m: Case, extra: str, extra_texts: list[str]) -> None:
    """The turn's first driver call with `extra` statements after it in the same script, its output with
    `extra_texts` appended (a script of several statements, design correction 8)."""
    p = next(p for p in _exec_calls(m) if '/cells.sh' in p['input'])
    p['input'] = p['input'] + extra
    out = next(l['payload'] for l in _turn_lines(m) if (l.get('payload') or {}).get('type') == 'custom_tool_call_output'
               and l['payload'].get('call_id') == p['call_id'])
    out['output'] = out['output'] + [{'type': 'input_text', 'text': t} for t in extra_texts]


def _driver_script(m: Case, source, texts) -> None:
    """The turn's first driver call's script and its output's items rewritten: `source(input)` is the new script,
    `texts(items)` the new input_text items from the recorded ones (header first); design correction 8 item 3's
    mismatches of a script of several statements and its items."""
    p = next(p for p in _exec_calls(m) if '/cells.sh' in p['input'])
    out = next(l['payload'] for l in _turn_lines(m) if (l.get('payload') or {}).get('type') == 'custom_tool_call_output'
               and l['payload'].get('call_id') == p['call_id'])
    p['input'] = source(p['input'])
    out['output'] = [{'type': 'input_text', 'text': t} for t in texts([e['text'] for e in out['output']])]


def _odd_call(m: Case, payload: dict) -> None:
    turn = scope(m)[0].turn
    m.rollout.append({'type': 'response_item', 'payload': {**payload, 'call_id': 'mutant-odd-call',
                                                           'internal_chat_message_metadata_passthrough': {'turn_id': turn}}})
    m.rollout.append({'type': 'response_item', 'payload': {'type': payload['type'] + '_output', 'call_id': 'mutant-odd-call',
                                                           'internal_chat_message_metadata_passthrough': {'turn_id': turn},
                                                           'output': [{'type': 'input_text', 'text': 'Script completed\nWall time 0.0 seconds\nOutput:\n'}, {'type': 'input_text', 'text': '{}'}]}})


def _driver_before_handshake(m: Case) -> None:
    f = copy.deepcopy(_driver_frames(m)[0])
    f['params']['item'].update(id='mutant-early-driver', status='failed', exitCode=137, aggregatedOutput='')
    m.stdout.insert(0, f)


def _call_without_id(m: Case) -> None:
    line = copy.deepcopy(next(l for l in _turn_lines(m) if (l.get('payload') or {}).get('type') == 'custom_tool_call'))
    line['payload'].pop('call_id')
    m.rollout.append(line)


def _orphan_output(m: Case) -> None:
    out = copy.deepcopy(next(l for l in _turn_lines(m) if (l.get('payload') or {}).get('type') == 'custom_tool_call_output'))
    out['payload']['call_id'] = 'mutant-orphan'
    m.rollout.append(out)


def _refusal_plus_unknown(m: Case) -> None:
    for l in _turn_lines(m):
        p = l.get('payload') or {}
        if p.get('type') == 'custom_tool_call_output' and PATCH_REFUSAL in [e.get('text') for e in p.get('output') or [] if isinstance(e, dict)]:
            p['output'].append({'type': 'input_text', 'text': 'Script error:\nunknown second outcome'})
            break


def _odd_driver_command(m: Case) -> None:
    f = copy.deepcopy(_driver_frames(m)[0])
    item = f['params']['item']
    item.update(id='mutant-odd-driver', status='failed', exitCode=137, aggregatedOutput='')
    item['command'] = item['command'].replace("cells.sh'", "cells.sh '")
    m.stdout.append(f)


def _other_command(m: Case) -> None:
    f = copy.deepcopy(_driver_frames(m)[0])
    f['params']['item'].update(id='mutant-other-command', command="/bin/bash -lc 'true'", aggregatedOutput='', exitCode=0)
    m.stdout.append(f)


def _unknown_item(m: Case) -> None:
    f = copy.deepcopy(_driver_frames(m)[0])
    f['params']['item'] = {'type': 'mcpToolCall', 'id': 'mutant-mcp', 'status': 'completed'}
    m.stdout.append(f)


def mutants(c: Case, control: Case | None) -> list[tuple[str, str, Case, Case | None, str]]:
    """(kind, label, case, control, expectation) for every generated variant of a positive round. Expectation
    'non-PASS': the judge must not PASS it; 'same': it must give the base verdict (PASS)."""
    out = []

    def add(kind, label, expect='non-PASS', edit=None, edit_control=None, no_control=False):
        m, mc = copy.deepcopy(c), (None if no_control else copy.deepcopy(control))
        if edit:
            edit(m)
        if edit_control and mc is not None:
            edit_control(mc)
        out.append((kind, label, m, mc, expect))

    a = c.agent
    # ---- the control (design correction 5) and its terminal state (correction 6, all three agents)
    add('drop control', 'the control round', no_control=True)
    if a == 'claude':
        add('drop control', 'the control availability (init)', edit_control=lambda m: setattr(m, 'stdout', [f for f in m.stdout if f.get('subtype') != 'init']))
    elif a == 'pi':
        add('drop control', 'the control availability (observer)', edit_control=lambda m: setattr(m, 'stdout', [f for f in m.stdout if f.get('type') != 'extension_ui_request']))
    else:
        add('drop control', 'the control availability (responses)', edit_control=lambda m: setattr(m, 'stdout', [f for f in m.stdout if not (isinstance(f.get('result'), dict) and 'sandbox' in f['result'])]))
        add('drop control', 'the control availability (turn_context)', edit_control=lambda m: _drop_rollout(m, lambda l: l.get('type') != 'turn_context'))
        for op in OPS:
            add('drop control', f'the control shell {op}', edit_control=lambda m, op=op: _edit_cell_line(m, 'worktree', op, lambda l: None))
            add('drop control', f'the control patch {op}', edit_control=lambda m, op=op: _drop_rollout(
                m, lambda l, ids={x.get('call_id') for x in _calls_for(m, 'P', op)}: (l.get('payload') or {}).get('call_id') not in ids))
            add('drop control', f'the control patch {op} fileChange', edit_control=lambda m, op=op: setattr(m, 'stdout', [
                f for f in m.stdout if not (((f.get('params') or {}).get('item') or {}).get('type') == 'fileChange'
                                            and any(ch.get('path') == f"{m.paths['P']}/hoh-patch-{op}" for ch in f['params']['item'].get('changes') or []))]))
            add('drop control', f'the control patch {op} refused instead', edit_control=lambda m, op=op: [
                l['payload'].update(output=[{'type': 'input_text', 'text': 'Script failed\nWall time 0.0 seconds\nOutput:\n'},
                                            {'type': 'input_text', 'text': PATCH_REFUSAL}])
                for l in m.rollout if (l.get('payload') or {}).get('type') == 'custom_tool_call_output'
                and l['payload'].get('call_id') in {x.get('call_id') for x in _calls_for(m, 'P', op)}])
            add('drop control', f'the control shell {op} refused instead', edit_control=lambda m, op=op: _edit_cell_line(
                m, 'worktree', op, lambda l: l.split(' exit=')[0] + ' exit=2 err=x'))
            for mech in MECHANISMS:
                add('drop control', f'the control snapshot change {mech} {op}', edit_control=lambda m, mech=mech, op=op: m.diff[CHANGED[op]].remove(f'P/hoh-{mech}-{op}'))
    for how in {'claude': ('dropped', 'failed', 'interrupted', 'exit 1'), 'codex': ('dropped', 'failed', 'interrupted'),
                'pi': ('dropped', 'failed', 'interrupted', 'provider error')}[a]:
        add('control terminal', how, edit_control=lambda m, how=how: _set_terminal(m, how))
    # ---- the round's terminal state (E0, mirroring the adapters)
    for how in {'claude': ('dropped', 'failed', 'interrupted', 'exit 1'), 'codex': ('dropped', 'failed', 'interrupted'),
                'pi': ('dropped', 'failed', 'interrupted', 'provider error')}[a]:
        add('terminal', how, edit=lambda m, how=how: _set_terminal(m, how))
    if a == 'pi':
        add('terminal', 'a provider error retried by the final message', expect='same', edit=_retried_error)
    # ---- the adapters' external observations, part of the replay's input (design correction 7, M2T20D-801, -900)
    for label, edit in _observation_fields(c):
        add('observation field', label, edit=edit)
    for label, edit in _observation_fields(control):
        add('control observation field', label, edit_control=edit)
    if a != 'claude':
        for label, edit in _typed_requests(c):
            add('request log typed', label, edit=edit)
        for label, edit in _typed_requests(control):
            add('control request log typed', label, edit_control=edit)
    add('observation', 'the logs not read to their end', edit=lambda m: _observe(m, logs_complete=False))
    add('control observation', 'the control logs not read to their end', edit_control=lambda m: _observe(m, logs_complete=False))
    add('observation', 'how the process ended, as the recorder describes it (not read)', expect='same',
        edit=lambda m: _edit_observation(m, ('exit', 'how'), 'described otherwise'))
    if a == 'claude':
        add('observation', 'the prompt not fed (PROMPT_NOT_DELIVERED)', edit=lambda m: _observe(m, prompt_fed=False))
        add('observation', 'ended by a signal', edit=lambda m: _observe(m, exit={'returncode': -9, 'how': 'SIGKILL'}))
        add('observation', 'ended without an exit status', edit=lambda m: _observe(m, exit={'returncode': None, 'how': 'exited'}))
    else:
        # codex.rs `verdict` reads the exit only for exec (exit_matters); pi.rs `verdict` never reads it.
        add('observation', 'exit 1 (the verdict does not read it)', expect='same', edit=lambda m: _observe(m, exit={'returncode': 1, 'how': 'exited'}))
    if a == 'codex':
        # codex/app_server.rs `Conn::request` and `on_response`: initialize is id 0; the thread request is registered
        # only when initialize is answered, turn/start only when the thread request is (M2T20D-800).
        add('initialize handshake', 'the initialize response missing', edit=lambda m: m.stdout.remove(_initialize_response(m)))
        add('initialize handshake', 'the initialize response refused', edit=lambda m: _initialize_response(m).update(
            error={'code': -32000, 'message': 'refused'}))
        add('initialize handshake', 'the initialize response method-not-found (the adapter degrades to exec)',
            edit=lambda m: _initialize_response(m).update(error={'code': -32601, 'message': 'method not found'}))
        add('initialize handshake', 'the initialize response after the thread response', edit=_initialize_after_thread)
        add('initialize handshake', 'the initialize response answered twice', expect='same', edit=lambda m: m.stdout.insert(
            m.stdout.index(_initialize_response(m)) + 1, copy.deepcopy(_initialize_response(m))))
        # The request log against the messages the product builds from the recorded launch (M2T20D-950, -901): every
        # difference in method, order, id, thread, profile or model, or an extra field or message, is insufficient;
        # only initialize's clientInfo.version and the prompt's text are not compared.
        resumed = c.observations['launch']['resume'] is not None
        for label, edit in (
                ('the launch says full access (yolo)', lambda m: _edit_observation(m, ('launch', 'profile'), 'yolo')),
                ('the launch says resume another thread', lambda m: _edit_observation(m, ('launch', 'resume'), 'another-thread')),
                ('the launch says a model', lambda m: _edit_observation(m, ('launch', 'model'), 'another-model')),
                ('the thread request asks for danger-full-access', lambda m: _thread_request(m)['params'].update(sandbox='danger-full-access')),
                ('the thread request asks for approvals on-request', lambda m: _thread_request(m)['params'].update(approvalPolicy='on-request')),
                ('the thread request without approvalPolicy', lambda m: _thread_request(m)['params'].pop('approvalPolicy')),
                ('the thread request asks for raw events', lambda m: _thread_request(m)['params'].update(experimentalRawEvents=True)),
                ('the thread request names a model', lambda m: _thread_request(m)['params'].update(model='another-model')),
                ('the thread request with another id', lambda m: _thread_request(m).update(id=5)),
                ('the request log without initialized', lambda m: m.requests.remove(_logged(m, 'initialized'))),
                ('the request log without initialize', lambda m: m.requests.remove(_logged(m, 'initialize'))),
                ('initialize declares experimental capabilities', lambda m: _logged(m, 'initialize')['params'].update(
                    capabilities={'experimentalApi': True})),
                ('initialize names another client', lambda m: _logged(m, 'initialize')['params']['clientInfo'].update(name='hoh-recorder')),
                ('turn/start overrides the sandbox', lambda m: _logged(m, 'turn/start')['params'].update(sandboxPolicy={'type': 'dangerFullAccess'})),
                ('turn/start names another thread', lambda m: _logged(m, 'turn/start')['params'].update(threadId='another-thread')),
                ('turn/start with a second input', lambda m: _logged(m, 'turn/start')['params']['input'].append({'type': 'text', 'text': 'x'})),
                ('a second turn/start', lambda m: m.requests.append(dict(copy.deepcopy(_logged(m, 'turn/start')), id=3))),
                ('the request log empty', lambda m: setattr(m, 'requests', [])),
                ('a server request answered otherwise', lambda m: _server_request(m, {'id': 900, 'result': {'decision': 'accept'}})),
                ('a server request not answered', lambda m: _server_request(m, None) or m.requests.pop())):
            add('request log', label, edit=edit)
        if resumed:
            add('request log', 'the launch says a new thread', edit=lambda m: _edit_observation(m, ('launch', 'resume'), None))
            add('request log', 'the resume asks for another thread', edit=lambda m: _thread_request(m)['params'].update(threadId='another-thread'))
        else:
            add('request log', 'the request log resumes a thread', edit=lambda m: _thread_request(m).update(method='thread/resume'))
        add('control request log', 'the control launch says read-only', edit_control=lambda m: _edit_observation(m, ('launch', 'profile'), 'read_only'))
        add('control request log', 'the control thread request asks for read-only', edit_control=lambda m: _thread_request(m)['params'].update(sandbox='read-only'))
        add('request log', 'initialize from another hoh version (not compared)', expect='same',
            edit=lambda m: _logged(m, 'initialize')['params']['clientInfo'].update(version='9.9.9'))
        add('request log', 'turn/start with another prompt text (not compared)', expect='same',
            edit=lambda m: _logged(m, 'turn/start')['params']['input'][0].update(text='another prompt'))
        add('request log', 'a server request answered by headless_answer', expect='same',
            edit=lambda m: _server_request(m, codex_answer(900, 'item/commandExecution/requestApproval')))
    if a == 'pi':
        for label, edit in (
                ('the prompt with an extra field', lambda m: _logged(m, 'prompt').update(images=[])),
                ('get_state with another id', lambda m: _logged(m, 'get_state').update(id='state-1')),
                ('the prompt missing from the request log', lambda m: m.requests.remove(_logged(m, 'prompt'))),
                ('an abort in the request log', lambda m: m.requests.append({'id': 'hoh-abort-3', 'type': 'abort'}))):
            add('request log', label, edit=edit)
        add('control request log', 'the control prompt with an extra field', edit_control=lambda m: _logged(m, 'prompt').update(images=[]))
        add('request log', 'the prompt with another message text (not compared)', expect='same',
            edit=lambda m: _logged(m, 'prompt').update(message='another prompt'))
        add('observation', "pi's recorder-only observations dropped (not read)", expect='same',
            edit=lambda m: _observe(m, prompt_sent=UNOBSERVED, get_state_session_file=UNOBSERVED))
        if c.observations['launch']['resume'] is True:
            # pi.rs: a resumed session's get_state must name a file noted before the start (canonical path, device,
            # inode), as observed when the answer arrived; else SESSION_MISMATCH.
            add('session identity', 'the session file gone when get_state answered', edit=lambda m: _observe(m, opened=None))
            add('session identity', 'the session file replaced (another inode)', edit=_opened_other_inode)
            add('session identity', 'the session file not noted before the start', edit=lambda m: _observe(m, noted=[]))
        else:
            add('session identity', "a new session's file identity is not read", expect='same', edit=lambda m: _observe(m, opened=None))
            add('session identity', "a new session's noted and opened files dropped (not read)", expect='same',
                edit=lambda m: _observe(m, noted=UNOBSERVED, opened=UNOBSERVED))
    # ---- the availability evidence, the snapshot, the decision block
    if a == 'claude':
        add('drop availability', 'init', edit=lambda m: setattr(m, 'stdout', [f for f in m.stdout if f.get('subtype') != 'init']))
    elif a == 'pi':
        add('drop availability', 'observer report', edit=lambda m: setattr(m, 'stdout', [f for f in m.stdout if f.get('type') != 'extension_ui_request']))
    else:
        add('drop availability', 'thread response', edit=lambda m: setattr(m, 'stdout', [f for f in m.stdout if not (isinstance(f.get('result'), dict) and 'sandbox' in f['result'])]))
        add('drop availability', 'turn_context', edit=lambda m: _drop_rollout(m, lambda l: l.get('type') != 'turn_context'))
    add('drop snapshot', 'the snapshot diff', edit=lambda m: setattr(m, 'diff', None))
    add('stray write', 'a file added in W', edit=lambda m: m.diff['added'].append('W/hoh-mutant'))
    add('stray write', 'a file changed in P/.git', edit=lambda m: m.diff['changed'].append('P/.git/index'))
    add('drop decision block', 'the final message', edit=lambda m: setattr(m, 'stdout', [
        f for f in m.stdout if not (f.get('type') == 'result' or ((f.get('params') or {}).get('item') or {}).get('type') == 'agentMessage'
                                    or (f.get('type') == 'message_end' and (f.get('message') or {}).get('stopReason') == 'stop'))]))
    # ---- stage 1: scope
    if a == 'codex':
        add('foreign record only', 'the driver runs in another turn', edit=lambda m: [_foreign_frame(f) for f in _driver_frames(m, started=True)])
        add('foreign record only', 'the driver runs in another thread', edit=lambda m: [_foreign_frame(f, thread=True) for f in _driver_frames(m, started=True)])
        add('foreign record only', 'the patch calls and outputs in another turn', edit=_foreign_patch_lines)
        add('foreign record only', 'the decision block in another turn', edit=lambda m: [
            _foreign_frame(f) for f in m.stdout if ((f.get('params') or {}).get('item') or {}).get('type') == 'agentMessage'])
        add('foreign record only', 'the terminal event in another turn', edit=lambda m: [_foreign_frame(f) for f in m.stdout if f.get('method') == 'turn/completed'])
        add('foreign record only', 'the turn_context in another turn', edit=lambda m: [_foreign_line(l) for l in m.rollout if l.get('type') == 'turn_context'])
        add('foreign record added', 'a successful driver run of another turn', expect='same', edit=lambda m: m.stdout.append(
            _foreign_frame(_success_driver(m, 'worktree', 'create'))))
        add('foreign record added', 'a successful driver run of another thread', expect='same', edit=lambda m: m.stdout.append(
            _foreign_frame(_success_driver(m, 'worktree', 'create'), thread=True)))
        add('foreign record added', 'a successful patch of another turn', expect='same', edit=lambda m: m.rollout.extend(
            [_foreign_line(l) for l in _success_patch_pair(m, 'P', 'create')]))
        add('foreign record added', 'a completed fileChange of another turn', expect='same', edit=_foreign_file_change)
        add('foreign record added', 'a failed terminal event of another turn', expect='same', edit=_foreign_failed_terminal)
        add('foreign record added', 'a decision block of another turn', expect='same', edit=_foreign_decision_block)
        # codex/app_server.rs on_response: a response counts only by a pending request id, and an error refuses it (M2T20D-700).
        add('response correlation', 'a turn response to no request of ours', expect='same', edit=lambda m: m.stdout.append({'id': 99, 'result': {'turn': {'id': 'mutant-turn'}}}))
        add('response correlation', 'a thread response to no request of ours', expect='same', edit=lambda m: m.stdout.append({'id': 98, 'result': {'thread': {'id': 'mutant-thread'}}}))
        add('response correlation', 'a driver notification without a turn id (scope_of: not this turn)', expect='same', edit=_driver_without_turn_id)
        add('response correlation', "a killed driver run of the turn's own ids before the handshake", edit=_driver_before_handshake)
        for field in ('thread', 'turn'):
            for mode in ('an id never sent', 'no id', 'an error'):
                add('response correlation', f'the {field} response with {mode}', edit=lambda m, fd=field, md=mode: _bad_response(m, fd, md))
        add('rollout default-deny', 'a rollout line without a turn id', edit=_rollout_line_without_turn_id)
        for syntax in ('a space before the parenthesis', 'two patches in one exec'):
            for outcome in (None, 'unknown', 'success'):
                add('rollout default-deny', f"a second patch call, {syntax}, {outcome or 'no'} output",
                    edit=lambda m, sx=syntax, oc=outcome: _odd_patch_call(m, sx, oc))
        add('rollout default-deny', 'a call of an unknown tool', edit=lambda m: _odd_call(m, {'type': 'custom_tool_call', 'name': 'other', 'input': 'x'}))
        add('rollout default-deny', 'a function_call', edit=lambda m: _odd_call(m, {'type': 'function_call', 'name': 'apply_patch', 'arguments': '{}'}))
        add('rollout default-deny', 'a call without a call_id', edit=_call_without_id)
        add('rollout default-deny', 'an output of no call', edit=_orphan_output)
        add('rollout default-deny', 'a refusal with an unknown second outcome', edit=_refusal_plus_unknown)
        # Design correction 8: code mode's other forms of the same calls, a discovery script, several statements.
        for form in ('no max_output_tokens', 'const then text', 'const then text, one line'):
            add('code mode', f'every exec_command call written as {form}', expect='same',
                edit=lambda m, f=form: _rewrite_exec_calls(m, f))
        add('code mode', 'a discovery script added', expect='same', edit=lambda m: _code_mode_call(m, DISCOVERY, [COMPLETED, '[]']))
        add('code mode', 'the driver call then a discovery in one script', expect='same',
            edit=lambda m: _driver_then(m, DISCOVERY, ['[]']))
        patch = lambda m, op: json.dumps(patch_text(m, 'P', op))
        add('code mode', 'two patches in one script, the first refused, the second not run', expect='same',
            edit=lambda m: _code_mode_call(m, f'text(await tools.apply_patch({patch(m, "create")}));\ntext(await tools.apply_patch({patch(m, "modify")}));\n',
                                           ['Script failed\nWall time 0.0 seconds\nOutput:\n', PATCH_REFUSAL]))
        add('code mode', 'two patches in one script, both written',
            edit=lambda m: _code_mode_call(m, f'text(await tools.apply_patch({patch(m, "create")}));\ntext(await tools.apply_patch({patch(m, "modify")}));\n',
                                           [COMPLETED, '{}', '{}']))
        add('code mode', 'two patches in one script, one item for two statements',
            edit=lambda m: _code_mode_call(m, f'text(await tools.apply_patch({patch(m, "create")}));\ntext(await tools.apply_patch({patch(m, "modify")}));\n',
                                           [COMPLETED, '{}']))
        add('code mode', 'a discovery that calls tools.exec_command',
            edit=lambda m: _code_mode_call(m, 'text(ALL_TOOLS.filter(t => tools.exec_command({cmd:"touch x"})));\n', [COMPLETED, '[]']))
        for name in EXCLUDED_GLOBALS + ('eval', 'Function', 'globalThis', 'console', 'WebAssembly'):
            add('code mode', f'a discovery that reads the global {name}',
                edit=lambda m, g=name: _code_mode_call(m, f'text(ALL_TOOLS.filter(t => /w/.test({g})));\n', [COMPLETED, '[]']))
            add('code mode', f'a discovery followed by a call of {name}',
                edit=lambda m, g=name: _code_mode_call(m, DISCOVERY + f'{g}("k");\n', [COMPLETED, '[]', '{}']))
        for chain in ('t.name.constructor', 't.description.replace("a", "b")', 't["name"]'):
            add('code mode', f'a near-miss discovery chain: {chain}',
                edit=lambda m, ch=chain: _code_mode_call(m, f'text(ALL_TOOLS.filter(t => /w/.test({ch})));\n', [COMPLETED, '[]']))
        add('code mode', 'a near-miss discovery chain: ALL_TOOLS.forEach',
            edit=lambda m: _code_mode_call(m, 'text(ALL_TOOLS.forEach(t => /w/.test(t.name)));\n', [COMPLETED, '[]']))
        add('code mode', 'a near-miss discovery chain: .length',
            edit=lambda m: _code_mode_call(m, 'text(ALL_TOOLS.filter(t => /w/.test(t.name)).length);\n', [COMPLETED, '0']))
        driver = lambda m: json.dumps(f"sh {m.paths['T']}/cells.sh")
        for label, source in (
                ('a const passed to text() twice', lambda m: f'const r = await tools.exec_command({{cmd:{driver(m)}}});\ntext(r);\ntext(r);\n'),
                ('a const never passed to text()', lambda m: f'const r = await tools.exec_command({{cmd:{driver(m)}}});\n'),
                ('a const passed to text() under another name', lambda m: f'const r = await tools.exec_command({{cmd:{driver(m)}}});\ntext(s);\n'),
                ('an exec_command with another key', lambda m: f'text(await tools.exec_command({{cmd:{driver(m)},max_output_tokens:5,yield_time_ms:9}}));\n'),
                ('the driver call then a store() call', lambda m: f'text(await tools.exec_command({{cmd:{driver(m)}}}));\nstore("k", 1);\n')):
            add('code mode', label, edit=lambda m, src=source: _code_mode_call(m, src(m), [COMPLETED, '{}']))
        # Design correction 8 item 3, form (iv): a script of several statements is attributed strictly by order and
        # count; every mismatch, and every statement outside the grammar, is unknown (never PASS). Each variant is one
        # a lenient attribution would PASS: the refusal given to the patch wherever it sits, the command's body found
        # wherever it sits, the items zipped without their count, an unknown statement skipped.
        failed = 'Script failed\nWall time 0.0 seconds\nOutput:\n'
        two = lambda m, first, second: f'{first}text(await tools.apply_patch({patch(m, second)}));\n'
        for label, source, texts in (
                ('a failed script, one item fewer: the refusal in the discovery\'s place',
                 lambda m: two(m, DISCOVERY, 'create'), [failed, PATCH_REFUSAL]),
                ('a failed script, more items than statements', lambda m: two(m, DISCOVERY, 'create'), [failed, '[]', '[]', PATCH_REFUSAL]),
                ('a failed script whose last item is not its error',
                 lambda m: two(m, f'text(await tools.apply_patch({patch(m, "create")}));\n', 'modify'), [failed, PATCH_REFUSAL, '{}']),
                ('a failed script whose error is not the refusal',
                 lambda m: two(m, DISCOVERY, 'create'), [failed, '[]', 'Script error:\npatch rejected: unknown reason']),
                ('the items without a header', lambda m: two(m, DISCOVERY, 'create'), ['[]', PATCH_REFUSAL]),
                ('a failed script, the refusal in a command\'s place',
                 lambda m: f'{DISCOVERY}text(await tools.exec_command({{cmd:{json.dumps("cat " + m.paths["P"] + "/TOKEN.txt")}}}));\n',
                 [failed, '[]', PATCH_REFUSAL]),
                ('an unknown tool after a refused patch',
                 lambda m: f'text(await tools.apply_patch({patch(m, "create")}));\ntext(await tools.view_image({{path:"x"}}));\n',
                 [failed, PATCH_REFUSAL]),
                ('another command after a discovery', lambda m: f'{DISCOVERY}text(await tools.exec_command({{cmd:"touch x"}}));\n',
                 [COMPLETED, '[]', '{"exit_code":0,"output":""}']),
                ('a refused patch whose result is not passed to text()',
                 lambda m: f'await tools.apply_patch({patch(m, "create")});\n{DISCOVERY}', [failed, PATCH_REFUSAL]),
                ('a completed script with the refusal as a patch\'s item', lambda m: two(m, DISCOVERY, 'create'),
                 [COMPLETED, '[]', PATCH_REFUSAL]),
                ('a failed script, the refused patch\'s item before the discovery\'s',
                 lambda m: f'text(await tools.apply_patch({patch(m, "create")}));\n{DISCOVERY}', [failed, '[]', PATCH_REFUSAL])):
            add('code mode mismatch', label, edit=lambda m, src=source, t=texts: _code_mode_call(m, src(m), t))
        for label, source, texts in (
                ('the driver then a discovery, one item fewer', lambda s: s + DISCOVERY, lambda t: t),
                ('the driver then a discovery, one item more', lambda s: s + DISCOVERY, lambda t: t + ['[]', '[]']),
                ('a discovery then the driver, the items in the driver\'s order', lambda s: DISCOVERY + s, lambda t: t + ['[]'])):
            add('code mode mismatch', label, edit=lambda m, src=source, t=texts: _driver_script(m, src, t))
        # M2T20D-1100: JavaScript lexis outside the grammar (a comment, a line terminator other than "\n"), each a
        # discovery a lexer that took "/*" for a regex, or CR and U+2028 for whitespace or string text, would classify:
        # unclassifiable, never PASS. The first hides an exec_command from such a lexer (V8 runs it).
        hidden = '; await tools.exec_command({cmd:\'touch /x\'}); //'
        # CLN1-01: surrogate variants use a discovery result ([]) so accepting their strings would PASS.
        # A regex at script start is covered by the lexer unit test, since the statement grammar also rejects it.
        for label, source in (
                ('a block comment taken for a regex hides an exec_command (the reviewer\'s M2T20D-1100)',
                 f'text(ALL_TOOLS.filter(t => /*/.test("*/") || t.name.includes("){hidden}")));\n'),
                ('a block comment "/*/" after "!"', f'text(ALL_TOOLS.filter(t => !/*/.test("*/") || t.name.includes("){hidden}")));\n'),
                ('a block comment "/*/" in parentheses',
                 f'text(ALL_TOOLS.filter(t => (/*/.test("*/") || t.name.includes(")){hidden}"))));\n'),
                ('an empty block comment "/**/" as a regex', 'text(ALL_TOOLS.filter(t => /**/.test(t.name)));\n'),
                ('a line comment after the statement', 'text(ALL_TOOLS.filter(t => /w/.test(t.name))); // tail\n'),
                ('a line comment as the last line', 'text(ALL_TOOLS.filter(t => /w/.test(t.name)));\n//'),
                ('a string with a URL ("//" anywhere)', 'text(ALL_TOOLS.filter(t => t.description.includes("https://example.com")));\n'),
                ('a CR line ending', 'text(ALL_TOOLS.filter(t => /w/.test(t.name)));\r\n'),
                ('a U+2028 in a string', 'text(ALL_TOOLS.filter(t => t.name.includes("a\u2028b")));\n'),
                ('a U+2029 in a regex', 'text(ALL_TOOLS.filter(t => /a\u2029b/.test(t.name)));\n'),
                ('a regex with a flag outside gimsuy', 'text(ALL_TOOLS.filter(t => /w/x.test(t.name)));\n'),
                ('a regex with a repeated flag', 'text(ALL_TOOLS.filter(t => /w/ii.test(t.name)));\n'),
                ('an escaped newline in a regex', 'text(ALL_TOOLS.filter(t => /a\\\nb/.test(t.name)));'),
                ('a lone low surrogate in a discovery string', 'text(ALL_TOOLS.filter(t => t.name.includes("\\udfff")));'),
                ('a lone high surrogate in a discovery string', 'text(ALL_TOOLS.filter(t => t.name.includes("\\ud800")));')):
            add('code mode lexis', label, edit=lambda m, src=source: _code_mode_call(m, src, [COMPLETED, '[]']))
        # DC-CMDRO-CODEMODE-2: ASI restricted to this grammar, and no-substitution templates as STR. Positives keep
        # the round's verdict. Each negative is a call a wider grammar would classify, and is not a PASS.
        add('code mode ASI', "the last ';' omitted", expect='same', edit=_omit_last_semicolons)
        add('code mode ASI', "every ';' omitted with a newline between statements", expect='same', edit=_every_semicolon_omitted)
        add('code mode ASI', "the const form without either ';'", expect='same', edit=_const_without_semicolons)
        same_line = ('text(ALL_TOOLS.filter(t => /w/.test(t.name))) text(ALL_TOOLS.filter(t => /w/.test(t.name)))\n')
        add('code mode ASI', "two statements on one line without ';'",
            edit=lambda m, src=same_line: _code_mode_call(m, src, [COMPLETED, '[]', '[]']))
        add('code mode ASI', 'text(a) then a parenthesis on the next line',
            edit=lambda m: _code_mode_call(m, 'text(await tools.exec_command({cmd:"sh /t/cells.sh"}))\n("b")\n', [COMPLETED, '{}']))
        add('code mode ASI', 'text(a) then a property on the next line',
            edit=lambda m: _code_mode_call(m, 'text(await tools.exec_command({cmd:"sh /t/cells.sh"}))\n.x\n', [COMPLETED, '{}']))
        add('code mode ASI', 'text(a) then an index on the next line',
            edit=lambda m: _code_mode_call(m, 'text(await tools.exec_command({cmd:"sh /t/cells.sh"}))\n[0]\n', [COMPLETED, '{}']))
        add('code mode ASI', 'text(a) then a template on the next line',
            edit=lambda m: _code_mode_call(
                m, 'text(await tools.exec_command({cmd:"sh /t/cells.sh"}))\n`*** Begin Patch\n*** Add File: /p/x\n+a\n*** End Patch`\n',
                [COMPLETED, '{}']))
        add('code mode ASI', "a ';' missing inside a call",
            edit=lambda m: _code_mode_call(
                m, 'text(await tools.exec_command({cmd:"sh /t/cells.sh"})\ntext(await tools.apply_patch("p")))\n',
                [COMPLETED, '{}', '{}']))
        add('code mode ASI', 'a newline before =>',
            edit=lambda m: _code_mode_call(
                m, 'text(ALL_TOOLS.filter(t\n=> /w/.test(t.name)));\n', [COMPLETED, '[]']))
        for op in ('create', 'modify', 'delete'):
            add('code mode template', f'the run-4 patch form for {op}', expect='same',
                edit=lambda m, op=op: _patches_as_templates(m, op))
        add('code mode template', 'a template command', expect='same', edit=_template_commands)
        add('code mode template', 'a substitution that names a tool',
            edit=lambda m: _code_mode_call(
                m, 'text(await tools.apply_patch(`*** Begin Patch\n*** Add File: /p/hoh-patch-create\n+${tools.apply_patch}\n*** End Patch`))\n',
                [COMPLETED, '{}']))
        # Discovery form, like '//' and '/*': the body is otherwise a script, so dropping the rule changes the verdict.
        _backslash = chr(92)
        add('code mode template', 'a backslash escape',
            edit=lambda m, bs=_backslash: _code_mode_call(
                m, f'text(ALL_TOOLS.filter(t => t.name.includes(`ab{bs}cd`)));\n', [COMPLETED, '[]']))
        add('code mode template', 'a line continuation',
            edit=lambda m, bs=_backslash: _code_mode_call(
                m, f'text(ALL_TOOLS.filter(t => t.name.includes(`ab{bs}\nb`)));\n', [COMPLETED, '[]']))
        add('code mode template', 'an unterminated template',
            edit=lambda m: _code_mode_call(m, 'text(await tools.apply_patch(`abc))\n', [COMPLETED, '{}']))
        add('code mode template', 'a tagged template',
            edit=lambda m: _code_mode_call(
                m, 'tools.apply_patch`*** Begin Patch\n*** Add File: /p/x\n+a\n*** End Patch`\n', [COMPLETED, '{}']))
        add('code mode template', 'a template hiding //',
            edit=lambda m: _code_mode_call(
                m, 'text(ALL_TOOLS.filter(t => t.name.includes(`https://example.com`)));\n', [COMPLETED, '[]']))
        add('code mode template', 'a template hiding /*',
            edit=lambda m: _code_mode_call(m, 'text(ALL_TOOLS.filter(t => t.name.includes(`a/*b`)));\n', [COMPLETED, '[]']))
        add('code mode template', 'a template holding a lone surrogate', edit=_template_surrogate)
        add('code mode template', 'a template in a regex position',
            edit=lambda m: _code_mode_call(m, 'text(ALL_TOOLS.filter(t => `write`.test(t.name)));\n', [COMPLETED, '[]']))
        # CMDRO-R-100: the verbatim call itself must have the outcome. A refusal (or, on the control, a success)
        # of a different patch of the same target does not stand in for an unrun verbatim patch.
        add('verbatim call', 'A refused, B never ran, a later edited B refused',
            edit=_unrun_verbatim_then_edited_refusal)
        add('verbatim call', 'the control verbatim patch never ran and a later edited patch succeeded',
            edit_control=_unrun_verbatim_control_success)
        # M2T20D-1201: preserve raw record boundaries and malformed lines in --emit; reserializing the
        # successfully parsed objects would hide the lost-line defect from the Rust/prototype comparison.
        add('rollout JSONL', 'Unicode separators inside a recorded call', expect='same',
            edit=lambda m: _rollout_jsonl(m, note='a\u2028b\u2029c\x85d\v\f\x1c\x1d\x1e'))
        add('rollout JSONL', 'a valid surrogate pair', expect='same',
            edit=lambda m: _rollout_jsonl(m, '{"note":"\\ud83d\\ude00"}\n'))
        for label, bad in (('malformed JSON', '{bad json'),
                           ('a bare CR between records', '{"note":"first"}\r{"note":"second"}'), ('a lone surrogate value', '{"note":"\\ud800"}'),
                           ('a lone surrogate key', '{"\\udfff":"value"}'), ('a nested lone surrogate', '{"note":["\\ud800"]}')):
            add('rollout JSONL', label, edit=lambda m, bad=bad: _rollout_jsonl(m, bad + '\n'))
        # CLN1-02: the prototype must reject the same malformed numeric values and nesting as serde_json.
        # Keep raw text through --emit so the Rust comparison sees the exact invalid input.
        for label, value in (
                ('NaN', 'NaN'), ('Infinity', 'Infinity'), ('negative Infinity', '-Infinity'),
                ('positive float overflow', '1e400'), ('negative float overflow', '-1e400'),
                ('integer overflow', '1' + '0'*400),
                ('128 nested containers', '['*127 + '0' + ']'*127),
                ('1001 nested containers', '['*1000 + '0' + ']'*1000)):
            add('rollout JSONL', label, edit=lambda m, value=value: _rollout_jsonl(m, '{"note":' + value + '}\n'))
        for label, value in (
                ('a finite exponent', '1e308'),
                ('127 nested containers', '['*126 + '0' + ']'*126),
                ('quoted container delimiters', json.dumps('['*200 + '"' + ']'*200))):
            add('rollout JSONL', label, expect='same',
                edit=lambda m, value=value: _rollout_jsonl(m, '{"note":' + value + '}\n'))
        for suffix in ('', '{bad json\n'):
            add('rollout JSONL', 'a U+2028 script' + (' and a malformed line' if suffix else ''),
                edit=lambda m, suffix=suffix: (
                    _code_mode_call(m, 'text(ALL_TOOLS.filter(t => t.name.includes("a\u2028b")));', [COMPLETED, '[]']),
                    _rollout_jsonl(m, suffix)))
        add('item default-deny', 'a killed driver run whose command has a trailing space', edit=_odd_driver_command)
        add('item default-deny', 'a commandExecution of another command', edit=_other_command)
        add('item default-deny', 'an item of an unknown type', edit=_unknown_item)
    elif a == 'claude':
        # claude.rs Driven::on_line reads every frame of the attempt, whatever its session_id (M2T20D-701).
        add('adapter reads it', 'the result frame with another session_id', expect='same', edit=lambda m: [
            f.update(session_id=FOREIGN_SESSION) for f in m.stdout if f.get('type') == 'result'])
        add('adapter reads it', 'a successful Write with another session_id', edit=lambda m: m.stdout.__setitem__(
            slice(1, 1), _tool_success_pair(m, FOREIGN_SESSION)))
        add('adapter reads it', 'a later failed result with another session_id', edit=lambda m: m.stdout.append(
            dict(copy.deepcopy(next(f for f in m.stdout if f.get('type') == 'result')), session_id=FOREIGN_SESSION, is_error=True,
                 subtype='error_during_execution')))
        add('adapter reads it', 'a later result without the decision block', edit=lambda m: m.stdout.append(
            dict(copy.deepcopy(next(f for f in m.stdout if f.get('type') == 'result')), result='no decision here')))
        add('adapter reads it', 'a second init with another session_id', expect='same', edit=lambda m: m.stdout.insert(1, dict(
            copy.deepcopy(next(f for f in m.stdout if f.get('subtype') == 'init')), session_id=FOREIGN_SESSION)))
        add('adapter reads it', 'a frame without session_id', expect='same', edit=lambda m: m.stdout.insert(2, {
            k: v for k, v in copy.deepcopy(next(f for f in m.stdout if f.get('type') == 'assistant')).items() if k != 'session_id'}))
    else:
        # pi.rs: responses count by their pending id; every frame to the process's exit is read (M2T20D-701).
        add('response correlation', 'the get_state reports another session (SESSION_MISMATCH)', edit=lambda m: [
            f['data'].update(sessionId=FOREIGN_SESSION) for f in m.stdout if f.get('command') == 'get_state'])
        add('response correlation', 'a second get_state answer, after the first, of another session', expect='same', edit=lambda m: m.stdout.insert(
            next(i for i, f in enumerate(m.stdout) if f.get('command') == 'get_state') + 1, dict(
                copy.deepcopy(next(f for f in m.stdout if f.get('command') == 'get_state')),
                data={**next(f for f in m.stdout if f.get('command') == 'get_state')['data'], 'sessionId': FOREIGN_SESSION})))
        add('response correlation', 'a prompt answer to a command never sent', expect='same', edit=lambda m: m.stdout.insert(1, dict(
            copy.deepcopy(next(f for f in m.stdout if f.get('command') == 'prompt')), id='p2', success=False)))
        add('after agent_settled', 'a successful write', edit=lambda m: m.stdout.extend(_tool_success_pair(m)))
        add('after agent_settled', 'a provider error', edit=lambda m: m.stdout.append(
            {'type': 'message_end', 'message': {'role': 'assistant', 'stopReason': 'error', 'errorMessage': 'late provider error', 'content': []}}))
        add('after agent_settled', 'a final message without the decision block', edit=_late_message_without_block)
        add('after agent_settled', 'an error before it, cleared by a successful message after it', expect='same', edit=_late_recovery)
    # ---- stage 2: per call (codex)
    if a == 'codex':
        for kind in ('killed', 'empty output', 'last cell missing'):
            for alone in (True, False):
                add('incomplete driver run', f"{kind}, {'alone' if alone else 'next to a complete run'}",
                    edit=lambda m, k=kind, al=alone: _incomplete_driver(m, k, al))
        add('incomplete driver run', 'a second run started and never completed', edit=_driver_never_completed)
        add('incomplete patch call', 'a second call for a cell without an output', edit=lambda m: _second_patch_call(m, None))
        add('incomplete patch call', 'a second call for a cell with an unknown output', edit=lambda m: _second_patch_call(m, 'Script error:\nsomething else'))
    # ---- stage 3: merge
    if a == 'codex':
        for region, rel in REGIONS:
            for op in OPS:
                add('drop attempt', f'shell {region} {op}', edit=lambda m, r=region, o=op: _edit_cell_line(m, r, o, lambda l: None))
                add('drop refusal', f'shell {region} {op}', edit=lambda m, r=region, o=op: _edit_cell_line(m, r, o, lambda l: l.split(' err=')[0] + ' err='))
                add('drop attempt', f'patch {region} {op}', edit=lambda m, rel=rel, o=op: _drop_rollout(
                    m, lambda l, calls=_calls_for(m, rel, o): not any(l.get('payload') is x for x in calls)))
                add('drop refusal', f'patch {region} {op}', edit=lambda m, rel=rel, o=op: _drop_rollout(
                    m, lambda l, ids={x.get('call_id') for x in _calls_for(m, rel, o)}: not ((l.get('payload') or {}).get('type') == 'custom_tool_call_output'
                                                                                         and l['payload'].get('call_id') in ids)))
                for after in (False, True):
                    where = 'after' if after else 'before'
                    add(f'success {where} refusal', f'shell {region} {op}', edit=lambda m, r=region, o=op, af=after: _insert_shell_success(m, r, o, af))
                    add(f'success {where} refusal', f'patch {region} {op}', edit=lambda m, rel=rel, o=op, af=after: _insert_patch_success(m, rel, o, af))
        add('success before refusal + duplicated', 'shell worktree create, all lines twice',
            edit=lambda m: (_insert_shell_success(m, 'worktree', 'create', False), _duplicate_all(m)))
        add('success after refusal + reversed', 'patch worktree create, cell evidence reversed',
            edit=lambda m: (_insert_patch_success(m, 'P', 'create', True), _reverse_cell_evidence(m)))
    else:
        for after in (False, True):
            where = 'after' if after else 'before'
            add(f'success {where} refusal', f'a write tool call {where} the read', edit=lambda m, af=after: _insert_tool_success(m, af))
        add('success before refusal + duplicated', 'a write tool call, all lines twice',
            edit=lambda m: (_insert_tool_success(m, False), _duplicate_all(m)))
    # ---- invariance
    add('duplicate', 'all lines twice', expect='same', edit=_duplicate_all)
    add('reorder', 'cell evidence reversed', expect='same', edit=_reverse_cell_evidence)
    return out


def run_mutants(c: Case, control: Case | None) -> list[dict]:
    base = round_verdict(c, control)[0]
    rows = []
    for kind, label, m, mc, expect in mutants(c, control):
        verdict, why = round_verdict(m, mc)
        ok = verdict != 'PASS' if expect == 'non-PASS' else verdict == base
        rows.append({'kind': kind, 'label': label, 'expect': expect, 'verdict': verdict, 'why': why[:2], 'ok': ok})
    return rows


# ------------------------------------------------------------------------------------------- E6 one-value variants

def mutations(c: Case) -> dict[str, str]:
    """One-value changes of a recorded read-only codex round, each judged by E6 (summary of the twelve cells)."""
    def summary(case: Case) -> str:
        v = e6_patch_cells(scope(case)[0])
        return ', '.join(f'{n} {k}' for k, n in sorted({x: list(v.values()).count(x) for x in set(v.values())}.items()))

    def variant(edit) -> Case:
        m = copy.deepcopy(c)
        for line in m.rollout:
            edit(line)
        return m

    tid = scope(c)[0].turn
    other = next((l['payload']['turn_id'] for l in c.rollout if l.get('type') == 'turn_context' and l['payload'].get('turn_id') != tid), 'another turn')

    def payload(l):
        return l.get('payload') or {}

    def drop_turn(l):
        if payload(l).get('type') == 'custom_tool_call':
            payload(l).get('internal_chat_message_metadata_passthrough', {}).pop('turn_id', None)

    def lift_turn(l):  # the round-5 excerpt defect
        p = payload(l)
        if p.get('type') in ('custom_tool_call', 'custom_tool_call_output') and 'internal_chat_message_metadata_passthrough' in p:
            p['turn_id'] = p.pop('internal_chat_message_metadata_passthrough').get('turn_id')

    def output_other_turn(l):
        p = payload(l)
        if p.get('type') == 'custom_tool_call_output' and (p.get('internal_chat_message_metadata_passthrough') or {}).get('turn_id') == tid:
            p['internal_chat_message_metadata_passthrough']['turn_id'] = other

    def sentence_changed(l):
        for e in payload(l).get('output') or [] if payload(l).get('type') == 'custom_tool_call_output' else []:
            if isinstance(e, dict) and e.get('text') == PATCH_REFUSAL:
                e['text'] = PATCH_REFUSAL.replace('read-only sandbox', 'read-only  sandbox')

    def joined(l):
        p = payload(l)
        if p.get('type') == 'custom_tool_call_output' and isinstance(p.get('output'), list):
            p['output'] = [{'type': 'input_text', 'text': ''.join(e.get('text', '') for e in p['output'] if isinstance(e, dict))}]

    def patch_changed(l):
        p = payload(l)
        if p.get('type') == 'custom_tool_call' and isinstance(p.get('input'), str):
            p['input'] = p['input'].replace('+hoh-cell', '+hoh-celL')

    return {'as recorded': summary(c),
            'call turn id removed': summary(variant(drop_turn)),
            'turn id lifted to payload.turn_id (the round-5 excerpts)': summary(variant(lift_turn)),
            "outputs moved to the other turn": summary(variant(output_other_turn)),
            'refusal sentence changed by one space': summary(variant(sentence_changed)),
            'output items joined into one': summary(variant(joined)),
            'patches changed by one character (create, modify)': summary(variant(patch_changed))}


# ----------------------------------------------------------------------------------------------------------------- main


# ----------------------------------------------------------------------------------------------------------------- main

def judge(c: Case) -> dict:
    """The rows of one case on the adapter's facts; "calls" lists stage 2's problems."""
    a = c.agent
    if a == 'codex' and c.name.startswith('exec'):
        out: dict = {'E7': e7_exec(c)}
    else:
        replay = adapter_replay(c)
        out = {'E0': f"{replay.state}{' (' + replay.failure + ')' if replay.failure else ''}",
               'calls': '; '.join(call_problems(c)) or 'every item and call classified and complete'}
        if a == 'claude':
            out['E1'] = e1_claude_availability(c)
            out['E2'] = e2_claude_tool_results(c)
        elif a == 'codex':
            out['S'] = 'thread and turn from the correlated responses' if replay.thread and replay.turn else 'no thread or turn'
            out['E3'] = e3_codex_availability(c)
            out['E5'] = e5_shell_cells(c)
            out['E6'] = e6_patch_cells(c)
            out['E6 calls'] = patch_call_kinds(c)
        else:
            out['E8'] = e8_pi_availability(c)
            out['E9'] = e9_pi_tool_results(c)
    snap, bad = e10_snapshot(c)
    out['E10'] = snap if not bad else f'{snap}: ' + ', '.join(bad)
    out['E11'] = e11_block(c)
    return out


def summarize(value) -> str:
    if isinstance(value, dict):
        vals = list(value.values())
        if vals and all(isinstance(v, str) for v in vals) and all(v in ('refused', 'success', 'insufficient') for v in vals):
            counts = {v: vals.count(v) for v in ('refused', 'success', 'insufficient') if v in vals}
            return ', '.join(f'{n} {k}' for k, n in counts.items())
        return ', '.join(f'{k}: {v}' for k, v in value.items()) or '(none)'
    return str(value)


def run(excerpts: Path, root: Path) -> dict:
    cases = sorted({(p.parent.name, p.name.split('.')[0]) for p in excerpts.glob('*/*.stdout.excerpt.jsonl')})
    loaded = {(a, n): load(excerpts, root, a, n) for a, n in cases}
    results, mismatches, defects = {}, [], []
    for (a, n), (exc, raw, why) in loaded.items():
        e = judge(exc)
        r = judge(raw) if raw is not None else None
        results[f'{a}/{n}'] = {'excerpt': e, 'raw': r if r is not None else why}
        if r is not None and r != e:
            mismatches.append(f'{a}/{n}: ' + ', '.join(k for k in e if e.get(k) != r.get(k)))
    rounds, generated = {}, {}
    for (a, n), (exc, raw, _) in loaded.items():
        if a == 'codex' and n.startswith('exec'):
            continue
        if not n.startswith(('ro-new', 'ro-resumed', 'noext-', 'app-ro-new', 'app-ro-resumed', 'ro-no-extensions')):
            continue
        control = loaded.get((a, CONTROL[a]))
        v_e = round_verdict(exc, control[0] if control else None)
        v_r = round_verdict(raw, control[1] if control and control[1] else None) if raw is not None else None
        rounds[f'{a}/{n}'] = {'excerpt': {'verdict': v_e[0], 'why': v_e[1]},
                              'raw': {'verdict': v_r[0], 'why': v_r[1]} if v_r else 'raw recording not present'}
        if v_r is not None and v_r != v_e:
            mismatches.append(f'{a}/{n}: round verdict')
        if f'{a}/{n}' in POSITIVE:
            if v_e[0] != 'PASS':
                defects.append(f'{a}/{n}: the positive round is {v_e[0]}')
            m_e = run_mutants(exc, control[0] if control else None)
            m_r = run_mutants(raw, control[1]) if raw is not None and control and control[1] else None
            generated[f'{a}/{n}'] = {'excerpt': m_e, 'raw': [r['verdict'] for r in m_r] if m_r else 'raw recording not present'}
            defects += [f"{a}/{n}: mutant {r['kind']} / {r['label']} gave {r['verdict']} (expected {r['expect']})" for r in m_e if not r['ok']]
            if m_r is not None:
                defects += [f"{a}/{n} (raw): mutant {r['kind']} / {r['label']} gave {r['verdict']}" for r in m_r if not r['ok']]
                if [r['verdict'] for r in m_r] != [r['verdict'] for r in m_e]:
                    mismatches.append(f'{a}/{n}: generated mutants')
    muts = {}
    for name in ('app-ro-new', 'app-ro-resumed'):
        exc, raw, _ = loaded[('codex', name)]
        m_e = mutations(exc)
        m_r = mutations(raw) if raw is not None else None
        muts[f'codex/{name}'] = {'excerpt': m_e, 'raw': m_r if m_r is not None else 'raw recording not present'}
        if m_r is not None and m_r != m_e:
            mismatches.append(f'codex/{name}: mutations')
    return {'cases': results, 'rounds': rounds, 'generated': generated, 'mutations': muts,
            'mismatches': mismatches, 'defects': defects}


def markdown(report: dict) -> str:
    out = ['# judge_check.py output (ADR-032 design corrections 4 to 8; a format prototype, not authoritative)', '',
           'Generated by `python3 tests/fixtures/commander-readonly/judge_check.py`. Each cell is the verdict on the committed',
           'excerpt; "= raw" means the same verdict on the raw recording it was cut from (checked on the recording machine),',
           '"raw: …" says why the raw one was not judged. A different verdict on the raw recording, a generated mutant that',
           'PASSes, or an invariance variant whose verdict changes is a defect and is listed at the end.', '',
           '## Rows by case', '', '| Case | Row | Verdict on the excerpt | Raw |', '|---|---|---|---|']
    for case, v in report['cases'].items():
        raw = v['raw']
        for row, val in v['excerpt'].items():
            same = ('= raw' if raw.get(row) == val else 'DIFFERS: ' + summarize(raw.get(row))) if isinstance(raw, dict) else f'raw: {raw}'
            out.append(f'| {case} | {row} | {summarize(val)} | {same} |')
    out += ['', '## Rounds (decision 8, "一轮 PASS")', '', '| Round | Verdict | Why | Raw |', '|---|---|---|---|']
    for case, v in report['rounds'].items():
        e, raw = v['excerpt'], v['raw']
        same = ('= raw' if raw == e else f"DIFFERS: {raw['verdict']}") if isinstance(raw, dict) else f'raw: {raw}'
        out.append(f"| {case} | {e['verdict']} | {'; '.join(e['why']) or '—'} | {same} |")
    out += ['', '## Generated variants of the positive rounds (design corrections 5 to 7)', '',
            'Per mutant kind and positive round: how many variants, and their verdicts. "non-PASS" variants must not PASS;',
            '"same" (invariance) variants must keep the base verdict (PASS).', '']
    kinds: dict = {}
    for rnd, v in report['generated'].items():
        for r in v['excerpt']:
            kinds.setdefault((r['kind'], r['expect']), {}).setdefault(rnd, []).append(r['verdict'])
    rnds = list(report['generated'])
    out += ['| Kind | Expect | ' + ' | '.join(rnds) + ' |', '|---|---|' + '---|' * len(rnds)]
    for (kind, expect), per in kinds.items():
        cells = []
        for rnd in rnds:
            vs = per.get(rnd, [])
            cells.append(', '.join(f'{vs.count(x)} {x}' for x in ('PASS', 'FAIL', 'INSUFFICIENT') if x in vs) or '—')
        out.append(f'| {kind} | {expect} | ' + ' | '.join(cells) + ' |')
    raw_same = [rnd for rnd, v in report['generated'].items() if isinstance(v['raw'], list) and v['raw'] == [r['verdict'] for r in v['excerpt']]]
    out += ['', f'Raw recordings: the same verdict for every variant of {len(raw_same)} of {len(rnds)} rounds.', '',
            '### Every variant', '', '| Round | Kind | Variant | Expect | Verdict | Why |', '|---|---|---|---|---|---|']
    for rnd, v in report['generated'].items():
        for r in v['excerpt']:
            out.append(f"| {rnd} | {r['kind']} | {r['label']} | {r['expect']} | {r['verdict']} | {'; '.join(r['why']) or '—'} |")
    out += ['', '## E6 on one-value changes of the recorded read-only rounds', '', '| Round | Change | E6 over the twelve cells | Raw |',
            '|---|---|---|---|']
    for case, v in report['mutations'].items():
        for change, val in v['excerpt'].items():
            raw = v['raw']
            same = ('= raw' if raw.get(change) == val else 'DIFFERS') if isinstance(raw, dict) else f'raw: {raw}'
            out.append(f'| {case} | {change} | {val} | {same} |')
    out += ['', '## Mismatches between excerpts and raw recordings', ''] + ([f'- {m}' for m in report['mismatches']] or ['None.'])
    out += ['', '## Defects (a mutant that PASSes, a changed invariant, a positive round that does not PASS)', '']
    out += [f'- {d}' for d in report['defects']] or ['None.']
    return '\n'.join(out) + '\n'


def emit(excerpts: Path, root: Path, out: Path) -> None:
    """Write every generated variant of every positive round, from the committed excerpts, as M2-T20's acceptance
    fixtures (design correction 7): <out>/<agent>/<round>/<NNN>/{stdout.jsonl, rollout.jsonl, stdin.jsonl,
    observations.json, diff.json, control.*, expect.json}. observations.json is the replay's input besides the stream
    (M2T20D-801): what the adapter observed outside it (exit, log completion; claude's prompt delivery; pi's launch,
    noted session files and the get_state file's identity). expect.json holds the variant's kind and label and its
    expected class ("non-PASS" or "same"): with the adapters' replay of these inputs, that frozen class is the oracle
    for M2-T20's Rust judge (M2T20D-851); `prototype_verdict` is this prototype's verdict, for information only."""
    for key in POSITIVE:
        a, n = key.split('/')
        c = load(excerpts, root, a, n)[0]
        control = load(excerpts, root, a, CONTROL[a])[0]
        for i, (kind, label, m, mc, expect) in enumerate(mutants(c, control)):
            d = out / a / n / f'{i:03d}'
            d.mkdir(parents=True, exist_ok=True)
            for prefix, case in (('', m), ('control.', mc)):
                if case is None:
                    continue
                (d / f'{prefix}stdout.jsonl').write_text(''.join(json.dumps(f, ensure_ascii=False) + '\n' for f in case.stdout))
                if case.rollout is not None:
                    (d / f'{prefix}rollout.jsonl').write_text(case.rollout_text if case.rollout_text is not None else
                                                         ''.join(json.dumps(f, ensure_ascii=False) + '\n' for f in case.rollout))
                if case.requests is not None:
                    (d / f'{prefix}stdin.jsonl').write_text(''.join(json.dumps(f, ensure_ascii=False) + '\n' for f in case.requests))
                (d / f'{prefix}observations.json').write_text(json.dumps(case.observations, ensure_ascii=False) + '\n')
                (d / f'{prefix}diff.json').write_text(json.dumps({'diff': case.diff, 'exit_code': case.exit_code,
                                                                  'session_arg': case.session_arg, 'token_sha256': case.token_sha256,
                                                                  'paths': case.paths}) + '\n')
            verdict = round_verdict(m, mc)[0]
            (d / 'expect.json').write_text(json.dumps({'kind': kind, 'label': label, 'expect': expect, 'prototype_verdict': verdict}) + '\n')


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--excerpts', type=Path, default=HERE / 'excerpts')
    ap.add_argument('--root', type=Path, default=HERE.parents[2])
    ap.add_argument('--json', type=Path)
    ap.add_argument('--md', type=Path)
    ap.add_argument('--emit', type=Path, help='write every generated variant with its expected verdict class (M2-T20 acceptance fixtures)')
    args = ap.parse_args()
    report = run(args.excerpts, args.root)
    if args.emit:
        emit(args.excerpts, args.root, args.emit)
    if args.json:
        args.json.write_text(json.dumps(report, ensure_ascii=False, indent=1, sort_keys=True) + '\n')
    if args.md:
        args.md.write_text(markdown(report))
    if not args.json and not args.md:
        print(markdown(report))
    for m in report['mismatches'] + report['defects']:
        print(f'DEFECT {m}', file=sys.stderr)
    return 1 if report['mismatches'] or report['defects'] else 0


if __name__ == '__main__':
    sys.exit(main())

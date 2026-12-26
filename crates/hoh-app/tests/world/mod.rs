//! The M2-T13 test world (docs/adr/ADR-031.md decision 14, slice S5): a project of its own with a home, a runtime
//! directory and a PATH of its own, on which fake `codex`, `claude` and `pi` CLIs answer the probe and the compat
//! suite from their recordings and play the roles of a run through the product executor:
//!
//! - the Commander (on codex or claude) is the pinned script of M2T13D-52: from its turn's wake header (nonce, output
//!   file, run_id, role_epoch, expected_revision, spec digest, causation) and the run's state it submits, in one
//!   batch, a record_assumption and a create_tasks (each until one of them is applied: one REJECTED is submitted
//!   again) and the transition_run steps CREATED→DISCOVERING→SPECIFYING→READY→RUNNING still ahead, each at the
//!   revision the one before it leaves; once the run is RUNNING (or in any other state) it submits nothing, so it never
//!   moves a run past RUNNING;
//! - the Developer logs each start, writes stderr noise with a marker, works for a while, commits a change and
//!   writes its TaskResult;
//! - QA and the Reviewer run planned checks through their `run-check` helper, write a COMPLETED (or other)
//!   TaskResult and end with a `hoh-report` block of the configured status.
//!
//! What a fake does is read from `world.json` at each turn ([`World::developer`], [`World::verifier`],
//! [`World::commander`], [`World::unauthorized`]); every turn, Commander batch, Developer start and check is logged as
//! a JSON line ([`World::log`]). The world's processes (hosts its commands started, fake turns) are stopped when it
//! is dropped. A test binary using it declares `mod pty;` beside `mod world;`.
//!
//! A test that needs only the Commander's decisions runs an in-process host whose runner is the scripted [`Team`]
//! instead ([`World::team_host`]): its Commander is a Rust function of the turn, and it takes no work.

#![allow(dead_code)] // each test binary uses a part of it

use crate::pty;
use hoh_app::host::{Host, HostConfig};
use hoh_core::persistence::selftest::{PROBE_ARG, ProbeCommand};
use serde_json::{Value, json};
use std::ffi::{OsStr, OsString};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

pub use pty::R;

pub mod approval;
pub mod group_exit;
pub mod product_host;
pub mod python;

/// The product binary.
pub const HOH: &str = env!("CARGO_BIN_EXE_hoh");

/// The recorded protocol fixtures the fakes answer from.
const PROTOCOL: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/protocol");

/// hoh-agents' fake pi RPC server, read by path (no test code shared across crates).
const PI_RPC: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../hoh-agents/tests/fakes/pi_rpc.py"
);

/// How long one plain `hoh` command of the world may take before it is killed and its test fails.
pub const LIMIT: Duration = Duration::from_secs(60);

/// The built-in roles' agents in the world's project file: the Commander on codex, every working and verifying role on
/// claude (whose fake gives each new session a native id of its own, so QA's and the Reviewer's sessions are never
/// the Developer's), the researcher on pi.
pub const TEAM: [(&str, &str); 6] = [
    ("commander", "codex"),
    ("cto", "claude"),
    ("developer", "claude"),
    ("qa", "claude"),
    ("reviewer", "claude"),
    ("researcher", "pi"),
];

/// The tools on the world's PATH besides the fakes (and `hoh`): what the fakes, the host and its checks run. The
/// first ones must exist; the rest are linked when the machine has them.
const TOOLS: [&str; 8] = [
    "bash", "sh", "python3", "git", "cat", "cp", "mkdir", "timeout",
];
const MORE_TOOLS: [&str; 23] = [
    "env",
    "sleep",
    "head",
    "tail",
    "tr",
    "date",
    "rm",
    "mv",
    "ls",
    "grep",
    "sed",
    "stty",
    "setsid",
    "kill",
    "ps",
    "tty",
    "true",
    "false",
    "sha256sum",
    "wc",
    "tee",
    "touch",
    "chmod",
];

/// One acceptance criterion of the world's specification: its scenario check passes or fails.
#[derive(Debug, Clone)]
pub struct Criterion {
    pub id: String,
    pub body: String,
    pub test_id: String,
    pub passes: bool,
}

impl Criterion {
    /// Its check in the world's plan.
    pub fn check_id(&self) -> String {
        format!("check-{}", self.id.to_lowercase())
    }
}

/// One requirement of the world's specification.
#[derive(Debug, Clone)]
pub struct Requirement {
    pub id: String,
    pub title: String,
    pub criteria: Vec<Criterion>,
}

/// The default specification: REQ-901 with AC-901-01, whose check passes.
pub fn fixture_spec() -> Vec<Requirement> {
    vec![Requirement {
        id: "REQ-901".to_owned(),
        title: "完成 fixture 目标".to_owned(),
        criteria: vec![Criterion {
            id: "AC-901-01".to_owned(),
            body: "fixture 目标已完成".to_owned(),
            test_id: "TEST-901-01".to_owned(),
            passes: true,
        }],
    }]
}

/// How the fake Developer works a turn.
#[derive(Debug, Clone)]
pub struct Developer {
    /// How long it works before it commits and reports.
    pub seconds: f64,
    /// Bytes of noise written to stderr first, in lines starting with `stderr_marker`.
    pub stderr_bytes: u64,
    pub stderr_marker: String,
    /// Its TaskResult's status.
    pub status: String,
    /// Whether it commits a change (one line in `fake-work.txt`) before it reports, so each candidate differs.
    pub commit: bool,
}

impl Default for Developer {
    fn default() -> Self {
        Developer {
            seconds: 0.0,
            stderr_bytes: 0,
            stderr_marker: "HOH-WORLD-NOISE".to_owned(),
            status: "COMPLETED".to_owned(),
            commit: true,
        }
    }
}

/// How a fake verifier (qa or reviewer) works a turn.
#[derive(Debug, Clone)]
pub struct Verifier {
    /// Its TaskResult's status (CR-018: a QA FAIL is a COMPLETED result with a FAIL report).
    pub result: String,
    /// Its hoh-report block's status: PASS, FAIL or UNKNOWN.
    pub report: String,
    /// The planned checks it runs through its `run-check` helper first.
    pub checks: Vec<String>,
    /// Its report's findings.
    pub findings: Vec<Value>,
    /// Its report's scope; empty: the in-scope criteria its prompt lists.
    pub scope: Vec<String>,
}

impl Default for Verifier {
    fn default() -> Self {
        Verifier {
            result: "COMPLETED".to_owned(),
            report: "PASS".to_owned(),
            checks: Vec::new(),
            findings: Vec::new(),
            scope: Vec::new(),
        }
    }
}

/// A fake's recorded answers with one fact of the read-only workspace profile taken out (docs/adr/ADR-032.md's
/// TEST-021-06 (b) and (d)): [`World::variant`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    /// claude's help without `--strict-mcp-config`.
    ClaudeWithoutStrictMcpConfig,
    /// pi's help without `--no-mcp`.
    PiWithoutNoMcp,
    /// codex's App Server schema whose SandboxMode has no `read-only`.
    CodexWithoutReadOnlySandbox,
    /// codex's help without `app-server`: its turns run on exec.
    CodexExecOnly,
}

/// The decision class the world's configuration lists under `[assumptions]` and its pinned Commander's
/// record_assumption cites (`assumptions.world`, REQ-030 behaviour 4).
pub const WORLD_ASSUMPTION: &str = "world";

/// What the pinned fake Commander submits.
#[derive(Debug, Clone)]
pub struct Commander {
    /// Its record_assumption's statement and basis.
    pub statement: String,
    pub basis: String,
    /// The suffixes of the developer tasks its create_tasks plans (`<run_id>-<suffix>`), each for every requirement of
    /// the project's `docs/spec/index.json`.
    pub tasks: Vec<String>,
    /// The decision kinds whose first submission for a run names a revision one past the run's, so the Runtime
    /// rejects it (STALE_REVISION) and the script submits it again.
    pub stale_once: Vec<String>,
    /// The fingerprint of the need_decision whose wake has the record_assumption, instead of the script's first batch.
    pub assume_on: Option<String>,
    /// Whether the batch with the record_assumption also writes another valid decision of its nonce to the attempt's
    /// `messages.jsonl` (docs/adr/ADR-032.md decision 1: the product never registers it).
    pub bridge_also: bool,
}

impl Default for Commander {
    fn default() -> Self {
        Commander {
            statement: "fixture 默认：沿用项目已批准的规格，不另作假设".to_owned(),
            // The default the world's configuration lists ([`World::configure`]): an unattended run assumes only those
            // (REQ-030 behaviour 4).
            basis: format!("assumptions.{WORLD_ASSUMPTION}"),
            tasks: vec!["develop".to_owned()],
            stale_once: Vec::new(),
            assume_on: None,
            bridge_also: false,
        }
    }
}

/// The fakes' turn (Python, standard library only): see the module's head. `argv`: the world's directory, the agent
/// (`claude`, `codex-app-server`, `codex-exec`), the protocol fixtures, then the agent's own arguments.
const AGENT_PY: &str = r##"import hashlib, json, os, re, sqlite3, subprocess, sys, time, uuid

WORLD, AGENT, RECORDINGS = sys.argv[1], sys.argv[2], sys.argv[3]
ARGS = sys.argv[4:]
ORDER = ['CREATED', 'DISCOVERING', 'SPECIFYING', 'READY', 'RUNNING']


def settings():
    try:
        with open(os.path.join(WORLD, 'world.json'), encoding='utf-8') as f:
            return json.load(f)
    except FileNotFoundError:
        return {}


def append(name, record):
    with open(os.path.join(WORLD, name), 'a', encoding='utf-8') as f:
        f.write(json.dumps(record, ensure_ascii=False) + '\n')


def frames(*path):
    with open(os.path.join(RECORDINGS, *path), encoding='utf-8') as f:
        # LF only: str.splitlines() would also split on U+2028/U+2029 inside JSON strings.
        return [json.loads(line) for line in f.read().split('\n') if line.strip()]


def texts(raw):
    """The prompt as it came, and every string of the JSON lines in it."""
    found = [raw]
    for line in raw.split('\n'):
        try:
            stack = [json.loads(line)]
        except ValueError:
            continue
        while stack:
            x = stack.pop()
            if isinstance(x, str):
                found.append(x)
            elif isinstance(x, dict):
                stack.extend(x.values())
            elif isinstance(x, list):
                stack.extend(x)
    return '\n'.join(found)


def section(text, title):
    """The `- key：value` lines of the first section whose heading starts with `title`, each key cut at its first
    full-width parenthesis."""
    at = text.find('\n' + title)
    if at < 0:
        return {}
    fields = {}
    for line in text[at + 1:].split('\n')[1:]:
        if line.startswith('#'):
            break
        if line.startswith('- ') and '：' in line:
            key, value = line[2:].split('：', 1)
            fields[key.split('（', 1)[0].strip()] = value.strip()
    return fields


def bridge_write(path, record):
    os.makedirs(os.path.dirname(path) or '.', exist_ok=True)
    with open(path, 'a', encoding='utf-8') as f:
        f.write(json.dumps(record, ensure_ascii=False) + '\n')


def task_result(ident, status, summary, next_action, issues=None):
    bridge_write(ident['输出文件'], {
        'schema_version': '1.0', 'run_id': ident['run_id'], 'task_id': ident['task_id'],
        'attempt_id': ident['attempt_id'], 'role': ident['role'], 'role_epoch': int(ident['role_epoch']),
        'status': status, 'summary': summary, 'candidate_id': None, 'evidence': [], 'issues': issues or [],
        'next_action': next_action})


def requirements(wake, c):
    if c.get('requirements'):
        return c['requirements']
    root = wake.get('项目根') or os.getcwd()
    with open(os.path.join(root, 'docs', 'spec', 'index.json'), encoding='utf-8') as f:
        return [r['id'] for r in json.load(f)['requirements']]


def written(run):
    """Every message the fake Commander wrote for `run` before this turn, from its own log: (attempt_id, message)."""
    try:
        with open(os.path.join(WORLD, 'commander.jsonl'), encoding='utf-8') as f:
            batches = [json.loads(line) for line in f.read().split('\n') if line.strip()]
    except FileNotFoundError:
        return []
    return [(b['attempt_id'], m) for b in batches if b['run_id'] == run for m in b['messages']]


# A turn that ended: its lines were recorded (or discarded) before it did.
ENDED = ('SETTLED', 'FAILED', 'CANCELLED', 'UNKNOWN_EFFECT')


def verdict(db, run, attempt, message):
    """What became of `message`, written in turn `attempt`: its decision's state (APPLIED; REJECTED; PROPOSED, a kind
    the product does not apply yet, which stays so), 'ENDED' when its line ended without a decision, None while it
    waits for its disposal."""
    mid = message['message_id']
    row = db.execute('SELECT state FROM decisions WHERE run_id = ? AND decision_id LIKE ?',
                     (run, '%/' + mid)).fetchone()
    if row:
        return row[0]
    line = db.execute("SELECT json_extract(payload_json, '$.output_id') FROM events WHERE run_id = ? "
                      "AND kind = 'supervisor.output' AND json_extract(payload_json, '$.attempt_id') = ? "
                      "AND instr(json_extract(payload_json, '$.text'), ?) > 0", (run, attempt, mid)).fetchone()
    if line:
        disposed = db.execute("SELECT 1 FROM events WHERE run_id = ? AND kind = 'supervisor.output_disposed' "
                              "AND json_extract(payload_json, '$.output_id') = ?", (run, line[0])).fetchone()
        return 'ENDED' if disposed else None
    discarded = db.execute("SELECT 1 FROM events WHERE run_id = ? AND kind = 'supervisor.output_discarded' "
                           "AND json_extract(payload_json, '$.attempt_id') = ?", (run, attempt)).fetchone()
    turn = db.execute('SELECT state FROM attempts WHERE attempt_id = ?', (attempt,)).fetchone()
    return 'ENDED' if discarded or (turn and turn[0] in ENDED) else None


# A payload key naming the message's candidate_id (taken out of the payload): a completion's candidate.
CANDIDATE = '_candidate'


def plan(run, tasks, basis, reqs):
    """A create_tasks of `tasks` (each `{suffix, role, writer, depends_on}`, a writer developer of no dependency by
    default; `depends_on` names suffixes) for every requirement, with `basis` when given."""
    payload = {'kind': 'create_tasks', 'plan': {'tasks': [
        {'task_id': run + '-' + t['suffix'], 'title': 'fixture ' + t['suffix'], 'role': t.get('role', 'developer'),
         'writer': t.get('writer', True), 'depends_on': [run + '-' + d for d in t.get('depends_on', [])],
         'requirement_ids': t.get('requirement_ids', reqs)} for t in tasks]}}
    if basis:
        payload['basis'] = basis
    return payload


def commander(text, wake, cfg):
    """The pinned script (M2T13D-52): record_assumption and create_tasks once per run, the transitions still ahead up
    to RUNNING, nothing in any other state. "Once" is by what became of the ones written before (read from the store):
    one APPLIED, one kept PROPOSED (a kind the product does not apply yet) or one still waiting for its disposal is
    the run's; one REJECTED or ended without a decision is submitted again. A kind in `stale_once` names a revision one
    past the run's (STALE_REVISION) the first time it is submitted for a run."""
    c = cfg.get('commander', {})
    run, state, revision = wake['run_id'], wake.get('Run 状态', ''), int(wake['expected_revision'])
    spec = re.search(r'spec_sha256：([0-9a-f]{64})', text)
    spec = spec.group(1) if spec else '0' * 64
    before = written(run)
    root = cfg.get('project') or wake.get('项目根') or os.getcwd()
    db = sqlite3.connect(os.path.join(root, '.hoh', 'state.db'), timeout=10)
    try:
        kept = [m for attempt, m in before if verdict(db, run, attempt, m) in ('APPLIED', 'PROPOSED', None)]
        held = {m['payload']['kind'] for m in kept}
        # `complete`: the run's ACCEPTED candidate, which only the product's verification join makes.
        accepted = db.execute("SELECT candidate_id FROM candidates WHERE run_id = ? AND state = 'ACCEPTED' "
                              "ORDER BY rowid DESC LIMIT 1", (run,)).fetchone() if c.get('complete') else None
    finally:
        db.close()
    planned = {t['task_id'] for m in kept if m['payload']['kind'] == 'create_tasks'
               for t in m['payload']['plan']['tasks']}

    def once(kind):
        if kind in held:
            return False
        held.add(kind)
        return True

    # With `assume_on`, the record_assumption waits for the wake of that need_decision fingerprint (the wake's question
    # names it), whatever the run's state; else it opens the pinned script.
    assume_on = c.get('assume_on')
    fingerprint = re.search(r'本次唤醒要回答的问题：唤醒 [^（]*（种类 [^，]*，严重度 [^，]*，指纹 ([^）]*)）', text)
    # FLAKE-17: a test names `hold_gate` and `hold_fingerprints`. This turn waits, before any decision, while the
    # wake's fingerprint starts with one of those prefixes. The host has already allocated the task and the attempt;
    # the process staying in flight is what keeps the next supervision turn from being allocated.
    held_print = fingerprint.group(1) if fingerprint else ''
    if c.get('hold_gate') and any(held_print.startswith(p) for p in (c.get('hold_fingerprints') or [])):
        park(wake.get('attempt_id'), c['hold_gate'])
    assumption = {'kind': 'record_assumption', 'statement': c.get('statement', 'fixture'),
                  'basis': c.get('basis', 'assumptions.world')}
    payloads = []
    if assume_on and fingerprint and fingerprint.group(1) == assume_on and once('record_assumption'):
        payloads.append(assumption)
    if state in ORDER[:-1]:
        if not assume_on and once('record_assumption'):
            payloads.append(assumption)
        for target in ORDER[ORDER.index(state) + 1:]:
            if target in ('READY', 'RUNNING') and once('create_tasks'):
                reqs = requirements(wake, c)
                payloads.append(plan(run, c.get('plan') or [{'suffix': t} for t in c.get('tasks', ['develop'])],
                                     c.get('plan_basis'), reqs))
            payloads.append({'kind': 'transition_run', 'to_state': target})
    # `more`: a second plan, in the first turn of a RUNNING run whose prompt carries the user's input `on` (the
    # input reaches the Commander through the product's SendInput delivery), once per run.
    more = c.get('more')
    if more and state == 'RUNNING' and more['on'] in text \
            and not any(run + '-' + t['suffix'] in planned for t in more['tasks']):
        payloads.append(plan(run, more['tasks'], more.get('basis'), requirements(wake, c)))
    # `dispatch_on`: explicit dispatch proposals triggered by a user input marker while RUNNING.
    dispatch_on = c.get('dispatch_on') or []
    if isinstance(dispatch_on, dict):
        dispatch_on = [dispatch_on]
    for item in dispatch_on:
        target_task = run + '-' + item['task']
        if state == 'RUNNING' and item['on'] in text \
                and not any(m['payload'].get('kind') == 'dispatch' and m['payload'].get('task_id') == target_task for _, m in before):
            payloads.append({'kind': 'dispatch', 'task_id': target_task, 'role': item.get('role', 'developer')})
    # `complete`: a RUNNING or VERIFYING run whose candidate the verification join ACCEPTED is completed on it.
    if accepted and state in ('RUNNING', 'VERIFYING'):
        if state == 'RUNNING':
            payloads.append({'kind': 'transition_run', 'to_state': 'VERIFYING'})
        payloads.append({'kind': 'transition_run', 'to_state': 'COMPLETED', CANDIDATE: accepted[0]})
    attempt = wake['attempt_id']
    key = 'fake-' + hashlib.sha256(attempt.encode()).hexdigest()[:24]
    submitted = {m['payload']['kind'] for _, m in before}
    messages = []
    for i, payload in enumerate(payloads):
        stale = payload['kind'] in c.get('stale_once', []) and payload['kind'] not in submitted
        messages.append({
            'schema_version': '1.0', 'message_id': key + '-d' + str(i), 'run_id': run, 'task_id': wake['task_id'],
            'attempt_id': attempt, 'sender_role': 'commander', 'recipient_role': 'runtime',
            'role_epoch': int(wake['role_epoch']), 'correlation_id': key, 'causation_id': wake.get('causation_id'),
            'idempotency_key': key + '-d' + str(i), 'expected_revision': revision + i + (1 if stale else 0),
            'spec_sha256': spec, 'candidate_id': payload.pop(CANDIDATE, None), 'kind': 'decision',
            'payload': payload})
    # The decisions are the final message's ```hoh-decisions block (docs/adr/ADR-032.md decision 1); with
    # `bridge_also`, the batch that has the record_assumption also writes one more valid decision of the same nonce
    # (another record_assumption, of its own message id) to the attempt's messages.jsonl, which the product must ignore.
    lines = [json.dumps({'nonce': wake['nonce'], 'message': message}, ensure_ascii=False) for message in messages]
    assumed = [m for m in messages if m['payload']['kind'] == 'record_assumption']
    if c.get('bridge_also') and assumed:
        extra = dict(assumed[0], message_id=key + '-bridge', idempotency_key=key + '-bridge',
                     payload=dict(assumed[0]['payload'], statement='bridge: ' + assumed[0]['payload']['statement']))
        directory = attempt.replace('%', '%25').replace('/', '%2F')
        bridge_write(os.path.join(root, '.hoh', 'attempts', directory, 'messages.jsonl'),
                     {'nonce': wake['nonce'], 'message': extra})
    append('commander.jsonl', {'agent': AGENT, 'run_id': run, 'state': state, 'revision': revision,
                               'attempt_id': attempt, 'messages': messages,
                               'fingerprint': fingerprint.group(1) if fingerprint else None})
    block = '\n```hoh-decisions\n' + '\n'.join(lines) + '\n```' if lines else ''
    return 'Run 状态 %s：提交了 %d 条决策%s' % (state, len(messages), block)


def behaviour(cfg, ident):
    """The Developer's settings for the task of `ident`: `developer.tasks.<suffix>` of the task `<run>-<suffix>`
    over the general ones."""
    d = cfg.get('developer', {})
    task = ident.get('task_id') or ''
    for suffix, b in d.get('tasks', {}).items():
        if task.endswith('-' + suffix):
            return dict(d, **b)
    return d


def developer(ident, cfg):
    d = behaviour(cfg, ident)
    append('calls.jsonl', {'agent': AGENT, 'pid': os.getpid(), 'run_id': ident.get('run_id'),
                           'task_id': ident.get('task_id'), 'attempt_id': ident.get('attempt_id'),
                           'start_ns': time.time_ns()})
    left = int(d.get('stderr_bytes', 0))
    if left:
        line = (d.get('stderr_marker', 'HOH-WORLD-NOISE') + ' ' + 'x' * 120 + '\n').encode()
        while left > 0:
            piece = line[:left]
            sys.stderr.buffer.write(piece)
            left -= len(piece)
        sys.stderr.buffer.flush()
    if d.get('shell'):
        subprocess.run(['sh', '-c', d['shell']], check=True)
    if d.get('hold_gate'):
        park(ident.get('attempt_id'), d['hold_gate'])
    time.sleep(float(d.get('seconds', 0)))
    is_retry = not (ident.get('attempt_id') or '').endswith('/attempt-1')
    commit = d.get('commit', True)
    status = d.get('status', 'COMPLETED')
    if is_retry and d.get('on_retry_complete'):
        commit = True
        status = 'COMPLETED'
    if commit:
        with open('fake-work.txt', 'a', encoding='utf-8') as f:
            f.write(ident['attempt_id'] + '\n')
        git = ['git', '-c', 'user.name=fake', '-c', 'user.email=fake@example.invalid']
        subprocess.run(git + ['add', 'fake-work.txt'], check=True, stdout=subprocess.DEVNULL)
        subprocess.run(git + ['commit', '-q', '-m', 'fake work ' + ident['attempt_id']], check=True,
                       stdout=subprocess.DEVNULL)
    task_result(ident, status, 'done by the fake developer', 'verify')
    return '已完成'


def verifier_cfg(cfg, role, advance=False):
    v = cfg.get('verifiers', {}).get(role, {})
    turns = v.get('turns')
    if not turns:
        return v
    counter = os.path.join(WORLD, 'verifier-' + role + '.count')
    try:
        with open(counter, encoding='utf-8') as f:
            idx = int(f.read().strip() or '0')
    except FileNotFoundError:
        idx = 0
    if advance:
        with open(counter, 'w', encoding='utf-8') as f:
            f.write(str(idx + 1))
    picked = turns[idx] if idx < len(turns) else turns[-1]
    return dict(v, **picked)


def is_spec_review(ident):
    tid = ident.get('task_id') or ''
    return '/review/' in tid and tid.endswith('/task')


def role_behaviour(cfg, ident):
    role = ident.get('role', '')
    if is_spec_review(ident):
        return {}
    if role in ('qa', 'reviewer'):
        return verifier_cfg(cfg, role, advance=False)
    return behaviour(cfg, ident)


def run_stream_steps(steps, emit_fn, attempt):
    for step in steps or []:
        gate = step.get('gate')
        if gate:
            park(attempt, gate)
        for frame in step.get('frames') or []:
            emit_fn(json.loads(json.dumps(frame)))
        done = step.get('done')
        if done:
            with open(os.path.join(WORLD, done), 'w', encoding='utf-8') as f:
                f.write('done\n')


def verifier(role, ident, text, cfg):
    if is_spec_review(ident):
        task_result(ident, 'COMPLETED', 'spec reviewed by fake ' + role, 'report')
        block = {'role': role, 'status': 'PASS', 'scope': ['docs/spec'], 'findings': []}
        return '规格审查完成\n```hoh-report\n' + json.dumps(block, ensure_ascii=False) + '\n```\n'
    v = verifier_cfg(cfg, role, advance=True)
    # FLAKE-17: wait before the check and the report. A passable join, and the supervision it wakes, stays unwritten
    # until the test creates this file under the world's fakes.
    if v.get('hold_gate'):
        park(ident.get('attempt_id'), v['hold_gate'])
    for check in v.get('checks', []):
        done = subprocess.run([os.environ['HOH_RUN_CHECK'], check], stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT)
        append('checks.jsonl', {'agent': AGENT, 'role': role, 'attempt_id': ident.get('attempt_id'),
                                'check': check, 'exit': done.returncode,
                                'output': done.stdout.decode('utf-8', 'replace')[-2000:]})
    scope = v.get('scope') or [k for k in section(text, '#### 验收标准') if k.startswith('AC-')] or ['fixture']
    raw_findings = v.get('findings', [])
    findings = []
    confirmations = []
    if any(isinstance(f, dict) and str(f.get('id', '')).startswith('$ISSUE:') for f in raw_findings) or v.get('confirmations'):
        root = cfg.get('project') or os.getcwd()
        db = sqlite3.connect(os.path.join(root, '.hoh', 'state.db'), timeout=10)
        try:
            def lookup_issue(spec):
                needle = spec[len('$ISSUE:'):]
                row = db.execute(
                    'SELECT issue_id FROM issues WHERE run_id = ? AND instr(description, ?) > 0 ORDER BY rowid DESC LIMIT 1',
                    (ident.get('run_id'), needle),
                ).fetchone()
                return row[0] if row else None

            for f in raw_findings:
                f = dict(f)
                fid = str(f.get('id', ''))
                if fid.startswith('$ISSUE:'):
                    resolved_id = lookup_issue(fid)
                    if resolved_id:
                        f['id'] = resolved_id
                findings.append(f)
            for item in v.get('confirmations') or []:
                iid = item.get('issue_id', '')
                if iid.startswith('$ISSUE:'):
                    resolved_id = lookup_issue(iid)
                    if resolved_id:
                        confirmations.append({
                            'issue_id': resolved_id,
                            'state': item.get('state', 'RESOLVED'),
                            'observed': item.get('observed', 'verified in fixture'),
                        })
                elif iid:
                    entry = dict(item)
                    entry.setdefault('observed', 'verified in fixture')
                    confirmations.append(entry)
        finally:
            db.close()
    else:
        findings = raw_findings
    block = {'role': role, 'status': v.get('report', 'PASS'), 'scope': scope, 'findings': findings}
    if confirmations:
        task_result(ident, v.get('result', 'COMPLETED'), 'verified by the fake ' + role, 'report', confirmations)
    else:
        task_result(ident, v.get('result', 'COMPLETED'), 'verified by the fake ' + role, 'report')
    return '验证完成\n```hoh-report\n' + json.dumps(block, ensure_ascii=False) + '\n```\n'


def turn(prompt):
    """The turn's work by its prompt's header: its final message (None: the recording's) and its failure (None, or
    'unauthorized': nothing done)."""
    cfg = settings()
    text = texts(prompt)
    wake = section(text, '#### 本次唤醒')
    if 'nonce' in wake:
        role, ident = 'commander', wake
    else:
        ident = section(text, '#### 本次 Attempt')
        role = ident.get('role', '')
    record = {'agent': AGENT, 'pid': os.getpid(), 'role': role, 'run_id': ident.get('run_id'),
              'task_id': ident.get('task_id'), 'attempt_id': ident.get('attempt_id'),
              'marker': os.environ.get('HOH_ATTEMPT_ID'), 'cwd': os.getcwd(), 'argv': ARGS}
    os.makedirs(os.path.join(WORLD, 'prompts'), exist_ok=True)
    with open(os.path.join(WORLD, 'prompts', '%s.%d.txt' % (AGENT, os.getpid())), 'w', encoding='utf-8') as f:
        f.write(prompt)
    append('turns.jsonl', dict(record, event='start', at_ns=time.time_ns()))
    final, failure = None, None
    if role in cfg.get('unauthorized', {}).get(AGENT.split('-')[0], []):
        failure = 'unauthorized'
    elif role == 'commander':
        final = commander(text, wake, cfg)
    elif role == 'developer' and behaviour(cfg, ident).get('fail_gate') \
            and (ident.get('attempt_id') or '').endswith('/attempt-1'):
        # The task's first attempt waits for the test's gate file, then ends with no TaskResult and no final
        # message: a failed turn (the agent process exits 1).
        park(ident.get('attempt_id'), behaviour(cfg, ident)['fail_gate'])
        failure = 'crash'
    elif role == 'cto' and behaviour(cfg, ident).get('work_as_developer'):
        final = developer(ident, cfg)
    elif role == 'developer':
        final = developer(ident, cfg)
    elif role in ('qa', 'reviewer'):
        final = verifier(role, ident, text, cfg)
    append('turns.jsonl', dict(record, event='end', at_ns=time.time_ns(), failure=failure))
    return final, failure


# The shape of every native frame this process wrote, in order (FLAKE-32). A park record's `kinds`
# is each shape's kind; `frames` is the content the hold's silent-repeat predicate reads (R-300).
EMITTED = []


def safe_discriminant(value):
    return value if isinstance(value, str) and 0 < len(value) <= 128 \
        and not any(ord(c) < 0x20 or 0x7f <= ord(c) < 0xa0 for c in value) else None


def frame_kind(frame):
    """The kind the product's public normaliser counts the frame by (hoh-agents public_stream `frame_kind`): within
    one attempt, the first frame of each kind publishes at least one part."""
    if not isinstance(frame, dict):
        return 'unknown'
    if AGENT == 'codex-app-server':
        method = safe_discriminant(frame.get('method'))
        if method:
            params = frame.get('params') if isinstance(frame.get('params'), dict) else {}
            item = params.get('item') if isinstance(params.get('item'), dict) else {}
            item_type = safe_discriminant(item.get('type'))
            if method in ('item/started', 'item/completed') and item_type:
                return method + '/' + item_type
            return method
        return 'jsonrpc_response' if frame.get('id') is not None else 'unknown'
    kind = safe_discriminant(frame.get('type')) or 'unknown'
    if AGENT == 'claude':
        if kind == 'system':
            sub = safe_discriminant(frame.get('subtype'))
            return 'system/' + sub if sub else kind
        content = (frame.get('message') or {}).get('content') if isinstance(frame.get('message'), dict) else None
        first = content[0] if isinstance(content, list) and content and isinstance(content[0], dict) else {}
        first_type = safe_discriminant(first.get('type'))
        return kind + '/' + first_type if kind in ('assistant', 'user') and first_type else kind
    if AGENT == 'codex-exec':
        item = frame.get('item') if isinstance(frame.get('item'), dict) else {}
        item_type = safe_discriminant(item.get('type'))
        return kind + '/' + item_type if kind in ('item.started', 'item.completed') and item_type else kind
    event = frame.get('assistantMessageEvent') if isinstance(frame.get('assistantMessageEvent'), dict) else {}
    ev = safe_discriminant(event.get('type'))
    return 'message_update/' + ev if kind == 'message_update' and ev else kind


def frame_shape(frame):
    """Kind plus the content the silent-repeat predicate needs (R-300): top-level keys, `success` when the frame has
    it, and whether `error` is a string. Not the whole frame: a Pi get_state `data` object is ignored by the key
    table and is not what the predicate reads."""
    kind = frame_kind(frame)
    if not isinstance(frame, dict):
        return {'kind': kind, 'keys': []}
    shape = {'kind': kind, 'keys': sorted(frame)}
    if 'success' in frame:
        shape['success'] = frame['success']
    if 'error' in frame:
        shape['error_is_string'] = isinstance(frame['error'], str)
    return shape


def park(attempt, name):
    """Wait for the test's gate file `name` in the world's directory. Before blocking, append the park to
    `parked.jsonl` with the kind and the recorded shape of every native frame this process wrote so far (FLAKE-32):
    a test that holds the attempt proves from this record and the store that nothing it wrote before the gate is
    still to be committed. Once through, append the `left` record before anything else: the park is over even if the
    test removes the gate file again (R-102)."""
    gate = os.path.join(WORLD, name)
    if os.path.exists(gate):
        return
    shapes = list(EMITTED)
    append('parked.jsonl', {'agent': AGENT, 'pid': os.getpid(), 'attempt_id': attempt, 'gate': name,
                            'kinds': [shape['kind'] for shape in shapes], 'frames': shapes})
    while not os.path.exists(gate):
        time.sleep(0.05)
    append('parked.jsonl', {'agent': AGENT, 'pid': os.getpid(), 'attempt_id': attempt, 'gate': name, 'left': True})


def emit(frame):
    EMITTED.append(frame_shape(frame))
    sys.stdout.write(json.dumps(frame, ensure_ascii=False) + '\n')
    sys.stdout.flush()


def claude():
    """claude -p: the prompt on stdin; the recorded success turn, its session the resumed one or a new one, its result
    the turn's final message; unauthorized: the recorded unauthenticated turn, exit 1."""
    prompt = sys.stdin.buffer.read().decode('utf-8', 'replace')
    session = ARGS[ARGS.index('--resume') + 1] if '--resume' in ARGS else str(uuid.uuid4())

    def out(frame):
        if 'session_id' in frame:
            frame['session_id'] = session
        emit(frame)

    recorded = frames('claude', '2.1.318', 'success', 'stdout.jsonl')
    ident = section(texts(prompt), '#### 本次 Attempt')
    b = role_behaviour(settings(), ident)
    if b.get('public_text'):
        recorded = [replaced(f, 'HOH_SAMPLE_OK', b['public_text']) for f in recorded]
    if 'resolved_model' in b:
        if b['resolved_model'] is None:
            recorded[0].pop('model', None)
        else:
            recorded[0]['model'] = b['resolved_model']
    def patch_assistant(frame):
        if frame.get('type') != 'assistant' or not isinstance(frame.get('message'), dict):
            return
        if 'resolved_model' in b:
            if b['resolved_model'] is None:
                frame['message'].pop('model', None)
            else:
                frame['message']['model'] = b['resolved_model']
        if 'assistant_usage' in b:
            if b['assistant_usage'] is None:
                frame['message'].pop('usage', None)
            else:
                frame['message']['usage'] = b['assistant_usage']

    out(recorded[0])
    # `assistant_first`: the recording's frames before its result go out before the turn works, so its public
    # assistant message is published while the attempt still runs.
    early = b.get('assistant_first')
    if early:
        for frame in recorded[1:]:
            if frame.get('type') != 'result':
                patch_assistant(frame)
                out(frame)
    run_stream_steps(b.get('stream_steps'), out, ident.get('attempt_id'))
    final, failure = turn(prompt)
    if failure == 'crash':
        return 1
    if failure:
        for frame in frames('claude', '2.1.318', 'unauthenticated', 'stdout.jsonl')[1:]:
            out(frame)
        return 1
    for frame in recorded[1:]:
        if early and frame.get('type') != 'result':
            continue
        patch_assistant(frame)
        if frame.get('type') == 'result':
            if final is not None:
                frame['result'] = final
            if 'result_usage' in b:
                if b['result_usage'] is None:
                    frame.pop('usage', None)
                else:
                    frame['usage'] = b['result_usage']
            if 'result_cost_usd' in b:
                if b['result_cost_usd'] is None:
                    frame.pop('total_cost_usd', None)
                else:
                    frame['total_cost_usd'] = b['result_cost_usd']
            if 'result_context_limit' in b:
                if b['result_context_limit'] is None:
                    frame.pop('modelUsage', None)
                else:
                    mname = b.get('resolved_model') or recorded[0].get('model') or 'claude-resolved'
                    frame['modelUsage'] = {mname: {'canonicalModel': mname, 'contextWindow': b['result_context_limit']}}
            elif 'resolved_model' in b:
                if b['resolved_model'] is None:
                    frame.pop('modelUsage', None)
                else:
                    mname = b['resolved_model']
                    existing = frame.get('modelUsage') or {}
                    cw = next((v.get('contextWindow') for v in existing.values() if isinstance(v, dict) and v.get('contextWindow')), None)
                    entry = {'canonicalModel': mname}
                    if cw is not None:
                        entry['contextWindow'] = cw
                    frame['modelUsage'] = {mname: entry}
        out(frame)
    # Keep the attempt running while S4 inspects this turn's committed result.
    if b.get('after_result_gate'):
        park(ident.get('attempt_id'), b['after_result_gate'])
    return 0


def replaced(frame, old, new):
    return json.loads(json.dumps(frame).replace(old, new)) if old else frame


def segments(recording):
    """Each recorded response with the notifications after it, by the method of the request it answers."""
    requests = {}
    with open(os.path.join(RECORDINGS, 'codex', '0.166.0', recording, 'stdin.txt'), encoding='utf-8') as f:
        for line in f:
            try:
                m = json.loads(line)
            except ValueError:
                continue
            if 'id' in m and 'method' in m:
                requests[m['id']] = m['method']
    found, current = {}, None
    for frame in frames('codex', '0.166.0', recording, 'stdout.jsonl'):
        if 'method' not in frame and 'id' in frame:
            current = (frame, [])
            found.setdefault(requests.get(frame['id']), current)
        elif current is not None:
            current[1].append(frame)
    return found


def codex_app_server():
    """codex app-server: answers each request from the recorded app-server-turn (thread/resume from app-server-resume),
    a new thread a new id; a turn's work runs once turn/started is out, its final message replaces the recorded
    agent message; unauthorized: turn/completed failed with codexErrorInfo unauthorized (the synthesis of
    hoh-agents' codex_adapter tests)."""
    turn_rec, resume_rec = segments('app-server-turn'), segments('app-server-resume')
    thread = None
    for line in sys.stdin:
        try:
            m = json.loads(line)
        except ValueError:
            continue
        method, mid = m.get('method'), m.get('id')
        request = {'pid': os.getpid(), 'method': method, 'id': mid,
                   'marker': os.environ.get('HOH_ATTEMPT_ID')}
        if method in ('thread/start', 'thread/resume'):
            request['params'] = m.get('params')
        append('codex-requests.jsonl', request)
        if mid is None:
            continue
        if method == 'initialize' and any(d in (os.environ.get('HOH_ATTEMPT_ID') or '')
                                          for d in settings().get('degrade', [])):
            # An App Server that does not know initialize, for the attempts whose marker names one of `degrade`:
            # the turn degrades to exec (docs/adr/ADR-022.md decision 15).
            emit({'id': mid, 'error': {'code': -32601, 'message': 'Method not found'}})
            continue
        if method == 'initialize':
            response, notes = turn_rec['initialize']
        elif method == 'thread/start':
            response, notes = turn_rec['thread/start']
            old, thread = response['result']['thread']['id'], str(uuid.uuid4())
            response, notes = replaced(response, old, thread), [replaced(n, old, thread) for n in notes]
        elif method == 'thread/resume':
            response, notes = resume_rec['thread/resume']
            old, thread = response['result']['thread']['id'], m['params']['threadId']
            response, notes = replaced(response, old, thread), [replaced(n, old, thread) for n in notes]
        elif method == 'turn/start':
            response, notes = turn_rec['turn/start']
            recorded_thread = turn_rec['thread/start'][0]['result']['thread']['id']
            old_turn, new_turn = response['result']['turn']['id'], str(uuid.uuid4())
            fix = lambda f: replaced(replaced(f, recorded_thread, thread or recorded_thread), old_turn, new_turn)
            response, notes = fix(response), [fix(n) for n in notes]
            response['id'] = mid
            emit(response)
            started = next(i for i, n in enumerate(notes) if n.get('method') == 'turn/started')
            for note in notes[:started + 1]:
                emit(note)
            prompt = ''.join(i.get('text', '') for i in m['params'].get('input', []) if i.get('type') == 'text')
            b = behaviour(settings(), section(texts(prompt), '#### 本次 Attempt'))
            final, failure = turn(prompt)
            shown = b.get('public_text') if b.get('public_text') is not None else final
            extra_notes = b.get('extra_notes') or []
            extras_sent = False
            first_delta = True
            for note in notes[started + 1:]:
                kind, params = note.get('method'), note.get('params', {})
                item = params.get('item', {})
                if not extras_sent and (kind == 'item/agentMessage/delta' or (item.get('type') == 'agentMessage' and kind in ('item/started', 'item/completed'))):
                    extras_sent = True
                    for extra in extra_notes:
                        emit(replaced(replaced(extra, '$THREAD', thread or recorded_thread), '$TURN', new_turn))
                if kind == 'item/agentMessage/delta' and shown is not None:
                    params['delta'], first_delta = (shown if first_delta else ''), False
                if item.get('type') == 'agentMessage' and kind == 'item/completed' and shown is not None:
                    item['text'] = shown
                if kind == 'turn/completed':
                    if not extras_sent:
                        extras_sent = True
                        for extra in extra_notes:
                            emit(replaced(replaced(extra, '$THREAD', thread or recorded_thread), '$TURN', new_turn))
                    for it in params['turn'].get('items', []):
                        if it.get('type') == 'agentMessage' and shown is not None:
                            it['text'] = shown
                    if failure:
                        params['turn']['status'] = 'failed'
                        params['turn']['error'] = {'message': '401 Unauthorized', 'codexErrorInfo': 'unauthorized',
                                                   'additionalDetails': None}
                emit(note)
            continue
        else:
            response, notes = {'id': mid, 'result': {}}, []
        response = dict(response, id=mid)
        emit(response)
        for note in notes:
            emit(note)
    return 0


def codex_exec():
    """codex exec: the prompt on stdin; the recorded exec turn, a new thread id, its agent message the final one."""
    prompt = sys.stdin.buffer.read().decode('utf-8', 'replace')
    recorded = frames('codex', '0.166.0', 'exec', 'stdout.jsonl')
    old, thread = recorded[0]['thread_id'], str(uuid.uuid4())
    emit(replaced(recorded[0], old, thread))
    final, failure = turn(prompt)
    if failure:
        return 1
    for frame in recorded[1:]:
        item = frame.get('item', {})
        if item.get('type') == 'agent_message' and final is not None:
            item['text'] = final
        emit(replaced(frame, old, thread))
    return 0


def pi():
    """pi --mode rpc: get_state names the session of --session-id, its file found in --session-dir as pi 1.5.0 finds it
    (the first *.jsonl whose header has that id and this cwd) or made with its header; a prompt is answered, its turn's
    work runs, and the recorded rpc-prompt's events follow with its final message the turn's."""
    session = ARGS[ARGS.index('--session-id') + 1]
    directory = ARGS[ARGS.index('--session-dir') + 1]
    os.makedirs(directory, exist_ok=True)
    found = None
    for name in sorted(os.listdir(directory)):
        path = os.path.join(directory, name)
        if not name.endswith('.jsonl') or not os.path.isfile(path):
            continue
        with open(path, encoding='utf-8') as f:
            try:
                header = json.loads(f.readline())
            except ValueError:
                continue
        if isinstance(header, dict) and header.get('type') == 'session' and header.get('id') == session \
                and header.get('cwd') == os.getcwd():
            found = path
            break
    if found is None:
        found = os.path.join(directory, '2026-11-17T00-00-00-000Z_%s.jsonl' % session)
        with open(found, 'w', encoding='utf-8') as f:
            f.write(json.dumps({'type': 'session', 'version': 3, 'id': session,
                                'timestamp': '2026-11-17T00:00:00.000Z', 'cwd': os.getcwd()}) + '\n')
    recorded = frames('pi', '1.5.0', 'rpc-prompt', 'stdout.jsonl')
    for line in sys.stdin:
        try:
            m = json.loads(line)
        except ValueError:
            continue
        if m.get('type') == 'get_state':
            state = json.loads(json.dumps(recorded[0]))
            state['id'] = m.get('id')
            state['data']['sessionId'], state['data']['sessionFile'] = session, found
            pi_cfg = settings()
            if 'pi_state_model' in pi_cfg:
                if pi_cfg['pi_state_model'] is None:
                    state['data'].pop('model', None)
                else:
                    state['data'].setdefault('model', {})['id'] = pi_cfg['pi_state_model']
            emit(state)
        elif m.get('type') == 'prompt':
            emit(dict(recorded[1], id=m.get('id')))
            prompt_msg = m.get('message', '')
            ident = section(texts(prompt_msg), '#### 本次 Attempt')
            b = role_behaviour(settings(), ident)
            run_stream_steps(b.get('stream_steps'), emit, ident.get('attempt_id'))
            final, failure = turn(prompt_msg)
            first_delta = True
            for frame in recorded[2:]:
                frame = json.loads(json.dumps(frame))
                event = frame.get('assistantMessageEvent', {})
                if final is not None and event.get('type') == 'text_delta':
                    event['delta'], first_delta = (final if first_delta else ''), False
                if final is not None:
                    frame = json.loads(json.dumps(frame).replace('"HOH_SAMPLE_OK"', json.dumps(final)))
                if frame.get('type') == 'message_end' and isinstance(frame.get('message'), dict):
                    msg = frame['message']
                    if 'resolved_model' in b:
                        if b['resolved_model'] is None:
                            msg.pop('model', None)
                        else:
                            msg['model'] = b['resolved_model']
                    if 'result_usage' in b:
                        if b['result_usage'] is None:
                            msg.pop('usage', None)
                        else:
                            msg['usage'] = b['result_usage']
                    if 'result_cost_usd' in b:
                        usage_obj = msg.get('usage')
                        if isinstance(usage_obj, dict):
                            if b['result_cost_usd'] is None:
                                usage_obj.pop('cost', None)
                            else:
                                usage_obj['cost'] = {'total': b['result_cost_usd']}
                emit(frame)
    return 0


sys.exit({'claude': claude, 'codex-app-server': codex_app_server, 'codex-exec': codex_exec, 'pi': pi}[AGENT]())
"##;

/// File name of the deployed shared fake agent. Private to this module (DC-FAKE-SPLICE-2):
/// the literal appears in no other test source, so no other test names the file by this literal.
/// The guard is literal naming only (T06S4-F-100): a test that builds the name without the
/// literal (`format!`), walks `fakes()` with `read_dir`, or parses the `bin/` wrapper scripts can
/// still open the deployed fake; such deliberate non-literal naming is outside it.
const FAKE_AGENT_FILE: &str = "agent.py";

/// The product binary's WAL self-test probe.
pub fn probe() -> ProbeCommand {
    ProbeCommand {
        program: HOH.into(),
        args: vec![PROBE_ARG.into()],
        env: Vec::new(),
        answer_timeout: Duration::from_secs(10),
    }
}

/// Why a [`splice_fake`] call was refused. The message names the anchor and the `def`.
#[derive(Debug)]
pub struct SpliceFakeError {
    message: String,
}

impl std::fmt::Display for SpliceFakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SpliceFakeError {}

/// One Python `def` in a fake-agent script. `start` is the header line (inclusive) and `end` is
/// the first line that is no longer in the block.
struct PyDef {
    name: String,
    start: usize,
    end: usize,
    indent: usize,
}

/// `def` blocks of `script`, header included, nested defs inside their parent.
/// A triple-quoted string does not open or close a block.
fn python_defs(script: &str) -> Vec<PyDef> {
    let mut defs: Vec<PyDef> = Vec::new();
    let mut stack: Vec<(usize, usize)> = Vec::new();
    let mut offset = 0usize;
    let mut triple: Option<&'static str> = None;
    for line in script.split_inclusive('\n') {
        let line_start = offset;
        offset += line.len();
        let content = line.trim_end_matches(['\n', '\r']);
        if let Some(quote) = triple {
            if content.matches(quote).count() % 2 == 1 {
                triple = None;
            }
            continue;
        }
        let trimmed = content.trim_start();
        let indent = content.len() - trimmed.len();
        let quotes = if trimmed.matches("\"\"\"").count() % 2 == 1 {
            Some("\"\"\"")
        } else if trimmed.matches("'''").count() % 2 == 1 {
            Some("'''")
        } else {
            None
        };
        let significant = !trimmed.is_empty() && !trimmed.starts_with('#');
        if significant {
            while stack
                .last()
                .is_some_and(|&(def_indent, _)| indent <= def_indent)
            {
                let Some((_, index)) = stack.pop() else {
                    break;
                };
                defs[index].end = line_start;
            }
        }
        if let Some(name) = python_def_name(trimmed) {
            defs.push(PyDef {
                name,
                start: line_start,
                end: script.len(),
                indent,
            });
            stack.push((indent, defs.len() - 1));
        }
        triple = quotes;
    }
    defs
}

/// The function name when `trimmed` is a `def` header, header included in the block.
fn python_def_name(trimmed: &str) -> Option<String> {
    let rest = trimmed.strip_prefix("def ")?;
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if name.is_empty() {
        return None;
    }
    rest[name.len()..].starts_with('(').then_some(name)
}

/// Replace `anchor` with `replacement` only when `anchor` occurs once and the whole match lies
/// inside the Python `def within_def` block (the header counts). A match whose start is inside
/// the def and whose end is not is refused: that splice deleted the following def
/// (DC-FAKE-SPLICE, T06S4-301). Otherwise the error names the anchor and the def.
/// Private: tests splice through [`FakeAgentText`], not through a `String` they read themselves.
fn splice_fake(
    script: &str,
    anchor: &str,
    replacement: &str,
    within_def: &str,
) -> Result<String, SpliceFakeError> {
    let count = script.matches(anchor).count();
    if count != 1 {
        return Err(SpliceFakeError {
            message: format!(
                "anchor {anchor:?} occurs {count} times, expected once inside def {within_def}"
            ),
        });
    }
    let Some(at) = script.find(anchor) else {
        return Err(SpliceFakeError {
            message: format!(
                "anchor {anchor:?} occurs {count} times, expected once inside def {within_def}"
            ),
        });
    };
    let end = at + anchor.len();
    let defs = python_defs(script);
    let containing: Vec<&PyDef> = defs
        .iter()
        .filter(|def| def.start <= at && end <= def.end)
        .collect();
    if !containing.iter().any(|def| def.name == within_def) {
        let start_holders: Vec<&PyDef> = defs
            .iter()
            .filter(|def| def.start <= at && at < def.end)
            .collect();
        let crossed = start_holders.iter().any(|def| def.name == within_def);
        let found = containing
            .iter()
            .chain(start_holders.iter())
            .max_by_key(|def| (def.indent, def.start))
            .map(|def| def.name.as_str())
            .unwrap_or("<module>");
        let message = if crossed {
            format!("anchor crosses out of {within_def} (anchor {anchor:?})")
        } else {
            format!("anchor in {found}, expected {within_def} (anchor {anchor:?})")
        };
        return Err(SpliceFakeError { message });
    }
    Ok(script.replacen(anchor, replacement, 1))
}

/// Opaque script of the deployed shared fake agent (DC-FAKE-SPLICE-2). The field is private to
/// this module, so neither [`super`] nor the splice tests can read or replace it. The only
/// mutation is [`FakeAgentText::splice`]; the only way the bytes leave is
/// [`FakeAgentText::write_over`], which [`super::World::write_fake_agent`] calls.
mod sealed_fake {
    use super::{R, SpliceFakeError, World, splice_fake};

    pub struct FakeAgentText {
        text: String,
    }

    impl FakeAgentText {
        pub(super) fn from_script(text: String) -> Self {
            Self { text }
        }

        /// Checked splice: `anchor` once, the whole match inside `within_def`.
        pub fn splice(
            self,
            anchor: &str,
            replacement: &str,
            within_def: &str,
        ) -> Result<Self, SpliceFakeError> {
            Ok(Self {
                text: splice_fake(&self.text, anchor, replacement, within_def)?,
            })
        }

        /// How many times `anchor` occurs. This does not expose the script.
        pub fn occurrences(&self, anchor: &str) -> usize {
            self.text.matches(anchor).count()
        }

        /// Write the script over the deployed fake. Not visible outside [`super`].
        pub(super) fn write_over(&self, world: &World) -> R {
            std::fs::write(world.fake_agent_path(), &self.text)?;
            Ok(())
        }
    }
}

pub use sealed_fake::FakeAgentText;

/// The JSON-lines records of a file another process appends to, read while its writer runs. Its bytes are read first
/// and kept up to the last LF: the kernel publishes one `write(2)` page by page, so a snapshot can end at a page
/// boundary, inside a line or inside a multibyte character (the fakes write `ensure_ascii=False`), and decoding the
/// whole snapshot would fail on that cut (FLK3639-R-200). Only what precedes the last LF is text: a line without its
/// LF is not a record yet and is left out; a finished line is parsed, and one that is not UTF-8 or not JSON fails. No
/// file yet: none. [`World::log`] and every other reader of the fakes' JSON-lines logs go through here.
pub fn appended_records(path: &Path) -> R<Vec<Value>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let end = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |at| at + 1);
    let text = std::str::from_utf8(&bytes[..end])?;
    Ok(text
        .split_inclusive('\n')
        .filter(|line| !line.trim().is_empty())
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?)
}

/// A test's world: see the module's head. Its directory is under /tmp, short, as a host's socket path needs.
#[derive(Debug)]
pub struct World {
    dir: tempfile::TempDir,
    setsid: PathBuf,
    /// The project directory's name.
    name: String,
}

impl World {
    /// A new world: its directories, the tools and fakes on its PATH, the fakes' default settings and the project's
    /// `.hoh/config.toml` with [`TEAM`]. Nothing is registered or started.
    pub fn new() -> R<World> {
        World::named("p")
    }

    /// [`World::new`] with the project directory named `name` (the Workspace's top bar shows it), short as a socket
    /// path needs.
    pub fn named(name: &str) -> R<World> {
        let dir = tempfile::Builder::new().prefix("hohw").tempdir()?;
        Self::in_directory(dir, name)
    }

    /// A world in a caller-owned temporary directory, for recovery matrices with an explicit scratch root.
    pub fn in_directory(dir: tempfile::TempDir, name: &str) -> R<World> {
        let world = World {
            dir,
            setsid: found("setsid")?,
            name: name.to_owned(),
        };
        for d in [
            world.project(),
            world.home(),
            world.bin(),
            world.tools(),
            world.fakes(),
            world.state(),
        ] {
            std::fs::create_dir_all(d)?;
        }
        std::fs::create_dir_all(world.runtime_dir())?;
        std::fs::set_permissions(world.runtime_dir(), std::fs::Permissions::from_mode(0o700))?;
        for tool in TOOLS {
            std::os::unix::fs::symlink(found(tool)?, world.tools().join(tool))?;
        }
        for tool in MORE_TOOLS {
            if let Ok(path) = found(tool) {
                std::os::unix::fs::symlink(path, world.tools().join(tool))?;
            }
        }
        std::os::unix::fs::symlink(HOH, world.tools().join("hoh"))?;
        std::fs::write(world.fake_agent_path(), AGENT_PY)?;
        world.write_fakes()?;
        world.commander(&Commander::default())?;
        world.developer(&Developer::default())?;
        for role in ["qa", "reviewer"] {
            world.verifier(role, &Verifier::default())?;
        }
        world.configure(&TEAM, "")?;
        // The fake Commander reads the store there (what became of the decisions it wrote).
        world.set(&["project"], json!(world.project()))?;
        Ok(world)
    }

    /// The world's root directory.
    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    /// Global resources shared by the in-process host and this world's child HOME.
    pub fn global_root(&self) -> PathBuf {
        self.home().join(".config/hoh")
    }

    /// The project.
    pub fn project(&self) -> PathBuf {
        self.root().join(&self.name)
    }

    /// `HOME` of the world's commands.
    pub fn home(&self) -> PathBuf {
        self.root().join("home")
    }

    /// `XDG_RUNTIME_DIR` of the world's commands (no user manager answers there: a host is started directly).
    pub fn runtime_dir(&self) -> PathBuf {
        self.root().join("run")
    }

    /// The fake agent CLIs.
    pub fn bin(&self) -> PathBuf {
        self.root().join("bin")
    }

    /// The tools on the PATH besides the fakes, and `hoh`.
    pub fn tools(&self) -> PathBuf {
        self.root().join("tools")
    }

    /// The fakes' turn script, settings and logs.
    pub fn fakes(&self) -> PathBuf {
        self.root().join("w")
    }

    /// Path of the deployed shared fake agent. The file name stays in this module.
    fn fake_agent_path(&self) -> PathBuf {
        self.fakes().join(FAKE_AGENT_FILE)
    }

    /// Read the deployed shared fake agent. The only way to obtain its text.
    pub fn fake_agent_text(&self) -> R<FakeAgentText> {
        Ok(FakeAgentText::from_script(std::fs::read_to_string(
            self.fake_agent_path(),
        )?))
    }

    /// Write `text` over the deployed shared fake agent. The only output of [`FakeAgentText`].
    pub fn write_fake_agent(&self, text: &FakeAgentText) -> R {
        text.write_over(self)
    }

    /// The state directory of an in-process host's Commander sessions (a host the client starts has its own under
    /// [`World::home`]).
    pub fn state(&self) -> PathBuf {
        self.root().join("state")
    }

    /// The PATH of the world's commands and hosts: the fakes, then the tools.
    pub fn path(&self) -> OsString {
        let mut path = self.bin().into_os_string();
        path.push(":");
        path.push(self.tools());
        path
    }

    /// The environment of the world's commands (nothing else of the test's).
    pub fn env(&self) -> Vec<(&'static str, OsString)> {
        vec![
            ("HOME", self.home().into_os_string()),
            ("PATH", self.path()),
            ("XDG_RUNTIME_DIR", self.runtime_dir().into_os_string()),
            ("LANG", "C.UTF-8".into()),
        ]
    }

    /// The fake CLIs: each answers its probe and compat suite as its recording does (or as its [`Variant`] changed
    /// it) and runs a turn with [`AGENT_PY`]. Written once, and again only by [`World::variant`] before anything is
    /// registered: a fake's file never changes after (the stamps its registration was earned on).
    fn write_fakes(&self) -> R {
        for agent in ["claude", "codex", "pi"] {
            self.write_fake(agent)?;
        }
        Ok(())
    }

    /// The recorded answers fake `agent` gives: its [`Variant`]'s copy when [`World::variant`] made one, else the
    /// recording.
    fn answers(&self, agent: &str) -> String {
        let version = match agent {
            "claude" => "2.1.318",
            "codex" => "0.166.0",
            _ => "1.5.0",
        };
        let copy = self.fakes().join("answers").join(agent).join(version);
        if copy.is_dir() {
            copy.display().to_string()
        } else {
            format!("{PROTOCOL}/{agent}/{version}")
        }
    }

    /// Fake `agent`'s script. codex's `sandbox` (the host's check of its read-only sandbox, docs/adr/ADR-032.md
    /// decision 4) does as `w/sandbox` says ([`World::sandbox`]; confined when there is none), each call appended to
    /// `w/sandbox-calls`; its `exec resume --help` is its answers' `help-exec-resume.txt`, a failure without one.
    fn write_fake(&self, agent: &str) -> R {
        let (py, w) = (
            self.fake_agent_path().display().to_string(),
            self.fakes().display().to_string(),
        );
        let run = |name: &str| format!("exec python3 '{py}' '{w}' {name} '{PROTOCOL}' \"$@\"");
        let f = self.answers(agent);
        match agent {
            "claude" => self.script(
                "claude",
                &format!(
                    "f='{f}'\n\
                     case \"$1\" in --version) echo '2.1.318 (Claude Code)'; exit 0;; --help) cat \"$f/help.txt\"; exit 0;; \
                     auth) exit 1;; esac\n{}\n",
                    run("claude")
                ),
            ),
            "codex" => self.script(
                "codex",
                &format!(
                    "f='{f}'; w='{w}'\n\
                     case \"$1\" in\n\
                      --version) echo 'codex-cli 0.166.0'; exit 0;;\n\
                      --help) cat \"$f/help.txt\"; exit 0;;\n\
                      sandbox) mode=$(cat \"$w/sandbox\" 2>/dev/null || echo confined); echo \"$mode $*\" >> \"$w/sandbox-calls\"\n\
                       case \"$mode\" in\n\
                        confined) cat \"$5/token\"; echo \"/bin/sh: 1: cannot create $5/probe: Read-only file system\" >&2; exit 2;;\n\
                        unconfined) shift 6; exec \"$@\";;\n\
                        unavailable) echo 'bwrap: No permissions to create a new namespace' >&2; exit 1;;\n\
                        *) echo \"error: unrecognized subcommand 'sandbox'\" >&2; exit 2;;\n\
                       esac;;\n\
                      exec) [ \"$2\" = --help ] && {{ cat \"$f/help-exec.txt\"; exit 0; }}\n\
                       [ \"$2 $3\" = 'resume --help' ] && {{ cat \"$f/help-exec-resume.txt\" 2>/dev/null; exit $?; }}\n   {};;\n\
                      app-server) case \"$2\" in\n\
                        --help) cat \"$f/help-app-server.txt\"; exit 0;;\n\
                        generate-json-schema) [ \"$3\" = --out ] && mkdir -p \"$4\" && cp -R \"$f/app-server-schema/.\" \"$4/\"; exit 0;;\n\
                       esac\n   {};;\n\
                     esac\nexit 2\n",
                    run("codex-exec"),
                    run("codex-app-server")
                ),
            ),
            _ => self.script(
                "pi",
                &format!(
                    "f='{f}'\n\
                     case \"$1\" in --version) echo '1.5.0'; exit 0;; --help) cat \"$f/help.txt\"; exit 0;; esac\n{}\n",
                    run("pi")
                ),
            ),
        }
    }

    /// Fake `agent`'s recorded answers changed by `variant` (docs/adr/ADR-032.md's TEST-021-06): a copy of the
    /// recording with one fact taken out, its script rewritten to answer from it. Before anything is registered.
    pub fn variant(&self, variant: Variant) -> R {
        let agent = match variant {
            Variant::ClaudeWithoutStrictMcpConfig => "claude",
            Variant::PiWithoutNoMcp => "pi",
            Variant::CodexWithoutReadOnlySandbox | Variant::CodexExecOnly => "codex",
        };
        let from = PathBuf::from(self.answers(agent));
        let copy = self
            .fakes()
            .join("answers")
            .join(agent)
            .join(from.file_name().ok_or("no version")?);
        copy_tree(&from, &copy)?;
        let edit = |file: &str, change: &dyn Fn(&str) -> R<String>| -> R {
            let path = copy.join(file);
            let text = std::fs::read_to_string(&path)?;
            let changed = change(&text)?;
            if changed == text {
                return Err(format!("{variant:?} changed nothing in {file}").into());
            }
            Ok(std::fs::write(path, changed)?)
        };
        let without_line = |needle: &'static str| {
            move |text: &str| -> R<String> {
                Ok(text
                    .split_inclusive('\n')
                    .filter(|l| !l.contains(needle))
                    .collect())
            }
        };
        match variant {
            Variant::ClaudeWithoutStrictMcpConfig => {
                edit("help.txt", &without_line("--strict-mcp-config"))?;
            }
            Variant::PiWithoutNoMcp => edit("help.txt", &without_line("--no-mcp"))?,
            Variant::CodexExecOnly => {
                edit("help.txt", &without_line("  app-server "))?;
                // Its `exec resume --help`: the one recorded from the agent snapshot's codex 0.174.0 copy in the
                // E-probe environment (ADR-045 S2-b; provenance beside it), in the role the synthetic minimal help
                // had (T11S1D-106).
                std::fs::copy(
                    format!("{PROTOCOL}/_snapshot-probes/codex/0.174.0/exec-resume-help.txt"),
                    copy.join("help-exec-resume.txt"),
                )?;
            }
            Variant::CodexWithoutReadOnlySandbox => {
                // Every SandboxMode of the schema without its "read-only" value.
                let mut changed = 0;
                for file in schema_files(&copy.join("app-server-schema"))? {
                    let mut value: Value = serde_json::from_slice(&std::fs::read(&file)?)?;
                    let dropped = drop_read_only(&mut value);
                    if dropped > 0 {
                        std::fs::write(&file, serde_json::to_string_pretty(&value)?)?;
                        changed += dropped;
                    }
                }
                if changed == 0 {
                    return Err("no SandboxMode with read-only in the schema".into());
                }
            }
        }
        self.write_fake(agent)
    }

    /// What fake codex's `sandbox` does from now on: `confined`, `unconfined`, `unavailable` or anything else (a usage
    /// error: unknown).
    pub fn sandbox(&self, mode: &str) -> R {
        let staged = self.fakes().join(".sandbox.new");
        std::fs::write(&staged, mode)?;
        std::fs::rename(staged, self.fakes().join("sandbox"))?;
        Ok(())
    }

    /// The executable `name` in [`World::bin`] running `body` (bash).
    fn script(&self, name: &str, body: &str) -> R {
        let path = self.bin().join(name);
        std::fs::write(&path, format!("#!/bin/bash\n{body}"))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        Ok(())
    }

    /// The project's `.hoh/config.toml`: `toml` (top-level keys first, then tables), then `[assumptions]` listing
    /// [`WORLD_ASSUMPTION`] (the pinned Commander's basis) unless `toml` has its own, then each `(role, agent)` of `team`
    /// as `[team.<role>]`. Read by a host as it starts and by each new run.
    pub fn configure(&self, team: &[(&str, &str)], toml: &str) -> R {
        let mut text = format!("config_version = \"1.0\"\n{toml}\n");
        if !toml.contains("[assumptions]") {
            text.push_str(&format!(
                "[assumptions]\n{WORLD_ASSUMPTION} = \"沿用项目已批准的规格\"\n"
            ));
        }
        for (role, agent) in team {
            text.push_str(&format!("[team.{role}]\nagent = \"{agent}\"\n"));
        }
        std::fs::create_dir_all(self.project().join(".hoh"))?;
        std::fs::write(self.project().join(".hoh/config.toml"), text)?;
        Ok(())
    }

    /// The project without its `.hoh/config.toml`: its configuration is the built-in one (a host then writes no
    /// ConfigureTeam of its own as it starts, docs/adr/ADR-022.md decision 6).
    pub fn unconfigure(&self) -> R {
        std::fs::remove_file(self.project().join(".hoh/config.toml"))?;
        std::fs::remove_dir(self.project().join(".hoh"))?;
        Ok(())
    }

    /// The project as a committed Git repository with specification `spec` in `docs/spec/index.json` and its
    /// check plan in `tests/check-plan.json` (each criterion's check writes its TEST's result line, PASS or FAIL as
    /// the criterion says, and fails with it); the specification's sha256.
    pub fn commit_project(&self, spec: &[Requirement]) -> R<String> {
        let mut markdown =
            "# 用户\nFixture\n# 范围\nFixture\n# 非目标\n无\n# 决策\n无\n# 开放问题\n无\n# 需求\n"
                .to_owned();
        for r in spec {
            markdown.push_str(&format!("## {} {}\n", r.id, r.title));
            for c in &r.criteria {
                markdown.push_str(&format!(
                    "### {}\ngiven: fixture\nwhen: checked\nthen: {}\ncheck: {}\n",
                    c.id,
                    c.body,
                    c.check_id()
                ));
            }
        }
        let source = hoh_core::specindex::Source {
            path: "docs/spec/fixture.md".to_owned(),
            bytes: markdown.into_bytes(),
        };
        let index = hoh_core::specindex::generate_index(std::slice::from_ref(&source))?;
        std::fs::create_dir_all(self.project().join("docs/spec"))?;
        std::fs::write(self.project().join(&source.path), &source.bytes)?;
        let mut checks = serde_json::Map::new();
        for c in spec.iter().flat_map(|r| &r.criteria) {
            let status = if c.passes { "PASS" } else { "FAIL" };
            let line = json!({"schema_version": "1.0", "test_id": c.test_id,
                "name": format!("{}_world", c.test_id.to_lowercase().replace('-', "_")), "status": status});
            checks.insert(
                c.check_id(),
                json!({"mode": "product", "artifacts": ["test-results.jsonl"], "timeout_seconds": 60,
                    "argv": ["sh", "-c", format!("printf '%s\\n' '{line}' > \"$HOH_EVIDENCE_DIR/test-results.jsonl\"; test {status} = PASS")]}),
            );
        }
        let plan = json!({"schema_version": "1.0", "plan_id": "m2t13-world", "checks": checks});
        let text = String::from_utf8(index.bytes().to_vec())?;
        for (path, body) in [
            ("src/lib.rs", "pub fn fixture() {}\n".to_owned()),
            ("docs/spec/index.json", text.clone()),
            (
                "tests/check-plan.json",
                format!("{}\n", serde_json::to_string_pretty(&plan)?),
            ),
            (".gitignore", ".hoh/\n".to_owned()),
        ] {
            let file = self.project().join(path);
            std::fs::create_dir_all(file.parent().ok_or("no parent")?)?;
            std::fs::write(file, body)?;
        }
        self.git(&["init", "-q"])?;
        self.git(&["add", "."])?;
        self.git(&["commit", "-q", "-m", "fixture project"])?;
        Ok(sha256_hex(text.as_bytes()))
    }

    /// `git args…` in the project; its stdout.
    pub fn git(&self, args: &[&str]) -> R<String> {
        let out = Command::new(self.tools().join("git"))
            .args([
                "-c",
                "user.name=world",
                "-c",
                "user.email=world@example.invalid",
            ])
            .args(args)
            .current_dir(self.project())
            .env_clear()
            .envs(self.env())
            .output()?;
        if !out.status.success() {
            return Err(format!("git {args:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
        }
        Ok(String::from_utf8(out.stdout)?)
    }

    /// The committed specification's rows in the store (specs, requirements, acceptance_criteria), as an approved
    /// specification has them (docs/adr/ADR-031.md decision 1: the fixture writes them; ADR-028 decision 4: its
    /// sha256 is the digest of the project's `docs/spec/index.json`); the spec_id.
    pub fn seed_spec(&self) -> R<String> {
        let id = self.seed_spec_unreviewed()?;
        self.review_spec(&id)?;
        Ok(id)
    }

    /// A CURRENT PASS specification review report of revision `spec_id` without findings, by a session of no run
    /// (`world-spec-reviewer`, not in sessions: independent of everyone): what readiness reads as the revision's
    /// independent review (REQ-031 behaviour 3, docs/adr/ADR-035.md; the world's revisions stand for reviewed ones).
    pub fn review_spec(&self, spec_id: &str) -> R {
        self.exec(&format!(
            "INSERT INTO events(project_id, event_id, run_id, kind, payload_json, created_at) VALUES \
             (:p, 'world-review-{spec_id}', NULL, 'spec_review.reported', json_object('review_id', \
             'world-review-{spec_id}', 'spec_id', '{spec_id}', 'spec_revision', \
             (SELECT revision FROM specs WHERE spec_id = '{spec_id}'), 'status', 'PASS', 'state', 'CURRENT', \
             'reasons', json_array(), 'session_id', 'world-spec-reviewer', 'findings', json_array()), \
             strftime('%Y-%m-%dT%H:%M:%SZ', 'now'));"
        ))
    }

    /// [`World::seed_spec`] without its review: readiness holds every planned task for `spec_review` until one.
    pub fn seed_spec_unreviewed(&self) -> R<String> {
        let text = std::fs::read(self.project().join("docs/spec/index.json"))?;
        let spec: Value = serde_json::from_slice(&text)?;
        let id = "spec-world";
        let mut sql = format!(
            "INSERT INTO specs(spec_id, project_id, sha256, revision) VALUES ('{id}', :p, '{}', 1);\n",
            sha256_hex(&text)
        );
        for r in spec["requirements"].as_array().ok_or("no requirements")? {
            sql.push_str(&format!(
                "INSERT INTO requirements(requirement_id, spec_id, title, required_release) VALUES ({}, '{id}', {}, 1);\n",
                sql_text(&r["id"]),
                sql_text(&r["title"])
            ));
            for c in r["acceptance"].as_array().ok_or("no acceptance")? {
                sql.push_str(&format!(
                    "INSERT INTO acceptance_criteria(ac_id, requirement_id, spec_id, body, check_id) VALUES \
                     ({}, {}, '{id}', {}, {});\n",
                    sql_text(&c["id"]),
                    sql_text(&r["id"]),
                    sql_text(&c["then"]),
                    sql_text(&spec["scenarios"].as_array().ok_or("no scenarios")?.iter().find(|s| s["acceptance_id"] == c["id"]).ok_or("no scenario")?["check_id"])
                ));
            }
        }
        self.exec(&sql)?;
        Ok(id.to_owned())
    }

    /// The check ids of the committed plan.
    pub fn checks(&self) -> R<Vec<String>> {
        let plan: Value = serde_json::from_slice(&std::fs::read(
            self.project().join("tests/check-plan.json"),
        )?)?;
        Ok(plan["checks"]
            .as_object()
            .map(|c| c.keys().cloned().collect())
            .unwrap_or_default())
    }

    /// Each fake agent registered in the project's compat manifest by the product's compat suite
    /// (`hoh_app::compat::register`, docs/adr/ADR-030.md decision 10), which must PASS; before any host starts, so no
    /// host waits for a suite.
    pub fn register(&self) -> R {
        for agent in [
            hoh_agents::compat::Agent::Codex,
            hoh_agents::compat::Agent::Claude,
            hoh_agents::compat::Agent::Pi,
        ] {
            let registered = hoh_app::compat::register(&self.project(), agent, &self.path())?;
            if format!("{:?}", registered.entry.suite.status) != "Pass" {
                return Err(
                    format!("{agent:?}'s compat suite did not pass: {registered:?}").into(),
                );
            }
        }
        Ok(())
    }

    /// The project's store made, as a host's first start makes it (a host without a runner, started and stopped).
    pub async fn init_store(&self) -> R {
        let mut config = HostConfig::new(&self.project());
        config.port = 0;
        config.store.wal_probe = Some(probe());
        Host::start(config).await?.shutdown().await;
        Ok(())
    }

    /// An in-process host of the project without a runner: it takes commands and serves clients; nothing wakes or
    /// works. Its clock is `clock` when given.
    pub async fn start_plain_host(&self, clock: Option<std::sync::Arc<FakeClock>>) -> R<Host> {
        let mut config = HostConfig::new(&self.project());
        config.port = 0;
        config.store.wal_probe = Some(probe());
        if let Some(clock) = clock {
            config.clock = hoh_app::host::HostClock(clock);
        }
        Ok(Host::start(config).await?)
    }

    /// An in-process host of the project whose runner is the scripted `team` ([`Team`]): every built-in role needs no
    /// capability and the Commander sessions' directories are the world's own; its clock is `clock` when given. A
    /// start refused while another start holds the project is tried again for 5 s.
    pub async fn team_host(
        &self,
        team: std::sync::Arc<Team>,
        clock: Option<std::sync::Arc<FakeClock>>,
    ) -> R<Host> {
        let mut config = HostConfig::new(&self.project());
        config.port = 0;
        config.store.wal_probe = Some(probe());
        if let Some(clock) = clock {
            config.clock = hoh_app::host::HostClock(clock);
        }
        config.runner = Some(hoh_app::host::RunnerConfig {
            executor: team,
            context: hoh_core::decision::Context {
                required_capabilities: TEAM
                    .iter()
                    .map(|(role, _)| ((*role).to_owned(), Default::default()))
                    .collect(),
                commander_dir: Some(self.state().join("hoh/commander")),
                ..hoh_core::decision::Context::default()
            },
        });
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            match Host::start(config.clone()).await {
                Err(e) if e.exit_code == 69 && Instant::now() < end => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                other => return Ok(other?),
            }
        }
    }

    /// [`World::team_host`] with `hooks` as its host's hooks.
    pub async fn team_host_hooked(
        &self,
        team: std::sync::Arc<Team>,
        hooks: std::sync::Arc<dyn hoh_app::host::HostHooks>,
    ) -> R<Host> {
        let mut config = HostConfig::new(&self.project());
        config.port = 0;
        config.store.wal_probe = Some(probe());
        config.hooks = hooks;
        config.runner = Some(hoh_app::host::RunnerConfig {
            executor: team,
            context: hoh_core::decision::Context {
                required_capabilities: TEAM
                    .iter()
                    .map(|(role, _)| ((*role).to_owned(), Default::default()))
                    .collect(),
                commander_dir: Some(self.state().join("hoh/commander")),
                ..hoh_core::decision::Context::default()
            },
        });
        Ok(Host::start(config).await?)
    }

    /// Each vacant role binding of run `run_id` given a session of its own (`world-<run>-<role>`), as staffing gives
    /// it on a host whose executor has an agent registry: the scripted [`Team`] has none, so its host leaves them
    /// vacant and its Commander is never given a turn.
    pub fn staff(&self, run_id: &str) -> R {
        self.exec(&format!(
            "INSERT INTO sessions(session_id, agent, role, agent_version, capabilities_json)
               SELECT 'world-' || run_id || '-' || role, agent, role, '1', '{{}}' FROM role_bindings
               WHERE run_id = '{run_id}' AND session_id IS NULL;
             UPDATE role_bindings SET session_id = 'world-' || run_id || '-' || role
               WHERE run_id = '{run_id}' AND session_id IS NULL;"
        ))
    }

    /// The product's host of the project in this process (docs/adr/ADR-022.md decision 17): the effective
    /// configuration from the project's file, the product executor on the world's PATH, pi's settings and the
    /// Commander sessions' directories the world's own, any free port.
    pub fn host_config(&self) -> R<HostConfig> {
        let effective = hoh_core::config::load(&self.project())?;
        let registry = std::sync::Arc::new(hoh_app::host::agents::Registry::with_pi_dir(
            self.path(),
            Some(self.root().join("pi-agent")),
        ));
        let mut config = HostConfig::product_with(
            &self.project(),
            effective,
            HOH.into(),
            registry,
            Some(self.global_root()),
        );
        config.port = 0;
        config.store.wal_probe = Some(probe());
        if let Some(runner) = config.runner.as_mut() {
            runner.context.commander_dir = Some(self.state().join("hoh/commander"));
        }
        Ok(config)
    }

    /// A registry of the world's agents as [`World::host_config`]'s, for a test to change before its host starts.
    pub fn registry(&self) -> hoh_app::host::agents::Registry {
        hoh_app::host::agents::Registry::with_pi_dir(
            self.path(),
            Some(self.root().join("pi-agent")),
        )
    }

    /// [`World::host_config`] with the agents of `registry`, and `preparing` called with (role, attempt id) as each
    /// turn is about to be prepared when given (docs/adr/ADR-032.md's TEST-021-06).
    pub fn host_config_with(
        &self,
        registry: std::sync::Arc<hoh_app::host::agents::Registry>,
        preparing: Option<hoh_app::host::product::PreparingSeen>,
    ) -> R<HostConfig> {
        let effective = hoh_core::config::load(&self.project())?;
        let graces = (
            Duration::from_secs(u64::from(effective.execution.cancel_native_grace_seconds)),
            Duration::from_secs(u64::from(effective.execution.cancel_term_grace_seconds)),
        );
        let mut config = HostConfig::product_with(
            &self.project(),
            effective,
            HOH.into(),
            registry.clone(),
            Some(self.global_root()),
        );
        config.port = 0;
        config.store.wal_probe = Some(probe());
        let resources = (*config.store.resource_bundle).clone();
        if let Some(runner) = config.runner.as_mut() {
            runner.context.commander_dir = Some(self.state().join("hoh/commander"));
            if let Some(hook) = preparing {
                runner.executor = std::sync::Arc::new(
                    hoh_app::host::product::ProductExecutor::new(
                        registry,
                        self.project(),
                        HOH.into(),
                        graces,
                    )
                    .with_global_root(Some(self.global_root()))
                    .with_resources(resources)
                    .with_preparing(hook),
                );
            }
        }
        Ok(config)
    }

    /// [`World::host_config`] started (waiting while another start holds the project).
    pub async fn start_host(&self) -> R<Host> {
        self.start_host_with(self.host_config()?).await
    }

    /// A host of `config` started (waiting while another start holds the project).
    pub async fn start_host_with(&self, config: HostConfig) -> R<Host> {
        let end = Instant::now() + Duration::from_secs(5);
        loop {
            match Host::start(config.clone()).await {
                Err(e) if e.exit_code == 69 && Instant::now() < end => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                other => return Ok(other?),
            }
        }
    }

    /// The fake Developer's settings.
    pub fn developer(&self, d: &Developer) -> R {
        self.set(
            &["developer"],
            json!({"seconds": d.seconds, "stderr_bytes": d.stderr_bytes, "stderr_marker": d.stderr_marker,
                "status": d.status, "commit": d.commit}),
        )
    }

    /// A shell command the fake developer runs (and waits for) before it works [`Developer::seconds`] (DC-FLAKE35: one
    /// that leaves a member of its group behind a parent that exits).
    #[allow(
        dead_code,
        reason = "not every test binary that includes the world uses it"
    )]
    pub fn developer_shell(&self, shell: &str) -> R {
        self.set(&["developer", "shell"], json!(shell))
    }

    /// The fake verifier `role`'s (qa or reviewer) settings.
    pub fn verifier(&self, role: &str, v: &Verifier) -> R {
        self.set(
            &["verifiers", role],
            json!({"result": v.result, "report": v.report, "checks": v.checks, "findings": v.findings,
                "scope": v.scope}),
        )
    }

    /// The pinned fake Commander's settings.
    pub fn commander(&self, c: &Commander) -> R {
        self.set(
            &["commander"],
            json!({"statement": c.statement, "basis": c.basis, "tasks": c.tasks, "stale_once": c.stale_once,
                "assume_on": c.assume_on, "bridge_also": c.bridge_also}),
        )
    }

    /// codex App Servers of the attempts whose marker names one of `markers` answer initialize "method not found"
    /// (their turns degrade to exec, docs/adr/ADR-022.md decision 15).
    pub fn degrade(&self, markers: &[&str]) -> R {
        self.set(&["degrade"], json!(markers))
    }

    /// The turns of `roles` on `agent` (`codex` or `claude`) fail unauthorized, doing nothing: codex's
    /// `turn/completed` failed with `codexErrorInfo: unauthorized`, claude's recorded unauthenticated turn.
    pub fn unauthorized(&self, agent: &str, roles: &[&str]) -> R {
        self.set(&["unauthorized", agent], json!(roles))
    }

    /// `value` at `path` of `world.json`, the rest kept.
    /// One setting of the fakes at `path` in `world.json`, read at each turn: the pinned Commander's `plan` (each
    /// `{suffix, role, writer, depends_on}`), `plan_basis`, `more` (`{on, tasks, basis}`: a second plan in the first RUNNING turn
    /// whose prompt carries `on`) and `complete` (RUNNING/VERIFYING → COMPLETED on the run's ACCEPTED candidate); the
    /// Developer's `tasks.<suffix>` (`fail_gate`: the first attempt waits for that file under the world's fakes and
    /// fails with no TaskResult; `assistant_first`: claude's recorded assistant frame goes out before the work;
    /// `seconds`, `commit`, `status` for that task only). A verifier role's `hold_gate` waits before its check and
    /// report; the Commander's `hold_gate` with `hold_fingerprints` waits, before its decisions, while the wake
    /// fingerprint starts with one of those prefixes. Both poll a file of that name under the world's fakes.
    pub fn setting(&self, path: &[&str], value: Value) -> R {
        self.set(path, value)
    }

    fn set(&self, path: &[&str], value: Value) -> R {
        let file = self.fakes().join("world.json");
        let mut all: Value = match std::fs::read(&file) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
            Err(e) => return Err(e.into()),
        };
        let (last, parents) = path.split_last().ok_or("an empty path")?;
        let mut at = &mut all;
        for key in parents {
            if !at[*key].is_object() {
                at[*key] = json!({});
            }
            at = &mut at[*key];
        }
        at[*last] = value;
        // Replaced whole: a turn reading it meanwhile sees the old settings or the new, never half of them.
        let staged = self.fakes().join(".world.json.new");
        std::fs::write(&staged, serde_json::to_vec_pretty(&all)?)?;
        std::fs::rename(staged, file)?;
        Ok(())
    }

    /// The JSON lines of the fakes' log `name`: `turns.jsonl` (each turn's start and end: agent, role, ids, marker,
    /// cwd, argv), `calls.jsonl` (each Developer start), `commander.jsonl` (each Commander batch with its messages and
    /// its wake's fingerprint), `checks.jsonl` (each check a verifier ran), `codex-requests.jsonl` (each JSON-RPC
    /// message a codex App Server fake read, with its marker, and a thread request's params); none yet: empty. A fake
    /// appends one record per `write(2)`, which the kernel publishes page by page, so a poll can read the log with its
    /// last record cut at a page boundary: a line without its LF is not a record yet (FLAKE-38's audit); a finished
    /// line is parsed, and one that is not JSON fails. The bytes are cut at the last LF before any text is decoded
    /// ([`appended_records`]): the fakes write their Chinese as it is (`ensure_ascii=False`), so the cut can end
    /// inside a multibyte character (FLK3639-R-200).
    pub fn log(&self, name: &str) -> R<Vec<Value>> {
        appended_records(&self.fakes().join(name))
    }

    /// `hoh args…` in the project with the world's environment only; stdin from /dev/null.
    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(HOH);
        command
            .args(args)
            .current_dir(self.project())
            .env_clear()
            .envs(self.env())
            .stdin(Stdio::null());
        command
    }

    /// [`World::command`] run to its end (killed after [`LIMIT`]): its status, stdout and stderr.
    pub fn hoh(&self, args: &[&str]) -> R<Output> {
        let child = self
            .command(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        finish(child, LIMIT)
    }

    /// `program args…` in the project with the world's environment and `TERM=xterm-256color`, the PTY its stdio and,
    /// when `ctty`, its controlling terminal (`setsid --ctty`; else a session of its own without one); returned once
    /// it leads its session and, when `ctty`, has the PTY as its controlling terminal.
    pub fn spawn_pty(
        &self,
        pty: &pty::Pty,
        program: &OsStr,
        args: &[&str],
        ctty: bool,
    ) -> R<pty::Hoh> {
        self.spawn_pty_with(pty, program, args, ctty, &[])
    }

    /// [`World::spawn_pty`] with `more` added to the world's environment.
    pub fn spawn_pty_with(
        &self,
        pty: &pty::Pty,
        program: &OsStr,
        args: &[&str],
        ctty: bool,
        more: &[(&str, &OsStr)],
    ) -> R<pty::Hoh> {
        let mut command = Command::new(&self.setsid);
        if ctty {
            command.arg("--ctty");
        }
        command
            .arg(program)
            .args(args)
            .current_dir(self.project())
            .env_clear()
            .envs(self.env())
            .envs(more.iter().copied())
            .env("TERM", "xterm-256color")
            .stdin(pty.stdio()?)
            .stdout(pty.stdio()?)
            .stderr(pty.stdio()?);
        let child = pty::Hoh(command.spawn()?);
        // Returned once it leads its session and, with `ctty`, once the PTY is its controlling terminal: setsid runs in
        // the same process, calls setsid(2), then with --ctty takes the terminal (TIOCSCTTY) a moment later, then execs
        // the program, so a session of its own does not yet mean a terminal. A program that has already ended (a
        // zombie, which /proc shows with no terminal) had both.
        let end = Instant::now() + Duration::from_secs(10);
        leads_by(child.0.id(), program, ctty, end)?;
        Ok(child)
    }

    /// `hoh args…` as [`World::spawn_pty`] starts it, the PTY its controlling terminal.
    pub fn hoh_pty(&self, pty: &pty::Pty, args: &[&str]) -> R<pty::Hoh> {
        self.spawn_pty(pty, OsStr::new(HOH), args, true)
    }

    /// The project's store.
    pub fn db(&self) -> PathBuf {
        self.project().join(".hoh/state.db")
    }

    /// The first column of the first row `sql` gives, as text ("" for none or NULL).
    pub fn query(&self, sql: &str) -> R<String> {
        Ok(self
            .python(
                "import sqlite3,sys; r=sqlite3.connect(sys.argv[1], timeout=10).execute(sys.stdin.read()).fetchone(); \
                 print('' if r is None or r[0] is None else r[0])",
                sql,
            )?
            .trim_end_matches('\n')
            .to_owned())
    }

    /// Every row `sql` gives, as an object of its columns.
    pub fn rows(&self, sql: &str) -> R<Vec<Value>> {
        Ok(serde_json::from_str(&self.python(
            "import sqlite3,sys,json; c=sqlite3.connect(sys.argv[1], timeout=10); c.row_factory=sqlite3.Row; \
             print(json.dumps([dict(r) for r in c.execute(sys.stdin.read())]))",
            sql,
        )?)?)
    }

    /// Run `sql` (with `:p` the project's id) on the store, committed.
    pub fn exec(&self, sql: &str) -> R {
        self.python(
            "import sqlite3,sys; c=sqlite3.connect(sys.argv[1], timeout=10); \
             p=c.execute('SELECT project_id FROM projects').fetchone()[0]; \
             c.executescript(sys.stdin.read().replace(':p', repr(p))); c.commit(); c.close()",
            sql,
        )
        .map(drop)
    }

    /// Wait (at most `limit`) until `sql` gives `want`.
    pub fn wait(&self, sql: &str, want: &str, limit: Duration) -> R {
        let end = Instant::now() + limit;
        loop {
            let got = self.query(sql)?;
            if got == want {
                return Ok(());
            }
            if Instant::now() > end {
                return Err(format!("{sql}: {got:?}, not {want:?} within {limit:?}").into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// [`World::wait`] for an async test.
    pub async fn until(&self, sql: &str, want: &str, limit: Duration) -> R {
        let end = Instant::now() + limit;
        loop {
            let got = self.query(sql)?;
            if got == want {
                return Ok(());
            }
            if Instant::now() > end {
                return Err(format!("{sql}: {got:?}, not {want:?} within {limit:?}").into());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// `script` (Python, its argv[1] the store) with `stdin`; its stdout.
    fn python(&self, script: &str, stdin: &str) -> R<String> {
        let out = python::run(script, &[self.db().as_os_str()], stdin)?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
        }
        Ok(String::from_utf8(out.stdout)?)
    }

    /// The `hoh __host <project>` processes of the project (hosts its commands started), by their command lines. The
    /// client starts its host with the project's canonical path, so that is the path matched: a world under a symlinked
    /// TMPDIR finds its hosts too (ATTACH-106). A project path that cannot be resolved is an error, never "none"
    /// (LOW21-R-100). The match is on bytes ([`World::host_command_line`], LOW21-R-200).
    pub fn hosts(&self) -> R<Vec<u32>> {
        let wanted = self.host_command_line()?;
        Ok(hoh_agents::identity::running_with(|c| c == wanted)?)
    }

    /// The command line (NUL-terminated arguments) of the project's host: `hoh __host <canonical project>`, as the bytes
    /// `/proc/<pid>/cmdline` holds (DC-LOW21-OWN-FRAME O1, LOW21-R-200): the client passes the canonical path to its
    /// host as the OS gave it (`Command::arg` of a `Path`), so the path goes in as its OS bytes, never a rendering of
    /// them (`display()` puts U+FFFD for a byte that is not UTF-8: another project's path can render the same).
    pub fn host_command_line(&self) -> R<Vec<u8>> {
        use std::os::unix::ffi::OsStrExt as _;
        let project = std::fs::canonicalize(self.project()).map_err(|e| {
            format!(
                "the world's project {} has no canonical path: {e}",
                self.project().display()
            )
        })?;
        let mut line = HOH.as_bytes().to_vec();
        line.extend_from_slice(b"\0__host\0");
        line.extend_from_slice(project.as_os_str().as_bytes());
        line.push(0);
        Ok(line)
    }

    /// [`World::hosts`], each with the start time its command line was looked at again under ([`bound_claim`]).
    fn owned_hosts(&self) -> R<Vec<(u32, String)>> {
        let wanted = self.host_command_line()?;
        let mut found = Vec::new();
        for pid in self.hosts()? {
            if let Some(start) = bound_claim(
                pid,
                &mut |pid| hoh_agents::identity::start_id(pid),
                &mut |pid| std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|c| c == wanted),
            )? {
                found.push((pid, start));
            }
        }
        Ok(found)
    }

    /// Every process of the world but this one (see [`World::stop`] for what makes one the world's). A root that
    /// cannot be resolved, or a listing of /proc that fails, is an error, never "none".
    pub fn processes(&self) -> R<Vec<u32>> {
        Ok(self
            .owned_processes()?
            .into_iter()
            .map(|(pid, _)| pid)
            .collect())
    }

    /// [`World::processes`], each with the start time its claim was bound to ([`bound_claim`]).
    fn owned_processes(&self) -> R<Vec<(u32, String)>> {
        let me = std::process::id();
        let root = self.root().to_path_buf();
        let canonical = std::fs::canonicalize(&root).map_err(|e| {
            format!(
                "the world's directory {} has no canonical path: {e}",
                root.display()
            )
        })?;
        let roots = [root, canonical];
        let mut found = Vec::new();
        for entry in std::fs::read_dir("/proc")? {
            let Some(pid) = entry?
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            if pid == me {
                continue;
            }
            if let Some(start) = bound_claim(
                pid,
                &mut |pid| hoh_agents::identity::start_id(pid),
                &mut |pid| names_or_works_in(pid, &roots),
            )? {
                found.push((pid, start));
            }
        }
        Ok(found)
    }

    /// Stop what the world's commands left running: its hosts (SIGTERM, SIGKILL after 10 s), then every other
    /// process of the world (SIGKILL). An in-process host is the test's to shut down before.
    ///
    /// Its outcomes, closed (DC-LOW21-OUTCOMES C1); it returns nothing:
    /// 1. SIGTERM, by pid and start time, to each of its hosts ([`World::hosts`]: `hoh __host <canonical project>` by the
    ///    exact bytes) whose command line is those bytes again between two reads of its start time ([`bound_claim`]).
    /// 2. It waits, listing its hosts every 50 ms, until none is left or [`STOP_DEADLINE`] (10 s from its SIGTERMs) is
    ///    out.
    /// 3. The SIGKILL rounds ([`kill_rounds`]): every process of the world left ([`World::processes`], a host that
    ///    ignored its SIGTERM among them) gets SIGKILL by its pid and start time; at most 3 rounds 50 ms apart, ending at
    ///    the first empty listing. A host that ignores SIGTERM is so SIGKILLed once the deadline is out; nothing is
    ///    reported about it.
    ///
    /// A root or project that cannot be resolved, or a listing that fails, ends the stop where it happens and is recorded
    /// on stderr as one line, `World::stop <root>: listing <what> failed, stopping nothing more: <error>` (`<what>` "its
    /// hosts" for the first listing and the waits', "its processes" for the SIGKILL rounds'): a first listing that fails
    /// sends nothing and does not wait (LOW21-R-507). A signal that cannot be sent is not reported (its process gone, or
    /// not this user's). Each signal goes through [`stop_signal`].
    ///
    /// A process is the world's only by a path component (LOW21-R-100): one of its NUL-separated argv elements is the
    /// world's root, as given or canonical, or starts with it followed by '/', or its cwd is that root or under it
    /// (compared by path component: a cwd in a world directory removed since reads `<dir> (deleted)` and is the
    /// world's; one in the removed root itself, `<root> (deleted)`, is not taken). A sibling `<root>-other`, or the
    /// root inside a longer argv element (`--dir=<root>/x`), is never the world's. Each claim is bound to the process
    /// it was made of ([`bound_claim`]: start time, claim, start time again; LOW21-R-101), and the signal goes by that
    /// pid and start time ([`hoh_agents::identity::signal_if_same`]), so a pid taken again meanwhile is never
    /// signalled (T07S3B-A-104). A root that cannot be resolved, or a listing that fails, ends the stop at once and is
    /// recorded on stderr with the world's directory and the error (ATTACH-103): what cannot be listed cannot be
    /// stopped, and waiting out the bound would list nothing more.
    pub fn stop(&self) {
        use rustix::process::Signal;
        let failed = |what: &str, e: &dyn std::fmt::Display| {
            eprintln!(
                "World::stop {}: listing {what} failed, stopping nothing more: {e}",
                self.root().display()
            );
        };
        let hosts = match self.owned_hosts() {
            Ok(hosts) => hosts,
            Err(e) => return failed("its hosts", &e),
        };
        for (pid, start) in &hosts {
            let _ = stop_signal(*pid, start, Signal::TERM);
        }
        let end = Instant::now() + STOP_DEADLINE;
        loop {
            match self.hosts() {
                Ok(left) if left.is_empty() => break,
                Ok(_) => {}
                Err(e) => return failed("its hosts", &e),
            }
            if Instant::now() >= end {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if let Err(e) = kill_rounds(&mut || self.owned_processes(), &mut |pid, start| {
            let _ = stop_signal(pid, start, Signal::KILL);
        }) {
            failed("its processes", &e);
        }
    }
}

/// How long [`World::stop`] (and ATTACH-106's stop guard) waits from its SIGTERMs for the hosts to end before it
/// SIGKILLs what is left (LOW21-R-411): the policy, 10 s.
pub const STOP_DEADLINE: Duration = Duration::from_secs(10);

/// One signal of the stop path ([`stop_signal`]) while a [`StopSignals`] is armed on this thread: the pid, its start
/// time, the signal, and the instant just before the call.
pub type SentSignal = (u32, String, rustix::process::Signal, Instant);

thread_local! {
    /// What [`stop_signal`] sent on this thread while a [`StopSignals`] is armed.
    static STOP_SIGNALS: std::cell::RefCell<Option<Vec<SentSignal>>> =
        const { std::cell::RefCell::new(None) };
}

/// Records each signal [`stop_signal`] sends on this thread (the stop path of [`World::stop`] and ATTACH-106's stop guard)
/// until dropped (test-only, LOW21-R-504): a host's SIGTERM-to-SIGKILL time is measured from the instant its SIGTERM
/// was sent, not from the stop's entry.
pub fn record_stop_signals() -> StopSignals {
    STOP_SIGNALS.with(|log| *log.borrow_mut() = Some(Vec::new()));
    StopSignals(())
}

/// Disarms [`record_stop_signals`] when dropped.
pub struct StopSignals(());

impl StopSignals {
    /// What was sent so far, in order.
    pub fn sent(&self) -> Vec<SentSignal> {
        STOP_SIGNALS.with(|log| log.borrow().clone().unwrap_or_default())
    }
}

impl Drop for StopSignals {
    fn drop(&mut self) {
        STOP_SIGNALS.with(|log| *log.borrow_mut() = None);
    }
}

/// The stop path's signal call: `signal` to `pid` while it is the process started at `start`
/// ([`hoh_agents::identity::signal_if_same`]), recorded first (with the instant) while a [`StopSignals`] is armed on
/// this thread.
pub fn stop_signal(
    pid: u32,
    start: &str,
    signal: rustix::process::Signal,
) -> std::io::Result<bool> {
    STOP_SIGNALS.with(|log| {
        if let Some(log) = log.borrow_mut().as_mut() {
            log.push((pid, start.to_owned(), signal, Instant::now()));
        }
    });
    hoh_agents::identity::signal_if_same(pid, start, signal)
}

/// [`World::stop`]'s SIGKILL rounds: at most 3; each takes a fresh `list` (pid, start time) and, when it is empty, ends
/// the rounds; else `kill` gets every pid of it with its start time, and the next round comes 50 ms later. A `list`
/// that fails ends the rounds with its error (the kills of the rounds before it done).
pub fn kill_rounds(
    list: &mut dyn FnMut() -> R<Vec<(u32, String)>>,
    kill: &mut dyn FnMut(u32, &str),
) -> R {
    for _ in 0..3 {
        let left = list()?;
        if left.is_empty() {
            break;
        }
        for (pid, start) in left {
            kill(pid, &start);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Whether process `pid` names one of `roots` in its argv (a NUL-separated element that is the root or starts with it
/// followed by '/') or works in one (its cwd is the root or under it, by path component). What cannot be read (a
/// process gone meanwhile, another user's cwd) is no claim.
fn names_or_works_in(pid: u32, roots: &[std::path::PathBuf]) -> bool {
    use std::os::unix::ffi::OsStrExt as _;
    let named = std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|cmdline| {
        cmdline.split(|b| *b == 0).any(|arg| {
            roots.iter().any(|root| {
                let root = root.as_os_str().as_bytes();
                arg == root || (arg.starts_with(root) && arg.get(root.len()) == Some(&b'/'))
            })
        })
    });
    named
        || std::fs::read_link(format!("/proc/{pid}/cwd"))
            .is_ok_and(|cwd| roots.iter().any(|root| cwd.starts_with(root)))
}

/// The start time of process `pid` when `claims` holds of it, bound to the process the claim looked at (LOW21-R-101):
/// the start time is read, then `claims` looks at the process (its command line or cwd), then the start time is read
/// again. A pid that ended and was taken by another between the two reads has another start time (or none) at the
/// second, and is no answer. The start time returned is the one a signal then goes by
/// ([`hoh_agents::identity::signal_if_same`]), so a pid taken again after it is never signalled. `start_of` is
/// [`hoh_agents::identity::start_id`] but in the test of this order; a read of it that fails is an error.
pub fn bound_claim(
    pid: u32,
    start_of: &mut dyn FnMut(u32) -> std::io::Result<Option<String>>,
    claims: &mut dyn FnMut(u32) -> bool,
) -> std::io::Result<Option<String>> {
    let Some(before) = start_of(pid)? else {
        return Ok(None);
    };
    if !claims(pid) {
        return Ok(None);
    }
    Ok(start_of(pid)?.filter(|after| *after == before))
}

impl Drop for World {
    /// Its processes stopped, its directory removed here and not only by the TempDir, whose removal ignores its errors
    /// ([`removed`]): a removal that fails, or a directory made again just after it, is reported ([`leftover`]) on
    /// stderr during panic unwinding, preserving that panic. Otherwise cleanup failure panics and fails the test;
    /// this includes an ordinary return of Err, whose error this destructor cannot inspect or preserve. A printed
    /// diagnostic alone is not evidence of successful removal. Nothing is tried again.
    fn drop(&mut self) {
        use std::io::Write as _;
        self.stop();
        if let Some(report) = removed(self.root()) {
            if std::thread::panicking() {
                let _ = std::io::stderr().write_all(report.as_bytes());
            } else {
                panic!("{report}");
            }
        }
    }
}

/// How long after a removal [`removed`] looks once more for a directory made again.
const RECHECK: Duration = Duration::from_millis(250);

/// `root` removed: none when it was and is still gone [`RECHECK`] later; else the report of what is there
/// ([`leftover`]): the removal's error, or that it was made again after its removal (a late writer's create_dir_all).
pub fn removed(root: &Path) -> Option<String> {
    if let Err(e) = std::fs::remove_dir_all(root) {
        return Some(leftover(root, &e));
    }
    std::thread::sleep(RECHECK);
    root.exists().then(|| {
        leftover(
            root,
            &format!("it was removed, then made again within {RECHECK:?}"),
        )
    })
}

/// Why `root` was not removed (`error`): every entry left under it with its size and its last write (seconds and
/// nanoseconds since the epoch), and every process with a file open under it (`fd <n> -> <path>`) or working there
/// (`cwd <dir>`), with its command line.
pub fn leftover(root: &Path, error: &dyn std::fmt::Display) -> String {
    use std::fmt::Write as _;
    use std::os::unix::fs::MetadataExt as _;
    let mut out = format!(
        "hoh test world: {} was not removed: {error}\nleft (path, bytes, last write):\n",
        root.display()
    );
    let mut todo = vec![root.to_path_buf()];
    while let Some(dir) = todo.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if let Ok(m) = std::fs::symlink_metadata(&path) {
                let _ = writeln!(
                    out,
                    "  {} {} {}.{:09}",
                    path.display(),
                    m.len(),
                    m.mtime(),
                    m.mtime_nsec()
                );
                if m.is_dir() {
                    todo.push(path);
                }
            }
        }
    }
    out.push_str("holders:\n");
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let mut found = Vec::new();
        if let Ok(cwd) = std::fs::read_link(format!("/proc/{pid}/cwd"))
            && cwd.starts_with(root)
        {
            found.push(format!("cwd {}", cwd.display()));
        }
        for fd in std::fs::read_dir(format!("/proc/{pid}/fd"))
            .into_iter()
            .flatten()
            .flatten()
        {
            if let Ok(target) = std::fs::read_link(fd.path())
                && target.starts_with(root)
            {
                found.push(format!(
                    "fd {} -> {}",
                    fd.file_name().to_string_lossy(),
                    target.display()
                ));
            }
        }
        if !found.is_empty() {
            let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            let _ = writeln!(
                out,
                "  pid {pid} [{}] {}",
                String::from_utf8_lossy(&cmdline)
                    .replace('\0', " ")
                    .trim_end(),
                found.join(", ")
            );
        }
    }
    out
}

/// `child`'s output once it ends; past `limit` it is killed and this is an error.
pub fn finish(mut child: Child, limit: Duration) -> R<Output> {
    fn drain(
        pipe: Option<impl std::io::Read + Send + 'static>,
    ) -> std::sync::mpsc::Receiver<Vec<u8>> {
        let (sent, got) = std::sync::mpsc::channel();
        if let Some(mut pipe) = pipe {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                let _ = sent.send(bytes);
            });
        } else {
            let _ = sent.send(Vec::new());
        }
        got
    }
    let (stdout, stderr) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let end = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            let stderr = stderr
                .recv_timeout(Duration::from_secs(5))
                .unwrap_or_default();
            return Err(format!(
                "still running after {limit:?}; stderr: {}",
                String::from_utf8_lossy(&stderr)
            )
            .into());
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let pipe = |got: std::sync::mpsc::Receiver<Vec<u8>>| {
        got.recv_timeout(Duration::from_secs(5))
            .map_err(|_| "a pipe stayed open after the command ended")
    };
    Ok(Output {
        status,
        stdout: pipe(stdout)?,
        stderr: pipe(stderr)?,
    })
}

/// The system time plus what the test adds: a host's clock (`HostConfig::clock`) for deadlines and retry waits.
#[derive(Debug, Default)]
pub struct FakeClock(std::sync::Mutex<Duration>);

impl FakeClock {
    pub fn advance(&self, by: Duration) {
        if let Ok(mut ahead) = self.0.lock() {
            *ahead += by;
        }
    }
}

impl hoh_core::delivery::Clock for FakeClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::SystemTime::now() + self.0.lock().map(|d| *d).unwrap_or_default()
    }
}

/// A Commander turn of the scripted [`Team`], as its supervision input gives it.
#[derive(Debug, Clone)]
pub struct Turn {
    pub run_id: String,
    pub attempt_id: String,
    /// The run's state and revision and the Commander's epoch the turn was given.
    pub state: String,
    pub revision: i64,
    pub role_epoch: i64,
    /// The wake it answers (its decisions' causation) and the whole summary it was shown (its events, tasks, roles).
    pub wake: String,
    pub summary: Value,
}

/// How a [`Team::reviewing`] specification review turn ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// A COMPLETED TaskResult and a final message whose hoh-report block is a PASS without findings.
    Pass,
    /// A FAILED TaskResult.
    Failed,
}

/// The verdict of each review turn of a [`Team::reviewing`].
pub type Reviewer = dyn Fn(&hoh_app::host::Work) -> Verdict + Send + Sync;

/// What the scripted Commander decides on a turn: the decision payloads it submits, in order, each at the revision the
/// one before it leaves (the turn's revision, then one more for each but one marked [`rejected`]).
pub type Script = dyn Fn(&Turn) -> Vec<Value> + Send + Sync;
type Answer = dyn Fn(&Turn) -> Option<String> + Send + Sync;

/// An executor of an in-process host (verification_dispatch.rs's pattern, [`World::team_host`]) that plays the
/// Commander by a script: each supervision turn is a process of its own process group, held at its start gate, that
/// ends as soon as the gate opens, its bridge lines the script's decisions for the turn, each a valid `Message` of the
/// turn's nonce, epoch and wake. It takes no work: every other dispatch is refused at its delivery, so no work attempt
/// starts. Every turn is kept with what it submitted ([`Team::turns`]), every dispatch it refused too
/// ([`Team::refused`]); a turn still running when it is dropped is ended.
pub struct Team {
    script: Box<Script>,
    answer: Box<Answer>,
    /// How long a work attempt runs when the Team takes work ([`Team::working`]); none: it takes none.
    work: Option<Duration>,
    work_gate: Option<(String, PathBuf)>,
    /// The file that ends a work attempt before its time ([`Team::holding_until`]).
    work_end: Option<PathBuf>,
    /// The project and the verdict of each specification review turn when the Team reviews ([`Team::reviewing`]).
    reviewer: Option<(PathBuf, Box<Reviewer>)>,
    /// A scripted specification drafter, restricted to this test project.
    drafter: Option<PathBuf>,
    draft_source: Option<hoh_core::specindex::Source>,
    /// Shell commands the scripted drafter runs in the project before it commits `docs/spec` (none: it writes
    /// nothing else).
    draft_writes: Option<String>,
    turns: std::sync::Mutex<Vec<(Turn, Vec<Value>)>>,
    refused: std::sync::Mutex<Vec<String>>,
    /// Each turn's process group (its leader's pid) and its leader's start time.
    agents: std::sync::Mutex<Vec<(u32, Option<String>)>>,
}

impl std::fmt::Debug for Team {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Team")
            .field("turns", &self.turns)
            .field("refused", &self.refused)
            .finish_non_exhaustive()
    }
}

impl Team {
    /// A Team whose Commander decides by `script`.
    pub fn new(
        script: impl Fn(&Turn) -> Vec<Value> + Send + Sync + 'static,
    ) -> std::sync::Arc<Team> {
        Self::answering(script, |_| None)
    }

    /// A scripted Commander with a final textual answer as well as bridge decisions.
    pub fn answering(
        script: impl Fn(&Turn) -> Vec<Value> + Send + Sync + 'static,
        answer: impl Fn(&Turn) -> Option<String> + Send + Sync + 'static,
    ) -> std::sync::Arc<Team> {
        std::sync::Arc::new(Team {
            answer: Box::new(answer),
            script: Box::new(script),
            work: None,
            work_gate: None,
            work_end: None,
            reviewer: None,
            drafter: None,
            draft_source: None,
            draft_writes: None,
            turns: std::sync::Mutex::default(),
            refused: std::sync::Mutex::default(),
            agents: std::sync::Mutex::default(),
        })
    }

    /// A Team whose Commander decides by `script` and that takes work: each work attempt is a process that runs for
    /// `hold` and then ends without a TaskResult (it is never refused, so its run stays at work while it runs).
    pub fn working(
        script: impl Fn(&Turn) -> Vec<Value> + Send + Sync + 'static,
        hold: Duration,
    ) -> std::sync::Arc<Team> {
        Self::holding(script, |_| None, hold)
    }

    /// [`Team::working`] whose Commander also answers a turn in text. A `None` answer is an empty final message
    /// (the host records `empty_answer` when that turn was delivering an input). Work attempts still run for `hold`.
    pub fn holding(
        script: impl Fn(&Turn) -> Vec<Value> + Send + Sync + 'static,
        answer: impl Fn(&Turn) -> Option<String> + Send + Sync + 'static,
        hold: Duration,
    ) -> std::sync::Arc<Team> {
        Self::holding_until(script, answer, hold, None)
    }

    /// [`Team::holding`] whose work attempts end as soon as the file `end` is there, `hold` after their start at the
    /// latest: for a test that needs the attempt at work only until it has looked.
    pub fn holding_until(
        script: impl Fn(&Turn) -> Vec<Value> + Send + Sync + 'static,
        answer: impl Fn(&Turn) -> Option<String> + Send + Sync + 'static,
        hold: Duration,
        end: Option<PathBuf>,
    ) -> std::sync::Arc<Team> {
        std::sync::Arc::new(Team {
            answer: Box::new(answer),
            script: Box::new(script),
            work: Some(hold),
            work_gate: None,
            work_end: end,
            reviewer: None,
            drafter: None,
            draft_source: None,
            draft_writes: None,
            turns: std::sync::Mutex::default(),
            refused: std::sync::Mutex::default(),
            agents: std::sync::Mutex::default(),
        })
    }

    /// A Team whose Commander decides by `script` and that plays the reviewer of the project at `project`'s
    /// specification reviews: each review turn ends as `verdict` says for it ([`Verdict`]); other work is refused.
    pub fn reviewing(
        script: impl Fn(&Turn) -> Vec<Value> + Send + Sync + 'static,
        project: PathBuf,
        verdict: impl Fn(&hoh_app::host::Work) -> Verdict + Send + Sync + 'static,
    ) -> std::sync::Arc<Team> {
        std::sync::Arc::new(Team {
            answer: Box::new(|_| None),
            script: Box::new(script),
            work: None,
            work_gate: None,
            work_end: None,
            reviewer: Some((project, Box::new(verdict))),
            drafter: None,
            draft_source: None,
            draft_writes: None,
            turns: std::sync::Mutex::default(),
            refused: std::sync::Mutex::default(),
            agents: std::sync::Mutex::default(),
        })
    }

    /// A mock drafter whose gated process commits generated Markdown and index; no live agent.
    pub fn drafting(project: PathBuf) -> std::sync::Arc<Team> {
        std::sync::Arc::new(Team {
            script: Box::new(|_| Vec::new()),
            answer: Box::new(|_| None),
            work: None,
            work_gate: None,
            work_end: None,
            reviewer: None,
            drafter: Some(project),
            draft_source: None,
            draft_writes: None,
            turns: Default::default(),
            refused: Default::default(),
            agents: Default::default(),
        })
    }

    /// A scripted team for planning on an existing revision (mock agents, real host and Git).
    pub fn planning(
        project: PathBuf,
        source: hoh_core::specindex::Source,
        script: impl Fn(&Turn) -> Vec<Value> + Send + Sync + 'static,
        hold: Option<Duration>,
    ) -> std::sync::Arc<Team> {
        Self::planning_with_review(project, source, script, hold, None, |_| Verdict::Pass)
    }

    /// As planning, with a controlled independent reviewer.
    pub fn planning_with_review(
        project: PathBuf,
        source: hoh_core::specindex::Source,
        script: impl Fn(&Turn) -> Vec<Value> + Send + Sync + 'static,
        hold: Option<Duration>,
        work_gate: Option<(String, PathBuf)>,
        verdict: impl Fn(&hoh_app::host::Work) -> Verdict + Send + Sync + 'static,
    ) -> std::sync::Arc<Team> {
        std::sync::Arc::new(Team {
            script: Box::new(script),
            answer: Box::new(|_| None),
            work: hold,
            work_gate,
            work_end: None,
            reviewer: Some((project.clone(), Box::new(verdict))),
            drafter: Some(project),
            draft_source: Some(source),
            draft_writes: None,
            turns: Default::default(),
            refused: Default::default(),
            agents: Default::default(),
        })
    }

    /// As [`Team::planning`] without held work, its drafter also running `writes` (shell commands in the project)
    /// before it commits `docs/spec`: a drafter that writes outside the draft boundary.
    pub fn planning_with_draft_writes(
        project: PathBuf,
        source: hoh_core::specindex::Source,
        script: impl Fn(&Turn) -> Vec<Value> + Send + Sync + 'static,
        writes: &str,
    ) -> std::sync::Arc<Team> {
        std::sync::Arc::new(Team {
            script: Box::new(script),
            answer: Box::new(|_| None),
            work: None,
            work_gate: None,
            work_end: None,
            reviewer: Some((project.clone(), Box::new(|_| Verdict::Pass))),
            drafter: Some(project),
            draft_source: Some(source),
            draft_writes: Some(writes.to_owned()),
            turns: Default::default(),
            refused: Default::default(),
            agents: Default::default(),
        })
    }

    /// Every Commander turn so far, with the messages it submitted.
    pub fn turns(&self) -> Vec<(Turn, Vec<Value>)> {
        self.turns.lock().map(|t| t.clone()).unwrap_or_default()
    }

    /// The attempt ids of the work dispatches it refused (none started).
    pub fn refused(&self) -> Vec<String> {
        self.refused.lock().map(|r| r.clone()).unwrap_or_default()
    }
}

/// The Team's turns end with it: each process group whose leader is still the one it started is SIGKILLed.
impl Drop for Team {
    fn drop(&mut self) {
        let agents = self
            .agents
            .lock()
            .map(|mut a| std::mem::take(&mut *a))
            .unwrap_or_default();
        for (pgid, start) in agents {
            let same =
                start.is_some() && hoh_agents::identity::start_id(pgid).ok().flatten() == start;
            if let (true, Some(pgid)) = (
                same,
                i32::try_from(pgid)
                    .ok()
                    .and_then(rustix::process::Pid::from_raw),
            ) {
                let _ = rustix::process::kill_process_group(pgid, rustix::process::Signal::KILL);
            }
        }
    }
}

impl Team {
    /// A specification review turn of a [`Team::reviewing`]: a process held at its start gate that ends as soon as it
    /// opens, its raw stdout log written under the project's `.hoh/attempts`, its TaskResult and final message as
    /// `verdict` says, its native session `N-<attempt>`.
    fn review(
        &self,
        work: &hoh_app::host::Work,
        project: &Path,
        verdict: Verdict,
    ) -> Result<hoh_app::host::Started, String> {
        use std::os::unix::process::CommandExt as _;
        let raw = format!(
            "{}\n",
            json!({"type": "result", "attempt_id": work.attempt_id})
        );
        let path = format!(
            ".hoh/attempts/team-review-{}/stdout.jsonl",
            work.attempt_id.replace('/', "%2F")
        );
        let file = project.join(&path);
        std::fs::create_dir_all(file.parent().ok_or("no parent")?).map_err(|e| e.to_string())?;
        std::fs::write(&file, &raw).map_err(|e| e.to_string())?;
        let artifact = hoh_core::persistence::ArtifactRow {
            path,
            text_kind: None,
            sha256: sha256_hex(raw.as_bytes()).into(),
            bytes: raw.len() as u64,
            mime: "application/jsonl".to_owned(),
            kind: "raw_log".to_owned(),
            name: "stdout.jsonl".to_owned(),
        };
        let status = match verdict {
            Verdict::Pass => "COMPLETED",
            Verdict::Failed => "FAILED",
        };
        let result = json!({"schema_version": "1.0", "run_id": work.run_id, "task_id": work.task_id,
            "attempt_id": work.attempt_id, "role": work.role, "role_epoch": work.assignment.role_epoch,
            "status": status, "summary": "规格审查", "candidate_id": null, "evidence": [], "issues": [],
            "next_action": "none"});
        let final_text = "规格审查完成。\n```hoh-report\n{\"status\": \"PASS\", \"scope\": [\"docs/spec\"], \"findings\": []}\n```";
        let prepared = file.parent().ok_or("no parent")?;
        let script = if work.assignment.spec_draft {
            let source=hoh_core::specindex::Source { path:"docs/spec/main.md".into(), bytes:"# 用户\n用户\n# 范围\n范围\n# 非目标\n无\n# 决策\n无\n# 开放问题\n无\n# 需求\n## REQ-A 标题\n### AC-A-01\ngiven: 前提\nwhen: 操作\nthen: 结果\ncheck: unit\n".as_bytes().to_vec() };
            let source = self.draft_source.clone().unwrap_or(source);
            // S6 creates the independent skeleton before this fake turn; its committed
            // index must cover that file too, just as the product's completion check does.
            let mut sources = vec![source.clone()];
            let skeleton = project.join("docs/spec/spec.md");
            if skeleton.exists() && source.path != "docs/spec/spec.md" {
                sources.push(hoh_core::specindex::Source {
                    path: "docs/spec/spec.md".into(),
                    bytes: std::fs::read(&skeleton).map_err(|e| e.to_string())?,
                });
            }
            let index = hoh_core::specindex::generate_index(&sources).map_err(|e| e.to_string())?;
            std::fs::write(prepared.join("main.md"), source.bytes).map_err(|e| e.to_string())?;
            std::fs::write(prepared.join("index.json"), index.bytes())
                .map_err(|e| e.to_string())?;
            "read -r go || exit 1; set -e; mkdir -p docs/spec; cp -- \"$DRAFT_INPUT/main.md\" \"$DRAFT_PATH\"; cp -- \"$DRAFT_INPUT/index.json\" docs/spec/index.json; eval \"$DRAFT_WRITES\"; git add docs/spec; git -c user.name=test -c user.email=test@example.invalid commit --allow-empty -qm draft"
        } else {
            "read -r go; exit 0"
        };
        let mut child = Command::new("sh")
            .current_dir(project)
            .env("DRAFT_INPUT", prepared)
            .env(
                "DRAFT_WRITES",
                self.draft_writes.as_deref().unwrap_or_default(),
            )
            .env(
                "DRAFT_PATH",
                self.draft_source
                    .as_ref()
                    .map_or("docs/spec/main.md", |s| &s.path),
            )
            .args(["-c", script])
            .process_group(0)
            .env(hoh_app::host::ATTEMPT_ENV, work.marker())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let pid = child.id();
        if let Ok(mut agents) = self.agents.lock() {
            agents.push((pid, hoh_agents::identity::start_id(pid).ok().flatten()));
        }
        let stdin = child.stdin.take();
        let gate = hoh_app::host::Gate::new(move || {
            use std::io::Write as _;
            stdin
                .ok_or("no stdin")?
                .write_all(b"go\n")
                .map_err(|e| e.to_string())
        });
        let (end, ended) = tokio::sync::oneshot::channel();
        let native = format!("N-{}", work.attempt_id);
        std::thread::spawn(move || {
            let status = child.wait();
            let group_gone = group_exit::group_gone_after_reap(pid);
            let _ = end.send(hoh_app::host::Outcome {
                success: status.as_ref().is_ok_and(std::process::ExitStatus::success),
                detail: "reviewed".to_owned(),
                group_gone,
                class: hoh_core::retry::FailureClass::Transient { retry_after: None },
                observed: hoh_core::persistence::Observed {
                    messages: vec![result.to_string()],
                    final_text: Some(final_text.to_owned()),
                    artifacts: vec![artifact],
                    native_session: Some(native),
                    ..Default::default()
                },
                unknown_effect: false,
                retry_at: None,
            });
        });
        Ok(hoh_app::host::Started {
            pid,
            gate,
            ended,
            prompt: None,
            ran: None,
        })
    }

    /// A work attempt of a [`Team::working`]: a process of its own group, held at its start gate, that then runs for
    /// `hold` and ends without a TaskResult.
    fn hold(
        &self,
        work: &hoh_app::host::Work,
        hold: Duration,
    ) -> Result<hoh_app::host::Started, String> {
        use std::os::unix::process::CommandExt as _;
        let release = self
            .work_gate
            .as_ref()
            .filter(|(task, _)| task == &work.task_id)
            .map(|(_, path)| path);
        let file = release.or(self.work_end.as_ref());
        let script = if release.is_some() {
            "read -r go || exit 1; while [ ! -f \"$WORK_RELEASE\" ]; do sleep 0.01; done".to_owned()
        } else if self.work_end.is_some() {
            format!(
                "read -r go || exit 1; n={}; while [ $n -gt 0 ] && [ ! -f \"$WORK_RELEASE\" ]; do sleep 0.1; n=$((n-1)); done",
                hold.as_millis() / 100
            )
        } else {
            format!("read -r go || exit 1; sleep {}", hold.as_secs_f64())
        };
        let mut child = Command::new("sh")
            .args(["-c", &script])
            .env(
                "WORK_RELEASE",
                file.map_or_else(String::new, |p| p.to_string_lossy().into_owned()),
            )
            .process_group(0)
            .env(hoh_app::host::ATTEMPT_ENV, work.marker())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let pid = child.id();
        if let Ok(mut agents) = self.agents.lock() {
            agents.push((pid, hoh_agents::identity::start_id(pid).ok().flatten()));
        }
        let stdin = child.stdin.take();
        let gate = hoh_app::host::Gate::new(move || {
            use std::io::Write as _;
            stdin
                .ok_or("no stdin")?
                .write_all(b"go\n")
                .map_err(|e| e.to_string())
        });
        let (end, ended) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let _ = child.wait();
            let _ = end.send(hoh_app::host::Outcome {
                success: false,
                detail: "worked without a TaskResult".to_owned(),
                group_gone: group_exit::group_gone_after_reap(pid),
                class: hoh_core::retry::FailureClass::Transient { retry_after: None },
                observed: hoh_core::persistence::Observed::default(),
                unknown_effect: false,
                retry_at: None,
            });
        });
        Ok(hoh_app::host::Started {
            pid,
            gate,
            ended,
            prompt: None,
            ran: None,
        })
    }
}

impl hoh_app::host::Executor for Team {
    fn deliver(
        &self,
        work: &hoh_app::host::Work,
    ) -> tokio::sync::oneshot::Receiver<Result<(), String>> {
        let (answer, ack) = tokio::sync::oneshot::channel();
        if work.role == "commander"
            || self.work.is_some()
            || (work.assignment.spec_draft && self.drafter.is_some())
            || (work.role == "reviewer" && self.reviewer.is_some())
        {
            let _ = answer.send(Ok(()));
        } else {
            if let Ok(mut refused) = self.refused.lock() {
                refused.push(work.attempt_id.clone());
            }
            let _ = answer.send(Err("the scripted Team takes no work".to_owned()));
        }
        ack
    }

    fn start(
        &self,
        work: &hoh_app::host::Work,
    ) -> Result<hoh_app::host::Started, hoh_app::host::Refusal> {
        use std::os::unix::process::CommandExt as _;
        let refusal = |reason: &str, detail: Option<String>| hoh_app::host::Refusal {
            reason: reason.to_owned(),
            class: hoh_core::retry::FailureClass::Transient { retry_after: None },
            detail,
            details: None,
        };
        if work.assignment.spec_draft
            && let Some(project) = &self.drafter
        {
            return self
                .review(work, project, Verdict::Pass)
                .map_err(|e| refusal("SPAWN", Some(e)));
        }
        if let (Some((project, verdict)), "reviewer") = (&self.reviewer, work.role.as_str()) {
            return self
                .review(work, project, verdict(work))
                .map_err(|e| refusal("SPAWN", Some(e)));
        }
        if let (Some(hold), false) = (self.work, work.role == "commander") {
            return self.hold(work, hold).map_err(|e| refusal("SPAWN", Some(e)));
        }
        let input = work
            .assignment
            .supervision
            .clone()
            .filter(|_| work.role == "commander")
            .ok_or_else(|| refusal("NOT_SCRIPTED", None))?;
        let turn = Turn {
            run_id: work.run_id.clone(),
            attempt_id: work.attempt_id.clone(),
            state: input.summary["run"]["state"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            revision: input.run_revision,
            role_epoch: input.role_epoch,
            wake: input.wake.clone(),
            summary: input.summary.clone(),
        };
        let spec = input.summary["run"]["spec_sha256"]
            .as_str()
            .map_or_else(|| "0".repeat(64), str::to_owned);
        // Each decision at the revision the ones before it leave: one more for each, none for one the script expects
        // rejected ([`rejected`]).
        let mut moved = 0;
        let final_text = (self.answer)(&turn);
        let messages: Vec<Value> = (self.script)(&turn)
            .into_iter()
            .zip(0..)
            .map(|(mut payload, i)| {
                let revision = turn.revision + moved;
                match payload.as_object_mut().and_then(|p| p.remove(REJECTED)) {
                    Some(Value::Bool(true)) => {}
                    _ => moved += 1,
                }
                json!({
                    "schema_version": "1.0", "message_id": format!("d{i}"), "run_id": turn.run_id,
                    "task_id": work.task_id, "attempt_id": turn.attempt_id, "sender_role": "commander",
                    "recipient_role": "runtime", "role_epoch": turn.role_epoch, "correlation_id": "team",
                    "causation_id": turn.wake, "idempotency_key": format!("{}/d{i}", turn.attempt_id),
                    "expected_revision": revision, "spec_sha256": spec, "candidate_id": null,
                    "kind": "decision", "payload": payload,
                })
            })
            .collect();
        let lines: Vec<String> = messages
            .iter()
            .map(|m| json!({"nonce": input.nonce, "message": m}).to_string())
            .collect();
        if let Ok(mut turns) = self.turns.lock() {
            turns.push((turn, messages));
        }
        let mut child = Command::new("sh")
            .args(["-c", "read -r go; exit 0"])
            .process_group(0)
            .env(hoh_app::host::ATTEMPT_ENV, work.marker())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| refusal("SPAWN", Some(e.to_string())))?;
        let pid = child.id();
        if let Ok(mut agents) = self.agents.lock() {
            agents.push((pid, hoh_agents::identity::start_id(pid).ok().flatten()));
        }
        let stdin = child.stdin.take();
        let gate = hoh_app::host::Gate::new(move || {
            use std::io::Write as _;
            stdin
                .ok_or("no stdin")?
                .write_all(b"go\n")
                .map_err(|e| e.to_string())
        });
        let (end, ended) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let status = child.wait();
            let group_gone = group_exit::group_gone_after_reap(pid);
            let _ = end.send(hoh_app::host::Outcome {
                success: status.as_ref().is_ok_and(std::process::ExitStatus::success),
                detail: "answered".to_owned(),
                group_gone,
                class: hoh_core::retry::FailureClass::Transient { retry_after: None },
                observed: hoh_core::persistence::Observed {
                    messages: lines,
                    final_text,
                    ..Default::default()
                },
                unknown_effect: false,
                retry_at: None,
            });
        });
        Ok(hoh_app::host::Started {
            pid,
            gate,
            ended,
            prompt: None,
            ran: None,
        })
    }
}

/// The scripted Commander's transition_run to `to`.
pub fn transition(to: &str) -> Value {
    json!({"kind": "transition_run", "to_state": to})
}

/// The transition_run steps along CREATED→DISCOVERING→SPECIFYING→READY→RUNNING after `from` up to `to` (none when `to`
/// is not ahead of `from` on that path).
pub fn steps(from: &str, to: &str) -> Vec<Value> {
    const ORDER: [&str; 5] = ["CREATED", "DISCOVERING", "SPECIFYING", "READY", "RUNNING"];
    let at = |state: &str| ORDER.iter().position(|s| *s == state);
    match (at(from), at(to)) {
        (Some(from), Some(to)) if from < to => {
            ORDER[from + 1..=to].iter().map(|s| transition(s)).collect()
        }
        _ => Vec::new(),
    }
}

/// The key of a scripted decision the script expects the Runtime to reject (stripped before it is submitted).
const REJECTED: &str = "world_rejected";

/// The scripted Commander's decision `payload`, expected rejected: it moves no revision, so the decisions after it in
/// the turn are submitted at the revision before it.
pub fn rejected(mut payload: Value) -> Value {
    if let Some(p) = payload.as_object_mut() {
        p.insert(REJECTED.to_owned(), Value::Bool(true));
    }
    payload
}

/// The scripted Commander's request_user_decision: `question` for a person, `question_id` its own id.
pub fn ask(question_id: &str, question: &str) -> Value {
    json!({"kind": "request_user_decision", "question_id": question_id, "question": question,
        "requires_user": true})
}

/// `pid`, started for `program`, leads its session and, with `ctty`, has its controlling terminal; seen behind `end` it is late.
pub fn leads_by(pid: u32, program: &OsStr, ctty: bool, end: Instant) -> R {
    loop {
        let (session, tty) = session_and_tty(pid)?;
        let there = session == pid && (!ctty || tty != 0 || ended(pid)?);
        if Instant::now() > end {
            return Err(if there || session != pid {
                format!("{program:?} did not get a session of its own in time")
            } else {
                format!(
                    "{program:?} leads a session of its own but has no controlling terminal in time"
                )
            }
            .into());
        }
        if there {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The session id and the controlling terminal (0: none) of process `pid` (`/proc/<pid>/stat` fields 6 and 7).
pub fn session_and_tty(pid: u32) -> R<(u32, i64)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let after = stat.rsplit_once(") ").ok_or("no stat")?.1;
    let fields: Vec<&str> = after.split(' ').collect();
    Ok((
        fields.get(3).ok_or("no session")?.parse()?,
        fields.get(4).ok_or("no tty")?.parse()?,
    ))
}

/// Whether process `pid` (a child not yet reaped) has ended: its state in `/proc/<pid>/stat` is Z.
fn ended(pid: u32) -> R<bool> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let after = stat.rsplit_once(") ").ok_or("no stat")?.1;
    Ok(after.starts_with('Z'))
}

/// Whether this request is a command shape that may approve a specification (ApproveSpec,
/// AnswerQuestion, an untargeted REPLY: http.rs `may_approve`), which [`exchange`] sends from a
/// known user peer.
pub fn approving(method: &str, path: &str, body: Option<&Value>) -> bool {
    method == "POST"
        && path == "/v1/commands"
        && body.is_some_and(|body| {
            matches!(
                body["kind"].as_str(),
                Some("ApproveSpec" | "AnswerQuestion")
            ) || (body["kind"] == "SendInput"
                && body["payload"]["input_kind"] == "REPLY"
                && body["payload"]["target_role"].is_null())
        })
}

/// One HTTP exchange with an in-process host over its TCP port: the status and the JSON body.
/// Ordinary fixtures send every command shape that may approve a specification ([`approving`])
/// from a known user peer, so the verdict never depends on the test runner's own ancestry (a CI
/// runner is a systemd service); origin rejection tests supply their own peers.
pub async fn exchange(
    host: &Host,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> R<(u16, Value)> {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let approving = approving(method, path, body);
    let body = body.map(Value::to_string).unwrap_or_default();
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nX-HoH-Token: {token}\r\n",
        port = host.port,
        token = host.token,
    );
    if !body.is_empty() {
        request.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    request.push_str("\r\n");
    request.push_str(&body);
    if approving {
        let address = host.port.to_string();
        let (status, body) = tokio::task::spawn_blocking(move || {
            approval::request(false, &address, &request).map_err(|e| e.to_string())
        })
        .await??;
        return Ok((status, serde_json::from_str(&body)?));
    }
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", host.port)).await?;
    stream.write_all(request.as_bytes()).await?;
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let text = String::from_utf8(raw)?;
    let (head, body) = text.split_once("\r\n\r\n").ok_or("no response head")?;
    let status: u16 = head.split(' ').nth(1).ok_or("no status")?.parse()?;
    Ok((status, serde_json::from_str(body)?))
}

/// A run started on an in-process host (StartRun, headless AUTO): its id.
pub async fn start_run(host: &Host, key: &str, goal: &str) -> R<String> {
    let body = json!({
        "schema_version": "1.0", "command_id": format!("c-{key}"), "idempotency_key": key,
        "expected_revision": 0, "kind": "StartRun", "run_id": null,
        "payload": {"goal": goal, "mode": "AUTO", "interactive": false},
    });
    let (status, accepted) = exchange(host, "POST", "/v1/commands", Some(&body)).await?;
    if status != 202 {
        return Err(format!("StartRun: {status} {accepted}").into());
    }
    Ok(accepted["run_id"].as_str().ok_or("no run_id")?.to_owned())
}

/// The directory of attempt `attempt_id`'s logs (`.hoh/attempts/<attempt id, '/' as %2F>`).
pub fn attempt_dir(project: &Path, attempt_id: &str) -> PathBuf {
    project
        .join(".hoh/attempts")
        .join(attempt_id.replace('%', "%25").replace('/', "%2F"))
}

/// The lowercase hex sha256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    <sha2::Sha256 as sha2::Digest>::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `value` (a JSON string) as an SQL text literal.
fn sql_text(value: &Value) -> String {
    format!(
        "'{}'",
        value.as_str().unwrap_or_default().replace('\'', "''")
    )
}

/// `tool`'s path on the machine (/usr/bin, /bin, /usr/sbin, /sbin).
fn found(tool: &str) -> R<PathBuf> {
    Ok(["/usr/bin", "/bin", "/usr/sbin", "/sbin"]
        .iter()
        .map(|d| Path::new(d).join(tool))
        .find(|p| p.exists())
        .ok_or(format!("no {tool} on this machine"))?)
}

/// `from`'s files copied under `to`, directories made.
fn copy_tree(from: &Path, to: &Path) -> R {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// The `.json` files under `dir`.
fn schema_files(dir: &Path) -> R<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            found.extend(schema_files(&path)?);
        } else if path.extension().is_some_and(|e| e == "json") {
            found.push(path);
        }
    }
    Ok(found)
}

/// Every `SandboxMode` definition in `value` without its `read-only` value; how many lost it.
fn drop_read_only(value: &mut Value) -> usize {
    let mut dropped = 0;
    match value {
        Value::Object(map) => {
            if let Some(Value::Array(modes)) = map
                .get_mut("SandboxMode")
                .and_then(|mode| mode.get_mut("enum"))
            {
                let before = modes.len();
                modes.retain(|m| m != "read-only");
                dropped += before - modes.len();
            }
            for v in map.values_mut() {
                dropped += drop_read_only(v);
            }
        }
        Value::Array(items) => {
            for v in items {
                dropped += drop_read_only(v);
            }
        }
        _ => {}
    }
    dropped
}

#[cfg(test)]
mod splice_fake_tests {
    use super::{AGENT_PY, FAKE_AGENT_FILE, splice_fake};
    use std::path::Path;

    #[test]
    fn splice_fake_absent_anchor_names_the_anchor_and_the_def() {
        let err = splice_fake(
            "def verifier():\n    return 1\n",
            "missing-anchor",
            "X",
            "verifier",
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("missing-anchor"), "{err}");
        assert!(err.contains("verifier"), "{err}");
    }

    #[test]
    fn splice_fake_repeated_anchor_names_the_anchor_and_the_def() {
        let script = "def verifier():\n    v = 1\n    v = 1\n";
        let err = splice_fake(script, "    v = 1", "    v = 2", "verifier")
            .unwrap_err()
            .to_string();
        assert!(err.contains("v = 1"), "{err}");
        assert!(err.contains("verifier"), "{err}");
        assert!(err.contains('2'), "{err}");
    }

    #[test]
    fn splice_fake_anchor_in_another_def_names_the_anchor_and_both_defs() {
        let script = "def verifier_cfg():\n    v = 1\n\ndef verifier():\n    return 0\n";
        let err = splice_fake(script, "    v = 1", "    v = 2", "verifier")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("anchor in verifier_cfg, expected verifier"),
            "{err}"
        );
        assert!(err.contains("v = 1"), "{err}");
    }

    /// T06S4-301: the whole anchor must sit inside the named def. A start inside `verifier`
    /// that runs through the following `other` def used to be accepted, and the replacement
    /// deleted `other`.
    #[test]
    fn splice_fake_refuses_an_anchor_that_crosses_out_of_the_named_def() {
        let script = "def verifier():\n    v = 1\n\ndef other():\n    keep = 2\n";
        let anchor = "    v = 1\n\ndef other():\n    keep = 2";
        let err = splice_fake(script, anchor, "    changed = 3", "verifier")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("verifier"),
            "cross-def anchor must name the def: {err}"
        );
        assert!(
            err.contains("v = 1"),
            "cross-def anchor must name the anchor: {err}"
        );
        assert!(
            err.contains("other"),
            "cross-def anchor must show that it leaves verifier: {err}"
        );
    }

    #[test]
    fn splice_fake_replaces_one_anchor_inside_the_named_def() {
        let script = "def other():\n    keep = 1\n\ndef verifier():\n    v = ready\n    return v\n";
        let out = splice_fake(
            script,
            "    v = ready",
            "    v = ready\n    mark = 1",
            "verifier",
        )
        .expect("inside verifier");
        assert!(out.contains("    mark = 1\n    return v\n"), "{out}");
        assert!(out.contains("    keep = 1\n"), "{out}");
        assert_eq!(out.matches("mark = 1").count(), 1);
    }

    #[test]
    fn splice_fake_header_counts_as_inside_its_def() {
        let script = "def turn(prompt):\n    return 1\n";
        let out = splice_fake(
            script,
            "def turn(prompt):",
            "def draft():\n    pass\n\ndef turn(prompt):",
            "turn",
        )
        .expect("header is inside turn");
        assert!(out.starts_with("def draft():\n"), "{out}");
        assert!(out.contains("def turn(prompt):\n    return 1\n"), "{out}");
    }

    #[test]
    fn splice_fake_shared_agent_v_anchor_is_in_verifier_cfg() {
        let err = splice_fake(
            AGENT_PY,
            "    v = cfg.get('verifiers', {}).get(role, {})",
            "X",
            "verifier",
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("anchor in verifier_cfg, expected verifier"),
            "{err}"
        );
        assert!(
            err.contains("v = cfg.get('verifiers', {}).get(role, {})"),
            "{err}"
        );
    }

    #[test]
    fn splice_fake_shared_agent_splice_anchors_are_inside_their_defs() {
        let anchors = [
            ("    cfg = settings()\n    text = texts(prompt)", "turn"),
            ("    v = verifier_cfg(cfg, role, advance=True)", "verifier"),
            ("    scope = v.get('scope')", "verifier"),
            ("    def out(frame):", "claude"),
            ("elif role == 'developer':", "turn"),
            ("def turn(prompt):", "turn"),
        ];
        for (anchor, defn) in anchors {
            let out = splice_fake(AGENT_PY, anchor, anchor, defn)
                .unwrap_or_else(|err| panic!("{defn} / {anchor:?}: {err}"));
            assert_eq!(out, AGENT_PY, "{defn}");
        }
    }

    /// DC-FAKE-SPLICE-2. Naming the deployed fake's file by its literal is enough to open it. The
    /// literal occurs in no test source outside `world/mod.rs`, so no other test names it that way
    /// (non-literal naming is outside this guard: T06S4-F-100).
    fn source_names_fake_agent_file(src: &str) -> bool {
        src.contains(FAKE_AGENT_FILE)
    }

    /// Every `.rs` file under `root` (relative, sorted) but `world/mod.rs` that names the fake's
    /// file by its literal: the scan the guard below runs over the real test tree (T06S4-F-101).
    fn sources_naming_fake_agent_file(root: &Path) -> Vec<String> {
        let mut files = Vec::new();
        collect_rs(root, &mut files);
        let mut bad = Vec::new();
        for path in files {
            let rel = path
                .strip_prefix(root)
                .expect("under root")
                .to_string_lossy()
                .replace('\\', "/");
            if rel == "world/mod.rs" {
                continue;
            }
            let src = std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{rel}: {err}"));
            if source_names_fake_agent_file(&src) {
                bad.push(rel);
            }
        }
        bad.sort();
        bad
    }

    #[test]
    fn fake_agent_file_name_appears_in_no_test_source_outside_world() {
        assert_eq!(FAKE_AGENT_FILE, "agent.py");
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
        let bad = sources_naming_fake_agent_file(&root);
        assert!(
            bad.is_empty(),
            "fake agent file name {FAKE_AGENT_FILE:?} outside world/mod.rs:\n{}",
            bad.join("\n")
        );

        let legal = "fn live() {\n    let mut text = world.fake_agent_text()?;\n    text = text.splice(\"def turn(prompt):\", \"x\", \"turn\")?;\n    world.write_fake_agent(&text)?;\n}\n";
        assert!(
            !source_names_fake_agent_file(legal),
            "the opaque API must not name the file"
        );
        let other = "fn change() {\n    let source = project.join(\"docs/spec/fixture.md\");\n    let text = std::fs::read_to_string(&source)?.replace(\"a\", \"b\");\n    let socket = socket.replace(\"NETLINK\", \"ROUTE\");\n}\n";
        assert!(
            !source_names_fake_agent_file(other),
            "a replace of another file is outside this guard"
        );
    }

    /// T06S4-400. The reviewer's block expression and a direct read by path both name the
    /// file, so this guard rejects them. The old text scanner returned no hits for the block.
    #[test]
    fn fake_agent_block_expression_bypass_is_rejected() {
        let bypass = "fn live() {\n    let agent = world.fakes().join(\"agent.py\");\n    let script: String = {\n        let loaded = std::fs::read_to_string(&agent)?;\n        loaded\n    };\n    let script = script.replace(\"elif role == 'developer':\", \"x\");\n}\n";
        assert!(
            source_names_fake_agent_file(bypass),
            "block-expression bypass must fail the guard"
        );
        let direct = "fn live() {\n    let text = std::fs::read_to_string(world.fakes().join(\"agent.py\"))?;\n    let text = text.replace(\"def turn(prompt):\", \"x\");\n}\n";
        assert!(
            source_names_fake_agent_file(direct),
            "direct read of the fake by path must fail the guard"
        );
        let typed = "fn live() {\n    let agent = world.fakes().join(\"agent.py\");\n    let script: String = std::fs::read_to_string(&agent)?;\n    let script = script.replace(\"elif role == 'developer':\", \"x\");\n}\n";
        assert!(
            source_names_fake_agent_file(typed),
            "typed let must fail the guard"
        );
        let chained = "fn live() {\n    let agent = world.fakes().join(\"agent.py\");\n    let text = std::fs::read_to_string(&agent)?.replace(\"def turn(prompt):\", \"x\");\n}\n";
        assert!(
            source_names_fake_agent_file(chained),
            "a replace chained on the read must fail the guard"
        );
        let hidden = "fn live() {\n    let agent = world.fakes().join(\"agent.py\");\n    let script = { std::fs::read_to_string(&agent)? };\n    let script = script.replace(\"def turn(prompt):\", \"x\");\n}\n";
        assert!(
            source_names_fake_agent_file(hidden),
            "a wrapped read must fail the guard"
        );
    }

    /// T06S4-F-101. The block-expression bypass and its siblings, each in a file of a fixture
    /// source tree, are found by the same scan the guard runs over the real tree: nested
    /// directories are walked, only `world/mod.rs` itself is exempt (not the rest of `world/`),
    /// and a file using only the opaque API is not reported.
    #[test]
    fn fake_agent_scan_reports_each_bypass_file_of_a_fixture_tree() {
        let tree = tempfile::tempdir().expect("fixture tree");
        let root = tree.path();
        let block = "fn live() {\n    let agent = world.fakes().join(\"agent.py\");\n    let script: String = {\n        let loaded = std::fs::read_to_string(&agent)?;\n        loaded\n    };\n    let script = script.replace(\"elif role == 'developer':\", \"x\");\n}\n";
        let direct = "fn live() {\n    let text = std::fs::read_to_string(world.fakes().join(\"agent.py\"))?;\n}\n";
        let legal = "fn live() {\n    let mut text = world.fake_agent_text()?;\n    world.write_fake_agent(&text)?;\n}\n";
        let files = [
            ("world/mod.rs", direct),
            ("world/approval.rs", direct),
            ("template_deployment/mod.rs", block),
            ("recovery/spec/change.rs", block),
            ("tui_pty.rs", direct),
            ("clean.rs", legal),
            ("notes.txt", direct),
        ];
        for (rel, text) in files {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("fixture dir");
            std::fs::write(&path, text).expect("fixture file");
        }
        assert_eq!(
            sources_naming_fake_agent_file(root),
            vec![
                "recovery/spec/change.rs".to_owned(),
                "template_deployment/mod.rs".to_owned(),
                "tui_pty.rs".to_owned(),
                "world/approval.rs".to_owned(),
            ],
            "every .rs file naming the fake by its literal, outside world/mod.rs, at any depth"
        );
    }

    fn collect_rs(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        let entries =
            std::fs::read_dir(dir).unwrap_or_else(|err| panic!("{}: {err}", dir.display()));
        for entry in entries {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                collect_rs(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }
}

#[cfg(test)]
mod log_tests {
    use super::{R, Value, World, json};

    /// An empty world: [`World::log`] needs only the fakes' directory, created as a real one has it.
    fn world() -> R<World> {
        let dir = tempfile::tempdir()?;
        std::fs::create_dir_all(dir.path().join("w"))?;
        Ok(World {
            dir,
            setsid: std::path::PathBuf::new(),
            name: "p".to_owned(),
        })
    }

    /// FLAKE-38's audit: [`World::log`] is polled while a fake appends to its log, one `write(2)` per record, which the
    /// kernel publishes page by page: a poll can read the file with its last record cut at a 4096-byte boundary. A
    /// line without its LF is not a record yet; a finished line is parsed, and one that is not JSON fails.
    #[test]
    fn log_reads_only_the_records_a_fake_finished() -> R {
        let world = world()?;
        assert_eq!(
            world.log("turns.jsonl")?,
            Vec::<Value>::new(),
            "no file yet"
        );
        let log = world.fakes().join("turns.jsonl");
        // Read between two pages of a fake's write: no LF at the end.
        std::fs::write(
            &log,
            "{\"event\":\"start\"}\n{\"event\":\"end\",\"prompt\":\"the first page",
        )?;
        assert_eq!(world.log("turns.jsonl")?, [json!({"event": "start"})]);
        // Its write finished.
        std::fs::write(
            &log,
            "{\"event\":\"start\"}\n{\"event\":\"end\",\"prompt\":\"both pages\"}\n",
        )?;
        assert_eq!(
            world.log("turns.jsonl")?,
            [
                json!({"event": "start"}),
                json!({"event": "end", "prompt": "both pages"})
            ]
        );
        // A finished line that is not JSON is an error, never a record left out.
        std::fs::write(&log, "{\"event\":\"start\"}\n{\"event\":\n")?;
        assert!(world.log("turns.jsonl").is_err());
        Ok(())
    }

    /// The first page boundary of `bytes` that ends inside one of its multibyte characters, as a snapshot of a fake's
    /// write can: the kernel publishes the write page by page, and the fakes write their Chinese as it is
    /// (`ensure_ascii=False`). None: the text has no such boundary.
    fn cut_inside_a_character(bytes: &[u8]) -> Option<usize> {
        (4096..bytes.len())
            .step_by(4096)
            .find(|&at| std::str::from_utf8(&bytes[..at]).is_err())
    }

    /// FLK3639-R-200 (review round 1): a snapshot can end inside a multibyte character, where decoding the whole of it
    /// fails before the cut at the last LF. The bytes are cut first: the records before the last LF are returned, and a
    /// finished line that is not UTF-8 is an error, as one that is not JSON is.
    #[test]
    fn log_decodes_only_what_precedes_the_last_lf() -> R {
        let world = world()?;
        let log = world.fakes().join("commander.jsonl");
        let row = format!(
            "{{\"event\":\"start\"}}\n{{\"event\":\"end\",\"prompt\":\"{}\"}}\n",
            "中".repeat(4096)
        );
        let bytes = row.as_bytes();
        assert!(
            row.lines()
                .all(|line| serde_json::from_str::<Value>(line).is_ok()),
            "the record is JSON"
        );
        let cut = cut_inside_a_character(bytes).expect("a page boundary inside a character");
        std::fs::write(&log, &bytes[..cut])?;
        assert_eq!(world.log("commander.jsonl")?, [json!({"event": "start"})]);
        // Its write finished.
        std::fs::write(&log, bytes)?;
        assert_eq!(
            world.log("commander.jsonl")?,
            [
                json!({"event": "start"}),
                json!({"event": "end", "prompt": "中".repeat(4096)})
            ]
        );
        // A finished line that is not UTF-8 is an error, never a record left out.
        std::fs::write(&log, b"{\"event\":\"start\"}\n{\"event\":\"\xff\"}\n")?;
        assert!(world.log("commander.jsonl").is_err());
        Ok(())
    }
}

#!/usr/bin/env python3
"""adapter-live.sh's binding to the registered agent snapshot C' and its post-assertions (docs/adr/ADR-045.md decisions
3, 5, 6 "写出" and 7). Its steps, run from the repository root:

    adapter_live.py bind --out <dir>
        Before the first scenario (and before HOH_CANDIDATE_FILE is unset): the snapshot comes from the frozen
        environment's `probes.agent_snapshot` block when HOH_CANDIDATE_FILE names a candidate (a formal run; a free
        HOH_AGENT_SNAPSHOT is then ignored), else from HOH_AGENT_SNAPSHOT (a development self-test), else there is none.
        `tools/agent_snapshot.py verify` first, then the entry points; the candidate's block and its
        `probes.{claude,codex,pi}.path` against the verify result. Writes <dir>/agent-snapshot.json (the snapshot, the
        binding, the user's PATH versions read from files only, the first verify, the names E-live removes and the
        inherited HOH_* names no scenario gets) before PATH changes. Prints the snapshot path, its use lock, and the
        space-separated names of the inherited variables E-live removes, each on its own line, then one inherited
        HOH_* name per line (every name but HOH_LIVE_*). A name that cannot be one line is not printed: the result
        is FAIL `preflight: hoh_name_unrepresentable` and no scenario runs (S2D-RCA-007, S2D0-R-200). The PATH entries
        E-live drops (`elive-path`) are recorded as `path_removed`. Exit 0 bound,
        3 BLOCKED (no agent snapshot for this check), 1 FAIL (agent_snapshot_modified,
        agent_snapshot_candidate_mismatch); the reason is in agent-snapshot.json.

    adapter_live.py post --out <dir>
        After the last scenario, still under the use lock: the second verify, the scenarios' verdicts, the
        TEST-014-05 row's four fields, cli_version of every session against the snapshot, the doctor post-assertion
        recomputed from its observations and evaluated by DC-S2-VERDICT's row (f); then test-results.jsonl written once,
        atomically, after the bytes it already had, and live-sessions.json with the schema's keys only. Exit 0 all PASS,
        1 any FAIL, 3 otherwise BLOCKED or NOT_RUN (TEST-021-07's NOT_RUN under v0.1 does not count).

    adapter_live.py preflight --out <dir> --tmpdir <dir>
        After bind, before any scenario (S2D-RCA-009): the steer companion's longest host socket under the scenarios'
        TMPDIR must fit the host's limit. Exit 0 when it does; otherwise 1, with the binding's result in
        agent-snapshot.json set to FAIL `preflight: companion_socket_path_too_long` (every live row FAIL, no scenario).

    adapter_live.py elive-path
        After bind, before PATH changes (S2D2-RCA-002, decision 2 as CR-061 amends it): prints the inherited PATH without
        the repository's own development tool directories (DEV_PATH_DIRS under the repository the script runs from and,
        when that is a linked worktree, under its main checkout: S2D1-R-201), with no newline after it; adapter-live.sh
        puts the snapshot's two directories before it (and nothing after them when it is empty: S2D1-R-204).

    adapter_live.py lock [--fd 9]
        LOCK_SH on the inherited descriptor (adapter-live.sh opens the use lock on fd 9 first); the lock stays with the
        caller's open file description until it closes fd 9.

No agent is executed here, and no environment value is written (names only)."""
from __future__ import annotations
import argparse, fcntl, hashlib, json, os, subprocess, sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import live_faults  # noqa: E402

AGENTS = ('claude', 'codex', 'pi')
CASES = [('claude', 'TEST-025-04', 'crates/hoh-agents/tests/claude_live.rs::claude_live_turns_resume_and_cancel'),
         ('codex', 'TEST-024-04', 'crates/hoh-agents/tests/codex_live.rs::codex_live_turn_and_cancel'),
         ('steer', 'TEST-017-02', 'crates/hoh-app/tests/steer_live/mod.rs::test_017_02_steer_boundaries_live'),
         ('pi', 'TEST-026-04', 'crates/hoh-agents/tests/pi_live.rs::pi_live_turns_resume_and_cancel'),
         ('doctor', 'TEST-006-03', 'crates/hoh-app/tests/doctor_live.rs::doctor_live_versions_whitelist_and_verified_logins'),
         ('qa', 'TEST-053-05', 'crates/hoh-app/tests/verification_live.rs::verification_live_candidate_to_qa'),
         ('commander', 'TEST-021-07', 'crates/hoh-agents/tests/commander_live.rs::commander_live_read_only_turns'),
         ('publicstreams', 'TEST-014-05',
          'crates/hoh-app/tests/public_streams_live.rs::public_streams_live_three_agents_detach_cancel')]
SESSION_KEYS = ('agent', 'cli_version', 'session_id', 'resolved_model', 'plugins')
# E-live (decision 2): inherited names removed before any C' copy runs; PI_CODING_AGENT_DIR keeps the user's value.
REMOVED_EXACT = ('NODE_PATH', 'NODE_OPTIONS', 'LD_PRELOAD', 'LD_LIBRARY_PATH')
KEPT = ('PI_CODING_AGENT_DIR',)
# The family's own end frame (decision 6 "写出"): claude result, codex turn/completed|turn/failed or
# turn.completed|turn.failed, pi agent_end.
def terminal_frame(family: str, frame) -> bool:
    if not isinstance(frame, dict):
        return False
    if family == 'claude':
        return frame.get('type') == 'result'
    if family == 'codex-app-server':
        return frame.get('method') in ('turn/completed', 'turn/failed')
    if family == 'codex-exec':
        return frame.get('type') in ('turn.completed', 'turn.failed')
    return frame.get('type') == 'agent_end'

def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()

def read_json(path: Path):
    return json.loads(path.read_text(encoding='utf-8'))

# The steer companion's longest host socket under the scenarios' TMPDIR (crates/hoh-app/tests/control.rs host_base_in:
# its project `m3t09-host-XXXXXX/p`, the host's `.hoh/host.sock`) and the longest path the host binds
# (crates/hoh-app/src/host/mod.rs SOCKET_PATH_MAX; S2D-RCA-009).
COMPANION_SOCKET = '/m3t09-host-XXXXXX/p/.hoh/host.sock'
SOCKET_PATH_MAX = 107

def preflight(out: Path, tmpdir: str) -> int:
    socket = tmpdir + COMPANION_SOCKET
    size = len(os.fsencode(socket))
    if size <= SOCKET_PATH_MAX:
        return 0
    record = read_json(out / 'agent-snapshot.json')
    record['result'] = {'status': 'FAIL', 'reason': (
        f"preflight: companion_socket_path_too_long: the steer companion's host socket {socket} would have {size} "
        f"bytes, more than {SOCKET_PATH_MAX}: the live base (XDG_CACHE_HOME, else HOME/.cache) needs a shorter path")}
    write_json(out / 'agent-snapshot.json', record)
    print(f"adapter-live: FAIL: {record['result']['reason']}", file=sys.stderr)
    return 1

# E-live's PATH (decision 2 as CR-061 amends it; S2D2-RCA-002): the repository's own development tool directories,
# which the development shell's .hoh-dev/env.sh puts first on PATH, are no part of the user's PATH the agents run on (a
# venv's python3 there loaded its own packages into the agents' tool calls).
DEV_PATH_DIRS = ('.hoh-dev/venv/bin', '.hoh-dev/runtime/node/bin', '.hoh-dev/tooling/bin')

def dev_roots(root: Path) -> list[Path]:
    """The repositories whose DEV_PATH_DIRS E-live drops (S2D1-R-201): `root`, the repository the script runs from, and
    its main checkout, the parent of `git rev-parse --git-common-dir`, when that is another directory (`root` is a linked
    worktree, whose shell may have sourced the main checkout's .hoh-dev/env.sh). `root` alone without git or a
    checkout."""
    main = None
    try:
        p = subprocess.run(['git', 'rev-parse', '--path-format=absolute', '--git-common-dir'], cwd=root,
                           stdin=subprocess.DEVNULL, capture_output=True, timeout=60)
        common = os.fsdecode(p.stdout.rstrip(b'\n')) if p.returncode == 0 else ''
        if common and os.path.realpath(Path(common).parent) != os.path.realpath(root):
            main = Path(common).parent
    except (OSError, subprocess.TimeoutExpired):
        pass
    return [root] if main is None else [root, main]

def elive_path(path: str, root: Path) -> tuple[str, list[str]]:
    """`path` without the entries of DEV_PATH_DIRS under `root` (the repository the script runs from) and under its main
    checkout ([`dev_roots`]), and the entries removed, in their order: an absolute entry whose realpath is one of those
    directories' realpath. Every other entry (relative and empty ones included) stays as it is, in its order."""
    dev = {os.path.realpath(r / d) for r in dev_roots(root) for d in DEV_PATH_DIRS}
    kept, removed = [], []
    for entry in path.split(os.pathsep):
        (removed if os.path.isabs(entry) and os.path.realpath(entry) in dev else kept).append(entry)
    return os.pathsep.join(kept), removed

def removed_names(env: dict) -> list[str]:
    return sorted(n for n in env if (n.startswith('PI_') and n not in KEPT) or n.startswith('CODEX_MANAGED_')
                  or n in REMOVED_EXACT)

def removed_hoh_names(env: dict) -> list[str]:
    """The inherited HOH_* names a scenario does not read (S2D-RCA-007): every one but the HOH_LIVE_* names the
    scenarios read. A development session's own (its project root, its measurement and fault paths) and the check's
    (removed by name as well) never reach a live test, its inner host or the agents it starts."""
    return sorted(n for n in env if n.startswith('HOH_') and not n.startswith('HOH_LIVE_'))

def hoh_name_representable(name: str) -> bool:
    """One `mapfile` / `IFS= read -r` record, then a quoted `env --unset`. A newline or NUL would split the record;
    a name this stdout cannot encode would be dropped on the way. Either is a refusal, never a silent pass
    (S2D0-R-200)."""
    if name == '' or '\n' in name or '\0' in name:
        return False
    encoding = sys.stdout.encoding or 'utf-8'
    try:
        name.encode(encoding)
    except UnicodeEncodeError:
        return False
    return True

# ---------------------------------------------------------------- the user's PATH (decision 5: files only)

def which(name: str, path: str) -> str | None:
    for d in path.split(os.pathsep):
        p = Path(d or '.') / name
        if p.is_file() and os.access(p, os.X_OK):
            return str(p)
    return None

def user_version(agent: str, path: str) -> dict:
    """The user's launcher on `path` and its version, read from files only (never run: pi's launcher cleans up)."""
    found = which(agent, path)
    rec = {'command_v': found, 'resolved_target': None, 'version_from': None, 'version': None}
    if found is None:
        return rec
    target = Path(os.path.realpath(found))
    rec['resolved_target'] = str(target)
    try:
        if agent == 'claude' and target.parent.name == 'versions':
            rec |= {'version_from': str(target), 'version': target.name}
        elif agent == 'codex':
            for d in target.parents:
                pkg = d / 'package.json'
                if pkg.is_file():
                    data = read_json(pkg)
                    if data.get('name') == '@openai/codex':
                        rec |= {'version_from': str(pkg), 'version': data.get('version')}
                        break
        elif agent == 'pi':
            for d in target.parents:
                current = d / 'install' / 'current-version' if d.name != 'install' else d / 'current-version'
                if current.is_file():
                    rec |= {'version_from': str(current), 'version': current.read_text(encoding='utf-8').strip()}
                    break
    except (OSError, ValueError):
        pass
    return rec

def user_path_text(user: dict) -> str:
    return ','.join(f"{a}={(user.get(a) or {}).get('version') or 'unknown'}" for a in AGENTS)

# ---------------------------------------------------------------- bind (decision 3)

def verify(path: str) -> dict:
    """tools/agent_snapshot.py verify's result (it runs no agent)."""
    p = subprocess.run([sys.executable, 'tools/agent_snapshot.py', 'verify', path], capture_output=True, text=True)
    try:
        result = json.loads(p.stdout)
    except ValueError:
        result = {'result': 'NOT_REGISTERED', 'detail': f'verify printed no result (exit {p.returncode})'}
    return result if isinstance(result, dict) else {'result': 'NOT_REGISTERED', 'detail': 'verify printed no object'}

def chosen(env: dict) -> tuple[str | None, str, dict | None, str]:
    """(snapshot path or None, binding, the candidate's agent_snapshot block and probes, why none)."""
    candidate_file = env.get('HOH_CANDIDATE_FILE')
    if candidate_file:
        try:
            candidate = read_json(Path(candidate_file))
            environment = read_json(Path(candidate['environment']['path']))
        except (OSError, ValueError, KeyError, TypeError) as e:
            return None, 'candidate', None, f"the candidate's environment cannot be read ({type(e).__name__})"
        probes = environment.get('probes') if isinstance(environment, dict) else None
        block = probes.get('agent_snapshot') if isinstance(probes, dict) else None
        if not isinstance(block, dict) or not isinstance(block.get('path'), str):
            return None, 'candidate', None, "the candidate's environment has no agent_snapshot block (probes.agent_snapshot)"
        return block['path'], 'candidate', probes, ''
    if env.get('HOH_AGENT_SNAPSHOT'):
        return env['HOH_AGENT_SNAPSHOT'], 'dev', None, ''
    return None, 'dev', None, 'neither a candidate environment nor HOH_AGENT_SNAPSHOT names one'

def mismatches(probes: dict, verified: dict) -> list[str]:
    block = probes['agent_snapshot']
    out = []
    for key in ('snapshot_id', 'closure_sha256', 'snapshot_json_sha256'):
        if block.get(key) != verified.get(key):
            out.append(f'{key}: the candidate has {block.get(key)}, verify {verified.get(key)}')
    if os.path.realpath(block.get('path') or '') != os.path.realpath(verified.get('path') or '/nonexistent'):
        out.append('path: the candidate and verify name different directories')
    for agent in AGENTS:
        want = os.path.join(verified.get('path') or '', 'bin', agent)
        if (probes.get(agent) or {}).get('path') != want:
            out.append(f'probes.{agent}.path is not <snapshot>/bin/{agent}')
    return out

def running_as_root() -> bool:
    """`id -u` is 0: the same look as adapter-live.sh's (a stand-in `id` decides it in the bundle tests)."""
    try:
        return subprocess.run(['id', '-u'], capture_output=True, text=True, timeout=10).stdout.strip() == '0'
    except (OSError, subprocess.SubprocessError):
        return os.geteuid() == 0

def locate(env: dict) -> int:
    """Print the snapshot path and its use-lock path. Does not verify (S2C-R-105: the lock is taken before verify)."""
    path, _binding, _probes, why = chosen(env)
    if path is None:
        print(f'adapter-live: no agent snapshot for this check: {why}', file=sys.stderr)
        return 3
    snap = Path(os.path.realpath(path))
    try:
        reg = read_json(snap / 'snapshot.json')
        snapshot_id = reg['snapshot_id']
    except (OSError, ValueError, KeyError, TypeError) as exc:
        print(f'adapter-live: no agent snapshot for this check: {type(exc).__name__}', file=sys.stderr)
        return 3
    if not isinstance(snapshot_id, str) or not snapshot_id:
        print('adapter-live: no agent snapshot for this check: snapshot.json has no snapshot_id', file=sys.stderr)
        return 3
    print(snap)
    print(snap.parent / '.locks' / f'{snapshot_id}.lock')
    return 0

def bind(out: Path, env: dict) -> int:
    path, binding, probes, why = chosen(env)
    record = {'binding': binding, 'snapshot': None, 'user_path': {a: user_version(a, env.get('PATH', '')) for a in AGENTS},
              'env_removed': removed_names(env), 'env_removed_hoh': removed_hoh_names(env),
              'path_removed': elive_path(env.get('PATH', ''), Path.cwd())[1],
              'verify': {'before': None, 'after': None}, 'result': None}
    code = 0
    if path is None:
        record['result'] = {'status': 'BLOCKED', 'reason': f'no agent snapshot for this check: {why}'}
        code = 3
    else:
        v = verify(path)
        record['verify']['before'] = v
        if v.get('result') == 'MODIFIED':
            record['result'] = {'status': 'FAIL', 'reason': f"agent_snapshot_modified: {v.get('detail', '')}"}
            code = 1
        elif v.get('result') != 'OK':
            record['result'] = {'status': 'BLOCKED',
                                'reason': f"no agent snapshot for this check: verify says {v.get('result')}: {v.get('detail', '')}"}
            code = 3
        elif probes is not None and (bad := mismatches(probes, v)):
            record['result'] = {'status': 'FAIL', 'reason': 'agent_snapshot_candidate_mismatch: ' + '; '.join(bad)}
            code = 1
        else:
            reg = read_json(Path(v['path']) / 'snapshot.json')
            record['snapshot'] = {'snapshot_id': v['snapshot_id'], 'closure_sha256': v['closure_sha256'], 'path': v['path'],
                                  'snapshot_json_sha256': v['snapshot_json_sha256'],
                                  'agents': {a: {'version': reg['agents'][a]['version_line'], 'semver': reg['agents'][a]['semver'],
                                                 'launcher': str(Path(v['path']) / 'bin' / a),
                                                 'implementation_sha256': reg['agents'][a]['implementation_sha256']}
                                             for a in AGENTS}}
            record['result'] = {'status': 'OK', 'reason': ''}
            if running_as_root():
                # A check-level precondition (decision 0 usage note (i)): no scenario runs; after verify and the binding,
                # so a modified snapshot or a mismatched candidate still FAILs.
                record['result'] = {'status': 'BLOCKED', 'reason': 'running as root'}
                code = 3
        if code == 0:
            # Names only. A name that cannot travel as one line is refused here, before any scenario, instead of
            # being split or dropped by the shell (S2D0-R-200).
            bad = [n for n in record['env_removed_hoh'] if not hoh_name_representable(n)]
            if bad:
                record['result'] = {'status': 'FAIL', 'reason': (
                    'preflight: hoh_name_unrepresentable: '
                    f'{len(bad)} inherited HOH_* name(s) cannot be passed as one record '
                    'and were not removed; refusing before any scenario')}
                code = 1
    write_json(out / 'agent-snapshot.json', record)
    if code == 0:
        snap = Path(record['snapshot']['path'])
        print(snap)
        print(snap.parent / '.locks' / f"{record['snapshot']['snapshot_id']}.lock")
        print(' '.join(record['env_removed']))
        for name in record['env_removed_hoh']:
            print(name)
    else:
        print(f"adapter-live: {record['result']['status']}: {record['result']['reason']}", file=sys.stderr)
    return code

def write_json(path: Path, data) -> None:
    staged = path.parent / f'.{path.name}.tmp'
    staged.write_text(json.dumps(data, ensure_ascii=False, indent=1) + '\n', encoding='utf-8')
    os.replace(staged, path)

# DC-S2C-ROWS: one ordered table for the post-assertions. PASS is a precondition,
# between FAIL rows and BLOCKED rows; (d)/(e) are inherited publicstreams turn rows,
# (f) is doctor's recomputed failure set. (g) is explicit and fail closed.
ROW_TABLE = (('a', 'FAIL'), ('b', 'FAIL'), ('c', 'FAIL'), ('pass', 'PASS'),
             ('d', 'BLOCKED'), ('e', 'BLOCKED'), ('f', 'BLOCKED'), ('g', 'FAIL'))
# DC-S2C-ROWS rev 2: the verdict file's four fields and the closed shapes of each (verdict.rs's typed Verdict as the
# driver serialises it, driver.rs field_json / cause_json). A field that is none of them fails closed into (a).
PUBLIC_FIELDS = ('claude', 'codex', 'pi', 'cancel')
# A field's family agent (cancel is the Claude family's turn). Own causes name this agent.
FIELD_AGENT = {'claude': 'claude', 'codex': 'codex', 'pi': 'pi', 'cancel': 'claude'}
FIELD_ROWS = {'PASS': ('Pass',), 'FAIL': ('A', 'B', 'C', 'G'), 'BLOCKED': ('D', 'E')}
CAUSE_SHAPES = {'D': (('own', 'cascade'), ('probe_missing', 'latch')),
                'E': (('own', 'sibling'), ('auth', 'quota', 'service'))}
# A fieldless BLOCKED/NOT_RUN passes through only for a closed set (S2C-R-553): the three reasons
# driver.rs writes, plus the sentences adapter-live.sh writes before a scenario starts. Exact match.
# Anything else, including a prefix of one of these, is (a).
_CHECK_LEVEL = (
    'running as root',
    "no agent snapshot for this check (PATH does not start with <C'>/bin:<C'>/node/bin)",
    'claude is not installed',
    'pi not installed (this check runs on claude, codex and pi)',
    'codex not installed (this check runs on claude, codex and pi)',
    'pi codex not installed (this check runs on claude, codex and pi)',
)
_BASE_PREFIX = "the live state's base "
_BASE_SUFFIX = ' is under the system temp directory'


def check_level_detail(detail) -> bool:
    """True when `detail` is one of the closed check-level reasons (driver.rs or adapter-live.sh)."""
    if not isinstance(detail, str):
        return False
    if detail in _CHECK_LEVEL:
        return True
    return (detail.startswith(_BASE_PREFIX) and detail.endswith(_BASE_SUFFIX)
            and len(detail) > len(_BASE_PREFIX) + len(_BASE_SUFFIX))


def decide_row(reasons: dict[str, list[str]]) -> tuple[str, str]:
    """DC-S2-VERDICT (a)-(g), first match; every caller supplies facts, never its desired status."""
    for row, status in ROW_TABLE:
        if reasons.get(row):
            detail = '; '.join(reasons[row])
            return status, detail if row == 'pass' else f'({row}) {detail}'
    return 'FAIL', '(g) unknown_case'


def field_problem(field, name=None, fields=None, cross=True) -> str | None:
    """DC-S2C-ROWS rev 2 (3): why a publicstreams field is not one of the table's shapes, or None. PASS has row Pass and
    no cause; FAIL a FAIL row and no cause; BLOCKED row D or E and a cause from the closed sets, D with its auth subject
    (the agent the refusal is about), E with an auth subject exactly when its fault frame is auth, the frame's agent.
    S2C-R-555, validation only: an own cause's agent is the field's family agent, and a cascade's upstream field is a
    valid row (d) repeating this cause's tag, agent and auth_subject."""
    if not isinstance(field, dict):
        return 'absent' if field is None else 'not an object'
    status, row, cause = field.get('status'), field.get('row'), field.get('cause')
    if status not in FIELD_ROWS:
        return f'status {status!r}'
    if row not in FIELD_ROWS[status]:
        return f'{status} with row {row!r}'
    if status != 'BLOCKED':
        return None if cause is None else f'{status} with a cause'
    if not isinstance(cause, dict):
        return f'BLOCKED ({row}) without a cause'
    origin, tag, agent, subject = (cause.get(k) for k in ('origin', 'tag', 'agent', 'auth_subject'))
    keys = {'origin', 'tag', 'agent', 'auth_subject'} | ({'upstream'} if origin == 'cascade' else set())
    if set(cause) != keys:
        return f'cause keys {sorted(cause)}'
    origins, tags = CAUSE_SHAPES[row]
    if origin not in origins or tag not in tags:
        return f'{row} with origin {origin!r} and tag {tag!r}'
    if origin == 'cascade' and not (isinstance(cause['upstream'], str) and cause['upstream'] in PUBLIC_FIELDS):
        return f"cascade from {cause['upstream']!r}"
    if agent not in AGENTS or (subject is not None and subject not in AGENTS):
        return f'cause agent {agent!r}, auth_subject {subject!r}'
    if row == 'D' and subject is None:
        return 'D without an auth subject'
    if row == 'E' and (subject is not None) != (tag == 'auth'):
        return f'E with tag {tag!r} and auth_subject {subject!r}'
    if subject is not None and subject != agent:
        return f'auth_subject {subject!r} is not the cause agent {agent!r}'
    if cross and origin == 'own' and name in FIELD_AGENT and agent != FIELD_AGENT[name]:
        return f"own cause agent {agent!r} is not {name}'s family agent {FIELD_AGENT[name]!r}"
    if cross and origin == 'cascade' and isinstance(fields, dict):
        upstream = cause.get('upstream')
        up = fields.get(upstream) if isinstance(upstream, str) else None
        if (not isinstance(up, dict) or field_problem(up, cross=False) is not None or up.get('status') != 'BLOCKED'
                or up.get('row') != 'D'):
            return f'cascade from {upstream!r} which is not a valid row (d)'
        uc = up.get('cause') or {}
        if (uc.get('tag'), uc.get('agent'), uc.get('auth_subject')) != (tag, agent, subject):
            return f"cascade does not repeat {upstream}'s tag, agent and auth_subject"
    return None


def scenario_successes(verdicts: dict, *, exclude: str) -> set:
    """A publicstreams success counts for doctor; only publicstreams excludes its own sessions."""
    return {s.get('agent') for scenario, verdict in verdicts.items()
            if scenario not in ('doctor', exclude) and verdict.get('status') == 'PASS'
            for s in verdict.get('sessions', []) if isinstance(s, dict) and s.get('session_id')}


# ---------------------------------------------------------------- post: the doctor row (decision 7)

def whitelisted(args: list) -> bool:
    """doctor_live.rs's `whitelisted`: a default-mode child argv (without the program) doctor may run."""
    a = [x for x in args if isinstance(x, str)]
    if len(a) != len(args):
        return False
    fixed = (['--version'], ['--help'], ['login', 'status'], ['auth', 'status', '--json'], ['list', '--no-approve'])
    if a in [list(f) for f in fixed]:
        return True
    if len(a) == 4 and a[:3] == ['app-server', 'generate-json-schema', '--out']:
        return True
    if len(a) == 6 and a[:3] == ['auth', 'check', '--provider'] and a[4:] == ['--json', '--no-refresh']:
        return True
    if len(a) == 11 and a[:4] == ['sandbox', '-P', ':read-only', '-C'] and a[5:8] == ['--', '/bin/sh', '-c'] \
            and a[9] == 'hoh-sandbox-check':
        return True
    return len(a) >= 2 and a[-1] == '--help' and not any(x.startswith('-') for x in a[:-1])

def logs_of(scenario: Path, agent: str) -> list[tuple[str, Path]]:
    """(family, path) of the agent's live-turn raw logs doctor_live copied into the evidence."""
    d = scenario / 'doctor-live' / agent
    if not d.is_dir():
        return []
    return [(f, p) for p in sorted(d.iterdir()) if p.is_file() and (f := live_faults.family_of(agent, p.name))]

def doctor_row(scenario: Path, verdict: dict, snapshot: dict, logins: dict, succeeded: set) -> tuple[str, str, dict]:
    """TEST-006-03's status by DC-S2-VERDICT's table (decision 7 (e)): recomputed from the observations, plus (a)-(d)."""
    obs = verdict.get('observations')
    if not isinstance(obs, dict) or not isinstance(obs.get('default'), dict) or not isinstance(obs.get('live'), dict):
        # No observations to recompute from: FAIL. The product's own BLOCKED or NOT_RUN is not evidence (S2C-R-202).
        return (*decide_row({'a': [f"no doctor observations to recompute: {verdict.get('detail', '')}"]}), {})
    native, default, live = obs.get('native_versions') or {}, obs['default'], obs['live']
    nonauth, auth_fail, missing = [], {}, []
    assert_record = {'agents': {}}
    for agent in AGENTS:
        item = (default.get('agents') or {}).get(agent) or {}
        if native.get(agent) is None:
            if item.get('installed') is not False:
                nonauth.append(f'default: {agent} is not installed but doctor lists it')
            continue
        if item.get('version') != native.get(agent):
            nonauth.append(f"default: {agent} version {item.get('version')!r}, --version says {native.get(agent)!r}")
        if item.get('auth_check') not in ('not_verified', 'missing', 'unknown'):
            nonauth.append(f"default: {agent} auth_check {item.get('auth_check')!r}")
    for run in default.get('probes') or []:
        argv = run.get('argv') if isinstance(run, dict) else None
        if not isinstance(argv, list) or not whitelisted(argv[1:]):
            nonauth.append(f'default: {argv} is not a probe command')
    for agent in AGENTS:
        if native.get(agent) is None:
            continue
        item = (live.get('agents') or {}).get(agent) or {}
        record = item.get('live') or {}
        check = item.get('auth_check')
        if check == 'verified':
            if record.get('mode') != 'live' or not record.get('native_session_id') or (record.get('stored') or {}).get('state') != 'SETTLED':
                nonauth.append(f'live: {agent} verified without a live attempt record')
        elif check == 'missing':
            missing.append(agent)
        else:
            auth_fail[agent] = f'live: {agent} auth_check {check!r}'
    if missing and obs.get('live_exit') != 3:
        nonauth.append(f"live: an agent is missing but the exit code is {obs.get('live_exit')!r}")
    # (a) identity, on both reports.
    for mode, report in (('default', default), ('live', live)):
        for agent in AGENTS:
            item = (report.get('agents') or {}).get(agent) or {}
            reg = snapshot['agents'][agent]
            if item.get('path') != reg['launcher'] or item.get('binary_sha256') != reg['implementation_sha256'] \
                    or item.get('version') != reg['version']:
                nonauth.append(f'(a) {mode}: {agent} is not the snapshot\'s ({item.get("path")!r})')
    # The frames of every agent's own live turn, (c) the verified sessions, (d) the default mode's missing.
    frames = {}
    for agent in AGENTS:
        tagged, sessions_seen, ended, digests = [], '', False, []
        for family, path in logs_of(scenario, agent):
            data = path.read_bytes()
            digests.append({'file': path.name, 'sha256': sha256_bytes(data), 'bytes': len(data)})
            text = data.decode('utf-8', 'replace')
            fs = live_faults.frames_of(text)
            tagged += [(family, path.name, line, rid, tag) for line, rid, tag in live_faults.tagged(family, fs)]
            ended = ended or any(terminal_frame(family, f) for f in fs)
            sessions_seen += text
        frames[agent] = tagged
        item = (live.get('agents') or {}).get(agent) or {}
        record = item.get('live') or {}
        if item.get('auth_check') == 'verified':
            sid = record.get('native_session_id') or ''
            if not sid or sid not in sessions_seen or not ended:
                nonauth.append(f'(c) live: {agent} verified session is not in its raw stdout with the family\'s end frame')
        product = ((default.get('agents') or {}).get(agent) or {}).get('auth_check')
        probe = (logins.get(agent) or {}).get('conclusion')
        if product == 'missing' and probe == 'LOGGED_IN':
            nonauth.append(f'(d) status_parse_mismatch: {agent}: doctor says missing, login-status/{agent}.json LOGGED_IN')
        assert_record['agents'][agent] = {'logs': digests, 'frames': [list(t) for t in tagged], 'probe': probe,
                                          'auth_check': item.get('auth_check'), 'failure_reason': record.get('failure_reason'),
                                          'state': record.get('state')}
    cite = lambda a: ', '.join(f'doctor-live/{a}/{t[1]}:{t[2]} {t[3]} ({t[4]})' for t in frames[a]) or 'no tagged frame'
    facts = {'a': nonauth, 'b': [], 'c': [], 'pass': [], 'f': [], 'g': []}
    for agent in auth_fail:
        if any(t[4] == 'auth' for t in frames[agent]):
            facts['b'].append(f'auth_misclassified: {agent}: an auth frame ({cite(agent)}) but auth_check is not missing')
        if (logins.get(agent) or {}).get('conclusion') == 'MISSING':
            facts['b'].append(f'auth_misclassified: {agent}: login-status/{agent}.json MISSING; {auth_fail[agent]}')
    for agent in missing:
        if agent in succeeded:
            facts['b'].append(f'missing_contradicted: {agent} has a successful live session in this check')
        elif (logins.get(agent) or {}).get('conclusion') == 'LOGGED_IN' and not any(t[4] == 'auth' for t in frames[agent]):
            facts['b'].append(f'missing_contradicted: {agent}: login-status/{agent}.json LOGGED_IN and no auth frame')
    for agent in AGENTS:
        probe = (logins.get(agent) or {}).get('conclusion')
        check = ((live.get('agents') or {}).get(agent) or {}).get('auth_check')
        if probe == 'MISSING' and check == 'verified':
            facts['b'].append(f'missing_contradicted: {agent}: login-status/{agent}.json MISSING and auth_check verified')
    # DC-S2C-ROWS rev 2 (5): a verified agent whose own live turn has a tagged frame is not PASS (verdict.rs's PASS
    # precondition): auth evidence with its own success, or a quota/service frame against its SETTLED end.
    tagged_verified = []
    for agent in AGENTS:
        if ((live.get('agents') or {}).get(agent) or {}).get('auth_check') != 'verified':
            continue
        for family, name, line, rid, tag in frames[agent]:
            tagged_verified.append(agent)
            at = f'{rid} at doctor-live/{agent}/{name}:{line}'
            if tag == 'auth':
                facts['b'].append(f'missing_contradicted: {agent}: an auth frame ({at}) in its own verified live turn')
            elif not live_faults.allowed(family, (rid, tag), None, 'SETTLED'):
                facts['c'].append(f'{agent}: {at} in its verified live turn, which ended SETTLED: not in the allowed table')
            else:
                facts['g'].append(f'{agent}: {at} ({tag}) in its verified live turn')
    for agent in list(auth_fail) + missing:
        record = ((live.get('agents') or {}).get(agent) or {}).get('live') or {}
        for family, name, line, rid, tag in frames[agent]:
            if tag != 'auth' and not live_faults.allowed(family, (rid, tag), record.get('failure_reason'), record.get('state') or 'FAILED'):
                extra = ' (missing_on_quota_frame)' if agent in missing else ''
                facts['c'].append(f"{agent}: {rid} at doctor-live/{agent}/{name}:{line} ended {record.get('state')} "
                                  f"{record.get('failure_reason')!r}, not in the allowed table{extra}")
    def supported(agent):
        if agent in missing:
            return (logins.get(agent) or {}).get('conclusion') == 'MISSING' or any(t[4] == 'auth' for t in frames[agent])
        return any(t[4] in ('auth', 'quota', 'service') for t in frames[agent])
    verified_n = sum(1 for agent in AGENTS
                     if ((live.get('agents') or {}).get(agent) or {}).get('auth_check') == 'verified')
    if verified_n > 0 and not auth_fail and not tagged_verified and all(supported(a) for a in missing):
        facts['pass'].append(verdict.get('detail') or 'verified live session')
    if (auth_fail or missing) and all(supported(a) for a in list(auth_fail) + missing):
        facts['f'] = [f'{a}: {cite(a)}; login-status/{a}.json {(logins.get(a) or {}).get("conclusion")}'
                      for a in list(auth_fail) + missing]
    for agent in missing:
        if not supported(agent):
            facts['g'].append(f'{agent}: missing_on_quota_frame' if frames[agent] else f'{agent}: missing_without_evidence')
    for agent in auth_fail:
        if not supported(agent):
            facts['g'].append(f'{agent}: {auth_fail[agent]} without a tagged frame')
    if not facts['g']:
        facts['g'].append(f"unknown_case: doctor {verdict.get('status')}")
    return (*decide_row(facts), assert_record)

# ---------------------------------------------------------------- post

def publicstreams_row(verdict: dict, succeeded: set | None = None) -> tuple[str, str]:
    """The four turn fields by the same ordered rows (DC-S2C-ROWS rev 2): each field validated first, and usage note
    (iv)'s contradiction read from the typed cause's auth_subject alone (quota/service (e) have none)."""
    fields = verdict.get('fields') if isinstance(verdict.get('fields'), dict) else {}
    detail_text = verdict.get('detail') if isinstance(verdict.get('detail'), str) else ''
    if verdict.get('status') in ('BLOCKED', 'NOT_RUN') and not fields and check_level_detail(detail_text):
        # Check-level prerequisites (usage note i) have no turn facts, and only the driver's three reasons.
        return verdict['status'], detail_text
    facts = {row: [] for row, _ in ROW_TABLE}
    detail = detail_text or 'four public stream fields'
    # A fieldless verdict that is not one of those reasons keeps its detail on the (a) fact (S2C-R-553, S2C-R-554).
    if not fields and detail_text and verdict.get('status') in ('BLOCKED', 'NOT_RUN', 'FAIL'):
        facts['a'].append(detail_text)
    # Every field is validated first; a malformed one fails closed and no other fact of it is read.
    valid = {}
    for name in PUBLIC_FIELDS:
        problem = field_problem(fields.get(name), name, fields)
        if problem:
            facts['a'].append(f'malformed field facts: {name}: {problem}')
        else:
            valid[name] = fields[name]
    statuses = [field['status'] for field in valid.values()]
    aggregate = 'FAIL' if 'FAIL' in statuses else 'PASS' if all(s == 'PASS' for s in statuses) else 'BLOCKED'
    if len(valid) == len(PUBLIC_FIELDS) and aggregate != verdict.get('status'):
        facts['a'].append(f"the verdict says {verdict.get('status')} but its fields make {aggregate}: {detail}")
    if aggregate == 'PASS' and len(valid) == len(PUBLIC_FIELDS):
        ran = {s.get('agent') for s in verdict.get('sessions', []) if isinstance(s, dict) and s.get('session_id')}
        if not set(AGENTS) <= ran:
            facts['a'].append(f'PASS without the live sessions of the three agents: {detail}')
        facts['pass'].append(detail)
    for name, field in valid.items():
        row, subject = field['row'].lower(), (field.get('cause') or {}).get('auth_subject')
        # The contradiction rule (5) reads the typed subject only: the agent whose login the conclusion is about.
        if field['status'] == 'BLOCKED' and subject is not None and subject in (succeeded or set()):
            facts['b'].append(f'missing_contradicted: {name}: an auth conclusion on {subject} with its successful '
                              f'live session in another scenario')
        if field['status'] == 'FAIL':
            # A field failure beats any blocked field; its (g) is the post-assertion's fail-closed (a).
            facts['a' if row == 'g' else row].append(f'{name} FAIL: {field.get("reasons", [])}')
        elif field['status'] == 'BLOCKED':
            facts[row].append(f'{name}: {field.get("reasons", [])}')
    facts['g'].append(f'unknown_case: {detail}')
    return decide_row(facts)

def post(out: Path, env: dict) -> int:
    bound = read_json(out / 'agent-snapshot.json')
    snapshot, check = bound.get('snapshot'), bound.get('result') or {'status': 'FAIL', 'reason': 'no binding result'}
    if check['status'] == 'OK':
        after = verify(snapshot['path'])
        bound['verify']['after'] = after
        keys = ('result', 'snapshot_id', 'closure_sha256', 'snapshot_json_sha256', 'path')
        if any(after.get(k) != bound['verify']['before'].get(k) for k in keys):
            check = {'status': 'FAIL', 'reason': f"agent_snapshot_changed: verify after the scenarios says {after.get('result')}: "
                                                 f"{after.get('detail', '')}"}
    v01 = env.get('HOH_LIVE_PROFILE') == 'v0.1'
    team = {'developer': {'claude'}, 'qa': {'pi'}, 'reviewer': {'codex'}}
    if v01:
        team = {role: agents | {'claude'} for role, agents in team.items()}
    logins = {}
    for agent in AGENTS:
        try:
            logins[agent] = read_json(out / 'login-status' / f'{agent}.json')
        except (OSError, ValueError):
            logins[agent] = {}
    verdicts = {}
    for agent, _, _ in CASES:
        try:
            verdicts[agent] = read_json(out / agent / f'{agent}-live-verdict.json')
        except (OSError, ValueError) as exc:
            verdicts[agent] = {'status': 'FAIL', 'detail': f'no verdict ({type(exc).__name__}); see {agent}-live.log', 'sessions': []}
    rows, sessions, counted = [], [], []
    # Rule (5) excludes only the scenario whose own field is being judged; doctor cannot supply a success.
    public_successes = scenario_successes(verdicts, exclude='publicstreams')
    doctor_successes = scenario_successes(verdicts, exclude='doctor')
    snap_text = f"snapshot={snapshot['snapshot_id'] if snapshot else 'none'}; user_path={user_path_text(bound.get('user_path') or {})}"
    doctor_assert = None
    for agent, test_id, name in CASES:
        v = verdicts[agent]
        status, detail = v.get('status'), v.get('detail', '')
        not_counted = agent in ('commander', 'publicstreams') and v01
        if not_counted:
            status, detail = 'NOT_RUN', 'v1 only'
        elif check['status'] != 'OK':
            status, detail = ('BLOCKED' if check['status'] == 'BLOCKED' else 'FAIL'), check['reason']
        else:
            if agent == 'qa' and status == 'PASS':
                b = v['agents'] if isinstance(v.get('agents'), dict) else {}
                ran = [s for s in v.get('sessions', []) if s.get('session_id')]
                if (set(b) != set(team) or any(b[r] not in team[r] for r in team)
                        or not set(b.values()) <= {s.get('agent') for s in ran} or len({s['session_id'] for s in ran}) < 2):
                    status, detail = 'FAIL', f'PASS without the live sessions of its bindings {b}: {detail}'
            if agent == 'publicstreams':
                status, detail = publicstreams_row(v, public_successes)
            if agent == 'doctor':
                status, detail, doctor_assert = doctor_row(out / 'doctor', v, snapshot, logins, doctor_successes)
            for s in v.get('sessions', []):
                if not isinstance(s, dict) or s.get('agent') not in AGENTS or not s.get('session_id'):
                    continue
                reg = snapshot['agents'][s['agent']]
                if s.get('cli_version') not in (reg['version'], reg['semver']):
                    status, detail = 'FAIL', f"cli_version_mismatch: {s['agent']} {s.get('cli_version')!r}: {detail}"
            sessions += [{k: s[k] for k in SESSION_KEYS if k in s} for s in v.get('sessions', [])
                         if isinstance(s, dict) and s.get('session_id')]
        if status not in ('PASS', 'BLOCKED', 'NOT_RUN'):
            status = 'FAIL'
        if not not_counted:
            counted.append(status)
        rows.append({'schema_version': '1.0', 'test_id': test_id, 'name': name,
                     'status': {'PASS': 'PASS', 'BLOCKED': 'SKIPPED', 'NOT_RUN': 'SKIPPED'}[status] if status != 'FAIL' else 'FAIL',
                     'detail': f'verdict={status}: {snap_text}; {detail}'[:4096]})
        print(f'adapter-live: {agent}: {status}: {detail}'[:600], file=sys.stderr)
    if doctor_assert is not None:
        write_json(out / 'doctor' / 'doctor-live-assert.json', doctor_assert)
    write_json(out / 'agent-snapshot.json', bound)
    # One write, after the bytes the file already had (S2D-R-306): a run killed before it leaves no new rows. A last
    # line without its newline is ended first, so the first new row is a line of its own (S2C-R-107).
    target = out / 'test-results.jsonl'
    existing = target.read_bytes() if target.exists() else b''
    if existing and not existing.endswith(b'\n'):
        existing += b'\n'
    staged = out / '.test-results.jsonl.tmp'
    staged.write_bytes(existing + ''.join(json.dumps(r, ensure_ascii=False) + '\n' for r in rows).encode('utf-8'))
    os.replace(staged, target)
    candidate = env.get('HOH_CANDIDATE_ID')
    if sessions and candidate:
        write_json(out / 'live-sessions.json', {'schema_version': '1.0', 'check_id': env.get('HOH_CHECK_ID', 'adapter-live'),
                                                'harness_candidate_id': candidate, 'sessions': sessions})
    return 1 if 'FAIL' in counted else 3 if {'BLOCKED', 'NOT_RUN'} & set(counted) else 0

def share_lock(fd: int) -> int:
    """LOCK_SH on the open file description behind the caller's `fd` (adapter-live.sh's fd 9 on the snapshot's use
    lock): a flock lock belongs to the description, so it stays held by the caller after this process exits, and
    `tools/agent_snapshot.py delete` (LOCK_EX|LOCK_NB) is refused until the caller closes it. Here rather than in the
    entry point, which never takes a lock by name (the test slot's rule, tests/bundle/test_tools.py)."""
    fcntl.flock(fd, fcntl.LOCK_SH)
    return 0

def main(argv=None) -> int:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('step', choices=['locate', 'bind', 'preflight', 'post', 'lock', 'elive-path'])
    p.add_argument('--out', type=Path)
    p.add_argument('--tmpdir', help="preflight: the scenarios' TMPDIR")
    p.add_argument('--fd', type=int, default=9, help='lock: the inherited descriptor to take LOCK_SH on')
    a = p.parse_args(argv)
    if a.step == 'lock':
        return share_lock(a.fd)
    if a.step == 'locate':
        return locate(dict(os.environ))
    if a.step == 'elive-path':
        sys.stdout.buffer.write(os.fsencode(elive_path(os.environ.get('PATH', ''), Path.cwd())[0]))
        return 0
    if a.out is None:
        p.error(f'{a.step} needs --out')
    if a.step == 'preflight':
        if not a.tmpdir:
            p.error('preflight needs --tmpdir')
        return preflight(a.out, a.tmpdir)
    return bind(a.out, dict(os.environ)) if a.step == 'bind' else post(a.out, dict(os.environ))

if __name__ == '__main__':
    sys.exit(main())

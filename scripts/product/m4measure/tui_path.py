"""The release TUI path: the driver's launch, the TUI's readback and registration, the proxy's facts (M4-T10 S2-B; plan
§4 P1 and P3; docs/adr/ADR-042.md decision 1, the TUI row).

The driver `m4_measure tui` runs in its literal scope like the SSE driver (Private.launcher: the launcher service and
`hoh-m4-driver-<exec>-<path>-run.scope`, taskset 0-3). It owns the PTY master and starts the TUI itself, in the TUI's
own literal scope `hoh-m4-tui-<exec>-<n>.scope` (private.tui_unit) in the slice:

    setsid --ctty --wait systemd-run --user --scope --quiet [--expand-environment=no] --unit=hoh-m4-tui-<exec>-<n>
        --slice=<slice> -p MemoryMax=8589934592 -p MemorySwapMax=0 -p CPUQuota=400% -- taskset -c 0-3 <hoh> attach <run>

with the PTY slave as fds 0-2. The driver is not a session leader, so setsid(1) does not fork: the child becomes a
session leader and takes fd 0 as its controlling terminal (`--ctty`, TIOCSCTTY); systemd-run, running as the caller
for a scope (systemd-run(1)), moves itself into the new scope and execs taskset, which execs hoh: one pid throughout.

Here:
- `scope_duty`: the TUI's scope is a duty of the path's ledger, by its name, before the driver's release (the driver
  creates it; it is stopped by name like the driver's own scope).
- `driver_argv`: `m4_measure tui ...`; the driver starts the proxy as `m4_measure proxy ...` (its own executable).
- `ready_readback`: after the driver's D/ready.json, the driver's scope and process (Private.driver_readback) and the
  proxy it started (its child, in its scope) are read back and registered with the guardian.
- `tui_readback`: after D/tui.json, the TUI's scope and process: its cgroup is the literal scope's ControlGroup inside
  the slice (never the driver's scope), it is a session leader whose controlling terminal is the PTY slave (stat
  tty_nr is the slave's device, tpgid its process group, fds 0-2 the slave, the master's foreground group), its
  Cpus_allowed_list is within 0-3, its exe the measured hoh. Then the scope (unit) and the process are registered
  with the guardian and D/tui-registered.json lets the driver send its first input.
- The facts tui_judge reads: `classify`, `cache_facts` (tui_judge.cache_clause), `command_facts`, `read_jsonl`.
  The proxy's evidence is complete or the round is invalid (DC-T10S2B-OBS O6): its exit status, its final summary (the
  last line), a `start` for every request record and a record for every `start`, no stray bytes, failed connection or
  unreadable exchange, and an end for every request. Anything else poisons the facts (`invalid`) so that
  tui_judge.cache_clause and `detach_verdict` return OBSERVATION_INVALID, never a normal verdict (`cache_verdict`,
  `detach_verdict` say why). Command facts are per attempt (O7).
"""
from __future__ import annotations

import json
import os
from pathlib import Path

import private
import tui_judge
from deadline import Deadline
from derive import result
from private import SetupError
from proc import alive_as, cgroup_of, parent, start_time, stat_fields, write_json

READY_S = 60.0       # the driver's D/ready.json after its launcher started: the PTY opened, the proxy ready
TUI_S = 120.0        # D/tui.json after the release: the TUI's first stable screen
STEP_S = 0.02
DESCRIPTOR_ROUTES = ('events', 'timeline')
# A descriptor page without `limit` reads the route's default: crates/hoh-app/src/host/query.rs:261 (Timeline,
# parse_timeline_filter) and :499 (Events, parse_event_filter), both parse_limit(params, 100, 500) (:179-197).
LIMIT_DEFAULT = 100


def scope_duty(p, ledger, unit: str):
    """The TUI's scope, a duty of `ledger` by its name before the driver (which creates it) is released."""
    scope = unit + '.scope'
    return ledger.register('scope', scope, stop=lambda: p.stop_unit(scope), ended=lambda: p.unit_ended(scope))


def driver_argv(*, exe, d: Path, project: Path, run: str, hoh, unit: str, slice_name: str, no_expansion: bool,
                extra: tuple = ()) -> list[str]:
    return [str(exe), 'tui', '--dir', str(d), '--project', str(project), '--run', run, '--hoh', str(hoh),
            '--tui-unit', unit, '--slice', slice_name, *(['--no-expansion'] if no_expansion else []), *map(str, extra)]


def read_json(path: Path):
    try:
        return json.loads(path.read_text())
    except (OSError, ValueError):
        return None


def wait_json(path: Path, seconds: float, until=None) -> dict:
    got = Deadline.after(seconds).wait(lambda: read_json(path), STEP_S, until=until)
    if not got.ok:
        raise SetupError('DRIVER_IDENTITY_UNREAD', {'missing': str(path), 'late_s': got.late})
    return got.value


def cpus_within(pid: int) -> tuple[str, bool]:
    read = private.cpus_allowed(pid)
    return read, private.cpu_list(read) <= private.CPU_SET


def ready_readback(p, rec: dict, d: Path, until=None) -> dict:
    """The driver's ready.json: the driver read back and registered (its scope, its process), then its proxy."""
    ready = wait_json(d / 'ready.json', READY_S, until)
    driver = ready['driver']
    read = p.driver_readback(rec, int(driver['pid']))
    if read['driver']['start_time'] != str(driver['start_time']):
        raise SetupError('DRIVER_IDENTITY_UNREAD', {'driver': driver, 'read': read['driver']})
    proxy = ready['proxy']['process']
    pid, start = int(proxy['pid']), str(proxy['start_time'])
    try:
        cpus, within = cpus_within(pid)
        seen = {'pid': pid, 'start_time': start_time(pid), 'parent': parent(pid), 'cgroup': cgroup_of(pid),
                'Cpus_allowed_list': cpus}
    except (OSError, ValueError, IndexError) as exc:
        raise SetupError('DRIVER_IDENTITY_UNREAD', {'proxy': proxy, 'error': str(exc)}) from None
    if not (seen['start_time'] == start and seen['parent'] == int(driver['pid'])
            and seen['cgroup'] == read['driver']['cgroup'] and within):
        raise SetupError('DRIVER_IDENTITY_UNREAD', {'proxy': seen, 'driver': read['driver']})
    p.register({'kind': 'process', 'pid': pid, 'start': start, 'role': 'tui-proxy', 'group': 'release'})
    rec['proxy_readback'] = seen
    return {'ready': ready, 'driver': read, 'proxy': seen}


def tty_device(tty_nr: int) -> tuple[int, int]:
    """stat's tty_nr (the kernel's new_encode_dev) as (major, minor)."""
    return (tty_nr >> 8) & 0xfff, (tty_nr & 0xff) | ((tty_nr >> 12) & 0xfff00)


def tui_readback(p, d: Path, hoh, until=None) -> dict:
    """The TUI in its literal scope with the PTY slave as its controlling terminal, read back, then registered."""
    tui = wait_json(d / 'tui.json', TUI_S, until)
    unit, pid, start = tui['unit'], int(tui['pid']), str(tui['start_time'])
    scope = p.show(unit, 'Id,ControlGroup,InvocationID,Slice,ActiveState')
    rdev = int(tui['pty']['rdev'])
    read = {'tui': tui, 'scope': scope}
    try:
        fields = stat_fields(pid)
        read['process'] = {
            'start_time': fields[19], 'pgrp': int(fields[2]), 'session': int(fields[3]), 'tty_nr': int(fields[4]),
            'tpgid': int(fields[5]), 'cgroup': cgroup_of(pid), 'Cpus_allowed_list': private.cpus_allowed(pid),
            'exe': os.readlink(f'/proc/{pid}/exe'),
            'fds': [os.readlink(f'/proc/{pid}/fd/{n}') for n in range(3)]}
    except (OSError, ValueError, IndexError) as exc:
        raise SetupError('TUI_IDENTITY_UNREAD', {'error': str(exc), 'read': read}) from None
    proc = read['process']
    inside = p.records['slice']['ControlGroup'].rstrip('/') + '/'
    checks = {
        'alive': alive_as(pid, start),
        'literal_scope': scope.get('Id') == unit and scope.get('ControlGroup', '').endswith('/' + unit),
        'in_slice': scope.get('ControlGroup', '').startswith(inside),
        'in_its_scope': proc['cgroup'] == scope.get('ControlGroup'),
        'session_leader': proc['session'] == pid and proc['pgrp'] == pid,
        'ctty_is_slave': tty_device(proc['tty_nr']) == (os.major(rdev), os.minor(rdev)),
        'foreground': proc['tpgid'] == proc['pgrp'] == int(tui['master_foreground']),
        'stdio_is_slave': proc['fds'] == [tui['pty']['path']] * 3,
        'cpus': private.cpu_list(proc['Cpus_allowed_list']) <= private.CPU_SET,
        'exe': proc['exe'] == os.path.realpath(hoh),
    }
    read['checks'] = checks
    if not all(checks.values()):
        raise SetupError('TUI_IDENTITY_UNREAD', read)
    p.register({'kind': 'unit', 'name': unit, 'runtime_dir': str(p.runtime), 'role': 'tui', 'group': 'release'})
    p.register({'kind': 'process', 'pid': pid, 'start': start, 'role': 'tui', 'group': 'release'})
    write_json(d / 'tui-registered.json', {'unit': unit, 'pid': pid, 'start_time': start})
    return read


# -- the proxy's facts, as tui_judge reads them ----------------------------------------------------------------------
def read_jsonl(path: Path) -> list[dict]:
    try:
        lines = path.read_text().splitlines()
    except OSError:
        return []
    return [json.loads(line) for line in lines if line.strip()]


def classify(method: str, path: str) -> str:
    """A request's kind for tui_judge.cache_clause: descriptor pages (Event and Timeline pages), body pages (an
    artifact's bytes), the Run, the event stream, a command, else other."""
    parts = [x for x in path.split('/') if x]
    if method == 'POST' and parts == ['v1', 'commands']:
        return 'command'
    if method != 'GET' or parts[:1] != ['v1']:
        return 'other'
    rest = parts[1:]
    if rest == ['events']:
        return 'events'
    if len(rest) == 2 and rest[0] == 'runs':
        return 'run'
    if len(rest) == 2 and rest[0] == 'artifacts':
        return 'body'
    if (len(rest) == 3 and rest[0] == 'runs' and rest[2] in DESCRIPTOR_ROUTES) or rest == ['timeline'] \
            or rest == ['project', 'events']:
        return 'descriptors'
    return 'other'


def _int_or_none(text):
    try:
        return int(text)
    except (TypeError, ValueError):
        return None


def _limit(r: dict):
    """The page's limit: the query's value, or the route's default when a descriptor page carries none (R-112); an
    explicit value that is not an integer stays None (OBSERVATION_INVALID)."""
    query = r.get('query') or {}
    if 'limit' not in query and classify(r.get('method', ''), r.get('path', '')) == 'descriptors':
        return LIMIT_DEFAULT
    return _int_or_none(query.get('limit'))


def _is_int(value) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def proxy_problems(lines: list[dict], proxy_exit) -> list[str]:
    """Why the proxy's log is not complete evidence (O6), empty when it is: the exit status 0, the final summary as the
    last line (ok, no unjoined relay, no log error, its request counts those of the log), each request's `start` and
    its record by (conn, seq) once each, no `stray` or `connect_failed` line, no record marked `invalid`."""
    problems = []
    if proxy_exit != 0:
        problems.append(f'the proxy exit is {str(proxy_exit)[:40]}, not 0')
    rows = [line for line in lines if isinstance(line, dict)]
    if len(rows) != len(lines):
        problems.append('a log line is not an object')
    starts = [(r.get('conn'), r.get('seq')) for r in rows if r.get('type') == 'start']
    ends = [(r.get('conn'), r.get('seq')) for r in rows if r.get('type') == 'request']
    final = rows[-1] if rows and rows[-1].get('type') == 'final' else None
    if final is None:
        problems.append('no final summary as the last line')
    else:
        if final.get('ok') is not True or final.get('unjoined_relays') != 0 or final.get('log_errors') != 0:
            problems.append('the final summary is not ok')
        if final.get('requests_started') != len(starts) or final.get('requests_ended') != len(ends):
            problems.append('the final summary counts other requests than the log')
    if len(set(starts)) != len(starts) or len(set(ends)) != len(ends):
        problems.append('a request logged twice')
    if set(starts) - set(ends):
        problems.append(f'{len(set(starts) - set(ends))} request start(s) without an end')
    if set(ends) - set(starts):
        problems.append(f'{len(set(ends) - set(starts))} request record(s) without a start')
    for r in rows:
        if r.get('type') in ('stray', 'connect_failed'):
            problems.append(f"{r['type']} on connection {str(r.get('conn'))[:20]}")
        elif r.get('type') == 'request' and r.get('invalid'):
            problems.append(f"request {str(r.get('conn'))[:20]}/{str(r.get('seq'))[:20]}: {str(r['invalid'])[:80]}")
    return problems[:10]


def cache_facts(lines: list[dict], attach: dict, proxy_exit) -> dict:
    """The proxy's log as tui_judge.cache_clause's facts: each request from its start to its body end (the close of an
    abandoned page), its kind, limit, items, range and body bytes; each SSE frame's seq and the public text it carried.
    `attach` is {start_mono_ns, stable_mono_ns, head_seq} (the driver's attach instants, the getRun watermark);
    `proxy_exit` the proxy's exit status (the driver's result.json teardown.proxy.exit). Evidence that is not complete
    (proxy_problems, or a converted request without its start or its end) is listed in `invalid` and poisons
    `requests` with a malformed first entry: cache_clause returns OBSERVATION_INVALID."""
    requests = []
    for r in lines:
        if not isinstance(r, dict) or r.get('type') != 'request':
            continue
        span = r.get('range')
        requests.append({'kind': classify(r.get('method', ''), r.get('path', '')),
                         'start_mono_ns': r.get('start_mono_ns'), 'headers_mono_ns': r.get('headers_mono_ns'),
                         'end_mono_ns': r.get('end_mono_ns'), 'ended_by': r.get('ended_by'),
                         'bytes': r.get('bytes'), 'limit': _limit(r),
                         'items': r.get('items'), 'range': span if isinstance(span, list) else None,
                         'path': r.get('path'), 'status': r.get('status')})
    frames = [{'seq': f.get('seq'), 'body_bytes': f.get('text_bytes')} for f in lines
              if isinstance(f, dict) and f.get('type') == 'sse']
    invalid = proxy_problems(lines, proxy_exit)
    for index, r in enumerate(requests):
        if not _is_int(r['start_mono_ns']) or not _is_int(r['end_mono_ns']):
            invalid.append(f'request {index}: no start or no end')
    if invalid:
        # First, so that no verdict of a later request is returned before it.
        requests.insert(0, {'kind': None, 'invalid': invalid[:10]})
    return {'requests': requests, 'attach': dict(attach), 'sse_frames': frames, 'invalid': invalid[:10]}


def cache_verdict(facts: dict) -> dict:
    """cache_clause on `facts`, or OBSERVATION_INVALID with the reasons when the proxy's evidence is not complete."""
    if facts.get('invalid'):
        return result('FAIL', 'OBSERVATION_INVALID', error=facts['invalid'])
    return tui_judge.cache_clause(facts)


def command_facts(lines: list[dict]) -> dict:
    """The commands the TUI sent through the proxy, per attempt (O7): each `POST /v1/commands` request's command name
    and id with its start and its response head, sorted by start. Retries of one id merge in `by_id` only when their
    names agree. `commands` lists each distinct (name, command_id) in start order (a retry of one id is no second
    entry; two names for one id are two). Two names for one id, a command request whose body did not parse (a null name
    or id) or an attempt without a start is listed in `invalid` (OBSERVATION_INVALID, `detach_verdict`); such a
    command enters `commands` with a null name, which tui_judge.detach_clause refuses."""
    attempts, problems, commands, seen = [], [], [], set()
    for r in lines:
        if not isinstance(r, dict) or r.get('type') != 'request':
            continue
        c = r.get('command')
        if not c and classify(r.get('method', ''), r.get('path', '')) != 'command':
            continue
        name = c.get('name') if isinstance(c, dict) else None
        cid = c.get('command_id') if isinstance(c, dict) else None
        if not isinstance(name, str) or not name or not isinstance(cid, str) or not cid:
            problems.append(f"request {str(r.get('conn'))[:20]}/{str(r.get('seq'))[:20]}: a command that does not parse")
            commands.append({'name': None, 'command_id': cid if isinstance(cid, str) else None})
            continue
        if not _is_int(r.get('start_mono_ns')):
            problems.append(f'command {cid[:80]}: an attempt without its start')
            continue
        attempts.append({'name': name, 'command_id': cid, 'start_mono_ns': r.get('start_mono_ns'),
                         'response_mono_ns': r.get('headers_mono_ns'), 'status': r.get('status'),
                         'ended_by': r.get('ended_by')})
    attempts.sort(key=lambda a: a['start_mono_ns'])
    by_id: dict = {}
    for a in attempts:
        entry = by_id.setdefault(a['command_id'], {'name': a['name'], 'command_id': a['command_id'], 'attempts': []})
        if entry['name'] != a['name']:
            problems.append(f"command {a['command_id'][:80]}: two names, {entry['name'][:40]} and {a['name'][:40]}")
        entry['attempts'].append(a)
        if (a['name'], a['command_id']) not in seen:
            seen.add((a['name'], a['command_id']))
            commands.append({'name': a['name'], 'command_id': a['command_id']})
    return {'commands': commands, 'attempts': attempts, 'by_id': by_id, 'invalid': problems[:10]}


def detach_verdict(samples: list[dict], clocks: dict, readers: dict, commands: dict) -> dict:
    """tui_judge.detach_clause, or OBSERVATION_INVALID with the reasons when the command facts are not complete."""
    if commands.get('invalid'):
        return result('FAIL', 'OBSERVATION_INVALID', error=commands['invalid'])
    return tui_judge.detach_clause(samples, clocks, readers)


def input_samples(d: Path, size: str) -> list[dict]:
    """The driver's input samples of one size (judge.terminal_p95's samples)."""
    return read_jsonl(d / 'samples' / f'tui_input-{size}.jsonl')

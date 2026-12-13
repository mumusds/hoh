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
- The facts the judges read pass ONE validation boundary (DC-T10S2B-OBS r2 E1): `evidence` turns the raw records (the
  proxy's log as `read_jsonl` reads it, the driver's result.json, its input samples per size, the getRun watermark)
  into an `Evidence`, valid or OBSERVATION_INVALID with its reasons. Every converter takes only that value: `cache_facts`
  and `cache_verdict` (tui_judge.cache_clause), `command_facts` (per attempt, O7), `detach_sample` and
  `detach_verdict` (tui_judge.detach_clause), `input_samples` (judge.terminal_p95), `attach_window` (the Q6 attach
  window); none reads a raw record, and on an invalid value each gives OBSERVATION_INVALID, never a normal verdict.
"""
from __future__ import annotations

import json
import os
import re
from dataclasses import dataclass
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
# An explicit `limit` as the host parses it (R-308; the lead's Q1 ruling: the host's grammar, an erratum to DC r2's
# 'decimal digits only'): query.rs:76-100 percent_decode (the proxy's `decode` does the same, `+` a blank), then
# parse_limit :179-197, `raw.parse::<usize>()`, i.e. usize::from_str: Rust's integer grammar, which accepts a leading
# `+`, then ASCII decimal digits only (no blank, no `_`, no other digit), at most usize::MAX; then the route's range
# 1..=max, which tui_judge.cache_clause checks (CACHE_PAGE_LIMIT).
LIMIT_GRAMMAR = re.compile(r'\+?[0-9]+')
USIZE_MAX = 2 ** 64 - 1
# A command attempt belongs to a detach sample when it overlaps [Enter - 1 s, the sample's end] (R-312: by time window
# and by ownership, the commands this TUI's own proxy forwarded; never by the SendInput's id).
DETACH_LOOKBACK_NS = 1_000_000_000
LINE_TYPES = ('start', 'request', 'sse', 'connection', 'connect_failed', 'stray', 'final')
FINAL_COUNTS = ('connections', 'relays_started', 'relays_joined', 'unjoined_relays', 'connect_failed', 'requests_started',
                'requests_ended', 'requests', 'uploads_truncated', 'sse_frames', 'log_errors')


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
def read_jsonl(path: Path) -> list:
    """The lines of a JSON-lines file as written; a line that does not decode is None (the boundary refuses it); a
    missing file is no line."""
    try:
        lines = path.read_text().splitlines()
    except OSError:
        return []
    out = []
    for line in lines:
        if not line.strip():
            continue
        try:
            out.append(json.loads(line))
        except ValueError:
            out.append(None)
    return out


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


def _is_int(value) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


@dataclass(frozen=True)
class Request:
    """One request record that passed the boundary."""
    conn: int
    seq: int
    kind: str
    method: str
    path: str
    start: int
    headers: int | None
    end: int
    ended_by: str
    bytes: int | None
    limit: int | None
    items: int | None
    range: tuple | None
    status: int | None
    command: tuple | None      # (name, command_id) of a POST /v1/commands


@dataclass(frozen=True)
class Event:
    """One `sse` line that passed the boundary: its event stream's connection, its seq, the public text it carried."""
    conn: int
    seq: int | None
    text_bytes: int


@dataclass(frozen=True)
class Attach:
    """The Q6 attach window: the attach start, the first screen, the stable time (a quiet settle), the getRun
    watermark."""
    start: int
    first_screen: int | None
    stable: int
    head_seq: int


@dataclass(frozen=True)
class Evidence:
    """The validated evidence of one TUI run (DC-T10S2B-OBS r2 E1), built only by `evidence`: `invalid` lists why it is
    OBSERVATION_INVALID (then it holds no fact), else every fact passed the boundary's checks."""
    invalid: tuple = ()
    requests: tuple = ()
    events: tuple = ()
    attach: Attach | None = None
    samples: tuple = ()        # ((size, (sample, ...)), ...) as the driver wrote them
    sent: tuple = ()           # ((size, (id, ...)), ...)


def _raw_limit(r: dict, kind: str, problems: list):
    """The page's limit: an explicit value by the host's grammar (LIMIT_GRAMMAR), or the route's default when a
    descriptor page carries none (R-112); an explicit value the host would not parse is a problem."""
    query = r.get('query')
    if not isinstance(query, dict):
        problems.append(f'request {_raw_name(r)}: no query')
        return None
    if 'limit' not in query:
        return LIMIT_DEFAULT if kind == 'descriptors' else None
    raw = query['limit']
    if not isinstance(raw, str) or not LIMIT_GRAMMAR.fullmatch(raw) or int(raw) > USIZE_MAX:
        problems.append(f'request {_raw_name(r)}: limit {str(raw)[:20]!r} is not the host\'s integer')
        return None
    return int(raw)


def _raw_unrepeated(r: dict, problems: list) -> bool:
    """The request's query repeats no key (fix 2b, Q5): the host refuses a repeated key after decoding it
    (crates/hoh-app/src/host/query.rs:54-75, `Duplicate`), so a repeated `limit` (the key a converter reads) or any
    other repeated key is a page the host never served as the record reads it; the proxy names them in
    `query_repeated` (proxy.rs `target`), a record without that list of names is incomplete."""
    repeated = r.get('query_repeated')
    if not isinstance(repeated, list) or not all(isinstance(k, str) for k in repeated):
        problems.append(f'request {_raw_name(r)}: no query_repeated fact')
        return False
    if repeated:
        problems.append(f"request {_raw_name(r)}: query key(s) repeated: {', '.join(k[:20] for k in repeated[:5])}")
        return False
    return True


def _raw_name(r) -> str:
    return f"{str(r.get('conn'))[:20]}/{str(r.get('seq'))[:20]}" if isinstance(r, dict) else '?'


def _raw_key(r):
    conn, seq = r.get('conn'), r.get('seq')
    return (conn, seq) if _is_int(conn) and _is_int(seq) else None


def _raw_final(rows: list, problems: list):
    """The final summary: the last line, the only one, every count an integer, ok, nothing failed (O6, r2 E1, E2)."""
    finals = [r for r in rows if r.get('type') == 'final']
    if not rows or rows[-1].get('type') != 'final' or len(finals) != 1:
        problems.append('no final summary as the only last line')
        return None
    final = rows[-1]
    if any(not _is_int(final.get(k)) for k in FINAL_COUNTS):
        problems.append('the final summary lacks a count')
        return None
    if final.get('ok') is not True or any(final[k] != 0 for k in ('unjoined_relays', 'connect_failed',
                                                                  'uploads_truncated', 'log_errors')):
        problems.append('the final summary is not ok')
    if not final['connections'] == final['relays_started'] == final['relays_joined']:
        problems.append('the final summary: relays joined, relays started and connections differ')
    if not final['requests_started'] == final['requests_ended'] == final['requests']:
        problems.append('the final summary: requests started and ended differ')
    return final


def _raw_requests(rows: list, problems: list) -> list:
    """Every request: one `start` line before its one record, the two agreeing, its end at or after its start, its
    response head an int or an explicit none within them, its upload delivered, its facts readable (O6, r2 E1, E2)."""
    starts, out = {}, []
    for index, r in enumerate(rows):
        kind = r.get('type')
        if kind == 'start':
            key = _raw_key(r)
            if key is None or key in starts or not _is_int(r.get('start_mono_ns')) \
                    or not isinstance(r.get('method'), str) or not isinstance(r.get('path'), str):
                problems.append(f'start line {_raw_name(r)}: malformed or twice')
                continue
            starts[key] = (index, r)
        elif kind == 'request':
            key = _raw_key(r)
            start = starts.pop(key, None) if key is not None else None
            if start is None:
                problems.append(f'request {_raw_name(r)}: no start line before its record, or twice')
                continue
            _, line = start
            out.append(_raw_request(r, line, problems))
    if starts:
        problems.append(f'{len(starts)} request start(s) without a record')
    return out


def _raw_request(r: dict, line: dict, problems: list):
    name = _raw_name(r)
    method, path, start, end = r.get('method'), r.get('path'), r.get('start_mono_ns'), r.get('end_mono_ns')
    if (method, path, start) != (line['method'], line['path'], line['start_mono_ns']):
        problems.append(f'request {name}: its record contradicts its start line')
        return None
    if not _is_int(end) or end < start:
        problems.append(f'request {name}: no end at or after its start')
        return None
    if 'headers_mono_ns' not in r or 'status' not in r:
        problems.append(f'request {name}: no response head fact')
        return None
    head = r['headers_mono_ns']
    if head is not None and (not _is_int(head) or not start <= head <= end):
        problems.append(f'request {name}: a response head outside its span')
        return None
    if r.get('invalid'):
        problems.append(f"request {name}: {str(r['invalid'])[:80]}")
        return None
    if r.get('upload_state') != 'delivered' or not _is_int(r.get('upload_bytes')) \
            or r.get('wire_in') != r.get('upload_bytes'):
        problems.append(f'request {name}: its upload was not delivered')
        return None
    if not isinstance(r.get('ended_by'), str):
        problems.append(f'request {name}: no ended_by')
        return None
    if not _raw_unrepeated(r, problems):
        return None
    kind = classify(method, path)
    command = r.get('command')
    if kind == 'command' or command is not None:
        cname = command.get('name') if isinstance(command, dict) else None
        cid = command.get('command_id') if isinstance(command, dict) else None
        if not isinstance(cname, str) or not cname or not isinstance(cid, str) or not cid:
            problems.append(f'request {name}: a command that does not parse')
            return None
        command = (cname, cid)
    limit = _raw_limit(r, kind, problems)
    span = r.get('range')
    for field in ('bytes', 'items', 'status'):
        if r.get(field) is not None and not _is_int(r.get(field)):
            problems.append(f'request {name}: {field} is not an integer')
            return None
    return Request(conn=r['conn'], seq=r['seq'], kind=kind, method=method, path=path, start=start, headers=head,
                   end=end, ended_by=r['ended_by'], bytes=r.get('bytes'), limit=limit, items=r.get('items'),
                   range=tuple(span) if isinstance(span, list) else None, status=r.get('status'), command=command)


def _raw_connections(rows: list, final, problems: list) -> list:
    """Per connection: one `connection` line, its event count equal to its `sse` lines and to its event streams'
    frames, every event JSON (R-313); every relay's connect succeeded (E2); no stray bytes; the counts equal the
    summary's."""
    events, lines, counts = [], {}, {}
    for r in rows:
        kind = r.get('type')
        if kind not in LINE_TYPES:
            problems.append(f'a line of an unknown type {str(kind)[:20]}')
        elif kind in ('stray', 'connect_failed'):
            problems.append(f'{kind} on connection {str(r.get("conn"))[:20]}')
        elif kind == 'connection':
            conn = r.get('conn')
            if not _is_int(conn) or conn in lines or not _is_int(r.get('sse_frames')):
                problems.append(f'connection line {str(conn)[:20]}: malformed or twice')
                continue
            lines[conn] = r['sse_frames']
        elif kind == 'sse':
            conn, seq = r.get('conn'), r.get('seq')
            if not _is_int(conn) or not (seq is None or _is_int(seq)) or not _is_int(r.get('text_bytes')) \
                    or r.get('json') is not True:
                problems.append(f'event on connection {str(conn)[:20]}: malformed or not JSON')
                continue
            counts[conn] = counts.get(conn, 0) + 1
            events.append(Event(conn=conn, seq=seq, text_bytes=r['text_bytes']))
    if final is not None:
        if sorted(lines) != list(range(1, final['connections'] + 1)):
            problems.append('the connection lines are not the summary\'s connections')
        if sum(counts.values()) != final['sse_frames']:
            problems.append('the summary counts other events than the log')
        if sum(r.get('type') == 'start' for r in rows) != final['requests_started'] \
                or sum(r.get('type') == 'request' for r in rows) != final['requests_ended']:
            problems.append('the summary counts other requests than the log')
    frames = {}
    for r in rows:
        if r.get('type') == 'request' and _is_int(r.get('frames')) and r.get('conn') in lines:
            frames[r['conn']] = frames.get(r['conn'], 0) + r['frames']
    for conn, n in lines.items():
        if counts.get(conn, 0) != n or frames.get(conn, 0) != n:
            problems.append(f'connection {conn}: {counts.get(conn, 0)} event line(s), {n} counted, '
                            f'{frames.get(conn, 0)} in its event streams')
    if set(counts) - set(lines):
        problems.append('events on a connection without its line')
    return events


def _raw_driver(driver, problems: list, head_seq):
    """The driver's result: done, a valid observation, the proxy's exit 0, one boot (the proxy's clock on the
    driver's boot), the attach settled quiet with its stable time, every settle quiet (R-311: the first screen and each
    size's end recorded; a cap or the TUI's end anywhere is invalid)."""
    if not isinstance(driver, dict):
        problems.append('no driver result')
        return None
    if driver.get('ended_by') != 'done':
        problems.append(f"the driver ended by {str(driver.get('ended_by'))[:60]}")
    observation = driver.get('observation')
    if not isinstance(observation, dict) or observation.get('status') != 'valid':
        problems.append('the driver\'s observation is not valid')
    teardown = driver.get('teardown')
    proxy = teardown.get('proxy') if isinstance(teardown, dict) else None
    exit_ = proxy.get('exit') if isinstance(proxy, dict) else None
    if exit_ != 0 or isinstance(exit_, bool):
        problems.append(f'the proxy exit is {str(exit_)[:40]}, not 0')
    clocks = driver.get('clocks')
    boots = [c.get('boot_id') if isinstance(c, dict) else None
             for c in (clocks.get(k) for k in ('driver', 'proxy'))] if isinstance(clocks, dict) else [None]
    if None in boots or len(set(boots)) != 1:
        problems.append('the proxy and the driver are not on one boot')
    attach = driver.get('attach')
    window = None
    if not isinstance(attach, dict) or attach.get('settled') != 'quiet' or not _is_int(attach.get('start_mono_ns')) \
            or not _is_int(attach.get('stable_mono_ns')) or not _is_int(head_seq):
        problems.append('the attach did not settle quiet with a stable time')
    else:
        start, stable, first = attach['start_mono_ns'], attach['stable_mono_ns'], attach.get('first_screen_mono_ns')
        if not start <= stable or not (first is None or (_is_int(first) and start <= first <= stable)):
            problems.append('the attach window is out of order')
        else:
            window = Attach(start=start, first_screen=first, stable=stable, head_seq=head_seq)
    sizes = []
    for key in ('sent', 'seen'):
        value = driver.get(key)
        if isinstance(value, dict):
            sizes += [k for k in value if k not in sizes]
    settles = {}
    for entry in driver.get('log') if isinstance(driver.get('log'), list) else [None]:
        if isinstance(entry, dict) and 'settle' in entry:
            if entry.get('outcome') != 'quiet':
                problems.append(f"settle {str(entry.get('settle'))[:40]}: {str(entry.get('outcome'))[:20]}")
            settles[entry['settle']] = entry.get('outcome')
    # An input not seen within its bound is settled at its own id before the chain check (tui.rs `after`).
    late = [u.get('id') for u in driver.get('unseen') or [] if isinstance(u, dict) and u.get('status') in ('late', 'timeout')]
    for at in ['first-screen'] + [f'{size}/end' for size in sizes] + late:
        if not isinstance(at, str) or at not in settles:
            problems.append(f'settle {str(at)[:40]}: not recorded')
    return window


def _raw_samples(driver: dict, samples, problems: list):
    """Per size the driver's samples: one per seen id, each its size's, F1's frame index, latency = visible - start,
    start <= read <= visible; the seen ids among the sent ones."""
    sent, seen = driver.get('sent'), driver.get('seen')
    if not isinstance(samples, dict) or not all(isinstance(x, dict) and all(isinstance(v, list) for v in x.values())
                                                for x in (sent, seen, samples)):
        problems.append('the driver\'s sent, seen or samples are malformed')
        return (), ()
    out = []
    for size in sorted(set(seen) | set(samples)):
        rows = samples.get(size, [])
        ids = []
        for s in rows:
            if not isinstance(s, dict) or s.get('size') != size or not isinstance(s.get('id'), str) \
                    or any(not _is_int(s.get(k)) for k in ('start_mono_ns', 'visible_mono_ns', 'read_mono_ns',
                                                           'latency_ns', 'frame_index')) \
                    or s['latency_ns'] != s['visible_mono_ns'] - s['start_mono_ns'] \
                    or not s['start_mono_ns'] <= s['read_mono_ns'] <= s['visible_mono_ns']:
                problems.append(f'a sample of {size[:20]} is malformed')
                break
            ids.append(s['id'])
        if len(set(ids)) != len(ids) or set(ids) != set(seen.get(size, [])) or len(ids) != len(seen.get(size, [])) \
                or not set(ids) <= set(sent.get(size, [])):
            problems.append(f'the samples of {size[:20]} are not the seen inputs')
        out.append((size, tuple(dict(s) for s in rows)))
    return tuple(out), tuple((size, tuple(ids)) for size, ids in sent.items())


def evidence(proxy_lines: list, driver: dict, samples: dict | None = None, head_seq=None) -> Evidence:
    """THE validation boundary (DC-T10S2B-OBS r2 E1): the proxy's log (`read_jsonl`), the driver's result.json, its
    input samples per size ({size: lines of tui_input-<size>.jsonl}) and the getRun watermark into an Evidence; any
    check failing makes it OBSERVATION_INVALID with the reasons, and it then holds no fact. The checks: the proxy's
    exit 0; every line an object of a known type; the final summary the only last line, ok, its counts those of the
    log (requests started == ended == records; relays joined == started == connections; no failed connect, no upload
    not delivered, no log error); every request one start line before its one record, the two agreeing, its end at or
    after its start, a response head (an int within its span or an explicit null), its upload delivered (E2), its
    facts readable; per connection one line whose event count equals its `sse` lines and its event streams' frames,
    every event JSON (R-313); every command attempt's name and id, never two names for one id (R-304); no repeated
    query key (fix 2b, Q5); an explicit limit by the host's grammar (R-308); the driver done with a valid observation,
    one boot, the attach settled quiet, every settle quiet and the first screen's and each size's end recorded (R-311);
    the samples those seen (F1's frame index, their times in order)."""
    problems = []
    if not isinstance(proxy_lines, list):
        proxy_lines = []
        problems.append('no proxy log')
    rows = [r for r in proxy_lines if isinstance(r, dict)]
    if len(rows) != len(proxy_lines):
        problems.append('a log line is not an object')
    final = _raw_final(rows, problems)
    requests = _raw_requests(rows, problems)
    events = _raw_connections(rows, final, problems)
    names = {}
    for r in requests:
        if r is not None and r.command is not None:
            name, cid = r.command
            if names.setdefault(cid, name) != name:
                problems.append(f'command {cid[:80]}: two names, {names[cid][:40]} and {name[:40]}')
    window = _raw_driver(driver, problems, head_seq)
    rows_by_size, sent = ((), ())
    if isinstance(driver, dict):
        rows_by_size, sent = _raw_samples(driver, {} if samples is None else samples, problems)
    if problems or window is None or None in requests:
        return Evidence(invalid=tuple(problems[:10]) or ('the evidence is incomplete',))
    return Evidence(requests=tuple(requests), events=tuple(events), attach=window, samples=rows_by_size, sent=sent)


# -- the converters: each takes only the validated Evidence ----------------------------------------------------------
def attach_window(ev: Evidence) -> dict:
    """The Q6 attach window, {start_mono_ns, first_screen_mono_ns, stable_mono_ns, head_seq}, or {invalid}."""
    if ev.invalid or ev.attach is None:
        return {'invalid': list(ev.invalid)}
    a = ev.attach
    return {'start_mono_ns': a.start, 'first_screen_mono_ns': a.first_screen, 'stable_mono_ns': a.stable,
            'head_seq': a.head_seq}


def cache_facts(ev: Evidence) -> dict:
    """tui_judge.cache_clause's facts: each request from its start to its body end (the close of an abandoned page), its
    kind, limit, items, range and body bytes; each event's seq and the public text it carried; the attach window. On
    invalid evidence `requests` starts with a malformed entry (cache_clause returns OBSERVATION_INVALID) and `invalid`
    says why."""
    if ev.invalid:
        return {'requests': [{'kind': None, 'invalid': list(ev.invalid)}], 'attach': attach_window(ev),
                'sse_frames': [], 'invalid': list(ev.invalid)}
    requests = [{'kind': r.kind, 'start_mono_ns': r.start, 'headers_mono_ns': r.headers, 'end_mono_ns': r.end,
                 'ended_by': r.ended_by, 'bytes': r.bytes, 'limit': r.limit, 'items': r.items,
                 'range': None if r.range is None else list(r.range), 'path': r.path, 'status': r.status}
                for r in ev.requests]
    attach = {'start_mono_ns': ev.attach.start, 'stable_mono_ns': ev.attach.stable, 'head_seq': ev.attach.head_seq}
    return {'requests': requests, 'attach': attach,
            'sse_frames': [{'seq': e.seq, 'body_bytes': e.text_bytes} for e in ev.events], 'invalid': []}


def cache_verdict(ev: Evidence) -> dict:
    """cache_clause on the evidence, or OBSERVATION_INVALID with the reasons."""
    if ev.invalid:
        return result('FAIL', 'OBSERVATION_INVALID', error=list(ev.invalid))
    return tui_judge.cache_clause(cache_facts(ev))


def _command_requests(ev: Evidence) -> list:
    return sorted((r for r in ev.requests if r.command is not None), key=lambda r: r.start)


def _attempt(r: Request) -> dict:
    return {'name': r.command[0], 'command_id': r.command[1], 'start_mono_ns': r.start, 'response_mono_ns': r.headers,
            'end_mono_ns': r.end, 'status': r.status, 'ended_by': r.ended_by}


def command_facts(ev: Evidence) -> dict:
    """The commands the TUI sent through the proxy, per attempt (O7, R-304): each attempt's name, id, start, end and
    response head (null: none came), sorted by start; `by_id` groups the attempts of one id (the boundary refused two
    names for one id); `commands` lists each distinct (name, command_id) in start order. Invalid evidence: no command,
    `invalid` says why."""
    if ev.invalid:
        return {'commands': [], 'attempts': [], 'by_id': {}, 'invalid': list(ev.invalid)}
    requests = _command_requests(ev)
    names, groups = {}, {}
    for r in requests:
        name, cid = r.command
        names.setdefault(cid, name)
        groups.setdefault(cid, []).append(_attempt(r))
    return {'commands': [{'name': names[cid], 'command_id': cid} for cid in groups],
            'attempts': [_attempt(r) for r in requests],
            'by_id': {cid: {'name': names[cid], 'command_id': cid, 'attempts': attempts}
                      for cid, attempts in groups.items()},
            'invalid': []}


def detach_sample(ev: Evidence, *, id: str, tui: dict, enter: int, exit: int, restore: int, lock: dict) -> dict:
    """One tui_judge.detach_clause sample from the evidence of its TUI's run (R-312): `commands` every command whose
    attempt overlaps [Enter - 1 s, the sample's end] (the commands this TUI's proxy forwarded, by time, whatever their
    id); `send_input` the SendInput in flight at the Enter (an attempt spanning it, no response by then: its first
    attempt's start, its first response), None when none was (the judge's busy proof fails: OBSERVATION_INVALID)."""
    end = max(exit, restore)
    requests = [] if ev.invalid else _command_requests(ev)
    commands = []
    for r in requests:
        c = {'name': r.command[0], 'command_id': r.command[1]}
        if r.end >= enter - DETACH_LOOKBACK_NS and r.start <= end and c not in commands:
            commands.append(c)
    send = None
    for cid in dict.fromkeys(r.command[1] for r in requests if r.command[0] == 'SendInput'):
        mine = [r for r in requests if r.command[1] == cid]
        responses = [r.headers for r in mine if r.headers is not None]
        first = min(responses) if responses else None
        if any(r.start <= enter <= r.end for r in mine) and (first is None or first > enter):
            send = {'command_id': cid, 'start_mono_ns': mine[0].start, 'response_mono_ns': first}
    return {'id': id, 'tui': tui, 'enter_mono_ns': enter, 'exit_mono_ns': exit, 'restore_mono_ns': restore,
            'lock': lock, 'send_input': send, 'commands': commands}


def detach_verdict(ev: Evidence, samples: list, clocks: dict, readers: dict) -> dict:
    """tui_judge.detach_clause on samples built from the evidence, or OBSERVATION_INVALID with the reasons."""
    if ev.invalid:
        return result('FAIL', 'OBSERVATION_INVALID', error=list(ev.invalid))
    return tui_judge.detach_clause(samples, clocks, readers)


def input_samples(ev: Evidence, size: str) -> dict:
    """The driver's input samples of one size (judge.terminal_p95's samples) and its sent ids, or {invalid}."""
    if ev.invalid:
        return {'samples': [], 'sent': [], 'invalid': list(ev.invalid)}
    rows, sent = dict(ev.samples), dict(ev.sent)
    return {'samples': [dict(s) for s in rows[size]] if size in rows else [],
            'sent': list(sent[size]) if size in sent else [], 'invalid': []}

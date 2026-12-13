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
- The facts the judges read pass ONE validation boundary (DC-T10S2B-OBS r2 E1, r3 V1): `evidence` checks the raw
  records (the proxy's log as `read_jsonl` reads it, the driver's result.json, its input samples per size, the getRun
  watermark) against a declared schema, SCHEMA (every consumed record type, field by field: kind, range or grammar,
  required, nullable) and RELATIONS (the facts between records the verdicts depend on), and gives an `Evidence`, valid
  or OBSERVATION_INVALID with its reasons, each naming its record and field or its relation. The validated value
  exposes only declared fields (DERIVED). Every converter takes only that value: `cache_facts` and `cache_verdict`
  (tui_judge.cache_clause), `command_facts` (per attempt, O7), `detach_sample` and `detach_verdict`
  (tui_judge.detach_clause, one run per sample, R-402), `input_samples` (judge.terminal_p95), `attach_window` (the Q6
  attach window); none reads a raw record, and on an invalid value each gives OBSERVATION_INVALID, never a normal
  verdict.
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
# 1..=LIMIT_MAX (parse_limit(params, 100, 500)), which the boundary checks for a descriptor page (r3 V1, R-408; the host
# refuses a page outside it, so a recorded page outside it is no page the host served).
LIMIT_GRAMMAR = re.compile(r'\+?[0-9]+')
USIZE_MAX = 2 ** 64 - 1
LIMIT_MAX = 500
# A command attempt belongs to a detach sample when it overlaps [Enter - 1 s, the sample's end] (R-312: by time window
# and by ownership, the commands this TUI's own proxy forwarded; never by the SendInput's id).
DETACH_LOOKBACK_NS = 1_000_000_000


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
    """The lines of a JSON-lines file as written; a line that does not decode (UTF-8, then JSON) is None (the boundary
    refuses it, R-407); a missing file is no line."""
    try:
        data = path.read_bytes()
    except OSError:
        return []
    out = []
    for raw in data.split(b'\n'):
        if not raw.strip():
            continue
        try:
            out.append(json.loads(raw.decode('utf-8')))
        except (UnicodeDecodeError, ValueError, RecursionError):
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


# -- the declared schema (DC-T10S2B-OBS r3 V1) ----------------------------------------------------------------------
# Every record the converters consume, field by field: its kind (type and grammar), its range, whether it is required
# and whether null is one of its values. The record types: the proxy's log lines (proxy.rs: `start`, `request`, `sse`,
# `connection`, `final`; `stray`, `connect_failed` and `unattributed` are known and always refused), the driver's
# result.json (tui.rs `run`) with its attach window, its two clocks, its settle and hold log entries and its input
# states, the driver's input samples (tui.rs `record`) and the getRun watermark. A field not declared is never read; a
# value outside its declaration is OBSERVATION_INVALID with the record and field named, never an exception.
U64 = 2 ** 64 - 1
TOKEN = re.compile(r"[!#$%&'*+.^_`|~0-9A-Za-z-]+")      # an HTTP method: RFC 9110's token
SIZE = re.compile(r'[1-9][0-9]{1,3}x[1-9][0-9]{1,3}')   # `<cols>x<rows>` (screen.rs Size::name)
INPUT_ID = re.compile(r'([1-9][0-9]{1,3}x[1-9][0-9]{1,3})/[1-9][0-9]{0,6}')   # `<size>/<k>` (tui.rs plan)
TEXT_MAX = 8192


@dataclass(frozen=True)
class Field:
    """One declared field: `kind` int, str, bool, enum, flag (optional, true), object, list, query (str -> str),
    names (a list of str), range ([first, last or null]), command ({name, command_id}), identity ({pid, start_time}),
    clock ({boot_id, time_ns}), ids ({size: [id, ...]}), entries (a list of objects)."""
    name: str
    kind: str
    required: bool = True
    nullable: bool = False
    lo: int = 0
    hi: int = U64
    values: tuple = ()
    grammar: object = None


def F(name, kind, **kw) -> Field:
    return Field(name, kind, **kw)


MONO = dict(lo=0, hi=2 ** 63 - 1)   # a CLOCK_MONOTONIC stamp in ns (i64, >= 0)
SCHEMA = {
    'start': (F('type', 'enum', values=('start',)), F('conn', 'int', lo=1), F('seq', 'int', lo=1),
              F('method', 'str', grammar=TOKEN), F('path', 'str'), F('start_mono_ns', 'int', **MONO),
              F('mono_ns', 'int', **MONO)),
    'request': (F('type', 'enum', values=('request',)), F('conn', 'int', lo=1), F('seq', 'int', lo=1),
                F('method', 'str', grammar=TOKEN), F('path', 'str'), F('query', 'query'), F('query_repeated', 'names'),
                F('range', 'range', nullable=True), F('command', 'command', nullable=True),
                F('start_mono_ns', 'int', **MONO), F('status', 'int', nullable=True, lo=100, hi=599),
                F('headers_mono_ns', 'int', nullable=True, **MONO), F('content_type', 'str', nullable=True),
                F('end_mono_ns', 'int', **MONO),
                F('ended_by', 'enum', values=('body', 'client_close', 'host_close', 'proxy_stop')),
                F('body_state', 'enum', values=('complete', 'cancelled', 'truncated')), F('bytes', 'int'),
                F('wire_out', 'int'), F('frames', 'int'), F('items', 'int', nullable=True), F('trailers', 'bool'),
                F('upload_bytes', 'int'), F('wire_in', 'int'), F('upload_state', 'enum', values=('delivered', 'truncated')),
                F('upload_done_mono_ns', 'int', nullable=True, **MONO),
                F('invalid', 'str', required=False), F('framing_error', 'flag', required=False),
                F('head_incomplete', 'flag', required=False)),
    'sse': (F('type', 'enum', values=('sse',)), F('conn', 'int', lo=1), F('seq', 'int', lo=1),
            F('id', 'str', grammar=re.compile(r'[0-9]{1,20}')), F('mono_ns', 'int', **MONO), F('data_bytes', 'int'),
            F('json', 'bool'), F('text_bytes', 'int')),
    'connection': (F('type', 'enum', values=('connection',)), F('conn', 'int', lo=1),
                   F('ended_by', 'enum', values=('ended', 'client_close', 'host_close', 'proxy_stop')),
                   F('client_eof_mono_ns', 'int', nullable=True, **MONO),
                   F('host_eof_mono_ns', 'int', nullable=True, **MONO), F('sse_frames', 'int'),
                   F('mono_ns', 'int', **MONO)),
    'final': (F('type', 'enum', values=('final',)), F('connections', 'int'), F('relays_started', 'int'),
              F('relays_joined', 'int'), F('unjoined_relays', 'int'), F('requests_started', 'int'),
              F('requests_ended', 'int'), F('requests', 'int'), F('connect_failed', 'int'),
              F('uploads_truncated', 'int'), F('sse_frames', 'int'), F('log_errors', 'int'), F('ok', 'bool'),
              F('swap', 'object', required=False), F('mono_ns', 'int', **MONO)),
    'driver': (F('ended_by', 'enum', values=('done',)), F('driver', 'identity'), F('tui', 'identity'),
               F('clocks', 'object'), F('attach', 'object'), F('sent', 'ids'), F('seen', 'ids'),
               F('unseen', 'entries'), F('retracted', 'entries'), F('interrupted', 'entries'),
               F('unconfirmed', 'entries'), F('observation', 'object'), F('teardown', 'object'), F('log', 'entries')),
    'clock': (F('boot_id', 'str'), F('time_ns', 'str')),
    'attach': (F('start_mono_ns', 'int', **MONO), F('first_screen_mono_ns', 'int', **MONO),
               F('first_screen_read_mono_ns', 'int', required=False, **MONO), F('stable_mono_ns', 'int', **MONO),
               F('settled', 'enum', values=('quiet',)), F('child_pid', 'int', required=False, lo=1)),
    'observation': (F('status', 'enum', values=('valid',)),),
    'teardown': (F('proxy', 'object'),),
    'proxy_exit': (F('exit', 'int', lo=0, hi=0),),
    'settle': (F('settle', 'str'), F('outcome', 'enum', values=('quiet',))),
    'hold': (F('hold', 'str'), F('off', 'object', nullable=True)),
    'state': (F('size', 'str', grammar=SIZE), F('id', 'str', grammar=INPUT_ID)),
    'unseen': (F('size', 'str', grammar=SIZE), F('id', 'str', grammar=INPUT_ID),
               F('status', 'enum', values=('late', 'timeout', 'premature'))),
    'sample': (F('kind', 'enum', values=('input',)), F('size', 'str', grammar=SIZE), F('id', 'str', grammar=INPUT_ID),
               F('start_mono_ns', 'int', **MONO), F('visible_mono_ns', 'int', **MONO), F('latency_ns', 'int', **MONO),
               F('read_mono_ns', 'int', **MONO), F('frame_index', 'int', lo=1), F('clock', 'enum', values=('outer_pty',)),
               F('timer', 'identity'), F('start_reader', 'identity'), F('input', 'str'), F('expected', 'str')),
    'watermark': (F('head_seq', 'int', hi=2 ** 63 - 1),),
}
# The relations between records the verdicts depend on (DC-T10S2B-OBS r3 V1); a problem names its relation.
RELATIONS = {
    'log.objects': 'every line of the proxy log decodes to an object',
    'log.types': "every line's type is one the proxy writes",
    'log.refused': 'no stray bytes, failed connect or unattributed upload (E2, E3)',
    'final.last': 'one final summary, the last line',
    'final.ok': 'the summary ok: no unjoined relay, failed connect, truncated upload or log error',
    'final.relays': 'connections == relays started == relays joined',
    'final.requests': 'requests started == ended == records',
    'final.counts': "the summary's counts are the log's: start lines, records, connection lines, sse lines",
    'start.time': "a start line's own stamp is at or after its request's start",
    'start.unique': 'a (conn, seq) has one start line',
    'request.start': 'every record has one start line before it, the same (conn, seq), method, path and start, and '
                     'every start line its record',
    'request.unique': 'a (conn, seq) has one record',
    'request.connection': "a request's connection is one the summary counts, with its connection line",
    'request.span': 'start <= end; the response head within [start, end]; the upload done at or after the start',
    'request.head': 'a status exactly when a response head time; a body end or body bytes only after a response head',
    'request.upload': 'every upload delivered: every accepted byte written to the host, its upload done timed (E2, '
                      'E3)',
    'request.readable': 'no record the proxy could not read (its `invalid`, R-313)',
    'request.query': "no repeated key (Q5); limit and after by the host's integer grammar (R-308); a descriptor "
                     "page's limit within the route's 1..=500 (host/query.rs parse_limit, R-408)",
    'request.command': 'a POST /v1/commands names its kind and id, no other request carries a command, one id never '
                       'has two names (R-304)',
    'request.range': 'a body page has its Range [first, last]',
    'request.frames': 'events counted only on an event stream',
    'connection.unique': 'one connection line per connection, the connections 1..=summary',
    'connection.events': "per connection: its sse lines == its line's count == its requests' frames",
    'sse.stream': "an event lies in its connection's event-stream response: [head, end]",
    'sse.id': "an event's id is its seq",
    'sse.order': "seq strictly increasing per connection and above its stream's `after` (the watermark it claims)",
    'sse.bytes': "an event's public text within its data",
    'run.identity': 'the run identified: the driver (timer) and its TUI, two processes',
    'run.boot': "the proxy's clock is the driver's (one boot, one time namespace)",
    'attach.window': 'the attach settled quiet: start <= first screen <= stable, its read before its first screen',
    'inputs.terminal': 'every input sent once, with exactly one terminal state (seen, unseen, retracted, unconfirmed, '
                       'interrupted), each state of a sent input',
    'settle.points': 'one settle per point: the first screen first, each late or timed-out input, each size end after '
                     'its inputs, nothing else',
    'samples.seen': "per size one sample per seen input, in the seen order, in its size's file",
    'samples.time': 'latency == visible - start; start <= read <= visible; each input after the attach and after the '
                    "previous one's visible time",
    'samples.frame': 'frame indexes strictly increasing within a size (one frame end per input)',
    'samples.owner': "every sample timed by the run's driver: timer == start_reader == the driver",
    'detach.runs': "one valid run per sample, the runs pairwise distinct (driver and TUI) and on the round's boot",
    'detach.bound': 'each sample the one detach_sample builds from its own run, its TUI the registered one',
}
# The validated values' fields and the declared fields they come from (the completeness test reads it): a converter
# reads only these.
DERIVED = {
    'Run': {'driver': ('driver.driver',), 'tui': ('driver.tui',), 'boot': ('clock.boot_id', 'clock.time_ns')},
    'Request': {'conn': ('request.conn',), 'seq': ('request.seq',), 'kind': ('request.method', 'request.path'),
                'method': ('request.method',), 'path': ('request.path',), 'start': ('request.start_mono_ns',),
                'headers': ('request.headers_mono_ns',), 'end': ('request.end_mono_ns',),
                'ended_by': ('request.ended_by',), 'bytes': ('request.bytes',), 'limit': ('request.query',),
                'items': ('request.items',), 'range': ('request.range',), 'status': ('request.status',),
                'command': ('request.command',)},
    'Event': {'conn': ('sse.conn',), 'seq': ('sse.seq',), 'text_bytes': ('sse.text_bytes',)},
    'Attach': {'start': ('attach.start_mono_ns',), 'first_screen': ('attach.first_screen_mono_ns',),
               'stable': ('attach.stable_mono_ns',), 'head_seq': ('watermark.head_seq',)},
    'Sample': {name: (f'sample.{name}',) for name in ('kind', 'size', 'id', 'start_mono_ns', 'visible_mono_ns',
                                                      'latency_ns', 'read_mono_ns', 'frame_index', 'clock', 'timer',
                                                      'start_reader', 'input', 'expected')},
}


def _raw_ok(f: Field, value) -> bool:
    """`value` within its declaration (null handled by the caller)."""
    kind = f.kind
    if kind == 'int':
        return _is_int(value) and f.lo <= value <= f.hi
    if kind == 'str':
        return isinstance(value, str) and len(value) <= TEXT_MAX and (f.grammar is None or bool(f.grammar.fullmatch(value)))
    if kind == 'bool':
        return value is True or value is False
    if kind == 'flag':
        return value is True
    if kind == 'enum':
        return isinstance(value, str) and value in f.values
    if kind == 'object':
        return isinstance(value, dict)
    if kind in ('list', 'entries'):
        return isinstance(value, list) and (kind == 'list' or all(isinstance(x, dict) for x in value))
    if kind == 'query':
        return isinstance(value, dict) and all(isinstance(k, str) and isinstance(v, str) and len(k) <= TEXT_MAX
                                               and len(v) <= TEXT_MAX for k, v in value.items())
    if kind == 'names':
        return isinstance(value, list) and all(isinstance(k, str) and len(k) <= TEXT_MAX for k in value)
    if kind == 'range':
        return isinstance(value, list) and len(value) == 2 and _is_int(value[0]) and 0 <= value[0] <= U64 \
            and (value[1] is None or (_is_int(value[1]) and value[0] <= value[1] <= U64))
    if kind == 'command':
        return isinstance(value, dict) and set(value) == {'name', 'command_id'}
    if kind == 'identity':
        return isinstance(value, dict) and _is_int(value.get('pid')) and 1 <= value['pid'] <= 2 ** 31 - 1 \
            and _is_int(value.get('start_time')) and 0 <= value['start_time'] <= U64
    if kind == 'ids':
        return isinstance(value, dict) and all(isinstance(k, str) and SIZE.fullmatch(k) and isinstance(v, list)
                                               and all(isinstance(i, str) and INPUT_ID.fullmatch(i) for i in v)
                                               for k, v in value.items())
    raise ValueError(f'undeclared kind {kind}')


def _raw_valid(kind: str, record, problems: list, where: str) -> bool:
    """`record` an object whose every declared field of `kind` is within its declaration."""
    if not isinstance(record, dict):
        problems.append(f'{kind}: {where} is not an object')
        return False
    good = True
    for f in SCHEMA[kind]:
        if f.name not in record:
            if f.required:
                problems.append(f'{kind}.{f.name}: {where} lacks it')
                good = False
            continue
        value = record[f.name]
        if value is None and f.nullable:
            continue
        if value is None or not _raw_ok(f, value):
            problems.append(f'{kind}.{f.name}: {where} has {type(value).__name__} {str(value)[:20]!r}')
            good = False
    return good


def _raw_host_int(raw: str):
    """An explicit query integer as the host parses it (R-308; the lead's Q1 ruling: query.rs:76-100 percent_decode,
    the proxy's `decode` doing the same, then parse_limit :179-197, `raw.parse::<usize>()`: Rust's integer grammar, a
    leading `+`, then ASCII decimal digits only, at most usize::MAX; any number of leading zeros, R-407): the value, or
    None when the host would refuse it."""
    if not LIMIT_GRAMMAR.fullmatch(raw):
        return None
    digits = raw.lstrip('+').lstrip('0') or '0'
    return int(digits) if len(digits) <= 20 and int(digits) <= USIZE_MAX else None


@dataclass(frozen=True)
class Run:
    """The run's verified identity (R-402): the driver (the outer timer) and its TUI, (pid, start_time) each, and the
    boot and time namespace of its clock."""
    driver: tuple
    tui: tuple
    boot: tuple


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
    bytes: int
    limit: int | None
    items: int | None
    range: tuple | None
    status: int | None
    command: tuple | None      # (name, command_id) of a POST /v1/commands


@dataclass(frozen=True)
class Event:
    """One `sse` line that passed the boundary: its event stream's connection, its seq, the public text it carried."""
    conn: int
    seq: int
    text_bytes: int


@dataclass(frozen=True)
class Attach:
    """The Q6 attach window: the attach start, the first screen, the stable time (a quiet settle), the getRun
    watermark."""
    start: int
    first_screen: int
    stable: int
    head_seq: int


@dataclass(frozen=True)
class Sample:
    """One input sample that passed the boundary (tui.rs `record`), its declared fields only."""
    kind: str
    size: str
    id: str
    start_mono_ns: int
    visible_mono_ns: int
    latency_ns: int
    read_mono_ns: int
    frame_index: int
    clock: str
    timer: tuple
    start_reader: tuple
    input: str
    expected: str


@dataclass(frozen=True)
class Evidence:
    """The validated evidence of one TUI run (DC-T10S2B-OBS r2 E1, r3 V1), built only by `evidence`: `invalid` lists
    why it is OBSERVATION_INVALID (then it holds no fact), else every declared field and relation held."""
    invalid: tuple = ()
    run: Run | None = None
    requests: tuple = ()
    events: tuple = ()
    attach: Attach | None = None
    samples: tuple = ()        # ((size, (Sample, ...)), ...) as the driver wrote them
    sent: tuple = ()           # ((size, (id, ...)), ...)


class _Checks:
    """The problems found, each named by its record and field or by its relation."""

    def __init__(self):
        self.problems = []

    def rel(self, name: str, why: str):
        assert name in RELATIONS, name
        self.problems.append(f'{name}: {why}')


def _raw_identity(value) -> tuple:
    return value['pid'], value['start_time']


def _raw_proxy(lines, c: _Checks):
    """The proxy's log: its lines by type, each line valid by its declaration, then the relations between them."""
    if not isinstance(lines, list):
        c.rel('log.objects', 'no proxy log')
        return [], [], []
    if any(not isinstance(line, dict) for line in lines):
        c.rel('log.objects', 'a log line is not an object')
    rows = [line for line in lines if isinstance(line, dict)]
    known = {'start', 'request', 'sse', 'connection', 'final', 'stray', 'connect_failed', 'unattributed'}
    for r in rows:
        kind = r.get('type')
        if not isinstance(kind, str) or kind not in known:
            c.rel('log.types', f'a line of an unknown type {str(kind)[:20]}')
        elif kind in ('stray', 'connect_failed', 'unattributed'):
            c.rel('log.refused', f'{kind} on connection {str(r.get("conn"))[:20]}')
    valid = {kind: [] for kind in ('start', 'request', 'sse', 'connection', 'final')}
    valid['ok'] = set()     # id() of every line valid by its declaration
    for index, r in enumerate(rows):
        kind = r.get('type')
        if kind in ('start', 'request', 'sse', 'connection', 'final') \
                and _raw_valid(kind, r, c.problems, f'line {index + 1}'):
            valid[kind].append(r)
            valid['ok'].add(id(r))
    finals = [r for r in rows if r.get('type') == 'final']
    final = None
    if not rows or rows[-1].get('type') != 'final' or len(finals) != 1:
        c.rel('final.last', 'no final summary as the only last line')
    elif valid['final']:
        final = valid['final'][0]
        if final['ok'] is not True or any(final[k] != 0 for k in ('unjoined_relays', 'connect_failed',
                                                                  'uploads_truncated', 'log_errors')):
            c.rel('final.ok', 'the final summary is not ok')
        if not final['connections'] == final['relays_started'] == final['relays_joined']:
            c.rel('final.relays', 'relays joined, relays started and connections differ')
        if not final['requests_started'] == final['requests_ended'] == final['requests']:
            c.rel('final.requests', 'requests started and ended differ')
        counted = {'requests_started': 'start', 'requests_ended': 'request', 'connections': 'connection',
                   'sse_frames': 'sse'}
        for key, kind in counted.items():
            if sum(r.get('type') == kind for r in rows) != final[key]:
                c.rel('final.counts', f'the summary counts other {kind} lines than the log ({key})')
    return rows, valid, final


def _raw_requests(rows, valid, final, c: _Checks) -> list:
    """The requests: start lines and records paired in log order, each record's facts and relations."""
    conns = {r['conn'] for r in valid['connection']}
    starts, seen_starts, seen_records, out = {}, set(), set(), []
    for r in rows:
        kind = r.get('type')
        if kind == 'start' and id(r) in valid['ok']:
            key = (r['conn'], r['seq'])
            if key in seen_starts:
                c.rel('start.unique', f'start line {key} twice')
                continue
            seen_starts.add(key)
            starts[key] = r
            if r['mono_ns'] < r['start_mono_ns']:
                c.rel('start.time', f'start line {key}: stamped before its start')
        elif kind == 'request' and id(r) in valid['ok']:
            key = (r['conn'], r['seq'])
            if key in seen_records:
                c.rel('request.unique', f'record {key} twice')
                continue
            seen_records.add(key)
            line = starts.pop(key, None)
            if line is None:
                c.rel('request.start', f'record {key}: no start line before it')
                continue
            if (r['method'], r['path'], r['start_mono_ns']) != (line['method'], line['path'], line['start_mono_ns']):
                c.rel('request.start', f'record {key}: its start line differs')
                continue
            out.append(_raw_request(r, key, c))
    if starts:
        c.rel('request.start', f'{len(starts)} start line(s) without a record')
    for key in sorted(seen_starts | seen_records):
        if key[0] not in conns or (final is not None and not 1 <= key[0] <= final['connections']):
            c.rel('request.connection', f'request {key}: on no connection the log has')
    return out


def _raw_request(r: dict, key, c: _Checks):
    before = len(c.problems)
    start, end, head, status, upload_done = (r['start_mono_ns'], r['end_mono_ns'], r['headers_mono_ns'], r['status'],
                                             r['upload_done_mono_ns'])
    if not start <= end or not (head is None or start <= head <= end) or not (upload_done is None or upload_done >= start):
        c.rel('request.span', f'request {key}: its times are out of order')
    if (status is None) != (head is None) or (status is None and (r['ended_by'] == 'body' or r['bytes'] > 0)):
        c.rel('request.head', f'request {key}: status {status}, head {head}, ended by {r["ended_by"]}, '
                              f'{r["bytes"]} body byte(s)')
    if r['upload_state'] != 'delivered' or r['wire_in'] != r['upload_bytes'] or upload_done is None:
        c.rel('request.upload', f'request {key}: its upload was not delivered')
    if 'invalid' in r or 'framing_error' in r or 'head_incomplete' in r:
        c.rel('request.readable', f"request {key}: {str(r.get('invalid'))[:80]}")
    kind = classify(r['method'], r['path'])
    query = r['query']
    limit = None
    if r['query_repeated']:
        c.rel('request.query', f"request {key}: query key(s) repeated: {', '.join(k[:20] for k in r['query_repeated'][:5])}")
    for name in ('limit', 'after'):
        if name in query and _raw_host_int(query[name]) is None:
            c.rel('request.query', f"request {key}: {name} {query[name][:20]!r} is not the host's integer")
    if kind == 'descriptors':
        limit = _raw_host_int(query['limit']) if 'limit' in query else LIMIT_DEFAULT
        if limit is not None and not 1 <= limit <= LIMIT_MAX:
            c.rel('request.query', f"request {key}: limit {limit} outside the route's 1..={LIMIT_MAX}")
    command = r['command']
    if kind == 'command' or command is not None:
        name, cid = (command.get('name'), command.get('command_id')) if isinstance(command, dict) else (None, None)
        if kind != 'command' or not isinstance(name, str) or not name or len(name) > TEXT_MAX \
                or not isinstance(cid, str) or not cid or len(cid) > TEXT_MAX:
            c.rel('request.command', f'request {key}: a command that does not parse')
        command = (name, cid)
    if kind == 'body' and r['range'] is None:
        c.rel('request.range', f'request {key}: a body page without its range')
    if r['frames'] and kind != 'events':
        c.rel('request.frames', f'request {key}: events counted on a {kind} request')
    if len(c.problems) > before:
        return None
    return Request(conn=r['conn'], seq=r['seq'], kind=kind, method=r['method'], path=r['path'], start=start,
                   headers=head, end=end, ended_by=r['ended_by'], bytes=r['bytes'], limit=limit, items=r['items'],
                   range=None if r['range'] is None else tuple(r['range']), status=status, command=command)


def _raw_events(rows, valid, final, requests, c: _Checks) -> list:
    """Per connection its line, its events in order, each in its event stream's response, the counts agreeing."""
    lines = {}
    for r in valid['connection']:
        if r['conn'] in lines:
            c.rel('connection.unique', f"connection {r['conn']}: two lines")
        lines[r['conn']] = r
    if final is not None and sorted(lines) != list(range(1, final['connections'] + 1)):
        c.rel('connection.unique', "the connection lines are not the summary's connections")
    streams = {}
    for r in requests:
        if r is not None and r.kind == 'events' and r.status is not None:
            streams.setdefault(r.conn, []).append(r)
    afters = {}
    for r in valid['request']:
        if classify(r['method'], r['path']) == 'events' and 'after' in r['query']:
            afters[(r['conn'], r['seq'])] = _raw_host_int(r['query']['after'])
    events, counts, last = [], {}, {}
    for r in valid['sse']:
        conn, seq = r['conn'], r['seq']
        counts[conn] = counts.get(conn, 0) + 1
        if r['id'] != str(seq):
            c.rel('sse.id', f'event on connection {conn}: id {r["id"][:20]} is not its seq {seq}')
        if r['json'] is not True:
            c.rel('request.readable', f'event on connection {conn}: not JSON')
        if r['text_bytes'] > r['data_bytes']:
            c.rel('sse.bytes', f'event {seq} on connection {conn}: more text than data')
        stream = [s for s in streams.get(conn, []) if s.headers <= r['mono_ns'] <= s.end]
        if not stream:
            c.rel('sse.stream', f'event {seq} on connection {conn}: in no event-stream response')
        else:
            after = afters.get((conn, stream[0].seq))
            if after is not None and seq <= after:
                c.rel('sse.order', f'event {seq} on connection {conn}: not above its stream\'s after {after}')
        if seq <= last.get(conn, 0):
            c.rel('sse.order', f'event {seq} on connection {conn}: not after event {last[conn]}')
        last[conn] = seq
        events.append(Event(conn=conn, seq=seq, text_bytes=r['text_bytes']))
    frames = {}
    for r in valid['request']:
        frames[r['conn']] = frames.get(r['conn'], 0) + r['frames']
    for conn in sorted(set(lines) | set(counts) | {k for k, n in frames.items() if n}):
        n = lines[conn]['sse_frames'] if conn in lines else None
        if n is None or counts.get(conn, 0) != n or frames.get(conn, 0) != n:
            c.rel('connection.events', f'connection {conn}: {counts.get(conn, 0)} event line(s), {n} counted, '
                                       f'{frames.get(conn, 0)} in its event streams')
    return events


def _raw_driver(driver, head_seq, c: _Checks):
    """The driver's result: done and valid, its run's identity and clock, the attach window, every input's one
    terminal state, every settle."""
    if not _raw_valid('driver', driver, c.problems, 'the driver result'):
        return None, None
    good = True
    for kind, where, value in (('observation', 'the observation', driver['observation']),
                               ('teardown', 'the teardown', driver['teardown'])):
        good &= _raw_valid(kind, value, c.problems, where)
    if good:
        good &= _raw_valid('proxy_exit', driver['teardown']['proxy'], c.problems, 'the proxy teardown')
    clocks = driver['clocks']
    for name in ('driver', 'proxy'):
        good &= _raw_valid('clock', clocks.get(name), c.problems, f'the {name} clock')
    good &= _raw_valid('attach', driver['attach'], c.problems, 'the attach')
    good &= _raw_valid('watermark', {'head_seq': head_seq}, c.problems, 'the watermark')
    if not good:
        return None, None
    run = Run(driver=_raw_identity(driver['driver']), tui=_raw_identity(driver['tui']),
              boot=(clocks['driver']['boot_id'], clocks['driver']['time_ns']))
    if run.driver == run.tui:
        c.rel('run.identity', 'the driver and its TUI are one process')
    if (clocks['proxy']['boot_id'], clocks['proxy']['time_ns']) != run.boot:
        c.rel('run.boot', 'the proxy and the driver are not on one clock')
    a = driver['attach']
    read = a.get('first_screen_read_mono_ns', a['start_mono_ns'])
    if not a['start_mono_ns'] <= read <= a['first_screen_mono_ns'] <= a['stable_mono_ns']:
        c.rel('attach.window', 'the attach window is out of order')
    attach = Attach(start=a['start_mono_ns'], first_screen=a['first_screen_mono_ns'], stable=a['stable_mono_ns'],
                    head_seq=head_seq)
    return run, attach


def _raw_inputs(driver, c: _Checks):
    """Every input sent once and in exactly one terminal state; the settles one per point, in order."""
    sent, seen = driver['sent'], driver['seen']
    states = {'seen': [(size, i) for size, ids in seen.items() for i in ids]}
    late = []
    for name in ('unseen', 'retracted', 'interrupted', 'unconfirmed'):
        kind = 'unseen' if name == 'unseen' else 'state'
        states[name] = []
        for entry in driver[name]:
            if _raw_valid(kind, entry, c.problems, f'an entry of {name}'):
                states[name].append((entry['size'], entry['id']))
                if name == 'unseen' and entry['status'] in ('late', 'timeout'):
                    late.append((entry['size'], entry['id']))
    all_sent = [(size, i) for size, ids in sent.items() for i in ids]
    for size, i in all_sent:
        if not i.startswith(size + '/'):
            c.rel('inputs.terminal', f'input {i[:40]}: sent under {size}')
    if len(set(all_sent)) != len(all_sent):
        c.rel('inputs.terminal', 'an input sent twice')
    terminal = [x for name in states for x in states[name]]
    if sorted(terminal) != sorted(set(all_sent)):
        c.rel('inputs.terminal', 'the sent inputs and their terminal states differ (one state each)')
    points = []
    for entry in driver['log']:
        if 'settle' in entry:
            if _raw_valid('settle', entry, c.problems, 'a settle'):
                points.append(entry['settle'])
        elif 'hold' in entry:
            _raw_valid('hold', entry, c.problems, 'a hold')
        else:
            c.rel('settle.points', 'a log entry neither a settle nor a hold')
    # A phase without an input (a size the plan only resizes to and leaves) still settles at its end: an extra
    # `<size>/end` is a point, anything else is not.
    expected = ['first-screen'] + [f'{size}/end' for size in sent] + [i for _, i in late]
    extra = set(points) - set(expected)
    if not points or points[0] != 'first-screen' or len(set(points)) != len(points) or not set(expected) <= set(points) \
            or any(not (p.endswith('/end') and SIZE.fullmatch(p[:-4])) for p in extra):
        c.rel('settle.points', f'settles {[p[:40] for p in points[:6]]} for {[p[:40] for p in expected[:6]]}')
    else:
        for size, i in late:
            if points.index(i) > points.index(f'{size}/end'):
                c.rel('settle.points', f'{i[:40]} settled after its size\'s end')


def _raw_samples(driver, samples, run: Run, attach: Attach, c: _Checks):
    """Per size the driver's samples: one per seen input in the seen order, each in its size's file, timed by the
    run's driver, its times and frame index in order."""
    if not isinstance(samples, dict) or any(not isinstance(k, str) or not isinstance(v, list) for k, v in samples.items()):
        c.rel('samples.seen', 'the samples are not lines per size')
        return ()
    seen, out = driver['seen'], []
    for size in sorted(set(seen) | set(samples)):
        rows, kept = samples.get(size, []), []
        for index, s in enumerate(rows):
            if _raw_valid('sample', s, c.problems, f'sample {index + 1} of {size[:20]}'):
                kept.append(s)
        if len(kept) != len(rows):
            continue
        if [s['id'] for s in kept] != seen.get(size, []):
            c.rel('samples.seen', f'the samples of {size[:20]} are not its seen inputs in order')
        previous = None
        for s in kept:
            if s['size'] != size:
                c.rel('samples.owner', f'sample {s["id"][:40]} in the file of {size[:20]}')
            if run is not None and (_raw_identity(s['timer']) != run.driver or _raw_identity(s['start_reader']) != run.driver):
                c.rel('samples.owner', f'sample {s["id"][:40]}: not timed by the run\'s driver')
            if s['latency_ns'] != s['visible_mono_ns'] - s['start_mono_ns'] \
                    or not s['start_mono_ns'] <= s['read_mono_ns'] <= s['visible_mono_ns'] \
                    or (attach is not None and s['start_mono_ns'] < attach.stable) \
                    or (previous is not None and s['start_mono_ns'] <= previous['visible_mono_ns']):
                c.rel('samples.time', f'sample {s["id"][:40]}: its times are out of order')
            if previous is not None and s['frame_index'] <= previous['frame_index']:
                c.rel('samples.frame', f'sample {s["id"][:40]}: frame {s["frame_index"]} not after '
                                       f'{previous["frame_index"]}')
            previous = s
        out.append((size, tuple(Sample(kind=s['kind'], size=s['size'], id=s['id'], start_mono_ns=s['start_mono_ns'],
                                       visible_mono_ns=s['visible_mono_ns'], latency_ns=s['latency_ns'],
                                       read_mono_ns=s['read_mono_ns'], frame_index=s['frame_index'], clock=s['clock'],
                                       timer=_raw_identity(s['timer']), start_reader=_raw_identity(s['start_reader']),
                                       input=s['input'], expected=s['expected']) for s in kept)))
    return tuple(out)


def evidence(proxy_lines: list, driver: dict, samples: dict | None = None, head_seq=None) -> Evidence:
    """THE validation boundary (DC-T10S2B-OBS r2 E1, r3 V1): the proxy's log (`read_jsonl`), the driver's result.json,
    its input samples per size ({size: lines of tui_input-<size>.jsonl}) and the getRun watermark into an Evidence.
    Every record is checked against its declaration in SCHEMA and every relation in RELATIONS; any problem makes it
    OBSERVATION_INVALID with the reasons (each names its record and field or its relation), and it then holds no
    fact. A value of any type, encoding or size gives a verdict, never an exception (R-407)."""
    c = _Checks()
    run, requests = None, []
    try:
        rows, valid, final = _raw_proxy(proxy_lines, c)
        requests = _raw_requests(rows, valid, final, c)
        events = _raw_events(rows, valid, final, requests, c)
        names = {}
        for r in requests:
            if r is not None and r.command is not None:
                name, cid = r.command
                if names.setdefault(cid, name) != name:
                    c.rel('request.command', f'command {cid[:80]}: two names, {names[cid][:40]} and {name[:40]}')
        run, attach = _raw_driver(driver, head_seq, c)
        by_size, sent = (), ()
        if run is not None:
            _raw_inputs(driver, c)
            by_size = _raw_samples(driver, {} if samples is None else samples, run, attach, c)
            sent = tuple((size, tuple(ids)) for size, ids in driver['sent'].items())
    except (TypeError, ValueError, KeyError, AttributeError, IndexError, RecursionError) as exc:
        c.problems.append(f'the evidence did not validate: {type(exc).__name__}')
    if c.problems or run is None or None in requests:
        return Evidence(invalid=tuple(c.problems[:20]) or ('the evidence is incomplete',))
    return Evidence(run=run, requests=tuple(requests), events=tuple(events), attach=attach, samples=by_size, sent=sent)


# -- the converters: each takes only the validated Evidence ----------------------------------------------------------
def attach_window(ev: Evidence) -> dict:
    """The Q6 attach window, {start_mono_ns, first_screen_mono_ns, stable_mono_ns, head_seq}, or {invalid}."""
    if ev.invalid or ev.attach is None:
        return {'invalid': list(ev.invalid) or ['no attach window']}
    a = ev.attach
    return {'start_mono_ns': a.start, 'first_screen_mono_ns': a.first_screen, 'stable_mono_ns': a.stable,
            'head_seq': a.head_seq}


def cache_facts(ev: Evidence) -> dict:
    """tui_judge.cache_clause's facts: each request from its start to its body end (the close of an abandoned page), its
    kind, limit, items, range and body bytes; each event's seq and the public text it carried; the attach window. On
    invalid evidence `requests` starts with a malformed entry (cache_clause returns OBSERVATION_INVALID) and `invalid`
    says why."""
    if ev.invalid or ev.attach is None:
        why = list(ev.invalid) or ['no attach window']
        return {'requests': [{'kind': None, 'invalid': why}], 'attach': attach_window(ev), 'sse_frames': [],
                'invalid': why}
    requests = [{'kind': r.kind, 'start_mono_ns': r.start, 'headers_mono_ns': r.headers, 'end_mono_ns': r.end,
                 'ended_by': r.ended_by, 'bytes': r.bytes, 'limit': r.limit, 'items': r.items,
                 'range': None if r.range is None else list(r.range), 'path': r.path, 'status': r.status}
                for r in ev.requests]
    attach = {'start_mono_ns': ev.attach.start, 'stable_mono_ns': ev.attach.stable, 'head_seq': ev.attach.head_seq}
    return {'requests': requests, 'attach': attach,
            'sse_frames': [{'seq': e.seq, 'body_bytes': e.text_bytes} for e in ev.events], 'invalid': []}


def cache_verdict(ev: Evidence) -> dict:
    """cache_clause on the evidence, or OBSERVATION_INVALID with the reasons."""
    if ev.invalid or ev.attach is None:
        return result('FAIL', 'OBSERVATION_INVALID', error=list(ev.invalid) or ['no attach window'])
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
    if ev.invalid or ev.run is None:
        return {'commands': [], 'attempts': [], 'by_id': {}, 'invalid': list(ev.invalid) or ['no run']}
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


def _tui(run: Run) -> dict:
    return {'pid': run.tui[0], 'start_time': run.tui[1]}


class DetachSample(dict):
    """A detach sample as detach_sample built it (R-402): the judge's dict, bound to the run it was built from (`run`),
    with what it held when built (`built`, its JSON) and why it carries no command when it does not (`why`)."""
    run: Evidence
    built: str
    why: tuple


def _frozen(sample) -> str | None:
    """A sample's content as JSON (None when it is not JSON: no sample was built from it)."""
    try:
        return json.dumps(sample, sort_keys=True)
    except (TypeError, ValueError, RecursionError):
        return None


def _detach(ev: Evidence, sample: dict, why: tuple) -> DetachSample:
    out = DetachSample(sample)
    out.run, out.why = ev, why
    if why:
        out.update(invalid=list(why))
    out.built = _frozen(out)
    return out


def detach_sample(ev: Evidence, *, id: str, tui: dict, enter: int, exit: int, restore: int, lock: dict) -> dict:
    """One tui_judge.detach_clause sample from the evidence of its own TUI's run (R-312, R-402): `tui` the TUI the
    readback registered for this run (tui_readback's tui-registered.json), bound to the run's recorded TUI: another
    identity, or invalid evidence, gives a sample without a command or a SendInput (`invalid` says why; the judge's
    busy proof fails, detach_verdict refuses it). `commands` every command whose attempt overlaps [Enter - 1 s, the
    sample's end] (the commands this TUI's proxy forwarded, by time, whatever their id); `send_input` the SendInput in
    flight at the Enter (an attempt spanning it, no response by then: its first attempt's start, its first response),
    None when none was."""
    sample = {'id': id, 'tui': tui, 'enter_mono_ns': enter, 'exit_mono_ns': exit, 'restore_mono_ns': restore,
              'lock': lock, 'send_input': None, 'commands': []}
    if ev.invalid or ev.run is None:
        return _detach(ev, sample, tuple(ev.invalid) or ('no run',))
    if tui != _tui(ev.run):
        return _detach(ev, sample, ("detach.bound: the registered TUI is not the run's",))
    if any(not _is_int(t) for t in (enter, exit, restore)):
        return _detach(ev, sample, ("detach.bound: the sample's times are not integers",))
    end = max(exit, restore)
    requests = _command_requests(ev)
    commands, send = [], None
    for r in requests:
        c = {'name': r.command[0], 'command_id': r.command[1]}
        if r.end >= enter - DETACH_LOOKBACK_NS and r.start <= end and c not in commands:
            commands.append(c)
    for cid in dict.fromkeys(r.command[1] for r in requests if r.command[0] == 'SendInput'):
        mine = [r for r in requests if r.command[1] == cid]
        responses = [r.headers for r in mine if r.headers is not None]
        first = min(responses) if responses else None
        if any(r.start <= enter <= r.end for r in mine) and (first is None or first > enter):
            send = {'command_id': cid, 'start_mono_ns': mine[0].start, 'response_mono_ns': first}
    return _detach(ev, dict(sample, send_input=send, commands=commands), ())


def detach_verdict(runs: tuple[Evidence, ...], samples: list, clocks: dict, readers: dict) -> dict:
    """tui_judge.detach_clause on the round's samples, each built from its own run (R-402): `runs[k]` the evidence of
    sample k's run. OBSERVATION_INVALID with the reasons when the runs and samples differ in number, a run is invalid,
    two runs share a driver or a TUI (or are one), or a sample is not the one detach_sample built from its own run
    (another run's, a changed one, one whose registered TUI is not its run's). Each run's clock joins the round's
    clocks as `run-<k>`: the clause's clock check (tui_judge.clock_check: every clock carried must be the driver's)
    fails a run on another boot or time namespace (CLOCK_IDENTITY)."""
    if not isinstance(runs, tuple) or not isinstance(samples, list) or len(runs) != len(samples) or not runs \
            or any(not isinstance(ev, Evidence) for ev in runs) or not isinstance(clocks, dict):
        return result('FAIL', 'OBSERVATION_INVALID', error=['detach.runs: one run per sample, the clocks a dict'])
    problems = [f'detach.runs: run {k}: ' + '; '.join(ev.invalid)[:200] for k, ev in enumerate(runs)
                if ev.invalid or ev.run is None]
    if problems:
        return result('FAIL', 'OBSERVATION_INVALID', error=problems[:10])
    for k, ev in enumerate(runs):
        for j in range(k):
            if runs[j] is ev or runs[j].run.driver == ev.run.driver or runs[j].run.tui == ev.run.tui:
                problems.append(f'detach.runs: runs {j} and {k} are not two runs')
    for k, (ev, s) in enumerate(zip(runs, samples)):
        if not isinstance(s, DetachSample) or s.run is not ev or s.why or s.built is None or _frozen(s) != s.built:
            problems.append(f'detach.bound: sample {k} is not the one built from its own run')
    if problems:
        return result('FAIL', 'OBSERVATION_INVALID', error=problems[:10])
    round_clocks = dict(clocks, **{f'run-{k}': {'boot_id': ev.run.boot[0], 'time_ns': ev.run.boot[1]}
                                   for k, ev in enumerate(runs)})
    return tui_judge.detach_clause([dict(s) for s in samples], round_clocks, readers)


def input_samples(ev: Evidence, size: str) -> dict:
    """The driver's input samples of one size (judge.terminal_p95's samples, their declared fields only) and its sent
    ids, or {invalid}."""
    if ev.invalid or ev.run is None:
        return {'samples': [], 'sent': [], 'invalid': list(ev.invalid) or ['no run']}
    rows, sent = dict(ev.samples), dict(ev.sent)
    mine = rows[size] if isinstance(size, str) and size in rows else ()
    return {'samples': [{'kind': s.kind, 'size': s.size, 'id': s.id, 'start_mono_ns': s.start_mono_ns,
                         'visible_mono_ns': s.visible_mono_ns, 'latency_ns': s.latency_ns,
                         'read_mono_ns': s.read_mono_ns, 'frame_index': s.frame_index, 'clock': s.clock,
                         'timer': {'pid': s.timer[0], 'start_time': s.timer[1]},
                         'start_reader': {'pid': s.start_reader[0], 'start_time': s.start_reader[1]},
                         'input': s.input, 'expected': s.expected} for s in mine],
            'sent': list(sent[size]) if isinstance(size, str) and size in sent else [], 'invalid': []}


# -- M4-T10 S2-B fix 4 red (T10S2B-R-500..509): DC-T10S2B-OBS r4's interface with e53ac111's behaviour -------------
# e53ac111 keeps summary records (above): no observation log grammar, no loader, no one-pass derivation, no model and
# no generated corruptions. These stubs only let the fix-4 tests run, and fail, against it; the fix replaces them.
BASE = ()
GRAMMAR = {'proxy': {}, 'driver': {}}
REGISTRATION = ()


@dataclass(frozen=True)
class Kind:
    fields: tuple
    of: tuple = ()


@dataclass(frozen=True)
class Line:
    seq: int
    mono_ns: int
    kind: str
    of: int | None
    fields: tuple


class Unplaced(Exception):
    pass


@dataclass
class Detach:
    enter: int | None = None
    exit: int | None = None
    restore: int | None = None
    lock_from: int | None = None
    lock_until: int | None = None


@dataclass
class Model:
    invalid: tuple = ('fix4 red: e53ac111 derives no model from observation logs',)
    driver: tuple | None = None
    tui: tuple | None = None
    proxy: tuple | None = None
    boot: tuple | None = None
    attach: object = None
    requests: tuple = ()
    events: tuple = ()
    sent: tuple = ()
    samples: tuple = ()
    detach: Detach | None = None


def registration(unit, pid, start_time) -> dict:
    """e53ac111's D/tui-registered.json: the pid as an int, the start time as the string /proc gave."""
    return {'unit': unit, 'pid': int(pid), 'start_time': str(start_time)}


def _ok(f, value) -> bool:
    return _raw_ok(f, value)


def _out_of_range(f) -> tuple:
    return ()


def load(raw, producer):
    return (), ('fix4 red: e53ac111 has no observation log grammar',)


def derive(proxy_raw, driver_raw):
    return Model()


def read_run(d: Path):
    return derive(read_jsonl(d / 'proxy.jsonl'), read_jsonl(d / 'driver.jsonl'))


def corruptions(raw, producer):
    return iter(())


class _Proxy:
    def __init__(self, lines):
        self.lines = lines

    def run(self):
        raise Unplaced('fix4 red: e53ac111 has no proxy log pass')

    def model(self):
        return (), ()


def input_verdict(m) -> dict:
    return result('FAIL', 'OBSERVATION_INVALID', error=['fix4 red: e53ac111 has no input verdict on a model'])

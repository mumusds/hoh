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
- The evidence is two append-only logs of primitive observations (DC-T10S2B-OBS r4 P1): the proxy's journal and
  the driver's, each line one observation at one CLOCK_MONOTONIC instant (`seq`, `mono_ns`, its
  kind's fields, `of` to the earlier line it belongs to), no stored duration, end, total, count or summary. GRAMMAR
  declares every kind; `load` checks only the generic invariants; `derive` holds the lifecycle lines and the two logs'
  shared clock and boot to R4's table (tui_rules.R4) and places every line of the sections in ONE pass per log
  (P2), giving the facts of a `Model` (P3; each field's producer lines in tui_rules.TRACE) or OBSERVATION_INVALID
  naming the row or the line's seq. It seals nothing. Every converter takes only the sealed model: `attach_window` (the
  Q6 attach window), `cache_facts` and `cache_verdict` (tui_judge.cache_clause), `command_facts` (per attempt, O7),
  `detach_sample` and `detach_verdict` (tui_judge.detach_clause on a round's eight models), `input_samples`
  and `input_verdict` (judge.terminal_p95); on an invalid model each gives OBSERVATION_INVALID, never a normal verdict. `corruptions` is
  the grammar's generator of single corruptions of a log (P5), a test instrument that reads only GRAMMAR.
- Both producers' facts come from the REPLAY journals (DC-T10S2B-OBS r6 A1.1), never from a live log: `read_proxy` and
  `read_driver` read D/replay.json, which `m4_measure replay` wrote by re-running the proxy's relays and the driver's
  section over their recorded calls, and refuse it unless the directory holds none of REFUSALS (a run that is not
  whole, C12.3), the report's `sources` are exactly the sealed files there, each with the digest it has now (C12.2), the
  replay is valid (no divergence, the live journal equal to the replay's, the metamorphic check clean, no capture
  overflow, no token outside its header), the report's own journal and capture are the sealed files' (R-1851), the
  write-outs' primitive invariants hold (proxy_checks, A1.2 and B5 b; driver_checks, A1.2, B5 a and b, C3) and each
  capture cap is the production one; the derivation checks B4's relations (proxy_checks.relation_problems).
- A run's model has one way in (A1.7, Amendment 8 C15): tui_bind.bind_run judges the run with those two readers in the
  measure phase and binds its report; derive.bound_replay holds the whole binding again when the report is read (C16), and
  `read_run` alone then builds and seals a `Model`, from that report (r5 M5).

An observation is VALID iff A1.2's invariants hold, the replay consumed every record without divergence, the live journals
are the replay's, A1.3's checks pass, R4 accepts the lifecycle, and the report is bound. Guaranteed then: every number a
converter reports is the output of the producers' own code on the recorded inputs at the recorded clock values. Not checked:
in the sections nothing (they are re-executed), outside them all but R4's rows (R5; docs/m4-fixture-verification.md says for
each converter field why an unchecked ordering cannot change it).
"""
from __future__ import annotations

import hashlib
import json
import os
import re
import string
from dataclasses import InitVar, dataclass, fields
from pathlib import Path

import driver_checks
import judge
import private
import proxy_checks
import tui_chain
import tui_judge
import tui_rules
from deadline import Deadline
from derive import Unbound, bound_replay, result
from private import SetupError
from proc import alive_as, cgroup_of, parent, start_time, stat_fields, write_json
from tui_chain import REFUSALS, SEALED  # noqa: F401  (the declarations, also by this module's name)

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


def scope_duty(p, ledger, unit: str):
    """The TUI's scope, a duty of `ledger` by its name before the driver (which creates it) is released."""
    scope = unit + '.scope'
    return ledger.register('scope', scope, stop=lambda: p.stop_unit(scope), ended=lambda: p.unit_ended(scope))


# The driver's scenarios (tui.rs `Program::parse`): a plan's `scenario` tag names its closed parser there.
SCENARIOS = ('t05-blocks', 't10-block')


def driver_argv(*, exe, d: Path, project: Path, run: str, hoh, unit: str, slice_name: str, no_expansion: bool,
                extra: tuple = (), scenario=None, expectations=None) -> list[str]:
    if scenario is not None or expectations is not None:
        if (scenario not in SCENARIOS or not isinstance(expectations, dict)
                or expectations.get('scenario') != scenario or expectations.get('run_id') != run
                or expectations.get('project') != str(project) or tuple(extra) not in ((), ('--no-capture',))):
            raise ValueError('invalid scenario binding')
        plan = d / 'expectations.json'
        with plan.open('x', encoding='utf-8') as f:
            json.dump(expectations, f, sort_keys=True)
        extra = ('--scenario', scenario, '--plan', plan, *extra)
    elif '--scenario' in extra:
        raise ValueError('a scenario requires bound expectations')
    return [str(exe), 'tui', '--dir', str(d), '--project', str(project), '--run', run, '--hoh', str(hoh),
            '--tui-unit', unit, '--slice', slice_name, *(['--no-expansion'] if no_expansion else []), *map(str, extra)]


def producer_row(size: int, nonce: str, i: int) -> str:
    """Row `i` of the producer's body of `size` bytes, without its LF, by the 64-byte rule of fixtures/tool20.py: its
    ten-digit number, a blank and the alphabet from `i % 26` on; the first row starts with FIRST, the middle one with
    MIDDLE, the last ends with LAST."""
    alphabet = string.ascii_lowercase * 3
    if i == 0:
        first = f'M4T10-FIRST-{nonce}'
        return first + alphabet[len(first) - 24:39]
    row = f'{i:010d} ' + alphabet[i % 26:i % 26 + 52]
    if i == size // 64 - 1:
        last = f'M4T10-LAST-{nonce}'
        return row[:64 - len(last)] + last
    if i == size // 2 // 64:
        middle = f'M4T10-MIDDLE-{nonce}'
        return middle + row[len(middle):]
    return row


def block_expectations(*, exec_id: str, project: Path, run: str, reader_role: str, block_id: str, size: int,
                       nonce: str, inputs: int, served) -> dict:
    """The t10-block plan (tui/t10.rs `Plan`): public expectations only, the marker rows by the producer's rule. They are
    held against `served(offset, length)`, the block's bytes as the host answers them, and never taken from it: a host
    that serves other bytes there is refused (plan 3.5; ValueError)."""
    middle, last = size // 2 // 64, size // 64 - 1
    text = {name: f'M4T10-{name.upper()}-{nonce}' for name in tui_judge.MARKERS}
    tail = size - len(text['last'])
    markers = [dict(name='first', offset=0, hit=[producer_row(size, nonce, i) for i in (0, 1)]),
               dict(name='middle', offset=middle * 64, hit=[producer_row(size, nonce, i) for i in (middle, middle + 1)]),
               dict(name='last', offset=tail, hit=[producer_row(size, nonce, last)[tail % 64:]])]
    for m in markers:
        want = '\n'.join(m['hit']).encode('ascii')
        if served(m['offset'], len(want)) != want:
            raise ValueError(f'the host serves other bytes at the {m["name"]} marker')
        m['text'] = text[m['name']]
    return dict(scenario='t10-block', exec_id=exec_id, project=str(project), run_id=run, reader_role=reader_role,
                block_id=block_id, bytes=size, nonce=nonce, inputs=inputs, markers=markers,
                classes=dict(tui_rules.T10_KEYS))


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
    write_json(d / 'tui-registered.json', registration(unit, pid, start))
    return read


# -- the proxy's facts, as tui_judge reads them ----------------------------------------------------------------------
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


def _raw_host_int(raw: str):
    """An explicit query integer as the host parses it (R-308; the lead's Q1 ruling: query.rs:76-100 percent_decode,
    the proxy's `decode` doing the same, then parse_limit :179-197, `raw.parse::<usize>()`: Rust's integer grammar, a
    leading `+`, then ASCII decimal digits only, at most usize::MAX; any number of leading zeros, R-407): the value, or
    None when the host would refuse it."""
    if not LIMIT_GRAMMAR.fullmatch(raw):
        return None
    digits = raw.lstrip('+').lstrip('0') or '0'
    return int(digits) if len(digits) <= 20 and int(digits) <= USIZE_MAX else None


# -- the logs: one ordered log of primitive observations per producer (DC-T10S2B-OBS r4 P1) --------------------------
# The proxy (`m4_measure proxy`, D/proxy.jsonl) and the driver (`m4_measure tui`, D/driver.jsonl) each write ONE log.
# Every line is one observation at one instant: `seq` (0, 1, 2, ... without a gap), `mono_ns` (CLOCK_MONOTONIC, taken
# inside the writer's lock when the line is written, so non-decreasing along the log), `kind`, the kind's own fields
# and, where the line belongs to an earlier one, `of` (that line's seq). No line carries a value another line carries
# or one computable from other lines: no stored duration, end, total, count or summary; byte progress is a cumulative
# offset on progress lines. The first line is `begin` (the producer's identity and clock), the last `exit` (its exit
# status only). GRAMMAR declares every kind: its fields (type, range or grammar, nullable) and the kinds its `of` may
# name. The loader checks only these generic invariants; `derive` places every line in ONE pass (P2).
U64 = 2 ** 64 - 1
I63 = 2 ** 63 - 1
TOKEN = re.compile(r"[!#$%&'*+.^_`|~0-9A-Za-z-]+")      # an HTTP method: RFC 9110's token
SIZE = re.compile(r'[1-9][0-9]{1,3}x[1-9][0-9]{1,3}')   # `<cols>x<rows>` (screen.rs Size::name)
BOOT_ID = re.compile(r'[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}')
TIME_NS = re.compile(r'time:\[[0-9]{1,20}\]')            # readlink /proc/self/ns/time
TEXT_MAX = 8192


@dataclass(frozen=True)
class Field:
    """One declared field: `kind` int (lo..hi), str (at most TEXT_MAX, its grammar), bool, enum (values), query
    (str -> str), names (a list of str), range ([first, last or null]), cell ([row, column]), marker ([k, emit]);
    nullable: null is one of its values. Every declared field is required."""
    name: str
    kind: str
    nullable: bool = False
    lo: int = 0
    hi: int = U64
    values: tuple = ()
    grammar: object = None


@dataclass(frozen=True)
class Kind:
    """A line kind: its fields, and the kinds its `of` may name (empty: the line has no `of`)."""
    fields: tuple
    of: tuple = ()


def F(name, kind, **kw) -> Field:
    return Field(name, kind, **kw)


IDENTITY = (F('pid', 'int', lo=1, hi=2 ** 31 - 1), F('start_time', 'int'))
CLOCK = (F('boot_id', 'str', grammar=BOOT_ID), F('time_ns', 'str', grammar=TIME_NS))
# The capture's cap, and whether the test option set it, recorded where the options were parsed (C9.2 D, R-1600); `capture`
# the perturbation A/B's flag (B7: off, `--no-capture`, keeps the live journal alone and is never acceptance).
CAPTURE = (F('capture_cap', 'int', lo=1), F('cap_option', 'bool'), F('capture', 'enum', values=('on', 'off')))
# The TUI's registration (R-509): tui_readback writes D/tui-registered.json through `registration`, the driver logs
# exactly these fields of it as its `registered` line (tui_env.rs `registration`: an object with another one is
# refused, C7.2), and the derivation reads that line by this one declaration.
REGISTRATION = (F('unit', 'str'), *IDENTITY)
CONN = ('accept',)
FRAMINGS = ('length', 'chunked', 'close', 'none')
RELAY_TOTALS = ('client_read', 'host_written', 'host_read', 'client_written', 'unfinished_response',
                'unfinished_request')
CAPTURE_CAP = 1 << 30        # the proxy's production capture cap (proxy_env.rs CAP): a lower one is a test option
DRIVER_CAPTURE_CAP = 256 << 20   # the driver's (tui_env.rs CAP)
REQUEST = ('request',)
RESPONSE = ('response',)
GRAMMAR = {
    'proxy': {
        'begin': Kind(IDENTITY + CLOCK + CAPTURE),           # the proxy, its clock, its capture cap
        'accept': Kind((F('peer', 'int', nullable=True, lo=1, hi=2 ** 31 - 1),)),   # a client connection accepted: its seq
                                                             # names it; the process that made it (SO_PEERCRED)
        'connect': Kind((), CONN),                           # its relay connected to the host
        'connect_failed': Kind((F('why', 'str'),), CONN),
        'client_read': Kind((F('offset', 'int', lo=1),), CONN),     # the client's bytes accepted so far
        'host_write': Kind((F('offset', 'int', lo=1),), CONN),      # of them, written to the host so far
        'request': Kind((F('method', 'str', grammar=TOKEN), F('path', 'str'), F('query', 'query'),
                         F('query_repeated', 'names')), CONN),     # a request line parsed: its start
        'request_head': Kind((F('length', 'int', lo=1), F('range', 'range', nullable=True)), REQUEST),
        'command': Kind((F('name', 'str', grammar=re.compile(r'.+', re.S)),
                         F('command_id', 'str', grammar=re.compile(r'.+', re.S))), REQUEST),
        'response': Kind((F('status', 'int', lo=100, hi=599), F('media', 'enum', values=('sse', 'json', 'other')),
                          F('framing', 'enum', values=FRAMINGS), F('declared_len', 'int', nullable=True)),
                         REQUEST),                           # a response head forwarded whole (B4: its framing)
        'body': Kind((F('offset', 'int', lo=1),), RESPONSE),         # its body bytes forwarded so far (dechunked)
        'event': Kind((F('id', 'str', nullable=True), F('data_bytes', 'int'),    # an SSE event completed by the last
                       F('data_sha256', 'str', grammar=re.compile('[0-9a-f]{64}')), F('json', 'bool'),    # forwarded bytes
                       F('text_bytes', 'int'),
                       # What its JSON says of itself (S3-A R1): its seq, whose it is, and its load marker [k, emit].
                       F('event_seq', 'int', nullable=True, hi=I63), F('run', 'str', nullable=True),
                       F('attempt', 'str', nullable=True), F('event', 'str', nullable=True),
                       F('native', 'str', nullable=True), F('marker', 'marker', nullable=True),
                       F('boundary', 'str', nullable=True, grammar=re.compile('[0-9a-f]{64}'))), RESPONSE),
        'body_end': Kind((F('items', 'int', nullable=True), F('watermark', 'int', nullable=True, hi=I63),
                          F('wire_bytes', 'int'), F('decoded_bytes', 'int')),
                         RESPONSE),                          # the body's last byte (and trailers) forwarded
        'invalid': Kind((F('why', 'str'),), ('accept', 'request', 'response')),   # a fact the proxy could not read
        'stray': Kind((F('side', 'enum', values=('client', 'host')), F('bytes', 'int', lo=1)), CONN),
        'client_eof': Kind((), CONN),                        # end of file read from the client
        'client_close': Kind((), CONN),                      # the client's full close (r3 E3)
        'host_shut': Kind((), CONN),                         # the client's end of file passed on to the host
        'host_eof': Kind((), CONN),                          # end of file read from the host
        'client_shut': Kind((), CONN),                       # the host's end of file passed on to the client
        'relay_end': Kind(tuple(F(n, 'int') for n in RELAY_TOTALS), CONN),   # the relay ended (B4: its totals)
        'stop': Kind(()),                                    # the stop (signal or the starter's end) seen
        'swap_back': Kind((F('restored', 'bool'),)),         # the socket names exchanged back
        'exit': Kind((F('status', 'int', hi=255),)),
    },
    'driver': {
        'begin': Kind(IDENTITY + CLOCK + CAPTURE),           # the driver: the outer timer, its cap
        'plan': Kind((F('bound_ns', 'int', lo=1, hi=I63), F('settle_ns', 'int', lo=1, hi=I63)), ('begin',)),
        'proxy': Kind(IDENTITY, ('begin',)),                 # the proxy the driver started, ready
        'release': Kind((), ('begin',)),                     # the orchestrator's release seen
        'phase': Kind((F('size', 'str', grammar=SIZE),), ('begin',)),  # a size's phase begins
        'attach': Kind((), ('release',)),                    # just before the TUI's spawn: the attach start
        'child': Kind((F('pid', 'int', lo=1, hi=2 ** 31 - 1),), ('attach',)),   # the spawned child
        'tui': Kind((F('unit', 'str'), *IDENTITY), ('child',)),                # the identity published in D/tui.json
        'registered': Kind(REGISTRATION, ('tui',)),          # D/tui-registered.json, the orchestrator's registration
        'input': Kind((F('key', 'str'), F('expected', 'str'), F('single_line', 'bool')), ('phase',)),  # before write
        'out': Kind((F('read_ns', 'int', hi=I63), F('offset', 'int', lo=1)),),  # a chunk parsed (offset: bytes)
        'frame': Kind((F('end', 'enum', values=('show_cup', 'hide')), F('size', 'str', grammar=SIZE),
                       F('cursor', 'cell'), F('editor', 'str'),   # a frame end of the last chunk
                       F('event_seq', 'int', nullable=True, hi=I63)), ('input', 'phase')),   # its status field's #S
        'outcome': Kind((F('status', 'enum', values=('seen', 'late', 'premature')),), ('frame',)),
        'timeout': Kind((), ('input',)),
        'settle': Kind((F('outcome', 'enum', values=('quiet', 'cap', 'eof')),   # quiet: the last out line's stamp
                        F('stable_mono_ns', 'int', nullable=True, hi=I63)), ('attach', 'input', 'phase')),
        'check': Kind((F('ok', 'bool'),), ('attach', 'input')),   # the screen against that expectation
        # What the frame shows of the large block (t10-block): a marker found by search or at the end of a page, or the body's
        # place (its first row) before and after a round trip of pages or an edit.
        'sight': Kind((F('what', 'enum', values=('marker', 'anchor')), F('view', 'enum', values=tui_judge.VIEWS),
                       F('via', 'enum', values=tuple(tui_rules.SIGHTS)),
                       F('name', 'enum', nullable=True, values=tui_judge.MARKERS), F('row', 'int', hi=65535),
                       F('text', 'str'), F('block', 'str'), F('grapheme_offset', 'int', hi=I63),
                       F('event_seq', 'int', hi=I63)), ('frame',)),   # event_seq: the latest event its status row names
        # The detach (tui/detach.rs): the choice under the cursor of the last complete frame, the lock poller's poll, just before
        # the one write of the Enter; right after it; the outer screen's restore parsed; the child's own end seen.
        'enter': Kind((F('choice', 'str', nullable=True), F('poll', 'int')), ('frame',)),
        'entered': Kind((), ('enter',)),
        'restore': Kind((), ('child',)),
        'left': Kind((F('exit', 'int', nullable=True, hi=255), F('signal', 'int', nullable=True, hi=64),
                      F('start_time', 'int')), ('child',)),
        'hangup': Kind((F('master_closed', 'bool'),), ('begin',)),
        'tui_exit': Kind((F('exit', 'int', nullable=True, hi=255), F('signal', 'int', nullable=True, hi=64),
                          F('killed', 'bool')), ('child',)),
        'proxy_exit': Kind((F('exit', 'int', nullable=True, hi=255), F('signal', 'int', nullable=True, hi=64),
                            F('killed', 'bool')), ('proxy',)),
        'stop': Kind((F('why', 'str'),)),                    # the driver stops before its plan's end
        'exit': Kind((F('status', 'int', hi=255),)),
    },
}
BASE = ('seq', 'mono_ns', 'kind', 'of')


def registration(unit: str, pid: int, start_time) -> dict:
    """The registration tui_readback writes (R-509): exactly REGISTRATION's fields, typed by it."""
    value = {'unit': unit, 'pid': int(pid), 'start_time': int(start_time)}
    assert [f.name for f in REGISTRATION] == list(value), REGISTRATION
    return value


def _ok(f: Field, value) -> bool:
    """`value` within its declaration."""
    if value is None:
        return f.nullable
    kind = f.kind
    if kind == 'int':
        return _is_int(value) and f.lo <= value <= f.hi
    if kind == 'str':
        return isinstance(value, str) and len(value) <= TEXT_MAX and (f.grammar is None or bool(f.grammar.fullmatch(value)))
    if kind == 'bool':
        return value is True or value is False
    if kind == 'enum':
        return isinstance(value, str) and value in f.values
    if kind == 'query':
        return isinstance(value, dict) and len(value) <= 64 and all(
            isinstance(v, str) and len(k) <= TEXT_MAX and len(v) <= TEXT_MAX for k, v in value.items())
    if kind == 'names':
        return isinstance(value, list) and len(value) <= 64 and all(isinstance(k, str) and len(k) <= TEXT_MAX for k in value)
    if kind == 'range':
        return isinstance(value, list) and len(value) == 2 and _is_int(value[0]) and 0 <= value[0] <= U64 \
            and (value[1] is None or (_is_int(value[1]) and value[0] <= value[1] <= U64))
    if kind == 'marker':
        return isinstance(value, list) and len(value) == 2 and all(_is_int(v) and 1 <= v <= I63 for v in value)
    if kind == 'cell':
        return isinstance(value, list) and len(value) == 2 and all(_is_int(v) and 0 <= v <= 65535 for v in value)
    raise ValueError(f'undeclared field kind {kind}')


def _frozen(value):
    if isinstance(value, dict):
        return tuple(sorted(value.items()))
    if isinstance(value, list):
        return tuple(value)
    return value


@dataclass(frozen=True)
class Line:
    """One log line that passed the generic invariants: its declared fields only."""
    seq: int
    mono_ns: int
    kind: str
    of: int | None
    fields: tuple      # ((name, value), ...) in the declaration's order, lists and objects as tuples

    def __getitem__(self, name):
        for key, value in self.fields:
            if key == name:
                return value
        raise KeyError(name)


def load(raw: list, producer: str) -> tuple[tuple, tuple]:
    """The generic log invariants (P2) and nothing else: every line an object with exactly the base keys and its
    kind's declared fields, each within its declaration; `seq` contiguous from 0; `mono_ns` non-decreasing; `of`
    (present exactly when the kind has one) an EARLIER line of a kind it may name; `begin` first, `exit` last and only
    there. (lines, problems): any problem names the seq or the line index; lines then is empty."""
    grammar = GRAMMAR[producer]
    problems, lines = [], []
    if not isinstance(raw, list) or not raw:
        return (), (f'{producer}: no log',)
    kinds = {}
    previous = None
    for index, r in enumerate(raw):
        where = f'{producer} line {index}'
        if not isinstance(r, dict):
            problems.append(f'{where}: not an object')
            break
        kind = r.get('kind')
        if not isinstance(kind, str) or kind not in grammar:
            problems.append(f'{where}: kind {str(kind)[:20]!r} undeclared')
            break
        k = grammar[kind]
        names = [f.name for f in k.fields]
        allowed = set(BASE[:3]) | set(names) | ({'of'} if k.of else set())
        if set(r) != allowed:
            problems.append(f'{where} ({kind}): keys {sorted(set(r) ^ allowed)[:5]} differ from its declaration')
            break
        if r['seq'] != index or not _is_int(r['seq']):
            problems.append(f'{where} ({kind}): seq {str(r["seq"])[:20]} is not {index}')
            break
        if not _is_int(r['mono_ns']) or not 0 <= r['mono_ns'] <= I63 or (previous is not None and r['mono_ns'] < previous):
            problems.append(f'{where} ({kind}): mono_ns {str(r["mono_ns"])[:20]} not a stamp at or after the previous')
            break
        previous = r['mono_ns']
        if k.of and (not _is_int(r['of']) or not 0 <= r['of'] < index or kinds[r['of']] not in k.of):
            problems.append(f'{where} ({kind}): of {str(r.get("of"))[:20]} is no earlier {"/".join(k.of)} line')
            break
        bad = [f.name for f in k.fields if not _ok(f, r[f.name])]
        if bad:
            problems.append(f'{where} ({kind}): {", ".join(bad[:5])} outside the declaration')
            break
        if (kind == 'begin') != (index == 0) or (kind == 'exit') != (index == len(raw) - 1):
            problems.append(f'{where} ({kind}): begin first and exit last, each once')
            break
        kinds[index] = kind
        lines.append(Line(seq=index, mono_ns=r['mono_ns'], kind=kind, of=r.get('of'),
                          fields=tuple((f.name, _frozen(r[f.name])) for f in k.fields)))
    if problems:
        return (), tuple(problems)
    return tuple(lines), ()


# -- P5: the corruptions the grammar generates (a test instrument: it reads only BASE and GRAMMAR) ----------------------
def _wrong_type(f: Field):
    """A value of another JSON type than the field's declared kind."""
    return {'int': 'x', 'str': 1, 'bool': 1, 'enum': 1, 'query': [], 'names': {}, 'range': 'x', 'cell': 'x',
            'marker': 'x'}[f.kind]


def _out_of_range(f: Field) -> tuple:
    """Values of the field's own JSON type outside its declaration (none for a nullable bool)."""
    kind = f.kind
    if kind == 'int':
        return (f.lo - 1, f.hi + 1)
    if kind == 'str':
        return ('x' * (TEXT_MAX + 1),)
    if kind == 'bool':
        return () if f.nullable else (None,)
    if kind == 'enum':
        return ('\x00' + '|'.join(f.values),)
    if kind == 'query':
        return ({str(k): '' for k in range(65)},)
    if kind == 'names':
        return (['k'] * 65,)
    if kind == 'range':
        return ([1, 0],)
    if kind == 'cell':
        return ([0, 65536],)
    if kind == 'marker':
        return ([0, 1], [1, I63 + 1])
    raise ValueError(f'undeclared field kind {kind}')


def corruptions(raw: list, producer: str):
    """Every single corruption of a log the grammar defines (DC-T10S2B-OBS r4 P5), as (label, kind, corrupted log):
    for each line: deleted, duplicated, swapped with the next, its mono_ns moved past the next line's, its `of` (when
    its kind has one) pointed at the first earlier line of a kind it may not name and at a later line, and each
    declared field given a wrong type and each out-of-range value. Reads only BASE and GRAMMAR, never a hand table."""
    grammar = GRAMMAR[producer]
    n = len(raw)
    for i, line in enumerate(raw):
        kind = line['kind']
        k = grammar[kind]

        def label(op):
            return f'{producer} line {i} ({kind}): {op}'
        yield label('delete'), kind, raw[:i] + raw[i + 1:]
        yield label('duplicate'), kind, raw[:i + 1] + [dict(line)] + raw[i + 1:]
        if i + 1 < n:
            yield label('swap with next'), kind, raw[:i] + [raw[i + 1], line] + raw[i + 2:]
            moved = dict(line, mono_ns=raw[i + 1][BASE[1]] + 1)
            yield label('mono_ns past the next'), kind, raw[:i] + [moved] + raw[i + 1:]
        if k.of:
            other = next((j for j in range(i) if raw[j]['kind'] not in k.of), None)
            if other is not None:
                yield label('of at another kind'), kind, raw[:i] + [dict(line, of=other)] + raw[i + 1:]
            if i + 1 < n:
                yield label('of at a later line'), kind, raw[:i] + [dict(line, of=i + 1)] + raw[i + 1:]
        for f in k.fields:
            yield label(f'{f.name} wrong type'), kind, raw[:i] + [dict(line, **{f.name: _wrong_type(f)})] + raw[i + 1:]
            for v, value in enumerate(_out_of_range(f)):
                yield (label(f'{f.name} out of range {v}'), kind,
                       raw[:i] + [dict(line, **{f.name: value})] + raw[i + 1:])


class Unplaced(Exception):
    """A line the derivation cannot place, or a fact that makes the observation invalid: OBSERVATION_INVALID naming
    the line's seq."""


# -- the derived model (P3: immutable; the only converter input) ------------------------------------------------------
@dataclass(frozen=True)
class Request:
    """One request as the derivation placed it: its connection (the accept line's seq), its own line's seq, kind,
    method, path, the Run it asks for (a getRun's path, an event stream's query; else none), the seq an event stream comes after
    (its query's; else none), start (its line), response head
    (status, its instant) or none, end (P4), body bytes, a page's limit and items, the getRun watermark, its Range, its
    command (name, id), its upload's completion, the process that made its connection."""
    conn: int
    seq: int
    kind: str
    method: str
    path: str
    run: str | None
    after: int | None
    start: int
    head: int | None
    status: int | None
    end: int
    ended_by: str
    bytes: int
    limit: int | None
    items: int | None
    watermark: int | None
    range: tuple | None
    command: tuple | None
    upload_done: int
    peer: int | None


@dataclass(frozen=True)
class Event:
    """One SSE event inside its response's body bytes: its request, its seq (its id), the public text it carried, when the
    proxy logged it (after forwarding its last byte); whose event it is, its kind, its item's native id and the load marker
    (k, emit) at the start of its public text, each None where the event has none (S3-A R1); the length and sha256 of its data
    line's bytes. The write that forwarded that
    byte lies in (since, by]: a relay thread writes, then logs the `body` line, then the events that body completed, so `by`
    is that `body` line and `since` the one before it in the response, or the request's line for the first (E7)."""
    request: int
    seq: int
    text_bytes: int
    at: int
    since: int
    by: int
    run: str | None
    attempt: str | None
    kind: str | None
    native: str | None
    marker: tuple | None
    data_bytes: int
    data_sha256: str
    boundary: str | None     # R5 ordered key digest


@dataclass(frozen=True)
class Sample:
    """One confirmed input sample: its id `<size>/<k>`, start (its input line), visible (the frame at which its
    predicate first held), that frame's chunk read time and its index over the whole round."""
    size: str
    id: str
    start: int
    visible: int
    read: int
    frame_index: int
    input: str
    expected: str


@dataclass(frozen=True)
class Sight:
    """What one frame showed of the large block (t10-block): its size, the view, how it was come to, the marker's name
    (None: an anchor), the start of the input that led there, the frame's stamp, the screen row, its text, the block's id,
    the text's offset in it and the latest event the frame's status row names."""
    size: str
    view: str
    via: str
    name: str | None
    action: int
    frame: int
    row: int
    text: str
    block: str
    offset: int
    event: int


@dataclass(frozen=True)
class Shown:
    """One complete frame as the event clause reads it (S3-A R1): its size, its own stamp, taken after its parse, its chunk's
    read time (a diagnostic) and the seq its status field names (None: the field is not there whole)."""
    size: str
    frame: int
    read: int
    event: int | None


@dataclass(frozen=True)
class Attach:
    """The Q6 attach window: the attach start, the first screen, its chunk's read, the stable time (B1: the attach
    settle line's own value, the last chunk's parse before the quiet window; the first screen's frame line is stamped
    after that chunk's parse), the spawned child's pid and the getRun watermark read in the window."""
    start: int
    first_screen: int
    first_screen_read: int
    stable: int
    child_pid: int
    head_seq: int | None


@dataclass(frozen=True)
class Detach:
    """The detach from the driver's log (tui/detach.rs; None in a run without one): the Enter (just before its write, just after
    it), the choice under the cursor of the last complete frame, the poll of the lock poller's word, the outer screen's restore
    (its line, or the last chunk after it), the TUI's own end seen before the hangup and how it ended; and its reaping, which
    every run has."""
    enter: int | None
    entered: int | None
    choice: str | None
    poll: int | None
    restore: int | None
    left: int | None
    code: int | None
    signal: int | None
    exit: int | None

    def whole(self) -> bool:
        return None not in (self.enter, self.entered, self.restore, self.left)


@dataclass(frozen=True)
class Source:
    """What the model's journals are from (A1.7): the sha256 of the bound replay.json, of the measured m4_measure that
    wrote it, and of each sealed file it was made from."""
    replay_sha256: str
    executable_sha256: str
    captures: tuple           # ((name, sha256), ...)


_SEAL = object()              # read_run's private token: what builds a Model
_DERIVED = set()              # the digest of every model read_run built


@dataclass(frozen=True)
class Model:
    """One TUI run derived from its two logs (P2, P3), built only by `read_run`: `invalid` says why it is
    OBSERVATION_INVALID (then it holds no fact), else every value the converters use, each traced to its producer's
    lines by tui_rules.TRACE. Sealed (r5 M5, C15, C20): the constructor refuses without this module's token, the class
    refuses a subclass, and a converter takes only a Model itself whose values are one's that `read_run` built (`sealed`):
    a replaced, rebuilt, mutated or impersonated one is OBSERVATION_INVALID."""
    seal: InitVar[object]
    invalid: tuple = ()
    source: Source | None = None       # the bound report (A1.7)
    driver: tuple | None = None        # (pid, start_time): the outer timer
    tui: tuple | None = None           # the registered TUI, the one the driver published and spawned (R-503, R-509)
    proxy: tuple | None = None         # the proxy, as both logs name it
    boot: tuple | None = None          # (boot_id, time_ns) both logs carry
    attach: Attach | None = None
    requests: tuple = ()
    events: tuple = ()
    sent: tuple = ()                   # ((size, (id, ...)), ...) in phase order
    samples: tuple = ()                # ((size, (Sample, ...)), ...)
    detach: Detach | None = None
    sights: tuple = ()                 # (Sight, ...) in log order (t10-block)
    paced: tuple = ()                  # ((size, ((slot, start, answer), ...)), ...): the inputs on the schedule, seen or not
    shown: tuple = ()                  # (Shown, ...): every complete frame, in log order
    peers: tuple = ()                  # the processes that connected to the proxy (None: one the kernel did not name)

    def __post_init__(self, seal):
        if seal is not _SEAL:
            raise TypeError('a Model is built only from a bound run (tui_path.read_run)')

    def __init_subclass__(cls, **kw):
        raise TypeError('a Model has no subclass (C20)')


_RECORDS = (Model, Source, Attach, Request, Event, Sample, Detach, Sight, Shown)   # what a model is made of, with the types below


def _canonical(value) -> bytes:
    """`value` with its type and its length, so that two values have the same bytes only when they are the same one. It is
    read as what it is, never as it says (C20): its type is exactly one of these, whose methods no one overrides, and a
    record's fields are its class's declared ones. A record of exactly one of `_RECORDS` has no attribute hook of its own,
    so getattr is object.__getattribute__ itself (a name DC-R23c item 5 refuses in these sources). Another type, a subclass
    of one of these, or a record with more or fewer attributes than its fields, is a TypeError."""
    record = next((r for r in _RECORDS if type(value) is r), None)
    if value is None:
        body = b''
    elif type(value) is bool or type(value) is int:
        body = b'%x' % value
    elif type(value) is str:
        body = value.encode('utf-8', 'surrogatepass')
    elif type(value) is tuple:
        body = b''.join(map(_canonical, value))
    elif record is not None:
        names, held = [f.name for f in fields(record)], vars(value)
        if type(held) is not dict or set(held) != set(names):
            raise TypeError('a record with other attributes than its fields')
        body = b''.join([_canonical(getattr(value, name)) for name in names])
    else:
        raise TypeError('no value of a model')
    return b'%s %d ' % (type(value).__name__.encode(), len(body)) + body


def _digest(m: Model) -> str:
    """The sha256 of the model's values: each one of every nested record, with its type; a TypeError if one is none."""
    return hashlib.sha256(_canonical(m)).hexdigest()


def _invalid(*why) -> dict:
    """The facts of an invalid observation (C11): its reasons alone, never a valid one's with some taken away."""
    return {'invalid': tuple(str(w)[:300] for w in why)[:10]}


def sealed(m) -> bool:
    """`m` is a model `read_run` built, as it built it: a Model exactly, with the values of one."""
    try:
        return type(m) is Model and _digest(m) in _DERIVED
    except TypeError:
        return False


def _fields(line: Line) -> dict:
    return dict(line.fields)


class _Proxy:
    """The proxy log's one pass: connections, requests (start, head, P4 end, upload done), responses (head, body
    bytes, end), SSE events inside their response's body bytes."""

    def __init__(self, lines: tuple):
        self.lines = lines
        self.conns, self.requests, self.responses = {}, {}, {}
        self.events = []
        self.stopped = None

    def bad(self, line: Line, why: str):
        raise Unplaced(f'proxy line {line.seq} ({line.kind}): {why}')

    def open_conn(self, line: Line) -> dict:
        c = self.conns[line.of]
        if c['end'] is not None:
            self.bad(line, 'after its relay ended')
        if c['connect'] is None and line.kind not in ('connect', 'connect_failed'):
            self.bad(line, 'on a connection not connected')
        return c

    def run(self):
        for line in self.lines:
            getattr(self, 'on_' + line.kind)(line)
        for seq, c in self.conns.items():
            claimed = sum(self.requests[r]['length'] or 0 for r in c['requests'])
            if any(self.requests[r]['length'] is None for r in c['requests']) or claimed != c['read']:
                raise Unplaced(f'proxy line {seq} (accept): {c["read"]} accepted byte(s), {claimed} in complete '
                               'requests (an upload not delivered, R-406)')
            if c['written'] != c['read']:
                raise Unplaced(f'proxy line {seq} (accept): {c["read"] - c["written"]} accepted byte(s) never '
                               'written to the host (E2)')
        relations = proxy_checks.relation_problems(
            [dict(line.fields, seq=line.seq, kind=line.kind, of=line.of) for line in self.lines])
        if relations:
            raise Unplaced(f'proxy: {relations[0]}')

    def on_begin(self, line):
        pass

    def on_accept(self, line):
        self.conns[line.seq] = {'peer': line['peer'], 'connect': None, 'end': None, 'read': 0, 'written': 0, 'writes': [], 'requests': [],
                                'client_eof': None, 'client_close': None, 'host_shut': None, 'host_eof': None,
                                'client_shut': None}

    def on_connect(self, line):
        c = self.open_conn(line)
        if c['connect'] is not None:
            self.bad(line, 'a second connect')
        c['connect'] = line.seq

    def on_connect_failed(self, line):
        self.bad(line, f'the connect to the host failed: {line["why"][:80]}')

    def on_client_read(self, line):
        c = self.open_conn(line)
        # Bytes the client wrote before its full close are still read after it (its `client_close` is the hang-up
        # seen, r3 E3); none after its end of file.
        if line['offset'] <= c['read'] or c['client_eof'] is not None:
            self.bad(line, 'not after the bytes accepted before, or after the client\'s end of file')
        c['read'] = line['offset']

    def on_host_write(self, line):
        c = self.open_conn(line)
        if not c['written'] < line['offset'] <= c['read'] or c['host_shut'] is not None:
            self.bad(line, 'more than accepted, not after the bytes written before, or after the shut')
        c['written'] = line['offset']
        c['writes'].append((line['offset'], line.mono_ns))

    def on_request(self, line):
        c = self.open_conn(line)
        if any(c[k] is not None for k in ('client_eof', 'client_close', 'client_shut')):
            self.bad(line, 'a request on a closed connection')
        if c['requests'] and self.requests[c['requests'][-1]]['length'] is None:
            self.bad(line, 'a request before the previous one\'s head')
        if c['read'] == 0:
            self.bad(line, 'a request before any byte was accepted')
        c['requests'].append(line.seq)
        f = _fields(line)
        self.requests[line.seq] = dict(f, conn=line.of, start=line.mono_ns, length=None, at=None, range=None,
                                       command=None, response=None, after=line.seq)

    def on_request_head(self, line):
        r = self.requests[line.of]
        self.open_conn_of(line, r)
        if r['length'] is not None:
            self.bad(line, 'a second head')
        c = self.conns[r['conn']]
        r['at'] = sum(self.requests[x]['length'] for x in c['requests'] if x != line.of)
        r['length'], r['range'] = line['length'], line['range']

    def open_conn_of(self, line, r):
        c = self.conns[r['conn']]
        if c['end'] is not None:
            self.bad(line, 'after its relay ended')
        return c

    def on_command(self, line):
        r = self.requests[line.of]
        self.open_conn_of(line, r)
        if r['length'] is None or r['command'] is not None or classify(r['method'], r['path']) != 'command':
            self.bad(line, 'a command of no command request, before its head, or twice')
        r['command'] = (line['name'], line['command_id'])

    def on_response(self, line):
        r = self.requests[line.of]
        c = self.open_conn_of(line, r)
        if r['response'] is not None:
            self.bad(line, 'a second response head on one request')
        waiting = [x for x in c['requests'] if self.requests[x]['response'] is None]
        if waiting[:1] != [line.of]:
            self.bad(line, 'a response not for the oldest request waiting (R-110)')
        if c['client_close'] is not None or c['client_shut'] is not None:
            self.bad(line, 'a response forwarded after the client side closed')
        r['response'] = line.seq
        self.responses[line.seq] = {'request': line.of, 'head': line.mono_ns, 'status': line['status'],
                                    'media': line['media'], 'bytes': 0, 'end': None, 'items': None,
                                    'watermark': None, 'data': 0, 'last_event': 0, 'wrote': (None, r['start'])}

    def response_of(self, line) -> dict:
        p = self.responses[line.of]
        self.open_conn_of(line, self.requests[p['request']])
        if p['end'] is not None:
            self.bad(line, 'after its body ended')
        return p

    def on_body(self, line):
        p = self.response_of(line)
        if line['offset'] <= p['bytes']:
            self.bad(line, 'not after the body bytes before')
        p['bytes'], p['wrote'] = line['offset'], (p['wrote'][1], line.mono_ns)

    def on_event(self, line):
        p = self.response_of(line)
        r = self.requests[p['request']]
        if p['media'] != 'sse' or p['status'] != 200 or classify(r['method'], r['path']) != 'events':
            self.bad(line, 'an event on no event-stream response')
        p['data'] += line['data_bytes']
        if p['data'] > p['bytes']:
            self.bad(line, 'event data beyond the body bytes forwarded')
        if line['id'] is None or not re.fullmatch(r'[1-9][0-9]{0,18}', line['id']):
            self.bad(line, 'an event without its seq as id')
        seq = int(line['id'])
        after = dict(r['query']).get('after')
        floor = _raw_host_int(after) if after is not None else 0
        if seq > I63 or seq <= p['last_event'] or (floor is not None and seq <= floor):
            self.bad(line, f'event {seq}: not after its stream\'s previous event and its `after`')
        if line['json'] is not True or line['text_bytes'] > line['data_bytes']:
            self.bad(line, 'an event whose data is not JSON or holds more text than data')
        if line['event_seq'] != seq:
            self.bad(line, f'event {seq}: its data names the seq {line["event_seq"]}')
        p['last_event'] = seq
        self.events.append(Event(request=p['request'], seq=seq, text_bytes=line['text_bytes'], at=line.mono_ns,
                                 since=p['wrote'][0], by=p['wrote'][1], run=line['run'], attempt=line['attempt'],
                                 kind=line['event'], native=line['native'], marker=line['marker'],
                                 data_bytes=line['data_bytes'], data_sha256=line['data_sha256'], boundary=line['boundary']))

    def on_body_end(self, line):
        p = self.response_of(line)
        if (line['items'] is not None or line['watermark'] is not None) and p['media'] != 'json':
            self.bad(line, 'items or a watermark of a body that is not JSON')
        if line['decoded_bytes'] != p['bytes']:
            # Amendment 3 C2.5 (R-1200): the request's byte count (its last body offset) is the ended response's
            # decoded_bytes, the fact relation (iv) checks.
            self.bad(line, f'{line["decoded_bytes"]} decoded byte(s), its last body offset {p["bytes"]}')
        p['end'], p['items'], p['watermark'] = line.mono_ns, line['items'], line['watermark']

    def on_invalid(self, line):
        self.bad(line, line['why'][:120])

    def on_stray(self, line):
        self.bad(line, f'{line["bytes"]} stray {line["side"]} byte(s)')

    def once(self, line, key, needs=None):
        c = self.open_conn(line)
        if c[key] is not None or (needs is not None and c[needs] is None):
            self.bad(line, f'{key} twice' + (f' or before {needs}' if needs else ''))
        c[key] = line.seq
        return c

    def on_client_eof(self, line):
        self.once(line, 'client_eof')

    def on_client_close(self, line):
        self.once(line, 'client_close')

    def on_host_shut(self, line):
        c = self.once(line, 'host_shut', 'client_eof')
        if c['written'] != c['read']:
            self.bad(line, 'the end of file passed on before the bytes accepted were written')

    def on_host_eof(self, line):
        self.once(line, 'host_eof')

    def on_client_shut(self, line):
        self.once(line, 'client_shut', 'host_eof')

    def on_relay_end(self, line):
        c = self.open_conn(line)
        c['end'] = line.seq

    def on_stop(self, line):
        self.stopped = line.seq

    def on_swap_back(self, line):
        pass

    def on_exit(self, line):
        pass

    def request_end(self, seq: int) -> tuple[int, str]:
        """P4: the body's end; else the earliest instant at which no response can still be awaited, after the
        request's line: the client's full close, the host's end passed on to the client (nothing more can come), or
        the relay's end."""
        r = self.requests[seq]
        p = self.responses.get(r['response'])
        if p is not None and p['end'] is not None:
            return p['end'], 'body'
        c = self.conns[r['conn']]
        ends = [(c[k], name) for k, name in (('client_close', 'client_close'), ('client_shut', 'host_close'),
                                             ('end', 'proxy_stop' if self.stopped is not None and
                                              c['end'] > self.stopped else 'relay_end'))
                if c[k] is not None and c[k] > seq]
        at, name = min(ends)
        return self.lines[at].mono_ns, name

    def model(self) -> tuple[tuple, tuple]:
        out = []
        for seq, r in self.requests.items():
            kind = classify(r['method'], r['path'])
            query = dict(r['query'])
            if r['query_repeated']:
                raise Unplaced(f'proxy line {seq} (request): query key(s) repeated (Q5)')
            for name in ('limit', 'after'):
                if name in query and _raw_host_int(query[name]) is None:
                    raise Unplaced(f"proxy line {seq} (request): {name} is not the host's integer (R-308)")
            limit = None
            if kind == 'descriptors':
                limit = _raw_host_int(query['limit']) if 'limit' in query else LIMIT_DEFAULT
                if not 1 <= limit <= LIMIT_MAX:
                    raise Unplaced(f"proxy line {seq} (request): limit {limit} outside the route's 1..={LIMIT_MAX}")
            if kind == 'command' and r['command'] is None:
                raise Unplaced(f'proxy line {seq} (request): a command whose body was never read')
            if kind == 'body' and r['range'] is None:
                raise Unplaced(f'proxy line {seq} (request): a body page without its Range')
            c = self.conns[r['conn']]
            done = next((at for offset, at in c['writes'] if offset >= r['at'] + r['length']), None)
            if done is None:
                raise Unplaced(f'proxy line {seq} (request): its upload never reached the host')
            end, ended_by = self.request_end(seq)
            p = self.responses.get(r['response'])
            of = {'run': r['path'].rpartition('/')[2], 'events': query.get('run_id')}.get(kind)
            after = _raw_host_int(query['after']) if kind == 'events' and 'after' in query else None
            out.append(Request(conn=r['conn'], seq=seq, kind=kind, method=r['method'], path=r['path'], run=of, after=after,
                               start=r['start'], head=None if p is None else p['head'],
                               status=None if p is None else p['status'], end=end, ended_by=ended_by,
                               bytes=0 if p is None else p['bytes'], limit=limit,
                               items=None if p is None else p['items'],
                               watermark=None if p is None else p['watermark'], range=r['range'],
                               command=r['command'], upload_done=done, peer=c['peer']))
        names = {}
        for r in out:
            if r.command is not None and names.setdefault(r.command[1], r.command[0]) != r.command[0]:
                raise Unplaced(f'proxy line {r.seq} (request): command {r.command[1][:40]} has two names (R-304)')
        return tuple(out), tuple(self.events)


class _Driver:
    """The driver log's one pass: the run's identities, the attach, phases in log order with their inputs, frames
    (indexed over the whole round, R-504), outcomes, settles and checks, the detach's lines."""

    def __init__(self, lines: tuple):
        self.lines = lines
        self.one = {}                # kind -> its line, for the kinds a run has once
        self.phases = []             # [(phase line, [input lines])]
        self.frames = {}             # frame seq -> (index over the round, its chunk's out line)
        self.last_out = None
        self.awaiting = None         # the input line whose outcome is pending
        self.expect = None           # the expectation checked next: the attach or the last input with an outcome
        self.last_frame = None       # the seq of the last frame line
        self.confirming = None       # the seq of the frame that confirmed the latest input: from it on a sight may be
        self.outcomes = {}           # input seq -> (status, frame line)
        self.pending = []            # seen, not yet confirmed
        self.confirmed = []
        self.settles = {}            # settled line seq -> settle line
        self.sights = []             # [(phase line, the input before it, sight line)]
        self.shown = []              # [Shown]: every frame

    def bad(self, line: Line, why: str):
        raise Unplaced(f'driver line {line.seq} ({line.kind}): {why}')

    def once(self, line):
        if line.kind in self.one:
            self.bad(line, 'twice')
        self.one[line.kind] = line

    def need(self, line, *kinds):
        missing = [k for k in kinds if k not in self.one]
        if missing:
            self.bad(line, f'before {", ".join(missing)}')

    def run(self):
        for line in self.lines:
            getattr(self, 'on_' + line.kind)(line)

    def on_begin(self, line):
        self.once(line)

    def on_plan(self, line):
        self.once(line)

    def on_proxy(self, line):
        self.once(line)

    def on_release(self, line):
        self.once(line)

    def on_phase(self, line):
        self.need(line, 'release')
        if self.awaiting is not None:
            self.bad(line, 'a phase while an input waits for its outcome')
        if self.phases and self.phases[-1][0].seq not in self.settles:
            self.bad(line, 'a phase before the previous one settled at its end')
        if self.phases and 'registered' not in self.one:
            self.bad(line, 'a second phase before the registration')
        self.phases.append((line, []))

    def on_attach(self, line):
        if len(self.phases) != 1 or self.phases[0][1]:
            self.bad(line, 'the attach not in the first phase before its inputs')
        self.once(line)

    def on_child(self, line):
        self.once(line)

    def on_tui(self, line):
        self.need(line, 'attach')
        if self.settles.get(self.one['attach'].seq) is None:
            self.bad(line, 'published before the first screen settled')
        self.once(line)

    def on_registered(self, line):
        self.once(line)

    def on_input(self, line):
        self.need(line, 'registered')
        phase, inputs = self.phases[-1]
        if phase.seq != line.of:
            self.bad(line, 'an input of a phase that is not the current one')
        if self.awaiting is not None:
            self.bad(line, 'an input before the previous one\'s outcome')
        if (line['key'] == 'resize') != (len(self.phases) > 1 and not inputs):
            self.bad(line, 'a resize that is not the first input of a later phase, or a later phase without it')
        if phase.seq in self.settles:
            self.bad(line, 'an input after its phase settled')
        kind = tui_rules.T10_KEYS.get(line['key'])
        if kind is None and line['key'].startswith(('reach_', 'paced_')):
            self.bad(line, 'a reach or a paced input the closed table does not name')
        if kind == 'paced':
            slot, _ = _paced(inputs + [line])[-1]
            if line.mono_ns < slot:
                self.bad(line, 'a paced input before its slot')
        inputs.append(line)
        self.awaiting = line
        self.confirming = None

    def on_out(self, line):
        if line['read_ns'] > line.mono_ns or (self.last_out is not None and line['offset'] <= self.last_out['offset']):
            self.bad(line, 'read after its parse, or no bytes after the previous chunk')
        self.last_out = line

    def on_frame(self, line):
        previous = self.lines[line.seq - 1]
        if previous.kind not in ('out', 'frame'):
            self.bad(line, 'a frame end not of a chunk just parsed')
        owner = self.awaiting.seq if self.awaiting is not None else (self.phases[-1][0].seq if self.phases else None)
        if line.of != owner:
            self.bad(line, 'a frame for no input or of another input or phase (R-504)')
        if line['size'] != self.phases[-1][0]['size'] and (self.awaiting is None or self.awaiting['key'] != 'resize'):
            self.bad(line, 'a frame of another size')
        self.frames[line.seq] = (len(self.frames) + 1, self.last_out)
        self.shown.append(Shown(size=line['size'], frame=line.mono_ns, read=self.last_out['read_ns'], event=line['event_seq']))
        self.last_frame = line.seq

    def on_outcome(self, line):
        frame = self.lines[line.of]
        out = self.frames[line.of][1]
        if self.awaiting is None:
            if 'attach' not in self.one or 'first_screen' in self.one or frame.of != self.phases[0][0].seq \
                    or line['status'] != 'seen' or frame['size'] != self.phases[0][0]['size']:
                self.bad(line, 'an outcome of no input')
            if out['read_ns'] < self.one['attach'].mono_ns:
                self.bad(line, 'a first screen read before the attach started')
            self.one['first_screen'] = line
            self.expect = self.one['attach']
            return
        if frame.of != self.awaiting.seq:
            self.bad(line, 'an outcome at a frame of another input')
        start = self.awaiting.mono_ns
        bound = tui_rules.REACH_NS if _is_reach(self.awaiting) else self.one['plan']['bound_ns']
        status = line['status']
        if (status == 'premature') != (out['read_ns'] < start):
            self.bad(line, 'its chunk\'s read time contradicts its status')
        if status != 'premature' and (frame.mono_ns > start + bound) != (status == 'late'):
            self.bad(line, 'its visible time contradicts its status and the bound')
        self.confirming = frame.seq
        self.settle_outcome(line, status, frame)

    def on_timeout(self, line):
        if self.awaiting is None or line.of != self.awaiting.seq:
            self.bad(line, 'a timeout of no input waiting')
        self.settle_outcome(line, 'timeout', None)

    def settle_outcome(self, line, status, frame):
        self.outcomes[self.awaiting.seq] = (status, frame)
        if status == 'seen':
            self.pending.append(self.awaiting)
        self.expect = self.awaiting
        self.awaiting = None

    def on_settle(self, line):
        target = self.lines[line.of]
        if line.of in self.settles or self.awaiting is not None:
            self.bad(line, 'a second settle of one point, or while an input waits')
        if target.kind == 'attach' and 'first_screen' not in self.one:
            self.bad(line, 'the attach settled before its first screen')
        if target.kind == 'input' and self.outcomes.get(target.seq, ('',))[0] not in ('late', 'timeout'):
            self.bad(line, 'a settle of an input that was not late or timed out')
        if target.kind == 'phase' and target.seq != self.phases[-1][0].seq:
            self.bad(line, 'a settle of a phase that is not the current one')
        if line['outcome'] != 'quiet':
            self.bad(line, f'the screen did not settle ({line["outcome"]})')
        if self.last_out is None:
            self.bad(line, 'a quiet screen before any chunk')
        # B1, C7.3: a quiet settle carries its stable time, the last out line's stamp: the only source of one.
        if line['stable_mono_ns'] is None:
            self.bad(line, 'a quiet settle without its stable time')
        if line['stable_mono_ns'] != self.last_out.mono_ns:
            self.bad(line, 'a stable time that is not the last out line\'s stamp')
        self.settles[line.of] = line

    def on_check(self, line):
        if self.expect is None or line.of != self.expect.seq:
            self.bad(line, 'a check of an expectation that is not the current one')
        if not line['ok']:
            self.bad(line, 'the screen left the expected state: the samples since the last confirmation are '
                           'retracted (O2)')
        target = self.lines[line.of]
        if target.kind == 'attach' or target['single_line']:
            self.confirmed.extend(self.pending)
            self.pending = []
        # A timeout has no frame of its own: its input's state stands at the first check after it, on the frame shown then.
        if target.kind == 'input' and self.confirming is None:
            self.confirming = self.last_frame

    def on_sight(self, line):
        phase, inputs = self.phases[-1] if self.phases else (None, [])
        if not inputs or self.awaiting is not None:
            self.bad(line, 'a sight after no input, or while an input waits for its outcome')
        action, frame = inputs[-1], self.lines[line.of]
        if frame.seq < action.seq:
            self.bad(line, 'a sight of a frame before the input that led there')
        if self.confirming is None or frame.seq < self.confirming:
            self.bad(line, 'a sight of a frame older than the one that confirmed the input before it')
        keys = tui_rules.SIGHTS[line['via']]
        if keys is not None and action['key'] not in keys:
            self.bad(line, 'a marker come to by another key than its via says')
        if (line['what'] == 'marker') != (keys is not None) or (line['name'] is None) != (keys is None):
            self.bad(line, 'a marker without its name or its key, or an anchor with one')
        if line['row'] >= int(frame['size'].split('x')[1]):
            self.bad(line, 'a row outside the screen')
        if line['event_seq'] != frame['event_seq']:
            self.bad(line, 'a sight that names another event than its frame')
        self.sights.append((phase, action, line))

    def on_enter(self, line):
        self.need(line, 'registered')
        if self.awaiting is not None or line.of != self.last_frame:
            self.bad(line, 'an Enter while an input waits, or not on the last complete frame')
        self.once(line)

    def on_entered(self, line):
        if line.of != line.seq - 1:
            self.bad(line, 'a line inside the write of the Enter')
        self.once(line)

    def on_restore(self, line):
        self.need(line, 'entered')
        if self.last_out.seq < self.one['entered'].seq or self.last_out['read_ns'] < self.one['enter'].mono_ns:
            self.bad(line, 'a restore whose last byte was read before the Enter')
        self.once(line)

    def on_left(self, line):
        self.need(line, 'entered')
        if line['start_time'] != self.one['registered']['start_time']:
            self.bad(line, 'the end of another process than the registered TUI')
        self.once(line)

    def on_hangup(self, line):
        self.once(line)

    def on_tui_exit(self, line):
        left = self.one.get('left')
        if left is not None and any(left[k] != line[k] for k in ('exit', 'signal')):
            self.bad(line, 'another end than the one seen before the hangup')
        self.once(line)

    def on_proxy_exit(self, line):
        self.once(line)

    def on_stop(self, line):
        self.once(line)

    def on_exit(self, line):
        self.need(line, 'registered')
        if self.awaiting is not None or not (self.phases[-1][0].seq in self.settles or 'enter' in self.one):
            self.bad(line, 'an input or a phase still open at the exit')

    def model(self):
        attach = self.one['attach']
        first = self.one['first_screen']
        frame = self.lines[first.of]
        stable = self.settles[attach.seq]['stable_mono_ns']
        sent, samples = [], []
        confirmed = {i.seq for i in self.confirmed}
        for phase, inputs in self.phases:
            size = phase['size']
            ids, mine = [], []
            for k, i in enumerate(inputs, 1):
                if _is_reach(i):
                    continue
                ids.append(f'{size}/{k}')
                if i.seq in confirmed:
                    seen = self.outcomes[i.seq][1]
                    mine.append(Sample(size=size, id=f'{size}/{k}', start=i.mono_ns, visible=seen.mono_ns,
                                       read=self.frames[seen.seq][1]['read_ns'], frame_index=self.frames[seen.seq][0],
                                       input=i['key'], expected=i['expected']))
            sent.append((size, tuple(ids)))
            samples.append((size, tuple(mine)))
        sizes = [size for size, _ in sent]
        if len(set(sizes)) != len(sizes):
            raise Unplaced('driver: a size measured in two phases')
        o = self.one
        enter, entered, restore, left = (o.get(k) for k in ('enter', 'entered', 'restore', 'left'))
        detach = Detach(enter=enter and enter.mono_ns, entered=entered and entered.mono_ns, choice=enter and enter['choice'],
                        poll=enter and enter['poll'], restore=restore and max(restore.mono_ns, self.last_out.mono_ns),
                        left=left and left.mono_ns, code=left and left['exit'], signal=left and left['signal'],
                        exit=o['tui_exit'].mono_ns)
        tui = o['registered']
        return dict(driver=(o['begin']['pid'], o['begin']['start_time']),
                    boot=(o['begin']['boot_id'], o['begin']['time_ns']), tui=(tui['pid'], tui['start_time']),
                    proxy=(o['proxy']['pid'], o['proxy']['start_time']),
                    attach=(attach.mono_ns, frame.mono_ns, self.frames[frame.seq][1]['read_ns'], stable,
                            o['child']['pid']),
                    sent=tuple(sent), samples=tuple(samples), detach=detach,
                    sights=tuple(Sight(size=phase['size'], view=s['view'], via=s['via'], name=s['name'],
                                       action=action.mono_ns, frame=self.lines[s.of].mono_ns, row=s['row'],
                                       text=s['text'], block=s['block'], offset=s['grapheme_offset'], event=s['event_seq'])
                                 for phase, action, s in self.sights),
                    paced=tuple((phase['size'], tuple((slot, i.mono_ns, self.answered(i)) for slot, i in _paced(inputs)))
                                for phase, inputs in self.phases if _paced(inputs)),
                    shown=tuple(self.shown))

    def answered(self, line):
        """The stamp of the frame of an input's outcome; None: it timed out."""
        frame = self.outcomes.get(line.seq, (None, None))[1]
        return None if frame is None else frame.mono_ns


def _is_reach(line: Line) -> bool:
    """Whether an input line's step is a reach: by its key alone, the closed table (tui_rules.T10_KEYS), whatever its time."""
    return tui_rules.T10_KEYS.get(line['key']) == 'reach'


def _paced(inputs: list) -> tuple:
    """A phase's inputs on the absolute schedule, in order: (its slot, its line), one slot per tui_rules.PACE_NS from the
    first one's own start."""
    mine = [i for i in inputs if tui_rules.T10_KEYS.get(i['key']) == 'paced']
    return tuple((mine[0].mono_ns + k * tui_rules.PACE_NS, i) for k, i in enumerate(mine))


def watermark(requests: tuple, start: int, stable: int, others: frozenset):
    """The watermark of the attach's getRun, the first one started in its window by no one of `others`; None without one."""
    runs = [r for r in requests if r.kind == 'run' and r.peer not in others and start <= r.start <= stable and r.status == 200]
    return runs[0].watermark if runs else None


def _others(run: dict, peers: tuple) -> frozenset:
    """Of a detach's run the processes behind the shared proxy that are not its TUI; of any other run none (its proxy is its own)."""
    return frozenset(peers) - {run['tui'][0]} if run['detach'].enter is not None else frozenset()


def derive(proxy_raw: list, driver_raw: list) -> dict:
    """THE derivation (DC-T10S2B-OBS r4 P2): the proxy's and the driver's logs (their replay journals) through
    `load`'s generic invariants, then R4's table over the lifecycle lines and both logs (tui_rules.R4: one boot and time
    namespace, the proxy log the driver's proxy's and inside its window, three processes, the start and end orders, the
    exits), then ONE pass each that places every line of the sections and reads its facts; the getRun watermark read by a
    getRun request that started in the attach window (attach.head_seq: cache_verdict). Any problem: OBSERVATION_INVALID
    naming the first broken row and the first line each pass refuses, and no fact. Never an exception. It gives a Model's
    fields, not a Model: nothing here says whose logs these are, so no converter takes the result (C15; `read_run`)."""
    found = []
    try:
        plines, problems = load(proxy_raw, 'proxy')
        dlines, more = load(driver_raw, 'driver')
        if problems or more:
            return _invalid(*problems, *more)
        broken = tui_rules.protocol(tui_rules.Logs(plines, dlines))
        found += [broken] if broken else []
        p, d = _Proxy(plines), _Driver(dlines)
        for one in (p, d):
            try:
                one.run()
            except Unplaced as exc:
                found.append(str(exc))
        if found:
            return _invalid(*found)
        requests, events = p.model()
        run = d.model()
        start, first, read, stable, child = run['attach']
        peers = tuple(sorted({line['peer'] for line in plines if line.kind == 'accept'}, key=lambda p: (p is None, p or 0)))
        attach = Attach(start=start, first_screen=first, first_screen_read=read, stable=stable, child_pid=child,
                        head_seq=watermark(requests, start, stable, _others(run, peers)))
        return dict(driver=run['driver'], tui=run['tui'], proxy=run['proxy'], boot=run['boot'], attach=attach,
                    requests=requests, events=events, sent=run['sent'], samples=run['samples'],
                    detach=run['detach'], sights=run['sights'], paced=run['paced'],
                    shown=run['shown'], peers=peers)
    except Unplaced as exc:
        return _invalid(*found, str(exc))
    except (TypeError, ValueError, KeyError, AttributeError, IndexError, RecursionError) as exc:
        return _invalid(*found, f'the logs did not derive: {type(exc).__name__}')


def _said(diagnostic) -> str:
    """One diagnostic of an INVALID replay (schema.rs DIAGNOSTICS: an object with its `reason`), as text."""
    if not isinstance(diagnostic, dict):
        return str(diagnostic)[:200]
    more = [f'{k} {json.dumps(v)}' for k, v in diagnostic.items() if k != 'reason']
    return ' '.join([str(diagnostic.get('reason')), *more])[:200]


VALID = {'valid': True, 'problems': [], 'divergences': [], 'journal_equal': True, 'journal_problems': []}


def _refusals(part: dict) -> list:
    """Why one half of a replay (its verdict, its metamorphic result) is not valid, in its own words: valid is exactly
    the verdict a replay without any diagnostic writes (proxy_replay.rs `judged`)."""
    verdict, metamorphic = part['verdict'], part.get('metamorphic')
    problems = [f'replay: {_said(p)}' for key in ('problems', 'divergences') for p in _listed(verdict, key)]
    if verdict.get('journal_equal') is not True:
        problems.append('replay: the live journal is not the replay\'s')
        problems += [f'replay: {_said(p)}' for p in _listed(verdict, 'journal_problems')[:5]]
    if not isinstance(metamorphic, dict) or metamorphic.get('differences') != []:
        problems.append('replay: the metamorphic check found a difference')
    return problems or ([] if tui_chain.same(verdict, VALID) else ['replay: not valid'])


def _listed(part: dict, key: str) -> list:
    return part[key] if isinstance(part.get(key), list) else []


def _cap_problems(journal: list, end, cap: int) -> list:
    """Amendment 3 C3 (R-1206), Amendment 6 C9.2 (R-1600): the begin line's cap and its cap_option, the end record's equal
    to them: a capture taken under the test-only --capture-cap is never an observation, even at the production value. The
    option's use is the begin line's fact; the end record alone never clears it."""
    problems = []
    begin = journal[0] if journal and isinstance(journal[0], dict) else {}
    if begin.get('capture_cap') != cap:
        problems.append(f'capture: the cap {str(begin.get("capture_cap"))[:20]} is a test option')
    end = end if isinstance(end, dict) else {}
    if end.get('cap') != cap or end.get('cap') != begin.get('capture_cap'):
        problems.append(f'capture: the end record\'s cap {str(end.get("cap"))[:20]} is not the begin line\'s '
                        f'production cap')
    if begin.get('cap_option') is not False:
        problems.append(f'capture: cap_option {str(begin.get("cap_option"))[:10]}: the cap was set by the test option')
    if not (isinstance(end.get('cap_option'), bool) and end.get('cap_option') is begin.get('cap_option')):
        problems.append(f'capture: the end record\'s cap_option {str(end.get("cap_option"))[:10]} is not the begin '
                        f'line\'s')
    return problems


def _binding(d: Path, replay: dict, half: str, sealed_files: dict) -> list:
    """C12.2: the report binds to the sealed files there now: it names each one in the directory and each of `half`'s,
    once, with the digest the file has. Their bytes go into `sealed_files`, by name."""
    listed, known = replay.get('sources'), SEALED['proxy'] + SEALED['driver']
    if not isinstance(listed, list) or not all(
            isinstance(s, dict) and set(s) == {'name', 'sha256'} and s['name'] in known for s in listed):
        return ['sources: not a list of sealed files and their digests']
    digests = {s['name']: s['sha256'] for s in listed}
    problems = [] if len(digests) == len(listed) else ['sources: a file is named twice']
    for name in known:
        if name not in digests:
            if name in SEALED[half] or os.path.lexists(d / name):
                problems.append(f'sources: {name} is not named')
            continue
        try:
            sealed_files[name] = tui_chain.read(d / name)
        except tui_chain.Refused as exc:
            problems.append(f'sources: {exc}')
            continue
        if hashlib.sha256(sealed_files[name]).hexdigest() != digests[name]:
            problems.append(f'sources: {name} is not the file that was replayed')
    return problems


def _part(replay, half: str) -> tuple:
    """`half`'s object of a replay.json when its replay was valid and it holds a journal, else None; the problems."""
    if not isinstance(replay, dict):
        return None, ['replay.json: no verdict or journal']
    whose, part = ('', replay) if half == 'proxy' else (f'{half} ', replay.get(half))
    if not isinstance(part, dict) or not isinstance(part.get('verdict'), dict):
        return None, [f'replay.json: no {whose}verdict or journal']
    refused = _refusals(part)
    if not refused and not isinstance(part.get('journal'), list):
        refused = [f'replay.json: no {whose}verdict or journal']
    return (None if refused else part), refused


def _half(d: Path, half: str) -> tuple:
    """`half`'s object of D/replay.json when it may be used, else None; the problems found."""
    problems = [f'{name}: the run is not whole' for name in tui_chain.markers(d)]
    try:
        replay = json.loads(tui_chain.read(d / 'replay.json'))
    except tui_chain.Refused as exc:
        return None, problems + [str(exc)]
    except ValueError as exc:
        return None, problems + [f'replay.json: {type(exc).__name__}']
    part, refused = _part(replay, half)
    if part is not None:
        files = {}
        refused = _binding(d, replay, half, files) or [
            f'replay.json: {p}' for p in tui_chain.unpublished(part, half, files)]
    return (None if problems or refused else part), problems + refused


def read_proxy(d: Path) -> tuple[list, list]:
    """The proxy's journal as the replay wrote it (D/replay.json, DC-T10S2B-OBS r6 A1.1) and the problems that make
    the observation invalid: a refusal artifact in the directory (C12.3), a report that does not bind to the sealed files
    there (C12.2), the replay's verdict (a divergence, the live journal not equal to the replay's, a metamorphic
    difference, a capture overflow, a token outside its header), the write-out's primitive invariants
    (proxy_checks.primitive_problems), a capture cap other than the production one in the begin line or the end
    record, a cap set by the test option (the begin line's cap_option, Amendment 3 C3, R-1600). A refused report gives no
    line (C7.5). (journal, problems)."""
    d = Path(d)
    replay, refused = _half(d, 'proxy')
    problems = refused + [f'capture: {p}' for p in proxy_checks.primitive_problems(d)]
    if replay is None:
        return [], problems
    journal = replay['journal']
    return journal, problems + _cap_problems(journal, replay.get('capture'), CAPTURE_CAP)


def read_driver(d: Path) -> tuple[list, list]:
    """The driver's journal as the replay wrote it (D/replay.json's `driver`, DC-T10S2B-OBS r6 A1.1 (b)), never the live
    D/driver.jsonl, and the problems that make the observation invalid: the same sources as `read_proxy`, the
    primitive invariants driver_checks.primitive_problems'. (journal, problems)."""
    d = Path(d)
    driver, refused = _half(d, 'driver')
    problems = [f'driver {p}' for p in refused]
    problems += [f'driver capture: {p}' for p in driver_checks.primitive_problems(d)]
    if driver is None:
        return [], problems
    journal = driver['journal']
    return journal, problems + [f'driver {p}' for p in _cap_problems(journal, driver.get('capture'),
                                                                      DRIVER_CAPTURE_CAP)]


REPORT = {'proxy': ('schema', 'verdict', 'metamorphic', 'capture', 'journal', 'driver', 'sources'),
          'driver': ('schema', 'verdict', 'metamorphic', 'capture', 'journal')}
SCHEMAS = {'proxy': 'm4_measure.proxy_replay/1', 'driver': 'm4_measure.driver_replay/1'}


def read_run(evidence: Path, name: str) -> Model:
    """The model of the TUI run bound as `name` (tui_bind.bind_run), and the only way to a run's model (C15): both halves'
    journals from the bound replay.json alone, after `derive.bound_replay` held its binding again (A1.7, C16: never a
    directory's report, never a live log). A record or a report that does not bind (another execution's, another build's,
    edited, incomplete) makes the model invalid. Never an exception."""
    try:
        facts = _facts(*bound_replay(evidence, name))
    except Unbound as exc:
        facts = _invalid(f'replay.json: {exc}')
    m = Model(_SEAL, **facts)
    _DERIVED.add(_digest(m))
    return m


def _facts(report: dict, record: dict) -> dict:
    """A Model's fields from a bound report and its record: the reader's own checks of both halves, then the derivation's."""
    refused, journals = [], {}
    for half, cap in (('proxy', CAPTURE_CAP), ('driver', DRIVER_CAPTURE_CAP)):
        part, problems = _part(report, half)
        if part is not None:
            if set(part) != set(REPORT[half]) or part['schema'] != SCHEMAS[half]:
                problems = [f'replay.json: not the fields of a valid {SCHEMAS[half]}']
            problems = problems + _cap_problems(part['journal'], part.get('capture'), cap)
            journals[half] = part['journal']
        refused += problems if half == 'proxy' else [f'driver {p}' for p in problems]
    if refused:
        return _invalid(*refused)
    facts = derive(journals['proxy'], journals['driver'])
    if 'invalid' in facts:
        return facts
    return dict(facts, source=Source(replay_sha256=record['replay_sha256'], executable_sha256=record['executable_sha256'],
                                     captures=tuple((s['name'], s['sha256']) for s in record['captures'])))


# -- the converters: each takes only the derived Model (P3) -----------------------------------------------------------
def _why(m: Model) -> list:
    """Why no converter may use `m`: it is not the model `read_run` built, or an invalid one; else nothing."""
    if not sealed(m):
        return ["model: not the derivation's, as it built it"]
    return list(m.invalid)


def attach_window(m: Model) -> dict:
    """The Q6 attach window, {start_mono_ns, first_screen_mono_ns, stable_mono_ns, head_seq}, or {invalid}."""
    why = _why(m)
    if why:
        return {'invalid': why}
    a = m.attach
    return {'start_mono_ns': a.start, 'first_screen_mono_ns': a.first_screen, 'stable_mono_ns': a.stable,
            'head_seq': a.head_seq}


def cache_facts(m: Model) -> dict:
    """tui_judge.cache_clause's facts: each request from its start to its end (P4), its kind, limit, items, range and
    body bytes; each event's seq and the public text it carried; the attach window with the getRun watermark. Invalid:
    `requests` starts with a malformed entry (cache_clause returns OBSERVATION_INVALID) and `invalid` says why."""
    why = _why(m)
    if not why and m.attach.head_seq is None:
        why = ['no getRun watermark in the attach window']
    if why:
        return {'requests': [{'kind': None, 'invalid': why}], 'attach': {}, 'sse_frames': [], 'invalid': why}
    requests = [{'kind': r.kind, 'start_mono_ns': r.start, 'headers_mono_ns': r.head, 'end_mono_ns': r.end,
                 'ended_by': r.ended_by, 'bytes': r.bytes, 'limit': r.limit, 'items': r.items,
                 'range': None if r.range is None else list(r.range), 'path': r.path, 'status': r.status}
                for r in m.requests]
    attach = {'start_mono_ns': m.attach.start, 'stable_mono_ns': m.attach.stable, 'head_seq': m.attach.head_seq}
    return {'requests': requests, 'attach': attach,
            'sse_frames': [{'seq': e.seq, 'body_bytes': e.text_bytes} for e in m.events], 'invalid': []}


def cache_verdict(m: Model) -> dict:
    """cache_clause on the model, or OBSERVATION_INVALID with the reasons."""
    facts = cache_facts(m)
    if facts['invalid']:
        return result('FAIL', 'OBSERVATION_INVALID', error=facts['invalid'])
    return tui_judge.cache_clause(facts)


def _attempt(r: Request) -> dict:
    return {'name': r.command[0], 'command_id': r.command[1], 'start_mono_ns': r.start, 'response_mono_ns': r.head,
            'end_mono_ns': r.end, 'status': r.status, 'ended_by': r.ended_by, 'upload_done_mono_ns': r.upload_done}


def command_facts(m: Model) -> dict:
    """The commands the TUI sent through the proxy, per attempt (O7, R-304): name, id, start, response head (null:
    none came), end (P4), status, how it ended, the upload's completion; `by_id` groups the attempts of one id;
    `commands` each distinct (name, command_id) in start order. Invalid: no command, `invalid` says why."""
    why = _why(m)
    if why:
        return {'commands': [], 'attempts': [], 'by_id': {}, 'invalid': why}
    requests = sorted((r for r in m.requests if r.command is not None), key=lambda r: (r.start, r.seq))
    groups = {}
    for r in requests:
        groups.setdefault(r.command[1], []).append(r)
    return {'commands': [{'name': rs[0].command[0], 'command_id': cid} for cid, rs in groups.items()],
            'attempts': [_attempt(r) for r in requests],
            'by_id': {cid: {'name': rs[0].command[0], 'command_id': cid, 'attempts': [_attempt(r) for r in rs]}
                      for cid, rs in groups.items()},
            'invalid': []}


def detach_sample(m: Model) -> dict:
    """One tui_judge.detach_clause sample from its run's model alone (R-312, R-402, R-503), but for the watermark reads, which are
    the round's: its TUI (the registered one, which R4 binds to the child spawned and the identity published) and its id by it,
    the menu's choice, the poller's poll, the Enter, the TUI's own end and how it ended, the restore, and every command this TUI
    ever sent. A run without the detach's lines, or an invalid one, gives a sample without its facts (`invalid` says why)."""
    why = _why(m)
    if not why and not m.detach.whole():
        why = ["detach: the driver's log has no whole detach (Enter, restore, the TUI's own end)"]
    if why:
        return {'id': None, 'invalid': why}
    dt, tui = m.detach, {'pid': m.tui[0], 'start_time': m.tui[1]}
    mine = sorted((r for r in m.requests if r.command is not None and r.peer == m.tui[0]), key=lambda r: (r.start, r.seq))
    return {'id': f'{m.boot[0]}/{m.tui[0]}/{m.tui[1]}', 'tui': tui, 'choice': dt.choice, 'poll': dt.poll,
            'enter_mono_ns': dt.enter, 'entered_mono_ns': dt.entered, 'exit_mono_ns': dt.left, 'restore_mono_ns': dt.restore,
            'exit': dt.code, 'signal': dt.signal,
            'commands': [{'name': name, 'command_id': cid} for name, cid in dict.fromkeys(r.command for r in mine)]}


def detach_verdict(runs: tuple, block: dict | None = None) -> dict:
    """tui_judge.detach_clause on the round (S3-A R4): `runs` the eight runs' models, each sample built here from its own model (no
    sample travels apart from its run, R-402, R-503); `block` what the round saw beside them: {locks {host, file, rows}, clock
    (the lock poller's), reader (the clock of the process that read the watermarks), turns [{tui, before, after}] (the Run's
    watermark read before each turn and after each end), parts}.
    OBSERVATION_INVALID when `runs` is not a tuple of models, a run is invalid or has no whole detach, one TUI is in two runs
    (r5 M4), the runs are not one driver's behind one proxy (its identity and its sealed files), a connection of that proxy
    was made by no TUI of the round, or a run has not exactly one turn. The clocks are the runs', the driver's own proxy's, the
    poller's and the watermark reader's, so a run on another boot fails CLOCK_IDENTITY; the readers are the driver and the
    first run's TUI, no agent."""
    if type(runs) is not tuple or not runs or any(type(m) is not Model for m in runs):
        return result('FAIL', 'OBSERVATION_INVALID', error=['detach.runs: a tuple of the runs\' models'])
    if type(block) is not dict or set(block) != {'locks', 'clock', 'reader', 'turns', 'parts'} or type(block['turns']) is not list:
        return result('FAIL', 'OBSERVATION_INVALID', error=['detach.block: no evidence of the block'])
    samples = [detach_sample(m) for m in runs]
    problems = [f'detach.runs: run {k}: ' + '; '.join(s['invalid'])[:200] for k, s in enumerate(samples) if 'invalid' in s]
    if not problems:
        seen, tuis = {}, {m.tui[0] for m in runs}
        for k, m in enumerate(runs):
            j = seen.setdefault((m.boot[0], *m.tui), k)
            if j != k:
                problems.append(f'detach.runs: runs {j} and {k} are not two runs: one TUI')
            for role, mine, first in (('driver', m.driver, runs[0].driver), ('proxy', _relay(m), _relay(runs[0]))):
                if mine != first:
                    problems.append(f'detach.runs: runs 0 and {k} are not behind one {role}')
        problems += [f'detach.runs: a connection of process {p}, which is no TUI of the round' for p in runs[0].peers if p not in tuis]
        for s in samples:
            turns = [t for t in block['turns'] if type(t) is dict and t.get('tui') == s['tui']]
            if len(turns) != 1 or len(block['turns']) != len(runs):
                problems.append(f'detach.block: TUI {s["tui"]["pid"]} has not one turn')
            else:
                s.update(before=turns[0].get('before'), after=turns[0].get('after'))
    if problems:
        return result('FAIL', 'OBSERVATION_INVALID', error=problems[:10])
    clock = {'boot_id': runs[0].boot[0], 'time_ns': runs[0].boot[1]}
    clocks = {'driver': clock, 'proxy': clock, 'lock_poller': block['clock'],
              'watermarks': block['reader'] or {}}      # required: a null one is none, not one unused
    for k, m in enumerate(runs):
        clocks[f'run-{k}'] = {'boot_id': m.boot[0], 'time_ns': m.boot[1]}
    readers = {'timer': {'pid': runs[0].driver[0], 'start_time': runs[0].driver[1]},
               'renderer': {'pid': runs[0].tui[0], 'start_time': runs[0].tui[1]}, 'agent': None}
    return tui_judge.detach_clause(samples, block['locks'], block['parts'], clocks, readers)


def _relay(m: Model) -> tuple:
    """The proxy of a run: its process and the bytes of its sealed files."""
    return m.proxy, tuple(c for c in m.source.captures if c[0] in SEALED['proxy'])


def input_samples(m: Model) -> dict:
    """judge.terminal_p95's inputs from the model: every size's confirmed samples (their fields as the judge and
    tui_judge.start_identity read them, the timer and start reader the driver), its sent ids, the timer and the
    renderer; or {invalid}."""
    why = _why(m)
    if why:
        return {'samples': [], 'sent': {}, 'timer': None, 'renderer': None, 'invalid': why}
    timer = {'pid': m.driver[0], 'start_time': m.driver[1]}
    samples = [{'kind': 'input', 'size': s.size, 'id': s.id, 'start_mono_ns': s.start, 'visible_mono_ns': s.visible,
                'latency_ns': s.visible - s.start, 'read_mono_ns': s.read, 'frame_index': s.frame_index,
                'clock': 'outer_pty', 'timer': timer, 'start_reader': timer, 'input': s.input,
                'expected': s.expected} for _, mine in m.samples for s in mine]
    return {'samples': samples, 'sent': {size: list(ids) for size, ids in m.sent}, 'timer': timer,
            'renderer': {'pid': m.tui[0], 'start_time': m.tui[1]}, 'invalid': []}


def input_verdict(m: Model) -> dict:
    """judge.terminal_p95('input', ...) on the model's samples, sent ids, timer and renderer."""
    facts = input_samples(m)
    if facts['invalid']:
        return result('FAIL', 'OBSERVATION_INVALID', error=facts['invalid'])
    return judge.terminal_p95('input', facts['samples'], facts['renderer'], facts['sent'], facts['timer'])


def marker_facts(m: Model) -> dict:
    """tui_judge.marker_clause's facts but the producer's nonce, which is the plan's and no line's (the caller adds it): every
    marker's sight in log order, each with the size it was seen at and the start of the key that led there (a search's
    Enter, Home or End): `frame_mono_ns - action_mono_ns` is the hit's own time (Q6), in no input sample. A marker without
    a sight has no entry: the clause names it. Invalid: one malformed reach, and why."""
    why = _why(m)
    if why:
        return {'reaches': [{'marker': None, 'invalid': why}], 'invalid': why}
    return {'reaches': [
        {'marker': s.name, 'view': s.view, 'via': s.via, 'size': s.size, 'action_mono_ns': s.action,
         'frame_mono_ns': s.frame, 'row': s.row, 'text': s.text} for s in m.sights if s.name is not None], 'invalid': []}


def anchor_facts(m: Model) -> dict:
    """tui_judge.anchor_clause's facts: the anchors' sights in pairs, before and after, of one view and size. An edit's
    `events_drawn`: the forwarded events the TUI applied and drew between its two frames, by the number each frame shows of
    the latest one (S2C1-R-103: an event forwarded between them may still wait in the TUI)."""
    why = _why(m)
    trips, edits = [], []
    for via, out in (('round_trip', trips), ('edit', edits)) if not why else ():
        mine = [s for s in m.sights if s.via == via]
        for before, after in zip(mine[::2], mine[1::2]):
            if (before.view, before.size) != (after.view, after.size):
                why = [f'anchor: a {via} pair of two views or sizes']
            pair = {k: {'block': s.block, 'grapheme_offset': s.offset, 'text': s.text, 'row': s.row}
                    for k, s in (('before', before), ('after', after))}
            out.append(dict(pair, view=before.view) if via == 'round_trip' else dict(pair, events_drawn=len(
                {e.seq for e in m.events if before.event < e.seq <= after.event})))
        if len(mine) % 2:
            why = [f'anchor: a {via} without its second sight']
    if why:
        return {'round_trips': None, 'edits': None, 'invalid': why}
    return {'round_trips': trips, 'edits': edits, 'invalid': []}


def load_under(events, first: int, end: int) -> dict:
    """The load under the inputs from `first` (the first one's start) to `end` (the last one's answer), from the bounds of
    each event's write, never from the time of its own line: `before_mono_ns`, by when the last event forwarded at or before
    `first` had been; `after_mono_ns`, since when the first one proved to be at or after `end` was; `max_gap_ns`, an upper
    bound of the longest time between two consecutive writes from the one to the other: the later's `by` minus the earlier's
    `since` (E7: a line comes after its write, so a time between two lines can be shorter than between the writes). Null: no
    such event."""
    wrote = sorted({(e.by, e.since) for e in events})
    before, after = [w for w in wrote if w[0] <= first][-1:], [w for w in wrote if w[1] >= end][:1]
    under = [w for w in wrote if before[0] <= w <= after[0]] if before and after else []
    return {'before_mono_ns': before[0][0] if before else None, 'after_mono_ns': after[0][1] if after else None,
            'max_gap_ns': sorted([0] + [by - since for (_, since), (by, _) in zip(under, under[1:])])[-1] if under else None}


def resize_load(events, samples, witness):
    """Only after tui_event proved both streams equal. No burst marker or unrelated event can cover the resize."""
    turns = [s for size, group in samples for s in group if s.input == 'resize']
    prefix = '00000001-0000-4000-8000-'
    sent = [e for e in events if (e.native or '').startswith(prefix)]
    if len(turns) != 1 or [e.native for e in sent] != [f'{prefix}{i:012}' for i in range(1, 41)] or any(
            e.kind != 'public.message' or e.marker is not None or e.attempt != witness['attempt'] for e in sent):
        return result('FAIL', 'RESIZE_MESSAGES', messages=len(sent))
    load = load_under(sent, turns[0].start, turns[0].visible)
    gap = load['max_gap_ns']
    reason = 'LOAD_NOT_COVERING' if gap is None else 'LOAD_GAP' if gap > tui_judge.MAX_LOAD_GAP_NS else None
    return result('FAIL' if reason else 'PASS', reason, messages=len(sent), **load)


def pace_facts(m: Model) -> dict:
    """tui_judge.pace_clause's facts, per size: the absolute schedule as it was kept (the paced inputs, how late each was sent
    after its slot, the span of their starts) and the load under it, from the proxy's lines alone: the events logged in that
    span, and `load_under` from the first start to the last answer (a timed-out input's start). The schedule is no part of a
    latency: a sample starts at its own input line."""
    why = _why(m)
    at = [e.at for e in m.events] if not why else []
    sizes = []
    for size, paced in m.paced if not why else ():
        (_, first, _), (_, last, answer) = paced[0], paced[-1]
        sizes.append({
            'size': size, 'inputs': len(paced), 'late_ns': [start - slot for slot, start, _ in paced],
            'span_ns': last - first, 'events': len([t for t in at if first <= t <= last]),
            **load_under(m.events, first, last if answer is None else answer)})
    return {'sizes': sizes, 'invalid': why}


def event_rows(events: tuple, requests: tuple, shown: tuple, head, driver: tuple, tui: tuple, proxy: tuple, boot: tuple) -> dict:
    """What tui_event reads of one run, whichever arm of the A/B it is (tui_perturb has no Model): the events forwarded to
    the client in log order, each with the bounds of its write and the length and digest of its data line, every complete
    frame, the attach's watermark, each getRun and event stream the client asked for in log order (its Run, the seq a stream
    comes after, whether it gave an event), who the outer timer, the renderer and the proxy are, and the clock both logs carry."""
    who = {name: {'pid': v[0], 'start_time': v[1]} for name, v in (('timer', driver), ('renderer', tui), ('proxy', proxy))}
    return {'head': head, 'events': [
        {'seq': e.seq, 'run': e.run, 'attempt': e.attempt, 'event': e.kind, 'native': e.native, 'marker': e.marker, 'boundary': e.boundary,
         'since_mono_ns': e.since, 'by_mono_ns': e.by, 'bytes': e.data_bytes, 'sha256': e.data_sha256} for e in events],
        'asked': [{'kind': r.kind, 'run': r.run, 'after': r.after, 'delivered': any(e.request == r.seq for e in events)}
                  for r in requests if r.kind in ('run', 'events')], 'frames': [
        {'size': f.size, 'mono_ns': f.frame, 'read_mono_ns': f.read, 'event_seq': f.event} for f in shown],
        **who, 'clock': {'boot_id': boot[0], 'time_ns': boot[1]}, 'invalid': []}


def event_facts(m: Model) -> dict:
    """tui_event's facts of the run, `event_rows`; or {invalid}. An event's reference and the load's own records are not in
    these logs: they come from the caller (tui_setup.CloneChain.witness)."""
    why = _why(m)
    if why:
        return {'head': None, 'events': [], 'asked': [], 'frames': [], 'timer': None, 'renderer': None, 'proxy': None,
                'clock': None, 'invalid': why}
    return event_rows(m.events, m.requests, m.shown, m.attach.head_seq, m.driver, m.tui, m.proxy, m.boot)

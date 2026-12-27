"""The TUI observation's declared tables (M4-T10 S2-B r6 phase C; DC-T10S2B-OBS r6 R4, A1.1's "R4 after this amendment",
A1.9, C9): the reduced run protocol, and where each Model field and each converter output comes from.

R4: the lines outside the replayed sections (schema.rs LINES' class D, and `stop` and `hangup` of a driver that never got
its release) are written by the producers' main threads; the replay holds each to its record's bytes but re-executes no
code that orders them. `R4` is the one table of what they must be: each row names the lines it covers and is a named
refusal (`R4 <name>: ...`). Inside a section nothing is restated here: its control flow is re-executed (A1.9),
the detach's (enter, entered, restore, left: S3-A R4) as every other one's.

BOUNDS: the time each producer allows a step of its lifecycle (Amendment 8 C18), each a row of R4. The producer's clock starts
after the line the row counts from, so a step that ended just before the producer's deadline may be a run to the producer and
none here, never the other way round. The bounds inside the sections are re-executed with them.

STOP_ORDER: the two producers' stop, step by step (B8, Amendment 9 C22), one row of R4 over both journals: each log's own stamps
order its own lines, and only this row orders one log's against the other's.

TRACE: each Model field's producer lines, with C9's class: R, the replayed code wrote the line again; D, the line record's
bytes and the live journal hold it, or the bound record and the file it names do. No field is of class V (held within
bounds, never published). OUTPUTS: each converter output's Model fields. Both are data the tests hold to the code both
ways (tests/bundle/test_m4measure_model.py); this module reads nothing and starts nothing.
"""
from __future__ import annotations

from dataclasses import dataclass
from typing import Callable


class Refused(Exception):
    """A row's refusal: the row's name is the caller's to add."""


def at(producer: str, line, why: str) -> Refused:
    return Refused(f'{producer} line {line.seq} ({line.kind}): {why}')


class Logs:
    """Both logs' lines after the generic invariants (tui_path.load), by kind."""

    def __init__(self, proxy: tuple, driver: tuple):
        self.proxy, self.driver = proxy, driver

    def all(self, producer: str, kind: str) -> list:
        return [line for line in getattr(self, producer) if line.kind == kind]

    def one(self, producer: str, kind: str):
        """The one line of `kind`."""
        found = self.all(producer, kind)
        if len(found) > 1:
            raise at(producer, found[1], 'twice')
        if not found:
            raise Refused(f'{producer}: no {kind} line')
        return found[0]


SECOND = 1_000_000_000


@dataclass(frozen=True)
class Bound:
    """A producer's own bound on a step: `end` at most `ns` after `start` (`producer:kind`), as `at` in its code says."""
    start: str
    end: str
    ns: int
    at: str


BOUNDS = {
    'proxy.stop_bound': Bound('proxy:stop', 'proxy:relay_end', 5 * SECOND, 'proxy.rs:104'),
    'driver.ready_bound': Bound('driver:plan', 'driver:proxy', 30 * SECOND, 'tui.rs:1681'),
    'driver.release_bound': Bound('driver:proxy', 'driver:release', 600 * SECOND, 'tui.rs:1636'),
    'driver.tui_exit_bound': Bound('driver:hangup', 'driver:tui_exit', 10 * SECOND, 'tui.rs:1728'),
    'driver.proxy_exit_bound': Bound('driver:tui_exit', 'driver:proxy_exit', 60 * SECOND, 'tui.rs:1743'),
}


# The keys of the scenario t10-block with their class, the driver's own table (tui/t10.rs KEYS). It is closed and part of
# the plan the driver admits, so a step's class stands before the run: a `reach` is never an input sample and every other
# key always is one, whatever its time. `paced`: an input on the absolute schedule, one per PACE_NS from the first one's
# own line on. A reach has a facility bound of its own. The two classes with a rule have their name in the key: no key of
# another scenario or of the editor plan is one of them.
T10_KEYS = {'paced_type': 'paced', 'paced_erase': 'paced', 'paced_scope': 'paced', 'paced_page': 'paced',
            'find': 'input', 'query': 'input', 'ask': 'input',
            'reach_scope': 'reach', 'reach_select': 'reach', 'reach_open': 'reach', 'reach_edge': 'reach',
            'reach_page': 'reach', 'reach_back': 'reach', 'reach_palette': 'reach', 'reach_enter': 'reach'}
PACE_NS = 30_000_000
# A `sight` line's `via` with the keys that lead to a marker by it; None: an anchor's, which no one key leads to.
SIGHTS = {'search': ('ask',), 'page': ('reach_edge',), 'round_trip': None, 'edit': None}
REACH_NS = 60 * SECOND


@dataclass(frozen=True)
class Step:
    """A step of the stop: its line (`producer:kind`), and where that producer writes it."""
    line: str
    at: str


# B8: the hangup, the TUI's end, the proxy's stop on the driver's signal, the socket's names back, the proxy's exit line
# after its write-out, and the driver's line once it reaped the proxy. Each step causes the next one, so on one
# CLOCK_MONOTONIC (run.boot) no stamp is before the one of the step it follows.
STOP_ORDER = (Step('driver:hangup', 'tui.rs:1329'), Step('driver:tui_exit', 'tui.rs:1729'), Step('proxy:stop', 'proxy.rs:329'),
              Step('proxy:swap_back', 'proxy.rs:344'), Step('proxy:exit', 'proxy.rs:363'),
              Step('driver:proxy_exit', 'tui.rs:1722'))


@dataclass(frozen=True)
class Rule:
    """One row of R4: its name, the lifecycle lines it covers (`producer:kind`), what it says, its check."""
    name: str
    lines: tuple
    says: str
    check: Callable


def _accept(logs):
    stop = logs.one('proxy', 'stop')
    for line in logs.all('proxy', 'accept'):
        if line.seq > stop.seq:
            raise at('proxy', line, 'after the stop')


def _relay(logs):
    for conn in logs.all('proxy', 'accept'):
        mine = [line.kind for line in logs.proxy if line.of == conn.seq]
        if mine.count('relay_end') != 1 or not mine[0].startswith('connect') or mine[-1] != 'relay_end':
            raise at('proxy', conn, 'its relay never connected or never ended')


def _stop(logs):
    logs.one('proxy', 'stop')


def _swap_back(logs):
    line = logs.one('proxy', 'swap_back')
    if line['restored'] is not True:
        raise at('proxy', line, 'the socket names were not exchanged back')
    late = [x for x in logs.proxy[line.seq + 1:] if x.kind != 'exit']
    if line.seq < logs.one('proxy', 'stop').seq or late:
        raise at('proxy', line, 'the names exchanged back before the stop or before a relay\'s last line (B8)')


def _proxy_exit_status(logs):
    line = logs.one('proxy', 'exit')
    if line['status'] != 0:
        raise at('proxy', line, f'the proxy exited {line["status"]}')


def _start(logs):
    got = [line.kind for line in logs.driver[:3]]
    if got != ['begin', 'plan', 'proxy']:
        raise at('driver', logs.driver[min(len(logs.driver) - 1, 2)],
                 f'the driver starts with begin, plan and proxy, not {", ".join(got)}')
    for kind in ('begin', 'plan', 'proxy'):
        logs.one('driver', kind)


def _release(logs):
    line = logs.one('driver', 'release')
    if line.seq != 3:
        raise at('driver', line, 'not right after the proxy was ready')


def _stopped(logs):
    for line in logs.all('driver', 'stop'):
        raise at('driver', line, f'the driver stopped: {line["why"][:120]}')


def _registered(logs):
    child, tui, seen = (logs.one('driver', k) for k in ('child', 'tui', 'registered'))
    if child['pid'] != tui['pid']:
        raise at('driver', tui, 'the TUI published is not the child spawned (R-503)')
    if any(seen[k] != tui[k] for k in ('unit', 'pid', 'start_time')):
        raise at('driver', seen, 'the registered TUI is not the one published (R-509)')


AFTER_HANGUP = ('tui_exit', 'proxy_exit', 'exit')


def _hangup(logs):
    line = logs.one('driver', 'hangup')
    late = [x for x in logs.driver[line.seq + 1:] if x.kind not in AFTER_HANGUP]
    if late:
        raise at('driver', late[0], 'after the hangup')


def _tui_exit(logs):
    line = logs.one('driver', 'tui_exit')
    if line.seq < logs.one('driver', 'hangup').seq:
        raise at('driver', line, 'the TUI\'s exit before the hangup')
    if (line['exit'] is None) == (line['signal'] is None):
        raise at('driver', line, 'not an exit code or a signal, exactly one')


def _proxy_exit(logs):
    line = logs.one('driver', 'proxy_exit')
    if line.seq < logs.one('driver', 'tui_exit').seq:
        raise at('driver', line, 'the proxy\'s exit before the TUI\'s')
    if (line['exit'], line['signal'], line['killed']) != (0, None, False):
        raise at('driver', line, 'the proxy did not exit 0 on its stop')


def _exit(logs):
    line = logs.one('driver', 'exit')
    if line['status'] != 0:
        raise at('driver', line, f'the driver exited {line["status"]}')
    if logs.driver[line.seq - 1].kind != 'proxy_exit':
        raise at('driver', line, 'the exit not right after the proxy\'s')


def _bounded(name: str) -> Callable:
    """The check of BOUNDS' row `name`."""
    bound = BOUNDS[name]

    def check(logs):
        producer, kind = bound.end.split(':')
        since = logs.one(*bound.start.split(':')).mono_ns
        for line in logs.all(producer, kind):
            if line.mono_ns - since > bound.ns:
                raise at(producer, line, f'{line.mono_ns - since} ns after the {bound.start.split(":")[1]}, more than the '
                                         f'{bound.ns // SECOND} s of {bound.at}')
    return check


def _tui_exit_bound(logs):
    line = logs.one('driver', 'tui_exit')
    if line['killed'] is not False:
        raise at('driver', line, 'the TUI was killed: it did not end within its bound (tui.rs:1728)')
    _bounded('driver.tui_exit_bound')(logs)


def _identity(line) -> tuple:
    return line['pid'], line['start_time']


def _run_capture(logs):
    for producer in ('proxy', 'driver'):
        line = logs.one(producer, 'begin')
        if line['capture'] != 'on':
            raise at(producer, line, f'capture={line["capture"]}: the perturbation A/B\'s arm, never acceptance (B7)')


def _run_boot(logs):
    mine, its = logs.one('driver', 'begin'), logs.one('proxy', 'begin')
    if any(mine[k] != its[k] for k in ('boot_id', 'time_ns')):
        raise Refused('run.boot: the proxy and the driver are not on one boot and time namespace')


def _run_proxy(logs):
    if _identity(logs.one('driver', 'proxy')) != _identity(logs.one('proxy', 'begin')):
        raise Refused("run.proxy: the proxy log is not the driver's proxy's")


def _run_window(logs):
    first, last = logs.one('proxy', 'begin'), logs.one('proxy', 'exit')
    if not (logs.one('driver', 'begin').mono_ns <= first.mono_ns <= logs.one('driver', 'proxy').mono_ns
            and last.mono_ns <= logs.one('driver', 'proxy_exit').mono_ns):
        raise Refused("run.window: the proxy log lies outside the driver's start and its proxy's exit")
    spawned, others = logs.one('driver', 'attach').mono_ns, set()
    if logs.all('driver', 'enter'):                 # the eight detached share one proxy: another TUI may be there before
        others = {line['peer'] for line in logs.all('proxy', 'accept')} - {logs.one('driver', 'registered')['pid'], None}
    for line in logs.all('proxy', 'accept'):
        if line.mono_ns < spawned and line['peer'] not in others:
            raise Refused(f'run.window: proxy line {line.seq} (accept): a connection before the TUI was spawned')


def _run_stop_order(logs):
    last = None
    for step in STOP_ORDER:
        producer, kind = step.line.split(':')
        line = logs.one(producer, kind)
        if last is not None and line.mono_ns < last.mono_ns:
            raise at(producer, line, f'{last.mono_ns - line.mono_ns} ns before the {last.kind} it follows (B8)')
        last = line


def _run_identity(logs):
    three = {_identity(logs.one('driver', k)) for k in ('begin', 'registered', 'proxy')}
    if len(three) != 3:
        raise Refused('run.identity: the driver, its TUI and its proxy are not three processes')


R4 = (
    Rule('proxy.stop', ('proxy:stop',), 'the proxy saw one stop', _stop),
    Rule('proxy.accept', ('proxy:accept',), 'every connection was accepted before the stop', _accept),
    Rule('proxy.relay', ('proxy:accept',), 'every accepted connection\'s relay connected first and ended once, last',
         _relay),
    Rule('proxy.stop_bound', ('proxy:stop', 'proxy:relay_end'), 'every relay ended at most 5 s after the stop',
         _bounded('proxy.stop_bound')),
    Rule('proxy.swap_back', ('proxy:swap_back',),
         'the socket names were exchanged back once, after the stop and after every relay\'s last line', _swap_back),
    Rule('proxy.exit', ('proxy:exit',), 'the proxy exited 0', _proxy_exit_status),
    Rule('driver.start', ('driver:begin', 'driver:plan', 'driver:proxy'),
         'the driver began, sealed its plan and saw its proxy ready, once each, in that order', _start),
    Rule('driver.ready_bound', ('driver:plan', 'driver:proxy'), 'the proxy was ready at most 30 s after the plan',
         _bounded('driver.ready_bound')),
    Rule('driver.stop', ('driver:stop',), 'the driver was not stopped before its plan\'s end', _stopped),
    Rule('driver.release', ('driver:release',), 'the orchestrator\'s release came once, right after the proxy was ready '
         '(a driver without it has only its lifecycle lines)', _release),
    Rule('driver.release_bound', ('driver:proxy', 'driver:release'),
         'the release came at most 600 s after the proxy was ready', _bounded('driver.release_bound')),
    Rule('driver.registered', ('driver:child', 'driver:tui', 'driver:registered'),
         'the orchestrator registered the TUI the driver published, the child it spawned',
         _registered),
    Rule('driver.hangup', ('driver:hangup',), 'one hangup ends the section: only the exits follow it', _hangup),
    Rule('driver.tui_exit', ('driver:tui_exit',), 'the TUI ended once, after the hangup, with an exit code or a signal',
         _tui_exit),
    Rule('driver.tui_exit_bound', ('driver:hangup', 'driver:tui_exit'),
         'the TUI ended by itself at most 10 s after the hangup', _tui_exit_bound),
    Rule('driver.proxy_exit', ('driver:proxy_exit',), 'the proxy ended once, after the TUI, 0 on its stop', _proxy_exit),
    Rule('driver.proxy_exit_bound', ('driver:tui_exit', 'driver:proxy_exit'), 'the proxy ended at most 60 s after the TUI',
         _bounded('driver.proxy_exit_bound')),
    Rule('driver.exit', ('driver:exit',), 'the driver exited 0, right after its proxy\'s exit', _exit),
    Rule('run.capture', ('proxy:begin', 'driver:begin'), 'both producers recorded their calls (B7)', _run_capture),
    Rule('run.boot', ('proxy:begin', 'driver:begin'), 'both logs are on one boot and time namespace', _run_boot),
    Rule('run.proxy', ('proxy:begin', 'driver:proxy'), 'the proxy log is the driver\'s proxy\'s', _run_proxy),
    Rule('run.window', ('proxy:begin', 'proxy:accept', 'proxy:exit', 'driver:begin', 'driver:proxy', 'driver:proxy_exit'),
         'the proxy log lies within the driver\'s start and its proxy\'s exit, its connections after the TUI\'s spawn',
         _run_window),
    Rule('run.stop_order', tuple(step.line for step in STOP_ORDER),
         'the TUI ended after the hangup, and only then the proxy stopped, exchanged the names back and exited, and the driver '
         'reaped it', _run_stop_order),
    Rule('run.identity', ('driver:begin', 'driver:proxy'), 'the driver, its TUI and its proxy are three processes',
         _run_identity),
)


def protocol(logs: Logs, of: tuple = ('proxy', 'driver', 'run')):
    """The first row of R4 the logs break, as `R4 <name>: <why>`, else None; `of`: the row families (a proxy's log alone
    has only its own)."""
    for rule in R4:
        if rule.name.split('.')[0] in of:
            try:
                rule.check(logs)
            except Refused as exc:
                return f'R4 {rule.name}: {exc}'
    return None


# -- where each Model field and each converter output comes from (C9) ------------------------------------------------
@dataclass(frozen=True)
class From:
    """A Model field's sources, `producer:kind.field` (`mono_ns`, `seq`: the line's own): `of` the lines its value is, `by`
    the ones that select or name them; `class_` of the values (C9)."""
    class_: str
    of: tuple
    by: tuple = ()


_INPUT = ('driver:input.seq', 'driver:phase.seq')
# An input that is no reach, seen and confirmed.
_CONFIRMED = ('driver:outcome.status', 'driver:check.ok', 'driver:input.single_line', 'driver:plan.bound_ns',
              'driver:input.key')
TRACE = {
    'Source.replay_sha256': From('D', ('record:replay_sha256',)),
    'Source.executable_sha256': From('D', ('record:executable_sha256',)),
    'Source.captures': From('D', ('record:captures',)),
    'Model.driver': From('D', ('driver:begin.pid', 'driver:begin.start_time')),
    'Model.tui': From('R', ('driver:registered.pid', 'driver:registered.start_time')),
    'Model.proxy': From('D', ('driver:proxy.pid', 'driver:proxy.start_time')),
    'Model.boot': From('D', ('driver:begin.boot_id', 'driver:begin.time_ns')),
    'Model.peers': From('D', ('proxy:accept.peer',)),
    'Attach.start': From('R', ('driver:attach.mono_ns',)),
    'Attach.first_screen': From('R', ('driver:frame.mono_ns',), ('driver:outcome.of',)),
    'Attach.first_screen_read': From('R', ('driver:out.read_ns',), ('driver:outcome.of',)),
    'Attach.stable': From('R', ('driver:settle.stable_mono_ns',), ('driver:settle.of',)),
    'Attach.child_pid': From('R', ('driver:child.pid',)),
    'Attach.head_seq': From('R', ('proxy:body_end.watermark',), (
        'proxy:request.method', 'proxy:request.path', 'proxy:request.mono_ns', 'proxy:response.status',
        'driver:attach.mono_ns', 'driver:settle.stable_mono_ns', 'proxy:accept.peer', 'driver:registered.pid')),
    'Request.conn': From('D', ('proxy:accept.seq',)),
    'Request.seq': From('R', ('proxy:request.seq',)),
    'Request.kind': From('R', ('proxy:request.method', 'proxy:request.path')),
    'Request.method': From('R', ('proxy:request.method',)),
    'Request.path': From('R', ('proxy:request.path',)),
    'Request.run': From('R', ('proxy:request.path', 'proxy:request.query'), ('proxy:request.method',)),
    'Request.after': From('R', ('proxy:request.query',), ('proxy:request.method', 'proxy:request.path')),
    'Request.start': From('R', ('proxy:request.mono_ns',)),
    'Request.head': From('R', ('proxy:response.mono_ns',)),
    'Request.status': From('R', ('proxy:response.status',)),
    'Request.end': From('R', ('proxy:body_end.mono_ns', 'proxy:client_close.mono_ns', 'proxy:client_shut.mono_ns',
                              'proxy:relay_end.mono_ns')),
    'Request.ended_by': From('R', ('proxy:body_end.seq', 'proxy:client_close.seq', 'proxy:client_shut.seq',
                                   'proxy:relay_end.seq'), ('proxy:stop.seq',)),
    'Request.bytes': From('R', ('proxy:body.offset',)),
    'Request.limit': From('R', ('proxy:request.query',), ('proxy:request.method', 'proxy:request.path')),
    'Request.items': From('R', ('proxy:body_end.items',)),
    'Request.watermark': From('R', ('proxy:body_end.watermark',)),
    'Request.range': From('R', ('proxy:request_head.range',)),
    'Request.command': From('R', ('proxy:command.name', 'proxy:command.command_id')),
    'Request.upload_done': From('R', ('proxy:host_write.mono_ns',), ('proxy:host_write.offset',
                                                                     'proxy:request_head.length')),
    'Request.peer': From('D', ('proxy:accept.peer',)),
    'Event.request': From('R', ('proxy:request.seq',), ('proxy:event.of',)),
    'Event.seq': From('R', ('proxy:event.id',), ('proxy:event.event_seq',)),
    'Event.text_bytes': From('R', ('proxy:event.text_bytes',)),
    'Event.at': From('R', ('proxy:event.mono_ns',)),
    'Event.since': From('R', ('proxy:body.mono_ns', 'proxy:request.mono_ns')),
    'Event.by': From('R', ('proxy:body.mono_ns',)),
    'Event.run': From('R', ('proxy:event.run',)),
    'Event.attempt': From('R', ('proxy:event.attempt',)),
    'Event.kind': From('R', ('proxy:event.event',)),
    'Event.native': From('R', ('proxy:event.native',)),
    'Event.boundary': From('R', ('proxy:event.boundary',)),
    'Event.marker': From('R', ('proxy:event.marker',)),
    'Event.data_bytes': From('R', ('proxy:event.data_bytes',)),
    'Event.data_sha256': From('R', ('proxy:event.data_sha256',)),
    'Model.sent': From('R', ('driver:phase.size',), _INPUT + ('driver:input.key',)),
    'Sample.size': From('R', ('driver:phase.size',), _INPUT + _CONFIRMED),
    'Sample.id': From('R', ('driver:phase.size',), _INPUT + _CONFIRMED),
    'Sample.start': From('R', ('driver:input.mono_ns',), _CONFIRMED),
    'Sample.visible': From('R', ('driver:frame.mono_ns',), ('driver:outcome.of',) + _CONFIRMED),
    'Sample.read': From('R', ('driver:out.read_ns',), ('driver:outcome.of',) + _CONFIRMED),
    'Sample.frame_index': From('R', ('driver:frame.seq',), ('driver:outcome.of',) + _CONFIRMED),
    'Sample.input': From('R', ('driver:input.key',), _CONFIRMED),
    'Sample.expected': From('R', ('driver:input.expected',), _CONFIRMED),
    'Sight.size': From('R', ('driver:phase.size',)),
    'Sight.view': From('R', ('driver:sight.view',)),
    'Sight.via': From('R', ('driver:sight.via',)),
    'Sight.name': From('R', ('driver:sight.name',), ('driver:sight.what',)),
    'Sight.action': From('R', ('driver:input.mono_ns',), ('driver:input.key',)),
    'Sight.frame': From('R', ('driver:frame.mono_ns',), ('driver:sight.of',)),
    'Sight.row': From('R', ('driver:sight.row',)),
    'Sight.text': From('R', ('driver:sight.text',)),
    'Sight.block': From('R', ('driver:sight.block',)),
    'Sight.offset': From('R', ('driver:sight.grapheme_offset',)),
    'Sight.event': From('R', ('driver:sight.event_seq',), ('driver:frame.event_seq',)),
    'Shown.size': From('R', ('driver:frame.size',)),
    'Shown.frame': From('R', ('driver:frame.mono_ns',)),
    'Shown.read': From('R', ('driver:out.read_ns',)),
    'Shown.event': From('R', ('driver:frame.event_seq',)),
    'Model.paced': From('R', ('driver:phase.size', 'driver:input.mono_ns', 'driver:frame.mono_ns'), (
        'driver:input.key', 'driver:outcome.of')),
    'Detach.exit': From('D', ('driver:tui_exit.mono_ns',)),
    # The detach's lines (S3-A R4): None in a run without one.
    'Detach.enter': From('R', ('driver:enter.mono_ns',)),
    'Detach.entered': From('R', ('driver:entered.mono_ns',)),
    'Detach.choice': From('R', ('driver:enter.choice',)),
    'Detach.poll': From('R', ('driver:enter.poll',)),
    'Detach.restore': From('R', ('driver:restore.mono_ns', 'driver:out.mono_ns')),
    'Detach.left': From('R', ('driver:left.mono_ns',)),
    'Detach.code': From('R', ('driver:left.exit',)),
    'Detach.signal': From('R', ('driver:left.signal',)),
}

# Each converter's outputs (list places and id or size keys left out), each with the Model fields it is computed from. A
# verdict is its judge's, over the facts of the converter named with `()`.
_WHEN = ('Request.command', 'Request.start', 'Request.seq')      # which requests are attempts, and their order
_ATTEMPT = {'name': ('Request.command',), 'command_id': ('Request.command',), 'start_mono_ns': ('Request.start',),
            'response_mono_ns': ('Request.head',), 'end_mono_ns': ('Request.end',), 'status': ('Request.status',),
            'ended_by': ('Request.ended_by',), 'upload_done_mono_ns': ('Request.upload_done',)}
_PAIRED = ('Sight.via', 'Sight.view', 'Sight.size')      # which sights are a pair's, and that it is of one view and size
OUTPUTS = {
    'attach_window': {'start_mono_ns': ('Attach.start',), 'first_screen_mono_ns': ('Attach.first_screen',),
                      'stable_mono_ns': ('Attach.stable',), 'head_seq': ('Attach.head_seq',)},
    'cache_facts': {
        'requests.kind': ('Request.kind',), 'requests.start_mono_ns': ('Request.start',),
        'requests.headers_mono_ns': ('Request.head',), 'requests.end_mono_ns': ('Request.end',),
        'requests.ended_by': ('Request.ended_by',), 'requests.bytes': ('Request.bytes',),
        'requests.limit': ('Request.limit',), 'requests.items': ('Request.items',), 'requests.range': ('Request.range',),
        'requests.path': ('Request.path',), 'requests.status': ('Request.status',),
        'attach.start_mono_ns': ('Attach.start',), 'attach.stable_mono_ns': ('Attach.stable',),
        'attach.head_seq': ('Attach.head_seq',), 'sse_frames.seq': ('Event.seq',),
        'sse_frames.body_bytes': ('Event.text_bytes',)},
    'cache_verdict': {'cache_clause': ('cache_facts()',)},
    'command_facts': {
        'commands.name': _WHEN, 'commands.command_id': _WHEN,
        **{f'{group}.{k}': v + tuple(w for w in _WHEN if w not in v)
           for group in ('attempts', 'by_id.attempts') for k, v in _ATTEMPT.items()},
        'by_id.name': _WHEN, 'by_id.command_id': _WHEN},
    'detach_sample': {
        'id': ('Model.boot', 'Model.tui'), 'tui.pid': ('Model.tui',), 'tui.start_time': ('Model.tui',),
        'choice': ('Detach.choice',), 'poll': ('Detach.poll',), 'enter_mono_ns': ('Detach.enter',),
        'entered_mono_ns': ('Detach.entered',), 'exit_mono_ns': ('Detach.left',), 'restore_mono_ns': ('Detach.restore',),
        'exit': ('Detach.code',), 'signal': ('Detach.signal',), 'commands': _WHEN + ('Request.peer', 'Model.tui')},
    'detach_verdict': {'detach_clause': ('detach_sample()', 'Model.driver', 'Model.tui', 'Model.proxy', 'Model.boot',
                                         'Model.peers', 'Source.captures')},
    'input_samples': {
        'samples.kind': (), 'samples.clock': (), 'samples.size': ('Sample.size',), 'samples.id': ('Sample.id',),
        'samples.start_mono_ns': ('Sample.start',), 'samples.visible_mono_ns': ('Sample.visible',),
        'samples.latency_ns': ('Sample.start', 'Sample.visible'), 'samples.read_mono_ns': ('Sample.read',),
        'samples.frame_index': ('Sample.frame_index',), 'samples.timer': ('Model.driver',),
        'samples.start_reader': ('Model.driver',), 'samples.input': ('Sample.input',),
        'samples.expected': ('Sample.expected',), 'sent': ('Model.sent',), 'timer': ('Model.driver',),
        'renderer': ('Model.tui',)},
    'input_verdict': {'terminal_p95': ('input_samples()',)},
    'marker_facts': {f'reaches.{k}': (f'Sight.{field}', 'Sight.name') for k, field in (
        ('marker', 'name'), ('view', 'view'), ('via', 'via'), ('size', 'size'), ('action_mono_ns', 'action'),
        ('frame_mono_ns', 'frame'), ('row', 'row'), ('text', 'text'))},
    'anchor_facts': {
        'round_trips.view': _PAIRED, 'edits.events_drawn': ('Event.seq', 'Sight.event') + _PAIRED,
        **{f'{group}.{end}.{k}': (f'Sight.{field}',) + _PAIRED for group in ('round_trips', 'edits')
           for end in ('before', 'after')
           for k, field in (('block', 'block'), ('grapheme_offset', 'offset'), ('text', 'text'), ('row', 'row'))}},
    'event_facts': {
        'events.seq': ('Event.seq',), 'events.run': ('Event.run',), 'events.attempt': ('Event.attempt',),
        'events.event': ('Event.kind',), 'events.native': ('Event.native',), 'events.marker': ('Event.marker',),
        'events.since_mono_ns': ('Event.since',), 'events.by_mono_ns': ('Event.by',),
        'events.boundary': ('Event.boundary',),
        'events.bytes': ('Event.data_bytes',), 'events.sha256': ('Event.data_sha256',),
        'asked.kind': ('Request.kind',), 'asked.run': ('Request.run', 'Request.kind'),
        'asked.after': ('Request.after', 'Request.kind'),
        'asked.delivered': ('Event.request', 'Request.seq', 'Request.kind'),
        'frames.size': ('Shown.size',), 'frames.mono_ns': ('Shown.frame',), 'frames.read_mono_ns': ('Shown.read',),
        'frames.event_seq': ('Shown.event',), 'head': ('Attach.head_seq',), 'timer': ('Model.driver',),
        'renderer': ('Model.tui',), 'proxy.pid': ('Model.proxy',), 'proxy.start_time': ('Model.proxy',),
        'clock.boot_id': ('Model.boot',), 'clock.time_ns': ('Model.boot',)},
    'pace_facts': {
        'sizes.size': ('Model.paced',), 'sizes.inputs': ('Model.paced',), 'sizes.late_ns': ('Model.paced',),
        'sizes.span_ns': ('Model.paced',), 'sizes.events': ('Model.paced', 'Event.at'),
        **{f'sizes.{k}': v for k, v in (
            ('before_mono_ns', ('Model.paced', 'Event.by')), ('after_mono_ns', ('Model.paced', 'Event.since', 'Event.by')),
            ('max_gap_ns', ('Model.paced', 'Event.since', 'Event.by')))}},
}

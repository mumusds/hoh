"""AC-015-05's event clause: from an event's emit to the first frame that shows it (M4-T10 S3-A; DC-S3A R1, R2;
DC-S3A-P1-FIX1).

One reader and one judge for both users: the round's record (tui_round.judged) and the loaded row of the perturbation A/B
(tui_perturb.loaded_facts). The judge is pure: it starts and repairs nothing, and nothing is sorted to look right.

- Start: the emit the load's own process read just before it wrote the line (`m4s:<k>:<emit>` in the public text, equal to
  that process's ledger). It is before the commit, so the latency is an upper bound of commit to screen.
- End: the first complete frame of the outer screen whose status field `事件 N · #S` has S >= the event's seq, whatever its
  stamp. The client applies its stream in order, so #S says that everything up to S is applied. Its bytes were read after the
  emit, or nothing here is an observation. The frame's own stamp, taken after its parse, is the end; the read time a diagnostic.
- That reading rests on order, so order is judged first: the client's stream, as the proxy forwarded it, has every seq of the
  Run once and rising, and each has the bytes an independent read of the same stream had; the status never falls; no frame
  shows an S above the head that was not forwarded when its bytes were read. What is missing is SAMPLE_LOST, every other break
  OBSERVATION_INVALID.
- How many events a size has and how fast they come is the scenario's design (`load_of`), never the witness's word.
- R2: each run of the load is a process of its own with its own clock, by its own record, and /proc said the same of it before
  its first line, below the cgroup of the Attempt that owns it. No clock is copied from another process.

`facts`: tui_path.event_rows. `witness`: `read` of the raw side files that tui_setup.CloneChain.witness binds (`bind`): each
was written by the process that saw it, and is in the record by name, length and sha256 before anything is judged.
"""
from __future__ import annotations

import hashlib
import json
import re
import threading
from pathlib import Path

import collect
import judge
import proc
import tui_chain
import tui_judge
import tui_keys
from judge import result

STREAM = 'event-stream.jsonl'        # the independent reader's: the connection, then a line per SSE frame (`Stream`)
LOADS = 't10-load.jsonl'             # what each process of the load wrote of itself, in the order they started
PROCS = 'event-proc.jsonl'           # /proc's word on each, taken before it was let go
_LEDGER = re.compile(r't10-load-([1-9][0-9]{0,3})\.json')       # one process's own: [k, deadline, emit, flushed] a line
ROW = ('seq', 'run', 'attempt', 'event', 'native', 'marker')
FRAME = {'n', 'read_mono_ns', 'id', 'bytes', 'sha256', *ROW, 'text', 'key'}
HEADER = {'peer', 'local_port', 'path', 'run', 'host', 'execution', 'mono_ns'}
SAID = ('execution', 'host', 'run', 'attempt', 'through')
I63, PID_MAX = 2 ** 63 - 1, 2 ** 31 - 1
RATE = 40                            # events a second (t10.rs RATE)
_PATH = re.compile(r'/v1/events\?after=([1-9][0-9]{0,18})')
# The product's public text of a load line: a tool call's has the prefix (hoh-agents public_arguments).
_MARKER = re.compile(r'(?:command: )?m4s:([1-9][0-9]{0,18}):([1-9][0-9]{0,18}) ')
_NATIVE = re.compile(r'00000000-([0-9]{4})-4000-8000-([0-9]{12})')     # parts.rs agent_line: the load's id, the line's k
_INVALID = (KeyError, TypeError, ValueError, AttributeError, IndexError, ArithmeticError, RecursionError)


class Broken(Exception):
    """(reason, code, what): why the observation gives no number."""


def _bad(code, reason='OBSERVATION_INVALID', **what):
    raise Broken(reason, code, what)


def load_of(inputs: int) -> dict:
    """The load the scenario t10-block runs at each size under this many paced inputs (t10.rs `Plan::events`)."""
    return {'events': 1300 if inputs == 1000 else 400, 'rate': RATE}


def line_of(k: int, emit: int) -> tuple:
    """(kind, public text) of the load's line `k`: what parts.rs agent_line makes and the product shows, 64 bytes."""
    kind, prefix = (('public.message', ''), ('public.tool_started', 'command: '), ('public.tool_completed', ''))[k % 3]
    return kind, (f'{prefix}m4s:{k}:{emit} ' + 'm4 load filler ' * 5)[:64]


def row(event: dict) -> dict:
    """One event of the independent read as the reference has it: whose it is and its marker, no text."""
    payload = event.get('payload') if isinstance(event.get('payload'), dict) else {}
    text = payload.get('text')
    found = _MARKER.match(text) if isinstance(text, str) and str(event.get('kind')).startswith('public.') else None
    return {'seq': event['seq'], 'run': event.get('run_id'), 'attempt': event.get('attempt_id'), 'event': event.get('kind'),
            'native': payload.get('native_item_id'), 'marker': found and [int(found[1]), int(found[2])]}


# -- the side files ---------------------------------------------------------------------------------------------------------
def _object(pairs):
    names = [k for k, _ in pairs]
    if len(set(names)) != len(names):
        raise ValueError('a repeated key')
    return dict(pairs)


def _no_number(name):
    raise ValueError(f'{name} is no JSON number')


def _json(raw):
    return json.loads(raw, object_pairs_hook=_object, parse_constant=_no_number)


class Stream:
    """The independent reader's raw file, written while it reads: `header`, the connection's own identity, then one line for
    each SSE frame, of the bytes of its data line. `line` takes the stream line by line."""

    def __init__(self, path, header: dict):
        self.path, self.lock, self.n, self.fields = Path(path), threading.Lock(), 0, {}
        with open(self.path, 'x'):                   # a file of its own, never one that is there
            pass
        self._write(header)

    def _write(self, what):
        with self.lock:
            proc.append_jsonl(self.path, what)

    def line(self, raw: bytes, at: int):
        """The event that this line, read at `at`, completes, once its own line is in the file; None for any other line. The host
        writes one `id` and one `data` line an event; what differs is a ValueError."""
        if not raw.endswith(b'\n'):
            raise ValueError('the stream was cut inside a line')
        raw = raw[:-2] if raw.endswith(b'\r\n') else raw[:-1]
        if raw:
            name, _, value = raw.partition(b':')
            if name in (b'id', b'data'):
                if name in self.fields:
                    raise ValueError(f'a second {name.decode()} line in one event')
                self.fields[name] = value[1:] if value.startswith(b' ') else value
            return None
        fields, self.fields = self.fields, {}
        if not fields:
            return None
        data = fields.get(b'data')
        if data is None:
            raise ValueError('an event without data')
        event = _json(data)
        said, ident, self.n = row(event), fields.get(b'id'), self.n + 1
        self._write({'n': self.n, 'read_mono_ns': at, 'id': None if ident is None else ident.decode(), 'bytes': len(data),
                     'sha256': hashlib.sha256(data).hexdigest(), **said,
                     'key': tui_keys.project(event), 'text': event['payload']['text'] if said['marker'] else None})
        return event

    def held(self) -> bytes:
        """The file as it is now, whole lines."""
        with self.lock:
            return self.path.read_bytes()


def bind(evidence, name: str, files: dict, **said) -> str:
    """The side files' bytes under m4/<name>/ and the record that holds each by its name, length and sha256 beside `said`
    (SAID). Before the judge runs; `read` is the only way back."""
    at = Path(evidence) / 'm4' / name
    at.mkdir(parents=True)
    for file, raw in files.items():
        (at / file).write_bytes(raw)
    metadata = dict(gate=False, mode='component', bytes={f: len(raw) for f, raw in files.items()}, **said)
    manifest = collect.subrecord(evidence, name, metadata, [at / file for file in files])
    return hashlib.sha256(tui_chain.read(manifest)).hexdigest()


def read(evidence, name: str, seal=None) -> dict:
    """The witness as it was bound: {SAID's, stream: the header, rows, loads: [{burst, asked, seen, record, ledger}]}; or
    {refused} with the name of the first file that is missing, changed, foreign or not whole."""
    at, raw = 'record.json', {}
    try:
        path = Path(evidence) / 'm4' / name / at
        collect.relative(Path(evidence), path)
        manifest = tui_chain.read(path)
        if seal is not None and hashlib.sha256(manifest).hexdigest() != seal:
            raise ValueError('manifest changed')
        bound = _json(manifest)
        if bound['subcase'] != name or not tui_chain.same(bound['run'], collect.begin(evidence)):
            raise ValueError('foreign subcase or execution')
        said, refs = bound['record'], {}
        for ref in bound['files']:                   # each by its whole path, before a name can stand for two of them
            at = ref['path']
            file = at.removeprefix(f'm4/{name}/')
            if file == at or '/' in file or file in refs:
                raise ValueError('foreign, or there twice')
            refs[file] = ref
        for at in sorted({STREAM, LOADS, PROCS, *refs, *said['bytes']}):
            ref = refs.get(at)
            if at not in (STREAM, LOADS, PROCS, *tui_keys.FILES) and not _LEDGER.fullmatch(at):
                raise ValueError('foreign')
            if ref is None:
                raise ValueError('not in the record')
            raw[at] = tui_chain.read(collect.checked_file(Path(evidence), ref))
            if len(raw[at]) != said['bytes'].get(at) or hashlib.sha256(raw[at]).hexdigest() != ref['sha256']:
                raise ValueError('another length or digest than bound')

        def lines(keys):
            rows = [_json(line) for line in raw[at].splitlines()]
            if raw[at] and not raw[at].endswith(b'\n') or any(not isinstance(r, dict) or keys and set(r) != keys for r in rows):
                raise ValueError('not whole')
            return rows
        at = STREAM
        first, _, rest = raw[at].partition(b'\n')
        header, raw[at] = _json(first), rest
        if set(header) != HEADER:
            raise ValueError('no header')
        rows = lines(FRAME)
        at = PROCS
        procs = lines({'burst', 'asked', 'seen'})
        at = LOADS
        records = lines(None)
        if len(records) != len(procs):
            raise ValueError(f'{len(records)} records of {len(procs)} processes')
        ledgers = {}
        for at in raw:
            if found := _LEDGER.fullmatch(at):
                ledgers[int(found[1])] = _json(raw[at])
                if int(found[1]) not in [p['burst'] for p in procs]:
                    raise ValueError('foreign')
        keys = []
        if set(tui_keys.FILES) & raw.keys():
            if said['execution'] != bound['run']['exec_id']:
                raise ValueError('foreign execution')
            for at in tui_keys.FILES:
                if len(raw[at]) > 65536:
                    raise ValueError('key records too large')
                keys.append(lines(None))
        at = 'record.json'
        # A process and its record by their order, not by the number either gives itself. No ledger is one without a line.
        return {**{k: said[k] for k in SAID}, 'stream': header, 'rows': rows, 'keys': keys,
                'loads': [dict(p, record=r, ledger=ledgers.get(p['burst'], [])) for p, r in zip(procs, records)]}
    except (collect.CollectError, tui_chain.Refused, OSError, *_INVALID) as exc:
        return {'refused': f'{at}: {type(exc).__name__}: {exc}'[:400]}


# -- the judge --------------------------------------------------------------------------------------------------------------
def _is(value, lo=0, hi=I63) -> bool:
    return type(value) is int and lo <= value <= hi


def _whole(value, lo, hi, **where) -> int:
    if not _is(value, lo, hi):
        _bad('MALFORMED', **where, value=repr(value)[:40])
    return value


def record_of(raw: bytes) -> dict:
    """What a process of the load wrote of itself, one whole line of LOADS, by the reader of the side files and with the fields
    that say who it is; a ValueError names what it has not."""
    record = _json(raw)
    if type(record) is not dict:
        raise ValueError('no object')
    text = lambda v: type(v) is str and v != ''  # noqa: E731
    for place, fields in (('process', dict(pid=lambda v: _is(v, 2, PID_MAX),
                                           start_time=lambda v: text(v) and re.fullmatch('[1-9][0-9]{0,18}', v))),
                          ('clock', dict(boot_id=text, time_ns=text)),
                          ('ident', dict(burst=lambda v: _is(v, 1), run_id=text, attempt_id=text))):
        said = record.get(place)
        if type(said) is not dict:
            raise ValueError(place)
        for field, holds in fields.items():
            if not holds(said.get(field)):
                raise ValueError(f'{place}.{field}')
    if not _is(record.get('started_mono_ns'), 1):
        raise ValueError('started_mono_ns')
    return record


def _ordered(rows, source):
    """Every seq once and rising, or where it is not."""
    last = 0
    for i, r in enumerate(rows):
        if not _is(r['seq'], last + 1):
            _bad('DUPLICATE' if r['seq'] == last else 'REORDERED', source=source, ordinal=i, seq=r['seq'])
        last = r['seq']


def _attach(facts, witness):
    """Both sides are of the plan's Run and reach from the attach's head to the watermark; the client's events are of the one
    window that attach opened; the independent connection is one that can be. (the seq it came after, when it was there)."""
    head, through, stream = facts['head'], witness['through'], witness['stream']
    if not _is(head) or not _is(through):
        _bad('TRUNCATED', source='head or through', head=head, through=through)
    for asked in facts['asked']:
        if asked['run'] != witness['run']:
            _bad('FOREIGN', source='client', request=asked['kind'], run=asked['run'])
    streams = [i for i, asked in enumerate(facts['asked']) if asked['kind'] == 'events']
    if len(streams) > 1:
        # A stream that gave no event is opened again after the same seq: one window. After an event, or with a getRun between
        # them (it comes after no seq; a backlog above 1000 events makes the client read its window anew), it is another one:
        # no order is shown.
        window = facts['asked'][streams[0]:streams[-1] + 1]
        if any(asked['after'] != head for asked in window) or any(asked['delivered'] for asked in window[:-1]):
            _bad('NEW_WINDOW', source='client')
    after, peer, where = _PATH.fullmatch(stream['path']), stream['peer'], dict(source='committed')
    if type(peer) is not list or len(peer) != 2:
        _bad('MALFORMED', **where, field='peer', value=repr(peer)[:40])
    _whole(peer[1], 1, 65535, **where, field='peer')
    _whole(stream['local_port'], 1, 65535, **where, field='local_port')
    for field, holds in (('path', after and int(after[1]) <= head), ('peer', peer[0] == '127.0.0.1'),
                         ('host', tui_chain.same(stream['host'], witness['host'])),
                         ('execution', stream['execution'] == witness['execution'])):
        if not holds:
            _bad('FOREIGN', **where, field=field)
    _process(stream['host'], stream['host']['start_time'], **where)
    return int(after[1]), _whole(stream['mono_ns'], 1, I63, **where, field='mono_ns')


def _stream(facts, witness) -> tuple:
    """The client's stream against the independent read, byte for byte by the digest of each data line: ({seq: the client's
    event}, the load's lines in the independent one)."""
    after, last = _attach(facts, witness)
    got, rows, head, through = facts['events'], witness['rows'], facts['head'], witness['through']
    if not got:
        _bad('MISSING', 'SAMPLE_LOST', source='client', events=0)
    _ordered(got, 'client')
    _ordered(rows, 'committed')
    if rows and rows[0]['seq'] <= after:
        _bad('FOREIGN', source='committed', ordinal=0, seq=rows[0]['seq'], after=after)
    for i, r in enumerate(rows, 1):
        # Not before the connection was there, nor before the line before it.
        if not _is(r['read_mono_ns'], last):
            _bad('CLOCK_ORDER', source='committed', ordinal=i, seq=r['seq'])
        last = r['read_mono_ns']
        _whole(r['bytes'], 1, I63, source='committed', ordinal=i, field='bytes')
        mark = r['marker']
        if mark is not None and not (type(mark) is list and len(mark) == 2 and _is(mark[0], 1) and _is(mark[1], 1)):
            _bad('MALFORMED', source='committed', ordinal=i, field='marker')
    end = got[-1]['seq']
    if not rows or rows[-1]['seq'] < through or end > through:
        _bad('TRUNCATED', source='committed', seq=rows[-1]['seq'] if rows else None, through=through)
    mine = [r for r in rows if r['run'] == witness['run'] and r['seq'] > head]
    known, seen = {r['seq'] for r in mine}, {e['seq']: e for e in got}
    for i, e in enumerate(got):
        if e['seq'] not in known:
            _bad('FOREIGN', source='client', ordinal=i, seq=e['seq'])
    for i, r in enumerate(mine):
        if r['seq'] not in seen:
            if r['seq'] > end and r['marker'] is None:
                continue                             # after the client's last one: it had left
            _bad('MISSING', 'SAMPLE_LOST', source='client', ordinal=i, seq=r['seq'])
        for key in ('sha256', 'bytes', *ROW):
            value = seen[r['seq']][key]
            if (list(value) if isinstance(value, tuple) else value) != r[key]:
                _bad('CONTENT_MISMATCH', source='client', ordinal=i, seq=r['seq'], field=key)
    for i, r in enumerate(rows, 1):
        if not _is(r['n'], i, i) or r['id'] != str(r['seq']):
            _bad('REORDERED', source='committed', ordinal=i, seq=r['seq'])
    return seen, [r for r in mine if r['marker'] is not None]


def _status(facts, seen) -> list:
    """The frames that name an event, in order: none names less than one before it, nor one above the attach's head that was
    not yet forwarded. At or below the head is what the client names first: 0 before its getRun is answered, then the Run's own
    last event, which may lie below the project's watermark."""
    named, last = [], 0
    for i, f in enumerate(facts['frames']):
        s = f['event_seq']
        if s is None:
            continue
        if s < last:
            _bad('STATUS_FELL', source='frame', ordinal=i, seq=s, after=last)
        if s > facts['head'] and (s not in seen or f['read_mono_ns'] < seen[s]['since_mono_ns']):
            _bad('NOT_FORWARDED', source='frame', ordinal=i, seq=s)
        last = s
        named.append(f)
    return named


def _process(said, start, **where) -> dict:
    """An identity of two whole numbers; `start`: the start time as a number, None when it is none."""
    return {'pid': _whole(said['pid'], 2, PID_MAX, **where, field='pid'),
            'start_time': _whole(start, 1, I63, **where, field='start_time')}


def _agent(load, facts, witness, where) -> tuple:
    """Who ran this load, by its own record and by /proc's word before its first line: (its identity, when /proc was read)."""
    record, seen = load['record'], load['seen']
    if not tui_chain.same([record['ident'].get(k) for k in ('burst', 'attempt_id', 'run_id')],
                          [where['burst'], witness['attempt'], witness['run']]):
        _bad('FOREIGN', **where, field='ident')
    text = record['process']['start_time']
    who = _process(record['process'], int(text) if isinstance(text, str) and re.fullmatch('[0-9]{1,19}', text) else None, **where)
    # /proc named this process before its first line, below the Attempt's cgroup, running the measured program.
    if _process(seen['process'], seen['process']['start_time'], **where) != who or seen['under_attempt'] is not True \
            or seen['measured_program'] is not True:
        _bad('AGENT_IDENTITY', **where)
    for role in ('timer', 'renderer', 'proxy'):
        if who == facts[role]:
            _bad('AGENT_ROLE', 'ROLE_IDENTITY', **where, role=role)
    for source, clock in (('record', record['clock']), ('proc', seen['clock'])):
        if tui_judge._clock(clock) is None or clock != facts['clock']:
            _bad('AGENT_CLOCK', 'CLOCK_IDENTITY', **where, clock=source)
    at = _whole(seen['mono_ns'], 1, I63, **where, field='mono_ns')
    if _whole(record['started_mono_ns'], 1, I63, **where, field='started_mono_ns') > at:
        _bad('CLOCK_ORDER', **where, field='started_mono_ns')
    return who, at


def _each_once(ks, count, **where):
    """1..count, in this order; one that is not there is a lost sample."""
    if ks != [*range(1, count + 1)]:
        if lost := sorted({*range(1, count + 1)} - {*ks}):
            _bad('MISSING', 'SAMPLE_LOST', **where, k=lost[0], rows=len(ks))
        _bad('REORDERED', **where)


def _load(load, size, design, facts, witness, seen, marked) -> tuple:
    """One run of the load, held to the design, to its own record, to /proc's word and to its lines in the stream (`marked`):
    (its process, the late ones' most, [(k, emit, seq)])."""
    where = dict(source='load', burst=load['burst'])
    if not tui_chain.same(load['asked'], dict(design, size=size)):
        _bad('FOREIGN', **where, field='asked')
    who, before = _agent(load, facts, witness, where)
    # The ledger: 1..N on its absolute schedule, each emit at or after its deadline and the flush before it, and before its own.
    period, count, ledger = 1_000_000_000 // design['rate'], design['events'], load['ledger']
    for i, r in enumerate(ledger):
        if type(r) is not list or len(r) != 4:
            _bad('MALFORMED', **where, ordinal=i, value=repr(r)[:40])
        for value in r:
            _whole(value, 1, I63, **where, ordinal=i)
    _each_once([r[0] for r in ledger], count, **where, field='ledger')
    for k, deadline, emit, flushed in ledger:
        if deadline != ledger[0][1] + (k - 1) * period or not deadline <= emit <= flushed or emit < before:
            _bad('CLOCK_ORDER', **where, ordinal=k)
        before = flushed
    emits, mine = {k: emit for k, _, emit, _ in ledger}, []
    for r in marked:
        k, emit = r['marker']
        if int(_NATIVE.fullmatch(r['native'])[2]) != k or r['attempt'] != witness['attempt'] or emits.get(k) != emit \
                or (r['event'], r['text']) != line_of(k, emit):
            _bad('CONTENT_MISMATCH', **where, seq=r['seq'], k=k)
        if emit > seen[r['seq']]['by_mono_ns'] or emit >= r['read_mono_ns']:
            _bad('CLOCK_ORDER', **where, seq=r['seq'], k=k)
        mine.append((k, emit, r['seq']))
    _each_once([k for k, _, _ in mine], count, **where, field='marker')
    return who, max(emit - deadline for _, deadline, emit, _ in ledger), mine


def _measured(facts, witness, design) -> dict:
    if facts['invalid']:
        _bad('RUN', error=list(facts['invalid'])[:3])
    if not isinstance(witness, dict) or 'refused' in witness:
        _bad('NO_WITNESS', error=witness['refused'] if isinstance(witness, dict) else None)
    loads, sizes = witness['loads'], judge.TERMINAL_SIZES
    if len(loads) < len(sizes):
        _bad('MISSING', 'SAMPLE_LOST', source='loads', loads=len(loads))
    if [load['burst'] for load in loads] != [*range(1, len(sizes) + 1)]:
        _bad('FOREIGN', source='loads', loads=len(loads))
    seen, marked = _stream(facts, witness)
    frames = _status(facts, seen)
    mine = {load['burst']: [] for load in loads}
    for r in marked:
        native = _NATIVE.fullmatch(r['native'] or '')
        if not native or int(native[1]) not in mine:
            _bad('FOREIGN', source='marker', seq=r['seq'])
        mine[int(native[1])].append(r)
    held = [_load(load, size, design, facts, witness, seen, mine[load['burst']]) for load, size in zip(loads, sizes)]
    if held[0][0] == held[1][0]:
        _bad('AGENT_ROLE', 'ROLE_IDENTITY', source='loads')
    samples, measured, at = [], {}, 0
    for size, (who, late, lines) in zip(sizes, held):
        reads, ends = [], set()
        for k, emit, seq in lines:
            # The status never falls, so the first frame at S >= seq is at or after the event's before it.
            while at < len(frames) and frames[at]['event_seq'] < seq:
                at += 1
            if at == len(frames):
                break                                # no frame shows it, nor a later one: `sent` has them, no sample does
            frame = frames[at]
            if not emit < frame['read_mono_ns'] <= frame['mono_ns']:
                _bad('CLOCK_ORDER', source='frame', seq=seq, size=size, k=k, read_after_emit_ns=frame['read_mono_ns'] - emit)
            if frame['size'] != size:
                continue
            samples.append({'kind': 'event', 'size': size, 'id': f'{size}/{k}', 'start_mono_ns': emit,
                            'visible_mono_ns': frame['mono_ns'], 'latency_ns': frame['mono_ns'] - emit,
                            'read_mono_ns': frame['read_mono_ns'], 'clock': 'outer_pty', 'timer': facts['timer'],
                            'start_reader': who})
            reads.append(frame['read_mono_ns'] - emit)
            ends.add(at)
        measured[size] = {'sent': design['events'], 'late_at_source_ns': late, 'frames': len(ends),
                          'read_p95_ns': judge.p95(reads) if reads else None}
    return dict(samples=samples, sizes=measured, seen=seen, marked=mine,
                sent={size: [f'{size}/{k}' for k in range(1, design['events'] + 1)] for size in sizes})


def _held(facts, witness, design) -> dict:
    try:
        return _measured(facts, witness, design)
    except Broken as exc:
        reason, code, what = exc.args
        return dict(broken=result('FAIL', reason, code=code, **what))
    except _INVALID as exc:
        return dict(broken=result('FAIL', 'OBSERVATION_INVALID', code='MALFORMED', error=f'{type(exc).__name__}: {exc}'[:200]))


def clause(facts: dict, witness, design: dict) -> dict:
    """The event clause of the round: each size's p95 at most 500 ms over every line of its load (judge.terminal_p95).
    `design`: `load_of` the round's inputs."""
    return _event(facts, _held(facts, witness, design))


def clauses(facts, witness, design):
    """One validation for the round's event and key clauses. A slow frame keeps its own verdict."""
    got = _held(facts, witness, design)
    keys = got.get('broken') or tui_keys.clause(witness, got['seen'], got['marked'], design['events'])
    return dict(event=_event(facts, got), keys=keys)


def _event(facts, got):
    if 'broken' in got:
        return got['broken']
    said = judge.terminal_p95('event', got['samples'], facts['renderer'], got['sent'], facts['timer'])
    return dict(said, latency='emit_to_visible_upper_bound', measured=got['sizes'])


def p95s(facts: dict, witness, design: dict) -> dict:
    """{size: {count, p95_ns}} by the clause's own reader, no limit held: one arm of the A/B. `broken`: why there is none,
    the clause's own decision."""
    got = _held(facts, witness, design)
    if 'broken' in got:
        return got
    out = {}
    for size, sent in got['sent'].items():
        mine = [s['latency_ns'] for s in got['samples'] if s['size'] == size]
        if len(mine) != len(sent):
            return dict(broken=result('FAIL', 'SAMPLE_LOST', size=size, missing=len(sent) - len(mine)))
        out[size] = {'count': len(mine), 'p95_ns': judge.p95(mine)}
    return out

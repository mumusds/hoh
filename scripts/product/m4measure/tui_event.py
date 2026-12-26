"""AC-015-05's event clause: from an event's emit to the first frame that shows it (M4-T10 S3-A; DC-S3A R1, R2).

One reader and one judge for both users: the round's record (tui_round.judged) and the loaded row of the perturbation A/B
(tui_perturb.loaded_facts). Pure: nothing here starts, reads or repairs anything, and nothing is sorted to look right.

- Start: the emit the load's own process read just before it wrote the line (`m4s:<k>:<emit>` in the public text, equal to
  that process's ledger). It is before the commit, so the latency is an upper bound of commit to screen.
- End: the first complete frame of the outer screen after the emit whose status field `事件 N · #S` has S >= the event's seq.
  The client applies its stream in order, so #S says that everything up to S is applied. The frame's own stamp, taken after
  its parse; its chunk's read time is a diagnostic.
- That reading rests on order, so order is judged first: the client's stream, as the proxy forwarded it, has every seq of the
  Run once and rising and is the one an independent read of the same stream gives; the status never falls; no frame shows an
  S that was not forwarded when its bytes were read. MISSING is SAMPLE_LOST, every other break OBSERVATION_INVALID.
- R2: each run of the load is a process of its own with its own clock, by its own record, and /proc said the same of it before
  its first line, below the cgroup of the Attempt that owns it. No clock is copied from another process.

`facts`: tui_path.event_rows. `witness`: `read` of the two files tui_setup.CloneChain.witness makes.
"""
from __future__ import annotations

import json
import re

import judge
import tui_judge
from judge import result

COMMITTED, LOADS = 'event-committed.jsonl', 'event-loads.json'
ROW = ('seq', 'run', 'attempt', 'event', 'native', 'marker')
LOAD_KEYS = {'burst', 'asked', 'record', 'seen', 'ledger'}
# The product's public text of a load line: a tool call's has the prefix (hoh-agents public_arguments).
_MARKER = re.compile(r'(?:command: )?m4s:([1-9][0-9]{0,18}):([1-9][0-9]{0,18}) ')
_NATIVE = re.compile(r'00000000-([0-9]{4})-4000-8000-([0-9]{12})')     # parts.rs agent_line: the load's id, the line's k
_INVALID = (KeyError, TypeError, ValueError, AttributeError, IndexError)


class Broken(Exception):
    """(reason, code, what): why the observation gives no number."""


def _bad(code, reason='OBSERVATION_INVALID', **what):
    raise Broken(reason, code, what)


def row(event: dict) -> dict:
    """One event of the independent read as the reference has it: whose it is and its marker, no text."""
    payload = event.get('payload') if isinstance(event.get('payload'), dict) else {}
    text = payload.get('text')
    found = _MARKER.match(text) if isinstance(text, str) and str(event.get('kind')).startswith('public.') else None
    return {'seq': event['seq'], 'run': event.get('run_id'), 'attempt': event.get('attempt_id'), 'event': event.get('kind'),
            'native': payload.get('native_item_id'), 'marker': found and [int(found[1]), int(found[2])]}


def _object(pairs):
    names = [k for k, _ in pairs]
    if len(set(names)) != len(names):
        raise ValueError('a repeated key')
    return dict(pairs)


def read(files: dict):
    """The witness of the round's two files' bytes: {run, attempt, through, loads, rows}; None when either is not there or not
    whole."""
    try:
        rows = [json.loads(line, object_pairs_hook=_object) for line in files[COMMITTED].splitlines()]
        said = json.loads(files[LOADS], object_pairs_hook=_object)
        if set(said) != {'run', 'attempt', 'through', 'loads'} or any(set(r) != set(ROW) for r in rows) \
                or any(set(load) != LOAD_KEYS for load in said['loads']):
            return None
    except _INVALID:
        return None
    return dict(said, rows=rows)


def _int(value) -> bool:
    return type(value) is int


def _ordered(rows, source):
    """Every seq once and rising, or where it is not."""
    last = 0
    for i, r in enumerate(rows):
        if not _int(r['seq']) or r['seq'] <= last:
            _bad('DUPLICATE' if r['seq'] == last else 'REORDERED', source=source, ordinal=i, seq=r['seq'])
        last = r['seq']


def _stream(facts, witness) -> dict:
    """The client's stream against the independent read, from the attach's head to the client's last event: {seq: event}."""
    got, head, through = facts['events'], facts['head'], witness['through']
    if not _int(head) or not _int(through) or not got:
        _bad('MISSING', source='head, through or the client\'s events')
    _ordered(got, 'client')
    _ordered(witness['rows'], 'committed')
    if got[-1]['seq'] > through:
        _bad('TRUNCATED', source='committed', seq=got[-1]['seq'], through=through)
    want = [r for r in witness['rows'] if r['run'] == witness['run'] and head < r['seq'] <= got[-1]['seq']]
    mine = {r['seq'] for r in want}
    for i, e in enumerate(got):
        if e['seq'] not in mine:
            _bad('FOREIGN', source='client', ordinal=i, seq=e['seq'])
    seen = {e['seq']: e for e in got}
    for i, r in enumerate(want):
        if r['seq'] not in seen:
            _bad('MISSING', 'SAMPLE_LOST', source='client', ordinal=i, seq=r['seq'])
        for key in ROW:
            value = seen[r['seq']][key]
            if (list(value) if isinstance(value, tuple) else value) != r[key]:
                _bad('CONTENT_MISMATCH', source='client', ordinal=i, seq=r['seq'], field=key)
    return seen


def _status(facts, seen) -> list:
    """The frames that name an event, in order: none names less than one before it, nor one not yet forwarded. Before its
    getRun is answered the client has applied nothing and names 0; the answer brings it to the attach's head."""
    named, last = [], 0
    for i, f in enumerate(facts['frames']):
        s = f['event_seq']
        if s is None:
            continue
        if s < last:
            _bad('STATUS_FELL', source='frame', ordinal=i, seq=s, after=last)
        if s not in (0, facts['head']) and (s not in seen or f['read_mono_ns'] < seen[s]['since_mono_ns']):
            _bad('NOT_FORWARDED', source='frame', ordinal=i, seq=s)
        last = s
        named.append(f)
    return named


def _load(load, facts, witness, seen) -> tuple:
    """One run of the load, held to its own record, to /proc's word and to the stream: (its size, its process, the late ones'
    most, [(k, emit, seq)])."""
    n, asked, record, proc, ledger = (load[k] for k in ('burst', 'asked', 'record', 'seen', 'ledger'))
    where = dict(source='load', burst=n)
    who = {'pid': int(record['process']['pid']), 'start_time': int(record['process']['start_time'])}
    if record['ident'].get('burst') != n or (record['ident'].get('attempt_id'), record['ident'].get('run_id')) != (
            witness['attempt'], witness['run']):
        _bad('FOREIGN', **where, field='ident')
    # /proc named this process before its first line, below the Attempt's cgroup, running the measured program.
    if proc['process'] != who or proc['under_attempt'] is not True or proc['measured_program'] is not True:
        _bad('AGENT_IDENTITY', **where)
    for role in ('timer', 'renderer', 'proxy'):
        if who == facts[role]:
            _bad('AGENT_ROLE', 'ROLE_IDENTITY', **where, role=role)
    for source, clock in (('record', record['clock']), ('proc', proc['clock'])):
        if tui_judge._clock(clock) is None or clock != facts['clock']:
            _bad('AGENT_CLOCK', 'CLOCK_IDENTITY', **where, clock=source)
    # The ledger: 1..N on its absolute schedule, each emit at or after its deadline and before its write was over.
    period, count = 1_000_000_000 // asked['rate'], asked['events']
    if [r[0] for r in ledger] != [*range(1, count + 1)]:
        _bad('MISSING', 'SAMPLE_LOST', **where, field='ledger', rows=len(ledger))
    last = proc['mono_ns']
    for k, deadline, emit, flushed in ledger:
        if deadline != ledger[0][1] + (k - 1) * period or not deadline <= emit <= flushed or not last < emit:
            _bad('CLOCK_ORDER', **where, ordinal=k)
        last = emit
    emits, mine = {k: emit for k, _, emit, _ in ledger}, []
    for e in seen.values():
        if e['marker'] is None:
            continue
        native = _NATIVE.fullmatch(e['native'] or '')
        if native and int(native[1]) == n:
            k, emit = e['marker']
            if int(native[2]) != k or e['attempt'] != witness['attempt'] or emits.get(k) != emit:
                _bad('CONTENT_MISMATCH', **where, seq=e['seq'], k=k)
            if emit > e['by_mono_ns']:
                _bad('CLOCK_ORDER', **where, seq=e['seq'], k=k)
            mine.append((k, emit, e['seq']))
    if [k for k, _, _ in mine] != sorted({k for k, _, _ in mine}):
        _bad('REORDERED', **where)
    return asked['size'], who, max(emit - deadline for _, deadline, emit, _ in ledger), mine


def _measured(facts, witness) -> dict:
    if facts['invalid']:
        _bad('RUN', error=list(facts['invalid'])[:3])
    if witness is None:
        _bad('NO_WITNESS')
    loads = witness['loads']
    if [(load['burst'], load['asked']['size']) for load in loads] != [*enumerate(judge.TERMINAL_SIZES, 1)]:
        _bad('MISSING', source='loads', loads=len(loads))
    seen = _stream(facts, witness)
    frames = _status(facts, seen)
    held = [_load(load, facts, witness, seen) for load in loads]
    if held[0][1] == held[1][1]:
        _bad('AGENT_ROLE', 'ROLE_IDENTITY', source='loads')
    marked = {seq for _, _, _, mine in held for _, _, seq in mine}
    stray = [s for s, e in seen.items() if e['marker'] is not None and s not in marked]
    if stray:
        _bad('FOREIGN', source='marker', seq=stray[0])
    samples, sizes = [], {}
    for load, (size, who, late, mine) in zip(loads, held):
        at, reads, ends = 0, [], set()
        for k, emit, seq in mine:
            # The status never falls, so the first frame at S >= seq is at or after the event's before it.
            while at < len(frames) and frames[at]['event_seq'] < seq:
                at += 1
            hit = next((i for i in range(at, len(frames)) if frames[i]['mono_ns'] > emit), None)
            if hit is None or frames[hit]['size'] != size:
                continue                             # never on a frame of its size: `sent` has it, no sample does
            frame = frames[hit]
            samples.append({'kind': 'event', 'size': size, 'id': f'{size}/{k}', 'start_mono_ns': emit,
                            'visible_mono_ns': frame['mono_ns'], 'latency_ns': frame['mono_ns'] - emit,
                            'read_mono_ns': frame['read_mono_ns'], 'clock': 'outer_pty', 'timer': facts['timer'],
                            'start_reader': who})
            reads.append(max(frame['read_mono_ns'] - emit, 0))
            ends.add(hit)
        sizes[size] = {'sent': load['asked']['events'], 'late_at_source_ns': late, 'frames': len(ends),
                       'read_p95_ns': judge.p95(reads) if reads else None}
    return dict(samples=samples, sizes=sizes, sent={load['asked']['size']: [
        f'{load["asked"]["size"]}/{k}' for k in range(1, load['asked']['events'] + 1)] for load in loads})


def _held(facts, witness) -> dict:
    try:
        return _measured(facts, witness)
    except Broken as exc:
        reason, code, what = exc.args
        return dict(broken=result('FAIL', reason, code=code, **what))
    except _INVALID as exc:
        return dict(broken=result('FAIL', 'OBSERVATION_INVALID', code='MALFORMED', error=f'{type(exc).__name__}: {exc}'[:200]))


def clause(facts: dict, witness) -> dict:
    """The event clause of the round: each size's p95 at most 500 ms over every line of its load (judge.terminal_p95)."""
    got = _held(facts, witness)
    if 'broken' in got:
        return got['broken']
    said = judge.terminal_p95('event', got['samples'], facts['renderer'], got['sent'], facts['timer'])
    return dict(said, latency='emit_to_visible_upper_bound', measured=got['sizes'])


def p95s(facts: dict, witness) -> dict:
    """{size: {count, p95_ns}} by the clause's own reader, no limit held: one arm of the A/B. `broken`: why there is none,
    the clause's own decision."""
    got = _held(facts, witness)
    if 'broken' in got:
        return got
    out = {}
    for size, sent in got['sent'].items():
        mine = [s['latency_ns'] for s in got['samples'] if s['size'] == size]
        if len(mine) != len(sent):
            return dict(broken=result('FAIL', 'SAMPLE_LOST', size=size, missing=len(sent) - len(mine)))
        out[size] = {'count': len(mine), 'p95_ns': judge.p95(mine)}
    return out

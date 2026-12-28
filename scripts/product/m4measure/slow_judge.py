"""The slow-client pair's judge (M4-T10 S3-A R6; plan section 5; AC-064-01's nonblocking clause).

Pure over the bytes of the files `m4_measure slow` left (E/slow.rs) and of `load.json`, the load as its own process and /proc
said it. It takes no number, no order and no verdict from them: every stream is decoded again from its raw bytes, a frame is
at the read that brought its last byte, and its latency is the client's stamp after that read less the emit in the line's
text, which is the load's own ledger's. Nothing is sorted and nothing is left out.

- OBSERVATION_INVALID (with a `code`): a proof is missing, broken or another run's. It gives no number and is never a PASS.
  STREAM_DIFFERS, SAMPLE_LOST: a stream is not the reference replay through E, or not every line of the load came.
  The replay is every seq after A through E with no gap: the product has one writer of events (persistence/writer.rs `insert`),
  which numbers each in the transaction that writes it, so that a rollback gives the number back; it deletes none, and
  /v1/events without a filter leaves none out (http.rs `events`).
- PENDING_BOUND: a stream's own gauges (http.rs StreamGauges) went over 500 items, 1 MiB or had an oversized event.
- LATENCY: the fast stream's p95 is over 500 ms. The slow one's is told and has no limit.
"""
from __future__ import annotations

import bisect
import collections
import gzip
import hashlib
import io
import re
from pathlib import Path

import collect
import judge
import tui_chain
from judge import result
from tui_event import _INVALID, _MARKER, _NATIVE, _agent, _bad, _each_once, _is, _json, _process, _whole, Broken

ROUND = 't10-slow'
DESIGN = dict(events=10_000, rate=100, bytes=8192)
P95_NS, PAUSE_AFTER_NS, PAUSE_NS = 500_000_000, 10_000_000_000, 30_000_000_000
MAX_ITEMS, MAX_BYTES = 500, 1 << 20
RCVBUF = 32768                       # what the slow connection asked for before it was made (slow.rs)
HOLE_NS = 1_000_000_000              # the pause has a sample at least this often, from its start to its end
LATE_NS = 1_000_000_000              # how long after its ten seconds the reader may still be in the read it was in
CLAIM_NS = 10_000_000_000            # a close's line comes within this (slow.rs)
STREAMS = ('fast', 'slow', 'reference')
CLOSES = ('reference', 'fast', 'slow')
FILES = ('result.json', 'load.json', 'driver.json', 'pressure.jsonl',
         *(f'{s}.{ext}' for s in STREAMS for ext in ('jsonl', 'bin')))
RESULT = {'execution', 'run', 'host', 'host_after', 'client', 'clock', 'after', 'h', 'e', 'end', 'error', 'server', 'closes',
          'stream_ended'}
LOAD = {'run', 'attempt', 'asked_mono_ns', 'asked', 'seen', 'record', 'ledger'}
DRIVER = {'exit', 'client', 'resources'}      # the client's exit status, who it was and its ledger's last readback (slow_round.py)
MARK = {'watermark', 'asked_mono_ns', 'mono_ns'}
HEADER = {'stream', 'path', 'local', 'peer', 'fd', 'inode', 'rcvbuf_asked', 'rcvbuf', 'opened_mono_ns', 'connected_mono_ns'}
SAMPLE = {'n', 'late', 'begin', 'table', 'unread', 'end', 'host', 'net', 'fast', 'slow'}
END = {'client', 'server', 'client_link', 'server_link', 'unread'}
AGAIN = (-11, -4)                    # EAGAIN (the read's own timeout) and EINTR: nothing came
_ROW = re.compile(r'\d+: 0100007F:([0-9A-F]{4}) 0100007F:([0-9A-F]{4}) ([0-9A-F]{2}) ([0-9A-F]{8}):([0-9A-F]{8}) '
                  r'([0-9A-F]{2}):[0-9A-F]{8} [0-9A-F]{8}\s+\d+\s+\d+\s+(\d+)\s.*')
_UPTO = re.compile(rb': ?upto (\d{1,19})')
_ENDED = re.compile(r'(?:.*\s)?sse\.stream_ended max_pending_items=(\d{1,18}) max_pending_bytes=(\d{1,18}) '
                    r'events_sent=(\d{1,18}) oversized_events=(\d{1,18})')
I32, I63 = 2 ** 31, 2 ** 63 - 1
GAUGES = ('max_pending_items', 'max_pending_bytes', 'events_sent', 'oversized_events')
Frame = collections.namedtuple('Frame', 'seq event digest size end')
Stream = collections.namedtuple('Stream', 'name header reads pauses frames stamps came upto')


def text_of(k: int, emit: int, size: int) -> str:
    """The public text of the load's line `k` (parts.rs agent_line, `size` bytes)."""
    text = f'{"command: " if k % 3 == 1 else ""}m4s:{k}:{emit} '
    return (text + 'm4 load filler ' * (size // 15 + 1))[:size]


# -- one stream, from its raw bytes ------------------------------------------------------------------------------------------
def _keys(value, keys, **where):
    if type(value) is not dict or set(value) != keys:
        _bad('MALFORMED', **where, keys=sorted(set(value) ^ keys)[:5] if type(value) is dict else None)
    return value


def _lines(raw, **where):
    if not raw or not raw.endswith(b'\n'):
        _bad('TRUNCATED', **where)
    return [_json(line) for line in raw.splitlines()]


def _frames(raw, name):
    """([Frame], the replay's mark and how many frames were before it): the answer's head, its chunks and its events; a frame ends
    where the chunk ends that has its last byte. What the close cut off at the end is no frame. The zero-length chunk is the
    host's end of its answer: it never comes of our close, so a stream that has one had ended before it."""
    head, there, _ = raw.partition(b'\r\n\r\n')
    status, *headers = head.lower().split(b'\r\n')
    if not there or not status.startswith(b'http/1.1 200 ') or b'transfer-encoding: chunked' not in headers:
        _bad('MALFORMED', source=name, field='head')
    at, pieces, total, ends, raw_ends = len(head) + 4, [], 0, [], []
    while at < len(raw):
        line = raw.find(b'\r\n', at, at + 20)
        if line < 0 and len(raw) - at < 20:
            break
        if line < 0 or not re.fullmatch(rb'[0-9a-fA-F]{1,16}', raw[at:line]):
            _bad('MALFORMED', source=name, field='chunk', offset=at)
        size = int(raw[at:line], 16)
        stop = line + 4 + size
        if size == 0:
            _bad('ENDED', source=name, offset=at)
        if stop > len(raw):
            break
        if raw[stop - 2:stop] != b'\r\n':
            _bad('MALFORMED', source=name, field='chunk', offset=at)
        pieces.append(raw[line + 2:stop - 2])
        total += size
        ends.append(total)
        raw_ends.append(stop)
        at = stop
    body, at, frames, upto = b''.join(pieces), 0, [], None
    while (stop := body.find(b'\n\n', at)) >= 0:
        fields, block = {}, [*filter(None, body[at:stop].split(b'\n'))]
        for line in block:
            if line.startswith(b':'):
                if mark := _UPTO.fullmatch(line):
                    if upto is not None or len(block) > 1:
                        _bad('MALFORMED', source=name, field='upto')
                    upto = int(mark[1]), len(frames)
                continue
            key, _, value = line.partition(b': ')
            if key not in (b'id', b'data') or key in fields:
                _bad('MALFORMED', source=name, field='event', ordinal=len(frames))
            fields[key] = value
        if fields:
            event = _json(fields.get(b'data', b''))
            if not _is(event['seq'], 1) or fields.get(b'id') != b'%d' % event['seq']:
                _bad('MALFORMED', source=name, field='id', ordinal=len(frames))
            frames.append(Frame(event['seq'], event, hashlib.sha256(fields[b'data']).hexdigest(), stop + 2 - at,
                                raw_ends[bisect.bisect_left(ends, stop + 2)]))
        at = stop + 2
    return frames, upto


def _stream(files, name) -> Stream:
    """One stream's journal held to its raw bytes: the reads follow each other and brought every byte; each frame is at the read
    that brought its last one, stamped after that read and before the next. Its last row says that this is all of it."""
    header, *rows, end = _lines(files[f'{name}.jsonl'], source=name)
    _keys(header, HEADER, source=name)
    raw, reads, pauses, marks = files[f'{name}.bin'], [], [], []
    for i, row in enumerate(rows):
        kind = row[0] if type(row) is list and row else None
        if len(row) != {'r': 4, 'f': 5, 'p': 3}.get(kind) or any(not _is(v, -I32) for v in row[1:]):
            _bad('MALFORMED', source=name, ordinal=i)
        {'r': reads, 'f': marks, 'p': pauses}[kind].append(row[1:])
    if type(end) is not list or len(end) != 5 or type(end[4]) is not str \
            or not tui_chain.same(end[:4], ['e', len(reads), len(marks), len(raw)]):
        _bad('TRUNCATED', source=name, field='end')
    last, offsets, total = _whole(header['connected_mono_ns'], header['opened_mono_ns'], I63, source=name), [], 0
    for i, (start, end, n) in enumerate(reads):
        if not last <= start <= end:
            _bad('CLOCK_ORDER', source=name, read=i)
        last, total = end, total + max(n, 0)
        offsets.append(total)
    if total != len(raw):
        _bad('TRUNCATED', source=name, read=total, held=len(raw))
    frames, upto = _frames(raw, name)
    if [m[0] for m in marks] != [*range(1, len(frames) + 1)]:
        _bad('MALFORMED', source=name, field='frames', said=len(marks), held=len(frames))
    for f, (n, seq, read, stamp) in zip(frames, marks):
        if seq != f.seq or not _is(read, 0, len(reads) - 1) or bisect.bisect_left(offsets, f.end) != read:
            _bad('CONTENT_MISMATCH', source=name, ordinal=n, seq=f.seq)
        if stamp < reads[read][1] or read + 1 < len(reads) and stamp > reads[read + 1][0]:
            _bad('CLOCK_ORDER', source=name, ordinal=n, seq=f.seq)
    return Stream(name, header, reads, pauses, frames, [m[3] for m in marks], [reads[m[2]][1] for m in marks], upto)


# -- what the records must prove -----------------------------------------------------------------------------------------------
def _connections(streams, run, load):
    """Three connections of their own to one host, unfiltered after A; the pair's were there before the load was asked for, the
    reference's only once E was known."""
    fast, slow, reference = (streams[s].header for s in STREAMS)
    for name, h in zip(STREAMS, (fast, slow, reference)):
        others = [o['local'] for o in (fast, slow, reference) if o is not h]
        for field, holds in (
                ('stream', h['stream'] == name), ('path', h['path'] == f'/v1/events?after={run["after"]["watermark"]}'),
                ('peer', h['peer'] == fast['peer'] and h['peer'][0] == '127.0.0.1'),
                ('local', h['local'][0] == '127.0.0.1' and h['local'] not in others),
                ('rcvbuf', h['rcvbuf_asked'] == (RCVBUF if name == 'slow' else None) and _is(h['rcvbuf'], 1))):
            if not holds:
                _bad('FOREIGN', source=name, field=field)
    for name, h, begin, end in (('fast', fast, run['after']['mono_ns'], load['asked_mono_ns']),
                                ('slow', slow, run['after']['mono_ns'], load['asked_mono_ns']),
                                ('reference', reference, run['e']['mono_ns'], run['end']['mono_ns'])):
        if not begin <= h['opened_mono_ns'] <= h['connected_mono_ns'] <= end:
            _bad('CLOCK_ORDER', source=name, field='connected_mono_ns')


def _covered(streams, run):
    """H and E are of everything that was there: no less than what either stream had received before each was asked for."""
    for mark in ('h', 'e'):
        for name in ('fast', 'slow'):
            s = streams[name]
            if (n := bisect.bisect_left(s.came, run[mark]['asked_mono_ns'])) and s.frames[n - 1].seq > run[mark]['watermark']:
                _bad('STALE', source=name, field=mark, seq=s.frames[n - 1].seq)


def _same_events(streams, a, e):
    """The three streams through E: each once and rising; the reference with every seq after A, and its replay's mark right after
    the last one that it covers; the pair equal to the reference event by event in this order."""
    through = {}
    for name in STREAMS:
        s, last = streams[name], 0
        for i, f in enumerate(s.frames):
            if f.seq <= last:
                _bad('DUPLICATE' if f.seq == last else 'REORDERED', 'STREAM_DIFFERS', source=name, ordinal=i, seq=f.seq)
            last = f.seq
        if last < e or name == 'reference' and (s.upto is None or s.upto[0] < e):
            _bad('TRUNCATED', source=name, seq=last, e=e, upto=s.upto)
        through[name] = [f for f in s.frames if f.seq <= e]
    (upto, before), want = streams['reference'].upto, through['reference']
    if before == 0 or streams['reference'].frames[before - 1].seq != upto:
        _bad('MALFORMED', source='reference', field='upto', upto=upto)
    for i, f in enumerate(want):
        if f.seq != a + 1 + i:
            _bad('MISSING', 'STREAM_DIFFERS', source='reference', ordinal=i, seq=a + 1 + i)
    if len(want) != e - a:
        _bad('MISSING', 'STREAM_DIFFERS', source='reference', ordinal=len(want), seq=a + 1 + len(want))
    for name in ('fast', 'slow'):
        got = through[name]
        for i in range(max(len(want), len(got))):
            a, b = (x[i] if i < len(x) else None for x in (got, want))
            if a is None or b is not None and a.seq > b.seq:
                _bad('MISSING', 'STREAM_DIFFERS', source=name, ordinal=i, seq=b.seq)
            if b is None or a.seq < b.seq:
                _bad('FOREIGN', 'STREAM_DIFFERS', source=name, ordinal=i, seq=a.seq)
            if a.digest != b.digest:
                _bad('CONTENT_MISMATCH', 'STREAM_DIFFERS', source=name, ordinal=i, seq=a.seq)
    return want


def _own(frame, run, attempt=None, task=None, **where):
    """An event that is used as a proof is this Run's by its own word, and, where it is an Attempt's, that Attempt's and its Task's:
    by every name of the three that it carries, at its top and in its payload (the shapes: commands.rs sse_event_json). One that
    is the Run's alone names no Attempt and no Task, not even another's."""
    event, payload = frame.event, frame.event['payload']
    for said, must in ((event, ('run_id', 'attempt_id')), (payload, ('attempt_id', 'task_id'))):
        for field, name in dict(run_id=run, attempt_id=attempt, task_id=task).items():
            if (field in must or field in said) and said.get(field) != name:
                _bad('FOREIGN', **where, kind=event['kind'], field=field, seq=frame.seq)


def _load(load, run, design, committed):
    """The load by its own process and /proc, its ledger on its schedule, and each of its lines once in the reference with the
    text that ledger gives it and the native identity of its k: [(k, emit, its place in `committed`)]."""
    where, mine = dict(source='load'), (run['run'], load['attempt'], load['record']['ident'].get('task_id'))
    if not tui_chain.same(load['asked'], design) or load['run'] != run['run']:
        _bad('FOREIGN', **where, field='asked')
    who = {k: _process(run[k], int(run[k]['start_time']), source=k) for k in ('host', 'client')}
    _, before = _agent(load, dict(timer=who['client'], renderer=who['host'], proxy=None, clock=run['clock']),
                       dict(run=run['run'], attempt=load['attempt']), dict(where, burst=load['record']['ident']['burst']))
    if not isinstance(mine[2], str) or not mine[2]:
        _bad('FOREIGN', **where, field='ident')
    if load['record']['started_mono_ns'] < load['asked_mono_ns']:
        _bad('CLOCK_ORDER', **where, field='asked_mono_ns')
    period, ledger = 1_000_000_000 // design['rate'], load['ledger']
    if any(type(r) is not list or len(r) != 4 or any(not _is(v, 1) for v in r) for r in ledger):
        _bad('MALFORMED', **where, field='ledger')
    _each_once([r[0] for r in ledger], design['events'], **where, field='ledger')
    for k, deadline, emit, flushed in ledger:
        if deadline != ledger[0][1] + (k - 1) * period or not deadline <= emit <= flushed or emit < before:
            _bad('CLOCK_ORDER', **where, ordinal=k)
        before = flushed
    emits, lines, settled = {k: emit for k, _, emit, _ in ledger}, [], False
    for i, f in enumerate(committed):
        event, payload = f.event, f.event.get('payload') or {}
        if event['kind'] == 'attempt.moved' and payload.get('attempt_id') == load['attempt'] and payload.get('to') == 'SETTLED':
            _own(f, *mine, **where)
            settled = settled or f.seq <= run['h']['watermark']
        text = payload.get('text')
        if not event['kind'].startswith('public.') or not isinstance(text, str) or not (mark := _MARKER.match(text)):
            continue
        k, emit = int(mark[1]), int(mark[2])
        kind = ('public.message', 'public.tool_started', 'public.tool_completed')[k % 3]
        native = _NATIVE.fullmatch(payload.get('native_item_id') or '')
        if not native or (int(native[1]), int(native[2])) != (load['record']['ident']['burst'], k) \
                or event['kind'] != kind or emits.get(k) != emit or text != text_of(k, emit, design['bytes']):
            _bad('CONTENT_MISMATCH', **where, seq=f.seq, k=k)
        _own(f, *mine, **where)
        lines.append((k, emit, i))
    _each_once([k for k, _, _ in lines], design['events'], **where, field='marker')
    if not settled:
        _bad('NOT_SETTLED', **where, h=run['h']['watermark'])
    return lines


def _steered(committed, run, steer, load, lines):
    """The STEER that asked for the load, in the replay: its input accepted and queued, the one decision, on that input's own wake,
    that made the load's Task and no other, each once and in this order, before the first line; the lines and the load's own record
    are of that Task (`_load` holds the one to the other), and its Attempt's one tracking event is what it was let go on."""
    def one(kind, code, own=lambda _payload: True):
        found = [f for f in committed if f.event['kind'] == kind and own(f.event['payload'])]
        if len(found) != 1:
            _bad(code, source='steer', kind=kind, count=len(found))
        _own(found[0], run, source='steer')
        return found[0].seq, found[0].event['payload']

    def steers(payload):
        return payload.get('kind') == 'STEER'
    task, mine, first = f'{run}-slow', f'{steer}/input', committed[lines[0][2]].seq
    (accepted, a), (queued, q) = one('input.accepted', 'STEER', steers), one('input.queued', 'STEER', steers)
    if (a['command_id'], a['input_id'], q['input_id'], q['target_role']) != (steer, mine, mine, 'commander') or accepted > queued:
        _bad('STEER', source='steer', accepted=accepted, queued=queued)
    applied, d = one('decision.applied', 'DECISION')
    if (d['kind'], d['causation_id']) != ('create_tasks', f'{run}/trigger/{queued}') or not queued < applied < first \
            or [(t['task_id'], t['role']) for t in d['payload']['plan']['tasks']] != [(task, 'researcher')]:
        _bad('DECISION', source='steer', applied=applied, first_line=first)
    if load['record']['ident']['task_id'] != task:
        _bad('FOREIGN', source='load', field='ident', task=load['record']['ident']['task_id'])
    tracked = [f for f in committed if f.event['kind'] == 'attempt.tracking'
               and load['attempt'] in (f.event.get('attempt_id'), f.event['payload'].get('attempt_id'))]
    if len(tracked) != 1:
        _bad('FOREIGN', source='load', field='tracking', count=len(tracked))
    _own(tracked[0], run, load['attempt'], task, source='load')
    place = tracked[0].event['payload']
    if place.get('tracking') != 'cgroup' or not tui_chain.same(
            load['seen'].get('tracking'), dict(seq=tracked[0].seq, cgroup=place.get('cgroup'))):
        _bad('FOREIGN', source='load', field='tracking', seq=tracked[0].seq)
    return dict(accepted=accepted, queued=queued, applied=applied, first_line=first)


def _latencies(stream, lines):
    out = [stream.stamps[i] - emit for _, emit, i in lines]
    if min(out) < 0:
        _bad('CLOCK_ORDER', source=stream.name, field='emit')
    return out


def _pause(streams, lines, ledger):
    """The slow one's one pause: ten seconds after the first complete marker on the fast one, for thirty, inside the load, and
    no read in it."""
    slow, first = streams['slow'], streams['fast'].stamps[lines[0][2]]
    if [len(streams[s].pauses) for s in STREAMS] != [0, 1, 0]:
        _bad('PAUSE', pauses=[len(streams[s].pauses) for s in STREAMS])
    [(start, resume)] = slow.pauses
    if not PAUSE_AFTER_NS <= start - first <= PAUSE_AFTER_NS + LATE_NS or resume - start < PAUSE_NS \
            or not ledger[0][2] < start or not resume < ledger[-1][2]:
        _bad('PAUSE', after_first_ns=start - first, held_ns=resume - start, load_left_ns=ledger[-1][2] - resume)
    for i, (begin, end, _) in enumerate(slow.reads):
        if end > start and begin < resume:
            _bad('READ_IN_PAUSE', read=i)
    if not any(n > 0 for begin, _, n in slow.reads if begin >= resume):
        _bad('PAUSE', field='resumed')
    return start, resume, dict(after_first_ns=start - first, held_ns=resume - start)


def _pressure(rows, streams, run, start, resume, fast_stamps):
    """The kernel's word that nobody read the slow connection and its sender was stopped by that: on the pair's own sockets, held
    by the client and the host, at least two successive samples inside the pause of a sender in zero-window probe with bytes to
    send, while the same unread bytes stood at the receiver and the fast stream went on. The samples are all there, and the
    pause has them from its start to its end."""
    where, held, last, (*rows, end) = dict(source='pressure'), [], 0, rows
    if not rows or [r.get('n') for r in rows] != [*range(len(rows))]:
        _bad('MISSING', **where, rows=len(rows))
    if not tui_chain.same(end, dict(samples=len(rows))):
        _bad('TRUNCATED', **where, rows=len(rows))
    for r in rows:
        if type(_keys(r, SAMPLE, **where)['late']) is not bool:
            _bad('MALFORMED', **where, ordinal=r['n'], field='late')
        for at in (r['begin'], *r['table'], *r['unread'], r['end']):
            if not _is(at, last):
                _bad('CLOCK_ORDER', **where, ordinal=r['n'])
            last = at
        if not tui_chain.same(r['host'], run['host']) or len(r['net']) != 2 or r['net'][0] != r['net'][1] or not r['net'][0]:
            _bad('FOREIGN', **where, ordinal=r['n'], field='host')
        for name in ('fast', 'slow'):
            end, header, port = _keys(r[name], END, **where), streams[name].header, streams[name].header['peer'][1]
            local, ends = header['local'][1], {}
            for side, pair, inode in (('client', (local, port), header['inode']),
                                      ('server', (port, local), run['server'][name]['inode'])):
                row = _ROW.fullmatch(end[side] or '')
                if not row or (int(row[1], 16), int(row[2], 16)) != pair or row[3] != '01' or int(row[7]) != inode \
                        or end[f'{side}_link'] != f'socket:[{inode}]':
                    _bad('FOREIGN', **where, ordinal=r['n'], stream=name, side=side)
                ends[side] = row
            _whole(end['unread'], 0, I63, **where, ordinal=r['n'])
        if start <= r['begin'] and r['unread'][1] <= resume:      # who the process is, is read after the queues, and of each row
            held.append((r, dict(unread=end['unread'], tx=int(ends['server'][4], 16), timer=ends['server'][6],
                                 rx=int(ends['client'][5], 16))))
    if any(b['unread'] < a['unread'] for (_, a), (_, b) in zip(held, held[1:])):
        _bad('HIDDEN_READ', **where)
    pressed = [s['timer'] == '04' and s['tx'] > 0 and s['unread'] == s['rx'] > 0 for _, s in held]
    pairs = 0
    for i in range(len(held) - 1):
        (a, x), (b, y) = held[i], held[i + 1]
        went_on = bisect.bisect_right(fast_stamps, b['begin']) - bisect.bisect_right(fast_stamps, a['end'])
        pairs += pressed[i] and pressed[i + 1] and x['unread'] == y['unread'] and went_on > 0
    if not pairs:
        _bad('NO_PRESSURE', **where, samples=len(rows), in_pause=len(held), pressed=sum(pressed))
    begins = [start, *(r['begin'] for r, _ in held), resume]
    if (hole := max(b - a for a, b in zip(begins, begins[1:]))) > HOLE_NS:
        _bad('HOLE', **where, in_pause=len(held), hole_ns=hole)
    first = pressed.index(True)
    return dict(samples=len(rows), late=sum(r['late'] for r in rows), in_pause=len(held), pressed=sum(pressed),
                pairs=pairs, unread=held[-1][1]['unread'], tx_queue_max=max(s['tx'] for _, s in held),
                first_after_ns=held[first][0]['begin'] - start)


def _closes(run, streams):
    """Each stream's own `sse.stream_ended`: the one line that came between its close and the next one's, no other line beside
    the three from the first close on. {stream: its gauges}, each one that can be."""
    closes, lines, out = run['closes'], run['stream_ended'], {}
    if [c['stream'] for c in closes] != [*CLOSES] or len(lines) != _whole(closes[0]['baseline'], 0, I32) + len(closes):
        _bad('CLOSE', closes=len(closes), lines=len(lines))
    ends = [c['closed_mono_ns'] for c in closes[1:]] + [run['end']['mono_ns']]
    for i, (c, next_close) in enumerate(zip(closes, ends)):
        name, at = c['stream'], c['closed_mono_ns']
        if c['baseline'] != closes[0]['baseline'] + i or lines[c['baseline']] != [c['line'], c['line_mono_ns']] \
                or not _is(c['line_mono_ns'], at, at + CLAIM_NS) or c['line_mono_ns'] > next_close:
            _bad('CLOSE', stream=name)
        for start, end, n in streams[name].reads:
            if n <= 0 and n not in AGAIN and end < at:
                _bad('ENDED', source=name, read=n)
        said = _ENDED.fullmatch(c['line'])
        gauges = dict(zip(GAUGES, map(int, said.groups()))) if said else None
        largest, got = max(f.size for f in streams[name].frames), len(streams[name].frames)
        # The item in flight counts (http.rs record_pending), so no peak is under the largest one this stream was sent; it
        # was sent what it drained, and no more than the project had after A.
        if gauges is None or gauges['max_pending_items'] < 1 or gauges['max_pending_bytes'] < largest \
                or not got <= gauges['events_sent'] <= run['end']['watermark'] - run['after']['watermark']:
            _bad('GAUGE', stream=name, gauges=gauges, drained=got, largest=largest)
        out[name] = gauges
    return out


def _judged(files, said, design):
    if missing := sorted({*FILES} - {*files}):
        _bad('MISSING', files=missing)
    run, load = _keys(_json(files['result.json']), RESULT, source='result'), _keys(_json(files['load.json']), LOAD, source='load')
    if run['error'] is not None:
        _bad('CLIENT', error=str(run['error'])[:200])
    driver = _keys(_json(files['driver.json']), DRIVER, source='driver')
    if not tui_chain.same(driver['exit'], 0):
        _bad('CLIENT', exit=driver['exit'])
    if not driver['resources'] or any(r['ended'] is not True for r in driver['resources']):
        _bad('NOT_ENDED', source='driver', resources=driver['resources'])
    for field in ('execution', 'run', 'host'):
        if not tui_chain.same(run[field], said[field]):
            _bad('FOREIGN', source='result', field=field)
    if not tui_chain.same(run['client'], driver['client']):
        _bad('FOREIGN', source='result', field='client')
    if not tui_chain.same(run['host_after'], run['host']):
        _bad('FOREIGN', source='result', field='host_after')
    marks = [run[k] for k in ('after', 'h', 'e', 'end')]
    for m in marks:
        for value in _keys(m, MARK, source='result').values():
            _whole(value, 1, I63, source='result')
    a, h, e, end = (m['watermark'] for m in marks)
    if not a < h <= e <= end:
        _bad('ORDER', a=a, h=h, e=e, end=end)
    times = [m[k] for m in marks for k in ('asked_mono_ns', 'mono_ns')]
    if sorted(times) != times:
        _bad('CLOCK_ORDER', source='result')
    streams = {name: _stream(files, name) for name in STREAMS}
    _connections(streams, run, load)
    committed = _same_events(streams, a, e)
    lines = _load(load, run, design, committed)
    steer = dict(steer=_steered(committed, run['run'], said['steer'], load, lines)) if 'steer' in said else {}
    _covered(streams, run)
    latency = {name: _latencies(streams[name], lines) for name in ('fast', 'slow')}
    start, resume, pause = _pause(streams, lines, load['ledger'])
    pressure = _pressure(_lines(files['pressure.jsonl'], source='pressure'), streams, run, start, resume,
                         [streams['fast'].stamps[i] for _, _, i in lines])
    gauges = _closes(run, streams)
    kinds = collections.Counter(f.event['kind'] for f in committed)
    out = dict(a=a, h=h, e=e, events=len(committed), pause=pause, pressure=pressure, gauges=gauges,
               late_at_source_ns=max(emit - deadline for _, deadline, emit, _ in load['ledger']),
               kinds=dict(tool=kinds['public.tool_started'] + kinds['public.tool_completed'], decision=kinds['decision.applied'],
                          acceptance=kinds['candidate.accepted'] + kinds['task.accepted']),
               **steer, **{name: dict(count=len(ns), p95_ns=judge.p95(ns), max_ns=max(ns)) for name, ns in latency.items()})
    for name, g in gauges.items():
        for gauge, limit in (('max_pending_items', MAX_ITEMS), ('max_pending_bytes', MAX_BYTES), ('oversized_events', 0)):
            if g[gauge] > limit:
                return result('FAIL', 'PENDING_BOUND', stream=name, gauge=gauge, value=g[gauge], limit=limit, **out)
    if out['fast']['p95_ns'] > P95_NS:
        return result('FAIL', 'LATENCY', limit_ns=P95_NS, **out)
    return result('PASS', **out)


def clause(files: dict, said: dict, design: dict = DESIGN) -> dict:
    """The pair's decision on the bytes of its FILES. `said`: the execution, the Run and the host's identity as the round has
    them, not as the client does; `steer`: the command that asked for the load, where one did (`_steered`)."""
    try:
        return _judged(files, said, design)
    except Broken as exc:
        reason, code, what = exc.args
        return result('FAIL', reason, code=code, **what)
    except _INVALID as exc:
        return result('FAIL', 'OBSERVATION_INVALID', code='MALFORMED', error=f'{type(exc).__name__}: {exc}'[:200])


def read(evidence, said: dict, design: dict = DESIGN) -> dict:
    """The decision made again from the bound files of m4/t10-slow/; one whose record says anything else is no observation.
    `said`: the caller's own execution, Run and host, as for `clause`; never the record's."""
    at = 'record.json'
    try:
        bound = collect.read_bound(Path(evidence), Path(evidence) / 'm4' / ROUND / at)
        record, files = bound['record'], {}
        refs = {ref['path'].removeprefix(f'm4/{ROUND}/'): ref for ref in bound['files']}
        for name, raw in record['raw'].items():
            at = f'{name}.gz' if name.endswith('.bin') else name
            held = tui_chain.read(collect.checked_file(Path(evidence), refs.pop(at)))
            if name.endswith('.bin'):
                held = gzip.GzipFile(fileobj=io.BytesIO(held)).read(raw['bytes'] + 1)
            if len(held) != raw['bytes'] or hashlib.sha256(held).hexdigest() != raw['sha256']:
                raise ValueError('other bytes than were collected')
            files[name] = held
        at = 'record.json'
        if refs:
            raise ValueError('a file that nothing collected')
        if not tui_chain.same(record['said'], said):
            raise ValueError('another execution, Run or host')
        got = clause(files, said, design)
        if not tui_chain.same(got, record['clause']):
            raise ValueError('the record has another decision than its files give')
        return got
    except (collect.CollectError, tui_chain.Refused, OSError, EOFError, *_INVALID) as exc:
        return result('FAIL', 'OBSERVATION_INVALID', code='UNBOUND', error=f'{at}: {type(exc).__name__}: {exc}'[:400])

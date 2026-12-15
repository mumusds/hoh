"""The driver's primitive invariants (M4-T10 S2-B, DC-T10S2B-OBS r6 Amendment 1 A1.2; Amendment 2 B5 (a), (b);
Amendment 3 C3), the driver's counterpart of proxy_checks.py. Small and closed: nothing here models the driver's control
flow (the replay re-executes it, `m4_measure replay`).

`primitive_problems(d)`: the write-out in D (driver-calls.jsonl with its `end` record last, driver-pty.bin). The record
kinds and fields are tui_env.rs's; a record's `c` is absent (a lifecycle line) or 0 (the replayed section), both the
main thread, or 1 (the reader thread).

- A1.2: the global seq `g` contiguous from 0 and the end record's `records` their count; the journal seq of the `line`
  records contiguous from 0 in that order, `lines` their count; per thread the clock values non-decreasing in g; the
  reader's read offsets contiguous from 0, each read's n positive, at most its requested length, and the bytes it
  appended (the stream's length is their sum); the PTY-out file one stream, its length and sha256 the end record's;
  the main thread's write offsets contiguous from 0 by the accepted counts, none more than was offered.
- A poll's revents are not empty exactly when it returned a ready descriptor.
- Each read of n bytes is one send of n bytes, in order, stamped (`at`) by the reader's clock read between them; the
  sends are numbered from 0, the end (one at most) last.
- Amendment 3 C3: a record's pre-time (`pre`: a receive, a send, a stop store or load) lies between its thread's
  previous clock value and its own.
- B5 (a): the receives take the sends in order, one each; a receive of send i ends at or after i's pre-time (the send
  began); an empty or timed-out receive never begins after the post-time of a send not yet received; a disconnected
  one only after the reader's last record, every send received.
- B5 (b): the reader's stop load is true only after the main thread's store began.

Each problem is a string naming the record; empty: the checks hold.
"""
from __future__ import annotations

import hashlib
import json
from pathlib import Path

CALLS = 'driver-calls.jsonl'
PTY = 'driver-pty.bin'
MAIN, READER = 0, 1
PRE = ('recv', 'try_recv', 'send', 'stop', 'stop_store')


def _int(value) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _short(value) -> str:
    return str(value)[:30]


def _records(d: Path) -> tuple[list, dict | None, list]:
    try:
        raw = (d / CALLS).read_bytes()
    except OSError as exc:
        return [], None, [f'{CALLS}: {exc.strerror}']
    recs, end, problems = [], None, []
    for i, line in enumerate(raw.split(b'\n')):
        if not line:
            continue
        try:
            r = json.loads(line)
        except ValueError:
            return [], None, [f'{CALLS} line {i}: not JSON']
        if not isinstance(r, dict):
            return [], None, [f'{CALLS} line {i}: not an object']
        if end is not None:
            problems.append(f'{CALLS} line {i}: a record after the end record')
        elif r.get('k') == 'end':
            end = r
        else:
            recs.append(r)
    if end is None:
        problems.append(f'{CALLS}: no end record (the write-out did not finish)')
    return recs, end, problems


def _order(recs: list, end: dict) -> list:
    """The global order: g, the journal seq, the threads' clocks and the pre-times."""
    lines = 0
    last = {}
    for i, r in enumerate(recs):
        g = f'record g={_short(r.get("g"))}'
        if r.get('g') != i:
            return [f'record {i}: g {_short(r.get("g"))} is not {i} (the global seq is contiguous from 0)']
        if r.get('c', MAIN) not in (MAIN, READER) or isinstance(r.get('c'), bool):
            return [f'{g}: no such thread {_short(r.get("c"))}']
        thread, ns = r.get('c', MAIN), r.get('ns')
        if not _int(ns):
            return [f'{g}: no clock value']
        if ns < last.get(thread, 0):
            return [f'{g}: its clock value precedes its thread\'s previous one']
        if r.get('k') in PRE:
            pre = r.get('pre')
            if not _int(pre) or not last.get(thread, 0) <= pre <= ns:
                return [f'{g}: its pre-time {_short(pre)} is not between its thread\'s previous clock value and its '
                        'own (C3)']
        last[thread] = ns
        if r.get('k') == 'line':
            if r.get('j') != lines:
                return [f'{g}: journal seq {_short(r.get("j"))} is not {lines}']
            lines += 1
    out = []
    for name, n in (('records', len(recs)), ('lines', lines)):
        if end.get(name) != n:
            out.append(f'the end record: {name} {_short(end.get(name))}, {n} recorded')
    return out


def _reader(recs: list) -> tuple[int, list]:
    """The reader's reads, their stamps and its sends: (the bytes read, the problems)."""
    at, sends, read, stamp, ended = 0, 0, None, None, False
    for r in recs:
        if r.get('c') != READER:
            continue
        g, k = f'record g={r.get("g")}', r.get('k')
        if k == 'poll':
            ready, revents = r.get('r'), r.get('rv')
            if not _int(revents) or (ready == 'err' and revents != 0) or (ready != 'err' and (
                    not _int(ready) or (ready > 0) != (revents != 0))):
                return at, [f'{g}: a poll of {_short(ready)} ready descriptor(s) with revents {_short(revents)}']
        elif k == 'read' and r.get('r') == 'n':
            n, size = r.get('n'), r.get('len')
            if r.get('off') != at:
                return at, [f'{g}: offset {_short(r.get("off"))} is not {at} (the PTY-out stream is contiguous from 0)']
            if not _int(n) or not _int(size) or not 0 < n <= size:
                return at, [f'{g}: a read of {_short(n)} byte(s) of {_short(size)}']
            if read is not None:
                return at, [f'{g}: a read before the one before it was sent']
            at, read, stamp = at + n, n, None
        elif k == 'clock':
            stamp = r.get('ns')
        elif k == 'send':
            if ended:
                return at, [f'{g}: a send after the reader\'s end']
            if r.get('i') != sends:
                return at, [f'{g}: send {_short(r.get("i"))} is not {sends}']
            if r.get('at') != stamp or stamp is None:
                return at, [f'{g}: its read time {_short(r.get("at"))} is not the clock read before it']
            if r.get('end') is True:
                ended = True
                if read is not None:
                    return at, [f'{g}: the end sent before the last read']
            elif r.get('n') != read:
                return at, [f'{g}: a chunk of {_short(r.get("n"))} byte(s), the read {_short(read)}']
            sends, read, stamp = sends + 1, None, None
    if read is not None:
        return at, ['the reader\'s last read was never sent']
    return at, []


def _receives(recs: list) -> list:
    """B5 (a), and the writes' offsets."""
    sends = [r for r in recs if r.get('c') == READER and r.get('k') == 'send']
    taken, written = 0, 0
    for r in recs:
        if r.get('c') != MAIN:
            continue
        g, k, got = f'record g={r.get("g")}', r.get('k'), r.get('r')
        if k == 'write':
            off, size, n = r.get('off'), r.get('len'), r.get('n', 0)
            if off != written or not _int(size) or not _int(n) or not 0 <= n <= size:
                return [f'{g}: a write of {_short(n)} of {_short(size)} byte(s) at {_short(off)}, {written} before it']
            written += n
        if k not in ('recv', 'try_recv'):
            continue
        if got in ('chunk', 'end'):
            if r.get('i') != taken or taken >= len(sends):
                return [f'{g}: send {_short(r.get("i"))} received, {taken} received before it of {len(sends)} (B5 a)']
            if (sends[taken].get('end') is True) != (got == 'end'):
                return [f'{g}: {got} received of a send that is not one (B5 a)']
            if r['ns'] < sends[taken]['pre']:
                return [f'{g}: send {taken} received before it began (B5 a)']
            taken += 1
        elif got in ('timeout', 'empty'):
            if taken < len(sends) and r['pre'] > sends[taken]['ns']:
                return [f'{g}: nothing received after send {taken} had ended (B5 a)']
        elif got == 'disconnected':
            if taken < len(sends) or any(s.get('c') == READER and s['g'] > r['g'] for s in recs):
                return [f'{g}: disconnected while the reader\'s sends were not received (B5 a)']
        else:
            return [f'{g}: no such receive result {_short(got)}']
    return []


def _stops(recs: list) -> list:
    stores = [r['pre'] for r in recs if r.get('c') == MAIN and r.get('k') == 'stop_store']
    for r in recs:
        if r.get('c') == READER and r.get('k') == 'stop' and r.get('r') is True and not any(
                s <= r['ns'] for s in stores):
            return [f'record g={r["g"]}: the stop flag read true before the main thread\'s store began (B5 b)']
    return []


def primitive_problems(d: Path) -> list:
    """A1.2, B5 (a), (b) and C3 on the driver's write-out in `d`."""
    d = Path(d)
    recs, end, problems = _records(d)
    if end is None or problems:
        return problems
    problems = _order(recs, end)
    if problems:
        return problems
    read, problems = _reader(recs)
    problems = problems + _receives(recs) + _stops(recs)
    try:
        data = (d / PTY).read_bytes()
    except OSError as exc:
        return problems + [f'{PTY}: {exc.strerror}']
    if end.get('pty') != {'len': len(data), 'sha256': hashlib.sha256(data).hexdigest()}:
        problems.append(f'{PTY}: its length or sha256 is not the end record\'s')
    want = [{'c': READER, 'pty': [0, len(data)]}] if data else []
    conns = end.get('conns')
    if (conns != want and not (not data and conns == [{'c': READER, 'pty': [0, 0]}])) or read != len(data):
        problems.append(f'{PTY}: {len(data)} byte(s), its one stream {_short(conns)}, the reads appended {read}')
    return problems

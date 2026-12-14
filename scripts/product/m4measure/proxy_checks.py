"""The proxy's primitive invariants and terminal relations (M4-T10 S2-B, DC-T10S2B-OBS r6 Amendment 1 A1.2, A1.3 (c);
Amendment 2 B4, B5 (b)). Small and closed: nothing here models the proxy's control flow (the replay re-executes it,
`m4_measure replay`).

- `primitive_problems(d)`: the write-out in D (proxy-calls.jsonl with its `end` record last, proxy-c2h.bin,
  proxy-h2c.bin). A1.2: the global seq `g` contiguous from 0; per thread (a connection's `c`, or the main thread) the
  clock values non-decreasing in g; per capture stream (a connection and a direction) the read offsets contiguous
  from 0, each read's n positive, at most its requested length and the bytes it appended (the stream's length is the
  sum), the streams laid out in the files in connection order without a gap, the files' lengths and sha256 those of
  the end record. B5 (b): a relay's load of the stop flag returns true only after the main thread's store began (the
  store's pre-time at or before the load's post-time, its own `ns`); the store's and each load's pre-time between its
  thread's previous clock value and its own (Amendment 3 C3, R-1205: previous_ns <= pre <= ns).
- `relation_problems(journal)`: B4's relations on the replay journal (each line a dict). (i) a length-framed
  response that ended by its body has decoded_bytes == declared_len (framing none: HEAD, 204, 304, and the skipped
  1xx heads are exempt); (ii) per connection, relay_end.client_written == the wire_bytes of its ended responses +
  relay_end.unfinished_response + its stray host bytes; (iii) per connection, relay_end.client_read == the lengths of
  its request heads + relay_end.unfinished_request (a request whose body was cut fails (iii): the same observation
  R-406 refuses); (iv) (Amendment 3 C2.5, R-1200) an ended response's last `body` offset (0 without one) is its
  body_end.decoded_bytes, the fact the consumer's request byte count is bound to (tui_path `on_body_end`). The Env's
  totals anchor (ii) and (iii) independently of the parsers. Stated limit (A1.3): a parser defect invariant under
  chunking and consistent with these relations and every known-answer test is not detected.

Each returns a list of problems (strings naming the record or line); empty: the check holds.
"""
from __future__ import annotations

import hashlib
import json
from pathlib import Path

CALLS = 'proxy-calls.jsonl'
FILES = (('c2h', 'proxy-c2h.bin'), ('h2c', 'proxy-h2c.bin'))


def _int(value) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _records(d: Path) -> tuple[list, dict | None, list]:
    problems, recs, end = [], [], None
    try:
        raw = (d / CALLS).read_bytes()
    except OSError as exc:
        return [], None, [f'{CALLS}: {exc.strerror}']
    for i, line in enumerate(raw.split(b'\n')):
        if not line:
            continue
        try:
            r = json.loads(line)
        except ValueError:
            return [], None, [f'{CALLS} line {i}: not JSON']
        if not isinstance(r, dict):
            return [], None, [f'{CALLS} line {i}: not an object']
        if r.get('k') == 'end':
            if end is not None:
                problems.append(f'{CALLS} line {i}: a second end record')
            end = r
        elif end is not None:
            problems.append(f'{CALLS} line {i}: a record after the end record')
        else:
            recs.append(r)
    if end is None:
        problems.append(f'{CALLS}: no end record (the write-out did not finish)')
    return recs, end, problems


def _place(value) -> tuple | None:
    if isinstance(value, list) and len(value) == 2 and all(_int(v) and v >= 0 for v in value):
        return value[0], value[1]
    return None


def primitive_problems(d: Path) -> list:
    """A1.2 and B5 (b) on the write-out in `d`."""
    recs, end, problems = _records(Path(d))
    if end is None:
        return problems
    for i, r in enumerate(recs):
        if r.get('g') != i:
            problems.append(f'record {i}: g {str(r.get("g"))[:20]} is not {i} (the global seq is contiguous from 0)')
            break
    last = {}
    for r in recs:
        ns, t = r.get('ns'), r.get('c')
        if not _int(ns):
            problems.append(f'record g={r.get("g")}: no clock value')
            break
        if t in last and ns < last[t]:
            problems.append(f'record g={r.get("g")}: its clock value precedes its thread\'s previous one')
            break
        # Amendment 3 C3 (R-1205): the stop store's and each stop load's pre-time is read on the thread after its
        # previous record and before its own: previous_ns <= pre <= ns.
        if r.get('k') in ('stop', 'stop_store'):
            pre = r.get('pre')
            if not _int(pre) or pre > ns or (t in last and pre < last[t]):
                problems.append(f'record g={r.get("g")}: its pre-time {str(pre)[:20]} is not between its thread\'s '
                                f'previous clock value and its own')
                break
        last[t] = ns
    pos = {}
    for r in recs:
        if r.get('k') != 'read' or r.get('r') != 'n':
            continue
        key = (r.get('c'), 0 if r.get('s') == 'c' else 1)
        at, n = pos.get(key, 0), r.get('n')
        if r.get('off') != at:
            problems.append(f'record g={r.get("g")}: offset {str(r.get("off"))[:20]} is not {at} (connection '
                            f'{key[0]} stream {key[1]} contiguous from 0)')
            break
        if not _int(n) or not 0 < n <= (r.get('len') if _int(r.get('len')) else 0):
            problems.append(f'record g={r.get("g")}: a read of {str(n)[:20]} byte(s) of {str(r.get("len"))[:20]}')
            break
        pos[key] = at + n
    files = {}
    for name, file in FILES:
        try:
            files[name] = (Path(d) / file).read_bytes()
        except OSError as exc:
            problems.append(f'{file}: {exc.strerror}')
            return problems
        want = end.get(name) if isinstance(end.get(name), dict) else {}
        if want.get('len') != len(files[name]) or want.get('sha256') != hashlib.sha256(files[name]).hexdigest():
            problems.append(f'{file}: its length or sha256 is not the end record\'s')
    conns = end.get('conns') if isinstance(end.get('conns'), list) else []
    index = {}
    for c in conns:
        if not isinstance(c, dict) or not _int(c.get('c')) or c['c'] in index:
            problems.append('the end record\'s connection index is malformed')
            return problems
        index[c['c']] = c
    expect = [0, 0]
    for conn in sorted(index):
        for dir_, (name, file) in enumerate(FILES):
            place = _place(index[conn].get(name))
            if place is None or place[0] != expect[dir_]:
                problems.append(f'connection {conn}: its {name} stream is not where the previous one ended')
                return problems
            if place[1] != pos.get((conn, dir_), 0):
                problems.append(f'connection {conn}: its {name} stream holds {place[1]} byte(s), its reads appended '
                                f'{pos.get((conn, dir_), 0)}')
            expect[dir_] = place[0] + place[1]
    for dir_, (name, file) in enumerate(FILES):
        if expect[dir_] != len(files[name]):
            problems.append(f'{file}: {len(files[name])} byte(s), its streams {expect[dir_]}')
    for key in pos:
        if key[0] not in index:
            problems.append(f'connection {key[0]}: read records without a stream in the end record')
            break
    stores = [r.get('pre') for r in recs if r.get('k') == 'stop_store' and r.get('c') is None and _int(r.get('pre'))]
    for r in recs:
        if r.get('k') != 'stop':
            continue
        pre, post = r.get('pre'), r.get('ns')
        if not _int(pre) or not _int(post) or pre > post:
            problems.append(f'record g={r.get("g")}: a stop load whose pre-time is not at or before its own')
            break
        if r.get('r') is True and not any(s <= post for s in stores):
            problems.append(f'record g={r.get("g")}: the stop flag read true before the main thread\'s store began '
                            '(B5 b)')
            break
    return problems


def relation_problems(journal) -> list:
    """B4's relations (i)-(iii) and Amendment 3's (iv) on the replay journal (a list of line dicts)."""
    problems = []
    request_conn, response = {}, {}
    sums, last_body = {}, {}

    def conn(c):
        return sums.setdefault(c, {'requests': 0, 'wire': 0, 'stray': 0})

    for line in journal if isinstance(journal, list) else []:
        if not isinstance(line, dict):
            return ['a journal line is not an object']
        kind, seq, of = line.get('kind'), line.get('seq'), line.get('of')
        try:
            if kind == 'request':
                request_conn[seq] = of
            elif kind == 'request_head':
                conn(request_conn[of])['requests'] += line['length']
            elif kind == 'response':
                response[seq] = (request_conn[of], line['framing'], line['declared_len'])
            elif kind == 'body':
                last_body[of] = line['offset']
            elif kind == 'body_end':
                c, framing, declared = response[of]
                if framing == 'length' and line['decoded_bytes'] != declared:
                    problems.append(f'line {seq} (body_end): {line["decoded_bytes"]} decoded byte(s) of a '
                                    f'Content-Length {declared} response that ended by its body (B4 i)')
                if line['decoded_bytes'] != last_body.get(of, 0):
                    problems.append(f'line {seq} (body_end): {line["decoded_bytes"]} decoded byte(s), its last body '
                                    f'offset {last_body.get(of, 0)} (B4 iv)')
                conn(c)['wire'] += line['wire_bytes']
            elif kind == 'stray' and line.get('side') == 'host':
                conn(of)['stray'] += line['bytes']
            elif kind == 'relay_end':
                s = conn(of)
                if line['client_written'] != s['wire'] + line['unfinished_response'] + s['stray']:
                    problems.append(f'line {seq} (relay_end): {line["client_written"]} byte(s) written to the client, '
                                    f'{s["wire"]} in ended responses + {line["unfinished_response"]} unfinished + '
                                    f'{s["stray"]} stray (B4 ii)')
                if line['client_read'] != s['requests'] + line['unfinished_request']:
                    problems.append(f'line {seq} (relay_end): {line["client_read"]} byte(s) read from the client, '
                                    f'{s["requests"]} in request heads\' lengths + {line["unfinished_request"]} '
                                    'unfinished (B4 iii)')
        except (KeyError, TypeError) as exc:
            problems.append(f'line {seq} ({kind}): the relation\'s facts are missing ({type(exc).__name__})')
    return problems

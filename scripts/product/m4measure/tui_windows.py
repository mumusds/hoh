"""AC-015-05 W2. Bind the fixture's sends, live takes and committed stream separately from TUI timing.

Only the full round has these witnesses. No client or writer timestamp stands in for a take.
"""
import hashlib
import json

import backfill_log
import collect
import judge
import tui_chain
import tui_path
from judge import result

TAG = b'ui.normalizer.flush '
STREAM = 'codex-app-server'
NAME = 'tui-windows'
FILES = ('sends.jsonl', 'takes.jsonl', 'messages.jsonl')
LIMIT = 2 << 20
NS, TIMER_NS, CAP = 50_000_000, 40_000_000, 16384
START, DELTA, END = 'item/started', 'item/agentMessage/delta', 'item/completed'
KINDS = {'s': 'size', 't': 'time', 'b': 'boundary', 'e': 'end'}


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def require(ok, detail='CONTENT_MISMATCH'):
    if not ok:
        raise ValueError(detail)


def integer(x):
    return type(x) is int and 0 <= x < 2**63


def decode(raw, *, manifest=False):
    def unique(pairs):
        obj = dict(pairs)
        require(len(obj) == len(pairs), 'DUPLICATE')
        return obj

    def refuse(_):
        raise ValueError('TYPE')

    return json.loads(raw.decode('utf-8'), object_pairs_hook=unique, parse_constant=refuse, parse_float=float if manifest else refuse)


def rows(raw):
    require(0 < len(raw) <= LIMIT and raw.endswith(b'\n'), 'TRUNCATED')
    return [decode(line) for line in raw[:-1].split(b'\n')]


def coverage(lines, bodies):
    """Contiguous coverage of independent committed UTF-8 and bounds on every take."""
    positions, counts = {}, dict.fromkeys(KINDS.values(), 0)
    opened = longest = largest = 0
    failure = None
    for index, row in enumerate(lines, 1):
        numbers = ('ordinal', 'first', 'last', 'opened_ns', 'closed_ns', 'bytes', 'last_delta_bytes')
        if (type(row) is not dict or set(row) != {*numbers, 'stream', 'item_sha256', 'reason', 'discarded'}
                or not all(integer(row[k]) for k in numbers) or row['ordinal'] != index or row['stream'] != STREAM
                or row['discarded'] is not False or type(row['reason']) is not str or row['reason'] not in counts):
            return result('FAIL', 'OBSERVATION_INVALID', ordinal=index, detail='SHAPE')
        item, first, last, size, tail = (row[k] for k in ('item_sha256', 'first', 'last', 'bytes', 'last_delta_bytes'))
        if (type(item) is not str or item not in bodies or first != positions.get(item, 0)
                or not 0 < tail <= size == last - first or last > len(bodies[item])):
            return result('FAIL', 'OBSERVATION_INVALID', ordinal=index, detail='CONTENT_MISMATCH')
        # One frame can open the next window before taking the previous one.
        if not opened <= row['opened_ns'] <= row['closed_ns']:
            return result('FAIL', 'OBSERVATION_INVALID', ordinal=index, detail='CLOCK_ORDER')
        positions[item], opened = last, row['opened_ns']
        counts[row['reason']] += 1
        duration = row['closed_ns'] - row['opened_ns']
        longest, largest = max(longest, duration), max(largest, size)
        if duration > NS:
            failure = failure or 'WINDOW_TIME'
        if size - tail >= CAP:
            failure = failure or 'WINDOW_BYTES'
        if (row['reason'] == 'size') != (size >= CAP) or (row['reason'] == 'time' and duration < TIMER_NS):
            return result('FAIL', 'OBSERVATION_INVALID', ordinal=index, detail='TRIGGER')
    if not positions or positions != {k: len(v) for k, v in bodies.items()}:
        return result('FAIL', 'OBSERVATION_INVALID', detail='MISSING')
    return result('FAIL' if failure else 'PASS', failure, count=len(lines), reasons=counts,
                  max_ns=longest, max_bytes=largest)


def plan(n):
    """Independent expected wire in send order. Offsets in ms from the burst's first scheduled send."""
    for i in range(20):
        s, t = f'w{n}s{i}', f'w{n}t{i}'
        a, b = [(s + c).ljust(8191, c) + '\n' for c in 'ab']
        body = t.ljust(1023, 't') + '\n'
        for offset, name, method, text in ((0, s, START, ''), (0, s, DELTA, a), (25, s, DELTA, b),
                                           (30, s, END, a + b), (35, t, START, ''), (35, t, DELTA, body),
                                           (95, t, END, body)):
            yield i * 100 + offset, name, method, text
    x, y = f'w{n}b', f'w{n}e'
    for name, method in ((x, START), (y, START), (x, DELTA), (y, DELTA), (y, END), (x, END)):
        yield 2000, name, method, '' if method == START else name + '\n'


def sends(raw, context):
    """Bind each delta offset and completion to the earliest possible arrival, in send order."""
    records = iter(rows(raw))
    source = next(records, None)
    keys = ('attempt', 'task', 'run_id', 'epoch', 'boot', 'time_ns')
    require(type(source) is dict and set(source) == {*keys, 'pid', 'start'}
            and integer(source['pid']) and source['pid'] > 1 and integer(source['epoch'])
            and source['start'].isdigit() and all(source[k] == context[k] for k in keys), 'FOREIGN')
    attempt, bursts = context['attempt'], context['bursts']
    items = {}
    previous = 0
    require(len(bursts) == len(judge.TERMINAL_SIZES))
    for n, (first, last) in enumerate(bursts, 1):
        require(integer(first) and integer(last) and first < last, 'CLOCK_ORDER')
        start = None
        for ms, name, method, text in plan(n):
            r = next(records, None)
            require(type(r) is dict, 'MISSING')
            scheduled, before, after = (r[k] for k in ('scheduled', 'before', 'after'))
            require(all(map(integer, (scheduled, before, after))) and previous <= before
                    and first <= scheduled <= before <= after <= last, 'CLOCK_ORDER')
            previous = after
            if start is None:
                start = scheduled
            require(integer(r['bytes']) and r == dict(attempt=attempt, item=name, method=method, bytes=len(text),
                    sha256=sha(text.encode()), scheduled=start + ms * 1_000_000, before=before, after=after))
            if method == DELTA:
                item = items.setdefault(name, dict(body=b'', deltas={}))
                item['deltas'][len(item['body'])] = before, len(text)
                item['body'] += text.encode()
            elif method == END:
                items[name]['end'] = before
    require(next(records, None) is None, 'DUPLICATE')
    return items


def correlate(lines, items, reads, verdict):
    """A take covers whole deltas, after their sends and before their first committed bytes were seen."""
    bursts = {size: dict(size_hits=0, time_hits=0, reasons=dict.fromkeys(KINDS.values(), 0))
              for size in judge.TERMINAL_SIZES}
    windows = iter(lines)
    for name, item in items.items():
        burst = bursts[judge.TERMINAL_SIZES[int(name[1]) - 1]]
        deltas = item['deltas']
        for row in windows:
            first, last, reason = row['first'], row['last'], row['reason']
            if row['item_sha256'] != item_key(name):
                return result('FAIL', 'OBSERVATION_INVALID', detail='REORDERED')
            tail = row['last_delta_bytes']
            if first not in deltas or last - tail not in deltas or deltas[last - tail][1] != tail:
                return result('FAIL', 'OBSERVATION_INVALID', detail='DELTA')
            trigger = deltas[last - tail][0]
            # Only the final pair interleaves. The second delta takes the first block
            # before either completion. Every other item ends before the next starts.
            if reason in ('boundary', 'end'):
                if last != len(item['body']) or (reason == 'boundary') != (name[2] == 'b'):
                    return result('FAIL', 'OBSERVATION_INVALID', detail='TRIGGER')
                trigger = items[name[:2] + 'e']['deltas'][0][0] if reason == 'boundary' else item['end']
            seen = next(at for offset, at in reads[name] if offset > first)
            if deltas[first][0] > row['opened_ns'] or not trigger <= row['closed_ns'] <= seen:
                return result('FAIL', 'OBSERVATION_INVALID', detail='CLOCK_ORDER')
            burst['reasons'][reason] += 1
            if last == len(item['body']):
                if reason in ('size', 'time') and reason == KINDS[name[2]]:
                    burst[reason + '_hits'] += 1
                break
    verdict['bursts'] = bursts
    if verdict['status'] == 'PASS' and any(b['size_hits'] < 10 or b['time_hits'] < 10
                                           or not b['reasons']['boundary'] for b in bursts.values()):
        verdict.update(status='FAIL', reason='STIMULUS_MISSED')
    return verdict


def item_key(name):
    return sha(('message/' + name).encode())


def committed(raw, items):
    """Every part including the empty completion after an early flush. Each block belongs to just one item."""
    bodies, reads, completed, blocks = {}, {}, set(), {}
    seq = at = 0
    for r in rows(raw):
        require(set(r) == {'seq', 'at', 'item', 'block', 'first', 'text', 'sha256', 'complete'})
        require(integer(r['seq']) and r['seq'] > seq and integer(r['at']) and r['at'] >= at, 'REORDERED')
        seq, at = r['seq'], r['at']
        name, block = r['item'], r['block']
        require(name in items and name not in completed and type(block) is str and block, 'FOREIGN')
        require(blocks.setdefault(name, block) == block)
        body = bodies.get(name, b'')
        part = r['text'].encode()
        require(integer(r['first']) and r['first'] == len(body) and sha(part) == r['sha256']
                and type(r['complete']) is bool and (part or r['complete']))
        bodies[name] = body + part
        reads.setdefault(name, []).append((len(bodies[name]), at))
        if r['complete']:
            require(bodies[name] == items[name]['body'])
            completed.add(name)
    require(completed == items.keys() and len(set(blocks.values())) == len(items), 'MISSING')
    return {item_key(name): body for name, body in bodies.items()}, reads


def judge_raw(raw, context):
    items = sends(raw[0], context)
    lines = []
    for entry in rows(raw[1]):
        require(entry.keys() == {'pid', 'start', 'boot', 'time_ns', 'attempt', 'window'}
                and integer(entry['pid']) and all(entry[k] == context[k] for k in entry if k != 'window'), 'FOREIGN')
        lines.append(entry['window'])
    bodies, read = committed(raw[2], items)
    verdict = coverage(lines, bodies)
    if verdict.get('reason') == 'OBSERVATION_INVALID':
        return verdict
    return correlate(lines, items, read, verdict)


def read(path):
    require(tui_chain.whole(path).st_size <= LIMIT, 'CAP')
    data = tui_chain.read(path)
    require(len(data) <= LIMIT, 'CAP')
    return data


def takes(chain, context):
    # The train has settled before this snapshot. The existing rotation reader
    # joins split lines, checks every inode and rereads the bytes it saw.
    log = backfill_log.HostLog(chain.project / '.hoh', 8 << 20, 5)
    try:
        stream = log.reread()
        selected = []
        for _, line in log.lines():
            if line.startswith(TAG):
                require(len(line) < 4096, 'CAP')
                entry = decode(line[len(TAG):])
                if entry['attempt'] == context['attempt']:
                    selected.append(line[len(TAG):] + b'\n')
        require(TAG not in stream.rsplit(b'\n', 1)[-1], 'TRUNCATED')
        return b''.join(selected), log.summary()
    finally:
        log.close()


def messages(chain, context, items):
    # Only the synthetic commentary text may cross the mask. Verify native
    # identity before stripping volatile and unrelated fields.
    out = []
    for event in list(chain.events):
        p = event.get('payload') or {}
        if event.get('attempt_id') != context['attempt'] and p.get('attempt_id') != context['attempt']:
            continue
        require(event['kind'] != 'public.gap', 'GAP')
        if event['kind'] != 'public.message':
            continue
        require(event['project_id'] == context['project_id'] and event['run_id'] == context['run_id']
                and p['attempt_id'] == context['attempt'] and p['task_id'] == context['task']
                and p['role_epoch'] == context['epoch'] and p['role'] == 't10windows'
                and p['native_stream'] == STREAM and p['stream'] == 'text'
                and p['spec_id'] == context['spec'] and p['redacted'] is False and not p.get('refs'), 'FOREIGN')
        native = p['native_item_id']
        name = native.split('/')[1] if native.startswith('delta/') else native.removeprefix('item/completed/')
        require(name in items and native in (f'delta/{name}/{p["received_offset"]}', f'item/completed/{name}'))
        first, text = p['first_offset'], p['text'].encode()
        require(integer(first) and items[name]['body'][first:first + len(text)] == text)
        out.append(json.dumps(dict(seq=event['seq'], at=chain.window_reads[event['seq']], item=name,
                                   block=p['block_id'], first=first, text=p['text'], sha256=p['sha256'],
                                   complete=p['complete'])).encode() + b'\n')
    return b''.join(out)


def bind(evidence, context, raw):
    out = evidence / 'm4' / NAME
    out.mkdir(parents=True)
    paths = []
    # A host without HOH_LOG_MERGE_WINDOWS logs none at all; a log cut short has some.
    require(raw[1] != b'', 'NO_WINDOW_LOGGED')
    for name, data in zip(FILES, raw, strict=True):
        path = out / name
        require(0 < len(data) <= LIMIT, 'MISSING')
        with path.open('xb') as file:
            file.write(data)
        paths.append(path)
    record = dict(gate=False, mode='component', context=context)
    path = collect.subrecord(evidence, NAME, record, paths)
    return dict(path=collect.relative(evidence, path), sha256=sha(read(path)))


def reread(evidence, ref, context):
    """An exact manifest and three exact byte streams of this execution. No cached verdict."""
    def checked(r, name):
        path = evidence / 'm4' / NAME / name
        require(r['path'] == collect.relative(evidence, path), 'FOREIGN')
        tui_chain.whole(path)
        data = read(collect.checked_file(evidence, r))
        require(sha(data) == r['sha256'])
        return data

    bound = decode(checked(ref, "record.json"), manifest=True)
    require(bound['run'] == collect.begin(evidence) and bound['subcase'] == NAME
            and bound['record'] == dict(gate=False, mode='component', context=context), 'FOREIGN')
    return judge_raw([checked(r, n) for r, n in zip(bound['files'], FILES, strict=True)], context)


def measure(this, chain, model):
    """Called once after the driver and bound replay, before the host stops."""
    try:
        require(tui_path.sealed(model) and not model.invalid and this.seen['driver_exit'] == 0, 'RUN_NOT_BOUND')
        identity = decode(read(chain.agent / 't10-windows-result.jsonl'))
        attempt = identity['attempt_id']
        task = chain.run_id + '-windows'
        require(identity['task_id'] == task and identity['role'] == 't10windows' and identity['run_id'] == chain.run_id
                and identity['status'] == 'COMPLETED' and integer(identity['role_epoch'])
                and task in chain.facts['run']['tasks'] and len(chain.settled(attempt)) == 1
                and collect.begin(this.evidence)['exec_id'] == chain.p.exec_id, 'FOREIGN')
        bursts = this.seen['bursts']
        require(tuple(b['size'] for b in bursts) == judge.TERMINAL_SIZES, 'MISSING')
        context = dict(pid=chain.host['pid'], start=str(chain.host['start_time']), boot=model.boot[0],
                       time_ns=model.boot[1], run_id=chain.run_id, task=task, attempt=attempt,
                       epoch=identity['role_epoch'], spec=chain.facts['run']['specification'],
                       project_id=chain.facts['block']['project_id'], project=str(chain.project),
                       replay_sha256=model.source.replay_sha256,
                       bursts=[[b['first_mono_ns'], b['last_mono_ns']] for b in bursts],
                       plan_sha256=sha(json.dumps([list(plan(n)) for n in (1, 2)]).encode()))
        wire = read(chain.agent / 't10-windows.jsonl')
        items = sends(wire, context)
        host, context['segments'] = takes(chain, context)
        raw = wire, host, messages(chain, context, items)
        this.seen['windows'] = ref = bind(this.evidence, context, raw)
        return reread(this.evidence, ref, context)
    except (KeyError, IndexError, TypeError, AttributeError, ValueError, RecursionError, OSError, collect.CollectError,
            tui_chain.Refused, backfill_log.LogError) as exc:
        code = getattr(exc, 'code', str(exc) if type(exc) is ValueError else None)
        detail = code if isinstance(code, str) and code.isidentifier() else type(exc).__name__
        return result('FAIL', 'OBSERVATION_INVALID', detail=detail)

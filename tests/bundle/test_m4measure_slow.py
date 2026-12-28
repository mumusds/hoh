"""M4-T10 S3-A P5 (DC-S3A R6; plan section 5): the slow-client pair's judge, slow_judge.py, on hand-made records.

The records are synthetic, in the shape `m4_measure slow` writes: a load of 10,000 lines at 100 a second (64 bytes of text each,
where the design has 8192), read by a fast stream 20 ms after each emit and by a slow one that stops for 30 s, a reference
replay, the kernel's samples and the three closes. Each case below changes one thing in them. Nothing here is measurement
evidence, and no test name carries a TEST id."""
import copy, gzip, hashlib, json, sys, tempfile, threading, time, types, unittest
from pathlib import Path
from unittest import mock
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
import slow_judge  # noqa: E402

MS, S = 1_000_000, 1_000_000_000
A, COUNT, PORT = 100, 10_000, 8080
RUN, TASK, ATTEMPT = 'r1', 'r1-slow', 'a-slow'
CLOCK = dict(boot_id='b1', time_ns='time:[4026531834]')
HOST, CLIENT, AGENT = (dict(pid=p, start_time=str(s)) for p, s in ((200, 20), (300, 30), (400, 40)))
SAID = dict(execution='x1', run=RUN, host=HOST)
STEER = 'p4-P4STEER0003'
DESIGN = dict(slow_judge.DESIGN, bytes=64)
LOCAL = dict(fast=40001, slow=40002, reference=40003)
INODE = dict(fast=(501, 601), slow=(502, 602), reference=(503, 603))       # the client's end, the host's
START = 1000 * S                      # the load's schedule begins here
NETNS = 'net:[4026531840]'


def emit_of(k):
    return START + k * 10 * MS + 5000


def line(k):
    kind = ('public.message', 'public.tool_started', 'public.tool_completed')[k % 3]
    return kind, slow_judge.text_of(k, emit_of(k), DESIGN['bytes'])


def event(seq, kind, payload):
    """As the host serves it (commands.rs sse_event_json): the Run at the top, the Attempt there only as the payload has it."""
    return dict(schema_version='1.0', project_id='P', seq=seq, event_id=f'e{seq}', run_id=RUN, attempt_id=payload.get('attempt_id'),
                at='2026-12-27T00:00:00Z', kind=kind, payload=payload)


def of_the_load(**payload):
    return dict(attempt_id=ATTEMPT, task_id=TASK, **payload)


TRACKED = dict(tracking='cgroup', cgroup='/sys/fs/cgroup/s/h/a')


def events():
    """What the host committed after A: two events before the load, one inside it, the settled Attempt (H), one more (E)."""
    out = [event(A + 1, 'attempt.tracking', of_the_load(**TRACKED)), event(A + 2, 'decision.applied', {})]
    for k in range(1, COUNT + 1):
        if k == 5000:
            out.append(event(out[-1]['seq'] + 1, 'wal.checkpointed', dict(n=1)))
        kind, text = line(k)
        out.append(event(out[-1]['seq'] + 1, kind, of_the_load(
            run_id=RUN, native_item_id=f'00000000-0001-4000-8000-{k:012}', text=text)))
    out.append(event(out[-1]['seq'] + 1, 'attempt.moved', of_the_load(to='SETTLED')))
    return [*out, event(out[-1]['seq'] + 1, 'task.moved', {})]


def steered(edit=None):
    """events(), the load's Task made by a STEER of the round's: its two input events, the decision that answers it, the lines of
    that Task. `edit` changes the four and gives them back."""
    first = [event(0, 'input.accepted', dict(command_id=STEER, input_id=f'{STEER}/input', kind='STEER')),
             event(0, 'input.queued', dict(input_id=f'{STEER}/input', target_role='commander', kind='STEER')),
             event(0, 'decision.applied', dict(
                 decision_id='d', causation_id=f'{RUN}/trigger/{A + 2}', kind='create_tasks',
                 payload=dict(plan=dict(tasks=[dict(task_id=TASK, role='researcher')])))),
             event(0, 'attempt.tracking', of_the_load(**TRACKED))]
    out = [*((edit or list)(first)), *events()[2:]]
    for seq, e in enumerate(out, A + 1):
        e['seq'] = seq
    return out


def wire(e):
    return f'id: {e["seq"]}\ndata: {json.dumps(e)}\n\n'.encode()


def chunk(raw):
    return b'%x\r\n%s\r\n' % (len(raw), raw)


class Stream:
    """One stream's raw bytes and its journal: `arrivals`, when each event's own read returned; `mark`: the seq its replay went
    to, and how many events its host sent before it said so."""

    def __init__(self, name, sent, arrivals, opened, mark, closed, pause=None):
        self.name, self.raw = name, bytearray()
        self.header = dict(
            stream=name, path=f'/v1/events?after={A}', local=['127.0.0.1', LOCAL[name]], peer=['127.0.0.1', PORT], fd=9,
            inode=INODE[name][0], rcvbuf_asked=32768 if name == 'slow' else None, rcvbuf=65536 if name == 'slow' else 131072,
            opened_mono_ns=opened, connected_mono_ns=opened + MS)
        self.rows, self.last, self.n, self.reads = [], opened + 2 * MS, 0, 0
        head = b'HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n'
        self.read(head, opened + 3 * MS)
        said, paused = chunk(b': upto %d\n\n' % mark[0]), False
        for i, (e, at) in enumerate(zip(sent, arrivals)):
            if i == mark[1]:
                self.read(said, self.last + 5000)
            if pause and at >= pause[1] and not paused:
                paused = True
                self.rows.append(['p', *pause])
                self.last = pause[1]
            self.read(chunk(wire(e)), at)
            self.n += 1
            self.rows.append(['f', self.n, e['seq'], self.reads - 1, at + 10_000])
        if mark[1] == len(sent):
            self.read(said, self.last + 5000)
        self.rows.append(['r', self.last, closed + MS, 0])

    def read(self, raw, at):
        self.rows.append(['r', min(self.last + 1000, at), at, len(raw)])
        self.raw += raw
        self.reads, self.last = self.reads + 1, at + 20_000

    def journal(self):
        reads, frames = (sum(r[0] == kind for r in self.rows) for kind in 'rf')
        return lines([self.header, *self.rows, ['e', reads, frames, len(self.raw), 'the connection ended']])


def lines(rows):
    return b''.join(json.dumps(r).encode() + b'\n' for r in rows)


def tcp_row(n, local, remote, inode, tx=0, rx=0, timer='00:00000000', state='01'):
    return (f'{n}: 0100007F:{local:04X} 0100007F:{remote:04X} {state} {tx:08X}:{rx:08X} {timer} 00000000  1000        0 '
            f'{inode} 1 0 20 4 0 10 -1')


def pressures(start, pause):
    """A sample each 200 ms from half a second before the pause until 3 s after it: the slow receiver's buffer is full 2 s into
    it, and the sender's 4 s in."""
    out = []
    for n in range(168):
        at = pause[0] - S // 2 + n * 200 * MS
        into = at - pause[0] if pause[0] <= at < pause[1] else 0
        unread = min(into // (30 * 1000), 65000)
        held = into > 4 * S
        ends = {}
        for name in ('fast', 'slow'):
            stuck = name == 'slow'
            ends[name] = dict(
                client=tcp_row(n, LOCAL[name], PORT, INODE[name][0], rx=unread if stuck else 0),
                server=tcp_row(n + 1, PORT, LOCAL[name], INODE[name][1], tx=2_500_000 if stuck and held else 0,
                               timer='04:0000001E' if stuck and held else '00:00000000'),
                client_link=f'socket:[{INODE[name][0]}]', server_link=f'socket:[{INODE[name][1]}]', unread=unread if stuck else 0)
        out.append(dict(n=n, late=False, begin=at, table=[at + 1000, at + 2000], unread=[at + 3000, at + 4000], end=at + 5000,
                        host=dict(HOST), net=[NETNS, NETNS], **ends))
    return out


class Made:
    """The records of a whole run; `latency(k)`: from line k's emit to the fast stream's read of it. `lists`: what each stream
    was sent, by its name, where that is not `whole`; `replayed`: how many events the reference had before its replay's mark."""

    def __init__(self, latency=lambda _k: 20 * MS, lists=None, pause=None, settled=START + 105 * S, whole=None, replayed=None):
        whole = whole or events()
        lists = {**dict.fromkeys(('fast', 'slow', 'reference'), whole), **(lists or {})}
        def at_of(e):
            text = e['payload'].get('text')
            if text is not None:
                k = int(text.removeprefix('command: ').split(':')[1])
                return emit_of(k) + latency(k)
            if e['kind'] == 'task.moved':          # the last one: committed after H was read, and there before E is asked for
                return settled + MS // 5
            return START - S + e['seq'] * MS if e['seq'] < A + 5 else (
                emit_of(4999) + latency(4999) if e['kind'] == 'wal.checkpointed' else settled - 4 * S)
        first = emit_of(1) + latency(1) + 10_000
        self.pause = pause = pause or (first + 10 * S + 50 * MS, first + 40 * S + 51 * MS)

        def arrivals(sent, held=None):
            # The slow one's are the fast one's until its pause, then what was held for it, 50 us each, until it caught up.
            last = 0
            for e in sent:
                last = max(at_of(e), last + 50_000)
                last = max(last, held[1] + MS) if held and last >= held[0] else last
                yield last
        self.h, self.e = whole[-2]['seq'], whole[-1]['seq']
        closed = [settled + 2 * S, settled + 3 * S, settled + 4 * S]
        opened = START - 5 * S
        self.streams = dict(
            fast=Stream('fast', lists['fast'], arrivals(lists['fast']), opened, (A, 0), closed[1]),
            slow=Stream('slow', lists['slow'], arrivals(lists['slow'], pause), opened + 10 * MS, (A, 0), closed[2], pause),
            reference=Stream('reference', lists['reference'],
                             (settled + S + i * 30_000 for i in range(len(lists['reference']))), settled + S // 2,
                             (self.e, len(lists['reference']) if replayed is None else replayed), closed[0]))
        self.pressure = pressures(first, pause)
        size = max(len(wire(e)) for e in whole)
        sent = len(whole)
        said = [f'hoh host: sse.stream_ended max_pending_items={i} max_pending_bytes={i * size} events_sent={sent} '
                'oversized_events=0' for i in (500, 3, 490)]
        self.result = dict(
            execution='x1', run=RUN, host=dict(HOST), host_after=dict(HOST), client=dict(CLIENT), clock=dict(CLOCK),
            after=dict(watermark=A, asked_mono_ns=opened - 2 * MS, mono_ns=opened - MS),
            h=dict(watermark=self.h, asked_mono_ns=settled - MS, mono_ns=settled),
            e=dict(watermark=self.e, asked_mono_ns=settled + MS // 2, mono_ns=settled + MS),
            end=dict(watermark=self.e, asked_mono_ns=settled + 6 * S - MS, mono_ns=settled + 6 * S), error=None,
            server={n: dict(fd=20 + i, inode=INODE[n][1]) for i, n in enumerate(LOCAL)},
            closes=[dict(stream=n, closed_mono_ns=at, baseline=i, line=text, line_mono_ns=at + 5 * MS)
                    for i, (n, at, text) in enumerate(zip(('reference', 'fast', 'slow'), closed, said))],
            stream_ended=[[text, at + 5 * MS] for at, text in zip(closed, said)])
        self.driver = dict(exit=0, client=dict(CLIENT), resources=[dict(kind=k, identity=f'x1-{k}', ended=True) for k in ('scope', 'unit')])
        self.load = dict(
            run=RUN, attempt=ATTEMPT, asked_mono_ns=START - 2 * S, asked=dict(events=COUNT, rate=100, bytes=DESIGN['bytes']),
            seen=dict(process=dict(pid=400, start_time=40), clock=dict(CLOCK), mono_ns=START - MS, under_attempt=True,
                      measured_program=True, tracking=dict(seq=next((e['seq'] for e in whole if e['kind'] == 'attempt.tracking'), 0),
                                                           cgroup=TRACKED['cgroup'])),
            record=dict(ident=dict(burst=1, run_id=RUN, attempt_id=ATTEMPT, task_id=TASK), process=dict(AGENT), descendant=None,
                        clock=dict(CLOCK), started_mono_ns=START - 2 * MS),
            ledger=[[k, START + k * 10 * MS, emit_of(k), emit_of(k) + 10_000] for k in range(1, COUNT + 1)])

    def files(self):
        out = {'result.json': json.dumps(self.result).encode(), 'load.json': json.dumps(self.load).encode(),
               'driver.json': json.dumps(self.driver).encode(),
               'pressure.jsonl': lines([*self.pressure, dict(samples=len(self.pressure))])}
        for name, s in self.streams.items():
            out.update({f'{name}.jsonl': s.journal(), f'{name}.bin': bytes(s.raw)})
        return out

    def gauge(self, stream, **values):
        """One close's line with these gauges, as it is claimed and as it stands in the log."""
        i = [c['stream'] for c in self.result['closes']].index(stream)
        text = self.result['closes'][i]['line']
        for name, value in values.items():
            before, _, rest = text.partition(f'{name}=')
            text = f'{before}{name}={value}' + (' ' + rest.partition(' ')[2] if ' ' in rest else '')
        self.result['closes'][i]['line'] = self.result['stream_ended'][i][0] = text


WHOLE = Made()                         # never changed: each case takes a copy


def clause(made, said=SAID, design=DESIGN):
    return slow_judge.clause(made.files(), said, design)


class SlowJudge(unittest.TestCase):
    maxDiff = 2000

    def refused(self, made, code, reason='OBSERVATION_INVALID', **what):
        got = clause(made)
        self.assertEqual((got['status'], got.get('reason'), got.get('code')), ('FAIL', reason, code), str(got)[:600])
        self.assertEqual({k: got.get(k) for k in what}, what)
        self.assertNotIn('fast', got, 'an invalid observation gives no number')

    def one(self, edit, code, **kw):
        made = copy.deepcopy(WHOLE)
        edit(made)
        self.refused(made, code, **kw)

    def test_a_whole_run_passes_with_its_own_numbers(self):
        got = clause(WHOLE)
        self.assertEqual(got['status'], 'PASS', str(got)[:600])
        self.assertEqual(got['fast'], dict(count=COUNT, p95_ns=20 * MS + 10_000, max_ns=20 * MS + 10_000))
        self.assertEqual(got['slow']['count'], COUNT)
        self.assertGreater(got['slow']['p95_ns'], 20 * S, 'the slow stream has no limit, and no better number than it had')
        self.assertEqual(got['pause']['held_ns'], 30 * S + MS)
        self.assertGreater(got['pressure']['pressed'], 100)
        self.assertEqual(got['kinds'], dict(tool=6667, decision=1, acceptance=0))
        self.assertEqual({n: g['max_pending_items'] for n, g in got['gauges'].items()}, dict(reference=500, fast=3, slow=490))
        self.assertEqual((got['a'], got['h'], got['e']), (A, WHOLE.h, WHOLE.e))

    def test_the_design_is_the_acceptance_criterions_and_no_caller_makes_it_smaller(self):
        self.assertEqual(slow_judge.DESIGN, dict(events=10_000, rate=100, bytes=8192))
        self.assertEqual((slow_judge.P95_NS, slow_judge.PAUSE_AFTER_NS, slow_judge.PAUSE_NS, slow_judge.MAX_ITEMS,
                          slow_judge.MAX_BYTES), (500 * MS, 10 * S, 30 * S, 500, 1_048_576))
        self.assertEqual(slow_judge.clause(WHOLE.files(), SAID)['code'], 'FOREIGN')     # 64 bytes are not the design's

    # -- the fast stream's latency ----------------------------------------------------------------------------------------
    def test_the_501st_slowest_of_the_fast_stream_decides(self):
        late = lambda n: Made(latency=lambda k: 501 * MS if k > COUNT - n else 20 * MS)  # noqa: E731
        self.assertEqual(clause(late(500))['status'], 'PASS')
        got = clause(late(501))
        self.assertEqual((got['status'], got['reason'], got['fast']['p95_ns']), ('FAIL', 'LATENCY', 501 * MS + 10_000))
        # Their reads returned at the limit, and they were whole 10 us later: the end is the stamp (T10S3P5-R-105).
        got = clause(Made(latency=lambda k: 500 * MS if k > COUNT - 501 else 20 * MS))
        self.assertEqual((got['status'], got['reason'], got['fast']['p95_ns']), ('FAIL', 'LATENCY', 500 * MS + 10_000))

    def test_a_frame_stamp_that_is_not_its_own_reads_is_refused(self):
        def early(made):                 # stamped before the read that brought it: the first byte's clock
            row = next(r for r in made.streams['fast'].rows if r[0] == 'f' and r[1] == 700)
            row[4] -= 5 * MS
        self.one(early, 'CLOCK_ORDER', source='fast')

        def other(made):                 # counted to the read before
            row = next(r for r in made.streams['fast'].rows if r[0] == 'f' and r[1] == 700)
            row[3] -= 1
        self.one(other, 'CONTENT_MISMATCH', source='fast')

    def test_a_stream_faster_than_its_load_is_refused(self):
        self.refused(Made(latency=lambda k: -MS if k == 40 else 20 * MS if k > 41 else 5 * MS), 'CLOCK_ORDER')

    # -- the streams against the reference ----------------------------------------------------------------------------------
    def test_an_unmarked_event_that_one_stream_dropped_is_seen(self):
        whole = events()
        gone = [e for e in whole if e['kind'] != 'wal.checkpointed']
        for name in ('fast', 'slow'):
            with self.subTest(name):
                self.refused(Made(lists={name: gone}), 'MISSING', 'STREAM_DIFFERS', source=name)

    def test_two_streams_forged_alike_differ_from_the_replay(self):
        forged = [dict(e, payload=dict(n=2)) if e['kind'] == 'wal.checkpointed' else e for e in events()]
        self.refused(Made(lists=dict(fast=forged, slow=forged)), 'CONTENT_MISMATCH', 'STREAM_DIFFERS', source='fast')
        gone = [e for e in events() if e['kind'] != 'wal.checkpointed']
        self.refused(Made(lists=dict(fast=gone, slow=gone)), 'MISSING', 'STREAM_DIFFERS', source='fast')

    def test_frames_in_another_order_or_twice_are_not_sorted_right(self):
        whole = events()
        turned = [*whole[:300], whole[301], whole[300], *whole[302:]]
        twice = [*whole[:300], whole[299], *whole[300:]]
        for name in ('fast', 'slow', 'reference'):
            with self.subTest(name):
                self.refused(Made(lists={name: turned}), 'REORDERED', 'STREAM_DIFFERS', source=name)
                self.refused(Made(lists={name: twice}), 'DUPLICATE', 'STREAM_DIFFERS', source=name)

    def test_a_lost_marker_is_lost_in_all_three_too(self):
        gone = [e for e in events() if not e['payload'].get('text', '').startswith(f'm4s:{3 * 1111}:')]
        # The host never committed it: no seq is missing.
        self.refused(Made(whole=[dict(e, seq=A + 1 + i) for i, e in enumerate(gone)]), 'MISSING', 'SAMPLE_LOST', k=3333)

    def test_an_event_that_all_three_lack_is_missing(self):
        # T10S3P5-R-100: a gap in the replay's own numbers, whatever the event was, in the middle, at A or in the load.
        whole = events()
        for i, seq in ((4999 + 2, A + 5002), (0, A + 1), (3000, A + 3001)):
            with self.subTest(seq=seq):
                gone = [*whole[:i], *whole[i + 1:]]
                self.refused(Made(lists=dict.fromkeys(('fast', 'slow', 'reference'), gone)), 'MISSING', 'STREAM_DIFFERS',
                             source='reference', seq=seq)

    def test_the_last_event_is_missing_when_all_three_lack_it(self):
        # T10S3P5-R-150: E was committed and all three went on to E + 1, which came between the request for E and its answer.
        whole = events()
        later = event(whole[-1]['seq'] + 1, 'task.moved', {})
        gone = [*whole[:-1], later]
        made = Made(lists=dict.fromkeys(('fast', 'slow', 'reference'), gone))
        reference = made.streams['reference']
        reference.raw = bytearray(bytes(reference.raw).replace(b': upto %d\n' % made.e, b': upto %d\n' % later['seq'], 1))
        made.result['end'].update(watermark=later['seq'])
        self.refused(made, 'MISSING', 'STREAM_DIFFERS', source='reference', ordinal=len(whole) - 1, seq=made.e)

    def test_a_line_has_the_native_identity_of_its_own_k(self):
        whole = events()
        i = next(i for i, e in enumerate(whole) if e['payload'].get('native_item_id', '').endswith('000000000900'))
        for native in ('00000000-0001-4000-8000-000000000901', '00000000-0002-4000-8000-000000000900', None):
            with self.subTest(native):
                forged = [*whole[:i], dict(whole[i], payload=dict(whole[i]['payload'], native_item_id=native)), *whole[i + 1:]]
                self.refused(Made(whole=forged), 'CONTENT_MISMATCH', source='load', k=900)

    def test_h_and_e_cover_what_was_there_before_they_were_asked_for(self):
        # T10S3P5-R-101: with an E before its last event nobody would see that the fast stream had another one there.
        whole = events()
        for lists in ({}, dict(fast=[*whole[:-1], dict(whole[-1], payload=dict(other=1))])):
            made = Made(lists=lists)
            made.result['e'].update(watermark=made.h)
            self.refused(made, 'STALE', source='fast', field='e', seq=made.e)
        last = whole[-1]
        more = [*whole[:-1], event(last['seq'], 'wal.checkpointed', dict(n=2)), dict(last, seq=last['seq'] + 1)]
        made = Made(whole=more)
        self.assertEqual(clause(made)['status'], 'PASS')
        made.result['h'].update(watermark=made.h - 1)
        self.refused(made, 'STALE', source='fast', field='h', seq=made.h)

    def test_the_replays_mark_is_right_after_the_last_event_it_covers(self):
        whole = events()
        for replayed in (0, 1, len(whole) - 1):
            with self.subTest(replayed):
                self.refused(Made(replayed=replayed), 'MALFORMED', source='reference', field='upto')
        later = [*whole, event(whole[-1]['seq'] + 1, 'wal.checkpointed', dict(n=2))]
        made = Made(lists=dict(reference=later), replayed=len(whole))
        made.result['end'].update(watermark=made.e + 1)
        made.gauge('reference', events_sent=len(later))
        self.assertEqual(clause(made)['status'], 'PASS', 'an event after the replay follows its mark')
        self.refused(Made(lists=dict(reference=later)), 'MALFORMED', source='reference', field='upto')

    def test_the_replays_mark_is_a_block_of_its_own(self):
        # T10S3P5-R-152: inside the frame after it, the mark would be placed as if it stood before that frame.
        whole = events()
        later = [*whole, event(whole[-1]['seq'] + 1, 'wal.checkpointed', dict(n=2))]
        made = Made(lists=dict(reference=later), replayed=len(whole))
        made.result['end'].update(watermark=made.e + 1)
        made.gauge('reference', events_sent=len(later))
        self.assertEqual(clause(made)['status'], 'PASS')
        reference, mark, frame = made.streams['reference'], b': upto %d\n' % made.e, wire(later[-1])
        for inside in (mark + frame, frame.replace(b'\ndata', b'\n' + mark + b'data'), frame[:-1] + mark + b'\n'):
            with self.subTest(inside[:40]):
                forged = copy.deepcopy(made)
                s, old = forged.streams['reference'], (chunk(mark + b'\n'), chunk(frame))
                self.assertTrue(bytes(s.raw).endswith(b''.join(old)))
                s.raw = bytearray(bytes(s.raw).removesuffix(b''.join(old)) + chunk(inside))
                i = [i for i, r in enumerate(s.rows) if r[0] == 'r' and r[3] > 0][-2]     # the mark's read, then the frame's
                s.rows[i + 1][3] = len(chunk(inside))
                del s.rows[i]
                s.rows[i + 1][3] -= 1
                s.reads -= 1
                self.refused(forged, 'MALFORMED', source='reference', field='upto')
        self.assertEqual(bytes(reference.raw), bytes(made.streams['reference'].raw))

    def test_a_stream_or_replay_that_ends_before_e_is_refused(self):
        whole = events()
        for name in ('fast', 'slow', 'reference'):
            with self.subTest(name):
                self.refused(Made(lists={name: whole[:-1]}), 'TRUNCATED', source=name)

        def unmarked(made):              # it has every event, and its host never said that its replay was over
            s = made.streams['reference']
            s.raw = bytearray(bytes(s.raw).replace(b': upto %d\n' % made.e, b': upto %d\n' % A + b'\n' * 2, 1))
        self.one(unmarked, 'TRUNCATED', source='reference')

    def test_the_text_is_the_loads_own(self):
        whole = events()
        i = next(i for i, e in enumerate(whole) if e['payload'].get('native_item_id', '').endswith('000000000900'))
        for payload in (dict(whole[i]['payload'], text=whole[i]['payload']['text'][:-1] + '~'),
                        dict(whole[i]['payload'], text=whole[i]['payload']['text'].replace(str(emit_of(900)), str(emit_of(900) - 1)))):
            forged = [*whole[:i], dict(whole[i], payload=payload), *whole[i + 1:]]
            self.refused(Made(lists=dict.fromkeys(('fast', 'slow', 'reference'), forged)), 'CONTENT_MISMATCH', k=900)
        foreign = [*whole[:i], dict(whole[i], attempt_id='a-other'), *whole[i + 1:]]
        self.refused(Made(lists=dict.fromkeys(('fast', 'slow', 'reference'), foreign)), 'FOREIGN', source='load', field='attempt_id',
                     seq=whole[i]['seq'])

    # -- the raw records themselves -------------------------------------------------------------------------------------------
    def test_a_missing_or_broken_file_is_no_observation(self):
        for name in WHOLE.files():
            for how in ('absent', 'empty', 'cut'):
                with self.subTest(name, how=how):
                    files = WHOLE.files()
                    if how == 'absent':
                        del files[name]
                    else:
                        files[name] = b'' if how == 'empty' else files[name][:-7]
                    got = slow_judge.clause(files, SAID, DESIGN)
                    self.assertEqual((got['status'], got['reason']), ('FAIL', 'OBSERVATION_INVALID'), str(got)[:300])

    def cut(self, name, edit, code, **what):
        """`edit` of one file's rows, as they stand in it."""
        files = WHOLE.files()
        files[name] = lines(edit([json.loads(r) for r in files[name].splitlines()]))
        got = slow_judge.clause(files, SAID, DESIGN)
        self.assertEqual((got['status'], got.get('reason'), got.get('code')), ('FAIL', 'OBSERVATION_INVALID', code), str(got)[:300])
        self.assertEqual({k: got.get(k) for k in what}, what)

    def test_a_journal_cut_at_a_whole_row_is_seen(self):
        # T10S3P5-R-102: every row that is left is whole.
        for name in ('fast', 'slow', 'reference'):
            with self.subTest(name):
                self.cut(f'{name}.jsonl', lambda rows: rows[:-1], 'TRUNCATED', source=name)
                self.cut(f'{name}.jsonl', lambda rows: [*rows[:-2], rows[-1]], 'TRUNCATED', source=name)
                for i in (1, 2, 3):
                    self.cut(f'{name}.jsonl', lambda rows, i=i: [*rows[:-1], [*rows[-1][:i], rows[-1][i] + 1, *rows[-1][i + 1:]]],
                             'TRUNCATED', source=name, field='end')

    def test_the_samples_are_all_there_and_cover_the_pause(self):
        self.cut('pressure.jsonl', lambda rows: rows[:-1], 'TRUNCATED', source='pressure')
        self.cut('pressure.jsonl', lambda rows: [*rows[:6], rows[-1]], 'TRUNCATED', source='pressure')

        def without(first, last):        # the samples from the first until the last, the others numbered anew
            def go(made):
                made.pressure[first:last] = []
                for n, s in enumerate(made.pressure):
                    s['n'] = n
            return go
        self.one(without(60, len(WHOLE.pressure)), 'HOLE', source='pressure')
        self.one(without(60, 65), 'HOLE', source='pressure', hole_ns=1200 * MS)
        self.one(without(3, 8), 'HOLE', source='pressure', hole_ns=1100 * MS)
        self.one(without(148, 153), 'HOLE', source='pressure')
        made = copy.deepcopy(WHOLE)
        without(60, 64)(made)            # one second and no more
        self.assertEqual(clause(made)['status'], 'PASS')

    def test_a_sample_is_in_the_pause_when_the_queues_were_read_in_it(self):
        # T10S3P5-R-151: who the process is, is read after the queues; the pause may end meanwhile. The samples between are left
        # out, so that the pause is covered by this one alone.
        def late(made, **edit):
            made = copy.deepcopy(made)
            i = max(i for i, s in enumerate(made.pressure) if s['end'] <= made.pause[1])
            resume = made.pause[1]
            last = made.pressure[i]
            at = resume - 400 * MS
            last.update(begin=at, table=[at + 1000, at + 2000], unread=[at + 3000, at + 4000], end=resume, late=True)
            last.update(edit)
            for s in made.pressure[i + 1:]:
                for key in ('begin', 'end'):
                    s[key] += S
                s['table'], s['unread'] = ([t + S for t in s[k]] for k in ('table', 'unread'))
            made.pressure[i - 4:i] = []
            for n, s in enumerate(made.pressure):
                s['n'] = n
            return made
        resume = WHOLE.pause[1]
        good = clause(late(WHOLE))
        self.assertEqual(good['status'], 'PASS', str(good)[:300])
        self.assertEqual(clause(late(WHOLE, end=resume + 1)), good)
        at = resume - 400 * MS
        self.assertEqual(clause(late(WHOLE, unread=[at + 3000, resume], end=resume + 1)), good)
        self.refused(late(WHOLE, unread=[at + 3000, resume + 1], end=resume + 2), 'HOLE', source='pressure')

    def test_samples_that_took_long_say_so_and_leave_time_between_them(self):
        # T10S3P5-R-106: 220 ms each, and a whole interval after each; the condition for pressure is the same one.
        def slowly(gap):
            made, at = copy.deepcopy(WHOLE), WHOLE.pressure[0]['begin']
            old, made.pressure = made.pressure, []
            while at < old[-1]['begin']:
                s = copy.deepcopy(min(old, key=lambda s, at=at: abs(s['begin'] - at)))
                s.update(n=len(made.pressure), late=True, begin=at, table=[at + 1000, at + 2000], unread=[at + 3000, at + 4000],
                         end=at + 220 * MS)
                made.pressure.append(s)
                at += 220 * MS + gap
            return made
        got = clause(slowly(200 * MS))
        self.assertEqual((got['status'], got['pressure']['late']), ('PASS', got['pressure']['samples']))
        self.refused(slowly(30_000), 'NO_PRESSURE')
        self.assertEqual(clause(WHOLE)['pressure']['late'], 0)
        self.one(lambda made: made.pressure[7].update(late=None), 'MALFORMED', source='pressure', field='late')

    def test_the_end_of_the_hosts_answer_is_the_end_of_the_stream(self):
        # T10S3P5-R-103: the zero-length chunk came before our close, the connection stayed.
        for name in ('fast', 'slow', 'reference'):
            for after in (b'', chunk(b':\n\n')):
                with self.subTest(name, after=after):
                    made = copy.deepcopy(WHOLE)
                    s = made.streams[name]
                    s.raw += b'0\r\n\r\n' + after
                    next(r for r in reversed(s.rows) if r[0] == 'r' and r[3] > 0)[3] += 5 + len(after)
                    self.refused(made, 'ENDED', source=name)

    def test_the_client_exited_with_0_and_nothing_of_it_is_left(self):
        # T10S3P5-R-107.
        for status in (1, 137, None, False):
            self.one(lambda made, status=status: made.driver.update(exit=status), 'CLIENT', exit=status)
        for ended in (False, None):
            self.one(lambda made, ended=ended: made.driver['resources'][0].update(ended=ended), 'NOT_ENDED')
        self.one(lambda made: made.driver.update(resources=[]), 'NOT_ENDED')

    def test_every_field_of_the_result_is_needed(self):
        for key in WHOLE.result:
            with self.subTest(key):
                self.one(lambda made, key=key: made.result.pop(key), 'MALFORMED')
        self.one(lambda made: made.result.update(error='the drain was not seen'), 'CLIENT')
        self.one(lambda made: made.result['e'].pop('asked_mono_ns'), 'MALFORMED')

    def test_a_refused_or_filtered_or_shared_connection_is_no_pair(self):
        def header(name, **what):
            return lambda made: made.streams[name].header.update(what)
        self.one(header('fast', path=f'/v1/events?after={A}&run_id={RUN}'), 'FOREIGN', source='fast', field='path')
        self.one(header('slow', path=f'/v1/events?after={A + 1}'), 'FOREIGN', source='slow', field='path')
        self.one(header('slow', local=['127.0.0.1', LOCAL['fast']]), 'FOREIGN', field='local')
        self.one(header('slow', rcvbuf_asked=None), 'FOREIGN', source='slow', field='rcvbuf')
        self.one(header('fast', connected_mono_ns=START), 'CLOCK_ORDER', source='fast')
        self.one(lambda made: made.streams['slow'].raw.__setitem__(slice(9, 12), b'403'), 'MALFORMED', source='slow')

    def test_another_host_client_run_or_clock_is_foreign(self):
        self.one(lambda made: made.result.update(run='r2'), 'FOREIGN')
        self.one(lambda made: made.result.update(execution='x2'), 'FOREIGN')
        self.one(lambda made: made.result['host'].update(pid=201), 'FOREIGN')
        self.one(lambda made: made.result['host_after'].update(start_time='21'), 'FOREIGN')
        self.one(lambda made: made.result['clock'].update(time_ns='time:[1]'), 'AGENT_CLOCK', reason='CLOCK_IDENTITY')

    def test_the_loads_own_ledger_is_its_schedule(self):
        def late(made):
            for row in made.load['ledger'][4000:]:
                row[1] += MS
        self.one(late, 'CLOCK_ORDER', source='load')
        self.one(lambda made: made.load['ledger'].pop(), 'MISSING', reason='SAMPLE_LOST')
        self.one(lambda made: made.load['asked'].update(rate=50), 'FOREIGN')
        self.one(lambda made: made.load['record']['ident'].update(attempt_id='a-other'), 'FOREIGN')
        self.one(lambda made: made.load['seen'].update(under_attempt=False), 'AGENT_IDENTITY')

    def test_the_watermarks_are_in_their_order(self):
        self.one(lambda made: made.result['h'].update(watermark=A), 'ORDER')
        self.one(lambda made: made.result['h'].update(watermark=made.e + 1), 'ORDER')
        self.one(lambda made: made.result['h'].update(watermark=made.h - 1), 'NOT_SETTLED')
        self.one(lambda made: made.result['e'].update(mono_ns=made.result['h']['mono_ns'] - 1), 'CLOCK_ORDER')

    # -- the pause --------------------------------------------------------------------------------------------------------------
    def test_a_read_inside_the_pause_is_a_drain(self):
        def read(made):
            s = made.streams['slow']
            i = s.rows.index(['p', *made.pause])
            s.rows.insert(i + 1, ['r', made.pause[0] + 5 * S, made.pause[0] + 5 * S + 1000, -11])
            for row in s.rows[i + 2:]:
                row[3] += row[0] == 'f'
        self.one(read, 'READ_IN_PAUSE')

    def test_bytes_that_no_read_accounts_for_are_a_drain(self):
        def swallowed(made):             # a read made in secret, its bytes kept, its row not
            s = made.streams['slow']
            i = s.rows.index(['p', *made.pause])
            j = next(j for j in range(i + 1, len(s.rows)) if s.rows[j][0] == 'r')
            s.rows[j][3] -= 100
        self.one(swallowed, 'TRUNCATED', source='slow')

    def test_unread_bytes_that_fall_in_the_pause_are_a_drain(self):
        def drained(made):               # the reader's own rows say nothing; the kernel does
            inside = [s for s in made.pressure if made.pause[0] <= s['begin'] and s['end'] <= made.pause[1]]
            for s in inside[100:]:
                s['slow']['unread'] = 60_000
                s['slow']['client'] = s['slow']['client'].replace(f':{65000:08X} ', f':{60000:08X} ')
        self.one(drained, 'HIDDEN_READ')

    def test_the_pause_is_thirty_seconds_ten_after_the_first_marker(self):
        first = emit_of(1) + 20 * MS + 10_000
        whole = first + 10 * S, first + 40 * S
        self.assertEqual(clause(Made(pause=whole))['status'], 'PASS')
        self.refused(Made(pause=(whole[0], whole[1] - 1)), 'PAUSE')
        self.refused(Made(pause=(whole[0] - 1, whole[1])), 'PAUSE')
        self.refused(Made(pause=(whole[0] + 2 * S, whole[1] + 2 * S)), 'PAUSE')
        self.one(lambda made: made.streams['slow'].rows.remove(['p', *made.pause]), 'PAUSE')

    def test_the_load_goes_on_through_the_whole_pause(self):
        def stopped(made):               # the last line was written before the pause ended
            made.load['ledger'] = made.load['ledger'][:3000]
        self.one(stopped, 'MISSING', reason='SAMPLE_LOST')
        self.refused(Made(latency=lambda k: 60 * S + (COUNT - k) * MS, settled=START + 170 * S), 'PAUSE')     # the pair was read after the load

    # -- the kernel's evidence -----------------------------------------------------------------------------------------------
    def test_a_pause_without_pressure_is_no_observation(self):
        def all_slow(edit):
            def go(made):
                for s in made.pressure:
                    edit(s['slow'], s)
            return go
        self.one(all_slow(lambda e, _: e.update(server=e['server'].replace(' 04:', ' 01:'))), 'NO_PRESSURE')
        self.one(all_slow(lambda e, _: e.update(server=e['server'].replace(f'{2_500_000:08X}:', '00000000:'))), 'NO_PRESSURE')
        self.one(all_slow(lambda e, _: e.update(unread=0, client=e['client'].replace(f':{65000:08X} ', ':00000000 '))),
                 'NO_PRESSURE')
        self.one(lambda made: made.pressure.clear(), 'MISSING')

        def alternate(made):             # never two in a row
            for s in made.pressure[::2]:
                s['slow']['server'] = s['slow']['server'].replace(' 04:', ' 00:')
        self.one(alternate, 'NO_PRESSURE')

    def test_a_fast_stream_that_stood_still_too_proves_no_independence(self):
        # Nothing on the fast stream while the slow one was pressed: all of it comes when the pause is over.
        first = emit_of(1) + 20 * MS + 10_000
        held = first + 12 * S, first + 41 * S
        self.refused(Made(latency=lambda k: 20 * MS if emit_of(k) < held[0] else max(
            20 * MS, held[1] + k * 50_000 - emit_of(k))), 'NO_PRESSURE')

    def test_a_trace_of_other_sockets_or_another_time_is_stale(self):
        def earlier(made):
            for s in made.pressure:
                s.update(begin=s['begin'] - 60 * S, end=s['end'] - 60 * S, table=[t - 60 * S for t in s['table']],
                         unread=[t - 60 * S for t in s['unread']])
        self.one(earlier, 'NO_PRESSURE')

        def port(made):                  # a new connection's rows in the old one's place
            for s in made.pressure[60:]:
                s['slow']['server'] = s['slow']['server'].replace(f'{LOCAL["slow"]:04X}', '9C50')
        self.one(port, 'FOREIGN', source='pressure')

        def inode(made):
            for s in made.pressure[60:]:
                s['slow']['client_link'] = 'socket:[777]'
        self.one(inode, 'FOREIGN', source='pressure')

        def reused(made):                # the host's end was replaced, consistently with its own descriptor
            for s in made.pressure[60:]:
                s['slow'].update(server=s['slow']['server'].replace(' 602 ', ' 777 '), server_link='socket:[777]')
        self.one(reused, 'FOREIGN', source='pressure')

        def row(made):                   # another socket's row between the same ports, the descriptors as they were
            for s in made.pressure[60:]:
                s['slow']['server'] = s['slow']['server'].replace(' 602 ', ' 777 ')
        self.one(row, 'FOREIGN', source='pressure', side='server')
        self.one(lambda made: made.pressure[80]['host'].update(start_time='21'), 'FOREIGN', source='pressure')
        self.one(lambda made: made.pressure[80].update(net=[NETNS, 'net:[1]']), 'FOREIGN', source='pressure')
        self.one(lambda made: made.pressure.pop(80), 'MISSING', source='pressure')

    # -- the closes ---------------------------------------------------------------------------------------------------------------
    def test_each_close_has_one_line_of_its_own(self):
        def twice(made):                 # the fast one's line claimed for the slow one too
            closes = made.result['closes']
            closes[2].update({k: closes[1][k] for k in ('baseline', 'line', 'line_mono_ns')})
        self.one(twice, 'CLOSE')

        def another(made):               # somebody else's stream ended between ours
            made.result['stream_ended'].insert(2, list(made.result['stream_ended'][1]))
        self.one(another, 'CLOSE')
        self.one(lambda made: made.result['stream_ended'].append(list(made.result['stream_ended'][2])), 'CLOSE')

        def crossed(made):               # the second close claims the third line of the log, the third one the second
            log, closes = made.result['stream_ended'], made.result['closes']
            log[1], log[2] = log[2], log[1]
            closes[1]['baseline'], closes[2]['baseline'] = 2, 1
        self.one(crossed, 'CLOSE')
        self.one(lambda made: made.result['closes'][1].update(line=None, line_mono_ns=None), 'CLOSE')
        self.one(lambda made: made.result['closes'].reverse(), 'CLOSE')

        def late(made):
            close = made.result['closes'][2]
            close['line_mono_ns'] = made.result['stream_ended'][2][1] = close['closed_mono_ns'] + 10 * S + 1
        self.one(late, 'CLOSE')

        def before(made):                # a line that was there before any close of ours is no error: it is under the baseline
            made.result['stream_ended'].insert(0, ['hoh host: sse.stream_ended max_pending_items=1 max_pending_bytes=9 '
                                                   'events_sent=1 oversized_events=0', START])
            for c in made.result['closes']:
                c['baseline'] += 1
        made = copy.deepcopy(WHOLE)
        before(made)
        self.assertEqual(clause(made)['status'], 'PASS')

    def test_the_gauges_are_held_to_the_limits(self):
        for values, code in ((dict(max_pending_items=501), 'max_pending_items'), (dict(max_pending_bytes=1_048_577), 'max_pending_bytes'),
                             (dict(oversized_events=1), 'oversized_events')):
            for stream in ('fast', 'slow', 'reference'):
                with self.subTest(stream, **values):
                    made = copy.deepcopy(WHOLE)
                    made.gauge(stream, **values)
                    got = clause(made)
                    self.assertEqual((got['status'], got['reason'], got['stream'], got['gauge']),
                                     ('FAIL', 'PENDING_BOUND', stream, code))
        made = copy.deepcopy(WHOLE)
        made.gauge('slow', max_pending_items=500, max_pending_bytes=1_048_576)
        self.assertEqual(clause(made)['status'], 'PASS')

    def test_a_gauge_that_cannot_be_is_no_observation(self):
        largest = max(len(wire(e)) for e in events())
        self.one(lambda made: made.gauge('slow', max_pending_items=0), 'GAUGE')
        self.one(lambda made: made.gauge('slow', max_pending_bytes=0), 'GAUGE')
        # The peak without the item in flight: less than the largest one this stream was sent.
        self.one(lambda made: made.gauge('slow', max_pending_bytes=largest - 1), 'GAUGE')
        self.one(lambda made: made.gauge('slow', events_sent=len(events()) - 1), 'GAUGE')
        self.one(lambda made: made.gauge('slow', events_sent=made.e - A + 1), 'GAUGE')

        def dropped(made):
            close = made.result['closes'][2]
            close['line'] = made.result['stream_ended'][2][0] = close['line'].replace(' oversized_events=0', '')
        self.one(dropped, 'GAUGE')


class SlowSteer(unittest.TestCase):
    """In the round the load's Task is made by one STEER: the replay has its two events once, the one decision that answers it, and
    nothing else that could have made the Task."""

    def judged(self, edit=None, whole=None):
        return clause(Made(whole=whole or steered(edit)), dict(SAID, steer=STEER))

    def test_the_steer_its_decision_and_its_task_are_the_loads(self):
        got = self.judged()
        self.assertEqual(got['status'], 'PASS', str(got)[:400])
        self.assertEqual(got['steer'], dict(accepted=A + 1, queued=A + 2, applied=A + 3, first_line=A + 5))
        # A load that no STEER made (the small row's) says nothing of one; one that should have been made by it does not pass.
        self.assertNotIn('steer', clause(WHOLE))
        got = clause(WHOLE, dict(SAID, steer=STEER))
        self.assertEqual((got['status'], got['reason'], got['code']), ('FAIL', 'OBSERVATION_INVALID', 'STEER'))

    def test_a_steer_or_decision_that_is_missing_twice_or_anothers_is_refused(self):
        def change(i, **what):
            def go(first):
                first[i]['payload'].update(what)
                return first
            return go
        other = event(0, 'input.accepted', dict(command_id='p4-P4STEER0004', input_id='p4-P4STEER0004/input', kind='STEER'))
        for name, edit, code in (
                ('no accepted', lambda e: e[1:], 'STEER'), ('no queued', lambda e: [e[0], *e[2:]], 'STEER'),
                ('accepted twice', lambda e: [copy.deepcopy(e[0]), *e], 'STEER'), ('another STEER too', lambda e: [other, *e], 'STEER'),
                ('queued twice', lambda e: [*e[:2], copy.deepcopy(e[1]), *e[2:]], 'STEER'),
                ('of another command', change(0, command_id='p4-P4STEER0002'), 'STEER'),
                ('to another role', change(1, target_role='researcher'), 'STEER'),
                ('queued before accepted', lambda e: [e[1], e[0], *e[2:]], 'STEER'),
                ('no decision', lambda e: [*e[:2], e[3]], 'DECISION'),
                ('a second decision', lambda e: [*e[:3], copy.deepcopy(e[2]), e[3]], 'DECISION'),
                ("another wake's", change(2, causation_id=f'{RUN}/trigger/{A + 1}'), 'DECISION'),
                ('no tasks', change(2, kind='transition_run'), 'DECISION'),
                ('another task', change(2, payload=dict(plan=dict(tasks=[dict(task_id='r1-append', role='researcher')]))), 'DECISION'),
                ('two tasks', change(2, payload=dict(plan=dict(tasks=[dict(task_id=t, role='researcher') for t in (TASK, 'r1-b')]))),
                 'DECISION'),
                ('before the STEER', lambda e: [e[2], *e[:2], e[3]], 'DECISION')):
            with self.subTest(name):
                got = self.judged(edit)
                self.assertEqual((got['status'], got.get('reason'), got.get('code')), ('FAIL', 'OBSERVATION_INVALID', code), str(got)[:300])

    def test_each_event_names_the_run_itself(self):
        # T10S3P5-R-161: the three streams alike have an event of another Run whose payload reads as this one's.
        def of_another_run(i, **run):
            def go(first):
                first[i].update(run or dict(run_id='r2'))
                return first
            return go
        for name, edit in (('accepted', of_another_run(0)), ('queued', of_another_run(1)), ('applied', of_another_run(2)),
                           ('no Run', of_another_run(2, run_id=None))):
            with self.subTest(name):
                got = self.judged(edit)
                self.assertEqual((got['status'], got.get('code'), got.get('source'), got.get('field')),
                                 ('FAIL', 'FOREIGN', 'steer', 'run_id'), str(got)[:300])
        # One of another Run beside the right one is a second one, not one to look past.
        for i, code in ((0, 'STEER'), (1, 'STEER'), (2, 'DECISION')):
            with self.subTest(beside=i):
                got = self.judged(lambda e, i=i: [*e[:i], dict(copy.deepcopy(e[i]), run_id='r2'), *e[i:]])
                self.assertEqual((got['status'], got.get('code')), ('FAIL', code), str(got)[:300])
        whole = steered()
        [settled] = [e for e in whole if e['kind'] == 'attempt.moved']
        settled['run_id'] = 'r2'
        got = self.judged(whole=whole)
        self.assertEqual((got['status'], got.get('code'), got.get('source'), got.get('field')), ('FAIL', 'FOREIGN', 'load', 'run_id'))

    def test_every_name_that_a_proof_carries_is_this_loads(self):
        # DC-S3A-P5B Amendment 4: not the cases that were found, but each name in each event that is used as a proof, another's or
        # gone, the three streams alike. An event that comes to carry one more name is held to it by this test too. Only the Run
        # that a payload repeats may be missing there: the event itself has it at its top.
        whole, tried = steered(), []
        proofs = {e['kind']: i for i, e in enumerate(whole) if e['kind'].partition('.')[0] in ('input', 'decision', 'attempt', 'public')}
        self.assertEqual({*proofs}, {'input.accepted', 'input.queued', 'decision.applied', 'attempt.tracking', 'attempt.moved',
                                     'public.message', 'public.tool_started', 'public.tool_completed'})
        files = Made(whole=whole).files()
        streams = {name: slow_judge._stream(files, name) for name in slow_judge.STREAMS}

        def judged(i, event):            # each stream as it was read, but for this one event in it: three times the same
            def read(_files, name):
                return streams[name]._replace(frames=[
                    f._replace(event=event) if f.seq == whole[i]['seq'] else f for f in streams[name].frames])
            with mock.patch.object(slow_judge, '_stream', read):
                return slow_judge.clause(files, dict(SAID, steer=STEER), DESIGN)
        self.assertEqual(judged(0, whole[0])['status'], 'PASS')
        for kind, i in proofs.items():
            for place in ('top', 'payload'):
                named = whole[i] if place == 'top' else whole[i]['payload']
                for field in ('run_id', 'attempt_id', 'task_id'):
                    # A name that is not there today, or is null, is one that no other may come to stand in (R-191).
                    for other in ('another', None, 'gone') if named.get(field) else ('another',):
                        if other == 'gone' and (place, field) == ('payload', 'run_id'):
                            continue
                        with self.subTest(kind, place=place, field=field, other=other):
                            tried.append((kind, place, field))
                            made = copy.deepcopy(whole[i])
                            held = made if place == 'top' else made['payload']
                            held[field] = other
                            if other == 'gone':
                                del held[field]
                            got = judged(i, made)
                            self.assertEqual((got['status'], got.get('reason')), ('FAIL', 'OBSERVATION_INVALID'), str(got)[:300])
        self.assertEqual(len({*tried}), 8 * 2 * 3)

    def test_the_tracking_that_the_release_was_given_on_is_the_replays(self):
        self.assertEqual(self.judged()['status'], 'PASS')
        for name, change in (('another event', dict(seq=A + 5)), ('another place', dict(cgroup='/sys/fs/cgroup/s/h/b'))):
            with self.subTest(name):
                made = Made(whole=steered())
                made.load['seen']['tracking'].update(change)
                got = clause(made, dict(SAID, steer=STEER))
                self.assertEqual((got['status'], got.get('code'), got.get('field')), ('FAIL', 'FOREIGN', 'tracking'), str(got)[:300])
        for name, edit in (('none', lambda e: e[:3]), ('two', lambda e: [*e, copy.deepcopy(e[3])]),
                           ('no cgroup', lambda e: [*e[:3], event(0, 'attempt.tracking', of_the_load(**dict(TRACKED, tracking='proc')))])):
            with self.subTest(name):
                got = self.judged(edit)
                self.assertEqual((got['status'], got.get('code')), ('FAIL', 'FOREIGN'), str(got)[:300])

    def test_the_loads_own_record_names_its_task(self):
        for other in ('r1-append', None):
            made = Made(whole=steered())
            made.load['record']['ident']['task_id'] = other
            got = clause(made, dict(SAID, steer=STEER))
            self.assertEqual((got['status'], got.get('code')), ('FAIL', 'FOREIGN'), str(got)[:300])

    def test_the_lines_are_of_the_task_that_the_decision_made(self):
        whole = steered()
        for e in whole:
            if e['payload'].get('native_item_id', '').endswith(f'{7000:012}'):
                e['payload']['task_id'] = 'r1-append'
        got = self.judged(whole=whole)
        self.assertEqual((got['status'], got.get('code'), got.get('source')), ('FAIL', 'FOREIGN', 'load'), str(got)[:300])


class SlowRecord(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='m4t10-slow-')
        self.addCleanup(self.tmp.cleanup)
        self.evidence = Path(self.tmp.name) / 'ev'

    def published(self, made):
        import slow_round
        return slow_round.publish(self.evidence, made.files(), SAID, DESIGN)

    def test_the_record_is_read_back_from_its_bound_bytes(self):
        said = self.published(WHOLE)
        self.assertEqual(said['status'], 'PASS', str(said)[:400])
        path = self.evidence / 'm4/t10-slow/record.json'
        record = json.loads(path.read_text())
        self.assertEqual((record['record']['gate'], record['record']['mode'], record['record']['clause']), (False, 'component', said))
        self.assertEqual({f['path'].rpartition('/')[2] for f in record['files']},
                         {n + '.gz' if n.endswith('.bin') else n for n in WHOLE.files()})
        self.assertEqual(slow_judge.read(self.evidence, SAID, DESIGN), said)

    def test_a_record_of_another_execution_run_or_host_is_not_the_callers(self):
        # T10S3P5-R-108: whole and bound, and not the one that is asked for.
        self.published(WHOLE)
        for other in (dict(execution='x2'), dict(run='r2'), dict(host=dict(HOST, pid=201))):
            with self.subTest(**other):
                got = slow_judge.read(self.evidence, dict(SAID, **other), DESIGN)
                self.assertEqual((got['status'], got.get('reason')), ('FAIL', 'OBSERVATION_INVALID'))

    def test_a_record_changed_after_it_was_bound_is_refused(self):
        self.published(WHOLE)
        at = self.evidence / 'm4/t10-slow'
        kept = {f: f.read_bytes() for f in at.iterdir()}
        record = json.loads((at / 'record.json').read_text())

        def refused(why):
            got = slow_judge.read(self.evidence, SAID, DESIGN)
            self.assertEqual((got['status'], got['reason']), ('FAIL', 'OBSERVATION_INVALID'), why)
            for f, raw in kept.items():
                f.write_bytes(raw)
        better = copy.deepcopy(record)
        better['record']['clause']['fast']['p95_ns'] = 1
        (at / 'record.json').write_text(json.dumps(better))
        refused('a rewritten summary')
        (at / 'slow.jsonl').write_bytes(kept[at / 'slow.jsonl'].replace(b'\n', b' \n', 1))
        refused('another file than bound')
        raw = gzip.decompress(kept[at / 'fast.bin.gz']) + b'0\r\n\r\n'
        again, packed = copy.deepcopy(record), gzip.compress(raw, 1)
        (at / 'fast.bin.gz').write_bytes(packed)
        for f in again['files']:
            if f['path'].endswith('/fast.bin.gz'):
                f['sha256'] = hashlib.sha256(packed).hexdigest()
        (at / 'record.json').write_text(json.dumps(again))
        refused('a packed file that holds more than was collected')
        self.assertEqual(slow_judge.read(self.evidence, SAID, DESIGN)['status'], 'PASS')


class FakePrivate:
    """The private manager's part of a pair: its launcher starts nothing. What the client would leave comes stage by stage, as
    the client leaves it: each of `stages` is (what it waits for: a file of the caller's or a word said here, its files)."""

    def __init__(self, root, stages, ended=True):
        self.root, self.exec_id, self.stages, self.ended, self.said = root, 'x1', stages, ended, []
        self.over = threading.Event()

    def launcher(self, name, argv, cwd, files, owner):
        self.argv = [str(a) for a in argv]
        self.client = threading.Thread(target=self.leave, args=(files,))
        owner.register('unit', name, stop=self.stop, ended=lambda: self.ended, stop_s=0)
        self.client.start()
        return dict(exit_file=str(files / 'driver.exit'))

    def leave(self, files):
        for awaited, left in self.stages:
            while awaited and not (files / awaited).exists() and awaited not in self.said:
                if self.over.wait(0.005):
                    return
            if awaited == LOADING:       # the load takes its time: what does not wait for its end is there first
                time.sleep(0.2)
                self.said.append('every line came')
            for file, raw in left.items():
                (files / f'{file}.part').write_bytes(raw)
                (files / f'{file}.part').rename(files / file)

    def stop(self):
        if not self.over.is_set():
            self.over.set()
            self.client.join()
            self.said.append('client stopped')

    def driver_readback(self, _launch, pid):
        self.said.append(f'client {pid} read back')
        return dict(driver=dict(pid=pid, start_time=CLIENT['start_time']))


LOADING = 'the load started'


class SlowRound(unittest.TestCase):
    """The entry around a client that is not there: the order of its steps, and a record on every path that began."""
    ORDER = ['client 300 read back', 'the clock', LOADING, 'every line came', 'the load settled', 'client stopped', 'returned']

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix='m4t10-slow-')
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)

    @staticmethod
    def client(status=b'0\n', loaded=True):
        """The whole life of a client; without its `loaded.json` it ends in the load."""
        own = {k: v for k, v in WHOLE.files().items() if k not in ('load.json', 'driver.json')}
        last = {**own, 'driver.exit': status}
        begun = [(None, {'ready.json': json.dumps(CLIENT).encode()}), ('release', {'streams.json': b'{}'})]
        return [*begun, (LOADING, {'loaded.json': b'{}'}), ('settled', last)] if loaded else [*begun, (LOADING, last)]

    def measured(self, stages, start=None, finish=None, ended=True, **more):
        import owned, slow_round
        from deadline import Deadline
        self.p = p = FakePrivate(self.root, stages, ended)

        def over():
            p.said.append('the load settled')
            return {k: WHOLE.load[k] for k in ('asked', 'seen', 'record', 'ledger')}

        def begun():
            p.said.append(LOADING)
            return ATTEMPT, finish or over

        def clock():                     # the synthetic records' own, whatever this machine's says (T10S3P5-R-110)
            p.said.append('the clock')
            return WHOLE.load['asked_mono_ns']
        with owned.Owned('test-slow') as ledger, \
                mock.patch.object(slow_round, 'time', types.SimpleNamespace(monotonic_ns=clock)):
            try:
                return slow_round.measure(p, ledger, self.root / 'ev', Deadline.after(20), run=RUN, start=start or begun,
                                          host=dict(project=self.root, pid=200, start_time=20, exe='/b/m4_measure'), **more)
            finally:
                p.said.append('returned')

    def record(self):
        return json.loads((self.root / 'ev/m4/t10-slow/record.json').read_text())['record']

    def bound(self, name):
        return json.loads((self.root / 'ev/m4/t10-slow' / name).read_text())

    def test_the_load_starts_after_the_streams_and_is_bound_with_them(self):
        got = self.measured(self.client())
        self.assertEqual(self.p.said, self.ORDER)
        self.assertEqual(self.record()['clause'], got)
        self.assertEqual((got['code'], got['field']), ('FOREIGN', 'asked'), "the synthetic load's 64 bytes are not the design's")
        load = self.bound('load.json')
        self.assertEqual(load['asked_mono_ns'], WHOLE.load['asked_mono_ns'], 'the moment just before the load was asked for')
        self.assertEqual((load['attempt'], load['run'], load['ledger']), (ATTEMPT, RUN, WHOLE.load['ledger']))
        self.assertEqual(self.p.argv[self.p.argv.index('--count') + 1], '10000')
        self.assertEqual(self.bound('driver.json'), dict(
            exit=0, client=CLIENT, resources=[dict(kind='unit', identity='t10-slow', ended=True)]))
        self.assertEqual(slow_judge.read(self.root / 'ev', SAID), got)

    def test_the_callers_look_is_taken_in_every_wait_and_its_steer_is_in_the_record(self):
        looks = []
        self.assertNotEqual(self.measured(self.client(), look=lambda: looks.append(len(self.p.said)), steer=STEER)['status'], 'PASS')
        self.assertEqual(self.record()['said'], dict(SAID, steer=STEER))
        self.assertEqual({0, 1, 3, 5} - {*looks}, set(), looks)      # for ready.json, streams.json, loaded.json, driver.exit

        class Signal(Exception):
            pass

        def look():
            if LOADING in self.p.said:
                raise Signal
        for of_the_first in ('t10-slow', 'ev'):
            (self.root / of_the_first).rename(self.root / f'{of_the_first}-1')
        with self.assertRaises(Signal):
            self.measured(self.client(), look=look)
        self.assertEqual(self.p.said[-2:], ['client stopped', 'returned'])
        self.assertEqual((self.record()['clause']['status'], self.record()['clause']['cause']), ('NOT_RUN', 'Signal'))

    def test_the_clients_exit_status_and_what_is_left_of_it_are_bound(self):
        for i, (kw, ended, code) in enumerate(((dict(status=b'137\n'), True, 'CLIENT'), ({}, False, 'NOT_ENDED'))):
            with self.subTest(code):
                self.root = Path(self.tmp.name) / str(i)
                self.root.mkdir()
                got = self.measured(self.client(**kw), ended=ended)
                self.assertEqual((got['status'], got['reason'], got['code']), ('FAIL', 'OBSERVATION_INVALID', code))
                self.assertEqual(self.record()['clause'], got)

    def test_the_client_that_was_let_go_is_the_one_that_was_read_back(self):
        # T10S3P5-R-175: its number alone may be another process's by now.
        import private
        stages = self.client()
        stages[0] = (None, {'ready.json': json.dumps(dict(CLIENT, start_time='31')).encode()})
        with self.assertRaises(private.SetupError) as refused:
            self.measured(stages)
        self.assertEqual(refused.exception.reason, 'DRIVER_IDENTITY_UNREAD')
        self.assertFalse((self.root / slow_judge.ROUND / 'release').exists())
        for change in (dict(pid=301), dict(start_time='31')):
            with self.subTest(change):
                made = Made()
                made.driver['client'].update(change)
                got = clause(made)
                self.assertEqual((got['status'], got.get('code'), got.get('field')), ('FAIL', 'FOREIGN', 'client'))

    def test_a_client_that_ends_early_starts_no_load(self):
        import setup
        stages = [(None, {'ready.json': json.dumps(CLIENT).encode()}),
                  ('release', {'result.json': b'{"error": "slow: refused"}', 'driver.exit': b'1\n'})]
        with self.assertRaisesRegex(setup.StepFailed, 'slow: refused'):
            self.measured(stages)
        self.assertEqual(self.p.said, ['client 300 read back', 'client stopped', 'returned'])
        self.assertEqual(self.record()['clause'], dict(status='NOT_RUN', reason='SLOW_ROUND', cause='StepFailed', step='streams.json'))
        self.assertEqual(slow_judge.read(self.root / 'ev', SAID)['status'], 'FAIL', 'a pair that was not seen is never read as one')

    def test_the_load_is_not_ended_before_every_line_came(self):
        # T10S3P5-R-111: the client ends in the load, or says nothing in time.
        import setup, slow_round
        for i, stages in enumerate((self.client(loaded=False), self.client()[:2])):
            with self.subTest(i):
                self.root = Path(self.tmp.name) / str(i)
                self.root.mkdir()
                with self.assertRaises(setup.StepFailed), mock.patch.object(slow_round, 'LOADED_S', 0.5):
                    self.measured(stages)
                self.assertNotIn('the load settled', self.p.said)
                self.assertEqual(self.record()['clause']['step'], 'loaded.json')

    def test_what_the_load_raises_is_raised_again_after_the_client_ended(self):
        def interrupted():
            raise KeyboardInterrupt
        for i, kw in enumerate((dict(start=interrupted), dict(finish=interrupted))):
            with self.subTest(i):
                self.root = Path(self.tmp.name) / str(i)
                self.root.mkdir()
                with self.assertRaises(KeyboardInterrupt):
                    self.measured(self.client(), **kw)
                self.assertEqual(self.p.said[-2:], ['client stopped', 'returned'])
                self.assertEqual(self.record()['clause']['cause'], 'KeyboardInterrupt')


if __name__ == '__main__':
    unittest.main()

"""M4-T10 S3-A P1 (DC-S3A R1, R2): AC-015-05's event clause, tui_event.py: from an event's emit to the first complete frame whose
status field names its seq or a later one, under R1's order rules and with the load's own processes held to /proc's word.

The facts are synthetic, in the shape of tui_path.event_rows: a load of 1300 events a size, 25 ms apart, each forwarded within
3 ms and shown `latency` after its emit. `marked` gives the logs of a t10 run the same marks, for the converter and for the
reader of the perturbation A/B. Nothing here is measurement evidence, and no test name carries a TEST id."""
import copy, hashlib, itertools, json, sys, tempfile, unittest
from pathlib import Path
from unittest import mock
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
import judge, tui_event, tui_path, tui_round  # noqa: E402
from test_m4measure_t10 import FIRST_AT, INPUTS, SIZES, every_25_ms, paced_run  # noqa: E402
from test_m4measure_tui import BOOT_ID, MS, PROXY_ID, S, TIME_NS, derived  # noqa: E402

RUN, ATTEMPT, HEAD = 'r1', 'a1', 100
COUNT, PERIOD = 1300, 25 * MS
STARTS = {'80x24': 10 * S, '180x40': 60 * S}
LIMIT = 500 * MS
CLOCK = dict(boot_id=BOOT_ID, time_ns=TIME_NS)
TIMER, RENDERER, PROXY = (dict(pid=p, start_time=s) for p, s in ((300, 40), (500, 77), PROXY_ID))


def native(n, k):
    return f'00000000-{n:04}-4000-8000-{k:012}'


DESIGN = dict(events=COUNT, rate=40)
ASKED_RUN = dict(kind='run', run=RUN, after=None, delivered=False)
ASKED_STREAM = dict(kind='events', run=RUN, after=HEAD, delivered=True)
SPACE = dict(execution='x1', host=dict(pid=200, start_time=20), run=RUN, attempt=ATTEMPT)


def stream_of(rows, head=HEAD, space=SPACE):
    """The independent read's header and its frames: `rows` in the order they came, a load line's text as the agent wrote it, each
    read 2 ms after its emit; any other line with the one before it."""
    header = dict(peer=['127.0.0.1', 7000], local_port=40000, path=f'/v1/events?after={head}', run='fixture', host=space['host'],
                  execution=space['execution'], mono_ns=S)
    reads = itertools.accumulate((r['marker'][1] + 2 * MS if r['marker'] else 0 for r in rows), max, initial=S)
    next(reads)                                  # the header's own
    return dict(stream=header, rows=[
        dict(n=n, key=None, read_mono_ns=next(reads), id=str(r['seq']), sha256=f'{r["seq"]:064x}', **{'bytes': 400 + r['seq'] % 7, **r},
             text=tui_event.line_of(*r['marker'])[1] if r['marker'] else None) for n, r in enumerate(rows, 1)])


def load_of(n, size, ledger, rate=40, clock=CLOCK):
    """The `n`th run of the load as the round's witness has it."""
    who = dict(pid=900 + 10 * n, start_time=90 + n)
    return dict(burst=n, asked=dict(size=size, events=len(ledger), rate=rate), ledger=ledger,
                record=dict(process=dict(who, start_time=str(who['start_time'])), clock=dict(clock), descendant=None,
                            started_mono_ns=ledger[0][2] - 2 * MS, ident=dict(burst=n, run_id=RUN, attempt_id=ATTEMPT)),
                seen=dict(process=who, clock=dict(clock), mono_ns=ledger[0][2] - MS, under_attempt=True, measured_program=True))


def round_of(latency=lambda _size, _k: 100 * MS, count=COUNT):
    """(facts, witness) of a whole run: `latency(size, k)` is from an event's emit to its frame's own stamp; the frame's
    chunk was read 1 ms before."""
    events, frames, loads, seq = [], [dict(size=SIZES[0], mono_ns=9 * S, read_mono_ns=9 * S - MS, event_seq=HEAD)], [], HEAD
    for n, size in enumerate(SIZES, 1):
        ledger = []
        for k in range(1, count + 1):
            deadline = STARTS[size] + (k - 1) * PERIOD
            emit, seq = deadline + 5000, seq + 1
            ledger.append([k, deadline, emit, emit + 10_000])
            events.append(dict(seq=seq, run=RUN, attempt=ATTEMPT, event=tui_event.line_of(k, emit)[0], native=native(n, k),
                               marker=(k, emit), since_mono_ns=emit + MS, by_mono_ns=emit + 3 * MS, bytes=400 + seq % 7,
                               sha256=f'{seq:064x}'))
            shown = emit + latency(size, k)
            frames.append(dict(size=size, mono_ns=shown, read_mono_ns=shown - MS, event_seq=seq))
        loads.append(load_of(n, size, ledger))
    facts = dict(head=HEAD, events=events, frames=frames, timer=TIMER, renderer=RENDERER, proxy=PROXY, clock=dict(CLOCK),
                 invalid=[], asked=[dict(ASKED_RUN), dict(ASKED_STREAM), dict(ASKED_RUN)])
    rows = [{**{k: e[k] for k in tui_event.ROW}, 'marker': list(e['marker'])} for e in events]
    return facts, dict(SPACE, through=seq, loads=loads, **stream_of(rows))


def files_of(witness):
    """The raw side files this witness was read from, and what their record says beside them."""
    lines = lambda rows: b''.join(json.dumps(r).encode() + b'\n' for r in rows)  # noqa: E731
    loads = witness['loads']
    return {tui_event.STREAM: lines([witness['stream'], *witness['rows']]), tui_event.LOADS: lines(x['record'] for x in loads),
            tui_event.PROCS: lines({k: x[k] for k in ('burst', 'asked', 'seen')} for x in loads),
            **{f't10-load-{x["burst"]}.json': json.dumps(x['ledger']).encode() for x in loads}}, {
        k: witness[k] for k in ('execution', 'host', 'run', 'attempt', 'through')}


def marked(proxy, driver):
    """The logs of a paced_run made whole for this clause, in place: each event is a line of its size's load, forwarded 3 ms
    after its emit, and each frame (a sight of it too) names the last event forwarded before its bytes were read. Their witness;
    `MARKED` is the design of such a load."""
    events, ledgers, forwarded = [line for line in proxy if line['kind'] == 'event'], {}, []
    for line in events:
        body = proxy[line['seq'] - 1]
        n = 1 if body['mono_ns'] < FIRST_AT[SIZES[1]] - 300 * MS else 2
        emit, ledger = body['mono_ns'] - 3 * MS, ledgers.setdefault(n, [])
        k = len(ledger) + 1
        # A schedule of one nanosecond: the loads of these runs have the times the pace clause needs, not a rate.
        ledger.append([k, (ledger[0][1] if ledger else emit) + k - 1, emit, emit + 10_000])
        line.update(run=RUN, attempt=ATTEMPT, event=tui_event.line_of(k, emit)[0], native=native(n, k), marker=[k, emit],
                    data_sha256=f'{line["event_seq"]:064x}')
        forwarded.append((body['mono_ns'], line['event_seq']))
    read, at, last, named = 0, 0, 5, {}                  # head_read's watermark until the first event
    for line in driver:
        if line['kind'] == 'out':
            read = line['read_ns']
        elif line['kind'] == 'frame':
            while at < len(forwarded) and forwarded[at][0] <= read:
                last, at = forwarded[at][1], at + 1
            line['event_seq'] = named[line['seq']] = last
        elif line['kind'] == 'sight':
            line['event_seq'] = named[line['of']]
    return dict(SPACE, through=events[-1]['event_seq'],
                loads=[load_of(n, SIZES[n - 1], ledgers[n], rate=10**9) for n in sorted(ledgers)],
                **stream_of([dict({k: line['event_seq'] if k == 'seq' else line[k] for k in tui_event.ROW}, bytes=line['data_bytes'])
                             for line in events], head=5))


MARKED = dict(events=120, rate=10**9)


def head_read(p, _d):
    """The attach's getRun: the watermark its events come after."""
    c = p.conn(1250 * MS)
    p.response(p.request(c, '/v1/runs/r1'), 1260 * MS, body=40, watermark=5)
    p.close(c, 1270 * MS)


def drawn_on(load):
    """paced_run's `after`: a frame 6 ms after each event of `load` that comes after the last input."""
    def after(d, size):
        for t in sorted(t for t in load[size] if t > d.t):
            d.chunk(t + 6 * MS)
            d.frame(d.phase_line, '>')
    return after


def said(got):
    return got['status'], got.get('reason'), got.get('code')


class Case(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.whole = round_of()

    def setUp(self):
        self.facts, self.witness = copy.deepcopy(self.whole)

    def clause(self):
        return tui_event.clause(self.facts, self.witness, DESIGN)


class S3AEventClause(Case):
    """R1: start, end, the limit, every event of each size."""

    def test_s3a_an_event_is_timed_from_its_emit_to_its_first_frame(self):
        # At each size: 500 ms to the nanosecond passes, one more does not. The proxy had the event 1 to 3 ms after its emit and
        # the frame's bytes were read 1 ms before its stamp: a start or an end taken there would pass the second one too.
        for size in SIZES:
            for over in (0, 1):
                with self.subTest(size=size, over=over):
                    got = tui_event.clause(*round_of(lambda s, _k: LIMIT + (over if s == size else 0)), DESIGN)
                    self.assertEqual((got['status'], got.get('reason')), ('FAIL', 'LATENCY') if over else ('PASS', None))
                    self.assertEqual(got['latency'], 'emit_to_visible_upper_bound')
                    self.assertEqual(got['measured'][size], dict(sent=COUNT, late_at_source_ns=5000, frames=COUNT,
                                                                 read_p95_ns=LIMIT + over - MS))
                    self.assertEqual({s: tui_event.p95s(*round_of(lambda s, _k: LIMIT + over), DESIGN)[s] for s in SIZES},
                                     {s: dict(count=COUNT, p95_ns=LIMIT + over) for s in SIZES})

    def test_s3a_one_tail_of_a_nanosecond_moves_the_p95(self):
        # The 1235th of 1300: 65 events may be late, not 66.
        for size in SIZES:
            for slow in (65, 66):
                with self.subTest(size=size, slow=slow):
                    got = tui_event.clause(*round_of(lambda s, k: LIMIT + (1 if s == size and k <= slow else 0)), DESIGN)
                    self.assertEqual(got['status'], 'PASS' if slow == 65 else 'FAIL', got)

    def test_s3a_a_frame_ends_every_event_it_has_applied_and_none_before_its_emit(self):
        # One frame at the 40th event of each size ends the first 40; a frame between two that names none changes nothing.
        first = {size: n * COUNT + 1 for n, size in enumerate(SIZES)}
        for size in SIZES:
            del self.facts['frames'][first[size] - 39 * SIZES.index(size):first[size] - 39 * SIZES.index(size) + 39]
        self.facts['frames'][3:3] = [dict(self.facts['frames'][2], event_seq=None)]
        got = self.clause()
        self.assertEqual((got['status'], [got['measured'][s]['frames'] for s in SIZES]), ('PASS', [COUNT - 39] * 2), got)
        self.assertEqual(tui_event.p95s(self.facts, self.witness, DESIGN)['80x24']['p95_ns'], 100 * MS)
        # 39 waited longer than 100 ms, the first 39 * 25 ms more.
        samples = [s['latency_ns'] for s in tui_event._measured(self.facts, self.witness, DESIGN)['samples'][:40]]
        self.assertEqual(samples, [100 * MS + (39 - i) * PERIOD for i in range(40)])

    def test_s3a_every_event_of_a_size_is_a_sample_or_the_run_is_lost(self):
        # No frame ever shows the last one: it is not dropped from the size's number.
        self.facts['frames'].pop()
        self.assertEqual(self.clause().get('reason'), 'SAMPLE_LOST')
        self.assertEqual(tui_event.p95s(self.facts, self.witness, DESIGN).get('broken', {}).get('reason'), 'SAMPLE_LOST')

    def test_s3a_an_event_shown_first_at_the_other_size_is_lost_not_counted(self):
        self.facts['frames'][COUNT]['size'] = SIZES[1]
        got = self.clause()
        self.assertEqual((got['status'], got.get('reason'), got.get('size')), ('FAIL', 'SAMPLE_LOST', SIZES[0]), got)

    def test_s3a_a_size_needs_its_thousand_events(self):
        for count, status in ((1000, 'PASS'), (999, 'FAIL')):
            design = dict(DESIGN, events=count)
            self.assertEqual(tui_event.clause(*round_of(count=count), design)['status'], status)
            self.assertEqual(tui_event.p95s(*round_of(count=count), design)[SIZES[0]]['count'], count)


class S3AEventOrder(Case):
    """R1: the client's stream and the status field are in order, else there is no number."""

    def refused(self, want, change):
        with self.subTest(want=want):
            self.setUp()
            change()
            got = self.clause()
            self.assertEqual(said(got), ('FAIL', *want), got)
            self.assertEqual(tui_event.p95s(self.facts, self.witness, DESIGN)['broken'], got)

    def test_s3a_a_seq_the_client_never_had_is_a_lost_sample(self):
        self.refused(('SAMPLE_LOST', 'MISSING'), lambda: self.facts['events'].pop(700))
        # Missing in both: the load's ledger still has it.

        def both():
            seq = self.facts['events'].pop(700)['seq']
            self.witness['rows'] = [dict(r, n=n) for n, r in enumerate((r for r in self.witness['rows'] if r['seq'] != seq), 1)]
            for f in self.facts['frames']:
                if f['event_seq'] == seq:
                    f['event_seq'] = None
        self.setUp()
        both()
        self.assertEqual(self.clause().get('reason'), 'SAMPLE_LOST')

    def test_s3a_a_stream_out_of_order_is_no_observation(self):
        events = lambda: self.facts['events']  # noqa: E731

        def swapped():
            events()[7], events()[8] = events()[8], events()[7]
        self.refused(('OBSERVATION_INVALID', 'REORDERED'), swapped)
        self.refused(('OBSERVATION_INVALID', 'DUPLICATE'), lambda: events().insert(8, dict(events()[7])))
        self.refused(('OBSERVATION_INVALID', 'REORDERED'), lambda: self.witness['rows'].reverse())
        self.refused(('OBSERVATION_INVALID', 'FOREIGN'), lambda: self.witness['rows'].pop(9))
        self.refused(('OBSERVATION_INVALID', 'TRUNCATED'), lambda: self.witness.update(through=events()[-1]['seq'] - 1))
        # R-108: no watermark says how far either side should have come.
        for through in (None, True):
            self.refused(('OBSERVATION_INVALID', 'TRUNCATED'), lambda t=through: self.witness.update(through=t))
        self.refused(('OBSERVATION_INVALID', 'TRUNCATED'), lambda: self.facts.update(head=None))

    def test_s3a_an_event_that_differs_from_the_independent_read_is_no_observation(self):
        for field, value in (('attempt', 'a2'), ('event', 'public.tool_started'), ('native', native(1, 9)), ('marker', None),
                             ('marker', [8, 9]), ('run', 'r2')):
            self.refused(('OBSERVATION_INVALID', 'CONTENT_MISMATCH'), lambda f=field, v=value: self.facts['events'][7].update({f: v}))

    def test_s3a_events_of_others_and_outside_the_clients_window_change_nothing(self):
        rows = self.witness['rows']
        rows.insert(0, dict(rows[0], seq=HEAD - 1, marker=None))
        self.witness['stream']['path'] = f'/v1/events?after={HEAD - 2}'
        last = rows[-1]['seq']
        rows += [dict(rows[-1], seq=last + 1, native=None, marker=None, event='attempt.moved'), dict(rows[-1], seq=last + 2, run='r2')]
        self.witness['through'] = last + 2
        for n, r in enumerate(rows, 1):
            r.update(n=n, id=str(r['seq']))
        self.assertEqual(self.clause()['status'], 'PASS')

    def test_s3a_a_status_that_falls_is_no_observation(self):
        self.refused(('OBSERVATION_INVALID', 'STATUS_FELL'), lambda: self.facts['frames'][9].update(event_seq=HEAD + 7))
        # As the TUI draws it before its first answer: 0, then the head. Not 0 again.
        self.refused(('OBSERVATION_INVALID', 'STATUS_FELL'), lambda: self.facts['frames'][9].update(event_seq=0))
        self.setUp()
        self.facts['frames'].insert(0, dict(self.facts['frames'][0], event_seq=0))
        self.assertEqual(self.clause()['status'], 'PASS')
        # The same seq again is no fall, and a frame whose field is not whole says nothing.
        self.setUp()
        self.facts['frames'][9:9] = [dict(self.facts['frames'][8]), dict(self.facts['frames'][8], event_seq=None)]
        self.assertEqual(self.clause()['status'], 'PASS')

    def test_s3a_a_frame_never_names_an_event_that_was_not_forwarded(self):
        last = self.facts['events'][-1]['seq']
        self.refused(('OBSERVATION_INVALID', 'NOT_FORWARDED'), lambda: self.facts['frames'][-1].update(event_seq=last + 1))
        # R-109: the head is the project's; the Run's own last event may lie below it, and the client names that one first.
        self.setUp()
        self.facts['frames'][0].update(event_seq=HEAD - 1)
        self.assertEqual(self.clause()['status'], 'PASS')

        def early():                          # its bytes were read before the write that forwarded the event can have begun
            frame, event = self.facts['frames'][9], self.facts['events'][8]
            frame.update(read_mono_ns=event['since_mono_ns'] - 1)
        self.refused(('OBSERVATION_INVALID', 'NOT_FORWARDED'), early)

        def just():
            early()
            self.facts['frames'][9]['read_mono_ns'] += 1
        self.setUp()
        just()
        self.assertEqual(self.clause()['status'], 'PASS')

    def test_s3a_a_run_that_is_no_observation_or_has_no_witness_has_no_number(self):
        self.refused(('OBSERVATION_INVALID', 'RUN'), lambda: self.facts.update(invalid=['x']))
        self.refused(('OBSERVATION_INVALID', 'NO_WITNESS'), lambda: setattr(self, 'witness', None))
        self.refused(('OBSERVATION_INVALID', 'MALFORMED'), lambda: self.facts['frames'][3].pop('read_mono_ns'))


class S3AEventAgents(Case):
    """R2: each run of the load is its own process with its own clock, by its record, /proc and the stream."""
    refused = S3AEventOrder.refused

    def load(self, n=0):
        return self.witness['loads'][n]

    def test_s3a_a_marker_of_the_other_size_is_refused(self):
        def taken(field):                     # the client's event and the reference's: a consistent stream
            mine, other = self.facts['events'][COUNT + 7], self.facts['events'][7]
            mine[field] = other[field]
            self.witness['rows'][COUNT + 7][field] = list(other[field]) if field == 'marker' else other[field]
        self.refused(('OBSERVATION_INVALID', 'CONTENT_MISMATCH'), lambda: taken('marker'))
        self.refused(('OBSERVATION_INVALID', 'CONTENT_MISMATCH'), lambda: taken('native'))

        def loads():                          # each size with the other's load
            a, b = (load['asked'] for load in self.witness['loads'])
            a['size'], b['size'] = b['size'], a['size']
        self.refused(('OBSERVATION_INVALID', 'FOREIGN'), loads)

        def nobody():
            for item in (self.facts['events'][7], self.witness['rows'][7]):
                item['native'] = native(3, 8)
        self.refused(('OBSERVATION_INVALID', 'FOREIGN'), nobody)

    def test_s3a_the_agent_is_no_other_process_of_the_round(self):
        def be(who, n=0):
            self.load(n)['seen']['process'] = dict(who)
            self.load(n)['record']['process'] = dict(who, start_time=str(who['start_time']))
        for who in (RENDERER, TIMER, PROXY):
            self.refused(('ROLE_IDENTITY', 'AGENT_ROLE'), lambda w=who: be(w))
        self.refused(('ROLE_IDENTITY', 'AGENT_ROLE'), lambda: be(self.load(0)['seen']['process'], 1))

    def test_s3a_the_agents_own_record_is_what_proc_said_before_its_first_line(self):
        for change in (dict(process=dict(pid=910, start_time=92)), dict(process=dict(pid=911, start_time=91)),
                       dict(under_attempt=False), dict(measured_program=False), dict(under_attempt=1)):
            self.refused(('OBSERVATION_INVALID', 'AGENT_IDENTITY'), lambda c=change: self.load()['seen'].update(c))
        self.refused(('OBSERVATION_INVALID', 'CLOCK_ORDER'),
                     lambda: self.load()['seen'].update(mono_ns=self.load()['ledger'][0][2] + 1))
        for field, value in (('attempt_id', 'a2'), ('run_id', 'r2'), ('burst', 2)):
            self.refused(('OBSERVATION_INVALID', 'FOREIGN'), lambda f=field, v=value: self.load()['record']['ident'].update({f: v}))
        self.refused(('OBSERVATION_INVALID', 'MALFORMED'), lambda: self.load().update(record=None))

    def test_s3a_each_agent_reads_the_rounds_clock_by_its_own_record(self):
        for place in ('record', 'seen'):
            for clock in (dict(CLOCK, boot_id='other'), dict(CLOCK, time_ns='time:[1]'), None):
                self.refused(('CLOCK_IDENTITY', 'AGENT_CLOCK'), lambda p=place, c=clock: self.load(1)[p].update(clock=c))

    def test_s3a_the_ledger_is_whole_on_its_schedule_and_the_streams_own(self):
        row = lambda: self.load()['ledger'][7]  # noqa: E731
        self.refused(('SAMPLE_LOST', 'MISSING'), lambda: self.load()['ledger'].pop(7))
        self.refused(('SAMPLE_LOST', 'MISSING'), lambda: self.load().update(ledger=[]))
        for i, by in ((1, 1), (2, -5001), (3, -10_001), (2, -PERIOD)):
            self.refused(('OBSERVATION_INVALID', 'CLOCK_ORDER'), lambda i=i, by=by: row().__setitem__(i, row()[i] + by))
        self.refused(('OBSERVATION_INVALID', 'CONTENT_MISMATCH'), lambda: row().__setitem__(2, row()[2] + 1))

        def before():                         # the proxy had it before it was written
            self.facts['events'][7]['by_mono_ns'] = row()[2] - 1
        self.refused(('OBSERVATION_INVALID', 'CLOCK_ORDER'), before)

    def test_s3a_a_load_is_missing_or_one_too_many(self):
        # R-108: what never came is a lost sample; one too many is no observation.
        self.refused(('SAMPLE_LOST', 'MISSING'), lambda: self.witness['loads'].pop())
        self.refused(('SAMPLE_LOST', 'MISSING'), lambda: self.facts.update(events=[]))
        self.refused(('OBSERVATION_INVALID', 'FOREIGN'), lambda: self.witness['loads'].append(copy.deepcopy(self.load())))


class S3AEventFix1(Case):
    """Codex's counterexamples of round 1 (T10S3P1-R-100 to R-109): each passed, or ended in a traceback."""
    refused = S3AEventOrder.refused

    def test_s3a_f1_a_frame_read_before_the_emit_is_no_observation(self):
        # R-100: the bytes of the first frame at S >= seq came before the event was made. Parsed after the emit it gave 1 us; both
        # before it, a later frame was taken for the event's.
        def before(read, shown):
            for e, f in zip(self.facts['events'], self.facts['frames'][1:]):
                emit = e['marker'][1]
                e['since_mono_ns'] = emit - 22 * MS          # the write began before it: NOT_FORWARDED does not see it
                f.update(read_mono_ns=emit + read, mono_ns=emit + shown)
        for read, shown in ((-1, 1000), (0, 1000), (-2, -1)):
            self.refused(('OBSERVATION_INVALID', 'CLOCK_ORDER'), lambda r=read, s=shown: before(r, s))
        self.setUp()
        before(1, 1000)
        self.assertEqual(self.clause()['status'], 'PASS')

    def test_s3a_f1_the_first_frame_ends_the_event_whatever_its_stamp(self):
        def early():                          # the frame of the first event alone
            emit = self.facts['events'][0]['marker'][1]
            self.facts['events'][0]['since_mono_ns'] = emit - 9
            self.facts['frames'][1].update(read_mono_ns=emit - 8, mono_ns=emit - 7)
        self.refused(('OBSERVATION_INVALID', 'CLOCK_ORDER'), early)

    def test_s3a_f1_the_count_is_the_designs_not_the_witness_own(self):
        # R-101: a load of 1299, whole by its own ask, ledger and stream.
        self.facts, self.witness = round_of(count=COUNT - 1)
        got = self.clause()
        self.assertEqual(said(got), ('FAIL', 'OBSERVATION_INVALID', 'FOREIGN'), got)
        self.assertEqual((got['source'], got['burst'], got['field']), ('load', 1, 'asked'))

    def test_s3a_f1_the_rate_is_the_designs(self):
        for load in self.witness['loads']:
            load['asked'].update(rate=50)      # and its ledger on that schedule, each line late on it
            for row in load['ledger']:
                row[1] = load['ledger'][0][1] + (row[0] - 1) * 20 * MS
        self.refused_as_it_is('FOREIGN')

    def refused_as_it_is(self, code):
        got = self.clause()
        self.assertEqual(said(got), ('FAIL', 'OBSERVATION_INVALID', code), got)

    def test_s3a_f1_the_client_that_lost_the_loads_end_lost_samples(self):
        def cut():                            # the witness still has the two lines the client never had
            del self.facts['events'][-2:], self.facts['frames'][-2:]
        self.refused(('SAMPLE_LOST', 'MISSING'), cut)

        def shorter():                        # and the ask and the ledger were cut to hide it
            cut()
            self.load(1)['asked']['events'] -= 2
            del self.load(1)['ledger'][-2:]
        self.setUp()
        shorter()
        self.assertEqual(self.clause()['status'], 'FAIL')

        def more():                           # a 1301st line after the client's last event
            last, k = self.witness['rows'][-1], COUNT + 1
            self.witness['rows'].append(dict(last, seq=last['seq'] + 1, native=native(2, k),
                                             marker=[k, last['marker'][1] + PERIOD]))
            self.witness['through'] += 1
        self.setUp()
        more()
        self.assertEqual(self.clause()['status'], 'FAIL')

    def load(self, n=0):
        return self.witness['loads'][n]

    def test_s3a_f1_the_same_seq_with_other_bytes_is_no_observation(self):
        # R-103: what no field of the row names (the project, the block, its part) differs in the data line.
        for field, value in (('sha256', 'f' * 64), ('bytes', 9)):
            self.refused(('OBSERVATION_INVALID', 'CONTENT_MISMATCH'),
                         lambda f=field, v=value: self.facts['events'][7].update({f: v}))
            self.refused(('OBSERVATION_INVALID', 'CONTENT_MISMATCH'),
                         lambda f=field, v=value: self.witness['rows'][7].update({f: v}))

    def test_s3a_f1_a_loads_text_is_the_agents_own(self):
        # R-103: a line whose filler is gone has the marker and is not the line the load wrote.
        for at in (6, 7, 8):                  # one of each kind: a tool's call, its result, a message
            marker = self.witness['rows'][at]['marker']
            for text in ('m4s:{}:{} '.format(*marker), None, 'm4s:{}:{} m4 load filler'.format(*marker)):
                self.refused(('OBSERVATION_INVALID', 'CONTENT_MISMATCH'),
                             lambda a=at, t=text: self.witness['rows'][a].update(text=t))

        def kind():                           # line 7 is a tool's call by its k, on both sides something else
            for item in (self.facts['events'][6], self.witness['rows'][6]):
                item['event'] = 'public.message'
        self.refused(('OBSERVATION_INVALID', 'CONTENT_MISMATCH'), kind)

    def test_s3a_f1_what_is_no_integer_of_its_range_is_refused_with_its_place(self):
        # R-105. By field: the ledger's four, then who, when and what was asked.
        cell = lambda i, v: lambda: self.load()['ledger'][0].__setitem__(i, v)  # noqa: E731
        both = lambda **kw: lambda: [self.load()[k]['process'].update(kw) for k in ('record', 'seen')]  # noqa: E731
        for change in (cell(0, True), cell(3, float('inf')), cell(3, float('nan')), cell(3, 2 ** 63), cell(2, '5'), cell(1, None),
                       both(pid=-3), both(pid=1), both(pid=0), both(pid=True), both(pid=1e999), both(pid=2 ** 31),
                       lambda: self.load()['record']['process'].update(start_time='-5'),
                       lambda: self.load()['record']['process'].update(start_time=91),
                       lambda: self.load()['seen'].update(mono_ns=-1), lambda: self.load()['seen'].update(mono_ns=True),
                       lambda: self.load()['record'].update(started_mono_ns=None),
                       lambda: self.load()['ledger'].__setitem__(0, 7), lambda: self.load()['ledger'][0].pop()):
            self.refused(('OBSERVATION_INVALID', 'MALFORMED'), change)
            self.setUp()
            change()
            got = self.clause()
            self.assertEqual((got.get('source'), got.get('burst')), ('load', 1), got)
        for rate in (0, -40, True, 40.0):
            self.setUp()
            self.load()['asked'].update(rate=rate)
            self.assertEqual(self.clause().get('reason'), 'OBSERVATION_INVALID')
        for n, value in enumerate((7, [], {'loads': 7}, {'run': RUN})):
            with self.subTest(witness=n):
                self.setUp()
                self.witness = value
                self.assertEqual(self.clause().get('reason'), 'OBSERVATION_INVALID')

    def test_s3a_f1_a_process_starts_before_proc_reads_it_and_each_flush_before_the_next_emit(self):
        # R-105.
        self.refused(('OBSERVATION_INVALID', 'CLOCK_ORDER'),
                     lambda: self.load()['record'].update(started_mono_ns=self.load()['seen']['mono_ns'] + 1))
        rows = lambda: self.load()['ledger']  # noqa: E731
        self.refused(('OBSERVATION_INVALID', 'CLOCK_ORDER'), lambda: rows()[0].__setitem__(3, rows()[1][2] + 1))
        self.setUp()
        rows()[0][3] = rows()[1][2]
        self.load()['record'].update(started_mono_ns=self.load()['seen']['mono_ns'])
        self.assertEqual(self.clause()['status'], 'PASS')

    def test_s3a_f1_the_attach_is_the_plans_run_and_asks_for_its_stream_once(self):
        # R-109.
        asked = lambda: self.facts['asked']  # noqa: E731
        self.refused(('OBSERVATION_INVALID', 'FOREIGN'), lambda: self.facts.update(asked=[dict(kind='run', run='r2'), *asked()]))
        self.refused(('OBSERVATION_INVALID', 'FOREIGN'), lambda: self.facts.update(asked=[*asked(), dict(kind='run', run='r2')]))
        self.refused(('OBSERVATION_INVALID', 'FOREIGN'), lambda: asked().__setitem__(1, dict(kind='events', run=None)))
        # The client dropped its window (a backlog above 1000) and began again: what it applied is no longer in order.
        self.refused(('OBSERVATION_INVALID', 'NEW_WINDOW'), lambda: asked().append(dict(ASKED_STREAM)))


    def test_s3a_f1_the_independent_read_is_one_whole_connection_of_this_round(self):
        # R-102: its header, its ordinals and its own times.
        head = lambda **kw: lambda: self.witness['stream'].update(kw)  # noqa: E731
        for change in (head(path=f'/v1/events?after={HEAD + 1}'), head(path='/v1/events'), head(peer=['10.0.0.1', 7000]),
                       head(host=dict(pid=201, start_time=20)), head(execution='x2')):
            self.refused(('OBSERVATION_INVALID', 'FOREIGN'), change)
        self.setUp()
        self.witness['stream'].update(path=f'/v1/events?after={HEAD - 1}')
        self.assertEqual(self.clause()['status'], 'PASS')
        row = lambda **kw: lambda: self.witness['rows'][9].update(kw)  # noqa: E731
        self.refused(('OBSERVATION_INVALID', 'REORDERED'), row(n=11))
        self.refused(('OBSERVATION_INVALID', 'REORDERED'), row(id='9'))
        self.refused(('OBSERVATION_INVALID', 'CLOCK_ORDER'), row(read_mono_ns=self.witness['rows'][8]['read_mono_ns'] - 1))
        # It stopped before the watermark: what it has not is not known.
        self.refused(('OBSERVATION_INVALID', 'TRUNCATED'), lambda: self.witness.update(through=self.witness['through'] + 1))


class S3AEventFix2(Case):
    """Codex's round 2 (T10S3P1-R-151, R-152, R-156)."""
    refused = S3AEventOrder.refused

    def test_s3a_f2_a_stream_that_gave_nothing_is_opened_again_in_the_same_window(self):
        # R-151: the client looks for its host again and asks for the same Run after the same seq; no event was between.
        failed, whole = dict(ASKED_STREAM, delivered=False), ASKED_STREAM
        for asked in ([ASKED_RUN, failed, whole], [ASKED_RUN, ASKED_RUN, failed, failed, whole, ASKED_RUN]):
            with self.subTest(asked=asked):
                self.setUp()
                self.facts['asked'] = asked
                self.assertEqual(self.clause()['status'], 'PASS', self.clause())
        for asked in ([ASKED_RUN, whole, whole], [ASKED_RUN, whole, failed], [ASKED_RUN, failed, whole, failed],
                      [ASKED_RUN, failed, ASKED_RUN, whole], [ASKED_RUN, dict(failed, after=HEAD + 1), whole],
                      [ASKED_RUN, failed, dict(whole, after=HEAD + 1)], [ASKED_RUN, failed, dict(whole, after=None)]):
            self.refused(('OBSERVATION_INVALID', 'NEW_WINDOW'), lambda a=asked: self.facts.update(asked=a))

    def test_s3a_f2_the_independent_connection_is_one_that_can_be(self):
        # R-152: each of these passed.
        def head(**kw):
            return lambda: self.witness['stream'].update(kw)
        for change in (*(head(peer=p) for p in ('127.0.0.1', ['127.0.0.1'], ['127.0.0.1', 7000, 1])),
                       *(head(peer=['127.0.0.1', p]) for p in (None, 0, 65536, True, 7000.0, '7000')),
                       *(head(local_port=p) for p in (None, 0, 65536, True, 40000.0)),
                       *(head(mono_ns=t) for t in (None, True, -1, float(S), 2 ** 63))):
            self.refused(('OBSERVATION_INVALID', 'MALFORMED'), change)
        for port in (1, 65535):
            self.setUp()
            self.witness['stream'].update(peer=['127.0.0.1', port], local_port=port)
            self.assertEqual(self.clause()['status'], 'PASS')
        self.refused(('OBSERVATION_INVALID', 'FOREIGN'), head(host=dict(pid=200.0, start_time=20)))
        for host in (dict(pid=True, start_time=20), dict(pid=200, start_time=0)):          # and on both sides of the record
            self.refused(('OBSERVATION_INVALID', 'MALFORMED'),
                         lambda h=host: [self.witness['stream'].update(host=h), self.witness.update(host=h)])
        # It was there before its first line was read.
        first = self.whole[1]['rows'][0]['read_mono_ns']
        self.refused(('OBSERVATION_INVALID', 'CLOCK_ORDER'), head(mono_ns=first + 1))
        self.setUp()
        head(mono_ns=first)()
        self.assertEqual(self.clause()['status'], 'PASS')

    def test_s3a_f2_each_line_of_the_independent_stream_is_one_that_can_be(self):
        # R-152: of the types it is written with, after the seq the connection asked for, a load's line after its emit.
        def row(at=0, **kw):
            return lambda: self.witness['rows'][at].update(kw)
        emit = self.whole[1]['rows'][0]['marker'][1]
        size = self.whole[1]['rows'][0]['bytes']
        for change in (row(bytes=float(size)), row(bytes=None), row(marker=[True, emit]), row(marker=[1, float(emit)]),
                       row(marker=[1, 2 ** 63]), row(marker=[1])):
            self.refused(('OBSERVATION_INVALID', 'MALFORMED'), change)
        for n in (True, 1.0):
            self.refused(('OBSERVATION_INVALID', 'REORDERED'), row(n=n))
        for read in (emit, emit - 1):
            self.refused(('OBSERVATION_INVALID', 'CLOCK_ORDER'), row(read_mono_ns=read))
        self.setUp()
        row(read_mono_ns=emit + 1)()
        self.assertEqual(self.clause()['status'], 'PASS')

        def before():                        # a line at or below the seq it asked to come after
            rows = self.witness['rows']
            rows.insert(0, dict(rows[0], seq=HEAD, marker=None, text=None))
            for n, r in enumerate(rows, 1):
                r.update(n=n, id=str(r['seq']))
        self.refused(('OBSERVATION_INVALID', 'FOREIGN'), before)
        self.witness['stream']['path'] = f'/v1/events?after={HEAD - 1}'
        self.assertEqual(self.clause()['status'], 'PASS')

    def test_s3a_f2_proc_may_be_read_at_the_first_emit_and_not_after_it(self):
        # R-156: started <= seen <= the first emit, as ruled.
        load = lambda: self.witness['loads'][0]  # noqa: E731

        def seen(at):
            load()['seen'].update(mono_ns=at)
            load()['record'].update(started_mono_ns=at)
        first = load()['ledger'][0][2]
        seen(first)
        self.assertEqual(self.clause()['status'], 'PASS', self.clause())
        self.refused(('OBSERVATION_INVALID', 'CLOCK_ORDER'), lambda: seen(first + 1))


class S3AEventWitness(unittest.TestCase):
    """The independent read's own rows, and the two files of the round."""

    def test_s3a_a_row_says_whose_an_event_is_and_its_marker(self):
        def row(text, kind='public.message', **more):
            return tui_event.row(dict(seq=7, kind=kind, run_id='R', attempt_id='A', payload=dict(
                attempt_id='A', native_item_id='n', text=text, **more)))
        self.assertEqual(row('m4s:12:34 xx'), dict(seq=7, run='R', attempt='A', event='public.message', native='n', marker=[12, 34]))
        self.assertEqual(row('command: m4s:12:34 xx', 'public.tool_started')['marker'], [12, 34])
        for text in ('m4s:12:34', 'x m4s:12:34 x', 'm4s:0:34 x', 'm4s:12:034 x', 'm4s:12:-34 x', None, 7):
            self.assertIsNone(row(text)['marker'], text)
        self.assertIsNone(row('m4s:12:34 xx', 'run.changed')['marker'])
        self.assertEqual(tui_event.row(dict(seq=8, kind='x', run_id=None, attempt_id=None, payload=None)),
                         dict(seq=8, run=None, attempt=None, event='x', native=None, marker=None))

    def test_s3a_f1_the_raw_file_is_written_frame_by_frame_as_the_stream_comes(self):
        # R-102, R-103: the reader's own decoder.
        with tempfile.TemporaryDirectory(prefix='m4s3a-') as d:
            at = Path(d) / tui_event.STREAM
            stream = tui_event.Stream(at, dict(path='/v1/events?after=100'))
            one, two = (json.dumps(dict(seq=n, kind='public.message', payload=dict(text=t))).encode()
                        for n, t in ((101, 'm4s:1:9 x'), (102, 'plain')))
            lines = [b': keep-alive\n', b'\n', b'id: 101\r\n', b'data: ' + one + b'\r\n', b'\r\n', b'data:' + two + b'\n', b'\n']
            got = [e for at_ns, line in enumerate(lines, 1) if (e := stream.line(line, at_ns)) is not None]
            self.assertEqual([e['seq'] for e in got], [101, 102])
            head, *rows = [json.loads(line) for line in at.read_bytes().splitlines()]
            self.assertEqual((head, stream.held()), (dict(path='/v1/events?after=100'), at.read_bytes()))
            self.assertEqual([(r['n'], r['id'], r['bytes'], r['sha256'], r['marker'], r['text']) for r in rows], [
                (1, '101', len(one), hashlib.sha256(one).hexdigest(), [1, 9], 'm4s:1:9 x'),
                (2, None, len(two), hashlib.sha256(two).hexdigest(), None, None)])
            self.assertEqual([r['read_mono_ns'] for r in rows], [5, 7])          # when the line that ends each was read
            # The product writes one id and one data line an event, and no key twice.
            for n, bad in enumerate(([b'id: 5\n', b'id: 6\n'], [b'data: {}\n', b'data: {}\n'], [b'data: nothing\n', b'\n'],
                                     [b'data: {"seq": 1, "seq": 2}\n', b'\n'], [b'data: {"seq": 1, "p": {"a": 1, "a": 1}}\n', b'\n'],
                                     [b'id: 5\n', b'\n'], [b'data: {"seq": 1']), 1):
                with self.subTest(bad), self.assertRaises(ValueError):
                    stream = tui_event.Stream(Path(d) / f'bad-{n}', {})
                    for line in bad:
                        stream.line(line, 1)
            with self.assertRaises(FileExistsError):
                tui_event.Stream(at, {})


    def test_s3a_f1_a_line_of_the_load_is_the_text_the_agent_writes(self):
        # Lines of the recorded release row of 2026-12-26: one of each kind, and the last.
        for k, emit, event, text in (
                (1, 280338908339426, 'public.tool_started', 'command: m4s:1:280338908339426 m4 load filler m4 load filler m4 '),
                (2, 280338933311539, 'public.tool_completed', 'm4s:2:280338933311539 m4 load filler m4 load filler m4 load fill'),
                (3, 280338958309471, 'public.message', 'm4s:3:280338958309471 m4 load filler m4 load filler m4 load fill'),
                (1300, 280371383417589, 'public.tool_started',
                 'command: m4s:1300:280371383417589 m4 load filler m4 load filler ')):
            self.assertEqual(tui_event.line_of(k, emit), (event, text))

    def test_s3a_f1_the_design_of_a_load_is_the_scenarios(self):
        # R-101: the judge's count and rate are the driver's own (t10.rs), neither from the witness.
        self.assertEqual([tui_event.load_of(n) for n in (1000, 40)], [dict(events=1300, rate=40), dict(events=400, rate=40)])
        t10 = (ROOT / 'crates/hoh-app/examples/m4_measure/tui/t10.rs').read_text()
        self.assertIn('if self.inputs == 1000 { 1300 } else { 400 }', t10)
        self.assertRegex(t10, r'const RATE: u64 = 40;')


class S3AEventStates(Case):
    """FLAKE-123: what the component row says must have been shown (component.py `states`), judged by m4measure_tui.rs."""

    def test_s3a_f2_the_states_of_a_load_are_when_its_first_line_each_quarter_and_its_last_were_shown(self):
        source = (ROOT / 'crates/hoh-app/tests/m4measure_t10/component.py').read_text().split('\ntry:\n    component(')[0]
        space = dict(tui_path=tui_path)
        with mock.patch.object(sys, 'path', [str(ROOT / 'crates/hoh-app/tests/m4measure_t10'), *sys.path]):
            exec(compile(source, 'component.py', 'exec'), space)
        ks = [1, 325, 650, 975, 1300]
        emits = {size: [STARTS[size] + (k - 1) * PERIOD + 5000 for k in ks] for size in SIZES}
        want = {size: [[k, at, at + 99 * MS] for k, at in zip(ks, emits[size])] for size in SIZES}
        self.assertEqual(space['states'](self.facts, COUNT), want)
        # The field stood still from the second size's 100th line to its last: the three between were shown with that one.
        for frame in self.facts['frames'][1 + COUNT + 100:-1]:
            frame['event_seq'] = HEAD + COUNT + 100
        for row in want[SIZES[1]][1:4]:
            row[2] = emits[SIZES[1]][4] + 99 * MS
        self.assertEqual(space['states'](self.facts, COUNT), want)
        # No frame of its own size shows the last one, and a load that ended early has no such line.
        self.facts['frames'].pop()
        self.assertIsNone(space['states'](self.facts, COUNT)[SIZES[1]][-1][2])
        del self.facts['events'][-1]
        self.assertEqual([row[0] for row in space['states'](self.facts, COUNT)[SIZES[1]]], ks[:-1])


class S3AEventFiles(unittest.TestCase):
    """R-102: the raw side files are bound by name, length and digest before the judge runs, and read back through that."""

    def setUp(self):
        self.ev = Path(self.enterContext(tempfile.TemporaryDirectory(prefix='m4s3a-')))
        _, self.witness = round_of(count=3)
        self.files, self.said = files_of(self.witness)
        tui_event.bind(self.ev, 'one', self.files, **self.said)
        self.at = self.ev / 'm4/one'

    def test_s3a_f1_what_was_bound_is_what_the_judge_reads(self):
        got = tui_event.read(self.ev, 'one')
        self.assertEqual({k: got[k] for k in self.witness}, self.witness)
        bound = json.loads((self.at / 'record.json').read_text())
        self.assertEqual({f['path']: f['sha256'] for f in bound['files']}, {
            f'm4/one/{name}': hashlib.sha256(raw).hexdigest() for name, raw in self.files.items()})
        self.assertEqual(bound['record']['bytes'], {name: len(raw) for name, raw in self.files.items()})
        self.assertEqual((bound['record']['gate'], bound['record']['mode']), (False, 'component'))

    def refused(self, name):
        got = tui_event.read(self.ev, 'one')
        self.assertEqual(set(got), {'refused'}, name)
        self.assertIn(name, got['refused'])
        said = tui_event.clause(round_of(count=3)[0], got, dict(events=3, rate=40))
        self.assertEqual((said['reason'], said['code']), ('OBSERVATION_INVALID', 'NO_WITNESS'))
        self.assertIn(name, said['error'])

    def test_s3a_f1_a_file_that_changed_is_missing_or_foreign_is_refused_by_name(self):
        record = json.loads((self.at / 'record.json').read_text())
        for name, raw in self.files.items():
            with self.subTest(name):
                for other in (raw[:-1], raw + b'\n', raw.replace(b'1', b'2', 1)):
                    (self.at / name).write_bytes(other)
                    self.refused(name)
                (self.at / name).unlink()
                self.refused(name)
                (self.at / name).symlink_to(self.at / 'record.json')
                self.refused(name)
                (self.at / name).unlink()
                (self.at / name).write_bytes(raw)
                self.assertNotIn('refused', tui_event.read(self.ev, 'one'))
                # Not in the manifest, and another length there.
                without = [f for f in record['files'] if not f['path'].endswith('/' + name)]
                (self.at / 'record.json').write_text(json.dumps(dict(record, files=without)))
                self.refused(name)
                longer = dict(record['record'], bytes=dict(record['record']['bytes'], **{name: len(raw) + 1}))
                (self.at / 'record.json').write_text(json.dumps(dict(record, record=longer)))
                self.refused(name)
                (self.at / 'record.json').write_text(json.dumps(record))
        # R-103: the processes are paired with their records by the files' order, not by the number each gives itself.
        swapped = dict(self.files, **{tui_event.LOADS: b''.join(self.files[tui_event.LOADS].splitlines(True)[::-1])})
        tui_event.bind(self.ev, 'swapped', swapped, **self.said)
        got = tui_event.clause(round_of(count=3)[0], tui_event.read(self.ev, 'swapped'), dict(events=3, rate=40))
        self.assertEqual((got['code'], got['source'], got['field']), ('FOREIGN', 'load', 'ident'))
        (self.at / 'more.json').write_text('{}')
        more = dict(path='m4/one/more.json', sha256=hashlib.sha256(b'{}').hexdigest())
        (self.at / 'record.json').write_text(json.dumps(dict(record, files=[*record['files'], more])))
        self.refused('more.json')
        (self.at / 'record.json').write_text(json.dumps(dict(record, run=dict(record['run'], exec_id='another'))))
        self.refused('record.json')
        (self.at / 'record.json').unlink()
        self.refused('record.json')

    def test_s3a_f2_every_side_file_of_the_manifest_is_one_of_this_record_and_there_once(self):
        # R-153: a second name of one basename was dropped before it was looked at.
        record = json.loads((self.at / 'record.json').read_text())
        for other in ('m4/x', 'm4/one/sub'):             # the same bytes, there to be read
            (self.ev / other).mkdir()
            for name, raw in self.files.items():
                (self.ev / other / name).write_bytes(raw)
        for ref in record['files']:
            name, others = ref['path'].rpartition('/')[2], [f for f in record['files'] if f is not ref]
            for path in (f'm4/x/{name}', ref['path'], f'm4/one/sub/{name}', f'm4/one/../one/{name}', f'/m4/one/{name}', name):
                bad = dict(ref, path=path)
                instead = [[bad, *others]] if path != ref['path'] else []
                for files in ([bad, *record['files']], [*record['files'], bad], *instead):
                    with self.subTest(path=path, at=files.index(bad), of=len(files)):
                        (self.at / 'record.json').write_text(json.dumps(dict(record, files=files)))
                        self.refused(name)
        (self.at / 'record.json').write_text(json.dumps(record))
        self.assertNotIn('refused', tui_event.read(self.ev, 'one'))

    def test_s3a_f1_a_file_that_is_not_whole_is_refused_by_name(self):
        def bound(name, raw):
            return f'case-{len(list((self.ev / "m4").iterdir()))}', dict(self.files, **{name: raw})
        rows, loads = self.files[tui_event.STREAM], self.files[tui_event.LOADS]
        for name, raw in ((tui_event.STREAM, rows[:-1]), (tui_event.STREAM, rows[:-9]), (tui_event.STREAM, b''),
                          (tui_event.STREAM, rows.replace(b'{"n": 2', b'{"n": 2, "n": 2', 1)),
                          (tui_event.STREAM, rows.replace(b'"text"', b'"texts"', 1)),
                          (tui_event.LOADS, loads.replace(b'{"burst": 1', b'{"burst": 99, "burst": 1', 1)),
                          (tui_event.LOADS, loads.replace(b'"started_mono_ns": ', b'"started_mono_ns": NaN, "x": ', 1)),
                          (tui_event.LOADS, loads + loads.splitlines(True)[0]),
                          (tui_event.PROCS, self.files[tui_event.PROCS][:-2]), ('t10-load-1.json', b'[[1, 2')):
            with self.subTest(name=name, raw=raw[:40]):
                at, files = bound(name, raw)
                self.assertNotEqual(files, self.files)
                tui_event.bind(self.ev, at, files, **self.said)
                got = tui_event.read(self.ev, at)
                self.assertEqual(set(got), {'refused'})
                self.assertIn(name, got['refused'])


class S3AEventModel(unittest.TestCase):
    """The converter: the facts of a bound run are its logs' own."""

    def test_s3a_the_facts_of_a_run_give_the_numbers_of_its_logs(self):
        load = {size: every_25_ms(size) for size in SIZES}
        p, d = paced_run(load, before=head_read, after=drawn_on(load))
        witness = marked(p, d)
        m = derived(p, d)
        self.assertEqual(m.invalid, ())
        facts = tui_path.event_facts(m)
        self.assertEqual((facts['head'], facts['timer'], facts['renderer'], facts['proxy'], facts['clock'], facts['invalid']),
                         (5, TIMER, RENDERER, PROXY, CLOCK, []))
        # By hand: an event of the paced inputs waits for the first frame (2 ms after each input, 30 ms apart; the second
        # size's resize too) read after it was forwarded; a later one's own frame comes 6 ms after it. The emit is 3 ms earlier.
        got = tui_event.p95s(facts, witness, MARKED)
        for size in SIZES:
            frames = [k * 30 * MS + 2 * MS for k in range(INPUTS)]
            waits = [min(f for f in frames if f - MS >= at) - at if at <= frames[-1] - MS else 6 * MS
                     for at in (t - FIRST_AT[size] for t in load[size])]
            self.assertEqual(got[size], dict(count=120, p95_ns=judge.p95([w + 3 * MS for w in waits])), size)
        self.assertEqual(tui_event.clause(facts, witness, MARKED)['status'], 'FAIL')          # 120 events are no 1000
        # R-109: the same watermark, answered for another Run.
        other = [dict(line, path='/v1/runs/r2') if line.get('path') == '/v1/runs/r1' else line for line in p]
        got = tui_event.p95s(tui_path.event_facts(derived(other, d)), witness, MARKED)
        self.assertEqual(said(got.get('broken', dict(status='PASS'))), ('FAIL', 'OBSERVATION_INVALID', 'FOREIGN'))
        # R-151: a first stream that gave nothing (no answer, a 500, an end without an event) and the same one asked for again.
        want = tui_event.p95s(facts, witness, MARKED)
        for answer, between in itertools.product((None, 500, 200), (False, True)):
            def before(p, d, answer=answer, between=between):
                head_read(p, d)
                c = p.conn(1300 * MS)
                r = p.request(c, '/v1/events?run_id=r1&after=5')
                if answer:
                    p.response(r, 1310 * MS, status=answer, body=0 if answer == 200 else 12, media='sse' if answer == 200 else 'json')
                p.close(c, 1320 * MS)
                if between:
                    c = p.conn(1330 * MS)
                    p.response(p.request(c, '/v1/runs/r1'), 1340 * MS, body=40, watermark=5)
                    p.close(c, 1350 * MS)
            logs = paced_run(load, before=before, after=drawn_on(load))
            witness = marked(*logs)
            again = derived(*logs)
            self.assertEqual(again.invalid, ())
            facts = tui_path.event_facts(again)
            with self.subTest(answer=answer, getrun_between=between):
                got = tui_event.p95s(facts, witness, MARKED)
                self.assertEqual(got.get('broken', {}).get('code') if between else got, 'NEW_WINDOW' if between else want)
                self.assertEqual([(a['kind'], a['after'], a['delivered']) for a in facts['asked'] if a['kind'] == 'events'],
                                 [('events', 5, False), ('events', 5, True)])
        # A model that is no observation gives no event at all.
        bad = tui_path.event_facts(derived(p[:-1], d))
        self.assertEqual((bad['events'], bad['frames'], bad['head']), ([], [], None))
        self.assertTrue(bad['invalid'])



class S3AStartIdentity(unittest.TestCase):
    """The round's clause start_identity on a bound run: every sample's start was read by the process its own record names."""

    @classmethod
    def setUpClass(cls):
        load = {size: every_25_ms(size) for size in SIZES}
        logs = paced_run(load, before=head_read, after=drawn_on(load))
        cls.witness, cls.model = marked(*logs), derived(*logs)
        cls.clocks = dict(dict.fromkeys(('driver', 'proxy', 'lock_poller'), CLOCK), sampler=None)

    def clause(self, witness=None, clocks=None, model=None, held=None):
        """The clause; `held` edits what the event clause's reader gives, which has already refused a witness that lies."""
        real = tui_event._held

        def edited(*given):
            got = real(*given)
            return held(got) if held and 'broken' not in got else got
        with mock.patch.object(tui_event, 'load_of', lambda _inputs: MARKED), mock.patch.object(tui_event, '_held', edited):
            return tui_round.start_identity(model or self.model, witness or self.witness, clocks or self.clocks)

    def refused(self, want, **given):
        got = self.clause(**given)
        self.assertEqual((got['status'], got.get('reason'), got.get('size'), got.get('kind')), ('FAIL', *want), got)
        return got

    def test_s3a_every_size_has_its_inputs_read_by_the_driver_and_its_events_by_its_own_load(self):
        self.assertEqual(self.clause(), dict(status='PASS', samples={         # the resize is the second size's own input
            size: dict(input=INPUTS + extra, event=120) for size, extra in zip(SIZES, (0, 1))}))

    def test_s3a_the_event_samples_of_a_burst_are_its_own_loads(self):
        def readers(of):
            """The event samples of `size` with the reader `of(size)`."""
            return lambda got: dict(got, samples=[dict(s, start_reader=of(s['size'])) for s in got['samples']])
        first, second = (tui_round._process(**load['record']['process']) for load in self.witness['loads'])
        self.assertNotEqual(first, second)
        for name, of, size in (('exchanged', dict(zip(SIZES, (second, first))).get, SIZES[0]),
                               ('the first of both', lambda _size: first, SIZES[1]),
                               ('the second of both', lambda _size: second, SIZES[0]),
                               ('the driver', lambda _size: TIMER, SIZES[0])):
            with self.subTest(name):
                self.refused(('START_READER', size, 'event'), held=readers(of))
        # The two records exchanged in the witness are refused before a sample is read.
        a, b = self.witness['loads']
        self.refused(('OBSERVATION_INVALID', None, None),
                     witness=dict(self.witness, loads=[dict(a, record=b['record']), dict(b, record=a['record'])]))

    def test_s3a_a_loads_clock_is_its_own_records(self):
        # The event clause's reader is held as it was, so that this clause alone sees the clock of the second load.
        other = copy.deepcopy(self.witness)
        other['loads'][1]['record']['clock']['boot_id'] = '22222222-3333-4444-8555-666666666666'
        self.assertEqual(self.clause(witness=other)['status'], 'FAIL')
        with mock.patch.object(tui_event, 'load_of', lambda _inputs: MARKED):
            good = tui_event._held(tui_path.event_facts(self.model), self.witness, MARKED)
        with mock.patch.object(tui_event, '_held', lambda *_a: good):
            got = tui_round.start_identity(self.model, other, self.clocks)
        self.assertEqual((got['status'], got['reason'], got['differs'], got['size'], got['kind']),
                         ('FAIL', 'CLOCK_IDENTITY', ['agent'], SIZES[1], 'input'))
        got = self.refused(('CLOCK_IDENTITY', SIZES[0], 'input'), clocks=dict(self.clocks, lock_poller=None))
        self.assertEqual(got['null'], ['lock_poller'])

    def test_s3a_a_size_without_samples_or_a_run_without_a_witness_passes_nothing(self):
        for size in SIZES:
            with self.subTest(size=size):
                self.refused(('OBSERVATION_INVALID', size, 'event'),
                             held=lambda got, size=size: dict(got, samples=[s for s in got['samples'] if s['size'] != size]))
        self.refused(('OBSERVATION_INVALID', None, None), witness=dict(refused='t10-events.jsonl'))
        logs = paced_run({size: every_25_ms(size) for size in SIZES}, before=head_read)
        self.refused(('OBSERVATION_INVALID', None, None), model=derived(logs[0][:-1], logs[1]))


if __name__ == '__main__':
    unittest.main()

"""M4-T10 S3-A P1 (DC-S3A R1, R2): AC-015-05's event clause, tui_event.py: from an event's emit to the first complete frame whose
status field names its seq or a later one, under R1's order rules and with the load's own processes held to /proc's word.

The facts are synthetic, in the shape of tui_path.event_rows: a load of 1300 events a size, 25 ms apart, each forwarded within
3 ms and shown `latency` after its emit. `marked` gives the logs of a t10 run the same marks, for the converter and for the
reader of the perturbation A/B. Nothing here is measurement evidence, and no test name carries a TEST id."""
import copy, json, sys, unittest
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
import judge, tui_event, tui_path  # noqa: E402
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
            events.append(dict(seq=seq, run=RUN, attempt=ATTEMPT, event='public.message', native=native(n, k), marker=(k, emit),
                               since_mono_ns=emit + MS, by_mono_ns=emit + 3 * MS))
            shown = emit + latency(size, k)
            frames.append(dict(size=size, mono_ns=shown, read_mono_ns=shown - MS, event_seq=seq))
        loads.append(load_of(n, size, ledger))
    facts = dict(head=HEAD, events=events, frames=frames, timer=TIMER, renderer=RENDERER, proxy=PROXY, clock=dict(CLOCK),
                 invalid=[])
    rows = [{**{k: e[k] for k in tui_event.ROW}, 'marker': list(e['marker'])} for e in events]
    return facts, dict(run=RUN, attempt=ATTEMPT, through=seq, loads=loads, rows=rows)


def marked(proxy, driver):
    """The logs of a paced_run made whole for this clause, in place: each event is a line of its size's load, forwarded 3 ms
    after its emit, and each frame (a sight of it too) names the last event forwarded before its bytes were read. Their witness."""
    events, ledgers, forwarded = [line for line in proxy if line['kind'] == 'event'], {}, []
    for line in events:
        body = proxy[line['seq'] - 1]
        n = 1 if body['mono_ns'] < FIRST_AT[SIZES[1]] - 300 * MS else 2
        emit, ledger = body['mono_ns'] - 3 * MS, ledgers.setdefault(n, [])
        k = len(ledger) + 1
        # A schedule of one nanosecond: the loads of these runs have the times the pace clause needs, not a rate.
        ledger.append([k, (ledger[0][1] if ledger else emit) + k - 1, emit, emit + 10_000])
        line.update(run=RUN, attempt=ATTEMPT, native=native(n, k), marker=[k, emit])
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
    return dict(run=RUN, attempt=ATTEMPT, through=events[-1]['event_seq'],
                loads=[load_of(n, SIZES[n - 1], ledgers[n], rate=10**9) for n in sorted(ledgers)],
                rows=[{k: line['event_seq'] if k == 'seq' else line[k] for k in tui_event.ROW} for line in events])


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
        return tui_event.clause(self.facts, self.witness)


class S3AEventClause(Case):
    """R1: start, end, the limit, every event of each size."""

    def test_s3a_an_event_is_timed_from_its_emit_to_its_first_frame(self):
        # At each size: 500 ms to the nanosecond passes, one more does not. The proxy had the event 1 to 3 ms after its emit and
        # the frame's bytes were read 1 ms before its stamp: a start or an end taken there would pass the second one too.
        for size in SIZES:
            for over in (0, 1):
                with self.subTest(size=size, over=over):
                    got = tui_event.clause(*round_of(lambda s, _k: LIMIT + (over if s == size else 0)))
                    self.assertEqual((got['status'], got.get('reason')), ('FAIL', 'LATENCY') if over else ('PASS', None))
                    self.assertEqual(got['latency'], 'emit_to_visible_upper_bound')
                    self.assertEqual(got['measured'][size], dict(sent=COUNT, late_at_source_ns=5000, frames=COUNT,
                                                                 read_p95_ns=LIMIT + over - MS))
                    self.assertEqual({s: tui_event.p95s(*round_of(lambda s, _k: LIMIT + over))[s] for s in SIZES},
                                     {s: dict(count=COUNT, p95_ns=LIMIT + over) for s in SIZES})

    def test_s3a_one_tail_of_a_nanosecond_moves_the_p95(self):
        # The 1235th of 1300: 65 events may be late, not 66.
        for size in SIZES:
            for slow in (65, 66):
                with self.subTest(size=size, slow=slow):
                    got = tui_event.clause(*round_of(lambda s, k: LIMIT + (1 if s == size and k <= slow else 0)))
                    self.assertEqual(got['status'], 'PASS' if slow == 65 else 'FAIL', got)

    def test_s3a_a_frame_ends_every_event_it_has_applied_and_none_before_its_emit(self):
        # One frame at the 40th event of each size ends the first 40; a frame between two that names none changes nothing.
        first = {size: n * COUNT + 1 for n, size in enumerate(SIZES)}
        for size in SIZES:
            del self.facts['frames'][first[size] - 39 * SIZES.index(size):first[size] - 39 * SIZES.index(size) + 39]
        self.facts['frames'][3:3] = [dict(self.facts['frames'][2], event_seq=None)]
        got = self.clause()
        self.assertEqual((got['status'], [got['measured'][s]['frames'] for s in SIZES]), ('PASS', [COUNT - 39] * 2), got)
        self.assertEqual(tui_event.p95s(self.facts, self.witness)['80x24']['p95_ns'], 100 * MS)
        # 39 waited longer than 100 ms, the first 39 * 25 ms more.
        samples = [s['latency_ns'] for s in tui_event._measured(self.facts, self.witness)['samples'][:40]]
        self.assertEqual(samples, [100 * MS + (39 - i) * PERIOD for i in range(40)])

    def test_s3a_every_event_of_a_size_is_a_sample_or_the_run_is_lost(self):
        # No frame ever shows the last one: it is not dropped from the size's number.
        self.facts['frames'].pop()
        self.assertEqual(self.clause().get('reason'), 'SAMPLE_LOST')
        self.assertEqual(tui_event.p95s(self.facts, self.witness).get('broken', {}).get('reason'), 'SAMPLE_LOST')

    def test_s3a_an_event_shown_first_at_the_other_size_is_lost_not_counted(self):
        self.facts['frames'][COUNT]['size'] = SIZES[1]
        got = self.clause()
        self.assertEqual((got['status'], got.get('reason'), got.get('size')), ('FAIL', 'SAMPLE_LOST', SIZES[0]), got)

    def test_s3a_a_size_needs_its_thousand_events(self):
        self.assertEqual(tui_event.clause(*round_of(count=1000))['status'], 'PASS')
        self.assertEqual(tui_event.clause(*round_of(count=999))['status'], 'FAIL')
        self.assertEqual(tui_event.p95s(*round_of(count=999))[SIZES[0]]['count'], 999)


class S3AEventOrder(Case):
    """R1: the client's stream and the status field are in order, else there is no number."""

    def refused(self, want, change):
        with self.subTest(want=want):
            self.setUp()
            change()
            got = self.clause()
            self.assertEqual(said(got), ('FAIL', *want), got)
            self.assertEqual(tui_event.p95s(self.facts, self.witness)['broken'], got)

    def test_s3a_a_seq_the_client_never_had_is_a_lost_sample(self):
        self.refused(('SAMPLE_LOST', 'MISSING'), lambda: self.facts['events'].pop(700))
        # Missing in both: the load's ledger still has it.

        def both():
            seq = self.facts['events'].pop(700)['seq']
            self.witness['rows'] = [r for r in self.witness['rows'] if r['seq'] != seq]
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
        for through in (None, True):
            self.refused(('OBSERVATION_INVALID', 'MISSING'), lambda t=through: self.witness.update(through=t))
        self.refused(('OBSERVATION_INVALID', 'MISSING'), lambda: self.facts.update(head=None))

    def test_s3a_an_event_that_differs_from_the_independent_read_is_no_observation(self):
        for field, value in (('attempt', 'a2'), ('event', 'public.tool_started'), ('native', native(1, 9)), ('marker', None),
                             ('marker', [8, 9]), ('run', 'r2')):
            self.refused(('OBSERVATION_INVALID', 'CONTENT_MISMATCH'), lambda f=field, v=value: self.facts['events'][7].update({f: v}))

    def test_s3a_events_of_others_and_outside_the_clients_window_change_nothing(self):
        rows = self.witness['rows']
        rows.insert(0, dict(rows[0], seq=HEAD - 1, marker=None))
        last = rows[-1]['seq']
        rows += [dict(rows[-1], seq=last + 1, native=None, marker=None, event='attempt.moved'), dict(rows[-1], seq=last + 2, run='r2')]
        self.witness['through'] = last + 2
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
        self.refused(('OBSERVATION_INVALID', 'NOT_FORWARDED'), lambda: self.facts['frames'][0].update(event_seq=HEAD - 1))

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
        self.refused(('OBSERVATION_INVALID', 'MISSING'), loads)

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
                     lambda: self.load()['seen'].update(mono_ns=self.load()['ledger'][0][2]))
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
        self.refused(('OBSERVATION_INVALID', 'MISSING'), lambda: self.witness['loads'].pop())
        self.refused(('OBSERVATION_INVALID', 'MISSING'), lambda: self.witness['loads'].append(copy.deepcopy(self.load())))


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

    def test_s3a_the_rounds_two_files_are_read_whole_or_not_at_all(self):
        _, witness = round_of(count=3)
        rows = witness.pop('rows')
        files = {tui_event.COMMITTED: b''.join(json.dumps(r).encode() + b'\n' for r in rows),
                 tui_event.LOADS: json.dumps(witness).encode()}
        self.assertEqual(tui_event.read(files), dict(witness, rows=rows))
        for why, change in (('no stream', {tui_event.COMMITTED: None}), ('no loads', {tui_event.LOADS: None}),
                            ('half a line', {tui_event.COMMITTED: files[tui_event.COMMITTED][:-9]}),
                            ('a field more', {tui_event.COMMITTED: json.dumps(dict(rows[0], x=1)).encode()}),
                            ('a key twice', {tui_event.LOADS: b'{"run": "r2", ' + files[tui_event.LOADS][1:]}),
                            ('a key less', {tui_event.LOADS: json.dumps({**witness, 'loads': [{'burst': 1}]}).encode()}),
                            ('a list', {tui_event.LOADS: b'[]'})):
            with self.subTest(why):
                self.assertIsNone(tui_event.read(dict(files, **change)))
        self.assertIsNone(tui_event.read({}))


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
        got = tui_event.p95s(facts, witness)
        for size in SIZES:
            frames = [k * 30 * MS + 2 * MS for k in range(INPUTS)]
            waits = [min(f for f in frames if f - MS >= at) - at if at <= frames[-1] - MS else 6 * MS
                     for at in (t - FIRST_AT[size] for t in load[size])]
            self.assertEqual(got[size], dict(count=120, p95_ns=judge.p95([w + 3 * MS for w in waits])), size)
        self.assertEqual(tui_event.clause(facts, witness)['status'], 'FAIL')          # 120 events are no 1000
        # A model that is no observation gives no event at all.
        bad = tui_path.event_facts(derived(p[:-1], d))
        self.assertEqual((bad['events'], bad['frames'], bad['head']), ([], [], None))
        self.assertTrue(bad['invalid'])


if __name__ == '__main__':
    unittest.main()

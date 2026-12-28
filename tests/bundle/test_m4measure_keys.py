"""S3-A R5. Synthetic P1 streams, bound before judging. No release or live evidence."""
import hashlib
import itertools
import json
from pathlib import Path
import tempfile
import unittest
from unittest import mock

from test_m4measure_event import ATTEMPT, COUNT, HEAD, MS, RUN, SIZES, files_of, native, round_of
from test_m4measure_t10 import NONCE, every_25_ms, paced_run
from test_m4measure_tui import derived
import collect
import tui_event
import tui_path
import tui_round


def digest(value):
    return hashlib.sha256(json.dumps(value, ensure_ascii=False, separators=(',', ':')).encode()).hexdigest()


class Keys(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.model = derived(*paced_run({s: every_25_ms(s) for s in SIZES}))

    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix='t10s3k5-')))
        self.facts, self.w = round_of()
        self.w['stream']['execution'] = self.w['execution'] = collect.begin(self.root)['exec_id']
        self.plan = dict(project_id='p', spec_id='spec', spec_sha256='b' * 64, requirement='REQ-901', role_epoch=1)
        self.rows = self.w['rows']
        for i, r in enumerate(self.rows):
            n, k = i // COUNT + 1, i % COUNT + 1
            r['key'] = None
            if k % 3:
                start = k % 3 == 1
                r['key'] = dict(project_id='p', event_id=f'{ATTEMPT}/public-part/claude/{native(n, k)}/0',
                                task_id='r1-append', role_epoch=1, spec_id='spec', native_stream='claude',
                                block_id=f'{ATTEMPT}/public/claude/tool/toolu_m4_{n}_{k if start else k-1}',
                                stream='input' if start else 'output', complete=not start)
        self.control, self.answers, self.held = [self.plan], [], []
        self.decisions()
        self.acceptance()

    def bind(self, name):
        files, said = files_of(self.w)
        for label, values in [('control', self.control), ('answers', self.answers), ('review', self.held)]:
            files[f't10-{label}.jsonl'] = b''.join(json.dumps(v).encode() + b'\n' for v in values)
        return tui_event.bind(self.root, name, files, **said)

    def judge(self, name):
        with mock.patch.object(tui_path, 'event_facts', return_value=self.facts):
            clauses = tui_round.judged(self.model, dict(driver_exit=0), None, NONCE, tui_event.read(self.root, name))
        self.assertIn('keys', clauses.keys())
        return clauses['keys']

    def both(self):
        for r, e in zip((r for r in self.rows if r['seq'] > HEAD), self.facts['events'], strict=True):
            e['boundary'] = digest(list(r['key'].values())) if r['event'] in (
                'public.tool_started', 'public.tool_completed', 'decision.applied', 'candidate.accepted', 'task.accepted') else None

    def verdict(self, name='test'):
        self.both()
        self.bind(name)
        return self.judge(name)

    def test_tool_tail_both_sizes(self):
        got = self.verdict()
        self.assertEqual(got['status'], 'PASS', got)
        for size in SIZES:
            self.assertEqual(got['sizes'][size]['tools'], {'started': 434, 'completed': 433})

    def test_tool_pair_and_burst(self):
        row = next(r for r in self.rows if r['native'] == native(2, 2))
        row['key']['block_id'] = f'{ATTEMPT}/public/claude/tool/toolu_m4_1_1'
        got = self.verdict()
        self.assertEqual((got.get('reason'), got.get('code'), got.get('seq')),
                         ('KEY_EVENT_COUNT', 'TOOL', row['seq']), got)
        row['key']['block_id'] = f'{ATTEMPT}/public/claude/tool/toolu_m4_2_1'
        row['key']['complete'] = 1
        self.assertEqual(self.verdict('bool').get('code'), 'TOOL')

    def test_only_one_side_changed(self):
        self.both()
        self.bind('other')
        self.facts['events'][0]['boundary'] = '0' * 64
        self.assertEqual(self.judge('other').get('code'), 'CONTENT_MISMATCH')

    def test_bound_stream_order(self):
        self.both()
        self.bind('ordered')
        events = self.facts['events']
        events[3], events[4] = events[4], events[3]
        self.assertEqual(self.judge('ordered').get('code'), 'REORDERED')
        events[3], events[4] = events[4], events[3]
        events.insert(1, events[0])
        self.assertEqual(self.judge('ordered').get('code'), 'DUPLICATE')

    def test_replay_ignores_summary(self):
        self.both()
        self.bind('edited')
        here = self.root / 'm4/edited'
        stream = here / tui_event.STREAM
        stream.write_bytes(stream.read_bytes().replace(b'toolu_m4_1_1"', b'toolu_m4_2_1"', 1))
        path = here / 'record.json'
        summary = json.loads(path.read_bytes())
        summary['record']['keys'] = {'status': 'PASS'}
        path.write_text(json.dumps(summary))
        self.assertEqual(self.judge('edited').get('code'), 'NO_WITNESS')

    def insert(self, after, kind, **key):
        """Use a reserved gap for an intervening event without changing a marker's slot."""
        previous = self.rows[after]
        seq = previous['seq'] + 1
        entry = dict(seq=seq, run=RUN, event=kind, attempt=None, native=None, marker=None, bytes=600, sha256=f'{seq:064x}')
        at = previous['read_mono_ns'] + MS
        where = self.facts['events'].index(self.client(previous))
        self.facts['events'].insert(where + 1, dict(entry, since_mono_ns=at, by_mono_ns=at + MS))
        row = dict(entry, id=str(seq), read_mono_ns=at, key={'project_id': 'p', 'event_id': f'id-{seq}', **key}, text=None)
        self.rows.insert(after + 1, row)
        return row

    def client(self, row):
        return next(e for e in self.facts['events'] if e['seq'] == row['seq'])

    def decisions(self):
        for e, r in zip(self.facts['events'], self.rows, strict=True):
            e['seq'] = r['seq'] = r['seq'] * 100
            r['id'] = str(r['seq'])
        for f in self.facts['frames'][1:]:
            f['event_seq'] *= 100
        self.w['through'] = self.rows[-1]['seq']
        for n in [1, 2]:
            tag = f'P4STEER{n:04}'
            command = 'p4-' + tag
            iid = command + '/input'
            i = self.rows.index(next(r for r in self.rows if r['native'] == native(n, 100)))
            at = self.rows[i]['read_mono_ns']
            self.control.append(dict(command_id=command, run_id=RUN, revision=10+n, tag=tag, start=at, end=at+MS, status=202))
            self.insert(i, 'input.accepted', kind_input='STEER', command_id=command, input_id=iid)
            queued = self.insert(i+1, 'input.queued', kind_input='STEER', input_id=iid, target_role='commander', role_epoch=1)
            wake = f"r1/trigger/{queued['seq']}"
            task = wake + '/turn/1'
            attempt = task + '/attempt-1'
            mid = 't10-' + hashlib.sha256(attempt.encode()).hexdigest()[:20] + '-0'
            decision = attempt + '/' + mid
            self.insert(i+2, 'supervisor.allocated', input_id=iid, wake=wake, task_id=task, attempt_id=attempt,
                        role_epoch=1, run_revision=11+n, nonce_sha256=str(n)*64)
            self.answers.append(dict(input_id=iid, wake=wake, task_id=task, attempt_id=attempt, role_epoch=1, revision=11+n,
                                     nonce_sha256=str(n)*64, spec_sha256='b'*64, message_id=mid, at=at+3*MS))
            follow = 'r1-follow-' + tag
            self.insert(i+3, 'decision.applied', event_id=decision+'/applied', decision_id=decision, causation_id=wake,
                        action='create_tasks', tasks=[[follow, 'researcher', False, ['r1-append'], ['REQ-901']]])
            self.insert(i+4, 'plan.imported', decision_id=decision, tasks=[[follow, 'PENDING']])
        for i, r in enumerate(self.rows, 1):
            r['n'] = i

    def test_steer_one_wake(self):
        r = next(r for r in self.rows if r['event'] == 'decision.applied')
        r['key']['causation_id'] = 'r1/trigger/406'
        self.assertEqual(self.verdict().get('code'), 'DECISION')

    def test_steer_exactly_once(self):
        self.control.append(self.control[-1])
        self.assertEqual(self.verdict().get('code'), 'POST')

    def test_steer_must_land_before_last_marker(self):
        r = next(r for r in self.rows if r['event'] == 'decision.applied')
        r['event'] = self.client(r)['event'] = 'decision.rejected'
        got = self.verdict()
        self.assertEqual((got.get('reason'), got.get('code')), ('OBSERVATION_INVALID', 'STIMULUS_MISSED'))

    def test_steer_uses_current_nonce_epoch_and_import(self):
        for field, value in [('nonce_sha256', 'd'*64), ('role_epoch', True), ('revision', 99), ('spec_sha256', 'c'*64)]:
            old = self.answers[1][field]
            self.answers[1][field] = value
            self.assertEqual(self.verdict(field).get('code'), 'PROPOSAL')
            self.answers[1][field] = old
        next(r for r in self.rows if r['event'] == 'plan.imported')['key']['tasks'][0][1] = 'READY'
        self.assertEqual(self.verdict('effect').get('code'), 'EFFECT')

    def acceptance(self):
        candidate = 'CAND-' + 'a' * 64
        rid, join = candidate + '/round/1', candidate + '/join/1'
        prefix = []

        def before(kind, **key):
            seq = HEAD - 30 + len(prefix)
            prefix.append(dict(seq=seq, run=RUN, event=kind, attempt=None, native=None, marker=None, bytes=600,
                               sha256=f'{seq:064x}', id=str(seq), read_mono_ns=2_000_000_000 + seq,
                               key=dict(project_id='p', event_id=f'id-{seq}', **key), text=None))

        def report(role):
            return dict(round_id=rid, role=role, attempt_id=f'{rid}/task/{role}/attempt-1', status='PASS', state='CURRENT')

        before('spec.changed', spec_id='spec', spec_sha256='b'*64, spec_revision=1, cause='adopted')
        before('candidate.frozen', candidate_id=candidate, spec_sha256='b'*64)
        before('verification.round_opened', candidate_id=candidate, round_id=rid, source_task_ids=['r1-work'])
        for role, check in [('qa', 'independent-qa'), ('reviewer', 'independent-review')]:
            attempt = report(role)['attempt_id']
            before('verification.attempt_started', candidate_id=candidate, check_id=check, attempt_id=attempt)
            before('evidence.recorded', candidate_id=candidate, check_id='m4-check', attempt_id=attempt, outcome='PASS')
        before('verification.report', **report('qa'))
        self.w['stream']['path'] = '/v1/events?after=60'
        self.rows[:0] = prefix
        i = self.rows.index(next(r for r in self.rows if r['native'] == native(1, 20)))
        at = self.rows[i]['read_mono_ns']
        review = report('reviewer')
        self.release = dict(at=at, end=at+1, attempt_id=review['attempt_id'])
        self.control.insert(1, self.release)
        self.held = [dict(at=4_000_000_000, attempt_id=review['attempt_id']), dict(at=at+2, attempt_id=review['attempt_id'])]
        self.insert(i, 'verification.report', **review)
        self.insert(i+1, 'verification.round_closed', candidate_id=candidate, round_id=rid, **{'class': 'passable'})
        self.insert(i+2, 'verification.joined', event_id=join+'/joined', candidate_id=candidate, join_id=join,
                    outcome='accepted', rounds=[rid], tasks=['r1-work'])
        self.insert(i+3, 'candidate.accepted', event_id=candidate+'/accepted', candidate_id=candidate, join_id=join)
        self.insert(i+4, 'task.accepted', event_id=join+'/accepted/r1-work', candidate_id=candidate, join_id=join,
                    task_id='r1-work', by='runtime')
        for i, r in enumerate(self.rows, 1):
            r['n'] = i

    def move_after_tail(self, row):
        event = self.client(row)
        self.rows.remove(row)
        self.facts['events'].remove(event)
        last = next(r for r in self.rows if r['native'] == native(1, COUNT))
        seq, at = last['seq'] + 1, last['read_mono_ns'] + MS
        row.update(seq=seq, id=str(seq), read_mono_ns=at)
        event.update(seq=seq, since_mono_ns=at, by_mono_ns=at+MS)
        self.rows.insert(self.rows.index(last) + 1, row)
        self.facts['events'].insert(self.facts['events'].index(self.client(last)) + 1, event)
        for i, r in enumerate(self.rows, 1):
            r['n'] = i

    def test_runtime_join_only(self):
        task = next(r for r in self.rows if r['event'] == 'task.accepted')
        task['event'] = self.client(task)['event'] = 'input.accepted'
        self.assertEqual(self.verdict().get('code'), 'ACCEPTANCE')

    def test_join_not_stitched(self):
        task = next(r for r in self.rows if r['event'] == 'task.accepted')
        task['key']['candidate_id'] = 'CAND-'+'c'*64
        self.assertEqual(self.verdict().get('code'), 'ACCEPTANCE')
        task['key']['candidate_id'] = 'CAND-'+'a'*64
        self.move_after_tail(task)
        self.assertEqual(self.verdict('late').get('code'), 'ACCEPTANCE')

    def test_late_decision_is_no_sample(self):
        self.move_after_tail(next(r for r in self.rows if r['event'] == 'decision.applied'))
        self.assertEqual(self.verdict().get('code'), 'STIMULUS_MISSED')

    def test_provenance_of_join(self):
        for kind, field, value in [('verification.report', 'status', 'FAIL'), ('evidence.recorded', 'outcome', 'FAIL'),
                                   ('verification.round_closed', 'round_id', 'other'), ('candidate.frozen', 'spec_sha256', 'd'*64),
                                   ('verification.joined', 'tasks', ['r1-work', 'extra'])]:
            key = next(r['key'] for r in self.rows if r['event'] == kind)
            old = key[field]
            key[field] = value
            self.assertEqual(self.verdict(kind).get('status'), 'FAIL')
            key[field] = old
        self.held[-1]['at'] = self.release['at'] - 1
        self.assertEqual(self.verdict('early').get('code'), 'HOLD')

    def test_a_foreign_tool_inside_the_burst_also_counts(self):
        i = self.rows.index(next(r for r in self.rows if r['native'] == native(1, 88)))
        self.insert(i, 'public.tool_started', block_id='foreign')
        for i, r in enumerate(self.rows, 1):
            r['n'] = i
        self.assertEqual(self.verdict().get('code'), 'TOOL')

    def test_unanswered_steer_is_a_missed_stimulus(self):
        self.move_after_tail(next(r for r in self.rows if r['event'] == 'decision.applied'))
        self.answers.pop(0)
        got = self.verdict()
        self.assertEqual((got.get('reason'), got.get('code')), ('OBSERVATION_INVALID', 'STIMULUS_MISSED'))

    def test_release_clock_and_fields(self):
        self.release['end'] = self.release['at'] - 1
        self.assertEqual(self.verdict().get('code'), 'HOLD')
        self.release['end'] = self.release['at'] + 1
        self.control[-1]['extra'] = 'unrecognized'
        self.assertEqual(self.verdict('extra').get('code'), 'POST')

    def test_the_seal_covers_the_manifest(self):
        self.both()
        seal = self.bind('seal')
        self.assertIsInstance(seal, str)
        path = self.root / 'm4/seal/record.json'
        record = json.loads(path.read_bytes())
        record['record']['attempt'] = 'replaced'
        path.write_text(json.dumps(record))
        self.assertIn('refused', tui_event.read(self.root, 'seal', seal))

    def test_the_two_events_are_the_only_acceptance_of_this_join(self):
        task = next(r for r in self.rows if r['event'] == 'task.accepted')
        self.insert(self.rows.index(task), 'task.accepted', **task['key'])
        for i, r in enumerate(self.rows, 1):
            r['n'] = i
        self.assertEqual(self.verdict().get('code'), 'ACCEPTANCE')

    def numbered(self):
        for i, r in enumerate(self.rows, 1):
            r['n'] = i

    def again(self, kind, after, **over):
        """One more event of `kind` on both sides, right after the row `after`: the first one's key, but for `over`."""
        key = dict(next(r for r in self.rows if r['event'] == kind and r['seq'] > HEAD)['key'], **over)
        row = self.insert(self.rows.index(after), kind, **key)
        self.w['through'] = max(self.w['through'], row['seq'])
        self.numbered()
        return row

    def remove(self, row):
        self.facts['events'].remove(self.client(row))
        self.rows.remove(row)
        self.w['through'] = self.rows[-1]['seq']
        self.numbered()

    OTHERS = (('decision.applied', dict(event_id='other/applied', decision_id='other')), ('plan.imported', dict(decision_id='other')),
              ('input.accepted', dict(command_id='other', input_id='other/input')), ('supervisor.allocated', {}))

    def test_t10s3p4_r100_a_key_event_outside_the_bursts_is_counted_too(self):
        joined = 'CAND-' + 'a' * 64 + '/join/2'
        for at, last in (('between', 1), ('after', 2)):
            for kind, over in (*self.OTHERS, ('public.tool_started', {}), ('public.tool_completed', {}),
                               ('candidate.accepted', dict(event_id='other/accepted', candidate_id='CAND-' + 'c' * 64)),
                               ('task.accepted', dict(event_id=joined + '/accepted/r1-work', join_id=joined))):
                with self.subTest(at=at, kind=kind):
                    row = self.again(kind, next(r for r in self.rows if r['native'] == native(last, COUNT)), **over)
                    got = self.verdict(f'{at}-{kind}')
                    self.remove(row)
                    self.assertEqual((got['status'], got.get('reason'), got.get('code'), got.get('event')),
                                     ('FAIL', 'KEY_EVENT_COUNT', 'TOTAL', kind), got)
        self.assertEqual(self.verdict('none')['status'], 'PASS')

    def test_t10s3p4_r100_an_acceptance_before_the_first_marker_is_counted_too(self):
        first = next(r for r in self.rows if r['native'] == native(1, 1))
        for kind in ('candidate.accepted', 'task.accepted'):
            with self.subTest(kind):
                old = dict(next(r for r in self.rows if r['event'] == kind), seq=first['seq'] - 1, id=str(first['seq'] - 1),
                           read_mono_ns=first['read_mono_ns'] - 1, sha256='e' * 64)
                old['key'] = dict(old['key'], event_id='other', candidate_id='CAND-' + 'c' * 64)
                self.rows.insert(self.rows.index(first), old)
                self.facts['events'].insert(0, dict({k: v for k, v in old.items() if k not in ('n', 'id', 'read_mono_ns', 'key', 'text')},
                                                    since_mono_ns=old['read_mono_ns'], by_mono_ns=old['read_mono_ns'] + 1))
                self.numbered()
                got = self.verdict(kind)
                self.remove(old)
                self.assertEqual((got['status'], got.get('code'), got.get('event')), ('FAIL', 'TOTAL', kind), got)

    def test_t10s3p4_r101_a_second_one_inside_a_burst_is_no_exact_count(self):
        for n in (1, 2):
            for (kind, over), code in zip(self.OTHERS, ('DECISION', 'EFFECT', 'SUBMIT', 'WAKE'), strict=True):
                with self.subTest(size=n, kind=kind):
                    if kind == 'supervisor.allocated':
                        over = dict(input_id=f'p4-P4STEER{n:04}/input')
                    row = self.again(kind, next(r for r in self.rows if r['native'] == native(n, 200)), **over)
                    got = self.verdict(f'{n}-{kind}')
                    self.remove(row)
                    self.assertEqual((got['status'], got.get('reason'), got.get('code'), got.get('event'), got.get('count')),
                                     ('FAIL', 'KEY_EVENT_COUNT', code, kind, 2), got)

    def test_t10s3p4_r102_the_steer_is_sent_between_the_hundredth_marker_and_the_last(self):
        post, answer = self.control[-1], self.answers[1]
        hundredth, last = (next(r for r in self.rows if r['native'] == native(2, k))['read_mono_ns'] for k in (100, COUNT))
        was = dict(post)
        for name, start, end, code in (('too-early', hundredth - 1, was['end'], 'POST'), ('too-late', was['start'], last + 1, 'POST'),
                                       ('at-both-ends', hundredth, last, None)):
            with self.subTest(name):
                post.update(start=start, end=end)
                self.assertEqual(self.verdict(name).get('code'), code)
        self.assertGreater(answer['at'], hundredth)

    def test_t10s3p4_r103_the_round_reads_the_streams_record_by_its_seal(self):
        """What replaces the bound record between the round's bind and its read is refused by the digest the bind gave."""
        self.both()
        for replaced in (False, True):
            with self.subTest(replaced=replaced):
                root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix='t10s3k5-')))
                self.root, self.w['execution'] = root, collect.begin(root)['exec_id']
                self.w['stream']['execution'] = self.w['execution']
                seen, this = {}, mock.MagicMock(evidence=root, files={}, clauses={}, clocks={})
                this.seen = dict(driver_exit=0)
                this.judge.side_effect = lambda _model, _nonce, witness: seen.update(witness)
                chain = mock.MagicMock()
                chain.witness.side_effect = lambda _evidence, name: self.bind(name)

                def bound(*_args):
                    path = root / 'm4' / tui_round.EVENTS / 'record.json'
                    if replaced:
                        record = json.loads(path.read_bytes())
                        record['record']['attempt'] = 'replaced'
                        path.write_text(json.dumps(record))
                    return dict(valid=True)
                with mock.patch.object(tui_round, 'tui_detach'), mock.patch.object(tui_round, 'tui_windows'), \
                        mock.patch.object(tui_round, 'drive'), mock.patch.object(tui_round, '_process'), \
                        mock.patch.object(tui_round.tui_setup, 'check'), mock.patch.object(tui_path, 'block_expectations'), \
                        mock.patch.object(tui_path, 'read_run'), mock.patch.object(tui_round.tui_bind, 'bind_run', side_effect=bound):
                    tui_round._session(this, chain, None)
                self.assertEqual(seen.get('refused'), 'record.json: ValueError: manifest changed' if replaced else None)

    def test_foreign_project_and_early_release(self):
        task = next(r for r in self.rows if r['event'] == 'task.accepted')
        task['key']['project_id'] = 'foreign'
        self.assertEqual(self.verdict().get('code'), 'FOREIGN')
        task['key']['project_id'] = 'p'
        self.release['at'] = self.held[0]['at'] + 1
        self.assertEqual(self.verdict('early').get('code'), 'HOLD')

    def test_full_synthetic_stream_through_the_sealed_proxy_model(self):
        from test_m4measure_tui import DriverLog, ProxyLog, S
        from test_m4measure_event import STARTS
        self.both()
        p, d = ProxyLog(), DriverLog()
        d.attach()
        c = p.conn(1250 * MS)
        p.response(p.request(c, '/v1/runs/r1'), 1260 * MS, body=40, watermark=HEAD)
        p.close(c, 1270 * MS)
        c = p.conn(1400 * MS)
        stream = p.response(p.request(c, f'/v1/events?run_id=r1&after={HEAD}'), 1410 * MS, media='sse', end=False)
        for e in self.facts['events']:
            p.event(stream, str(e['seq']), e['by_mono_ns'], data=e['bytes'], sha256=e['sha256'], **{
                k: e[k] for k in ('run', 'attempt', 'event', 'native', 'boundary')},
                    marker=list(e['marker']) if e['marker'] else None)
        for size in SIZES:
            if size != SIZES[0]:
                d.phase(size, STARTS[size] - S)
                d.key('resize', '>', STARTS[size] - 900 * MS)
            d.key('paced_scope', '>', STARTS[size])
            last = next(r['seq'] for r in self.rows if r['native'] == native(SIZES.index(size) + 1, COUNT))
            d.chunk(STARTS[size] + 33 * S)
            d.frame(d.phase_line, '>', event=last)
            d.end_phase(d.t + 350 * MS)
        d.exit_at = d.t + 100 * MS
        p.end(d.exit_at + 200 * MS, open_conns=(c,))
        d.finish(p.t)
        model = derived(p.lines, d.lines)
        self.assertEqual(model.invalid, ())
        self.bind('whole')
        got = tui_round.judged(model, dict(driver_exit=0), None, NONCE, tui_event.read(self.root, 'whole'))['keys']
        self.assertEqual(got['status'], 'PASS', got)
        self.assertEqual([got['sizes'][s]['accepted'] for s in SIZES], [2, 0])
        self.assertEqual(got['joins'], 1)


class Stimuli(unittest.TestCase):
    def test_diagnostic_cannot_release_the_appender_barrier(self):
        from test_m4measure_tui_round import APPENDER_ATTEMPT, RUN, chain_of
        from owned import Owned
        with Owned('keys') as ledger:
            chain, host, _ = chain_of(self, ledger)
            host.start_run('host')
            ready = host.events.pop()
            host.add('public.diagnostic', {}, APPENDER_ATTEMPT)
            chain.run_id, chain.events = RUN, host.events
            chain.fixture_rows = lambda _name: [dict(attempt_id=APPENDER_ATTEMPT)]
            wait = chain.wait

            def observe(step, what, probe, *args):
                if what == "the appender's message":
                    self.assertFalse(probe(), 'the diagnostic came before the message')
                    chain.events.append(ready)
                return wait(step, what, probe, *args)

            chain.wait = observe
            chain.block()

    def test_refused_steer_is_not_retried_and_the_reviewer_is_released_on_cancel(self):
        from test_m4measure_tui_round import chain_of
        from owned import Owned
        import tui_setup
        with Owned('keys') as ledger:
            chain, _, _ = chain_of(self, ledger)
            chain.agent.mkdir(parents=True)
            chain.hold_review()
            chain.run_id = RUN
            chain.snapshot = lambda _run: dict(revision=1)
            chain.http = mock.Mock(return_value=(409, {}))
            with self.assertRaises(tui_setup.setup.StepFailed):
                chain.steer(1)
            chain.http.assert_called_once()
            self.assertTrue((chain.agent / 'review.hold').is_file())
        self.assertTrue(ledger.ended())
        self.assertFalse((chain.agent / 'review.hold').exists())

    def test_reviewer_timeout_does_not_return_a_report(self):
        from test_m4measure_tui_round import fixture
        agent = fixture('t10_claude.py')
        agent.REQUIREMENT = 'REQ-901'
        agent.base = mock.Mock(ROOT=Path(self.enterContext(tempfile.TemporaryDirectory(prefix='t10s3k5-'))))
        (agent.base.ROOT / 'review.hold').touch()
        agent.os = mock.Mock(environ={'HOH_RUN_CHECK': 'check'})
        agent.subprocess = mock.Mock()
        agent.subprocess.run.return_value.returncode = 0
        agent.time = mock.Mock()
        agent.time.monotonic.side_effect = [1, 1202]
        with self.assertRaisesRegex(SystemExit, 'review release deadline'):
            agent.verify('reviewer', dict(attempt_id='review'), '')
        agent.base.record.assert_called_once()
        agent.base.result.assert_not_called()

    def test_only_the_current_input_gets_an_answer(self):
        from test_m4measure_tui_round import fixture
        agent = fixture('t10_claude.py')
        agent.REQUIREMENT = 'REQ-901'
        agent.base = mock.Mock(ROOT=Path(self.enterContext(tempfile.TemporaryDirectory(prefix='t10s3k5-'))))
        agent.keys = True
        wake = dict(run_id=RUN, task_id='t', attempt_id='a', nonce='test', causation_id='r1/trigger/12',
                    expected_revision='11', role_epoch='1', **{'Run 状态': 'RUNNING'})

        def answer(question):
            prompt = 'spec_sha256：' + 'b'*64 + '\n本次唤醒要回答的问题：' + question + '\n# Facts\nP4STEER0002'
            return [json.loads(line)['message']['payload'] for line in agent.decisions(prompt, wake).splitlines()
                    if line.startswith('{')]

        self.assertEqual(answer('release_request'), [])
        self.assertEqual(answer('用户输入 "p4-P4STEER0001/input"（"STEER"）：\nP4STEER0002'), [])
        got = answer('用户输入 "p4-P4STEER0001/input"（"STEER"）：\nP4STEER0001')
        self.assertEqual(len(got), 1)
        self.assertEqual(got[0]['kind'], 'create_tasks')
        [task] = got[0]['plan']['tasks']
        self.assertEqual((task['task_id'], task['depends_on']), ('r1-follow-P4STEER0001', ['r1-append']))
        self.assertEqual(agent.base.record.call_count, 1)
        # The slow client's STEER: one Task that waits for nothing, and no row among the measured bursts' answers.
        [got] = answer('用户输入 "p4-P4STEER0003/input"（"STEER"）：\nP4STEER0003')
        self.assertEqual([(t['task_id'], t['role'], t['writer'], t['depends_on']) for t in got['plan']['tasks']],
                         [('r1-slow', 'researcher', False, [])])
        self.assertEqual(agent.base.record.call_count, 1)

    def test_the_slow_tasks_load_has_names_and_bytes_of_its_own(self):
        from test_m4measure_tui_round import fixture
        agent = fixture('t10_claude.py')
        root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix='t10s3p5-')))
        ran, results = [], []
        ident = dict(run_id=RUN, task_id=RUN + '-slow', attempt_id='slow', role='researcher')
        agent.base = mock.Mock(ROOT=root, M4_MEASURE='/b/m4_measure', SESSION='s', section=lambda *_a: ident)
        agent.base.record.side_effect = lambda name, row: (root / name).write_text(json.dumps(row))
        agent.base.result.side_effect = results.append
        agent.original_turn = lambda _prompt: None
        agent.subprocess = mock.Mock(DEVNULL=None)
        agent.subprocess.run.side_effect = lambda argv, **_kw: ran.append(argv) or mock.Mock(returncode=0)
        agent.sys, agent.time = mock.Mock(), mock.Mock()
        agent.time.monotonic.side_effect = itertools.count(0, 100)
        (root / 't10-slow-burst').write_text(json.dumps(dict(events=10_000, rate=100, bytes=8192)))
        self.assertIsInstance(agent.turn('p'), str)
        self.assertEqual(json.loads((root / 't10-slow-ready.jsonl').read_text()), {k: v for k, v in ident.items() if k != 'role'})
        self.assertFalse((root / 't10-append.jsonl').exists())
        says = lambda name: ran[-1][ran[-1].index(name) + 1]
        self.assertEqual([says(o) for o in ('--load-id', '--rate', '--count', '--bytes', '--record', '--release', '--ledger')], [
            '3', '100', '10000', '8192', *(str(root / f't10-slow.{e}') for e in ('jsonl', 'release', 'json'))])
        self.assertEqual((json.loads(says('--ident'))['burst'], results), (3, [ident]))
        # A measured burst: 64 bytes where its load names none, its own names as before.
        agent.burst(2, dict(events=1300, rate=40), ident)
        self.assertEqual([says(o) for o in ('--load-id', '--bytes', '--record', '--release', '--ledger')], [
            '2', '64', *(str(root / f't10-load{e}') for e in ('.jsonl', '-2.release', '-2.json'))])

    def test_release_and_steer_are_once_per_barrier_even_when_markers_arrive_together(self):
        from test_m4measure_tui_round import chain_of
        from owned import Owned
        with Owned('keys') as ledger:
            chain, _, _ = chain_of(self, ledger)
            chain.agent.mkdir(parents=True)
            chain.keys = True
            chain.run_id = RUN
            chain.reviewer = 'review-attempt'
            chain.hold_review()
            sent = []
            chain.snapshot = lambda run: dict(revision=10)
            chain.http = lambda method, path, body: sent.append((method, path, body)) or (
                202, dict(command_id=body['command_id'], run_id=body['run_id'], revision=11, status='ACCEPTED'))
            for n in (1, 2):
                root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix='t10s3k5-')))
                size = SIZES[n-1]
                (root / f'burst-{size}.json').write_text(json.dumps(dict(size=size, events=400, rate=40)))
                chain.ask_burst = mock.Mock()
                chain.loaded = mock.Mock(side_effect=[5, 105, 105, 205, 405])
                tui_round.burst(chain, root, size, n, root/'done', dict(bursts=[]))
                self.assertFalse((chain.agent / 'review.hold').exists())
                self.assertTrue((root / f'burst-{size}.off').exists())
            self.assertEqual(len(sent), 2)
            for n, (method, path, command) in enumerate(sent, 1):
                tag = f'P4STEER{n:04}'
                self.assertEqual((method, path), ('POST', '/v1/commands'))
                self.assertEqual(command, dict(schema_version='1.0', command_id='p4-'+tag, idempotency_key='p4-'+tag,
                                              run_id=RUN, expected_revision=10, kind='SendInput',
                                              payload=dict(text=tag, target_role='commander', input_kind='STEER')))
        self.assertTrue(ledger.ended())

    def test_cleanup_before_release_and_after_partial_git_setup(self):
        from test_m4measure_tui_round import chain_of
        from owned import Owned
        for release in (True, False):
            with Owned('keys') as ledger:
                chain, _, _ = chain_of(self, ledger)
                chain.agent.mkdir(parents=True)
                chain.hold_review()
                hold = chain.agent / 'review.hold'
                self.assertTrue(hold.is_file())
                if release:
                    chain.reviewer = 'review-attempt'
                    chain.release_review()
                    self.assertFalse(hold.exists())
                chain.command = mock.Mock(side_effect=OSError('index failed'))
                with self.assertRaises(OSError):
                    chain.fixture_git()
            self.assertTrue(ledger.ended())
            self.assertFalse(hold.exists())
            self.assertEqual([p.name for p in chain.project.iterdir()], ['.hoh'])

    def test_never_takes_an_existing_git_directory_or_hold(self):
        from test_m4measure_tui_round import chain_of
        from owned import Owned
        import tui_setup
        with Owned('keys') as ledger:
            chain, _, _ = chain_of(self, ledger)
            chain.agent.mkdir(parents=True)
            other = chain.project / '.git'
            other.mkdir()
            hold = chain.agent / 'review.hold'
            hold.write_text('other')
            with self.assertRaises(tui_setup.setup.StepFailed):
                chain.fixture_git()
            with self.assertRaises(FileExistsError):
                chain.hold_review()
        self.assertTrue(other.is_dir())
        self.assertEqual(hold.read_text(), 'other')


if __name__ == '__main__':
    unittest.main()

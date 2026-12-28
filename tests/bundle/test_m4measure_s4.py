"""M4-T10 S4. Synthetic controls and faults for the TUI round and its integration rows, never release evidence."""
import hashlib
import json
from pathlib import Path
from types import SimpleNamespace
import unittest
from unittest import mock

import test_m4measure_event as events
import test_m4measure_t10 as t10
from test_m4measure_perturb import transition
from test_m4measure_tui import MS, S, cache, page
from test_m4measure_tui_round import fixture
import test_m4measure
from test_m4measure import T10_A1, T10_A2, T10_C, T10_DEBUG, T10_RELEASE, block_evaluation, compared_reference, t10_names
import collect
import derive
import setup
import tui_event
import tui_judge
import tui_round
import tui_setup


def session(before=events.head_read):
    return t10.paced_run({s: t10.every_25_ms(s) for s in t10.SIZES}, before=before)


def judged(logs, witness=None):
    model = t10.model(*logs)
    assert not model.invalid, model.invalid
    return tui_round.judged(model, dict(driver_exit=0), None, t10.NONCE, witness)


class Tui(unittest.TestCase):
    def test_resize_does_not_take_a_burst_number(self):
        agent = fixture('t10_claude.py')
        files = {'t10-burst-1', 't10-resize', 't10-burst-2', 't10-append-end'}
        agent.base = SimpleNamespace(ROOT=Path('.'), SESSION='s', record=lambda *_: None, result=lambda *_: None,
                                     section=lambda *_: dict(role='researcher', attempt_id='a', run_id='r'))
        agent.original_turn = lambda _: None
        sent = []
        with mock.patch.object(Path, 'exists', lambda p: p.name in files), \
                mock.patch.object(Path, 'read_text', return_value='{}'), \
                mock.patch.object(agent, 'burst', lambda n, *_: sent.append(n)), \
                mock.patch('builtins.print', lambda line, **_: sent.append(json.loads(line)['uuid'])), \
                mock.patch.object(agent.time, 'monotonic_ns', return_value=0), \
                mock.patch.object(agent.time, 'sleep') as sleep:
            agent.turn('p')
        self.assertEqual(sent[1:], [1, *(f'00000001-0000-4000-8000-{i:012}' for i in range(1, 41)), 2])
        self.assertIn(mock.call(0.975), sleep.call_args_list)

    def test_resize_has_its_own_messages_on_both_streams_and_both_sides(self):
        def check(times, drop=None):
            loads = {s: [t10.FIRST_AT[s] + i * 2 * MS for i in range(1000)] for s in t10.SIZES}
            proxy, driver, witness, extra = transition(loads, times, events.head_read)
            if drop == 'reader':
                del witness['rows'][1010]
            if drop == 'client':
                extra[10]['native'] = None
            with mock.patch.object(tui_event, 'load_of', return_value=dict(events.MARKED, events=1000)):
                return judged((proxy, driver), witness)['event']
        times = [(7900 + 25 * n) * MS for n in range(40)]      # resize at 8810 ms, answered at 8830
        good = check(times)
        self.assertEqual(good['status'], 'PASS', good)
        self.assertEqual({s: r['count'] for s, r in good['sizes'].items()}, dict.fromkeys(t10.SIZES, 1000))
        gap = [t - 300 * MS if t <= 8810 * MS else t for t in times]
        # Losing the first message leaves the resize bracketed. Count and coverage must each stand on their own.
        for bad, drop in [(times[1:], None), (times[:-1], None), (gap, None), ([t - 60 * MS for t in times], None),
                          ([(8840 + i * 2) * MS for i in range(40)], None), (times, 'reader'), (times, 'client')]:
            with self.subTest(drop=drop, first=bad[0], count=len(bad)):
                self.assertEqual(check(bad, drop)['status'], 'FAIL')
        self.assertEqual(good.get('resize', {}).get('messages'), 40)

    def test_scroll_span_excludes_edits_and_reaches(self):
        def span(ns):
            p, d = t10.block_run()
            # Keep both directions of the narrow scroll. The wide scroll ends exactly ns after the first.
            start = next(r['mono_ns'] for r in d if r.get('key') == 'paced_page')
            wide = t10.BlockLog()
            wide.lines = d[:next(i for i, r in enumerate(d) if r['kind'] == 'settle' and r['mono_ns'] >= 8 * S) + 1]
            wide.child = next(r['seq'] for r in d if r['kind'] == 'child')
            wide.offset = max(r['offset'] for r in d if r['kind'] == 'out')
            wide.t = wide.lines[-1]['mono_ns']
            wide.phase('180x40', start + ns - 300 * MS)
            wide.key('resize', '>', start + ns - 290 * MS)
            wide.key('paced_page', 'page on', start + ns - 30 * MS)
            wide.key('paced_page', 'page back', start + ns)
            wide.key('paced_type', 'x', start + ns + 30 * MS)
            wide.end_phase(wide.t + 350 * MS)
            wide.exit_at = wide.t + 100 * MS
            for r in p:
                if r['mono_ns'] >= 9 * S:
                    r['mono_ns'] += wide.exit_at - 9 * S
            wide.finish(p[-1]['mono_ns'])
            return judged((p, wide.lines))['anchors']
        self.assertEqual(span(60 * S)['status'], 'PASS')
        self.assertEqual(span(60 * S - 1)['status'], 'FAIL')

    def test_block_requires_every_served_part_and_the_generated_whole(self):
        chain = object.__new__(tui_setup.CloneChain)
        data = [bytes([i]) * tui_setup.PART for i in range(6)]
        chain.size = len(data) * tui_setup.PART
        chain.producer = dict(bytes=chain.size, sha256=hashlib.sha256(b''.join(data)).hexdigest())
        chain.artifact = data.__getitem__
        chain.facts = dict(block={})
        chain.parts = []
        for i, raw in enumerate(data):
            ref = dict(artifact_id=i, sha256=hashlib.sha256(raw).hexdigest(), bytes=len(raw))
            chain.parts.append(dict(seq=i + 1, payload=dict(sha256=ref['sha256'], complete=i == len(data) - 1, refs=[ref])))
        with mock.patch.object(tui_round, 'attach'):
            def drive():
                tui_round.drive(chain, Path('.'), {}, None, {}, {})
            drive()
            data[1] = data[2]      # first, middle and last are unchanged
            with self.assertRaises(setup.StepFailed):
                drive()
            part = chain.parts[1]['payload']
            part['refs'][0]['sha256'] = part['sha256'] = hashlib.sha256(data[1]).hexdigest()
            with self.assertRaises(setup.StepFailed):
                drive()

    def test_search_beside_two_pages_counts_at_their_endpoint(self):
        facts = cache()
        search = page('other', 40 * MS + 1, 55 * MS, path='/v1/artifacts/a/search?q=x')
        facts['requests'].append(search)
        self.assertEqual(tui_judge.cache_clause(facts)['status'], 'PASS')
        search['start_mono_ns'] -= 1
        self.assertEqual(tui_judge.cache_clause(facts)['status'], 'FAIL')

    def test_an_inputs_page_beside_two_pages_counts(self):
        # T10S4B-R-100: a page of the Run's inputs is a page request too.
        facts = cache()
        other = page('other', 40 * MS, 55 * MS, path='/v1/runs/r/inputs?limit=100')
        facts['requests'].append(other)
        self.assertEqual(tui_judge.cache_clause(facts)['status'], 'FAIL')
        other['path'] = '/v1/runs/r/inputs-of-another-kind'
        self.assertEqual(tui_judge.cache_clause(facts)['status'], 'PASS')

    def test_a_measured_tui_command_attempt_fails_even_if_refused(self):
        def submit(p, d):
            events.head_read(p, d)
            c = p.conn(1280 * MS)
            r = p.request(c, '/v1/commands', method='POST', command=('SendInput', 'alien'))
            p.response(r, 1300 * MS, status=409)
            p.close(c)
        # This short journal has the full command path but 40 paced keys, so isolate the timing decision.
        with mock.patch.object(t10.tui_path, 'input_verdict', return_value=dict(status='PASS')):
            self.assertEqual(judged(session())['input']['status'], 'PASS')
            self.assertEqual(judged(session(submit))['input']['status'], 'FAIL')


class Rows(unittest.TestCase):
    """Hand-built A/B records. Only T05 and the independent SSE decisions are stand-ins at the collector boundary."""

    def setUp(self):
        from test_m4measure_bound import Run
        self.runlog = Run(self, logs=t10.block_run())
        self.ev = self.runlog.ev
        binding = self.runlog.bind('tui-block-1')
        self.assertTrue(binding['valid'])
        self.debug, self.sse = test_m4measure.S0DeriveUnchanged().inputs()
        self.debug = [r for r in self.debug if r['test_id'] not in T10_DEBUG] + [
            derive.row(t, name, 'PASS') for t, names in T10_DEBUG.items() for name in names]
        self.expected = dict.fromkeys(t10_names(), 'PASS')
        self.gate = dict(gate=True, mode='gate')
        for name, values in [('reference', compared_reference()), ('teardown', dict(ok=True)),
                             ('admission', dict(ok=True, verdict=dict(status='OK'))), ('t05', {})]:
            collect.subrecord(self.ev, name, dict(values, **self.gate), [])
        for stage in ('debug_integration', 'release_build', 'fixture_verify', 'backfill', 'measure'):
            self.bound(f'phases/{stage}.json', phase=stage, status='PASS')
        clones = []
        for c in ('backfill-normal', 'backfill-kill'):
            name = f'backfill/{c}.json'
            clones.append(name)
            self.bound(name, backfill=dict(inputs=self.ref(self.file(f'backfill/{c}-inputs.json'))))
        fixture = ['fixture/' + n for n in ('manifest.json', 'listing-1.jsonl', 'listing-2.jsonl', 'readback.stdout',
                                            'backfill-normal-integrity.stdout', 'backfill-kill-integrity.stdout')]
        self.sub('fixture', dict(status='PASS', mismatches=[], clauses={'old_binary': dict(status='PASS')}),
                 fixture + ['fixture/old-binary.stdout', 'fixture/old-binary.stderr'])
        self.bound('fixture.json', fixture=dict(record=self.ref('fixture/record.json')))
        clauses = {c: dict(status='PASS') for c in ('fixture', 'rebuild_control', 'query_p95', 'paging', 'explain', 'decoded')}
        clauses['backfill'] = dict(status='NOT_RUN', reason='SOURCE_MISSING')
        sources = self.sources('fixture.json', 'fixture/record.json', 'phases/fixture_verify.json', *fixture, *clones)
        self.sub('scale', dict(failures=[], clauses=clauses, sources=sources),
                 [f'scale/{n}.json' for n in ('rebuild', 'control-readback', 'children', 'query-samples', 'pages',
                                              'errors', 'inputs', 'explain', 'reference-seqs', 'probe', 'decoded')])
        self.late()
        enospc = {k: dict(status='PASS', reason=None, failures=[])
                  for k in ('range', 'low_space', 'rotation', 'log_failure', 'reference')}
        self.sub('enospc', dict(enospc, status='PASS', failures=[], not_observed=[]), ['enospc/inputs.json'])
        self.link_enospc()
        import slow_judge, tui_detach, tui_event, tui_keys, tui_windows
        event_files = (tui_event.STREAM, tui_event.LOADS, tui_event.PROCS, *tui_keys.FILES, 't10-load-1.json', 't10-load-2.json')
        support = {'tui-block-events': event_files, 'tui-windows': tui_windows.FILES,
                   't10-slow': [f + '.gz' if f.endswith('.bin') else f for f in slow_judge.FILES]}
        for sub, names in support.items():
            self.sub(sub, {}, [sub + '/' + f for f in names], gate=False)
        raw = ('rss-facts.json', 'rss-ticks.jsonl', tui_detach.LOCKS, tui_detach.POLLER, tui_detach.SAID)
        seen = dict(binding=binding, events_sha256=self.ref('tui-block-events/record.json')['sha256'],
                    windows=self.ref('tui-windows/record.json'))
        self.file('tui-block/session.json', seen)
        record = dict(clauses={c: dict(status='PASS') for c in tui_judge.TUI_CLAUSES}, detach=dict(status='PASS'),
                      failures=[], clocks=dict.fromkeys(tui_judge.ROUND_CLOCK_SOURCES),
                      identities=dict.fromkeys(tui_judge.RECORD_IDENTITIES), seconds={})
        self.sub('tui-block', record, ['tui-block/session.json', *('tui-block/' + n for n in raw)])

    def file(self, rel, value=None):
        path = self.ev / 'm4' / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        if value is not None or not path.exists():
            path.write_text(json.dumps(value or {'data': rel}))
        return rel

    def bound(self, rel, **values):
        collect.bound_json(self.ev, self.ev / 'm4' / rel, values)

    def ref(self, rel):
        return dict(path='m4/' + rel, sha256=collect.sha256_file(self.ev / 'm4' / rel))

    def sources(self, *names):
        return {r['path']: r['sha256'] for r in map(self.ref, names)}

    def late(self):
        sources = self.sources('scale/record.json', 'phases/backfill.json', 'fixture.json', 'fixture/manifest.json',
                               'backfill/backfill-normal.json', 'backfill/backfill-kill.json')
        sources['.m4-run.json'] = collect.sha256_file(self.ev / '.m4-run.json')
        self.bound('scale/backfill-clause.json', clause=dict(status='PASS'), sources=sources)

    def link_enospc(self):
        field = dict(name='enospc', status='PASS', record=self.ref('enospc/record.json'))
        self.bound('backfill/phase.json', backfill_phase=dict(status='PASS', enospc_round=field))
        self.bound('phases/backfill.json', phase='backfill', status='PASS', backfill_record=self.ref('backfill/phase.json'))
        self.late()

    def sub(self, name, body, paths, gate=True):
        raw = [self.ev / 'm4' / self.file(p) for p in paths]
        collect.subrecord(self.ev, name, dict(body, gate=gate, mode='gate' if gate else 'component'), raw)

    def rows(self, *, debug=None, code=1):
        path = self.ev / 'test-results.jsonl'
        path.write_text(''.join(json.dumps(r) + '\n' for r in (self.debug if debug is None else debug)))
        with mock.patch.dict('os.environ', HOH_M4_LOCKS='component'), \
                mock.patch.object(collect, 'release_data', return_value=(self.sse, [], {})), \
                mock.patch('t05_round.validate', return_value=block_evaluation()):
            try:
                rc = collect.derive_files(self.ev, lambda _: None)
            except collect.CollectError:
                self.fail('an invalid T10 subcase must produce explicit failing rows')
        rows = [r for r in map(json.loads, path.read_text().splitlines()) if r['test_id'] in T10_DEBUG]
        keys = [(r['test_id'], r['name']) for r in rows if r['name'].startswith('m4_measure::test_')]
        self.assertEqual(keys, t10_names())
        self.assertEqual(rc, code, [r for r in rows if r['status'] == 'FAIL'][:2])
        return rows

    def failures(self):
        return {(r['test_id'], r['name'].split('[')[1][:-1]): json.loads(r['detail'])['reason'] for r in self.rows()
                if r['status'] == 'FAIL' and '[' in r['name']}

    def change(self, name, edit):
        rel = name if '/' in name else name + '/record.json'
        record = json.loads((self.ev / 'm4' / rel).read_text())
        edit(record)
        self.file(rel, record)

    def test_all_rows_are_named_once_and_pass_on_their_bound_decisions(self):
        for tid, names in T10_DEBUG.items():
            self.assertEqual(derive.REQUIRED[tid], dict(owner='M4-T10', debug=names, release=T10_RELEASE[tid]))
        rows = self.rows(code=0)
        self.assertEqual(len(rows), 35)
        self.assertEqual({(r['test_id'], r['name']): r['status'] for r in rows if '[' in r['name']}, self.expected)

    def test_exact_debug_once_and_only_a_debug_failure(self):
        for t, names in T10_DEBUG.items():
            for name in names:
                row = next(r for r in self.debug if r['name'] == name)
                left = [r for r in self.debug if r is not row]
                for replace in ([], [row, row], [dict(row, name='alien::' + name)], [dict(row, status='SKIPPED')],
                                [dict(row, status='FAIL')], [dict(row, status='UNKNOWN')]):
                    with self.subTest(name=name, variant=[r['status'] for r in replace]):
                        rows, rc = derive.derive(left + replace, self.sse, **test_m4measure.S0DeriveUnchanged.WRAPPED)
                        self.assertEqual(rc, 1)
                        bad = [r for r in rows if r['status'] == 'FAIL']
                        self.assertEqual({r['test_id'] for r in bad}, {t})
                        self.assertFalse(any('[' in r['name'] for r in bad))

    def test_each_nonpass_reaches_every_dependent_row(self):
        blocked = {
            'input': [(T10_C, 'input'), (T10_A2, 'input')], 'event': [(T10_C, 'event'), (T10_C, 'input')],
            'keys': [(T10_C, 'keys'), (T10_C, 'input')], 'windows': [(T10_C, 'windows')],
            'start_identity': [(T10_C, 'start_identity'), (T10_A2, 'input')], 'rss': [(T10_A2, 'rss')],
            'markers': [(T10_A2, 'markers'), (T10_A1, 'virtual')], 'anchors': [(T10_A2, 'anchors'), (T10_A1, 'virtual')],
            'cache': [(T10_A2, 'cache'), (T10_A1, 'virtual')], 'slow': [(T10_A1, 'slow')]}
        for clause, expected in blocked.items():
            with self.subTest(clause=clause):
                self.change('tui-block', lambda r: r['record']['clauses'].update({clause: dict(status='NOT_RUN', reason='CUT')}))
                self.assertEqual(self.failures(), dict.fromkeys(expected, 'CUT'))
                self.change('tui-block', lambda r: r['record']['clauses'].update({clause: dict(status='PASS')}))
        for c, pair in [('fixture', 'fixture'), ('paging', 'paging'), ('decoded', 'paging'), ('explain', 'explain'),
                        ('query_p95', 'query_p95'), ('rebuild_control', 'rebuild_control')]:
            with self.subTest(clause=c):
                self.change('scale', lambda r: r['record']['clauses'].update({c: dict(status='FAIL', reason='BAD')}))
                self.late()
                self.assertEqual(self.failures(), {(T10_A1, pair): 'BAD'})
                self.change('scale', lambda r: r['record']['clauses'].update({c: dict(status='PASS')}))
                self.late()
        for c, pair in [('low_space', 'disk'), ('range', 'range'), ('rotation', 'rotation'), ('log_failure', 'rotation'),
                        ('reference', 'reference')]:
            with self.subTest(clause=c):
                self.change('enospc', lambda r: r['record'][c].update(status='FAIL', reason='BAD'))
                self.link_enospc()
                self.assertEqual(self.failures(), {(T10_A1, pair): 'BAD'})
                self.change('enospc', lambda r: r['record'][c].update(status='PASS', reason=None))
                self.link_enospc()
        self.change('fixture', lambda r: r['record']['clauses']['old_binary'].update(status='FAIL', reason='BAD'))
        self.assertEqual(self.failures()[T10_A1, 'old_binary'], 'BAD')

    def test_late_backfill_and_both_compared_maps_are_required(self):
        self.change('scale/backfill-clause.json', lambda r: r['clause'].update(status='UNKNOWN'))
        self.assertIn((T10_A1, 'backfill'), self.failures())
        self.late()
        self.file('backfill/backfill-kill-inputs.json', {'changed': True})
        self.assertIn((T10_A1, 'backfill'), self.failures())

    def test_wrong_run_component_partial_extra_or_repeated_record_inputs_fail_closed(self):
        for sub, item in [('scale', (T10_A1, 'paging')), ('fixture', (T10_A1, 'old_binary')),
                          ('enospc', (T10_A1, 'disk')), ('tui-block', (T10_A2, 'rss'))]:
            rel = sub + '/record.json'
            path = self.ev / 'm4' / rel
            original = path.read_bytes()
            for edit in (lambda r: r.update(run={}), lambda r: r.update(files=[]),
                         lambda r: r['files'].append(r['files'][0]), lambda r: r['files'][0].update(sha256='0' * 64),
                         lambda r: r['record'].update(gate=False, mode='component'),
                         lambda r: r['record'].update({'mismatches' if sub == 'fixture' else 'failures': ['stopped']}),
                         lambda r: r['record'].get('clauses', r['record']).update(extra={'status': 'PASS'}),
                         lambda r: r['record'].get('clauses', r['record']).pop('rotation' if sub == 'enospc' else
                                                                        next(iter(r['record']['clauses'])))):
                with self.subTest(sub=sub, line=edit.__code__.co_firstlineno):
                    try:
                        self.change(sub, edit)
                        self.assertIn(item, self.failures())
                    finally:
                        path.write_bytes(original)

    def test_enospc_belongs_to_the_published_backfill_and_cannot_stand_alone(self):
        self.change('enospc', lambda r: r['record'].update(gate=False, mode='component'))
        self.assertIn((T10_A1, 'disk'), self.failures())  # stale inner digest
        self.link_enospc()                             # as enospc_round._write publishes it
        self.rows(code=0)
        self.change('backfill/phase.json', lambda r: r.update(other=True))
        self.assertIn((T10_A1, 'disk'), self.failures())  # stale outer digest
        self.bound('phases/backfill.json', phase='backfill', status='PASS')
        self.late()
        self.assertIn((T10_A1, 'disk'), self.failures())

    def test_a_nonempty_file_list_cannot_drop_an_input_of_the_round(self):
        for sub in ('tui-block', 't10-slow'):
            with self.subTest(sub=sub):
                path = self.ev / 'm4' / sub / 'record.json'
                original = path.read_bytes()
                try:
                    self.change(sub, lambda r: r['files'].pop())
                    self.assertIn((T10_A1, 'slow'), self.failures())
                finally:
                    path.write_bytes(original)

    def test_a_source_changed_after_the_final_backfill_clause(self):
        self.file('fixture/manifest.json', {'changed': True})
        failed = self.failures()
        for name in ('backfill', 'fixture', 'old_binary'):
            self.assertIn((T10_A1, name), failed)

    def test_an_unfinished_measure_or_a_duplicate_phase_cannot_supply_release_rows(self):
        for name, status in [('measure', 'UNKNOWN'), ('second', 'PASS')]:
            with self.subTest(name=name):
                self.bound(f'phases/{name}.json', phase='measure', status=status)
                self.assertEqual(len(self.failures()), 23)
                self.bound('phases/measure.json', phase='measure', status='PASS')

    def test_no_other_source_substitutes_for_a_missing_record(self):
        self.sse.append(dict(test_id=T10_A1, subscenario='enospc', path='range', status='PASS'))
        (self.ev / 'm4/enospc/record.json').unlink()
        self.assertIn((T10_A1, 'range'), self.failures())
        self.sse.pop()
        self.assertEqual(self.failures()[T10_A1, 'range'], 'SUBSCENARIO_MISSING')
        self.bound('phases/backfill.json', phase='backfill', status='FAIL', reason='PHASE_TIMEOUT')
        self.assertEqual(self.failures()[T10_A1, 'range'], 'PHASE_TIMEOUT')

    def test_admission_skips_passes_and_preserves_a_real_failure(self):
        self.change('admission', lambda r: r['record'].update(verdict=dict(status='NOISE', classes=['observation_gap'])))
        self.assertEqual({r['status'] for r in self.rows(code=78)}, {'SKIPPED'})
        self.change('tui-block', lambda r: r['record']['clauses']['rss'].update(status='FAIL', reason='RSS_LIMIT'))
        self.assertEqual(self.failures(), {(T10_A2, 'rss'): 'RSS_LIMIT'})

    def test_replay_still_has_to_be_bound_after_measure(self):
        marker = self.ev / 'm4/tui-block-1/driver-invalid.json'
        marker.write_text('refused')
        with self.assertRaises(derive.Unbound):
            derive.bound_replay(self.ev, 'tui-block-1')
        self.assertIn((T10_C, 'event'), self.failures())
        marker.unlink()
        self.rows(code=0)
        self.file('tui-block-events/event-stream.jsonl', dict(changed=True))
        self.assertIn((T10_C, 'event'), self.failures())


if __name__ == '__main__':
    unittest.main()

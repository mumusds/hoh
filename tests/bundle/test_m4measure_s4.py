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


if __name__ == '__main__':
    unittest.main()

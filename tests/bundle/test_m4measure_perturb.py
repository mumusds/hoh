"""M4-T10 S2-B r6 phase C (DC-T10S2B-OBS r6 A1.8, B7): the arithmetic of the perturbation A/B.

tui_perturb reads both arms with one reader of their live journals, holds each pair and size to A1.8's bounds, and gives no
Model: an off arm stays refused by every converter. The arms are run by crates/hoh-app/tests/m4measure_tui.rs."""
import json, shutil, subprocess, sys, tempfile, time, unittest
from pathlib import Path
from helpers import ROOT

sys.path.insert(0, str(ROOT / 'scripts/product/m4measure'))
import judge, tui_path, tui_perturb  # noqa: E402
from proc import start_time  # noqa: E402
from test_m4measure_tui import MS, edit, model, nth, valid_run  # noqa: E402


class T10S2BR6CPerturb(unittest.TestCase):
    def setUp(self):
        self.d = Path(tempfile.mkdtemp(prefix='m4t10s2b-ab-'))
        self.addCleanup(shutil.rmtree, self.d)

    def arm(self, arm, proxy=None, driver=None, inputs=2):
        """The facts of the synthetic run as `arm` left it."""
        p, d = valid_run()
        p, d = (edit(x, 'begin', capture=arm) for x in (proxy or p, driver or d))
        for name, lines in (('proxy.jsonl', p), ('driver.jsonl', d)):
            (self.d / name).write_text(''.join(json.dumps(line) + '\n' for line in lines))
        watch = {'ended_mono_ns': {'proxy': nth(p, 'swap_back')['mono_ns'] + 5 * MS,
                                   'driver': nth(d, 'proxy_exit')['mono_ns'] + 7 * MS},
                 'memory_peak_bytes': 1, 'rss_peak_bytes': {'proxy': 2, 'driver': 3}, 'loadavg': {}}
        return tui_perturb.facts(self.d, arm, watch, inputs)

    def test_s2b_r6c_both_arms_are_read_by_one_reader(self):
        on, off = self.arm('on'), self.arm('off')
        self.assertEqual(dict(on, capture='off'), off)
        self.assertEqual(on['write_out_ns'], {'proxy': 5 * MS, 'driver': 7 * MS})
        # The p95 is the converter's over the same run.
        m = model(*valid_run())
        for size in judge.TERMINAL_SIZES:
            mine = [s['latency_ns'] for s in tui_path.input_samples(m)['samples'] if s['size'] == size]
            self.assertEqual((on['sizes'][size]['p95_ns'], on['sizes'][size]['inputs']), (judge.p95(mine), len(mine)))
        # Two inputs 50 ms apart, the second one's effect `latency` after it.
        first = [s for s in tui_path.input_samples(m)['samples'] if s['size'] == '80x24']
        span = first[-1]['visible_mono_ns'] - first[0]['start_mono_ns']
        self.assertAlmostEqual(on['sizes']['80x24']['rate_per_s'], 2e9 / span)

    def test_s2b_r6c_an_arm_that_is_not_a_whole_run_is_unusable(self):
        p, d = valid_run()
        unconfirmed = [x for x in d if x['kind'] == 'check'][1]
        for what, call in {
                'another arm\'s journals': lambda: tui_perturb.facts(self.d, 'off', {}, 2) if self.arm('on') else None,
                'a driver that failed': lambda: self.arm('off', driver=edit(d, 'exit', status=1)),
                'a screen that left the expected state': lambda: self.arm('off', driver=[
                    dict(x, ok=False) if x['seq'] == unconfirmed['seq'] else x for x in d]),
                'too few inputs': lambda: self.arm('off', inputs=3),
                'a line the grammar refuses': lambda: self.arm('on', proxy=edit(p, 'stop', more=1))}.items():
            with self.subTest(case=what), self.assertRaises(tui_perturb.Unusable):
                call()

    def arms(self, p95=(0, 0), rate=(100.0, 100.0), at=0):
        """Three pairs at the bounds' inside, pair `at`'s 180x40 as given (on, off)."""
        out = []
        for k in range(3):
            for arm, p, r in zip(tui_perturb.ARMS, p95, rate):
                mine = (p, r) if k == at else (5, 100.0)
                out.append({'capture': arm, 'sizes': {'80x24': {'p95_ns': 5, 'rate_per_s': 100.0},
                                                      '180x40': dict(zip(('p95_ns', 'rate_per_s'), mine))}})
        return out

    def test_s2b_r6c_each_pair_and_size_is_held_to_both_bounds(self):
        for p95, rate, ok in (
                ((10 * MS, 0), (100.0, 100.0), True), ((10 * MS + 1, 0), (100.0, 100.0), False),
                ((0, 10 * MS), (100.0, 100.0), True), ((0, 10 * MS + 1), (100.0, 100.0), False),
                ((0, 0), (95.0, 100.0), True), ((0, 0), (94.9, 100.0), False), ((0, 0), (200.0, 100.0), True)):
            for at in range(3):
                with self.subTest(p95=p95, rate=rate, pair=at + 1):
                    got = tui_perturb.verdict(self.arms(p95, rate, at))
                    self.assertEqual(got['status'], 'WITHIN' if ok else 'OUTSIDE')
                    out = [(r['pair'], r['size']) for r in got['rows'] if not (r['p95_within'] and r['rate_within'])]
                    self.assertEqual(out, [] if ok else [(at + 1, '180x40')])
        self.assertEqual(got['bounds'], {'p95_diff_ns': 10 * MS, 'rate_drop': 0.05})

    def test_s2b_r6c_the_arms_run_in_the_declared_order(self):
        arms = self.arms()
        for what, wrong in {'two on arms first': [arms[0], arms[2], arms[1], *arms[3:]], 'a pair less': arms[:4],
                            'off first': [arms[1], arms[0], *arms[2:]]}.items():
            with self.subTest(order=what), self.assertRaises(tui_perturb.Unusable):
                tui_perturb.verdict(wrong)

    def test_s2b_r6c_the_watch_reads_peaks_and_ends(self):
        (self.d / 'memory.current').write_text('4096\n')
        mine = [subprocess.Popen(['sleep', s], stdin=subprocess.DEVNULL) for s in ('0.2', '0.4')]
        for p in mine:
            self.addCleanup(p.wait)
        before = time.clock_gettime_ns(time.CLOCK_MONOTONIC)
        watch = tui_perturb.Watch(self.d, {n: (p.pid, start_time(p.pid)) for n, p in zip(('driver', 'proxy'), mine)})
        watch.start()
        got = watch.result()
        self.assertEqual(got['memory_peak_bytes'], 4096)
        self.assertTrue(all(rss > 0 for rss in got['rss_peak_bytes'].values()), got)
        self.assertLess(before, got['ended_mono_ns']['driver'])
        self.assertLess(got['ended_mono_ns']['driver'], got['ended_mono_ns']['proxy'])


class T10S2CPerturb(unittest.TestCase):
    """The loaded A/B (S2-C): one arm's three scenarios from the live journals of its two runs, and their bounds. The logs
    are test_m4measure_t10.py's: 40 inputs a size, 30 ms apart, each seen after 2 ms, under an event every 25 ms."""

    def arm(self, capture='on', unpaced=None, session=None, inputs=40, logged=lambda at: at):
        import test_m4measure_t10 as t10

        def before(_p, d):
            d.key('reach_edge', '>', 2000 * MS, latency=30 * MS)
            d.sight('workspace', 'page', 'first')
        loads = {size: t10.every_25_ms(size) for size in t10.SIZES}
        # The second size's first unpaced input is its resize, 190 ms before the others.
        early = {size: [t - 250 * MS for t in load] for size, load in loads.items()}
        runs = dict(unpaced=t10.paced_run(unpaced or early, logged=logged),
                    session=t10.paced_run(session or loads, before=before, logged=logged))
        with tempfile.TemporaryDirectory(prefix='m4t10c2-') as parent:
            dirs, watches = {}, {}
            for name, (p, d) in runs.items():
                dirs[name] = Path(parent) / name
                dirs[name].mkdir()
                for producer, lines in (('proxy', p), ('driver', d)):
                    (dirs[name] / f'{producer}.jsonl').write_text(''.join(
                        json.dumps(line) + '\n' for line in edit(lines, 'begin', capture=capture)))
                watches[name] = dict(ended_mono_ns=dict(proxy=nth(p, 'swap_back')['mono_ns'] + MS,
                                                        driver=nth(d, 'proxy_exit')['mono_ns'] + MS),
                                     memory_peak_bytes=1, rss_peak_bytes=dict(proxy=2, driver=3), loadavg={})
            return tui_perturb.loaded_facts(dirs['unpaced'], dirs['session'], capture, watches, inputs)

    def test_s2c_perturbation_facts_of_the_loaded_scenario(self):
        import test_m4measure_t10 as t10
        on, off = self.arm('on'), self.arm('off')
        self.assertEqual(sorted(on), ['capture', 'event_p95', 'load', 'merge_windows', 'paced', 'paging', 'unpaced',
                                      'watched'])
        self.assertEqual({k: v for k, v in on.items() if k not in ('capture', 'watched')},
                         {k: v for k, v in off.items() if k not in ('capture', 'watched')})
        for size in judge.TERMINAL_SIZES:
            # 40 starts over 39 slots; the span of the unpaced figure ends at the last one's frame.
            self.assertEqual((on['paced'][size]['p95_ns'], on['paced'][size]['rate_hz']), (2 * MS, 33.333))
            self.assertEqual(on['paced'][size]['late_ns']['max'], 0)
        self.assertEqual((on['unpaced']['80x24']['inputs'], on['unpaced']['80x24']['p95_ns']), (40, 2 * MS))
        self.assertAlmostEqual(on['unpaced']['80x24']['rate_per_s'], 40 / 1.172)
        # A gap counts from the line before the earlier write (E7): one period longer than the 25 ms.
        self.assertEqual(on['load'], {run: dict.fromkeys(judge.TERMINAL_SIZES, 50 * MS) for run in ('unpaced', 'session')})
        # The one page (30 ms) and the attach to the first screen, one p95 over both.
        self.assertEqual((on['paging']['pages'], on['paging']['p95_ns']), (1, max(30 * MS, on['paging']['first_screen_ns'])))
        for key in ('event_p95', 'merge_windows'):
            self.assertEqual(on[key], dict(status='NOT_RUN', reason='S3-A'))
        # An arm whose inputs were not inside their load, or not all there, is no arm.
        whole = {size: t10.every_25_ms(size) for size in t10.SIZES}
        for why, change in (('a stalled load', dict(unpaced=dict(whole, **{'180x40': t10.stalled('180x40')}))),
                            ('a load that ends early', dict(session=dict(whole, **{'80x24': whole['80x24'][:20]}))),
                            ('one size', dict(session={'80x24': whole['80x24']})), ('too few', dict(inputs=41))):
            with self.subTest(why), self.assertRaises(tui_perturb.Unusable):
                self.arm(**change)

    def test_s2c_an_arm_whose_load_left_before_the_last_answer_is_no_arm(self):
        # E7 for the A/B too: the proxy writes first and logs after. The last event left 64 us before the last answer and its
        # lines come 1 us after it: by the lines' own times the load covers the inputs.
        import test_m4measure_t10 as t10
        answer = t10.FIRST_AT['180x40'] + 1172 * MS
        for run, lead in (('unpaced', 250 * MS), ('session', 0)):
            whole = {size: [t - lead for t in t10.every_25_ms(size)] for size in t10.SIZES}
            late = lambda at: at + 65_508  # noqa: E731
            self.arm(**{run: dict(whole, **{'180x40': whole['180x40'] + [answer + 90 * MS]})}, logged=late)
            whole['180x40'] = [t for t in whole['180x40'] if t < answer - MS] + [answer - 64_385]
            with self.subTest(run), self.assertRaisesRegex(tui_perturb.Unusable, 'LOAD_NOT_COVERING'):
                self.arm(**{run: whole}, logged=late)

    def test_s2c_each_loaded_scenario_is_held_to_its_own_bounds(self):
        from copy import deepcopy
        good = [self.arm('on'), self.arm('off')]
        got = tui_perturb.loaded_verdict(good * 3)
        self.assertEqual((got['status'], len(got['rows'])), ('WITHIN', 15))
        self.assertEqual(got['bounds'], dict(p95_diff_ns=10 * MS, rate_drop=0.05))
        self.assertEqual((got['event_p95']['status'], got['merge_windows']['status']), ('NOT_RUN', 'NOT_RUN'))
        half = {'rate_hz': good[0]['paced']['80x24']['rate_hz'] / 2}
        rate = good[0]['unpaced']['180x40']['rate_per_s']
        for scenario, size, change, ok in (
                ('paced', '80x24', dict(p95_ns=12 * MS), True), ('paced', '80x24', dict(p95_ns=12 * MS + 1), False),
                ('paced', '80x24', half, True),           # the schedule's rate: reported
                ('unpaced', '180x40', dict(p95_ns=12 * MS + 1), False),
                ('unpaced', '180x40', dict(rate_per_s=rate * 0.951), True),
                ('unpaced', '180x40', dict(rate_per_s=rate * 0.949), False),
                ('paging', None, dict(p95_ns=good[0]['paging']['p95_ns'] + 10 * MS), True),
                ('paging', None, dict(p95_ns=good[0]['paging']['p95_ns'] - 10 * MS - 1), False)):
            with self.subTest(scenario=scenario, change=change):
                arms = [deepcopy(a) for a in good * 3]
                (arms[2][scenario] if size is None else arms[2][scenario][size]).update(change)
                got = tui_perturb.loaded_verdict(arms)
                self.assertEqual(got['status'], 'WITHIN' if ok else 'OUTSIDE')
                out = [(r['pair'], r['scenario'], r['size']) for r in got['rows']
                       if not (r['p95_within'] and r.get('rate_within', True))]
                self.assertEqual(out, [] if ok else [(2, scenario, size)])

        def without(arms, *path):
            place = arms[0] = deepcopy(arms[0])
            for key in path[:-1]:
                place = place[key]
            del place[path[-1]]
            return arms
        for why, arms in (('a pair less', good * 2), ('off first', good[::-1] * 3), ('no paging', without(good * 3, 'paging')),
                          ('a size less', without(good * 3, 'paced', '180x40')),
                          ('no rate', without(good * 3, 'unpaced', '80x24', 'rate_per_s')),
                          ('no load', without(good * 3, 'load')), ('no load of a run', without(good * 3, 'load', 'session')),
                          *((f'no load of {size}', without(good * 3, 'load', run, size))
                            for run in ('unpaced', 'session') for size in ('80x24', '180x40')), ('no arms', [None] * 6)):
            with self.subTest(why), self.assertRaises(tui_perturb.Unusable):
                tui_perturb.loaded_verdict(arms)
        # Its load is the arm's own fact, held to the clause's bound; no pair is no comparison (S2C2-R-152).
        from tui_judge import MAX_LOAD_GAP_NS
        for gap, ok in ((MAX_LOAD_GAP_NS, True), (0, True), (MAX_LOAD_GAP_NS + 1, False), (-1, False), (None, False),
                        (True, False), (1.0, False)):
            for run, size in ((r, s) for r in ('unpaced', 'session') for s in ('80x24', '180x40')):
                with self.subTest(gap=gap, run=run, size=size):
                    arms = [deepcopy(a) for a in good * 3]
                    arms[3]['load'][run][size] = gap
                    if ok:
                        self.assertEqual(tui_perturb.loaded_verdict(arms)['status'], 'WITHIN')
                    else:
                        with self.assertRaises(tui_perturb.Unusable):
                            tui_perturb.loaded_verdict(arms)
        for pairs, arms in ((0, []), (-1, []), (False, []), (True, good), (None, []), (1.0, good), (1, tuple(good))):
            with self.subTest(pairs=pairs), self.assertRaises(tui_perturb.Unusable):
                tui_perturb.loaded_verdict(arms, pairs=pairs)


class T05Perturb(unittest.TestCase):
    def arm(self, capture, **options):
        from test_m4measure_t05 import block_logs
        p, d, plan = block_logs(**options)
        with tempfile.TemporaryDirectory(prefix='t05-perturb-') as parent:
            for name, rows in [('proxy', p), ('driver', d)]:
                rows[0]['capture'] = capture
                (Path(parent) / (name + '.jsonl')).write_text(''.join(json.dumps(r) + '\n' for r in rows))
            watch = dict(ended_mono_ns={'proxy': nth(p, 'swap_back')['mono_ns'] + MS,
                                        'driver': nth(d, 'proxy_exit')['mono_ns'] + 2 * MS},
                         memory_peak_bytes=100, rss_peak_bytes={'proxy': 20, 'driver': 30}, loadavg={})
            return tui_perturb.facts(Path(parent), capture, watch, 100, blocks=plan)

    def test_012_01_t05_perturbation_never_pools_kinds_or_pairs(self):
        from copy import deepcopy
        from test_m4measure_t05 import KINDS

        try:
            pair = [self.arm(arm) for arm in ('on', 'off')]
        except tui_perturb.Unusable as exc:
            self.fail(f'complete T05 arm with 100 openings per kind refused: {exc}')
        self.assertEqual(dict(pair[0], capture='off'), pair[1])
        self.assertEqual(set(pair[0]['kinds']), set(KINDS))
        for row in pair[0]['kinds'].values():
            self.assertEqual((row['inputs'], row['p95_ns']), (100, 10 * MS))
        self.assertEqual(pair[0]['write_out_ns'], {'proxy': MS, 'driver': 2 * MS})
        for diff, rate, outside in [(50 * MS, 95, False), (-50 * MS, 95, False),
                                    (50 * MS + 1, 100, True), (-50 * MS - 1, 100, True), (0, 94.999, True)]:
            arms = [deepcopy(a) for a in pair * 3]
            for i, (p95, speed) in enumerate([(60 * MS + diff, rate), (60 * MS, 100)]):
                arms[2+i]['kinds']['tool'].update(p95_ns=p95, rate_per_s=speed)
            got = tui_perturb.verdict(arms)
            self.assertEqual(got['status'], 'OUTSIDE' if outside else 'WITHIN')
            self.assertEqual([(r['pair'], r['kind']) for r in got['rows']
                              if not (r['p95_within'] and r['rate_within'])], [(2, 'tool')] if outside else [])
            self.assertEqual(len(got['rows']), 24)
        for bad in [pair * 2, pair[::-1] * 3, pair * 3 + pair[:1]]:
            with self.assertRaises(tui_perturb.Unusable):
                tui_perturb.verdict(bad)
        for field in ('kinds', 'rss_peak_bytes'):
            bad = deepcopy(pair)
            bad[0][field].pop(next(iter(bad[0][field])))
            with self.assertRaises(tui_perturb.Unusable):
                tui_perturb.verdict(bad * 3)
        bad = deepcopy(pair)
        bad[0]['kinds']['tool']['input_sha256'] = 'other'
        with self.assertRaises(tui_perturb.Unusable):
            tui_perturb.verdict(bad * 3)
        with self.assertRaises(tui_perturb.Unusable):
            self.arm('off', omit='diff')


if __name__ == '__main__':
    unittest.main()

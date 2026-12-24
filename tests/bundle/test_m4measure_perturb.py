"""M4-T10 S2-B r6 phase C (DC-T10S2B-OBS r6 A1.8, B7): the arithmetic of the perturbation A/B.

tui_perturb reads both arms with one reader of their live journals, checks paired p95 and per-size rate bounds, and gives no
Model: an off arm stays refused by every converter. The arms are run by crates/hoh-app/tests/m4measure_tui.rs."""
import json, math, random, shutil, statistics, subprocess, sys, tempfile, time, unittest
from pathlib import Path
from helpers import ROOT

sys.path.insert(0, str(ROOT / 'scripts/product/m4measure'))
import judge, tui_path, tui_perturb  # noqa: E402
from proc import start_time  # noqa: E402
from test_m4measure_tui import MS, edit, model, nth, valid_run  # noqa: E402


class B7Rate(unittest.TestCase):
    """DC-B7-RATE: the instrument's rate, per size, on TEST-015-05's inputs."""

    @staticmethod
    def noise(n):
        rng = random.Random(1505)
        xs = [rng.gauss(0, 1) for _ in range(n)]
        mean, sd = statistics.mean(xs), statistics.stdev(xs)
        return [(x - mean) * .07 / sd for x in xs]

    @staticmethod
    def sample(drops, alternate=True):
        arms = []
        for i, drop in enumerate(drops):
            order = ('off', 'on') if alternate and i % 2 else ('on', 'off')
            for capture in order:
                sizes = {size: dict(p95_ns=MS, rate_per_s=100.0) for size in judge.TERMINAL_SIZES}
                if capture == 'on':
                    sizes['180x40']['rate_per_s'] -= 100 * drop
                arms.append(dict(capture=capture, sizes=sizes))
        return arms

    def test_no_cost_seven_percent_noise(self):
        drops = self.noise(tui_perturb.QUIET_PAIRS)
        self.assertAlmostEqual(statistics.mean(drops), 0)
        self.assertAlmostEqual(statistics.stdev(drops), .07)
        self.assertGreater(max(drops), .05)
        got = tui_perturb.verdict(self.sample(drops))
        self.assertEqual(got['status'], 'WITHIN')

    def test_refuse_ababab(self):
        with self.assertRaises(tui_perturb.Unusable):
            tui_perturb.verdict(self.sample([0] * tui_perturb.QUIET_PAIRS, alternate=False))

    def test_b5_no_loaded_judgment_on_dependent_repeats(self):
        # B5 stops before a formal arm can be launched, even if all its measurements would be good.
        self.assertIsNone(tui_perturb.LOADED_REPEATS)
        with self.assertRaisesRegex(tui_perturb.Unusable, 'B5'):
            tui_perturb.loaded_verdict([])

    def test_one_sided_t_and_sample_sd(self):
        # One-sided 95% Student critical values (df 11, 23, 35, 47), rounded to 6 decimals.
        for n, t in [(12, 1.795885), (24, 1.713872), (36, 1.689572), (48, 1.677927)]:
            with self.subTest(n=n):
                xs = self.noise(n)
                got = tui_perturb.rate_bound(xs)
                self.assertAlmostEqual(got['t'], t, places=6)
                self.assertAlmostEqual(got['sd'], .07)
                self.assertAlmostEqual(got['upper'], t * .07 / math.sqrt(n))
                self.assertAlmostEqual(got['lower'], -got['upper'])
                self.assertEqual(got['n'], n)

    def test_exact_upper_and_strict_lower(self):
        for drop, expected in [(.05, 'WITHIN'), (math.nextafter(.05, 1), 'OUTSIDE')]:
            got = tui_perturb.rate_bound([drop] * 12)
            self.assertEqual((got['lower'], got['upper'], got['status']), (drop, drop, expected))

    def test_undecided_does_not_pass(self):
        n = tui_perturb.QUIET_PAIRS
        drops = [.05 + x for x in self.noise(n)]
        got = tui_perturb.verdict(self.sample(drops))
        self.assertEqual(got['status'], 'UNDECIDED')
        self.assertEqual(got['rates']['180x40']['status'], 'UNDECIDED')
        arms = self.sample(drops)
        arms[-1]['sizes']['80x24']['p95_ns'] += 10 * MS + 1
        self.assertEqual(tui_perturb.verdict(arms)['status'], 'OUTSIDE')

    def test_eight_percent_outside_only_one_size(self):
        n = tui_perturb.QUIET_PAIRS
        drops = [.08 + .7 * x for x in self.noise(n)]
        got = tui_perturb.verdict(self.sample(drops))
        self.assertEqual(got['status'], 'OUTSIDE')
        self.assertEqual(got['rates']['180x40']['status'], 'OUTSIDE')
        self.assertEqual(got['rates']['80x24']['status'], 'WITHIN')
        self.assertAlmostEqual(got['rates']['180x40']['mean'], .08)

    def test_hidden_cost_false_within(self):
        rng = random.Random(5515)
        trials = 2000
        for n in (12, 24, 36, 48):
            within = sum(tui_perturb.rate_bound([rng.gauss(.055, .07) for _ in range(n)])['status'] == 'WITHIN'
                         for _ in range(trials))
            self.assertLessEqual(within, .05 * trials)

    def test_worst_pair_counted(self):
        n = tui_perturb.QUIET_PAIRS
        drops = [.04] * (n - 1) + [.8]
        got = tui_perturb.verdict(self.sample(drops))
        self.assertEqual(got['status'], 'UNDECIDED')
        self.assertAlmostEqual(got['rates']['180x40']['mean'], statistics.mean(drops))
        self.assertEqual([(r['pair'], r['size']) for r in got['rows']],
                         [(i + 1, size) for i in range(n) for size in judge.TERMINAL_SIZES])
        for row, drop in zip(got['rows'][1::2], drops, strict=True):
            self.assertAlmostEqual(row['rate_drop'], drop)

    def test_no_missing_or_invalid_pair(self):
        n = tui_perturb.QUIET_PAIRS
        arms = self.sample([0] * n)
        for wrong in (arms[2:], arms[:-1], arms + arms[:2], [None] + arms[1:]):
            with self.assertRaises(tui_perturb.Unusable):
                tui_perturb.verdict(wrong)
        for key, value in [('rate_per_s', math.nan), ('rate_per_s', math.inf), ('rate_per_s', 0.),
                           ('p95_ns', None), ('p95_ns', -1), ('p95_ns', True)]:
            with self.subTest(key=key, value=value), self.assertRaises(tui_perturb.Unusable):
                bad = self.sample([0] * n)
                bad[-2]['sizes']['180x40'][key] = value
                tui_perturb.verdict(bad)
        del arms[0]['sizes']['80x24']
        with self.assertRaises(tui_perturb.Unusable):
            tui_perturb.verdict(arms)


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

    def test_s2b_r6c_each_pair_and_size_is_held_to_its_p95_bound(self):
        n = tui_perturb.QUIET_PAIRS
        for diff in (10 * MS, 10 * MS + 1, -10 * MS, -10 * MS - 1):
            for at in (0, 1, n - 1):
                with self.subTest(diff=diff, pair=at + 1):
                    arms = B7Rate.sample([0.] * n)
                    for arm in arms[2 * at:2 * at + 2]:
                        arm['sizes']['180x40']['p95_ns'] = 20 * MS + (diff if arm['capture'] == 'on' else 0)
                    got = tui_perturb.verdict(arms)
                    ok = abs(diff) <= 10 * MS
                    self.assertEqual(got['status'], 'WITHIN' if ok else 'OUTSIDE')
                    out = [(r['pair'], r['size'], r['p95_diff_ns']) for r in got['rows'] if not r['p95_within']]
                    self.assertEqual(out, [] if ok else [(at + 1, '180x40', diff)])
        self.assertEqual(got['bounds'], {'p95_diff_ns': 10 * MS, 'rate_drop': 0.05})

    def test_s2b_r6c_the_arms_run_in_the_declared_order(self):
        arms = B7Rate.sample([0.] * tui_perturb.QUIET_PAIRS)
        for what, wrong in {'two on arms first': [arms[0], arms[3], arms[1], arms[2], *arms[4:]],
                            'a pair less': arms[:-2], 'off first': [arms[1], arms[0], *arms[2:]]}.items():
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
    """The loaded A/B (S2-C): one session and one unpaced group read from their live journals. The logs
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
            watches['unpaced-1'] = watches.pop('unpaced')
            return tui_perturb.loaded_facts([dirs['unpaced']], dirs['session'], capture, watches, inputs)

    def test_s2c_perturbation_facts_of_the_loaded_scenario(self):
        import test_m4measure_t10 as t10
        on, off = self.arm('on'), self.arm('off')
        self.assertEqual(sorted(on), ['capture', 'event_p95', 'load', 'merge_windows', 'paced', 'paging', 'unpaced',
                                      'watched'])
        self.assertEqual({k: v for k, v in on.items() if k not in ('capture', 'watched', 'unpaced')},
                         {k: v for k, v in off.items() if k not in ('capture', 'watched', 'unpaced')})
        self.assertEqual(on['unpaced'][0]['sizes'], off['unpaced'][0]['sizes'])
        for size in judge.TERMINAL_SIZES:
            # 40 starts over 39 slots; the span of the unpaced figure ends at the last one's frame.
            self.assertEqual((on['paced'][size]['p95_ns'], on['paced'][size]['rate_hz']), (2 * MS, 33.333))
            self.assertEqual(on['paced'][size]['late_ns']['max'], 0)
        self.assertEqual((on['unpaced'][0]['sizes']['80x24']['inputs'], on['unpaced'][0]['sizes']['80x24']['p95_ns']), (40, 2 * MS))
        self.assertAlmostEqual(on['unpaced'][0]['sizes']['80x24']['rate_per_s'], 40 / 1.172)
        # A gap counts from the line before the earlier write (E7): one period longer than the 25 ms.
        for item in (on, off, on['unpaced'][0], off['unpaced'][0]):
            self.assertEqual(item['load'], dict.fromkeys(judge.TERMINAL_SIZES, 50 * MS))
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


class LoadedBounds(unittest.TestCase):
    def setUp(self):
        from copy import deepcopy
        from unittest.mock import patch
        # Synthetic independent groups exercise the arithmetic despite the B5 stop on the real machine.
        self.enterContext(patch.object(tui_perturb, 'LOADED_REPEATS', 8))
        self.good = [T10S2CPerturb().arm(capture) for capture in ('on', 'off')]
        self.arms = []
        for arm in self.good + self.good[::-1] + self.good:
            item = deepcopy(arm)
            item['unpaced'] = [dict(deepcopy(arm['unpaced'][0]), repetition=i + 1)
                                for i in range(tui_perturb.LOADED_REPEATS)]
            self.arms.append(item)

    def test_s2c_each_loaded_scenario_is_held_to_its_own_bounds(self):
        from copy import deepcopy
        got = tui_perturb.loaded_verdict(self.arms)
        k = tui_perturb.LOADED_REPEATS
        self.assertEqual((got['status'], len(got['rows'])), ('WITHIN', 3 * (3 + 2 * k)))
        self.assertEqual(got['bounds'], dict(p95_diff_ns=10 * MS, rate_drop=0.05))
        self.assertEqual((got['event_p95']['status'], got['merge_windows']['status']), ('NOT_RUN', 'NOT_RUN'))
        half = {'rate_hz': self.good[0]['paced']['80x24']['rate_hz'] / 2}
        for scenario, size, change, ok in (
                ('paced', '80x24', dict(p95_ns=12 * MS), True), ('paced', '80x24', dict(p95_ns=12 * MS + 1), False),
                ('paced', '80x24', half, True),
                ('unpaced', '180x40', dict(p95_ns=12 * MS), True),
                ('unpaced', '180x40', dict(p95_ns=12 * MS + 1), False),
                ('paging', None, dict(p95_ns=self.good[0]['paging']['p95_ns'] + 10 * MS), True),
                ('paging', None, dict(p95_ns=self.good[0]['paging']['p95_ns'] - 10 * MS - 1), False)):
            with self.subTest(scenario=scenario, change=change):
                arms = deepcopy(self.arms)
                item = arms[3][scenario]   # on is second in process pair 2
                if scenario == 'unpaced':
                    item = item[-1]['sizes']
                (item if size is None else item[size]).update(change)
                got = tui_perturb.loaded_verdict(arms)
                self.assertEqual(got['status'], 'WITHIN' if ok else 'OUTSIDE')
                out = [(r['pair'], r['scenario'], r['size']) for r in got['rows'] if not r['p95_within']]
                self.assertEqual(out, [] if ok else [(2, scenario, size)])

    def test_s2c_matching_repeats_and_signed_drops(self):
        k = tui_perturb.LOADED_REPEATS
        for drop, status in ((.049, 'WITHIN'), (.051, 'OUTSIDE')):
            for arm in self.arms:
                for item in arm['unpaced']:
                    speed = 100. + item['repetition']
                    item['sizes']['180x40']['rate_per_s'] = speed * (1 - drop if arm['capture'] == 'on' else 1)
            got = tui_perturb.loaded_verdict(self.arms)
            self.assertEqual(got['status'], status)
            self.assertEqual(got['rates']['80x24']['status'], 'WITHIN')
            self.assertEqual(got['rates']['180x40']['n'], 3 * k)
            rows = [r for r in got['rows'] if r['scenario'] == 'unpaced' and r['size'] == '180x40']
            self.assertEqual([(r['pair'], r['repetition']) for r in rows],
                             [(p, j) for p in (1, 2, 3) for j in range(1, k + 1)])
            for r in rows:
                self.assertAlmostEqual(r['rate_drop'], drop)
        self.arms[-1]['unpaced'][-1]['sizes']['180x40']['rate_per_s'] *= 2
        self.assertEqual(tui_perturb.loaded_verdict(self.arms)['status'], 'UNDECIDED')

    def test_s2c_refuse_incomplete_or_out_of_order(self):
        from copy import deepcopy
        good = self.arms
        for arms in (good[:-2], good[::-1], good[:2] * 3, [None] * 6):
            with self.assertRaises(tui_perturb.Unusable):
                tui_perturb.loaded_verdict(arms)
        for path in [('paging',), ('paced', '180x40'), ('unpaced', -1, 'sizes', '80x24', 'rate_per_s'),
                     ('load',), ('unpaced', -1, 'load'), ('unpaced', -1), ('unpaced', 0, 'repetition'),
                     *((*prefix, 'load', size) for prefix in ((), ('unpaced', -1)) for size in judge.TERMINAL_SIZES)]:
            arms = deepcopy(good)
            place = arms[0]
            for key in path[:-1]:
                place = place[key]
            del place[path[-1]]
            with self.subTest(path=path), self.assertRaises(tui_perturb.Unusable):
                tui_perturb.loaded_verdict(arms)
        for op in ('swap', 'extra', 'nan', 'duplicate'):
            arms = deepcopy(good)
            runs = arms[-1]['unpaced']
            if op == 'swap':
                runs.reverse()
            elif op == 'extra':
                runs.append(runs[-1])
            elif op == 'duplicate':
                runs[1] = runs[0]
            else:
                runs[-1]['sizes']['80x24']['rate_per_s'] = math.nan
            with self.subTest(op), self.assertRaises(tui_perturb.Unusable):
                tui_perturb.loaded_verdict(arms)
        for pairs, arms in ((0, []), (-1, []), (False, []), (True, good), (None, []), (1.0, good), (1, tuple(good))):
            with self.subTest(pairs=pairs), self.assertRaises(tui_perturb.Unusable):
                tui_perturb.loaded_verdict(arms, pairs=pairs)

    def test_s2c_check_every_load_gap(self):
        from copy import deepcopy
        from tui_judge import MAX_LOAD_GAP_NS
        for gap, ok in ((MAX_LOAD_GAP_NS, True), (0, True), (MAX_LOAD_GAP_NS + 1, False), (-1, False), (None, False),
                        (True, False), (1.0, False)):
            for run, size in ((r, s) for r in ('unpaced', 'session') for s in judge.TERMINAL_SIZES):
                with self.subTest(gap=gap, run=run, size=size):
                    arms = deepcopy(self.arms)
                    data = arms[3] if run == 'session' else arms[3]['unpaced'][-1]
                    data['load'][size] = gap
                    if ok:
                        self.assertEqual(tui_perturb.loaded_verdict(arms)['status'], 'WITHIN')
                    else:
                        with self.assertRaises(tui_perturb.Unusable):
                            tui_perturb.loaded_verdict(arms)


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

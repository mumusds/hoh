"""M4-T10 S2-B r6 phase C (DC-T10S2B-OBS r6 A1.8, B7): the arithmetic of the perturbation A/B.

tui_perturb reads both arms with one reader of their live journals, checks paired p95 and per-size rate bounds, and gives no
Model: an off arm stays refused by every converter. The arms are run by crates/hoh-app/tests/m4measure_tui.rs."""
import contextlib, io, json, math, os, random, shutil, statistics, subprocess, sys, tempfile, time, unittest
from copy import deepcopy
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch
from helpers import ROOT

sys.path.insert(0, str(ROOT / 'scripts/product/m4measure'))
import judge, tui_path, tui_perturb  # noqa: E402
from proc import start_time  # noqa: E402
from test_m4measure_tui import MS, edit, model, nth, valid_run  # noqa: E402


def interval(i):
    return dict(boot_id='boot', time_ns='namespace', begin_mono_ns=10 * i,
                ended_mono_ns=dict(driver=10 * i + 8, proxy=10 * i + 9))


def stamp_loaded(arms):
    index = 1
    for arm in arms:
        arm['design'] = 'judge'
        for item in [arm, *arm['unpaced']]:
            item.setdefault('watched', dict(capture=arm['capture'])).update(interval(index))
            index += 1
    return arms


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
                arms.append(dict(capture=capture, sizes=sizes, design='judge', **interval(len(arms) + 1)))
        return arms

    def test_repeated_quiet_arm(self):
        arms = self.sample([0.] * tui_perturb.QUIET_PAIRS)
        arms[4] = deepcopy(arms[0])
        with self.assertRaises(tui_perturb.Unusable):
            tui_perturb.verdict(arms)

    def test_study_arm_never_judged(self):
        with patch.object(tui_perturb, 'LOADED_REPEATS', 4):
            for judge_row, arms in [(tui_perturb.verdict, self.sample([0.] * tui_perturb.QUIET_PAIRS)),
                                    (tui_perturb.loaded_verdict, LoadedPairing.hosts(4))]:
                for design in ('study', '', None):
                    bad = deepcopy(arms)
                    if design is None:
                        del bad[-1]['design']
                    else:
                        bad[-1]['design'] = design
                    with self.subTest(row=judge_row.__name__, design=design), self.assertRaisesRegex(
                            tui_perturb.Unusable, 'design'):
                        judge_row(bad)
                study = [dict(arm, design='study') for arm in arms]
                with self.subTest(row=judge_row.__name__, all_study=True), self.assertRaisesRegex(
                        tui_perturb.Unusable, 'design'):
                    judge_row(json.loads(json.dumps(study)))
                arms[-1]['design'] = 'study'
                del arms[0]['sizes' if judge_row is tui_perturb.verdict else 'paced']
                with self.subTest(row=judge_row.__name__), self.assertRaisesRegex(tui_perturb.Unusable, 'design'):
                    judge_row(arms)

    def test_log_ratio_and_drop_at_both_ends(self):
        # Reciprocal ratios cancel on the log scale, not as arithmetic drops.
        drops = [.2, -.25] * 24
        got = tui_perturb.verdict(self.sample(drops))
        bound = got['rates']['180x40']
        self.assertAlmostEqual(bound['mean'], 0.)
        self.assertEqual(got['status'], 'UNDECIDED')
        for label in ('mean', 'lower', 'upper'):
            self.assertAlmostEqual(bound[label + '_drop'], 1 - math.exp(-bound[label]))
        for row, drop in zip(got['rows'][1::2], drops, strict=True):
            self.assertAlmostEqual(row['log_ratio'], -math.log1p(-drop))
            self.assertAlmostEqual(row['rate_drop'], drop)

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

    def test_b5_no_loaded_judgment_before_lead_study(self):
        # B5 stops before a formal arm can be launched, even if all its measurements would be good.
        with patch.object(tui_perturb, 'LOADED_REPEATS', None):
            for operation in (tui_perturb.loaded_repeats, lambda: tui_perturb.loaded_verdict([])):
                with self.assertRaisesRegex(tui_perturb.Unusable, 'B5.4.*lead'):
                    operation()

    def test_the_formal_design_is_the_one_that_the_study_chose(self):
        # D4: k and the inputs are fixed before the judging run, by the study of 2026-12-27 in the document.
        self.assertEqual((tui_perturb.loaded_repeats(), tui_perturb.UNPACED_INPUTS), (8, 7000))

    def test_one_sided_t_and_sample_sd(self):
        # One-sided 95% Student critical values (df 5, 11, 23, 35, 47), rounded to 6 decimals.
        for n, t in [(6, 2.015048), (12, 1.795885), (24, 1.713872), (36, 1.689572), (48, 1.677927)]:
            with self.subTest(n=n):
                xs = self.noise(n)
                got = tui_perturb.rate_bound(xs)
                self.assertAlmostEqual(got['t'], t, places=6)
                self.assertAlmostEqual(got['sd'], .07)
                self.assertAlmostEqual(got['upper'], t * .07 / math.sqrt(n))
                self.assertAlmostEqual(got['lower'], -got['upper'])
                self.assertEqual(got['n'], n)

    def test_exact_upper_and_strict_lower(self):
        limit = -math.log(.95)
        for drop, expected in [(limit, 'WITHIN'), (math.nextafter(limit, 1), 'OUTSIDE')]:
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
        self.assertAlmostEqual(got['rates']['180x40']['mean'], statistics.mean(-math.log1p(-d) for d in drops))

    def test_hidden_cost_false_within(self):
        rng = random.Random(5515)
        trials = 2000
        for n in (12, 24, 36, 48):
            within = sum(tui_perturb.rate_bound([rng.gauss(-math.log(.945), .07) for _ in range(n)])['status'] == 'WITHIN'
                         for _ in range(trials))
            self.assertLessEqual(within, .05 * trials)

    def test_worst_pair_counted(self):
        n = tui_perturb.QUIET_PAIRS
        drops = [.04] * (n - 1) + [.8]
        got = tui_perturb.verdict(self.sample(drops))
        self.assertEqual(got['status'], 'UNDECIDED')
        self.assertAlmostEqual(got['rates']['180x40']['mean'], statistics.mean(-math.log1p(-d) for d in drops))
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

    def arm(self, arm, proxy=None, driver=None, inputs=2, design='judge'):
        """The facts of the synthetic run as `arm` left it."""
        p, d = valid_run()
        p, d = (edit(x, 'begin', capture=arm) for x in (proxy or p, driver or d))
        for name, lines in (('proxy.jsonl', p), ('driver.jsonl', d)):
            (self.d / name).write_text(''.join(json.dumps(line) + '\n' for line in lines))
        watch = {'ended_mono_ns': {'proxy': nth(p, 'swap_back')['mono_ns'] + 5 * MS,
                                   'driver': nth(d, 'proxy_exit')['mono_ns'] + 7 * MS},
                 'memory_peak_bytes': 1, 'rss_peak_bytes': {'proxy': 2, 'driver': 3}, 'loadavg': {}}
        return tui_perturb.facts(self.d, arm, watch, inputs, design=design)

    def test_arm_design_required(self):
        for make in (self.arm, T10S2CPerturb().arm):
            self.assertEqual(make('on', design='study')['design'], 'study')
            for design in (None, 'unmarked'):
                with self.subTest(make=make, design=design), self.assertRaisesRegex(tui_perturb.Unusable, 'design'):
                    make('on', design=design)

    def test_s2b_r6c_both_arms_are_read_by_one_reader(self):
        on, off = self.arm('on'), self.arm('off')
        self.assertEqual(dict(on, capture='off'), off)
        self.assertEqual(on['design'], 'judge')
        self.assertLess(on['begin_mono_ns'], min(on['ended_mono_ns'].values()))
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
                'another arm\'s journals': lambda: tui_perturb.facts(self.d, 'off', {}, 2, design='judge') if self.arm('on') else None,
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
        self.assertEqual(got['bounds'], {'p95_diff_ns': 10 * MS, 'rate_drop': 0.05, 'log_ratio': -math.log(.95)})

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


def transition(loads, times, before, logged=lambda at: at):
    """One session's logs and independent witness. Only the timed cohorts get ledgers."""
    import test_m4measure_event as events
    import test_m4measure_t10 as t10
    import tui_event
    narrow = loads['80x24']
    proxy, driver = t10.paced_run({**loads, '80x24': narrow + times}, before=before, logged=logged, after=events.drawn_on(loads))
    lines = [r for r in proxy if r['kind'] == 'event']
    extra = lines[len(narrow):len(narrow) + len(times)]
    for r in extra:
        r['kind'] = 'transition'
    witness = events.marked(proxy, driver)
    for i, r in enumerate(extra, 1):
        r.update(kind='event', native=f'00000001-0000-4000-8000-{i:012}', data_sha256=f'{r["event_seq"]:064x}')
    rows = [dict(seq=r['event_seq'], bytes=r['data_bytes'], **{k: r[k] for k in tui_event.ROW[1:]}) for r in lines]
    timed = {r['seq']: r for r in witness['rows']}
    joined = events.stream_of(rows, head=5)['rows']
    witness['rows'] = [dict(timed.get(r['seq'], r), n=r['n']) for r in joined]
    return proxy, driver, witness, extra


class T10S2CPerturb(unittest.TestCase):
    """The loaded A/B (S2-C): one session and one unpaced pair read from their live journals. The logs
    are test_m4measure_t10.py's: 40 inputs a size, 30 ms apart, each seen after 2 ms, under an event every 25 ms."""

    def arm(self, capture='on', unpaced=None, session=None, inputs=40, logged=lambda at: at, second=None,
            wrong_order=False, design='judge', events=120, resize=40):
        import test_m4measure_event as t10e
        import test_m4measure_t10 as t10

        def before(p, d):
            t10e.head_read(p, d)
            d.key('reach_edge', '>', 2000 * MS, latency=30 * MS)
            d.sight('workspace', 'page', 'first')
        loads = {size: t10.every_25_ms(size) for size in t10.SIZES}
        # The second size's first unpaced input is its resize, 190 ms before the others.
        early = {size: [t - 250 * MS for t in load] for size, load in loads.items()}
        whole = session or loads
        times = [(7900 + 25 * i) * MS for i in range(resize)]
        p, d, witness, _ = transition(whole, times, before, logged)
        runs = {'session': (p, d),
                'unpaced-1': t10.paced_run(unpaced or early, logged=logged),
                'unpaced-2': t10.paced_run(second or early, logged=logged)}
        self.witness = witness
        with tempfile.TemporaryDirectory(prefix='m4t10c2-') as parent:
            dirs, watches = {}, {}
            for name, (p, d) in runs.items():
                setting = capture if name != 'unpaced-2' else ('off' if capture == 'on' else 'on')
                # Keep the correct captures, swap just the directory names.
                path = {'unpaced-1': 'unpaced-2', 'unpaced-2': 'unpaced-1'}.get(name, name) if wrong_order else name
                dirs[name] = Path(parent) / path
                dirs[name].mkdir()
                for producer, lines in (('proxy', p), ('driver', d)):
                    (dirs[name] / f'{producer}.jsonl').write_text(''.join(
                        json.dumps(line) + '\n' for line in edit(lines, 'begin', capture=setting)))
                watches[path] = dict(ended_mono_ns=dict(proxy=nth(p, 'swap_back')['mono_ns'] + MS,
                                                       driver=nth(d, 'proxy_exit')['mono_ns'] + MS),
                                    memory_peak_bytes=1, rss_peak_bytes=dict(proxy=2, driver=3), loadavg={})
            return tui_perturb.loaded_facts([dirs['unpaced-1'], dirs['unpaced-2']], dirs['session'], capture,
                                            watches, inputs, witness, arm=1 if capture == 'on' else 2, design=design,
                                            load=dict(t10e.MARKED, events=events))

    def test_unpaced_windows_only_in_the_study(self):
        # Keep the fixture's load and paced session. Give each unpaced journal two complete groups,
        # with a different rate at each size, setting and position. Inter-group gaps belong only to the whole.
        read = tui_perturb._read

        def groups(path, setting, watch):
            both, run, measured = read(path, setting, watch)
            if path.name != 'session':
                samples = []
                for i, (size, mine) in enumerate(run['samples']):
                    start = mine[0].start
                    step = (1 + i + 2 * (setting == 'off')) * 100_000
                    rows = [SimpleNamespace(start=start + j * step, visible=start + j * step + step // 2)
                            for j in range(500)]
                    start += 300 * MS
                    rows.extend(SimpleNamespace(start=start + j * 2 * step, visible=start + j * 2 * step + step)
                                for j in range(500 + 3 * i))  # exact boundary at 80x24, partial tail at 180x40
                    samples.append((size, rows))
                run.update(samples=samples, sent=[(size, range(len(rows))) for size, rows in samples])
            return both, run, measured

        with patch.object(tui_perturb, '_read', groups):
            study = self.arm(design='study')
            formal = self.arm(design='judge')
        self.assertEqual(study['paced'], formal['paced'])
        for h, (half, judged) in enumerate(zip(study['unpaced'], formal['unpaced'], strict=True)):
            for i, size in enumerate(judge.TERMINAL_SIZES):
                step = (1 + i + 2 * h) * 100_000
                facts = half['sizes'][size]
                count = 1000 + 3 * i
                self.assertEqual(facts['inputs'], count)
                self.assertAlmostEqual(facts['rate_per_s'], count * 1e9 / (300 * MS + (999 + 6 * i) * step))
                self.assertNotIn('rates_500_per_s', judged['sizes'][size])
                self.assertIn('rates_500_per_s', facts)
                rates = facts.pop('rates_500_per_s')
                self.assertEqual(len(rates), 2)
                self.assertAlmostEqual(rates[0], 500e9 / (499.5 * step))
                self.assertAlmostEqual(rates[1], 500e9 / (999 * step))
                self.assertEqual(facts, judged['sizes'][size])

    def test_the_reader_asks_for_the_unpaced_count_not_the_paced_one(self):  # B7R-R-201
        self.arm()
        with patch.object(tui_perturb, 'unpaced_inputs', lambda _repeats, inputs: inputs + 10):
            with self.assertRaisesRegex(tui_perturb.Unusable, '50 needed'):
                self.arm()

    def test_wrong_path_order(self):
        with self.assertRaisesRegex(tui_perturb.Unusable, 'out-of-order attach'):
            self.arm(wrong_order=True)

    def test_s4_both_arms_require_the_resize_messages(self):
        for capture in ('on', 'off'):
            self.arm(capture)
            with self.subTest(capture=capture), self.assertRaisesRegex(tui_perturb.Unusable, 'RESIZE_MESSAGES'):
                self.arm(capture, resize=39)

    def test_s2c_perturbation_facts_of_the_loaded_scenario(self):
        import test_m4measure_t10 as t10
        on, off = self.arm('on'), self.arm('off')
        self.assertEqual(sorted(on), ['arm', 'capture', 'design', 'event_p95', 'load', 'merge_windows', 'paced', 'paging', 'unpaced',
                                      'watched'])
        self.assertEqual({k: v for k, v in on.items() if k not in ('arm', 'capture', 'watched', 'unpaced')},
                         {k: v for k, v in off.items() if k not in ('arm', 'capture', 'watched', 'unpaced')})
        self.assertEqual(on['unpaced'][0]['sizes'], off['unpaced'][0]['sizes'])
        for arm, order in ((on, ['on', 'off']), (off, ['off', 'on'])):
            self.assertEqual([h['watched']['capture'] for h in arm['unpaced']], order)
            self.assertEqual([h['arm'] for h in arm['unpaced']], [arm['arm']] * 2)
        for size in judge.TERMINAL_SIZES:
            # 40 starts over 39 slots; the span of the unpaced figure ends at the last one's frame.
            self.assertEqual((on['paced'][size]['p95_ns'], on['paced'][size]['rate_hz']), (2 * MS, 33.333))
            self.assertEqual(on['paced'][size]['late_ns']['max'], 0)
        self.assertEqual((on['unpaced'][0]['sizes']['80x24']['inputs'], on['unpaced'][0]['sizes']['80x24']['p95_ns']), (40, 2 * MS))
        self.assertAlmostEqual(on['unpaced'][0]['sizes']['80x24']['rate_per_s'], 40 / 1.172)
        # A gap counts from the line before the earlier write (E7): one period longer than the 25 ms.
        for item in (on, off, *on['unpaced'], *off['unpaced']):
            self.assertEqual(item['load'], dict.fromkeys(judge.TERMINAL_SIZES, 50 * MS))
        # The one page (30 ms) and the attach to the first screen, one p95 over both.
        self.assertEqual((on['paging']['pages'], on['paging']['p95_ns']), (1, max(30 * MS, on['paging']['first_screen_ns'])))
        self.assertEqual(on['merge_windows'], dict(status='NOT_RUN', reason='S3-A'))
        # An arm whose inputs were not inside their load, or not all there, is no arm.
        whole = {size: t10.every_25_ms(size) for size in t10.SIZES}
        for why, change in (('a stalled load', dict(unpaced=dict(whole, **{'180x40': t10.stalled('180x40')}))),
                            ('a load that ends early', dict(session=dict(whole, **{'80x24': whole['80x24'][:20]}))),
                            ('one size', dict(session={'80x24': whole['80x24']})), ('too few', dict(inputs=41))):
            with self.subTest(why), self.assertRaises(tui_perturb.Unusable):
                self.arm(**change)

    def test_s3a_an_arms_event_p95_is_the_rounds_own_reading_of_its_session(self):
        import test_m4measure_event as t10e
        import test_m4measure_t10 as t10
        import tui_event
        loads = {size: t10.every_25_ms(size) for size in t10.SIZES}

        def before(p, d):
            t10e.head_read(p, d)
            d.key('reach_edge', '>', 2000 * MS, latency=30 * MS)
            d.sight('workspace', 'page', 'first')
        p, d = t10.paced_run(loads, before=before, after=t10e.drawn_on(loads))
        witness = t10e.marked(p, d)
        want = tui_event.p95s(tui_path.event_facts(model(p, d)), witness, t10e.MARKED)
        self.assertEqual({s: v['count'] for s, v in want.items()}, dict.fromkeys(judge.TERMINAL_SIZES, 120))
        for capture in ('on', 'off'):
            self.assertEqual(self.arm(capture)['event_p95'], want)
        # What the round's clause refuses is no arm: here one event the client never had.
        original = t10e.marked

        def short(*logs):
            got = original(*logs)
            return dict(got, rows=got['rows'][:9] + [dict(got['rows'][9], native='x')] + got['rows'][10:])
        with patch.object(t10e, 'marked', short), self.assertRaisesRegex(tui_perturb.Unusable, 'the events: .*CONTENT_MISMATCH'):
            self.arm()

    def test_s2c_an_arm_whose_load_left_before_the_last_answer_is_no_arm(self):
        # E7 for the A/B too: the proxy writes first and logs after. The last event left 64 us before the last answer and its
        # lines come 1 us after it: by the lines' own times the load covers the inputs.
        import test_m4measure_t10 as t10
        answer = t10.FIRST_AT['180x40'] + 1172 * MS
        for run, lead in (('unpaced', 250 * MS), ('second', 250 * MS), ('session', 0)):
            whole = {size: [t - lead for t in t10.every_25_ms(size)] for size in t10.SIZES}
            late = lambda at: at + 65_508  # noqa: E731
            # One more at each size: the scenario's load is one number.
            control = {'80x24': whole['80x24'] + [whole['80x24'][-1] + 25 * MS], '180x40': whole['180x40'] + [answer + 90 * MS]}
            self.arm(**{run: control}, logged=late, events=121 if run == 'session' else 120)
            whole['180x40'] = [t for t in whole['180x40'] if t < answer - MS] + [answer - 64_385]
            with self.subTest(run), self.assertRaisesRegex(tui_perturb.Unusable, 'LOAD_NOT_COVERING'):
                self.arm(**{run: whole}, logged=late)


# D3, independent of the runner: the sign gives the first setting of each pair on an odd arm.
def on_first(arm, pair):
    return ('+--+-++-'[pair - 1] == '+') == (arm % 2 == 1)


class LoadedPairing(unittest.TestCase):
    """DC-B7-RATE B5.1-5.5. Six hosts, no capture cost. Pairing across hosts would add 14 points of noise."""

    @staticmethod
    def hosts(k):
        speeds = (82., 100., 100., 96., 110., 100.)
        arms = []
        for i, (capture, speed) in enumerate(zip(('on', 'off', 'off', 'on', 'on', 'off'), speeds, strict=True), 1):
            load = dict.fromkeys(judge.TERMINAL_SIZES, 50 * MS)
            paced = {size: dict(rate_hz=33., p95_ns=MS) for size in judge.TERMINAL_SIZES}
            runs = []
            for h, setting in enumerate(tui_perturb.unpaced_order(i, k)):
                sizes = {s: dict(inputs=7000, rate_per_s=speed, p95_ns=MS) for s in judge.TERMINAL_SIZES}
                runs.append(dict(arm=i, repetition=h // 2 + 1, watched=dict(capture=setting), sizes=sizes, load=load.copy()))
            event = {size: dict(count=1300, p95_ns=100 * MS) for size in judge.TERMINAL_SIZES}
            arms.append(dict(arm=i, capture=capture, paced=paced, paging=dict(p95_ns=MS), unpaced=runs, load=load, event_p95=event))
        return stamp_loaded(arms)

    def test_attach_time_order(self):
        with patch.object(tui_perturb, 'LOADED_REPEATS', 4):
            for i in (0, 1, 8, 9, 53):
                for field, value in [('begin_mono_ns', 10 * i + 9 if i else 0), ('ended_mono_ns', dict(driver=1, proxy=1000)),
                                     ('time_ns', 'other'), ('boot_id', 'other'), ('begin_mono_ns', True)]:
                    arms = self.hosts(4)
                    watches = [item['watched'] for arm in arms for item in [arm, *arm['unpaced']]]
                    watches[i][field] = value
                    with self.subTest(i=i, field=field), self.assertRaises(tui_perturb.Unusable):
                        tui_perturb.loaded_verdict(arms)

    def test_six_process_bound_each_size(self):
        for k in (4, 8):
            for size in judge.TERMINAL_SIZES:
                with self.subTest(k=k, size=size), patch.object(tui_perturb, 'LOADED_REPEATS', k):
                    arms = self.hosts(k)
                    for half in arms[-1]['unpaced']:
                        if half['watched']['capture'] == 'on':
                            half['sizes'][size]['rate_per_s'] *= math.exp(-.18)
                    got = tui_perturb.loaded_verdict(arms)
                    self.assertEqual(got['status'], 'UNDECIDED')
                    self.assertEqual(set(got['rates']), set(judge.TERMINAL_SIZES))
                    bound = got['rates'][size]
                    self.assertEqual(bound['n'], 6)
                    self.assertAlmostEqual(bound['mean'], .03)
                    self.assertAlmostEqual(bound['half'], 2.015048 * .03)
                    self.assertTrue(got['variance'][size]['clustered'])
                    self.assertEqual(bound['status'], 'UNDECIDED')
                    for other in set(judge.TERMINAL_SIZES) - {size}:
                        self.assertEqual(got['rates'][other]['status'], 'WITHIN')

    def test_loaded_error_rate(self):
        rng = random.Random(20261225)
        trials = 5000
        for k in (4, 8):
            for ratio in (0., .5, .9):
                for drop in (.0501, 0.):
                    within = 0
                    mu = -math.log1p(-drop)
                    for trial in range(trials):
                        groups = []
                        for _ in range(6):
                            level = rng.gauss(mu, .11 * math.sqrt(ratio))
                            groups.append([rng.gauss(level, .11) for _ in range(k)])
                        # Use the judge's own reduction and bound. Cross-check the complete arm path in each cell.
                        stats = tui_perturb.process_variance(groups)
                        bound = tui_perturb.rate_bound(stats['means'])
                        within += bound['status'] == 'WITHIN'
                        if trial == 0:
                            arms = self.hosts(k)
                            for arm, group in zip(arms, groups, strict=True):
                                for half in arm['unpaced']:
                                    x = group[half['repetition'] - 1]
                                    speed = math.exp(-x) if half['watched']['capture'] == 'on' else 1.
                                    half['sizes']['80x24']['rate_per_s'] = speed
                            with patch.object(tui_perturb, 'LOADED_REPEATS', k):
                                got = tui_perturb.loaded_verdict(arms)
                            self.assertEqual(got['status'], bound['status'])
                            self.assertAlmostEqual(got['rates']['80x24']['upper'], bound['upper'])
                    print(f'C6 k={k} B/W={ratio} drop={drop} WITHIN={within}/{trials}', flush=True)
                    with self.subTest(k=k, ratio=ratio, drop=drop):
                        if drop:
                            self.assertLessEqual(within, .06 * trials)
                        else:
                            self.assertGreater(within, .06 * trials)

    def test_fourteen_points_between_hosts_no_capture_cost(self):
        for k in (4, 8):
            with self.subTest(k=k), patch.object(tui_perturb, 'LOADED_REPEATS', k):
                arms = self.hosts(k)
                speeds = [a['unpaced'][0]['sizes']['180x40']['rate_per_s'] for a in arms]
                old = [(speeds[b] - speeds[a]) / speeds[b] for a, b in ((0, 1), (3, 2), (4, 5))]
                self.assertAlmostEqual(statistics.stdev(old), .14)
                self.assertEqual(tui_perturb.rate_bound([-math.log1p(-d) for d in old] * k)['status'], 'UNDECIDED')
                got = tui_perturb.loaded_verdict(arms)
                self.assertEqual(got['status'], 'WITHIN')
                for size in judge.TERMINAL_SIZES:
                    self.assertEqual(got['rates'][size]['n'], 6)
                    self.assertEqual(got['variance'][size]['means'], [0.] * 6)
                    self.assertEqual([r['rate_drop'] for r in got['rows']
                                      if r['scenario'] == 'unpaced' and r['size'] == size], [0.] * (6 * k))

    def test_refuse_foreign_half_even_with_matching_capture_and_position(self):
        with patch.object(tui_perturb, 'LOADED_REPEATS', 4):
            arms = self.hosts(4)
            arms[2]['unpaced'][3] = arms[0]['unpaced'][3]
            with self.assertRaisesRegex(tui_perturb.Unusable, 'arm'):
                tui_perturb.loaded_verdict(arms)

    def test_unpaced_count_per_half_and_size(self):
        self.assertEqual(tui_perturb.unpaced_inputs(1, 40), 40)
        for k in (4, 8):
            self.assertEqual(tui_perturb.unpaced_inputs(k, 1000), 7000)
        with patch.object(tui_perturb, 'LOADED_REPEATS', 4):
            for size in judge.TERMINAL_SIZES:
                for h in (0, 1):
                    arms = self.hosts(4)
                    arms[0]['unpaced'][h]['sizes'][size]['inputs'] = 6999
                    with self.subTest(size=size, half=h), self.assertRaisesRegex(tui_perturb.Unusable, 'inputs'):
                        tui_perturb.loaded_verdict(arms)

    def test_thue_morse_order_and_refuse_any_reversed_pair(self):
        for k in (4, 8):
            with patch.object(tui_perturb, 'LOADED_REPEATS', k):
                for i in range(1, 7):
                    expected = [s for j in range(1, k + 1)
                                for s in (('on', 'off') if on_first(i, j) else ('off', 'on'))]
                    self.assertEqual(tui_perturb.unpaced_order(i, k), expected)
                    for start in range(0, 2 * k, 2):
                        arms = self.hosts(k)
                        runs = arms[i - 1]['unpaced']
                        # Change the settings alone: neither the path nor the clock check can catch this.
                        for half in runs[start:start + 2]:
                            half['watched']['capture'] = 'off' if half['watched']['capture'] == 'on' else 'on'
                        with self.subTest(k=k, arm=i, start=start), self.assertRaisesRegex(tui_perturb.Unusable, 'order'):
                            tui_perturb.loaded_verdict(arms)

    def test_six_means_cancel_log_rate_trends_but_old_order_aliases_period_four(self):
        period_four = (.017, -.032, -.017, .032)
        cost = .02
        with patch.object(tui_perturb, 'LOADED_REPEATS', 8):
            for trend in ([.3] * 16, [.01 * j for j in range(16)], [.03, -.07] * 8, period_four * 4):
                arms = self.hosts(8)
                for arm in arms:
                    for half, shift in zip(arm['unpaced'], trend, strict=True):
                        effect = shift - (cost if half['watched']['capture'] == 'on' else 0.)
                        for facts in half['sizes'].values():
                            facts['rate_per_s'] *= math.exp(effect)
                got = tui_perturb.loaded_verdict(arms)
                for stats in got['variance'].values():
                    self.assertEqual(len(stats['means']), 6)
                    for mean in stats['means']:
                        self.assertAlmostEqual(mean, cost)
            # On the same period-four series the old alternating signs carry +/- 4.9 points into every mean.
            rates = [math.exp(x) for x in period_four * 4]
            for i, arm in enumerate(arms):
                old = []
                for j in range(8):
                    a, b = rates[2 * j:2 * j + 2]
                    on, off = (a, b) if (i + j) % 2 == 0 else (b, a)
                    old.append(math.log(off / on))
                    for h, half in enumerate(arm['unpaced'][2 * j:2 * j + 2]):
                        half['watched']['capture'] = 'on' if (i + j + h) % 2 == 0 else 'off'
                self.assertAlmostEqual(statistics.fmean(old), .049 if i % 2 else -.049)
            with self.assertRaisesRegex(tui_perturb.Unusable, 'order'):
                tui_perturb.loaded_verdict(arms)

    def test_missing_half_or_wrong_k(self):
        arms = self.hosts(4)
        arms[-1]['unpaced'].pop()
        with patch.object(tui_perturb, 'LOADED_REPEATS', 4):
            for wrong in (arms, self.hosts(8)):
                with self.assertRaises(tui_perturb.Unusable):
                    tui_perturb.loaded_verdict(wrong)
        for k in (True, 2, 4., 6, 12):
            with self.subTest(k=k), patch.object(tui_perturb, 'LOADED_REPEATS', k):
                with self.assertRaises(tui_perturb.Unusable):
                    tui_perturb.loaded_repeats()

    def test_between_component_subtracts_within_over_k(self):
        # Six means 0, 0, 0, 0, 0, 6. Each sample variance is 2.
        groups = [[m - 1., m - 1., m, m + 2.] for m in (0., 0., 0., 0., 0., 6.)]
        got = tui_perturb.process_variance(groups)
        self.assertEqual(got['means'], [0.] * 5 + [6.])
        self.assertEqual((got['within'], got['between']), (2., 5.5))
        self.assertTrue(got['clustered'])
        self.assertEqual(tui_perturb.process_variance([groups[0]] * 6)['between'], 0.)
        for wrong in (groups[:-1], [*groups[:-1], groups[-1][1:]], [[0.] * 6] * 6):
            with self.assertRaises(tui_perturb.Unusable):
                tui_perturb.process_variance(wrong)

    def test_between_exceeding_within_is_diagnostic_only(self):
        arms = self.hosts(4)
        for run in arms[-1]['unpaced']:
            if run['watched']['capture'] == 'on':
                run['sizes']['180x40']['rate_per_s'] = 99.
        study = tui_perturb.loaded_study([dict(a, design='study') for a in arms], 4)
        self.assertNotIn('rates', study)
        self.assertFalse(study['variance']['80x24']['clustered'])
        self.assertTrue(study['variance']['180x40']['clustered'])
        self.assertEqual(study['variance']['180x40']['means'], [0.] * 5 + [-math.log(.99)])
        with patch.object(tui_perturb, 'LOADED_REPEATS', 4):
            got = tui_perturb.loaded_verdict(arms)
        self.assertEqual(got['status'], 'WITHIN')
        self.assertEqual(got['variance'], study['variance'])

    def test_check_gap_of_both_halves(self):
        with patch.object(tui_perturb, 'LOADED_REPEATS', 4):
            for half in range(8):
                arms = self.hosts(4)
                arms[4]['unpaced'][half]['load']['80x24'] = 250 * MS + 1
                with self.subTest(half=half), self.assertRaisesRegex(tui_perturb.Unusable, 'load gap'):
                    tui_perturb.loaded_verdict(arms)


class LoadedBounds(unittest.TestCase):
    def setUp(self):
        # A synthetic design, independent of the lead's choice after the study.
        self.enterContext(patch.object(tui_perturb, 'LOADED_REPEATS', 8))
        self.enterContext(patch.object(tui_perturb, 'UNPACED_INPUTS', 40))
        self.good = [T10S2CPerturb().arm(capture) for capture in ('on', 'off')]
        for arm in self.good:                    # the design's load, 1300 events a size; the runs above have 120
            arm['event_p95'] = {size: dict(facts, count=1300) for size, facts in arm['event_p95'].items()}
        self.arms = []
        for i, arm in enumerate(self.good + self.good[::-1] + self.good, 1):
            item = dict(deepcopy(arm), arm=i)
            item['unpaced'] = [dict(deepcopy(half), arm=i, repetition=j)
                               for j in range(1, tui_perturb.LOADED_REPEATS + 1)
                               for half in self.good[0 if on_first(i, j) else 1]['unpaced']]
            self.arms.append(item)
        stamp_loaded(self.arms)

    def test_s2c_each_loaded_scenario_is_held_to_its_own_bounds(self):
        got = tui_perturb.loaded_verdict(self.arms)
        k = tui_perturb.LOADED_REPEATS
        self.assertEqual((got['status'], len(got['rows'])), ('WITHIN', 3 * 5 + 6 * 2 * k))
        self.assertEqual(got['bounds'], dict(p95_diff_ns=10 * MS, rate_drop=0.05, log_ratio=-math.log(.95),
                                             event_p95_diff_ns=50 * MS))
        self.assertEqual((got['merge_windows']['status'], 'event_p95' in got), ('NOT_RUN', False))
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
                self.assertEqual(out, [] if ok else [(4 if scenario == 'unpaced' else 2, scenario, size)])

    def test_s3a_each_pairs_event_p95_is_held_to_fifty_ms_at_each_size(self):
        base = self.good[0]['event_p95']['80x24']['p95_ns']
        for size in judge.TERMINAL_SIZES:
            for at in range(6):
                for by, ok in ((50_000_000, True), (50_000_001, False)):
                    with self.subTest(size=size, arm=at + 1, by=by):
                        arms = deepcopy(self.arms)
                        arms[at]['event_p95'][size]['p95_ns'] = base + by
                        got = tui_perturb.loaded_verdict(arms)
                        self.assertEqual(got['status'], 'WITHIN' if ok else 'OUTSIDE')
                        rows = [r for r in got['rows'] if r['scenario'] == 'event']
                        self.assertEqual([(r['pair'], r['size']) for r in rows],
                                         [(p, s) for p in (1, 2, 3) for s in judge.TERMINAL_SIZES])
                        self.assertEqual([(r['pair'], r['size']) for r in rows if not r['p95_within']],
                                         [] if ok else [(at // 2 + 1, size)])
                        # The sign is the on arm's: on, off, off, on, on, off.
                        [moved] = [r['p95_diff_ns'] for r in rows if r['p95_diff_ns']]
                        self.assertEqual(moved, by if at in (0, 3, 4) else -by)

    def test_s3a_an_arm_without_a_whole_event_p95_is_no_arm(self):
        # R-101: the design's 1300, not the thousand a p95 needs at least.
        for value in (dict(count=999, p95_ns=1), dict(count=1000, p95_ns=1), dict(count=1299, p95_ns=1), dict(count=1301, p95_ns=1),
                      dict(count=1300, p95_ns=None), dict(count=1300, p95_ns=-1),
                      dict(count=1300, p95_ns=1.0), dict(count=True, p95_ns=1), dict(count=1300), None):
            arms = deepcopy(self.arms)
            arms[3]['event_p95']['180x40'] = value
            with self.subTest(value=value), self.assertRaises(tui_perturb.Unusable):
                tui_perturb.loaded_verdict(arms)

    def test_s3a_f1_an_arm_that_is_no_arm_is_in_the_record_with_its_reason(self):
        # R-107: loaded.py as cargo runs it, its host, its binding and the facts of the arms stubbed.
        source = (ROOT / 'crates/hoh-app/tests/m4measure_t10/loaded.py').read_text()
        body, run = source.split('\ntry:\n    loaded(')
        self.assertIn('Path, sys.argv[2:5]', run)
        for at, verdict in ((2, None), (1, None), (None, tui_perturb.Unusable('no verdict')), (None, None)):
            with self.subTest(arm=at, verdict=verdict), tempfile.TemporaryDirectory(prefix='m4t10s3a-') as d:
                space = dict(sys=sys, json=json, Path=Path, tui_path=tui_path, evidence=lambda root, exe: Path(root) / 'ev')
                with patch.object(sys, 'path', [str(ROOT / 'crates/hoh-app/tests/m4measure_t10'), *sys.path]):
                    exec(compile(body, 'loaded.py', 'exec'), space)

                def arm(root, _hoh, _exe, settings, *_a):
                    root.mkdir(exist_ok=True)
                    names = ['session', *(f'unpaced-{n}' for n in range(1, len(settings)))]
                    return {n: root / n for n in names}, {}, {}, root / 'ev'

                def facts(*_a, arm, design, **_k):
                    if arm == at:
                        raise tui_perturb.Unusable('the events: SAMPLE_LOST')
                    return self.arms[arm - 1]
                space.update(arm=arm, refused=lambda *_a: [])
                out = io.StringIO()
                judged = dict(side_effect=verdict) if verdict else dict(return_value='the verdict')
                with patch.object(tui_perturb, 'loaded_facts', facts), contextlib.redirect_stdout(out), \
                        patch.object(tui_perturb, 'loaded_verdict', **judged):
                    space['loaded'](Path(d), None, None, 3, 1000, 'judge')
                said = json.loads(out.getvalue())
                self.assertEqual(len(said['arms']), 6 if at is None else at - 1)
                self.assertEqual((said['verdict'], said['failed_arm']), (None if at or verdict else 'the verdict', at))
                self.assertEqual(said['wrong'], [f'arm {at}: the events: SAMPLE_LOST'] if at else ['no verdict'] if verdict else [])
                self.assertEqual(list(Path(d).iterdir()), [], 'an arm was left')

    def runner(self, d, fault=None, at=2, facts=None):
        """What loaded.py says and leaves of three judged pairs, each arm by its own `arm`: the manager, the host and the driver
        are stood in for, the ledger, the watch (of this process) and every handler are its own. `fault`: what goes wrong in
        the arm `at`. (its record, or what it raised; the arms that were started; its stderr)."""
        source = (ROOT / 'crates/hoh-app/tests/m4measure_t10/loaded.py').read_text()
        space = dict(sys=sys, json=json, Path=Path, tui_path=tui_path, evidence=lambda root, exe: Path(root) / 'ev')
        with patch.object(sys, 'path', [str(ROOT / 'crates/hoh-app/tests/m4measure_t10'), *sys.path]):
            exec(compile(source.split('\ntry:\n    loaded(')[0], 'loaded.py', 'exec'), space)
        began, me = [], (os.getpid(), start_time(os.getpid()))

        def is_(name, root):
            return fault == name and root.name == f'arm{at}'

        class Private:
            def __init__(self, root, *_a, **_k):
                began.append(root.name)
                self.root, self.exec_id, self.records = root, 'x', dict(slice=dict(ControlGroup='/none'))

            def start(self):
                if is_('start', self.root):
                    raise setup.SetupError('ENVELOPE_SETUP', 'host.json says SECRET')

            def start_slice(self):
                pass

            def close(self):
                return dict(problems=['SECRET'] if is_('close', self.root) else [])

        def drive(chain, d, _plan, seen, watch, **_k):
            d.mkdir(parents=True, exist_ok=True)
            (d / 'driver.stderr').write_text('SECRET')
            if is_('type', chain.root):
                raise TypeError('a mistake of ours')
            if is_('os', chain.root):
                raise ConnectionRefusedError(111, 'SECRET')
            proxy = me[1] if not is_('watch', chain.root) else '1'
            watch(dict(ready=dict(driver=dict(pid=me[0], start_time=me[1])), proxy=dict(pid=me[0], start_time=proxy)))
            seen['driver_exit'] = 7 if is_('driver', chain.root) else 0

        def small(p, *_a, **_k):
            return SimpleNamespace(base=p.root / 'data', root=p.root, run_id='r', nonce='x', served=None, prepare=lambda: None,
                                   produce=lambda: None, build=lambda: dict(block_id='b', bytes=1), witness=lambda *_a: None)

        def result(watch):
            if is_('result', watch.root):
                raise tui_perturb.Unusable('a producer did not end within the watch')
            return {}

        def watch(real, cgroup, processes):
            real.root = Path(d) / began[-1]
            original(real, cgroup, processes)
            lifecycle.release_fds([t._args[2] for t in real.threads], 'pidfd close', 'a test pidfd')
        import lifecycle, setup
        original = tui_perturb.Watch.__init__
        read = facts or (lambda *_a, arm, **_k: self.arms[arm - 1])
        said = lambda k, name, *_a: [f'arm {k}: {name}: the converter gives 1'] if (  # noqa: E731
            fault, k, name) == ('refused', at, 'unpaced-1') else []
        space['refused'] = said
        out, err = io.StringIO(), io.StringIO()
        with patch.object(space['private'], 'Private', Private), patch.object(space['t10_chain'], 'seeded', return_value=('p', 'r')), \
                patch.object(space['t10_chain'], 'SmallChain', small), patch.object(tui_path, 'block_expectations', return_value={}), \
                patch.object(space['tui_round'], 'drive', drive), patch.object(space['tui_round'], 'attach', drive), \
                patch.object(tui_perturb.Watch, '__init__', watch), patch.object(tui_perturb.Watch, 'start', lambda _w: None), \
                patch.object(tui_perturb.Watch, 'result', result), patch.object(tui_perturb, 'loaded_facts', read), \
                contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            try:
                space['loaded'](Path(d), None, None, 3, 1000, 'judge')
            except Exception as exc:  # noqa: BLE001 -- what left it is what is asked
                self.assertEqual(out.getvalue(), '')
                return exc, began, err.getvalue()
        return json.loads(out.getvalue()), began, err.getvalue()

    def test_s3a_f2_whatever_refuses_an_arm_is_in_the_record_with_the_arms_before_it(self):
        # R-150: from the manager's start to the model's comparison. The watch and its result left by a traceback; a model that
        # differs was no failed arm and five more ran.
        for fault, reason, arms in (
                ('start', 'arm 2: SetupError: ENVELOPE_SETUP', 1), ('watch', 'arm 2: the proxy had ended before its watch', 1),
                ('driver', 'arm 2: StepFailed: session', 1), ('result', 'arm 2: a producer did not end within the watch', 1),
                ('close', 'arm 2: StepFailed: close', 1), ('os', 'arm 2: ConnectionRefusedError', 1),
                ('refused', 'arm 2: unpaced-1: the converter gives 1', 2)):
            with self.subTest(fault), tempfile.TemporaryDirectory(prefix='m4t10s3a-') as d:
                said, began, err = self.runner(d, fault)
                self.assertIsInstance(said, dict, repr(said))
                self.assertEqual((said['wrong'], said['failed_arm'], said['verdict']), ([reason], 2, None))
                self.assertEqual([a['arm'] for a in said['arms']], [1, 2][:arms])
                self.assertEqual(began, ['arm1', 'arm2'], 'an arm ran after it')
                self.assertEqual(list(Path(d).iterdir()), [], 'an arm was left')
                # What a step saw may hold what the host answered: it is the test's output, never the record's.
                self.assertNotIn('SECRET', json.dumps(said))
                self.assertEqual('SECRET' in err, fault in ('start', 'driver', 'close', 'os'), err)

    def test_s3a_f2_an_arm_whose_directory_stays_is_in_the_record_beside_its_reason(self):
        # The next way to lose the record: its own cleaning up.
        real = shutil.rmtree

        def rmtree(path, *a, **k):
            if Path(path).name == 'arm2':
                raise OSError(16, 'SECRET')
            return real(path, *a, **k)
        for fault, first in ((None, []), ('driver', ['arm 2: StepFailed: session'])):
            with self.subTest(fault), tempfile.TemporaryDirectory(prefix='m4t10s3a-') as d, patch.object(shutil, 'rmtree', rmtree):
                said, began, err = self.runner(d, fault)
                self.assertIsInstance(said, dict, repr(said))
                self.assertEqual((said['wrong'], said['failed_arm'], said['verdict'], began), (
                    [*first, 'arm 2: its directory stays: OSError'], 2, None, ['arm1', 'arm2']))
                self.assertIn('SECRET', err)

    def test_s3a_f2_a_mistake_of_ours_is_no_refusal_and_a_whole_row_has_its_verdict(self):
        with tempfile.TemporaryDirectory(prefix='m4t10s3a-') as d:
            got, began, _ = self.runner(d, 'type')
            self.assertIsInstance(got, TypeError)
            self.assertEqual((began, list(Path(d).iterdir())), (['arm1', 'arm2'], []))
        with tempfile.TemporaryDirectory(prefix='m4t10s3a-') as d:
            got, began, _ = self.runner(d)
            self.assertEqual((got['wrong'], got['failed_arm'], got['verdict']['status'], len(began)), ([], None, 'WITHIN', 6))

    def test_s3a_f2_a_watch_that_was_not_made_holds_no_pidfd(self):
        # R-150: the first process was opened when the second was found to have ended.
        import lifecycle
        opened, real = [], lifecycle.pidfd_for

        def pidfd(pid, start):
            if start == 'broken':
                raise OSError(24, 'no more')
            fd = real(pid, start)
            opened.append(fd)
            return fd
        me = (os.getpid(), start_time(os.getpid()))
        for start, error in (('1', tui_perturb.Unusable), ('broken', OSError)):
            with self.subTest(start), patch.object(lifecycle, 'pidfd_for', pidfd):
                del opened[:]
                with self.assertRaises(error):
                    tui_perturb.Watch(Path('/none'), dict(driver=me, proxy=(me[0], start)))
                self.assertIsNotNone(opened[0])
                with self.assertRaises(OSError, msg='the first pidfd is still open'):
                    os.close(opened[0])

    def test_s3a_f2_a_request_the_proxys_model_refuses_makes_no_arm(self):
        # R-150: its Unplaced left as itself, in both arms.
        import test_m4measure_event as t10e
        original = t10e.marked
        for change in (dict(query_repeated=['after']), dict(query=dict(run_id='r1', after='nan'))):
            def bad(p, d, change=change):
                got = original(p, d)
                next(line for line in p if line.get('path') == '/v1/events').update(change)
                return got
            for capture in ('on', 'off'):
                with self.subTest(change=change, capture=capture), patch.object(t10e, 'marked', bad), \
                        self.assertRaisesRegex(tui_perturb.Unusable, 'request'):
                    T10S2CPerturb().arm(capture)

    def test_s3a_f2_the_quiet_rows_model_that_differs_is_its_failed_arm(self):
        # R-150: PERTURB as cargo runs it, its binding and its facts stood in for.
        rust = (ROOT / 'crates/hoh-app/tests/m4measure_tui.rs').read_text()
        source = rust.partition('const PERTURB: &str = r##"')[2].partition('"##;')[0]
        with tempfile.TemporaryDirectory(prefix='m4t10s3a-') as d:
            for name in ('proxy', 'driver'):
                (Path(d) / f'{name}-calls.jsonl').write_text('{"write_out_ns": 1, "records": 1}\n')
            arms = [dict(dir=d, design='judge', capture=c, watch={}) for c in ('on', 'off', 'off', 'on')]
            for bad in (None, 1, 4):
                models = [SimpleNamespace(invalid=['x'] if capture == 'off' or k == bad else [])
                          for k, capture in enumerate(('on', 'off', 'off', 'on'), 1)]
                space = dict(json=json, Path=Path, tui_path=tui_path, bound=lambda *_a, i=iter(models): (next(i), []),
                             sys=SimpleNamespace(argv=['', '', json.dumps(arms), '20', 'exe', 'judge']))
                out = io.StringIO()
                with self.subTest(bad), patch.object(tui_perturb, 'facts', lambda *_a, **_k: dict(sizes={})), \
                        patch.object(tui_perturb, 'verdict', return_value='the verdict'), contextlib.redirect_stdout(out), \
                        patch.object(tui_path, 'input_samples', lambda m: dict(samples=[], invalid=m.invalid)), \
                        patch.object(tui_path, 'input_verdict', return_value=dict(reason='OBSERVATION_INVALID')):
                    exec(compile(source, 'PERTURB', 'exec'), space)
                    said = json.loads(out.getvalue())
                    self.assertEqual((said['failed_arm'], said['verdict']), (bad, None if bad else 'the verdict'), said)
                    self.assertEqual(len(said['arms']), bad or 4)

    def test_s2c_matching_repeats_and_signed_drops(self):
        k = tui_perturb.LOADED_REPEATS
        for drop, status in ((.049, 'WITHIN'), (.051, 'OUTSIDE')):
            for arm in self.arms:
                for item in arm['unpaced']:
                    speed = 100. + item['repetition']
                    item['sizes']['180x40']['rate_per_s'] = speed * (1 - drop if item['watched']['capture'] == 'on' else 1)
            got = tui_perturb.loaded_verdict(self.arms)
            self.assertEqual(got['status'], status)
            self.assertEqual(got['rates']['80x24']['status'], 'WITHIN')
            self.assertEqual(got['rates']['180x40']['n'], 6)
            rows = [r for r in got['rows'] if r['scenario'] == 'unpaced' and r['size'] == '180x40']
            self.assertEqual([(r['pair'], r['repetition']) for r in rows],
                             [(p, j) for p in range(1, 7) for j in range(1, k + 1)])
            for r in rows:
                self.assertAlmostEqual(r['rate_drop'], drop)
                self.assertAlmostEqual(r['log_ratio'], -math.log1p(-drop))
        self.arms[-1]['unpaced'][-1]['sizes']['180x40']['rate_per_s'] *= 2
        self.assertEqual(tui_perturb.loaded_verdict(self.arms)['status'], 'UNDECIDED')

    def test_s2c_refuse_incomplete_or_out_of_order(self):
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

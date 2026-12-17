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

"""AC-012-01 diagnostic regression. Synthetic driver journals, no PTY or measurement."""
import contextlib
import io
import json
import os
from pathlib import Path
import runpy
import sys
import tempfile
import unittest
from unittest.mock import patch

SCRIPT = Path(__file__).with_name('release_chain.py').resolve()
sys.path.insert(0, str(SCRIPT.parents[4] / 'scripts/product/m4measure'))
import collect
import private
import t05_round
import tui_perturb


class ReleaseChain(unittest.TestCase):
    def experiment(self, rows):
        failure = dict(status='FAIL', reason='DRIVER_EXIT', driver_exit=1, step='driver',
                       cancel_errors=0, replay_reasons=[], watch={}, expectations={})
        out = io.StringIO()
        with (tempfile.TemporaryDirectory(prefix='s5b3-diag-') as tmp,
              patch.object(os, 'environ', {}),
              patch.object(sys, 'argv', [str(SCRIPT), tmp, str(SCRIPT), str(SCRIPT), 'ababab']),
              patch.object(private, 'Private') as manager,
              patch.object(t05_round, 'run', return_value=failure) as run,
              patch.object(collect, 't05_record'),
              patch.object(tui_perturb, 'verdict') as compare,
              contextlib.redirect_stdout(out)):
            root = Path(tmp)
            manager.return_value.root = root
            manager.return_value.close.return_value = {'ok': True}
            driver = root / t05_round.ROUND / 'driver'
            driver.mkdir(parents=True)
            (driver / 'driver.jsonl').write_text(''.join(json.dumps(row) + '\n' for row in rows))
            (driver / 'proxy.jsonl').write_text('')
            with self.assertRaisesRegex(AssertionError, 'perturbation bounds not established'):
                runpy.run_path(str(SCRIPT))
            compare.assert_not_called()
            return run.call_count, json.loads((root / 'perturbation.json').read_text()), out.getvalue()

    def test_observation_invalid_stops_the_experiment_with_its_reason(self):
        why = 'observation_invalid: T05 append moved the body'
        count, result, out = self.experiment([dict(kind='stop', why=why)])
        self.assertEqual(count, 1)
        self.assertEqual(result['verdict'], dict(status='UNUSABLE', reason=why))
        self.assertEqual(len(result['arms']), 1)
        arm = result['arms'][0]
        self.assertEqual(arm['status'], 'FAIL')
        self.assertEqual(arm['reason'], 'DRIVER_EXIT')
        self.assertEqual(arm['usability'], 'UNUSABLE')
        self.assertEqual(arm['stop'], why)
        self.assertIsNone(arm['timeout'])
        self.assertIn(why, out)

    def test_k4_timeout_stays_failed_and_preserves_the_arm_schedule(self):
        rows = [dict(kind='input', expected='K4 n tool', mono_ns=100),
                dict(kind='timeout', of=0, mono_ns=2_000_000_101),
                dict(kind='stop', why='predicate: K4 n tool')]
        count, result, _ = self.experiment(rows)
        self.assertEqual(count, 6)
        self.assertEqual(result['verdict']['status'], 'UNUSABLE')
        self.assertEqual([a['capture'] for a in result['arms']], ['on', 'off'] * 3)
        for arm in result['arms']:
            self.assertEqual(arm['status'], 'FAIL')
            self.assertEqual(arm['timeout'], dict(action='K4 n tool', elapsed_ns=2_000_000_001))


if __name__ == '__main__':
    unittest.main()

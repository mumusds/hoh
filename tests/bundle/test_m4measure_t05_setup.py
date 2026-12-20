"""TEST-012-01. Exercise decision diagnostics independently of the public plan route."""
from copy import deepcopy
from pathlib import Path
import sys
from types import SimpleNamespace
import unittest

from helpers import ROOT

sys.path.insert(0, str(ROOT / 'scripts/product/m4measure'))
import t05_setup


class DecisionDiagnostic(unittest.TestCase):
    def setUp(self):
        priv = SimpleNamespace(root=ROOT, exec_id='fixture')
        self.chain = t05_setup.Blocks(priv, Path('hoh'), Path('measure'), helper=Path('helper'), ledger=None)
        self.chain.debug_decision = True
        self.chain.load_run = 'R'
        self.tasks = [dict(task_id='R-' + self.chain.x),
                      dict(task_id='R-target', depends_on=['R-' + self.chain.x])]
        plan = dict(kind='create_tasks', plan=dict(tasks=self.tasks))
        proposal = dict(run_id='R', attempt_id='A', message_id='M', causation_id='wake', payload=plan)
        self.chain.fixture_rows = lambda name: [dict(messages=[dict(message=proposal)])]
        self.applied = dict(decision_id='A/M', causation_id='wake', output_id='A/output/0',
                            kind='create_tasks', payload=deepcopy(plan), decided_at='2026-12-19T15:00:00Z')
        self.chain.events = [
            dict(kind='decision.applied', run_id='R', payload=self.applied, at=self.applied['decided_at']),
            dict(kind='plan.imported', run_id='R', payload=dict(decision_id='A/M')),
        ]

    def rejected(self, detail):
        with self.assertRaises(t05_setup.setup.StepFailed) as caught:
            self.chain._structured()
        self.assertEqual(caught.exception.step, 'decision.payload')
        self.assertEqual(getattr(caught.exception, 'public_detail', None), detail)

    def test_012_01_decision_crosses_second_before_event_insert(self):
        self.chain.events[0]['at'] = '2026-12-19T15:00:01Z'
        self.rejected('failed=pretty changed=decided_at actual=2026-12-19T15:00:00Z expected=2026-12-19T15:00:01Z')

    def test_012_01_decision_private_values_and_unknown_keys_stay_private(self):
        self.applied.update(decided_at='unpublished', causation_id='private')
        self.applied['unpublished'] = 'private'
        self.applied['payload']['plan']['tasks'][0]['title'] = 'private'
        self.rejected('failed=pretty changed=causation_id,payload,decided_at,extra expected=2026-12-19T15:00:00Z')

    def test_012_01_decision_task_predicates(self):
        self.tasks[0]['task_id'] = 'private'
        self.tasks[-1].update(task_id='private', depends_on=[])
        self.applied['payload']['plan']['tasks'] = deepcopy(self.tasks)
        self.rejected('failed=first,last,depends_on changed=')


if __name__ == '__main__':
    unittest.main()

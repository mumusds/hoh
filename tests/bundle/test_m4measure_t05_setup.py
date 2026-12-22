"""TEST-012-01. Exercise decision diagnostics and handoff expectations over public events."""
from copy import deepcopy
from datetime import datetime
from io import BytesIO
from pathlib import Path
import sys
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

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
        # The fixture observes [15:00:00, 15:00:01.25], rounded out to whole UTC seconds.
        self.chain.t0 = int(datetime.fromisoformat('2026-12-19T15:00:00Z').timestamp())
        self.enterContext(patch('time.time', return_value=self.chain.t0 + 1.25))
        self.chain._record = Mock()
        self.chain._task = Mock()
        self.chain._handoff = Mock()

    def accepted(self):
        self.chain._structured()
        self.chain._record.assert_called_once_with('decision', self.chain.events[0],
                                                   t05_setup.pretty(self.applied), decision_id='A/M')
        self.chain._task.assert_called_once_with(self.chain.events[1], 'R-target', self.tasks[-1])
        self.chain._handoff.assert_called_once()

    def rejected(self, detail):
        with self.assertRaises(t05_setup.setup.StepFailed) as caught:
            self.chain._structured()
        self.assertEqual(caught.exception.step, 'decision.payload')
        self.assertEqual(getattr(caught.exception, 'public_detail', None), detail)
        self.chain._record.assert_not_called()

    def test_012_01_decision_crosses_second_before_event_insert(self):
        self.chain.events[0]['at'] = '2026-12-19T15:00:01Z'
        self.accepted()

    def test_012_01_decision_at_upper_bound_after_envelope_time(self):
        self.applied['decided_at'] = '2026-12-19T15:00:02Z'
        self.accepted()

    def test_012_01_decision_before_window(self):
        self.applied['decided_at'] = self.chain.events[0]['at'] = '2026-12-19T14:59:59Z'
        self.rejected('failed=window')

    def test_012_01_decision_after_window(self):
        self.applied['decided_at'] = self.chain.events[0]['at'] = '2026-12-19T15:00:03Z'
        self.rejected('failed=window')

    def test_012_01_decision_format(self):
        for value in ('2026-12-19T15:00:00', '2026-12-19T15:00:00.000Z', '2026-12-19T15:00:00+00:00',
                      '2026-12-19 15:00:00Z', '2026-02-30T15:00:00Z', self.chain.t0, None):
            with self.subTest(value=value):
                self.applied['decided_at'] = value
                self.rejected('failed=format')

    def test_012_01_decision_changed_proposal_inside_window(self):
        self.applied['decided_at'] = '2026-12-19T15:00:01Z'
        self.applied['payload']['plan']['tasks'][0]['title'] = 'private'
        self.rejected('failed=pretty changed=payload')

    def test_012_01_decision_private_values_and_unknown_keys_stay_private(self):
        self.applied['causation_id'] = 'private'
        self.applied['unpublished'] = 'private'
        self.applied['payload']['plan']['tasks'][0]['title'] = 'private'
        self.rejected('failed=pretty changed=causation_id,payload,extra')
        self.applied['decided_at'] = 'unpublished'
        self.rejected('failed=format')

    def test_012_01_decision_window_without_debug(self):
        self.chain.debug_decision = False
        self.applied['decided_at'] = self.chain.events[0]['at'] = '1970-01-01T00:00:00Z'
        self.rejected(None)

    def test_012_01_decision_task_predicates(self):
        self.tasks[0]['task_id'] = 'private'
        self.tasks[-1].update(task_id='private', depends_on=[])
        self.applied['payload']['plan']['tasks'] = deepcopy(self.tasks)
        self.rejected('failed=first,last,depends_on changed=')


class HandoffDispatch(unittest.TestCase):
    def setUp(self):
        priv = SimpleNamespace(root=ROOT, exec_id='fixture')
        chain = self.chain = t05_setup.Blocks(priv, Path('hoh'), Path('measure'), helper=Path('helper'), ledger=None)
        chain.load_run = 'R'
        chain.watermark = 14
        chain.spec = dict(spec_revision=1)
        before, after = chain.x + '-before', 'after-' + chain.x
        chain.initial_bindings = {'cto': dict(model=before)}
        chain.next_bindings = {'cto': dict(model=after)}
        chain.old_cto = dict(agent='claude', model=before, role_epoch=1, session_id='R/session/cto/1')
        new_cto = dict(agent='claude', model=after, role_epoch=2)
        chain.get = Mock(return_value=dict(items=[dict(new_cto, role='cto')]))
        chain._record = Mock()
        self.state = dict(applied_decision_ids=[], open_issue_ids=[], queued_input_ids=[], unacked_message_ids=[])
        payload = {'run_id': 'R', 'role': 'cto', 'role_epoch': 2, 'message_id': 'R/session-start/cto/2',
                   'from': chain.old_cto, 'to': new_cto, 'candidate_id': None, 'spec_revision': 1, 'state': self.state}
        self.handoff = dict(kind='handoff.prepared', run_id='R', seq=10, payload=payload)
        chain.events = [self.handoff]
        self.event(1, 'supervisor.allocated')

    def event(self, seq, kind, attempt='A', run='R', **fields):
        self.chain.events.append(dict(seq=seq, kind=kind, run_id=run, payload=dict(attempt_id=attempt, **fields)))

    def verify(self, ids, *, accepted):
        self.state['unacked_message_ids'] = ids
        self.chain._record.reset_mock()
        if accepted:
            self.chain._handoff([], [])
            self.chain._record.assert_called_once_with('handoff', self.handoff, t05_setup.pretty(self.handoff['payload']),
                                                       role_epoch=2)
        else:
            with self.assertRaises(t05_setup.setup.StepFailed) as caught:
                self.chain._handoff([], [])
            self.assertEqual(caught.exception.step, 'handoff.payload')
            self.chain._record.assert_not_called()

    def build_fixture(self):
        # Drive build through the real delivery wait and snapshot, stopping at directory creation.
        chain = self.chain
        chain.prepare = chain.command = chain._launcher = chain._configure = Mock()
        self.enterContext(patch.object(Path, 'open', return_value=BytesIO()))
        chain.spec.update(spec_id='S')
        chain.prove = Mock(return_value=dict(draft='draft', approved=[dict(payload=chain.spec)]))
        chain.cli = Mock(return_value=dict(run_id='R'))
        reader = dict(role='t05reader', agent='codex', role_epoch=1)
        team = [dict(role=role, agent='claude') for role in t05_setup.setup.ROLES]
        chain.get.return_value = dict(items=[*team, reader])
        result = dict(reader, run_id='R', task_id='R-tool', attempt_id='reader', status='COMPLETED')
        chain.fixture_rows = Mock(side_effect=[[result], [dict(run_id='R', attempt_id='appender')]])
        self.event(2, 'spec.changed', cause='adopted', **chain.spec)
        self.event(3, 'readiness.passed')
        self.event(4, 'candidate.frozen', candidate_id='C1')
        self.event(5, 'attempt.moved', 'reader', to='SETTLED')
        self.event(6, 'attempt.moved', 'appender', to='RUNNING')
        self.event(7, 'public.message', 'appender', text='t05 appender ready', complete=True)
        self.event(8, 'supervisor.allocated', 'B')
        self.event(11, 'handoff.delivered', role='cto', role_epoch=2, message_id=self.handoff['payload']['message_id'])
        chain.events.sort(key=lambda e: e['seq'])
        chain.snapshot = Mock(side_effect=lambda run: dict(watermark=chain.events[-1]['seq']))
        expected = Mock()
        expected.mkdir.side_effect = FileExistsError
        return expected

    def test_012_01_handoff_waits_for_every_dispatch_after_delivery(self):
        expected = self.build_fixture()
        arrivals = iter([(12, 'runner.received', 'A'), (13, 'supervisor.withdrawn', 'B')])
        with patch.object(t05_setup.Deadline, 'sleep', side_effect=lambda step: self.event(*next(arrivals))):
            with self.assertRaises(FileExistsError):
                self.chain.build(expected)
        self.assertEqual(self.chain.watermark, 13)

    def test_012_01_handoff_dispatch_timeout(self):
        expected = self.build_fixture()
        self.chain.snapshot.side_effect = AssertionError('snapshot before dispatch resolution')
        with patch.object(t05_setup.Deadline, 'expired', return_value=True):
            with self.assertRaises(t05_setup.setup.StepFailed) as caught:
                self.chain.build(expected)
        self.assertEqual(caught.exception.step, 'handoff.payload')
        self.assertEqual(caught.exception.detail, 'deadline')
        self.chain.snapshot.assert_not_called()

    def test_012_01_handoff_resolution_after_watermark(self):
        self.event(11, 'runner.received')
        self.chain.watermark = 10
        self.verify(['A/dispatch'], accepted=False)
        self.chain.watermark = 11
        self.verify(['A/dispatch'], accepted=True)

    def test_012_01_handoff_receipt_before_adjacent_and_after(self):
        self.event(2, 'runner.received')
        for order, seq, ids in [('A', 2, []), ('B', 9, []), ('C', 11, ['A/dispatch'])]:
            with self.subTest(order=order):
                self.chain.events[-1]['seq'] = seq
                self.verify(ids, accepted=True)

    def test_012_01_handoff_withdrawal_before_and_after(self):
        self.event(9, 'supervisor.withdrawn')
        self.verify([], accepted=True)
        self.chain.events[-1]['seq'] = 11
        self.verify(['A/dispatch'], accepted=True)

    def test_012_01_handoff_unresolved_dispatch(self):
        self.event(11, 'runner.received', 'B')
        self.event(12, 'supervisor.withdrawn', run='other')
        self.event(13, 'runner.received', run='other')
        for ids in ([], ['A/dispatch']):
            with self.subTest(ids=ids):
                self.verify(ids, accepted=False)

    def test_012_01_handoff_exact_dispatch_ids(self):
        self.event(2, 'supervisor.allocated', 'F', run='other')
        self.event(11, 'runner.received')
        self.event(12, 'supervisor.allocated', 'B')
        self.event(13, 'runner.received', 'B')
        self.event(14, 'runner.received', 'F', run='other')
        self.verify(['A/dispatch'], accepted=True)
        for ids in ([], ['A/dispatch', 'B/dispatch'], ['A/dispatch', 'other'], ['A/dispatch', 'A/dispatch']):
            with self.subTest(ids=ids):
                self.verify(ids, accepted=False)


if __name__ == '__main__':
    unittest.main()

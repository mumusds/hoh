"""M4-T10 S4 entry conditions, AC-064-01. Component replay, never release evidence (Q11).

fixtures/m4scale holds the S1 final2 C5 facts consumed here. In explain.json each integer references a SEARCH
by position in that statement's golden register entry. Check the original file's byte digest after resolving them.
backfill.json projects the two clone records, the phase clocks, the scale record's control Runs and the manifest
readback. Execution identities and file refs are created afresh.
"""
import ast
import hashlib
import json
import os
import sys
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

from helpers import ROOT
import test_m4measure as components

PKG = ROOT / 'scripts/product/m4measure'
FIXTURES = Path(__file__).with_name('fixtures') / 'm4scale'
sys.path.insert(0, str(PKG))
import backfill, collect, phases, scale_judge, scale_probe  # noqa: E402


class T10S4Explain(unittest.TestCase):
    def setUp(self):
        real = json.loads((FIXTURES / 'explain.json').read_bytes())
        self.register = json.loads((PKG / 'timeline-register.json').read_bytes())
        # The real run: its 13 statements are registered as they were, each with the plan it had.
        ran = {name: self.register[name] for name in real['plans']}
        encoded = json.dumps(ran, sort_keys=True, separators=(',', ':')).encode()
        self.assertEqual(hashlib.sha256(encoded).hexdigest(), real['register_sha256'])
        # The delivered texts' statements came with M4-T07 S5b, after that run: the engine's plans of them on the shipped schema
        # (contracts/sql), where the 13 have the real run's plans too.
        self.assertEqual(sorted(self.register), sorted([*real['plans'], *real['schema_plans']]))
        self.plans = {}
        for name, lines in {**real['plans'], **real['schema_plans']}.items():
            searches = self.register[name]['searches']
            self.plans[name] = [searches[line] if isinstance(line, int) else line for line in lines]
        original = json.dumps({'plans': {name: self.plans[name] for name in ran}, 'register': ran}, sort_keys=True) + '\n'
        self.assertEqual(hashlib.sha256(original.encode()).hexdigest(), real['explain_sha256'])
        self.run_exists = self.plans['RunExists']

    def test_s1_run_exists_with_its_inner_search_passes(self):
        # Isolate RunExists. Watermark also has a SELECT without FROM in the real run.
        plans = {name: entry['searches'] for name, entry in self.register.items()}
        plans['RunExists'] = self.run_exists
        got = scale_judge.explain_clause(plans, self.register)
        self.assertEqual(got['status'], 'PASS', got)

    def test_s1_all_real_plans_and_register_pass(self):
        got = scale_judge.explain_clause(self.plans, self.register)
        self.assertEqual(got, {'status': 'PASS', 'statements': sorted(self.register)})

    def assert_scan(self, detail):
        # Put the scan immediately after the wrapper, even before SCALAR SUBQUERY.
        plans = dict(self.plans, RunExists=self.run_exists[:1] + [detail] + self.run_exists[1:])
        got = scale_judge.explain_clause(plans, self.register)
        self.assertEqual(got, {'status': 'FAIL', 'reason': 'EXPLAIN_SCAN', 'statement': 'RunExists', 'scans': [detail]})

    def test_scan_immediately_after_constant_row_fails(self):
        self.assert_scan('SCAN events')

    def test_constant_prefix_is_not_exempt(self):
        for line in ('SCAN CONSTANT ROWS', 'SCAN CONSTANT ROW USING INDEX x', 'SCAN CONSTANT ROW '):
            with self.subTest(line=line):
                self.assert_scan(line)

    def test_constant_inside_a_table_name_is_not_exempt(self):
        self.assert_scan('SCAN events_CONSTANT')

    def test_run_exists_still_requires_its_registered_search(self):
        searches = self.register['RunExists']['searches']
        self.run_exists.remove(searches[0])
        got = scale_judge.explain_clause(self.plans, self.register)
        self.assertEqual((got['status'], got['reason'], got['statement'], got['absent']),
                         ('FAIL', 'EXPLAIN_INDEX', 'RunExists', searches))

    def test_run_exists_still_requires_its_named_index(self):
        self.register['RunExists']['indexes'] = ['another_index']
        got = scale_judge.explain_clause(self.plans, self.register)
        self.assertEqual((got['status'], got['reason'], got['statement']), ('FAIL', 'EXPLAIN_INDEX', 'RunExists'))

    def test_temp_btree_after_constant_row_fails(self):
        self.run_exists.insert(1, 'USE TEMP B-TREE FOR ORDER BY')
        got = scale_judge.explain_clause(self.plans, self.register)
        self.assertEqual((got['status'], got['reason'], got['statement']), ('FAIL', 'EXPLAIN_TEMP_BTREE', 'RunExists'))


class T10S4Backfill(unittest.TestCase):
    """Run the real release_phase -> finish -> run_phase publication. Stand in for the manager, clones and clock."""
    PHASE = 'm4/phases/backfill.json'
    SCALE = 'm4/scale/record.json'
    LATE = 'm4/scale/backfill-clause.json'
    MISSING = {'status': 'NOT_RUN', 'reason': 'SOURCE_MISSING', 'path': PHASE}

    def setUp(self):
        self.ev = components.tmpdir(self)
        self.facts = json.loads((FIXTURES / 'backfill.json').read_bytes())
        self.enterContext(mock.patch.dict(os.environ, HOH_EVIDENCE_DIR=str(self.ev), HOH_M4_LOCKS='component',
                                         HOH_M4_FEASIBILITY='0'))
        self.enterContext(mock.patch.object(phases.locks, 'verify_inherited',
                                            return_value={'gate': False, 'exec_id': 's4pre'}))
        collect.begin(self.ev)
        fixture = self.ev / 'm4/fixture'
        fixture.mkdir(parents=True)

        def put(name, obj):
            path = fixture / name
            path.write_text(json.dumps(obj))
            return {'path': collect.relative(self.ev, path), 'sha256': collect.sha256_file(path)}

        clones = [{'name': c, 'root': str(self.ev / c)} for c in self.facts['clones']]
        record = put('record.json', {'record': {'status': 'PASS', 'clones': clones}})
        manifest = put('manifest.json', {'readback': dict(self.facts['readback'], iterations=[['fixture-run']])})
        (fixture / 'ranges.txt').write_text('0 2\n')
        collect.bound_json(self.ev, self.ev / 'm4/fixture.json',
                           {'fixture': {'root': str(fixture), 'record': record, 'manifest': manifest,
                                        'digest': manifest['sha256']}})
        collect.bound_json(self.ev, self.ev / 'm4/builds.json',
                           {'builds': {'helper': {'binary': 'unused'}, 'candidate': {'binaries': {
                               'hoh': {'path': 'unused'}, 'm4_measure': {'path': 'unused'}}}}})
        self.messages = []

    def finish(self):
        def clone(name, project, launch, **kwargs):
            if name == 'backfill-normal':
                kwargs['probe'].control.extend(self.facts['control_runs'])
            return self.facts['clones'][name]

        service = SimpleNamespace(Backfill=components.BackfillRelease.service())
        # No probe ran and no ENOSPC round: their clauses are test_m4measure_s4_facts.py's (S2D-R8); here clause (2) decides.
        with mock.patch.dict(sys.modules, {'private': service}), mock.patch.object(backfill, 'subcase', side_effect=clone), \
                mock.patch.object(scale_judge, 'unpassed', return_value=[]):
            rc = backfill.release_phase(self.ev, self.facts['phase']['limit_seconds'], self.messages.append)
        self.assertEqual(rc, 0)
        self.assertFalse((self.ev / self.PHASE).exists())
        early = collect.read_bound(self.ev, self.ev / self.SCALE)['record']['clauses']['backfill']
        self.assertEqual(early, self.MISSING)
        self.original = (self.ev / self.SCALE).read_bytes()
        self.scale_stat = (self.ev / self.SCALE).stat()

    def drive_phase(self, elapsed, *, timeout=False, residue=False):
        limit = self.facts['phase']['limit_seconds']
        limits = dict.fromkeys(phases.PHASES, limit)
        gate = mock.Mock(cgroup='/component')
        gate.release.side_effect = self.finish
        clock = SimpleNamespace(monotonic=mock.Mock(return_value=0))
        state = mock.Mock(return_value='populated' if residue else 'empty')

        def wait_end(child, deadline):
            clock.monotonic.return_value = deadline - limit + elapsed
            return None if timeout else 0, clock.monotonic(), timeout

        def kill(cgroup, ident):
            state.return_value = 'empty'
            return 'killed'

        with (mock.patch.object(phases.client, 'from_env', return_value={'ok': True}),
              mock.patch.object(phases.lifecycle, 'Scoped', return_value=gate),
              mock.patch.object(phases.lifecycle, 'bounded', return_value=limit),
              mock.patch.object(phases.lifecycle, 'cgroup_id', return_value=(1, 2)),
              mock.patch.object(phases.lifecycle, 'cgroup_state', state),
              mock.patch.object(phases.lifecycle, 'cgroup_kill', side_effect=kill),
              mock.patch.object(phases.lifecycle, 'send', return_value='signalled'),
              mock.patch.object(phases.signal, 'signal'),
              mock.patch.object(phases, 'time', clock),
              mock.patch.object(phases, 'settle', return_value=('populated', elapsed, False)),
              mock.patch.object(os, 'pidfd_open', side_effect=lambda pid: os.open(os.devnull, os.O_RDONLY)),
              mock.patch.object(phases, 'wait_end', side_effect=wait_end)):
            rc = phases.run_phase('backfill', ['component'], None, limits, self.messages.append)
        return rc, collect.read_bound(self.ev, self.ev / self.PHASE)

    def run_phase(self, elapsed=None):
        elapsed = self.facts['phase']['elapsed_seconds'] if elapsed is None else elapsed
        rc, phase = self.drive_phase(elapsed)
        self.assertEqual((rc, phase['status'], phase['elapsed_seconds']), (0, 'PASS', elapsed))
        return phase

    def late(self):
        path = self.ev / self.LATE
        early = json.loads(self.original)['record']['clauses']['backfill']
        self.assertTrue(path.is_file(), f'only the in-phase observation is available: {early} {self.messages}')
        return collect.read_bound(self.ev, path)

    def test_s1_finish_then_phase_write_then_judge(self):
        phase = self.run_phase()
        got = self.late()['clause']
        self.assertEqual(got['status'], 'PASS', got)
        self.assertEqual(got['elapsed_s'], 310.042)
        self.assertEqual(got, scale_judge.backfill_clause(phase, self.facts['clones'], self.facts['readback'],
                                                          self.facts['control_runs']))

    def published_clause(self):
        path = self.ev / self.LATE
        self.assertTrue(path.is_file(), f'{self.LATE} missing after publication')
        record = collect.read_bound(self.ev, path)
        self.assertEqual(record['sources'][self.PHASE], collect.sha256_file(self.ev / self.PHASE))
        return record['clause']

    def test_timeout_judges_the_published_phase(self):
        limit = self.facts['phase']['limit_seconds']
        rc, phase = self.drive_phase(limit + 1, timeout=True)
        self.assertEqual((rc, phase['status'], phase['reason'], phase['elapsed_seconds']),
                         (1, 'FAIL', 'PHASE_TIMEOUT', limit + 1))
        self.assertIn('stopped', phase)
        got = self.published_clause()
        self.assertEqual((got['status'], got['reason'], got['elapsed_s'], got['bound_s']),
                         ('FAIL', 'BACKFILL_ELAPSED', limit + 1, limit))
        # The timeout is also published before stopping the scope. Keep that observation independently verifiable.
        snapshot = 'm4/scale/backfill-timeout-phase.json'
        first = collect.read_bound(self.ev, self.ev / snapshot)
        self.assertNotIn('stopped', first)
        self.assertEqual((first['reason'], first['elapsed_seconds']), ('PHASE_TIMEOUT', limit + 1))
        before = collect.read_bound(self.ev, self.ev / 'm4/scale/backfill-timeout-clause.json')
        self.assertEqual(before['sources'][snapshot], collect.sha256_file(self.ev / snapshot))
        self.assertEqual(before['clause'], got)

    def test_residue_judges_the_published_phase(self):
        elapsed = self.facts['phase']['elapsed_seconds']
        rc, phase = self.drive_phase(elapsed, residue=True)
        self.assertEqual((rc, phase['status'], phase['reason'], phase['elapsed_seconds']),
                         (1, 'FAIL', 'PHASE_RESIDUE', elapsed))
        # The S1 facts satisfy clause (2). This cannot undo the phase failure.
        got = self.published_clause()
        self.assertEqual((got['status'], got['elapsed_s']), ('PASS', elapsed))

    def test_refused_phase_judges_missing_sources(self):
        with (mock.patch.object(phases.lifecycle, 'bounded', return_value=1),
              mock.patch.object(phases.client, 'from_env', return_value={'ok': False, 'error': 'refused'})):
            rc = phases.run_phase('backfill', ['component'], None, dict.fromkeys(phases.PHASES, 1), self.messages.append)
        phase = collect.read_bound(self.ev, self.ev / self.PHASE)
        self.assertEqual((rc, phase['status'], phase['reason']), (1, 'FAIL', 'PHASE_REFUSED'))
        self.assertEqual(self.published_clause(), dict(self.MISSING, path=self.SCALE))

    def test_not_executed_judges_missing_sources(self):
        rc = phases.not_executed('backfill', 'PHASE_TIMEOUT_EARLIER', 'release_build')
        phase = collect.read_bound(self.ev, self.ev / self.PHASE)
        self.assertEqual((rc, phase['status'], phase['reason'], phase['cause_phase']),
                         (0, 'not_executed', 'PHASE_TIMEOUT_EARLIER', 'release_build'))
        self.assertEqual(self.published_clause(), dict(self.MISSING, path=self.SCALE))

    def test_phase_record_has_one_publisher(self):
        tree = ast.parse((PKG / 'phases.py').read_text())
        writers = {'bound_json', 'write_json', 'write_text', 'write_bytes', 'write', 'dump', 'open'}
        calls = [node for node in ast.walk(tree) if isinstance(node, ast.Call)]
        writes = [node for node in calls if getattr(node.func, 'attr', getattr(node.func, 'id', None)) in writers]
        self.assertEqual(len(writes), 1, f'phase write sites: {[node.lineno for node in writes]}')
        publisher = next(node for node in tree.body if isinstance(node, ast.FunctionDef) and node.name == '_publish_phase')
        self.assertIn(writes[0], ast.walk(publisher))
        self.assertEqual(ast.unparse(writes[0].func), 'collect.bound_json')
        judges = [node for node in calls if getattr(node.func, 'attr', None) == 'finish_backfill']
        self.assertEqual(len(judges), 1)
        self.assertIn(judges[0], ast.walk(publisher))
        self.assertLess(writes[0].lineno, judges[0].lineno)

    def test_missing_phase_is_still_not_run(self):
        self.finish()
        scale_probe.finish_backfill(self.ev)
        self.assertEqual(self.late()['clause'], self.MISSING)

    def test_every_source_is_bound_and_phase_changes_are_visible(self):
        self.run_phase()
        sources = self.late()['sources']
        required = {'.m4-run.json', self.PHASE, self.SCALE, 'm4/fixture.json', 'm4/fixture/manifest.json',
                    'm4/backfill/backfill-normal.json', 'm4/backfill/backfill-kill.json'}
        self.assertLessEqual(required, set(sources))
        for path, digest in sources.items():
            self.assertEqual(digest, hashlib.sha256((self.ev / path).read_bytes()).hexdigest(), path)
        phase = self.ev / self.PHASE
        phase.write_bytes(phase.read_bytes() + b' ')
        self.assertNotEqual(self.late()['sources'][self.PHASE], collect.sha256_file(phase))

    def test_scale_record_is_never_rewritten(self):
        self.run_phase()
        current = (self.ev / self.SCALE).stat()
        self.assertEqual((current.st_ino, current.st_mtime_ns), (self.scale_stat.st_ino, self.scale_stat.st_mtime_ns))
        self.assertEqual((self.ev / self.SCALE).read_bytes(), self.original)
        self.assertEqual(self.late()['sources'][self.SCALE], hashlib.sha256(self.original).hexdigest())

    def test_an_impossibly_short_phase_fails_the_clause_and_its_phase(self):
        rc, phase = self.drive_phase(1)
        self.assertEqual((rc, phase['status'], phase.get('reason'), phase.get('detail')),
                         (1, 'FAIL', 'RELEASE_CLAUSE', 'backfill: BACKFILL_SPANS'))
        got = self.published_clause()
        self.assertEqual((got['status'], got['reason']), ('FAIL', 'BACKFILL_SPANS'))

    def test_the_published_clause_decides_its_phase(self):
        """T10S4A-R-102: a clone's record that is gone when clause (2) is published: that clause fails the phase."""
        publish = scale_probe.finish_backfill

        def gone_first(ev, *args, **kwargs):
            (self.ev / 'm4/backfill/backfill-normal.json').unlink()
            return publish(ev, *args, **kwargs)
        with mock.patch.object(scale_probe, 'finish_backfill', gone_first):
            rc, phase = self.drive_phase(self.facts['phase']['elapsed_seconds'])
        clause = collect.read_bound(self.ev, self.ev / self.LATE)['clause']
        self.assertEqual((clause['status'], clause['reason']), ('NOT_RUN', 'SOURCE_MISSING'))
        self.assertEqual((rc, phase['status'], phase.get('reason'), phase.get('detail')),
                         (1, 'FAIL', 'RELEASE_CLAUSE', 'backfill: SOURCE_MISSING'))

    def test_a_malformed_clone_record_is_a_reason_of_the_clause(self):
        """T10S4A-R-113."""
        self.facts['clones']['backfill-normal']['invariants'] = []
        got = scale_judge.backfill_clause(self.facts['phase'], self.facts['clones'], self.facts['readback'],
                                          self.facts['control_runs'])
        self.assertEqual((got['status'], got['reason']), ('FAIL', 'OBSERVATION_INVALID'))

    def test_missing_clone_does_not_pass(self):
        self.finish()
        missing = 'm4/backfill/backfill-kill.json'
        (self.ev / missing).unlink()
        collect.bound_json(self.ev, self.ev / self.PHASE, dict(self.facts['phase'], phase='backfill'))
        scale_probe.finish_backfill(self.ev)
        self.assertEqual(self.late()['clause'], dict(self.MISSING, path=missing))

    def test_a_phase_from_another_run_cannot_pass(self):
        self.finish()
        other = dict(self.facts['phase'], phase='backfill', run={'exec_id': 'other'})
        phase = self.ev / self.PHASE
        phase.parent.mkdir(parents=True, exist_ok=True)
        phase.write_text(json.dumps(other))
        scale_probe.finish_backfill(self.ev)
        got = self.late()['clause']
        self.assertEqual((got['status'], got['reason']), ('FAIL', 'OBSERVATION_INVALID'))

    def test_a_manifest_digest_mismatch_cannot_pass(self):
        self.finish()
        collect.bound_json(self.ev, self.ev / self.PHASE, dict(self.facts['phase'], phase='backfill'))
        path = self.ev / 'm4/fixture/manifest.json'
        path.write_bytes(path.read_bytes() + b' ')
        scale_probe.finish_backfill(self.ev)
        got = self.late()['clause']
        self.assertEqual((got['status'], got['reason']), ('FAIL', 'OBSERVATION_INVALID'))

    def test_a_preexisting_clause_survives_and_fails_the_phase_that_cannot_write_its_own(self):
        path = self.ev / self.LATE
        collect.bound_json(self.ev, path, {'clause': self.MISSING})
        before = path.read_bytes()
        rc, phase = self.drive_phase(self.facts['phase']['elapsed_seconds'])
        self.assertEqual((rc, phase['status'], phase.get('reason')), (1, 'FAIL', 'RELEASE_CLAUSE'))
        self.assertIn('already recorded', phase['detail'])
        self.assertEqual(path.read_bytes(), before)
        self.assertTrue(any('backfill-clause.json' in msg for msg in self.messages), self.messages)


if __name__ == '__main__':
    unittest.main()

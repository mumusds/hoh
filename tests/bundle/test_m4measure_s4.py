"""M4-T10 S4 package A (AC-064-01, REQ-064): the facts the clause trace showed missing, their judges and the backfill
phase's own release clauses. Component tests with scripted binaries and hosts, never release evidence.
"""
import copy
import hashlib
import json
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest import mock

from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
import backfill, candidate_readback, collect, enospc_round, fixture_verify, scale_judge, scale_probe  # noqa: E402
from deadline import now as deadline_now  # noqa: E402
import test_m4measure as components  # noqa: E402

SAYS = 'hoh: database schema version 8 is newer than this binary supports (2)'


def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


class OldBinary(unittest.TestCase):
    """R3.3: the pinned old release refuses the database that the debug subcase upgraded."""

    def facts(self):
        return {'argv': ['hoh'], 'exit': 78, 'stderr': SAYS + '\n',
                'binary': {'path': 'bin/hoh', 'sha256': 'a' * 64, 'pinned': 'a' * 64},
                'database': {'path': 'm4/migration/upgraded.db', 'sha256': 'b' * 64, 'version': 8,
                             'before': {'state.db': 'b' * 64}, 'after': {'state.db': 'b' * 64}}}

    def test_the_clause_holds_each_fact(self):
        self.assertEqual(scale_judge.old_binary_clause(self.facts()), {'status': 'PASS', 'found': 8, 'supported': 2})
        self.assertEqual(scale_judge.old_binary_clause(None), {'status': 'NOT_RUN', 'reason': 'NO_UPGRADED_DATABASE'})
        cases = [('OLD_BINARY_NOT_REFUSED', 'exit', 0), ('OLD_BINARY_NOT_REFUSED', 'exit', 69),
                 ('OLD_BINARY_NOT_REFUSED', 'stderr', 'hoh: the host did not start'),
                 ('OLD_BINARY_VERSIONS', 'stderr', SAYS.replace('8', '9')),
                 *(('OLD_BINARY_VERSIONS', 'stderr', SAYS.replace('(2)', f'({n})')) for n in (1, 3, 7, 8)),
                 ('OLD_BINARY_DIGEST', 'binary', {'path': 'bin/hoh', 'sha256': 'c' * 64, 'pinned': 'a' * 64})]
        cases += [('OLD_BINARY_DATABASE_CHANGED', 'database', dict(self.facts()['database'], **change)) for change in (
            {'after': {'state.db': 'c' * 64}}, {'after': {'state.db': 'b' * 64, 'state.db-wal': 'd' * 64}},
            {'before': {'state.db': 'c' * 64}, 'after': {'state.db': 'c' * 64}})]
        cases.append(('OBSERVATION_INVALID', 'binary', None))
        for reason, field, value in cases:
            with self.subTest(reason=reason, value=value):
                got = scale_judge.old_binary_clause({**self.facts(), field: value})
                self.assertEqual((got['status'], got['reason']), ('FAIL', reason))

    def verifier(self, directory, script):
        """A Verifier with a source root of one binary, `script`, and the evidence of the debug subcase."""
        directory = Path(directory)
        root, work, evidence = directory / 'fixture', directory / 'work', directory / 'evidence'
        (root / 'bin').mkdir(parents=True)
        work.mkdir()
        (root / 'bin/hoh').write_text(script)
        got = fixture_verify.Verifier({'fixture_root': str(root)}, work, {}, evidence, ROOT, None, None)
        got.source = fixture_verify.Source(root)
        self.addCleanup(got.source.close)
        got.manifest = {'binaries': {'hoh': {'path': 'bin/hoh', 'sha256': sha(root / 'bin/hoh')}}}
        got.out.mkdir(parents=True)
        return got

    def upgraded(self, evidence):
        kept = evidence / 'm4/migration/upgraded.db'
        kept.parent.mkdir(parents=True)
        components.OutboxInvariants().write(kept, 'PRAGMA user_version = 8')
        collect.subrecord(evidence, 'migration', {'mode': 'component', 'gate': False, 'versions': {'after_upgrade': 8}}, [kept])

    def test_the_pinned_binary_opens_a_copy_and_its_answer_is_judged(self):
        refuses = f'#!/bin/sh\ntest -f .hoh/state.db || exit 1\necho "{SAYS}" >&2\nexit 78\n'
        writes = refuses.replace('test -f .hoh/state.db || exit 1', 'echo x >> .hoh/state.db')
        for name, script, codes, reason in (('refuses', refuses, [], None),
                                            ('writes', writes, ['FIXTURE_OLD_BINARY'], 'OLD_BINARY_DATABASE_CHANGED'),
                                            ('takes', '#!/bin/sh\nexit 0\n', ['FIXTURE_OLD_BINARY'], 'OLD_BINARY_NOT_REFUSED')):
            with self.subTest(name), tempfile.TemporaryDirectory() as d:
                v = self.verifier(d, script)
                self.upgraded(v.evidence)
                kept = sha(v.evidence / 'm4/migration/upgraded.db')
                v.old_binary()
                clause = v.record['clauses']['old_binary']
                self.assertEqual((clause['status'], clause.get('reason')), ('FAIL' if codes else 'PASS', reason), v.record)
                self.assertEqual([m['code'] for m in v.record['mismatches']], codes)
                self.assertEqual(v.record['old_binary']['argv'][1:], ['-p', 'refused', '--detach', '--output', 'json'])
                self.assertTrue((v.out / 'old-binary.stderr').is_file())
                self.assertEqual(sha(v.evidence / 'm4/migration/upgraded.db'), kept)
                self.assertFalse((v.work / 'old-binary').exists())

    def test_a_binary_that_is_not_the_pinned_one_is_never_started(self):
        """T10S4A-R-111."""
        with tempfile.TemporaryDirectory() as d:
            started = Path(d) / 'started'
            v = self.verifier(d, f'#!/bin/sh\n: > {started}\necho "{SAYS}" >&2\nexit 78\n')
            self.upgraded(v.evidence)
            v.manifest['binaries']['hoh']['sha256'] = 'a' * 64
            v.old_binary()
            self.assertEqual(v.record['clauses']['old_binary']['reason'], 'OLD_BINARY_DIGEST')
            self.assertEqual([m['code'] for m in v.record['mismatches']], ['FIXTURE_OLD_BINARY'])
            self.assertFalse(started.exists())
            self.assertFalse((v.work / 'old-binary').exists())

    def test_it_runs_before_a_clone_is_made_and_says_when_there_is_no_database(self):
        with tempfile.TemporaryDirectory() as d:
            v = self.verifier(d, '#!/bin/sh\nexit 0\n')
            seen = []
            v.callback = lambda step, _where: seen.append((step, copy.deepcopy(v.record.get('clauses'))))
            v.clones_step()
            self.assertEqual(seen, [('before_clone', {'old_binary': {'status': 'NOT_RUN', 'reason': 'NO_UPGRADED_DATABASE'}})])


class BackfillInputs(unittest.TestCase):
    """R1: what a clone's invariants compared is kept beside its record, so that the decision can be computed again."""

    def test_the_kept_maps_decide_again(self):
        case = components.OutboxInvariants()
        self.addCleanup(case.doCleanups)
        helper, project, db, readback = case.store()
        before, _bad = candidate_readback.outbox_before(helper, db, readback)
        case.settle(db)
        case.disagree(db)
        bad, facts = case.check(helper, project, db, readback, before)
        kept = json.loads(json.dumps(facts['compared']))
        again = [(name, was, now) for name, was, now in candidate_readback.compare(
            readback, kept['actual'], [key for key in readback if key in ('runs_by_state', 'events_by_kind')])]
        changed, settled = candidate_readback.outbox_changes(kept['before'], kept['outbox'], kept['receipts'], kept['runs'])
        self.assertEqual({b['field'] for b in bad}, {name for name, _was, _now in again} | {b['field'] for b in changed})
        self.assertEqual((len(again) + len(changed), settled), (len(bad), facts['outbox_settled']))
        self.assertGreaterEqual(len(changed), 2)

    def test_the_release_phase_writes_them_as_a_file_each_record_names(self):
        ev = components.BackfillRelease.evidence(self)

        def clone(name, *_args, **_kw):
            return {'clone': name, 'status': 'PASS', 'reason': None, 'failures': [], 'index': {'digest': 'd'},
                    'resources_ended': True, 'invariants': {'compared': {'actual': name}, 'outbox_settled': []}}
        service = types.SimpleNamespace(Backfill=components.BackfillRelease.service())
        with mock.patch.dict(sys.modules, {'private': service}), mock.patch.object(backfill, 'subcase', side_effect=clone):
            backfill.release_phase(ev, 500, lambda _text: None)
        for name in ('backfill-normal', 'backfill-kill'):
            rec = collect.read_bound(ev, ev / f'm4/backfill/{name}.json')['backfill']
            self.assertEqual(rec['invariants'], {'outbox_settled': []})
            self.assertEqual(rec['inputs']['path'], f'm4/backfill/{name}-inputs.json')
            self.assertEqual(json.loads(collect.checked_file(ev, rec['inputs']).read_text()), {'actual': name})


class ReleaseClauses(unittest.TestCase):
    """S2D-R8 for backfill: a scale clause or the ENOSPC round that is not PASS fails the phase, its records first. The
    late clause (2), judged from the phase's own record, is in test_m4measure_scale.py."""
    PASSED = {'status': 'PASS', 'reason': None}
    CLAUSES = ('decoded', 'explain', 'fixture', 'paging', 'query_p95', 'rebuild_control')

    def phase(self, clauses=None, field=None, clone=None, finish=None):
        """(exit code, summary, evidence) of the real release_phase over two clones that passed."""
        ev = components.BackfillRelease.evidence(self)

        def sub(name, *_args, **_kw):
            return {'clone': name, 'status': 'PASS', 'reason': None, 'failures': [], 'index': {'digest': 'd'},
                    'resources_ended': True, **(clone or {})}

        def ran(_evidence, _inputs, _bound, into, _say):
            into.update(name='enospc', **(field or self.PASSED))
        early = {'fixture': self.PASSED, 'backfill': {'status': 'NOT_RUN', 'reason': 'SOURCE_MISSING'}}
        late = {name: clause for name, clause in {**dict.fromkeys(self.CLAUSES, self.PASSED), **(clauses or {})}.items()
                if clause is not None and name != 'fixture'}
        service = types.SimpleNamespace(Backfill=components.BackfillRelease.service())
        with mock.patch.dict(sys.modules, {'private': service}), mock.patch.object(backfill, 'subcase', side_effect=sub), \
                mock.patch.object(enospc_round, 'run', side_effect=ran), \
                mock.patch.object(scale_probe, 'release_clauses', return_value=(early, {})), \
                mock.patch.object(scale_probe, 'clauses', return_value=late), \
                mock.patch.object(scale_probe, 'finish', side_effect=finish or scale_probe.finish):
            rc = backfill.release_phase(ev, 500, lambda _text: None)
        return rc, collect.read_bound(ev, ev / 'm4/backfill/phase.json')['backfill_phase'], ev

    def test_every_clause_passed(self):
        rc, summary, _ev = self.phase()
        self.assertEqual((rc, summary['status'], summary['reason'], summary['detail']), (0, 'PASS', None, None))

    def test_a_clause_or_the_round_that_is_not_pass_fails_the_phase_after_the_records(self):
        failed, not_run = {'status': 'FAIL', 'reason': 'PAGING_X'}, {'status': 'NOT_RUN', 'reason': 'SOURCE_MISSING'}
        for clauses, field, detail in (
                ({'paging': failed}, None, 'scale.paging: PAGING_X'),
                ({'explain': not_run}, None, 'scale.explain: SOURCE_MISSING'),
                ({'decoded': None}, None, 'scale.decoded: MISSING'),
                (None, {'status': 'FAIL', 'reason': 'FACILITY_MISSING'}, 'enospc: FACILITY_MISSING'),
                (None, {'status': 'NOT_EXECUTED', 'reason': 'ROUND_BUDGET'}, 'enospc: ROUND_BUDGET'),
                ({'paging': failed}, {'status': 'INCOMPLETE', 'reason': 'NOT_OBSERVED'},
                 'scale.paging: PAGING_X; enospc: NOT_OBSERVED')):
            with self.subTest(detail=detail):
                rc, summary, ev = self.phase(clauses, field)
                self.assertEqual((rc, summary['status'], summary['reason'], summary['detail']),
                                 (1, 'FAIL', 'RELEASE_CLAUSE', detail))
                self.assertEqual([c['status'] for c in summary['clones']], ['PASS', 'PASS'])
                self.assertIn('paging', collect.read_bound(ev, ev / 'm4/scale/record.json')['record']['clauses'])

    def test_what_is_not_a_clause_that_passed_is_said_and_the_answer_is_a_list(self):
        """T10S4A-R-104, R-113: each expected clause must be there and PASS, whatever stands in its place."""
        passed = dict.fromkeys(self.CLAUSES, self.PASSED)
        early = dict(passed, backfill={'status': 'NOT_RUN', 'reason': 'SOURCE_MISSING'})
        self.assertEqual(scale_judge.unpassed(early, self.PASSED), [])
        for name in self.CLAUSES:
            with self.subTest(missing=name):
                rest = {k: v for k, v in passed.items() if k != name}
                self.assertEqual(scale_judge.unpassed(rest, self.PASSED), [f'scale.{name}: MISSING'])
        for bad in (None, [], 'PASS', {}):
            with self.subTest(bad=bad):
                self.assertEqual(len(scale_judge.unpassed(dict(passed, paging=bad), self.PASSED)), 1)
                self.assertEqual(len(scale_judge.unpassed(passed, bad)), 1)
                self.assertEqual(len(scale_judge.unpassed(bad, self.PASSED)), len(self.CLAUSES))

    def test_a_clone_s_own_failure_keeps_its_reason(self):
        rc, summary, _ev = self.phase({'paging': {'status': 'FAIL', 'reason': 'PAGING_X'}},
                                      clone={'status': 'FAIL', 'reason': 'BACKFILL_READY_BOUND'})
        self.assertEqual((rc, summary['reason'], summary['detail']), (1, 'BACKFILL_READY_BOUND', None))

    def test_a_scale_record_that_cannot_be_written_fails_the_phase(self):
        rc, summary, ev = self.phase(finish=OSError('no space'))
        self.assertEqual((rc, summary['status'], summary['reason'], summary['detail']),
                         (1, 'FAIL', 'RELEASE_CLAUSE',
                          '; '.join([*(f'scale.{name}: MISSING' for name in self.CLAUSES), 'scale.record: OSError: no space'])))
        self.assertIn('no space', (ev / 'm4/scale/failed.txt').read_text())


class DecodedPages(unittest.TestCase):
    """R3.9: the product's own query function answers the recorded requests again over the stopped clone and says what it
    decoded and scanned."""

    def test_the_clause_holds_each_fact(self):
        page = {'status': 200, 'seqs': [1, 2], 'next_cursor': 'c', 'watermark': 9, 'bytes': 10}
        got = {'seqs': [1, 2], 'next_cursor': 'c', 'watermark': 9, 'descriptors_decoded': 500, 'fullscan_steps': 0}
        chains, last = [{'pages': [page, dict(page, seqs=[3])]}, {'pages': [page]}], dict(got, seqs=[3], descriptors_decoded=1)
        self.assertEqual(scale_judge.decoded_clause(chains, [got, last, got], False),
                         {'status': 'PASS', 'pages': 3, 'most': 500})
        cases = [('DECODED_OTHER_PAGE', {k: v}) for k, v in (('seqs', [1]), ('next_cursor', None), ('watermark', 8))]
        cases += [('DECODED_OVER', {'descriptors_decoded': 501}), ('DECODED_OVER', {'descriptors_decoded': None}),
                  *(('DECODED_UNDER', {'descriptors_decoded': n}) for n in (-1, 0, 1)),
                  ('DECODED_FULL_SCAN', {'fullscan_steps': 1}), ('DECODED_FULL_SCAN', {'fullscan_steps': None})]
        for reason, change in cases:
            with self.subTest(change=change):
                judged = scale_judge.decoded_clause(chains, [got, last, dict(got, **change)], False)
                self.assertEqual((judged['status'], judged['reason'], judged['page']), ('FAIL', reason, 2))
        for decoded in (None, [], [got, last], [got, last, got, got]):
            self.assertEqual(scale_judge.decoded_clause(chains, decoded, False)['reason'], 'DECODED_MISSING')
        self.assertEqual(scale_judge.decoded_clause([], [], False)['reason'], 'DECODED_MISSING')
        self.assertEqual(scale_judge.decoded_clause(chains, [got, last, got], True)['reason'], 'PROBE_TRUNCATED')

    def probe(self, answer):
        """The stopped part of a probe that recorded two pages, with `answer` (shell) as the tool: (probe, its directory)."""
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        directory = Path(temporary.name)
        (directory / 'tool').write_text(f'#!/bin/sh\necho "$@" > {directory}/argv\ncat > {directory}/input\n{answer}\n')
        (directory / 'tool').chmod(0o755)
        (directory / 'golden.json').write_text('{}')
        probe = scale_probe.Probe(deadline_now() + 1000, {}, golden=directory / 'golden.json',
                                  stats=[str(directory / 'tool'), 'stats', '--hoh', 'H'])
        first = '/v1/runs/run%2F1/timeline?limit=100&watermark=9&iteration_id=run%2F1%2Fiteration%2F2'
        page = {'status': 200, 'seqs': [1], 'watermark': 9, 'next_cursor': None}
        probe.chains = [{'filter': 'run', 'target': 'run/1', 'run': 'run/1', 'number': None,
                         'pages': [dict(page, path=first), dict(page, path=first + '&cursor=a%2Bb%3D')]}]
        with mock.patch.object(candidate_readback, 'select', return_value=[]):
            probe.stopped('no-helper', directory / 'project/.hoh/state.db')
        return probe, directory

    def test_the_tool_is_asked_every_recorded_request_over_the_stopped_clone(self):
        probe, directory = self.probe("echo '[1, 2]'")
        self.assertEqual((probe.failures, probe.done['stopped']), ([], True))
        self.assertEqual((directory / 'argv').read_text(), f'stats --hoh H --project {directory}/project\n')
        first = {'run_id': 'run/1', 'limit': 100, 'watermark': 9, 'iteration_id': 'run/1/iteration/2'}
        self.assertEqual(json.loads((directory / 'input').read_text()), [first, dict(first, cursor='a+b=')])
        self.assertEqual(probe.raw()['decoded.json'], [1, 2])

    def test_a_tool_that_fails_cuts_the_stopped_part_short(self):
        probe, _directory = self.probe("echo '[1, 2]'; echo refused >&2; exit 1")
        self.assertIsNone(probe.raw()['decoded.json'])
        self.assertIs(probe.done['stopped'], False)
        self.assertIn('refused', probe.failures[0]['error'])

    def test_the_release_phase_gives_the_measured_tool_and_host(self):
        ev, seen = components.BackfillRelease.evidence(self), {}

        def sub(name, *_args, **kw):
            seen[name] = kw['probe']
            return {'clone': name, 'status': 'FAIL', 'reason': 'X', 'failures': [], 'resources_ended': True}
        service = types.SimpleNamespace(Backfill=components.BackfillRelease.service())
        with mock.patch.dict(sys.modules, {'private': service}), mock.patch.object(backfill, 'subcase', side_effect=sub):
            backfill.release_phase(ev, 500, lambda _text: None)
        self.assertEqual(seen['backfill-normal'].stats, [str(ev / 'no-m4'), 'stats', '--hoh', str(ev / 'no-hoh')])


if __name__ == '__main__':
    unittest.main()

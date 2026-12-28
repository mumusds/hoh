"""M4-T10 S4 A, T10S4A-R-102: ONE verdict of clause (2) and ONE published pair, the phase record and the clause judged from
it. Component replay: the real phase runner, judge and publishers over the S1 facts (test_m4measure_scale.T10S4Backfill);
the manager, the clones and the clock are stood in. Never release evidence.
"""
import json
import unittest
from pathlib import Path
from unittest import mock

import test_m4measure_scale as scale
import collect, phases, scale_judge, scale_probe  # noqa: E402

PASS = {'status': 'PASS'}
BAD = {'status': 'FAIL', 'reason': 'INJECTED'}
CLONE = 'm4/backfill/backfill-normal.json'


class Publication(unittest.TestCase):
    """The review's table row by row: (exit, the phase on the disk, the clause, whether it names those bytes)."""

    def pair(self, verdicts=(None, None), *, phase_writes=(), clause_writes=(), before=None, cancel=False):
        """Drive one phase. `verdicts`: what the first and the second judgement give instead of their own; `before`: called
        before the second one; `phase_writes`, `clause_writes`: which writes of that record fail (1 is the first; -1 fails
        after the file is in its place)."""
        self.case = case = scale.T10S4Backfill()
        self.addCleanup(case.doCleanups)
        case.setUp()
        self.ev = case.ev
        self.judged, self.wrote = [], {case.PHASE: [], case.LATE: []}
        judge, write, publish = scale_probe.judge_backfill, collect.bound_json, phases._publish_phase
        fails = {case.PHASE: phase_writes, case.LATE: clause_writes}

        def judged(*args, **kwargs):
            if self.judged and before:
                before()
            clause, sources = judge(*args, **kwargs)
            clause = clause if len(self.judged) >= len(verdicts) or verdicts[len(self.judged)] is None \
                else dict(verdicts[len(self.judged)])
            self.judged.append(clause)
            return clause, sources

        def written(evidence, path, data):
            rel = str(Path(path).relative_to(evidence))
            if rel not in self.wrote:
                return write(evidence, path, data)
            self.wrote[rel].append(json.loads(json.dumps(data)))
            n = len(self.wrote[rel])
            if n in fails[rel]:
                raise OSError(5, 'no write')
            write(evidence, path, data)
            if -n in fails[rel]:
                raise OSError(5, 'no close')

        def twice(out, rec, say, **kwargs):
            """A cancel during the terminal write: the Exit lets it in and writes the record again (DC-PK1-LIFE P11)."""
            publish(out, rec, say, **kwargs)
            rec.update(status='FAIL', cancelled_by=15)
            publish(out, rec, say, **kwargs)

        run = phases.run_phase

        def ran(*args):
            self.rc = run(*args)
            return self.rc
        with (mock.patch.object(scale_probe, 'judge_backfill', judged), mock.patch.object(collect, 'bound_json', written),
              mock.patch.object(phases, '_publish_phase', twice if cancel else publish),
              mock.patch.object(phases, 'run_phase', ran)):
            try:
                case.drive_phase(case.facts['phase']['elapsed_seconds'])
            except collect.CollectError:   # it reads the phase record back; there may be none
                self.assertFalse((self.ev / case.PHASE).exists())
        return self.disk(case.PHASE), self.disk(case.LATE)

    def disk(self, rel):
        path = self.ev / rel
        return collect.read_bound(self.ev, path) if path.exists() else None

    def assert_pair(self, phase, late, detail, clause):
        """A failed phase with this detail, a clause that is this verdict, and it names the bytes that are on the disk."""
        self.assertEqual((self.rc, phase['status'], phase['reason'], phase['detail']),
                         (1, 'FAIL', 'RELEASE_CLAUSE', f'backfill: {detail}'))
        self.assertEqual((late['clause']['status'], late['clause']['reason']), clause)
        self.assert_bound(late)

    def assert_bound(self, late):
        for rel, digest in late['sources'].items():
            self.assertEqual(digest, collect.sha256_file(self.ev / rel), rel)
        self.assertIn(self.case.PHASE, late['sources'])

    def writes(self):
        return [data['status'] for data in self.wrote[self.case.PHASE]], \
            [data['clause']['status'] for data in self.wrote[self.case.LATE]]

    def test_a_pass_is_judged_twice_and_written_once(self):
        phase, late = self.pair()
        self.assertEqual((self.rc, phase['status'], late['clause']['status']), (0, 'PASS', 'PASS'))
        self.assert_bound(late)
        self.assertEqual((len(self.judged), self.writes()), (2, (['PASS'], ['PASS'])))

    def test_a_clone_record_gone_before_the_second_judgement(self):
        phase, late = self.pair(before=lambda: (self.ev / CLONE).unlink(missing_ok=True))
        self.assert_pair(phase, late, 'SOURCE_MISSING', ('NOT_RUN', 'SOURCE_MISSING'))
        self.assertEqual((len(self.judged), self.writes()), (2, (['PASS', 'FAIL'], ['NOT_RUN'])))

    def test_one_read_that_fails_once_in_either_judgement(self):
        read = Path.read_bytes
        for lost in (1, 2):
            with self.subTest(lost=lost):
                left = [lost]

                def once(path):
                    if str(path).endswith(CLONE):
                        left[0] -= 1
                        if left[0] == 0:
                            raise OSError(5, 'one read')
                    return read(path)
                with mock.patch.object(Path, 'read_bytes', once):
                    phase, late = self.pair()
                self.assertEqual([c['status'] for c in self.judged], ['FAIL', 'PASS'] if lost == 1 else ['PASS', 'FAIL'])
                self.assert_pair(phase, late, 'OBSERVATION_INVALID', ('FAIL', 'OBSERVATION_INVALID'))
                # Every source is there at the end, so each is named: the reader of the rows gets the clause's own reason.
                self.assertEqual(len(late['sources']), 7)

    def test_the_worse_verdict_counts_whichever_came_first(self):
        missing, other = {'status': 'NOT_RUN', 'reason': 'GONE'}, {'status': 'FAIL', 'reason': 'OTHER'}
        for verdicts, detail, clause in (
                ((BAD, None), 'INJECTED', ('FAIL', 'INJECTED')), ((None, BAD), 'INJECTED', ('FAIL', 'INJECTED')),
                ((BAD, PASS), 'INJECTED', ('FAIL', 'INJECTED')), ((missing, PASS), 'GONE', ('NOT_RUN', 'GONE')),
                ((missing, BAD), 'INJECTED', ('FAIL', 'INJECTED')), ((BAD, missing), 'INJECTED', ('FAIL', 'INJECTED')),
                ((BAD, other), 'INJECTED', ('FAIL', 'INJECTED'))):
            with self.subTest(verdicts=verdicts):
                phase, late = self.pair(verdicts)
                self.assert_pair(phase, late, detail, clause)
                self.assertEqual(len(self.judged), 2)
                self.assertEqual(len(self.wrote[self.case.LATE]), 1)
                # The phase first, the clause after it.
                self.assertEqual(self.wrote[self.case.PHASE][-1]['status'], 'FAIL')

    def test_only_the_word_pass_passes_and_the_reason_never_decides(self):
        for status in ('NOT_RUN', 'FAIL', 'UNKNOWN', 'pass', '', None, True):
            for reason in ({}, {'reason': None}, {'reason': ''}, {'reason': ' '}, {'reason': 7}):
                for n in (0, 1):
                    with self.subTest(status=status, reason=reason, judgement=n + 1):
                        verdict = dict(reason, status=status)
                        phase, late = self.pair((verdict, None) if n == 0 else (None, verdict))
                        self.assert_pair(phase, late, 'CLAUSE_NOT_PASS', (status, 'CLAUSE_NOT_PASS'))

    def test_the_first_phase_write_fails(self):
        phase, late = self.pair(phase_writes=(1,))
        self.assertEqual((self.rc, phase, late, len(self.judged)), (1, None, None, 1))

    def test_the_clause_write_fails(self):
        """In its place already or not: no PASS clause stays beside the phase."""
        for n in (1, -1):
            with self.subTest(n=n):
                phase, late = self.pair(clause_writes=(n,))
                self.assertEqual((self.rc, phase['status'], phase['reason']), (1, 'FAIL', 'RELEASE_CLAUSE'))
                self.assertIn('no write' if n == 1 else 'no close', phase['detail'])
                self.assertNotEqual((late or {'clause': BAD})['clause']['status'], 'PASS')
                self.assertEqual(len(self.judged), 2)

    def test_the_phase_cannot_be_written_again(self):
        phase, late = self.pair((None, BAD), phase_writes=(2,))
        self.assertEqual((self.rc, phase['status']), (1, 'PASS'))
        self.assertEqual((late['clause']['status'], late['clause']['reason']), ('FAIL', 'INJECTED'))
        self.assert_bound(late)
        self.assertTrue([m for m in self.case.messages if 'm4/phases/backfill.json' in m], self.case.messages)

    def test_neither_record_can_be_written_again(self):
        """No pair that says PASS, however far the clause's write came."""
        for n in (1, -1):
            with self.subTest(n=n):
                phase, late = self.pair(phase_writes=(2,), clause_writes=(n, 2))
                self.assertEqual((self.rc, phase['status']), (1, 'PASS'))
                self.assertNotEqual((late or {'clause': BAD})['clause']['status'], 'PASS')

    def test_a_cancel_during_the_publication_binds_the_clause_to_the_last_record(self):
        for verdicts, status in (((None, None), 'PASS'), ((None, BAD), 'FAIL')):
            with self.subTest(status=status):
                phase, late = self.pair(verdicts, cancel=True)
                self.assertEqual((self.rc, phase['status'], phase['cancelled_by']), (1, 'FAIL', 15))
                self.assertEqual((late['clause']['status'], len(self.judged)), (status, 2))
                self.assert_bound(late)

    def test_a_judge_that_raises_is_no_verdict_that_passes(self):
        """What the judge did not foresee is a failure of the clause too, in both judgements."""
        for n in (0, 1):
            with self.subTest(judgement=n + 1):
                calls, judge = [], scale_judge.backfill_clause

                def raising(*args):
                    calls.append(1)
                    if len(calls) == n + 1:
                        raise AttributeError('unforeseen')
                    return judge(*args)
                with mock.patch.object(scale_judge, 'backfill_clause', raising):
                    phase, late = self.pair()
                self.assert_pair(phase, late, 'OBSERVATION_INVALID', ('FAIL', 'OBSERVATION_INVALID'))

    def test_a_clause_that_was_there_before_is_never_replaced(self):
        case = scale.T10S4Backfill()
        self.addCleanup(case.doCleanups)
        case.setUp()
        finish = case.finish

        def finish_and_plant():
            finish()
            collect.bound_json(case.ev, case.ev / case.LATE, {'clause': PASS, 'sources': {}})
        case.finish = finish_and_plant
        rc, phase = case.drive_phase(case.facts['phase']['elapsed_seconds'])
        self.assertEqual((rc, phase['status'], phase['reason']), (1, 'FAIL', 'RELEASE_CLAUSE'))
        self.assertEqual(collect.read_bound(case.ev, case.ev / case.LATE)['sources'], {})


if __name__ == '__main__':
    unittest.main()

"""M4-T10 S4 package A (AC-064-01, REQ-064): the facts the clause trace showed missing, their judges and the backfill
phase's own release clauses. Component tests with scripted binaries and hosts, never release evidence.
"""
import copy
import hashlib
import json
import sys
import tempfile
import unittest
from pathlib import Path

from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
import collect, fixture_verify, scale_judge  # noqa: E402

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
                 ('OLD_BINARY_VERSIONS', 'stderr', SAYS.replace('(2)', '(8)')),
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

    def test_it_runs_before_a_clone_is_made_and_says_when_there_is_no_database(self):
        with tempfile.TemporaryDirectory() as d:
            v = self.verifier(d, '#!/bin/sh\nexit 0\n')
            seen = []
            v.callback = lambda step, _where: seen.append((step, copy.deepcopy(v.record.get('clauses'))))
            v.clones_step()
            self.assertEqual(seen, [('before_clone', {'old_binary': {'status': 'NOT_RUN', 'reason': 'NO_UPGRADED_DATABASE'}})])


if __name__ == '__main__':
    unittest.main()

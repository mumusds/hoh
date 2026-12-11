#!/usr/bin/env python3
"""Diagnostic regressions for ADR-044's statement/preparation comparison."""
import sys
import unittest

import cr046_s2a_sql_compare as compare
import cr046_s2b_sql_compare as s2b


class PreparationPlacement(unittest.TestCase):
    def statements(self, source):
        return compare.statements(source, 'evidence', compare.functions(source))

    def test_ts2a_r100_hoisting_a_prepare_out_of_its_loop_is_not_equal(self):
        source = (compare.ROOT / compare.PERSISTENCE / 'closing.rs').read_text()
        header, body = compare.functions(source)['evidence']
        source = source[header[0].start:body[-1].end] + '\n}'
        loop = '    for attempt in attempts {\n'
        self.assertEqual(source.count(loop), 1)
        preparation = source.split(loop)[1].splitlines(keepends=True)[0]
        self.assertIn('tx.prepare(EVIDENCE_OF_ATTEMPT)', preparation)
        original = loop + preparation
        hoisted = preparation.removeprefix('    ') + loop
        self.assertEqual(source.count(original), 1)
        self.assertNotEqual(self.statements(source), self.statements(source.replace(original, hoisted)))

    def test_nested_loops_and_while_conditions_retain_their_preparation_context(self):
        source = '''fn evidence(conn: &Connection) {
            for task in tasks { while ready { conn.prepare("SELECT 1"); } }
        }'''
        hoisted = '''fn evidence(conn: &Connection) {
            for task in tasks { conn.prepare("SELECT 1"); while ready {} }
        }'''
        self.assertNotEqual(self.statements(source), self.statements(hoisted))


class IntegratedBaseline(unittest.TestCase):
    def test_s3_mode_skips_only_read_handle_equality(self):
        paths = ('read_handle.rs', 'query_sql.rs', 'query_sql/identities.rs', 'query_sql/readers.rs')
        for changed in paths:
            def read(commit, path):
                return 'changed' if commit == 'new' and path == changed else 'same'
            with self.subTest(changed=changed):
                with self.assertRaisesRegex(AssertionError, changed.replace('.', r'\.')):
                    compare.compare_preparation('old', 'new', read)
                if changed == 'read_handle.rs':
                    compare.compare_preparation('old', 'new', read, s3=True)
                else:
                    with self.assertRaisesRegex(AssertionError, changed.replace('.', r'\.')):
                        compare.compare_preparation('old', 'new', read, s3=True)

    def test_s3_step0_covers_status_and_shared_budget_readers(self):
        self.assertEqual(s2b.SCOPE.get('status_projection'), (
            'load', 'blocked_tasks', 'run_times', 'budget_caps', 'budget_risks',
            'project_repo', 'last_accepted', 'spec_by_sha', 'spec_task_requirements',
            'candidate_ac_rows',
        ))
        self.assertEqual(s2b.SCOPE.get('budget_view'), ('rows', 'run_caps'))

    def test_s4_session_model_is_in_the_s2b_comparison(self):
        self.assertIn('latest_session_model', s2b.SCOPE['activity_projection'])

    def test_prepared_reader_accepts_the_split_and_an_already_split_baseline(self):
        raw = compare.tokens('fn evidence_where(conn: &Connection, sql: &str)')
        typed = compare.tokens("fn evidence_where(statement: &mut Statement<'_>)")
        original = [compare.Statement('sql', 'prepare', 'prepare')]
        self.assertFalse(compare.prepared_reader(original, [], [raw, typed]))
        self.assertTrue(compare.prepared_reader([], [], [typed, typed]))
        for before, after, headers in [
            ([], [], [raw, typed]),
            (original, [], [raw, raw]),
            (original, original, [raw, typed]),
            (original, [], [typed, typed]),
            ([compare.Statement('sql', 'prepare_cached', 'prepare_cached')], [], [raw, typed]),
            ([compare.Statement('sql', 'prepare', 'prepare', ('for#0:row',))], [], [raw, typed]),
        ]:
            with self.subTest(before=before, after=after), self.assertRaises(AssertionError):
                compare.prepared_reader(before, after, headers)

    def test_rechecking_keeps_existing_bytes_and_initial_conversion_stays_exhaustive(self):
        h = {'variant:H': b'SELECT 1'}
        a = h | {'variant:A': b'SELECT 2'}
        b = a | {'variant:B': b'SELECT 3'}
        self.assertEqual(compare.compare_variants([h, a], {'variant:A'}, False), {'variant:A'})
        self.assertEqual(compare.compare_variants([a, b], {'variant:A'}, True, outside=1), {'variant:B'})
        # BATCH10-R-101: each recheck states its true OUTSIDE count, so only the named defect can refuse it.
        for values, used, rechecking, outside, reason in [
            ([h, b], {'variant:A'}, False, None, 'not exactly converted'),  # No addition left unchecked.
            ([a, b], {'variant:A', 'variant:B'}, True, 0, 'introduced'),  # A recheck cannot introduce an S2a name.
            ([a, h], {'variant:H'}, True, 0, 'removed'),  # An existing variant cannot disappear.
            ([a, a | {'variant:A': b'SELECT 4'}], {'variant:A'}, True, 0, 'changed'),
            ([a, a | {'variant:H': b'SELECT 4'}], {'variant:A'}, True, 0, 'changed'),
        ]:
            with self.subTest(used=used, rechecking=rechecking), self.assertRaisesRegex(AssertionError, reason):
                compare.compare_variants(values, used, rechecking, outside)

    def test_batch10_r101_recheck_asserts_the_outside_count(self):
        h = {'variant:H': b'SELECT 1'}
        a = h | {'variant:A': b'SELECT 2'}
        b = a | {'variant:B': b'SELECT 3'}
        # A recheck that only printed its OUTSIDE count passed with any number of foreign additions.
        with self.assertRaisesRegex(AssertionError, 'OUTSIDE'):
            compare.compare_variants([a, b], {'variant:A'}, True)
        self.assertEqual(compare.compare_variants([a, b], {'variant:A'}, True, outside=1), {'variant:B'})
        for wrong in (0, 2):
            with self.subTest(outside=wrong), self.assertRaisesRegex(AssertionError, 'OUTSIDE'):
                compare.compare_variants([a, b], {'variant:A'}, True, outside=wrong)
        # An initial conversion has no foreign additions; a stated count must be zero.
        self.assertEqual(compare.compare_variants([h, a], {'variant:A'}, False, outside=0), {'variant:A'})
        with self.assertRaisesRegex(AssertionError, 'OUTSIDE'):
            compare.compare_variants([h, a], {'variant:A'}, False, outside=1)

    def test_batch10_r101_command_line_passes_the_outside_count(self):
        seen = {}
        original, argv = compare.compare, sys.argv
        compare.compare = lambda old, new, **kw: seen.update(kw)
        sys.argv = ['cr046_s2a_sql_compare.py', 'HEAD', 'HEAD', '--outside', '3']
        try:
            compare.main()
        finally:
            compare.compare, sys.argv = original, argv
        self.assertEqual(seen.get('outside'), 3)


if __name__ == '__main__':
    unittest.main()

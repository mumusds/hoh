#!/usr/bin/env python3
"""Diagnostic regressions for ADR-044's statement/preparation comparison."""
import unittest

import cr046_s2a_sql_compare as compare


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


if __name__ == '__main__':
    unittest.main()

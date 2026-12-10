#!/usr/bin/env python3
"""M1: compiler outcomes must refuse access, never pass on a malformed carrier."""
import json
from pathlib import Path
import unittest

import cr046_typed_mutants as probes


class Classification(unittest.TestCase):
    def error(self, code, message='access refused', inside=True):
        return dict(code=code, message=message, in_insertion=inside, site='degraded', tree='s3')

    def test_malformed_names_and_carriers_never_match(self):
        for code in ('E0412', 'E0425', 'E0432', 'E0433', 'E0364', 'E0365'):
            with self.subTest(code=code):
                self.assertFalse(probes.matches(code, 101, [self.error(code)]))
        error = self.error('E0599', 'no variant or associated item named `Typo` found')
        self.assertFalse(probes.matches('E0599', 101, [error]))

    def test_all_diagnostics_are_located_refusals_and_expected_code_is_present(self):
        errors = [
            dict(self.error('E0616', 'field `conn` of struct `GetRunTx` is private'), form='E8'),
            dict(self.error('E0599', 'no method named `raw` found for reference `&dyn Reads` in the current scope'), form='E8'),
        ]
        self.assertTrue(probes.matches('E0616', 101, errors, ['E0616', 'E0599']))
        for extra in (self.error('E0425'), self.error('E0616', inside=False), self.error('E0308')):
            self.assertFalse(probes.matches('E0616', 101, errors + [extra], ['E0616', 'E0599']))
        self.assertFalse(probes.matches('E0616', 101, errors[1:], ['E0616', 'E0599']))
        self.assertFalse(probes.matches('E0616', 0, errors, ['E0616', 'E0599']))
        self.assertTrue(probes.matches(0, 0, []))
        self.assertFalse(probes.matches(0, 0, errors))

    def test_every_primary_span_is_inside_the_insertion(self):
        spans = [{'file': 'probe.rs', 'first': 5, 'last': 5}]
        primary = lambda line: dict(file_name='probe.rs', line_start=line, line_end=line, is_primary=True)
        message = dict(level='error', code={'code': 'E0308'}, message='mismatched types', spans=[primary(5), primary(8)])
        log = json.dumps(dict(reason='compiler-message', message=message))
        self.assertFalse(probes.diagnostics(log, spans)[0]['in_insertion'])
        message['spans'] = [primary(5)]
        log = json.dumps(dict(reason='compiler-message', message=message))
        self.assertTrue(probes.diagnostics(log, spans)[0]['in_insertion'])

    def test_e11_closed_enum_absence_is_a_refusal_only_for_e11(self):
        for wording in ('variant or associated item', 'variant, associated function, or constant'):
            error = self.error('E0599', f'no {wording} named `Unlisted` found for enum `ReadSql` in the current scope')
            error.update(form='E11', read_sql_absence={'name': 'Unlisted', 'absent': True})
            self.assertFalse(probes.malformed(error), 'E11 deliberately names an absent closed-enum variant')
            self.assertTrue(probes.matches('E0599', 101, [error]))
            for form in probes.FORMS:
                if form != 'E11':
                    with self.subTest(form=form, wording=wording):
                        other = dict(error, form=form)
                        self.assertTrue(probes.malformed(other))
                        self.assertFalse(probes.matches('E0599', 101, [other]))
            for tree in ('s2', 's3'):
                with self.subTest(tree=tree, variant_present=True):
                    present = dict(error, read_sql_absence={'tree': tree, 'name': 'Unlisted', 'absent': False})
                    self.assertTrue(probes.malformed(present))
                    self.assertFalse(probes.matches('E0599', 101, [present]))
            for changed in (
                dict(error, in_insertion=False),
                dict(error, read_sql_absence=None),
                dict(error, read_sql_absence={'name': 'Different', 'absent': True}),
                dict(error, message=error['message'].replace('`ReadSql`', '`RouteSql`')),
            ):
                self.assertTrue(probes.malformed(changed))
                self.assertFalse(probes.matches('E0599', 101, [changed]))

    def test_review_b_p1_p2_p3_p6_are_malformed_and_p4_stays_malformed(self):
        # Review B's unrelated method, carrier, enum reuse and trait-bound probes.
        cases = [
            ('P1', 'E11', 'E0599', 'no method named `bogus_typo` found for struct `String` in the current scope', []),
            ('P2', 'C1', 'E0599', 'no method named `bogus_typo` found for struct `String` in the current scope', []),
            ('P3', 'M1', 'E0308', 'mismatched types', [{'label': 'expected `u32`, found `&str`'}]),
            ('P4', 'C1', 'E0599', 'no variant or associated item named `Unlisted` found for enum `ReadSql` in the current scope', []),
            ('P6', 'E11', 'E0599', 'the method `clone` exists for struct `String`, but its trait bounds were not satisfied', []),
        ]
        for name, form, code, message, spans in cases:
            error = dict(self.error(code, message), form=form, primary_spans=spans,
                         read_sql_absence={'name': 'Unlisted', 'absent': True})
            with self.subTest(probe=name):
                self.assertTrue(probes.malformed(error))
                self.assertEqual(probes.classification(error, [code]), 'MALFORMED')
                self.assertFalse(probes.matches(code, 101, [error]))

    def test_review_b_p5_outside_primary_span_is_never_labelled_refusal(self):
        error = dict(self.error('E0308', 'mismatched types', inside=False), form='M1',
                     site='root', primary_spans=[{'label': "expected `&Connection`, found `&GetRunTx<'_>`"}])
        self.assertFalse(probes.matches('E0308', 101, [error]))
        self.assertNotEqual(probes.classification(error, ['E0308']), 'REFUSAL')

    def test_each_refusal_form_rejects_unrelated_diagnostic_with_its_code(self):
        pairs = probes.PAIRS + probes.legacy_pairs(Path(__file__).resolve().parents[2])
        for pair in pairs:
            for tree, code in pair['expected'].items():
                if code in (0, 'G2-part5'):
                    continue
                with self.subTest(form=pair['form'], site=pair['site'], tree=tree):
                    error = dict(self.error(code, 'unrelated carrier error'), form=pair['form'])
                    self.assertTrue(probes.malformed(error))
                    self.assertFalse(probes.matches(code, 101, [error]))

    def test_method_refusals_require_both_the_method_and_receiver(self):
        for form, method in [('C1', 'query_row'), ('C2', 'prepare'), ('M2', 'query_row'),
                             ('M4b', 'query_row'), ('M6', 'query_row'), ('E1', 'prepare'),
                             ('E2', 'prepare'), ('E8', 'raw'), ('C450-c', 'statement'),
                             ('ATK1-f', 'route'), ('DCa-lower', 'execute'),
                             ('NEW-H-gap', 'execute_batch')]:
            for message in (
                f'no method named `{method}` found for reference `&String` in the current scope',
                'no method named `bogus_typo` found for reference `&dyn Reads` in the current scope',
            ):
                with self.subTest(form=form, message=message):
                    error = dict(self.error('E0599', message), form=form)
                    self.assertTrue(probes.malformed(error))
                    self.assertFalse(probes.matches('E0599', 101, [error]))

    def test_s5_n9_refusals_name_the_consumed_port_and_missing_clone(self):
        for form, code, message in (
            ('N9-second-projection', 'E0382', 'use of moved value: `port`'),
            ('N9-clone', 'E0599', 'no method named `clone` found for struct `GetRunPort` in the current scope'),
        ):
            error = dict(self.error(code, message), form=form, site='handler', tree='s5')
            with self.subTest(form=form):
                self.assertTrue(probes.matches(code, 101, [error]))
                self.assertEqual(probes.classification(error, [code]), 'REFUSAL')
                for changed in (
                    dict(error, in_insertion=False),
                    dict(error, message=message.replace('`port`', '`unrelated`').replace('`GetRunPort`', '`String`')),
                    dict(error, site='root'),
                    dict(error, tree='s2'),
                ):
                    self.assertFalse(probes.matches(code, 101, [changed]))



if __name__ == '__main__':
    unittest.main()

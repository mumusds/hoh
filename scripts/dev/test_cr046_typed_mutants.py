#!/usr/bin/env python3
"""M1: compiler outcomes must refuse access, never pass on a malformed carrier."""
import json
import unittest

import cr046_typed_mutants as probes


class Classification(unittest.TestCase):
    def error(self, code, message='access refused', inside=True):
        return dict(code=code, message=message, in_insertion=inside)

    def test_malformed_names_and_carriers_never_match(self):
        for code in ('E0412', 'E0425', 'E0432', 'E0433', 'E0364', 'E0365'):
            with self.subTest(code=code):
                self.assertFalse(probes.matches(code, 101, [self.error(code)]))
        error = self.error('E0599', 'no variant or associated item named `Typo` found')
        self.assertFalse(probes.matches('E0599', 101, [error]))

    def test_all_diagnostics_are_located_refusals_and_expected_code_is_present(self):
        errors = [self.error('E0616'), self.error('E0599', 'no method named `raw` found')]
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


if __name__ == '__main__':
    unittest.main()

"""Terminal width data (CR-028 §4 rule 1): the locked Unicode data, its manifest and the Unicode License notice, and
the corpus generated from that data."""
import hashlib
import importlib.util
import json
import re
import unittest

from helpers import ROOT

WIDTH = ROOT / 'tests/fixtures/terminal-width'
MANIFEST = WIDTH / 'manifest.json'
VERSION = '16.0.0'
SOURCES = {
    'UnicodeData.txt': 'https://www.unicode.org/Public/16.0.0/ucd/UnicodeData.txt',
    'emoji-variation-sequences.txt': 'https://www.unicode.org/Public/16.0.0/ucd/emoji/emoji-variation-sequences.txt',
    'emoji-test.txt': 'https://www.unicode.org/Public/emoji/16.0/emoji-test.txt',
}


def digest(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def manifest() -> dict:
    return json.loads(MANIFEST.read_text(encoding='utf-8'))


class LockedUnicodeData(unittest.TestCase):
    def test_the_manifest_names_each_locked_file_with_its_source_bytes_and_digest(self):
        unicode = manifest()['unicode']
        self.assertEqual(unicode['version'], VERSION)
        files = {entry['name']: entry for entry in unicode['files']}
        self.assertEqual(set(files), set(SOURCES))
        for name, source in SOURCES.items():
            entry = files[name]
            self.assertEqual(entry['source'], source)
            self.assertEqual(entry['path'], f'tests/fixtures/terminal-width/ucd/{VERSION}/{name}')
            data = (ROOT / entry['path']).read_bytes()
            self.assertEqual(entry['bytes'], len(data), name)
            self.assertEqual(entry['sha256'], digest(data), name)

    def test_nothing_but_the_locked_files_lies_in_the_data_directory(self):
        found = sorted(p.name for p in (WIDTH / 'ucd').rglob('*') if p.is_file())
        self.assertEqual(found, sorted(SOURCES))
        self.assertEqual([p.name for p in (WIDTH / 'ucd').iterdir()], [VERSION])

    def test_the_emoji_files_state_the_locked_emoji_version(self):
        emoji = manifest()['unicode']['emoji_version']
        self.assertEqual(emoji, '16.0')
        test = (WIDTH / f'ucd/{VERSION}/emoji-test.txt').read_text(encoding='utf-8')
        self.assertIn(f'\n# Version: {emoji}\n', test)
        variation = (WIDTH / f'ucd/{VERSION}/emoji-variation-sequences.txt').read_text(encoding='utf-8')
        self.assertIn(f'\n# Used with Emoji Version {emoji} and subsequent minor revisions (if any)\n', variation)

    def test_the_unicode_license_notice_is_the_fetched_license_text(self):
        license = manifest()['unicode']['license']
        self.assertEqual(license['source'], 'https://www.unicode.org/license.txt')
        self.assertEqual(license['notice'], 'THIRD_PARTY_NOTICES.md')
        notices = (ROOT / license['notice']).read_text(encoding='utf-8')
        blocks = re.findall(r'\n```text unicode-license\n(.*?\n)```\n', notices, re.S)
        self.assertEqual(len(blocks), 1, 'one fenced Unicode License block')
        self.assertTrue(blocks[0].startswith('UNICODE LICENSE V3\n'))
        self.assertEqual(license['sha256'], digest(blocks[0].encode('utf-8')))


def generator():
    spec = importlib.util.spec_from_file_location('gen_corpus', ROOT / 'tools/terminal-width/gen_corpus.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class Corpus(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.gen = generator()
        cls.data = cls.gen.locked_data(ROOT)
        cls.built = cls.gen.build(cls.data)
        cls.committed = json.loads((WIDTH / 'corpus.json').read_text(encoding='utf-8'))

    def test_the_committed_corpus_is_item_by_item_the_one_regenerated_from_the_locked_data(self):
        expected = self.gen.union(self.data)
        self.assertEqual(self.gen.compare(expected, self.committed), {'missing': [], 'extra': [], 'duplicates': []})
        self.assertEqual(self.gen.items(self.built), self.gen.items(self.committed))
        self.assertEqual((WIDTH / 'corpus.json').read_text(encoding='utf-8'), self.gen.render(self.built))

    def test_a_missing_item_fails_the_comparison(self):
        expected = {(0x41,), (0x42,), (0x43,), (0x2708, 0xFE0F)}
        doc = {'single_code_point_ranges': [['0041', '0042']], 'sequences': [{'code_points': ['2708', 'FE0F']}]}
        self.assertEqual(self.gen.compare(expected, doc), {'missing': ['0043'], 'extra': [], 'duplicates': []})
        doc = {'single_code_point_ranges': [['0041', '0043']], 'sequences': []}
        self.assertEqual(self.gen.compare(expected, doc)['missing'], ['2708 FE0F'])

    def test_an_extra_item_fails_the_comparison(self):
        expected = {(0x41,), (0x2708, 0xFE0F)}
        doc = {'single_code_point_ranges': [['0041', '0042']],
               'sequences': [{'code_points': ['2708', 'FE0F']}, {'code_points': ['2708', 'FE0E']}]}
        self.assertEqual(self.gen.compare(expected, doc), {'missing': [], 'extra': ['0042', '2708 FE0E'], 'duplicates': []})

    def test_a_duplicate_item_fails_the_comparison(self):
        expected = {(0x41,), (0x42,), (0x43,), (0x2708, 0xFE0F)}
        overlapping = {'single_code_point_ranges': [['0041', '0042'], ['0042', '0043']],
                       'sequences': [{'code_points': ['2708', 'FE0F']}]}
        self.assertEqual(self.gen.compare(expected, overlapping), {'missing': [], 'extra': [], 'duplicates': ['0042']})
        repeated = {'single_code_point_ranges': [['0041', '0043']],
                    'sequences': [{'code_points': ['2708', 'FE0F']}, {'code_points': ['2708', 'FE0F']}]}
        self.assertEqual(self.gen.compare(expected, repeated)['duplicates'], ['2708 FE0F'])
        single_as_sequence = {'single_code_point_ranges': [['0041', '0043']],
                              'sequences': [{'code_points': ['2708', 'FE0F']}, {'code_points': ['0041']}]}
        self.assertEqual(self.gen.compare(expected, single_as_sequence)['duplicates'], ['0041'])

    def test_the_union_holds_each_part_and_nothing_excluded(self):
        union = self.gen.union(self.data)
        singles = {item[0] for item in union if len(item) == 1}
        self.assertTrue(set(range(0x20, 0x7F)) <= singles, 'printable ASCII')
        # Assigned and not a control: letters and format characters (Cf) are in; controls (Cc), surrogates (Cs, no
        # UTF-8 form), private use (Co) and unassigned code points (Cn, no UnicodeData.txt entry) are out.
        for cp in (0x4E2D, 0x9FFF, 0x3400, 0x20000, 0x323AF, 0xAC00, 0x200D, 0x00AD, 0x0301):
            self.assertIn(cp, singles, f'{cp:04X}')
        for cp in (0x00, 0x09, 0x1F, 0x7F, 0x85, 0x9F, 0xD800, 0xDFFF, 0xE000, 0xF8FF, 0xF0000, 0x10FFFD, 0x0378,
                   0xFDD0, 0xFFFE, 0x10FFFF):
            self.assertNotIn(cp, singles, f'{cp:04X}')
        # CR-028's count of UCD 16.0's assigned, non-control single code points: General_Category not Cc, Cs or Co.
        self.assertEqual(len(singles), 154998)
        sequences = {item for item in union if len(item) > 1}
        test = (WIDTH / f'ucd/{VERSION}/emoji-test.txt').read_text(encoding='utf-8')
        rgi = {tuple(int(x, 16) for x in line.split(';')[0].split()) for line in test.splitlines()
               if re.search(r';\s*fully-qualified\s*#', line)}
        self.assertEqual(len(rgi), 3781)
        self.assertTrue({s for s in rgi if len(s) > 1} <= sequences)
        self.assertTrue({s[0] for s in rgi if len(s) == 1} <= singles)
        variation = (WIDTH / f'ucd/{VERSION}/emoji-variation-sequences.txt').read_text(encoding='utf-8')
        pairs = {tuple(int(x, 16) for x in line.split(';')[0].split()) for line in variation.splitlines()
                 if line and not line.startswith('#')}
        self.assertEqual(len(pairs), 742)
        self.assertTrue(pairs <= sequences)
        # Minimally-qualified and unqualified forms are not RGI: one that no other part names stays out.
        self.assertNotIn((0x1F441, 0x200D, 0x1F5E8), sequences)
        # Raw sequences, never normalised: the decomposed é and the precomposed one are two items.
        self.assertIn((0x65, 0x301), sequences)
        self.assertIn(0xE9, singles)
        self.assertIn((0x1F1E6, 0x1F1E6), sequences, 'a regional indicator pair that is not a flag')

    def test_the_named_clusters_are_the_ones_the_cr_text_names(self):
        text = (ROOT / 'docs/cr/CR-028-m4-detailed-spec.md').read_text(encoding='utf-8')
        sentence = self.gen.named_sentence()
        self.assertEqual(text.count(sentence), 1, 'the named-cluster sentence of CR-028 §4 rule 1, verbatim')
        rule = next(line for line in text.splitlines() if line.startswith('1. **由锁定数据生成完整语料'))
        self.assertIn(sentence, rule)
        # A named cluster left in the descriptive text would be missing from the list: that text is words only.
        for words in self.gen.named_words():
            self.assertRegex(words, r'^[\u4e00-\u9fffA-Za-z/“”]+$')
        named = {tuple(c['code_points']) for p in self.built['named_clusters'] for c in p['clusters']}
        for cluster in ['FF0C', '3002', '3001', '300A', '300B', '201C', '201D', '2014', '2026', '251C', '2500', '2502',
                        '03B1', '03B2', '2192', '2605', '2713', '2018', '2019', '00B7', '2191', '2193', '250C', '2510',
                        '2514', '2518', '1F642', '2705', '2708 FE0E', '2708 FE0F', '2764 FE0E', '2764 FE0F', '26A0 FE0E',
                        '26A0 FE0F', '25B6 FE0E', '25B6 FE0F', '1F469 200D 1F4BB', '1F468 200D 1F469 200D 1F467 200D 1F466',
                        '1F44D 1F3FB', '1F44D 1F3FD', '1F1FA 1F1F8', '0065 0301']:
            self.assertIn(tuple(cluster.split()), named, cluster)
        union = self.gen.union(self.data)
        for p in self.built['named_clusters']:
            for c in p['clusters']:
                self.assertIn(tuple(int(x, 16) for x in c['code_points']), union)

    def test_the_named_categories_are_derived_from_the_locked_data(self):
        derived = {p['id']: p for p in self.built['named_clusters']}
        self.assertEqual(derived['family']['derived_items'], 30)
        self.assertEqual(derived['skin-tone']['derived_items'], 10)
        self.assertEqual(derived['regional-indicator']['derived_items'], 26 * 26)
        # 2501 code points of category Mn, Mc or Me; 268 code points decompose to a base and two or more marks, and
        # U+0390/U+1FD3 and U+03B0/U+1FE3 share their decompositions: 266 sequences.
        self.assertEqual(derived['combining']['derived_items'], 2501 + 266)
        sources = {tuple(int(x, 16) for x in s['code_points']): s['sources'] for s in self.built['sequences']}
        self.assertIn('named:family', sources[(0x1F468, 0x200D, 0x1F469, 0x200D, 0x1F467, 0x200D, 0x1F466)])
        self.assertIn('named:combining', sources[(0x75, 0x308, 0x304)])
        self.assertEqual(sources[(0x1F1E6, 0x1F1E6)], ['named:regional-indicator'])
        self.assertEqual(sources[(0x1F1FA, 0x1F1F8)], ['emoji-test', 'named:regional-indicator'])

    def test_a_locked_file_that_differs_from_its_manifest_digest_is_refused(self):
        real = self.gen.read_locked

        def tampered(root, entry):
            data = real(root, entry)
            return data + b'\n' if entry['name'] == 'emoji-test.txt' else data
        self.gen.read_locked = tampered
        try:
            with self.assertRaisesRegex(self.gen.DataError, 'emoji-test.txt'):
                self.gen.locked_data(ROOT)
        finally:
            self.gen.read_locked = real

    def test_emoji_status_counts_that_disagree_with_the_file_footer_are_refused(self):
        line = '1F600 ; fully-qualified # \U0001f600 E1.0 grinning face\n'
        self.assertEqual(self.gen.emoji_test(line + '# Status Counts\n# fully-qualified : 1\n#EOF\n'),
                         [((0x1F600,), 'fully-qualified', 'grinning face')])
        with self.assertRaisesRegex(self.gen.DataError, 'fully-qualified: 1 parsed, footer 2'):
            self.gen.emoji_test(line + '# Status Counts\n# fully-qualified : 2\n#EOF\n')
        with self.assertRaisesRegex(self.gen.DataError, 'fully-qualified: 1 parsed, footer None'):
            self.gen.emoji_test(line)

    def test_the_generator_takes_nothing_from_the_machines_unicode_library(self):
        source = (ROOT / 'tools/terminal-width/gen_corpus.py').read_text(encoding='utf-8')
        self.assertNotRegex(source, r'\bunicodedata\b|\bnormalize\(')

    def test_the_manifest_binds_the_corpus_and_its_generator(self):
        corpus = manifest()['corpus']
        self.assertEqual(corpus['path'], 'tests/fixtures/terminal-width/corpus.json')
        self.assertEqual(corpus['generator'], 'tools/terminal-width/gen_corpus.py')
        self.assertEqual(corpus['sha256'], digest((ROOT / corpus['path']).read_bytes()))
        self.assertEqual(corpus['generator_sha256'], digest((ROOT / corpus['generator']).read_bytes()))
        self.assertEqual(corpus['items'], len(self.gen.union(self.data)))


if __name__ == '__main__':
    unittest.main()

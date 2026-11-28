"""Terminal width data (CR-028 §4 rule 1): the locked Unicode data, its manifest and the Unicode License notice."""
import hashlib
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


if __name__ == '__main__':
    unittest.main()

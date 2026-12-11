"""crates/hoh-app/tests/m4_setup/driver.py: `Setup.fixture_rows` reads JSON-lines files the scripted agents append to
while they run (`developer.jsonl` is polled at step 13). FLK3639-R-200: a snapshot can end at a page boundary, inside
a line or inside a multibyte character, so the bytes are cut at the last LF before any text is decoded and only
finished lines are parsed. A synthetic file in a temporary directory: no host, agent, test slot or measurement lock."""
import importlib.util
import json
import sys
import tempfile
import unittest
from pathlib import Path

from helpers import ROOT

DRIVER = ROOT / 'crates/hoh-app/tests/m4_setup/driver.py'


def is_utf8(data):
    try:
        data.decode('utf-8')
        return True
    except UnicodeDecodeError:
        return False


def setup_class():
    """The driver's Setup class, never run: its module reads its two argv at import."""
    argv = sys.argv
    sys.argv = ['driver.py', '/nonexistent/hoh', '/nonexistent/indexer']
    try:
        spec = importlib.util.spec_from_file_location('m4_setup_driver_fixture', DRIVER)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
    finally:
        sys.argv = argv
    return module.Setup


def line(record):
    return json.dumps(record, ensure_ascii=False) + '\n'


class FixtureRows(unittest.TestCase):
    def setUp(self):
        out = tempfile.TemporaryDirectory(prefix='m4setup-rows-')
        self.addCleanup(out.cleanup)
        self.setup = object.__new__(setup_class())
        self.setup.root = Path(out.name)
        self.file = self.setup.root / 'developer.jsonl'

    def test_no_file_yet_is_no_record(self):
        self.assertEqual(self.setup.fixture_rows('developer.jsonl'), [])

    def test_the_records_of_a_file_at_rest_are_all_returned(self):
        rows = [{'ident': 'a'}, {'ident': 'b', 'text': '中文'}]
        self.file.write_bytes(''.join(line(row) for row in rows).encode('utf-8'))
        self.assertEqual(self.setup.fixture_rows('developer.jsonl'), rows)

    def test_a_line_without_its_lf_is_not_a_record_yet(self):
        # Read inside the agent's write of the second record: a poll sees the line's JSON without its LF.
        self.file.write_bytes((line({'ident': 'a'}) + line({'ident': 'b'})).encode('utf-8')[:-1])
        self.assertEqual(self.setup.fixture_rows('developer.jsonl'), [{'ident': 'a'}])

    def test_a_cut_inside_a_multibyte_character_keeps_the_finished_records(self):
        text = line({'ident': 'a'}) + line({'ident': 'b', 'text': '中' * 4096})
        data = text.encode('utf-8')
        cut = next(at for at in range(4096, len(data), 4096) if not is_utf8(data[:at]))
        self.assertFalse(is_utf8(data[:cut]), 'the snapshot ends inside a character')
        self.file.write_bytes(data[:cut])
        self.assertEqual(self.setup.fixture_rows('developer.jsonl'), [{'ident': 'a'}])

    def test_a_finished_line_that_is_not_utf8_fails(self):
        self.file.write_bytes(b'{"ident": "a"}\n{"ident": "\xff"}\n')
        with self.assertRaises(UnicodeDecodeError):
            self.setup.fixture_rows('developer.jsonl')

    def test_a_finished_line_that_is_not_json_fails(self):
        self.file.write_bytes(b'{"ident": "a"}\nNOT-JSON\n')
        with self.assertRaises(json.JSONDecodeError):
            self.setup.fixture_rows('developer.jsonl')


if __name__ == '__main__':
    unittest.main()

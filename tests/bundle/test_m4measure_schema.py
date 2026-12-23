"""M4-T10 S2-B r6 phase B fix 2 (DC-T10S2B-OBS r6 Amendment 6 C9.1, C9.2): the closed schema of what a producer seals.

- One table (schema.rs, printed by `m4_measure schema`) names every field of every record, of the end record and of every journal line with its type and
  its class; the replay holds each record and each published line to it, and no second list of them exists.
- The keys the producers' recording code writes are the table's, both ways; the lines' rows are tui_path.GRAMMAR's.
- Each `file:line` the table cites is the line it quotes (a predicate's producer line, the code that writes a kind).
- R-1600: the consumer takes the test option from the begin line, where the option was parsed, and never from the end
  record alone.
"""
import re, sys, unittest
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
EXAMPLE = ROOT / 'crates/hoh-app/examples/m4_measure'
sys.path.insert(0, str(PKG))
import tui_path  # noqa: E402

CAP = tui_path.CAPTURE_CAP


def source(name):
    return (EXAMPLE / name).read_text(encoding='utf-8')


def shipped(name):
    """A module's source without its tests."""
    return source(name).split('#[cfg(test)]\nmod tests')[0]


def part(text, start, end):
    at = text.index(start)
    return text[at:text.index(end, at)]


def names(text):
    """The field names declared in a piece of schema.rs."""
    return set(re.findall(r'\bf\(\s*"(\w+)"', text))


def written(text):
    """The JSON keys a piece of recording code writes: `\\"name\\":` in its format strings."""
    return set(re.findall(r'\\"(\w+)\\":', text))


def lines():
    """schema.rs LINES: {(half, kind): (file:line, the fields' names)}."""
    table = part(source('schema.rs'), 'pub const LINES', '\n];')
    rows = re.findall(r'line\(Half::(\w+), "(\w+)", "([\w./]+:\d+)", [RDV], Of::\w+, &\[(.*)\]\),', table)
    return {(half.lower(), kind): (at, set(re.findall(r'\("(\w+)"', fields))) for half, kind, at, fields in rows}


class T10S2BR6BFix2Schema(unittest.TestCase):
    """C9.1: one closed table, the producers' own."""

    def setUp(self):
        self.assertTrue((EXAMPLE / 'schema.rs').exists(), 'the producers have no one closed table (schema.rs)')

    def test_s2b_r6b_fix2_the_replay_holds_every_record_to_the_table(self):
        replay, driver = shipped('proxy_replay.rs'), shipped('tui_replay.rs')
        self.assertTrue('mod schema;' in source('main.rs'), 'the example holds no schema module')
        for call in ('schema::record_problem(', 'schema::end_problem('):
            self.assertEqual(replay.count(call), 1, call)
        for half, text in (('the proxy\'s', replay), ('the driver\'s', driver)):
            self.assertTrue('line_problems(' in text, half)
        # No second list of a line's fields.
        self.assertFalse('LINE_FIELDS' in source('tui_env.rs') + replay + driver)

    def test_s2b_r6b_fix2_the_lines_are_the_grammars(self):
        table = lines()
        declared = {(producer, kind): {f.name for f in k.fields}
                    for producer, kinds in tui_path.GRAMMAR.items() for kind, k in kinds.items()}
        for key, (at, fields) in table.items():
            self.assertEqual(fields, declared[key], key)
            self.assertFalse(fields & set(tui_path.BASE), key)
            name, line = at.split(':')
            near = '\n'.join(source(name).split('\n')[int(line) - 1:int(line) + 3])
            self.assertIn(f'"{key[1]}"', near, f'{key}: {at}')
        # The kinds no driver writes yet are the detach's (S3-A).
        self.assertEqual(set(declared) - set(table),
                         {('driver', k) for k in ('enter', 'restore', 'lock_held', 'lock_free')})
        self.assertEqual(table['driver', 'registered'][1], {f.name for f in tui_path.REGISTRATION})

    def test_s2b_r6b_fix2_the_recording_code_writes_the_tables_keys(self):
        table = source('schema.rs')
        records = part(table, 'pub const BASE', '/// A capture file\'s account')
        keys = set()
        for name, start, end in (('proxy_env.rs', 'fn io_result_tag', '// ---- the replay Env'),
                                 ('tui_env.rs', 'impl Start {', '// ---- the replay Env')):
            keys |= written(part(shipped(name), start, end))
        self.assertEqual(keys, names(records))
        # The end record: the write-out's one object, its streams and files by the output's names.
        ends = part(table, 'const ACCOUNT', '/// Whether a journal line names')
        out = part(shipped('proxy_env.rs'), 'pub fn write_out_as', 'let records = calls.len();')
        sealed = set(re.findall(r'"(\w+)":', out)) | {'c', 'c2h', 'h2c', 'pty', 'exit'}
        self.assertEqual(sealed, names(ends))

    def test_s2b_r6b_fix2_each_cited_line_is_the_one_quoted(self):
        cited = re.findall(r'\[([\w./]+):(\d+) `([^`]+)`\]', re.sub(r'\\\n\s*', '', source('schema.rs')).replace('\\"', '"'))
        self.assertGreater(len(cited), 12)
        for name, line, quoted in cited:
            with self.subTest(cite=f'{name}:{line}'):
                self.assertEqual(source(name).split('\n')[int(line) - 1].strip(), quoted.strip())


class T10S2BR6BFix2Option(unittest.TestCase):
    """R-1600: the test option is the begin line's fact."""

    def problems(self, begin, end):
        journal = [{'seq': 0, 'mono_ns': 1, 'kind': 'begin', 'capture_cap': CAP, **begin}]
        return tui_path._cap_problems(journal, {'cap': CAP, **end}, CAP)

    def test_s2b_r6b_fix2_the_option_is_read_from_the_begin_line(self):
        self.assertEqual(self.problems({'cap_option': False}, {'cap_option': False}), [])
        for name, begin, end in (
                ('the option used, the end record edited', {'cap_option': True}, {'cap_option': False}),
                ('the option used', {'cap_option': True}, {'cap_option': True}),
                ('the two differ', {'cap_option': False}, {'cap_option': True}),
                ('the begin line without it', {}, {'cap_option': False}),
                ('the end record without it', {'cap_option': False}, {}),
                ('a begin flag of another type', {'cap_option': 0}, {'cap_option': False})):
            with self.subTest(case=name):
                self.assertIn('cap_option', ' '.join(self.problems(begin, end)))

    def test_s2b_r6b_fix2_both_begin_lines_carry_the_flag(self):
        for producer in ('proxy', 'driver'):
            fields = {f.name: f.kind for f in tui_path.GRAMMAR[producer]['begin'].fields}
            self.assertEqual(fields.get('cap_option'), 'bool', producer)


if __name__ == '__main__':
    unittest.main()

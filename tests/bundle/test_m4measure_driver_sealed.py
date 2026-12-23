"""M4-T10 S2-B r6 phase B fix 1 (DC-T10S2B-OBS r6 Amendment 5 C7): the consumer's side of the closed sealed sources.

- C7.3, B1 (R-1500): the stable time is the attach `settle` line's own `stable_mono_ns`, never a later line's stamp: the
  `out` and `frame` clocks apart, a getRun between them.
- C7.2 (R-1502): the fields each driver line may carry are a closed list (schema.rs LINES, C9.1), none a base key, equal
  to tui_path's GRAMMAR; the registration's are REGISTRATION's.
- C7.5 (R-1507): the consumer reads no line of a replay that is not valid, and none of a half whose other half is not.
- C7.4 (R-1503): each file the driver writes before its write-out goes through one proved writer.
"""
import copy, json, re, sys, unittest
from pathlib import Path
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
EXAMPLE = ROOT / 'crates/hoh-app/examples/m4_measure'
sys.path.insert(0, str(PKG))
import tui_judge  # noqa: E402
import tui_path  # noqa: E402
from test_m4measure_driver_checks import WriteOut, bind, replay_json  # noqa: E402
from test_m4measure_tui import MS, derived, edit, nth, valid_run  # noqa: E402


def sealed_run(apart=50 * MS):
    """`valid_run` with the first screen's `frame` line stamped `apart` after its chunk's `out` line, each quiet settle
    carrying the last `out` line's stamp."""
    proxy, driver = valid_run()
    driver = copy.deepcopy(driver)
    out = None
    for line in driver:
        if line['kind'] == 'out':
            out = line['mono_ns']
        if line['kind'] == 'settle':
            line['stable_mono_ns'] = out
    frame = nth(driver, 'frame')
    for line in driver[frame['seq']:]:
        if line['kind'] == 'settle':
            break
        line['mono_ns'] += apart
    return proxy, driver


class T10S2BR6BFix1StableTime(unittest.TestCase):
    """R-1500: B1's value, sealed in the settle line, is the only stable time."""

    def test_s2b_r6b_fix1_the_stable_time_is_the_settle_lines_value(self):
        proxy, driver = sealed_run()
        out, frame = nth(driver, 'out')['mono_ns'], nth(driver, 'frame')['mono_ns']
        self.assertEqual(frame - out, 50 * MS)
        m = derived(proxy, driver)
        self.assertEqual(m.invalid, ())
        self.assertEqual((m.attach.first_screen, m.attach.stable), (frame, out))
        self.assertEqual(tui_path.attach_window(m)['stable_mono_ns'], out)

    def test_s2b_r6b_fix1_a_read_between_the_two_clocks_is_not_the_attachs(self):
        # valid_run's getRun starts in the window; a second one 10 ms after the last out, 40 ms before the frame line.
        m = derived(*sealed_run())
        self.assertEqual(m.invalid, ())
        facts = tui_path.cache_facts(m)
        out = nth(sealed_run()[1], 'out')['mono_ns']
        again = dict(facts['requests'][0], start_mono_ns=out + 10 * MS, headers_mono_ns=out + 11 * MS,
                     end_mono_ns=out + 11 * MS)
        again = dict(facts, requests=facts['requests'] + [again])
        self.assertEqual(tui_judge.cache_clause(again)['status'], 'PASS', tui_judge.cache_clause(again))
        late = dict(again, attach=dict(facts['attach'], stable_mono_ns=out + 50 * MS))
        self.assertEqual(tui_judge.cache_clause(late)['reason'], 'ATTACH_READS')

    def test_s2b_r6b_fix1_a_settle_without_its_value_is_refused(self):
        proxy, driver = sealed_run()
        out = nth(driver, 'out')['mono_ns']
        missing = copy.deepcopy(driver)
        del nth(missing, 'settle')['stable_mono_ns']
        cases = {
            'no value': (missing, 'stable_mono_ns'),
            'a quiet settle with null': (edit(driver, 'settle', stable_mono_ns=None), 'quiet'),
            'a value that is not the last chunk\'s': (edit(driver, 'settle', stable_mono_ns=out + 1), 'last out'),
            'a cap with a value': (edit(driver, 'settle', outcome='cap'), 'cap'),
        }
        self.assertEqual(derived(proxy, driver).invalid, ())
        for name, (lines, word) in cases.items():
            with self.subTest(case=name):
                self.assertIn(word, ' '.join(derived(proxy, lines).invalid))


class T10S2BR6BFix1ClosedFields(unittest.TestCase):
    """R-1502: what a driver line may carry is a closed list by kind."""

    def test_s2b_r6b_fix1_the_line_fields_are_the_grammars(self):
        # One table of both producers since C9.1 (schema.rs LINES, test_m4measure_schema.py): the driver's rows.
        table = (EXAMPLE / 'schema.rs').read_text(encoding='utf-8')
        self.assertIn('pub const LINES', table, 'schema.rs has no closed list of the fields a line may carry')
        table = table[table.index('pub const LINES'):]
        table = table[:table.index('\n];')]
        rows = re.findall(r'line\(Half::Driver, "(\w+)", "(tui(?:/\w+)?\.rs):(\d+)", [RDV], Of::\w+, &\[(.*)\]\),', table)
        fields = {kind: set(re.findall(r'\("(\w+)"', names)) for kind, _, _, names in rows}
        declared = {kind: {f.name for f in k.fields} for kind, k in tui_path.GRAMMAR['driver'].items()}
        for kind, names in fields.items():
            self.assertEqual(names, declared[kind], kind)
            self.assertFalse(names & set(tui_path.BASE), kind)
        # The kinds no driver writes yet are the detach's (S3-A).
        self.assertEqual(set(declared) - set(fields), {'enter', 'restore', 'lock_held', 'lock_free'})
        self.assertEqual(fields['registered'], {f.name for f in tui_path.REGISTRATION})
        # Each row names the line of tui.rs, or of its scenario's module, that writes the kind.
        for kind, name, at, _ in rows:
            source = (EXAMPLE / name).read_text(encoding='utf-8').split('\n')
            near = '\n'.join(source[int(at) - 1:int(at) + 3])
            self.assertIn(f'"{kind}"', near, f'{kind}: {name}:{at}')


class T10S2BR6BFix1Withheld(unittest.TestCase):
    """R-1507: an INVALID replay publishes nothing, and the consumer takes nothing from one."""

    def setUp(self):
        self.out = WriteOut(self)

    def read(self, replay):
        (self.out.dir / 'replay.json').write_text(json.dumps(bind(self.out.dir, replay)))
        return tui_path.read_driver(self.out.dir)

    def test_s2b_r6b_fix1_no_line_of_an_invalid_replay_is_read(self):
        self.assertEqual(self.read(replay_json())[1], [])
        bad = {'valid': False, 'problems': [{'reason': 'plan_digest'}], 'divergences': [], 'journal_equal': True}
        journal, problems = self.read(replay_json(verdict=bad))
        self.assertEqual(journal, [])
        self.assertIn('driver replay: plan_digest', ' '.join(problems))

    def test_s2b_r6b_fix1_a_withheld_half_is_refused(self):
        # The other half's replay is not valid: this one is INVALID for that reason and holds no line (C11.2).
        other = {'valid': False, 'reasons': ['other_half_invalid'], 'problems': [{'reason': 'other_half_invalid'}],
                 'divergences': [], 'journal_equal': False, 'journal_problems': []}
        replay = replay_json(verdict=other)
        del replay['driver']['journal']
        journal, problems = self.read(replay)
        self.assertEqual(journal, [])
        self.assertIn('driver replay: other_half_invalid', ' '.join(problems))


class T10S2BR6BFix1ProtocolFiles(unittest.TestCase):
    """R-1503: one proved writer for every file the driver writes before its write-out."""

    def test_s2b_r6b_fix1_each_protocol_file_has_the_proved_writer(self):
        tui = (EXAMPLE / 'tui.rs').read_text(encoding='utf-8')
        tui = tui[:tui.index('#[cfg(test)]\nmod tests')]
        env = (EXAMPLE / 'tui_env.rs').read_text(encoding='utf-8')
        proxy = (EXAMPLE / 'proxy.rs').read_text(encoding='utf-8')
        # `write_json` (no proof) is called by no driver code; the driver's own files go through `write_proved`.
        self.assertEqual(len(re.findall(r'(?<!fn )\bwrite_json\(', tui + env + proxy)), 0)
        self.assertEqual(len(re.findall(r'\bstd::fs::write\(', tui)), 1, 'write_json\'s own write only')
        self.assertEqual(sorted(re.findall(r'write_proved\(\s*&?(?:self\.|d\.)?dir\.join\(([^)]+)\)', tui + env)),
                         sorted(['tui_env::READY', 'TUI', 'file', 'tui_env::PLAN']))
        self.assertEqual(len(re.findall(r'write_proved\(', proxy)), 1, 'the proxy\'s ready file')


if __name__ == '__main__':
    unittest.main()

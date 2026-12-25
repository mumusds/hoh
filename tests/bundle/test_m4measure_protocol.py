"""M4-T10 S2-B r6 phase B fix 2 (DC-T10S2B-OBS r6 Amendment 6 C9.3, C9.5): the driver's files have one list.

- Every file the driver writes, has written or waits for in its directory is named by tui_env.rs's constants or its hold
  pattern, and `PROTOCOL` holds each of them; no driver code names one outside it (R-1602).
- The replay recognises a driver's run by that list and nothing else.
- The driver takes a protocol file the proxy refused into its own verdict before its write-out (R-1605).
"""
import re, unittest
from helpers import ROOT

EXAMPLE = ROOT / 'crates/hoh-app/examples/m4_measure'


def shipped(name):
    """A module's source without its tests."""
    return (EXAMPLE / name).read_text(encoding='utf-8').split('#[cfg(test)]\nmod tests')[0]


def uncommented(text, known):
    """`text` without its comments, taken line by line before any lines are joined: joined first, the first `//` would take
    the whole rest (S2C1-R-104). `known`: a call the code makes, so a scan of nothing is no scan."""
    code = re.sub(r'(?m)//.*$', '', text)
    if known not in code:
        raise AssertionError(f'nothing left to scan: no {known}')
    return code


def spelled(code):
    """The file names spelled in this code."""
    return re.findall(r'"(?:[\w-]+\.(?:jsonl?|bin|tmp|stdout|stderr|on|off)|release)"', code)


def constants(text):
    return dict(re.findall(r'pub const (\w+): &str = "([^"]+)";', text))


# A constant as the driver's code names it, and the table's entries: `proxy_env::X` or `tui_env::X` by its path, a bare
# name by the module it comes from (`Both.qualified`; C13.7: both modules have a JOURNAL).
NAME = r'((?:tui_env::|proxy_env::)?[A-Z][A-Z_]+)'


class T10S2BR6BFix2Protocol(unittest.TestCase):

    def setUp(self):
        self.tui, self.env = shipped('tui.rs'), shipped('tui_env.rs')
        self.assertTrue('pub const PROTOCOL' in self.env, 'tui_env.rs has no one list of the driver\'s files')
        table = self.env[self.env.index('pub const PROTOCOL'):]
        self.table = table[:table.index('\n];')]
        self.own, self.proxys = constants(self.env), constants(shipped('proxy_env.rs'))

    def qualified(self, name):
        if '::' in name:
            return name
        return f'tui_env::{name}' if name in self.own else f'proxy_env::{name}'

    def entries(self, kinds):
        return {self.qualified(n) for n in re.findall(rf'Name::(?:{kinds})\({NAME}\)', self.table)}

    def test_s2b_r6b_fix2_the_list_holds_every_file_constant(self):
        exact, proxys = self.entries('Exact'), self.entries('Proxy')
        holds = set(re.findall(r'Name::Hold\("(\w+)"\)', self.table))
        bursts = set(re.findall(r'Name::Burst\("(\w+)"\)', self.table))
        files = {f'tui_env::{n}' for n, v in self.own.items()
                 if re.search(r'^[a-z][\w.-]*$', v) and n not in ('PTY_NAME',)}
        self.assertEqual(exact | proxys, files | proxys | {'proxy_env::DRIVER_INVALID', 'proxy_env::TOKEN_VERDICT'})
        self.assertEqual(holds, {'json', 'on', 'off'})
        self.assertEqual(bursts, holds)
        # The proxy's own three are no mark of a driver's run: a proxy started without a driver leaves them too.
        self.assertEqual(proxys, {'tui_env::PROXY_READY', 'tui_env::PROXY_STDERR', 'proxy_env::JOURNAL'})
        # One entry a file: a constant of each module with the same name is two files, never one for both (R-1751).
        named = {**{f'tui_env::{n}': v for n, v in self.own.items()},
                 **{f'proxy_env::{n}': v for n, v in self.proxys.items()}}
        values = [named[n] for n in sorted(exact | proxys)]
        self.assertEqual(len(values), len(set(values)), values)

    def test_s2b_r6b_fix2_no_driver_code_names_a_file_outside_the_list(self):
        listed = self.entries('Exact|Proxy')
        joined = re.findall(r'(?<!project)\.join\(\s*([^()]+?)\s*\)', self.tui + self.env)
        # `file`: the Env's two file calls, whose callers are the next check.
        joined = [j for j in joined if j not in ('file', '"\\n"')]
        self.assertGreater(len(joined), 9)
        self.assertEqual({j for j in joined if not re.fullmatch(NAME, j)}, set())
        # No file of its run, but the report of an earlier replay: the driver removes it before it starts (C12.1).
        self.assertEqual({self.qualified(j) for j in joined} - listed, {'proxy_env::REPLAY'})
        self.assertEqual(self.tui.count('REPLAY'), self.tui.count('    removed(&dir.join(proxy_env::REPLAY))?;'))
        called = re.findall(r'\.(?:write_file|wait_file)\(\s*&?(?:tui_env::)?(hold_file\([^)]*\)|[^,]+?),', self.tui)
        self.assertEqual(sorted(set(called)), ['REGISTERED', 'file', 'hold_file(k, "json")', 'hold_file(k, "off")',
                                               'hold_file(k, "on")'])
        # A scenario's own calls (tui/t10.rs): its size's burst files and its idle hold's alone, by their constructors.
        block = uncommented(shipped('tui/t10.rs'), 'burst_file(size, "off")')
        called = re.findall(r'\.(?:write_file|wait_file|barrier)\( ?&?([^,]+, "\w+"\)|[^,]+?),', re.sub(r'\s+', ' ', block))
        # `file`: the one look of its `barrier`, which reads on between two (S3-A R1); the barrier's callers are here too.
        self.assertEqual(called, ['file'] + [f'burst_file(size, "{ext}")' for ext in ('json', 'on', 'off')]
                         + [f'hold_file(&k, "{ext}")' for ext in ('json', 'on')])
        # No file name is spelled in the driver's code beside the constants.
        env = re.sub(r'(?m)^pub const \w+: &str = .*$', '', self.env)
        tui, env = uncommented(self.tui, '.write_file('), uncommented(env, 'pub trait Env')
        for code, names, call in ((tui, ['"release"'], '.write_file('), (env, [], 'fn write_file('),   # the line's kind
                                  (block, [], '.write_file(')):
            self.assertEqual(spelled(code), names)
            # An unlisted name planted after a comment and before the code's last call is found.
            at = code.rindex('\n', 0, code.rindex(call))
            planted = f'{code[:at]}\n    // a comment\n    let _ = Path::new("unlisted.json").exists();{code[at:]}'
            self.assertIn('"unlisted.json"', spelled(uncommented(planted, call)))

    def test_s2b_r6b_fix2_the_replay_recognises_a_run_by_the_list(self):
        replay = shipped('tui_replay.rs')
        self.assertFalse('ARTIFACTS' in replay, 'a second list')
        self.assertEqual(replay.count('protocol_file('), 1)
        self.assertEqual(re.findall(r'"[\w-]+\.(?:jsonl?|bin)"', re.sub(r'(?m)//.*$', '', replay)), [])

    def test_s2b_r6b_fix2_the_driver_adopts_the_proxys_refusal_before_its_write_out(self):
        run = self.tui[self.tui.index('    d.tear_down(child);'):]
        self.assertEqual(self.tui.count('.adopt_refusal('), 1)
        self.assertLess(run.index('.adopt_refusal('), run.index('write_out_as('))


if __name__ == '__main__':
    unittest.main()

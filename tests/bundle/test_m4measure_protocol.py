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


def constants(text):
    return dict(re.findall(r'pub const (\w+): &str = "([^"]+)";', text))


class T10S2BR6BFix2Protocol(unittest.TestCase):

    def setUp(self):
        self.tui, self.env = shipped('tui.rs'), shipped('tui_env.rs')
        self.assertTrue('pub const PROTOCOL' in self.env, 'tui_env.rs has no one list of the driver\'s files')
        table = self.env[self.env.index('pub const PROTOCOL'):]
        self.table = table[:table.index('\n];')]
        self.names = {**constants(shipped('proxy_env.rs')), **constants(self.env)}

    def test_s2b_r6b_fix2_the_list_holds_every_file_constant(self):
        exact = set(re.findall(r'Name::(?:Exact|Proxy)\(([A-Z_]+)\)', self.table))
        holds = set(re.findall(r'Name::Hold\("(\w+)"\)', self.table))
        files = {n for n, v in constants(self.env).items() if re.search(r'^[a-z][\w.-]*$', v) and n not in ('PTY_NAME',)}
        self.assertEqual(exact, files | {'DRIVER_INVALID', 'TOKEN_VERDICT'})
        self.assertEqual(holds, {'json', 'on', 'off'})
        # The proxy's own two are no mark of a driver's run: a proxy started without a driver leaves them too.
        self.assertEqual(set(re.findall(r'Name::Proxy\(([A-Z_]+)\)', self.table)), {'PROXY_READY', 'PROXY_STDERR'})

    def test_s2b_r6b_fix2_no_driver_code_names_a_file_outside_the_list(self):
        exact = set(re.findall(r'Name::(?:Exact|Proxy)\(([A-Z_]+)\)', self.table))
        joined = re.findall(r'(?<!project)\.join\(\s*(?:tui_env::|proxy_env::)?([^()]+?)\s*\)', self.tui + self.env)
        # `file`: the Env's two file calls, whose callers are the next check.
        joined = [j for j in joined if j not in ('file', '"\\n"')]
        self.assertGreater(len(joined), 9)
        self.assertEqual({j for j in joined if j not in exact}, set())
        called = re.findall(r'\.(?:write_file|wait_file)\(\s*&?(?:tui_env::)?(hold_file\([^)]*\)|[^,]+?),', self.tui)
        self.assertEqual(sorted(set(called)), ['REGISTERED', 'file', 'hold_file(k, "json")', 'hold_file(k, "off")',
                                               'hold_file(k, "on")'])
        # No file name is spelled in the driver's code beside the constants.
        env = re.sub(r'(?m)^pub const \w+: &str = .*$', '', self.env)
        for text, spelled in ((self.tui, ['"release"']), (env, [])):   # tui.rs: the `release` line's kind
            code = re.sub(r'(?m)//.*$', '', text)
            names = re.findall(r'"(?:[\w-]+\.(?:jsonl?|bin|tmp|stdout|stderr|on|off)|release)"', code)
            self.assertEqual(names, spelled)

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

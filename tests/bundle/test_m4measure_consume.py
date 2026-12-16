"""M4-T10 S2-B r6 phase B fix 3 (DC-T10S2B-OBS r6 Amendment 7 C11-C13): what makes a replay.json consumable, and the
lists both sides share.

- C12.2: a report's `sources` name every sealed file with its digest; each consumer recomputes them: a file another,
  gone or there without being named, a report without them, one that names the half's files not all: refused.
- C12.3: one list of the refusal artifacts next to tui_env.rs's PROTOCOL; the consumers' is the same; a directory with
  one is refused whatever else it holds.
- C11: the producers' INVALID artifacts are built from schema.rs's DIAGNOSTICS alone (no subtraction left), and the
  write-out writes content in the valid variant's arm only.
- C13.1: one strict option parser; C13.7: the driver's list names the proxy's journal by its qualified name.
The real runs are the Rust tests' (crates/hoh-app/tests/m4measure_driver.rs, m4measure_sealed.rs)."""
import hashlib, json, re, shutil, sys, tempfile, unittest
from pathlib import Path
from unittest import mock
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
EXAMPLE = ROOT / 'crates/hoh-app/examples/m4_measure'
sys.path.insert(0, str(PKG))
import tui_path  # noqa: E402

SEALED = {'proxy': ('proxy-calls.jsonl', 'proxy-c2h.bin', 'proxy-h2c.bin', 'proxy.jsonl'),
          'driver': ('driver-calls.jsonl', 'driver-pty.bin', 'driver-plan.json', 'driver.jsonl')}
REFUSALS = ('token-verdict.json', 'driver-invalid.json', 'proxy-invalid.json')


def shipped(name):
    """A module's source without its tests."""
    return (EXAMPLE / name).read_text(encoding='utf-8').split('#[cfg(test)]\nmod tests')[0]


def half(cap):
    begin = {'seq': 0, 'mono_ns': 1, 'kind': 'begin', 'capture_cap': cap, 'cap_option': False,
             'capture': 'on'}
    return {'verdict': {'valid': True, 'problems': [], 'divergences': [], 'journal_equal': True,
                        'journal_problems': []},
            'metamorphic': {'seed': 1, 'differences': []}, 'capture': {'cap': cap, 'cap_option': False},
            'journal': [begin]}


def sources(d, names):
    return [{'name': n, 'sha256': hashlib.sha256((d / n).read_bytes()).hexdigest()} for n in names]


class Run:
    """A directory of both producers' sealed files (any bytes: the primitive checks are another test's) and its valid
    report."""

    def __init__(self, test, halves=('proxy', 'driver')):
        self.dir = Path(tempfile.mkdtemp(prefix='m4t10s2b-consume-'))
        test.addCleanup(shutil.rmtree, self.dir)
        self.names = [n for h in halves for n in SEALED[h]]
        self.report = {'schema': 'm4_measure.proxy_replay/1', **half(tui_path.CAPTURE_CAP)}
        if 'driver' in halves:
            self.report['driver'] = half(tui_path.DRIVER_CAPTURE_CAP)
        # The report's lines and capture are the sealed files' (R-1851).
        for i, name in enumerate(self.names):
            part = self.report if name.startswith('proxy') else self.report['driver']
            text = {'calls.jsonl': dict(part['capture'], k='end'), 'jsonl': part['journal'][0]}.get(
                name.split('-', 1)[-1] if '-' in name else name.split('.', 1)[1])
            (self.dir / name).write_text(f'{name} {i}\n' if text is None else json.dumps(text, separators=(',', ':')) + '\n')
        self.report['sources'] = sources(self.dir, self.names)
        self.write()

    def write(self):
        (self.dir / 'replay.json').write_text(json.dumps(self.report))

    def read(self):
        with mock.patch('proxy_checks.primitive_problems', return_value=[]), \
                mock.patch('driver_checks.primitive_problems', return_value=[]):
            return {'proxy': tui_path.read_proxy(self.dir), 'driver': tui_path.read_driver(self.dir)}


class T10S2BR6BFix3Binding(unittest.TestCase):
    """C12.2, C12.3: a report is consumable only while it binds to the directory."""

    def refused(self, run, word, halves=('proxy', 'driver')):
        for name, (journal, problems) in run.read().items():
            if name in halves:
                self.assertEqual(journal, [], name)
                self.assertIn(word, ' '.join(problems), name)

    def test_s2b_r6b_fix3_a_bound_report_is_read(self):
        for name, (journal, problems) in Run(self).read().items():
            self.assertEqual((len(journal), problems), (1, []), name)

    def test_s2b_r6b_fix3_r1650_each_sealed_file_is_bound(self):
        for name in SEALED['proxy'] + SEALED['driver']:
            for what, change in (('another', lambda p: p.write_text('another\n')), ('gone', Path.unlink)):
                with self.subTest(file=name, change=what):
                    run = Run(self)
                    change(run.dir / name)
                    self.refused(run, f'sources: {name}')

    def test_s2b_r6b_fix3_r1702_a_report_names_every_sealed_file_there(self):
        for name in SEALED['proxy'] + SEALED['driver']:
            with self.subTest(file=name):
                run = Run(self)
                run.report['sources'] = [s for s in run.report['sources'] if s['name'] != name]
                run.write()
                self.refused(run, f'sources: {name}')
        # The half's own files are asked for by name: not there and not named is no bound report of it.
        run = Run(self)
        run.report['sources'] = [s for s in run.report['sources'] if s['name'] != 'proxy-c2h.bin']
        run.write()
        (run.dir / 'proxy-c2h.bin').unlink()
        self.refused(run, 'sources: proxy-c2h.bin', halves=('proxy',))

    def test_s2b_r6b_fix3_r1702_a_report_without_usable_sources_is_refused(self):
        for what, change in (
                ('none', lambda r: r.pop('sources')), ('null', lambda r: r.update(sources=None)),
                ('an object', lambda r: r.update(sources={})), ('a number', lambda r: r['sources'].append(7)),
                ('a path', lambda r: r['sources'].append({'name': '../x', 'sha256': '0' * 64})),
                ('another field', lambda r: r['sources'][0].update(more=1)),
                ('a name twice', lambda r: r['sources'].append(dict(r['sources'][0])))):
            with self.subTest(sources=what):
                run = Run(self)
                change(run.report)
                run.write()
                self.refused(run, 'sources')

    def test_s2b_r6b_fix3_r1750_a_refusal_artifact_refuses_the_directory(self):
        for name in REFUSALS:
            with self.subTest(marker=name):
                run = Run(self)
                (run.dir / name).write_text('{}')
                self.refused(run, name)
                # Also without any report, and whatever kind of entry holds the name.
                (run.dir / 'replay.json').unlink()
                (run.dir / name).unlink()
                (run.dir / name).mkdir()
                self.refused(run, name)


class T10S2BR6BFix3Lists(unittest.TestCase):
    """C12.2, C12.3, C13.7: one list of each kind, the same on both sides."""

    def setUp(self):
        self.env = shipped('tui_env.rs')
        both = shipped('proxy_env.rs')
        const = r'pub const (\w+): &str = "([^"]+)";'
        self.names = {**{f'proxy_env::{n}': v for n, v in re.findall(const, both)},
                      **{f'tui_env::{n}': v for n, v in re.findall(const, self.env)}}

    def table(self, name):
        found = re.search(rf'pub const {name}: [^=]*= &?\[(.*?)\n?\];', self.env, re.S)
        self.assertTrue(found, f'tui_env.rs has no list {name}')
        return found.group(1)

    def qualified(self, text):
        """The constants a table of tui_env.rs names: its own, or those of proxy_env.rs (imported or by its path)."""
        imported = set(re.findall(r'\w+', re.search(r'use crate::proxy_env::\{([^}]*)\}', self.env).group(1)))
        out = []
        for path, name in re.findall(r'\b(proxy_env::)?([A-Z][A-Z0-9_]+)\b', text):
            out.append(f'proxy_env::{name}' if path or name in imported else f'tui_env::{name}')
        return out

    def test_s2b_r6b_fix3_the_refusal_artifacts_are_one_list(self):
        names = [self.names[n] for n in self.qualified(self.table('REFUSALS'))]
        self.assertEqual(sorted(names), sorted(REFUSALS))
        self.assertEqual(sorted(getattr(tui_path, 'REFUSALS', ())), sorted(REFUSALS))

    def test_s2b_r6b_fix3_the_sealed_files_are_the_consumers(self):
        self.assertEqual({k: sorted(v) for k, v in getattr(tui_path, 'SEALED', {}).items()},
                         {k: sorted(v) for k, v in SEALED.items()})

    def test_s2b_r6b_fix3_r1751_the_list_names_the_proxys_journal(self):
        names = self.qualified(self.table('PROTOCOL'))
        self.assertIn('proxy_env::JOURNAL', names)
        self.assertIn('tui_env::JOURNAL', names)
        # No two entries are one file, and none is the other's killed sibling (both under their qualified names).
        files = [self.names[n] for n in names]
        self.assertEqual(len(set(files)), len(files), files)
        # Every file the driver's code joins is an entry of the list, compared by its qualified name.
        tui = shipped('tui.rs')
        joined = re.findall(r'\.join\((proxy_env|tui_env)::([A-Z][A-Z0-9_]+)\)', tui)
        self.assertGreater(len(joined), 6)
        self.assertEqual({f'{m}::{n}' for m, n in joined} - set(names) - {'proxy_env::REPLAY'}, set())


class T10S2BR6BFix3Construction(unittest.TestCase):
    """C11: INVALID output is constructed, never subtracted."""

    def test_s2b_r6b_fix3_no_output_is_made_by_subtraction(self):
        code = ''.join(shipped(n) for n in ('proxy_env.rs', 'proxy_replay.rs', 'tui_replay.rs', 'tui_env.rs', 'tui.rs',
                                            'proxy.rs'))
        self.assertFalse('withh' in re.sub(r'(?m)//.*$', '', code), 'an output made by removing the keys it knows')
        # The one place that writes a producer's content matches on the replay's variant first.
        env = shipped('proxy_env.rs')
        body = env[env.index('pub fn write_out_as'):]
        body = body[:body.index('\n}\n')]
        arm = body.index('Replayed::Valid(') if 'Replayed::Valid(' in body else len(body)
        for text in ('output.files.iter().zip(&files).enumerate()', '&published'):
            self.assertGreater(body.rindex(text), arm, f'{text}: written before the verdict')

    def test_s2b_r6b_fix3_the_options_are_strict(self):
        for name in ('tui.rs', 'proxy.rs', 'proxy_replay.rs'):
            text = shipped(name)
            for part in ('const OPTIONS: ', 'Opts::parse(argv, &OPTIONS)'):
                self.assertTrue(part in text, f'{name}: no `{part}`')


if __name__ == '__main__':
    unittest.main()

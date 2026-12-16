"""M4-T10 S2-B r6 phase C fix 1 (DC-T10S2B-OBS r6 Amendment 8 C15-C18): a consumer publishes the bound value or none.

- C15 (R-1900): read_run over a bound directory is the one constructor of a sealed Model. `placed` is how every other test
  gets one: its two logs in the place of a captured run's, in a bound directory, read by read_run.
- C16 (R-1901, R-1902, R-1904, R-1906, R-1907): the binding is established again at read time: no file of the chain is a
  link, the measured binary is the one builds.json and the record name, each sealed file has its digest, each published line
  is the sealed journal's byte for byte, and no refusal marker stands beside them.
- C17 (R-1903): the bytes that replay are the bytes that were hashed, whatever becomes of the file after its hash.
- C18 (R-1905): the producers' own lifecycle bounds are rows of R4; the docs name each time bound of proxy.rs and tui.rs.
- C19: R-1952 to R-1954 and R-1956.
Each row here is a probe of the phase C review (probe-result.json) or its sibling. The run is the captured one
(test_m4measure_captured)."""
import ast, atexit, hashlib, json, os, re, shutil, sys, tempfile, unittest
from pathlib import Path
from unittest import mock
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
EXAMPLE = ROOT / 'crates/hoh-app/examples/m4_measure'
DOCS = ROOT / 'docs/m4-fixture-verification.md'
sys.path.insert(0, str(PKG))
import collect, derive, owned, tui_chain, tui_path, tui_rules  # noqa: E402
from test_m4measure_bound import CONVERTERS, NAME, SEALED, Run, invalid, outputs, sha  # noqa: E402
from test_m4measure_captured import captured  # noqa: E402
from test_m4measure_tui import renumber, valid_run  # noqa: E402

ALL = SEALED['proxy'] + SEALED['driver']
MARKERS = ('token-verdict.json', 'driver-invalid.json', 'proxy-invalid.json')


def line_text(line):
    """A journal line as its producer writes it (serde_json's compact form)."""
    return json.dumps(line, separators=(',', ':'), ensure_ascii=False)


# -- every other test's way to a Model ----------------------------------------------------------------------------------
class Placed:
    """One bound directory of this process, made of a captured run. `read` puts two journals in the place of the captured
    ones (each in its sealed file, its end record and the report), binds them with the phase's own writers
    (derive.replay_record, collect.subrecord) and gives tui_path.read_run's model."""

    def __init__(self):
        owner = unittest.TestCase()
        atexit.register(owner.doCleanups)
        real = captured(owner)
        root = Path(tempfile.mkdtemp(prefix='m4t10s2b-placed-'))
        owner.addCleanup(shutil.rmtree, root)
        self.ev, self.at = root / 'ev', root / 'ev/m4' / NAME
        self.report = json.loads((real / 'replay.json').read_bytes())
        self.calls = {half: (real / names[0]).read_bytes().splitlines(True) for half, names in SEALED.items()}
        exe = root / 'm4_measure'
        exe.write_text('#!/bin/sh\nexit 64\n')
        self.exe = sha(exe.read_bytes())
        with self.alone():
            collect.begin(self.ev)
            collect.bound_json(self.ev, self.ev / 'm4/builds.json', {
                'builds': {'candidate': {'binaries': {'m4_measure': {'path': str(exe), 'sha256': self.exe}}}}})
        self.at.mkdir()
        for name in ALL:
            shutil.copyfile(real / name, self.at / name)

    @staticmethod
    def alone():
        """The environment without the execution identity this process may have: the directory is its own execution's."""
        keep = {k: v for k, v in os.environ.items() if k not in ('HOH_M4_EXEC_ID', 'HOH_M4_LOCKS', 'HOH_M4_STARTED_MONO')}
        return mock.patch.dict(os.environ, keep, clear=True)

    def read(self, proxy, driver):
        (self.at / 'record.json').unlink(missing_ok=True)
        for half, part, journal in (('proxy', self.report, proxy), ('driver', self.report['driver'], driver)):
            calls, _, _, log = SEALED[half]
            text = [line_text(line) for line in journal] if isinstance(journal, (list, tuple)) else []
            (self.at / log).write_text(''.join(t + '\n' for t in text), encoding='utf-8')
            *records, end = self.calls[half]
            end = dict(json.loads(end), lines=max(len(text) - 1, 0), exit=text[-1] if text else '')
            (self.at / calls).write_bytes(b''.join(records) + line_text(end).encode() + b'\n')
            part.update(journal=journal, capture={k: end[k] for k in part['capture']})
        for source in self.report['sources']:
            source['sha256'] = sha((self.at / source['name']).read_bytes())
        (self.at / 'replay.json').write_text(json.dumps(self.report))
        record = derive.replay_record(sha((self.at / 'replay.json').read_bytes()), self.exe, self.report['sources'])
        with self.alone():
            collect.subrecord(self.ev, NAME, record, [self.at / n for n in (
                'replay.json', *(s['name'] for s in self.report['sources']))])
            return tui_path.read_run(self.ev, NAME)


_PLACED = []


def placed(proxy, driver):
    """The Model of a run with these two logs: read_run's over a bound directory, the one way there is (C15)."""
    if not _PLACED:
        _PLACED.append(Placed())
    return _PLACED[0].read(proxy, driver)


# -- C15 ------------------------------------------------------------------------------------------------------------------
class T10S2BR6CF1OneConstructor(unittest.TestCase):
    """R-1900: only read_run, after the binding, seals a Model."""

    def test_s2b_r6cf1_r1900_a_source_nobody_bound_seals_nothing(self):
        # The probe's forged_source: the derivation's own logs with a Source of zeros.
        forged = tui_path.Source(replay_sha256='0' * 64, executable_sha256='1' * 64, captures=())
        for what, logs in (('a synthetic run', valid_run()), ('a captured run', (lambda r: (
                r['journal'], r['driver']['journal']))(json.loads((captured(self) / 'replay.json').read_bytes())))):
            with self.subTest(logs=what):
                try:
                    got = tui_path.derive(*logs, source=forged)
                except TypeError:
                    got = tui_path.derive(*logs)     # the derivation takes no binding on anyone's word
                self.assertFalse(tui_path.sealed(got), 'a Model sealed from a Source that nobody bound')
                for name in CONVERTERS:
                    out = getattr(tui_path, name)(got)
                    self.assertTrue(out.get('invalid') or out.get('reason') == 'OBSERVATION_INVALID', (name, out))
                self.assertEqual(tui_path.detach_verdict((got,))['reason'], 'OBSERVATION_INVALID')

    def test_s2b_r6cf1_r1900_read_run_is_the_one_place_that_seals(self):
        tree = ast.parse((PKG / 'tui_path.py').read_text(encoding='utf-8'))
        uses = {'_SEAL': set(), '_DERIVED': set()}
        for node in tree.body:
            if isinstance(node, (ast.FunctionDef, ast.ClassDef)):
                for name in ast.walk(node):
                    if isinstance(name, ast.Name) and name.id in uses:
                        uses[name.id].add(node.name)
        self.assertEqual(uses, {'_SEAL': {'Model', 'read_run'}, '_DERIVED': {'sealed', 'read_run'}})
        built = [n for n in ast.walk(tree) if isinstance(n, ast.Call) and getattr(n.func, 'id', None) == 'Model']
        self.assertEqual(len(built), 1, 'one place builds a Model')
        # Nor does a test, a helper or another module reach for the seal.
        files = [*PKG.glob('*.py'), *(ROOT / 'tests/bundle').glob('test_m4measure_*.py'),
                 *(ROOT / 'crates/hoh-app/tests').glob('**/*.rs')]
        self.assertGreater(len(files), 40)
        for file in files:
            if file.resolve() != Path(__file__).resolve():
                found = re.findall(r"""tui_path\._(?:SEAL|DERIVED|model|invalid)\b|tui_path, ['"]_(?:SEAL|DERIVED)['"]|"""
                                   r"""patch[^\n]*bound_replay""", file.read_text(encoding='utf-8'))
                self.assertEqual(found, [], file.name)

    def test_s2b_r6cf1_a_placed_run_is_read_by_read_run(self):
        # The helper itself: its model is a bound report's, and what its logs break is read_run's to say.
        m = placed(*valid_run())
        self.assertEqual(m.invalid, ())
        at = _PLACED[0].at
        self.assertEqual(m.source.replay_sha256, sha((at / 'replay.json').read_bytes()))
        self.assertEqual(dict(m.source.captures), {n: sha((at / n).read_bytes()) for n in ALL})
        self.assertIn('sha256 or path', self.why(at))

    def why(self, at):
        """The helper's directory, one sealed byte edited after its read: the next read of it is refused."""
        kept = (at / 'driver-pty.bin').read_bytes()
        (at / 'driver-pty.bin').write_bytes(kept + b' ')
        try:
            with Placed.alone(), self.assertRaises(collect.CollectError) as caught:
                collect.read_subcases(at.parent.parent)
            m = tui_path.read_run(at.parent.parent, NAME)
            self.assertTrue(m.invalid)
            return str(caught.exception)
        finally:
            (at / 'driver-pty.bin').write_bytes(kept)


# -- C16: read time -----------------------------------------------------------------------------------------------------
def synced(run, change=lambda report: None, files=None):
    """The probe's forger: `files` written over the bound sealed ones, the bound report changed, every digest that names
    one of them (the report's sources, the record's captures and files, the record's report) set to what is there now."""
    for name, data in (files or {}).items():
        (run.at / name).write_bytes(data)
    report = json.loads((run.at / 'replay.json').read_bytes())
    change(report)
    for source in report['sources']:
        source['sha256'] = sha((run.at / source['name']).read_bytes())
    (run.at / 'replay.json').write_text(json.dumps(report))
    stored = json.loads((run.at / 'record.json').read_text())
    stored['record'].update(captures=report['sources'], replay_sha256=sha((run.at / 'replay.json').read_bytes()))
    for ref in stored['files']:
        ref['sha256'] = sha((run.ev / ref['path']).read_bytes())
    (run.at / 'record.json').write_text(json.dumps(stored))


def links(path, how, test):
    """`path` made a symlink to its own bytes, given a second name, or a directory in its place."""
    other = Path(tempfile.mkdtemp(prefix='m4t10s2b-link-'))
    test.addCleanup(shutil.rmtree, other)
    if how == 'a hard link':
        os.link(path, other / 'other')
    elif how == 'a symlink':
        shutil.move(path, other / 'other')
        path.symlink_to(other / 'other')
    else:
        path.unlink()
        path.mkdir()


class T10S2BR6CF1ReadTime(unittest.TestCase):
    """C16: what bind_run held is held again before any fact is read."""

    def bound(self):
        run = Run(self, real=captured(self))
        self.assertEqual((run.bind()['valid'], run.said), (True, []))
        return run

    def test_s2b_r6cf1_r1901_journal_desync(self):
        # The report's journal edited and every digest of the report with it; the sealed journal is the replay's still. Each
        # edit is a run by every other check.
        def of(journal, kind):
            return next(x for x in journal if x['kind'] == kind)
        for half, what, change in (
                ('driver', 'an expected row', lambda j: of(j, 'input').update(expected='PWNED-JOURNAL')),
                ('driver', 'a start', lambda j: of(j, 'input').update(mono_ns=of(j, 'input')['mono_ns'] + 1)),
                ('proxy', 'a watermark', lambda j: next(x for x in j if x.get('watermark')).update(watermark=4)),
                ('proxy', 'a request\'s stamp', lambda j: of(j, 'request').update(mono_ns=of(j, 'request')['mono_ns'] + 1)),
                ('proxy', 'the fields\' order', lambda j: j.append(dict(reversed(j.pop().items()))))):
            with self.subTest(half=half, edit=what):
                run = self.bound()
                before = (run.at / f'{half}.jsonl').read_bytes()
                synced(run, lambda report: change((report if half == 'proxy' else report['driver'])['journal']))
                self.assertEqual((run.at / f'{half}.jsonl').read_bytes(), before)
                invalid(self, run.read(), f'{half}.jsonl (R-1851)')
            self.doCleanups()

    def test_s2b_r6cf1_r1901_sealed_swapped(self):
        # The sealed journal swapped after the binding and every digest with it; the report publishes the old lines.
        for name, old, new in (
                ('driver.jsonl', b'"expected":"> a"', b'"expected":"SWAPPED"'), ('driver.jsonl', b'"cursor":', b'"cursor": '),
                ('proxy.jsonl', b'"watermark":19', b'"watermark":18'),
                ('proxy-calls.jsonl', b'"write_out_ns":', b'"records":1,"write_out_ns":'),
                ('driver-calls.jsonl', b'"write_out_ns":', b'"records":1,"write_out_ns":')):
            with self.subTest(file=name, new=new):
                run = self.bound()
                data = (run.at / name).read_bytes()
                self.assertIn(old, data)
                synced(run, files={name: data.replace(old, new, 1)})
                invalid(self, run.read(), f'{name} (R-1851)')
            self.doCleanups()

    def test_s2b_r6cf1_r1904_marker_after(self):
        # C12.3: a refusal artifact beside the bound report, whatever kind of entry has the name.
        kinds = {'a file': lambda p: p.write_text('{"reasons":["unsealed"]}\n'), 'an empty file': Path.touch,
                 'a directory': Path.mkdir, 'a dangling link': lambda p: p.symlink_to('nowhere')}
        run = self.bound()
        for marker in MARKERS:
            for what, make in kinds.items():
                with self.subTest(marker=marker, kind=what):
                    make(run.at / marker)
                    try:
                        invalid(self, run.read(), marker)
                    finally:
                        (run.at / marker).rmdir() if what == 'a directory' else (run.at / marker).unlink()
        self.assertEqual(run.read().invalid, ())

    def test_s2b_r6cf1_r1906_builds_sha(self):
        # builds.json and the record name one digest together: it is not the binary's at that path.
        run = self.bound()
        path = run.ev / 'm4/builds.json'
        builds, stored = json.loads(path.read_text()), json.loads((run.at / 'record.json').read_text())
        builds['builds']['candidate']['binaries']['m4_measure']['sha256'] = 'ab' * 32
        path.write_text(json.dumps(builds))
        invalid(self, run.read(), 'another m4_measure')      # builds.json alone
        stored['record']['executable_sha256'] = 'ab' * 32
        (run.at / 'record.json').write_text(json.dumps(stored))
        invalid(self, run.read(), 'the measured m4_measure')

    def test_s2b_r6cf1_r1906_builds_path(self):
        run = self.bound()
        path = run.ev / 'm4/builds.json'
        kept = path.read_text()
        other = run.root / 'other'
        run.build(other, more='# another build')
        for what, to in (('a path with nothing at it', '/no/such/m4_measure'), ('another binary\'s path', str(other)),
                         ('no path', None), ('a directory', str(run.root))):
            with self.subTest(path=what):
                builds = json.loads(kept)
                builds['builds']['candidate']['binaries']['m4_measure']['path'] = to
                path.write_text(json.dumps(builds))
                invalid(self, run.read(), 'the measured m4_measure')
        path.write_text(kept)
        self.assertEqual(run.read().invalid, ())

    def test_s2b_r6cf1_r1906_the_binary_changed_after_the_binding(self):
        run = self.bound()
        data = run.exe.read_bytes()
        run.exe.write_bytes(data + b'# later\n')
        invalid(self, run.read(), 'the measured m4_measure')
        run.exe.write_bytes(data)
        self.assertEqual(run.read().invalid, ())

    def test_s2b_r6cf1_r1907_a_second_name_of_a_chain_file_is_refused(self):
        # nlink 2: the other name writes the bound bytes without touching the directory.
        for name in ('m4_measure', 'builds.json', 'record.json', 'replay.json', *ALL):
            with self.subTest(file=name):
                run = self.bound()
                links({'m4_measure': run.exe, 'builds.json': run.ev / 'm4/builds.json'}.get(name, run.at / name),
                      'a hard link', self)
                invalid(self, run.read(), f'{name}: 2 hard links')
            self.doCleanups()

    def test_s2b_r6cf1_r1902_a_link_or_a_directory_in_the_chain_is_refused(self):
        for name in ('m4_measure', 'builds.json', 'record.json', 'replay.json', *ALL):
            for how in ('a symlink', 'a directory'):
                with self.subTest(file=name, now=how):
                    run = self.bound()
                    links({'m4_measure': run.exe, 'builds.json': run.ev / 'm4/builds.json'}.get(name, run.at / name),
                          how, self)
                    invalid(self, run.read())
                self.doCleanups()

    def test_s2b_r6cf1_cargos_own_second_name_of_the_binary_is_taken(self):
        # release.py:107 records cargo's path of an example, which cargo links to <name>-<16 hex digits> beside it: the one
        # second name there may be, for the binary alone.
        run = self.bound()
        beside = run.exe.with_name('m4_measure-0123456789abcdef')
        os.link(run.exe, beside)
        self.assertEqual(run.read().invalid, ())
        run.again()
        self.assertEqual(run.bind()['valid'], True, run.said)
        for other in (run.root / 'm4_measure-0123456789abcde', run.root / 'other_0123456789abcdef',
                      run.d / 'm4_measure-0123456789abcdef'):
            with self.subTest(name=other.name):
                os.link(run.exe, other)
                invalid(self, run.read(), 'm4_measure: 3 hard links')
                other.unlink()
        self.assertEqual(run.read().invalid, ())


# -- C16, C17: bind time ------------------------------------------------------------------------------------------------
class T10S2BR6CF1BindTime(unittest.TestCase):
    """C16 at the binding; R-1903; R-1952."""

    def run_of(self):
        """A captured run whose stand-in says that it ran."""
        run = Run(self, real=captured(self))
        self.ran = run.root / 'ran'
        run.build(run.exe, more=f'touch {self.ran}')
        run.builds(run.exe)
        return run

    def refused(self, run, reason, read=None):
        """The binding is INVALID for `reason` alone, and the read refuses it by that name, or by `read`."""
        try:
            record = run.bind()
        except (OSError, collect.CollectError) as exc:
            self.fail(f'{type(exc).__name__} left the binding without a record')
        self.assertEqual((record['valid'], record['reasons']), (False, [reason]), run.said)
        self.assertEqual({p.name for p in run.at.iterdir()}, {'record.json'})
        invalid(self, run.read(), read or reason)

    def test_s2b_r6cf1_r1902_symlink_before(self):
        for name in ALL:
            with self.subTest(file=name):
                run = self.run_of()
                links(run.d / name, 'a symlink', self)
                self.refused(run, 'copy')
                self.assertFalse(self.ran.exists(), 'the replay read through a link')
            self.doCleanups()

    def test_s2b_r6cf1_r1907_hardlink_before(self):
        for name in ALL:
            with self.subTest(file=name):
                run = self.run_of()
                links(run.d / name, 'a hard link', self)
                self.refused(run, 'copy')
                self.assertFalse(self.ran.exists(), 'the replay read a file with another name')
            self.doCleanups()

    def test_s2b_r6cf1_a_report_behind_a_link_is_refused(self):
        # An older report's name linked elsewhere: the replay would write, and the binding read, the file it names.
        for how in ('a symlink', 'a hard link'):
            with self.subTest(report=how):
                run = self.run_of()
                (run.d / 'replay.json').write_text('{}')
                links(run.d / 'replay.json', how, self)
                self.refused(run, 'copy')
            self.doCleanups()

    def test_s2b_r6cf1_the_measured_binary_behind_a_link_is_not_run(self):
        for what, file in (('the binary', lambda r: r.exe), ('builds.json', lambda r: r.ev / 'm4/builds.json')):
            for how, said in (('a symlink', 'a symbolic link'), ('a hard link', '2 hard links'),
                              ('a directory', 'not a regular file')):
                with self.subTest(file=what, now=how):
                    run = self.run_of()
                    links(file(run), how, self)
                    # The read asks every place of the chain first: it meets builds.json's own state before the record.
                    self.refused(run, 'executable', f'builds.json: {said}' if what == 'builds.json' else None)
                    self.assertIn(f': {said}', run.said[0])
                    self.assertFalse(self.ran.exists(), 'it ran')
                self.doCleanups()

    def test_s2b_r6cf1_r1903_toctou_exec(self):
        # The file at the measured path changes between its hash and its start: what runs is what was hashed.
        for what, swap in (('another file under its name', lambda path, evil: os.replace(evil, path)),
                           ('its own bytes rewritten', lambda path, evil: path.write_bytes(evil.read_bytes()))):
            with self.subTest(swap=what):
                run = Run(self, real=captured(self))
                run.bind()
                want, kept = outputs(run.read()), run.exe.read_bytes()
                run.again()
                evil, ran = run.root / 'evil', run.root / 'ran'
                run.build(evil, more=f'touch {ran}')
                real, seen = owned.run, []

                def late(argv, **kw):
                    seen.append(argv)
                    swap(run.exe, evil)
                    return real(argv, **kw)
                with mock.patch.object(owned, 'run', late):
                    record = run.bind()
                self.assertEqual(len(seen), 1)
                self.assertFalse(ran.exists(), 'the bytes that ran are not the ones that were hashed')
                self.assertEqual((record['valid'], record['executable_sha256']), (True, sha(kept)), run.said)
                invalid(self, run.read(), 'the measured m4_measure')      # C16.2: the file there is another one now
                run.exe.unlink()
                run.exe.write_bytes(kept)
                self.assertEqual(outputs(run.read()), want)
            self.doCleanups()

    def test_s2b_r6cf1_r1903_the_image_is_the_hashed_bytes_for_good(self):
        # What is executed: no writer, the process itself included, changes it after its hash; no one has it after its use.
        run = self.run_of()
        data = run.exe.read_bytes()
        with tui_chain.image(run.exe) as (program, sha256):
            run.exe.write_bytes(b'another program')
            for change in (lambda: Path(program).write_bytes(b'x'), lambda: os.truncate(program, 0),
                           lambda: os.pwrite(int(Path(program).name), b'x', 0),
                           lambda: os.pwrite(int(Path(program).name), b'x', len(data))):
                with self.assertRaises(OSError):
                    change()
            self.assertEqual((Path(program).read_bytes(), sha256), (data, sha(data)))
            self.assertFalse(os.get_inheritable(int(Path(program).name)))
        self.assertFalse(os.path.exists(program))

    def test_s2b_r6cf1_r1952_a_binary_that_does_not_start_is_replay_exit(self):
        for what, make in (('no program', lambda p: p.write_bytes(b'\x00\x01 no program\n')), ('no execute bit', lambda p: p.chmod(0o644))):
            with self.subTest(binary=what):
                run = self.run_of()
                make(run.exe)
                run.builds(run.exe)
                self.refused(run, 'replay_exit')
                stored = json.loads((run.at / 'record.json').read_text())['record']
                self.assertIsNone(stored['replay_exit'])
            self.doCleanups()


# -- C18 ------------------------------------------------------------------------------------------------------------------
S = 1_000_000_000
# Each bound: its row, the line its clock starts after, the line that ends it, the bound (proxy.rs:104, tui.rs:1626, :1581,
# :1657, :1668).
BOUNDS = (('proxy.stop_bound', ('proxy', 'stop'), ('proxy', 'relay_end'), 5 * S),
          ('driver.ready_bound', ('driver', 'plan'), ('driver', 'proxy'), 30 * S),
          ('driver.release_bound', ('driver', 'proxy'), ('driver', 'release'), 600 * S),
          ('driver.tui_exit_bound', ('driver', 'hangup'), ('driver', 'tui_exit'), 10 * S),
          ('driver.proxy_exit_bound', ('driver', 'tui_exit'), ('driver', 'proxy_exit'), 60 * S))


def late(logs, start, end, ns):
    """The run with its last line `end` exactly `ns` after the line `start`, everything after it as much later on both
    logs."""
    logs = {k: [dict(line) for line in v] for k, v in zip(('proxy', 'driver'), logs)}
    at = next(x for x in logs[start[0]] if x['kind'] == start[1])['mono_ns']
    line = [x for x in logs[end[0]] if x['kind'] == end[1]][-1]
    was, more = line['mono_ns'], at + ns - line['mono_ns']
    assert was >= at and more > 0, (start, end)
    for half, lines in logs.items():
        for x in lines:
            if x['mono_ns'] > was or (half == end[0] and x['seq'] >= line['seq']):
                for field in ('mono_ns', 'read_ns', 'stable_mono_ns'):
                    if isinstance(x.get(field), int):
                        x[field] += more
    return logs['proxy'], logs['driver']


class T10S2BR6CF1Bounds(unittest.TestCase):
    """R-1905: an exit 0 after a lifecycle step longer than the producer allows itself is no run of that producer."""

    def test_s2b_r6cf1_r1905_late_relay(self):
        # The probe's, on the captured run: its last relay ends by the stop, 4 s after it and then 6 s, every exit still 0.
        report = json.loads((captured(self) / 'replay.json').read_bytes())
        proxy, driver = report['journal'], report['driver']['journal']
        last = [x for x in proxy if x['kind'] == 'relay_end'][-1]
        stop = next(x for x in proxy if x['kind'] == 'stop')
        self.assertLess(last['seq'], stop['seq'])
        rest = [x for x in proxy if x['seq'] != last['seq']]
        at = rest.index(stop) + 1
        logs = renumber(rest[:at] + [dict(last, mono_ns=stop['mono_ns'])] + rest[at:]), driver
        self.assertEqual(placed(*late(logs, ('proxy', 'stop'), ('proxy', 'relay_end'), 4 * S)).invalid, ())
        m = placed(*late(logs, ('proxy', 'stop'), ('proxy', 'relay_end'), 6 * S))
        invalid(self, m, 'R4 proxy.stop_bound: proxy line ')

    def test_s2b_r6cf1_r1905_each_bound_holds_to_the_nanosecond(self):
        logs = valid_run()
        for row, start, end, ns in BOUNDS:
            with self.subTest(row=row):
                self.assertEqual(placed(*late(logs, start, end, ns)).invalid, ())
                m = placed(*late(logs, start, end, ns + 1))
                self.assertTrue(m.invalid, 'accepted one nanosecond past the bound')
                self.assertTrue(m.invalid[0].startswith(f'R4 {row}: '), m.invalid)

    def test_s2b_r6cf1_r1905_a_killed_tui_is_refused(self):
        # end_child (tui.rs:1708): past the bound the child is killed and its line says so, whatever the stamps say.
        proxy, driver = ([dict(x) for x in log] for log in valid_run())
        next(x for x in driver if x['kind'] == 'tui_exit').update(exit=None, signal=9, killed=True)
        m = placed(proxy, driver)
        invalid(self, m, 'R4 driver.tui_exit_bound: ')

    def test_s2b_r6cf1_r1905_the_docs_name_every_time_bound_of_the_producers(self):
        # Every bound, wait and period in proxy.rs and tui.rs: a row of R4, or why none applies, each at its line.
        timed = re.compile(r'\d+ \* (?:SECOND|MS)\b|Duration::from_\w+\(|\bSTOP_BOUND_NS\b|end_child\(&mut \w+, \d+\)'
                           r'|Some\(&TICK\)|env\.sleep\(|duration\("|seconds \* SECOND')
        there = set()
        for name in ('proxy.rs', 'tui.rs'):
            code = (EXAMPLE / name).read_text(encoding='utf-8').split('#[cfg(test)]\nmod tests')[0]
            there |= {f'{name}:{n}' for n, line in enumerate(code.split('\n'), 1)
                      if timed.search(line) and not line.strip().startswith('//')}
        self.assertEqual(len(there), 21, sorted(there))
        rows = {}
        for (places, _), (of, text) in (row[:2] for row in docs_table(self, '生产者的时限（文件:行）')):
            self.assertTrue(text, places)
            for place in places:
                self.assertNotIn(place, rows)
                rows[place] = set(of)
        self.assertEqual(set(rows), there)
        named = {rule.name for rule in tui_rules.R4}
        self.assertLessEqual({row for row, *_ in BOUNDS}, named & {row for names in rows.values() for row in names})
        # The code's table says the same of each row: what it counts from and to, how long, and the producer's line.
        self.assertEqual({row: (b.start, b.end, b.ns) for row, b in tui_rules.BOUNDS.items()},
                         {row: (':'.join(start), ':'.join(end), ns) for row, start, end, ns in BOUNDS})
        for row, bound in tui_rules.BOUNDS.items():
            self.assertIn(row, rows[bound.at], bound.at)
            name, number = bound.at.split(':')
            line = (EXAMPLE / name).read_text(encoding='utf-8').split('\n')[int(number) - 1]
            self.assertRegex(line.replace('_', ''), rf'\b(?:{bound.ns}|{bound.ns // S})\b', bound.at)


def docs_table(test, header):
    """The rows under the docs' table `header`: each cell's backticked names and its text."""
    lines = DOCS.read_text(encoding='utf-8').split('\n')
    at = [i for i, line in enumerate(lines) if line.strip().startswith(f'| {header} |')]
    test.assertEqual(len(at), 1, f'the docs have no table {header}')
    rows = []
    for line in lines[at[0] + 2:]:
        if not line.strip().startswith('|'):
            break
        cells = [c.strip() for c in line.strip().strip('|').split(' | ')]
        rows.append([(re.findall(r'`([^`]+)`', c), c) for c in cells])
    return rows


# -- C17's boundary and C19, in the docs view ----------------------------------------------------------------------------
class T10S2BR6CF1Docs(unittest.TestCase):
    def setUp(self):
        # One text: a wrapped line is its sentence.
        self.docs = re.sub(r'\n +', '', DOCS.read_text(encoding='utf-8'))

    def said(self, *words):
        for word in words:
            self.assertTrue(word in self.docs, f'the docs do not say: {word}')

    def test_s2b_r6cf1_r1953_the_docs_name_each_test_of_the_flag(self):
        tests = re.findall(r'^fn (t10s2b_r6c_\w*capture\w*)\(', (ROOT / 'crates/hoh-app/tests/m4measure_driver.rs')
                           .read_text(encoding='utf-8'), re.M)
        self.assertEqual(len(tests), 3)
        said = re.search(r'`--no-capture` 的(\S+?)个测试：([^）]*)）', self.docs)
        self.assertIsNotNone(said, 'the docs do not list the tests of --no-capture')
        self.assertEqual((said[1], re.findall(r'`(\w+)`', said[2])), ('三', tests))

    def test_s2b_r6cf1_r1954_the_docs_give_the_rates_formula(self):
        source = (PKG / 'tui_perturb.py').read_text(encoding='utf-8')
        self.assertIn('span = samples[-1].visible - samples[0].start', source)
        self.assertIn("'rate_per_s': len(ids) / (span / 1e9)", source)
        self.said('输入速率 = 该尺寸的输入数 ÷（最后一个样本的 `visible` − 第一个样本的 `start`）')

    def test_s2b_r6cf1_r1956_the_docs_give_the_ab_runs_verdict_and_ruling(self):
        self.said('判定是 OUTSIDE', '第 2 对的 80x24 下降 11.0%', '**B7 尚未满足**', '就归因而言无效（INVALID）',
                  '同时运行着我们自己的一次 bundle', '由 S2-C 在安静的机器上重跑', '界不变')
        self.assertFalse('裁定之前' in self.docs, 'the ruling is given')

    def test_s2b_r6cf1_c17_the_docs_state_the_mechanism_and_the_boundary(self):
        self.said('封存的内存文件', '`/proc/self/fd/<n>`', '同时改写几个文件使其自洽，或在运行进行中替换文件，是伪造',
                  '从冻结的提交重建', '逐字节比较 `replay.json`', '新会话')
        self.assertFalse('`source` 参数' in self.docs, 'the derivation takes no source')


if __name__ == '__main__':
    unittest.main()

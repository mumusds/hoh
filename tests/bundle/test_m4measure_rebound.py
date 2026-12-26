"""M4-T10 S2-B r6 phase C fixes 1 to 3 (DC-T10S2B-OBS r6 Amendments 8 and 9, C15-C24): a consumer publishes the bound value
or none.

- C15 (R-1900): read_run over a bound directory is the one constructor of a sealed Model. `placed` is how every other test
  gets one: its two logs in the place of a captured run's, in a bound directory, read by read_run.
- C16 (R-1901, R-1902, R-1904, R-1906, R-1907): the binding is established again at read time: no file of the chain is a
  link, the measured binary is the one builds.json and the record name, each sealed file has its digest, each published line
  is the sealed journal's byte for byte, and no refusal marker stands beside them.
- C17 (R-1903): the bytes that replay are the bytes that were hashed, whatever becomes of the file after its hash.
- C18 (R-1905): the producers' own lifecycle bounds are rows of R4; the docs name each time bound of proxy.rs and tui.rs.
- C19: R-1952 to R-1954 and R-1956.
- C20 (R-2000, R-3A-2103): what is sealed is a Model itself with the values of one, whatever an object says of itself.
- C21 (R-2050, R-2001, R-3A-2101): the binary's second name is cargo's own one or it is refused, at the binding and at the
  read, and the names it is opened with are those it was checked with.
- C22 (R-2051): the two journals' stop, in B8's order, is a row of R4.
- C23 (R-2052 to R-2054, R-2150): the assertions fixes 1 and 2 weakened catch again what they caught: each is run here on the
  fault it missed.
- C24 (R-2055, R-2056): nothing of an earlier replay is bound; what the docs say of `capture`.
Each row here is a probe of the phase C review (probe-result.json) or its sibling. The run is the captured one
(test_m4measure_captured)."""
import ast, atexit, collections, contextlib, copy, dataclasses, hashlib, itertools, json, os, pickle, re, shutil, sys, tempfile
import unittest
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
from test_m4measure_tui import eight, renumber, valid_run  # noqa: E402

ALL = SEALED['proxy'] + SEALED['driver']
MARKERS = ('token-verdict.json', 'driver-invalid.json', 'proxy-invalid.json')
DETACH = ('enter', 'entered', 'restore', 'left')     # the detach's lines (S3-A R4): no other run has one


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


def binding():
    """Each `Source.` field of a model of the bound directory as it stands, from its files' own bytes (R-2053)."""
    [run] = _PLACED
    data = (run.at / 'replay.json').read_bytes()
    names = [s['name'] for s in json.loads(data)['sources']]
    assert sorted(names) == sorted(ALL), names
    exe = json.loads((run.ev / 'm4/builds.json').read_text())['builds']['candidate']['binaries']['m4_measure']['path']
    return {'Source.replay_sha256': [sha(data)], 'Source.executable_sha256': [sha(Path(exe).read_bytes())],
            'Source.captures': [tuple((n, sha((run.at / n).read_bytes())) for n in names)]}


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


# -- C20 ------------------------------------------------------------------------------------------------------------------
class Quiet:
    """A base whose hook stands before Model's: with it a subclass is made although Model refuses one."""

    def __init_subclass__(cls, **kw):
        pass


def held(m):
    """The model's fields by name, each as it is."""
    return {f.name: getattr(m, f.name) for f in dataclasses.fields(tui_path.Model)}


def unbuilt(values, cls=tui_path.Model):
    """A `cls` holding `values` that no constructor made."""
    m = object.__new__(cls)
    for name, value in values.items():
        object.__setattr__(m, name, value)
    return m


def turns(then):
    """An attribute hook that gives what the object holds on the first reading of a name, and `then`'s value on the next, in
    turn: the seal reads the one, a converter the other."""
    read = collections.Counter()

    def get(self, name):
        read[name] += name in then
        return object.__getattribute__(self, name) if read[name] % 2 or name not in then else then[name]
    return get


def saying(cls, text, **more):
    """A subclass of `cls` whose repr is `text`."""
    return type('Evil', (cls,), {'__repr__': lambda self: text, **more})


class T10S2BR6CF2SealIdentity(unittest.TestCase):
    """C20, R-2000: the seal is the identity of a Model and of its values, never what an object says of itself."""

    def forgeries(self, good, missing, plain):
        """(what, the forged model): each holds or gives a value that is not the bound run's, and says it is `good`, or the
        INVALID model of a failed read (`missing`), or the detach-less `plain`."""
        values = held(good)
        attach = dataclasses.replace(good.attach, start=1)
        size, mine = good.samples[0]
        sample = dataclasses.replace(mine[0], expected='FORGED-EXPECTED')
        forged = dict(values, attach=attach, samples=((size, (sample,) + mine[1:]),) + good.samples[1:])
        past = dict(__post_init__=lambda self, seal: None)

        def evil(text, **more):
            return type('Evil', (Quiet, tui_path.Model), {'__repr__': lambda self: text, **past, **more})

        def nested(cls, record, **change):
            """`record` with `change`, of a subclass that prints as `record` does."""
            return unbuilt(dict(vars(record), **change), saying(cls, repr(record)))

        def first(record):
            return dict(values, samples=((size, (record,) + mine[1:]),) + good.samples[1:])
        # The probe's two: c15_other_constructors' evil and evil2.
        yield 'a subclass past __post_init__ with a sealed model\'s repr', evil(repr(good))(None, **forged)
        yield 'a subclass that prints as a failed read\'s model', evil(repr(missing))(None, **dict(forged, invalid=()))
        # It holds the sealed values and shows them to the seal, and gives the next reader others.
        yield 'a subclass that gives other values than it holds', unbuilt(values, evil(
            repr(good), __getattribute__=turns({name: forged[name] for name in ('attach', 'samples')})))
        yield 'another record\'s subclass in the attach', unbuilt(dict(values, attach=nested(
            tui_path.Attach, good.attach, start=1)))
        yield 'another record\'s subclass in a sample', unbuilt(first(nested(tui_path.Sample, mine[0], expected='FORGED')))
        yield 'a string that prints as another', unbuilt(first(dataclasses.replace(
            mine[0], expected=saying(str, repr(mine[0].expected))('FORGED'))))
        yield 'a number that prints as another', unbuilt(dict(values, attach=dataclasses.replace(
            good.attach, start=saying(int, repr(good.attach.start))(1))))
        yield 'a tuple that prints as another', unbuilt(dict(values, samples=saying(tuple, repr(good.samples))(
            forged['samples'])))
        yield 'a record of a type that says it is Attach', unbuilt(dict(values, attach=unbuilt(
            vars(good.attach), type('Same', (type,), {
                '__eq__': lambda cls, other: other is tui_path.Attach, '__hash__': lambda cls: 1})('Attach', (), {
                    '__repr__': lambda self: repr(good.attach), '__getattribute__': turns({'start': 1})}))))
        # It holds Attach's own values and lies in none: its type alone is another one, which says it equals Attach.
        yield 'a record of a type that equals Attach, with its values', unbuilt(dict(values, attach=unbuilt(
            vars(good.attach), type('Equal', (type,), {
                '__eq__': lambda cls, other: other is tui_path.Attach, '__hash__': lambda cls: 1})('Attach', (), {}))))
        detach = copy.copy(plain.detach)
        object.__setattr__(detach, 'whole', lambda: True)
        yield 'an attribute that is no field, before a method', unbuilt(dict(held(plain), detach=detach))
        class Short(dict):
            """The same attributes, the one that is no field left out of what it lists."""

            def __iter__(self):
                return (k for k in super().__iter__() if k != 'whole')

            def keys(self):
                return [*self]
        quiet = copy.copy(plain.detach)
        object.__setattr__(quiet, '__dict__', Short(vars(detach)))
        yield 'the same, not listed', unbuilt(dict(held(plain), detach=quiet))

    def test_s2b_r6cf2_r2000_a_forged_model_is_not_sealed(self):
        good = placed(*valid_run())
        proxy, driver = valid_run()
        plain = placed(proxy, renumber([x for x in driver if x['kind'] not in DETACH]))
        with Placed.alone():
            missing = tui_path.read_run(_PLACED[0].ev, 'tui-none-1')
        self.assertEqual((good.invalid, plain.invalid, bool(missing.invalid)), ((), (), True))
        seen = 0
        for what, m in self.forgeries(good, missing, plain):
            with self.subTest(forgery=what):
                seen += 1
                self.assertFalse(tui_path.sealed(m), 'a forged model is taken as sealed')
                for name in CONVERTERS:
                    out = getattr(tui_path, name)(m)
                    self.assertTrue(out.get('invalid') or out.get('reason') == 'OBSERVATION_INVALID', (name, out))
                    self.assertIn("not the derivation's", ' '.join(out.get('invalid') or out.get('error') or []), name)
                self.assertEqual(tui_path.detach_verdict((m,))['reason'], 'OBSERVATION_INVALID')
        self.assertEqual(seen, 12)
        # What it does not refuse: the same values in a Model, however they came there.
        for same in (good, copy.copy(good), copy.deepcopy(good), pickle.loads(pickle.dumps(good)), unbuilt(held(good))):
            self.assertTrue(tui_path.sealed(same))
            self.assertEqual(outputs(same), outputs(good))

    def test_s2b_r6cf2_r2000_a_model_has_no_subclass(self):
        with self.assertRaises(TypeError):
            type('Evil', (tui_path.Model,), {})

    def test_s2b_r6cf2_r2000_a_round_is_a_tuple_itself(self):
        # The round's models are read more than once: what they are read from gives the same ones each time.
        class Round(tuple):
            pass
        runs, block = eight()
        self.assertEqual(tui_path.detach_verdict(runs, block)['status'], 'PASS')
        got = tui_path.detach_verdict(Round(runs), block)
        self.assertEqual(got.get('error'), ['detach.runs: a tuple of the runs\' models'], got)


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


# -- C21 ------------------------------------------------------------------------------------------------------------------
class T10S2BR6CF2Links(unittest.TestCase):
    """C21, R-2050, R-2001: the binary has one name, or its own m4_measure and cargo's one m4_measure-<16 lowercase hex digits>
    beside it. The same table at the binding and at the read."""

    HEX = '0123456789abcdef'
    # (what, the binary's name, its other names: those with a slash in D, another directory), the links refused or None.
    TABLE = (('one name', 'm4_measure', (), None),
             ('cargo\'s one partner', 'm4_measure', (f'm4_measure-{HEX}',), None),
             ('two partners like cargo\'s', 'm4_measure', (f'm4_measure-{HEX}', 'm4_measure-' + 16 * 'a'), 3),
             ('three partners like cargo\'s', 'm4_measure', tuple('m4_measure-' + 16 * c for c in 'abc'), 4),
             ('another base name with its partner', 'renamed', (f'renamed-{HEX}',), 2),
             ('another base name with m4_measure\'s partner', 'renamed', (f'm4_measure-{HEX}',), 2),
             ('a partner in another directory', 'm4_measure', (f'd/m4_measure-{HEX}',), 2),
             ('cargo\'s partner and one in another directory', 'm4_measure', (f'm4_measure-{HEX}', f'd/m4_measure-{HEX}'), 3),
             ('a partner of 15 digits', 'm4_measure', (f'm4_measure-{HEX[:15]}',), 2),
             ('a partner of 17 digits', 'm4_measure', (f'm4_measure-{HEX}0',), 2),
             ('an uppercase partner', 'm4_measure', (f'm4_measure-{HEX.upper()}',), 2),
             ('another partner', 'm4_measure', ('other',), 2))
    # (what, its other names when it is checked, the one made between the check and the open; None: another file of the same
    # bytes in its place): refused (R-3A-2101).
    LATE = (('a second name made between the lstat and the open', (), 'other'),
            ('cargo\'s name made between the lstat and the open', (), f'm4_measure-{HEX}'),
            ('a third name made between the lstat and the open', (f'm4_measure-{HEX}',), 'other'),
            ('another file of its bytes put there between the lstat and the open', (), None))

    @contextlib.contextmanager
    def late(self, run, name):
        """The binary gets `name` (None: is replaced) when it is first opened by its path, after its lstat. Gives what was done."""
        real, made = os.open, []

        def opened(path, *args, **kw):
            if not made and os.fspath(path) == str(run.exe):
                made.append(name)
                if name is None:
                    os.replace(shutil.copy2(run.exe, run.root / 'copy'), run.exe)
                else:
                    os.link(run.exe, run.root / name)
            return real(path, *args, **kw)
        with mock.patch.object(os, 'open', opened):
            yield made

    def run_of(self, name):
        """A captured run whose binary has the one name `name` and says that it ran."""
        run = Run(self, real=captured(self))
        self.ran = run.root / 'ran'
        run.build(run.exe, more=f'touch {self.ran}')
        run.exe = run.exe.rename(run.root / name)
        run.builds(run.exe)
        return run

    def test_s2b_r6cf2_r2050_the_binarys_names_at_the_binding(self):
        for what, name, partners, refused in self.TABLE:
            with self.subTest(names=what):
                run = self.run_of(name)
                for partner in partners:
                    os.link(run.exe, run.root / partner)
                record = run.bind()
                if refused is None:
                    self.assertEqual((record['valid'], run.said, run.read().invalid), (True, [], ()))
                else:
                    self.assertEqual((record['valid'], record['reasons']), (False, ['executable']), run.said)
                    self.assertIn(f'{name}: {refused} hard links', run.said[0])
                    self.assertFalse(self.ran.exists(), 'it ran')
                    invalid(self, run.read(), 'executable')
            self.doCleanups()
        for what, partners, late in self.LATE:
            with self.subTest(names=what):
                run = self.run_of('m4_measure')
                for partner in partners:
                    os.link(run.exe, run.root / partner)
                with self.late(run, late) as made:
                    record = run.bind()
                self.assertEqual(made, [late], 'nothing was done between the two')
                self.assertEqual((record['valid'], record['reasons']), (False, ['executable']), run.said)
                self.assertFalse(self.ran.exists(), 'it ran')
            self.doCleanups()

    def test_s2b_r6cf2_r2050_the_binarys_names_at_the_read(self):
        for what, name, partners, refused in self.TABLE:
            with self.subTest(names=what):
                run = self.run_of(name)
                self.assertEqual((run.bind()['valid'], run.said), (True, []))
                for partner in partners:
                    os.link(run.exe, run.root / partner)
                if refused is None:
                    self.assertEqual(run.read().invalid, ())
                else:
                    invalid(self, run.read(), f'the measured m4_measure: {name}: {refused} hard links')
                for partner in partners:
                    (run.root / partner).unlink()
                self.assertEqual(run.read().invalid, ())
            self.doCleanups()
        for what, partners, late in self.LATE:
            with self.subTest(names=what):
                run = self.run_of('m4_measure')
                self.assertEqual((run.bind()['valid'], run.said), (True, []))
                for partner in partners:
                    os.link(run.exe, run.root / partner)
                with self.late(run, late) as made:
                    m = run.read()
                self.assertEqual(made, [late], 'nothing was done between the two')
                invalid(self, m, 'the measured m4_measure: m4_measure: ')
                if late is not None:
                    (run.root / late).unlink()
                self.assertEqual(run.read().invalid, ())
            self.doCleanups()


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

    @staticmethod
    def diagnostic(seed):
        """An INVALID replay's report: diagnostics alone (C11)."""
        verdict = {'valid': False, 'reasons': ['DIVERGENCE'], 'problems': [], 'divergences': [{'reason': 'DIVERGENCE'}],
                   'journal_equal': False, 'journal_problems': []}
        part = {'verdict': verdict, 'metamorphic': {'seed': seed, 'differences': []}}
        return dict(part, schema='m4_measure.proxy_replay/1', driver=part)

    def test_s2b_r6cf2_r2055_a_replay_that_never_started_adopts_nothing(self):
        # The probe's: an INVALID report of another replay stands in D, and this one's binary does not start.
        for what, make in (('no program', lambda p: p.write_bytes(b'\x00\x01 no program\n')),
                           ('no execute bit', lambda p: p.chmod(0o644))):
            with self.subTest(binary=what):
                run = self.run_of()
                (run.d / 'replay.json').write_text(json.dumps(self.diagnostic(8)))
                make(run.exe)
                run.builds(run.exe)
                self.refused(run, 'replay_exit')
                stored = json.loads((run.at / 'record.json').read_text())
                self.assertEqual((stored['record']['replay_exit'], stored['files']), (None, []))
            self.doCleanups()

    def test_s2b_r6cf2_r2055_a_report_this_replay_did_not_write_is_not_bound(self):
        # It started, and ended without a report: the one that stands in D, INVALID or valid, is another replay's.
        for what, old, code, reason in (
                ('an INVALID one, exit 1', lambda run: self.diagnostic(8), 1, 'replay_exit'),
                ('a valid one, exit 1', lambda run: run.report, 1, 'replay_exit'),
                ('a valid one, exit 0', lambda run: run.report, 0, 'copy')):
            with self.subTest(report=what):
                run = self.run_of()
                run.build(run.exe, more=f'touch {self.ran}\nexit {code}')
                run.builds(run.exe)
                (run.d / 'replay.json').write_text(json.dumps(old(run)))
                self.refused(run, reason)
                self.assertTrue(self.ran.exists(), 'it did not run')
            self.doCleanups()

    def test_s2b_r6cf2_r2055_an_older_report_that_stays_stops_the_replay(self):
        # It cannot be taken away: nothing runs, and it is not this run's.
        run = self.run_of()
        old, unlink = run.d / 'replay.json', Path.unlink
        old.write_text(json.dumps(self.diagnostic(8)))

        def denied(path, missing_ok=False):
            if path == old:
                raise PermissionError(13, 'denied')
            return unlink(path, missing_ok)
        with mock.patch.object(Path, 'unlink', denied):
            self.refused(run, 'replay_exit')
        self.assertFalse(self.ran.exists(), 'it ran')

    def test_s2b_r6cf2_r2055_the_report_this_replay_wrote_is_bound(self):
        run = self.run_of()
        run.build(run.exe, code=1)
        run.builds(run.exe)
        (run.d / 'replay.json').write_text(json.dumps(self.diagnostic(8)))
        run.report = self.diagnostic(9)
        record = run.bind()
        self.assertEqual((record['reasons'], record['replay_exit']), (['replay_exit'], 1))
        self.assertEqual(json.loads((run.at / 'replay.json').read_bytes()), self.diagnostic(9))


# -- C18 ------------------------------------------------------------------------------------------------------------------
S = 1_000_000_000
# Each bound: its row, the line its clock starts after, the line that ends it, the bound (proxy.rs:104, tui.rs:1681, :1636,
# :1728, :1743).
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
        # end_child (tui.rs:1782): past the bound the child is killed and its line says so, whatever the stamps say.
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


# -- C22 ------------------------------------------------------------------------------------------------------------------
# B8's stop, each step's line, and the producer's line that writes it (schema.rs LINES).
STEPS = (('driver', 'hangup', 'tui.rs:1329'), ('driver', 'tui_exit', 'tui.rs:1729'), ('proxy', 'stop', 'proxy.rs:329'),
         ('proxy', 'swap_back', 'proxy.rs:344'), ('proxy', 'exit', 'proxy.rs:363'), ('driver', 'proxy_exit', 'tui.rs:1722'))


def stopped(logs, stamps):
    """The run with its six steps at `stamps`; every other line after the first of them in its log has the stamp of the line
    before it."""
    out = []
    for half, lines in zip(('proxy', 'driver'), logs):
        at = {(h, kind): t for (h, kind, _), t in zip(STEPS, stamps)}
        new, last = [], None
        for line in lines:
            step = at.get((half, line['kind']))
            last = step if step is not None else last
            new.append(dict(line) if last is None else dict(line, mono_ns=last))
        out.append(new)
    return tuple(out)


class T10S2BR6CF2StopOrder(unittest.TestCase):
    """C22, R-2051: hangup <= tui_exit <= stop <= swap_back <= exit <= proxy_exit, over the two journals."""

    ROW = 'run.stop_order'

    def cases(self):
        """(what, the six stamps, whether they are a run's): the steps 10 ms apart, then each pair equal, all equal, and
        each pair reversed by one nanosecond."""
        first = next(x for x in valid_run()[1] if x['kind'] == 'hangup')['mono_ns']
        apart = [first + 10_000_000 * k for k in range(6)]
        yield 'apart', apart, True
        yield 'all equal', [first] * 6, True
        for k in range(5):
            name = f'{STEPS[k][1]}, {STEPS[k + 1][1]}'
            yield f'{name} equal', apart[:k + 1] + [apart[k]] + apart[k + 2:], True
            yield f'{name} reversed', apart[:k + 1] + [apart[k] - 1] + apart[k + 2:], False

    def row(self):
        rows = {rule.name: rule for rule in tui_rules.R4}
        self.assertIn(self.ROW, rows, 'R4 has no such row')
        return rows[self.ROW]

    def test_s2b_r6cf2_r2051_a_run_stops_in_b8s_order(self):
        for what, stamps, run in self.cases():
            with self.subTest(steps=what):
                m = placed(*stopped(valid_run(), stamps))
                if run:
                    self.assertEqual(m.invalid, ())
                else:
                    invalid(self, m)

    def test_s2b_r6cf2_r2051_the_row_alone_holds_each_step(self):
        # Two steps of one log are held to their order by the log's own stamps first: here the row is asked by itself.
        rule = self.row()
        self.assertEqual(rule.lines, tuple(f'{half}:{kind}' for half, kind, _ in STEPS))
        logs = [tui_path.load(raw, half)[0] for raw, half in zip(valid_run(), ('proxy', 'driver'))]
        for what, stamps, run in self.cases():
            with self.subTest(steps=what):
                at = {(half, kind): t for (half, kind, _), t in zip(STEPS, stamps)}
                both = [tuple(dataclasses.replace(line, mono_ns=at.get((half, line.kind), line.mono_ns)) for line in lines)
                        for half, lines in zip(('proxy', 'driver'), logs)]
                if run:
                    rule.check(tui_rules.Logs(*both))
                else:
                    with self.assertRaises(tui_rules.Refused):
                        rule.check(tui_rules.Logs(*both))

    def test_s2b_r6cf2_r2051_a_proxy_that_ended_first_is_no_run(self):
        # The probe's: the proxy stopped 1 ns before the TUI ended, or before the hangup; all of it before the hangup; and
        # the captured run with its TUI's end 1 ns after the stop.
        logs = valid_run()
        at = {x['kind']: x['mono_ns'] for x in logs[1]}
        ends = [x['mono_ns'] for x in logs[0] if x['kind'] == 'exit'] + [at['proxy_exit']]
        report = json.loads((captured(self) / 'replay.json').read_bytes())
        proxy, driver = report['journal'], copy.deepcopy(report['driver']['journal'])
        next(x for x in driver if x['kind'] == 'tui_exit')['mono_ns'] = next(
            x for x in proxy if x['kind'] == 'stop')['mono_ns'] + 1
        early = at['hangup'] - 1
        for what, bad in (
                ('the stop before the TUI\'s end', stopped(logs, [at['hangup'], at['tui_exit'], at['tui_exit'] - 1, *ends[:1], *ends])),
                ('the stop before the hangup', stopped(logs, [at['hangup'], at['tui_exit'], early, *ends[:1], *ends])),
                ('the whole teardown before the hangup', stopped(
                    logs, [at['hangup'], at['tui_exit'], early, early, early, ends[-1]])),
                ('a captured run', (proxy, driver))):
            with self.subTest(case=what):
                invalid(self, placed(*bad), f'R4 {self.ROW}: proxy line ')

    def test_s2b_r6cf2_r2051_the_captured_run_keeps_the_order_with_its_margins(self):
        self.row()
        report = json.loads((captured(self) / 'replay.json').read_bytes())
        logs = {'proxy': report['journal'], 'driver': report['driver']['journal']}
        at = [next(x for x in logs[half] if x['kind'] == kind)['mono_ns'] for half, kind, _ in STEPS]
        self.assertEqual([b - a for a, b in zip(at, at[1:])], [10_155_482, 95_819, 128_187, 10_912_117, 9_123_088])
        self.assertEqual(placed(logs['proxy'], logs['driver']).invalid, ())

    def test_s2b_r6cf2_r2051_the_docs_name_each_step_at_its_producers_line(self):
        self.row()
        self.assertEqual([(step.line, step.at) for step in tui_rules.STOP_ORDER],
                         [(f'{half}:{kind}', place) for half, kind, place in STEPS])
        schema = (EXAMPLE / 'schema.rs').read_text(encoding='utf-8')
        for half, kind, place in STEPS:
            self.assertIn(f'line(Half::{half.capitalize()}, "{kind}", "{place}",', schema)
        [row] = [r for r in docs_table(self, 'R4 行（拒绝名）') if r[0][0] == [self.ROW]]
        self.assertEqual([x for x in row[2][0] if re.fullmatch(r'\w+\.rs:\d+', x)], [place for *_, place in STEPS])


# -- C23 ------------------------------------------------------------------------------------------------------------------
class T10S2BR6CF2Assertions(unittest.TestCase):
    """C23, R-2052 to R-2054 and R-2150: older assertions that fix 1 or fix 2 made weaker. Each is run on the fault its weaker
    form let through, and fails; without the fault it passes (the module's own run of it)."""

    def caught(self, cls, method):
        """The older test fails by an assertion."""
        got = unittest.TestResult()
        cls(method).run(got)
        self.assertEqual((got.testsRun, got.errors, got.skipped), (1, [], []), [t for _, t in got.errors])
        self.assertTrue(got.failures, f'{method} passes with the fault')

    def test_s2b_r6cf2_r2052_the_view_takes_no_refusal_without_a_reason_or_with_a_fact(self):
        # m4measure_tui.rs VIEW's own loop over the generated corruptions, on the captured run's journals.
        source = (ROOT / 'crates/hoh-app/tests/m4measure_tui.rs').read_text(encoding='utf-8')
        view = source.split('const VIEW: &str = r##"', 1)[1].split('"##;', 1)[0]
        loop = view[view.index('if corrupt:'):view.index('print(json.dumps(out))')]
        report = json.loads((captured(self) / 'replay.json').read_bytes())
        logs = report['journal'], report['driver']['journal']
        real, corruptions = tui_path.derive, tui_path.corruptions

        def survived(derive):
            with mock.patch.object(tui_path, 'derive', derive), mock.patch.object(
                    tui_path, 'corruptions', lambda *a: itertools.islice(corruptions(*a), 20)):
                space = dict(proxy=logs[0], driver=logs[1], tui_path=tui_path, corrupt=True, out={})
                exec(loop, space)
            got = space['out']['corruptions']
            self.assertEqual(got['total'], 40)
            return len(space['survived'])
        self.assertEqual(survived(real), 0)
        for what, fault in (('no reason', lambda *a: {'invalid': ()}), ('no refusal', lambda *a: {}),
                            ('a fact beside the reasons', lambda *a: dict(real(*a), requests=()))):
            with self.subTest(fault=what):
                self.assertEqual(survived(fault), 40, 'the corruptions derived as if refused')

    def test_s2b_r6cf2_r2053_the_trace_catches_a_source_that_is_not_the_bindings(self):
        from test_m4measure_model import T10S2BR6CTrace     # late: it takes its tables from here
        real = tui_path._facts
        for what, change in (
                ('the executable from the proxy\'s journal', lambda report, record: dict(record, executable_sha256=sha(
                    repr(report['journal']).encode()))),
                ('the report\'s digest from its driver half', lambda report, record: dict(record, replay_sha256=sha(
                    repr(report['driver']).encode()))),
                ('the captures without the last', lambda report, record: dict(record, captures=record['captures'][:-1]))):
            with self.subTest(fault=what), mock.patch.object(
                    tui_path, '_facts', lambda report, record: real(report, change(report, record))):
                self.caught(T10S2BR6CTrace, 'test_s2b_r6c_an_edit_changes_only_the_fields_that_name_its_line')

    def test_s2b_r6cf2_r2054_an_invalid_model_has_exactly_the_defaults(self):
        from test_m4measure_model import T10S2BR6CProtocol, T10S2BR6CSealed     # late: it takes its tables from here
        real = tui_path._invalid
        for what, more in (('no requests for an empty tuple', {'requests': None}), ('a list for a tuple', {'events': []}),
                           ('a zero for None', {'attach': 0}), ('a fact', {'driver': (1, 1)})):
            with self.subTest(fault=what), mock.patch.object(tui_path, '_invalid', lambda *why: dict(real(*why), **more)), \
                    mock.patch.object(tui_path, '_digest', lambda m: 'one'):
                for cls, method in ((T10S2BR6CProtocol, 'test_s2b_r6c_capture_off_is_refused_by_every_converter'),
                                    (T10S2BR6CSealed, 'test_s2b_r6c_an_invalid_model_holds_its_reasons_alone')):
                    self.caught(cls, method)

    def test_s2b_r6cf3_r2150_a_refusal_has_its_shape_and_the_seals_words(self):
        # A converter's answer to what was never sealed (the reviewer's c23-predicate rows). The first two hold the seal's
        # words and are no refusal: an `error` without the reason OBSERVATION_INVALID.
        from test_m4measure_bound import T10S2BR6CBinding     # late: not a test of this module
        words = "model: not the derivation's, as it built it"
        for what, answer in (('the words on error alone', {'error': [words]}),
                             ('the words on error beside a fact', {'error': [words], 'sent': {'80x24': ['80x24/1']}}),
                             ('the reason without the words', {'reason': 'OBSERVATION_INVALID', 'error': ['refused']}),
                             ('invalid without the words', {'invalid': ['refused']}), ('nothing', {})):
            # The other two's answers are read by a verdict, which such an answer stops by a KeyError.
            for name in ('attach_window', 'cache_verdict', 'command_facts', 'detach_sample', 'input_verdict'):
                real = getattr(tui_path, name)
                with mock.patch.object(tui_path, name, lambda m, real=real, answer=answer: (
                        real(m) if tui_path.sealed(m) else copy.deepcopy(answer))):
                    for cls, method in ((T10S2BR6CBinding, 'test_s2b_r6c_an_unbound_report_is_refused'),
                                        (T10S2BR6CF2SealIdentity, 'test_s2b_r6cf2_r2000_a_forged_model_is_not_sealed')):
                        with self.subTest(answer=what, converter=name, test=method):
                            self.caught(cls, method)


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

    def test_s2b_r6cf2_r2056_the_docs_say_what_capture_is_compared_on(self):
        self.said('`capture` 的每个字段都与 end 记录的同名字段相同', '`schema.rs` 的 `published_end`', '日志则逐字节比较')
        self.assertFalse('`capture` 等于 end 记录' in self.docs, 'the end record has fields that `capture` does not')

    def test_s2b_r6cf2_the_docs_state_the_seal_the_links_and_the_older_report(self):
        self.said('恰好另有一个名字', '`m4_measure-<16 位小写十六进制>`', '`type(m) is Model`', '`Model` 拒绝子类',
                  '启动重放之前先删去 `D` 里先前的报告')

    def test_s2b_r6cf3_r2102_the_binary_is_its_digest_not_its_path(self):
        # What the docs say of it, and what the read does: the same bytes at another path are the measured binary.
        run = Run(self, real=captured(self))
        self.assertEqual((run.bind()['valid'], run.said), (True, []))
        other = run.root / 'other'
        shutil.copy2(run.exe, other)
        run.builds(other)
        self.assertEqual(run.read().invalid, ())
        other.write_bytes(other.read_bytes() + b'# later\n')
        invalid(self, run.read(), 'the measured m4_measure')
        self.said('二进制的身份是它的摘要，不是它的路径')

    def test_s2b_r6cf3_r2101_the_docs_say_that_the_open_file_is_the_checked_one(self):
        self.said('打开后的描述符须仍是检查过的那个文件，名字数也相同')

    def test_s2b_r6cf1_c17_the_docs_state_the_mechanism_and_the_boundary(self):
        self.said('封存的内存文件', '`/proc/self/fd/<n>`', '同时改写几个文件使其自洽，或在运行进行中替换文件，是伪造',
                  '从冻结的提交重建', '逐字节比较 `replay.json`', '新会话')
        self.assertFalse('`source` 参数' in self.docs, 'the derivation takes no source')


if __name__ == '__main__':
    unittest.main()

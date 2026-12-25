"""M4-T10 S2-B r6 phase C (DC-T10S2B-OBS r6 A1.7, C12, T10S2B-R-1851): a TUI run's replay.json is bound in the measure
phase and read from that binding alone.

- tui_bind.bind_run runs the measured m4_measure (the sha256 of m4/builds.json) over the run's directory, judges the report
  and its sealed files, and binds them through collect.subrecord; derive.bound_replay is the one reader; tui_path.read_run
  the only way to a run's model. Unbound, stale, foreign-exec or edited: OBSERVATION_INVALID.
- R-1851: the report's own journal (and its `capture`) is the sealed files' when it is bound, and the report has the digest
  the record names when it is read.
- C11: a run that is not valid is bound by a record of closed reasons and counts; no sealed file is copied.
- Item (7): every field of the report, of the record and of the subrecord edited, before the binding and after it: refused, or
  every converter output the same bytes.

The logs here are test_m4measure_tui's synthetic run in a directory as the producers seal one; the stand-in m4_measure
writes the report prepared for it. The real chain is crates/hoh-app/tests/m4measure_bound.rs."""
import collections, copy, hashlib, inspect, json, os, shutil, sys, tempfile, unittest
from pathlib import Path
from unittest import mock
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
import collect, derive, driver_checks, proxy_checks, tui_bind, tui_path  # noqa: E402
from deadline import Deadline  # noqa: E402
from test_m4measure_tui import valid_run  # noqa: E402

SEALED = {'proxy': ('proxy-calls.jsonl', 'proxy-c2h.bin', 'proxy-h2c.bin', 'proxy.jsonl'),
          'driver': ('driver-calls.jsonl', 'driver-pty.bin', 'driver-plan.json', 'driver.jsonl')}
CONVERTERS = ('attach_window', 'cache_facts', 'cache_verdict', 'command_facts', 'detach_sample', 'input_samples',
              'input_verdict', 'marker_facts', 'anchor_facts', 'pace_facts', 'event_facts')
NAME = 'tui-service-1'


def sha(data):
    return hashlib.sha256(data).hexdigest()


def outputs(m):
    """Every converter's output of `m`, as bytes."""
    out = {name: getattr(tui_path, name)(m) for name in CONVERTERS}
    out['detach_verdict'] = tui_path.detach_verdict((m,))
    return json.dumps(out, sort_keys=True).encode()


def half(schema, journal, end):
    return {'schema': schema,
            'verdict': {'valid': True, 'problems': [], 'divergences': [], 'journal_equal': True, 'journal_problems': []},
            'metamorphic': {'seed': 7, 'differences': []},
            'capture': {k: end[k] for k in ('k', 'records', 'lines', 'cap', 'cap_option', 'exit')}, 'journal': journal}


class Run:
    """A run's directory D as the producers seal it (any capture bytes: the primitive invariants are another test's), an
    evidence directory with the measured build's record, and that build: a stand-in writing the report prepared here."""

    def __init__(self, test, logs=None, real=None):
        self.root = Path(tempfile.mkdtemp(prefix='m4t10s2b-bound-'))
        test.addCleanup(shutil.rmtree, self.root)
        # A real run's primitive problems are what they are (an edit here changes no sealed file): computed once.
        self.primitive = {'proxy': proxy_checks.primitive_problems(real) if real else [],
                          'driver': driver_checks.primitive_problems(real) if real else []}
        keep = {k: v for k, v in os.environ.items() if k not in ('HOH_M4_EXEC_ID', 'HOH_M4_LOCKS', 'HOH_M4_STARTED_MONO')}
        for patch in (mock.patch.dict(os.environ, keep, clear=True),
                      mock.patch('proxy_checks.primitive_problems', side_effect=lambda d: list(self.primitive['proxy'])),
                      mock.patch('driver_checks.primitive_problems', side_effect=lambda d: list(self.primitive['driver']))):
            patch.start()
            test.addCleanup(patch.stop)
        self.d, self.ev = self.root / 'd', self.root / 'ev'
        self.d.mkdir()
        if real is None:
            self.seal(*(copy.deepcopy(logs) if logs else valid_run()))
        else:
            # A real captured run (m4measure_tui.rs): its sealed files and the report its replay wrote.
            for name in SEALED['proxy'] + SEALED['driver']:
                shutil.copyfile(real / name, self.d / name)
            self.report = json.loads((real / 'replay.json').read_bytes())
        self.exe = self.root / 'm4_measure'
        self.build(self.exe)
        collect.begin(self.ev)
        self.builds(self.exe)

    def seal(self, proxy, driver):
        parts = {}
        for name, journal, cap in (('proxy', proxy, tui_path.CAPTURE_CAP), ('driver', driver, tui_path.DRIVER_CAPTURE_CAP)):
            text = [json.dumps(line, separators=(',', ':'), ensure_ascii=False) for line in journal]
            end = {'k': 'end', 'records': 9, 'lines': len(journal) - 1, 'cap': cap, 'cap_option': False,
                   'write_out_ns': 5, 'exit': text[-1]}
            calls, *others, log = SEALED[name]
            (self.d / calls).write_text('{"k":"line"}\n' + json.dumps(end) + '\n')
            for other in others:
                (self.d / other).write_bytes(f'{other} {name}\n'.encode())
            (self.d / log).write_text(''.join(line + '\n' for line in text))
            parts[name] = half(f'm4_measure.{name}_replay/1', journal, end)
        self.report = {**parts['proxy'], 'driver': parts['driver'], 'sources': self.sources()}

    def build(self, path, code=0, more=''):
        """The stand-in m4_measure: `replay --dir D` writes the prepared report into D and exits `code`."""
        path.write_text(f'#!/bin/sh\n[ "$1 $2" = "replay --dir" ] || exit 64\n{more}\ncp {self.root}/prepared.json "$3/replay.json"\n'
                        f'exit {code}\n')
        path.chmod(0o755)

    def builds(self, exe):
        binaries = {'m4_measure': {'path': str(exe), 'sha256': sha(exe.read_bytes())}}
        collect.bound_json(self.ev, self.ev / 'm4/builds.json', {'builds': {'candidate': {'binaries': binaries}}})

    def sources(self):
        return [{'name': n, 'sha256': sha((self.d / n).read_bytes())} for names in SEALED.values() for n in names]

    def bind(self, name=NAME):
        (self.root / 'prepared.json').write_text(json.dumps(self.report))
        self.said = []
        return tui_bind.bind_run(self.ev, self.d, name, Deadline.after(60), self.said.append)

    def read(self, name=NAME):
        return tui_path.read_run(self.ev, name)

    @property
    def at(self):
        return self.ev / 'm4' / NAME

    def again(self):
        """A fresh evidence directory of the same execution for another binding of the same run."""
        shutil.rmtree(self.at, ignore_errors=True)


def invalid(test, m, *words):
    test.assertTrue(m.invalid, 'the report was read')
    for word in words:
        test.assertIn(word, ' '.join(m.invalid))
    for name in CONVERTERS:
        got = getattr(tui_path, name)(m)
        test.assertTrue(got.get('invalid') or got.get('reason') == 'OBSERVATION_INVALID', (name, got))


class T10S2BR6CBinding(unittest.TestCase):
    """A1.7: the chain from the measured build to the model."""

    def test_s2b_r6c_a_bound_run_gives_its_model(self):
        run = Run(self)
        record = run.bind()
        self.assertEqual((record['valid'], run.said), (True, []))
        m = run.read()
        self.assertEqual(m.invalid, ())
        self.assertEqual(tui_path.input_samples(m)['sent']['80x24'], ['80x24/1', '80x24/2'])
        # The record is the report's: its digest, the measured executable's, the captures' (A1.7).
        report = (run.at / 'replay.json').read_bytes()
        self.assertEqual((record.get('replay_sha256'), record.get('executable_sha256'), record.get('captures')),
                         (sha(report), sha(run.exe.read_bytes()), run.report['sources']))
        self.assertEqual((m.source.replay_sha256, m.source.executable_sha256, dict(m.source.captures)),
                         (sha(report), sha(run.exe.read_bytes()), {s['name']: s['sha256'] for s in run.report['sources']}))
        # Every sealed file is beside it, for the post-hoc replay; the collector re-hashes them all.
        self.assertEqual({p.name for p in run.at.iterdir()},
                         {'record.json', 'replay.json', *SEALED['proxy'], *SEALED['driver']})
        self.assertEqual(list(collect.read_subcases(run.ev)), [NAME])

    def test_s2b_r6c_only_the_measured_build_replays(self):
        # The file at the recorded path is another binary: it is not run, the run is INVALID.
        run = Run(self)
        ran = run.root / 'ran'
        run.build(run.exe, more=f'touch {ran}')
        record = run.bind()
        self.assertFalse(ran.exists(), 'a binary that is not the measured one replayed the run')
        self.assertEqual((record['valid'], record['reasons']), (False, ['executable']))
        invalid(self, run.read(), 'executable')

    def test_s2b_r6c_a_foreign_executables_record_is_refused(self):
        # The measured build is another one when the record is read (a record of another build's replay).
        run = Run(self)
        run.bind()
        other = run.root / 'other'
        run.build(other, more='# another build')
        run.builds(other)
        invalid(self, run.read(), 'another m4_measure')

    def test_s2b_r6c_an_unbound_report_is_refused(self):
        # A replay.json nobody bound: in place without a record, or no run at all.
        run = Run(self)
        run.at.mkdir(parents=True)
        (run.at / 'replay.json').write_text(json.dumps(run.report))
        invalid(self, run.read(), 'not bound')
        invalid(self, run.read('tui-none-1'), 'not bound')
        # And what the derivation makes of its journals alone is no model: every converter refuses it (C15).
        got = tui_path.derive(run.report['journal'], run.report['driver']['journal'])
        self.assertFalse(tui_path.sealed(got))
        for name in CONVERTERS:
            out = getattr(tui_path, name)(got)
            self.assertTrue(out.get('invalid') or out.get('reason') == 'OBSERVATION_INVALID', (name, out))
            self.assertIn("not the derivation's", ' '.join(out.get('invalid') or out.get('error') or []), (name, out))

    def test_s2b_r6c_a_stale_record_is_refused(self):
        # Bound by an earlier execution: its run identity is not this one's.
        run = Run(self)
        run.bind()
        (run.ev / '.m4-run.json').unlink()
        record = (run.at / 'record.json').read_text()
        shutil.rmtree(run.at)
        collect.begin(run.ev)
        run.builds(run.exe)
        run.bind()
        self.assertEqual(run.read().invalid, ())
        (run.at / 'record.json').write_text(record)
        invalid(self, run.read(), 'not bound')

    def test_s2b_r6c_r1851_the_reports_journal_is_the_sealed_files(self):
        # R-1851: an edit of the report's own journal or capture between the replay and the binding; the sealed files and
        # their digests are as they were.
        def later(r):
            i = next(k for k, line in enumerate(r['driver']['journal']) if line['kind'] == 'frame' and line['of'] != 4)
            r['driver']['journal'][i]['mono_ns'] += 1
        for what, change, word in (
                ('a visible time', later, 'driver'),
                ('a watermark', lambda r: next(x for x in r['journal'] if x.get('watermark')).update(watermark=4), 'proxy'),
                ('a true for a 1', lambda r: next(x for x in r['journal'] if x['kind'] == 'exit').update(status=False),
                 'proxy'),
                ('the capture', lambda r: r['capture'].update(records=10), 'proxy'),
                ('the driver\'s capture', lambda r: r['driver']['capture'].pop('exit') and r['driver']['capture'].update(
                    exit='{}'), 'driver')):
            with self.subTest(edit=what):
                run = Run(self)
                change(run.report)
                record = run.bind()
                self.assertEqual((record['valid'], record['reasons']), (False, [word]), run.said)
                self.assertIn('R-1851', ' '.join(run.said))
                invalid(self, run.read(), word)

    def test_s2b_r6c_a_report_edited_after_its_binding_is_refused(self):
        run = Run(self)
        run.bind()
        path = run.at / 'replay.json'
        data = path.read_bytes()
        path.write_bytes(data.replace(b'"seed": 7', b'"seed": 8', 1))
        self.assertNotEqual(path.read_bytes(), data)
        invalid(self, run.read(), 'not the file')
        path.write_bytes(data)
        self.assertEqual(run.read().invalid, ())
        for name in SEALED['proxy'] + SEALED['driver']:
            with self.subTest(sealed=name):
                kept = (run.at / name).read_bytes()
                (run.at / name).write_bytes(kept + b' ')
                invalid(self, run.read(), 'not bound')
                (run.at / name).write_bytes(kept)

    def test_s2b_r6c_the_reader_alone_is_derives(self):
        # One reader: tui_path holds no path of an evidence directory and opens no report of its own for a model.
        source = inspect.getsource(tui_path.read_run)
        self.assertIn('bound_replay(evidence, name)', source)
        for word in ('open(', 'read_text', 'read_bytes', 'read_proxy', 'read_driver', '.jsonl'):
            self.assertNotIn(word, source)
        self.assertIs(tui_path.bound_replay, derive.bound_replay)


class T10S2BR6CInvalid(unittest.TestCase):
    """C11: what is not valid is bound by closed reasons, with no content."""

    def bound(self, run, reasons, files=()):
        record = run.bind()
        self.assertEqual((record['valid'], record['reasons']), (False, reasons), run.said)
        self.assertTrue(set(reasons) <= set(tui_bind.REASONS))
        self.assertEqual(set(record), {'gate', 'mode', 'schema', 'valid', 'reasons', 'replay_exit', 'problems'})
        self.assertEqual({p.name for p in run.at.iterdir()}, {'record.json', *files})
        stored = json.loads((run.at / 'record.json').read_text())
        self.assertEqual([f['path'] for f in stored['files']], [f'm4/{NAME}/{n}' for n in files])
        invalid(self, run.read(), reasons[0])
        self.assertTrue(run.said[-1].startswith(f'{NAME}: the run is INVALID'))
        return record

    def test_s2b_r6c_an_invalid_replay_keeps_its_diagnostics_only(self):
        run = Run(self)
        verdict = {'valid': False, 'reasons': ['DIVERGENCE'], 'problems': [], 'divergences': [{'reason': 'DIVERGENCE'}],
                   'journal_equal': False, 'journal_problems': []}
        part = {'verdict': verdict, 'metamorphic': {'seed': 7, 'differences': []}}
        run.report = dict(part, schema='m4_measure.proxy_replay/1', driver=part)
        run.build(run.exe, code=1)
        run.builds(run.exe)
        record = self.bound(run, ['replay_exit'], files=('replay.json',))
        self.assertEqual(record['replay_exit'], 1)
        # A replay that failed and left a report with content: nothing of it is kept.
        run = Run(self)
        run.build(run.exe, code=1)
        run.builds(run.exe)
        self.bound(run, ['replay_exit'])

    def test_s2b_r6c_a_run_the_consumer_refuses_keeps_nothing(self):
        for what, change, reasons in (
                ('a refusal artifact', lambda r: (r.d / 'driver-invalid.json').write_text('{}'), ['refusal']),
                ('a primitive invariant of the proxy', lambda r: r.primitive['proxy'].append('x'), ['proxy']),
                ('one of each', lambda r: [v.append('x') for v in r.primitive.values()], ['proxy', 'driver']),
                ('a sealed file that changed', lambda r: (r.d / 'driver-pty.bin').write_bytes(b''), ['copy']),
                ('a sealed file gone', lambda r: (r.d / 'proxy-c2h.bin').unlink(), ['copy']),
                ('a source outside the directory', lambda r: r.report['sources'].append(
                    {'name': '../builds.json', 'sha256': '0' * 64}), ['copy']),
                ('a sealed file the report does not name', lambda r: r.report['sources'].pop(), ['copy']),
                ('a sealed file neither named nor there',
                 lambda r: (r.d / r.report['sources'].pop()['name']).unlink(), ['driver'])):
            with self.subTest(case=what):
                run = Run(self)
                change(run)
                self.bound(run, reasons)

    def test_s2b_r6c_a_replay_past_the_deadline_is_invalid(self):
        run = Run(self)
        run.build(run.exe, more='exec sleep 30')
        run.builds(run.exe)
        (run.root / 'prepared.json').write_text('{}')
        record = tui_bind.bind_run(run.ev, run.d, NAME, Deadline.after(0.2))
        self.assertEqual((record['reasons'], record['replay_exit']), (['replay_time'], None))
        invalid(self, run.read(), 'replay_time')

    def test_s2b_r6c_one_record_per_run_and_execution(self):
        run = Run(self)
        run.bind()
        before = (run.at / 'record.json').read_bytes()
        with self.assertRaises(collect.CollectError):
            run.bind()
        with self.assertRaises(collect.CollectError):
            run.bind('../tui')
        self.assertEqual((run.at / 'record.json').read_bytes(), before)


def edits(value, path=()):
    """Every scalar of a JSON value edited once each way: (its path, the edited value): a number +1 and -1, a string one
    byte (its first, its last; an empty one given a byte), a boolean flipped, a null given a value."""
    if isinstance(value, dict):
        for key in value:
            yield from edits(value[key], path + (key,))
    elif isinstance(value, list):
        for i, item in enumerate(value):
            yield from edits(item, path + (i,))
    elif isinstance(value, bool):
        yield path, not value
    elif isinstance(value, (int, float)):
        yield path, value + 1
        yield path, value - 1
    elif value is None:
        yield path, 0
    else:
        def other(c):
            return 'x' if c != 'x' else 'y'
        for new in dict.fromkeys([other(value[0]) + value[1:], value[:-1] + other(value[-1])] if value else ['x']):
            yield path, new


def put(value, path, new):
    """`value` with the place at `path` holding `new`."""
    out = copy.deepcopy(value)
    at = out
    for key in path[:-1]:
        at = at[key]
    at[path[-1]] = new
    return out


class Replaced:
    """`file` holding `data`, then what it held."""

    def __init__(self, file, data):
        self.file, self.data = file, data

    def __enter__(self):
        self.kept = self.file.read_bytes()
        self.file.write_bytes(self.data)

    def __exit__(self, *_):
        self.file.write_bytes(self.kept)


class Rebound:
    """The run bound again with `report` the one its replay left."""

    def __init__(self, run, report):
        self.run, self.report, self.kept = run, report, run.report

    def __enter__(self):
        self.run.report = self.report
        self.run.again()
        self.run.bind()

    def __exit__(self, *_):
        self.run.report = self.kept


def swept(run, what):
    """Item (7): every field edited of `what`: the report between its replay and its binding (`report`), the bound report
    (`bound`), its record file (`record`). {edits, refused, equivalent by field, wrong}: an edit accepted with another
    converter output is wrong."""
    run.again()
    run.bind()
    base = run.read()
    assert base.invalid == (), base.invalid
    base = outputs(base)
    if what == 'report':
        sweep = ((p, Rebound(run, put(run.report, p, v))) for p, v in edits(run.report))
    else:
        file = run.at / {'bound': 'replay.json', 'record': 'record.json'}[what]
        value = json.loads(file.read_bytes())
        sweep = ((p, Replaced(file, json.dumps(put(value, p, v)).encode())) for p, v in edits(value))
    got = {'edits': 0, 'refused': 0, 'equivalent': collections.Counter(), 'wrong': []}
    for place, edit in sweep:
        got['edits'] += 1
        with edit:
            m = run.read()
            if m.invalid:
                got['refused'] += 1
            elif outputs(m) == base:
                got['equivalent']['.'.join(str(k) for k in place if not isinstance(k, int))] += 1
            else:
                got['wrong'].append('.'.join(map(str, place)))
    return got


# What each sweep may leave equivalent: the metamorphic facts, which no converter reads, before the binding (its digest
# binds them after it); the record's wall-clock note, which nobody reads.
EQUIVALENT = {'report': {'metamorphic.seed', 'metamorphic.connections.c', 'metamorphic.connections.requests',
                         'metamorphic.connections.client_read', 'metamorphic.connections.client_written',
                         'driver.metamorphic.seed', 'driver.metamorphic.captured', 'driver.metamorphic.consumed',
                         'driver.metamorphic.resizes', 'driver.metamorphic.frames'},
              'bound': set(), 'record': {'at'}}


def sweeps(test, run):
    """The three sweeps over `run`, each edit refused or output-equivalent by EQUIVALENT: their counts."""
    out = {}
    for what, free in EQUIVALENT.items():
        got = swept(run, what)
        test.assertEqual(got['wrong'][:20], [], f'{what}: {len(got["wrong"])} edit(s) accepted with another output')
        test.assertEqual(set(got['equivalent']) - free, set(), what)
        test.assertEqual(got['refused'] + sum(got['equivalent'].values()), got['edits'])
        out[what] = dict(got, equivalent=dict(got['equivalent']))
    return out


class T10S2BR6CSweep(unittest.TestCase):
    """Item (7), A1.9: every field of what is bound, edited: refused, or every converter output byte-identical."""

    def test_s2b_r6c_sweep_of_the_report_and_its_record(self):
        # The synthetic run; the real one is m4measure_tui.rs's.
        got = sweeps(self, Run(self))
        print(f'sweep: {json.dumps(got)}')
        self.assertGreater(got['report']['edits'], 1300)
        self.assertEqual(got['report']['equivalent'], {'metamorphic.seed': 2, 'driver.metamorphic.seed': 2})
        self.assertEqual(got['bound']['refused'], got['bound']['edits'])
        self.assertEqual(got['record']['equivalent'], {'at': 2})

    def test_s2b_r6c_a_record_with_another_shape_is_refused(self):
        run = Run(self)
        run.bind()
        path = run.at / 'record.json'
        record = json.loads(path.read_text())
        for what, change in (
                ('a field more', lambda r: r['record'].update(more=1)), ('a field less', lambda r: r['record'].pop('mode')),
                ('a file more', lambda r: r['files'].append(dict(r['files'][0]))), ('a file less', lambda r: r['files'].pop()),
                ('the files\' order', lambda r: r['files'].reverse()), ('a file field more', lambda r: r['files'][0].update(n=1)),
                ('a top field more', lambda r: r.update(more=1)), ('a top field less', lambda r: r.pop('at')),
                ('no reasons', lambda r: r['record'].update(valid=None, reasons=None)), ('no record', lambda r: r.pop('record')),
                ('a capture twice', lambda r: r['record'].update(captures=2 * (r['record'].get('captures') or [{}])))):
            with self.subTest(change=what):
                edited = copy.deepcopy(record)
                change(edited)
                path.write_text(json.dumps(edited))
                invalid(self, run.read())
        path.write_text(json.dumps(record))
        self.assertEqual(run.read().invalid, ())


if __name__ == '__main__':
    unittest.main()

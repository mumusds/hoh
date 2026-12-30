"""S1: tui-pty regenerates the corpus and remeasures four paths side by side.

Self-tests of the runner and of the check script. Not acceptance. Python and shell stand-ins only: no test here needs
or looks for a built Rust binary. The comparison rules of the measurer's real `compare` have the Rust tests of its
example.
"""
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest

from helpers import ROOT, install_m4_stand_in

FIXTURES = ROOT / 'tests' / 'fixtures' / 'terminal-width'
PLATFORM = FIXTURES / 'ubuntu-26.04-x86_64'
RUNNER = ROOT / 'tools' / 'terminal-width' / 'side_by_side.py'
PATHS = ('direct', 'ssh', 'tmux', 'ssh-tmux')
CLEAN_UP = 0.8  # seconds a stand-in's TERM clean-up takes: a runner that does not wait has ended long before


def digests(root: Path) -> dict:
    found = {}
    for path in sorted(p for p in root.rglob('*') if p.is_file()):
        found[str(path.relative_to(root))] = hashlib.sha256(path.read_bytes()).hexdigest()
    return found


def read(path: Path):
    return json.loads(path.read_text(encoding='utf-8'))


def kernel_start(pid: int) -> str:
    stat = Path(f'/proc/{pid}/stat').read_bytes().rsplit(b') ', 1)[1].split()
    return stat[19].decode('ascii')


def alive(owner) -> bool:
    try:
        return kernel_start(owner['pid']) == owner['start']
    except (OSError, IndexError):
        return False


def wait_for(ready, seconds=30.0) -> bool:
    deadline = time.monotonic() + seconds
    while not ready():
        if time.monotonic() > deadline:
            return False
        time.sleep(0.02)
    return True


def reap_registered(out: Path):
    """Stop only PID/start-time pairs this test's fakes wrote. Never a name pattern, never pid <= 1."""
    owners = []
    for path in out.rglob('*.owner.json'):
        try:
            owner = read(path)
            pid, start = owner['pid'], owner['start']
        except (OSError, ValueError, KeyError, TypeError):
            continue
        if not isinstance(pid, int) or pid <= 1 or not isinstance(start, str) or not alive(owner):
            continue
        try:
            os.kill(pid, signal.SIGTERM)
        except ProcessLookupError:
            continue
        owners.append(owner)
    wait_for(lambda: not any(alive(owner) for owner in owners), 10)


class FixtureLock(unittest.TestCase):
    def test_t07s4b2c_regenerate_py_identity_stays_sequential(self):
        """regenerate.py is regenerator_sha256. An edit would be identity drift, so it stays one path after another."""
        text = (ROOT / 'tools' / 'terminal-width' / 'regenerate.py').read_text(encoding='utf-8')
        self.assertIn('for path in PATHS:', text)
        self.assertNotIn('side-by-side', text)
        manifest = read(FIXTURES / 'manifest.json')
        registered = manifest['measurements']['ubuntu-26.04-x86_64']['identity']['regenerator_sha256']
        actual = hashlib.sha256((ROOT / 'tools' / 'terminal-width' / 'regenerate.py').read_bytes()).hexdigest()
        self.assertEqual(actual, registered)


class RunnerCase(unittest.TestCase):
    """The real runner over FAKE_MEASURER. `plan` tells the fake what to do."""

    def setUp(self):
        self.out = Path(tempfile.mkdtemp(prefix='t07s1-'))
        self.addCleanup(self._cleanup)
        self.run_dir = self.out / 'run'
        self.before = digests(FIXTURES)
        self.binary = self.out / 'fake-measurer.py'
        self.binary.write_text(FAKE_MEASURER, encoding='utf-8')
        self.binary.chmod(0o755)
        self.harness = self.out / 'harness.py'
        self.harness.write_text(HARNESS, encoding='utf-8')

    def _cleanup(self):
        reap_registered(self.out)
        shutil.rmtree(self.out)

    def start(self, plan, seam=None):
        """The runner itself, or (`seam`) the runner inside HARNESS, which only times one step of it."""
        options = ['--side-by-side', '--slot-held', '--binary', str(self.binary), '--out', str(self.run_dir)]
        command = [str(RUNNER), *options] if seam is None else [str(self.harness), str(RUNNER), seam, *options]
        plan = {'platform': str(PLATFORM), 'items': read(FIXTURES / 'manifest.json')['corpus']['items'],
                'clean_up': CLEAN_UP, **plan}
        proc = subprocess.Popen(
            [sys.executable, '-W', 'always::ResourceWarning', *command], cwd=ROOT, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, text=True,
            env={**os.environ, 'PYTHONDONTWRITEBYTECODE': '1', 'FAKE_HOME': str(self.out),
                 'FAKE_PLAN': json.dumps(plan)})
        self.addCleanup(self._end, proc)
        return proc

    @staticmethod
    def _end(proc):
        if proc.poll() is None:
            proc.kill()
        proc.communicate()

    def finish(self, proc, timeout=60):
        stdout, stderr = proc.communicate(timeout=timeout)
        # Every fake that began its clean-up has finished it by now: the runner ended after its children.
        for path in PATHS:
            if (self.run_dir / path / 'cleaning').is_file():
                self.assertTrue((self.run_dir / path / 'cleaned').is_file(),
                                f'the runner ended while the {path} measurer was still cleaning up')
        self.assertEqual(digests(FIXTURES), self.before)
        return proc.returncode, stdout, stderr

    def registered(self, names, what):
        files = [self.run_dir / name / what for name in names]
        self.assertTrue(wait_for(lambda: all(path.is_file() for path in files)), f'no {what} of each of {names}')

    def assert_refused(self, result, reason):
        """Exit 1 for exactly this reason: an unrelated error cannot stand in for the refusal."""
        code, stdout, stderr = result
        self.assertEqual((code, stderr.splitlines()), (1, [f'terminal-width regeneration: {reason}']))
        self.assertNotIn('MATCH', stdout)

    def assert_reaped(self, path, exit_code=1, signals=()):
        """The runner waited for this measurer: its code is recorded, and neither it nor its sshd is left."""
        report = read(self.run_dir / f'{path}.execution.json')
        self.assertIsInstance(report['exit_code'], int, f'{path}: not reaped')
        self.assertEqual((report['exit_code'], report['signals']), (exit_code, list(signals)), path)
        if exit_code == 1:  # the code of a finished clean-up, but also of a fake that crashed
            self.assertTrue((self.run_dir / path / 'cleaned').is_file(), f'{path}: not stopped by the runner')
        self.assertTrue((self.run_dir / f'{path}.log').is_file(), path)
        for name in ('fake', 'sshd'):
            self.assertFalse(alive(read(self.run_dir / path / f'{name}.owner.json')), f'{path}: orphan {name}')


class Regeneration(RunnerCase):
    def with_tables(self, changed=None):
        tables = self.out / 'tables'
        tables.mkdir()
        for name in ('identity', *PATHS):
            shutil.copyfile(PLATFORM / f'{name}.json', tables / f'{name}.json')
        if changed is not None:
            data = (tables / f'{changed}.json').read_bytes()
            self.assertIn(b'"cells":[[1,', data)
            (tables / f'{changed}.json').write_bytes(data.replace(b'"cells":[[1,', b'"cells":[[2,', 1))
        return {'platform': str(tables)}

    def test_t07s4b2c_unchanged_tables_match(self):
        """The positive control of every refusal below."""
        code, stdout, stderr = self.finish(self.start(self.with_tables()))
        self.assertEqual((code, stderr), (0, ''))
        self.assertIn(f'MATCH (self-test, not acceptance): {self.run_dir}', stdout.splitlines())
        self.assertEqual((self.run_dir / 'compare.log').read_text(encoding='utf-8'), 'fake compare: four tables equal\n')
        for path in PATHS:
            self.assertTrue((self.run_dir / 'raw' / f'{path}.jsonl.gz').is_file(), path)
            self.assertEqual(read(self.run_dir / f'{path}.execution.json')['exit_code'], 0)

    def test_t07s4b2c_changed_table_byte_fails_and_fixtures_unchanged(self):
        # The last path of four: the comparison has read the other three as well.
        result = self.finish(self.start(self.with_tables(changed='ssh-tmux')))
        log = self.run_dir / 'compare.log'
        self.assert_refused(result, f'compare: exit 1, signals []; see {log}')
        self.assertEqual(log.read_text(encoding='utf-8'), 'fake compare: ssh-tmux table differs\n')
        for path in PATHS:
            self.assertTrue((self.run_dir / 'raw' / f'{path}.jsonl.gz').is_file(), path)

    def test_t07s4b2c_changed_identity_field_fails_and_fixtures_unchanged(self):
        plan = self.with_tables()
        identity = read(self.out / 'tables' / 'identity.json')
        identity['configuration']['rows'] += 1
        (self.out / 'tables' / 'identity.json').write_text(json.dumps(identity), encoding='utf-8')
        self.assert_refused(self.finish(self.start(plan)),
                            'version/configuration/corpus/measurer identity drift; no source file was rewritten')
        self.assertEqual([p for p in PATHS if (self.run_dir / f'{p}.log').exists()], [],
                         'a drifted identity still started a measurement')

    def test_t07s4b2c_missing_path_fails_and_fixtures_unchanged(self):
        self.assert_refused(self.finish(self.start({'omit': 'tmux'})), 'missing path: tmux')

    def test_t07s4b2c_run_json_of_another_path_is_refused(self):
        self.assert_refused(self.finish(self.start({'other_path': 'ssh'})), "ssh: run.json is of path 'direct'")

    def test_t07s4b2c_empty_raw_report_is_refused(self):
        # Its digest in run.json is right: only the emptiness is wrong.
        self.assert_refused(self.finish(self.start({'empty_raw': 'ssh'})), 'ssh: the raw report is empty')

    def test_t07s4b2c_raw_report_with_another_digest_is_refused(self):
        self.assert_refused(self.finish(self.start({'other_raw': 'ssh'})),
                            "ssh: the raw report differs from run.json's raw_sha256")


class Lifetime(RunnerCase):
    """The runner waits for and reaps every measurer it started, whatever ends the run."""

    def test_t07s4b2c_failing_child_among_four_stops_and_reaps(self):
        started = time.monotonic()
        result = self.finish(self.start({'hold': 60, 'fail': 'ssh'}))
        self.assertLess(time.monotonic() - started, 40, 'a failing child left the other three running')
        self.assert_refused(result, f'ssh: exit 3, signals []; see {self.run_dir / "ssh.log"}')
        for path in PATHS:
            self.assert_reaped(path, exit_code=3 if path == 'ssh' else 1)

    def test_t07s4b2c_interrupt_stops_and_reaps_all_four(self):
        proc = self.start({'hold': 60})
        self.registered(PATHS, 'ready')
        os.kill(proc.pid, signal.SIGTERM)
        self.assert_refused(self.finish(proc), 'interrupted by [15]; the other paths were stopped and reaped')
        for path in PATHS:
            self.assert_reaped(path, signals=[15])

    def test_t07s4b2c_second_signal_during_the_clean_up_of_a_failed_start(self):
        """T07S1-R-101: the third path does not start; the two that run are stopped under the runner's own handlers."""
        proc = self.start({'hold': 60}, seam='start-fails')
        self.registered(('direct', 'ssh'), 'cleaning')
        os.kill(proc.pid, signal.SIGTERM)
        self.assertFalse((self.run_dir / 'ssh' / 'cleaned').exists(), 'the signal came after the clean-up')
        self.assert_refused(self.finish(proc), 'planted: tmux did not start')
        for path in ('direct', 'ssh'):
            self.assert_reaped(path, signals=[15])

    def owner_record_fails(self, measurer_record):
        """T07S1-R-102: tmux.owner.json is a directory, so the failure comes after tmux's measurer was started."""
        proc = self.start({'hold': 60, 'record': measurer_record, 'occupy': 'tmux.owner.json'}, seam='owner-late')
        self.assert_refused(self.finish(proc),
                            f'[Errno 21] Is a directory: {str(self.run_dir / "tmux.owner.json")!r}')
        self.assertEqual((self.run_dir / 'tmux' / 'measurer.owner.json').is_file(), measurer_record)
        self.assert_reaped('tmux')
        for path in ('direct', 'ssh'):
            self.assertIsInstance(read(self.run_dir / f'{path}.execution.json')['exit_code'], int, path)
        self.assertFalse((self.run_dir / 'ssh-tmux.log').exists())

    def test_t07s4b2c_failed_owner_record_stops_the_child_by_the_measurers_record(self):
        self.owner_record_fails(measurer_record=True)

    def test_t07s4b2c_failed_owner_record_stops_the_child_by_its_group(self):
        self.owner_record_fails(measurer_record=False)

    def test_t07s4b2c_half_written_measurer_record_still_stops_the_measurer(self):
        """The measurer writes its record in place, so a stop can meet an empty one: its group is signalled then."""
        proc = self.start({'hold': 60, 'half_record': 'ssh'})
        self.registered(PATHS, 'ready')
        os.kill(proc.pid, signal.SIGTERM)
        self.assert_refused(self.finish(proc), 'interrupted by [15]; the other paths were stopped and reaped')
        for path in PATHS:
            self.assert_reaped(path, signals=[15])

    def test_t07s4b2c_signal_between_two_registrations_starts_no_further_path(self):
        """T07S1-R-106: the signal arrives when the first path is registered and the second is not started yet."""
        proc = self.start({'hold': 60}, seam='signal-after-first')
        self.assert_refused(self.finish(proc), 'interrupted by [15]; the other paths were stopped and reaped')
        self.assertEqual([p for p in PATHS if (self.run_dir / f'{p}.log').exists()], ['direct'])
        report = read(self.run_dir / 'direct.execution.json')
        self.assertIsInstance(report['exit_code'], int)
        self.assertEqual(report['signals'], [15])
        self.assertFalse(alive(read(self.run_dir / 'direct.owner.json')), 'orphan direct measurer')


FAKE_MEASURER = r'''#!/usr/bin/env python3
import gzip, hashlib, json, os, shutil, signal, sys, time
from pathlib import Path
argv = sys.argv[1:]
home = Path(os.environ['FAKE_HOME'])
plan = json.loads(os.environ['FAKE_PLAN'])
platform = Path(plan['platform'])
PATHS = ('direct', 'ssh', 'tmux', 'ssh-tmux')

def put(path, text):
    """Complete or absent."""
    path.with_name(path.name + '.new').write_text(text)
    os.replace(path.with_name(path.name + '.new'), path)

def owner(pid):
    stat = Path(f'/proc/{pid}/stat').read_bytes().rsplit(b') ', 1)[1].split()
    return json.dumps({'pid': pid, 'start': stat[19].decode('ascii')})

if argv == ['identity']:
    if 'occupy' in plan:
        (home / 'run' / plan['occupy']).mkdir()
    sys.stdout.write((platform / 'identity.json').read_text())
    raise SystemExit(0)
if argv[:1] == ['compare'] and len(argv) == 3:
    expected, actual = Path(argv[1]), Path(argv[2])
    for path in PATHS:
        if (expected / f'{path}.json').read_bytes() != (actual / f'{path}.json').read_bytes():
            print(f'fake compare: {path} table differs')
            raise SystemExit(1)
    print('fake compare: four tables equal')
    raise SystemExit(0)
if argv[:1] != ['measure']:
    raise SystemExit('fake measurer: usage')
path = argv[argv.index('--path') + 1]
out = Path(argv[argv.index('--out') + 1])

if 'hold' in plan:
    sshd = 0

    def stop(_signum, _frame):
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        put(out / 'cleaning', '')
        if sshd:
            os.kill(sshd, signal.SIGTERM)
            os.waitpid(sshd, 0)
        time.sleep(plan['clean_up'])
        put(out / 'cleaned', '')
        raise SystemExit(1)

    out.mkdir()
    signal.signal(signal.SIGTERM, stop)
    put(out / 'fake.owner.json', owner(os.getpid()))
    # Blocked over the fork: a TERM that meets the child before its own disposition stays with the kernel until then.
    # Python forgets a signal that its handler noted between the fork and the child's first line, and sshd would live on.
    signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGTERM})
    sshd = os.fork()
    if sshd == 0:
        signal.signal(signal.SIGTERM, signal.SIG_DFL)
    signal.pthread_sigmask(signal.SIG_UNBLOCK, {signal.SIGTERM})
    if sshd == 0:
        os.setsid()
        time.sleep(120)
        os._exit(0)
    put(out / 'sshd.owner.json', owner(sshd))
    if plan.get('half_record') == path:
        put(out / 'measurer.owner.json', '')
    elif plan.get('record', True):
        put(out / 'measurer.owner.json', owner(os.getpid()))
    put(out / 'ready', '')
    if plan.get('fail') == path:
        deadline = time.monotonic() + 30
        while not all((out.parent / name / 'ready').is_file() for name in PATHS) and time.monotonic() < deadline:
            time.sleep(0.02)
        os.kill(sshd, signal.SIGTERM)
        os.waitpid(sshd, 0)
        raise SystemExit(3)
    time.sleep(plan['hold'])
    raise SystemExit('fake measurer: never stopped')

(out / 'raw').mkdir(parents=True)
shutil.copyfile(platform / 'identity.json', out / 'identity.json')
raw = b'' if plan.get('empty_raw') == path else gzip.compress(b'{}\n')
digest = hashlib.sha256(b'another report' if plan.get('other_raw') == path else raw).hexdigest()
(out / 'run.json').write_text(json.dumps({
    'path': 'direct' if plan.get('other_path') == path else path, 'items': plan['items'], 'raw_sha256': digest}))
if plan.get('omit') != path:
    shutil.copyfile(platform / f'{path}.json', out / f'{path}.json')
    (out / 'raw' / f'{path}.jsonl.gz').write_bytes(raw)
'''

HARNESS = r'''
"""Runs the runner's main() with one step timed: every refusal, stop and record is the runner's own."""
import importlib.util, os, signal, subprocess, sys, time
from pathlib import Path
sys.dont_write_bytecode = True
runner, seam, options = sys.argv[1], sys.argv[2], sys.argv[3:]
run = Path(options[options.index('--out') + 1])
spec = importlib.util.spec_from_file_location('side_by_side', runner)
side = importlib.util.module_from_spec(spec)
spec.loader.exec_module(side)
real_write, real_popen = side.regenerate.write, subprocess.Popen

def wait_ready(*names):
    deadline = time.monotonic() + 30
    while not all((run / name / 'ready').is_file() for name in names):
        if time.monotonic() > deadline:
            raise SystemExit(f'harness: {names} never became ready')
        time.sleep(0.02)

def write(path, value):
    if seam == 'owner-late' and path.name == 'tmux.owner.json':
        wait_ready('tmux')
    real_write(path, value)
    if seam == 'signal-after-first' and path.name == 'direct.owner.json':
        os.kill(os.getpid(), signal.SIGTERM)

def popen(argv, *args, **kwargs):
    if seam == 'start-fails' and 'measure' in argv and 'tmux' in argv:
        wait_ready('direct', 'ssh')
        raise OSError('planted: tmux did not start')
    return real_popen(argv, *args, **kwargs)

side.regenerate.write, subprocess.Popen = write, popen
try:
    sys.exit(side.main(options))
except (OSError, ValueError, RuntimeError) as error:
    print(f'terminal-width regeneration: {error}', file=sys.stderr)
    sys.exit(1)
'''


# The width parts the matrix gate asks of the platform manifest (last column: 2b-1; corpus: 2b-2 S2; tmux's own
# reports, on the tmux paths: S4; clauses: S3).
WIDTH_PARTS = ('last_column', 'corpus', 'pane_reports', 'clauses', 'table_cases')
BUILD = ['-p', 'hoh-terminal-width', '--locked', '--release', '--example', 'terminal-width',
         '--message-format=json-render-diagnostics']


class CheckPhase(unittest.TestCase):
    """scripts/product/tui-pty.sh itself, over stand-ins that each append one line to the same order file."""

    def setUp(self):
        self.work = Path(tempfile.mkdtemp(prefix='t07s1-'))
        self.addCleanup(shutil.rmtree, self.work)
        self.repo = self.work / 'repo'
        product = self.repo / 'scripts' / 'product'
        product.mkdir(parents=True)
        for name in ('tui-pty.sh', 'test_results.py'):
            shutil.copy(ROOT / 'scripts' / 'product' / name, product / name)
        # The real gate behind a stand-in that records when it ran.
        shutil.copy(ROOT / 'scripts' / 'product' / 'tui_matrix_gate.py', product / 'real_gate.py')
        (product / 'tui_matrix_gate.py').write_text(STAND_IN + FAKE_GATE, encoding='utf-8')
        (product / 'evidence_gate.py').write_text(STAND_IN + FAKE_EVIDENCE, encoding='utf-8')
        install_m4_stand_in(product)
        (self.repo / 'Cargo.toml').write_text('[workspace]\nmembers = []\n', encoding='utf-8')
        manifests = self.repo / 'tests' / 'fixtures' / 'tui-matrix'
        manifests.mkdir(parents=True)
        row = {'sent': '0d', 'received': '0d'}
        committed = read(ROOT / 'tests/fixtures/tui-matrix/ubuntu-26.04-x86_64.json')['paths']
        (manifests / f'{_platform()}.json').write_text(json.dumps({'platform': _platform(), 'paths': {
            name: {'delivery': [row], **{part: committed[name][part] for part in WIDTH_PARTS if part in committed[name]}}
            for name in PATHS}}), encoding='utf-8')
        tool = self.repo / 'tools' / 'terminal-width'
        tool.mkdir(parents=True)
        for helper in (ROOT / 'tools' / 'terminal-width').glob('built_*.py'):
            shutil.copy(helper, tool / helper.name)
        (tool / 'side_by_side.py').write_text(STAND_IN + FAKE_DRIVER, encoding='utf-8')
        bindir = self.work / 'bin'
        bindir.mkdir()
        (bindir / 'cargo').write_text(STAND_IN + FAKE_CARGO, encoding='utf-8')
        (bindir / 'cargo').chmod(0o755)
        self.evidence = self.work / 'evidence'
        self.order_file = self.work / 'order.jsonl'

    def start(self, plan=None, evidence=True, target=None):
        self.order_file.write_text('', encoding='utf-8')
        env = {key: value for key, value in os.environ.items() if key not in (
            'HOH_EVIDENCE_DIR', 'HOH_CHECK_ID', 'HOH_M4_LOCKS', 'CARGO_TARGET_DIR', 'M4_HELD', 'M4_CALLS')}
        env.update(PATH=f'{self.work / "bin"}:{os.environ["PATH"]}', PYTHONDONTWRITEBYTECODE='1',
                   FAKE_ORDER=str(self.order_file), FAKE_PLAN=json.dumps(plan or {}))
        if evidence:
            shutil.rmtree(self.evidence, ignore_errors=True)
            self.evidence.mkdir()
            env['HOH_EVIDENCE_DIR'] = str(self.evidence)
        if target is not None:
            env['CARGO_TARGET_DIR'] = str(target)
        # A shell cannot trap a signal that was ignored when it started, as under nohup or in a background job.
        proc = subprocess.Popen(
            [sys.executable, '-c', 'import os, signal, sys\n'
             'for s in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM): signal.signal(s, signal.SIG_DFL)\n'
             'os.execvp(sys.argv[1], sys.argv[1:])',
             'bash', str(self.repo / 'scripts' / 'product' / 'tui-pty.sh')],
            cwd=self.repo, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env, start_new_session=True)
        self.addCleanup(self._end, proc)
        return proc

    @staticmethod
    def _end(proc):
        if proc.poll() is None:
            os.killpg(proc.pid, signal.SIGKILL)  # our own unreaped group leader: the number cannot be reused
        proc.communicate()

    def finish(self, proc, timeout=60):
        code = proc.wait(timeout=timeout)
        order = self.order()  # as it is when the script ends: a stand-in still running has not written its last line
        stdout, stderr = proc.communicate(timeout=timeout)
        return code, order, stdout, stderr

    def run_script(self, *args, **kwargs):
        return self.finish(self.start(*args, **kwargs))

    def order(self):
        return [json.loads(line) for line in self.order_file.read_text(encoding='utf-8').splitlines()]

    def test_t07au_both_gates_judge_the_tests_even_when_one_refuses(self):
        for missing, refused in ((True, 0), (False, 17), (True, 17)):
            with self.subTest(missing=missing, refused=refused):
                code, order, _, stderr = self.run_script({'drop_variant': missing, 'evidence_exit': refused})
                self.assertEqual(order[4:], [['gate'], ['evidence']])
                self.assertEqual(code, 1 if missing else refused)
                self.assertIn(f'tui-pty: matrix gate exit {int(missing)}, evidence gate exit {refused}', stderr)

    def test_t07s4b2c_phase_runs_last_with_the_binary_of_this_build(self):
        for name, target in (('unset', None), ('set', self.work / 'elsewhere')):
            with self.subTest(CARGO_TARGET_DIR=name):
                binary = (target or self.repo / 'target') / 'release' / 'examples' / 'terminal-width'
                stale = self.repo / 'target' / 'release' / 'examples' / 'terminal-width'
                stale.parent.mkdir(parents=True, exist_ok=True)
                stale.write_text('stale', encoding='utf-8')
                code, order, _stdout, stderr = self.run_script(target=target)
                self.assertEqual(code, 0, stderr[-800:])
                self.assertEqual(order, [
                    ['draw-path guard'], ['embedded tables'], ['cargo test'], ['cargo test matrix'], ['gate'], ['evidence'], ['cargo build', *BUILD],
                    ['driver', '--side-by-side', '--slot-held', '--binary', str(binary),
                     '--out', str(self.evidence / 'terminal-width')]])
                self.assertEqual(binary.read_text(encoding='utf-8'), 'fresh')
                rows = (self.evidence / 'test-results.jsonl').read_text(encoding='utf-8').splitlines()
                results = [json.loads(row)['test_id'] for row in rows]
                self.assertEqual(results, ['TEST-001-01', 'TEST-002-01', *['TEST-015-01'] * 42, *['TEST-015-02'] * 4])
                self.assertTrue((self.evidence / 'tui-matrix-variants.jsonl').is_file())
                self.assertTrue((self.evidence / 'terminal-width' / 'measured').is_file())

    def test_t07s4b2c_failed_driver_fails_the_check(self):
        for driver in (1, 78):
            with self.subTest(driver_exit=driver):
                code, order, _stdout, stderr = self.run_script({'driver_exit': driver})
                self.assertEqual((code, order[-1][0]), (1, 'driver'), stderr[-800:])
                self.assertIn(f'tui-pty: the terminal-width phase failed (exit {driver})', stderr.splitlines())

    def test_t07s4b2c_failed_build_never_starts_the_driver(self):
        # This cargo names an executable and then fails: the name alone is no build.
        code, order, _stdout, stderr = self.run_script({'build_exit': 101})
        self.assertEqual((code, order[-1]), (101, ['cargo build', *BUILD]), stderr[-800:])

    def test_t07s4b2c_build_must_name_exactly_one_existing_binary(self):
        for artifacts in ('none', 'two', 'relative', 'absent'):
            with self.subTest(artifacts=artifacts):
                code, order, _stdout, stderr = self.run_script({'artifacts': artifacts})
                self.assertEqual((code, order[-1][0]), (1, 'cargo build'), stderr[-800:])
                self.assertIn('terminal-width: the build must name exactly one existing absolute executable for '
                              'example terminal-width', stderr.splitlines())

    def test_t07s4b2c_phase_waits_for_every_earlier_gate(self):
        cases = (({'tests_exit': 101}, 101, 'cargo test', None),
                 ({'matrix_exit': 101}, 101, 'cargo test matrix', None),
                 ({'drop_variant': True}, 1, 'evidence',
                  'tui_matrix: ssh-tmux (tmux mouse on): no finished-variant record'),
                 ({'all_ignored': True}, 3, 'evidence',
                  'NO_TESTS: the tui-pty check passed 0 executed tests; an empty or all-ignored suite is not evidence.'))
        for plan, expected, last, line in cases:
            with self.subTest(plan=plan):
                code, order, _stdout, stderr = self.run_script(plan)
                self.assertEqual((code, order[-1][0]), (expected, last), stderr[-800:])
                if line is not None:
                    self.assertIn(line, stderr.splitlines())

    def output_of(self, order):
        self.assertEqual(order[6][0], 'driver')
        out = Path(order[6][order[6].index('--out') + 1])
        kept = out.parent
        self.assertEqual((out.name, kept.parent), ('terminal-width', self.repo / '.hoh-dev' / 'self-tests'))
        return out, kept

    def test_t07s4b2c_output_without_an_evidence_directory(self):
        """In the checkout's ignored self-test directory; removed only after the phase passed."""
        code, order, _stdout, stderr = self.run_script(evidence=False)
        self.assertEqual(code, 0, stderr[-800:])
        _out, kept = self.output_of(order)
        self.assertFalse(kept.exists(), 'a passed phase left its output')
        self.assertNotIn('output kept', stderr)
        code, order, _stdout, stderr = self.run_script({'driver_exit': 1}, evidence=False)
        self.assertEqual(code, 1, stderr[-800:])
        out, kept = self.output_of(order)
        self.assertTrue((out / 'measured').is_file(), 'a failed phase lost its output')
        self.assertIn(f'tui-pty: terminal-width output kept: {kept}', stderr.splitlines())

    def test_t07s4b2c_signalled_phase_ends_after_the_driver(self):
        """T07S1-R-105, -107: the group gets the signal, as from run_check and timeout; the driver cleans up for 1 s."""
        for signum in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
            with self.subTest(signal=signum.name):
                proc = self.start({'driver_holds': 60}, evidence=False)
                self.assertTrue(wait_for(lambda: self.order()[-1:] == [['driver ready']]), 'the driver never started')
                os.killpg(proc.pid, signum)
                code, order, _stdout, stderr = self.finish(proc)
                self.assertEqual((code, order[-1]), (128 + signum, ['driver done']), stderr[-800:])
                out, kept = self.output_of(order)
                self.assertTrue((out / 'measured').is_file(), 'the interrupted phase lost its output')
                self.assertIn(f'tui-pty: terminal-width output kept: {kept}', stderr.splitlines())

    def test_t07s4b2c_signal_in_an_earlier_phase_ends_the_script_as_before(self):
        proc = self.start({'tests_hold': 60})
        self.assertTrue(wait_for(lambda: self.order() == [['draw-path guard'], ['embedded tables'], ['cargo test']]), 'cargo test never started')
        os.killpg(proc.pid, signal.SIGTERM)
        code, order, _stdout, _stderr = self.finish(proc)
        self.assertEqual((code, order), (-signal.SIGTERM, [['draw-path guard'], ['embedded tables'], ['cargo test']]))


def _platform() -> str:
    vals = {}
    for line in Path('/etc/os-release').read_text(encoding='utf-8').splitlines():
        if line.startswith('ID='):
            vals['ID'] = line.split('=', 1)[1].strip().strip('"')
        elif line.startswith('VERSION_ID='):
            vals['VERSION_ID'] = line.split('=', 1)[1].strip().strip('"')
    arch = subprocess.check_output(['uname', '-m'], text=True).strip()
    return f"{vals['ID']}-{vals['VERSION_ID']}-{arch}"


STAND_IN = r'''#!/usr/bin/env python3
import json, os, runpy, signal, sys, time
from pathlib import Path
args = sys.argv[1:]
plan = json.loads(os.environ['FAKE_PLAN'])

def note(*line):
    with open(os.environ['FAKE_ORDER'], 'a') as order:
        order.write(json.dumps(line) + '\n')
'''

FAKE_GATE = r'''
note('gate')
# An all-ignored suite never passes the real gate, so the NO_TESTS case answers for it.
if not plan.get('all_ignored'):
    runpy.run_path(str(Path(__file__).with_name('real_gate.py')), run_name='__main__')
'''

FAKE_EVIDENCE = r'''
note('evidence')
assert args[:4] == ['--check', 'tui-pty', '--evidence', os.environ['HOH_EVIDENCE_DIR']]
assert len(args) == 8 and args[4::2] == ['--log', '--log']
assert 'test_001_01' in Path(args[5]).read_text() and 'test_015_01' in Path(args[7]).read_text()
sys.exit(plan.get('evidence_exit', 0))
'''

FAKE_DRIVER = r'''
note('driver', *args)
out = Path(args[args.index('--out') + 1])
out.mkdir()
(out / 'measured').write_text('')
if 'driver_holds' in plan:
    def stop(_signum, _frame):
        for signum in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
            signal.signal(signum, signal.SIG_IGN)
        time.sleep(1)
        note('driver done')
        raise SystemExit(1)
    for signum in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(signum, stop)
    note('driver ready')
    time.sleep(plan['driver_holds'])
raise SystemExit(plan.get('driver_exit', 0))
'''

FAKE_CARGO = r'''
def report(tests, ignored=plan.get('all_ignored')):
    result = 'ignored' if ignored else 'ok'
    passed = 0 if ignored else len(tests)
    print(f'\nrunning {len(tests)} tests')
    for name in tests:
        print(f'test {name} ... {result}')
    print(f'\ntest result: ok. {passed} passed; 0 failed; {len(tests) - passed} ignored; 0 measured; '
          '0 filtered out; finished in 0.01s\n', flush=True)

def artifact(kind, name, executable):
    print(json.dumps({'reason': 'compiler-artifact', 'target': {'kind': [kind], 'name': name},
                      'executable': executable}))

if args[0] == 'build':
    note('cargo build', *args[1:])
    built = Path.cwd() / os.environ.get('CARGO_TARGET_DIR', 'target') / 'release' / 'examples' / 'terminal-width'
    built.parent.mkdir(parents=True, exist_ok=True)
    built.write_text('fresh')
    other = built.with_name('other')
    other.write_text('other')
    # What the same build also names: the library, another example, another kind of the same name.
    artifact('lib', 'hoh_terminal_width', None)
    artifact('example', 'other', str(other))
    artifact('bin', 'terminal-width', str(other))
    for executable in {'one': [built], 'none': [], 'two': [built, other], 'relative': [built.relative_to(Path.cwd())]
                       if built.is_relative_to(Path.cwd()) else [], 'absent': [built.with_name('absent')],
                       }[plan.get('artifacts', 'one')]:
        artifact('example', 'terminal-width', str(executable))
    print(json.dumps({'reason': 'build-finished', 'success': True}))
    raise SystemExit(plan.get('build_exit', 0))
if 'ui_glyph_inventory' in args:
    note('draw-path guard')
    report(['t07s4b2b_every_draw_path_goes_through_the_canvas', 'width_module_mir_has_no_env_or_path_hint_access',
            't07s4b2b_client_environment_reads_are_accounted_for',
            'tests::t07s4b2b_the_matrix_clusters_are_the_classifiers_choice'], ignored=False)
    raise SystemExit(0)
if 'hoh-width' in args:
    note('embedded tables')
    report(['client_tests::embedded::tests::embedded_intersection_loads_all_committed_platforms_and_paths',
            'client_tests::embedded::tests::embedded_platforms_match_all_committed_platform_directories_and_manifest'],
           ignored=False)
    raise SystemExit(0)
if 'tui_matrix' in args:
    note('cargo test matrix')
    paths = json.loads(next(Path('tests/fixtures/tui-matrix').glob('*.json')).read_text())['paths']
    parts = ('1_tables', '1_corpus', *(f'1_{clause}' for clause in paths['direct']['clauses']), '1', '2')
    report(['test_015_01_reports_tmux', 'test_015_01_reports_ssh_tmux',
            *(f'test_015_0{part}_{name}' for part in parts for name in ('direct', 'ssh', 'tmux', 'ssh_tmux'))])
    kb = ['multiline', 'shift-enter', 'escape-timing', 'layers', 'history', 'noops', 'rearm', 'palette-cancel',
          'detach-cancel', 'ctrl-c', 'armed-list', 'rejected-paste', 'rejected-history', 'bounded-paste']
    sgr = ['sgr-coordinate-300', 'sgr-truncated-x10', 'sgr-bounded', 'sgr-split-after-csi', 'sgr-winch-stream']
    variants = [('direct', False), ('ssh', False), ('tmux', False), ('tmux', True), ('ssh-tmux', False),
                ('ssh-tmux', True)]
    with open(os.environ['HOH_TUI_MATRIX_RECORD'], 'a') as record:
        for path, mouse in variants[:-1] if plan.get('drop_variant') else variants:
            cases = kb + (sgr if path == 'direct' else []) + (['mouse-capture-exit-pairing'] if mouse else [])
            record.write(json.dumps({'path': path, 'tmux_mouse': mouse, 'cases': cases, 'not_applicable': []}) + '\n')
        for path, entry in paths.items():
            for columns in entry['last_column']['columns']:
                record.write(json.dumps({'path': path, 'width_columns': columns,
                                         'cases': entry['last_column']['cases']}) + '\n')
            for columns in entry.get('pane_reports', {}).get('columns', []):
                record.write(json.dumps({'path': path, 'pane_reports': {
                    'columns': columns, 'cases': entry['pane_reports']['cases']}}) + '\n')
            record.write(json.dumps({'path': path, 'table_cases': entry['table_cases']}) + '\n')
            whole = dict.fromkeys(('items', 'drawn', 'judged', 'unique'), entry['corpus']['items'])
            fit = dict.fromkeys(('planned', 'drawn', 'rulers', 'judged'), 123032)
            record.write(json.dumps({'path': path, 'corpus': {**whole, 'findings': 0, 'seconds': 30.0}, 'exact_fit': fit}) + '\n')
            for clause in entry['clauses']:
                record.write(json.dumps({'path': path, 'clause': clause, 'cases': [clause]}) + '\n')
    raise SystemExit(plan.get('matrix_exit', 0))
note('cargo test')
time.sleep(plan.get('tests_hold', 0))
report(['test_001_01_first', 'x::test_002_01_second'])
raise SystemExit(plan.get('tests_exit', 0))
'''


if __name__ == '__main__':
    unittest.main()

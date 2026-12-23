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
    sshd = os.fork()
    if sshd == 0:
        signal.signal(signal.SIGTERM, signal.SIG_DFL)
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


class CheckPhase(unittest.TestCase):
    def test_t07s4b2c_check_script_contains_the_phase_and_passes_the_options(self):
        script = (ROOT / 'scripts' / 'product' / 'tui-pty.sh').read_text(encoding='utf-8')
        self.assertIn('tools/terminal-width/side_by_side.py', script)
        self.assertIn('--side-by-side', script)
        self.assertIn('--slot-held', script)
        self.assertIn('terminal-width', script)
        self.assertNotIn('exit 78', script)
        phase = [line for line in script.splitlines() if 'side_by_side.py' in line or '--side-by-side' in line]
        self.assertTrue(phase, 'the regeneration phase is missing')
        for line in phase:
            self.assertNotIn('cargo test', line)
        cargo_at = [i for i, line in enumerate(script.splitlines()) if 'cargo test' in line]
        phase_at = min(i for i, line in enumerate(script.splitlines()) if 'side_by_side.py' in line)
        self.assertTrue(cargo_at)
        self.assertGreater(phase_at, max(cargo_at), 'the phase overlaps a cargo test')
        self._runs_in_a_product_tree_and_passes_the_options()

    def _runs_in_a_product_tree_and_passes_the_options(self):
        work = Path(tempfile.mkdtemp(prefix='t07s1-'))
        try:
            repo = work / 'repo'
            product = repo / 'scripts' / 'product'
            product.mkdir(parents=True)
            for name in ('tui-pty.sh', 'test_results.py', 'tui_matrix_gate.py', 'm4shared.sh'):
                src = ROOT / 'scripts' / 'product' / name
                if src.is_file():
                    (product / name).write_bytes(src.read_bytes())
                    if name.endswith('.sh'):
                        (product / name).chmod(0o755)
            install_m4_stand_in(product)
            (repo / 'Cargo.toml').write_text('[workspace]\nmembers = []\n', encoding='utf-8')
            plat = _platform()
            man = repo / 'tests' / 'fixtures' / 'tui-matrix'
            man.mkdir(parents=True)
            row = {'sent': '0d', 'received': '0d'}
            (man / f'{plat}.json').write_text(json.dumps({'platform': plat, 'paths': {
                name: {'delivery': [row]} for name in PATHS}}), encoding='utf-8')
            tool = repo / 'tools' / 'terminal-width'
            tool.mkdir(parents=True)
            argv_file = work / 'argv.txt'
            (tool / 'side_by_side.py').write_text(
                '#!/usr/bin/env python3\n'
                'import pathlib, sys\n'
                f'pathlib.Path({str(argv_file)!r}).write_text("\\n".join(sys.argv))\n',
                encoding='utf-8')
            bindir = work / 'bin'
            bindir.mkdir()
            cargo = bindir / 'cargo'
            cargo.write_text(FAKE_CARGO, encoding='utf-8')
            cargo.chmod(0o755)
            evidence = work / 'evidence'
            evidence.mkdir()
            env = {**os.environ, 'PATH': f'{bindir}:{os.environ["PATH"]}',
                   'HOH_EVIDENCE_DIR': str(evidence), 'PYTHONDONTWRITEBYTECODE': '1'}
            env.pop('HOH_M4_LOCKS', None)
            proc = subprocess.run(['bash', str(product / 'tui-pty.sh')], cwd=repo,
                                  capture_output=True, text=True, env=env, timeout=60)
            self.assertEqual(proc.returncode, 0, proc.stdout[-400:] + proc.stderr[-800:])
            args = argv_file.read_text(encoding='utf-8').splitlines()
            self.assertIn('--side-by-side', args)
            self.assertIn('--slot-held', args)
            self.assertEqual(args[args.index('--binary') + 1], 'target/release/examples/terminal-width')
            out = args[args.index('--out') + 1]
            self.assertTrue(out.endswith('/terminal-width'), out)
            self.assertNotIn('flock', args)
            self.assertNotIn('m4measure', args)
            results = (evidence / 'test-results.jsonl').read_text(encoding='utf-8')
            self.assertIn('TEST-001-01', results)
            self.assertIn('TEST-015-02', results)
            self.assertTrue((evidence / 'tui-matrix-variants.jsonl').is_file())
        finally:
            subprocess.run(['rm', '-rf', '--', str(work)], check=True)


def _platform() -> str:
    vals = {}
    for line in Path('/etc/os-release').read_text(encoding='utf-8').splitlines():
        if line.startswith('ID='):
            vals['ID'] = line.split('=', 1)[1].strip().strip('"')
        elif line.startswith('VERSION_ID='):
            vals['VERSION_ID'] = line.split('=', 1)[1].strip().strip('"')
    arch = subprocess.check_output(['uname', '-m'], text=True).strip()
    return f"{vals['ID']}-{vals['VERSION_ID']}-{arch}"


FAKE_CARGO = r'''#!/usr/bin/env bash
if [[ " $* " == *" --test tui_matrix "* ]]; then
  printf '\nrunning 4 tests\n'
  printf 'test test_015_02_direct ... ok\n'
  printf 'test test_015_02_ssh ... ok\n'
  printf 'test test_015_02_tmux ... ok\n'
  printf 'test test_015_02_ssh_tmux ... ok\n'
  python3 - "$HOH_TUI_MATRIX_RECORD" << 'PY'
import json, sys
kb = ["multiline", "shift-enter", "escape-timing", "layers", "history", "noops", "rearm", "palette-cancel",
      "detach-cancel", "ctrl-c", "armed-list", "rejected-paste", "rejected-history", "bounded-paste"]
sgr = ["sgr-coordinate-300", "sgr-truncated-x10", "sgr-bounded", "sgr-split-after-csi", "sgr-winch-stream"]
with open(sys.argv[1], "a") as out:
    for path, mouse in (("direct", False), ("ssh", False), ("tmux", False), ("tmux", True),
                        ("ssh-tmux", False), ("ssh-tmux", True)):
        cases = kb + (sgr if path == "direct" else []) + (["mouse-capture-exit-pairing"] if mouse else [])
        out.write(json.dumps({"path": path, "tmux_mouse": mouse, "cases": cases, "not_applicable": []}) + "\n")
PY
  printf '\ntest result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n\n'
  exit 0
fi
if [[ "$1" == build ]]; then
  exit 0
fi
printf '\nrunning 2 tests\n'
printf 'test test_001_01_first ... ok\n'
printf 'test x::test_002_01_second ... ok\n'
printf '\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n\n'
exit 0
'''


if __name__ == '__main__':
    unittest.main()

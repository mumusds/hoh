"""S1: tui-pty regenerates the corpus and remeasures four paths side by side.

Self-tests of the runner and of the check script. Not acceptance.
"""
import hashlib
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time
import unittest

from helpers import ROOT, install_m4_stand_in

DEV = Path('/' + 'home') / 'ai' / 'dev'
FIXTURES = ROOT / 'tests' / 'fixtures' / 'terminal-width'
RUNNER = ROOT / 'tools' / 'terminal-width' / 'side_by_side.py'
PATHS = ('direct', 'ssh', 'tmux', 'ssh-tmux')
ITEMS = 158821


def digests(root: Path) -> dict:
    found = {}
    for path in sorted(p for p in root.rglob('*') if p.is_file()):
        found[str(path.relative_to(root))] = hashlib.sha256(path.read_bytes()).hexdigest()
    return found


def kernel_start(pid: int) -> str:
    stat = Path(f'/proc/{pid}/stat').read_bytes().rsplit(b') ', 1)[1].split()
    return stat[19].decode('ascii')


def scratch() -> Path:
    return Path(subprocess.check_output(
        ['mktemp', '-d', '-p', str(DEV), 't07s1-XXXXXX'], text=True).strip())


def reap_registered(out: Path):
    """Stop only PID/start-time pairs this test's fakes wrote. Never a name pattern, never pid <= 1."""
    if not out.is_dir():
        return
    for owner in out.rglob('*.owner.json'):
        try:
            data = json.loads(owner.read_text(encoding='utf-8'))
            pid = data['pid']
            start = data['start']
        except (OSError, ValueError, KeyError, TypeError):
            continue
        if not isinstance(pid, int) or pid <= 1 or not isinstance(start, str):
            continue
        try:
            current = kernel_start(pid)
        except (OSError, IndexError, UnicodeError):
            continue
        if current == start:
            os.kill(pid, signal.SIGTERM)


class FixtureLock(unittest.TestCase):
    def test_t07s4b2c_regenerate_py_identity_stays_sequential(self):
        """regenerate.py is regenerator_sha256. An edit would be identity drift, so it stays one path after another."""
        text = (ROOT / 'tools' / 'terminal-width' / 'regenerate.py').read_text(encoding='utf-8')
        self.assertIn('for path in PATHS:', text)
        self.assertNotIn('side-by-side', text)
        manifest = json.loads((FIXTURES / 'manifest.json').read_text(encoding='utf-8'))
        registered = manifest['measurements']['ubuntu-26.04-x86_64']['identity']['regenerator_sha256']
        actual = hashlib.sha256((ROOT / 'tools' / 'terminal-width' / 'regenerate.py').read_bytes()).hexdigest()
        self.assertEqual(actual, registered)


class Regeneration(unittest.TestCase):
    def setUp(self):
        self.out = scratch()
        self.addCleanup(self._cleanup)
        self.before = digests(FIXTURES)
        self.binary = self.out / 'fake-measurer.py'
        self.real = ROOT / 'target' / 'release' / 'examples' / 'terminal-width'

    def _cleanup(self):
        reap_registered(self.out)
        if self.out.is_dir():
            subprocess.run(['rm', '-rf', '--', str(self.out)], check=True)

    def assert_fixtures_unchanged(self):
        self.assertEqual(digests(FIXTURES), self.before)

    def run_runner(self, timeout, extra=None):
        env = {**os.environ, 'PYTHONDONTWRITEBYTECODE': '1', 'FAKE_HOME': str(self.out),
               'REAL_MEASURER': str(self.real)}
        if extra:
            env.update(extra)
        proc = subprocess.run(
            [sys.executable, str(RUNNER), '--side-by-side', '--slot-held',
             '--binary', str(self.binary), '--out', str(self.out / 'run')],
            cwd=ROOT, capture_output=True, text=True, timeout=timeout, env=env)
        self.assertNotEqual(proc.returncode, 78, proc.stderr[-500:])
        return proc

    def write_fake(self, body: str):
        self.binary.write_text(
            '#!/usr/bin/env python3\n'
            'import sys\n'
            'sys.dont_write_bytecode = True\n'
            + body, encoding='utf-8')
        self.binary.chmod(0o755)

    def test_t07s4b2c_changed_table_byte_fails_and_fixtures_unchanged(self):
        platform = FIXTURES / 'ubuntu-26.04-x86_64'
        identity = (platform / 'identity.json').read_text(encoding='utf-8')
        tables = {path: (platform / f'{path}.json').read_bytes() for path in PATHS}
        needle = b'"cells":[[1,'
        self.assertIn(needle, tables['direct'])
        tables['direct'] = tables['direct'].replace(needle, b'"cells":[[2,', 1)
        blob = self.out / 'tables'
        blob.mkdir()
        (blob / 'identity.json').write_text(identity, encoding='utf-8')
        for path, data in tables.items():
            (blob / f'{path}.json').write_bytes(data)
        self.write_fake(FAKE_COPY.replace('__ITEMS__', str(ITEMS)))
        proc = self.run_runner(timeout=180)
        self.assertNotEqual(proc.returncode, 0, proc.stderr[-800:])
        log_path = self.out / 'run' / 'compare.log'
        self.assertTrue(log_path.is_file(), proc.stderr[-800:])
        log = log_path.read_text(encoding='utf-8', errors='replace')
        self.assertTrue('direct' in log or '!=' in log or 'rejects' in log, log[-800:])
        self.assert_fixtures_unchanged()
        for path in PATHS:
            self.assertTrue((self.out / 'run' / 'raw' / f'{path}.jsonl.gz').is_file(), path)

    def test_t07s4b2c_changed_identity_field_fails_and_fixtures_unchanged(self):
        identity = json.loads((FIXTURES / 'ubuntu-26.04-x86_64' / 'identity.json').read_text(encoding='utf-8'))
        identity['configuration']['rows'] = identity['configuration']['rows'] + 1
        (self.out / 'identity.json').write_text(json.dumps(identity), encoding='utf-8')
        self.write_fake(FAKE_IDENTITY_ONLY)
        proc = self.run_runner(timeout=60)
        self.assertNotEqual(proc.returncode, 0, proc.stderr[-800:])
        self.assertIn('identity', proc.stderr.lower())
        self.assertFalse((self.out / 'run' / 'MEASURED').exists(), 'a drifted identity still started a measurement')
        self.assert_fixtures_unchanged()

    def test_t07s4b2c_missing_path_fails_and_fixtures_unchanged(self):
        identity = (FIXTURES / 'ubuntu-26.04-x86_64' / 'identity.json').read_text(encoding='utf-8')
        (self.out / 'identity.json').write_text(identity, encoding='utf-8')
        self.write_fake(FAKE_OMIT_PATH.replace('__ITEMS__', str(ITEMS)).replace('__OMIT__', 'tmux'))
        proc = self.run_runner(timeout=60)
        self.assertNotEqual(proc.returncode, 0, proc.stderr[-800:])
        self.assertIn('missing path', proc.stderr)
        self.assertIn('tmux', proc.stderr)
        self.assert_fixtures_unchanged()

    def test_t07s4b2c_failing_child_among_four_stops_and_reaps(self):
        (self.out / 'identity.json').write_text(
            (FIXTURES / 'ubuntu-26.04-x86_64' / 'identity.json').read_text(encoding='utf-8'),
            encoding='utf-8')
        self.write_fake(FAKE_SLEEP.replace('__FAIL__', 'ssh').replace('__DELAY__', '0.4').replace('__HOLD__', '60'))
        started = time.monotonic()
        proc = self.run_runner(timeout=60)
        elapsed = time.monotonic() - started
        self.assertNotEqual(proc.returncode, 0, proc.stderr[-800:])
        self.assertLess(elapsed, 20, 'a failing child left the other three running')
        run = self.out / 'run'
        for path in PATHS:
            self.assertTrue((run / f'{path}.log').is_file(), path)
            report = json.loads((run / f'{path}.execution.json').read_text(encoding='utf-8'))
            self.assertIn('exit_code', report)
            self.assert_dead(run / path / 'sshd.owner.json')
        self.assert_fixtures_unchanged()

    def test_t07s4b2c_interrupt_stops_and_reaps_all_four(self):
        (self.out / 'identity.json').write_text(
            (FIXTURES / 'ubuntu-26.04-x86_64' / 'identity.json').read_text(encoding='utf-8'),
            encoding='utf-8')
        self.write_fake(FAKE_SLEEP.replace('__FAIL__', '').replace('__DELAY__', '60').replace('__HOLD__', '60'))
        run = self.out / 'run'
        proc = subprocess.Popen(
            [sys.executable, str(RUNNER), '--side-by-side', '--slot-held',
             '--binary', str(self.binary), '--out', str(run)],
            cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            env={**os.environ, 'PYTHONDONTWRITEBYTECODE': '1', 'FAKE_HOME': str(self.out),
                 'REAL_MEASURER': str(self.real)})
        self.addCleanup(lambda: proc.poll() is None and os.kill(proc.pid, signal.SIGTERM))
        deadline = time.monotonic() + 30
        owners = [run / path / name for path in PATHS for name in ('measurer.owner.json', 'sshd.owner.json')]
        while time.monotonic() < deadline and not all(path.is_file() for path in owners):
            if proc.poll() is not None:
                err = proc.stderr.read() if proc.stderr else ''
                self.fail(f'runner exited {proc.returncode} before four children: {err[-800:]}')
            time.sleep(0.05)
        self.assertTrue(all(path.is_file() for path in owners), 'the four measurers did not register')
        os.kill(proc.pid, signal.SIGTERM)
        try:
            _out, err = proc.communicate(timeout=20)
        except subprocess.TimeoutExpired:
            self.fail('interrupt did not reap the runner')
        self.assertNotEqual(proc.returncode, 0)
        self.assertNotEqual(proc.returncode, 78, err[-500:])
        for path in PATHS:
            self.assertTrue((run / f'{path}.log').is_file(), path)
            self.assert_dead(run / path / 'sshd.owner.json')
            self.assert_dead(run / path / 'measurer.owner.json')
        self.assert_fixtures_unchanged()

    def assert_dead(self, owner: Path):
        data = json.loads(owner.read_text(encoding='utf-8'))
        pid = data['pid']
        self.assertIsInstance(pid, int)
        self.assertGreater(pid, 1)
        try:
            current = kernel_start(pid)
        except (OSError, IndexError):
            return
        self.assertNotEqual(current, data['start'], f'orphan pid {pid} from {owner.name}')


FAKE_COPY = r'''
import gzip, json, os, shutil, sys
from pathlib import Path
argv = sys.argv[1:]
home = Path(os.environ['FAKE_HOME'])
if argv == ['identity']:
    sys.stdout.write((home / 'tables' / 'identity.json').read_text())
    raise SystemExit(0)
if argv[:1] == ['compare']:
    os.execv(os.environ['REAL_MEASURER'], [os.environ['REAL_MEASURER'], *argv])
if argv[:1] != ['measure']:
    raise SystemExit('usage')
path = argv[argv.index('--path') + 1]
out = Path(argv[argv.index('--out') + 1])
(out / 'raw').mkdir(parents=True)
shutil.copyfile(home / 'tables' / 'identity.json', out / 'identity.json')
shutil.copyfile(home / 'tables' / f'{path}.json', out / f'{path}.json')
(out / 'run.json').write_text(json.dumps({'path': path, 'items': __ITEMS__}) + '\n')
(out / 'raw' / f'{path}.jsonl.gz').write_bytes(gzip.compress(b'{}\n'))
'''

FAKE_IDENTITY_ONLY = r'''
import os, sys
from pathlib import Path
argv = sys.argv[1:]
if argv == ['identity']:
    sys.stdout.write(Path(os.environ['FAKE_HOME'], 'identity.json').read_text())
    raise SystemExit(0)
if argv[:1] == ['measure']:
    Path(os.environ['FAKE_HOME'], 'run', 'MEASURED').write_text('started')
    raise SystemExit(0)
raise SystemExit('not reached')
'''

FAKE_OMIT_PATH = r'''
import json, os, sys
from pathlib import Path
argv = sys.argv[1:]
home = Path(os.environ['FAKE_HOME'])
if argv == ['identity']:
    sys.stdout.write((home / 'identity.json').read_text())
    raise SystemExit(0)
if argv[:1] != ['measure']:
    raise SystemExit('usage')
path = argv[argv.index('--path') + 1]
out = Path(argv[argv.index('--out') + 1])
out.mkdir(parents=True, exist_ok=True)
(out / 'raw').mkdir(exist_ok=True)
(out / 'identity.json').write_text((home / 'identity.json').read_text())
(out / 'run.json').write_text(json.dumps({'path': path, 'items': __ITEMS__}) + '\n')
if path == '__OMIT__':
    raise SystemExit(0)
(out / f'{path}.json').write_text('{}')
(out / 'raw' / f'{path}.jsonl.gz').write_bytes(b'')
'''

FAKE_SLEEP = r'''
import json, os, signal, sys, time
from pathlib import Path
argv = sys.argv[1:]
home = Path(os.environ['FAKE_HOME'])

def kernel_start(pid):
    stat = Path(f'/proc/{pid}/stat').read_bytes().rsplit(b') ', 1)[1].split()
    return stat[19].decode('ascii')

if argv == ['identity']:
    sys.stdout.write((home / 'identity.json').read_text())
    raise SystemExit(0)
if argv[:1] != ['measure']:
    raise SystemExit('usage')
path = argv[argv.index('--path') + 1]
out = Path(argv[argv.index('--out') + 1])
(out / 'raw').mkdir(parents=True)
me = os.getpid()
(out / 'measurer.owner.json').write_text(json.dumps({'pid': me, 'start': kernel_start(me)}))
child = os.fork()
if child == 0:
    os.setsid()
    pid = os.getpid()
    (out / 'sshd.owner.json').write_text(json.dumps({'pid': pid, 'start': kernel_start(pid)}))
    time.sleep(120)
    raise SystemExit(0)

def stop(_signum, _frame):
    try:
        os.kill(child, signal.SIGTERM)
        os.waitpid(child, 0)
    except (ProcessLookupError, ChildProcessError):
        pass
    raise SystemExit(1)

signal.signal(signal.SIGTERM, stop)
if path == '__FAIL__':
    time.sleep(__DELAY__)
    os.kill(child, signal.SIGTERM)
    os.waitpid(child, 0)
    raise SystemExit(3)
time.sleep(__HOLD__)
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
        work = scratch()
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

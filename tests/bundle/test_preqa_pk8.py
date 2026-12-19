"""Pre-QA package PK8 tests: CARGO-TESTS-MKTEMP exit removal hint for scripts/product/cargo-tests.sh.

Drives scripts/product/cargo-tests.sh with a stand-in cargo and stand-in m4measure (never runs real cargo and never
touches the machine D4 lock).
"""
from __future__ import annotations

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

from helpers import ROOT, own_python

FAKE_CARGO = r"""#!/usr/bin/env bash
mode="${PK8_CARGO_MODE:-ok}"
if [[ " $* " == *" --doc "* ]]; then
  printf 'running 1 test\ntest src/lib.rs - doc_stub (line 1) ... ok\n\n'
  printf 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n'
  exit 0
fi
case "$mode" in
  zero)
    printf 'running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n'
    exit 0
    ;;
  fail)
    printf 'running 1 test\ntest test_064_01_stub ... FAILED\n\n'
    printf 'test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n'
    exit 101
    ;;
  *)
    printf 'running 1 test\ntest test_064_01_stub ... ok\n\n'
    printf 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n'
    exit 0
    ;;
esac
"""

FAKE_M4MEASURE = r"""import json, os, sys
from pathlib import Path

cmd = sys.argv[1] if len(sys.argv) > 1 else ''
if cmd == 'shared' and '--held' in sys.argv:
    sys.exit(0)
if cmd == 'begin':
    sys.exit(int(os.environ.get('PK8_BEGIN_EXIT', '0')))
if cmd == 'derive':
    ev = Path(os.environ['HOH_EVIDENCE_DIR'])
    path = ev / 'test-results.jsonl'
    rows = [json.loads(line) for line in path.read_text().splitlines() if line.strip()] if path.exists() else []
    sys.exit(1 if any(r['status'] == 'FAIL' for r in rows) else 78)
if cmd == 'collect':
    idx = sys.argv.index('--evidence')
    ev = Path(sys.argv[idx + 1])
    (ev / 'm4-measurements.json').write_text('{"stub": true}\n', encoding='utf-8')
    sys.exit(0)
sys.exit(0)
"""


class CargoTestsMktempExitHint(unittest.TestCase):
    """CARGO-TESTS-MKTEMP (REQ-064): cargo-tests.sh keeps its own m4-integration-XXXXXX directory and re-prints it with
    a removal hint on stderr at exit, only when the script created the directory itself."""

    def run_cargo_tests(
        self,
        kind: str,
        *,
        evidence_dir: Path | None = None,
        empty_evidence_var: bool = False,
        cargo_mode: str = 'ok',
        begin_exit: int = 0,
        tmp_subdir: str = 'tmp',
    ):
        with tempfile.TemporaryDirectory(prefix='hoh-pk8-') as raw:
            root = Path(raw)
            product = root / 'repo/scripts/product'
            product.mkdir(parents=True)
            for name in ('cargo-tests.sh', 'test_results.py', 'm4shared.sh'):
                shutil.copy(ROOT / 'scripts/product' / name, product / name)
            (product / 'm4measure').mkdir()
            (product / 'm4measure/__main__.py').write_text(FAKE_M4MEASURE, encoding='utf-8')
            (root / 'repo/Cargo.toml').write_text('[workspace]\nmembers=[]\n', encoding='utf-8')

            bin_dir = root / 'bin'
            bin_dir.mkdir()
            cargo = bin_dir / 'cargo'
            cargo.write_text(FAKE_CARGO, encoding='utf-8')
            cargo.chmod(0o755)

            tmp_sub = root / tmp_subdir
            tmp_sub.mkdir(parents=True)

            env = {
                **os.environ,
                'PATH': own_python(bin_dir, os.environ.get('PATH', '')),
                'PYTHONDONTWRITEBYTECODE': '1',
                'TMPDIR': str(tmp_sub),
                'PK8_CARGO_MODE': cargo_mode,
                'PK8_BEGIN_EXIT': str(begin_exit),
            }
            for key in ('HOH_EVIDENCE_DIR', 'HOH_M4_LOCKS', 'HOH_M4_EXEC_ID', 'HOH_M4_GUARDIAN'):
                env.pop(key, None)
            if evidence_dir is not None:
                evidence_dir.mkdir(parents=True, exist_ok=True)
                env['HOH_EVIDENCE_DIR'] = str(evidence_dir)
            elif empty_evidence_var:
                env['HOH_EVIDENCE_DIR'] = ''

            proc = subprocess.run(
                ['bash', str(product / 'cargo-tests.sh'), kind],
                capture_output=True,
                text=True,
                env=env,
                timeout=30,
            )
            created = sorted(tmp_sub.glob('m4-integration-*'))
            kept_info = [
                (
                    p.name,
                    str(p),
                    p.is_dir(),
                    (p / 'm4-measurements.json').is_file(),
                )
                for p in created
            ]
            caller_has_measurements = (
                evidence_dir is not None and (evidence_dir / 'm4-measurements.json').is_file()
            )
            return proc, kept_info, caller_has_measurements

    @staticmethod
    def removal_arguments(line: str) -> list[str] | None:
        """PK8-R-101, PK8-R-103: the removal command the hint prints, from its 'rm -rf -- ' to the end of the line, run
        by bash with rm a function that only prints its arguments, in an empty directory. Returns those arguments; None
        when there is no such command, bash cannot run it (a character after the operand), or running it did anything
        else (a command substitution in the path left a file)."""
        marker = 'rm -rf -- '
        if marker not in line:
            return None
        command = line[line.rindex(marker):]
        with tempfile.TemporaryDirectory(prefix='hoh-pk8-eval-') as cwd:
            proc = subprocess.run(
                ['bash', '--norc', '--noprofile', '-c', 'rm() { printf "%s\\0" "$@"; }; ' + command],
                cwd=cwd, capture_output=True, timeout=10, env={'PATH': os.environ.get('PATH', '')},
            )
            if proc.returncode != 0 or os.listdir(cwd):
                return None
        return proc.stdout.decode('utf-8', 'surrogateescape').split('\0')[:-1]

    def test_auto_created_dir_is_kept_and_reprinted_with_removal_hint_at_exit(self):
        cases = [
            ('unwrapped_ok', 'ok', 0, False, 'tmp', 78, True),
            ('empty_env_var', 'ok', 0, True, 'tmp', 78, True),
            ('cargo_failed', 'fail', 0, False, 'tmp', 1, True),
            ('no_tests', 'zero', 0, False, 'tmp', 3, True),
            ('begin_refused', 'ok', 1, False, 'tmp', 1, False),
            ('tmpdir_with_space', 'ok', 0, False, 'tmp dir', 78, True),
            # PK8-R-101: a path the shell would split, glob, expand or run must still be the one operand of the hint.
            ('tmpdir_with_shell_metacharacters', 'ok', 0, False, 'a*b $HOME q\'d"x $(touch pk8-sentinel)', 78, True),
        ]
        for label, mode, begin_exit, empty_var, tmp_sub, want_rc, want_meas in cases:
            with self.subTest(case=label):
                proc, kept_info, _ = self.run_cargo_tests(
                    'integration',
                    cargo_mode=mode,
                    begin_exit=begin_exit,
                    empty_evidence_var=empty_var,
                    tmp_subdir=tmp_sub,
                )
                self.assertEqual(proc.returncode, want_rc, proc.stderr)
                self.assertEqual(len(kept_info), 1, f'expected one created m4-integration dir: {kept_info}')
                _name, created_path, still_exists, has_measurements = kept_info[0]
                self.assertTrue(still_exists, 'cargo-tests.sh must never delete its created evidence directory')
                self.assertEqual(has_measurements, want_meas, proc.stderr)

                stderr_lines = proc.stderr.splitlines()
                create_line = f'integration diagnostics: {created_path}'
                create_matches = [(i, line) for i, line in enumerate(stderr_lines) if line == create_line]
                self.assertEqual(len(create_matches), 1, f'expected one creation line; stderr:\n{proc.stderr}')
                create_idx = create_matches[0][0]
                hint_matches = [
                    (i, line)
                    for i, line in enumerate(stderr_lines)
                    if created_path in line and line != create_line and not line.startswith('test_results:')
                ]
                self.assertEqual(
                    len(hint_matches),
                    1,
                    f'expected exactly one exit removal-hint line naming the dir on stderr; '
                    f'got {hint_matches!r} in stderr:\n{proc.stderr}',
                )
                exit_idx, exit_line = hint_matches[0]
                self.assertGreater(exit_idx, create_idx)
                self.assertEqual(self.removal_arguments(exit_line), ['-rf', '--', created_path],
                                 f'the printed removal command must remove exactly the created directory: {exit_line!r}')
                self.assertNotIn(created_path, proc.stdout)

    def test_caller_supplied_evidence_dir_prints_no_creation_or_removal_hint(self):
        with tempfile.TemporaryDirectory(prefix='hoh-pk8-caller-') as caller_raw:
            caller_ev = Path(caller_raw) / 'evidence'
            proc, kept_info, caller_has_meas = self.run_cargo_tests('integration', evidence_dir=caller_ev)
            self.assertEqual(proc.returncode, 78, proc.stderr)
            self.assertEqual(kept_info, [], 'must not create m4-integration dir when HOH_EVIDENCE_DIR is set')
            self.assertTrue(caller_has_meas, 'caller evidence dir must still receive m4-measurements.json')
            non_tr_stderr = [
                line for line in proc.stderr.splitlines() if not line.startswith('test_results:')
            ]
            self.assertEqual(
                [line for line in non_tr_stderr if str(caller_ev) in line or 'integration diagnostics' in line or 'rm -rf' in line],
                [],
                proc.stderr,
            )
            self.assertNotIn(str(caller_ev), proc.stdout)

    def test_unit_mode_creates_no_integration_dir_and_prints_no_hint(self):
        proc, kept_info, _ = self.run_cargo_tests('unit')
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(kept_info, [])
        self.assertNotIn('integration diagnostics', proc.stderr)
        self.assertNotIn('rm -rf', proc.stderr)


if __name__ == '__main__':
    unittest.main()

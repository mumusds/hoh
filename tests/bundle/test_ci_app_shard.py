"""CI-APP-SHARD: the two product-app shards partition today's workspace test command.

One shard's targets are the written list in scripts/dev/ci_app_shard.py. The other shard's
targets are computed from `cargo metadata` (every unit, bin, integration and test=true example
of hoh-app and of any other workspace member that is not excluded, except doctests, which are
a separate `cargo test --doc` because `--doc` cannot share a command with other selectors).
The sets are disjoint and their union is exactly what
`cargo test --workspace --exclude hoh-core --exclude hoh-agents --exclude hoh-client
--exclude hoh-terminal-width` executes today. A new test file, a new crate, and a renamed
listed target are planted in this tree and removed before the test returns.
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import unittest
from pathlib import Path

from helpers import ROOT
from test_ci_workflow import discover_workspace_targets, parse_yaml

SCRIPT = ROOT / 'scripts/dev/ci_app_shard.py'
WORKFLOW = ROOT / '.github/workflows/bundle-ci.yml'
EXCLUDES = ('hoh-core', 'hoh-agents', 'hoh-client', 'hoh-terminal-width')
# PR #336 run 51291895570 job 158444964639: these six integration tests are 2238s.
# The complement of the 4260s test total is 2022s. Do not edit the workflow to add a test.
LISTED = ('tui_pty', 'spec_source', 'm4measure', 'm3t10', 'product', 'm4t05_s5b')
LISTED_LINE = ' '.join(f'--test {name}' for name in LISTED)


def _exclude_args() -> list[str]:
    args: list[str] = []
    for name in EXCLUDES:
        args.extend(['--exclude', name])
    return args


def _run(mode: str, root: Path = ROOT) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, str(SCRIPT), mode, *_exclude_args()],
        cwd=root,
        capture_output=True,
        text=True,
        timeout=180,
    )


def _metadata_targets(root: Path) -> dict[str, set[str]]:
    """Executed cargo test targets, walked from cargo metadata independently of the shard script."""
    proc = subprocess.run(
        [
            'cargo', 'metadata', '--format-version', '1', '--locked', '--offline', '--no-deps',
            '--manifest-path', str(root / 'Cargo.toml'),
        ],
        cwd=root,
        capture_output=True,
        text=True,
        timeout=180,
    )
    if proc.returncode != 0:
        raise AssertionError(f'cargo metadata exited {proc.returncode}: {proc.stderr.strip().splitlines()[-1:]}')
    data = json.loads(proc.stdout)
    members = set(data['workspace_members'])
    found: dict[str, set[str]] = {}
    for pkg in data['packages']:
        if pkg['id'] not in members:
            continue
        targets: set[str] = set()
        for target in pkg['targets']:
            kinds = set(target['kind'])
            name = target['name']
            if 'lib' in kinds or 'proc-macro' in kinds:
                if target.get('test', True):
                    targets.add('lib')
                if target.get('doctest', True):
                    targets.add('doc')
            elif 'bin' in kinds and target.get('test', True):
                targets.add(f'bin:{name}')
            elif 'test' in kinds and target.get('test', True):
                targets.add(f'test:{name}')
            elif 'example' in kinds and target.get('test') is True:
                targets.add(f'example:{name}')
        found[pkg['name']] = targets
    return found


def _executed(targets: dict[str, set[str]]) -> set[tuple[str, str]]:
    return {(pkg, tid) for pkg, tids in targets.items() if pkg not in EXCLUDES for tid in tids}


def _rest_line(executed: set[tuple[str, str]]) -> str:
    rest = [
        (pkg, tid) for pkg, tid in executed
        if tid != 'doc' and not (tid.startswith('test:') and tid.split(':', 1)[1] in LISTED)
    ]
    parts: list[str] = []
    if any(tid == 'lib' for _, tid in rest):
        parts.append('--lib')
    if any(tid.startswith('bin:') for _, tid in rest):
        parts.append('--bins')
    for name in sorted({tid.split(':', 1)[1] for _, tid in rest if tid.startswith('example:')}):
        parts.extend(['--example', name])
    for name in sorted({tid.split(':', 1)[1] for _, tid in rest if tid.startswith('test:')}):
        parts.extend(['--test', name])
    return ' '.join(parts)


def _pairs(rows: list[list[str]]) -> set[tuple[str, str]]:
    return {(pkg, tid) for pkg, tid in rows}


class ProductAppListedJobTest(unittest.TestCase):
    def test_product_app_listed_job_is_present(self):
        doc = parse_yaml(WORKFLOW.read_text(encoding='utf-8'))
        self.assertIn('product-app-listed', doc['jobs'], 'product-app-listed job is missing')


class CiAppShardPartitionTest(unittest.TestCase):
    def setUp(self) -> None:
        self.assertTrue(SCRIPT.is_file(), 'scripts/dev/ci_app_shard.py is missing')

    def test_discovery_matches_cargo_metadata(self):
        self.assertEqual(discover_workspace_targets(ROOT), _metadata_targets(ROOT))

    def test_real_tree_shards_are_disjoint_and_cover_todays_command(self):
        executed = _executed(_metadata_targets(ROOT))
        listed = {(pkg, tid) for pkg, tid in executed if tid.startswith('test:') and tid.split(':', 1)[1] in LISTED}
        rest = {
            (pkg, tid) for pkg, tid in executed
            if (pkg, tid) not in listed and tid != 'doc'
        }
        doc = {(pkg, tid) for pkg, tid in executed if tid == 'doc'}
        self.assertTrue(listed.isdisjoint(rest) and listed.isdisjoint(doc) and rest.isdisjoint(doc))
        self.assertEqual(listed | rest | doc, executed)
        for name in LISTED:
            self.assertTrue(any(tid == f'test:{name}' for _, tid in listed), name)

        listed_run = _run('listed')
        self.assertEqual(listed_run.returncode, 0, listed_run.stderr)
        self.assertEqual(listed_run.stdout.strip(), LISTED_LINE)
        rest_run = _run('rest')
        self.assertEqual(rest_run.returncode, 0, rest_run.stderr)
        self.assertEqual(rest_run.stdout.strip(), _rest_line(executed))
        check = _run('check')
        self.assertEqual(check.returncode, 0, check.stderr)
        report = json.loads(_run('report').stdout)
        self.assertEqual(report['missing'], [])
        self.assertTrue(report['disjoint'])
        self.assertTrue(report['union_matches'])
        self.assertEqual(_pairs(report['listed']), listed)
        self.assertEqual(_pairs(report['rest']), rest)
        self.assertEqual(_pairs(report['doc']), doc)

    def test_planted_test_file_lands_only_in_the_complement(self):
        path = ROOT / 'crates/hoh-app/tests/ciapp_plant_new.rs'
        self.assertFalse(path.exists())
        try:
            path.write_text('#[test]\nfn ciapp_plant_new() {}\n', encoding='utf-8')
            report = json.loads(_run('report').stdout)
            self.assertEqual(report['missing'], [])
            self.assertIn(['hoh-app', 'test:ciapp_plant_new'], report['rest'])
            self.assertNotIn(['hoh-app', 'test:ciapp_plant_new'], report['listed'])
            self.assertTrue(report['disjoint'])
            self.assertTrue(report['union_matches'])
            listed = _run('listed')
            self.assertEqual(listed.returncode, 0, listed.stderr)
            self.assertEqual(listed.stdout.strip(), LISTED_LINE)
            rest = _run('rest')
            self.assertEqual(rest.returncode, 0, rest.stderr)
            self.assertIn('ciapp_plant_new', rest.stdout.split())
        finally:
            if path.is_file():
                path.unlink()
        self.assertFalse(path.exists())

    def test_planted_crate_lands_only_in_the_complement(self):
        member = ROOT / 'crates/ciapp_plant_member'
        toml_path = ROOT / 'Cargo.toml'
        lock_path = ROOT / 'Cargo.lock'
        original_toml = toml_path.read_bytes()
        original_lock = lock_path.read_bytes()
        planted = [
            member / 'Cargo.toml',
            member / 'src/lib.rs',
            member / 'tests/planted_it.rs',
        ]
        self.assertFalse(member.exists())
        try:
            (member / 'src').mkdir(parents=True)
            (member / 'tests').mkdir()
            planted[0].write_text(
                '[package]\nname = "ciapp_plant_member"\nversion = "0.0.0"\nedition = "2024"\n'
                'publish = false\n\n[lib]\npath = "src/lib.rs"\n',
                encoding='utf-8',
            )
            planted[1].write_text(
                'pub fn planted() -> u8 { 1 }\n\n#[cfg(test)]\nmod tests {\n'
                '    #[test]\n    fn planted_unit() {}\n}\n',
                encoding='utf-8',
            )
            planted[2].write_text('#[test]\nfn planted_it() {}\n', encoding='utf-8')
            text = original_toml.decode('utf-8')
            needle = '"tools/width-oracle"]'
            self.assertIn(needle, text)
            toml_path.write_text(
                text.replace(needle, '"tools/width-oracle", "crates/ciapp_plant_member"]', 1),
                encoding='utf-8',
            )
            report = json.loads(_run('report').stdout)
            self.assertEqual(report['missing'], [])
            self.assertTrue(report['disjoint'])
            self.assertTrue(report['union_matches'])
            rest = _pairs(report['rest'])
            listed = _pairs(report['listed'])
            doc = _pairs(report['doc'])
            for target in (
                ('ciapp_plant_member', 'lib'),
                ('ciapp_plant_member', 'test:planted_it'),
            ):
                self.assertIn(target, rest)
                self.assertNotIn(target, listed)
            self.assertIn(('ciapp_plant_member', 'doc'), doc)
            self.assertNotIn(('ciapp_plant_member', 'doc'), rest)
            self.assertNotIn(('ciapp_plant_member', 'doc'), listed)
        finally:
            toml_path.write_bytes(original_toml)
            toml_path.touch()
            if lock_path.read_bytes() != original_lock:
                lock_path.write_bytes(original_lock)
                lock_path.touch()
            for path in planted:
                if path.is_file():
                    path.unlink()
            for directory in (member / 'tests', member / 'src', member):
                if directory.is_dir():
                    directory.rmdir()
        self.assertFalse(member.exists())
        self.assertEqual(toml_path.read_bytes(), original_toml)

    def test_renamed_listed_target_fails_the_list_and_lands_in_the_complement(self):
        src = ROOT / 'crates/hoh-app/tests/tui_pty.rs'
        dst = ROOT / 'crates/hoh-app/tests/tui_pty_ciapp_renamed.rs'
        self.assertTrue(src.is_file())
        self.assertFalse(dst.exists())
        moved = False
        try:
            os.rename(src, dst)
            moved = True
            os.utime(dst, None)
            report = json.loads(_run('report').stdout)
            self.assertEqual(report['missing'], ['tui_pty'])
            self.assertIn(['hoh-app', 'test:tui_pty_ciapp_renamed'], report['rest'])
            self.assertNotIn(['hoh-app', 'test:tui_pty'], report['listed'])
            self.assertTrue(report['disjoint'])
            self.assertTrue(report['union_matches'])
            listed = _run('listed')
            self.assertEqual(listed.returncode, 2, listed.stderr)
            self.assertEqual(listed.stdout, '')
            check = _run('check')
            self.assertEqual(check.returncode, 2, check.stderr)
            rest = _run('rest')
            self.assertEqual(rest.returncode, 0, rest.stderr)
            tokens = rest.stdout.split()
            self.assertIn('tui_pty_ciapp_renamed', tokens)
            self.assertNotIn('tui_pty', tokens)
        finally:
            if moved and dst.exists() and not src.exists():
                os.rename(dst, src)
            if moved and src.is_file():
                src.touch()
        self.assertTrue(src.is_file())
        self.assertFalse(dst.exists())


if __name__ == '__main__':
    unittest.main()

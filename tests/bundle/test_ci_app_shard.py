"""CI-APP-SHARD: the two product-app shards partition today's workspace test command.

One shard's targets are the written list in scripts/dev/ci_app_shard.py. The other shard's
targets are computed from `cargo metadata` (every unit, bin, integration and test=true example
of hoh-app and of any other workspace member that is not excluded, except doctests, which are
a separate `cargo test --doc` because `--doc` cannot share a command with other selectors).
The sets are disjoint and their union is exactly what
`cargo test --workspace --exclude hoh-core --exclude hoh-agents --exclude hoh-client
--exclude hoh-terminal-width` executes today. A new test file, a new crate, and a renamed
listed target are planted in a skeleton of the workspace in a temporary directory.
"""

from __future__ import annotations

import contextlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from collections.abc import Iterator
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


@contextlib.contextmanager
def _skeleton() -> Iterator[Path]:
    """What `cargo metadata --no-deps` reads of the workspace, in a directory of its own: the manifests, and every source file
    by name, empty. A test plants here and never in the tree it runs from."""
    with tempfile.TemporaryDirectory(prefix='hoh-ciapp-') as parent:
        root = Path(parent) / 'tree'
        root.mkdir()
        for name in ('Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml'):
            shutil.copyfile(ROOT / name, root / name)
        for top in ('crates', 'tools'):
            for where, dirs, files in os.walk(ROOT / top):
                dirs[:] = [d for d in dirs if d != 'target']
                for name in files:
                    source = Path(where) / name
                    if name == 'Cargo.toml' or name.endswith('.rs'):
                        copy = root / source.relative_to(ROOT)
                        copy.parent.mkdir(parents=True, exist_ok=True)
                        shutil.copyfile(source, copy) if name == 'Cargo.toml' else copy.touch()
        yield root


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
        with _skeleton() as root:
            (root / 'crates/hoh-app/tests/ciapp_plant_new.rs').touch()
            report = json.loads(_run('report', root).stdout)
            self.assertEqual(report['missing'], [])
            self.assertIn(['hoh-app', 'test:ciapp_plant_new'], report['rest'])
            self.assertNotIn(['hoh-app', 'test:ciapp_plant_new'], report['listed'])
            self.assertTrue(report['disjoint'])
            self.assertTrue(report['union_matches'])
            listed = _run('listed', root)
            self.assertEqual(listed.returncode, 0, listed.stderr)
            self.assertEqual(listed.stdout.strip(), LISTED_LINE)
            rest = _run('rest', root)
            self.assertEqual(rest.returncode, 0, rest.stderr)
            self.assertIn('ciapp_plant_new', rest.stdout.split())

    def test_planted_crate_lands_only_in_the_complement(self):
        with _skeleton() as root:
            member = root / 'crates/ciapp_plant_member'
            (member / 'src').mkdir(parents=True)
            (member / 'tests').mkdir()
            (member / 'Cargo.toml').write_text(
                '[package]\nname = "ciapp_plant_member"\nversion = "0.0.0"\nedition = "2024"\n'
                'publish = false\n\n[lib]\npath = "src/lib.rs"\n',
                encoding='utf-8',
            )
            (member / 'src/lib.rs').touch()
            (member / 'tests/planted_it.rs').touch()
            toml_path = root / 'Cargo.toml'
            text = toml_path.read_text(encoding='utf-8')
            needle = '"tools/width-oracle"]'
            self.assertIn(needle, text)
            toml_path.write_text(
                text.replace(needle, '"tools/width-oracle", "crates/ciapp_plant_member"]', 1),
                encoding='utf-8',
            )
            report = json.loads(_run('report', root).stdout)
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

    def test_renamed_listed_target_fails_the_list_and_lands_in_the_complement(self):
        with _skeleton() as root:
            tests = root / 'crates/hoh-app/tests'
            (tests / 'tui_pty.rs').rename(tests / 'tui_pty_ciapp_renamed.rs')
            report = json.loads(_run('report', root).stdout)
            self.assertEqual(report['missing'], ['tui_pty'])
            self.assertIn(['hoh-app', 'test:tui_pty_ciapp_renamed'], report['rest'])
            self.assertNotIn(['hoh-app', 'test:tui_pty'], report['listed'])
            self.assertTrue(report['disjoint'])
            self.assertTrue(report['union_matches'])
            listed = _run('listed', root)
            self.assertEqual(listed.returncode, 2, listed.stderr)
            self.assertEqual(listed.stdout, '')
            check = _run('check', root)
            self.assertEqual(check.returncode, 2, check.stderr)
            rest = _run('rest', root)
            self.assertEqual(rest.returncode, 0, rest.stderr)
            tokens = rest.stdout.split()
            self.assertIn('tui_pty_ciapp_renamed', tokens)
            self.assertNotIn('tui_pty', tokens)

    def test_a_target_with_required_features_is_refused_by_name(self):
        # CIAPP-R-102: `cargo test --test NAME` fails on unmet required-features where today's command skips the target
        # without a word. Neither is decided silently: every mode refuses until somebody says where it runs.
        with _skeleton() as root:
            (root / 'crates/hoh-app/tests/ciapp_plant_gated.rs').touch()
            manifest = root / 'crates/hoh-app/Cargo.toml'
            manifest.write_text(
                manifest.read_text(encoding='utf-8')
                + '\n[[test]]\nname = "ciapp_plant_gated"\nrequired-features = ["tui-acceptance"]\n',
                encoding='utf-8',
            )
            for mode in ('listed', 'rest', 'check', 'report'):
                with self.subTest(mode=mode):
                    got = _run(mode, root)
                    self.assertEqual((got.returncode, got.stdout), (2, ''), got.stderr)
                    self.assertIn('hoh-app test:ciapp_plant_gated', got.stderr)

    def test_the_skeleton_has_the_targets_of_the_real_tree(self):
        with _skeleton() as root:
            self.assertEqual(_metadata_targets(root), _metadata_targets(ROOT))


if __name__ == '__main__':
    unittest.main()

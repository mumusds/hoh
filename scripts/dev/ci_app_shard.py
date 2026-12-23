#!/usr/bin/env python3
"""Selectors for the two product-app CI shards (CI-APP-SHARD, REQ-062).

`listed` prints the one written integration-test list.
`rest` prints every other target today's
`cargo test --workspace --exclude ...` executes, except doctests.
`--doc` cannot share a cargo invocation with other selectors, so doctests are a
second top-level `cargo test --doc` in the complement job.

Both shards stay on `--workspace` with the same excludes. `cargo test -p hoh-app --test X`
resolves dependency features differently (a dev-dependency of an excluded member still
unifies features under `--workspace --exclude`). Do not switch the shards to `-p`.

Reads `cargo metadata --format-version 1 --locked --offline --no-deps`.
Does not rewrite Cargo.lock. A listed name that is not exactly an integration-test
target makes `listed` and `check` exit 2 and print nothing, so CI cannot run a partial list.
A target with required-features makes every mode exit 2.
Examples with test = false and benches are not selected: `clippy --all-targets` in product-static compiles them.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

# PR #336 run 51291895570 job 158444964639, seconds in that job.
# 2238s on this shard; the other 2022s of the 4260s test total stay on the complement.
LISTED_TESTS = (
    'tui_pty',      # 704
    'spec_source',  # 465
    'm4measure',    # 331
    'm3t10',        # 262
    'product',      # 251
    'm4t05_s5b',    # 225
)
_NAME = re.compile(r'[A-Za-z_][A-Za-z0-9_]*')


def _fail(message: str) -> int:
    print(message, file=sys.stderr)
    return 2


def _metadata(manifest: Path) -> dict:
    proc = subprocess.run(
        [
            'cargo', 'metadata', '--format-version', '1', '--locked', '--offline', '--no-deps',
            '--manifest-path', str(manifest),
        ],
        capture_output=True,
        text=True,
    )
    if proc.returncode != 0:
        detail = (proc.stderr or '').strip().splitlines()
        return {'error': detail[-1] if detail else f'cargo metadata exited {proc.returncode}'}
    return json.loads(proc.stdout)


def _executed(data: dict, excludes: tuple[str, ...]) -> tuple[list[tuple[str, str]] | None, str | None]:
    members = set(data['workspace_members'])
    packages = [pkg for pkg in data['packages'] if pkg['id'] in members]
    names = [pkg['name'] for pkg in packages]
    if len(excludes) != len(set(excludes)) or any(name not in names for name in excludes):
        return None, 'unknown or duplicate --exclude'
    executed: list[tuple[str, str]] = []
    for pkg in packages:
        if pkg['name'] in excludes:
            continue
        for target in pkg['targets']:
            kinds = set(target['kind'])
            name = target['name']
            if target.get('required-features'):
                return None, (f"{pkg['name']} {target['kind'][0]}:{name} has required-features: today's command skips it, "
                              '--test NAME fails on it; decide where it runs')
            if 'lib' in kinds or 'proc-macro' in kinds:
                if target.get('test', True):
                    executed.append((pkg['name'], 'lib'))
                if target.get('doctest', True):
                    executed.append((pkg['name'], 'doc'))
            elif 'bin' in kinds and target.get('test', True):
                executed.append((pkg['name'], f'bin:{name}'))
            elif 'test' in kinds and target.get('test', True):
                executed.append((pkg['name'], f'test:{name}'))
            elif 'example' in kinds and target.get('test') is True:
                executed.append((pkg['name'], f'example:{name}'))
    return executed, None


def _claim(executed: list[tuple[str, str]]) -> tuple[list[str], list[tuple[str, str]]]:
    missing: list[str] = []
    claimed: list[tuple[str, str]] = []
    for name in LISTED_TESTS:
        hits = [item for item in executed if item[1] == f'test:{name}']
        others = [
            item for item in executed
            if item[1] != f'test:{name}' and item[1].endswith(':' + name)
        ]
        if not _NAME.fullmatch(name) or not hits or others:
            missing.append(name)
        else:
            claimed.extend(sorted(hits))
    return missing, claimed


def _split(executed: list[tuple[str, str]]) -> dict:
    missing, claimed = _claim(executed)
    claimed_set = set(claimed)
    rest = [item for item in executed if item not in claimed_set and item[1] != 'doc']
    doc = [item for item in executed if item[1] == 'doc']
    listed_set = set(claimed)
    rest_set = set(rest)
    doc_set = set(doc)
    disjoint = listed_set.isdisjoint(rest_set) and listed_set.isdisjoint(doc_set) and rest_set.isdisjoint(doc_set)
    union_matches = disjoint and (listed_set | rest_set | doc_set) == set(executed)
    return {
        'missing': missing,
        'listed': claimed,
        'rest': rest,
        'doc': doc,
        'disjoint': disjoint,
        'union_matches': union_matches,
    }


def _selector_line(kind: str, parts: dict) -> str:
    if kind == 'listed':
        names = []
        seen = set()
        for _pkg, tid in parts['listed']:
            name = tid.split(':', 1)[1]
            if name not in seen:
                seen.add(name)
                names.append(name)
        # Keep the written order even if a name matched several packages.
        ordered = [name for name in LISTED_TESTS if name in seen]
        return ' '.join(f'--test {name}' for name in ordered)
    flags: list[str] = []
    if any(tid == 'lib' for _pkg, tid in parts['rest']):
        flags.append('--lib')
    if any(tid.startswith('bin:') for _pkg, tid in parts['rest']):
        flags.append('--bins')
    examples = sorted({tid.split(':', 1)[1] for _pkg, tid in parts['rest'] if tid.startswith('example:')})
    tests = sorted({tid.split(':', 1)[1] for _pkg, tid in parts['rest'] if tid.startswith('test:')})
    for name in examples:
        flags.extend(['--example', name])
    for name in tests:
        flags.extend(['--test', name])
    return ' '.join(flags)


def main(argv: list[str]) -> int:
    if len(LISTED_TESTS) != len(set(LISTED_TESTS)):
        return _fail('duplicate name in the written list')
    parser = argparse.ArgumentParser(description='Selectors for the product-app CI shards')
    parser.add_argument('mode', choices=('listed', 'rest', 'check', 'report'))
    parser.add_argument('--exclude', action='append', default=[])
    parser.add_argument('--manifest-path', default='Cargo.toml')
    args = parser.parse_args(argv)
    manifest = Path(args.manifest_path)
    data = _metadata(manifest)
    if 'error' in data:
        return _fail(data['error'])
    executed, error = _executed(data, tuple(args.exclude))
    if error or executed is None:
        return _fail(error or 'no targets')
    parts = _split(executed)
    if args.mode == 'report':
        payload = {
            'missing': parts['missing'],
            'listed': [[pkg, tid] for pkg, tid in parts['listed']],
            'rest': [[pkg, tid] for pkg, tid in sorted(parts['rest'])],
            'doc': [[pkg, tid] for pkg, tid in sorted(parts['doc'])],
            'disjoint': parts['disjoint'],
            'union_matches': parts['union_matches'],
        }
        json.dump(payload, sys.stdout)
        sys.stdout.write('\n')
        return 0
    if args.mode == 'listed':
        if parts['missing']:
            return _fail('listed target is not an integration test: ' + ', '.join(parts['missing']))
        line = _selector_line('listed', parts)
        if not line:
            return _fail('listed selector line is empty')
        sys.stdout.write(line + '\n')
        return 0
    if args.mode == 'rest':
        line = _selector_line('rest', parts)
        if not line:
            return _fail('complement selector line is empty')
        sys.stdout.write(line + '\n')
        return 0
    if parts['missing'] or not parts['union_matches']:
        return _fail('shard sets do not partition today\'s cargo test command')
    return 0


if __name__ == '__main__':
    sys.exit(main(sys.argv[1:]))

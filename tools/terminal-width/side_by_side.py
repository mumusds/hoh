#!/usr/bin/env python3
"""Measure the four terminal-width paths at the same time.

``regenerate.py`` stays one path after another: its bytes are the measurer identity
(``regenerator_sha256``). This file is not part of that identity. Without
``--side-by-side`` the run is ``regenerate.py`` unchanged.
"""
from __future__ import annotations

import argparse
import importlib.util
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

sys.dont_write_bytecode = True

_SPEC = importlib.util.spec_from_file_location(
    'terminal_width_regenerate', Path(__file__).resolve().with_name('regenerate.py'))
regenerate = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(regenerate)

ROOT = regenerate.ROOT
FIXTURES = regenerate.FIXTURES
PATHS = regenerate.PATHS


def measure_argv(binary: Path, out: Path, path: str, slot_held: bool):
    command = [str(binary), 'measure', '--path', path, '--out', str(out / path)]
    if not slot_held:
        # One shared D4 hold per child. The parent, when it does not already hold the slot, holds that
        # slot once around all four so the children must not flock it again.
        command = [sys.executable, str(ROOT / 'scripts/product/m4measure'), 'shared', '--', *command]
    return command


class Child:
    def __init__(self, name: str, argv, child, log, started: float):
        self.name = name
        self.argv = [str(item) for item in argv]
        self.child = child
        self.log = log
        self.started = started
        self.code = None

    def close(self):
        if not self.log.closed:
            self.log.close()

    def record(self, out: Path, signals):
        regenerate.write(out / f'{self.name}.execution.json', {
            'argv': self.argv,
            'exit_code': self.code,
            'signals': list(signals),
            'elapsed_seconds_including_slot_wait': time.monotonic() - self.started,
        })


def start_child(binary: Path, out: Path, path: str, slot_held: bool, running) -> None:
    """Start one path. It joins `running` before anything else can fail, so run_four stops, reaps and records it."""
    argv = measure_argv(binary, out, path, slot_held)
    print(f'{path}: starting (log {out / (path + ".log")})', flush=True)
    log = (out / f'{path}.log').open('xb')
    try:
        child = subprocess.Popen(argv, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
    except Exception:
        log.close()
        raise
    running.append(Child(path, argv, child, log, time.monotonic()))
    kernel = Path(f'/proc/{child.pid}/stat').read_bytes().rsplit(b') ', 1)[1].split()[19].decode('ascii')
    regenerate.write(out / f'{path}.owner.json', {'pid': child.pid, 'start': kernel, 'process_group': child.pid})


def stop_running(children, out: Path):
    """SIGTERM each registered measurer so its own cleanup reaps sshd and tmux, then wait.

    No SIGKILL follows: it would orphan that sshd and tmux. The wait is bounded by the limit of the check that runs
    this file; when that limit kills the runner, README's "Recovery after SIGKILL" applies."""
    for proc in children:
        if proc.code is None and proc.child.poll() is None:
            try:
                regenerate.stop_child(proc.child, out, proc.name)
            except ValueError:
                # The measurer is still writing its owner record. The group is our own unreaped Popen's.
                os.killpg(proc.child.pid, signal.SIGTERM)
    for proc in children:
        if proc.code is None:
            proc.code = proc.child.wait()
            proc.close()


def run_four(binary: Path, out: Path, slot_held: bool):
    """Own all four children. One failure or a signal stops and reaps the others. Every report stays."""
    running = []
    signals = []

    def handle(signum, _frame):
        signals.append(signum)

    previous = {}
    failed = None
    try:
        for signum in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            previous[signum] = signal.signal(signum, handle)
        for path in PATHS:
            if signals:
                break
            start_child(binary, out, path, slot_held, running)
        pending = {proc.name: proc for proc in running}
        while pending and not signals and failed is None:
            for name, proc in list(pending.items()):
                code = proc.child.poll()
                if code is None:
                    continue
                proc.code = code
                proc.close()
                del pending[name]
                if code != 0:
                    failed = proc
            if failed is None and pending and not signals:
                time.sleep(0.05)
    finally:
        # A failed path, a signal or a start failure: stopped and reaped under the handlers above, so a further signal
        # cannot end this wait.
        stop_running(running, out)
        for proc in running:
            proc.record(out, signals)
        for signum, handler in previous.items():
            signal.signal(signum, handler)
    if signals:
        raise RuntimeError(f'interrupted by {signals}; the other paths were stopped and reaped')
    if failed is not None:
        raise RuntimeError(f'{failed.name}: exit {failed.code}, signals {signals}; '
                           f'see {out / (failed.name + ".log")}')
    return running


def finish_tables(out: Path, identity, built):
    reports = {}
    for path in PATHS:
        identity_path = out / path / 'identity.json'
        table = out / path / f'{path}.json'
        raw = out / path / 'raw' / f'{path}.jsonl.gz'
        if not identity_path.is_file() or not table.is_file() or not raw.is_file():
            raise RuntimeError(f'missing path: {path}')
        if regenerate.read(identity_path) != identity:
            raise RuntimeError(f'{path}: identity changed during regeneration')
        report = regenerate.read(out / path / 'run.json')
        if report.get('path') != path:
            raise RuntimeError(f'{path}: run.json is of path {report.get("path")!r}')
        if raw.stat().st_size == 0:
            raise RuntimeError(f'{path}: the raw report is empty')
        if regenerate.sha(raw) != report.get('raw_sha256'):
            raise RuntimeError(f"{path}: the raw report differs from run.json's raw_sha256")
        if report['items'] != built['counts']['items']:
            raise RuntimeError(f'{path}: did not measure the complete expanded corpus')
        os.rename(table, out / f'{path}.json')
        os.rename(raw, out / 'raw' / f'{path}.jsonl.gz')
        reports[path] = report
    regenerate.write(out / 'runs.json', reports)
    return reports


def hold_slot(slot: Path):
    fd = os.open(slot, os.O_RDWR | os.O_CREAT, 0o644)
    import fcntl
    fcntl.flock(fd, fcntl.LOCK_EX)
    return fd


def main(argv=None):
    argv = list(sys.argv[1:] if argv is None else argv)
    if '--side-by-side' not in argv:
        return regenerate.main(argv)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--binary', type=Path, default=ROOT / 'target/release/examples/terminal-width')
    parser.add_argument('--generate', action='store_true')
    parser.add_argument('--slot-held', action='store_true')
    parser.add_argument('--side-by-side', action='store_true')
    args = parser.parse_args(argv)
    out = args.out.resolve()
    if not regenerate.output_allowed(out):
        parser.error('output must be outside the checkout or beneath .hoh-dev/self-tests or .hoh-dev/evidence')
    slot_fd = None
    if not args.slot_held:
        slot_fd = hold_slot(regenerate.test_slot())
    try:
        out.mkdir()
        (out / 'raw').mkdir()
        binary = args.binary.resolve(strict=True)
        spec = importlib.util.spec_from_file_location('gen_corpus', ROOT / 'tools/terminal-width/gen_corpus.py')
        gen = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(gen)
        locked = gen.locked_data(ROOT)
        built = gen.build(locked)
        text = gen.render(built)
        (out / 'corpus.json').write_text(text, encoding='utf-8')
        committed = regenerate.read(FIXTURES / 'corpus.json')
        differences = gen.compare(gen.union(locked), committed)
        if any(differences.values()) or text != (FIXTURES / 'corpus.json').read_text(encoding='utf-8'):
            raise RuntimeError(f'corpus differs from locked data: {differences}')
        manifest = regenerate.read(FIXTURES / 'manifest.json')
        if manifest['corpus'] != gen.corpus_entry(ROOT, text, built['counts']['items']):
            raise RuntimeError('manifest corpus/generator identity differs')
        regenerate.invoke([binary, 'identity'], out, 'identity')
        identity = regenerate.read(out / 'identity.log')
        regenerate.write(out / 'identity.json', identity)
        platform = identity['platform']
        expected = FIXTURES / platform
        if not args.generate:
            registered = manifest.get('measurements', {}).get(platform)
            if registered is None:
                raise RuntimeError(f'missing committed platform: {platform}')
            if registered['identity'] != identity or regenerate.read(expected / 'identity.json') != identity:
                raise RuntimeError('version/configuration/corpus/measurer identity drift; no source file was rewritten')
            if set(registered['tables']) != set(PATHS):
                raise RuntimeError('manifest has a missing or extra path')
            for path in PATHS:
                if regenerate.sha(expected / f'{path}.json') != registered['tables'][path]['sha256']:
                    raise RuntimeError(f'committed {path} table differs from manifest digest')
        wall = time.monotonic()
        run_four(binary, out, args.slot_held)
        reports = finish_tables(out, identity, built)
        if not args.generate:
            regenerate.invoke([binary, 'compare', expected, out], out, 'compare')
        elapsed = time.monotonic() - wall
        parts = ' '.join(f"{path} {reports[path].get('elapsed_seconds', '?')}s" for path in PATHS)
        label = 'GENERATED (self-test only)' if args.generate else 'MATCH (self-test, not acceptance)'
        print(f'{label}: {out}', flush=True)
        print(f'side-by-side wall {elapsed:.3f}s {parts}', flush=True)
        return 0
    finally:
        if slot_fd is not None:
            os.close(slot_fd)


if __name__ == '__main__':
    try:
        sys.exit(main())
    except (OSError, ValueError, RuntimeError) as error:
        print(f'terminal-width regeneration: {error}', file=sys.stderr)
        sys.exit(1)

#!/usr/bin/env python3
"""Re-measure into a fresh evidence directory and compare without modifying any source fixture.

The default mode checks the committed platform. --generate produces an independently reviewable new dataset in
the output directory only. Both modes rebuild the corpus in memory from locked data and traverse every item.
The caller of a future tui-pty check may use --slot-held when its parent already holds the shared test slot.
"""
from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
FIXTURES = ROOT / 'tests/fixtures/terminal-width'
PATHS = ('direct', 'ssh', 'tmux', 'ssh-tmux')


def output_allowed(out: Path):
    out = out.resolve()
    evidence = (ROOT / '.hoh-dev/self-tests', ROOT / '.hoh-dev/evidence')
    return not out.is_relative_to(ROOT) or any(out != p and out.is_relative_to(p) for p in evidence)


def read(path: Path):
    return json.loads(path.read_text(encoding='utf-8'))


def write(path: Path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')


def sha(path: Path):
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def stop_child(child, out: Path, name: str):
    """Signal only the registered measurer so its raw compressor can finish before the wrappers exit."""
    try:
        owner = read(out / name / 'measurer.owner.json')
    except FileNotFoundError:
        # Still queued, or before the measurer creates any infrastructure. This is our Popen group.
        os.killpg(child.pid, signal.SIGTERM)
        return
    try:
        current = Path(f'/proc/{owner["pid"]}/stat').read_bytes().rsplit(b') ', 1)[1].split()[19].decode('ascii')
        if current == owner['start']:
            os.kill(owner['pid'], signal.SIGTERM)
    except ProcessLookupError:
        pass
    except FileNotFoundError:
        pass


def test_slot():
    """The machine test slot beside this checkout's Git common directory. A non-Git export has none: without
    --slot-held it must stop before creating any output, not after rebuilding the corpus (M4T07S4A-302)."""
    try:
        common = Path(subprocess.check_output(['git', 'rev-parse', '--path-format=absolute', '--git-common-dir'],
                                              cwd=ROOT, text=True).strip())
    except subprocess.CalledProcessError as error:
        raise RuntimeError(f'not a Git checkout (git rev-parse exited {error.returncode}): a non-Git export has no '
                           'machine test slot to queue for; run it under the registered slot with --slot-held') \
            from None
    return common.parent.parent / '.hoh-test-slot.lock'


def invoke(argv, out: Path, name: str):
    started = time.monotonic()
    print(f'{name}: starting (log {out / (name + ".log")})', flush=True)
    with (out / (name + '.log')).open('xb') as log:
        child = subprocess.Popen(argv, cwd=ROOT, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        kernel_start = Path(f'/proc/{child.pid}/stat').read_bytes().rsplit(b') ', 1)[1].split()[19].decode('ascii')
        write(out / (name + '.owner.json'), {'pid': child.pid, 'start': kernel_start, 'process_group': child.pid})
        previous = {}
        interrupted = []

        def stop(signum, _frame):
            interrupted.append(signum)
            # This process group was created by our Popen and its unreaped leader cannot have its PID reused.
            if child.poll() is None:
                stop_child(child, out, name)

        try:
            for signum in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
                previous[signum] = signal.signal(signum, stop)
            code = child.wait()
        finally:
            for signum, handler in previous.items():
                signal.signal(signum, handler)
    write(out / (name + '.execution.json'), {'argv': [str(x) for x in argv], 'exit_code': code,
                                            'signals': interrupted,
                                            'elapsed_seconds_including_slot_wait': time.monotonic() - started})
    if code or interrupted:
        raise RuntimeError(f'{name}: exit {code}, signals {interrupted}; see {out / (name + ".log")}')


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--out', type=Path, required=True)
    parser.add_argument('--binary', type=Path, default=ROOT / 'target/release/examples/terminal-width')
    parser.add_argument('--generate', action='store_true', help='produce new evidence only; do not claim a comparison')
    parser.add_argument('--slot-held', action='store_true', help='caller already holds the machine test slot')
    args = parser.parse_args(argv)
    out = args.out.resolve()
    if not output_allowed(out):
        parser.error('output must be outside the checkout or beneath .hoh-dev/self-tests or .hoh-dev/evidence')
    slot = None if args.slot_held else test_slot()
    out.mkdir()  # Exclusive: never resume by replacing a previous failed report.
    (out / 'raw').mkdir()
    binary = args.binary.resolve(strict=True)
    spec = importlib.util.spec_from_file_location('gen_corpus', ROOT / 'tools/terminal-width/gen_corpus.py')
    gen = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(gen)
    locked = gen.locked_data(ROOT)
    built = gen.build(locked)
    text = gen.render(built)
    (out / 'corpus.json').write_text(text, encoding='utf-8')
    committed_corpus = read(FIXTURES / 'corpus.json')
    differences = gen.compare(gen.union(locked), committed_corpus)
    if any(differences.values()) or text != (FIXTURES / 'corpus.json').read_text(encoding='utf-8'):
        raise RuntimeError(f'corpus differs from locked data: {differences}')
    manifest = read(FIXTURES / 'manifest.json')
    if manifest['corpus'] != gen.corpus_entry(ROOT, text, built['counts']['items']):
        raise RuntimeError('manifest corpus/generator identity differs')
    invoke([binary, 'identity'], out, 'identity')
    identity = read(out / 'identity.log')
    write(out / 'identity.json', identity)
    platform = identity['platform']
    expected = FIXTURES / platform
    if not args.generate:
        registered = manifest.get('measurements', {}).get(platform)
        if registered is None:
            raise RuntimeError(f'missing committed platform: {platform}')
        if registered['identity'] != identity or read(expected / 'identity.json') != identity:
            raise RuntimeError('version/configuration/corpus/measurer identity drift; no source file was rewritten')
        if set(registered['tables']) != set(PATHS):
            raise RuntimeError('manifest has a missing or extra path')
        for path in PATHS:
            if sha(expected / f'{path}.json') != registered['tables'][path]['sha256']:
                raise RuntimeError(f'committed {path} table differs from manifest digest')
    reports = {}
    for path in PATHS:
        command = [binary, 'measure', '--path', path, '--out', out / path]
        # One path per slot session, so other queued workers can run between paths. m4measure shared covers D4.
        if slot is not None:
            command = ['flock', slot, 'python3',
                       ROOT / 'scripts/product/m4measure', 'shared', '--', *command]
        invoke(command, out, path)
        if read(out / path / 'identity.json') != identity:
            raise RuntimeError(f'{path}: identity changed during regeneration')
        report = read(out / path / 'run.json')
        if report['items'] != built['counts']['items']:
            raise RuntimeError(f'{path}: did not measure the complete expanded corpus')
        reports[path] = report
        os.rename(out / path / f'{path}.json', out / f'{path}.json')
        os.rename(out / path / 'raw' / f'{path}.jsonl.gz', out / 'raw' / f'{path}.jsonl.gz')
    write(out / 'runs.json', reports)
    if not args.generate:
        invoke([binary, 'compare', expected, out], out, 'compare')
    print(f'{"GENERATED (self-test only)" if args.generate else "MATCH (self-test, not acceptance)"}: {out}', flush=True)
    return 0


if __name__ == '__main__':
    try:
        sys.exit(main())
    except (OSError, ValueError, RuntimeError) as error:
        print(f'terminal-width regeneration: {error}', file=sys.stderr)
        sys.exit(1)

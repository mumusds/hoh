"""ADR-042 F2 release_build and fixture_verify dispatch, inside the phase runner's registered scope.

Sibling slices supply backfill and measure. One registered private root holds this execution's builds, snapshot and
clones. It is removed by release-group teardown; the prebuilt fixture root is never registered. Build logs and the
verified manifest/record are retained inside the evidence directory before that teardown.
"""
from __future__ import annotations
import json
import os
from pathlib import Path
import signal
import subprocess
import tempfile

import client
import collect
import deadline
from fixture import build, disk, pin
import locks
import owned
import phases
import reference

GIT_S = 60   # one git read of the candidate checkout (HEAD, its tree, the pin's Cargo.lock)

REPO = Path(__file__).resolve().parents[3]
# D-R2-1 (ADR-042 decision 3): the measured hoh is built exactly as scripts/product/release-exe.sh builds the delivered
# binary, its cargo build arguments in an invocation of their own (plus --offline: the check has no network, and it
# changes no compilation input); the example in a separate one, so its dev-dependency features are not unified into hoh.
CANDIDATE_ARGV = ['cargo', 'build', '--workspace', '--release', '--locked', '--offline']
EXAMPLE_ARGV = ['cargo', 'build', '--release', '--locked', '--offline', '-p', 'hoh-app', '--example', 'm4_measure']


class Interrupted(BaseException):
    def __init__(self, sig):
        self.sig = sig


def root(evidence):
    """Return this execution's owned root, creating and registering it before any build or fixture copy."""
    state = Path(evidence) / 'm4/release-root.json'
    if state.exists():
        rec = collect.read_bound(evidence, state)
        path = Path(rec['path'])
        st = os.lstat(path)
        if path.is_symlink() or not path.is_dir() or (st.st_dev, st.st_ino) != (rec['dev'], rec['ino']):
            raise ValueError('release root changed identity')
        return path
    # Always the project disk parent (CR-028 §5.1, ADR-042 decision 3): never TMPDIR, /tmp or the candidate checkout.
    parent = disk.DISK_PARENT
    disk.on_disk(parent)
    path = Path(tempfile.mkdtemp(prefix='m4-release-' + collect.begin(evidence)['exec_id'] + '-', dir=parent))
    st = path.stat()
    try:
        response = client.from_env({'op': 'register', 'item': {'kind': 'root', 'path': str(path), 'group': 'release'}})
        if not response.get('ok'):
            raise ValueError(f'release root registration refused: {response}')
    except BaseException:
        # Nothing was placed in this newly created root; delete only this exact inode, never a path pattern.
        current = os.lstat(path)
        if (current.st_dev, current.st_ino) == (st.st_dev, st.st_ino):
            path.rmdir()
        raise
    collect.bound_json(evidence, state, {'path': str(path), 'dev': st.st_dev, 'ino': st.st_ino})
    return path


def regular(path):
    path = Path(path)
    if path.is_symlink() or not path.is_file():
        raise build.BuildError(f'candidate build left no regular {path}')
    return path


def build_release(repo, work, evidence):
    """Two builds, candidate then helper. The pinned old writer is read only as Git metadata, never rebuilt.

    The candidate is two cargo invocations in one target directory: the delivered binary's build (release-exe.sh's
    cargo arguments), whose hoh sha256 is recorded at once, then the example. The measured hoh's sha256 after both must
    equal that delivered-binary build's (D-R2-1)."""
    collect.begin(evidence)
    logs = Path(evidence) / 'm4/build-logs'
    logs.mkdir(parents=True)
    head = owned.check_output(['git', '-C', str(repo), 'rev-parse', 'HEAD'], text=True, timeout=GIT_S).strip()
    tree = owned.check_output(['git', '-C', str(repo), 'rev-parse', head + '^{tree}'], text=True, timeout=GIT_S).strip()
    pin_lock = owned.check_output(['git', '-C', str(repo), 'cat-file', 'blob', pin.COMMIT + ':Cargo.lock'], text=True,
                                  timeout=GIT_S)
    env = build.scrubbed_env(work / 'target-candidate')
    children = build.Children()
    try:
        release = Path(env['CARGO_TARGET_DIR']) / 'release'
        result = build.checked(children.run(CANDIDATE_ARGV, cwd=repo, env=env,
                                             stdout=logs / 'candidate.stdout', stderr=logs / 'candidate.stderr'),
                               'candidate release build')
        plain = build.sha256_file(regular(release / 'hoh'))
        example = build.checked(children.run(EXAMPLE_ARGV, cwd=repo, env=env,
                                              stdout=logs / 'example.stdout', stderr=logs / 'example.stderr'),
                                'example release build')
        binaries = {name: {'path': str(path), 'sha256': build.sha256_file(regular(path))}
                    for name, path in (('hoh', release / 'hoh'), ('m4_measure', release / 'examples/m4_measure'))}
        binaries['hoh']['plain_build_sha256'] = plain
        if binaries['hoh']['sha256'] != plain:
            raise build.BuildError(f"the measured hoh {binaries['hoh']['sha256']} is not the plain delivered-binary "
                                   f'build {plain} (release-exe.sh cargo arguments): the example build changed it')
        candidate = {'commit': head, 'tree': tree, 'argv': list(CANDIDATE_ARGV), 'example_argv': list(EXAMPLE_ARGV),
                     'env': env, 'binaries': binaries, 'elapsed_s': round(result['elapsed_s'] + example['elapsed_s'], 3),
                     'hoh_elapsed_s': result['elapsed_s'], 'example_elapsed_s': example['elapsed_s']}
        helper = build.build_helper(repo, head, work, logs, pin_lock, children)
        helper['tree'] = tree
        builds = {'candidate': candidate, 'helper': helper}
        collect.bound_json(evidence, Path(evidence) / 'm4/builds.json', {'builds': builds})
        return builds
    finally:
        children.stop_all()


def run(phase, environment, evidence, say, setup_only=False):
    lock_context = locks.verify_inherited(os.environ)
    ref = phases.reference(environment)
    missing = reference.fixture_missing(ref)
    if missing:
        say('REFERENCE_INCOMPLETE: ' + ', '.join(missing))
        return 1
    owned_root = root(evidence)   # not `owned`: that name is the owned module (M4T03R23-701's guard)
    if phase == 'release_build':
        build_release(REPO, owned_root, evidence)
        return 0
    if phase == 'fixture_verify':
        import fixture_verify
        source = Path(evidence) / 'm4/builds.json'
        builds = collect.read_bound(evidence, source)['builds'] if source.exists() else {}
        # Missing fixture is diagnosed even when there is no helper build: the manifest is step one.
        result = fixture_verify.verify(ref, owned_root, builds.get('helper', {}), evidence)
        say(result['detail'])
        return 0 if result['status'] == 'PASS' else 1
    if phase == 'backfill':
        import backfill
        # A feasibility run has no frozen backfill limit (C5-FIX3): the budget is the one its phase scope got.
        return backfill.release_phase(evidence, phases.current_limits(environment)['backfill'], say)
    if phase == 'measure':  # R2
        import measure
        return measure.run(evidence, say, setup_only, lock_context=lock_context)
    raise ValueError(f'{phase}: release workload is not delivered by F2 (sibling slice required)')


def entry(phase, environment, evidence, say, setup_only=False, leave=None):
    """The phase's exit code: 128 + the first signal once there is one, whatever `run` made of it. Its handler is installed outside
    the work, where nothing is raised (deadline.Handler), and a word that cannot be said changes nothing. `leave(ends, error)` is
    the command line's: it ends the process with the code of `ends()`, its handler still there. Any other caller has its own
    handlers back when this returns; a signal that comes between those stores is that caller's (DC-T10S2C Amendment 9)."""
    code, raised, heard = 1, None, deadline.Handler(Interrupted)

    def told(text, *of):
        try:
            say(text.format(*of))
        except Exception:  # noqa: BLE001 -- of this write alone; the code is not 0 where something is said here
            pass

    def ends():
        return code if heard.first is None else 128 + heard.first
    with heard:
        try:
            code = heard.work(lambda: run(phase, environment, evidence, say, setup_only))
        except Interrupted as exc:
            heard.first = heard.first or exc.sig
        except BaseException as exc:  # noqa: BLE001 -- raised again below, unless a signal is the reason of the end
            told('RELEASE_FAILED: {}', exc)
            if not isinstance(exc, (OSError, ValueError, KeyError, build.BuildError, disk.DiskError, collect.CollectError,
                                    client.GuardianError, locks.InheritError, phases.LimitsError, subprocess.SubprocessError)):
                raised = exc
        if heard.first is not None:
            told('RELEASE_INTERRUPTED: {}; registered objects go to teardown', signal.Signals(heard.first).name)
        if leave is not None:
            leave(ends, raised)
    if raised is not None and heard.first is None:
        raise raised
    return ends()

"""The preparation command of the prebuilt M4 fixture (docs/adr/ADR-042.md decision 3 "准备命令"; CR-042 decision 1).

    python3 scripts/product/m4measure/fixture/prepare.py --root <R> --work <W>/build [--params JSON]

Run only by its wrapper (`python3 scripts/product/m4measure fixture-prepare --out <W> --root <R>`), in the wrapper's
transient scope. It builds the old-schema producer (the pin, `git archive`) with the fixture driver copied in and the
m4-sqlite helper, each in a scrubbed `env -i` environment under <W>/build; runs the driver into <R>/project; reads the
closed store back with the helper (immutable, the same command fixture_verify runs) and checks the readback against the
parameters; writes the per-object list, the build record and the full file list; deletes <W>/build; and writes
<R>/manifest.json last and atomically. Any failure exits non-zero without a manifest, so a failed or interrupted root
can never be accepted.

- Preflight (any failure exits non-zero before <R> is made): <R> does not exist; <R>'s parent and <W> are on the
  project disk (disk.py); the command runs in the scope its wrapper recorded in <W>/wrapper.json (scope name, its own
  cgroup and that cgroup's inode, the wrapper alive as recorded); the fixture identity files (every tracked file under
  fixture/ and sqlite-helper/) have no uncommitted change and equal HEAD's blobs byte for byte.
- Parameters default to the full fixture (DEFAULT, the locked AC-064-01 scale); `--params` (tests only) changes runs,
  iterations, events, objects or object bytes, and the manifest says what was used.
- Children: every child is waited for (build.Children); SIGTERM, SIGINT and SIGHUP end the command through an
  exception that first ends and waits for the running child. From the manifest's write on those signals are blocked,
  so a signal cannot turn a written manifest into a non-zero exit.

Standard library and this directory's modules only.
"""
from __future__ import annotations
import sys

sys.dont_write_bytecode = True

import argparse, hashlib, json, os, re, shutil, signal, stat, subprocess, time  # noqa: E402
from pathlib import Path  # noqa: E402
import build, disk  # noqa: E402
import pin  # noqa: E402

PIN = {'commit': pin.COMMIT, 'tree': pin.TREE, 'sql_002_sha256': pin.SQL_002_SHA256,
       'cargo_lock_sha256': pin.CARGO_LOCK_SHA256}
REPO = disk.REPO
IDENTITY_DIRS = ('scripts/product/m4measure/fixture', 'scripts/product/m4measure/sqlite-helper')
DRIVER = 'scripts/product/m4measure/fixture/m4_fixture.rs'
PIN_FILES = {'contracts/sql/002_spec_drafting.sql': 'sql_002_sha256', 'Cargo.lock': 'cargo_lock_sha256'}
OLD_ARGV = ('cargo', 'build', '--release', '--locked', '--offline', '-p', 'hoh-app', '--bin', 'hoh',
            '--example', 'm4_fixture')
# The full fixture (AC-064-01; CR-028 §5.1 CR28D-301): runs x iterations, events, objects of object_bytes, and the
# batch bounds (the driver's own constants: not parameters).
DEFAULT = {'runs': 100, 'iterations': 10, 'events': 1_000_000, 'objects': 10_000, 'object_bytes': 16384,
           'batch_rows': 500, 'batch_bytes': 1_048_576}
PARAMS = ('runs', 'iterations', 'events', 'objects', 'object_bytes')
TERMINAL_RUNS = {'COMPLETED', 'FAILED', 'CANCELLED', 'INCOMPLETE'}
ENDED_ATTEMPTS = {'SETTLED', 'FAILED', 'CANCELLED'}
EXEC_ENV = 'HOH_M4_PREPARE_EXEC_ID'
OUT_ENV = 'HOH_M4_PREPARE_OUT'
DB = Path('project/.hoh/state.db')
OBJECTS = Path('project/.hoh/objects')


class PrepareError(Exception):
    """The preparation cannot go on: the command exits non-zero and writes no manifest."""


class Interrupted(BaseException):
    """SIGTERM, SIGINT or SIGHUP: raised in the main thread so the running child is ended and waited for first."""

    def __init__(self, sig: int):
        super().__init__(signal.Signals(sig).name)
        self.sig = sig


def on_signal(sig, _frame):
    raise Interrupted(sig)


def git(*args: str, text: bool = True):
    r = subprocess.run(['git', '-C', str(REPO), *args], capture_output=True, text=text, timeout=build.GIT_S)
    if r.returncode != 0:
        raise PrepareError(f'git {" ".join(args)}: exit {r.returncode}: {r.stderr if text else r.stderr.decode()}')
    return r.stdout


def parse_params(text: str | None) -> dict:
    params = dict(DEFAULT)
    if text is None:
        return params
    try:
        given = json.loads(text)
    except ValueError as exc:
        raise PrepareError(f'--params: not JSON ({exc})') from None
    if not isinstance(given, dict) or not set(given) <= set(PARAMS):
        raise PrepareError(f'--params: an object of {list(PARAMS)}')
    for k, v in given.items():
        if type(v) is not int or v < 1:
            raise PrepareError(f'--params: {k} must be a positive integer')
    params.update(given)
    return params


def check_scope(work: Path) -> dict:
    """This process runs in the scope its wrapper recorded (M4T03R-702): the scope name of the exec id it was given,
    its own cgroup and that directory's inode as recorded, and the recorded wrapper still alive as itself."""
    exec_id, out = os.environ.get(EXEC_ENV), os.environ.get(OUT_ENV)
    if not exec_id or not out:
        raise PrepareError(f'{EXEC_ENV}/{OUT_ENV} missing: the command runs only under its wrapper '
                           f'(python3 scripts/product/m4measure fixture-prepare)')
    if Path(out).resolve() != work.parent:
        raise PrepareError(f'--work {work} is not <W>/build of the wrapper\'s W {out}')
    try:
        rec = json.loads((work.parent / 'wrapper.json').read_text())
        scope, wrapper = rec['scope'], rec['wrapper']
    except (OSError, ValueError, KeyError, TypeError) as exc:
        raise PrepareError(f'{work.parent / "wrapper.json"}: no identity record ({exc})') from None
    if rec.get('exec_id') != exec_id or scope.get('name') != f'hoh-m4-prepare-{exec_id}.scope':
        raise PrepareError(f'the recorded scope {scope.get("name")} is not hoh-m4-prepare-{exec_id}.scope')
    mine = next((line[3:] for line in Path('/proc/self/cgroup').read_text().splitlines() if line.startswith('0::')),
                None)
    if mine != scope.get('cgroup'):
        raise PrepareError(f'this process is in cgroup {mine}, not the recorded scope {scope.get("cgroup")}')
    st = os.stat(f'/sys/fs/cgroup{mine}')
    if (st.st_dev, st.st_ino) != (scope.get('dev'), scope.get('ino')):
        raise PrepareError(f'the scope cgroup {mine} is inode {st.st_dev}:{st.st_ino}, recorded '
                           f'{scope.get("dev")}:{scope.get("ino")}')
    try:
        with open(f'/proc/{int(wrapper["pid"])}/stat', 'rb') as f:
            alive = f.read().rsplit(b')', 1)[1].split()[19].decode('ascii') == str(wrapper['start'])
    except (OSError, IndexError, ValueError, KeyError):
        alive = False
    if not alive:
        raise PrepareError(f'the recorded wrapper {wrapper.get("pid")} is not running')
    return {'exec_id': exec_id, 'scope': scope['name'], 'cgroup': mine, 'dev': st.st_dev, 'ino': st.st_ino,
            'invocation_id': scope.get('invocation_id'), 'wrapper': wrapper}


def identity_files() -> dict:
    """HEAD and the fixture identity file set: every tracked file under IDENTITY_DIRS, unchanged against HEAD (no
    status line, its bytes HEAD's blob), each with its sha256."""
    head = git('rev-parse', 'HEAD').strip()
    dirty = git('status', '--porcelain', '--untracked-files=all', '--', *IDENTITY_DIRS)
    if dirty.strip():
        raise PrepareError(f'the fixture identity files have uncommitted changes:\n{dirty.rstrip()}')
    listing = git('ls-tree', '-r', '-z', 'HEAD', '--', *IDENTITY_DIRS, text=False)
    files = []
    for entry in listing.split(b'\0'):
        if not entry:
            continue
        meta, path = entry.split(b'\t', 1)
        mode, kind, blob = meta.decode().split()
        path = path.decode()
        if kind != 'blob' or mode not in ('100644', '100755'):
            raise PrepareError(f'{path}: a {kind} of mode {mode}, not a regular file')
        content = git('cat-file', 'blob', blob, text=False)
        local = REPO / path
        if local.is_symlink() or not local.is_file() or local.read_bytes() != content:
            raise PrepareError(f'{path}: differs from HEAD\'s blob')
        files.append({'path': path, 'sha256': hashlib.sha256(content).hexdigest(), 'bytes': len(content)})
    tracked = set(git('ls-files', '--', *IDENTITY_DIRS).split())
    if tracked != {f['path'] for f in files}:
        raise PrepareError(f'the index and HEAD list other identity files: {sorted(tracked ^ {f["path"] for f in files})}')
    if not files:
        raise PrepareError('no fixture identity file')
    return {'commit': head, 'files': sorted(files, key=lambda f: f['path'])}


def preflight(root: Path, work: Path) -> dict:
    if os.path.lexists(root):
        raise PrepareError(f'--root {root} exists: a fixture root is made new, never reused')
    parent = root.parent
    if parent.is_symlink() or not parent.is_dir():
        raise PrepareError(f'{parent}: the fixture root\'s parent must be an existing directory (not a link)')
    try:
        disks = {'root_parent': disk.on_disk(parent), 'work': disk.on_disk(work.parent)}
    except disk.DiskError as exc:
        raise PrepareError(str(exc)) from None
    if os.path.lexists(work):
        raise PrepareError(f'--work {work} exists: the build directory is made new')
    scope = check_scope(work)
    return {'disks': disks, 'scope': scope, 'self': identity_files()}


def unpack(children: build.Children, work: Path, logs: Path) -> dict:
    """The pin's tree by `git archive`, its tree id recomputed from the unpacked files, its pinned files' sha256."""
    old, archive, index = work / 'old', work / 'old.tar', work / 'old.git'
    old.mkdir()
    build.checked(children.run(['git', '-C', REPO, 'archive', '--format=tar', '-o', archive, PIN['commit']],
                               stdout=logs / 'unpack-archive.stdout', stderr=logs / 'unpack-archive.stderr'),
                  'git archive')
    build.checked(children.run(['tar', '-x', '-f', archive, '-C', old], stdout=logs / 'unpack-tar.stdout',
                               stderr=logs / 'unpack-tar.stderr'), 'tar -x')
    archive.unlink()
    tree_of = ['git', f'--git-dir={index}', f'--work-tree={old}']
    build.checked(children.run(['git', 'init', '--quiet', '--bare', index], stdout=logs / 'unpack-tree.stdout',
                               stderr=logs / 'unpack-tree.stderr'), 'git init')
    build.checked(children.run([*tree_of, 'add', '--all', '--force', '.'], cwd=old,
                               stdout=logs / 'unpack-add.stdout', stderr=logs / 'unpack-add.stderr'), 'git add')
    row = build.checked(children.run([*tree_of, 'write-tree'], cwd=old, stdout=logs / 'unpack-write-tree.stdout',
                                     stderr=logs / 'unpack-write-tree.stderr'), 'git write-tree')
    tree = Path(row['stdout']).read_text().strip()
    if tree != PIN['tree']:
        raise PrepareError(f'the unpacked tree is {tree}, not the pin\'s {PIN["tree"]}')
    shutil.rmtree(index)
    pinned = {}
    for rel, key in PIN_FILES.items():
        path = old / rel
        if path.is_symlink() or not path.is_file():
            raise PrepareError(f'{rel}: not a regular file of the unpacked tree')
        pinned[rel] = build.sha256_file(path)
        if pinned[rel] != PIN[key]:
            raise PrepareError(f'{rel}: sha256 {pinned[rel]} differs from the pin\'s {key} {PIN[key]}')
    return {'commit': PIN['commit'], 'tree': tree, 'files': pinned}


def build_old(children: build.Children, work: Path, logs: Path, commit: str) -> dict:
    """The pin's tree with the fixture driver of commit `commit` (its blob, not the working file) as an example."""
    old = work / 'old'
    example = old / 'crates/hoh-app/examples/m4_fixture.rs'
    example.parent.mkdir(exist_ok=True)
    example.write_bytes(git('show', f'{commit}:{DRIVER}', text=False))
    env = build.scrubbed_env(work / 'target-old')
    row = build.checked(children.run(list(OLD_ARGV), cwd=old, env=env, stdout=logs / 'build-old.stdout',
                                     stderr=logs / 'build-old.stderr'), 'old tree build')
    out = Path(env['CARGO_TARGET_DIR']) / 'release'
    return {'argv': list(OLD_ARGV), 'cwd': 'old', 'env': env, 'driver': {'path': DRIVER, 'copied_to':
            'crates/hoh-app/examples/m4_fixture.rs', 'sha256': build.sha256_file(example)},
            'hoh': out / 'hoh', 'm4_fixture': out / 'examples/m4_fixture', 'elapsed_s': row['elapsed_s']}


def toolchain(children: build.Children, work: Path, logs: Path) -> dict:
    """rustc -vV and cargo -V in a directory holding only the pin's rust-toolchain.toml and in the helper's, the same
    scrubbed environment; cc as `command -v` resolves it on that PATH (its real path) and its --version."""
    pin_dir = work / 'toolchain-pin'
    pin_dir.mkdir()
    (pin_dir / 'rust-toolchain.toml').write_bytes(git('show', f'{PIN["commit"]}:rust-toolchain.toml', text=False))
    env = build.scrubbed_env(work / 'target-toolchain')
    out: dict = {'env': env}
    for name, where in (('pin', pin_dir), ('helper', work / 'helper')):
        for tool, argv in (('rustc', ['rustc', '-vV']), ('cargo', ['cargo', '-V'])):
            row = build.checked(children.run(argv, cwd=where, env=env, stdout=logs / f'toolchain-{name}-{tool}.stdout',
                                             stderr=logs / f'toolchain-{name}-{tool}.stderr'), f'{tool} ({name})')
            out[f'{name}_{tool}'] = Path(row['stdout']).read_text()
    cc = shutil.which('cc', path=env['PATH'])
    if cc is None:
        raise PrepareError('no cc on the build PATH')
    row = build.checked(children.run([cc, '--version'], env=env, stdout=logs / 'toolchain-cc.stdout',
                                     stderr=logs / 'toolchain-cc.stderr'), 'cc --version')
    out['cc'] = {'command_v': cc, 'realpath': os.path.realpath(cc), 'version': Path(row['stdout']).read_text()}
    return out


def batches(path: Path) -> tuple[list[dict], dict]:
    """The driver's batch report: its call lines and its last line's PRAGMAs."""
    calls, pragmas = [], None
    for n, line in enumerate(path.read_text().splitlines(), 1):
        row = json.loads(line)
        if 'pragmas' in row:
            if pragmas is not None or set(row) != {'pragmas'}:
                raise PrepareError(f'{path}:{n}: a second or malformed pragmas line')
            pragmas = row['pragmas']
            continue
        if pragmas is not None:
            raise PrepareError(f'{path}:{n}: a call after the pragmas line')
        if set(row) != {'call', 'before', 'after', 'fixture_rows', 'fixture_bytes'} or \
                not all(type(row[k]) is int and row[k] >= 0 for k in ('before', 'after', 'fixture_rows',
                                                                      'fixture_bytes')):
            raise PrepareError(f'{path}:{n}: not a call line')
        calls.append(row)
    if pragmas is None:
        raise PrepareError(f'{path}: no pragmas line')
    return calls, pragmas


def created_names(sql: str) -> set:
    """The tables, indexes, views and triggers a migration creates."""
    return set(re.findall(r'\bCREATE\s+(?:UNIQUE\s+)?(?:TABLE|INDEX|VIEW|TRIGGER)\s+(?:IF\s+NOT\s+EXISTS\s+)?(\w+)',
                          sql, flags=re.I))


def check(rb: dict, params: dict, calls: list[dict], pragmas: dict, objects: list[dict], commit: str) -> list[str]:
    """The readback against this run's parameters, by the conditions fixture_verify's step 5 lists (its own,
    separate code checks them again at every check): an empty list when the fixture is as it must be."""
    bad: list[str] = []

    def need(ok: bool, what: str) -> None:
        if not ok:
            bad.append(what)
    runs, iters = params['runs'], params['iterations']
    need(rb.get('header') == {'write_version': 2, 'read_version': 2}, f'header bytes 18/19 {rb.get("header")}, not 2/2')
    need(rb.get('user_version') == 2, f'user_version {rb.get("user_version")}')
    forbidden = created_names(git('show', f'{commit}:contracts/sql/003_ui_observability.sql'))
    present = sorted({row[1] for row in rb.get('schema', [])} & forbidden)
    need(not present, f'003 objects: {present}')
    tables = rb.get('tables', {})
    run_states = rb.get('runs_by_state', {})
    need(sum(run_states.values()) == runs and tables.get('runs') == runs, f'runs {run_states}, not {runs}')
    need(set(run_states) <= TERMINAL_RUNS, f'runs not terminal: {run_states}')
    tasks = rb.get('tasks_by_run_state') or {}
    need(bool(tasks) and all(k.split('/')[0] in TERMINAL_RUNS for k in tasks), f'tasks of a live run: {tasks}')
    need(set(rb.get('attempts_by_state', {})) <= ENDED_ATTEMPTS, f'unended attempts: {rb.get("attempts_by_state")}')
    need(set(rb.get('effects_by_state', {})) <= {'COMMITTED'}, f'effects {rb.get("effects_by_state")}')
    iterations = rb.get('iterations', [])
    per_run: dict = {}
    for run_id, number, candidate, verdict, start, close, iteration_id in iterations:
        per_run.setdefault(run_id, []).append(number)
        need(verdict == 'repair' and iteration_id is not None and candidate is not None,
             f'iteration {run_id}/{number}: {verdict} {iteration_id}')
        need(isinstance(start, int) and isinstance(close, int) and close > start,
             f'iteration {run_id}/{number}: start {start}, close {close}')
    need(len(per_run) == runs and all(sorted(v) == list(range(1, iters + 1)) for v in per_run.values()),
         f'iterations per run: {per_run}')
    need(tables.get('iterations') == runs * iters and not rb.get('iteration_rows_unclosed'),
         f'iteration rows {tables.get("iterations")}, unclosed {rb.get("iteration_rows_unclosed")}')
    need(rb.get('events_by_kind', {}).get('plan.imported') == runs, 'plan.imported per run')
    need(tables.get('events', 0) >= params['events'] and rb.get('max_seq', 0) >= params['events']
         and rb.get('events_sequence') == rb.get('max_seq'), f'events {tables.get("events")}, max seq {rb.get("max_seq")}')
    specs = rb.get('specs', [])
    approved = [json.loads(p) for _s, _r, p in rb.get('spec_changes', []) if json.loads(p).get('cause') == 'approved']
    need(len(specs) == 1 and len(approved) == 1 and approved[0].get('spec_id') == specs[0][0]
         and approved[0].get('spec_sha256') == specs[0][1], f'specification {specs} approved {approved}')
    # Each fixture event rides an ended attempt's end (one write call's range holds the attempt's last move and all
    # its fixture events) inside the iteration of the candidate the attempt froze or reported on.
    ranges = [(c['before'], c['after']) for c in calls]
    windows = {cand: (start, close) for _r, _n, cand, _v, start, close, _i in iterations}

    def call_of(seq: int):
        return next((r for r in ranges if r[0] < seq <= r[1]), None)
    fixture_rows = 0
    for attempt, _role, _run, state, rows, _bytes, first, last, ended, ended_to, cand in rb.get('fixture_attempts', []):
        fixture_rows += rows
        window = windows.get(cand)
        need(state in ENDED_ATTEMPTS and ended_to in ENDED_ATTEMPTS, f'{attempt}: {state}/{ended_to}')
        need(window is not None and window[0] < first and last <= window[1], f'{attempt}: events {first}..{last} '
             f'outside its iteration {window}')
        call = call_of(first)
        need(call is not None and call == call_of(last) and call == call_of(ended),
             f'{attempt}: events {first}..{last} and its end {ended} not in one write call')
    need(fixture_rows == rb.get('events_by_kind', {}).get('adapter.item', 0), 'fixture events by attempt')
    # Objects: registered, of their size, referenced, each file present with its sha256; the old store's resource
    # bundle is the one file without a row.
    by_bytes = rb.get('artifacts_by_bytes', {})
    need(by_bytes.get(str(params['object_bytes'])) == params['objects'],
         f'{by_bytes.get(str(params["object_bytes"]))} objects of {params["object_bytes"]} bytes, not {params["objects"]}')
    refs = rb.get('references', {})
    need(not refs.get('dangling') and str(params['object_bytes']) not in refs.get('unreferenced_by_bytes', {}),
         f'references {refs}')
    obj = rb.get('objects', {})
    need(not obj.get('mismatched') and not obj.get('missing') and len(obj.get('unregistered', [])) == 1,
         f'object files: mismatched {obj.get("mismatched")}, missing {obj.get("missing")}, unregistered '
         f'{obj.get("unregistered")}')
    lines = sorted(f'{o["path"]} {o["bytes"]} {o["sha256"]}\n' for o in objects)
    need(hashlib.sha256(''.join(lines).encode()).hexdigest() == obj.get('digest') and obj.get('files') == len(objects),
         'the helper\'s object digest differs from the per-object list')
    # Batches: the ranges follow each other from 0 to the largest seq; recomputed rows equal each range's width and
    # the fixture's own rows and bytes equal the report's; at most 500 rows and 1 MiB.
    recomputed = rb.get('ranges', [])
    need(len(recomputed) == len(calls), 'one recomputed range per call')
    need(bool(calls) and calls[0]['before'] == 0 and calls[-1]['after'] == rb.get('max_seq')
         and all(a['after'] == b['before'] for a, b in zip(calls, calls[1:])), 'the ranges do not cover 1..max_seq')
    for c, r in zip(calls, recomputed):
        before, after, rows, nbytes, frows, fbytes = r[:6]
        need((before, after) == (c['before'], c['after']) and rows == after - before
             and (frows, fbytes) == (c['fixture_rows'], c['fixture_bytes']), f'range {c} recomputed {r}')
        need(rows <= params['batch_rows'] and nbytes <= params['batch_bytes'], f'range {c} too large: {r}')
    need(pragmas.get('journal_mode') == 'wal' and pragmas.get('synchronous') == 2 and pragmas.get('foreign_keys') == 1,
         f'pragmas {pragmas}')
    return bad


def object_list(root: Path) -> list[dict]:
    """Every object file (relative to the project) with its bytes and sha256, and whether an artifact row names it."""
    base = root / 'project'
    out = []
    for path in sorted((root / OBJECTS).rglob('*')):
        if path.is_symlink() or (not path.is_file() and not path.is_dir()):
            raise PrepareError(f'{path}: not a regular file')
        if path.is_file():
            out.append({'path': str(path.relative_to(base)), 'bytes': path.stat().st_size,
                        'sha256': build.sha256_file(path)})
    return out


def file_list(root: Path) -> list[dict]:
    """Every regular file under the root but the manifest (relative path, bytes, sha256), by path; any other kind of
    file, or a link, refuses."""
    out = []
    for dirpath, dirs, files in os.walk(root):
        for name in sorted(dirs + files):
            path = Path(dirpath) / name
            st = os.lstat(path)
            if stat.S_ISDIR(st.st_mode):
                continue
            if not stat.S_ISREG(st.st_mode):
                raise PrepareError(f'{path}: not a regular file')
            rel = str(path.relative_to(root))
            if rel != 'manifest.json':
                out.append({'path': rel, 'bytes': st.st_size, 'sha256': build.sha256_file(path)})
    return sorted(out, key=lambda f: f['path'])


def run(root: Path, work: Path, params: dict, say) -> int:
    t0 = time.monotonic()
    started = time.time()
    pre = preflight(root, work)
    os.mkdir(root, 0o700)
    os.mkdir(work, 0o700)
    for sub in ('bin', 'logs', 'report', 'build', 'project'):
        (root / sub).mkdir()
    logs = root / 'logs'
    children = build.Children()
    pin = unpack(children, work, logs)
    commit = pre['self']['commit']
    old = build_old(children, work, logs, commit)
    pin_lock = (work / 'old' / 'Cargo.lock').read_text()
    helper = build.build_helper(REPO, commit, work, logs, pin_lock, children)
    built = {f['path']: f['sha256'] for f in pre['self']['files']}
    if any(built.get(c['path']) != c['sha256'] for c in helper['copied']) or \
            built.get(DRIVER) != old['driver']['sha256']:
        raise PrepareError('the files built differ from the identity files recorded at the preflight')
    tools = toolchain(children, work, logs)
    binaries = {}
    for name, src in (('hoh', old.pop('hoh')), ('m4_fixture', old.pop('m4_fixture')),
                      ('m4-sqlite', Path(helper['binary']))):
        dest = root / 'bin' / name
        shutil.copyfile(src, dest)
        os.chmod(dest, 0o555)
        binaries[name] = {'path': f'bin/{name}', 'sha256': build.sha256_file(dest)}
    if binaries['m4-sqlite']['sha256'] != helper['sha256']:
        raise PrepareError('the copied helper differs from the built one')
    binaries['hoh'].update(argv=old['argv'])
    binaries['m4_fixture'].update(argv=old['argv'])
    binaries['m4-sqlite'].update(argv=helper['argv'], sqlite_version=helper['sqlite_version'],
                                 sqlite_sourceid=helper['sqlite_sourceid'])
    # The fixture, by the old writer.
    driver_env = {'PATH': os.environ['PATH'], 'HOME': os.environ['HOME']}
    report = root / 'report' / 'batches.jsonl'
    argv = [root / 'bin/m4_fixture', 'build', '--project', root / 'project', '--hoh', root / 'bin/hoh',
            '--runs', params['runs'], '--iterations', params['iterations'], '--events', params['events'],
            '--objects', params['objects'], '--object-bytes', params['object_bytes'], '--batches', report]
    t_build = time.monotonic()
    fixture_row = build.checked(children.run(argv, cwd=root / 'project', env=driver_env,
                                             stdout=logs / 'fixture.stdout', stderr=logs / 'fixture.stderr'),
                                'the fixture driver')
    fixture_s = round(time.monotonic() - t_build, 3)
    try:
        driver_report = json.loads(Path(fixture_row['stdout']).read_text().strip().splitlines()[-1])
    except (ValueError, IndexError) as exc:
        raise PrepareError(f'the fixture driver printed no JSON report ({exc})') from None
    leftovers = sorted(p.name for p in (root / DB).parent.iterdir() if re.fullmatch(r'state\.db-.+', p.name))
    if leftovers:
        raise PrepareError(f'the old store was not closed cleanly: {leftovers}')
    calls, pragmas = batches(report)
    ranges = root / 'report' / 'ranges.txt'
    ranges.write_text(''.join(f'{c["before"]} {c["after"]}\n' for c in calls))
    rb_row = build.checked(children.run([root / 'bin/m4-sqlite', 'readback', '--fixture', '--immutable', root / DB,
                                         '--ranges', ranges, '--objects', root / OBJECTS],
                                        stdout=logs / 'readback.stdout', stderr=logs / 'readback.stderr'),
                           'the readback')
    readback = json.loads(Path(rb_row['stdout']).read_text())
    objects = object_list(root)
    registered = {row[0] for row in readback['objects'].get('unregistered', [])}
    with open(root / 'objects.jsonl', 'x', encoding='utf-8') as f:
        for o in objects:
            f.write(json.dumps({**o, 'registered': o['path'] not in registered}) + '\n')
    problems = check(readback, params, calls, pragmas, objects, commit)
    if problems:
        raise PrepareError('the readback does not hold: ' + '; '.join(problems[:20]))
    if children.live:
        raise PrepareError(f'children still running: {sorted(children.live)}')
    record = {'schema_version': '1', 'self': pre['self'], 'scope': pre['scope'], 'disks': pre['disks'],
              'toolchain': tools, 'pin': pin,
              'builds': {'old': {k: v for k, v in old.items()}, 'helper': {k: v for k, v in helper.items()
                                                                          if k != 'binary'}},
              'fixture': {'argv': [str(a) for a in argv], 'env': driver_env, 'elapsed_s': fixture_s,
                          'driver_total_s': driver_report.get('total_s'), 'watermark': driver_report.get('watermark')},
              'children': children.started,
              'logs': [{'path': f'{d}/{p.name}', 'sha256': build.sha256_file(p)}
                       for d in ('logs', 'report') for p in sorted((root / d).iterdir())]}
    (root / 'build' / 'record.json').write_text(json.dumps(record, indent=1, default=str) + '\n')
    # Write-out (M4T03R-703): children reaped (all were waited for), the build directory deleted, every file 0444,
    # then the list, then the manifest last with the signals blocked.
    shutil.rmtree(work)
    if os.path.lexists(work):
        raise PrepareError(f'{work} could not be deleted')
    for dirpath, _dirs, files in os.walk(root):
        for name in files:
            os.chmod(Path(dirpath) / name, 0o444)
    files = file_list(root)
    max_rows = max((r[2] for r in readback['ranges']), default=0)
    max_bytes = max((r[3] for r in readback['ranges']), default=0)
    manifest = {'schema_version': '1', 'pin': {'commit': PIN['commit'], 'tree': pin['tree'],
                                               'sql_002_sha256': PIN['sql_002_sha256'],
                                               'cargo_lock_sha256': PIN['cargo_lock_sha256']},
                'binaries': binaries, 'build_record': record, 'params': params, 'files': files, 'readback': readback,
                'elapsed_seconds': round(time.monotonic() - t0, 3), 'started_wall': started,
                'batches': {'max_rows': max_rows, 'max_bytes': max_bytes, 'calls': len(calls), 'pragmas': pragmas}}
    body = (json.dumps(manifest, indent=1, sort_keys=True) + '\n').encode()
    signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGTERM, signal.SIGINT, signal.SIGHUP})
    tmp = root / 'manifest.json.tmp'
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o444)
    try:
        os.write(fd, body)
        os.fsync(fd)
    finally:
        os.close(fd)
    os.rename(tmp, root / 'manifest.json')
    dfd = os.open(root, os.O_RDONLY | os.O_DIRECTORY)
    try:
        os.fsync(dfd)
    finally:
        os.close(dfd)
    print(json.dumps({'manifest': str(root / 'manifest.json'), 'sha256': hashlib.sha256(body).hexdigest()}))
    return 0


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(prog='prepare.py', description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument('--root', required=True, help='the new fixture root (it must not exist)')
    p.add_argument('--work', required=True, help='<W>/build of the wrapper\'s work directory (it must not exist)')
    p.add_argument('--params', help='tests only: a JSON object changing runs, iterations, events, objects, object_bytes')
    a = p.parse_args(argv)

    def say(text: str) -> None:
        print(f'prepare: {text}', file=sys.stderr, flush=True)
    for s in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(s, on_signal)
    try:
        params = parse_params(a.params)
        return run(Path(os.path.abspath(a.root)), Path(os.path.abspath(a.work)), params, say)
    except (PrepareError, build.BuildError, OSError, ValueError, subprocess.SubprocessError) as exc:
        say(f'FAIL: {type(exc).__name__}: {exc}; no manifest is written')
        return 1
    except Interrupted as exc:
        say(f'interrupted by {exc}: children ended and waited for; no manifest is written')
        return 128 + exc.sig


if __name__ == '__main__':
    sys.exit(main())

"""CR-042 / ADR-042 decision 3: verify a prebuilt fixture through one private immutable snapshot.

Seven recorded steps, independent scale/shape assertions, two backup clones, and closing hashes. Only verify's
function arguments admit small expected constants or step callbacks; the release entry passes neither. The source
root is never registered for cleanup, written, or opened as a database. Every discrepancy is FAIL, never SKIPPED.
"""
from __future__ import annotations
from bisect import bisect_left
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import stat
import subprocess
import time

import collect
import owned
from derive import fixture_detail
from fixture import build, disk, pin
import locks
import reference
import scale_judge

REPO = Path(__file__).resolve().parents[3]
EXPECT_FULL = {'runs': 100, 'iterations': 10, 'events': 1_000_000, 'objects': 10_000, 'object_bytes': 16384,
               'batch_rows': 500, 'batch_bytes': 1_048_576}
IDENTITY_DIRS = ('scripts/product/m4measure/fixture', 'scripts/product/m4measure/sqlite-helper')
GIT_S = 120   # one git read of the candidate's own checkout (the identity set's blobs, the pin)
PIN_FILES = {'contracts/sql/002_spec_drafting.sql': 'sql_002_sha256', 'Cargo.lock': 'cargo_lock_sha256'}
DB = 'project/.hoh/state.db'
TERMINAL = {'COMPLETED', 'FAILED', 'CANCELLED', 'INCOMPLETE'}
ENDED = {'SETTLED', 'FAILED', 'CANCELLED'}
# R3 (CR042-401): outbox states a consumer can still deliver; the host's own runtime notices are not dispatches.
UNDELIVERED = {'PENDING', 'DELIVERING'}
RUNTIME = 'runtime'


def digest(data):
    return hashlib.sha256(data).hexdigest()


def relative_path(value):
    if not isinstance(value, str) or not value or '\\' in value:
        raise ValueError(f'not a fixture relative path: {value!r}')
    p = PurePosixPath(value)
    if p.is_absolute() or any(part in ('', '.', '..') for part in value.split('/')):
        raise ValueError(f'not a fixture relative path: {value!r}')
    return p.parts


class Source:
    """Hold the root descriptor. Every component is opened with O_NOFOLLOW; FIFOs cannot block an open."""
    def __init__(self, root):
        self.root = Path(root)
        self.fd = os.open(self.root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC)
        st = os.fstat(self.fd)
        self.identity = st.st_dev, st.st_ino

    @contextmanager
    def file(self, name):
        parts = relative_path(name)
        parent = os.dup(self.fd)
        try:
            for part in parts[:-1]:
                child = os.open(part, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC, dir_fd=parent)
                os.close(parent)
                parent = child
            fd = os.open(parts[-1], os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC, dir_fd=parent)
            try:
                if not stat.S_ISREG(os.fstat(fd).st_mode):
                    raise ValueError(f'{name}: not a regular file')
                with os.fdopen(fd, 'rb', closefd=False) as f:
                    yield f
            finally:
                os.close(fd)
        finally:
            os.close(parent)

    def read(self, name):
        with self.file(name) as f:
            return f.read()

    def listing(self):
        rows = []
        def walk(fd, prefix):
            with os.scandir(fd) as entries:
                names = sorted(e.name for e in entries)
            for name in names:
                path = prefix + name
                s = os.stat(name, dir_fd=fd, follow_symlinks=False)
                if stat.S_ISDIR(s.st_mode):
                    child = os.open(name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC, dir_fd=fd)
                    try:
                        walk(child, path + '/')
                    finally:
                        os.close(child)
                else:
                    kind = 'file' if stat.S_ISREG(s.st_mode) else 'symlink' if stat.S_ISLNK(s.st_mode) else 'other'
                    # Inode, link count and change time too (M4T03F2-002): a same-size rewrite that restores the
                    # mtime still changes st_ctime_ns, and a second name outside the root is refused.
                    rows.append({'path': path, 'type': kind, 'bytes': s.st_size, 'mtime_ns': s.st_mtime_ns,
                                 'ino': s.st_ino, 'nlink': s.st_nlink, 'ctime_ns': s.st_ctime_ns})
        walk(self.fd, '')
        return sorted(rows, key=lambda r: r['path'])

    def close(self):
        os.close(self.fd)


class Verifier:
    def __init__(self, ref, work, helper, evidence, repo, expected, callback):
        self.ref, self.work, self.helper = ref, Path(work), helper
        self.evidence, self.repo = Path(evidence), Path(repo)
        self.expected = dict(EXPECT_FULL if expected is None else expected)
        self.callback = callback
        self.out = self.evidence / 'm4/fixture'
        self.snapshot = self.work / 'fixture'
        self.source = None
        self.manifest = None
        self.files = {}
        self.listing = None
        self.children = build.Children()
        self.record = {'status': 'FAIL', 'mismatches': [], 'steps': [], 'clones': [],
                       'timings': {k: 0.0 for k in ('copy_s', 'hash_s', 'readback_s', 'backup_s', 'integrity_s')}}

    def bad(self, code, field, expected, actual):
        self.record['mismatches'].append({'code': code, 'field': field, 'expected': expected, 'actual': actual})

    def need(self, ok, code, field, expected, actual):
        if not ok:
            self.bad(code, field, expected, actual)

    def equal(self, code, field, expected, actual):
        self.need(type(expected) is type(actual) and expected == actual, code, field, expected, actual)

    def callback_at(self, step):
        if self.callback:
            self.callback(step, {'snapshot': self.snapshot, 'root': Path(self.ref['fixture_root']), 'work': self.work})

    @contextmanager
    def timed(self, category):
        start = time.monotonic()
        try:
            yield
        finally:
            self.record['timings'][category] += time.monotonic() - start

    def command(self, label, argv, *, cwd=None, env=None):
        result = self.children.run(argv, cwd=cwd, env=env, stdout=self.out / (label + '.stdout'),
                                   stderr=self.out / (label + '.stderr'))
        build.checked(result, label)
        return Path(result['stdout']).read_text()

    def json_command(self, label, *args):
        return json.loads(self.command(label, [self.helper['binary'], *args]))

    def git(self, *args, text=False):
        return owned.check_output(['git', '-C', str(self.repo), *args], text=text, timeout=GIT_S)

    def manifest_step(self):
        root = Path(self.ref['fixture_root'])
        target = root / 'manifest.json'
        try:
            if root.is_symlink():
                self.bad('FIXTURE_NOT_REGULAR', 'root', 'directory, not a symlink', str(root))
                return False
            self.source = Source(root)
            body = self.source.read('manifest.json')
        except FileNotFoundError:
            self.bad('FIXTURE_MISSING', 'manifest', 'regular file', str(target))
            return False
        except (OSError, ValueError) as exc:
            self.bad('FIXTURE_NOT_REGULAR', 'manifest', 'regular file without links', f'{target}: {exc}')
            return False
        if digest(body) != self.ref['fixture']:
            self.bad('FIXTURE_DIGEST_MISMATCH', 'manifest.sha256', self.ref['fixture'], digest(body))
            return False
        (self.out / 'manifest.json').write_bytes(body)
        # M4T03F2-103: without a manifest object nothing later can be checked; stop with this one cause.
        try:
            manifest = json.loads(body)
        except ValueError as exc:
            self.bad('FIXTURE_PROVENANCE', 'manifest', 'a JSON object', f'{target}: {exc}')
            return False
        if not isinstance(manifest, dict):
            self.bad('FIXTURE_PROVENANCE', 'manifest', 'a JSON object', f'{target}: {type(manifest).__name__}')
            return False
        self.manifest = manifest
        return True

    def inventory_step(self):
        if self.source is None or not isinstance(self.manifest, dict):
            raise ValueError('the manifest cannot provide a safe inventory')
        self.record['mount'] = disk.mount_of(Path(self.ref['fixture_root']))
        self.listing = self.source.listing()
        self.save_listing(1, self.listing)
        for item in self.manifest['files']:
            name = item['path']
            relative_path(name)
            if name == 'manifest.json' or name in self.files:
                raise ValueError(f'duplicate or recursive manifest entry: {name}')
            if type(item['bytes']) is not int or item['bytes'] < 0 or not re.fullmatch('[0-9a-f]{64}', item['sha256']):
                raise ValueError(f'invalid file size/hash: {name}')
            self.files[name] = item
        seen = {r['path']: r for r in self.listing}
        for name, row in seen.items():
            if row['type'] != 'file':
                self.bad('FIXTURE_NOT_REGULAR', name, 'file', row['type'])
            elif row['nlink'] != 1:
                self.bad('FIXTURE_NOT_REGULAR', name, 'file with one link', row)
            if name == 'manifest.json':
                continue
            if name not in self.files or name.endswith(('-wal', '-shm', '-journal')):
                self.bad('FIXTURE_UNLISTED', name, 'listed file with no database sidecar', row)
            if name in self.files:
                self.equal('FIXTURE_SIZE_MISMATCH', name, self.files[name]['bytes'], row['bytes'])
        for name in self.files.keys() - seen.keys():
            self.bad('FIXTURE_MISSING_FILE', name, 'listed file present', 'missing')

    def save_listing(self, number, rows):
        (self.out / f'listing-{number}.jsonl').write_text(''.join(json.dumps(r) + '\n' for r in rows))

    def copy_step(self):
        self.record['test_disk'] = disk.on_disk(self.work)
        project = [f for name, f in self.files.items() if name.startswith('project/')]
        if DB not in self.files:
            raise ValueError(f'the manifest does not list {DB}')
        available = os.statvfs(self.work)
        avail = available.f_bavail * available.f_frsize
        required = 3 * sum(f['bytes'] for f in project)
        self.record['space'] = {'avail_bytes': avail, 'required_bytes': required}
        if avail < required:
            self.bad('FIXTURE_COPY_FAILED', 'avail_bytes', f'>={required}', avail)
            return False
        self.snapshot.mkdir()
        self.callback_at('before_copy')
        copied = []
        for item in project:
            name = item['path']
            path = self.snapshot / name
            path.parent.mkdir(parents=True, exist_ok=True)
            try:
                with self.timed('copy_s'), self.source.file(name) as src, path.open('xb') as dst:
                    shutil.copyfileobj(src, dst, 1 << 20)
                with self.timed('hash_s'):
                    sha = build.sha256_file(path)
                copied.append({'path': name, 'sha256': sha, 'bytes': path.stat().st_size})
                self.equal('FIXTURE_COPY_MISMATCH', name, item['sha256'], sha)
                path.chmod(0o444)
            except (OSError, ValueError) as exc:
                self.bad('FIXTURE_COPY_FAILED', name, 'copy readable as regular file', str(exc))
                return False
        self.record['copied'] = copied
        for name, item in self.files.items():
            if name.startswith('project/'):
                continue
            try:
                with self.timed('hash_s'), self.source.file(name) as f:
                    sha = hashlib.file_digest(f, 'sha256').hexdigest()
                self.equal('FIXTURE_HASH_MISMATCH', name, item['sha256'], sha)
            except (OSError, ValueError) as exc:
                self.bad('FIXTURE_HASH_MISMATCH', name, item['sha256'], str(exc))
        self.callback_at('after_copy')
        return True

    def provenance_step(self):
        manifest = self.manifest
        pin_now = {'commit': pin.COMMIT, 'tree': self.git('rev-parse', pin.COMMIT + '^{tree}', text=True).strip(),
                   'sql_002_sha256': digest(self.git('cat-file', 'blob', pin.COMMIT + ':contracts/sql/002_spec_drafting.sql')),
                   'cargo_lock_sha256': digest(self.git('cat-file', 'blob', pin.COMMIT + ':Cargo.lock'))}
        for field, value in (('old_schema_producer', self.ref['old_schema_producer']), ('pin', manifest['pin']),
                             ('pinned_constants', reference.pin_values())):
            self.equal('FIXTURE_PROVENANCE', field, pin_now, value)
        recorded = manifest['build_record']
        self.equal('FIXTURE_PROVENANCE', 'build/record.json', recorded, json.loads(self.source.read('build/record.json')))
        # M4T03F2-003: the build record's own pin (unpacked tree, pinned file hashes) is a recorded hash as well.
        built, files = recorded['pin'], recorded['pin']['files']
        self.equal('FIXTURE_PROVENANCE', 'build_record.pin.files', sorted(PIN_FILES), sorted(files))
        built = {'commit': built['commit'], 'tree': built['tree'],
                 **{key: files[path] if path in files else None for path, key in PIN_FILES.items()}}
        for field, value in (('build_record.pin', pin_now), ('build_record.pin.manifest', manifest['pin'])):
            self.equal('FIXTURE_PROVENANCE', field, value, built)
        head = self.git('rev-parse', 'HEAD', text=True).strip()
        current = {name: digest(body) for directory in IDENTITY_DIRS for name, body in build.blobs(self.repo, head, directory)}
        listed = {f['path']: f['sha256'] for f in recorded['self']['files']}
        self.equal('FIXTURE_PROVENANCE', 'identity.unique_paths', len(recorded['self']['files']), len(listed))
        self.equal('FIXTURE_PROVENANCE', 'identity.paths', sorted(current), sorted(listed))
        for name in sorted(current.keys() | listed.keys()):
            self.equal('FIXTURE_PROVENANCE', name, listed.get(name), current.get(name))
        for name, binary in manifest['binaries'].items():
            item = self.files.get(binary['path'], {})
            self.equal('FIXTURE_PROVENANCE', f'binaries.{name}.sha256', item.get('sha256'), binary['sha256'])
            if name in ('hoh', 'm4_fixture'):
                self.equal('FIXTURE_PROVENANCE', f'binaries.{name}.argv', recorded['builds']['old']['argv'], binary['argv'])
        for log in recorded['logs']:
            self.equal('FIXTURE_PROVENANCE', log['path'] + '.recorded_hash', self.files.get(log['path'], {}).get('sha256'), log['sha256'])
        driver = recorded['builds']['old']['driver']
        self.equal('FIXTURE_PROVENANCE', 'old.driver.sha256', current.get(driver['path']), driver['sha256'])
        for item in recorded['builds']['helper']['copied']:
            self.equal('FIXTURE_PROVENANCE', 'helper.copied.' + item['path'], current.get(item['path']), item['sha256'])
        self.equal('FIXTURE_PROVENANCE', 'helper.copied.paths',
                   sorted(k for k in current if k.startswith(build.HELPER_DIR + '/')),
                   sorted(item['path'] for item in recorded['builds']['helper']['copied']))
        actual_hash = build.sha256_file(Path(self.helper['binary']))
        version = self.json_command('helper-version', 'version')
        for name, actual in (('sha256', actual_hash), ('sqlite_version', version['libversion']), ('sqlite_sourceid', version['sourceid'])):
            for prefix, values in (('manifest.helper', manifest['binaries']['m4-sqlite']),
                                   ('build_record.helper', recorded['builds']['helper']), ('release.helper', self.helper)):
                self.equal('FIXTURE_PROVENANCE', prefix + '.' + name, values[name], actual)
        self.equal('FIXTURE_PROVENANCE', 'helper.argv', list(build.HELPER_ARGV), self.helper['argv'])
        self.equal('FIXTURE_PROVENANCE', 'prepared.helper.argv', self.helper['argv'], recorded['builds']['helper']['argv'])
        for name in ('old', 'helper'):
            self.equal('FIXTURE_PROVENANCE', name + '.environment.keys', sorted(build.KEPT_ENV), sorted(recorded['builds'][name]['env']))
        observe = self.work / 'toolchain-observation'
        observe.mkdir()
        (observe / 'rust-toolchain.toml').write_bytes(self.git('cat-file', 'blob', pin.COMMIT + ':rust-toolchain.toml'))
        env = build.scrubbed_env(self.work / 'target-observation')
        tools = {}
        for name, argv in (('rustc', ['rustc', '-vV']), ('cargo', ['cargo', '-V'])):
            tools[name] = self.command('observed-' + name, argv, cwd=observe, env=env)
            for tree in ('pin', 'helper'):
                self.equal('FIXTURE_PROVENANCE', tree + '_' + name, recorded['toolchain'][tree + '_' + name], tools[name])
        cc = shutil.which('cc', path=env['PATH'])
        if cc is None:
            raise ValueError('no cc on the scrubbed PATH')
        tools['cc'] = {'command_v': cc, 'realpath': os.path.realpath(cc),
                       'version': self.command('observed-cc', [cc, '--version'], env=env)}
        self.equal('FIXTURE_PROVENANCE', 'cc', recorded['toolchain']['cc'], tools['cc'])
        self.record['observed_toolchain'] = tools
        self.equal('FIXTURE_SCALE', 'params', self.expected, manifest['params'])

    def readback_step(self):
        calls, pragmas = [], None
        for line in self.source.read('report/batches.jsonl').splitlines():
            item = json.loads(line)
            if 'pragmas' in item:
                self.need(pragmas is None and set(item) == {'pragmas'}, 'FIXTURE_SHAPE', 'batch.pragma_position', 'one final record', item)
                pragmas = item['pragmas']
            else:
                self.need(pragmas is None, 'FIXTURE_SHAPE', 'batch.call_position', 'before pragmas', item)
                calls.append(item)
        ranges = self.out / 'ranges.txt'
        ranges.write_bytes(self.source.read('report/ranges.txt'))
        self.equal('FIXTURE_SHAPE', 'ranges.txt', ''.join(f'{c["before"]} {c["after"]}\n' for c in calls), ranges.read_text())
        with self.timed('readback_s'):
            rb = self.json_command('readback', 'readback', '--fixture', '--immutable', self.snapshot / DB,
                                   '--ranges', ranges, '--objects', self.snapshot / 'project/.hoh/objects')
        self.compare_readback('', self.manifest['readback'], rb)
        objects = [json.loads(l) for l in self.source.read('objects.jsonl').splitlines()]
        self.assert_shape(rb, calls, pragmas, objects)
        # The generic readback reports object-reference counts. Independently bind each registration to its actual
        # Attempt/run and artifact fields; a reference carrying a nonexistent Attempt must not pass by counting.
        queries = {
            'object-registration': """SELECT count(*) FROM events e, json_each(e.payload_json, '$.items') j
                LEFT JOIN artifacts ar ON ar.artifact_id=json_extract(j.value, '$.artifact_id')
                LEFT JOIN attempts a ON a.attempt_id=json_extract(e.payload_json, '$.attempt_id')
                LEFT JOIN tasks t ON t.task_id=a.task_id
                WHERE e.kind='attempt.artifacts' AND (a.attempt_id IS NULL OR t.run_id IS NOT e.run_id
                  OR json_extract(e.payload_json, '$.run_id') IS NOT e.run_id OR ar.artifact_id IS NULL
                  OR json_extract(j.value, '$.sha256') IS NOT ar.sha256
                  OR json_extract(j.value, '$.path') IS NOT ar.path
                  OR json_extract(j.value, '$.bytes') IS NOT ar.bytes)""",
            'plan-requirement': """SELECT count(*) FROM tasks t JOIN runs r ON r.run_id=t.run_id
                WHERE t.role='developer' AND NOT EXISTS (SELECT 1 FROM task_requirements tr
                  JOIN requirements req ON req.requirement_id=tr.requirement_id AND req.spec_id=tr.spec_id
                  WHERE tr.task_id=t.task_id AND tr.spec_id=r.spec_id AND tr.spec_id=t.spec_id)""",
        }
        for name, query in queries.items():
            with self.timed('readback_s'):
                observed = self.json_command(name, 'select', '--immutable', self.snapshot / DB, query)
            self.equal('FIXTURE_SHAPE', name, [[0]], observed['rows'])

    def compare_readback(self, field, expected, actual):
        if isinstance(expected, dict) and isinstance(actual, dict):
            for key in sorted(expected.keys() | actual.keys()):
                self.compare_readback(field + '.' + key, expected.get(key), actual.get(key))
        elif isinstance(expected, list) and isinstance(actual, list) and len(expected) == len(actual):
            for i, (a, b) in enumerate(zip(expected, actual)):
                self.compare_readback(f'{field}[{i}]', a, b)
        else:
            self.equal('FIXTURE_READBACK_MISMATCH', 'readback' + field, expected, actual)

    def assert_shape(self, rb, calls, pragmas, objects):
        def equal(field, expected, actual, code='FIXTURE_SHAPE'):
            self.equal(code, field, expected, actual)
        def need(ok, field, expected, actual, code='FIXTURE_SHAPE'):
            self.need(ok, code, field, expected, actual)
        e, tables = self.expected, rb['tables']
        equal('user_version', 2, rb['user_version'])
        equal('header', {'write_version': 2, 'read_version': 2}, rb['header'])
        sql = self.git('cat-file', 'blob', 'HEAD:contracts/sql/003_ui_observability.sql', text=True)
        forbidden = set(re.findall(r'CREATE\s+(?:UNIQUE\s+)?(?:TABLE|INDEX|TRIGGER)\s+(?:IF\s+NOT\s+EXISTS\s+)?([A-Za-z_]\w*)', sql, re.I))
        equal('migration_003_objects', [], sorted({r[1] for r in rb['schema']} & forbidden))
        equal('runs', e['runs'], tables['runs'], 'FIXTURE_SCALE')
        equal('runs_by_state.total', e['runs'], sum(rb['runs_by_state'].values()), 'FIXTURE_SCALE')
        need(set(rb['runs_by_state']) <= TERMINAL, 'runs_by_state', sorted(TERMINAL), rb['runs_by_state'])
        need(bool(rb['tasks_by_run_state']) and all(k.split('/')[0] in TERMINAL for k in rb['tasks_by_run_state']),
             'schedulable_tasks', 'all tasks belong to terminal runs', rb['tasks_by_run_state'])
        need(set(rb['attempts_by_state']) <= ENDED, 'attempts_by_state', sorted(ENDED), rb['attempts_by_state'])
        need(set(rb['effects_by_state']) <= {'COMMITTED'}, 'effects_by_state', ['COMMITTED'], rb['effects_by_state'])
        # R3 (CR042-401), by outbox kind, recipient and state: no dispatch notice left to deliver, i.e. no undelivered
        # message to a role and no undelivered schedule.round. Undelivered runtime notices (the Commander's
        # decision.applied run.started, R0-4) are recorded; the backfill proves on an upgraded clone that the candidate
        # host dispatches no Attempt from them.
        undelivered = {k: v for k, v in rb['outbox_by_kind_recipient_state'].items()
                       if k.rsplit('/', 2)[-1] in UNDELIVERED}
        dispatch = {k: v for k, v in undelivered.items()
                    if k.rsplit('/', 2)[1] != RUNTIME or k.rsplit('/', 2)[0] == 'schedule.round'}
        need(not dispatch, 'dispatch_notices', 'no undelivered dispatch notice', dispatch, 'FIXTURE_NOT_QUIESCENT')
        self.record['runtime_notices_undelivered'] = {k: v for k, v in undelivered.items() if k not in dispatch}
        equal('effects_per_attempt', tables['attempts'], tables['effects'])
        equal('receipts_per_attempt', tables['attempts'], tables['receipts'])
        kinds = rb['events_by_kind']
        equal('plan.imported', e['runs'], kinds.get('plan.imported', 0), 'FIXTURE_SCALE')
        equal('candidate.frozen', tables['iterations'], kinds.get('candidate.frozen', 0))
        equal('candidates', tables['iterations'], tables['candidates'])
        equal('verification.report', 2 * tables['iterations'], kinds.get('verification.report', 0))
        equal('independent_reports', 2 * tables['iterations'], tables['independent_reports'])
        specs = rb['specs']
        approved = [json.loads(p) for _seq, _run, p in rb['spec_changes'] if json.loads(p).get('cause') == 'approved']
        need(len(specs) == len(approved) == 1 and approved[0].get('spec_id') == specs[0][0]
             and approved[0].get('spec_sha256') == specs[0][1], 'approved_spec', 'one approved revision with matching hash',
             {'specs': specs, 'approved': approved})
        need(tables.get('requirements', 0) >= 1 and tables.get('task_requirements', 0) >= 1,
             'task_requirements', 'approved requirements referenced by the plan', tables.get('task_requirements'))
        per_run, windows = {}, {}
        for run, number, candidate, verdict, start, close, iteration in rb['iterations']:
            per_run.setdefault(run, []).append(number)
            need(candidate is not None and iteration is not None and verdict == 'repair' and type(start) is int
                 and type(close) is int and close > start, 'iteration.closed', 'production repair close after start',
                 [run, number, candidate, verdict, start, close, iteration])
            windows[candidate] = (start, close)
        equal('iteration_rows_unclosed', [], rb['iteration_rows_unclosed'])
        equal('iteration_runs', e['runs'], len(per_run), 'FIXTURE_SCALE')
        equal('iterations', e['runs'] * e['iterations'], tables['iterations'], 'FIXTURE_SCALE')
        for run, numbers in per_run.items():
            equal('iterations.' + run, list(range(1, e['iterations'] + 1)), sorted(numbers), 'FIXTURE_SCALE')
        for field, value in (('events', tables['events']), ('max_seq', rb['max_seq'])):
            need(value >= e['events'], field, f'>={e["events"]}', value, 'FIXTURE_SCALE')
        equal('watermark', rb['max_seq'], rb['events_sequence'])
        ends = [c['after'] for c in calls]
        def call_of(seq):
            if type(seq) is not int:
                return None
            i = bisect_left(ends, seq)
            return i if i < len(calls) and calls[i]['before'] < seq <= ends[i] else None
        total = 0
        for attempt, _role, _run, state, rows, _bytes, first, last, ended, ended_to, candidate in rb['fixture_attempts']:
            total += rows
            window = windows.get(candidate)
            need(state in ENDED and ended_to in ENDED, attempt + '.end', sorted(ENDED), [state, ended_to])
            need(window is not None and type(window[0]) is int and type(window[1]) is int and window[0] < first <= last < window[1],
                 attempt + '.iteration', 'events strictly inside its closed iteration', [window, first, last])
            call = call_of(first)
            need(call is not None and call == call_of(last) == call_of(ended), attempt + '.transaction',
                 'driver events and attempt end in the same writer call', [first, last, ended])
        equal('adapter.item.by_attempt', kinds.get('adapter.item', 0), total)
        equal('registered_object_scale', e['objects'], rb['artifacts_by_bytes'].get(str(e['object_bytes']), 0), 'FIXTURE_SCALE')
        obj, refs = rb['objects'], rb['references']
        equal('object_files_missing', [], obj['missing'])
        equal('object_files_mismatched', [], obj['mismatched'])
        equal('resource_bundle_files', 1, len(obj['unregistered']))
        equal('dangling_references', [], refs['dangling'])
        equal('unreferenced_fixture_objects', 0, refs['unreferenced_by_bytes'].get(str(e['object_bytes']), 0))
        equal('referenced_fixture_objects', e['objects'], refs['referenced_by_bytes'].get(str(e['object_bytes']), 0), 'FIXTURE_SCALE')
        lines = sorted(f'{o["path"]} {o["bytes"]} {o["sha256"]}\n' for o in objects)
        equal('objects.list_digest', digest(''.join(lines).encode()), obj['digest'])
        equal('objects.list_count', len(objects), obj['files'])
        unregistered = {r[0] for r in obj['unregistered']}
        for o in objects:
            equal('objects.registered.' + o['path'], o['path'] not in unregistered, o['registered'])
        recomputed = rb['ranges']
        equal('batch.calls', len(calls), len(recomputed))
        need(bool(calls) and calls[0]['before'] == 0 and calls[-1]['after'] == rb['max_seq']
             and all(a['after'] == b['before'] for a, b in zip(calls, calls[1:])), 'batch.coverage',
             'contiguous 1..max_seq', [[c['before'], c['after']] for c in calls])
        for n, (c, r) in enumerate(zip(calls, recomputed)):
            before, after, rows, nbytes, frows, fbytes = r[:6]
            equal(f'batch[{n}].range', [c['before'], c['after']], [before, after])
            equal(f'batch[{n}].rows', after - before, rows)
            equal(f'batch[{n}].driver', [c['fixture_rows'], c['fixture_bytes']], [frows, fbytes])
            need(0 <= rows <= e['batch_rows'], f'batch[{n}].row_bound', f'0..{e["batch_rows"]}', rows)
            need(0 <= nbytes <= e['batch_bytes'], f'batch[{n}].byte_bound', f'0..{e["batch_bytes"]}', nbytes)
        for key, value in (('journal_mode', 'wal'), ('synchronous', 2), ('foreign_keys', 1)):
            equal('writer_pragmas.' + key, value, (pragmas or {}).get(key))
        equal('manifest.batches', {'max_rows': max((r[2] for r in recomputed), default=0),
                                  'max_bytes': max((r[3] for r in recomputed), default=0), 'calls': len(calls),
                                  'pragmas': pragmas}, self.manifest['batches'])

    def old_binary(self):
        """S4 R3.3: the pinned old release, as the fixture has it, opens a copy of the small database the debug subcase
        `migration` upgraded: before the candidate opens a clone. Without that subcase nothing runs (NOT_RUN)."""
        kept, facts = self.evidence / 'm4/migration/record.json', None
        if kept.exists():
            root = self.work / 'old-binary'
            binary, project, home = root / 'hoh', root / 'project', root / 'home'
            db = project / '.hoh/state.db'
            db.parent.mkdir(parents=True)
            (home / 'run').mkdir(parents=True)
            subcase = collect.read_bound(self.evidence, kept)
            upgraded, = subcase['files']
            shutil.copyfile(collect.checked_file(self.evidence, upgraded), db)
            listed = self.manifest['binaries']['hoh']
            with self.source.file(listed['path']) as src, binary.open('xb') as dst:
                shutil.copyfileobj(src, dst, 1 << 20)
            binary.chmod(0o500)
            facts = {'binary': {'path': listed['path'], 'sha256': build.sha256_file(binary), 'pinned': listed['sha256']}}
            if facts['binary']['sha256'] == listed['sha256']:   # another binary is never started (T10S4A-R-111)
                env = {'PATH': '/usr/bin:/bin', 'HOME': str(home), 'XDG_RUNTIME_DIR': str(home / 'run'), 'LANG': 'C.UTF-8'}
                self.command('old-binary-git', ['git', 'init', '-q', project], env=env)
                state = lambda: {p.name: build.sha256_file(p) for p in sorted(db.parent.glob('state.db*'))}
                before = state()
                ran = self.children.run([binary, '-p', 'refused', '--detach', '--output', 'json'], cwd=project, env=env,
                                        stdout=self.out / 'old-binary.stdout', stderr=self.out / 'old-binary.stderr')
                facts.update(argv=ran['argv'], exit=ran['exit'], stderr=Path(ran['stderr']).read_text(),
                             database={**upgraded, 'version': subcase['record']['versions']['after_upgrade'],
                                       'before': before, 'after': state()})
            shutil.rmtree(root)
        clause = scale_judge.old_binary_clause(facts)
        self.record.update(old_binary=facts, clauses={'old_binary': clause})
        if facts is not None:
            self.need(clause['status'] == 'PASS', 'FIXTURE_OLD_BINARY', 'old_binary',
                      'exit 78 naming both versions, the database as it was', clause)

    def clones_step(self):
        self.old_binary()
        self.callback_at('before_clone')
        for name in ('backfill-normal', 'backfill-kill'):
            root = self.work / name
            row = {'name': name, 'root': str(root), 'integrity': None}
            self.record['clones'].append(row)
            try:
                db = root / DB
                db.parent.mkdir(parents=True)
                with self.timed('backup_s'):
                    row['backup'] = self.json_command(name + '-backup', 'backup', '--immutable', self.snapshot / DB, db)
                with self.timed('integrity_s'):
                    row['integrity'] = self.json_command(name + '-integrity', 'integrity', db)
                self.equal('FIXTURE_CLONE', name + '.integrity', {'integrity_check': [['ok']], 'ok': True}, row['integrity'])
                for path, item in self.files.items():
                    if not path.startswith('project/') or path == DB:
                        continue
                    dest = root / path
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    with self.timed('copy_s'):
                        shutil.copyfile(self.snapshot / path, dest)
                    with self.timed('hash_s'):
                        sha = build.sha256_file(dest)
                    self.equal('FIXTURE_CLONE', name + '/' + path, item['sha256'], sha)
            except (OSError, ValueError, KeyError, build.BuildError) as exc:
                self.bad('FIXTURE_CLONE', name, 'backup, integrity and object copies complete', str(exc))

    def closing_step(self):
        self.callback_at('before_closing')
        try:
            with self.timed('hash_s'):
                self.equal('FIXTURE_COPY_CHANGED', DB, self.files[DB]['sha256'], build.sha256_file(self.snapshot / DB))
        finally:
            rows = self.source.listing()
            self.save_listing(2, rows)
            self.equal('FIXTURE_ROOT_CHANGED', 'listing', self.listing, rows)
            st = os.lstat(self.source.root)
            self.equal('FIXTURE_ROOT_CHANGED', 'root.identity', self.source.identity, (st.st_dev, st.st_ino))

    def finish(self):
        old_build = None
        if self.manifest is not None:
            try:
                old_build = dict(self.manifest['build_record']['builds']['old'], source='manifest',
                                 **self.manifest['pin'], binaries={k: v for k, v in self.manifest['binaries'].items()
                                                                  if k in ('hoh', 'm4_fixture')})
            except (KeyError, TypeError, AttributeError) as exc:
                self.bad('FIXTURE_PROVENANCE', 'builds.old', 'complete manifest build metadata', str(exc))
        bad = self.record['mismatches']
        self.record['status'] = 'FAIL' if bad else 'PASS'
        self.record['reason'] = bad[0]['code'] if bad else None
        self.record['children'] = self.children.started
        try:
            gate = locks.verify_inherited(os.environ)['gate'] if 'HOH_M4_LOCKS' in os.environ else False
        except locks.InheritError:
            gate = False
        self.record.update(gate=gate, mode='gate' if gate else 'component')
        raw = sorted(p for p in self.out.iterdir() if p.is_file())
        target = collect.subrecord(self.evidence, 'fixture', self.record, raw)
        artifact = {'path': collect.relative(self.evidence, target), 'sha256': build.sha256_file(target)}
        fixture = {'digest': self.ref.get('fixture'), 'root': self.ref.get('fixture_root'), 'record': artifact,
                   'manifest': None}
        copied = self.out / 'manifest.json'
        if copied.exists():
            fixture['manifest'] = {'path': collect.relative(self.evidence, copied), 'sha256': build.sha256_file(copied)}
        collect.bound_json(self.evidence, self.evidence / 'm4/fixture.json', {'fixture': fixture})
        if old_build is not None:
            path = self.evidence / 'm4/builds.json'
            builds = collect.read_bound(self.evidence, path)['builds'] if path.exists() else {}
            builds['old'] = old_build
            collect.bound_json(self.evidence, path, {'builds': builds})
        return {'status': self.record['status'], 'reason': self.record['reason'], 'record': artifact,
                'detail': fixture_detail(bad, artifact) if bad else json.dumps({'status': 'PASS', 'record': artifact}),
                'clones': self.record['clones']}

    def run(self):
        collect.begin(self.evidence)
        self.out.mkdir(parents=True)
        steps = [('manifest', self.manifest_step, 'FIXTURE_PROVENANCE'),
                 ('inventory', self.inventory_step, 'FIXTURE_NOT_REGULAR'),
                 ('snapshot', self.copy_step, 'FIXTURE_COPY_FAILED'),
                 ('provenance', self.provenance_step, 'FIXTURE_PROVENANCE'),
                 ('readback', self.readback_step, 'FIXTURE_SHAPE'),
                 ('clones', self.clones_step, 'FIXTURE_CLONE'),
                 ('closing', self.closing_step, 'FIXTURE_ROOT_CHANGED')]
        try:
            for name, action, code in steps:
                start, before = time.monotonic(), len(self.record['mismatches'])
                proceed = None
                try:
                    proceed = action()
                except (OSError, ValueError, KeyError, TypeError, IndexError, build.BuildError, disk.DiskError,
                        subprocess.SubprocessError) as exc:
                    self.bad(code, name, 'step completes', str(exc))
                    if name in ('manifest', 'snapshot'):
                        proceed = False
                self.record['steps'].append({'step': name, 'status': 'PASS' if len(self.record['mismatches']) == before else 'FAIL',
                                             'elapsed_seconds': time.monotonic() - start})
                if proceed is False:
                    break
            return self.finish()
        finally:
            self.children.stop_all()
            if self.source is not None:
                self.source.close()


def verify(ref, work, helper, evidence, *, repo=REPO, expected=None, step_callback=None):
    """Production entry uses EXPECT_FULL and no callback. Tests alone supply small constants and mutation timing."""
    return Verifier(ref, work, helper, evidence, repo, expected, step_callback).run()

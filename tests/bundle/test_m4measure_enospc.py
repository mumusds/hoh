"""S2-D parts 1 and 2 (S2D-R1, R2, R3, R4, R9). Component tests, not acceptance.

Judges take hand-written facts. The round is the production one over a fake manager, host and disk (World): nothing is
mounted, started or filled. Names are test_s2d_*: a test_064_NN name would mint a TEST row.
"""
import ast
import contextlib
import errno
import hashlib
import json
import os
import re
import shutil
import signal
import subprocess
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
import sys
sys.path.insert(0, str(PKG))
import enospc  # noqa: E402
import enospc_round  # noqa: E402


LOGS = ('host.log', 'host.log.1', 'host.log.2', 'host.log.3', 'host.log.4')


def _pass_rotation():
    """One rotation of a seeded log: .1→.2, .2→.3, .3→.4, oldest `d` gone, nothing over 8 MiB."""
    full = enospc.SEGMENT_BYTES
    seeded = {name: {'sha256': sha, 'bytes': full - (name == 'host.log')}
              for name, sha in zip(LOGS, ('live', 'a', 'b', 'c', 'd'))}
    after = {
        'host.log': {'sha256': 'fresh', 'bytes': 100},
        'host.log.1': {'sha256': 'live-filled', 'bytes': full, 'head_sha256': 'live'},
        'host.log.2': {'sha256': 'a', 'bytes': full},
        'host.log.3': {'sha256': 'b', 'bytes': full},
        'host.log.4': {'sha256': 'c', 'bytes': full},
    }
    return {'seeded': seeded, 'after': after, 'attempts_same': True, 'objects_same': True,
            'disk_full': True, 'healthz': 200}


def _reference(**change):
    item = {'path': '.hoh/objects/aa/bb', 'expected': 'abc', 'actual': 'abc', 'missing': False, **change}
    return {'objects': [item], 'registered': [item['path']], 'digest_same': True, 'deletions': 0}


def _low(send=503, pause=202, cancel=202, full=503, code='STORAGE_LOW_SPACE', **flags):
    facts = {'send': {'status': send, 'body': {'code': code}}, 'full': {'status': full, 'body': {'code': code}},
             'pause': {'status': pause}, 'cancel': {'status': cancel}, 'controls_persisted': True,
             'command_row': False, 'input_row': False, 'input_accepted': False, 'public_message': False}
    for name in ('send', 'pause', 'cancel', 'full'):
        facts[name].update(late=False, error=None)
    facts.update(flags)
    return facts


def _range(**change):
    part = {'status': 206, 'late': False, 'error': None, 'content_range': 'bytes 0-15/48', 'code': None, 'reason': None,
            'body': 'ab' * 16, 'expected': 'ab' * 16, 'size': 48}
    refused = {**part, 'body': None}
    facts = {'first': part, 'last': {**part, 'content_range': 'bytes 32-47/48'},
             'beyond': {**refused, 'status': 416, 'content_range': 'bytes */48', 'code': 'ARTIFACT_RANGE_INVALID', 'expected': None},
             'missing': {**refused, 'status': 404, 'content_range': None, 'code': 'ARTIFACT_NOT_FOUND', 'reason': 'missing_file',
                         'expected': None},
             'restored': part}
    return {key: {**value, **change.get(key, {})} for key, value in facts.items()}


def _codes(got):
    return [failure['code'] for failure in got['failures']]


class Disk:
    """A full-disk model: `os.write` on a file of the round's directory is only counted, never written. `script` gives
    the answers of the first writes: a number is a short write, an OSError is raised, None is a plain write."""

    def __init__(self, root, free):
        self.root, self.free, self.script, self.took, self.asked = root, free, [], {}, []

    def write(self, fd, data):
        self.asked.append(len(data))
        step = self.script.pop(0) if self.script else None
        if isinstance(step, OSError):
            raise step
        n = min(len(data), step if step is not None else len(data))
        if self.available() < n:
            raise OSError(errno.ENOSPC, os.strerror(errno.ENOSPC))
        ino = os.fstat(fd).st_ino
        self.took[ino] = self.took.get(ino, 0) + n
        return n

    def available(self):
        there = {path.lstat().st_ino for path in self.root.glob('*/filler-*')}
        return self.free - sum(n for ino, n in self.took.items() if ino in there)


class World:
    """The round's surroundings below the real code: enospc_round, enospc, the ledger, private.Backfill, its barrier
    client and backfill's waits run as they are; the private manager's systemctl, the processes, the host's HTTP, the
    disk and the clone's one database write are stood in. Nothing is mounted, started or filled."""
    PID, START = 4242, '77'
    log_failed = 'hoh host: diagnostic log failed: No space left on device (os error 28); stderr restored'

    def __init__(self, case, free=enospc.MIN_FREE * 4):
        import backfill
        import candidate_readback
        import clone_project
        import collect
        import private
        import scale_probe
        self.case, self.calls, self.sent, self.said = case, [], [], []
        self.commands, self.inputs, self.events, self.reads = [], {}, [(7, 'input.accepted', 'before')], []
        self.reasons = {}                # input id: why it was rejected
        self.runs = {'run-1': ('FAILED', 36)}   # the prebuilt fixture
        self.initial = ('CREATED', 0)
        self.starts, self.posts, self.replies, self.http, self.ranges, self.unread = [], [], [], [], [], []
        self.race, self.conflicts = 'CancelRun', 0
        self.agent_events, self.agent_attempts = [], []
        self.log_left = 100         # what the last block of the host's log still takes on the full disk
        self.stderr = b''           # the host unit's stderr file (crates/hoh-core/src/unit.rs), once the host runs
        self.leak = None            # what a refused SendInput leaves in the store, or 'control': a lost PauseRun row
        self.stopped = lambda: None   # what happens once the host has stopped
        self.alive = False          # the round's host process
        self.unit_active = False    # its unit
        self.stop_works, self.client_state = True, {'LoadState': 'not-found'}
        tmp = tempfile.TemporaryDirectory(prefix='t10s2d1-world-')
        case.addCleanup(tmp.cleanup)
        self.dir = Path(os.path.realpath(tmp.name))
        self.ev, self.mount, self.image = self.dir / 'ev', self.dir / 'mnt', self.dir / 'clone.img'
        (self.mount / 'lost+found').mkdir(parents=True)
        self.disk = Disk(self.mount, free)
        with open(self.image, 'wb') as fh:
            fh.truncate(256 << 20)     # sparse
        self.infra = self.dir / '.hoh-dev/test-infra.json'
        self.infra.parent.mkdir()
        self.record = {'image': str(self.image), 'mount': str(self.mount), 'size_mib': 256, 'fstype': 'ext4'}
        self.write_infra()
        st = os.stat(self.mount)
        self.device = f'{os.major(st.st_dev)}:{os.minor(st.st_dev)}'
        self.mountinfo = f'9 1 {self.device} / {self.mount} rw,nosuid,nodev - ext4 /dev/loop9 rw\n'
        self.backing = str(self.image)
        self.project = self.dir / 'clones/backfill-normal/project'
        for rel, text in (('objects/aa/one', 'one' * 16), ('objects/bb/two', 'two' * 16), ('attempts/a1/stderr', 'err'),
                          ('state.db', 'db')):
            path = self.project / '.hoh' / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        self.artifacts = {f'a{n}': [enospc._sha256(self.project / '.hoh/objects' / rel), f'.hoh/objects/{rel}', 48,
                                    'text/plain'] for n, rel in ((1, 'aa/one'), (2, 'bb/two'))}
        env = {k: v for k, v in os.environ.items() if k != 'HOH_M4_EXEC_ID'}
        self.patch(mock.patch.dict(os.environ, env, clear=True))
        self.exec_id = collect.begin(self.ev)['exec_id']
        self.evidence()
        world = self

        class Manager:
            """private.Private's surface that private.Backfill and its barrier client use."""

            def __init__(self, parent, exec_id, register=None, real_env=None):
                del parent, register, real_env
                self.exec_id, self.slice = exec_id, f'hoh-m4-{exec_id}.slice'
                self.root = world.dir / f'private-{exec_id}'
                self.runtime = self.root / 'r'
                self.records = {'slice': {'ControlGroup': '/slice'}}
                self.registered, self.trace2 = [], {}
                world.calls.append(('manager', exec_id))

            def start(self):
                world.calls.append(('start', self.exec_id))
                self.runtime.mkdir(parents=True)
                world.runtime = self.runtime

            def start_slice(self):
                pass

            def dropin(self, project, trace2=None):
                self.trace2[private.host_unit(project)] = f'GIT_TRACE2_EVENT={trace2}' if trace2 else ''

            def install(self, hoh, *projects):
                return {'installed': str(hoh)}

            def register(self, item):
                self.registered.append(item)

            def show(self, unit, props):
                return world.show(self, unit, props)

            def systemctl(self, verb, unit):
                world.calls.append((verb, unit))
                if world.stop_works and unit.startswith('hoh-host@'):
                    if world.alive:
                        world.stopped()
                    world.alive = world.unit_active = False
                return subprocess.CompletedProcess([verb, unit], 0 if world.stop_works else 1, '', '')

            def stop_unit(self, unit):
                world.calls.append(('stop_unit', unit))
                return {'LoadState': 'not-found'}

            def client(self, n, argv, cwd, *, ledger, poll):
                del n, argv, ledger
                world.host_starts(Path(cwd))
                poll()
                return {'exit_code': 0, 'stderr': ''}

        import proc

        def read_start(pid):
            if pid == self.PID:
                if self.alive:
                    return self.START
                raise ProcessLookupError(errno.ESRCH, 'gone')
            return real_start(pid)
        real_start = proc.start_time
        self.patch(mock.patch.object(proc, 'start_time', read_start))
        self.patch(mock.patch.object(private, 'Private', Manager))
        self.patch(mock.patch.object(private, 'alive_as', side_effect=lambda pid, start: self.alive
                                     and (pid, start) == (self.PID, self.START)))
        self.patch(mock.patch.object(private, 'start_time', return_value=self.START))
        self.patch(mock.patch.object(private, 'cgroup_of', return_value='/slice/host'))
        self.patch(mock.patch.object(private, 'cpus_allowed', return_value='0-3'))
        self.patch(mock.patch.object(backfill, 'start_time', side_effect=lambda pid: self.alive and self.START or None))
        self.patch(mock.patch.object(backfill, 'healthz', side_effect=lambda port, dl: self.alive))
        self.patch(mock.patch.object(clone_project, 'rebind', side_effect=self.rebind))
        self.patch(mock.patch.object(candidate_readback, 'select', side_effect=self.select))
        self.patch(mock.patch.object(scale_probe, 'exchange', side_effect=self.exchange))
        self.wire()

    def patch(self, patcher):
        got = patcher.start()
        self.case.addCleanup(patcher.stop)
        return got

    def write_infra(self, other=None):
        m4 = {'enospc_clone': self.record, **({'enospc': other} if other else {})}
        self.infra.write_text(json.dumps({'m4': m4}))

    def evidence(self, names=('backfill-normal', 'backfill-kill')):
        """What the fixture_verify and build phases left: the round's and the phase's inputs."""
        import collect

        def put(rel, data):
            path = self.ev / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(json.dumps(data))
            return {'path': rel, 'sha256': collect.sha256_file(path)}
        clones = [{'name': n, 'root': str(self.dir / 'clones' / n)} for n in names]
        record = put('m4/fixture/record.json', {'record': {'status': 'PASS', 'clones': clones}})
        manifest = put('m4/fixture/manifest.json', {'readback': {
            'iterations': [['run-1', 1, 'c', 'repair', 1, 2, 'i']], 'max_seq': 2}})
        collect.bound_json(self.ev, self.ev / 'm4/fixture.json', {'fixture': {
            'record': record, 'manifest': manifest, 'root': '/prepared/fixture-root'}})
        collect.bound_json(self.ev, self.ev / 'm4/builds.json', {'builds': {
            'helper': {'binary': '/x/helper'}, 'candidate': {'binaries': {
                'hoh': {'path': '/x/hoh'}, 'm4_measure': {'path': '/x/m4_measure'}}}}})
        (self.ev / 'm4/fixture/ranges.txt').write_text('0 2\n')

    # -- the stood-in facts ----------------------------------------------------------------------------------------
    def show(self, manager, unit, props):
        if unit.startswith('hoh-m4-client-'):
            if isinstance(self.client_state, Exception):
                raise self.client_state
            return dict(self.client_state)
        state = {'Id': unit, 'LoadState': 'loaded', 'ActiveState': 'active' if self.unit_active else 'inactive',
                 'SubState': 'running' if self.unit_active else 'dead', 'Slice': manager.slice, 'NRestarts': '0',
                 'Environment': manager.trace2.get(unit, '')}
        if self.unit_active:
            state.update(MainPID=str(self.PID), ControlGroup='/slice/host', InvocationID='i1')
        return state

    def rebind(self, helper, project, fixture_root=None):
        self.calls.append(('rebind', str(project)))
        return {'project_id': 'p'}

    def select(self, helper, db, sql, mode):
        """The rows the round asks for, from what the commands left."""
        self.case.assertEqual((helper, db.name, mode), ('/x/helper', 'state.db', '--readonly'))
        table = re.search(r'FROM (\w+)', sql).group(1)
        self.reads.append((table, self.alive))
        ids = re.findall(r"'([^']+)'", sql)
        if table in ('runs', 'attempts'):
            self.case.assertEqual(set(ids), {'new-1', 'new-2'})
            if table == 'runs':
                return [[run] for run in ids if run in self.runs]
            self.case.assertIn('JOIN tasks', sql)
            self.case.assertIn('pid', sql)
            self.case.assertIn('process_start_id', sql)
            return self.agent_attempts
        if table == 'events' and 'session.native' in sql:
            self.case.assertIn('seq > 7 ', sql)
            self.case.assertIn('attempt.tracking', sql)
            return self.agent_events
        if table == 'artifacts':
            return [[name, *row] for name, row in self.artifacts.items()]
        if table == 'input_queue' and 'state' in sql:
            return [[name, self.inputs[name], self.reasons.get(name)] for name in ids if name in self.inputs]
        if table != 'events':
            return [[name] for name in {'commands': self.commands, 'input_queue': self.inputs}[table] if name in ids]
        if 'max(seq)' in sql:
            return [[max(seq for seq, _kind, _text in self.events)]]
        self.case.assertIn('seq > 7 ', sql)
        return [[kind] for kind in sorted({kind for seq, kind, text in self.events
                                           if seq > 7 and any(name in text for name in ids)})]

    def stored(self, kind, command, leak=None):
        """An accepted command's rows and events; of a refused one only what `leak` names."""
        if leak in (None, 'command'):
            self.commands.append(command)
        if kind == 'SendInput':
            if leak in (None, 'input'):
                self.inputs[f'{command}/input'] = 'QUEUED'
            self.events += [(8, name, f'{{"command_id":"{command}"}}') for name in ('input.accepted', 'public.message')
                            if leak in (None, name)]

    def host_starts(self, project):
        """The started host: host.json, and its first line, which meets the full segment and rotates it."""
        self.calls.append(('host', str(project)))
        self.host_project, self.alive, self.unit_active = project, True, True
        hoh = project / '.hoh'
        (hoh / 'host.json').write_text(json.dumps({'pid': self.PID, 'port': 9, 'token': 't', 'project_id': 'p'}))
        import private
        self.stderr_file = self.runtime / private.host_unit(project).replace('.service', '.stderr')
        self.stderr_file.write_bytes(self.stderr)
        self.rotate(hoh)

    @staticmethod
    def rotate(hoh):
        with open(hoh / 'host.log', 'ab') as fh:
            fh.write(b'\n')
        for n in (3, 2, 1):
            os.replace(hoh / f'host.log.{n}', hoh / f'host.log.{n + 1}')
        os.replace(hoh / 'host.log', hoh / 'host.log.1')
        (hoh / 'host.log').write_bytes(b'started\n')

    def unreadable(self, name):
        """An object whose file cannot be read: the host says it on its log, and once a full disk has no block for the
        log, that its log failed, on the unit's stderr (crates/hoh-app/src/host/{artifacts,log}.rs)."""
        self.unread.append((name, self.disk.available() < 4096))
        self.case.assertFalse(os.access(self.host_project / self.artifacts[name][1], os.R_OK))
        line = b'hoh host: artifact read: Permission denied (os error 13)\n'
        if self.disk.available() < 4096 and self.log_left is not None:
            self.log_left -= len(line)
            if self.log_left < 0:
                with open(self.stderr_file, 'ab') as fh:
                    fh.write(self.log_failed.encode() + b'\n' + line)
        return {'status': 503, 'late': False, 'body': {'code': 'ARTIFACT_UNREADABLE', 'details': {'reason': 'permission'}}}

    def ranged(self, name, wanted):
        """The product's answer to one byte range of an artifact (crates/hoh-app/src/host/artifacts.rs)."""
        self.ranges.append((name, wanted, self.disk.available() < enospc.MIN_FREE))
        file = self.host_project / self.artifacts[name][1]
        got = {'late': False, 'body': None, 'raw': b'', 'content_range': None}
        if not file.exists():
            return {**got, 'status': 404, 'body': {'code': 'ARTIFACT_NOT_FOUND', 'details': {'reason': 'missing_file'}}}
        body = file.read_bytes()
        first, last = wanted.removeprefix('bytes=').split('-')
        start = int(first) if first else len(body) - int(last)
        stop = int(last) + 1 if first and last else len(body)
        if start >= len(body):
            return {**got, 'status': 416, 'content_range': f'bytes */{len(body)}', 'body': {'code': 'ARTIFACT_RANGE_INVALID'}}
        return {**got, 'status': 206, 'raw': body[start:stop], 'content_range': f'bytes {start}-{stop - 1}/{len(body)}'}

    def exchange(self, host, method, path, bound, body=None, *, headers=None):
        """Like the release host: ended input, then revision, then space. A pause may settle between GET and POST."""
        del host, bound
        if headers:
            return self.range_answer(self.ranged(path.removeprefix('/v1/artifacts/'), headers['Range']))
        if path.startswith('/v1/artifacts/'):
            return self.unreadable(path.removeprefix('/v1/artifacts/'))
        if method == 'GET':
            run = path.removeprefix('/v1/runs/')
            state, revision = self.runs[run]
            self.http.append(('GET', run, revision))
            # The read sees the request. The host settles it before the next command.
            settled = {'PAUSE_REQUESTED': 'PAUSED', 'CANCEL_REQUESTED': 'CANCELLED'}
            for name, (pending, rev) in self.runs.items():
                if pending in settled:
                    self.runs[name] = settled[pending], rev + 1
            return self.read({'status': 200, 'late': False,
                              'body': {'run_id': run, 'state': state, 'revision': revision}})
        self.case.assertEqual((method, path), ('POST', '/v1/commands'))
        self.http.append(('POST', body['run_id'], body['expected_revision']))
        kind, cid, run = body['kind'], body['command_id'], body['run_id']
        free = self.disk.available()
        low = free < enospc.MIN_FREE
        if kind == 'StartRun':
            self.starts.append((body, low))
            run = f'new-{len(self.starts)}'
            self.runs[run] = self.initial
            (self.host_project / '.hoh/objects' / run).write_bytes(b'pinned')
            self.stored(kind, cid)
            return self.start_reply(self.accepted(cid, run, self.initial[1]))

        self.sent.append((kind, low))
        self.posts.append(body)
        state, rev = self.runs[run]
        if kind == self.race and self.conflicts and rev == body['expected_revision']:
            self.conflicts -= 1
            rev += 1
            self.runs[run] = state, rev
        expected = body['expected_revision']
        ended = state in ('CANCELLED', 'FAILED')
        error = {'current_revision': rev, 'retryable': False}
        if ended and kind == 'SendInput':
            error.update(code='ILLEGAL_TRANSITION', details={'state': state},
                         message=f'{state} -> input: Run 已结束（{state}），不再受理输入')
        elif expected != rev:
            error.update(code='STALE_REVISION', message=f'expected revision {expected}, the run is at revision {rev}')
        elif ended or (kind == 'PauseRun' and state == 'PAUSED'):
            to = 'PAUSE_REQUESTED' if kind == 'PauseRun' else 'CANCEL_REQUESTED'
            error.update(code='ILLEGAL_TRANSITION', message=f'{state} -> {to}: not in the transition table')
        elif low and kind == 'SendInput':
            error.update(code='STORAGE_LOW_SPACE', message='input not accepted: storage space is insufficient',
                         details={'reason': 'STORAGE_LOW_SPACE', 'available_bytes': free,
                                  'min_free_bytes': enospc.MIN_FREE, 'required_bytes': enospc.MIN_FREE + len(body['payload']['text'])})
        if 'code' in error:
            got = {'status': 503 if error['code'] == 'STORAGE_LOW_SPACE' else 409, 'body': error, 'late': False}
        else:
            got = self.accepted(cid, run, rev + 1)
        got = self.answer(got, body)
        self.replies.append(got)
        if got['status'] != 202:
            self.stored(kind, cid, self.leak or 'nothing')
        else:
            if self.leak != 'control' or kind != 'PauseRun':
                self.stored(kind, cid)
            requested = {'PauseRun': 'PAUSE_REQUESTED', 'CancelRun': 'CANCEL_REQUESTED'}
            self.runs[run] = requested.get(kind, state), rev + 1
        return got

    @staticmethod
    def accepted(cid, run, revision):
        return {'status': 202, 'late': False, 'body': {
            'command_id': cid, 'revision': revision, 'run_id': run, 'status': 'ACCEPTED'}}

    read = start_reply = range_answer = staticmethod(lambda got: got)

    answer = staticmethod(lambda got, body: got)

    # -- what the tests drive ----------------------------------------------------------------------------------------
    def wire(self):
        self.patch(mock.patch.object(enospc_round, 'INFRA', self.infra))
        self.patch(mock.patch.object(enospc, 'SEGMENT_BYTES', 4096))
        self.patch(mock.patch.object(enospc, '_mountinfo', side_effect=lambda: self.mountinfo))
        self.patch(mock.patch.object(enospc, '_backing_file', side_effect=lambda device: self.backing))
        self.patch(mock.patch.object(enospc.os, 'write', side_effect=self.disk.write))
        self.patch(mock.patch.object(enospc.Held, 'available', side_effect=self.disk.available))
        self.patch(mock.patch('os.statvfs', return_value=mock.Mock(f_bavail=1 << 32, f_frsize=4096)))

    def round(self, seconds=300.0, **constants):
        """One round as the phase calls it, with other time `constants`: its record. `self.field` is the phase's."""
        from deadline import Deadline
        for name, value in constants.items():
            self.patch(mock.patch.object(enospc_round, name, value))
        self.field = {}
        inputs = {'exec_id': self.exec_id, 'helper': '/x/helper', 'hoh': '/x/hoh', 'run_id': 'run-1',
                  'fixture_root': '/prepared/fixture-root', 'source': self.project}
        enospc_round.run(self.ev, inputs, Deadline.after(seconds), self.field, self.said.append)
        return self.saved()

    def saved(self):
        import collect
        path = self.ev / 'm4/enospc/record.json'
        return collect.read_bound(self.ev, path)['record'] if path.exists() else None

    @contextlib.contextmanager
    def held(self, cap=None):
        """The held facility with the round's directory made."""
        with enospc.hold(self.infra, 'round-x') as held:
            held.create()
            held.cap = held.cap if cap is None else cap
            yield held

    def left(self):
        return sorted(str(p.relative_to(self.mount)) for p in self.mount.rglob('*'))


class Facility(unittest.TestCase):
    def refused(self, world, text):
        with self.assertRaises(enospc.FacilityMissing) as cm:
            with enospc.hold(world.infra, 'round-x'):
                pass
        self.assertIn('FACILITY_MISSING', str(cm.exception))
        self.assertIn(text, str(cm.exception))

    def test_s2d_missing_facility_is_fail_not_skipped(self):
        world = World(self)
        world.infra.write_text('{}')
        with self.assertRaises(enospc.FacilityMissing) as cm:
            enospc.load_record(world.infra)
        self.assertIn('FACILITY_MISSING', str(cm.exception))
        self.assertNotIn('SKIPPED', str(cm.exception))

    def test_s2d_facility_requires_ext4_mountinfo_owner_and_image(self):
        world = World(self)
        good, line = dict(world.record), world.mountinfo
        world.mountinfo = ''
        self.refused(world, 'not a mount point')
        world.mountinfo = line.replace('ext4', 'tmpfs')
        self.refused(world, 'tmpfs')
        world.mountinfo = line
        with mock.patch.object(enospc.os, 'getuid', return_value=os.getuid() + 1):
            self.refused(world, 'owned by uid')
        other = world.dir / 'other.img'
        other.write_bytes(b'other')
        world.backing = str(other)   # the loop device's file is not the recorded image
        self.refused(world, 'not by the recorded image')
        world.backing = good['image']
        with enospc.hold(world.infra, 'round-x') as held:
            self.assertEqual((held.mount, held.path), (good['mount'], Path(good['mount']) / 'round-x'))

    def test_s2d_the_held_mount_is_proven_by_its_descriptor(self):
        """S2D1-R-100, R-104: a bind of a subtree, another device at the path, a stale or shared image, a wrong size."""
        world = World(self)
        line, record = world.mountinfo, dict(world.record)
        for what, mountinfo, change, other in (
                ('a bind of a subtree', line.replace(' / ', ' /sub ', 1), {}, None),
                ('another device', line.replace(world.device, '7:99'), {}, None),
                ('a mount below another one', line + line.replace(world.device, '7:98'), {}, None),
                ('a parent mount only', line.replace(f'{world.mount} ', f'{world.dir} '), {}, None),
                ('another size', line, {'size_mib': 2048}, None),
                ('no size', line, {'size_mib': None}, None),
                ('the other facility image', line, {}, {'image': record['image'], 'mount': str(world.dir)}),
                ('the other facility mount', line, {}, {'image': str(world.infra), 'mount': record['mount']})):
            with self.subTest(what=what):
                world.mountinfo, world.record = mountinfo, {**record, **change}
                world.write_infra(other)
                self.refused(world, 'FACILITY_MISSING')

    def test_s2d_unreadable_other_facility_is_not_absent(self):
        world = World(self)
        alias = world.dir / 'alias'
        os.link(world.image, alias)
        other = {'mount': str(world.dir), 'image': str(alias)}
        real = os.stat

        def read(path, *args, **kw):
            if path == str(alias):
                raise OSError(errno.EIO, 'cannot read identity')
            return real(path, *args, **kw)
        for entry in (other, {'mount': str(world.dir)}, None, 0):
            with self.subTest(entry=type(entry).__name__), mock.patch('os.stat', read):
                world.infra.write_text(json.dumps({'m4': {'enospc_clone': world.record, 'enospc': entry}}))
                self.refused(world, 'FACILITY_MISSING')

    def test_s2d_host_space_counts_sparse_bytes_plus_ten_gib_before_create(self):
        for delta in (-1, 0):
            with self.subTest(delta=delta):
                world = World(self)
                st = world.image.stat()
                need = st.st_size - st.st_blocks * 512 + (10 << 30)
                def space(path):
                    available = need + delta if Path(path) == world.image else need - 1 - delta
                    return mock.Mock(f_bavail=available, f_frsize=1)
                with mock.patch('os.statvfs', side_effect=space):
                    rec = world.round()
                if delta < 0:
                    self.assertEqual((rec['status'], world.left(), world.calls), ('FAIL', ['lost+found'], []))
                    self.assertEqual(rec['reason'], 'FACILITY_MISSING')
                else:
                    self.assertEqual(rec['status'], 'PASS', rec['failures'])

    def test_s2d_a_mount_replaced_after_the_check_gets_no_write_and_no_delete(self):
        """S2D1-R-100: the recorded path names another directory now, with the same names in it."""
        world = World(self)
        with world.held() as held:
            os.rename(world.mount, world.dir / 'gone')
            (world.mount / 'round-x').mkdir(parents=True)
            (world.mount / 'round-x/kept').write_text('not ours')
            before = world.left()
            for call in (lambda: held.fill('filler-low', {}, 0), held.create, held.entries):
                with self.assertRaisesRegex(enospc.FacilityError, 'FACILITY_LOST'):
                    call()
            self.assertEqual((world.left(), world.disk.asked), (before, []))

    def test_s2d_a_replaced_round_directory_gets_no_write_and_is_kept(self):
        """S2D1-R-101: another directory under the name this round created."""
        world = World(self)
        with world.held() as held:
            os.rename(held.path, world.mount / 'moved')
            held.path.mkdir()
            with self.assertRaisesRegex(enospc.FacilityError, 'FACILITY_LOST'):
                held.fill('filler-low', {}, 0)
            self.assertEqual((held.path.is_dir(), world.disk.asked), (True, []))

    def test_s2d_a_filler_never_goes_through_a_link(self):
        """S2D1-R-100: a link at the filler's name is neither followed nor removed."""
        world = World(self)
        outside = world.dir / 'outside'
        outside.write_text('kept')
        with world.held() as held:
            (held.path / 'filler-low').symlink_to(outside)
            with self.assertRaises(FileExistsError):
                held.fill('filler-low', {}, 0)
            self.assertEqual((outside.read_text(), world.disk.asked), ('kept', []))
            self.assertTrue((held.path / 'filler-low').is_symlink())

    def test_s2d_an_existing_round_directory_is_refused_and_kept(self):
        """S2D1-R-101: a refused creation gives no right to delete."""
        world = World(self)
        (world.mount / 'round-x').mkdir()
        (world.mount / 'round-x/kept').write_text('not ours')
        with enospc.hold(world.infra, 'round-x') as held:
            with self.assertRaisesRegex(enospc.FacilityError, 'FACILITY_DIRTY'):
                held.create()
        self.assertTrue((world.mount / 'round-x/kept').exists())

    def test_s2d_fill_never_writes_more_than_its_cap(self):
        """S2D1-L1: a filesystem that never fills ends the fill at the cap, and no filler is left behind."""
        for leave in (0, None):
            for cap in (0, 4096, (1 << 20) + 4096):
                world = World(self, free=1 << 40)
                with self.subTest(leave=leave, cap=cap), world.held(cap) as held:
                    world.disk.took.clear()
                    with self.assertRaisesRegex(enospc.FacilityError, 'FILL_CAP'):
                        held.fill('filler-x', {}, leave)
                    self.assertLessEqual(sum(world.disk.took.values()), cap)
                    self.assertEqual(list(held.path.iterdir()), [])

    def test_s2d_the_tail_append_is_inside_the_same_cap(self):
        """S2D1-R-102: a short write, then ENOSPC, then a disk that never fills: every byte the kernel took counts."""
        world = World(self, free=1 << 40)
        world.disk.script = [4096, OSError(errno.ENOSPC, 'full')]
        seen = {}
        with world.held(2 << 20) as held:
            with self.assertRaisesRegex(enospc.FacilityError, 'FILL_CAP'):
                held.fill('filler-x', seen)
        took = sum(world.disk.took.values())
        self.assertEqual(seen['bytes'], took)
        self.assertLessEqual(took, 2 << 20)
        self.assertGreater(took, 1 << 20)

    def test_s2d_the_cap_is_the_recorded_image_and_a_small_margin(self):
        with World(self).held() as held:
            self.assertEqual(held.cap, (256 << 20) + (1 << 20))

    def test_s2d_fill_accepts_enospc_on_fsync(self):
        """ENOSPC from fsync is the filesystem being full, not a failed fill; the fill goes on until nothing fits."""
        world, seen = World(self, free=5 << 20), {}
        with world.held() as held, mock.patch.object(
                enospc.os, 'fsync', side_effect=[OSError(errno.ENOSPC, 'full'), None, None, None]):
            held.fill('filler-x', seen)
        self.assertEqual((seen['errno'], seen['bytes']), (errno.ENOSPC, 5 << 20))
        self.assertEqual((seen['available_before'], seen['available_after']), (5 << 20, 0))

    def test_s2d_a_failed_fill_closes_and_removes_its_file(self):
        """S2D1-R-103: an error of the last statvfs or of fsync."""
        for what in ('statvfs', 'fsync'):
            with self.subTest(what=what):
                world = World(self, free=1 << 20)
                broken = OSError(errno.EIO, 'broken')
                reads = iter((1 << 20,))

                def available():
                    for n in reads:
                        return n
                    raise broken
                with world.held() as held:
                    fds = len(os.listdir('/proc/self/fd'))
                    with (mock.patch.object(enospc.Held, 'available', side_effect=available) if what == 'statvfs'
                          else mock.patch.object(enospc.os, 'fsync', side_effect=broken)):
                        with self.assertRaisesRegex(OSError, 'broken'):
                            held.fill('filler-x', {})
                    self.assertEqual(len(os.listdir('/proc/self/fd')), fds)
                    self.assertEqual(list(held.path.iterdir()), [])

    def test_s2d_a_quota_is_not_a_full_disk(self):
        """S2D1-R-110: EDQUOT fails the fill with its own reason and keeps the errno."""
        world, seen = World(self), {}
        world.disk.script = [None, OSError(errno.EDQUOT, 'quota')]
        with world.held() as held:
            with self.assertRaisesRegex(enospc.FacilityError, 'FILL_QUOTA'):
                held.fill('filler-x', seen)
            self.assertEqual(list(held.path.iterdir()), [])
        self.assertEqual((seen['errno'], seen['bytes']), (errno.EDQUOT, 1 << 20))

    def test_s2d_low_space_is_proven_by_the_space_left(self):
        """S2D1-R-110: writes refused with 100 MiB still available did not reach the low-space target."""
        world, seen = World(self, free=100 << 20), {}
        world.disk.script = [OSError(errno.ENOSPC, 'full')] * 3
        with world.held() as held:
            with self.assertRaisesRegex(enospc.FacilityError, 'LOW_SPACE_NOT_REACHED'):
                held.fill('filler-x', seen, enospc.MIN_FREE - 1)
        self.assertEqual(seen['available_after'], 100 << 20)

    def test_s2d_clone_size_names_its_addends(self):
        state_db = 784461824
        objects = 173365637
        project = state_db + objects + 143
        index_bound = state_db
        # The default wal_autocheckpoint is 1000 pages. Peak bounds one full
        # interval plus another that can accumulate while that checkpoint runs.
        wal = 2 * 1000 * 4096
        logs = 4 * 8388608 + 8388607
        min_free = 32 << 20
        margin = 64 << 20
        total = project + index_bound + wal + logs + min_free + margin
        self.assertEqual((project, wal, logs, min_free, margin, total),
                         (957827604, 8192000, 41943039, 33554432, 67108864, 1893087763))
        self.assertLess(total, 2048 * 1024 * 1024)
        text = (ROOT / 'scripts/dev/test-infra.sh').read_text()
        for needle in ('784461824', '957827604', '8192000', '41943039', '33554432', '67108864',
                       '1893087763', 'ENOSPC_CLONE_MIB=2048'):
            self.assertIn(needle, text, needle)
        self.assertIn('--m4-clone', text)

    def _run_infra(self, args):
        with tempfile.TemporaryDirectory(prefix='t10s2d1-infra-') as d:
            d = Path(d)
            dev = d / 'repo/scripts/dev'
            dev.mkdir(parents=True)
            shutil.copy(ROOT / 'scripts/dev/test-infra.sh', dev / 'test-infra.sh')
            drop = ('HOH_TEST_SLOT', 'HOH_ENOSPC_IMAGE', 'HOH_ENOSPC_MOUNT',
                    'HOH_ENOSPC_CLONE_IMAGE', 'HOH_ENOSPC_CLONE_MOUNT')
            env = {k: v for k, v in os.environ.items() if k not in drop and not k.startswith('GIT_')}
            env.update({'GIT_CEILING_DIRECTORIES': str(d), 'HOH_TEST_SLOT': '/x/slot.lock',
                        'HOH_ENOSPC_IMAGE': '/x/e.img', 'HOH_ENOSPC_MOUNT': '/x/mnt'})
            return subprocess.run(['bash', str(dev / 'test-infra.sh'), *args], capture_output=True, text=True,
                                  env=env, timeout=60, cwd=d)

    def test_s2d_m4_clone_is_a_separate_dry_run_flag(self):
        only = self._run_infra(['--dry-run', '--m4-only'])
        self.assertEqual(only.returncode, 0, only.stderr)
        self.assertIn('ext4 /x/e.img at /x/mnt', only.stdout)
        self.assertNotIn('2048', only.stdout)
        self.assertNotIn('enospc-clone', only.stdout)
        plain = self._run_infra(['--dry-run'])
        self.assertEqual(plain.returncode, 0, plain.stderr)
        self.assertNotIn('2048', plain.stdout)
        clone = self._run_infra(['--dry-run', '--m4-clone'])
        self.assertEqual(clone.returncode, 0, clone.stderr)
        self.assertIn('2048', clone.stdout)
        self.assertIn('enospc-clone', clone.stdout)
        self.assertNotIn('sudo', clone.stdout)
        unknown = self._run_infra(['--dry-run', '--not-a-flag'])
        self.assertEqual(unknown.returncode, 64)


class Infra(unittest.TestCase):
    """scripts/dev/test-infra.sh in a copied tree. Every command that could change the machine is a stub on PATH that
    logs its arguments; `sudo` runs nothing. No mount, no mkfs; the image is a sparse file in the test's directory."""
    MIB = 2048
    STUBS = {
        'sudo': """case "$2" in
            tee) cat >/dev/null;;
            test) exit 1;;
            umount) [[ "$STUB_FAIL" != busy ]] || exit 32
                    [[ "$STUB_FAIL" == stacked ]] || printf idle > "$STUB_STATE";;
            mount) [[ "$STUB_FAIL" != mount ]] || exit 32
                   mkdir -p "$6/lost+found"
                   if [[ -f "$STUB_STATE" ]]; then printf mounted > "$STUB_STATE"; fi;;
            chown) [[ "$4" != "$HOH_ENOSPC_CLONE_MOUNT" || "$STUB_FAIL" != chown ]];;
            esac""",
        'umount': 'exit 1', 'mount': 'exit 1',
        'mkfs.ext4': '[[ "$STUB_FAIL" != mkfs ]]', 'npx': '',
        'mountpoint': """if [[ -f "$STUB_STATE" ]]; then
            [[ $(<"$STUB_STATE") == mounted ]] && exit 0
            [[ "$STUB_FAIL" == mountpoint-error ]] && exit 1
        elif [[ -n "$STUB_MOUNTED" ]]; then exit 0; fi
        exit 32""",
        'findmnt': 'case "$*" in *OPTIONS*) echo "$STUB_MOUNTED";; *) echo "/dev/loop9 ext4 1.9G";; esac',
        'losetup': 'case "$*" in *BACK-FILE*) echo "$STUB_BACKING";; '
                   '-j*) [[ "$STUB_FAIL" != losetup-error ]] || exit 1; '
                   'if [[ "$STUB_FAIL" == loop ]]; then echo /dev/loop8; fi;; esac',
        'df': 'echo Avail; echo "$STUB_AVAIL"',
        'apt-cache': 'case "$1" in policy) echo "Candidate: 1";; esac',
        'dpkg-query': 'echo "install ok installed"',
        'getent': 'echo "kvm:x:1:$USER"', 'loginctl': 'echo yes', 'cargo': 'echo cargo-deny 0.20.2',
    }

    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix='t10s2d1-infra-')
        self.addCleanup(tmp.cleanup)
        self.dir = Path(os.path.realpath(tmp.name))
        self.repo, self.log = self.dir / 'repo', self.dir / 'commands.log'
        self.image, self.mount = self.dir / 'a clone.img', self.dir / 'a mount'
        self.state = self.dir / 'mount-state'
        self.json = self.repo / '.hoh-dev/test-infra.json'
        for rel, text in (('scripts/dev/test-infra.sh', (ROOT / 'scripts/dev/test-infra.sh').read_text()),
                          ('scripts/dev/extract-test-sshd.sh', 'mkdir -p "$1/s/usr/sbin"; cd "$1/s"; printf x > '
                                                               'usr/sbin/sshd; chmod +x usr/sbin/sshd; pwd\n'),
                          ('scripts/product/m4measure', 'print("{}")\n'), ('.hoh-dev/env.sh', '')):
            path = self.repo / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        (self.dir / 'bin').mkdir()
        for name, body in self.STUBS.items():
            stub = self.dir / 'bin' / name
            stub.write_text(f'#!/bin/bash\nprintf "%s\\n" "{name} $*" >> "$STUB_LOG"\n{body}\n')
            stub.chmod(0o755)

    def run_infra(self, *args, mounted='', backing='', avail=1 << 40, **env):
        self.log.write_text('')
        drop = ('GIT_', 'HOH_')
        base = {k: v for k, v in os.environ.items() if not k.startswith(drop)}
        base.update({'PATH': f'{self.dir / "bin"}:{os.environ["PATH"]}', 'GIT_CEILING_DIRECTORIES': str(self.dir),
                     'USER': 'dev', 'STUB_LOG': str(self.log), 'STUB_STATE': str(self.state),
                     'STUB_MOUNTED': mounted, 'STUB_BACKING': str(backing),
                     'STUB_AVAIL': str(avail), 'HOH_TEST_SLOT': str(self.dir / 'slot.lock'),
                     'HOH_ENOSPC_IMAGE': str(self.dir / 'e.img'), 'HOH_ENOSPC_MOUNT': str(self.dir / 'e'),
                     'HOH_ENOSPC_CLONE_IMAGE': str(self.image), 'HOH_ENOSPC_CLONE_MOUNT': str(self.mount), **env})
        got = subprocess.run(['bash', str(self.repo / 'scripts/dev/test-infra.sh'), *args], capture_output=True,
                             text=True, env=base, timeout=60, cwd=self.dir)
        got.commands = self.log.read_text().splitlines()
        return got

    def sparse(self, size):
        with open(self.image, 'wb') as fh:
            fh.truncate(size)

    def test_s2d_paths_with_colons_and_crossed_paths_are_compared_whole(self):
        name = str(self.dir / 'mnt:a')
        for key in ('HOH_ENOSPC_CLONE_IMAGE', 'HOH_ENOSPC_CLONE_MOUNT'):
            with self.subTest(key=key):
                got = self.run_infra('--dry-run', '--m4-clone', HOH_ENOSPC_MOUNT=name, **{key: name})
                self.assertEqual(got.returncode, 64)

    def test_s2d_links_refused_before_setup(self):
        for name in ('image', 'mount', 'mount/lost+found'):
            with self.subTest(name=name):
                base = self.dir / name.replace('/', '-')
                path, outside = base / name, base / 'outside'
                path.parent.mkdir(parents=True)
                path.symlink_to(outside)
                got = self.run_infra('--m4-only', '--m4-clone', HOH_ENOSPC_CLONE_IMAGE=str(base / 'image'),
                                     HOH_ENOSPC_CLONE_MOUNT=str(base / 'mount'))
                self.assertFalse(outside.exists())
                self.assertEqual(got.returncode, 69)
                self.assertFalse([c for c in got.commands if c.startswith(('sudo -n mount', 'mkfs', 'sudo -n chown'))])

    def recorded(self):
        self.state.write_text('mounted')
        self.sparse(self.MIB << 20)
        (self.mount / 'lost+found').mkdir(parents=True)
        self.old = {'image': str(self.dir / 'e.img'), 'mount': str(self.dir / 'e'), 'size_mib': 64}
        self.clone = {'image': str(self.image), 'mount': str(self.mount), 'size_mib': self.MIB, 'fstype': 'ext4'}
        self.json.write_text(json.dumps({'m4': {'enospc': self.old, 'enospc_clone': self.clone}}))
        return dict(mounted='/dev/loop9 ext4 rw,nosuid,nodev', backing=self.image)

    def test_s2d_reset_requires_the_recorded_separate_clone(self):
        case = self.recorded()
        for change in (None, {}, dict(self.clone, mount=self.old['mount']), dict(self.clone, size_mib=64),
                       dict(self.clone, image=str(self.mount / 'hidden.img'))):
            with self.subTest(record=bool(change)):
                before = json.dumps({'m4': {'enospc': self.old, 'enospc_clone': change}})
                self.json.write_text(before)
                got = self.run_infra('--m4-clone-reset', **case)
                self.assertEqual((got.returncode, self.json.read_text()), (69, before))
                self.assertFalse([c for c in got.commands if c.startswith(('sudo -n umount', 'mkfs'))])

    def test_s2d_reset_busy_changes_nothing(self):
        case = self.recorded()
        before = self.json.read_bytes()
        got = self.run_infra('--m4-clone-reset', STUB_FAIL='busy', **case)
        changes = [c for c in got.commands if c.startswith(('sudo', 'mkfs')) and c != 'sudo -n true']
        self.assertEqual(changes, [f'sudo -n umount {self.mount}'])
        self.assertEqual((got.returncode, self.json.read_bytes()), (69, before))

    def test_s2d_reset_only_rebuilds_the_recorded_image_after_umount(self):
        got = self.run_infra('--m4-clone-reset', HOH_ENOSPC_CLONE_IMAGE=str(self.dir / 'ignored'),
                             **self.recorded())
        self.assertEqual(got.returncode, 0, got.stderr)
        changes = [c for c in got.commands if c.startswith(('sudo', 'mkfs')) and c != 'sudo -n true']
        self.assertEqual([c.split()[2] if c.startswith('sudo') else c.split()[0] for c in changes],
                         ['umount', 'mkfs.ext4', 'mount', 'chown'])
        self.assertEqual(changes[0], f'sudo -n umount {self.mount}')
        self.assertTrue(changes[1].endswith(f' {self.image}'))
        self.assertIn(f'{self.image} {self.mount}', changes[2])
        self.assertTrue(changes[3].endswith(f'{self.mount} {self.mount}/lost+found'))
        m4 = json.loads(self.json.read_text())['m4']
        self.assertEqual((m4['enospc'], m4['enospc_clone']['image']), (self.old, str(self.image)))

    def test_s2d_reset_resumes_after_mkfs_mount_or_restart(self):
        """R-302. The stubs remember the successful unmount across calls, including a failed format."""
        case = self.recorded()
        for fail in ('mkfs', 'mount', 'restart'):
            with self.subTest(fail=fail):
                before = self.json.read_bytes()
                if fail == 'restart':
                    self.state.write_text('idle')
                else:
                    self.state.write_text('mounted')
                    first = self.run_infra('--m4-clone-reset', STUB_FAIL=fail, **case)
                    self.assertNotEqual(first.returncode, 0)
                    self.assertIn(f'sudo -n umount {self.mount}', first.commands)
                    self.assertTrue(any(c.startswith('mkfs.ext4 ') for c in first.commands))
                    self.assertEqual(any(c.startswith('sudo -n mount ') for c in first.commands), fail == 'mount')
                    self.assertEqual(self.json.read_bytes(), before)
                self.assertEqual(self.state.read_text(), 'idle')
                again = self.run_infra('--m4-clone-reset', **case)
                self.assertEqual(again.returncode, 0, again.stderr)
                self.assertEqual(self.reset_actions(again), ['mkfs.ext4', 'mount', 'chown'])
                self.assertEqual(self.state.read_text(), 'mounted')
                m4 = json.loads(self.json.read_text())['m4']
                self.assertEqual((m4['enospc'], m4['enospc_clone']['image']), (self.old, str(self.image)))

    @staticmethod
    def reset_actions(got):
        return [c.split()[2] if c.startswith('sudo') else c.split()[0] for c in got.commands
                if c.startswith(('sudo', 'mkfs')) and c != 'sudo -n true']

    def refused_reset(self, case, after_umount=False):
        before = self.json.read_bytes()
        got = self.run_infra('--m4-clone-reset', **case)
        self.assertEqual(self.reset_actions(got), ['umount'] if after_umount else [])
        self.assertEqual(got.returncode, 69)
        self.assertEqual(self.json.read_bytes(), before)

    def test_s2d_reset_rechecks_mount_and_loop_before_mkfs(self):
        """R-308. umount succeeded, but the point is still mounted or the image is still in use."""
        case = self.recorded()
        for fail in ('stacked', 'loop', 'mountpoint-error', 'losetup-error'):
            with self.subTest(fail=fail):
                self.state.write_text('mounted')
                self.refused_reset(dict(case, STUB_FAIL=fail), after_umount=True)

    def test_s2d_reset_refuses_an_unmounted_image_in_use_or_missing(self):
        case = self.recorded()
        self.state.write_text('idle')
        for fail in ('loop', 'mountpoint-error', 'losetup-error'):
            with self.subTest(fail=fail):
                self.refused_reset(dict(case, STUB_FAIL=fail))
        self.image.rename(self.dir / 'elsewhere')
        self.refused_reset(case)

    def test_s2d_reset_checks_backing_size_and_link_before_umount(self):
        """R-303 A. Exercise the reset branch itself, before any change."""
        case = self.recorded()
        other = self.dir / 'foreign'
        other.write_text('other')
        with self.subTest(fault='foreign'):
            self.refused_reset(dict(case, backing=other))
        self.sparse(5)
        for fault in ('size', 'link'):
            if fault == 'link':
                self.sparse(self.MIB << 20)
                target = self.image.rename(self.dir / 'target')
                self.image.symlink_to(target)
            for state in ('mounted', 'idle'):
                with self.subTest(fault=fault, state=state):
                    self.state.write_text(state)
                    self.refused_reset(case)

    def test_s2d_reset_compares_the_recorded_small_facility_despite_overrides(self):
        """R-303 D. Only the recorded paths, not the ones supplied today, expose the collision."""
        case = self.recorded()
        for key in ('image', 'mount'):
            with self.subTest(key=key):
                self.state.write_text('mounted')
                small = {**self.old, key: self.clone[key]}
                self.json.write_text(json.dumps({'m4': {'enospc': small, 'enospc_clone': self.clone}}))
                self.refused_reset(case)

    def test_s2d_resume_after_mount_chown_or_record_error(self):
        for fail in ('chown', 'findmnt', 'losetup'):
            with self.subTest(fail=fail):
                self.json.write_text('{}')
                self.image = self.dir / f'{fail} a clone.img'
                self.mount = self.dir / f'{fail} a mount'
                cmd = self.dir / 'bin' / ('sudo' if fail == 'chown' else fail)
                original = cmd.read_text()
                if fail != 'chown':
                    cmd.write_text('#!/bin/bash\n'
                                   'if [[ "$*" == *"a mount"* || "$*" == *"a clone.img"* ]]; then exit 1; fi\n' +
                                   original.splitlines()[-1] + '\n')
                args = ('--m4-only', '--m4-clone')
                first = self.run_infra(*args, STUB_FAIL=fail)
                cmd.write_text(original)
                self.assertNotEqual(first.returncode, 0)
                self.assertIn(f'sudo -n mount -o loop,nosuid,nodev {self.image} {self.mount}', first.commands)
                self.assertFalse(any('umount' in c for c in first.commands))
                self.assertFalse('enospc_clone' in json.loads(self.json.read_text())['m4'])
                again = self.run_infra(*args, mounted='/dev/loop9 ext4 rw,nosuid,nodev', backing=self.image)
                self.assertEqual(again.returncode, 0, again.stderr)
                self.assertFalse(any(c.startswith(('mkfs', 'sudo -n mount')) for c in again.commands))
                self.assertEqual(json.loads(self.json.read_text())['m4']['enospc_clone']['image'], str(self.image))

    def test_s2d_the_clone_paths_are_absolute_and_its_own(self):
        """S2D1-R-104, R-113."""
        shared = str(self.dir / 'x/../e.img')
        for env in ({'HOH_ENOSPC_CLONE_IMAGE': 'clone.img'}, {'HOH_ENOSPC_CLONE_MOUNT': 'clone'},
                    {'HOH_ENOSPC_CLONE_IMAGE': shared}, {'HOH_ENOSPC_CLONE_MOUNT': str(self.dir / 'e')}):
            for dry in (['--dry-run'], []):
                with self.subTest(keys=sorted(env), dry=dry):
                    got = self.run_infra(*dry, '--m4-only', '--m4-clone', **env)
                    self.assertEqual((got.returncode, len(got.stderr.splitlines())), (64, 1), got.stderr)
                    self.assertFalse([c for c in got.commands if c.startswith('sudo')])

    def test_s2d_a_facility_that_is_not_the_named_one_is_refused_before_any_change(self):
        """S2D1-R-104: a wrong size, a mount of something else, or a project disk the image does not fit on."""
        other = self.dir / 'other.img'
        other.write_text('other')
        good = '/dev/loop9 ext4 rw,nosuid,nodev,relatime'
        full, small = self.MIB << 20, (self.MIB << 20) + (1 << 30) - 1
        for what, size, case in (
                ('a 5 byte image', 5, {}),
                ('no room for a new image', None, {'avail': small}),
                ('no room for what a sparse image does not hold yet', full, {'avail': small}),
                ('mounted, no image', None, {'mounted': good}),
                ('another backing file', full, {'mounted': good, 'backing': other}),
                ('without nodev', full, {'mounted': '/dev/loop9 ext4 rw,nosuid', 'backing': self.image}),
                ('without nosuid', full, {'mounted': '/dev/loop9 ext4 rw,nodev', 'backing': self.image}),
                ('not ext4', full, {'mounted': good.replace('ext4', 'tmpfs'), 'backing': self.image})):
            with self.subTest(what=what):
                self.image.unlink(missing_ok=True)
                if size is not None:
                    self.sparse(size)
                self.json.write_text('{"kept": 1}')
                got = self.run_infra('--m4-only', '--m4-clone', **case)
                self.assertEqual((got.returncode, len(got.stderr.splitlines())), (69, 1), got.stderr)
                changes = [c for c in got.commands if c.split()[0] in ('sudo', 'mkfs.ext4') and c != 'sudo -n true']
                self.assertEqual((changes, self.mount.exists(), self.json.read_text()), ([], False, '{"kept": 1}'))
                self.assertEqual(self.image.exists(), size is not None)

    def test_s2d_the_clone_is_made_and_recorded_with_a_quoted_cleanup(self):
        """S2D1-R-113, and lost+found belongs to the user, who has to read that it is empty."""
        import shlex
        got = self.run_infra('--m4-only', '--m4-clone')
        self.assertEqual(got.returncode, 0, got.stderr)
        self.assertEqual(os.stat(self.image).st_size, self.MIB << 20)
        self.assertIn(f'sudo -n mount -o loop,nosuid,nodev {self.image} {self.mount}', got.commands)
        owner = next(c for c in got.commands if c.startswith('sudo -n chown') and str(self.mount) in c)
        self.assertTrue(owner.endswith(f'{self.mount} {self.mount}/lost+found'), owner)
        rec = json.loads(self.json.read_text())['m4']['enospc_clone']
        self.assertEqual(shlex.split(rec['cleanup']),
                         ['sudo', '-n', 'umount', str(self.mount), '&&', 'rm', '-f', str(self.image)])
        self.assertEqual((rec['image'], rec['mount'], rec['size_mib']), (str(self.image), str(self.mount), self.MIB))
        # Again, over what is there now: nothing is made or mounted a second time.
        again = self.run_infra('--m4-only', '--m4-clone', mounted='/dev/loop9 ext4 rw,nosuid,nodev', backing=self.image)
        self.assertEqual(again.returncode, 0, again.stderr)
        self.assertFalse([c for c in again.commands if c.startswith(('mkfs', 'sudo -n mount'))])

    def test_s2d_a_run_without_the_flag_keeps_the_clone_s_entry(self):
        """S2D1-R-114."""
        entry = {'image': str(self.image), 'mount': str(self.mount), 'size_mib': self.MIB}
        for args in (['--m4-only'], []):
            with self.subTest(args=args):
                self.json.write_text(json.dumps({'m4': {'enospc_clone': entry, 'enospc': {'image': 'old'}}}))
                got = self.run_infra(*args)
                self.assertEqual(got.returncode, 0, got.stderr)
                m4 = json.loads(self.json.read_text())['m4']
                self.assertEqual((m4.get('enospc_clone'), m4['enospc']['image']), (entry, str(self.dir / 'e.img')))
                self.assertFalse(self.image.exists())


class Complete(unittest.TestCase):
    """S2D1-R-150, R-151: a judge never passes, and never raises, on facts that are not all there and typed."""
    GOOD = ((enospc.judge_log_rotation, _pass_rotation()), (enospc.judge_reference, _reference()),
            (enospc.judge_low_space, _low()), (enospc.judge_range, _range()),
            (enospc.judge_log_failure, {'line': World.log_failed, 'in_time': True, 'healthz': 200}),
            (enospc.judge_step_times, {'steps_s': {name: 1.0 for name in enospc.PHASE_STEPS}}))

    # Facts that are typed and all there, and that fail for what they say.
    SAID = {'facts.objects[0].actual': 'OBJECT_MISSING', 'facts.send.body': 'LOW_SPACE_CODE',
            'facts.full.body': 'LOW_SPACE_CODE', 'facts.send.body.code': 'LOW_SPACE_CODE',
            'facts.full.body.code': 'LOW_SPACE_CODE', 'facts.line': 'LOG_FAILURE_ABSENT',
            **{f'facts.{key}.{field}': f'RANGE_{key.upper()}' for key, fields in (
                ('first', ('content_range', 'body', 'expected')), ('last', ('content_range', 'body', 'expected')),
                ('beyond', ('content_range', 'code')), ('missing', ('code', 'reason')),
                ('restored', ('content_range', 'body', 'expected'))) for field in fields}}

    def broken(self, value, name='facts'):
        """(field, the facts with that one field missing or of another kind)"""
        wrong = {type(None): [False, 1, {}], bool: [None, 1, 'x'], int: [None, True, -1, 1.5, float('nan'), 'x'], str: [None, '', 1, True],
                 float: [None, True, -1.0, float('nan'), float('inf'), 'x'], dict: [None, [], 'x', {}],
                 list: [None, {}, 'x', *([[]] if value else [])]}[type(value)]
        yield from ((name, item) for item in wrong)
        for key in value if type(value) is dict else range(len(value)) if type(value) is list else ():
            field = f'{name}.{key}' if type(value) is dict else f'{name}[{key}]'
            if type(value) is dict:
                yield field, {k: v for k, v in value.items() if k != key}
            for inner, item in self.broken(value[key], field):
                copy = value.copy()
                copy[key] = item
                yield inner, copy

    def test_s2d_every_fixed_mapping_refuses_extra_keys_before_values(self):
        for judge, good in self.GOOD:
            with self.subTest(judge=judge.__doc__.splitlines()[0]):
                self.assertEqual(judge(dict(good, extra=None))['reason'], 'OBSERVATION_INVALID')
        for field in ('seeded', 'after'):
            for value in (None, {}, 'x', {'sha256': 'extra', 'bytes': 1}):
                with self.subTest(field=field, value=value):
                    facts = _pass_rotation()
                    facts[field]['extra'] = value
                    self.assertEqual(enospc.judge_log_rotation(facts)['reason'], 'OBSERVATION_INVALID')
        facts = _low()
        facts['pause']['extra'] = None
        self.assertEqual(enospc.judge_low_space(facts)['reason'], 'OBSERVATION_INVALID')
        facts = _reference()
        facts['objects'][0]['extra'] = None
        self.assertEqual(enospc.judge_reference(facts)['reason'], 'OBSERVATION_INVALID')

    def test_s2d_no_judge_passes_incomplete_facts(self):
        for judge, good in self.GOOD:
            with self.subTest(judge=judge.__doc__.splitlines()[0], field=None):
                self.assertEqual(judge(good)['status'], 'PASS')
            for field, facts in self.broken(good):
                with self.subTest(judge=judge.__doc__.splitlines()[0], field=field, facts=repr(facts)[:200]):
                    got = judge(facts)
                    self.assertEqual(got['status'], 'FAIL')
                    if got['reason'] != self.SAID.get(field):
                        self.assertEqual(got['reason'], 'OBSERVATION_INVALID', got)
                        self.assertTrue(got['failures'][0]['detail'].startswith(field), got)


class Rotation(unittest.TestCase):
    def test_s2d_seed_is_four_full_segments_and_a_short_live_log(self):
        with tempfile.TemporaryDirectory(prefix='t10s2d1-seed-') as d:
            info = enospc.seed_logs(d, segment=32)
            files = info.get('files') or {}
            for n in (1, 2, 3, 4):
                self.assertEqual(files.get(f'host.log.{n}', {}).get('bytes'), 32, n)
            self.assertEqual(files.get('host.log', {}).get('bytes'), 31)
            shas = [files[f'host.log.{n}']['sha256'] for n in (1, 2, 3, 4)]
            self.assertEqual(len(set(shas)), 4)
            import inspect
            self.assertEqual(inspect.signature(enospc.seed_logs).parameters['segment'].default, 8388608)

    def test_s2d_rotation_only_at_the_limit_on_a_full_disk(self):
        for case in ('early', 'empty seed', 'empty current', 'shift bytes', 'not full'):
            with self.subTest(case=case):
                facts = _pass_rotation()
                if case == 'early':
                    facts['seeded']['host.log']['bytes'] = 100
                    facts['after']['host.log.1']['bytes'] = 101
                elif case == 'empty seed':
                    facts['seeded']['host.log']['bytes'] = 0
                elif case == 'empty current':
                    facts['after']['host.log']['bytes'] = 0
                elif case == 'shift bytes':
                    facts['after']['host.log.2']['bytes'] -= 1
                else:
                    facts['disk_full'] = False
                self.assertEqual(enospc.judge_log_rotation(facts)['status'], 'FAIL')

    def test_s2d_rotation_accepts_one_shift(self):
        got = enospc.judge_log_rotation(_pass_rotation())
        self.assertEqual(got['status'], 'PASS', got)

    def test_s2d_rotation_rejects_an_oversize_segment(self):
        facts = _pass_rotation()
        facts['after']['host.log.2'] = {'sha256': 'a', 'bytes': enospc.SEGMENT_BYTES + 1}
        got = enospc.judge_log_rotation(facts)
        self.assertEqual((got['status'], got['reason']), ('FAIL', 'SEGMENT_OVERSIZE'))

    def test_s2d_rotation_rejects_a_sixth_segment(self):
        """S2D1-R-150: also under a name no number belongs to."""
        for name in ('host.log.5', 'host.log.-1', 'host.log.0', 'host.log.01', 'host.log.old'):
            with self.subTest(name=name):
                facts = _pass_rotation()
                facts['after'][name] = {'sha256': 'e', 'bytes': 10}
                got = enospc.judge_log_rotation(facts)
                self.assertEqual((got['status'], _codes(got)), ('FAIL', ['OBSERVATION_INVALID']))

    def test_s2d_rotation_rejects_no_rotation(self):
        facts = _pass_rotation()
        facts['after'] = {name: dict(item, bytes=10) for name, item in facts['seeded'].items()}
        facts['after']['host.log.1']['head_sha256'] = 'a'
        got = enospc.judge_log_rotation(facts)
        self.assertEqual(got['status'], 'FAIL')
        self.assertIn('NO_ROTATION', _codes(got))

    def test_s2d_rotation_rejects_a_first_segment_that_is_not_the_seeded_log(self):
        """S2D1-R-150: cut to nothing, cut to its seed, or begun with other bytes."""
        for change in ({'bytes': 0}, {'bytes': enospc.SEGMENT_BYTES - 1}, {'head_sha256': 'other'}):
            with self.subTest(change=change):
                facts = _pass_rotation()
                facts['after']['host.log.1'].update(change)
                self.assertEqual(_codes(enospc.judge_log_rotation(facts)), ['SEGMENT_SHIFT'])

    def test_s2d_rotation_rejects_the_oldest_seed_still_there(self):
        """S2D1-R-154, the reviewer's M1: only this clause sees it."""
        facts = _pass_rotation()
        facts['after']['host.log.1']['sha256'] = 'd'
        self.assertEqual(_codes(enospc.judge_log_rotation(facts)), ['OLDEST_RETAINED'])

    def test_s2d_rotation_rejects_seeds_that_are_not_told_apart(self):
        facts = _pass_rotation()
        facts['seeded']['host.log.4']['sha256'] = 'c'
        self.assertEqual(enospc.judge_log_rotation(facts)['reason'], 'OBSERVATION_INVALID')

    def test_s2d_rotation_rejects_a_changed_attempt_or_object(self):
        for key in ('attempts_same', 'objects_same'):
            with self.subTest(key=key):
                facts = _pass_rotation()
                facts[key] = False
                got = enospc.judge_log_rotation(facts)
                self.assertEqual(got['status'], 'FAIL')

    def test_s2d_rotation_rejects_a_dead_host_when_the_disk_is_full(self):
        facts = _pass_rotation()
        facts['disk_full'] = True
        facts['healthz'] = 500
        got = enospc.judge_log_rotation(facts)
        self.assertEqual((got['status'], got['reason']), ('FAIL', 'HOST_DIED'))
        facts['healthz'] = 200
        self.assertEqual(enospc.judge_log_rotation(facts)['status'], 'PASS')

    def test_s2d_rotation_judges_what_the_host_s_writer_leaves(self):
        """The seeded files after the writer's own steps (log.rs `rotate`), with the digests of real bytes."""
        with tempfile.TemporaryDirectory(prefix='t10s2d1-rotate-') as d, mock.patch.object(enospc, 'SEGMENT_BYTES', 64):
            d = Path(d)
            seeded = enospc.seed_logs(d, segment=64)['files']
            for rotations, want in ((1, []), (2, ['SEGMENT_SHIFT'])):
                World.rotate(d)
                after = {name: {'sha256': enospc._sha256(d / name), 'bytes': (d / name).stat().st_size}
                         for name in LOGS}
                after['host.log.1']['head_sha256'] = hashlib.sha256((d / 'host.log.1').read_bytes()[:63]).hexdigest()
                got = enospc.judge_log_rotation({**_pass_rotation(), 'seeded': seeded, 'after': after})
                self.assertEqual(sorted(set(_codes(got))), want, (rotations, got))


class Reference(unittest.TestCase):
    def test_s2d_reference_accepts_an_unchanged_readback(self):
        self.assertEqual(enospc.judge_reference(_reference())['status'], 'PASS')

    def test_s2d_reference_rejects_a_missing_or_changed_object(self):
        got = enospc.judge_reference(_reference(actual=None, missing=True))
        self.assertEqual((got['status'], got['reason']), ('FAIL', 'OBJECT_MISSING'))
        got = enospc.judge_reference(_reference(actual='def'))
        self.assertEqual((got['status'], got['reason']), ('FAIL', 'OBJECT_CHANGED'))

    def test_s2d_reference_rejects_a_changed_row_a_deletion_and_another_set(self):
        """S2D1-R-154, the reviewer's M2: each clause alone."""
        for change, want in (({'digest_same': False}, 'DIGEST_CHANGED'), ({'deletions': 1}, 'DELETIONS'),
                             ({'registered': ['.hoh/objects/aa/bb', '.hoh/objects/cc/dd']}, 'OBJECT_SET')):
            with self.subTest(want=want):
                self.assertEqual(_codes(enospc.judge_reference({**_reference(), **change})), [want])


class Range(unittest.TestCase):
    """S4 R3.7: byte ranges of registered objects on the clone's running host, before the disk is filled."""

    def test_s4_range_holds_each_answer(self):
        self.assertEqual(enospc.judge_range(_range())['status'], 'PASS')
        for key, change in (('first', {'status': 200}), ('first', {'body': 'ac'}), ('first', {'content_range': 'bytes 0-16/48'}),
                            ('last', {'body': 'ac'}), ('last', {'content_range': 'bytes 0-15/48'}), ('last', {'size': 49}),
                            ('beyond', {'status': 206}), ('beyond', {'code': 'BAD_REQUEST'}), ('beyond', {'content_range': None}),
                            ('missing', {'status': 206}), ('missing', {'code': 'RUN_NOT_FOUND'}),
                            ('missing', {'reason': 'collected'}), ('restored', {'status': 404}), ('restored', {'body': 'ac'})):
            with self.subTest(key=key, change=change):
                self.assertEqual(_codes(enospc.judge_range(_range(**{key: change}))), [f'RANGE_{key.upper()}'])
        for change in ({'late': True}, {'error': 'reset'}):
            self.assertEqual(_codes(enospc.judge_range(_range(last=change))), ['HTTP_FAILED'])
        for key in ('first', 'last', 'restored'):   # T10S4A-R-112: both sides there, 16 bytes each
            for same in (None, 'ab', 'ab' * 15, 'ab' * 17, 'zz' * 16):
                with self.subTest(key=key, same=same):
                    got = enospc.judge_range(_range(**{key: {'body': same, 'expected': same}}))
                    self.assertEqual(_codes(got), [f'RANGE_{key.upper()}'])

    def test_s4_range_is_asked_of_the_running_host_before_the_fill_and_the_file_goes_back(self):
        world, seen = World(self), []

        def answer(got):
            seen.append((got['status'], (world.host_project / '.hoh/objects/bb/two').exists()))
            return got
        world.range_answer = answer
        rec = world.round()
        self.assertEqual((rec['status'], rec['range']['status']), ('PASS', 'PASS'), rec['failures'])
        self.assertEqual(seen, [(206, True), (206, True), (416, True), (404, False), (206, True)])
        self.assertEqual(world.ranges,
                         [('a1', 'bytes=0-15', False), ('a1', 'bytes=-16', False), ('a1', 'bytes=48-', False),
                          ('a2', 'bytes=0-15', False), ('a2', 'bytes=0-15', False)])
        self.assertGreaterEqual(rec['range_s'], 0)

    def test_s4_a_wrong_range_answer_fails_the_round_which_goes_on(self):
        world = World(self)
        world.range_answer = lambda got: {**got, 'status': 200} if got['status'] == 206 else got
        rec = world.round()
        self.assertEqual((rec['status'], rec['reason']), ('FAIL', 'RANGE_FIRST'))
        self.assertEqual((rec['low_space']['status'], rec['reference']['status']), ('PASS', 'PASS'))

    def test_s4_the_file_goes_back_when_its_answer_does_not_come(self):
        world = World(self)

        def answer(got):
            if got['status'] == 404:
                raise RuntimeError('no answer')
            return got
        world.range_answer = answer
        rec = world.round()
        self.assertEqual(rec['reason'], 'ENOSPC_STEP')
        self.assertEqual((world.host_project / '.hoh/objects/bb/two').read_text(), 'two' * 16)
        self.assertIn('range', rec['not_observed'])

    def test_s4_without_two_objects_nothing_is_filled(self):
        world = World(self)
        world.artifacts['a2'][2] = 31
        rec = world.round()
        self.assertEqual((rec['reason'], rec.get('fills')), ('RANGE_OBJECTS', None))


class LogFailure(unittest.TestCase):
    """S4 R3.8: the host's own log write that fails on the full disk, from the line the product writes about it."""

    def test_s4_the_log_failure_is_the_product_s_own_line_and_the_host_lives(self):
        judge = enospc.judge_log_failure
        self.assertEqual(judge({'line': World.log_failed, 'in_time': True, 'healthz': 200})['status'], 'PASS')
        self.assertEqual(_codes(judge({'line': World.log_failed, 'in_time': True, 'healthz': 0})), ['HOST_DIED'])
        self.assertEqual(_codes(judge({'line': World.log_failed, 'in_time': False, 'healthz': 200})), ['LOG_FAILURE_ABSENT'])
        for line in (None, World.log_failed.replace('No space left on device (os error 28)', 'Disk quota exceeded (os error 122)'),
                     'hoh host: diagnostic log failed: No sp'):
            with self.subTest(line=line):
                self.assertEqual(_codes(judge({'line': line, 'in_time': True, 'healthz': 200})), ['LOG_FAILURE_ABSENT'])

    def test_s4_the_host_s_log_fails_on_the_full_disk_and_the_file_is_readable_again(self):
        world = World(self)
        mode = (world.project / '.hoh/objects/aa/one').stat().st_mode
        rec = world.round()
        self.assertEqual((rec['status'], rec['log_failure']['status']), ('PASS', 'PASS'), rec['failures'])
        self.assertEqual(world.unread, [('a1', True)] * 2)   # until the log's last block is full, and no more
        self.assertEqual((world.host_project / '.hoh/objects/aa/one').stat().st_mode, mode)
        self.assertLess(rec['steps'].index('full_disk'), rec['steps'].index('log_failure'))

    def test_s4_a_log_that_never_failed_or_failed_before_the_fill_is_no_evidence(self):
        import enospc_round
        for stderr in (b'', World.log_failed.encode() + b'\n'):
            with self.subTest(stderr=stderr), mock.patch.object(enospc_round, 'LOG_WAIT_S', 0.05):
                world = World(self)
                world.stderr, world.log_left = stderr, None
                rec = world.round()
                self.assertEqual((rec['status'], rec['reason']), ('FAIL', 'LOG_FAILURE_ABSENT'))
                self.assertEqual(len(world.unread), enospc_round.LOG_REQUESTS)
                self.assertEqual(rec['reference']['status'], 'PASS')

    def test_s4_a_line_of_the_fill_itself_is_no_evidence(self):
        """T10S4A-R-105: the log failed while the disk still took bytes: before the mark, so it says nothing."""
        world, fill = World(self), enospc_round.Round._fill
        world.log_left = None

        def before_full(task, name, leave=None):
            if name == 'full':
                self.assertGreater(world.disk.available(), 0)
                with world.stderr_file.open('ab') as fh:
                    fh.write(World.log_failed.encode() + b'\n')
            return fill(task, name, leave)
        with mock.patch.object(enospc_round.Round, '_fill', before_full):
            rec = world.round(LOG_WAIT_S=0.05)
        self.assertEqual((rec['status'], rec['reason']), ('FAIL', 'LOG_FAILURE_ABSENT'))

    def test_s4_a_line_first_seen_after_its_wait_is_no_evidence(self):
        """T10S4A-R-105: the bounded observation decides; the line comes with the look after it."""
        world, look = World(self), enospc_round.Round._log_failed
        world.log_left, looks = None, []

        def late(task):
            if len(world.unread) == enospc_round.LOG_REQUESTS and not look(task):
                looks.append(None)
                if len(looks) == 3:       # after the requests' own look and the first of the wait
                    time.sleep(0.1)
                    with world.stderr_file.open('ab') as fh:
                        fh.write(World.log_failed.encode() + b'\n')
            return look(task)
        with mock.patch.object(enospc_round.Round, '_log_failed', late):
            rec = world.round(LOG_WAIT_S=0.02)
        self.assertEqual((rec['status'], rec['reason']), ('FAIL', 'LOG_FAILURE_ABSENT'))

    def test_s4_the_file_is_readable_again_when_an_answer_does_not_come(self):
        world = World(self)
        with mock.patch.object(world, 'unreadable', side_effect=RuntimeError('no answer')):
            rec = world.round()
        self.assertEqual((rec['reason'], 'log_failure' in rec['not_observed']), ('ENOSPC_STEP', True))
        self.assertEqual((world.host_project / '.hoh/objects/aa/one').read_text(), 'one' * 16)


class LowSpace(unittest.TestCase):
    def test_s2d_a_late_or_failed_request_is_no_answer(self):
        for key in ('send', 'full', 'pause', 'cancel'):
            for change in ({'late': True}, {'error': 'request failed'}):
                with self.subTest(key=key, change=change):
                    facts = _low()
                    facts[key].update(change)
                    self.assertEqual(enospc.judge_low_space(facts)['status'], 'FAIL')

    def test_s2d_low_space_rejects_a_202(self):
        got = enospc.judge_low_space(_low(send=202))
        self.assertEqual((got['status'], got['reason']), ('FAIL', 'LOW_SPACE_ACCEPTED'))

    def test_s2d_a_full_disk_rejects_a_202_and_any_other_status(self):
        """S2D1-R-154, the reviewer's M3."""
        self.assertEqual(_codes(enospc.judge_low_space(_low(full=202))), ['LOW_SPACE_ACCEPTED'])
        self.assertEqual(_codes(enospc.judge_low_space(_low(full=500))), ['FULL_DISK_STATUS'])

    def test_s2d_low_space_takes_only_the_product_s_own_refusal(self):
        """S2D1-R-151: a 503 of another cause is not the storage guard's (crates/hoh-app/src/host/http.rs)."""
        for code in ('DB_BUSY', None):
            with self.subTest(code=code):
                self.assertEqual(_codes(enospc.judge_low_space(_low(code=code))), ['LOW_SPACE_CODE'] * 2)
        self.assertIn('"code":"STORAGE_LOW_SPACE"', (ROOT / 'crates/hoh-app/src/host/http.rs').read_text())

    def test_s2d_low_space_accepts_503_and_requires_pause_and_cancel(self):
        self.assertEqual(enospc.judge_low_space(_low())['status'], 'PASS')
        got = enospc.judge_low_space(_low(pause=503))
        self.assertEqual(got['status'], 'FAIL')
        self.assertIn('PAUSE_NOT_ACCEPTED', _codes(got))
        self.assertEqual(_codes(enospc.judge_low_space(_low(controls_persisted=False))), ['CONTROL_NOT_PERSISTED'])

    def test_s2d_low_space_rejects_a_command_row_or_a_public_message(self):
        for key in ('command_row', 'input_row', 'input_accepted', 'public_message'):
            with self.subTest(key=key):
                self.assertEqual(enospc.judge_low_space(_low(**{key: True}))['status'], 'FAIL')


class Round(unittest.TestCase):
    """The production round itself over World's fake manager, host and disk."""

    def reason(self, rec, want):
        self.assertEqual((rec['status'], rec['reason']), ('FAIL', want), rec['failures'])

    @staticmethod
    def ends(rec):
        return {row['kind']: row['ended'] for row in rec.get('resources', ())}

    def test_s2d_missing_clone_records_facility_missing_and_starts_no_host(self):
        """S2D1-R-115: the missing record is injected; this checkout's own is never read."""
        world = World(self)
        world.infra.unlink()
        rec = world.round()
        self.reason(rec, 'FACILITY_MISSING')
        self.assertFalse(rec['gate'])
        self.assertFalse(rec['host_started'])
        self.assertEqual((world.calls, world.left()), ([], ['lost+found']))
        self.assertEqual((world.field['status'], world.field['reason']), ('FAIL', 'FACILITY_MISSING'))

    def test_s4_what_each_judge_decided_from_is_kept_beside_the_record(self):
        """S4 R1: the record names one more file with its digest: the facts of every judge, the file maps they compare and
        the registered rows of before and after."""
        import collect
        for name, leak in (('PASS', None), ('FAIL', 'command')):
            with self.subTest(name):
                world = World(self)
                world.leak = leak
                rec = world.round()
                self.assertEqual(rec['status'], name, rec['failures'])
                sub = collect._read_subcase(world.ev, world.ev / 'm4/enospc/record.json')
                self.assertEqual([f['path'] for f in sub['files']], ['m4/enospc/inputs.json'])
                kept = json.loads(collect.checked_file(world.ev, sub['files'][0]).read_text())
                judges = {'range': enospc.judge_range, 'rotation': enospc.judge_log_rotation,
                          'low_space': enospc.judge_low_space, 'reference': enospc.judge_reference}
                self.assertEqual({key: judge(kept['facts'][key]) for key, judge in judges.items()},
                                 {key: rec[key] for key in judges})
                self.assertEqual(sorted(kept['trees']), ['full', 'seeded', 'stopped'])
                self.assertEqual(sorted(kept['trees']['seeded']['objects']), ['aa/one', 'bb/two'])
                self.assertEqual(kept['registered'], {when: world.artifacts for when in ('before', 'after')})

    def test_s4_a_judged_field_that_is_not_pass_is_no_round_that_passed(self):
        """T10S4A-R-104: without a failure in its list too."""
        for name, judge in (('log_failure', 'judge_log_failure'), ('reference', 'judge_reference')):
            with self.subTest(name):
                world = World(self)
                with mock.patch.object(enospc, judge, return_value={'status': 'NOT_RUN', 'reason': 'NO_LINE', 'failures': []}):
                    rec = world.round()
                self.assertEqual((rec['status'], rec['reason'], world.field['status']), ('FAIL', 'CLAUSE_NOT_PASS', 'FAIL'))
                self.assertEqual(rec['failures'], [{'code': 'CLAUSE_NOT_PASS', 'detail': name}])

    def test_s4_a_judged_field_without_a_status_is_a_failure_and_the_round_is_written(self):
        """T10S4A-R-151: for each judged field; everything else that was seen is in the record."""
        import collect
        judges = dict(zip(enospc_round.JUDGED, ('judge_range', 'judge_low_space', 'judge_log_rotation', 'judge_log_failure',
                                                'judge_reference')))
        for name, judge in judges.items():
            for got in ({'failures': []}, {'status': None, 'failures': []}, {'status': '', 'failures': []},
                        {'status': ['PASS'], 'failures': []}, {}, None, 'PASS'):
                with self.subTest(name, got=got):
                    world = World(self)
                    with mock.patch.object(enospc, judge, return_value=got):
                        rec = world.round()
                    self.assertEqual((rec['status'], world.field['status']), ('FAIL', 'FAIL'))
                    self.assertIn({'code': 'CLAUSE_STATUS_INVALID', 'detail': name}, rec['failures'])
                    self.assertEqual(rec[name], got)
                    self.assertTrue(world.field['record'])
                    if isinstance(got, dict) and 'failures' in got:   # the round went on: its other four judgements are there
                        self.assertEqual((rec['reason'], rec['not_observed']), ('CLAUSE_STATUS_INVALID', []))
                        self.assertEqual({rec[n]['status'] for n in judges if n != name}, {'PASS'})
                    sub = collect._read_subcase(world.ev, world.ev / 'm4/enospc/record.json')
                    self.assertEqual([f['path'] for f in sub['files']], ['m4/enospc/inputs.json'])

    def test_s4_a_round_that_judged_nothing_keeps_no_inputs(self):
        world = World(self)
        world.infra.unlink()
        world.round()
        self.assertFalse((world.ev / 'm4/enospc/inputs.json').exists())

    def test_s2d_no_test_reads_this_checkout_s_record(self):
        """S2D1-R-115: the test above in a checkout that has the facility recorded."""
        from fixture import disk
        world, result = World(self), unittest.TestResult()
        with mock.patch.object(enospc_round, 'INFRA', world.infra), mock.patch.object(disk, 'REPO', world.dir):
            Round('test_s2d_missing_clone_records_facility_missing_and_starts_no_host').run(result)
        self.assertEqual((result.testsRun, result.failures, result.errors), (1, [], []))

    def test_s2d_another_error_is_not_a_missing_facility(self):
        world = World(self)
        with mock.patch.object(enospc, 'load_record', side_effect=RuntimeError('boom')):
            rec = world.round()
        self.reason(rec, 'ENOSPC_ROUND')
        self.assertIn('RuntimeError: boom', rec['failures'][0]['detail'])

    def test_s2d_a_whole_round_ends_everything_it_started(self):
        """S2D1-R-106: each end is a readback. The host is stopped through its unit by the production stop."""
        # Both rehearsals began CREATED/0. The empty project (fresh.log) began BLOCKED/1.
        for initial in (('CREATED', 0), ('BLOCKED', 1)):
            with self.subTest(initial=initial):
                self.check_whole_round(initial)

    def check_whole_round(self, initial):
        import collect
        import private
        world = World(self)
        if initial[0] == 'BLOCKED':
            world.initial = initial
        rec = world.round()
        self.assertEqual((rec['status'], rec['reason'], rec['failures']), ('PASS', None, []))
        self.assertEqual([s['body']['revision'] for s in rec['starts']], [initial[1]] * 2)
        self.assertEqual([(r['state'], r['revision']) for r in rec['reads']],
                         [initial, initial, ('PAUSE_REQUESTED', initial[1] + 1), ('PAUSED', initial[1] + 2),
                          initial, initial, (initial[0], initial[1] + 1)])
        self.assertEqual(self.ends(rec),
                         {'host': True, 'client': True, 'filler': True})
        self.assertIn(('stop', private.host_unit(world.host_project)), world.calls)
        self.assertIn(('manager', f'{world.exec_id}-enospc-backfill'), world.calls)
        self.assertTrue((world.host_project / '.hoh/state.db').is_file())
        self.assertFalse(list(world.mount.glob('*/filler-*')))
        self.assertNotIn('emptiness', rec)
        self.assertEqual(world.sent, [('SendInput', True), ('PauseRun', True), ('CancelRun', True), ('CancelRun', True),
                                      ('SendInput', True), ('SendInput', False), ('CancelRun', False)])
        self.assertEqual(rec['fills']['full']['errno'], errno.ENOSPC)
        self.assertLess(rec['fills']['low']['available_after'], enospc.MIN_FREE)
        self.assertTrue(rec['host_started'])
        self.assertEqual(rec['not_observed'], [])
        # The sealing step takes the record as a subcase that is no gate.
        sub = collect._read_subcase(world.ev, world.ev / 'm4/enospc/record.json')
        self.assertEqual((sub['record']['gate'], sub['record']['mode']), (False, 'component'))
        self.assertEqual(world.field['record']['sha256'], collect.sha256_file(world.ev / 'm4/enospc/record.json'))
        self.assertEqual((world.field['name'], world.field['status']), ('enospc', 'PASS'))

    def test_s2d_starts_two_runs_before_filling_and_checks_the_stopped_store(self):
        world = World(self)
        rec = world.round()
        self.assertEqual([low for _, low in world.starts], [False, False], rec['failures'])
        for post, _ in world.starts:
            self.assertEqual((post['run_id'], post['expected_revision']), (None, 0))
            self.assertEqual(post['payload'], {'goal': 'ENOSPC round', 'mode': 'BUILD', 'interactive': True})
        self.assertEqual([s['body']['run_id'] for s in rec['starts']], ['new-1', 'new-2'])
        self.assertEqual(rec['agent_activity'], {'runs': [['new-1'], ['new-2']], 'attempts': [], 'events': []})
        self.assertIn(('attempts', False), world.reads)
        self.assertEqual(rec['status'], 'PASS', rec['failures'])

    def test_s2d_no_fill_without_two_confirmed_new_runs(self):
        for change in ({'status': 409}, {'late': True}, {'body': {}}, {'body': {'run_id': 'run-1'}},
                       {'body': {'run_id': 'new-1'}}):
            with self.subTest(change=change):
                world = World(self)
                world.start_reply = lambda got: {**got, **change} if len(world.starts) == 2 else got
                rec = world.round()
                self.assertEqual(rec['status'], 'FAIL')
                self.assertFalse('fills' in rec)
                self.assertEqual(len(rec['starts']), 2)
                self.assertFalse(world.alive)

    def test_s2d_process_or_native_turn_fails_the_round(self):
        for field, row in (('attempts', ['attempt-id', 1, 0, 0]), ('events', ['session.native', 1]),
                           ('events', ['attempt.tracking', 1])):
            with self.subTest(row=row):
                world = World(self)
                getattr(world, 'agent_' + field).append(row)
                rec = world.round()
                self.reason(rec, 'AGENT_ACTIVITY')
                self.assertEqual(rec['agent_activity'][field], [row])

    def test_s2d_start_ack_names_its_command_and_accepts_it(self):
        for change in ({'command_id': 'other'}, {'status': 'REJECTED'}):
            with self.subTest(change=change):
                world = World(self)
                world.start_reply = lambda got: dict(got, body={**got['body'], **change})
                rec = world.round()
                self.assertEqual(rec['status'], 'FAIL')
                self.assertEqual(len(rec['starts']), 1)
                start = rec['starts'][0]
                expected = world.accepted(start['command_id'], 'new-1', 0)['body']
                self.assertEqual(start['body'], {**expected, **change})
                self.assertNotIn('fills', rec)

    def test_s2d_start_ack_has_a_revision_and_a_new_run(self):
        for change, reason in (({'revision': None}, 'INVALID_ACK'), ({'revision': True}, 'INVALID_ACK'),
                               ({'revision': -1}, 'INVALID_ACK'), ({'run_id': 'run-1'}, 'START_RUN'),
                               ({'run_id': 'new-1'}, 'START_RUN')):
            with self.subTest(change=change):
                world = World(self)
                world.start_reply = lambda got: (dict(got, body={**got['body'], **change})
                                                 if len(world.starts) == 2 else got)
                rec = world.round()
                self.reason(rec, reason)
                self.assertNotIn('fills', rec)

    def test_s2d_invalid_ack_stops_at_the_recorded_202(self):
        for at in (1, 5):  # A 503 body under a 202 status is not an acknowledgement either.
            with self.subTest(at=at):
                world = World(self)
                world.answer = lambda got, body: dict(got, status=202) if len(world.sent) == at else got
                self.reason(world.round(), 'INVALID_ACK')
        # Controls, then both recovery commands. A business refusal can still say ACCEPTED at the old revision.
        for at in (2, 4, 6, 7):
            for change in (None, {'command_id': 'other'}, {'run_id': 'other'}, {'status': 'REJECTED'},
                           {'revision': None}, {'revision': True}, {'revision': 0}):
                with self.subTest(at=at, change=change):
                    world = World(self)

                    def answer(got, body):
                        if len(world.sent) != at:
                            return got
                        return dict(got, body=None if change is None else {**got['body'], **change})
                    world.answer = answer
                    rec = world.round()
                    self.reason(rec, 'INVALID_ACK')
                    self.assertEqual(len(rec['answers']), at)
                    self.assertEqual(rec['answers'][-1]['status'], 202)
                    self.assertEqual(rec['answers'][-1]['body'], world.replies[-1]['body'])
                    self.assertFalse(world.alive)

    def test_s2d_recovery_needs_both_commands_and_a_non_rejected_input(self):
        # UNKNOWN_DELIVERY needs a delivery to an attempt; this input goes to the Commander of a Run without one.
        other = ('empty_answer', 'STALE_ROLE_EPOCH', 'commander_unavailable', 'commander_retries_exhausted', 'UNKNOWN_DELIVERY', None)
        for loss in ('SendInput', 'CancelRun', 'input', *other):
            with self.subTest(loss=loss):
                world = World(self)

                def harm():
                    send, cancel = world.posts[-2:]
                    key = send['command_id'] + '/input'
                    if loss in other:
                        world.inputs[key], world.reasons[key] = 'REJECTED', loss
                    elif loss == 'input':
                        del world.inputs[key]
                    else:
                        world.commands.remove((send if loss == 'SendInput' else cancel)['command_id'])
                world.stopped = harm
                rec = world.round()
                self.reason(rec, 'RECOVERY_NOT_PERSISTED')
                self.assertEqual(rec['low_space']['status'], 'PASS')
                self.assertIn(('input_queue', False), world.reads)

    def test_s2d_the_recovery_s_own_cancel_may_reject_its_waiting_input(self):
        # The product (hoh-core): an input still waiting when its Run has ended is REJECTED, `run_ended` (inputs.rs, `sweep`) or
        # `commander_wake_closed` (supervise.rs, `supersede_in`: seen on the million events, 2026-12-24). The row is there:
        # the accepted command was kept.
        for reason in ('run_ended', 'commander_wake_closed'):
            with self.subTest(reason=reason):
                world = World(self)

                def swept():
                    key = world.posts[-2]['command_id'] + '/input'
                    world.inputs[key], world.reasons[key] = 'REJECTED', reason
                world.stopped = swept
                rec = world.round()
                self.assertEqual((rec['status'], rec['failures']), ('PASS', []))
                [[_, state, said]] = rec['rows']['recovery_input']
                self.assertEqual((state, said), ('REJECTED', reason))

    def test_s2d_retried_send_leaves_no_row_or_event(self):
        for at in (1, 5, 6):  # low space, full disk, recovery
            for leak, code in (('command', 'COMMAND_ROW'), ('input', 'INPUT_ROW'),
                               ('input.accepted', 'INPUT_ACCEPTED'), ('public.message', 'PUBLIC_MESSAGE')):
                with self.subTest(at=at, leak=leak):
                    world = World(self)
                    world.race = 'SendInput'

                    def read(got):
                        if len(world.posts) == at - 1:
                            world.conflicts = 1
                        return got
                    world.read = read
                    world.stopped = lambda: world.stored('SendInput', world.posts[at - 1]['command_id'], leak)
                    rec = world.round()
                    statuses = [a['status'] for a in rec['answers'][at - 1:at + 1]]
                    self.assertEqual(statuses, [409, 202 if at == 6 else 503])
                    self.reason(rec, code)

    def test_s2d_inactivity_requires_both_runs_in_the_stopped_store(self):
        for missing in ('new-1', 'new-2'):
            with self.subTest(missing=missing):
                world = World(self)
                world.stopped = lambda: world.runs.pop(missing)
                rec = world.round()
                self.reason(rec, 'AGENT_ACTIVITY')
                self.assertEqual(rec['agent_activity']['runs'], [[r] for r in ('new-1', 'new-2') if r != missing])

    def test_s2d_activity_sql_finds_each_event_and_each_marker_alone(self):
        """Execute the round's queries on the product schema, with just one sign of activity after the watermark."""
        import candidate_readback
        from test_sql import SQLContract
        schema = SQLContract()
        self.addCleanup(schema.doCleanups)
        schema.setUp()
        db = schema.c
        for migration in sorted((ROOT / 'contracts/sql').glob('*.sql'))[1:]:  # SQLContract supplies 001
            db.executescript(migration.read_text())

        # Run each statement as-is, then add the test rows to the same tables for one read only.
        rows = """
            WITH tasks AS (SELECT task_id, run_id FROM main.tasks UNION ALL VALUES ('t','new-2')),
            attempts AS (SELECT attempt_id, task_id, pid, process_start_id, session_id FROM main.attempts
                         UNION ALL VALUES ('a','t',?,?,?)),
            events AS (SELECT seq, kind FROM main.events UNION ALL VALUES (7,'adapter.turn'),(8,?))
        """

        def select(helper, path, sql, mode):
            if 'FROM attempts' in sql or 'SELECT kind, count(*) FROM events' in sql:
                self.assertEqual(db.execute(sql).fetchall(), [])
                return [list(row) for row in db.execute(rows + sql, values)]
            return world.select(helper, path, sql, mode)

        markers = ('pid', 'process_start_id', 'session_id')
        events = ('attempt.tracking', 'adapter.agent_start', 'adapter.turn', 'adapter.turn_failed', 'session.native')
        for sign in markers + events:
            with self.subTest(sign=sign):
                world = World(self)
                values = (42 if sign == 'pid' else None, 'start' if sign == 'process_start_id' else None,
                          's' if sign == 'session_id' else None, sign if sign in events else 'run.created')
                with mock.patch.object(candidate_readback, 'select', select):
                    rec = world.round()
                self.reason(rec, 'AGENT_ACTIVITY')
                self.assertEqual(rec['agent_activity']['events'], [[sign, 1]] if sign in events else [])
                attempt = ['a', *(int(m == sign) for m in markers)]
                self.assertEqual(rec['agent_activity']['attempts'], [attempt] if sign in markers else [])

    def test_s2d_every_post_reads_the_revision_again_including_recovery(self):
        world = World(self)
        rec = world.round()
        self.assertEqual([p['expected_revision'] for p in world.posts], [0, 0, 1, 2, 0, 0, 1])
        self.assertEqual(world.http[2:], [(method, p['run_id'], p['expected_revision'])
                                          for p in world.posts for method in ('GET', 'POST')])
        self.assertEqual([a['expected_revision'] for a in rec['answers']], [0, 0, 1, 2, 0, 0, 1])
        self.assertEqual(rec['status'], 'PASS', rec['failures'])

    def test_s2d_bad_or_late_read_sends_no_command(self):
        for change in ({'status': 404}, {'late': True}, {'error': 'read'}, {'body': {'run_id': 'new-1'}},
                       {'body': {'run_id': 'new-1', 'revision': True}}, {'body': {'run_id': 'other', 'revision': 1}}):
            with self.subTest(change=change):
                world = World(self)
                world.read = lambda got: {**got, **change}
                rec = world.round()
                self.assertEqual(len(world.posts), 0)
                self.assertEqual(rec['status'], 'FAIL')
                self.assertEqual(len(rec['reads']), 1)
                self.assertFalse(world.alive)

    def test_s2d_stale_retries_keep_every_answer_and_use_fresh_ids(self):
        world = World(self)
        world.conflicts = 2  # two more after the host settles PauseRun
        rec = world.round()
        self.assertEqual([p['expected_revision'] for p in world.posts[2:6]], [1, 2, 3, 4])
        self.assertEqual([a['status'] for a in rec['answers'][2:6]], [409, 409, 409, 202])
        self.assertEqual([a['body'] for a in rec['answers']], [r['body'] for r in world.replies])
        self.assertEqual(world.http[2:], [(method, p['run_id'], p['expected_revision'])
                                          for p in world.posts for method in ('GET', 'POST')])
        posts = [s for s, _ in world.starts] + world.posts
        for key in ('command_id', 'idempotency_key'):
            self.assertEqual(len({p[key] for p in posts}), len(posts))
        self.assertEqual(rec['status'], 'PASS', rec['failures'])

    def test_s2d_no_fourth_retry(self):
        world = World(self)
        world.conflicts = 3  # four in all, including the PAUSE_REQUESTED -> PAUSED race
        rec = world.round()
        self.assertEqual([a['status'] for a in rec['answers'] if a['step'] == 'low_space'
                          and a['kind'] == 'CancelRun'], [409] * 4)
        self.assertEqual(world.sent.count(('CancelRun', True)), 4)
        self.reason(rec, 'CANCEL_NOT_ACCEPTED')

    def test_s2d_no_retry_on_other_conflicts(self):
        world = World(self)
        world.answer = lambda got, body: (dict(got, status=409, body={'code': 'ILLEGAL_TRANSITION'})
                                          if len(world.sent) == 1 else got)
        rec = world.round()
        self.assertEqual(world.sent.count(('SendInput', True)), 2)
        self.reason(rec, 'LOW_SPACE_STATUS')
        self.assertEqual(rec['answers'][0]['body']['code'], 'ILLEGAL_TRANSITION')

    def test_s2d_full_disk_and_recovery_have_a_surviving_run(self):
        world = World(self)
        rec = world.round()
        self.assertEqual([p['run_id'] for p in world.posts], ['new-1'] * 4 + ['new-2'] * 3)
        self.assertEqual([a['status'] for a in rec['answers']], [503, 202, 409, 202, 503, 202, 202])
        self.assertEqual(rec['answers'][2]['body']['code'], 'STALE_REVISION')
        self.assertEqual(rec['answers'][4]['body']['details']['reason'], 'STORAGE_LOW_SPACE')
        self.assertEqual(rec['status'], 'PASS', rec['failures'])

    def test_s2d_rotation_accepts_only_additions_to_the_seeded_trees(self):
        world = World(self)

        def add(got, body):
            if len(world.sent) == 1:
                (world.host_project / '.hoh/objects/extra').write_bytes(b'pinned')
            return got
        world.answer = add
        rec = world.round()
        self.assertEqual(rec['rotation']['failures'], [])
        self.assertIn('extra', rec['added']['full']['objects'])

    def test_s2d_additions_are_listed_at_rotation_and_after_recovery(self):
        world = World(self)
        world.stopped = lambda: (world.host_project / '.hoh/objects/recovered').write_bytes(b'x')
        rec = world.round()
        self.assertEqual(rec['status'], 'PASS', rec['failures'])
        self.assertEqual(rec['added']['full'], {'attempts': [], 'objects': ['new-1', 'new-2']})
        self.assertEqual(rec['added']['stopped'], {'attempts': [], 'objects': ['new-1', 'new-2', 'recovered']})

    def test_s2d_new_files_do_not_hide_changed_or_removed_originals(self):
        for name, code in (('attempts/a1/stderr', 'ATTEMPTS_CHANGED'), ('objects/aa/one', 'OBJECTS_CHANGED')):
            for remove in (False, True):
                with self.subTest(name=name, remove=remove):
                    world = World(self)

                    def harm(got, body):
                        if len(world.sent) == 5:
                            old = world.host_project / '.hoh' / name
                            if remove:
                                old.unlink()
                            else:
                                old.write_bytes(b'bad')
                        return got
                    world.answer = harm
                    rec = world.round()
                    self.assertIn(code, _codes(rec['rotation']))

    def test_s2d_unknown_pid_is_not_a_proof_or_permission_to_read(self):
        """R-200. Stop failed and the unit looks inactive. Only the start time can distinguish these outcomes."""
        import private
        import proc
        for answer, ended in ((errno.EIO, None), (errno.EACCES, None), ('bad', None), (World.START, False),
                              ('88', True), (errno.ENOENT, True), (errno.ESRCH, True)):
            with self.subTest(answer=answer):
                world = World(self)
                world.stop_works = False

                def read(pid):
                    if len(world.sent) != 7:
                        return world.START
                    if type(answer) is int:
                        raise OSError(answer, 'pid read')
                    return answer

                def exchange(got, body):
                    if len(world.sent) == 7:
                        world.unit_active = False
                    return got
                world.answer = exchange
                with mock.patch.object(proc, 'start_time', read), mock.patch.object(private, 'alive_as', proc.alive_as):
                    rec = world.round()
                self.assertIs(self.ends(rec)['host'], ended)
                if ended is not True:
                    self.reason(rec, 'HOST_STOP')
                    self.assertNotIn('rows', rec['steps'])
                    self.assertFalse(any(alive for table, alive in world.reads))

    def test_s2d_filler_is_registered_before_open_and_unknown_inode_is_kept(self):
        """R-204. An unreadable first fstat leaves a real file, which must not be unlinked."""
        world = World(self)
        world.stop_works = False
        real = os.fstat

        def broken(fd):
            if os.readlink(f'/proc/self/fd/{fd}').endswith('/filler-low'):
                raise OSError(errno.EIO, 'first fstat')
            return real(fd)
        with mock.patch('os.fstat', broken):
            rec = world.round(seconds=5, CLEANUP_S=2, WORK_MIN_S=.1)
        self.assertTrue(list(world.mount.glob('*/filler-low')))
        self.assertIsNot(self.ends(rec)['filler'], True)
        self.assertIn('ROUND_STOP', _codes(rec))

    def test_s2d_open_failure_still_reads_the_planned_name(self):
        world = World(self)
        real = os.open

        def refused(name, *args, **kw):
            if name == 'filler-low':
                (world.host_project.parent / name).write_text('already there')
            return real(name, *args, **kw)
        with mock.patch('os.open', refused):
            rec = world.round()
        self.assertIsNot(self.ends(rec)['filler'], True)
        self.assertEqual((world.host_project.parent / 'filler-low').read_text(), 'already there')

    def test_s2d_close_quota_never_replaces_an_interrupt(self):
        """R-205. Keep the delayed error even when the write was interrupted first."""
        from release import Interrupted
        real = os.close

        def close(fd):
            filler = os.readlink(f'/proc/self/fd/{fd}').endswith('/filler-low')
            real(fd)
            if filler:
                raise OSError(errno.EDQUOT, 'delayed quota')
        for cancel in (False, True):
            with self.subTest(cancel=cancel), mock.patch('os.close', close):
                world = World(self, free=enospc.MIN_FREE + 8192)
                if cancel:
                    with mock.patch('os.write', side_effect=Interrupted(15)), self.assertRaises(Interrupted):
                        world.round()
                    rec = world.saved()
                else:
                    rec = world.round()
                    self.reason(rec, 'FILL_QUOTA')
                self.assertEqual(rec['fills']['low']['errno'], errno.EDQUOT)
                self.assertIs(self.ends(rec)['filler'], True)

    def test_s2d_interrupt_preserves_registration_and_observations(self):
        """R-211, R-253. The manager can see a host before ready. Interrupted judges keep their predecessors."""
        import backfill
        from release import Interrupted
        for owner, method, missing in ((backfill, 'wait_ready', list(enospc_round.JUDGED)),
                                       (enospc_round.Round, 'recover', ['low_space', 'reference']),
                                       (enospc_round.Round, 'readback', ['reference'])):
            with self.subTest(method=method):
                world = World(self)

                def interrupt(*args):
                    raise Interrupted(15)
                with mock.patch.object(owner, method, interrupt), self.assertRaises(Interrupted):
                    world.round()
                rec = world.saved()
                self.assertTrue(rec['private']['clones']['enospc']['registered'])
                self.assertTrue(rec['host_started'])
                self.assertEqual(rec['not_observed'], missing)
                self.assertIs(rec['ready'], method != 'wait_ready')
                self.assertEqual(len(rec['answers']), {'wait_ready': 0, 'recover': 5, 'readback': 7}[method])

    def test_s2d_a_host_that_does_not_end_keeps_its_directory(self):
        """S2D1-R-106: no delete under a live host, no PASS, and the ledger's row says so."""
        world = World(self)
        world.stop_works = False
        rec = world.round(seconds=4, CLEANUP_S=2.0, WORK_MIN_S=0.1)
        self.reason(rec, 'HOST_STOP')
        self.assertIsNot(self.ends(rec).get('host'), True)
        self.assertTrue((world.host_project / '.hoh/state.db').exists())

    def test_s2d_an_unknown_client_end_is_no_end(self):
        """S2D1-R-106: a client whose unit cannot be read may still start the host."""
        world = World(self)
        world.client_state = RuntimeError('no answer')
        rec = world.round(seconds=4, CLEANUP_S=2.0, WORK_MIN_S=0.1)
        self.reason(rec, 'HOST_STOP')
        rows = self.ends(rec)
        self.assertEqual(rows, {'client': None, 'host': None, 'filler': True})

    def test_s2d_an_unseen_filler_end_fails_the_round(self):
        """S2D1-R-106: every row of the ledger has to read back ended, not only the host's."""
        world = World(self)
        with mock.patch.object(enospc_round.Round, '_fillers_gone', side_effect=OSError('unreadable')):
            rec = world.round()
        self.reason(rec, 'ROUND_STOP')
        self.assertEqual(self.ends(rec), {'host': True, 'client': True, 'filler': None})

    def test_s2d_duties_are_registered_before_their_resource_starts(self):
        import owned
        world = World(self)
        register = owned.Owned.register

        def spy(ledger, kind, *args, **kw):
            world.calls.append(('register', kind))
            return register(ledger, kind, *args, **kw)
        with mock.patch.object(owned.Owned, 'register', spy):
            world.round()
        at = [call[0] if call[0] != 'register' else call for call in world.calls]
        self.assertLess(at.index(('register', 'host')), at.index('manager'))
        self.assertLess(at.index(('register', 'client')), at.index('host'))
        self.assertLess(at.index('host'), at.index(('register', 'filler')))

    def test_s2d_round_writes_the_record_when_a_step_fails(self):
        world = World(self)
        with mock.patch('shutil.copytree', side_effect=OSError('copy failed')):
            rec = world.round()
        self.reason(rec, 'ENOSPC_STEP')
        self.assertEqual(rec['steps'], ['clean', 'create', 'copy'])
        self.assertIn('copy failed', rec['failures'][0]['detail'])
        self.assertEqual((self.ends(rec), world.left()), ({}, ['lost+found', f'round-{world.exec_id}']))

    def test_s2d_round_fails_a_202_under_low_space(self):
        world = World(self)
        world.answer = lambda got, body: (world.accepted(body['command_id'], body['run_id'], body['expected_revision'] + 1)
                                          if got['status'] == 503 else got)
        rec = world.round()
        self.reason(rec, 'LOW_SPACE_ACCEPTED')

    def test_s2d_lost_found_must_be_a_real_directory_on_the_held_mount(self):
        for what in ('absent', 'link', 'other device'):
            with self.subTest(what=what):
                world = World(self)
                lost = world.mount / 'lost+found'
                lost.rename(world.dir / 'outside')
                if what == 'link':
                    lost.symlink_to(world.dir / 'outside')
                if what == 'other device':
                    lost.mkdir()
                    real, ino = os.fstat, lost.stat().st_ino

                    def device(fd):
                        st = real(fd)
                        return mock.Mock(st_dev=st.st_dev + 1) if st.st_ino == ino else st
                    world.patch(mock.patch('os.fstat', device))
                self.reason(world.round(), 'FACILITY_DIRTY')
                self.assertEqual(world.calls, [])

    def test_s2d_a_dirty_facility_is_refused_and_left(self):
        """S2D1-R-111: what a killed round left is named, kept, and nothing is started."""
        for name in ('round-old', 'lost+found/#12'):
            with self.subTest(name=name):
                world = World(self)
                (world.mount / name).mkdir()
                rec = world.round()
                self.reason(rec, 'FACILITY_DIRTY')
                self.assertIn(name.rpartition('/')[2], rec['failures'][0]['detail'])
                self.assertEqual(world.calls, [])
                self.assertTrue((world.mount / name).is_dir())

    def test_s2d_a_record_that_cannot_be_written_is_said_and_keeps_what_was_seen(self):
        """S2D1-R-109: no unbound file in the subcase's place, no silence, no fact reset."""
        import collect
        world = World(self)
        with mock.patch.object(collect, 'bound_json', side_effect=OSError(errno.EROFS, 'read-only')):
            world.round()
        self.assertFalse((world.ev / 'm4/enospc/record.json').exists())
        self.assertEqual((world.field['status'], world.field['reason']), ('FAIL', 'RECORD_WRITE'))
        self.assertEqual((world.field['seen']['status'], world.field['seen']['host_started']), ('PASS', True))
        self.assertIn('readback', world.field['seen']['steps'])
        self.assertTrue(any('m4/enospc/record.json' in line and 'read-only' in line for line in world.said))

    def test_s2d_no_late_answer_reaches_a_judge_or_recovery(self):
        for at, change in ((1, {'late': True, 'error': 'late'}), (4, {'late': True}),
                           (5, {'late': True}), (6, {'late': True}), (7, {'error': 'late'})):
            with self.subTest(at=at):
                world = World(self)
                world.answer = lambda got, body: {**got, **change} if len(world.sent) == at else got
                rec = world.round()
                self.assertEqual(rec['status'], 'FAIL')
                self.assertEqual(len(rec['answers']), at)
                self.assertNotIn('low_space', rec)
                self.assertFalse(world.alive)

    def test_s2d_a_hung_client_leaves_the_host_time_to_stop(self):
        """R-300. The client's alarm is caught by the ledger. The next stop takes 300 ms."""
        import private
        world = World(self)
        world.stopped = lambda: time.sleep(.3)
        with mock.patch.object(private.BarrierClient, 'stop', lambda client: time.sleep(10)):
            rec = world.round(seconds=8, CLEANUP_S=5, WORK_MIN_S=.01)
        self.assertFalse(world.alive)
        self.assertTrue(self.ends(rec)['host'])
        self.reason(rec, 'ROUND_DEADLINE')
        self.assertNotIn('rows', rec['steps'])

    def test_s2d_alarm_at_disarm_does_not_escape_the_bound(self):
        """R-300. Deliver the alarm before the first disarm takes effect."""
        from deadline import Deadline
        before, timer = signal.getsignal(signal.SIGALRM), signal.setitimer
        hit = False

        def disarm(which, seconds, interval=0):
            nonlocal hit
            if not seconds and not hit:
                hit = True
                signal.getsignal(signal.SIGALRM)(signal.SIGALRM, None)
            return timer(which, seconds, interval)

        try:
            with self.assertRaises(enospc_round.Late), mock.patch.object(signal, 'setitimer', disarm):
                with enospc_round._ends(Deadline.after(10)):
                    pass
            self.assertTrue(hit)
            self.assertEqual(signal.getitimer(signal.ITIMER_REAL), (0, 0))
            self.assertEqual(signal.getsignal(signal.SIGALRM), before)
        finally:
            timer(signal.ITIMER_REAL, 0)
            signal.signal(signal.SIGALRM, before)

    def test_s2d_an_interrupt_at_the_mask_cannot_skip_cleanup(self):
        """R-301. Interrupt just before blocking in emergency cleanup or just after blocking in ordinary stop."""
        import proc
        import release
        pid = os.getpid()
        start = proc.start_time(pid)
        change = signal.pthread_sigmask
        for ordinary in (False, True):
            with self.subTest(ordinary=ordinary):
                world = World(self)
                if not ordinary:
                    world.answer = mock.Mock(side_effect=OSError('abort after fill'))
                mask = change(signal.SIG_BLOCK, [])
                hit, stops = [], []
                world.stopped = lambda: stops.append(change(signal.SIG_BLOCK, []))

                def at_block(how, sigs):
                    if how == signal.SIG_BLOCK and sigs and not hit:
                        hit.append(True)
                        if ordinary:
                            change(how, sigs)
                            raise release.Interrupted(signal.SIGTERM)
                        self.assertGreater(pid, 1)
                        self.assertEqual((os.getpid(), proc.start_time(pid)), (pid, start))
                        signal.raise_signal(signal.SIGTERM)
                    return change(how, sigs)

                try:
                    with mock.patch.object(signal, 'pthread_sigmask', at_block), mock.patch.object(
                            release, 'run', lambda *args: world.round()):
                        rc = release.entry('backfill', None, world.ev, world.said.append)
                    self.assertEqual((rc, hit), (143, [True]))
                    self.assertEqual(change(signal.SIG_BLOCK, []), mask)
                    self.assertEqual(stops, [mask | enospc_round.INTERRUPTS])
                    self.assertFalse(world.alive)
                    self.assertFalse(list(world.mount.glob('*/filler-*')))
                    rec = world.saved()
                    self.reason(rec, 'ROUND_INTERRUPTED')
                    self.assertTrue(world.field['record'])
                    self.assertEqual(rec['steps'][-1], 'stop' if ordinary else 'low_space')
                    self.assertEqual(set(self.ends(rec).values()), {True})
                    self.assertNotIn('rows', rec['steps'])
                finally:
                    change(signal.SIG_SETMASK, mask)

    def test_s2d_sigterm_waits_for_ordinary_stop(self):
        """R-304. Reach stop without an earlier failure, then deliver SIGTERM to this thread."""
        import proc
        import release
        world = World(self)
        pid = os.getpid()
        start = proc.start_time(pid)
        pending = []

        def interrupt():
            self.assertGreater(pid, 1)
            self.assertEqual((os.getpid(), proc.start_time(pid)), (pid, start))
            signal.raise_signal(signal.SIGTERM)
            pending.append(signal.sigpending())

        world.stopped = interrupt
        with mock.patch.object(release, 'run', lambda *args: world.round()):
            rc = release.entry('backfill', None, world.ev, world.said.append)
        self.assertEqual(rc, 143)
        self.assertFalse(world.alive)
        self.assertEqual(pending, [{signal.SIGTERM}])
        rec = world.saved()
        self.assertEqual((rec['steps'][-1], rec['failures']), ('stop', []))
        self.reason(rec, 'ROUND_INTERRUPTED')
        self.assertEqual(set(self.ends(rec).values()), {True})

    def test_s2d_no_time_left_reports_budget_without_attempting_a_write(self):
        """R-307. There is no time even to write a separate record."""
        for seconds in (0, -1):
            with self.subTest(seconds=seconds):
                world = World(self)
                with mock.patch.object(enospc_round, '_write', wraps=enospc_round._write) as write:
                    rec = world.round(seconds)
                self.assertEqual(world.field, dict(name='enospc', status='NOT_EXECUTED', reason='ROUND_BUDGET',
                                                   record=None))
                write.assert_not_called()
                self.assertIsNone(rec)
                self.assertEqual((world.calls, world.left()), ([], ['lost+found']))

    def test_s2d_stop_after_effect_but_past_work_is_late(self):
        import private
        world = World(self)
        systemctl = private.Private.systemctl

        def late(*args):
            result = systemctl(*args)
            time.sleep(3)
            return result
        with mock.patch.object(private.Private, 'systemctl', late):
            rec = world.round(seconds=1.6, CLEANUP_S=.4, WORK_MIN_S=.01)
        self.assertFalse(world.alive)
        self.reason(rec, 'ROUND_DEADLINE')
        self.assertNotIn('rows', rec['steps'])

    def test_s2d_setup_stop_and_record_share_the_bound(self):
        import collect
        for where in ('mount', 'client', 'record'):
            with self.subTest(where=where):
                world = World(self)
                if where == 'mount':
                    world.patch(mock.patch.object(enospc, '_mountinfo', side_effect=lambda: time.sleep(3)))
                elif where == 'client':
                    world.client_state = OSError(errno.EIO, 'unit')
                else:
                    world.patch(mock.patch.object(collect, 'bound_json', side_effect=lambda *args: time.sleep(3)))
                start = time.monotonic()
                world.round(seconds=.8, CLEANUP_S=.35, WORK_MIN_S=.01)
                self.assertLess(time.monotonic() - start, 1.5)
                self.assertEqual(world.field['status'], 'FAIL')
                if where == 'mount':
                    self.assertEqual(world.calls, [])
                if where == 'record':
                    self.assertIsNone(world.field['record'])

    def test_s2d_signals_wait_until_stop_fillers_and_record_are_done(self):
        """R-208. Deliver one real signal to this thread during an emergency stop or the bound write."""
        import proc
        import release
        import collect
        pid = os.getpid()
        start = proc.start_time(pid)
        mask = signal.pthread_sigmask(signal.SIG_BLOCK, [])
        for when in ('stop', 'write'):
            with self.subTest(when=when):
                world = World(self)
                world.answer = mock.Mock(side_effect=OSError('abort after fill'))
                seen = []
                write = collect.bound_json

                def interrupt():
                    self.assertGreater(pid, 1)
                    self.assertEqual((os.getpid(), proc.start_time(pid)), (pid, start))
                    signal.raise_signal(signal.SIGTERM)
                    seen.append(signal.sigpending())

                def save(*args):
                    if when == 'write':
                        interrupt()
                    write(*args)
                if when == 'stop':
                    world.stopped = interrupt
                with mock.patch.object(collect, 'bound_json', save), mock.patch.object(
                        release, 'run', lambda *args: world.round()):
                    rc = release.entry('backfill', None, world.ev, world.said.append)
                self.assertEqual(rc, 143)
                self.assertEqual(signal.pthread_sigmask(signal.SIG_BLOCK, []), mask)
                self.assertEqual(seen, [{signal.SIGTERM}])
                self.assertFalse(world.alive)
                self.assertFalse(list(world.mount.glob('*/filler-*')))
                self.assertTrue(all(self.ends(world.saved()).values()))

    def test_s2d_a_step_ends_with_the_round_s_bound(self):
        """S2D1-R-108: a copy that hangs is ended by the work's bound; the cleanup has its own part."""
        world = World(self)
        started = time.monotonic()
        with mock.patch('shutil.copytree', side_effect=lambda *a: time.sleep(10)):
            rec = world.round(seconds=6, CLEANUP_S=5.0, WORK_MIN_S=0.1)
        self.assertLess(time.monotonic() - started, 5)
        self.reason(rec, 'ROUND_DEADLINE')
        self.assertEqual((rec['steps'][-1], world.left()), ('copy', ['lost+found', f'round-{world.exec_id}']))

    def test_s2d_too_little_time_starts_nothing(self):
        world = World(self)
        rec = world.round(seconds=99)   # 100 s are the cleanup's 40 and the least work's 60
        self.assertEqual((rec['status'], rec['reason']), ('NOT_EXECUTED', 'ROUND_BUDGET'))
        self.assertEqual((world.calls, world.left()), ([], ['lost+found']))

    def test_s2d_an_interrupt_ends_the_round_through_its_cleanup_and_goes_on(self):
        """S2D1-R-108: a cancel in the round, after its host started."""
        from release import Interrupted
        world = World(self)
        world.answer = mock.Mock(side_effect=Interrupted(15))
        with self.assertRaises(Interrupted):
            world.round()
        rec = world.saved()
        self.assertIsNotNone(rec, 'the interrupted round left no record')
        self.assertEqual((rec['status'], rec['reason'], rec['host_started']), ('FAIL', 'ROUND_INTERRUPTED', True))
        self.assertEqual(set(self.ends(rec).values()), {True})
        self.assertFalse(world.alive)
        self.assertTrue(world.host_project.is_dir())
        self.assertFalse(list(world.mount.glob('*/filler-*')))

    def test_s2d_round_client_starts_on_the_ledger(self):
        """One Owned( builds the round ledger. The candidate client() runs only as own(start=)."""
        tree = ast.parse((PKG / 'enospc_round.py').read_text())
        parents = {}
        for parent in ast.walk(tree):
            for child in ast.iter_child_nodes(parent):
                parents[child] = parent
        owned = []
        bare_client = []
        owned_client = []

        def inside_own_start(node):
            child, parent = node, parents.get(node)
            while parent is not None:
                if isinstance(child, (ast.Lambda, ast.FunctionDef, ast.AsyncFunctionDef)):
                    if isinstance(parent, ast.keyword) and parent.arg == 'start':
                        call = parents.get(parent)
                        return isinstance(call, ast.Call) and isinstance(call.func, ast.Attribute) \
                            and call.func.attr == 'own'
                    return False
                child, parent = parent, parents.get(parent)
            return False

        for node in ast.walk(tree):
            if not isinstance(node, ast.Call):
                continue
            func = node.func
            if isinstance(func, ast.Name) and func.id == 'Owned' or \
                    isinstance(func, ast.Attribute) and func.attr == 'Owned':
                owned.append(node.lineno)
            if isinstance(func, ast.Attribute) and func.attr == 'client':
                (owned_client if inside_own_start(node) else bare_client).append(node.lineno)
        self.assertEqual(bare_client, [], 'client() outside own(start=)')
        self.assertEqual(len(owned), 1, owned)
        self.assertGreaterEqual(len(owned_client), 1)


    def test_s2d_event_search_quotes_the_same_ids_as_the_row_search(self):
        world = World(self)
        select = world.select
        observed = []

        def read(helper, path, sql, mode):
            if 'instr(payload_json' in sql:
                observed.append(sql)
                return [('input.accepted',)] if "instr(payload_json, 's2d-it''s-0')" in sql else []
            return select(helper, path, sql, mode)
        original = enospc_round.Round.rows

        def quoted_rows(round_):
            round_.sent['send']['command_id'] = "s2d-it's-0"
            original(round_)

        import candidate_readback
        with mock.patch.object(candidate_readback, 'select', read), mock.patch.object(
                enospc_round.Round, 'rows', autospec=True, side_effect=quoted_rows):
            rec = world.round()
        self.assertIn("instr(payload_json, 's2d-it''s-0')", observed[0])
        self.assertIn('INPUT_ACCEPTED', _codes(rec))

    def test_s2d_the_refused_commands_are_looked_for_in_the_stopped_store(self):
        """S2D1-R-152: a row or an event of a refused command is seen, and only after the host's proven end."""
        for leak, want in (('command', 'COMMAND_ROW'), ('input', 'INPUT_ROW'), ('input.accepted', 'INPUT_ACCEPTED'),
                           ('public.message', 'PUBLIC_MESSAGE'), ('control', 'CONTROL_NOT_PERSISTED')):
            with self.subTest(leak=leak):
                world = World(self)
                world.leak = leak
                rec = world.round()
                self.reason(rec, want)
                self.assertEqual(rec['not_observed'], [])
                self.assertEqual({alive for table, alive in world.reads if table != 'artifacts'}, {False})

    def test_s2d_the_full_disk_needs_the_product_s_own_refusal(self):
        for status, want in ((202, 'LOW_SPACE_ACCEPTED'), (500, 'FULL_DISK_STATUS')):
            with self.subTest(status=status):
                world = World(self)

                def answer(got, body):
                    if world.disk.available() >= 4096:
                        return got
                    if status == 202:
                        return world.accepted(body['command_id'], body['run_id'], body['expected_revision'] + 1)
                    return dict(got, status=status)
                world.answer = answer
                self.reason(world.round(), want)

    def test_s2d_stopped_trees_keep_every_original_after_rotation(self):
        for name, code in (('attempts/a1/stderr', 'ATTEMPTS_CHANGED'), ('objects/old', 'OBJECTS_CHANGED')):
            for remove in (False, True):
                with self.subTest(name=name, remove=remove):
                    world = World(self)
                    # An unregistered object isolates the tree comparison from the artifact judge.
                    (world.project / '.hoh/objects/old').write_bytes(b'old')

                    def harm():
                        path = world.host_project / '.hoh' / name
                        if remove:
                            path.unlink()
                        else:
                            path.write_bytes(b'bad')
                    world.stopped = harm
                    rec = world.round()
                    self.assertEqual(rec['rotation']['status'], 'PASS')
                    self.reason(rec, code)
                    self.assertEqual(rec['failures'], [{'code': code, 'detail': 'stopped'}])

    def test_s2d_the_readback_sees_a_changed_and_a_lost_object(self):
        """Every registered object's file against its row, after the stop."""
        for harm, want in ((lambda hoh: (hoh / 'objects/aa/one').write_text('other'), 'OBJECT_CHANGED'),
                           (lambda hoh: (hoh / 'objects/bb/two').unlink(), 'OBJECT_MISSING')):
            with self.subTest(want=want):
                world = World(self)
                world.stopped = lambda world=world, harm=harm: harm(world.host_project / '.hoh')
                self.reason(world.round(), want)
        world = World(self)
        world.stopped = lambda: world.artifacts.pop('a1')
        rec = world.round()
        self.reason(rec, 'OBJECT_SET')
        self.assertIn('DELETIONS', _codes(rec))

    def test_s2d_a_round_that_did_not_observe_everything_is_no_pass(self):
        """S2D1-R-152."""
        world = World(self)
        with mock.patch.object(enospc_round.Round, 'readback', lambda self: None):
            rec = world.round()
        self.assertEqual((rec['status'], rec['reason'], rec['not_observed']),
                         ('INCOMPLETE', 'NOT_OBSERVED', ['reference']))


class Phase(unittest.TestCase):
    """S2D1-R-107: the round is one step of the phase's own leader, never of publishing a record."""

    def test_s2d_publishing_a_phase_never_starts_the_round(self):
        import phases
        world = World(self)
        out = world.ev / 'm4/phases'
        for status, before_stop in (('PASS', False), ('PASS', True), ('FAIL', False), ('FAIL', True)):
            phases._publish_phase(out, {'phase': 'backfill', 'status': status, 'reason': 'PHASE_TIMEOUT'},
                                  world.said.append, before_stop=before_stop)
        (out / 'backfill.json').unlink()
        with mock.patch.object(phases, 'record_dir', return_value=out):
            phases.not_executed('backfill', 'PHASE_FAILED', 'fixture_verify')
        self.assertEqual((world.calls, world.sent, world.left()), ([], [], ['lost+found']))
        self.assertFalse((world.ev / 'm4/enospc').exists())

    def phase(self, world, **bad):
        """The real release_phase, its two clones' subcases stood in; no probe ran, so of its release clauses only the
        round's counts here. (its code, its summary)"""
        import backfill
        import collect
        import scale_judge
        unpassed, passed = scale_judge.unpassed, dict.fromkeys(scale_judge.SCALE_CLAUSES, {'status': 'PASS'})

        def sub(name, project, launch, **kw):
            del project, launch, kw
            world.calls.append(('clone', name))
            return {'clone': name, 'status': 'PASS', 'reason': None, 'failures': [], 'index': {'digest': 'd'},
                    'host_down': True, 'resources_ended': True, **(bad if name == 'backfill-kill' else {})}
        try:
            with mock.patch.object(backfill, 'subcase', side_effect=sub), \
                    mock.patch.object(scale_judge, 'unpassed', lambda _clauses, field: unpassed(passed, field)):
                rc = backfill.release_phase(world.ev, 500, world.said.append)
        finally:
            summary = collect.read_bound(world.ev, world.ev / 'm4/backfill/phase.json')['backfill_phase']
        return rc, summary

    def test_s2d_the_phase_runs_the_round_once_after_both_clones(self):
        world = World(self)
        rc, summary = self.phase(world)
        self.assertEqual((rc, summary['status']), (0, 'PASS'))
        managers = [i for i, call in enumerate(world.calls) if call == ('manager', f'{world.exec_id}-enospc-backfill')]
        self.assertEqual(len(managers), 1, world.calls)
        self.assertGreater(managers[0], world.calls.index(('clone', 'backfill-kill')))
        self.assertEqual(summary['enospc_round']['status'], 'PASS', world.saved())

    def test_s2d_only_two_distinct_ordered_clones_admit_the_round(self):
        normal, kill = 'backfill-normal', 'backfill-kill'
        for names in ((), (normal,), (normal, normal), (kill, normal), (normal, kill, kill)):
            with self.subTest(names=names):
                world = World(self)
                world.evidence(names)
                with mock.patch.object(enospc_round, 'run') as run:
                    self.phase(world)
                self.assertEqual(run.call_count, 0)
                self.assertEqual(world.left(), ['lost+found'])

    def test_s2d_a_clone_that_failed_or_did_not_end_starts_no_round(self):
        for bad in ({'status': 'FAIL', 'reason': 'BACKFILL_READY_BOUND'}, {'resources_ended': False}):
            with self.subTest(bad=bad):
                world = World(self)
                _rc, summary = self.phase(world, **bad)
                self.assertNotIn(('manager', f'{world.exec_id}-enospc-backfill'), world.calls)
                self.assertNotIn('enospc_round', summary)
                self.assertFalse((world.ev / 'm4/enospc').exists())

    def test_s2d_failed_record_and_warning_fail_the_phase_and_keep_its_facts(self):
        """R-210. Fail the actual part file fsync, then the warning."""
        import collect
        import release
        sync = os.fsync
        world = World(self)

        def fsync(fd):
            if '/m4/enospc/' in os.readlink(f'/proc/self/fd/{fd}'):
                raise OSError(errno.EDQUOT, 'record')
            sync(fd)

        def say(line):
            if line.startswith('warning:'):
                raise OSError(errno.ENOSPC, 'warning')
        world.said = mock.Mock(append=say)
        with mock.patch('os.fsync', fsync), mock.patch.object(release, 'run', lambda *a: self.phase(world)[0]):
            rc = release.entry('backfill', None, world.ev, say)
        summary = collect.read_bound(world.ev, world.ev / 'm4/backfill/phase.json')['backfill_phase']
        self.assertEqual((rc, summary['status'], summary['reason'], summary['detail']),
                         (1, 'FAIL', 'RELEASE_CLAUSE', 'enospc: RECORD_WRITE'))
        self.assertEqual(list((world.ev / 'm4/enospc').iterdir()), [])
        field = summary['enospc_round']
        self.assertEqual(field['reason'], 'RECORD_WRITE')
        self.assertEqual(len(field['seen']['answers']), 7)
        self.assertEqual(Round.ends(field['seen']), {'client': True, 'host': True, 'filler': True})

    def test_s2d_a_round_that_did_not_pass_fails_its_phase(self):
        world = World(self)
        world.infra.unlink()
        rc, summary = self.phase(world)
        self.assertEqual((rc, summary['status'], summary['reason'], summary['detail']),
                         (1, 'FAIL', 'RELEASE_CLAUSE', 'enospc: FACILITY_MISSING'))
        self.assertEqual((summary['enospc_round']['status'], summary['enospc_round']['reason']),
                         ('FAIL', 'FACILITY_MISSING'))
        self.assertFalse(world.saved()['gate'])

    def test_s2d_phase_start_not_dispatch_starts_the_budget(self):
        """R-206. Simulate the phase gate taking 7 s and input reads another 5 s."""
        import backfill
        import phases
        world, got = World(self), {}
        start = time.monotonic()

        def dispatch(*args, **kwargs):
            with mock.patch.dict(os.environ, kwargs.get('env', {})), \
                    mock.patch.object(backfill, 'deadline_now', return_value=start + 12), \
                    mock.patch.object(enospc_round, 'run', side_effect=lambda *a: got.update(end=a[2].end)):
                self.phase(world)
            raise StopIteration
        with mock.patch.dict(os.environ, {'HOH_M4_LOCKS': 'fixture', 'HOH_M4_FEASIBILITY': '0'}), \
                mock.patch.object(phases, 'record_dir', return_value=world.ev / 'm4/phases'), \
                mock.patch.object(phases.locks, 'verify_inherited', return_value={'exec_id': world.exec_id, 'gate': False}), \
                mock.patch.object(phases.client, 'from_env', return_value={'ok': True}), \
                mock.patch.object(phases.lifecycle, 'bounded', return_value=560), \
                mock.patch.object(phases.lifecycle, 'Scoped', dispatch), self.assertRaises(StopIteration):
            phases._run_phase(mock.Mock(), 'backfill', ['unused'], None, dict.fromkeys(phases.PHASES, 500), world.said.append)
        self.assertAlmostEqual(got['end'], start + 500 - backfill.ROUND_RESERVE_S, delta=1)

    def test_s2d_the_round_gets_the_phase_s_time_less_a_reserve(self):
        import backfill
        world, got = World(self), {}
        with mock.patch.object(enospc_round, 'run', side_effect=lambda *a: got.update(bound=a[2])):
            before = time.monotonic()
            self.phase(world)
        self.assertGreaterEqual(backfill.ROUND_RESERVE_S, 20)
        self.assertAlmostEqual(got['bound'].end, before + 500 - backfill.ROUND_RESERVE_S, delta=5)

    def test_s2d_an_interrupted_round_interrupts_its_phase(self):
        from release import Interrupted
        world = World(self)
        world.answer = mock.Mock(side_effect=Interrupted(15))
        with self.assertRaises(Interrupted):
            self.phase(world)
        import collect
        summary = collect.read_bound(world.ev, world.ev / 'm4/backfill/phase.json')['backfill_phase']
        self.assertEqual((summary['status'], summary['reason']), ('FAIL', 'RELEASE_INTERRUPTED'))
        self.assertEqual((summary['enospc_round']['reason'], world.alive), ('ROUND_INTERRUPTED', False))


class StepTimes(unittest.TestCase):
    def test_s2d_step_times_reject_a_record_without_a_step(self):
        steps = {name: 1.0 for name in enospc.PHASE_STEPS}
        self.assertEqual(enospc.judge_step_times({'steps_s': steps})['status'], 'PASS')
        del steps['readback']
        got = enospc.judge_step_times({'steps_s': steps})
        self.assertEqual((got['status'], got['reason']), ('FAIL', 'OBSERVATION_INVALID'))

    def test_s2d_step_times_are_real_numbers(self):
        """S2D1-R-151: a step that is there but is no time is not a missing one."""
        for wrong in (True, -1, float('nan'), float('inf'), '1'):
            with self.subTest(wrong=wrong):
                got = enospc.judge_step_times({'install': wrong, 'integrity': 1, 'readback': 0.0})
                self.assertEqual(got['failures'], [{'code': 'OBSERVATION_INVALID', 'detail': 'facts.steps_s.install'}])

    def subcase(self, client_s=0.0, ready_s=0.0, index_s=0.0):
        """The real normal clone over a fake host: ready after `ready_s`, its index `index_s` later, the client ended
        `client_s` after its start. (record, the wall time around it)"""
        import backfill
        with tempfile.TemporaryDirectory(prefix='t10s2d1-steps-') as d:
            project = Path(d) / 'project'
            (project / '.hoh').mkdir(parents=True)
            ident = (os.getpid(), '1', 'b')
            line = (f'host_pid={ident[0]} host_start_time={ident[1]} boot_id={ident[2]} generation=1 '
                    'indexed_through={0} target_watermark=1 index_ready={1}\n')
            (project / '.hoh/host.log').write_text('ui.backfill.begin ' + line.format(0, 'false'))
            started = backfill.mono()

            class Client:
                def poll(self):
                    return 0 if backfill.mono() - started >= client_s else None

                def result(self):
                    return 0, ''

            def indexed():
                with open(project / '.hoh/host.log', 'a') as fh:
                    fh.write('ui.backfill.progress ' + line.format(1, 'true'))

            def ready(*_a, **_kw):
                time.sleep(ready_s)
                got = {'identity': ident, 'host': {}, 'ready_mono': backfill.mono()}
                timer = threading.Timer(index_s, indexed)
                timer.start()
                self.addCleanup(timer.join)
                return got
            launch = backfill.Launch(client=lambda ledger: Client(), unit=lambda pid: {'MainPID': str(pid)},
                                     stop=lambda: {'exit': 0})
            with mock.patch.object(backfill, 'wait_ready', side_effect=ready):
                rec = backfill.subcase('backfill-normal', project, launch, kill_it=False, out=None,
                                       deadline=backfill.deadline_now() + 5)
            return rec, backfill.mono() - started

    def test_s2d_backfill_record_names_each_serial_step(self):
        rec, _wall = self.subcase()
        self.assertIn('steps_s', rec)
        for name in enospc.CLONE_STEPS:
            self.assertIn(name, rec['steps_s'], name)
        for name in ('first_ready', 'index', 'client', 'stop'):
            self.assertIsInstance(rec['steps_s'][name], (int, float), name)
        for name in ('rebind', 'integrity', 'outbox', 'kill_restart', 'probe_ready', 'readback'):
            self.assertIsNone(rec['steps_s'][name], name)

    def test_s2d_the_steps_of_a_clone_never_add_up_to_more_than_its_time(self):
        """S2D1-R-153: the client runs beside the first ready and the index, and the index begins at the ready host."""
        rec, wall = self.subcase(client_s=0.6, ready_s=0.2, index_s=0.2)
        steps = rec['steps_s']
        self.assertLessEqual(sum(v for v in steps.values() if v is not None), wall, steps)
        self.assertAlmostEqual(sum(v for v in steps.values() if v is not None), rec['steps_wall_s'], delta=0.001)
        for name, want in (('first_ready', 0.2), ('index', 0.2), ('client', 0.2)):
            self.assertAlmostEqual(steps[name], want, delta=0.15, msg=steps)
        self.assertGreaterEqual(rec['concurrent_s']['client_end'], 0.5)

    def test_s2d_a_mark_stays_between_the_last_one_and_now(self):
        import backfill
        steps = backfill.Steps()
        steps.mark('a', steps.last - 5)
        self.assertEqual(steps.spans['a'], 0.0)
        steps.mark('b', backfill.mono() + 5)
        self.assertLess(steps.spans['b'], 1)
        steps.drop('b')
        self.assertNotIn('b', steps.spans)
        self.assertAlmostEqual(sum(steps.spans.values()), steps.last - steps.started, delta=0.001)

    def phase(self, **kill):
        """The phase's summary over two stood-in clones with all their steps, the kill clone's changed by `kill`. Its
        release clauses, of no probe and no facility, are left out."""
        import backfill
        import collect
        import scale_judge
        world = World(self)
        world.infra.unlink()

        def sub(name, project, launch, **kw):
            del project, launch, kw
            apart = 'kill_restart' if name == 'backfill-normal' else 'probe_ready'
            steps = {step: None if step == apart else 0.5 for step in enospc.CLONE_STEPS}
            steps.update({'other': 0.0, 'integrity': 1.5, 'readback': 2.25, **(kill if name == 'backfill-kill' else {})})
            return {'clone': name, 'status': 'PASS', 'reason': None, 'failures': [], 'index': {'digest': 'd'},
                    'host_down': True, 'resources_ended': True, 'steps_s': steps}
        with mock.patch.object(backfill, 'subcase', side_effect=sub), \
                mock.patch.object(scale_judge, 'unpassed', return_value=[]):
            self.assertEqual(backfill.release_phase(world.ev, 500, lambda text: None), 0)
        return collect.read_bound(world.ev, world.ev / 'm4/backfill/phase.json')['backfill_phase']

    def test_s2d_phase_record_names_install_integrity_and_readback(self):
        summary = self.phase()
        self.assertIsInstance(summary['steps_s']['install'], (int, float))
        self.assertGreaterEqual(summary['steps_s']['install'], 0)
        self.assertEqual(summary['steps_s']['integrity'], 3.0)
        self.assertEqual(summary['steps_s']['readback'], 4.5)
        self.assertEqual(summary['steps_clones'], ['backfill-normal', 'backfill-kill'])

    def test_s2d_a_phase_sum_leaves_out_a_clone_without_every_step(self):
        """S2D1-R-153: half a clone's times are no fast clone; a bool is no time."""
        for kill in ({'client': None}, {'readback': True}):
            with self.subTest(kill=kill):
                summary = self.phase(**kill)
                self.assertEqual((summary['steps_s']['integrity'], summary['steps_s']['readback']), (1.5, 2.25))
                self.assertEqual(summary['steps_clones'], ['backfill-normal'])


if __name__ == '__main__':
    unittest.main()

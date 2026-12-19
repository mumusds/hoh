"""M4 pre-QA package PK1 (REQ-064): the m4measure cleanup rows the low 24 review left in the M4 low backlog.

Each class is one backlog item, named in its docstring, with its fault rows named the way the low 24 tables name
theirs. The rules are DC-LOW24-CLEANUP-3's (reports/reviews/M4-low24.md): every object inside its own fault boundary
(E2), an identity that could not be read is never GONE (E3), every fault named with its step and errno where the caller
reads the result, a release that failed never replaces the fault before it (E4). The low 24 scenario and fakes are
used through the module (`low24.<name>`), so none of its TestCases runs twice.
"""
import collections
import contextlib
import errno
import io
import json
import os
import signal
import subprocess
import sys
import time
import unittest
from pathlib import Path
from unittest import mock

import test_m4measure_low24 as low24

lifecycle, prepare_wrap, proc = low24.lifecycle, low24.prepare_wrap, low24.proc


def _pidfds():
    return low24.Low24Fix6.pidfds()


def _denied(code, path):
    return (PermissionError if code in (errno.EACCES, errno.EPERM) else OSError)(code, os.strerror(code), str(path))


def _children(test, n):
    return [low24.Low24Fix5c.child(test) for _ in range(n)]


class Pk1Register(unittest.TestCase):
    """FIX5C-N1: a read Manifest.register makes for a registration (the group unit's MainPID stat, a cgroup's identity
    stat) raised OSError, or IndexError for a stat that does not parse, out of Guardian.handle, which answers only a
    ValueError or KeyError: the client got no reply (the serve loop logged bad_request, or ended on the IndexError). Each
    is a refused registration named by its step and errno, as a process registration is (fix 5c (b), E3)."""

    def setUp(self):
        self.root = low24._root(self)

    def guardian(self, name):
        import guardian
        directory = self.root / name
        (directory / 'state').mkdir(parents=True)
        g = guardian.Guardian(directory / 'state', directory / 'sock')
        g.hello = {'exec_id': 'pk1'}
        g.manifest = lifecycle.Manifest({})
        self.addCleanup(g.manifest.close)
        return g, directory

    def test_pk1_fix5c_n1_a_registration_read_that_fails_is_refused_by_name(self):
        (child, _start), = _children(self, 1)
        unit = 'hoh-m4-pk1-host.service'
        cgroups = self.root / 'cgroups'
        (cgroups / unit).mkdir(parents=True)
        shown = {'exit': 0, 'LoadState': 'loaded', 'ControlGroup': '/' + unit, 'InvocationID': 'ours',
                 'MainPID': str(child.pid)}
        real_stat, real_start = os.stat, lifecycle.start_time

        def stat(path, *args, **kw):
            if Path(path) == cgroups / unit:
                raise _denied(errno.EACCES, path)
            return real_stat(path, *args, **kw)

        def unparsed(pid):
            if pid == child.pid:
                raise IndexError('list index out of range')
            return real_start(pid)

        unit_item = {'kind': 'unit', 'name': unit, 'runtime_dir': '/run/user/test', 'role': 'host', 'group': 'release'}
        cgroup_item = {'kind': 'cgroup', 'path': '/' + unit, 'role': 'attempt', 'group': 'release'}
        cells = {  # cell: (item, fault, the step and errno its error names, whether it names the main process)
            'main process stat': (unit_item, low24.Low24Fix5c.stat_fault(child.pid), 'step=process stat; errno=EIO',
                                  True),
            'main process stat unparsed': (unit_item, mock.patch.object(lifecycle, 'start_time', unparsed),
                                           'step=process stat: ', True),
            'unit identity stat': (unit_item, mock.patch.object(os, 'stat', stat), 'step=identity stat; errno=EACCES',
                                   False),
            'cgroup identity stat': (cgroup_item, mock.patch.object(os, 'stat', stat),
                                     'step=identity stat; errno=EACCES', False),
        }
        for cell, (item, fault, named, main) in cells.items():
            with self.subTest(cell=cell):
                g, directory = self.guardian(cell.replace(' ', '-'))
                with mock.patch.object(lifecycle, 'CGROUP_ROOT', cgroups), \
                        mock.patch.object(g.manifest, 'scope_state', lambda *args, **kw: dict(shown)), fault:
                    reply = g.handle({'op': 'register', 'item': dict(item)}, [])
                self.assertFalse(reply['ok'], reply)
                self.assertIn(named, reply['error'])
                self.assertIn('not registered', reply['error'])
                if main:
                    self.assertIn(f'main process {child.pid} of {unit}', reply['error'])
                self.assertEqual((g.manifest.units, g.manifest.cgroups, g.manifest.processes), ([], [], []))
                lines = (directory / 'state' / 'guardian.jsonl').read_text().splitlines()
                self.assertEqual([(json.loads(line)['event'], json.loads(line)['ok']) for line in lines],
                                 [('register', False)])
        self.assertIsNone(child.poll())


class Pk1Hello(unittest.TestCase):
    """FIX5C-N2: Guardian.on_hello read the runner's (and its own) cgroup with proc.cgroup_of, which answers '' on any
    error; Manifest drops an empty protected cgroup, so the runner's cgroup went unprotected in check_containment. A
    hello whose runner or guardian cgroup cannot be read (or has no cgroup v2 line) is refused by name and releases the
    lock descriptors and the runner's pidfd, as the runner check of fix 5c (c) does."""

    def setUp(self):
        self.root = low24._root(self)

    def test_pk1_fix5c_n2_a_cgroup_the_hello_cannot_read_refuses_the_hello(self):
        import guardian
        (child, start), = _children(self, 1)
        real_read = Path.read_text
        cells = {  # cell: (whose cgroup file, its read, the words the error names)
            'runner EACCES': (child.pid, errno.EACCES, ('runner', 'step=process cgroup; errno=EACCES')),
            'runner EIO': (child.pid, errno.EIO, ('runner', 'step=process cgroup; errno=EIO')),
            'guardian EACCES': (os.getpid(), errno.EACCES, ('guardian', 'step=process cgroup; errno=EACCES')),
            'runner without a cgroup v2 line': (child.pid, '1:name=systemd:/pk1\n', ('runner', 'no cgroup v2 line')),
        }
        for cell, (pid, effect, words) in cells.items():
            with self.subTest(cell=cell):
                directory = self.root / cell.replace(' ', '-')
                (directory / 'state').mkdir(parents=True)
                g = guardian.Guardian(directory / 'state', directory / 'sock')
                fds, held = [], {}
                for name in ('slot', 'measure'):
                    path = directory / name
                    path.write_text('')
                    fds.append(os.open(path, os.O_RDONLY))
                    st = os.fstat(fds[-1])
                    held[name] = {'path': str(path), 'dev': st.st_dev, 'ino': st.st_ino}
                msg = {'op': 'hello', 'exec_id': 'pk1', 'runner': {'pid': child.pid, 'start': start}, 'locks': held,
                       'deadlines': {}, 'real_env': {}}

                def read_text(path, *args, pid=pid, effect=effect, **kw):
                    if str(path) == f'/proc/{pid}/cgroup':
                        if isinstance(effect, int):
                            raise _denied(effect, path)
                        return effect
                    return real_read(path, *args, **kw)

                before = _pidfds()
                try:
                    with mock.patch.object(guardian, 'holds_lock', return_value=True), \
                            mock.patch.object(Path, 'read_text', read_text):
                        reply = g.handle(msg, list(fds))
                finally:
                    still = []
                    for fd in fds:
                        with contextlib.suppress(OSError):
                            os.fstat(fd)
                            still.append(fd)
                            os.close(fd)
                    # A hello this test could not refuse holds its runner pidfd and its scope watch: released here.
                    accepted = (g.runner_fd, g.watch)
                    if g.runner_fd is not None:
                        os.close(g.runner_fd)
                    if g.watch is not None:
                        g.watch.close()
                self.assertFalse(reply['ok'], reply)
                for word in words:
                    self.assertIn(word, reply['error'])
                self.assertEqual(still, [], 'a refused hello keeps the lock descriptors')
                self.assertEqual(accepted, (None, None))
                self.assertEqual((g.hello, g.lock_fds, g.manifest), (None, [], None))
                self.assertEqual(_pidfds() - before, set(), 'a refused hello keeps the runner pidfd')
        self.assertIsNone(child.poll())


class Pk1GroupTeardown(unittest.TestCase):
    """FIX5C-N3, FIX6-N2 and fix 2's leftover: group_teardown called ended()/send() raw in its process loop,
    cgroup_state raw for the attempt cgroups, units and scopes, and remove_root without a per-root boundary. One OSError
    left group_teardown (the guardian then recorded one line, no steps) and every later object lost its step. Each object
    now runs in its own fault boundary (E2): the fault is named with its step and errno, the proof is not ok, and every
    other object still gets its step (a root only when nothing failed before, as before)."""

    unit = 'hoh-m4-host.service'
    scopes = ('hoh-m4-outer-1.scope', 'hoh-m4-outer-2.scope')

    def setUp(self):
        self.root = low24._root(self)

    def scenario(self, cell):
        parent = (self.root / cell.replace(' ', '-')).resolve()
        parent.mkdir()
        m = lifecycle.Manifest({})
        self.addCleanup(m.close)
        children = _children(self, 2)
        for child, start in children:
            m.register({'kind': 'process', 'pid': child.pid, 'start': start, 'role': 'member', 'group': 'release'})
        m.cgroups += [{'path': f'/attempt-{n}', 'dev': 1, 'ino': 10 + n, 'role': 'attempt', 'group': 'release'}
                      for n in (1, 2)]
        m.units.append({'name': self.unit, 'runtime_dir': '/run/user/test', 'role': 'host', 'group': 'release',
                        'cgroup': '/host', 'dev': 1, 'ino': 20, 'invocation_id': 'ours'})
        m.scopes += [{'name': name, 'cgroup': f'/outer-{n}', 'dev': 1, 'ino': 30 + n, 'role': 'outer',
                      'group': 'release'} for n, name in enumerate(self.scopes, 1)]
        roots = []
        for name in ('m4-release-first', 'm4-release-second'):
            root = parent / name
            (root / 'sub').mkdir(parents=True)
            (root / 'sub' / 'file').write_text('x')
            st = root.stat()
            m.roots.append({'path': str(root), 'dev': st.st_dev, 'ino': st.st_ino, 'group': 'release'})
            roots.append(root)
        return parent, m, [child for child, _start in children], roots

    # DC-PK1-LIFE P10 (PK1-R-450): per injected fault the stages the fakes saw, in order, compared by EQUALITY (old
    # oracle kept: each object's step row, the others killed, stopped or removed). The order: the attempt cgroups'
    # product cancel (a readback, cgroup.kill, the wait's readback and the recorded one), the host unit (its answer,
    # its blocking stop, the readback), each outer scope (stop, its answer after the stop: R-301, the readback), each
    # process's SIGKILL (a poll that answers is a wait, not a stage: only a failed one is), and the roots' removal
    # (their closes) only when nothing failed before them. Each row: the stages before the fault, the fault, every
    # later stage. The 'process poll' row records the product as it is: the liveness check that fails comes before
    # the SIGKILL, so that process gets none (its row unreadable); the next process still gets its own.
    N3_ATTEMPT = ['readback /attempt-1', 'cgroup.kill /attempt-1', 'readback /attempt-1', 'readback /attempt-1']
    N3_ATTEMPT2 = ['readback /attempt-2', 'cgroup.kill /attempt-2', 'readback /attempt-2', 'readback /attempt-2']
    N3_HOST = ['readback /host', 'show hoh-m4-host.service', 'stop hoh-m4-host.service', 'readback /host']
    N3_OUTER1 = ['readback /outer-1', 'stop hoh-m4-outer-1.scope', 'show hoh-m4-outer-1.scope', 'readback /outer-1']
    N3_OUTER2 = ['readback /outer-2', 'stop hoh-m4-outer-2.scope', 'show hoh-m4-outer-2.scope', 'readback /outer-2']
    N3_KILLS = ['signal victim SIGKILL', 'signal other SIGKILL']
    N3_UPTO_PROCESSES = [*N3_ATTEMPT, *N3_ATTEMPT2, *N3_HOST, *N3_OUTER1, *N3_OUTER2]
    N3_LOG = {
        'process poll': [*N3_UPTO_PROCESSES, 'poll victim failed ENOMEM', 'signal other SIGKILL'],
        'process signal': [*N3_UPTO_PROCESSES, 'signal victim SIGKILL failed EIO', 'signal other SIGKILL'],
        'root close': [*N3_UPTO_PROCESSES, *N3_KILLS, 'close root first failed EINTR', 'close root second'],
        'attempt state': ['readback /attempt-1 failed EACCES', *N3_ATTEMPT2, *N3_HOST, *N3_OUTER1, *N3_OUTER2,
                          *N3_KILLS],
        'unit state': [*N3_ATTEMPT, *N3_ATTEMPT2, 'readback /host failed EACCES', 'readback /host failed EACCES',
                       *N3_OUTER1, *N3_OUTER2, *N3_KILLS],
        'scope state': [*N3_ATTEMPT, *N3_ATTEMPT2, *N3_HOST, 'readback /outer-1 failed EACCES',
                        'readback /outer-1 failed EACCES', *N3_OUTER2, *N3_KILLS],
    }

    def test_pk1_fix5c_n3_fix6_n2_one_object_that_fails_never_costs_the_others_their_step(self):
        cells = {  # cell: (the label of the object that fails, its step, errno)
            'process poll': ('process {victim} (member)', 'pidfd poll', errno.ENOMEM),
            'process signal': ('process {victim} (member)', 'signal', errno.EIO),
            'root close': ('root {first}', 'root close', errno.EINTR),
            'attempt state': ('attempt cgroup /attempt-1', 'directory open', errno.EACCES),
            'unit state': (f'unit {self.unit}', 'directory open', errno.EACCES),
            'scope state': (f'scope {self.scopes[0]}', 'directory open', errno.EACCES),
        }
        for cell, (label, step, code) in cells.items():
            with self.subTest(cell=cell):
                parent, m, (victim, other), (first, second) = self.scenario(cell)
                victim_fd = m.processes[0]['fd']
                broken = {'attempt state': '/attempt-1', 'unit state': '/host', 'scope state': '/outer-1'}.get(cell)
                killed, stopped, fired, log = [], [], [], []
                real_select, real_signal, real_close = lifecycle.select.select, signal.pidfd_send_signal, os.close
                target = low24._identity(first.stat())
                roots = {target: 'root first', low24._identity(second.stat()): 'root second'}
                roles = {victim.pid: 'victim', other.pid: 'other'}

                def state(path, ident):
                    if path == broken:
                        fired.append(path)
                        log.append(f'readback {path} failed {errno.errorcode[code]}')
                        raise lifecycle.at_step(_denied(code, path), 'directory open', False)
                    log.append(f'readback {path}')
                    if path in killed or path in stopped:
                        return 'empty'
                    return 'populated'

                def kill(path, ident):
                    killed.append(path)
                    log.append(f'cgroup.kill {path}')
                    return 'killed'

                def systemctl(args, runtime_dir):
                    stopped.append({self.unit: '/host', **{s: f'/outer-{n}' for n, s in enumerate(self.scopes, 1)}}
                                   [args[-1]])
                    log.append(f'{args[0]} {args[-1]}')
                    return {'argv': args, 'exit': 0, 'stderr': ''}

                def shown(name, *args, **kw):
                    log.append(f'show {name}')
                    return answer(name)

                def answer(name):
                    # Fix 3 fake extension (DC-PK1-LIFE P2, PK1-R-301): a scope is proven stopped only by the answer
                    # read after its stop, so the fake manager answers a unit it stopped as gone (not-found).
                    path = {self.unit: '/host', **{s: f'/outer-{n}' for n, s in enumerate(self.scopes, 1)}}.get(name)
                    if path in stopped:
                        return {'exit': 0, 'LoadState': 'not-found', 'ActiveState': 'inactive', 'SubState': 'dead',
                                'InvocationID': ''}
                    return {'exit': 0, 'LoadState': 'loaded', 'ActiveState': 'active', 'SubState': 'running',
                            'InvocationID': 'ours'}

                def poll(read, write, error, timeout):
                    if cell == 'process poll' and read and read[0] == victim_fd:
                        fired.append(victim_fd)
                        log.append(f'poll victim failed {errno.errorcode[code]}')  # a poll that answers is a wait
                        raise OSError(code, os.strerror(code))
                    return real_select(read, write, error, timeout)

                def send(fd, sig):
                    who = roles.get(_f4_pidfd_pid(fd))
                    if cell == 'process signal' and fd == victim_fd:
                        fired.append(fd)
                        log.append(f'signal {who} {signal.Signals(sig).name} failed {errno.errorcode[code]}')
                        raise OSError(code, os.strerror(code))
                    log.append(f'signal {who} {signal.Signals(sig).name}')
                    return real_signal(fd, sig)

                def close(fd):
                    hit = False
                    name = None
                    with contextlib.suppress(OSError):
                        name = roots.get(low24._identity(os.fstat(fd)))
                        if name is None and _f4_pidfd_pid(fd) in roles:
                            name = 'pidfd ' + roles[_f4_pidfd_pid(fd)]
                    if cell == 'root close' and not fired:
                        with contextlib.suppress(OSError):
                            hit = low24._identity(os.fstat(fd)) == target
                    real_close(fd)
                    if hit:
                        fired.append(fd)
                        log.append(f'close {name} failed {errno.errorcode[code]}')
                        raise InterruptedError(code, os.strerror(code))
                    if name:
                        log.append(f'close {name}')

                with mock.patch.object(lifecycle, 'cgroup_state', state), \
                        mock.patch.object(lifecycle, 'cgroup_kill', kill), \
                        mock.patch.object(m, 'systemctl', systemctl), \
                        mock.patch.object(m, 'scope_state', shown), \
                        mock.patch.object(lifecycle.select, 'select', poll), \
                        mock.patch.object(signal, 'pidfd_send_signal', send), \
                        mock.patch.object(os, 'close', close), \
                        mock.patch.object(lifecycle, 'KILL_GRACE', 2.0), \
                        mock.patch.object(lifecycle.disk, 'DISK_PARENT', parent):
                    proof = m.group_teardown(time.monotonic() + 20)
                self.assertTrue(fired, 'the fault never fired')
                self.assertEqual(log, self.N3_LOG[cell], (cell, log))
                self.assertFalse(proof['ok'], proof)
                label = label.format(victim=victim.pid, first=first)
                detail = f'step={step}; errno={errno.errorcode[code]}'
                self.assertTrue(any(line.startswith(label) and detail in line for line in proof['problems']),
                                (label, detail, proof['problems']))
                steps = proof['steps']
                # Every object has its step row; every other object got its step.
                self.assertEqual([row['path'] for row in steps['product_cancel']['cgroups']], ['/attempt-1', '/attempt-2'])
                self.assertIn('/attempt-2', killed)
                self.assertEqual([row['name'] for row in steps['units']], [self.unit])
                self.assertEqual([row['name'] for row in steps['scopes']], list(self.scopes))
                self.assertIn('/outer-2', stopped)
                if cell != 'unit state':
                    self.assertIn('/host', stopped)
                rows = {row['pid']: row for row in steps['processes']}
                self.assertEqual(sorted(rows), sorted([victim.pid, other.pid]))
                self.assertEqual((rows[other.pid]['signals'], rows[other.pid]['result']), (['SIGKILL'], 'ended'))
                self.assertEqual(other.wait(5), -signal.SIGKILL)
                if cell.startswith('process'):
                    self.assertNotEqual(rows[victim.pid]['result'], 'ended')
                    self.assertIsNone(victim.poll(), 'a process whose check failed was killed')
                if cell == 'root close':
                    results = [(row['path'], row['result']) for row in steps['roots']]
                    self.assertEqual([path for path, _result in results], [str(first), str(second)])
                    self.assertNotIn(results[0][1], ('removed', 'absent'))
                    self.assertEqual(results[1][1], 'removed')
                    self.assertFalse(second.exists(), 'the other root was not removed')
                    self.assertFalse(any(str(second) in line for line in proof['problems']), proof['problems'])
                else:  # a fault before the roots keeps them for diagnosis, as any problem does
                    self.assertEqual({row['result'] for row in steps['roots']}, {'kept_for_diagnosis'})
                    self.assertTrue(first.exists() and second.exists())


def _f4_pidfd_pid(fd):
    """The pid a real pidfd names (its /proc/self/fdinfo `Pid:`), or None for any other descriptor."""
    with contextlib.suppress(OSError):
        for line in Path(f'/proc/self/fdinfo/{fd}').read_text().splitlines():
            if line.startswith('Pid:'):
                return int(line.split()[1])
    return None


def _f4_logged(log, inner, label):
    """DC-PK1-LIFE P10: `inner` wrapped (it still answers): its stage `label(*args)` (None: not a stage) written to
    `log` once it returned, or with `failed <errno>` when it raised."""
    def call(*args, **kw):
        line = label(*args)
        try:
            got = inner(*args, **kw)
        except OSError as exc:
            if line:
                log.append(f'{line} failed {errno.errorcode.get(exc.errno, exc.errno)}')
            raise
        if line:
            log.append(line)
        return got
    return call


def _f4_close(log, inner, pids, fds=lambda fd: None):
    """os.close logged: `close pidfd <role>` for a pidfd of a pid in `pids` (pid -> role), `close <name>` for a
    descriptor `fds(fd)` names; any other descriptor is no stage."""
    return _f4_logged(log, inner, lambda fd: (f'close {fds(fd)}' if fds(fd) else
                                              f'close pidfd {pids[_f4_pidfd_pid(fd)]}' if _f4_pidfd_pid(fd) in pids
                                              else None))


def _f4_record(log, inner, *names):
    """os.replace logged: `record <name>` for the records `names` (their atomic rename: the record written)."""
    return _f4_logged(log, inner, lambda src, dst, *a: f'record {Path(dst).name}' if Path(dst).name in names else None)


def _f4_call(log, inner, label):
    """A faked call logged as the stage `label`."""
    return _f4_logged(log, inner, lambda *a: label)


_F4_SWEEP = {'unit show': 'show', 'unit stop': 'stop', 'kill write': 'cgroup.kill', 'signal': 'signal',
             'pidfd close': 'close pidfd'}


def _f4_sweep_log(case, steps=tuple(_F4_SWEEP)):
    """DC-PK1-LIFE P10: the stages of a low24._CleanupSweep in order, read at the fake's own site hook (`hit`, every
    primitive passes it): a manager show or stop, a cgroup.kill write, a signal (named from the fake's `sent` once it
    went), a pidfd close; one that failed carries its errno. Reads, polls and walks are waits, not stages. Returns a
    function that renders the log; its `add` enters a stage a test's own fake saw (in the same order)."""
    log, real = [], case.hit

    def hit(op, step, subject):
        if step not in steps:
            return real(op, step, subject)
        entry = [_F4_SWEEP[step], subject, len(case.sent), '']
        log.append(entry)
        try:
            return real(op, step, subject)
        except OSError as exc:
            entry[3] = f' failed {errno.errorcode[exc.errno]}'
            raise

    case.hit = hit

    def lines():
        return [entry if isinstance(entry, str) else
                f'{entry[0]} {signal.Signals(case.sent[entry[2]][1]).name} {entry[1]}' if entry[0] == 'signal'
                and not entry[3] else f'{entry[0]} {entry[1]}{entry[3]}' for entry in log]
    lines.add = log.append
    return lines


class Pk1Release(unittest.TestCase):
    """FIX6-N1 = ADD-1 = LOW24-R-650 (the rest): Tracked.close and Manifest.forget_group stopped at the first os.close
    that failed, so the later pidfds leaked (forget_group also kept the group's rows, one of them naming a released
    descriptor); in --reap that raise left the finally and skipped reap.json. Linux releases a descriptor whatever close
    returns: each row is released in its own boundary and the faults (`pidfd close`) are returned for the caller's
    record (as Manifest.close since fix 6)."""

    failing_close = low24.Low24Fix6.failing_close

    def setUp(self):
        self.root = low24._root(self)

    def released(self, before):
        """The pidfds held now and not in `before` (released here through the real close for the next cell)."""
        left = _pidfds() - before
        for fd in left:
            low24.Low24Fix6._CLOSE(fd)
        return left

    def tracked(self, children):
        t = prepare_wrap.Tracked('/pk1.scope', (1, 2), None)
        with mock.patch.object(prepare_wrap, 'process_cgroup', lambda pid: '/pk1.scope'):  # the scope's members
            for child, start in children:
                self.assertEqual(t.add(child.pid, start, record=False), [])
        return t

    def test_pk1_fix6_n1_tracked_close_releases_every_row_and_returns_the_faults(self):
        """DC-PK1-LIFE P10 (PK1-R-450): a TABLE of one row (the first row's pidfd close EINTR); the closes in order by
        EQUALITY: the fault, then the later row's close. The old assertions are kept."""
        children = _children(self, 2)
        (first, _), (second, _) = children
        before = _pidfds()
        t = self.tracked(children)
        log = []
        with self.failing_close(first.pid):
            with mock.patch.object(os, 'close', _f4_close(log, os.close, {first.pid: 'first', second.pid: 'second'})):
                faults = t.close()
        self.assertEqual(log, ['close pidfd first failed EINTR', 'close pidfd second'])
        self.assertEqual([(f.what, f.step, f.errno) for f in faults],
                         [(f'pidfd of {first.pid} not released', 'pidfd close', errno.EINTR)])
        self.assertEqual([row['fd'] for row in t.rows.values()], [None, None])
        self.assertEqual(self.released(before), set(), 'a pidfd after the failed close was not released')

    def test_pk1_fix6_n1_forget_group_releases_every_row_forgets_the_group_and_returns_the_faults(self):
        children = _children(self, 3)
        before = _pidfds()
        m = lifecycle.Manifest({})
        for (child, start), group in zip(children, ('release', 'release', 'measure')):
            m.register({'kind': 'process', 'pid': child.pid, 'start': start, 'role': 'member', 'group': group})
        outside = m.processes[2]['fd']
        log, roles = [], {children[0][0].pid: 'first', children[1][0].pid: 'second', children[2][0].pid: 'outside'}
        with self.failing_close(children[0][0].pid):
            with mock.patch.object(os, 'close', _f4_close(log, os.close, roles)):
                faults = m.forget_group('release')
        # DC-PK1-LIFE P10 (PK1-R-450): the closes in order by EQUALITY: the fault, then the group's later row; the row
        # outside the group is never closed.
        self.assertEqual(log, ['close pidfd first failed EINTR', 'close pidfd second'])
        self.assertEqual([(f.what, f.step, f.errno) for f in faults],
                         [(f'pidfd of {children[0][0].pid} not released', 'pidfd close', errno.EINTR)])
        self.assertEqual([(p['pid'], p['fd']) for p in m.processes], [(children[2][0].pid, outside)])
        os.fstat(outside)  # the row outside the group keeps its pidfd
        self.assertEqual(self.released(before), {outside}, 'a pidfd of the group was not released')

    def test_pk1_fix6_n1_a_release_that_fails_in_reap_still_writes_reap_json_and_fails_by_name(self):
        """DC-PK1-LIFE P10 (PK1-R-450): a TABLE of one row (the descendant's pidfd close fails EINTR); the stages the
        fakes saw, in order, compared by EQUALITY: the wrapper check's own release (its start is not the wrapper's),
        the pass, the recorded pid's check, then the fault and every later stage: reap.json. The old assertions
        (rc 1, not ok, the release named in reap.json and in what was said, no pidfd left) are kept."""
        (child, start), = _children(self, 1)
        out = self.root / 'out'
        out.mkdir()
        (out / 'wrapper.json').write_text(json.dumps({
            'exec_id': 'pk1', 'wrapper': {'pid': os.getpid(), 'start': 'not-this-start'},
            'scope': {'name': 'hoh-m4-prepare-pk1.scope', 'cgroup': '/pk1.scope', 'dev': 1, 'ino': 2,
                      'invocation_id': 'ours'}}))
        (out / 'descendants.jsonl').write_text(json.dumps({'pid': child.pid, 'start': start, 'role': 'descendant'})
                                               + '\n')
        said, before, log = [], _pidfds(), []
        with mock.patch.object(prepare_wrap, 'real_env', return_value={}), \
                mock.patch.object(prepare_wrap, 'reap_pass', return_value={'ok': True, 'problems': [],
                                                                           'processes': []}), \
                mock.patch.object(prepare_wrap, 'recorded_alive', return_value=False), \
                mock.patch.object(prepare_wrap, 'process_cgroup', lambda pid: '/pk1.scope'), \
                self.failing_close(child.pid):
            with mock.patch.object(os, 'close', _f4_close(log, os.close, {child.pid: 'descendant',
                                                                          os.getpid(): 'wrapper'})), \
                    mock.patch.object(os, 'replace', _f4_record(log, os.replace, 'reap.json')), \
                    mock.patch.object(prepare_wrap, 'reap_pass', _f4_call(log, prepare_wrap.reap_pass, 'pass')), \
                    mock.patch.object(prepare_wrap, 'recorded_alive', _f4_call(log, prepare_wrap.recorded_alive,
                                                                               'alive check')):
                rc = prepare_wrap.reap(out, said.append, kill_grace=0)
        self.assertEqual(log, ['close pidfd wrapper', 'pass', 'alive check',  # before the fault
                               'close pidfd descendant failed EINTR',  # the fault
                               'record reap.json'])  # every later stage
        body = json.loads((out / 'reap.json').read_text())
        self.assertEqual((rc, body['ok']), (1, False), body)
        named = f'pidfd of {child.pid} not released: step=pidfd close; errno=EINTR'
        self.assertTrue(any(named in line for line in body['problems']), body['problems'])
        self.assertTrue(said and said[-1].startswith('FAIL') and named in said[-1], said)
        self.assertEqual(self.released(before), set())

    def test_pk1_fix6_n1_the_wrapper_records_a_release_that_failed_and_fails(self):
        children = _children(self, 2)
        (first, _), _second = children
        before = _pidfds()
        t = self.tracked(children)
        w = prepare_wrap.Wrap.__new__(prepare_wrap.Wrap)
        w.rec, said = {}, []
        w.say = said.append
        with self.failing_close(first.pid):
            released = w.release_tracked(t)
        named = f'pidfd of {first.pid} not released: step=pidfd close; errno=EINTR'
        self.assertFalse(released)
        self.assertEqual(len(w.rec['not_released']), 1, w.rec)
        self.assertIn(named, w.rec['not_released'][0])
        self.assertTrue(said and said[-1].startswith('FAIL') and named in said[-1], said)
        self.assertEqual(self.released(before), set())


class Pk1ReleaseWording(unittest.TestCase):
    """LOW24-R-651: in cgroup_signal a member's pidfd close that failed after its signal was entered as 'member X not
    signalled'. It is a release (E4): 'pidfd of X not released', as pidfd_for and Manifest.close name it; the signal
    stands."""

    inject = low24.Low24Fix5Sweep.inject

    def test_pk1_r651_a_release_that_failed_after_the_signal_is_named_a_release(self):
        for entry in ('cleanup', 'reap_pass'):
            with self.subTest(entry=entry):
                case = low24._CleanupSweep(low24._root(self), entry)
                victim = case.pids[0]
                self.inject(case, lambda step, subject, n, victim=victim: errno.EINTR
                            if (step, subject) == ('pidfd close', victim) else None)
                proof = case.run()
                self.assertFalse(proof['ok'], proof)
                self.assertIn((victim, signal.SIGTERM), case.sent)
                lines = [line for line in proof['problems'] if 'step=pidfd close' in line]
                named = f'pidfd of {victim} not released: step=pidfd close; errno=EINTR'
                self.assertTrue(lines and all(named in line for line in lines), lines)
                self.assertFalse(any(f'member {victim} not signalled' in line for line in proof['problems']),
                                 proof['problems'])


class Pk1ReapRecords(unittest.TestCase):
    """LOW24-R-453 = LOW24-R-656: --reap refused only scope-field defects with a reap.json record; a wrapper field that
    is not a record (a list, no pid, a pid that is not a number), a scope name that is not text, a truncated or
    unreadable descendants.jsonl left reap() with a traceback and no record. Each is refused like the other early
    refusals: reap.json (ok false, recorded_gone false) naming the file, FAIL said, return 1, no pass."""

    def setUp(self):
        self.root = low24._root(self)

    def test_pk1_r453_a_malformed_record_writes_reap_json_and_returns_1(self):
        scope = {'name': 'hoh-m4-prepare-pk1.scope', 'cgroup': '/pk1.scope', 'dev': 1, 'ino': 2,
                 'invocation_id': 'ours'}
        gone = {'pid': os.getpid(), 'start': 'not-this-start'}  # pidfd_for: another start time, the wrapper is gone

        def record(**changes):
            return {'exec_id': 'pk1', 'scope': scope, 'wrapper': gone, **changes}

        good = json.dumps({'pid': 1, 'start': '2', 'role': 'descendant'}) + '\n'
        cells = {  # cell: (wrapper.json, descendants.jsonl text or an errno its read fails with, the file named)
            'wrapper a list': (record(wrapper=[]), None, 'wrapper.json'),
            'wrapper without a pid': (record(wrapper={}), None, 'wrapper.json'),
            'wrapper pid not a number': (record(wrapper={'pid': 'x', 'start': '1'}), None, 'wrapper.json'),
            'scope name not text': (record(scope=dict(scope, name=5)), None, 'wrapper.json'),
            'scope cgroup not text': (record(scope=dict(scope, cgroup=['/pk1.scope'])), None, 'wrapper.json'),
            'descendants truncated': (record(), good + '{"pid": 12', 'descendants.jsonl'),
            'descendants unreadable': (record(), errno.EACCES, 'descendants.jsonl'),
        }
        real_read = Path.read_text
        for cell, (wrapper, descendants, named) in cells.items():
            with self.subTest(cell=cell):
                out = self.root / cell.replace(' ', '-')
                out.mkdir()
                (out / 'wrapper.json').write_text(json.dumps(wrapper))
                if descendants is not None:
                    (out / 'descendants.jsonl').write_text(good if isinstance(descendants, int) else descendants)

                def read_text(path, *args, descendants=descendants, out=out, **kw):
                    if isinstance(descendants, int) and Path(path) == out / 'descendants.jsonl':
                        raise _denied(descendants, path)
                    return real_read(path, *args, **kw)

                said, before = [], _pidfds()
                with mock.patch.object(prepare_wrap, 'real_env', return_value={}), \
                        mock.patch.object(prepare_wrap, 'reap_pass', side_effect=AssertionError('a pass ran')), \
                        mock.patch.object(Path, 'read_text', read_text):
                    rc = prepare_wrap.reap(out, said.append, kill_grace=0)
                self.assertEqual(rc, 1)
                body = json.loads((out / 'reap.json').read_text())
                self.assertEqual((body['ok'], body['recorded_gone']), (False, False), body)
                self.assertIn(str(out / named), body['problems'][0])
                self.assertTrue(said and said[0].startswith('FAIL') and named in said[0], said)
                self.assertEqual(_pidfds() - before, set())



class Pk1LedgerOrder(unittest.TestCase):
    """LOW24-R-652: the E5 sweep fails one site at a time, so its property 3 (the problems name the step and errno)
    never sees two faults of one call: with the record's occurrence order dropped (FaultRecord.ordered without its sort,
    review 6's mutant M2) every sweep row still passes. A close that fails in the finally of a read that failed is
    entered after that read (E4, R-507/R-506): a row per released descriptor, the interrupted read first."""

    pairs = (  # (the read or write that fails, the close of its descriptor that fails after it)
        ('cgroup.events read', 'cgroup.events close'),
        ('cgroup.procs read', 'cgroup.procs close'),
        ('kill write', 'cgroup.kill close'),
        ('identity check', 'directory close'),
    )

    def test_pk1_r652_a_close_fault_is_entered_after_the_read_it_interrupted(self):
        for entry in ('cleanup', 'reap_pass'):
            for read, close in self.pairs:
                with self.subTest(entry=entry, read=read, close=close):
                    case = low24._CleanupSweep(low24._root(self), entry)
                    original, fired = case.hit, collections.Counter()

                    def hit(op, step, subject, case=case, original=original, read=read, close=close, fired=fired):
                        if case.fault is False:
                            return
                        original(op, step, subject)
                        # The descriptor reads only: the reap scan's Path.read_text of cgroup.procs has no os.close.
                        if subject == case.first and step in (read, close) and op != 'Path.read_text':
                            fired[step] += 1
                            code = errno.EIO if step == read else errno.EINTR
                            raise OSError(code, os.strerror(code), str(subject))
                    case.hit = hit
                    proof = case.run()
                    self.assertTrue(fired[read] and fired[close], fired)
                    self.assertFalse(proof['ok'], proof)
                    lines = proof['problems']
                    reads = [i for i, line in enumerate(lines) if f'step={read}; errno=EIO' in line]
                    closes = [i for i, line in enumerate(lines) if f'step={close}; errno=EINTR' in line]
                    self.assertTrue(reads and closes, lines)
                    self.assertLess(reads[0], closes[0], lines)


class Pk1RootEntryClose(unittest.TestCase):
    """LOW24-R-700: the marker `closing('root entry close')` is reset by `closed()` after a close that did not fail
    (_one_mount, _rm_fd); without the reset (review 7's mutant MC10) a later body fault of the same root is named that
    close. A stat EIO in _rm_fd's removal of an entry the mount scan has already visited (and closed) is named by its
    errno, never `step=root entry close`; the other root is still removed and the next pass finishes the first."""

    def test_pk1_r700_a_body_fault_after_a_released_entry_is_not_named_its_close(self):
        parent = (low24._root(self) / 'r700').resolve()
        parent.mkdir()
        m, roots = lifecycle.Manifest({}), []
        for name in ('m4-release-first', 'm4-release-second'):
            root = parent / name
            (root / 'sub').mkdir(parents=True)
            (root / 'sub' / 'file').write_text('x')
            st = root.stat()
            m.roots.append({'path': str(root), 'dev': st.st_dev, 'ino': st.st_ino})
            roots.append(root)
        first, second = roots
        target = low24._identity((first / 'sub').stat())
        real_stat, visits = os.stat, []

        def stat(path, *args, dir_fd=None, follow_symlinks=True, **kw):
            if dir_fd is not None and path == 'file':
                with contextlib.suppress(OSError):
                    if low24._identity(os.fstat(dir_fd)) == target:
                        visits.append(path)
                if len(visits) == 2:  # the mount scan's visit first, the removal's second
                    visits.append('fired')
                    raise OSError(errno.EIO, os.strerror(errno.EIO), path)
            return real_stat(path, *args, dir_fd=dir_fd, follow_symlinks=follow_symlinks, **kw)

        with mock.patch.object(lifecycle.disk, 'DISK_PARENT', parent), mock.patch.object(os, 'stat', stat):
            proof = m.cleanup(time.monotonic() + 10)
        self.assertEqual(visits.count('fired'), 1, 'the removal never reached the entry')
        self.assertFalse(proof['ok'], proof)
        rows = {row['path']: row['result'] for row in proof['steps']['roots']}
        self.assertEqual(rows[str(second)], 'removed')
        self.assertIn('errno=EIO', rows[str(first)])
        self.assertNotIn('root entry close', rows[str(first)])
        line = next(line for line in proof['problems'] if line.startswith(f'root {first}'))
        self.assertIn('errno=EIO', line)
        self.assertNotIn('step=root entry close', line)
        with mock.patch.object(lifecycle.disk, 'DISK_PARENT', parent):
            again = m.cleanup(time.monotonic() + 10)
        self.assertTrue(again['ok'], again)
        self.assertFalse(first.exists() or second.exists())


class Pk1UnreadableChild(unittest.TestCase):
    """LOW24-R-653: os.fwalk opens and closes its own descriptors in the os module, out of the E5 recorder's sight, so
    no sweep row fails them: with cgroup_signal's walk made blind to an unopenable child (onerror dropped, mutant M653)
    every sweep row still passes. A child cgroup the walk cannot open (mode 0o000) is that scope's named fault at each
    entry point (`subtree walk`, EACCES), never an escape and never an empty subtree; every other object still gets
    its phase (the sweep's own properties)."""

    # DC-PK1-LIFE P10 (PK1-R-450): per entry the stages after the walk's fault, in order, by EQUALITY (the fault itself
    # is the os.fwalk open of `sealed`, out of the fake's sight: its named line is the old oracle). The first scope's
    # member found before the walk reached `sealed` still gets its SIGTERM; every other object its phase.
    R653_LOG = {
        # the registered processes' SIGTERM, each scope's SIGTERM through its walk, the host unit stopped, each
        # process's SIGKILL, each scope's cgroup.kill, the caller's release of the held pidfds
        'cleanup': ['signal SIGTERM 5000001', 'signal SIGTERM 5000002',
                    'signal SIGTERM 5000001', 'close pidfd 5000001', 'signal SIGTERM 5000002', 'close pidfd 5000002',
                    'show host.service', 'stop host.service', 'signal SIGKILL 5000001', 'signal SIGKILL 5000002',
                    'cgroup.kill hoh-m4-prepare-first.scope', 'cgroup.kill hoh-m4-prepare-second.scope',
                    'close pidfd 5000001', 'close pidfd 5000002'],
        # the scan's release of the moved process's pidfd, the held pidfds' SIGTERM, the scope's walk (both members,
        # the moved one's pidfd released), then the forced cgroup.kill, the stop by name, the caller's release
        'reap_pass': ['close pidfd 5000003', 'signal SIGTERM 5000001', 'signal SIGTERM 5000002',
                      'signal SIGTERM 5000001', 'close pidfd 5000001', 'signal SIGTERM 5000002', 'close pidfd 5000002',
                      'close pidfd 5000003', 'cgroup.kill hoh-m4-prepare-first.scope',
                      'show hoh-m4-prepare-first.scope', 'stop hoh-m4-prepare-first.scope',
                      'close pidfd 5000001', 'close pidfd 5000002'],
    }

    def test_pk1_r653_an_unopenable_child_cgroup_is_a_named_walk_fault_at_each_entry_point(self):
        for entry in ('cleanup', 'reap_pass'):
            with self.subTest(entry=entry):
                root = self.root = low24._root(self)  # check_actions reads self.root
                case = low24._CleanupSweep(root, entry)
                sealed = root / case.first / 'sealed'
                sealed.mkdir()
                sealed.chmod(0)
                self.addCleanup(sealed.chmod, 0o700)  # before the root's removal (cleanups run last first)
                stages = _f4_sweep_log(case)
                proof = case.run()
                self.assertEqual(stages(), self.R653_LOG[entry], entry)
                self.assertFalse(proof['ok'], proof)
                detail = 'step=subtree walk; errno=EACCES'
                self.assertTrue(any(case.first in line and detail in line for line in proof['problems']),
                                proof['problems'])
                low24.Low24Fix5Sweep.check_actions(self, case, proof, case.first)


class Pk1UncheckedPhase(unittest.TestCase):
    """FIX5C-N4: a process whose identity read failed stays registered unchecked (`reheld`), and the cleanup enters
    that fault in its ledger. The entry's phase said `restore` whoever held the row again, Manifest.restore or the
    wrapper's takeover (`restored_manifest`): the phase names the function that could not check it."""

    child = low24.Low24Fix5c.child
    stat_fault = staticmethod(low24.Low24Fix5c.stat_fault)

    def setUp(self):
        self.root = low24._root(self)

    def takeover(self, child, start):
        import argparse
        import wrapper
        state = self.root / 'guardian'
        state.mkdir()
        (state / 'manifest.json').write_text(json.dumps({'manifest': {'processes': [], 'protected': [],
                                                                      'protected_paths': {}}}))
        run = wrapper.Run.__new__(wrapper.Run)
        run.state, run.real_env, run.child, run.out, run.guardian_fd = state, {}, child, self.root, None
        # Q-N1b: the workload record as Run.run writes it, with the cgroup read after the child's pidfd.
        run.rec = {'work_scope': {}, 'workload': {'start': start, 'cgroup': lifecycle.process_cgroup(child.pid)}}
        run.a = argparse.Namespace(barrier=None)
        return run.restored_manifest()

    def restore(self, child, start):
        return lifecycle.Manifest.restore({}, {'processes': [{'pid': child.pid, 'start': start, 'role': 'workload'}],
                                               'protected': [], 'protected_paths': {}})

    def test_pk1_fix5c_n4_an_unchecked_process_is_entered_under_the_function_that_held_it(self):
        for function, held in (('restore', self.restore), ('restored_manifest', self.takeover)):
            with self.subTest(function=function):
                self.root = low24._root(self)
                child, start = self.child()
                with self.stat_fault(child.pid):
                    m = held(child, start)
                self.addCleanup(m.close)
                with self.stat_fault(child.pid):
                    proof = m.cleanup(time.monotonic() + 0.5)
                self.assertFalse(proof['ok'], proof)
                head = f'process {child.pid} (workload) {function}: process {child.pid} (start {start}) not checked: '
                lines = [line for line in proof['problems'] if line.startswith(f'process {child.pid} ')]
                self.assertEqual(len(lines), 1, proof['problems'])
                self.assertTrue(lines[0].startswith(head + 'step=process stat; errno=EIO'), lines)
                self.assertIsNone(child.poll())


class Pk1UnprovenReadback(unittest.TestCase):
    """FIX6-N3: a service record with neither an InvocationID nor a mark while a unit is loaded at its name is never
    stopped by name and fails the proof (LOW24-R-603, `identity_unrecorded`). The readback then ends at once on the
    manager's answer (a loaded unit of no proven origin is not waited for), and its row said `stopped`: a row of a
    proof that failed for that very object said the object stopped. The row says `not proven ours`; a record with an
    identity whose name shows another unit, and a name with nothing loaded, still read back `stopped`."""

    def test_pk1_fix6_n3_an_unproven_service_never_reads_back_stopped(self):
        name = 'pk1-fix6-n3.service'
        running = {'exit': 0, 'LoadState': 'loaded', 'ActiveState': 'active', 'SubState': 'running',
                   'InvocationID': '', 'Environment': ''}
        gone = {'exit': 0, 'LoadState': 'not-found', 'ActiveState': 'inactive', 'SubState': 'dead',
                'InvocationID': '', 'Environment': ''}
        cells = {
            'absent': ({}, running, 'not proven ours', False),
            'empty': ({'invocation_id': '', 'mark': ''}, dict(running, InvocationID='theirs'), 'not proven ours', False),
            'another origin': ({'invocation_id': 'ours', 'mark': 'x1'}, dict(running, InvocationID='theirs'), 'stopped',
                               True),
            'not loaded': ({}, gone, 'stopped', True),
        }
        for cell, (record, shown, readback, ok) in cells.items():
            with self.subTest(record=cell):
                root = low24._root(self)
                directory = root / name
                directory.mkdir()
                for file, text in (('cgroup.events', 'populated 0\n'), ('cgroup.procs', ''), ('cgroup.kill', '')):
                    (directory / file).write_text(text)
                dev, ino = low24._identity(directory.stat())
                m = lifecycle.Manifest({})
                m.scopes.append({'name': name, 'role': 'descendant', 'cgroup': '/' + name, 'dev': dev, 'ino': ino,
                                 **record})
                stops = []
                with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                        mock.patch.object(lifecycle, 'KILL_GRACE', 0), \
                        mock.patch.object(m, 'scope_state', lambda *args, **kw: dict(shown)), \
                        mock.patch.object(m, 'systemctl', lambda args, rt: stops.append(args) or {'exit': 0}):
                    proof = m.cleanup(time.monotonic() + 5)
                self.assertEqual(stops, [])
                self.assertEqual(proof['ok'], ok, proof)
                manager = proof['steps']['scopes'][0]['manager']
                self.assertEqual(manager['readback_result'], readback, manager)
                self.assertEqual(manager['readback']['LoadState'], shown['LoadState'])


class Pk1ServiceStages(unittest.TestCase):
    """LOW24-R-657: the E5 scenario had no registered service. A service's manager calls are one sweep site whatever
    the stage (scope_state's caller line), and the sweep fails a site on every visit: a service whose stop-stage show
    fault is entered nowhere (mutant MS4, `ledger.add('stop', fault)` after stop_service's first show dropped) still
    fails every row, since the readback's show fails too and names the same step. Here a registered service in the E5
    scenario fails ONE stage's manager call (the stop stage's show, its stop, the readback's first show) and answers
    stopped otherwise: that stage's fault alone fails the proof, named under its phase, and every other object still
    gets its phase (the sweep's own `group` property: both scopes killed, the host unit stopped by name)."""

    service = 'pk1-r657.service'
    # DC-PK1-LIFE P10 (PK1-R-450): the stages after the service's manager calls, every row the same: each registered
    # process's SIGTERM, each scope's SIGTERM through its walk (the pidfd closed after it; the service's cgroup is the
    # first scope's), the host unit's show and stop, each process's SIGKILL, each scope's cgroup.kill. Then the
    # service's readback and the caller's release of the held pidfds.
    R657_GROUP = ['signal SIGTERM 5000001', 'signal SIGTERM 5000002',
                  'signal SIGTERM 5000001', 'close pidfd 5000001', 'signal SIGTERM 5000002', 'close pidfd 5000002',
                  'signal SIGTERM 5000001', 'close pidfd 5000001', 'show host.service', 'stop host.service',
                  'signal SIGKILL 5000001', 'signal SIGKILL 5000002', 'cgroup.kill hoh-m4-prepare-first.scope',
                  'cgroup.kill hoh-m4-prepare-second.scope']
    R657_END = ['close pidfd 5000001', 'close pidfd 5000002']

    def r657_log(self, verb, visit, failed):
        """The whole row: the service's stop stage (its show, its stop: none after a show that failed), the group, its
        readback (a show that failed is read again), the end; `failed` on the one manager call that fails."""
        s = self.service
        shown, stopped, readback = [f'show {s}'], [f'stop {s}'], [f'show {s}']
        if (verb, visit) == ('show', 1):
            shown, stopped = [f'show {s} {failed}'], []
        elif verb == 'stop':
            stopped = [f'stop {s} {failed}']
        else:
            readback = [f'show {s} {failed}', f'show {s}']
        return [*shown, *stopped, *self.R657_GROUP, *readback, *self.R657_END]

    def test_pk1_r657_a_service_fault_in_one_stage_alone_fails_the_proof(self):
        for verb, visit, phase in (('show', 1, 'stop'), ('stop', 1, 'stop'), ('show', 2, 'readback')):
            for code in (errno.EACCES, errno.EIO, errno.ENOMEM):
                with self.subTest(verb=verb, visit=visit, error=errno.errorcode[code]):
                    self.check_stage(verb, visit, phase, code)

    def check_stage(self, verb, visit, phase, code):
        self.root = low24._root(self)
        case = low24._CleanupSweep(self.root, 'cleanup')
        case.manifest.scopes.append(dict(name=self.service, role='descendant', cgroup='/' + case.first,
                                         dev=case.tracked.ident[0], ino=case.tracked.ident[1], invocation_id='ours'))
        visits, stops = collections.Counter(), []

        def failing(at):
            visits[at] += 1
            if (at, visits[at]) == (verb, visit):
                raise _denied(code, self.service)

        stages = _f4_sweep_log(case)

        def logged(at, unit):  # P10: the service's own manager calls, the fault's errno on the one that failed
            try:
                failing(at)
            except OSError as exc:
                stages.add(f'{at} {unit} failed {errno.errorcode[exc.errno]}')
                raise
            stages.add(f'{at} {unit}')

        def show(unit, *args, **kw):
            if unit != self.service:
                stages.add(f'show {unit}')
                return case.states[unit]
            logged('show', unit)
            return dict(exit=0, LoadState='loaded', ActiveState='inactive', SubState='dead', InvocationID='ours')

        def stop(args, runtime_dir):
            if args[-1] != self.service:
                answer = case.manager(['systemctl', '--user', *args])  # Manifest.systemctl answers a dict
                return {'argv': args, 'exit': answer.returncode, 'stderr': answer.stderr}
            stops.append(list(args))  # the attempt, also when it fails
            logged('stop', args[-1])
            return {'argv': args, 'exit': 0, 'stderr': ''}

        with mock.patch.object(case.manifest, 'scope_state', show), \
                mock.patch.object(case.manifest, 'systemctl', stop):
            proof = low24.Low24Fix5Sweep.group(self, case)
        self.assertEqual(stages(), self.r657_log(verb, visit, f'failed {errno.errorcode[code]}'))
        self.assertFalse(proof['ok'], proof)
        detail = f'step=unit {verb}; errno={errno.errorcode[code]}'
        named = [line for line in proof['problems'] if line.startswith(f'scope {self.service} {phase}: ')
                 and detail in line]
        self.assertEqual(len(named), 1, proof['problems'])
        self.assertEqual([s[0] for s in case.stops], [case.host])
        self.assertEqual(stops, [] if (verb, visit) == ('show', 1) else [['stop', '--no-block', self.service]])
        self.assertFalse(case.fds, 'pidfd leaked')


# ---- fix 1: DC-PK1-LIFE (the lifetime rules as primitives, .hoh-dev/m4-preqa/dc-pk1-life.md) ------------------------
# Each class below drives the entry point the finding names (Wrap.run, reap() as `--reap` calls it, Guardian.handle and
# the teardown it drives, Manifest.register / cleanup / reap_pass) and asserts its exit code and its persisted terminal
# record. Their expectations are written from the fault each cell injects, never from the product's wording.

class _WrapRun:
    """Wrap.run driven to its end with fakes for systemd-run, the manager and the scope's cgroup: no unit is started
    and nothing is signalled. The gate's child is a real `sleep` of the test's own (its pidfd and start time are real;
    it is killed by the test's cleanup); the command `ends` with `command_rc` at the first wait; the pass is `passes`
    (default: one proven pass that touches nothing)."""

    unit = 'hoh-m4-prepare-pk1f1.scope'

    def __init__(self, test, root=None, command_rc=0, passes=None):
        base = low24._root(test)
        self.out = base / 'out'
        self.out.mkdir()
        self.lock_path = base / 'measure.lock'
        self.lock_path.write_text('')
        (self.child, self.start), = _children(test, 1)
        self.said, self.actions, self.passes = [], [], []
        self.command_rc, self.pass_results = command_rc, list(passes or [{'ok': True, 'problems': [], 'processes': []}])
        w = prepare_wrap.Wrap.__new__(prepare_wrap.Wrap)
        w.out, w.ls, w.argv, w.root, w.say = self.out, object(), ['fake'], root, self.said.append
        w.forward_grace, w.kill_grace, w.env, w.exec_id, w.unit, w.pending = 1.0, 0, {}, 'pk1f1', self.unit, []
        w.rec = {'exec_id': 'pk1f1', 'signals': [], 'wrapper': {'pid': os.getpid(), 'start': 'pk1f1'}}
        w.lock_fd = -1
        w.scope_argv = lambda: []
        self.locks = []

        def take_lock():
            w.lock_fd = os.open(self.lock_path, os.O_RDONLY)
            self.locks.append(w.lock_fd)
        w.take_lock = take_lock
        self.w = w

    def run(self, *extra):
        """Wrap.run once: (its return or the exception that left it, wrapper.json or None)."""
        child = self.child

        class Child:
            pid = child.pid

            @staticmethod
            def poll():
                return None

            @staticmethod
            def wait(timeout=None):
                return self.command_rc

        gate = mock.Mock(child=Child, release=lambda: self.actions.append('release'),
                         abort=lambda: self.actions.append('abort'))

        def one_pass(tracked, *args):
            self.passes.append(sorted(tracked.rows))
            return dict(self.pass_results[min(len(self.passes), len(self.pass_results)) - 1])
        shown = {'exit': 0, 'Id': self.unit, 'LoadState': 'loaded', 'ControlGroup': '/' + self.unit,
                 'InvocationID': 'ours'}
        with contextlib.ExitStack() as stack:
            stack.enter_context(mock.patch.dict(os.environ))
            os.environ.pop('HOH_M4_LOCKS', None)
            for target, name, value in (
                    (prepare_wrap.disk, 'on_disk', lambda path: {'device': 'pk1f1'}),
                    (prepare_wrap, 'loaded_scopes', lambda *args: []),
                    (prepare_wrap.signal, 'signal', lambda *args: None),
                    (prepare_wrap, 'Gated', lambda *args, **kw: gate),
                    (prepare_wrap, 'cgroup_of', lambda pid: '/' + self.unit),
                    (prepare_wrap, 'show', lambda unit, env: dict(shown)),
                    (lifecycle, 'cgroup_id', lambda path: (1, 2)),
                    (prepare_wrap, 'process_cgroup', lambda pid: '/' + self.unit),
                    (prepare_wrap, 'reap_pass', one_pass), *extra):
                stack.enter_context(mock.patch.object(target, name, value))
            try:
                result = self.w.run()
            except Exception as exc:  # noqa: BLE001 -- the test reports what left the entry point
                result = exc
        path = self.out / 'wrapper.json'
        try:
            rec = json.loads(path.read_text())
        except FileNotFoundError:
            rec = None
        return result, rec


class Pk1F1Records(unittest.TestCase):
    """DC-PK1-LIFE M5 (PK1-R-106, PK1-R-107, PK1-R-150): every record --reap reads is validated as a whole before any
    row is used, and whether descendants.jsonl is present is decided by reading it (FileNotFoundError only, never
    Path.exists, which on CPython 3.14 answers False on any OSError). Driven through reap() as `--reap` calls it: one
    invalid row refuses the whole reap with reap.json naming the file, the row and the field, rc 1, and no pass."""

    def setUp(self):
        self.root = low24._root(self)

    def reap(self, out, extra=()):
        said, passes, signals, before = [], [], [], _pidfds()

        def one_pass(*args, **kw):
            passes.append(args)
            return {'ok': True, 'problems': [], 'processes': []}
        with contextlib.ExitStack() as stack:
            for target, name, value in ((prepare_wrap, 'real_env', lambda: {}), (prepare_wrap, 'reap_pass', one_pass),
                                        (signal, 'pidfd_send_signal', lambda fd, sig: signals.append(sig)), *extra):
                stack.enter_context(mock.patch.object(target, name, value))
            try:
                rc = prepare_wrap.reap(out, said.append, kill_grace=0)
            except Exception as exc:  # noqa: BLE001 -- what left the entry point is the finding
                rc = exc
        body = json.loads((out / 'reap.json').read_text()) if (out / 'reap.json').is_file() else None
        return rc, body, said, passes, signals, _pidfds() - before

    def scenario(self, cell, wrapper=None, leader=None, rows=None):
        out = self.root / cell.replace(' ', '-')
        out.mkdir()
        record = {'exec_id': 'pk1f1', 'scope': {'name': 'hoh-m4-prepare-pk1f1.scope', 'cgroup': '/pk1f1.scope',
                                                'dev': 1, 'ino': 2, 'invocation_id': 'ours'},
                  'wrapper': {'pid': os.getpid(), 'start': 'not-this-start'} if wrapper is None else wrapper}
        if leader is not None:
            record['leader'] = leader
        (out / 'wrapper.json').write_text(json.dumps(record))
        if rows is not None:
            (out / 'descendants.jsonl').write_text(''.join(line + '\n' for line in rows))
        return out

    def test_pk1_r106_r150_one_invalid_row_refuses_the_whole_reap(self):
        (child, start), = _children(self, 1)
        live = json.dumps({'pid': child.pid, 'start': start, 'role': 'descendant'})
        gone = {'pid': os.getpid(), 'start': 'not-this-start'}
        cells = {  # cell: (wrapper, leader, descendants lines, the file, the row and the field the refusal names)
            'R-150 leader a list': (None, [1], [live], 'wrapper.json', 'field leader', 'not an object'),
            'R-150 descendant a list': (None, None, [live, '[]'], 'descendants.jsonl', 'row 2', 'not an object'),
            'R-150 descendant null': (None, None, [live, 'null'], 'descendants.jsonl', 'row 2', 'not an object'),
            'R-150 descendant a string': (None, None, ['"bad"', live], 'descendants.jsonl', 'row 1', 'not an object'),
            'R-106 descendant without a pid': (None, None, [live, json.dumps({'start': '41'})], 'descendants.jsonl',
                                               'row 2', 'field pid'),
            'R-106 wrapper start null': (dict(gone, start=None), None, [live], 'wrapper.json', 'field wrapper',
                                         'field start'),
            'R-106 leader start null': (None, {'pid': child.pid, 'start': None}, [live], 'wrapper.json',
                                        'field leader', 'field start'),
            'R-106 descendant pid overflow': (None, None, [live, json.dumps({'pid': 2 ** 64, 'start': '41'})],
                                              'descendants.jsonl', 'row 2', 'field pid'),
            'R-106 descendant pid true': (None, None, [live, json.dumps({'pid': True, 'start': '41'})],
                                          'descendants.jsonl', 'row 2', 'field pid'),
            'R-106 descendant start empty': (None, None, [live, json.dumps({'pid': child.pid, 'start': ''})],
                                             'descendants.jsonl', 'row 2', 'field start'),
            'R-106 descendant role not text': (None, None, [json.dumps({'pid': child.pid, 'start': start, 'role': 5})],
                                               'descendants.jsonl', 'row 1', 'field role'),
        }
        for cell, (wrapper, leader, rows, named, row, field) in cells.items():
            with self.subTest(cell=cell):
                out = self.scenario(cell, wrapper, leader, rows)
                rc, body, said, passes, signals, leaked = self.reap(out)
                self.assertEqual(rc, 1, (rc, body))
                self.assertIsNotNone(body, 'no reap.json')
                self.assertEqual((body['ok'], body['recorded_gone']), (False, False), body)
                self.assertEqual(len(body['problems']), 1, body['problems'])
                for part in (str(out / named), row, field, 'not checked'):
                    self.assertIn(part, body['problems'][0])
                self.assertTrue(said and said[0].startswith('FAIL') and named in said[0], said)
                self.assertEqual((passes, signals, leaked), ([], [], set()))
        self.assertIsNone(child.poll(), 'a recorded process was signalled')

    def test_pk1_r107_descendants_presence_is_decided_by_its_read(self):
        (child, start), = _children(self, 1)
        live = json.dumps({'pid': child.pid, 'start': start, 'role': 'descendant'})
        real_stat, real_read = os.stat, Path.read_text
        for cell, code in (('EACCES', errno.EACCES), ('EIO', errno.EIO)):
            with self.subTest(cell=cell):
                out = self.scenario(cell, rows=[live])
                target, fired = out / 'descendants.jsonl', []

                def stat(path, *args, target=target, code=code, fired=fired, **kw):
                    if os.fspath(path) == str(target):
                        fired.append('stat')
                        raise _denied(code, path)
                    return real_stat(path, *args, **kw)

                def read_text(path, *args, target=target, code=code, fired=fired, **kw):
                    if Path(path) == target:
                        fired.append('read')
                        raise _denied(code, path)
                    return real_read(path, *args, **kw)
                rc, body, said, passes, signals, leaked = self.reap(
                    out, ((os, 'stat', stat), (Path, 'read_text', read_text)))
                self.assertTrue(fired, 'the fault never fired')
                self.assertEqual(rc, 1, (rc, body))
                self.assertEqual((body['ok'], body['recorded_gone']), (False, False), body)
                self.assertIn(str(target), body['problems'][0])
                self.assertIn(os.strerror(code), body['problems'][0])
                self.assertEqual((passes, signals, leaked), ([], [], set()))
        with self.subTest(cell='absent: FileNotFoundError'):
            out = self.scenario('absent')
            rc, body, said, passes, signals, leaked = self.reap(out)
            self.assertEqual((rc, body['ok'], body['recorded_gone']), (0, True, True), body)
            self.assertEqual((len(passes), signals, leaked), (1, [], set()))
        self.assertIsNone(child.poll())

    def test_pk1_f1_m5_the_wrappers_manifest_presence_is_decided_by_its_stat(self):
        root = low24._root(self) / 'root'
        root.mkdir()
        (root / 'manifest.json').write_text('{}')
        real_stat, fired = os.stat, []

        def stat(path, *args, **kw):
            if os.fspath(path) == str(root / 'manifest.json'):
                fired.append(path)
                raise _denied(errno.EACCES, path)
            return real_stat(path, *args, **kw)
        run = _WrapRun(self, root=root)
        result, rec = run.run((os, 'stat', stat))
        self.assertTrue(fired, 'the fault never fired')
        self.assertEqual(result, 1, result)
        self.assertEqual((rec['exit'], rec['result'], rec['reason']), (1, 'FAIL', 'NO_MANIFEST'), rec)
        self.assertIn('errno=EACCES', rec.get('detail', ''), rec)
        self.assertTrue(any('manifest.json' in line and 'errno=EACCES' in line for line in run.said), run.said)



class _Sweep(low24._CleanupSweep):
    """low24's synthetic cgroups, /proc and pidfds (no kernel signal, no manager command), every row in the release
    group, for the guardian's teardown: os.dup of a pidfd is instrumented (`pidfd dup`), a stop ends the processes of
    its cgroup (as a kill write does), and `faults` maps (step, subject) to the errno of each visit to fail in turn
    (None lets that visit through). Every injection that fired is in `fired`, in order."""

    def __init__(self, root, entry, faults=None):
        super().__init__(root, entry, fault=None)
        self.plan = {key: list(codes) for key, codes in (faults or {}).items()}
        self.fired, self.on_fire = [], {}
        for rows in (self.manifest.units, self.manifest.scopes, self.manifest.processes):
            for row in rows:
                row['group'] = 'release'

    def hit(self, op, step, subject):
        codes = self.plan.get((step, subject))
        if not codes:
            return
        code = codes.pop(0)
        if code is None:
            return
        self.fired.append((step, subject, errno.errorcode[code]))
        self.on_fire.get((step, subject), lambda: None)()
        raise OSError(code, os.strerror(code), str(subject))

    def manager(self, argv, **kw):
        result = super().manager(argv, **kw)
        if argv[2] == 'stop':
            self.killed.append(argv[3])
        return result

    def instrument(self, stack):
        super().instrument(stack)
        real = os.dup

        def dup(fd):
            if fd not in self.fds:
                return real(fd)
            self.hit('os.dup', 'pidfd dup', self.fds[fd])
            return self.pidfd(self.fds[fd])
        stack.enter_context(mock.patch.object(os, 'dup', dup))

    def attempts(self):
        """The scopes as attempt cgroups (product_cancel's objects), as Codex's PK1 probes set them."""
        m = self.manifest
        m.cgroups = [dict(role='attempt', group='release', path=s['cgroup'], dev=s['dev'], ino=s['ino'])
                     for s in m.scopes]
        m.scopes = []


def _guardian(test, root, manifest):
    """A Guardian after its hello, holding `manifest`: no socket, no lock, no runner."""
    import guardian
    state = root / 'guardian-state'
    state.mkdir(parents=True)
    g = guardian.Guardian(state, root / 'guardian.sock')
    began = time.monotonic()
    g.hello = {'exec_id': 'pk1f1', 'deadlines': {'work_mono': began + 600, 'segment_deadline_mono': began + 60}}
    g.manifest = manifest
    return g


def _teardown(g, stack=None):
    """Guardian.handle({'op': 'teardown'}) and the teardown it drives, to its end: (reply, teardown proof, the
    guardian.jsonl events)."""
    import guardian
    with mock.patch.object(guardian, 'identity', lambda pid: {'pid': pid, 'start': 'pk1f1'}):
        reply = g.handle({'op': 'teardown', 'group': 'release'}, [])
        if g.teardown_thread is not None:
            g.teardown_thread.join(120)
    events = [json.loads(line) for line in g.events.read_text().splitlines()] if g.events.exists() else []
    return reply, g.teardown_proof, events


def _before(test, text, first, later):
    """`first` and `later` are both in `text`, `first` before `later` (E4: the first error first)."""
    test.assertIn(first, text)
    test.assertIn(later, text)
    test.assertLess(text.index(first), text.index(later), text)


class Pk1F1OneRecord(unittest.TestCase):
    """DC-PK1-LIFE M3 (PK1-R-103, PK1-R-104, PK1-R-105, PK1-R-113, PK1-R-152, PK1-N1): one recording primitive. The
    first error is kept first and every later one appended; a close, release or unlock that fails in a finally, an
    except or a refusal goes through the same primitive; the holder is cleared before its close; a partial acquisition
    releases what it acquired. Each cell is driven through Guardian.handle (hello, register, teardown and the teardown
    it drives) or reap_pass; its expectations come from the faults it injects."""

    def setUp(self):
        self.root = low24._root(self)

    # -- PK1-R-104 ---------------------------------------------------------------------------------------------------
    def test_pk1_r104_a_refused_registration_names_its_read_before_the_release_that_failed(self):
        """PK1-R-104: Manifest.register (through Guardian.handle) of a process, and of a group unit's MainPID: the
        stat after the pidfd open fails EIO and the release of that pidfd fails EINTR. The reply names the stat first,
        then the release; nothing is registered and the pidfd is released."""
        for kind in ('process', 'unit MainPID'):
            with self.subTest(kind=kind):
                root = self.root / kind.replace(' ', '-')
                root.mkdir()
                case = _Sweep(root, 'reap_pass')
                pid = case.pids[0]
                case.states[case.host]['MainPID'] = str(pid)
                case.groups[pid] = case.host
                opened = []

                def hit(op, step, subject, case=case, pid=pid, opened=opened):
                    if (step, subject) == ('pidfd open', pid):
                        opened.append(pid)
                    elif (step, subject) == ('process stat', pid) and opened and 'stat' not in case.fired:
                        case.fired.append('stat')
                        raise OSError(errno.EIO, os.strerror(errno.EIO), str(subject))
                    elif (step, subject) == ('pidfd close', pid) and 'close' not in case.fired:
                        case.fired.append('close')
                        raise InterruptedError(errno.EINTR, os.strerror(errno.EINTR))
                case.hit = hit
                g = _guardian(self, root, lifecycle.Manifest({}))
                item = ({'kind': 'process', 'pid': pid, 'start': '41', 'group': 'release'} if kind == 'process' else
                        {'kind': 'unit', 'name': case.host, 'runtime_dir': 'private', 'group': 'release',
                         'role': 'host'})
                with contextlib.ExitStack() as stack:
                    case.instrument(stack)
                    stack.enter_context(mock.patch.object(g, 'persist_soon', lambda: True))
                    try:
                        reply = g.handle({'op': 'register', 'item': item}, [])
                    except Exception as exc:  # noqa: BLE001 -- the cell reports what left the entry point
                        reply = {'raised': repr(exc)}
                self.assertEqual(case.fired, ['stat', 'close'], 'an injection never fired')
                self.assertIs(reply.get('ok'), False, reply)
                _before(self, reply['error'], 'step=process stat; errno=EIO', 'step=pidfd close; errno=EINTR')
                self.assertEqual([len(rows) for rows in (g.manifest.units, g.manifest.processes)], [0, 0])
                self.assertFalse(case.fds, 'pidfd leaked')

    # -- PK1-R-103 ---------------------------------------------------------------------------------------------------
    def hello(self, read_fault=None, close_fault=None, fstat_fault=False, start_fault=False):
        """Guardian.handle(hello) with the runner pidfd 91 and the lock descriptors 92 (slot) and 93 (measure):
        `read_fault` the pid whose /proc cgroup read fails EIO, `close_fault` the descriptor whose close fails EINTR,
        `fstat_fault` the slot descriptor's fstat failing EIO, `start_fault` the runner's stat failing EIO after its
        pidfd opened. Returns (reply, the descriptors closed in order, the guardian)."""
        import guardian
        runner = 5000001
        g = guardian.Guardian(self.root, self.root / 'sock')
        msg = {'op': 'hello', 'exec_id': 'pk1f1', 'runner': {'pid': runner, 'start': '41'}, 'real_env': {},
               'deadlines': {}, 'locks': {name: {'path': name, 'dev': 1, 'ino': fd}
                                          for name, fd in (('slot', 92), ('measure', 93))}}
        closed = []

        def close(fd):
            self.assertIn(fd, (91, 92, 93))
            closed.append(fd)
            if fd == close_fault:
                raise InterruptedError(errno.EINTR, os.strerror(errno.EINTR))

        def fstat(fd):
            if fstat_fault and fd == 92:
                raise OSError(errno.EIO, os.strerror(errno.EIO))
            return mock.Mock(st_dev=1, st_ino=fd)

        def read(path, *args, **kw):
            if str(path) == f'/proc/{read_fault}/cgroup':
                raise OSError(errno.EIO, os.strerror(errno.EIO), str(path))
            return '0::/pk1f1-safe\n'

        def start(pid):
            if start_fault and pid == runner:
                raise OSError(errno.EIO, os.strerror(errno.EIO))
            return '41'
        with mock.patch.object(os, 'fstat', fstat), mock.patch.object(guardian, 'holds_lock', return_value=True), \
                mock.patch.object(os, 'pidfd_open', return_value=91), mock.patch.object(lifecycle, 'start_time', start), \
                mock.patch.object(Path, 'read_text', read), mock.patch.object(os, 'close', close):
            try:
                reply = g.handle(msg, [92, 93])
            except Exception as exc:  # noqa: BLE001 -- the cell reports what left the entry point
                reply = {'raised': repr(exc)}
        return reply, closed, g

    def test_pk1_r103_a_refused_hello_releases_every_descriptor_and_names_each_fault(self):
        """PK1-R-103: the hello reads the runner's and the guardian's cgroups after it holds the runner pidfd; a read
        that fails EIO refuses it. Every descriptor is then released once (the runner pidfd, then both locks), the
        holders are cleared, and a release that fails EINTR is named after the read's fault. A lock fstat that fails
        and a runner stat that fails (its pidfd release failing too) refuse the hello the same way."""
        runner = 5000001
        cells = {'runner read': runner, 'guardian read': os.getpid()}
        for cell, victim in cells.items():
            for broken in (None, 91, 92, 93):
                with self.subTest(cell=cell, close_fault=broken):
                    reply, closed, g = self.hello(read_fault=victim, close_fault=broken)
                    self.assertIs(reply.get('ok'), False, reply)
                    self.assertEqual(closed, [91, 92, 93])
                    self.assertEqual((g.runner_fd, g.hello, g.lock_fds), (None, None, []))
                    first = 'step=process cgroup; errno=EIO'
                    if broken is None:
                        self.assertIn(first, reply['error'])
                        self.assertNotIn('EINTR', reply['error'])
                    else:
                        _before(self, reply['error'], first,
                                f'step={"pidfd" if broken == 91 else "lock"} close; errno=EINTR')
        with self.subTest(cell='lock fstat'):
            reply, closed, g = self.hello(fstat_fault=True, close_fault=93)
            self.assertIs(reply.get('ok'), False, reply)
            self.assertEqual(closed, [92, 93])
            _before(self, reply['error'], 'errno=EIO', 'step=lock close; errno=EINTR')
        with self.subTest(cell='runner stat'):
            reply, closed, g = self.hello(start_fault=True, close_fault=91)
            self.assertIs(reply.get('ok'), False, reply)
            self.assertEqual(closed, [91, 92, 93])
            self.assertEqual((g.runner_fd, g.hello), (None, None))
            _before(self, reply['error'], 'step=process stat; errno=EIO', 'step=pidfd close; errno=EINTR')

    # -- PK1-R-105 ---------------------------------------------------------------------------------------------------
    def test_pk1_r105_the_teardown_keeps_a_read_fault_before_its_close_and_a_failed_kill(self):
        """PK1-R-105: the teardown Guardian.handle drives (group_teardown). An attempt cgroup's cgroup.events read
        fails EIO and that file's close EINTR: both named, the read first. A kill write that fails EIO while the
        cgroup drains by itself: the kill is named and the proof is not ok. The other attempt cgroup gets its kill."""
        cells = {
            'read then close': {('cgroup.events read', 'first'): [errno.EIO],
                                ('cgroup.events close', 'first'): [errno.EINTR]},
            'kill drained': {('kill write', 'first'): [errno.EIO]},
        }
        for cell, plan in cells.items():
            with self.subTest(cell=cell):
                root = self.root / cell.replace(' ', '-')
                root.mkdir()
                case = _Sweep(root, 'reap_pass')
                first, second = case.scopes
                case.plan = {(step, first): list(codes) for (step, _), codes in plan.items()}
                if cell == 'kill drained':
                    case.on_fire[('kill write', first)] = \
                        lambda: (root / first / 'cgroup.events').write_text('populated 0\n')
                case.attempts()
                g = _guardian(self, root, case.manifest)
                with contextlib.ExitStack() as stack:
                    case.instrument(stack)
                    reply, proof, _events = _teardown(g)
                self.assertTrue(reply.get('ok'), reply)
                self.assertEqual(len(case.fired), sum(len(codes) for codes in plan.values()), case.fired)
                self.assertIs(proof['ok'], False, proof)
                why = '\n'.join(proof['problems'])
                if cell == 'read then close':
                    _before(self, why, 'step=cgroup.events read; errno=EIO', 'step=cgroup.events close; errno=EINTR')
                else:
                    self.assertIn('step=kill write; errno=EIO', why)
                self.assertIn(second, case.killed)

    def test_pk1_r105_a_root_identity_fault_is_named_before_its_close(self):
        """PK1-R-105: the teardown's root removal. The first root's fstat fails EIO and its close EINTR: both named,
        the fstat first; the proof is not ok; the second root is still removed."""
        parent = (self.root / 'roots').resolve()
        parent.mkdir()
        m = lifecycle.Manifest({})
        roots = []
        for name in ('m4-release-pk1f1-1', 'm4-release-pk1f1-2'):
            path = parent / name
            (path / 'sub').mkdir(parents=True)
            st = path.stat()
            m.roots.append({'path': str(path), 'dev': st.st_dev, 'ino': st.st_ino, 'group': 'release'})
            roots.append(path)
        first = low24._identity(roots[0].stat())
        real_fstat, real_close, fired = os.fstat, os.close, []

        def fstat(fd):
            st = real_fstat(fd)
            if low24._identity(st) == first and 'fstat' not in fired:
                fired.append('fstat')
                raise OSError(errno.EIO, os.strerror(errno.EIO))
            return st

        def close(fd):
            try:
                st = real_fstat(fd)
            except OSError:
                st = None
            real_close(fd)
            if st is not None and low24._identity(st) == first and fired == ['fstat']:
                fired.append('close')
                raise InterruptedError(errno.EINTR, os.strerror(errno.EINTR))
        g = _guardian(self, self.root / 'guardian', m)
        with mock.patch.object(lifecycle.disk, 'DISK_PARENT', parent), mock.patch.object(os, 'fstat', fstat), \
                mock.patch.object(os, 'close', close):
            reply, proof, _events = _teardown(g)
        self.assertTrue(reply.get('ok'), reply)
        self.assertEqual(fired, ['fstat', 'close'])
        self.assertIs(proof['ok'], False, proof)
        _before(self, '\n'.join(proof['problems']), 'errno=EIO', 'errno=EINTR')
        self.assertFalse(roots[1].exists())

    # -- PK1-R-113 ---------------------------------------------------------------------------------------------------
    def test_pk1_r113_a_snapshot_that_fails_its_dup_releases_what_it_made_and_is_refused(self):
        """PK1-R-113: the teardown's group snapshot duplicates each pidfd; the second dup fails EMFILE. The teardown
        is refused by name (`pidfd dup`, EMFILE), the first duplicate is released, the manifest keeps its own pidfds,
        and no teardown starts."""
        case = _Sweep(self.root, 'cleanup')
        second = case.pids[1]
        case.plan = {('pidfd dup', second): [errno.EMFILE]}
        held = dict(case.fds)
        g = _guardian(self, self.root, case.manifest)
        self.addCleanup(lambda: [case.fds.pop(r['fd'], None) for r in case.manifest.processes])
        with contextlib.ExitStack() as stack:
            case.instrument(stack)
            try:
                reply, proof, _events = _teardown(g)
            except Exception as exc:  # noqa: BLE001 -- the cell reports what left the entry point
                reply, proof = {'raised': repr(exc)}, None
        self.assertEqual(case.fired, [('pidfd dup', second, 'EMFILE')])
        self.assertIs(reply.get('ok'), False, reply)
        self.assertIn('step=pidfd dup; errno=EMFILE', reply['error'])
        self.assertEqual(case.fds, held, 'a duplicate leaked or an original was released')
        self.assertEqual([r['fd'] for r in case.manifest.processes], list(held))
        self.assertIsNone(g.teardown_ack)
        self.assertIsNone(proof)

    # -- PK1-R-152 ---------------------------------------------------------------------------------------------------
    def test_pk1_r152_a_release_that_fails_after_the_proof_is_logged_pidfd_not_released(self):
        """PK1-R-152 (DC-PK1-LIFE Q1): the teardown is proven; the guardian then forgets the group and the release of
        one registered pidfd fails EINTR. The proof stands, the group is forgotten, and guardian.jsonl has a
        pidfd_not_released line naming that close."""
        case = _Sweep(self.root, 'cleanup')
        victim = case.pids[0]
        case.plan = {('pidfd close', victim): [None, errno.EINTR]}  # the snapshot's duplicate first, then the original
        g = _guardian(self, self.root, case.manifest)
        with contextlib.ExitStack() as stack:
            case.instrument(stack)
            reply, proof, events = _teardown(g)
        self.assertTrue(reply.get('ok'), reply)
        self.assertEqual(case.fired, [('pidfd close', victim, 'EINTR')])
        self.assertIs(proof['ok'], True, proof)
        self.assertEqual(case.manifest.processes, [])
        lines = [e for e in events if e['event'] == 'pidfd_not_released']
        self.assertEqual(len(lines), 1, events)
        self.assertIn('step=pidfd close; errno=EINTR', lines[0]['error'])
        self.assertFalse(case.fds, 'pidfd leaked')

    # -- PK1-N1 ------------------------------------------------------------------------------------------------------
    def test_pk1_n1_a_walk_close_that_fails_is_named_after_the_read_it_interrupted(self):
        """PK1-N1: reap_pass signals the tracked cgroup through its subtree walk; a cgroup.procs read inside the walk
        fails EIO and the walk's own close (its generator) fails EINTR. Both are named, the read first; the pass is
        not ok."""
        case = _Sweep(self.root, 'reap_pass')
        planned = case.hit

        def hit(op, step, subject):  # the read inside the walk (os.read beneath its descriptor), not the scan's
            if op == 'os.read':
                planned(op, step, subject)
        case.hit = hit
        case.plan = {('cgroup.procs read', case.first): [errno.EIO]}
        real, closes = os.fwalk, []

        def fwalk(*args, **kw):
            inner = real(*args, **kw)
            try:
                yield from inner
            finally:
                inner.close()
                if not closes:
                    closes.append('walk close')
                    raise InterruptedError(errno.EINTR, os.strerror(errno.EINTR))
        with mock.patch.object(os, 'fwalk', fwalk):
            proof = case.run()
        self.assertEqual(case.fired, [('cgroup.procs read', case.first, 'EIO')])
        self.assertEqual(closes, ['walk close'])
        self.assertIs(proof['ok'], False, proof)
        _before(self, '\n'.join(proof['problems']), 'step=cgroup.procs read; errno=EIO', 'errno=EINTR')



class Pk1F1ManagerAnswers(unittest.TestCase):
    """DC-PK1-LIFE M2 (PK1-R-101, PK1-R-111, PK1-R-112, PK1-N2): every manager answer is checked (exit status,
    timeout) before its properties are used; a stop is proven by the manager, never by an empty cgroup alone; the
    readback re-checks the recorded identity in every manager state; a cleanup row says what the manager answered.
    Driven through Guardian.handle (register, teardown), Manifest.cleanup and Wrap.run."""

    def setUp(self):
        self.root = low24._root(self)

    def test_pk1_r112_a_registration_checks_the_manager_answer_before_its_properties(self):
        """PK1-R-112: Guardian.handle(register) of a group unit whose show times out, or exits 1 while it prints the
        unit's properties. Both are refused naming the manager's show and the reason; nothing is registered."""
        for cell in ('timeout', 'exit 1'):
            with self.subTest(cell=cell):
                root = self.root / cell.replace(' ', '-')
                root.mkdir()
                case = _Sweep(root, 'reap_pass')
                shows = []

                def manager(argv, cell=cell, case=case, shows=shows, **kw):
                    if argv[2] != 'show':
                        return _Sweep.manager(case, argv, **kw)
                    shows.append(argv[3])
                    if cell == 'timeout':
                        raise subprocess.TimeoutExpired(argv, 1)
                    state = case.states[argv[3]]
                    stdout = ''.join(f'{key}={value}\n' for key, value in state.items() if key != 'exit')
                    return subprocess.CompletedProcess(argv, 1, stdout, 'Failed to get properties: injected')
                case.manager = manager
                g = _guardian(self, root, lifecycle.Manifest({}))
                item = {'kind': 'unit', 'name': case.host, 'runtime_dir': 'private', 'group': 'release', 'role': 'host'}
                with contextlib.ExitStack() as stack:
                    case.instrument(stack)
                    stack.enter_context(mock.patch.object(g, 'persist_soon', lambda: True))
                    reply = g.handle({'op': 'register', 'item': item}, [])
                self.assertEqual(shows, [case.host])
                self.assertIs(reply.get('ok'), False, reply)
                self.assertIn('manager show', reply['error'])
                self.assertIn('timeout' if cell == 'timeout' else 'exit 1', reply['error'])
                self.assertEqual([len(g.manifest.units), len(g.manifest.processes)], [0, 0])
                self.assertFalse(case.fds, 'pidfd leaked')

    def test_pk1_r101_a_stop_is_proven_by_the_manager_never_by_an_empty_cgroup(self):
        """PK1-R-101: the teardown Guardian.handle drives stops the host unit, shown with its recorded InvocationID,
        activating (auto-restart). The stop times out, or exits 0 while the manager keeps that invocation pending a
        restart; either way its cgroup is empty after it. The proof is not ok, naming the timeout or the pending
        restart, and the unit stays in the manifest."""
        for cell in ('stop timeout', 'restart pending'):
            with self.subTest(cell=cell):
                root = self.root / cell.replace(' ', '-')
                root.mkdir()
                case = _Sweep(root, 'reap_pass')
                case.states[case.host].update(ActiveState='activating', SubState='auto-restart', MainPID='0')
                stopped = []

                def manager(argv, cell=cell, case=case, root=root, stopped=stopped, **kw):
                    if argv[2] != 'stop' or argv[3] != case.host:
                        return _Sweep.manager(case, argv, **kw)
                    stopped.append(argv[3])
                    (root / case.host / 'cgroup.events').write_text('populated 0\n')
                    if cell == 'stop timeout':
                        raise subprocess.TimeoutExpired(argv, 1)
                    return subprocess.CompletedProcess(argv, 0, '', '')
                case.manager = manager
                g = _guardian(self, root, case.manifest)
                with contextlib.ExitStack() as stack:
                    case.instrument(stack)
                    reply, proof, _events = _teardown(g)
                self.assertTrue(reply.get('ok'), reply)
                self.assertEqual(stopped, [case.host])
                self.assertIs(proof['ok'], False, proof)
                why = '\n'.join(proof['problems'])
                self.assertIn(case.host, why)
                self.assertIn('timeout' if cell == 'stop timeout' else 'auto-restart', why)
                self.assertEqual([u['name'] for u in case.manifest.units], [case.host])

    def test_pk1_r111_a_service_readback_rechecks_its_recorded_identity(self):
        """PK1-R-111: Manifest.cleanup of a service recorded with neither an InvocationID nor a mark. Its stop-stage
        show finds nothing loaded; the readback then shows a loaded unit at its name, active, inactive or failed. The
        readback never says stopped: it says not proven ours, nothing is stopped by name, and the proof is not ok."""
        name = 'pk1f1-r111.service'
        gone = {'exit': 0, 'LoadState': 'not-found', 'ActiveState': 'inactive', 'SubState': 'dead', 'InvocationID': '',
                'Environment': ''}
        for active, sub in (('active', 'running'), ('inactive', 'dead'), ('failed', 'failed')):
            with self.subTest(readback=active):
                root = self.root / active
                directory = root / name
                directory.mkdir(parents=True)
                for file, text in (('cgroup.events', 'populated 0\n'), ('cgroup.procs', ''), ('cgroup.kill', '')):
                    (directory / file).write_text(text)
                dev, ino = low24._identity(directory.stat())
                m = lifecycle.Manifest({})
                m.scopes.append({'name': name, 'role': 'descendant', 'cgroup': '/' + name, 'dev': dev, 'ino': ino})
                loaded = {'exit': 0, 'LoadState': 'loaded', 'ActiveState': active, 'SubState': sub,
                          'InvocationID': 'theirs', 'Environment': ''}
                answers, stops = [dict(gone)], []
                with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                        mock.patch.object(lifecycle, 'KILL_GRACE', 0), \
                        mock.patch.object(m, 'scope_state', lambda *a, **kw: answers.pop(0) if answers else dict(loaded)), \
                        mock.patch.object(m, 'systemctl', lambda args, rt: stops.append(args) or {'exit': 0}):
                    proof = m.cleanup(time.monotonic() + 5)
                self.assertEqual(answers, [], 'the stop stage never asked the manager')
                self.assertEqual(stops, [])
                manager = proof['steps']['scopes'][0]['manager']
                self.assertEqual(manager['readback']['LoadState'], 'loaded', manager)
                self.assertEqual(manager['readback_result'], 'not proven ours', manager)
                self.assertIs(proof['ok'], False, proof)

    def test_pk1_n2_a_cleanup_unit_row_says_what_the_manager_answered(self):
        """PK1-N2: Manifest.cleanup stops a unit of the measurement's private manager by name. Its row's result is the
        manager's answer: stopped for exit 0, stop_failed for exit 1; never the sentinel of a step that did not
        complete."""
        for code, result in ((0, 'stopped'), (1, 'stop_failed')):
            with self.subTest(exit=code):
                m = lifecycle.Manifest({})
                m.units.append({'name': 'pk1f1-n2.service', 'runtime_dir': '/run/user/test', 'role': 'host'})
                with mock.patch.object(m, 'systemctl', lambda args, rt, code=code: {'argv': args, 'exit': code,
                                                                                    'stderr': ''}):
                    proof = m.cleanup(time.monotonic() + 5)
                row, = proof['steps']['units']
                self.assertEqual((row['exit'], row['result']), (code, result), row)

    def test_pk1_f1_m2_the_wrapper_never_uses_a_show_that_exited_non_zero(self):
        """DC-PK1-LIFE M2 at Wrap.run: the scope's show exits 1 while it prints the right unit, cgroup and
        InvocationID: the command is never released (the gate is aborted) and the wrapper fails. A forwarded signal
        whose own show exits 1 is not forwarded."""
        with self.subTest(cell='scope identity'):
            run = _WrapRun(self, command_rc=0)
            shown = {'exit': 1, 'Id': run.unit, 'LoadState': 'loaded', 'ControlGroup': '/' + run.unit,
                     'InvocationID': 'ours', 'error': 'injected'}
            result, rec = run.run((prepare_wrap, 'show', lambda unit, env: dict(shown)))
            self.assertEqual(run.actions, ['abort'])
            self.assertEqual(result, 1)
            self.assertEqual(rec['result'], 'FAIL', rec)
        with self.subTest(cell='forward'):
            run = _WrapRun(self, command_rc=0)
            answers = [0, 1]
            kills = []

            def show(unit, env):
                code = answers.pop(0) if answers else 1
                return {'exit': code, 'Id': run.unit, 'LoadState': 'loaded', 'ControlGroup': '/' + run.unit,
                        'InvocationID': 'ours', **({'error': 'injected'} if code else {})}
            run.w.pending = [(signal.SIGTERM, time.monotonic())]
            result, rec = run.run((prepare_wrap, 'show', show),
                                  (prepare_wrap, 'systemctl', lambda args, env: kills.append(args) or {'exit': 0}))
            self.assertEqual(answers, [])
            self.assertEqual(kills, [])
            self.assertEqual([row['forwarded'] for row in rec['signals']], [False], rec['signals'])



class Pk1F1Identity(unittest.TestCase):
    """DC-PK1-LIFE M1 (PK1-R-100): identity before ownership. A group unit's MainPID enters the manifest only after
    its pidfd is held and, read after the open, its start time, its /proc cgroup (the unit's ControlGroup or beneath)
    and the manager asked again (the same MainPID and InvocationID) agree. Driven through Guardian.handle(register)
    and the teardown Guardian.handle drives after it: a pid the unit no longer owns is never registered, never
    signalled."""

    def setUp(self):
        self.root = low24._root(self)

    def test_pk1_r100_a_main_pid_not_verified_after_its_pidfd_is_never_registered_nor_signalled(self):
        cells = {  # cell: (what changes after the manager's first answer, what the refusal names)
            'pid reused outside the unit': ('reused', 'cgroup'),
            'manager names another MainPID': ('restarted', 'MainPID'),
            'cgroup read fails': ('unreadable', 'step=process cgroup; errno=EIO'),
        }
        for cell, (change, named) in cells.items():
            with self.subTest(cell=cell):
                root = self.root / cell.replace(' ', '-')
                root.mkdir()
                case = _Sweep(root, 'reap_pass')
                pid = case.outside
                case.groups[pid] = case.host
                case.states[case.host]['MainPID'] = str(pid)
                shows = []

                def manager(argv, case=case, change=change, pid=pid, root=root, shows=shows, **kw):
                    result = _Sweep.manager(case, argv, **kw)
                    if argv[2] == 'show' and argv[3] == case.host and not shows:
                        shows.append(argv[3])
                        if change == 'reused':  # the main process exits, the unit with it; its pid is reused
                            case.states[case.host] = dict(case.gone)
                            (root / case.host / 'cgroup.events').write_text('populated 0\n')
                            case.groups[pid] = 'elsewhere'
                        elif change == 'restarted':
                            case.states[case.host]['MainPID'] = str(case.pids[1])
                        else:
                            case.plan = {('process cgroup', pid): [errno.EIO]}
                    return result
                case.manager = manager
                g = _guardian(self, root, lifecycle.Manifest({}))
                item = {'kind': 'unit', 'name': case.host, 'runtime_dir': 'private', 'group': 'release', 'role': 'host'}
                with contextlib.ExitStack() as stack:
                    case.instrument(stack)
                    stack.enter_context(mock.patch.object(g, 'persist_soon', lambda: True))
                    reply = g.handle({'op': 'register', 'item': item}, [])
                    _teardown(g)
                self.assertEqual([p for p, _sig in case.sent], [], 'a process whose identity was not verified got a '
                                                                   'signal')
                self.assertIs(reply.get('ok'), False, reply)
                self.assertIn(named, reply['error'])
                self.assertIn(str(pid), reply['error'])
                self.assertEqual(g.manifest.processes, [])
                self.assertFalse(case.fds, 'pidfd leaked')
                if change == 'unreadable':
                    self.assertEqual(case.fired, [('process cgroup', pid, 'EIO')])



class Pk1F1Stages(unittest.TestCase):
    """DC-PK1-LIFE M4 (PK1-R-102): independent stages stay independent. The teardown Guardian.handle drives reads the
    host unit's cgroup.events and fails EIO; the registered slice (a late unit) is still stopped by name and gets its
    step, and the proof is not ok, naming the host's read."""

    slice = 'hoh-pk1f1.slice'

    def setUp(self):
        self.root = low24._root(self)

    # The teardown's stages as the fakes see them: the acknowledgement; the fault (the host's cgroup.events read EIO);
    # every later stage: the host's settled answer, its blocking stop and readback (Amendment 1: a service is proven
    # by its settled answer before a blocking stop), each scope's readback, stop and answer after it (R-301), the
    # slice's answer, stop and readback (a unit like the host), and the teardown record last.
    R102_LOG = ['record teardown-ack.json',  # before the fault
                'readback /host.service failed EIO',  # the fault
                'show host.service', 'stop host.service', 'readback /host.service',
                'readback /hoh-m4-prepare-first.scope', 'stop hoh-m4-prepare-first.scope',
                'show hoh-m4-prepare-first.scope', 'readback /hoh-m4-prepare-first.scope',
                'readback /hoh-m4-prepare-second.scope', 'stop hoh-m4-prepare-second.scope',
                'show hoh-m4-prepare-second.scope', 'readback /hoh-m4-prepare-second.scope',
                'readback /hoh-pk1f1.slice', 'show hoh-pk1f1.slice', 'stop hoh-pk1f1.slice', 'readback /hoh-pk1f1.slice',
                'record teardown.json']

    def test_pk1_r102_a_fault_of_one_object_never_removes_a_later_objects_stop(self):
        """DC-PK1-LIFE P10 (PK1-R-450): a TABLE of one row (the host's cgroup.events read fails EIO); the stages the
        fakes saw, in order, compared by EQUALITY (R102_LOG): each manager call by verb and unit, each readback by its
        cgroup, each kill write by its scope, each signal and pidfd close by pid, the teardown records. The old
        assertions (the fault fired once, the slice stopped by name with its step, the proof not ok naming the
        host's EIO) are kept."""
        case = _Sweep(self.root, 'reap_pass')
        directory = self.root / self.slice
        directory.mkdir()
        for name, text in (('cgroup.events', 'populated 1\n'), ('cgroup.procs', ''), ('cgroup.kill', '')):
            (directory / name).write_text(text)
        for path in (directory, *directory.iterdir()):
            case.files[low24._identity(path.stat())] = (self.slice, 'directory' if path == directory else path.name)
        case.states[self.slice] = {'exit': 0, 'LoadState': 'loaded', 'ActiveState': 'active', 'SubState': 'running',
                                   'InvocationID': 'ours', 'ControlGroup': '/' + self.slice}
        dev, ino = low24._identity(directory.stat())
        case.manifest.units.append({'name': self.slice, 'runtime_dir': 'private', 'role': 'slice', 'group': 'release',
                                    'cgroup': '/' + self.slice, 'dev': dev, 'ino': ino, 'invocation_id': 'ours'})
        case.plan = {('cgroup.events read', case.host): [errno.EIO]}
        g = _guardian(self, self.root, case.manifest)
        log = []
        with contextlib.ExitStack() as stack:
            case.instrument(stack)
            for module, key, label in (
                    (lifecycle.owned, 'run', lambda argv, **kw: f'{argv[2]} {argv[3]}'),
                    (lifecycle, 'cgroup_state', lambda path, ident: f'readback {path}'),
                    (os, 'write', lambda fd, data: 'cgroup.kill '
                                                   + Path(os.readlink(f'/proc/self/fd/{fd}')).parent.name),
                    (signal, 'pidfd_send_signal', lambda fd, sig: f'signal {case.fds[fd]} {signal.Signals(sig).name}'),
                    (os, 'close', lambda fd: f'pidfd close {case.fds[fd]}' if fd in case.fds else None),
                    (os, 'replace', lambda src, dst, *a: f'record {Path(dst).name}' if Path(dst).name in (
                        'teardown.json', 'teardown-ack.json') else None)):
                stack.enter_context(mock.patch.object(module, key, _f4_logged(log, getattr(module, key), label)))
            reply, proof, _events = _teardown(g)
        self.assertEqual(log, self.R102_LOG, log)
        self.assertTrue(reply.get('ok'), reply)
        self.assertEqual(case.fired, [('cgroup.events read', case.host, 'EIO')])
        self.assertIn(self.slice, [name for name, _shown in case.stops])
        self.assertIn(self.slice, [row['name'] for row in proof['steps']['units']])
        self.assertIs(proof['ok'], False, proof)
        self.assertIn('errno=EIO', '\n'.join(line for line in proof['problems'] if case.host in line))



def _close_failing_for(pid, code=errno.EINTR, once=True):
    """os.close, failing with `code` (after the real close: Linux released it) for the pidfd of `pid`, once by default;
    `fired` lists each fault it raised."""
    real, fired = os.close, []

    def close(fd):
        owner = None
        with contextlib.suppress(OSError):
            lines = Path(f'/proc/self/fdinfo/{fd}').read_text().splitlines()
            owner = next((int(line.split()[1]) for line in lines if line.startswith('Pid:')), None)
        real(fd)
        if owner == pid and not (once and fired):
            fired.append(fd)
            raise OSError(code, os.strerror(code))
    return close, fired


class Pk1F1TerminalRecord(unittest.TestCase):
    """DC-PK1-LIFE M6 (PK1-R-108, PK1-R-109, PK1-R-110 = PK1-R-151; Q1): a terminal record on every exit. reap() as
    `--reap` calls it writes reap.json on every path, or says why it could not and returns 1; Wrap.run writes
    wrapper.json with its result whatever failed: the scope identity read, the lock's close after the proof, a tracked
    pidfd's release, the final write. Each asserts the exit code and the persisted record, never a helper."""

    def setUp(self):
        self.root = low24._root(self)

    def records(self):
        return Pk1F1Records('test_pk1_r106_r150_one_invalid_row_refuses_the_whole_reap')

    def scenario(self, cell, wrapper):
        helper = self.records()
        helper.root = self.root
        return helper, helper.scenario(cell, wrapper=wrapper)

    # -- PK1-R-108 ---------------------------------------------------------------------------------------------------
    def test_pk1_r108_r150_a_live_wrappers_release_that_fails_still_writes_reap_json(self):
        """PK1-R-108, PK1-R-150: the recorded wrapper still runs; the release of the pidfd that proved it fails EINTR.
        reap.json is written, naming the live wrapper and then the release; rc 1; no pass, no signal.

        DC-PK1-LIFE P10 (PK1-R-450): a TABLE of one row; the stages the fakes saw, in order, by EQUALITY: the fault
        (the wrapper's pidfd close EINTR) and every later stage (reap.json, nothing else: no pass); the old assertions
        are kept."""
        (child, start), = _children(self, 1)
        helper, out = self.scenario('live wrapper', {'pid': child.pid, 'start': start})
        close, fired = _close_failing_for(child.pid)
        log = []
        rc, body, said, passes, signals, leaked = helper.reap(out, (
            (os, 'close', _f4_close(log, close, {child.pid: 'wrapper'})),
            (os, 'replace', _f4_record(log, os.replace, 'reap.json'))))
        self.assertEqual(log, ['close pidfd wrapper failed EINTR', 'record reap.json'])
        self.assertEqual(len(fired), 1, 'the close fault never fired')
        self.assertEqual(rc, 1, rc)
        self.assertIsNotNone(body, 'no reap.json')
        self.assertIs(body['ok'], False)
        _before(self, '\n'.join(body['problems']), str(child.pid), 'errno=EINTR')
        self.assertEqual((passes, signals, leaked), ([], [], set()))
        self.assertIsNone(child.poll(), 'the live wrapper was signalled')

    def test_pk1_r108_a_wrapper_check_names_its_stat_before_the_release_that_failed(self):
        """PK1-R-108 (with M3): the wrapper's stat fails EIO after its pidfd opened, and that pidfd's release fails
        EINTR. reap.json names the stat first, then the release; rc 1."""
        (child, start), = _children(self, 1)
        helper, out = self.scenario('wrapper stat', {'pid': child.pid, 'start': start})
        close, fired = _close_failing_for(child.pid)
        real_start = lifecycle.start_time

        def stat(pid):
            if pid == child.pid:
                raise OSError(errno.EIO, os.strerror(errno.EIO))
            return real_start(pid)
        rc, body, said, passes, signals, leaked = helper.reap(out, ((os, 'close', close),
                                                                    (lifecycle, 'start_time', stat)))
        self.assertEqual(len(fired), 1, 'the close fault never fired')
        self.assertEqual(rc, 1, rc)
        self.assertIsNotNone(body, 'no reap.json')
        _before(self, '\n'.join(body['problems']), 'errno=EIO', 'errno=EINTR')
        self.assertEqual((passes, signals, leaked), ([], [], set()))

    def test_pk1_r108_a_final_record_that_cannot_be_written_is_said_and_rc_1(self):
        """PK1-R-108: the pass proves the scope, and the atomic replace of reap.json fails EIO. No traceback: the reap
        says reap.json was not written, naming the errno, and returns 1."""
        helper, out = self.scenario('final replace', None)
        real = os.replace

        def replace(src, dst, *args, **kw):
            if Path(dst).name == 'reap.json':
                raise OSError(errno.EIO, os.strerror(errno.EIO), str(dst))
            return real(src, dst, *args, **kw)
        rc, body, said, passes, signals, leaked = helper.reap(out, ((os, 'replace', replace),))
        self.assertEqual(rc, 1, rc)
        self.assertEqual(len(passes), 1)
        self.assertTrue(any('reap.json' in line and 'errno=EIO' in line for line in said), said)
        self.assertEqual(leaked, set())

    # -- PK1-R-109, PK1-R-110 = PK1-R-151 ----------------------------------------------------------------------------
    def test_pk1_r109_a_scope_identity_that_cannot_be_read_aborts_the_gate_and_records_the_failure(self):
        """PK1-R-109: the scope's cgroup identity read fails EIO. The command is never released (its gate is
        aborted), the wrapper waits for it, and wrapper.json records the failure; rc 1."""
        run = _WrapRun(self)

        def unreadable(path):
            raise OSError(errno.EIO, os.strerror(errno.EIO), path)
        result, rec = run.run((lifecycle, 'cgroup_id', unreadable))
        self.assertEqual(run.actions, ['abort'])
        self.assertEqual(result, 1, result)
        self.assertIsNotNone(rec, 'no wrapper.json')
        self.assertEqual((rec['result'], rec['exit']), ('FAIL', 1), rec)
        self.assertTrue(any('errno=EIO' in line for line in run.said), run.said)

    def test_pk1_r109_a_lock_close_that_fails_after_the_proof_still_releases_and_records(self):
        """PK1-R-109 (Q1): the measurement lock's close fails EIO after the proof. Every tracked pidfd is still
        released, wrapper.json records the preparation failed, rc 1.

        DC-PK1-LIFE P10 (PK1-R-450): a TABLE of one row; the stages the fakes saw, in order, by EQUALITY: before the
        fault wrapper.json as Wrap.run writes it (the out check, the scope, the command's end) and the pass; the fault
        (the lock's close EIO); every later stage (the leader's pidfd release, wrapper.json, last). The old
        assertions are kept."""
        run = _WrapRun(self)
        before = _pidfds()
        real, fired, log = os.close, [], []

        def close(fd):
            real(fd)
            if fd in run.locks and not fired:
                fired.append(fd)
                raise OSError(errno.EIO, os.strerror(errno.EIO))
        result, rec = run.run((os, 'close', _f4_close(log, close, {run.child.pid: 'leader'},
                                                      lambda fd: 'lock' if fd in run.locks else None)),
                              (os, 'replace', _f4_record(log, os.replace, 'wrapper.json')),
                              (prepare_wrap, 'reap_pass', _f4_call(log, lambda *a: {'ok': True, 'problems': [],
                                                                                     'processes': []}, 'pass')))
        self.assertEqual(log, ['record wrapper.json', 'record wrapper.json', 'record wrapper.json', 'pass',  # before
                               'close lock failed EIO',  # the fault
                               'close pidfd leader', 'record wrapper.json'])  # every later stage, the record last
        self.assertEqual(fired, run.locks)
        self.assertEqual(result, 1, result)
        self.assertIsNotNone(rec, 'no wrapper.json')
        self.assertEqual((rec['result'], rec['exit'], rec['proof_ok']), ('FAIL', 1, True), rec)
        self.assertIn('errno=EIO', json.dumps(rec))
        self.assertEqual(_pidfds() - before, set(), 'a tracked pidfd was not released')

    def test_pk1_r110_r151_a_tracked_release_that_fails_fails_the_wrapper(self):
        """PK1-R-110 = PK1-R-151 (Q1), through Wrap.run: the proof stands and the release of the leader's pidfd fails
        EINTR. The wrapper returns 1 and wrapper.json says FAIL, naming the release (the reviewers' AX/OWN-M3 mutant,
        `if not ok:` for `if not ok or not released:`, returns 0 here)."""
        run = _WrapRun(self)
        close, fired = _close_failing_for(run.child.pid)
        result, rec = run.run((os, 'close', close))
        self.assertEqual(len(fired), 1, 'the close fault never fired')
        self.assertEqual(result, 1, result)
        self.assertEqual((rec['result'], rec['exit'], rec['proof_ok']), ('FAIL', 1, True), rec)
        self.assertTrue(any('errno=EINTR' in line for line in rec['not_released']), rec)

    def test_pk1_r109_a_terminal_record_that_cannot_be_written_is_said_and_rc_1(self):
        """DC-PK1-LIFE M6: the proof stands and the final wrapper.json write fails EIO. No traceback: the wrapper says
        wrapper.json was not written, naming the errno, and returns 1."""
        run = _WrapRun(self)
        real = prepare_wrap.write_json
        failed = []

        def write(path, data):
            if Path(path).name == 'wrapper.json' and 'proof_ok' in data:
                failed.append(path)
                raise OSError(errno.EIO, os.strerror(errno.EIO), str(path))
            return real(path, data)
        result, _rec = run.run((prepare_wrap, 'write_json', write))
        self.assertTrue(failed, 'the write fault never fired')
        self.assertEqual(result, 1, result)
        self.assertTrue(any('wrapper.json' in line and 'errno=EIO' in line for line in run.said), run.said)

    # -- found by the M7 matrix --------------------------------------------------------------------------------------
    def test_pk1_f1_m7_a_teardown_ack_that_cannot_be_written_refuses_and_releases_its_snapshot(self):
        """DC-PK1-LIFE M6 (M7 matrix cell teardown x write_json): Guardian.handle({'op': 'teardown'}) and the durable
        teardown-ack.json fails EIO. Nothing escapes handle: the reply refuses, naming the errno; no teardown starts and
        none is recorded as started (a later teardown is not refused as `teardown_started`); the snapshot's duplicated
        pidfds are released; nothing is signalled or stopped."""
        import guardian
        case = _Sweep(self.root, 'cleanup')
        g = _guardian(self, self.root, case.manifest)
        held = set(case.fds)
        real, failed = guardian.write_json, []

        def write(path, data):
            if Path(path).name == 'teardown-ack.json' and not failed:
                failed.append(path)
                raise OSError(errno.EIO, os.strerror(errno.EIO), str(path))
            return real(path, data)
        with contextlib.ExitStack() as stack:
            case.instrument(stack)
            stack.enter_context(mock.patch.object(guardian, 'write_json', write))
            stack.enter_context(mock.patch.object(guardian, 'identity', lambda pid: {'pid': pid, 'start': 'pk1f1'}))
            try:
                reply = g.handle({'op': 'teardown', 'group': 'release'}, [])
            except OSError as exc:
                self.fail(f'the ack write fault escaped Guardian.handle: {exc!r}')
            finally:
                left = set(case.fds) - held
                case.manifest.close()
        self.assertTrue(failed, 'the ack write fault never fired')
        self.assertIs(reply.get('ok'), False, reply)
        self.assertIn('teardown-ack.json', reply.get('error', ''), reply)
        self.assertIn('errno=EIO', reply.get('error', ''), reply)
        self.assertIsNone(g.teardown_thread, 'a teardown started without its acknowledgement')
        self.assertIsNone(g.teardown_ack, 'a teardown is recorded as started that never was')
        self.assertEqual(left, set(), "the snapshot's pidfds were not released")
        self.assertEqual((case.sent, case.stops), ([], []))

    def test_pk1_f1_m7_a_leader_that_could_not_be_held_is_in_wrapper_json_and_fails_the_wrapper(self):
        """DC-PK1-LIFE M3/M6 (M7 matrix cell wrap x append_jsonl): through Wrap.run, the released command's own
        registration fails: its descendants.jsonl record fails EIO. The later scans never see that fault again (the
        leader is held by then), so wrapper.json must name it from the registration itself, and the wrapper fails
        (rc 1): the crash record of the command is missing."""
        run = _WrapRun(self)
        real, failed = prepare_wrap.append_jsonl, []

        def append(path, data):
            if Path(path).name == 'descendants.jsonl' and data.get('pid') == run.child.pid and not failed:
                failed.append(path)
                raise OSError(errno.EIO, os.strerror(errno.EIO), str(path))
            return real(path, data)
        result, rec = run.run((prepare_wrap, 'append_jsonl', append))
        self.assertTrue(failed, 'the descendants record fault never fired')
        self.assertEqual(result, 1, result)
        self.assertIsNotNone(rec, 'no wrapper.json')
        self.assertEqual((rec['result'], rec['exit']), ('FAIL', 1), rec)
        self.assertIn('errno=EIO', json.dumps(rec), rec)
        self.assertIn(str(run.child.pid), json.dumps(rec.get('leader_not_held')), rec)


# -- PK1 fix 2: DC-PK1-LIFE Amendment 2 (N1-N5). The cells round 2 showed a defect with (Codex review.py and
# boundaries.py, agy's probes) are the rows below, adapted only where an interface changed; each drives its entry point.
def _fault(code, token='pk1f2'):
    return (PermissionError if code in (errno.EACCES, errno.EPERM) else OSError)(code, f'{token}-{errno.errorcode[code]}')


def _r2_mainpid(test, root, mode):
    """Codex review.py mainpid(): a group unit's registration whose MainPID changes after the manager's first answer,
    through Guardian.handle(register) and the teardown it drives. (meets, detail)."""
    case = _Sweep(root, 'reap_pass')
    g = _guardian(test, root, lifecycle.Manifest({}))
    pid = case.outside
    case.groups[pid] = case.host
    case.states[case.host].update(MainPID=str(pid), ActiveState='active', SubState='running')
    if mode == 'gone-cgroup':
        case.plan = {('process cgroup', pid): [errno.ENOENT]}
    if mode == 'read-and-close':
        case.plan = {('process cgroup', pid): [errno.EACCES], ('pidfd close', pid): [errno.EINTR]}
    calls, stats = [], []

    def manager(argv, **kw):
        calls.append(argv[2])
        if argv[2] == 'show' and len(calls) == 2:
            changes = {'invocation': {'InvocationID': 'replacement'}, 'exit': {'exit': 1},
                       'changed-path': {'ControlGroup': '/other'}, 'changed-main': {'MainPID': '5000002'}}
            case.states[case.host].update(changes.get(mode, {}))
            if mode == 'timeout':
                raise subprocess.TimeoutExpired(argv, 1)
        result = _Sweep.manager(case, argv, **kw)
        if len(calls) == 1 and mode in ('gone-cgroup', 'sibling'):  # the unit goes, its pid moves to a sibling
            case.states[case.host] = dict(case.gone)
            (root / case.host / 'cgroup.events').write_text('populated 0\n')
            case.groups[pid] = case.host + '-other'
        return result
    case.manager = manager

    def opened(path, *args, **kw):
        if str(path) != f'/proc/{pid}/stat':
            return open(path, *args, **kw)
        start = '42' if stats and mode == 'start' else '41'  # the pid names another process at the second read
        stats.append(start)
        return io.BytesIO(b'1 (fixture) S ' + b'1 ' * 18 + start.encode() + b'\n')
    item = {'kind': 'unit', 'name': case.host, 'group': 'release', 'role': 'host', 'runtime_dir': 'private'}
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        stack.enter_context(mock.patch.object(proc, 'open', opened, create=True))
        stack.enter_context(mock.patch.object(g, 'persist_soon', lambda: True))
        reply = g.handle({'op': 'register', 'item': item}, [])
        held = g.manifest.describe()['processes']
        proof = _teardown(g)[1] if reply.get('ok') else None
        g.manifest.close()
    detail = {'reply': reply, 'registered': held, 'sent': case.sent, 'left': case.fds, 'proof': proof and proof['ok'],
              'fired': case.fired}
    return not reply.get('ok') and not held and not case.sent and not case.fds, detail


def _r2_reap(test, root, mode):
    """Codex boundaries.py cli(): `--reap` (reap(), as the CLI calls it) over a recorded leader or descendant whose pid
    and start time still name a live process, now outside the recorded scope's cgroup. (meets, detail)."""
    case = _Sweep(root, 'reap_pass')
    scope = root / case.first
    (scope / 'cgroup.procs').write_text('')
    (scope / 'cgroup.events').write_text('populated 0\n')
    pid = case.outside
    rec = {'scope': {'name': case.first, 'cgroup': '/' + case.first, 'dev': case.tracked.ident[0],
                     'ino': case.tracked.ident[1], 'invocation_id': 'ours'},
           'wrapper': {'pid': case.pids[1], 'start': '40'}, 'exec_id': 'reap'}
    if mode == 'control-inside':
        case.groups[pid] = case.first
    row = {'pid': pid, 'start': '40' if mode == 'control-changed' else '41'}
    if mode == 'outside-leader':
        rec['leader'] = row
    else:
        (root / 'descendants.jsonl').write_text(json.dumps(row) + '\n')
    (root / 'wrapper.json').write_text(json.dumps(rec))
    if mode == 'read-error':
        case.plan = {('process cgroup', pid): [errno.EACCES]}

    def start(pid1):
        if pid1 in case.ready:
            raise _fault(errno.ENOENT)
        return proc.start_time(pid1)
    said = []
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        for target, name, value in ((prepare_wrap, 'real_env', lambda: {}), (prepare_wrap, 'pid_max', lambda: 5000003),
                                    (prepare_wrap, 'SETTLE_S', 0.025), (prepare_wrap, 'start_time', start)):
            stack.enter_context(mock.patch.object(target, name, value))
        try:
            rc = prepare_wrap.reap(root, said.append, kill_grace=0)
        except Exception as exc:  # noqa: BLE001 -- what left the entry point
            rc = exc
    path = root / 'reap.json'
    body = json.loads(path.read_text()) if path.is_file() else None
    detail = {'rc': rc, 'sent': case.sent, 'held': case.fds, 'fired': case.fired, 'said': said,
              'reap.json': body and body.get('problems')}
    if mode == 'control-inside':
        return bool(case.sent) and rc == 0, detail
    if mode == 'control-changed':
        return not case.sent and rc == 0, detail
    return not case.sent and rc == 1 and body is not None and not case.fds, detail


def _r2_takeover(test, root, mode):
    """Codex review.py takeover(): the wrapper's own cleanup after its guardian died, over a manifest that cannot be
    read, holds a row whose start is null, or holds a valid row and then one that is not a row. (meets, detail)."""
    import wrapper
    case = _Sweep(root, 'reap_pass')
    pid = case.outside
    run = wrapper.Run.__new__(wrapper.Run)
    run.real_env, run.state, run.out = {}, root, root
    run.rec, run.a, run.deadlines = {'workload': {}}, mock.Mock(barrier=None), {'proof_s': 1}
    run.guardian_alive, run.say = (lambda: False), (lambda *args: None)
    rows = [{'pid': pid, 'start': '41', 'role': 'escaped'}]
    if mode == 'null':
        rows[0]['start'] = None
    if mode == 'partial':
        rows.append([])
    path = root / 'manifest.json'
    path.write_text(json.dumps({'manifest': {'processes': rows, 'protected_paths': {}}}))
    read, hits = Path.read_text, []

    def read_text(self, *args, **kw):
        if self == path and mode == 'read':
            hits.append('EACCES')
            raise _fault(errno.EACCES)
        return read(self, *args, **kw)
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        stack.enter_context(mock.patch.object(Path, 'read_text', read_text))
        if mode == 'partial':
            try:
                result = {'manifest': run.restored_manifest()}
            except Exception as exc:  # noqa: BLE001 -- refused, as the pass that raises it
                result = {'raised': repr(exc)}
        else:  # one pass: a retry is the harness's end, never real time
            stack.enter_context(mock.patch.object(time, 'sleep', side_effect=RuntimeError('retry')))
            try:
                result = run.own_cleanup('guardian_died')
            except RuntimeError as exc:
                result = {'raised': str(exc)}
    detail = {'result': {k: v for k, v in result.items() if k != 'manifest'}, 'held': case.fds, 'sent': case.sent}
    return not result.get('ok') and 'manifest' not in result and not case.fds, detail


class _R2Wrap:
    """Codex review.py wrap(): Wrap.run with every outside call faked (no unit, no lock, no signal): the gate's child
    is a fake, descriptors 71 (the lock), 72 (the leader's pidfd), 73 (a descendant's), 74 (the gate's pipe). `mode`
    picks the fault. run() returns (rc, wrapper.json or None, events)."""

    unit = 'hoh-m4-prepare-fake.scope'

    def __init__(self, test, root, mode):
        self.mode, self.root = mode, root
        w = prepare_wrap.Wrap.__new__(prepare_wrap.Wrap)
        w.out, w.env, w.unit, w.exec_id, w.ls = root, {}, self.unit, 'pk1f2', mock.Mock(measure='fake.lock')
        self.said, self.events, self.reads = [], [], []
        w.argv, w.pending, w.rec, w.root, w.say = ['fake'], [], {'signals': []}, None, self.said.append
        w.forward_grace, w.kill_grace, w.lock_fd, w.scope_argv = 1, 0, -1, (lambda: [])
        if mode not in ('flock', 'fstat', 'inherit'):
            w.take_lock = lambda: setattr(w, 'lock_fd', 71)
        if mode in ('untrusted', 'missing'):
            w.pending = [(signal.SIGTERM, time.monotonic())]
        self.w = w

    def run(self):
        mode, w, events, reads, cg = self.mode, self.w, self.events, self.reads, '/' + self.unit

        def close(fd):
            assert fd in (71, 72, 73, 74), fd
            events.append(('close', fd, w.lock_fd))
            if fd == 71 and mode in ('compound', 'gate-error', 'lock', 'leader'):
                raise _fault(errno.EIO)
            if fd == 72 and mode in ('compound', 'lock', 'leader', 'nonzero', 'tracked-close'):
                raise _fault(errno.EINTR)
            if fd == 74 and mode == 'gate-close':
                raise _fault(errno.EINTR)

        def start(pid):
            if mode == 'start':
                events.append('leader stat EMFILE')
                raise _fault(errno.EMFILE)
            return '41'

        def one_pass(t, *args):
            events.append(('pass', args[1]))
            t.rows[5000002] = {'pid': 5000002, 'start': '42', 'fd': 73, 'ended_mono': 1.0, 'signals': []}
            return {'ok': True, 'problems': [], 'processes': []}

        def show(unit, env):
            ans = {'Id': unit, 'ControlGroup': cg, 'InvocationID': 'ours', 'LoadState': 'loaded', 'exit': 0}
            if mode == 'untrusted' and not reads:
                ans.update(exit=1, error='show refused')
            if mode == 'missing':
                ans.pop('InvocationID')
            reads.append(ans)
            return ans

        def systemctl(args, env):
            events.append(('kill', args))
            return {'exit': 0}

        def place(pid):
            if mode == 'gate-error':
                events.append('cgroup EACCES')
                raise _fault(errno.EACCES)
            return cg

        def ident(path):
            if mode == 'compound':
                events.append('identity EMFILE')
                raise _fault(errno.EMFILE)
            return 1, 2

        def childwait(**kw):
            events.append('wait')
            if mode == 'scan' and events.count('wait') == 1:
                raise subprocess.TimeoutExpired('child', 1)
            return 7 if mode == 'nonzero' else 0

        class Gate(proc.Gated):
            def __init__(self, *args, **kw):
                self.w = 74
                self.child = mock.Mock(pid=5000001, poll=lambda: None, wait=childwait)

            def release(self):
                events.append('release')
                if mode == 'gate-close':
                    return super().release()

            def abort(self):
                events.append('abort')
                if mode == 'gate-error':
                    raise _fault(errno.EINTR)
                if mode == 'gate-close':
                    return super().abort()

        def append(path, row):
            if path.name == 'descendants.jsonl' and mode == 'leader':
                events.append('append EACCES')
                raise _fault(errno.EACCES)

        def on_disk(path):
            if mode == 'disk':
                events.append('disk EIO')
                raise _fault(errno.EIO)
            return True

        def fstat(fd):
            if mode == 'fstat':
                events.append('fstat EIO')
                raise _fault(errno.EIO)
            return mock.Mock(st_dev=1, st_ino=2)

        def flock(fd, *args):
            if mode == 'flock':
                events.append('flock EACCES')
                raise _fault(errno.EACCES)

        def opened(*args, **kw):
            assert args[0] == 'fake.lock', args
            events.append('opened 71')
            return 71

        def inherit(fd):
            events.append('inherit EIO')
            raise _fault(errno.EIO)

        def scan(t):
            events.append('scan')
            return prepare_wrap.Tracked.add(t, 5000004)

        def pidfd(pid, start):
            if pid == 5000004:
                events.append('scan EMFILE')
                raise _fault(errno.EMFILE)
            return 72
        replace = os.replace

        def write(src, dst):
            if mode == 'terminal' and 'ended' in w.rec:
                events.append('replace EACCES')
                raise _fault(errno.EACCES)
            if mode == 'tracked-close' and 'command' in w.rec and 'replace EIO' not in events:
                events.append('replace EIO')  # the record after the command: Wrap.run's body raises, held leader
                raise _fault(errno.EIO)
            return replace(src, dst)
        fakes = [(prepare_wrap.disk, 'on_disk', on_disk), (prepare_wrap, 'loaded_scopes', lambda *a: []),
                 (signal, 'signal', lambda *a: None), (prepare_wrap, 'Gated', Gate), (prepare_wrap, 'cgroup_of', place),
                 (prepare_wrap, 'show', show), (lifecycle, 'cgroup_id', ident), (prepare_wrap, 'start_time', start),
                 (os, 'getpgid', lambda pid: 1), (lifecycle, 'pidfd_for', pidfd),
                 # N5 (adapted: Wrap.run's placement reads through process_cgroup, which names its error): the
                 # gate-error cell's EACCES is the placement's read, within a short reach bound
                 (prepare_wrap, 'process_cgroup', place), (prepare_wrap, 'SCOPE_REACH_S', 0.05),
                 (prepare_wrap, 'ids', lambda p: {}),
                 (prepare_wrap, 'reap_pass', one_pass), (prepare_wrap, 'append_jsonl', append),
                 (prepare_wrap, 'systemctl', systemctl), (prepare_wrap.Tracked, 'scan', scan), (os, 'close', close),
                 (os, 'replace', write), (os, 'write', lambda fd, b: len(b)), (os, 'open', opened),
                 (os, 'fstat', fstat), (os, 'get_inheritable', inherit),
                 (prepare_wrap.locks, 'check_facility', lambda ls: {'registered': True, 'lock': {'dev': 1, 'ino': 2}}),
                 (prepare_wrap.fcntl, 'flock', flock)]
        with contextlib.ExitStack() as stack:
            for target, name, value in fakes:
                stack.enter_context(mock.patch.object(target, name, value))
            try:
                rc = w.run()
            except Exception as exc:  # noqa: BLE001 -- what left the entry point
                rc = repr(exc)
        path = self.root / 'wrapper.json'
        rec = json.loads(path.read_text()) if path.is_file() else None
        return rc, rec, events

    def verdict(self):
        """Codex's oracle for the mode: the exit, no forwarded kill, the fault named, a terminal record, each
        descriptor closed once and the lock closed."""
        rc, rec, events = self.run()
        named = {'lock': 'EINTR', 'leader': 'EACCES', 'compound': 'EMFILE', 'start': 'EMFILE', 'scan': 'EMFILE',
                 'terminal': 'EACCES', 'nonzero': 'EINTR', 'tracked-close': 'EINTR'}.get(self.mode, '')
        text = json.dumps(rec) + str(self.said)
        closes = [e[1] for e in events if e[0] == 'close']
        meets = rc == (7 if self.mode == 'nonzero' else 1) and not any(e[0] == 'kill' for e in events) \
            and named in text and (rec is not None or self.mode == 'terminal') and len(closes) == len(set(closes)) \
            and (self.mode == 'disk' or 71 in closes)
        return meets, {'rc': rc, 'events': events, 'shows': self.reads, 'record': rec, 'said': self.said}


class Pk1F2Identity(unittest.TestCase):
    """DC-PK1-LIFE Amendment 2 N1 (PK1-R-200, PK1-R-201, PK1-R-202, PK1-R-205, PK1-R-254 OWN-R2-M3): one identity
    primitive, verify(claim) -> Verified | Refused, and signals that reach only what it verified. A claim is pid,
    start and cgroup (a unit's MainPID: the manager's MainPID and InvocationID too); a read that fails, a value that is
    None, empty or unparsable, or a mismatch is Refused, its pidfd released. Each row is Codex's or agy's round 2 cell
    through its entry point: Guardian.handle(register) and the teardown it drives, reap() as `--reap` calls it,
    Wrap.run (the gate's forward), the wrapper's takeover (own_cleanup)."""

    def setUp(self):
        self.root = low24._root(self)

    def cells(self, run, modes, *args):
        for mode in modes:
            with self.subTest(cell=mode):
                root = self.root / f'{run.__name__}-{mode}'
                root.mkdir()
                meets, detail = run(self, root, *args, mode)
                self.assertTrue(meets, json.dumps(detail, default=str)[:3000])

    def test_pk1_r200_r254_a_main_pid_is_registered_only_when_start_cgroup_and_manager_all_verify(self):
        """PK1-R-200 (review.log A4 start, A5 gone-cgroup), A9 changed-path, and the rows that held at 5a37cf1db (A1-A3,
        A6-A8). `invocation` kills OWN-R2-M3 (the InvocationID re-read dropped, PK1-R-254) and `changed-main` A201
        (the MainPID compare dropped)."""
        self.cells(_r2_mainpid, ('start', 'gone-cgroup', 'changed-path', 'sibling', 'invocation', 'changed-main',
                                 'exit', 'timeout', 'read-and-close'))

    def test_pk1_r201_reap_verifies_a_recorded_rows_pid_start_and_cgroup(self):
        """PK1-R-201 (boundaries.log B3 outside-leader, B4 outside-recorded, B5 read-error): `record=False` never turns
        verification off; the controls (B1 inside, B2 another start: GONE) keep their outcome."""
        self.cells(_r2_reap, ('outside-leader', 'outside-recorded', 'read-error', 'control-inside', 'control-changed'))

    def test_pk1_r202_the_gate_forwards_a_signal_only_for_a_verified_scope_identity(self):
        """PK1-R-202 (review.log A108 untrusted: the first show exited 1 with its properties; A109 missing: no
        InvocationID in either show): Wrap.run never forwards `kill --kill-whom=all` from an answer that was not
        checked, nor from an empty identity."""
        for mode in ('untrusted', 'missing'):
            with self.subTest(cell=mode):
                root = self.root / f'wrap-{mode}'
                root.mkdir()
                meets, detail = _R2Wrap(self, root, mode).verdict()
                self.assertTrue(meets, json.dumps(detail, default=str)[:3000])

    def test_pk1_r205_the_takeover_validates_its_manifest_before_it_holds_a_row(self):
        """PK1-R-205 (review.log A97 read: manifest.json EACCES; A98 null: a row whose start is null; A99 partial: a
        valid row, then one that is not a row): the takeover never proves over a manifest it could not read or
        validate, and leaves no pidfd."""
        self.cells(_r2_takeover, ('read', 'null', 'partial'))


def _r2_stops(test, root, path, mode):
    """Codex review.py stops(): a registered unit (`group`: the teardown Guardian.handle drives; `cleanup`: a full
    cleanup) or a queued service (`queued`: a cleanup's scope row of a service) stopped while the manager answers
    `mode` before and after the stop; its cgroup is already empty. (meets, detail): the proof is ok exactly when the
    recorded invocation is shown gone (Amendment 1)."""
    case = _Sweep(root, 'reap_pass')
    m, host = case.manifest, case.host
    m.scopes = []
    (root / host / 'cgroup.events').write_text('populated 0\n')
    pre = dict(LoadState='loaded', ActiveState='active', SubState='running', MainPID='0', InvocationID='ours',
               ControlGroup='/' + host, exit=0)
    if mode in ('auto', 'refuse-auto', 'show-exit'):
        pre.update(ActiveState='activating', SubState='auto-restart')
    if mode in ('merged', 'partial', 'reloading', 'read-exit', 'read-timeout', 'inactive', 'masked', 'no-id', 'auto-queued'):
        pre.update(ActiveState='reloading', SubState='reload')
    if mode == 'deactivating':
        pre.update(ActiveState='deactivating', SubState='stop')
    if mode == 'show-exit':
        pre['exit'] = 1
    if mode in ('missing-active', 'missing-sub'):  # Q-N2: the answer before the stop lacks a field the decision reads
        pre.pop('ActiveState' if mode == 'missing-active' else 'SubState')
    post = dict(pre, exit=0)
    if mode in ('missing-active', 'missing-sub'):  # and the invocation runs on after the stop (a restart was pending)
        post.update(ActiveState='active', SubState='running')
    if mode in ('inactive', 'settled'):
        post.update(ActiveState='inactive', SubState='dead')
    if mode == 'merged':
        post.update(ActiveState='active', SubState='running')
    if mode == 'auto-queued':
        post.update(ActiveState='activating', SubState='auto-restart-queued')
    if mode == 'partial':
        post = {'exit': 0, 'LoadState': 'loaded', 'InvocationID': 'ours'}
    if mode == 'no-id':
        post.pop('InvocationID')
    if mode == 'masked':
        post['LoadState'] = 'masked'
    if mode == 'read-exit':
        post.update(exit=1, ActiveState='inactive', SubState='dead')
    if mode == 'other':
        post.update(InvocationID='other')
    if mode in ('gone', 'refuse-gone'):
        post = dict(case.gone, MainPID='0')
    if mode == 'unowned':
        pre = dict(case.gone, MainPID='0')
    if path == 'queued':
        item = m.units.pop()
        item.update(role='descendant')
        if mode == 'unowned':
            item.pop('invocation_id')
        m.scopes = [item]
    trace, reads, state = [], [], pre.copy()

    def manager(argv, **kw):
        trace.append(argv[2:])
        if argv[2] == 'show':
            if reads and mode == 'read-timeout':
                raise subprocess.TimeoutExpired(argv, 1)
            reads.append(dict(state))
            case.states[host] = state.copy()
            if len(reads) == 1 and mode in ('unowned', 'show-exit'):
                state.update(post)
            return _Sweep.manager(case, argv, **kw)
        state.clear()
        state.update(post)
        if mode == 'timeout':
            raise subprocess.TimeoutExpired(argv, 1)
        return subprocess.CompletedProcess(argv, 1 if mode.startswith('refuse') else 0, '', '')
    case.manager = manager
    g = _guardian(test, root, m)
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        stack.enter_context(mock.patch.object(lifecycle, 'SCOPE_STOP_S', 0.025))
        proof = _teardown(g)[1] if path == 'group' else m.cleanup(time.monotonic() + 3)
    row = proof['steps']['scopes'][0]['manager'] if path == 'queued' else proof['steps']['units'][0]
    want = mode in ('settled', 'inactive', 'other', 'gone', 'refuse-gone')
    return proof['ok'] == want, {'want': want, 'ok': proof['ok'], 'trace': trace[:4], 'row': row,
                                 'problems': proof['problems'], 'remaining': len(m.units)}


def _r2_scope_stop(test, root, mode):
    """Codex boundaries.py scope(): a registered scope (its recorded InvocationID) stopped by the teardown
    Guardian.handle drives; the stop exits 0 (`scope-normal`), is refused with exit 1 (`scope-denied`) or times out
    while the manager still shows the recorded invocation deactivating. (meets, detail)."""
    case = _Sweep(root, 'reap_pass')
    s, m = case.first, case.manifest
    m.units, m.scopes = [], m.scopes[:1]
    m.scopes[0].update(invocation_id='ours', role='outer')
    (root / s / 'cgroup.events').write_text('populated 0\n')
    (root / s / 'cgroup.procs').write_text('')
    case.states[s].update(ActiveState='deactivating', SubState='stop-sigterm')
    calls = []

    def manager(argv, **kw):
        calls.append(argv[2:])
        if argv[2] == 'stop':
            if mode == 'scope-timeout':
                raise subprocess.TimeoutExpired(argv, 1)
            if mode == 'scope-denied':
                return subprocess.CompletedProcess(argv, 1, '', 'refused')
        return _Sweep.manager(case, argv, **kw)
    case.manager = manager
    g = _guardian(test, root, m)
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        proof = _teardown(g)[1]
    return proof['ok'] == (mode == 'scope-normal'), {'ok': proof['ok'], 'calls': calls, 'after': case.states[s],
                                                     'registered': len(m.scopes), 'problems': proof['problems']}


def _r2_transient(test, root, mode):
    """Codex boundaries.py transient(): a queued service (a cleanup's scope row) whose first read after its stop
    exits 1 (`queued-show-nonzero`) or times out (`queued-show-timeout`), then reads not-found: the failed answer is
    in the ledger at once and the later one never removes it. (meets, detail)."""
    case = _Sweep(root, 'reap_pass')
    m, h = case.manifest, case.host
    item = m.units.pop()
    item['role'] = 'descendant'
    m.scopes = [item]
    (root / h / 'cgroup.events').write_text('populated 0\n')
    calls = []

    def manager(argv, **kw):
        calls.append(argv[2])
        if argv[2] == 'stop':
            return subprocess.CompletedProcess(argv, 0, '', '')
        count = calls.count('show')
        if count == 1:
            case.states[h].update(ActiveState='active', SubState='running')
        elif count == 2:
            case.states[h].update(ActiveState='inactive', SubState='dead')
            if mode == 'queued-show-nonzero':
                case.states[h]['exit'] = 1
            else:
                raise subprocess.TimeoutExpired(argv, 1)
        else:
            case.states[h] = dict(case.gone)
        return _Sweep.manager(case, argv, **kw)
    case.manager = manager
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        stack.enter_context(mock.patch.object(lifecycle, 'SCOPE_STOP_S', 0.5))
        proof = m.cleanup(time.monotonic() + 2)
    return not proof['ok'], {'ok': proof['ok'], 'calls': calls, 'problems': proof['problems'],
                             'row': proof['steps']['scopes'][0]['manager']}


def _r2_pass_show(test, root):
    """Codex review.py more_cases() R112-pass: reap_pass whose first show of the scope exits 1 with the recorded
    identity printed, then reads not-found: the first answer's fault stays. (meets, detail)."""
    case = _Sweep(root, 'reap_pass')
    asked = []

    def manager(argv, **kw):
        name = argv[3]
        asked.append(name)
        if len(asked) == 1:
            case.states[name]['exit'] = 1
        else:
            case.states[name] = dict(case.gone)
        return _Sweep.manager(case, argv, **kw)
    case.manager = manager
    proof = case.run()
    return not proof['ok'], {'ok': proof['ok'], 'shows': case.shows, 'problems': proof['problems']}


class Pk1F2Answers(unittest.TestCase):
    """DC-PK1-LIFE Amendment 2 N2 (PK1-R-203, PK1-R-204, PK1-R-206): one manager-answer check, `answer`, and one stop
    decision, `stop_proven`, for cleanup's units and queued services, the teardown's units and scopes and the
    guardian's forget. An answer is exit 0 with every field its caller uses present and non-empty, else a Fault
    entered at once and never replaced by a later answer. A blocking stop with exit 0 after a settled, valid answer
    before it proves the stop; everything else needs an answer after it that the recorded invocation is gone
    (not-found, another InvocationID, inactive or failed with no restart pending). An empty cgroup never proves it."""

    MODES = ('settled', 'auto', 'refuse-auto', 'merged', 'deactivating', 'reloading', 'show-exit', 'timeout',
             'refuse-active', 'inactive', 'refuse-gone', 'read-exit', 'read-timeout', 'partial', 'masked', 'no-id',
             'auto-queued')

    def setUp(self):
        self.root = low24._root(self)

    def cells(self, run, modes, *args):
        for mode in modes:
            with self.subTest(cell=mode):
                root = self.root / f'{run.__name__}-{"-".join(map(str, args))}-{mode}'
                root.mkdir()
                meets, detail = run(self, root, *args, mode)
                self.assertTrue(meets, json.dumps(detail, default=str)[:3000])

    def test_pk1_r203_a_teardown_stop_is_decided_by_stop_proven_on_checked_answers(self):
        """PK1-R-203 (review.log A16 show-exit, A23 partial, A24 masked, A25 no-id) and the rows that held (A10-A22,
        A26): the teardown's unit stop through the guardian."""
        self.cells(_r2_stops, self.MODES, 'group')

    def test_pk1_r204_a_cleanup_unit_stop_is_decided_by_stop_proven(self):
        """PK1-R-204 (review.log A28-A35, A38-A43): a full cleanup's registered unit, Amendment 1 applied as in the
        teardown: auto-restart, a merged start, deactivating, a refused stop and every incomplete read are unproven."""
        self.cells(_r2_stops, self.MODES, 'cleanup')

    def test_pk1_r203_a_queued_service_stop_is_decided_by_stop_proven(self):
        """PK1-R-203 (review.log A59 no-id) and the rows that held (A44-A63): a queued service of a cleanup."""
        self.cells(_r2_stops, (*self.MODES, 'other', 'gone', 'unowned'), 'queued')

    def test_pk1_r204_a_refused_scope_stop_is_proven_only_by_an_answer_after_it(self):
        """PK1-R-204 (boundaries.log B8 scope-denied; B7 scope-normal and B9 scope-timeout held): a registered scope
        whose stop the manager refused while it still shows the recorded invocation deactivating is unproven, and stays
        registered."""
        self.cells(_r2_scope_stop, ('scope-normal', 'scope-denied', 'scope-timeout'))

    def test_pk1_r206_a_failed_answer_is_in_the_ledger_and_never_replaced(self):
        """PK1-R-206 (boundaries.log B10 queued-show-nonzero; B11 queued-show-timeout held; review.log A119
        R112-pass): a show that exited 1 (or timed out) is a fault the moment it is read; a not-found read after it
        never removes it."""
        self.cells(_r2_transient, ('queued-show-nonzero', 'queued-show-timeout'))
        root = self.root / 'r112-pass'
        root.mkdir()
        meets, detail = _r2_pass_show(self, root)
        self.assertTrue(meets, json.dumps(detail, default=str)[:3000])


def _r2_roots(test, root, mode):
    """Codex review.py roots(): a release root registered through Guardian.handle (`register`) or removed by the group
    teardown (`normal`, `nested`, `chmod`) while its identity check (fstat EIO), a nested entry's listing (EIO, then that
    entry's close EACCES) or the root's fchmod (EIO) fails, then the root's close (EINTR). (meets, detail): the first
    fault is named first, the close after it (agy's probe_register_root_m3 is the `register` row)."""
    base = root / 'base'
    base.mkdir()
    target = base / 'm4-release-r2'
    target.mkdir()
    st = target.stat()
    m = lifecycle.Manifest({})
    g = _guardian(test, root, m)
    if mode != 'register':
        m.roots = [dict(path=str(target), dev=st.st_dev, ino=st.st_ino, group='release')]
    real_stat, real_close, listdir, hits = os.fstat, os.close, os.listdir, []
    if mode == 'nested':
        child = target / 'child'
        child.mkdir()
        child_ino = child.stat().st_ino

    def fstat(fd):
        if real_stat(fd).st_ino == st.st_ino:
            hits.append('fstat EIO')
            raise _fault(errno.EIO)
        return real_stat(fd)

    def close(fd):
        ino = real_stat(fd).st_ino
        real_close(fd)
        if ino == st.st_ino:
            hits.append('close EINTR')
            raise _fault(errno.EINTR)
        if mode == 'nested' and ino == child_ino:
            hits.append('entry close EACCES')
            raise _fault(errno.EACCES)

    def fchmod(fd, flags):
        hits.append('chmod EIO')
        raise _fault(errno.EIO)

    def listing(path):
        if str(path).startswith('/proc/self/fd/') and real_stat(int(Path(path).name)).st_ino == child_ino:
            hits.append('listdir EIO')
            raise _fault(errno.EIO)
        return listdir(path)
    with contextlib.ExitStack() as stack:
        stack.enter_context(mock.patch.object(lifecycle.disk, 'DISK_PARENT', base))
        if mode in ('normal', 'register'):
            stack.enter_context(mock.patch.object(os, 'fstat', fstat))
        if mode == 'nested':
            stack.enter_context(mock.patch.object(os, 'listdir', listing))
        if mode == 'chmod':
            stack.enter_context(mock.patch.object(os, 'fchmod', fchmod))
        stack.enter_context(mock.patch.object(os, 'close', close))
        if mode == 'register':
            text = g.handle({'op': 'register', 'item': {'kind': 'root', 'path': str(target), 'group': 'release'}},
                            []).get('error', '')
        else:
            text = ' '.join(m.group_teardown(time.monotonic() + 2)['problems'])
    meets = 'EIO' in text and 'EINTR' in text and text.index('EIO') < text.index('EINTR')
    return meets, {'injected': hits, 'record': text}


def _r2_rm_fd(test, root):
    """agy's probe_rm_fd_fchmod_close: Manifest.cleanup removing a root whose nested directory's fchmod fails (EIO) and
    whose close then fails (EINTR): the EIO is named, before the EINTR."""
    parent = root / 'scratch'
    parent.mkdir()
    target = parent / 'm4-release-rmfd-1'
    sub = target / 'sub'
    sub.mkdir(parents=True)
    st, sub_st = target.stat(), sub.stat()
    m = lifecycle.Manifest({})
    m.roots.append({'path': str(target), 'dev': st.st_dev, 'ino': st.st_ino})
    real_fchmod, real_fstat, real_close, fired, sub_fds = os.fchmod, os.fstat, os.close, [], set()

    def fchmod(fd, mode):
        seen = real_fstat(fd)
        if (seen.st_dev, seen.st_ino) == (sub_st.st_dev, sub_st.st_ino) and 'fchmod' not in fired:
            sub_fds.add(fd)
            fired.append('fchmod')
            raise _fault(errno.EIO)
        return real_fchmod(fd, mode)

    def close(fd):
        is_sub = fd in sub_fds
        real_close(fd)
        if is_sub and 'close' not in fired:
            fired.append('close')
            raise _fault(errno.EINTR)
    with mock.patch.object(lifecycle.disk, 'DISK_PARENT', parent), mock.patch.object(os, 'fchmod', fchmod), \
            mock.patch.object(os, 'close', close):
        proof = m.cleanup(time.monotonic() + 10)
    text = '\n'.join(proof['problems'])
    meets = 'EIO' in text and 'EINTR' in text and text.index('EIO') < text.index('EINTR')
    return meets, {'fired': fired, 'problems': proof['problems'], 'roots': proof['steps']['roots']}


def _r2_take_lock(test, root, mode):
    """agy's probe_take_lock_m3: Wrap.run's take_lock on a fixture lock pair whose fstat (EIO) or flock (EIO) fails, or
    whose lock changed between its check and its open while its close then fails (EINTR). (meets, detail): no lock
    descriptor is left open and the mismatch is the error the record names."""
    import fcntl
    out = root / 'out'
    out.mkdir()
    ls = prepare_wrap.locks.LockSet.fixture(root / 'locks')
    prepare_wrap.locks.fixture_init(ls)
    st = ls.measure.stat()
    said = []
    with mock.patch.dict(os.environ):
        os.environ.pop('HOH_M4_LOCKS', None)
        w = prepare_wrap.Wrap(out, ls, ['true'], None, said.append)
    fac = {'registered': True, 'note': 'ok', 'lock': {'dev': st.st_dev + (999 if mode == 'mismatch' else 0),
                                                      'ino': st.st_ino}}
    real_open, real_fstat, real_flock, real_close = os.open, os.fstat, fcntl.flock, os.close
    lock_fds, fired = [], []

    def opened(path, *args, **kw):
        fd = real_open(path, *args, **kw)
        if str(path) == str(ls.measure):
            lock_fds.append(fd)
        return fd

    def fstat(fd):
        if mode == 'fstat' and fd in lock_fds and not fired:
            fired.append('fstat EIO')
            raise _fault(errno.EIO)
        return real_fstat(fd)

    def flock(fd, op):
        if mode == 'flock' and fd in lock_fds and not fired:
            fired.append('flock EIO')
            raise _fault(errno.EIO)
        return real_flock(fd, op)

    def close(fd):
        real_close(fd)
        if mode == 'mismatch' and fd in lock_fds and not fired:
            fired.append('close EINTR')
            raise _fault(errno.EINTR)
    with mock.patch.dict(os.environ), \
            mock.patch.object(prepare_wrap.disk, 'on_disk', lambda p: {'device': 'fake'}), \
            mock.patch.object(prepare_wrap, 'loaded_scopes', lambda *a: []), \
            mock.patch.object(prepare_wrap.locks, 'check_facility', lambda *a: fac), \
            mock.patch.object(os, 'open', opened), mock.patch.object(os, 'fstat', fstat), \
            mock.patch.object(fcntl, 'flock', flock), mock.patch.object(os, 'close', close):
        os.environ.pop('HOH_M4_LOCKS', None)
        rc = w.run()
    leaked = []  # a lock descriptor still open on the lock file (a listing of /proc/self/fd can reuse a closed number)
    for fd in lock_fds:
        try:
            seen = real_fstat(fd)
        except OSError:
            continue
        if (seen.st_dev, seen.st_ino) == (st.st_dev, st.st_ino):
            leaked.append(fd)
            real_close(fd)
    rec = json.loads((out / 'wrapper.json').read_text()) if (out / 'wrapper.json').is_file() else None
    detail = (rec or {}).get('detail', '')
    meets = not leaked and rc == 1 and (mode != 'mismatch' or ('changed' in detail and 'EINTR' in json.dumps(rec)))
    return meets, {'rc': rc, 'fired': fired, 'leaked': leaked, 'record': rec}


def _r2_teardown(test, root, mode):
    """Codex review.py teardown(): Guardian.handle(teardown) on the cleanup scenario. `R105-phase`: a phase scope's
    events read fails (EIO) after a snapshot close failed (EINTR): both stay in the proof, in order. `M7-identity`: the
    guardian's identity for the acknowledgement fails (EMFILE): refused by name, the snapshot given back."""
    import guardian
    case = _Sweep(root, 'cleanup')
    m = case.manifest
    g = _guardian(test, root, m)
    one, two = case.pids
    before = set(case.fds)
    if mode == 'R105-phase':
        m.scopes[0]['role'] = 'phase'
        m.scopes[0].pop('group')
        case.plan = {('pidfd close', one): [errno.EINTR], ('cgroup.events read', case.first): [errno.EIO]}

    def ident(pid):
        raise _fault(errno.EMFILE)
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        if mode == 'M7-identity':
            stack.enter_context(mock.patch.object(guardian, 'identity', ident))
            try:
                reply = g.handle({'op': 'teardown', 'group': 'release'}, [])
            except Exception as exc:  # noqa: BLE001 -- what left Guardian.handle
                reply = {'escaped': repr(exc)}
        else:
            reply = _teardown(g)[0]
        left = sorted(set(case.fds) - before)
        m.close()
    terminal = root / 'guardian-state' / 'teardown.json'
    record = json.loads(terminal.read_text()) if terminal.is_file() else {}
    text = reply.get('error', '') + ' '.join(record.get('problems', []))
    keys = ['EINTR', 'EIO'] if mode == 'R105-phase' else ['EMFILE']
    meets = not left and 'escaped' not in reply and all(k in text for k in keys) \
        and [text.index(k) for k in keys] == sorted(text.index(k) for k in keys)
    return meets, {'fired': case.fired, 'reply': reply, 'left': left, 'record': record.get('problems')}


def _r2_ack_exit(test, root):
    """Codex review.py more_cases() M7-ack-exit: the teardown acknowledgement whose fsync fails (EIO) and whose file
    close then fails (EINTR): the refusal names both, the EIO first."""
    case = _Sweep(root, 'cleanup')
    g = _guardian(test, root, case.manifest)
    fired = []

    def part(path, *args, **kw):
        real = open(path, *args, **kw)
        if 'teardown-ack.json.' not in str(path):
            return real

        class File:
            def __enter__(self):
                return real

            def __exit__(self, *exc):
                real.close()
                fired.append('close EINTR')
                raise _fault(errno.EINTR)
        return File()

    def sync(fd):
        fired.append('fsync EIO')
        raise _fault(errno.EIO)
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        stack.enter_context(mock.patch.object(proc, 'open', part, create=True))
        stack.enter_context(mock.patch.object(os, 'fsync', sync))
        reply = _teardown(g)[0]
        case.manifest.close()
    text = reply.get('error', '')
    meets = 'EIO' in text and 'EINTR' in text and text.index('EIO') < text.index('EINTR')
    return meets, {'fired': fired, 'reply': reply, 'left': case.fds}


def _r2_reap_early_close(test, root):
    """Codex review.py reap('early-close'), as `--reap` runs it (the CLI): the wrapper check's pidfd close fails (EINTR)
    first, then a descendant's pidfd open (EMFILE): reap.json and what is said name the EINTR first."""
    import runpy
    case = _Sweep(root, 'reap_pass')
    rec = {'scope': {'name': case.first, 'cgroup': '/' + case.first, 'dev': case.tracked.ident[0],
                     'ino': case.tracked.ident[1], 'invocation_id': 'ours'},
           'wrapper': {'pid': case.outside, 'start': '40'}, 'exec_id': 'reap'}
    case.plan = {('pidfd close', case.outside): [errno.EINTR], ('pidfd open', case.pids[0]): [errno.EMFILE]}
    (root / 'wrapper.json').write_text(json.dumps(rec))
    (root / 'descendants.jsonl').write_text(json.dumps({'pid': case.pids[0], 'start': '41'}) + '\n')
    said = io.StringIO()
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        for target, name, value in ((prepare_wrap, 'real_env', lambda: {}), (prepare_wrap, 'pid_max', lambda: 5000003),
                                    (prepare_wrap, 'recorded_alive', lambda p, t: True),
                                    (sys, 'argv', ['m4measure', 'fixture-prepare', '--reap', str(root)])):
            stack.enter_context(mock.patch.object(target, name, value))
        stack.enter_context(contextlib.redirect_stderr(said))
        stack.enter_context(contextlib.redirect_stdout(said))
        try:
            runpy.run_path(str(Path(lifecycle.__file__).parent / '__main__.py'), run_name='__main__')
            rc = 0
        except SystemExit as exc:
            rc = exc.code
    body = json.loads((root / 'reap.json').read_text()) if (root / 'reap.json').is_file() else {}
    text = str(body.get('problems', [])) + said.getvalue()
    meets = rc == 1 and body.get('ok') is False and not case.fds and 0 <= text.find('EINTR') < text.find('EMFILE')
    return meets, {'rc': rc, 'fired': case.fired, 'problems': body.get('problems'), 'said': said.getvalue()}


def _r2_scan_append(test, root, victim):
    """Codex review.py direct(): Wrap.run with the real Tracked.scan and add, the descendants record of `victim`
    failing once (EIO): whichever process it is, the wrapper fails and names the EIO."""
    case = _Sweep(root, 'reap_pass')
    out = root / 'out'
    out.mkdir()
    w = prepare_wrap.Wrap.__new__(prepare_wrap.Wrap)
    w.out, w.ls, w.env, w.exec_id, w.unit, w.argv, w.pending, w.root = out, object(), {}, 'scan', case.first, \
        ['fake'], [], None
    w.rec, w.lock_fd, w.scope_argv = {'signals': []}, -1, (lambda: [])
    w.take_lock = lambda: setattr(w, 'lock_fd', case.pidfd(case.outside))
    w.forward_grace, w.kill_grace, events = 1, 0, []
    w.say = events.append
    calls, injected = [], []

    def waited(**kw):
        calls.append('wait')
        if len(calls) == 1:
            raise subprocess.TimeoutExpired('fake', 1)
        return 0

    def record(path, data):
        if path.name == 'descendants.jsonl' and data['pid'] == victim and not injected:
            injected.append(['append', victim, 'EIO'])
            raise _fault(errno.EIO)
        proc.append_jsonl(path, data)
    gate = mock.Mock(child=mock.Mock(pid=5000001, poll=lambda: None, wait=waited), release=lambda: None,
                     abort=lambda: None)
    case.states[case.first].update(Id=case.first)
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        for target, name, value in ((prepare_wrap, 'Gated', lambda *a, **kw: gate),
                                    (prepare_wrap, 'loaded_scopes', lambda *a: []),
                                    (prepare_wrap.disk, 'on_disk', lambda p: True), (os, 'getpgid', lambda pid: 1),
                                    (signal, 'signal', lambda *a: None), (prepare_wrap, 'append_jsonl', record)):
            stack.enter_context(mock.patch.object(target, name, value))
        stack.enter_context(mock.patch.object(time, 'sleep', side_effect=RuntimeError('unexpected retry')))
        rc = w.run()
    rec = json.loads((out / 'wrapper.json').read_text())
    unproven = out / 'unproven.jsonl'
    detail = unproven.read_text() if unproven.is_file() else ''
    return bool(injected and rc == 1 and 'EIO' in str(rec) + detail), {'injected': injected, 'rc': rc,
                                                                       'result': rec.get('result'), 'said': events}


class Pk1F2Ledger(unittest.TestCase):
    """DC-PK1-LIFE Amendment 2 N3 (PK1-R-207..PK1-R-212, PK1-R-250, PK1-R-251, PK1-R-252): one ordered ledger per
    entry-point call. Every acquisition (a descriptor, a dup, a pidfd, the lock, the gate) is held from the moment it
    succeeds and released by the one release primitive; its holder is cleared before its close; a close error is
    entered when it happens, after the fault it interrupted; a proof is built once and only appended to. Each row is
    Codex's or agy's round 2 cell through its entry point."""

    def setUp(self):
        self.root = low24._root(self)

    def cell(self, name, run, *args):
        with self.subTest(cell=name):
            root = self.root / name
            root.mkdir()
            meets, detail = run(self, root, *args)
            self.assertTrue(meets, json.dumps(detail, default=str)[:3000])

    def test_pk1_r207_r250_a_root_fault_is_named_before_the_close_that_failed_after_it(self):
        """PK1-R-250 (agy probe_register_root_m3 = review.log A67 R104-root-register: a bare finally os.close), PK1-R-207
        (A69 nested: the listing EIO before the entry close EACCES and the root close EINTR; A70 chmod: the root's
        fchmod EIO was swallowed) and the row that held (A68 normal)."""
        for mode in ('register', 'normal', 'nested', 'chmod'):
            self.cell(f'root-{mode}', _r2_roots, mode)

    def test_pk1_r251_a_nested_fchmod_fault_is_named_before_its_close(self):
        """PK1-R-251 (agy probe_rm_fd_fchmod_close): `_rm_fd`'s fchmod EIO was lost to its close EINTR."""
        self.cell('rm-fd', _r2_rm_fd)

    def test_pk1_r252_take_lock_releases_what_it_acquired_and_keeps_the_mismatch(self):
        """PK1-R-252 (agy probe_take_lock_m3: fstat EIO, flock EIO leak the lock descriptor; the mismatch error is
        replaced by its close EINTR)."""
        for mode in ('fstat', 'flock', 'mismatch'):
            self.cell(f'take-lock-{mode}', _r2_take_lock, mode)

    def test_pk1_r212_the_wrapper_releases_the_lock_and_the_gate_once_each(self):
        """PK1-R-212 (review.log A110 gate-close: the gate's pipe closed twice; A111 fstat, A112 flock, A113 inherit:
        the lock descriptor left open) and the rows that held (A100 lock, A101 nonzero, A102 terminal, A103
        compound, A104 gate-error, A105 leader)."""
        for mode in ('gate-close', 'fstat', 'flock', 'inherit', 'lock', 'nonzero', 'compound', 'gate-error', 'leader'):
            with self.subTest(cell=mode):
                root = self.root / f'wrap-{mode}'
                root.mkdir()
                meets, detail = _R2Wrap(self, root, mode).verdict()
                self.assertTrue(meets, json.dumps(detail, default=str)[:3000])

    def test_pk1_r211_every_scan_and_identity_fault_of_the_wrapper_is_named_and_fails_it(self):
        """PK1-R-211 (review.log A106 start: the leader's stat EMFILE was not named; A107 scan: a scan's EMFILE was
        dropped and the wrapper returned 0; A122 scan-append-5000002: a later descendant's record EIO, DONE/0) and the
        row that held (A121 scan-append-5000001)."""
        for mode in ('start', 'scan'):
            with self.subTest(cell=mode):
                root = self.root / f'wrap-{mode}'
                root.mkdir()
                meets, detail = _R2Wrap(self, root, mode).verdict()
                self.assertTrue(meets, json.dumps(detail, default=str)[:3000])
        for victim in (5000001, 5000002):
            self.cell(f'scan-append-{victim}', _r2_scan_append, victim)

    def test_pk1_r208_r209_the_teardown_keeps_its_proof_and_refuses_an_ack_it_cannot_build(self):
        """PK1-R-209 (review.log A73 R105-phase: the worker rebuilt the proof, losing the snapshot close EINTR before the
        phase read EIO), PK1-R-208 (A75 M7-identity and boundaries.log B12 ack-build: the acknowledgement's identity
        EMFILE escaped Guardian.handle and leaked both dups; A120 M7-ack-exit: the ack's fsync EIO was replaced by its
        close EINTR)."""
        for mode in ('R105-phase', 'M7-identity'):
            self.cell(mode, _r2_teardown, mode)
        self.cell('M7-ack-exit', _r2_ack_exit)

    def test_pk1_r210_the_reap_names_a_release_before_a_later_registration_fault(self):
        """PK1-R-210 (review.log A96 early-close: the wrapper check's pidfd close EINTR happened first, the descendant's
        pidfd open EMFILE after; reap.json and stderr named them the other way round)."""
        self.cell('reap-early-close', _r2_reap_early_close)


def _r2_reap_resolve(test, root):
    """Codex boundaries.py cli('resolve'): `--reap <relative W>` through the CLI while the working directory cannot be
    read (os.getcwd EIO, inside prepare_wrap.reap only): rc 1, reap.json written, nothing signalled, no traceback."""
    import runpy
    case = _Sweep(root, 'reap_pass')
    rec = {'scope': {'name': case.first, 'cgroup': '/' + case.first, 'dev': case.tracked.ident[0],
                     'ino': case.tracked.ident[1], 'invocation_id': 'ours'},
           'wrapper': {'pid': case.pids[1], 'start': '40'}, 'exec_id': 'reap'}
    (root / 'wrapper.json').write_text(json.dumps(rec))
    hits, said, cwd = [], io.StringIO(), os.getcwd

    def getcwd():
        frame = sys._getframe(1)
        while frame is not None:
            if frame.f_code is prepare_wrap.reap.__code__ and not hits:
                hits.append('getcwd EIO')
                raise _fault(errno.EIO)
            frame = frame.f_back
        return cwd()
    relative = os.path.relpath(root, cwd())
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        for target, name, value in ((prepare_wrap, 'real_env', lambda: {}), (prepare_wrap, 'pid_max', lambda: 5000003),
                                    (prepare_wrap, 'SETTLE_S', 0.025),
                                    (sys, 'argv', ['m4measure', 'fixture-prepare', '--reap', relative]),
                                    (os, 'getcwd', getcwd)):
            stack.enter_context(mock.patch.object(target, name, value))
        stack.enter_context(contextlib.redirect_stderr(said))
        stack.enter_context(contextlib.redirect_stdout(said))
        try:
            runpy.run_path(str(Path(lifecycle.__file__).parent / '__main__.py'), run_name='__main__')
            rc = 0
        except SystemExit as exc:
            rc = exc.code
        except Exception as exc:  # noqa: BLE001 -- what left the CLI
            rc = repr(exc)
    body = json.loads((root / 'reap.json').read_text()) if (root / 'reap.json').is_file() else None
    meets = hits and rc == 1 and body is not None and not case.sent and 'EIO' in json.dumps(body)
    return meets, {'rc': rc, 'hits': hits, 'body': body, 'said': said.getvalue()[-2000:]}


class Pk1F2FailedRun(unittest.TestCase):
    """PK1-R-254 (agy's OWN-R2-M4: failed_run dropped the tracked pidfds' release faults and every suite passed):
    Wrap.run's body raises after the leader is held (wrapper.json's write after the command, EIO), and failed_run's
    release of the leader's pidfd then fails (EINTR): both are in the terminal record and in what is said, the body's
    first."""

    def test_pk1_r254_own_r2_m4_a_failed_run_names_the_tracked_release_that_failed(self):
        root = low24._root(self) / 'wrap-tracked-close'
        root.mkdir()
        meets, detail = _R2Wrap(self, root, 'tracked-close').verdict()
        self.assertTrue(meets, json.dumps(detail, default=str)[:3000])
        self.assertIn('replace EIO', detail['events'])
        problems = ' '.join((detail['record'] or {}).get('problems', []))
        self.assertIn('EINTR', problems, json.dumps(detail['record'], default=str)[:2000])
        self.assertLess(problems.index('EIO'), problems.index('EINTR'), problems)
        said = ' '.join(detail['said'])
        self.assertIn('EINTR', said)


class Pk1F2Terminal(unittest.TestCase):
    """DC-PK1-LIFE Amendment 2 N4 (PK1-R-213, PK1-R-214): the terminal record boundary is the entry point's first
    statement. `--reap` and the wrapper resolve their paths, check the output directory and read their evidence inside
    it: any OSError there is the terminal record (or its printed reason and rc 1), never a traceback. Every terminal
    record carries its reap field, `not run: <reason>` when no reap pass ran."""

    def setUp(self):
        self.root = low24._root(self)

    def test_pk1_r213_a_reap_path_that_cannot_be_resolved_writes_its_terminal_record(self):
        """PK1-R-213 (boundaries.log B6 resolve: Path(out).resolve() ran before the boundary; the getcwd EIO left the CLI
        as a traceback and no reap.json)."""
        root = self.root / 'resolve'
        root.mkdir()
        meets, detail = _r2_reap_resolve(self, root)
        self.assertTrue(meets, json.dumps(detail, default=str)[:3000])

    def test_pk1_r214_every_wrapper_exit_writes_its_terminal_record_with_its_reap_field(self):
        """PK1-R-214 (review.log A114 disk: disk.on_disk EIO on an existing empty output directory returned 1 with no
        wrapper.json; A104 gate-error and A110 gate-close: wrapper.json without its reap field). Every exit of Wrap.run
        after the output directory is usable writes wrapper.json with `reap`, `not run: <reason>` when no pass ran."""
        for mode in ('disk', 'gate-error', 'gate-close', 'fstat', 'flock', 'inherit', 'start', 'untrusted', 'lock'):
            with self.subTest(cell=mode):
                root = self.root / f'wrap-{mode}'
                root.mkdir()
                run = _R2Wrap(self, root, mode)
                meets, detail = run.verdict()
                record = detail['record'] or {}
                self.assertTrue(meets, json.dumps(detail, default=str)[:3000])
                self.assertIn('reap', record, json.dumps(record, default=str)[:2000])
                ran = any(isinstance(e, tuple) and e[0] == 'pass' for e in detail['events'])
                if not ran:
                    self.assertTrue(str(record['reap']).startswith('not run: '), record['reap'])


def _qn1b_row(test, root, entry, mode):
    """Q-N1b: a process registered through Guardian.handle (`restore`: its row persisted by describe() and held again
    by Manifest.restore) or the wrapper's own child as Run.run records its workload (`takeover`: Run.restored_manifest)
    carries the cgroup read after its pidfd; the process then moves to a sibling cgroup (`sibling`), its cgroup read
    finds it gone (`gone`: /proc/<pid>/cgroup ENOENT) or stays (`control`), and the row is held again and cleaned up.
    (meets, detail): the row carried that cgroup, and a changed or gone one is Refused (no pidfd, never signalled)."""
    import argparse
    import wrapper
    case = _Sweep(root, 'reap_pass')
    pid = case.pids[0]
    scope = '/' + case.groups[pid]
    g = _guardian(test, root, lifecycle.Manifest({}))
    item = {'kind': 'process', 'pid': pid, 'start': '41', 'role': 'member', 'group': 'release'}
    reply, described, carried = {'ok': True}, None, scope
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        stack.enter_context(mock.patch.object(g, 'persist_soon', lambda: True))
        if entry == 'restore':
            reply = g.handle({'op': 'register', 'item': item}, [])
            described = g.manifest.describe()
            carried = (described['processes'] or [{}])[0].get('cgroup')
            g.manifest.close()
        if mode == 'sibling':
            case.groups[pid] = case.scopes[1]
        elif mode == 'gone':
            case.plan[('process cgroup', pid)] = [errno.ENOENT]
        if entry == 'restore':
            m = lifecycle.Manifest.restore({}, described)
        else:
            state = root / 'takeover'
            state.mkdir()
            (state / 'manifest.json').write_text(json.dumps({'manifest': {'processes': [], 'protected': [],
                                                                          'protected_paths': {}}}))
            run = wrapper.Run.__new__(wrapper.Run)
            run.state, run.real_env, run.child, run.out, run.guardian_fd = state, {}, mock.Mock(pid=pid), root, None
            run.rec = {'work_scope': {}, 'workload': {'pid': pid, 'start': '41', 'cgroup': scope}}
            run.a = argparse.Namespace(barrier=None)
            m = run.restored_manifest()
        rows = [dict(row) for row in m.processes if row['pid'] == pid]
        proof = m.cleanup(time.monotonic() + 0.08)
        m.close()
    held = [row.get('fd') is not None for row in rows]
    signalled = [sig for sent, sig in case.sent if sent == pid]
    want = [mode == 'control']
    meets = reply.get('ok') is True and carried == scope and held == want and (mode == 'control' or not signalled)
    return meets, {'reply': reply, 'carried': carried, 'rows': rows, 'held': held, 'signalled': signalled,
                   'problems': proof.get('problems')}


def _qn1_run_child(test, root, mode):
    """Q-N1 and Q-N1b through wrapper.Run.run, every outside call faked (no unit, no gate process, no guardian): the
    gate's child is placed in its scope; it stays there (`control`, then a cancel while it runs) or is in a sibling
    cgroup when Run.run holds it (`sibling`). (meets, detail): the control is held only as Verified in its scope (its
    record's cgroup the one read after the pidfd, the cancel's SIGTERM through it); the sibling is never held,
    registered, released from its gate or signalled, and the run fails by name."""
    import argparse
    import wrapper
    case = _Sweep(root, 'reap_pass')
    pid = case.pids[0]
    scope = '/' + case.groups[pid]
    events, registered, said, sends = [], [], [], []
    run = wrapper.Run.__new__(wrapper.Run)

    class Child:
        def __init__(self):
            self.pid = pid

        def wait(self, timeout=None):
            if mode == 'control' and run.stop['signal'] is None:
                run.cancel(signal.SIGTERM, None)  # the wrapper is cancelled while its workload runs
            return 0

    class Gate:
        def __init__(self, argv, unit, max_s, **kw):
            self.child, self.cgroup = Child(), scope
            if mode == 'sibling':
                case.groups[pid] = case.scopes[1]  # moved before Run.run holds it

        def release(self):
            events.append('release')

        def abort(self):
            events.append('abort')
    run.rec, run.a, run.out, run.exec_id, run.scope_max_s = {'cpu_isolation': {}}, argparse.Namespace(cpus=None), root, \
        'pk1f2b', 60
    run.stop, run.child, run.child_fd, run.guardian_fd = {'signal': None, 'at': None, 'killed': False}, None, None, None
    run.held, run.say = mock.Mock(close=lambda: []), said.append
    real_send = lifecycle.send

    def send(held, sig):
        sends.append((type(held).__name__, sig))
        return real_send(held, sig)
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        for target, key, value in (
                (wrapper.signal, 'signal', lambda *a: None), (wrapper.lifecycle, 'Scoped', Gate),
                (wrapper.lifecycle, 'send', send),
                (wrapper, 'identity', lambda p: {'pid': p, 'start': '41', 'boot_id': 'pk1f2b', 'cgroup': ''}),
                (wrapper, 'observe_cpus', lambda cpus: {}), (wrapper.Run, 'workload_env', lambda self: {}),
                (wrapper.Run, 'register', lambda self, item: registered.append(item) or True),
                (wrapper.Run, 'work_deadline', lambda self: time.monotonic() + 600),
                (wrapper.Run, 'guardian_alive', lambda self: True),
                (wrapper.Run, 'guardian_cleanup', lambda self, reason: {'ok': True, 'proof': {'ok': True}})):
            stack.enter_context(mock.patch.object(target, key, value))
        code, kw = run.run(['true'], lambda code, **kw: (code, kw))
    workload = run.rec.get('workload') or {}
    signalled = [sig for sent, sig in case.sent if sent == pid]
    if mode == 'control':
        meets = code == 0 and workload.get('cgroup') == scope and events == ['release'] \
            and [item['kind'] for item in registered] == ['scope', 'process'] and sends == [('Verified', signal.SIGTERM)] \
            and signalled == [signal.SIGTERM] and not case.fds
    else:
        meets = code == 1 and kw.get('reason') == 'registration_failed' and events == ['abort'] and not registered \
            and not signalled and not case.fds and any('not verified' in line for line in said) \
            and workload.get('cgroup') is None  # no cgroup read after a pidfd: none for the takeover to claim
    return meets, {'code': code, 'kw': kw, 'workload': workload, 'events': events, 'registered': registered,
                   'sends': sends, 'signalled': signalled, 'held': case.fds, 'said': said}


class Pk1F2bRulings(unittest.TestCase):
    """The lead's rulings on PK1 fix 2's stop (DC-PK1-LIFE Amendment 2 N1, N2): Q-N1, lifecycle.send refuses at run
    time anything verify did not make; Q-N1b, a process registration row and the wrapper's child row carry the cgroup
    read after their pidfd, so every held row is verified by pid, start AND cgroup; Q-N2, an answer before a stop that
    lacks ActiveState or SubState (both read by the decision) is not settled."""

    def setUp(self):
        self.root = low24._root(self)

    def test_pk1_f2b_qn1_send_refuses_a_raw_pidfd_an_int_none_and_a_refused(self):
        """Q-N1: send(raw pidfd | int | None | Refused) is refused ('not_held'): nothing polled, nothing signalled. A
        Verified that verify made for the same live member is signalled (the control)."""
        case = _Sweep(self.root, 'reap_pass')
        pid = case.pids[0]
        with contextlib.ExitStack() as stack:
            case.instrument(stack)
            raw = case.pidfd(pid)  # a pidfd of the live member, as os.pidfd_open returns it
            number = 7
            case.fds[number] = pid  # an int naming that member's descriptor
            refused = lifecycle.verify(lifecycle.Claim(pid, '41', '/elsewhere'), 'pk1f2b refused claim')
            self.assertIsInstance(refused, lifecycle.Refused)
            for label, held in (('raw pidfd', raw), ('int', number), ('None', None), ('Refused', refused)):
                with self.subTest(given=label):
                    del case.sent[:], case.polled[:]  # each given on its own
                    result = lifecycle.send(held, signal.SIGTERM)
                    self.assertEqual((result, case.sent, case.polled), ('not_held', [], []),
                                     f'send accepted a {label} that verify did not make')
            verified = lifecycle.verify(lifecycle.Claim(pid, '41', '/' + case.groups[pid]), 'pk1f2b control')
            self.assertIsInstance(verified, lifecycle.Verified)
            del case.sent[:], case.polled[:]
            self.assertEqual(lifecycle.send(verified, signal.SIGTERM), 'signalled')
            self.assertEqual(case.sent, [(pid, signal.SIGTERM)])
            self.assertEqual(lifecycle.release_fds([verified, raw], 'pidfd close', 'pk1f2b'), [])

    def test_pk1_f2b_qn1b_a_process_row_carries_its_cgroup_and_a_changed_or_gone_one_is_refused(self):
        """Q-N1b: Manifest.register (through Guardian.handle) of a process records the cgroup read after its pidfd,
        and Manifest.restore and the wrapper's takeover verify the row by pid, start AND that cgroup: a sibling cgroup
        or a gone one is Refused (no pidfd, no signal); the control is held."""
        for entry in ('restore', 'takeover'):
            for mode in ('sibling', 'gone', 'control'):
                with self.subTest(entry=entry, cell=mode):
                    root = self.root / f'qn1b-{entry}-{mode}'
                    root.mkdir()
                    meets, detail = _qn1b_row(self, root, entry, mode)
                    self.assertTrue(meets, json.dumps(detail, default=str)[:3000])

    def test_pk1_f2b_qn1_qn1b_run_holds_its_child_only_verified_in_its_scope(self):
        """Q-N1 and Q-N1b at wrapper.Run.run: the workload child is held through verify (pid, start and its scope),
        its record's cgroup is the one read after its pidfd (the takeover's claim), and the cancel's SIGTERM goes
        through that Verified; a child in a sibling cgroup is never held, registered or released from its gate."""
        for mode in ('control', 'sibling'):
            with self.subTest(cell=mode):
                root = self.root / f'qn1-run-{mode}'
                root.mkdir()
                meets, detail = _qn1_run_child(self, root, mode)
                self.assertTrue(meets, json.dumps(detail, default=str)[:3000])

    def test_pk1_f2b_qn2_an_answer_without_active_or_sub_state_before_a_stop_leaves_it_unproven(self):
        """Q-N2: the teardown's (Guardian.handle) and the cleanup's blocking stop of a registered unit whose answer
        before the stop printed no ActiveState, or no SubState, and whose invocation still runs after the stop: the
        answer is not settled, so the stop is proven only by an answer after it, and this one is not."""
        for path in ('group', 'cleanup'):
            for mode in ('missing-active', 'missing-sub'):
                with self.subTest(path=path, cell=mode):
                    root = self.root / f'qn2-{path}-{mode}'
                    root.mkdir()
                    meets, detail = _r2_stops(self, root, path, mode)
                    self.assertTrue(meets, json.dumps(detail, default=str)[:3000])


# ---- fix 3: DC-PK1-LIFE Amendment 3 (PK1 round 3, Codex half A and agy half B) -------------------------------------
# Each helper below is one of Codex's round-3 probe cells (pk1-review3-a-codex-evidence: deep.py, extra.py, run.py,
# phase.py), adapted only where an interface changed (listed in its docstring), driven through the entry point the
# finding names. It returns (meets, detail): meets is the reviewer's own oracle for that cell, computed from the
# faults and answers the cell injected, never from the product's code.

import locks  # noqa: E402  (scripts/product/m4measure, on the path through low24)
import wrapper  # noqa: E402


def _seq(text, *keys):
    """Codex's seq(): every key in str(text), in this order."""
    at = -1
    for key in keys:
        at = str(text).find(key, at + 1)
        if at < 0:
            return False
    return True


def _r3_fail(code):
    raise OSError(code, 'pk1f3-' + errno.errorcode[code])


def _r3_main_pid(test, root, mode):
    """deep.py main() (PK1-R-314): Guardian.handle registers a group unit whose first show prints MainPID empty or
    leaves it out. It is refused by name and never registered; no pidfd is left."""
    case = _Sweep(root, 'reap_pass')
    pid, host = case.outside, case.host
    case.groups[pid] = host
    case.states[host].update(MainPID=str(pid))
    if mode == 'empty':
        case.states[host]['MainPID'] = ''
    if mode == 'missing':
        del case.states[host]['MainPID']
    g = _guardian(test, root, lifecycle.Manifest({}))
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        stack.enter_context(mock.patch.object(g, 'persist_soon', lambda: True))
        reply = g.handle({'op': 'register', 'item': {'kind': 'unit', 'name': host, 'group': 'release',
                                                     'runtime_dir': 'private'}}, [])
        units = len(g.manifest.units)
        g.manifest.close()
    meets = not reply['ok'] and not units and not case.fds and 'MainPID' in reply.get('error', '')
    return meets, {'reply': reply, 'units': units, 'open': dict(case.fds)}


def _r3_answer(test, root, path, mode):
    """deep.py answer() (PK1-R-300, PK1-R-314, PK1-R-316): a registered unit (`group`: the teardown Guardian.handle
    drives; `cleanup`: a full cleanup) or a queued service (`queued`) whose first show leaves out `mode` (LoadState,
    InvocationID, SubState, ActiveState) while the unit is activating/auto-restart, or (`masked`) answers masked after
    the stop; a registered scope (`scope`) whose stop merges with a start (`merged`); a scope registered by name only
    (`intent`) whose first show exits 1 (`transient`). Codex's oracle: the proof is never ok; this test also asks the
    registration kept (never forgotten) and, for a missing field, the field named in the problems."""
    case = _Sweep(root, 'reap_pass')
    m, host = case.manifest, case.host
    m.scopes = []
    if path == 'queued':
        item = m.units.pop()
        item.update(role='descendant')
        m.scopes = [item]
    if path == 'scope':
        m.units, host = [], case.first
        m.scopes = [dict(role='outer', group='release', name=host, invocation_id='ours', cgroup='/' + host,
                         dev=case.tracked.ident[0], ino=case.tracked.ident[1])]
    if path == 'intent':
        m.units, host = [], case.first
        m.scopes = [dict(role='outer', group='release', name=host, cgroup=None, dev=None, ino=None)]
    (root / host / 'cgroup.events').write_text('populated 0\n')
    (root / host / 'cgroup.procs').write_text('')
    state = dict(LoadState='loaded', ActiveState='activating', SubState='auto-restart', InvocationID='ours',
                 MainPID='0', ControlGroup='/' + host, exit=0)
    case.states[host] = state.copy()
    trace = []

    def manager(argv, **kw):
        op = argv[2]
        trace.append(op)
        if op == 'show':
            n = trace.count('show')
            if mode in ('LoadState', 'InvocationID', 'SubState', 'ActiveState') and n == 1:
                case.states[host].pop(mode)
            if mode == 'masked' and n == 2:
                case.states[host]['LoadState'] = 'masked'
            if mode == 'masked' and n > 2:
                case.states[host] = dict(case.gone, MainPID='0')
            if mode == 'transient':
                case.states[host] = dict(case.gone, MainPID='0', exit=1 if n == 1 else 0)
            return _Sweep.manager(case, argv, **kw)
        if mode in ('SubState', 'ActiveState'):
            case.states[host] = dict(case.gone, MainPID='0')
        if mode == 'merged':
            case.states[host].update(ActiveState='active', SubState='running')
        return subprocess.CompletedProcess(argv, 0, '', '')
    case.manager = manager
    g = _guardian(test, root, m)
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        stack.enter_context(mock.patch.object(lifecycle, 'SCOPE_STOP_S', 0.25))
        proof = _teardown(g)[1] if path in ('group', 'scope', 'intent') else m.cleanup(time.monotonic() + 2)
    registered = len(m.units + m.scopes)
    meets = not proof['ok'] and registered == 1
    if mode in ('LoadState', 'InvocationID', 'SubState', 'ActiveState'):
        meets = meets and f'no {mode}' in ' '.join(proof['problems'])
    return meets, {'trace': trace, 'ok': proof['ok'], 'registered': registered, 'problems': proof['problems']}


def _r3_scope_actual(test, root, mode):
    """extra.py scope() (PK1-R-301): Guardian.handle registers a scope (role outer, group release) and the teardown
    stops it; the manager showed it deactivating, and the stop merges with a start job: it exits 0 (`merged`) or 1
    (`refused`) and the scope is active/running after it. The teardown is not ok, teardown.json says so, the scope
    stays registered, and the manager was asked again after the stop."""
    case = _Sweep(root, 'reap_pass')
    m = lifecycle.Manifest({})
    g = _guardian(test, root, m)
    h = case.first
    (root / h / 'cgroup.events').write_text('populated 0\n')
    (root / h / 'cgroup.procs').write_text('')
    case.states[h] = dict(exit=0, LoadState='loaded', ActiveState='deactivating', SubState='stop-sigterm',
                          InvocationID='ours', ControlGroup='/' + h, MainPID='0')
    calls = []

    def manager(argv, **kw):
        op = argv[2]
        calls.append(op)
        if op == 'show':
            return _Sweep.manager(case, argv, **kw)
        case.states[h].update(ActiveState='active', SubState='running')
        return subprocess.CompletedProcess(argv, 0 if mode == 'merged' else 1, '', '')
    case.manager = manager
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        stack.enter_context(mock.patch.object(g, 'persist_soon', lambda: True))
        reg = g.handle({'op': 'register', 'item': {'kind': 'scope', 'group': 'release', 'role': 'outer', 'name': h,
                                                   'cgroup': '/' + h}}, [])
        _ack, proof, _events = _teardown(g)
        record = json.loads((g.state / 'teardown.json').read_text())
    meets = reg['ok'] and not proof['ok'] and not record['ok'] and bool(m.scopes) and calls[-1:] == ['show'] \
        and 'stop' in calls
    return meets, {'reg': reg, 'calls': calls, 'registered': len(m.scopes), 'persisted': record['ok'],
                   'problems': proof['problems']}


def _r3_wrap(test, root, mode):
    """deep.py / extra.py wrap() (PK1-R-302): Wrap.run with a SIGTERM pending before the gate's release, every system
    call faked (no unit, no process, no signal). `valid`: the scope identity and the leader verify, so the pending
    signal is forwarded (`kill`). `cg-id`: the scope's cgroup identity read fails EMFILE; `start`: the leader's start
    read fails EIO (both abort the gate); `moved`: the leader's cgroup is a sibling at its hold; `leader-open`: the
    leader's pidfd open fails EMFILE; `gone-load` / `missing-load`: the scope's show answers LoadState not-found or
    leaves it out (deep.log 55, extra.log 8). None of those six forwards anything. Adaptation: the fakes print the cgroup
    `verify` reads for the leader (process_cgroup) and the leader's fdinfo; Wrap.run sets its own forward right."""
    events, said, shows = [], [], []
    w = prepare_wrap.Wrap.__new__(prepare_wrap.Wrap)
    w.out, w.env, w.unit, w.exec_id = root, {}, 'hoh-m4-prepare-r3.scope', 'r3'
    w.ls = locks.LockSet.fixture(root / 'locks')
    cg = '/' + w.unit
    w.argv, w.pending, w.rec, w.root, w.say = ['stub'], [(signal.SIGTERM, 1)], {'signals': []}, None, said.append
    w.forward_grace, w.kill_grace, w.lock_fd = 0, 0, -1
    w.scope_argv = lambda: []
    w.take_lock = lambda: setattr(w, 'lock_fd', 71)
    (root / 'out').mkdir()
    w.out = root / 'out'

    def close(fd):
        assert fd in (71, 72, 73, 74, 75), fd
        events.append(['close', fd])

    def show(unit, env):
        row = dict(Id=unit, ControlGroup=cg, InvocationID='ours', LoadState='loaded', exit=0)
        if mode == 'gone-load':
            row.update(LoadState='not-found')
        if mode == 'missing-load':
            row.pop('LoadState')
        shows.append(row)
        return row

    def manager(args, env):
        events.append('kill')
        return {'exit': 0}

    def write(fd, data):
        events.append('write')
        return len(data)

    def ident(path):
        if mode == 'cg-id':
            events.append('identity EMFILE')
            _r3_fail(errno.EMFILE)
        return 1, 2

    def start(pid):
        if mode == 'start':
            events.append('stat EIO')
            _r3_fail(errno.EIO)
        return '41'

    class Gate(proc.Gated):
        def __init__(self, *a, **kw):
            self.child = mock.Mock(pid=5000001, poll=lambda: None, wait=lambda **a: 0)
            self.w = 74

        def abort(self):
            events.append('abort')
            super().abort()

    def member(pid):
        events.append('read member')
        return cg if mode != 'moved' or events.count('read member') == 1 else '/sibling'

    def leaderfd(pid, start):
        if mode == 'leader-open':
            events.append('pidfd EMFILE')
            _r3_fail(errno.EMFILE)
        return 72

    real_text = Path.read_text

    def text(path, *a, **kw):
        if str(path) == '/proc/self/fdinfo/72':
            return 'Pid:\t5000001\n'
        return real_text(path, *a, **kw)
    with contextlib.ExitStack() as stack:
        for obj, key, value in ((prepare_wrap.disk, 'on_disk', lambda _p: True),
                                (prepare_wrap, 'loaded_scopes', lambda *a: []), (signal, 'signal', lambda *a: None),
                                (prepare_wrap, 'Gated', Gate), (prepare_wrap, 'process_cgroup', member),
                                (prepare_wrap, 'show', show), (lifecycle, 'cgroup_id', ident),
                                (prepare_wrap, 'start_time', start), (os, 'getpgid', lambda pid: 1),
                                (lifecycle, 'pidfd_for', leaderfd), (prepare_wrap, 'ids', lambda p: {}),
                                (prepare_wrap, 'reap_pass', lambda *a: {'ok': True, 'problems': [], 'processes': []}),
                                (prepare_wrap, 'append_jsonl', lambda *a: None), (prepare_wrap, 'systemctl', manager),
                                (os, 'close', close), (os, 'write', write), (Path, 'read_text', text)):
            stack.enter_context(mock.patch.object(obj, key, value))
        try:
            rc = w.run()
        except Exception as exc:  # noqa: BLE001 -- the cell records what escaped
            rc = f'escaped {exc!r}'
    rec = json.loads((w.out / 'wrapper.json').read_text())
    forwarded = 'kill' in events
    meets = forwarded == (mode == 'valid') and isinstance(rc, int) and 'reap' in rec and ['close', 71] in events
    return meets, {'rc': rc, 'events': events, 'said': said, 'signals': rec['signals']}


def _r3_takeover(test, root, mode):
    """deep.py takeover() (PK1-R-308): the wrapper's own cleanup (Run.own_cleanup, its guardian dead) restores a
    persisted manifest whose first process row is valid and whose tail is not: a scope row that is null
    (`bad-tail`) or a second process row whose pid is beyond any process (`overflow`). The manifest is refused WHOLE
    before any row is held: no pidfd is left, nothing is signalled, the pass is not ok."""
    case = _Sweep(root, 'reap_pass')
    p = case.pids[0]
    row = dict(pid=p, start='41', role='member', cgroup='/' + case.first, group='release')
    data = dict(processes=[row], protected_paths={})
    if mode == 'bad-tail':
        data.update(scopes=[None])
    if mode == 'overflow':
        data['processes'].append(dict(row, pid=2 ** 80))
    if mode == 'legacy-live':  # deep.log 21: a legacy row (no cgroup) of a live process, held again by the restore
        row.pop('cgroup')
    w = wrapper.Run.__new__(wrapper.Run)
    w.real_env, w.state, w.out, w.rec, w.a = {}, root, root, {'workload': {}}, mock.Mock(barrier=None)
    w.guardian_alive, w.deadlines, w.say = (lambda: False), {'proof_s': 0.12}, (lambda *a: None)
    (root / 'manifest.json').write_text(json.dumps(dict(manifest=data)))

    def pidfd(pid):
        if pid > 2 ** 31 - 1:
            raise OverflowError('Python int too large to convert to C int')
        return case.pidfd(pid)

    def stop_after_first_pass(seconds):
        if seconds == 0.5:
            raise RuntimeError('next pass')
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        stack.enter_context(mock.patch.object(os, 'pidfd_open', pidfd))
        stack.enter_context(mock.patch.object(time, 'sleep', stop_after_first_pass))
        try:
            result = w.own_cleanup('guardian_died')
        except RuntimeError:
            result = json.loads((root / 'wrapper-cleanup-failed.json').read_text())
    meets = not case.sent and not case.fds and result['ok'] is False
    return meets, {'ok': result['ok'], 'open': dict(case.fds), 'sent': case.sent, 'problems': result['problems']}


def _r3_cgroup_decode(test, root):
    """extra.py bad_cg_text() (PK1-R-308): Guardian.handle registers a process whose /proc/<pid>/cgroup does not decode
    (a UnicodeDecodeError, not an OSError): refused by name, its pidfd released, nothing escapes."""
    case = _Sweep(root, 'reap_pass')
    pid = case.pids[0]
    g = _guardian(test, root, lifecycle.Manifest({}))
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        read = Path.read_text

        def text(path, *args, **kw):
            if str(path) == f'/proc/{pid}/cgroup':
                return b'0::/invalid-\xff'.decode('utf8')
            return read(path, *args, **kw)
        stack.enter_context(mock.patch.object(Path, 'read_text', text))
        stack.enter_context(mock.patch.object(g, 'persist_soon', lambda: True))
        try:
            reply = g.handle({'op': 'register', 'item': {'kind': 'process', 'pid': pid, 'start': '41'}}, [])
        except Exception as exc:  # noqa: BLE001 -- the cell records what escaped
            reply = {'escaped': repr(exc)}
        g.manifest.close()
    meets = not case.fds and reply.get('ok') is False and 'process cgroup' in reply.get('error', '')
    return meets, {'reply': reply, 'open': dict(case.fds)}


def _r3_copies(test, root):
    """deep.py verify() (PK1-R-317, DC-PK1-LIFE P7): a held member's Verified copied (copy, deepcopy, pickle), made
    by a subclass or directly: each refused (TypeError) at its making; its dup (held_again) is held. Then the held
    descriptor is closed and its number reused for another process: send refuses the stale Verified ('not_held'), so
    no signal reaches the other process."""
    import copy
    import pickle
    case = _Sweep(root, 'reap_pass')
    pid = case.pids[0]
    held = case.held(pid)
    out, refused = {}, {}
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        dup = lifecycle.held_again(held)
        out['dup'] = lifecycle.send(dup, signal.SIGTERM)
        makers = {'copy': lambda: copy.copy(held), 'deep': lambda: copy.deepcopy(held),
                  'pickle': lambda: pickle.loads(pickle.dumps(held)),
                  'direct': lambda: lifecycle.Verified(int(held), held.claim, held.cgroup)}

        def subclass():
            class D(lifecycle.Verified):
                pass
            return D(int(held), held.claim, held.cgroup)
        makers['subclass'] = subclass
        for name, make in makers.items():
            try:
                made = make()
            except TypeError as exc:
                refused[name] = str(exc)
            else:
                out[name] = lifecycle.send(made, signal.SIGTERM)
        out['arithmetic'] = lifecycle.send(held + 0, signal.SIGTERM)
        out['raw'] = lifecycle.send(int(held), signal.SIGTERM)
        os.close(held)  # the fake's close: the number is free
        case.fds[int(held)] = case.outside  # and reused for another process
        out['stale'] = lifecycle.send(held, signal.SIGTERM)
        os.close(dup)
    meets = not any(p == case.outside for p, _sig in case.sent) and set(refused) == set(makers) \
        and out['stale'] == 'not_held' and out['dup'] == 'signalled'
    return meets, {'results': out, 'refused': sorted(refused), 'sent': case.sent}


def _r3_run_cancel(test, root, mode, log=None):
    """run.py run() (PK1-R-306): Run.run with a cancel (SIGTERM) arriving while the workload child is being verified
    (`early`: inside its cgroup read, before the Verified exists) or once the run waits (`normal`). The cancel is never
    left pending at the gate's release: either it reaches the verified child through send, or the gate is aborted and
    the workload never released.

    Fix 4 (DC-PK1-LIFE P10, PK1-R-450): given a list `log`, the fakes write every stage they see into it in order (each
    handler installed or restored, each registration, the gate's release, the wait, the guardian's cleanup, each
    descriptor's close by what it holds: `slot lock`, `measure lock`, `guardian pidfd`, `pidfd <pid>`, a failed one
    marked with its errno, and the terminal record `finish <rc> <result> <reason>`)."""
    case = _Sweep(root, 'reap_pass')
    pid, cg = case.pids[0], '/' + case.first
    r = wrapper.Run.__new__(wrapper.Run)
    r.rec, r.out, r.a, r.scope_max_s, r.exec_id = {'cpu_isolation': {}}, root, mock.Mock(cpus=None), 60, 'pk1r3a'
    r.child_fd, r.stop = None, {'signal': None, 'at': None, 'killed': False}
    r.held = locks.Held(case.pidfd(case.outside), case.pidfd(case.outside), [])
    r.guardian_fd = case.pidfd(case.pids[1])
    events = []
    labels = {r.held.slot_fd: 'slot lock', r.held.measure_fd: 'measure lock', r.guardian_fd: 'guardian pidfd'}

    def note(entry):
        if log is not None:
            log.append(entry)
    r.workload_env, r.say = (lambda: {}), events.append
    r.register = lambda item: note(f'register {item["kind"]}') or events.append(item['kind']) or True
    r.work_deadline = lambda: time.monotonic() + 60
    r.guardian_alive = lambda: True
    r.guardian_cleanup = lambda reason: note(f'guardian cleanup {reason}') or {'ok': True, 'proof': {'ok': True}}

    def cancel():
        events.append(['cancel-moment', type(r.child_fd).__name__])
        r.cancel(signal.SIGTERM, None)

    def wait(**kw):
        events.append('wait')
        note('wait')
        if mode == 'normal':
            cancel()
        return 0

    def rpc(p):
        if mode == 'early':
            cancel()
        return proc.process_cgroup(p)
    gate = mock.Mock(child=mock.Mock(pid=pid, wait=wait), cgroup=cg,
                     release=lambda: note('release') or events.append('release'),
                     abort=lambda: note('abort') or events.append('abort'))
    if mode == 'locks':  # run.py run('locks') (PK1-R-307): the first lock's close fails EINTR
        case.plan[('pidfd close', case.outside)] = [errno.EINTR]
    if mode == 'pidfd':  # run.py run('pidfd'): both pidfds of the run fail their close
        case.plan = {('pidfd close', pid): [errno.EIO], ('pidfd close', case.pids[1]): [errno.EINTR]}

    def finish(rc, **kw):
        events.append(['finish', rc, kw])
        note(f'finish {rc} {kw.get("result")} {kw.get("reason")}')
        return rc
    installed = {}

    def handler(sig, fn):
        old = installed.get(int(sig))
        installed[int(sig)] = fn
        note(f'handler {signal.Signals(sig).name} ' + ('restore' if fn in (None, signal.SIG_DFL, signal.SIG_IGN)
                                                        else 'install'))
        return old
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        for obj, key, value in ((lifecycle, 'Scoped', lambda *a, **kw: gate), (signal, 'signal', lambda *a: None),
                                (wrapper, 'identity', lambda p: {'pid': p, 'start': '41', 'cgroup': cg}),
                                (lifecycle, 'process_cgroup', rpc), (wrapper, 'observe_cpus', lambda x: {})):
            stack.enter_context(mock.patch.object(obj, key, value))
        if log is not None:
            stack.enter_context(mock.patch.object(signal, 'signal', handler))
            real_close = os.close

            def close(fd):
                label = labels.get(fd) or (f'pidfd {case.fds[fd]}' if fd in case.fds else None)
                try:
                    real_close(fd)
                except OSError as exc:
                    if label:
                        note(f'close {label} failed {errno.errorcode[exc.errno]}')
                    raise
                if label:
                    note(f'close {label}')
            stack.enter_context(mock.patch.object(os, 'close', close))
        try:
            rc = r.run(['stub'], finish)
        except Exception as exc:  # noqa: BLE001 -- the cell records what escaped
            rc = f'escaped {exc!r}'
    meets = not case.fds and isinstance(rc, int) and (case.sent == [(pid, signal.SIGTERM)] or 'release' not in events)
    if mode in ('locks', 'pidfd'):  # PK1-R-307: every holding released, each fault named, the terminal record written
        text = json.dumps(events, default=str)
        meets = not case.fds and isinstance(rc, int) and any(e[0] == 'finish' for e in events if isinstance(e, list)) \
            and all(code in text for _step, _subject, code in case.fired) and rc != 0
    return meets, {'rc': rc, 'sent': case.sent, 'events': events, 'open': dict(case.fds), 'fired': case.fired,
                   'locks': [r.held.slot_fd, r.held.measure_fd]}


class Pk1F3Answers(unittest.TestCase):
    """DC-PK1-LIFE Amendment 3 P1, P2 (PK1-R-300, PK1-R-301, PK1-R-314; Codex deep.log 3-4, 5-12, 15-19, extra.log
    14-15): a manager answer is a TYPE. A first show without a field the stop decision reads (LoadState, InvocationID,
    ActiveState, SubState, MainPID) is a Fault entered at once; a later answer never removes it; the object stays
    registered and the proof is not ok. A scope's stop is proven only by ONE answer after it (no before=None
    shortcut). Each cell is driven through Guardian.handle (register, teardown) or Manifest.cleanup."""

    def setUp(self):
        self.root = low24._root(self)

    def cells(self, run, cases):
        for case in cases:
            with self.subTest(cell=case):
                root = self.root / '-'.join(map(str, case))
                root.mkdir()
                meets, detail = run(self, root, *case)
                self.assertTrue(meets, detail)

    def test_pk1_r300_a_first_show_without_load_state_or_invocation_id_is_a_fault_the_unit_stays_registered(self):
        """PK1-R-300 (deep.log 5-6, 9-10): the unit is activating/auto-restart and its first show leaves out
        LoadState or InvocationID: before fix 3 ours_to_stop read the missing field as not ours, no fault was entered,
        the proof was ok and the guardian forgot the registration."""
        self.cells(_r3_answer, [(path, mode) for path in ('group', 'cleanup') for mode in ('LoadState', 'InvocationID')])

    def test_pk1_r314_a_first_show_without_active_or_sub_state_stays_a_fault_after_a_gone_answer(self):
        """PK1-R-314 (deep.log 7-8, 11-12, 15-16): the first show leaves out ActiveState or SubState, the unit is
        then stopped and read back not-found: before fix 3 the gone answer proved the stop and the first answer's
        missing field left no fault."""
        self.cells(_r3_answer, [(path, mode) for path in ('group', 'cleanup', 'queued')
                                for mode in ('SubState', 'ActiveState')])

    def test_pk1_r314_a_masked_answer_after_a_queued_stop_stays_a_fault(self):
        """PK1-R-314 (deep.log 17): a queued service read back masked after its stop, then not-found: the masked
        answer (neither loaded nor not-found) is a fault a later gone answer never removes."""
        self.cells(_r3_answer, [('queued', 'masked')])

    def test_pk1_r314_a_name_only_scopes_refused_first_show_stays_its_fault(self):
        """PK1-R-314 (deep.log 19): a scope registered by name only, its first show exits 1 and a later one answers
        not-found: the refused answer is its fault at once, never overwritten."""
        self.cells(_r3_answer, [('intent', 'transient')])

    def test_pk1_r301_a_scope_stop_is_proven_only_by_one_answer_after_it(self):
        """PK1-R-301 (deep.log 18, extra.log 14-15): a registered scope whose blocking stop exited 0 while a merged
        start left it active/running: before fix 3 stop_proven(before=None) proved it with no read after the stop,
        teardown.json said ok and the guardian forgot the scope."""
        self.cells(_r3_answer, [('scope', 'merged')])
        self.cells(_r3_scope_actual, [('merged',), ('refused',)])

    def test_pk1_r314_a_main_pid_missing_or_empty_refuses_the_group_unit_registration(self):
        """PK1-R-314 (deep.log 3-4): a group unit's first show prints MainPID empty or leaves it out: before fix 3 it
        read as 0 (no main process) and the unit was registered."""
        self.cells(_r3_main_pid, [('empty',), ('missing',)])

    def test_pk1_p1_an_answer_is_made_only_by_answer_and_a_field_outside_its_need_raises(self):
        """P1 (helper level, beside the entry-point cells above): `answer` returns an Answer or a Fault; an Answer
        read outside its need raises AnswerMisuse, never None or 0; MainPID that is not an int (or 0 where a main
        process is needed) and an InvocationID that is not one word are Faults; an Answer is not constructed directly."""
        raw = {'exit': 0, 'LoadState': 'loaded', 'ActiveState': 'active', 'SubState': 'running',
               'InvocationID': 'ours', 'MainPID': '0', 'ControlGroup': '/x.scope'}
        got = lifecycle.answer('show', raw, None, ('load_state',))
        self.assertIsInstance(got, lifecycle.Answer)
        self.assertEqual(got.load_state, 'loaded')
        for field in ('active_state', 'sub_state', 'invocation_id', 'main_pid', 'control_group'):
            with self.subTest(outside=field), self.assertRaises(lifecycle.AnswerMisuse):
                getattr(got, field)
        for need, value, why in ((('main_pid',), {'MainPID': '0'}, 'MainPID'),
                                 (('main_pid0',), {'MainPID': '-1'}, 'MainPID'),
                                 (('main_pid0',), {'MainPID': ''}, 'no MainPID'),
                                 (('invocation_id',), {'InvocationID': 'a b'}, 'InvocationID'),
                                 (('load_state',), {'exit': 1}, 'exit 1')):
            with self.subTest(need=need, value=value):
                fault = lifecycle.answer('show', dict(raw, **value), None, need)
                self.assertIsInstance(fault, lifecycle.Fault)
                self.assertIn(why, fault.what)
        self.assertEqual(lifecycle.answer('show', raw, None, ('main_pid0',)).main_pid, 0)
        with self.assertRaises(TypeError):
            lifecycle.Answer(object(), 'show', raw, frozenset())
        with self.assertRaises(TypeError):
            lifecycle.ours_to_stop({'invocation_id': 'ours'}, raw)

    def test_pk1_p2_stop_proven_has_no_shortcut_without_an_answer_and_forget_takes_a_proven(self):
        """P2 (R-301): stop_proven takes an Answer or a Fault before the stop, never None (TypeError); a Fault, or an
        unsettled Answer, is proven only by the answer after the stop; forget_proven takes only a Proven."""
        record = {'invocation_id': 'ours'}
        stopped = {'exit': 0}
        merged = ({'exit': 0, 'LoadState': 'loaded', 'ActiveState': 'active', 'SubState': 'running',
                   'InvocationID': 'ours'}, None)
        with self.assertRaises(TypeError):
            lifecycle.stop_proven(record, None, stopped, lambda: merged)
        reads = []
        verdict = lifecycle.stop_proven(record, lifecycle.NOT_ASKED, stopped, lambda: reads.append(1) or merged)
        self.assertIsInstance(verdict, lifecycle.Fault)
        self.assertEqual(reads, [1], 'one answer after the stop decides')
        m = lifecycle.Manifest({})
        for proven in (None, verdict, {'ok': True}):
            with self.subTest(proven=proven), self.assertRaises(TypeError):
                m.forget_proven('release', proven)


class Pk1F3Forward(unittest.TestCase):
    """DC-PK1-LIFE Amendment 3 P3 (PK1-R-302, PK1-R-306; Codex deep.log 50-55, extra.log 6-8, run.log 1-2): the
    forward right is one object, made only after the leader is Verified and the scope identity matched; a gate fault
    leaves no right, so a pending signal is never forwarded on an identity that was not verified. A cancel that
    arrives while the workload child is being verified is never left pending at the gate's release."""

    def setUp(self):
        self.root = low24._root(self)

    def test_pk1_r302_a_signal_is_forwarded_only_with_the_forward_right(self):
        for mode in ('valid', 'cg-id', 'start', 'moved', 'leader-open', 'gone-load', 'missing-load'):
            with self.subTest(mode=mode):
                root = self.root / mode
                root.mkdir()
                meets, detail = _r3_wrap(self, root, mode)
                self.assertTrue(meets, detail)

    def test_pk1_r306_a_cancel_during_the_childs_verify_is_never_pending_at_the_release(self):
        for mode in ('early', 'normal'):
            with self.subTest(mode=mode):
                root = self.root / mode
                root.mkdir()
                meets, detail = _r3_run_cancel(self, root, mode)
                self.assertTrue(meets, detail)


class Pk1F3Records(unittest.TestCase):
    """DC-PK1-LIFE Amendment 3 P6 (PK1-R-308; Codex deep.log 23-24, extra.log 13): a persisted manifest is validated
    whole before the first pidfd is opened, and a cgroup text that does not decode is an unchecked read whose pidfd is
    released. Driven through Run.own_cleanup and Guardian.handle."""

    def setUp(self):
        self.root = low24._root(self)

    def test_pk1_r308_a_damaged_manifest_tail_is_refused_before_any_row_is_held(self):
        for mode in ('bad-tail', 'overflow'):
            with self.subTest(mode=mode):
                root = self.root / mode
                root.mkdir()
                meets, detail = _r3_takeover(self, root, mode)
                self.assertTrue(meets, detail)

    def test_pk1_r308_p4_the_restored_manifests_pidfds_are_released_when_the_wrapper_cleanup_is_left(self):
        """PK1-R-308, DC-PK1-LIFE P4 (Codex deep.log 21, `205-legacy-live`): the wrapper's own cleanup restores a legacy
        row of a live process (its pidfd held again), the pass is unproven, and the cleanup is left by an error between
        passes. The restored manifest is a hold of the cleanup's exit: its pidfd is released on that exit too (no pidfd
        is left), nothing is signalled, and no ok is claimed."""
        root = self.root / 'legacy-live'
        root.mkdir()
        meets, detail = _r3_takeover(self, root, 'legacy-live')
        self.assertTrue(meets, detail)

    def test_pk1_r308_a_cgroup_that_does_not_decode_refuses_the_registration_and_releases_its_pidfd(self):
        meets, detail = _r3_cgroup_decode(self, self.root)
        self.assertTrue(meets, detail)


class Pk1F3Copies(unittest.TestCase):
    """DC-PK1-LIFE Amendment 3 P7 (PK1-R-317; Codex deep.log 26): a Verified is not made by copying, pickling,
    subclassing or direct construction, and send re-checks that the held descriptor still names its process."""

    def test_pk1_r317_a_verified_is_not_copied_and_send_refuses_a_stale_descriptor(self):
        meets, detail = _r3_copies(self, low24._root(self))
        self.assertTrue(meets, detail)


# -- fix 3 stage 2: DC-PK1-LIFE Amendment 3 P4 (one Exit per entry point) and P5 (one sequence per entry point) ---------
import phases  # noqa: E402  (scripts/product/m4measure, on the path through low24)


def _r3_seq(text, *keys):
    """Each of `keys` in `text`, in that order (Codex's `seq`)."""
    at = -1
    for key in keys:
        at = str(text).find(key, at + 1)
        if at < 0:
            return False
    return True


R3_PHASE_IDENTITY = ('gone', 'moved', 'second-stat', 'start', 'open', 'verify-close', 'cg-error', 'truncated')


def _r3_phase(test, root, mode, log=None):
    """phase.py case() (PK1-R-303, PK1-R-304, PK1-R-305; Codex phase.log 1-156): run_phase with synthetic cgroups,
    /proc, gate, guardian and signal dispatch. Oracle (Codex's, plus P4's handler restore): an int rc, the phase record
    written, no fake pidfd left, no signal to another pid, every injected errno (ENOENT aside) in the record or what was
    said, SIGTERM to the leader on a timeout or a cancel, nothing sent to a leader whose identity failed, and no signal
    handler of the phase left installed. The stale cells then call the phase's old handler with the released number
    reused by another process: nothing is sent to it. Adaptation: none (the fakes are Codex's).

    Fix 4 (DC-PK1-LIFE P10, PK1-R-450): given a list `log`, the fakes write every stage they see into it in the order
    they see it (the guardian requests, the gate's release and abort, the waits, each publish of the phase record, each
    handler installed or restored, each signal with its target, cgroup.kill, each scope readback with its answer, each
    pidfd close), a failed one marked with its errno; `notice` makes the guardian refuse the phase_timeout notice."""
    case = _Sweep(root, 'reap_pass')
    pid = case.pids[0]
    cg = '/' + case.first
    events, said, handlers, hits = log if log is not None else [], [], {}, []
    if mode == 'moved':
        case.groups[pid] = case.scopes[1]
    if mode in ('gone', 'second-stat', 'verify-close', 'cg-error', 'open'):
        step, code = {'gone': ('process stat', errno.ENOENT), 'second-stat': ('process stat', errno.EIO),
                      'verify-close': ('process cgroup', errno.EACCES), 'cg-error': ('process cgroup', errno.EIO),
                      'open': ('pidfd open', errno.EMFILE)}[mode]
        case.plan[step, pid] = ([None] if step == 'process stat' else []) + [code]
    if mode in ('verify-close', 'close', 'timeout-close', 'reject-close', 'residue-close'):
        case.plan['pidfd close', pid] = [errno.EINTR]
    if mode in ('start', 'pass-unreadable'):
        case.plan['process stat', pid] = [errno.EACCES]
    if mode == 'ident':
        case.plan['identity stat', case.first] = [errno.EIO]
    if mode == 'signal-error':
        case.plan['signal', pid] = [errno.EIO]

    def handler(sig, fn):
        old = handlers.get(sig)
        handlers[sig] = fn
        if log is not None:
            log.append(f'handler {signal.Signals(sig).name} '
                       + ('restore' if fn in (None, signal.SIG_DFL, signal.SIG_IGN) else 'install'))
        return old

    def rpc(request):
        events.append(request['op'])
        if mode == 'notice' and request['op'] == 'phase_timeout':
            events.append('phase_timeout refused')
            raise phases.client.GuardianError('pk1f4-notice refused')
        return {'ok': not (mode.startswith('reject') and request['op'] == 'register')}

    def boom(code):
        hits.append(errno.errorcode[code])
        raise OSError(code, 'phase-' + errno.errorcode[code])

    def release():
        events.append('release')
        if mode == 'release':
            boom(errno.EIO)
    gate = mock.Mock(cgroup=cg, child=mock.Mock(pid=pid, wait=lambda **kw: log is not None and log.append('child wait')
                                                or 0), abort=lambda: events.append('abort'), release=release)

    def wait(child, deadline):
        events.append('wait')
        if mode in ('term', 'hup'):
            sig = signal.SIGTERM if mode == 'term' else signal.SIGHUP
            handlers[sig](sig, None)
            return -15, deadline - 0.9, False
        if mode in ('success', 'close', 'pass-unreadable', 'residue', 'residue-close'):
            return 0, deadline - 0.9, False
        return None, deadline + 0.25, True
    if mode in ('success', 'close', 'pass-unreadable', 'term', 'hup'):
        (root / case.first / 'cgroup.events').write_text('populated 0\n')
    dest = root / 'm4/phases/measure.json'
    real_replace = os.replace

    def replace(src, dst):
        if Path(dst) == dest:
            events.append('publish')
            if mode == 'publish' and not hits:
                boom(errno.EIO)
        return real_replace(src, dst)
    stale = None
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        for obj, key, value in ((os, 'environ', {'HOH_EVIDENCE_DIR': str(root), 'HOH_M4_LOCKS': 'fake',
                                                 'HOH_M4_EXEC_ID': 'phase-probe'}),
                                (phases.locks, 'verify_inherited', lambda _env: {'exec_id': 'fake', 'gate': False}),
                                (phases.client, 'from_env', rpc), (lifecycle, 'Scoped', lambda *a, **kw: gate),
                                (lifecycle, 'bounded', lambda limit: limit), (phases, 'wait_end', wait),
                                (phases, 'STOP_GRACE', 0.001), (signal, 'signal', handler), (os, 'replace', replace)):
            stack.enter_context(mock.patch.object(obj, key, value))
        if log is not None:
            _f4_log_stages(stack, case, log, dest)
        if mode == 'truncated':  # adaptation: only /proc reads are truncated (Codex's fake truncated every
            # proc.open, the phase record's own write included, so no record could ever be written)
            real_open = open
            stack.enter_context(mock.patch.object(proc, 'open', lambda path, *a, **kw: io.BytesIO(b'1 (fake) S 1')
                                                  if str(path).startswith('/proc/') else real_open(path, *a, **kw),
                                                  create=True))
        try:
            rc = phases.run_phase('measure', ['stub'], None, {p: 1 for p in phases.PHASES}, said.append)
        except Exception as exc:  # noqa: BLE001 -- the cell records what escaped
            rc = f'escaped {exc!r}'
        left = dict(case.fds)
        active = [int(sig) for sig, fn in handlers.items() if fn not in (None, signal.SIG_DFL, signal.SIG_IGN)]
        installed = {int(sig): fn for sig, fn in handlers.items()}
        if mode in ('timeout-stale', 'reject-stale'):
            # Codex: the phase's handler (as it was installed) called after the phase, its released number reused by
            # another process. No real descriptor or signal.
            first = installed.get(int(signal.SIGHUP))
            cells = [c.cell_contents for c in (getattr(first, '__closure__', None) or ())
                     if isinstance(c.cell_contents, lifecycle.Verified)]
            if cells:
                stale = int(cells[0])
                case.fds.clear()
                case.fds[stale] = case.outside
                with contextlib.suppress(Exception):
                    first(signal.SIGHUP, None)
                case.fds.clear()
    record = json.loads(dest.read_text()) if dest.exists() else {}
    fired = [code for *_x, code in case.fired] + hits
    text = json.dumps(record, default=str) + str(said)
    meets = isinstance(rc, int) and bool(record) and not left and not any(p != pid for p, _sig in case.sent) \
        and all(code in text for code in fired if code != 'ENOENT') \
        and (mode not in ('timeout', 'term', 'hup') or case.sent == [(pid, signal.SIGTERM)]) \
        and (mode not in R3_PHASE_IDENTITY or not case.sent) and not active \
        and (mode not in ('start', 'pass-unreadable', 'truncated') or record.get('status') != 'PASS')
    return meets, {'rc': rc, 'record': record.get('status'), 'reason': record.get('reason'), 'events': events,
                   'sent': case.sent, 'left': left, 'active': active, 'fired': fired, 'said': said, 'stale': stale,
                   'problems': record.get('problems')}


def _f4_log_stages(stack, case, log, dest):
    """DC-PK1-LIFE P10: each stage the fakes of `case` see, wrapped (the fake still answers), written to `log` in order:
    `signal <pid> <SIG>`, `cgroup.kill <scope>`, `readback <answer>`, `pidfd close <pid>`; a stage whose fake raised
    is marked `failed <errno>` (a publish of the phase record only then: the fake itself logs each `publish`)."""
    def wrapped(module, key, entry, failed_only=False):
        inner = getattr(module, key)

        def call(*args, **kw):
            fds = dict(case.fds)
            try:
                got = inner(*args, **kw)
            except OSError as exc:
                line = entry(args, fds, None)
                if line:
                    log.append(f'{line} failed {errno.errorcode.get(exc.errno, exc.errno)}')
                raise
            line = None if failed_only else entry(args, fds, got)
            if line:
                log.append(line)
            return got
        stack.enter_context(mock.patch.object(module, key, call))
    wrapped(signal, 'pidfd_send_signal', lambda a, fds, _g: f'signal {fds[a[0]]} {signal.Signals(a[1]).name}')
    wrapped(os, 'write', lambda a, _fds, got: 'cgroup.kill' + (f' {case.killed[-1]}' if got is not None else ''))
    wrapped(os, 'close', lambda a, fds, _g: f'pidfd close {fds[a[0]]}' if a[0] in fds else None)
    wrapped(lifecycle, 'cgroup_state', lambda a, _fds, got: 'readback' + (f' {got}' if got is not None else ''))
    wrapped(os, 'replace', lambda a, _fds, _g: 'publish' if Path(a[1]) == dest else None, failed_only=True)


def _r3_send_child(test, root):
    """run.py sendchild() (PK1-R-310, run.log 5): send_child's signal fails EIO and its pidfd's close then fails
    EINTR: both are named, the signal's first."""
    case = _Sweep(root, 'reap_pass')
    pid = case.pids[0]
    case.plan = {('signal', pid): [errno.EIO], ('pidfd close', pid): [errno.EINTR]}
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        try:
            result = lifecycle.send_child(mock.Mock(pid=pid, poll=lambda: None), signal.SIGTERM)
        except OSError as exc:
            result = str(exc)
    return _r3_seq(result, 'EIO', 'EINTR') and not case.fds, {'result': result, 'fired': case.fired,
                                                              'open': dict(case.fds)}


def _r3_order(test, root):
    """run.py order() (PK1-R-312, run.log 6): a service's show fails EIO before a process's signal fails EACCES; the
    cleanup's problem list keeps that order (one sequence per entry point)."""
    case = _Sweep(root, 'cleanup')
    m = case.manifest
    service = m.units.pop()
    service.update(role='descendant')
    m.scopes.append(service)
    case.plan = {('unit show', case.host): [errno.EIO], ('signal', case.pids[0]): [errno.EACCES]}
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        stack.enter_context(mock.patch.object(lifecycle, 'SCOPE_STOP_S', 0.02))
        proof = m.cleanup(time.monotonic() + 0.25)
        m.close()
    problems = proof['problems']
    return _r3_seq(json.dumps(problems), 'EIO', 'EACCES') and not proof['ok'], {'fired': case.fired,
                                                                                 'problems': problems}


def _r3_wrap_entry(test, root, mode):
    """deep.py / extra.py wrap('init'|'path'|'scandir'|'statdir') (PK1-R-313; deep.log 61-63, extra.log 3-4): the
    preparation wrapper's entry `prepare_wrap.wrap` with its Wrap's construction failing EMFILE, its --out path's
    resolution failing EIO, the out directory's listing failing EACCES, or an existing empty out directory's stat
    failing EIO. Each is rc 1 (never an escape, never the usage error 64) with the terminal record wrapper.json in
    the directory (exclusive create: a check that failed is no reason to skip it), naming the fault's errno.
    The directory's stat fails every time, as a failing directory does: Python 3.11 and 3.12's Path.resolve stats the
    resolved path itself and drops any error but ELOOP, so a fault that failed only the first stat was consumed there
    and never reached the check (CI 3.11/3.12, PK1-CI-01)."""
    out = root / 'out'
    out.mkdir()
    events, said = [], []
    ls = locks.LockSet.fixture(root / 'locks')
    code = {'init': 'EMFILE', 'path': 'EIO', 'scandir': 'EACCES', 'statdir': 'EIO'}[mode]
    real_stat, real_cwd = os.stat, os.getcwd

    def fail(errno_):
        raise OSError(errno_, 'pk1f3-' + errno.errorcode[errno_])

    def stat(path, *args, **kw):
        if Path(path) == out and kw.get('follow_symlinks', True):
            events.append('stat-EIO')
            fail(errno.EIO)
        return real_stat(path, *args, **kw)
    here = os.getcwd()
    with contextlib.ExitStack() as stack:
        for obj, key, value in ((prepare_wrap, 'real_env', lambda: {}), (prepare_wrap, 'loaded_scopes', lambda *a: []),
                                (prepare_wrap.disk, 'on_disk', lambda *a: True)):
            stack.enter_context(mock.patch.object(obj, key, value))
        if mode == 'statdir':
            stack.enter_context(mock.patch.object(os, 'stat', stat))
        if mode == 'init':
            stack.enter_context(mock.patch.object(prepare_wrap, 'start_time', lambda _p: fail(errno.EMFILE)))
        if mode == 'scandir':
            stack.enter_context(mock.patch.object(os, 'scandir', lambda _p: fail(errno.EACCES)))
        given = out
        if mode == 'path':
            os.chdir(root)
            stack.callback(os.chdir, here)
            stack.enter_context(mock.patch.object(os, 'getcwd', lambda: fail(errno.EIO)))
            given = Path('out')
        try:
            rc = prepare_wrap.wrap(given, ls, ['fake'], None, said.append)
        except Exception as exc:  # noqa: BLE001 -- the cell records what escaped
            rc = f'escaped {exc!r}'
    os.chdir(here)
    written = (out / 'wrapper.json').exists()
    record = json.loads((out / 'wrapper.json').read_text()) if written else {}
    text = json.dumps(record, default=str) + str(said)
    meets = rc == 1 and code in text and written
    return meets, {'rc': rc, 'said': said, 'written': written, 'events': events, 'record': record}


def _r3_wrap_run(test, root, mode):
    """deep.py / extra.py wrap('gate'|'spawn'|'append') (PK1-R-310, PK1-R-311; deep.log 56-58, extra.log 9): Wrap.run
    with every system call faked. `gate`: the gate's write fails EIO, its close EINTR, the lock's close EACCES; `spawn`:
    the gate's spawn fails EMFILE and its pipe's read end's close EINTR; `append`: the descendants record's write fails
    EIO and its file's close EINTR. Each errno is named in the terminal record or what was said, in the order they
    happened, the lock is released, and a spawn that failed leaves neither end of its pipe."""
    events, said = [], []
    w = prepare_wrap.Wrap.__new__(prepare_wrap.Wrap)
    w.out, w.env, w.unit, w.exec_id = root / 'out', {}, 'hoh-m4-prepare-r3.scope', 'r3'
    w.out.mkdir()
    w.ls = locks.LockSet.fixture(root / 'locks')
    cg = '/' + w.unit
    w.argv, w.pending, w.rec, w.root, w.say = ['stub'], [], {'signals': []}, None, said.append
    w.forward_grace, w.kill_grace, w.lock_fd, w.right = 0, 0, -1, None
    w.scope_argv = lambda: []
    w.take_lock = lambda: setattr(w, 'lock_fd', 71)

    def fail(code):
        raise OSError(code, 'pk1f3-' + errno.errorcode[code])

    def close(fd):
        assert fd in (71, 72, 73, 74, 75), fd
        events.append(['close', fd])
        if fd == 74 and mode == 'gate':
            fail(errno.EINTR)
        if fd == 71 and mode == 'gate':
            fail(errno.EACCES)
        if fd == 75 and mode == 'spawn':
            fail(errno.EINTR)

    def show(unit, env):
        return {'Id': unit, 'ControlGroup': cg, 'InvocationID': 'ours', 'LoadState': 'loaded', 'exit': 0}

    def write(fd, data):
        events.append('write')
        if mode == 'gate':
            fail(errno.EIO)
        return len(data)

    class Gate(proc.Gated):
        def __init__(self, *a, **kw):
            self.child = mock.Mock(pid=5000001, poll=lambda: None, wait=lambda **kw: 0)
            self.w = 74

        def abort(self):
            events.append('abort')
            super().abort()

    def pipe():
        events.append('pipe')
        return 75, 74

    def spawn(*a, **kw):
        events.append('spawn EMFILE')
        fail(errno.EMFILE)

    def append(path, data):
        if Path(path).name == 'descendants.jsonl' and mode == 'append':
            try:
                events.append('write EIO')
                fail(errno.EIO)
            finally:
                events.append('file close EINTR')
                fail(errno.EINTR)
    real_text = Path.read_text

    def text(path, *a, **kw):
        if str(path) == '/proc/self/fdinfo/72':
            return 'Pid:\t5000001\n'
        return real_text(path, *a, **kw)
    with contextlib.ExitStack() as stack:
        for obj, key, value in ((prepare_wrap.disk, 'on_disk', lambda _p: True),
                                (prepare_wrap, 'loaded_scopes', lambda *a: []), (signal, 'signal', lambda *a: None),
                                (prepare_wrap, 'Gated', proc.Gated if mode == 'spawn' else Gate),
                                (prepare_wrap, 'process_cgroup', lambda p: cg), (prepare_wrap, 'show', show),
                                (lifecycle, 'cgroup_id', lambda c: (1, 2)), (prepare_wrap, 'start_time', lambda p: '41'),
                                (os, 'getpgid', lambda p: 1), (lifecycle, 'pidfd_for', lambda p, start: 72),
                                (lifecycle, 'process_cgroup', lambda p: cg), (Path, 'read_text', text),
                                (prepare_wrap, 'ids', lambda p: {}),
                                (prepare_wrap, 'reap_pass', lambda *a: {'ok': True, 'problems': [], 'processes': []}),
                                (prepare_wrap, 'append_jsonl', append),
                                (prepare_wrap, 'systemctl', lambda args, env: {'exit': 0}),
                                (os, 'close', close), (os, 'write', write), (os, 'pipe', pipe),
                                (proc.subprocess, 'Popen', spawn)):
            stack.enter_context(mock.patch.object(obj, key, value))
        try:
            rc = w.run()
        except Exception as exc:  # noqa: BLE001 -- the cell records what escaped
            rc = f'escaped {exc!r}'
    record = json.loads((w.out / 'wrapper.json').read_text()) if (w.out / 'wrapper.json').exists() else {}
    text_ = json.dumps(record, default=str) + str(said)
    expect = {'gate': ('EIO', 'EINTR', 'EACCES'), 'spawn': ('EMFILE', 'EINTR'), 'append': ('EIO', 'EINTR')}[mode]
    meets = isinstance(rc, int) and rc != 0 and _r3_seq(text_, *expect) and 'reap' in record \
        and ['close', 71] in events and (mode != 'spawn' or ['close', 74] in events)
    return meets, {'rc': rc, 'events': events, 'said': said, 'problems': record.get('problems'),
                   'reap': record.get('reap')}


def _r3_reap_final(test, root):
    """deep.py reap('final') (PK1-R-311, deep.log 49): `--reap` whose descendant's pidfd open fails EMFILE, then
    reap.json's fsync fails EIO and its file's close EINTR: rc 1 and the three named in that order (the record cannot
    be written, so what is said names them)."""
    case = _Sweep(root, 'reap_pass')
    p, q = case.pids
    rec = {'scope': {'name': case.first, 'cgroup': '/' + case.first, 'dev': case.tracked.ident[0],
                     'ino': case.tracked.ident[1], 'invocation_id': 'ours'},
           'wrapper': {'pid': case.outside, 'start': '40'}, 'exec_id': 'r3a', 'leader': {'pid': p, 'start': '41'}}
    (root / 'wrapper.json').write_text(json.dumps(rec))
    (root / 'descendants.jsonl').write_text(json.dumps({'pid': q, 'start': '41'}) + '\n')
    out, hits = [], []
    real_open = open

    def fail(code):
        raise OSError(code, 'pk1f3-' + errno.errorcode[code])

    def wrapopen(path, *args, **kw):
        f = real_open(path, *args, **kw)
        if 'reap.json.' not in str(path):
            return f

        class Closing:
            def __enter__(self):
                return f

            def __exit__(self, *a):
                f.close()
                hits.append('close-EINTR')
                fail(errno.EINTR)
        return Closing()

    def fsync(fd):
        hits.append('fsync-EIO')
        fail(errno.EIO)
    case.plan['pidfd open', q] = [errno.EMFILE]
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        for obj, key, value in ((prepare_wrap, 'real_env', lambda: {}), (prepare_wrap, 'pid_max', lambda: 5000004),
                                (proc, 'open', wrapopen), (os, 'fsync', fsync)):
            stack.enter_context(mock.patch.object(obj, key, value, create=True))
        rc = prepare_wrap.reap(root, out.append, 0)
    f = root / 'reap.json'
    problems = json.loads(f.read_text())['problems'] if f.exists() else out
    meets = rc == 1 and not case.fds and not case.sent and _r3_seq(problems, 'EMFILE', 'EIO', 'EINTR')
    return meets, {'rc': rc, 'hits': hits, 'fired': case.fired, 'problems': problems, 'open': dict(case.fds)}


def _r3_thread_start(test, root):
    """extra.py ack('thread-start') (PK1-R-309, extra.log 2): the teardown's acknowledgement is persisted, then its
    thread's start raises RuntimeError and the snapshot's two pidfd dups fail their closes (EINTR, EMFILE). The start
    is inside the hand-over boundary: the reply names the start failure, the dups are released (none left), a failed
    teardown.json is written, and a retry is answered with that failure, not `teardown_started` alone."""
    import guardian
    case = _Sweep(root, 'cleanup')
    m = case.manifest
    g = _guardian(test, root, m)
    p, q = case.pids
    case.plan['pidfd close', p] = [errno.EINTR]
    case.plan['pidfd close', q] = [errno.EMFILE]
    before = set(case.fds)

    def start(_thread):
        raise RuntimeError('cannot start thread')
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        stack.enter_context(mock.patch.object(guardian, 'identity', lambda pid: {'pid': pid, 'start': '41'}))
        stack.enter_context(mock.patch.object(guardian.threading.Thread, 'start', start))
        try:
            reply = g.handle({'op': 'teardown', 'group': 'release'}, [])
        except Exception as exc:  # noqa: BLE001 -- the cell records what escaped
            reply = {'escaped': repr(exc)}
        again = g.handle({'op': 'teardown', 'group': 'release'}, [])
        leftover = sorted(set(case.fds) - before)
        m.close()
    proof = json.loads((g.state / 'teardown.json').read_text()) if (g.state / 'teardown.json').exists() else None
    record = [reply, again, proof]
    meets = not leftover and 'escaped' not in reply and _r3_seq(json.dumps(record, default=str), 'cannot start thread',
                                                                 'EINTR') \
        and proof is not None and proof.get('ok') is False
    # Fix 4 (PK1-R-452): the reply, the retry and the proof are each asserted, never only their concatenation: each
    # names the start failure, then both dup faults (EINTR, EMFILE); the retry is `teardown_started` WITH `not_started`
    # carrying them (agy's probe-r309-retry-plain answered a bare `teardown_started` and passed the joint check).
    each = {name: _r3_seq(json.dumps(part, default=str), 'cannot start thread', 'EINTR', 'EMFILE')
            for name, part in (('reply', reply), ('again', again), ('proof', proof))}
    retry = isinstance(again, dict) and again.get('ok') is False and again.get('error') == 'teardown_started' \
        and _r3_seq(json.dumps(again.get('not_started'), default=str), 'cannot start thread', 'EINTR', 'EMFILE')
    meets = meets and all(each.values()) and retry
    return meets, {'reply': reply, 'again': again, 'proof': proof, 'leftover': leftover, 'fired': case.fired,
                   'each': each, 'retry': retry}


class Pk1F3Phase(unittest.TestCase):
    """DC-PK1-LIFE Amendment 3 P4, P5 (PK1-R-303, PK1-R-304, PK1-R-305; Codex phase.log 7-156): the phase runner is one
    Exit: its leader held, its handlers installed and restored, every stage (the first publish, the notice, the
    SIGTERM, the group kill, each release) in its own boundary with its fault entered in order, the phase record its
    terminal record written last on every exit; a start or identity read that failed forbids PASS."""

    def setUp(self):
        self.root = low24._root(self)

    def cells(self, modes):
        for mode in modes:
            with self.subTest(mode=mode):
                root = self.root / mode
                root.mkdir()
                meets, detail = _r3_phase(self, root, mode)
                self.assertTrue(meets, detail)

    def test_pk1_r304_a_start_or_identity_read_that_failed_is_named_and_never_a_pass(self):
        """phase.log 7-25: start EACCES (and a pass whose leader's start was unreadable), a second stat EIO, the
        pidfd open EMFILE, the cgroup read EIO, the verify's close EINTR after its cgroup read EACCES, a truncated stat
        (IndexError): each named in the phase record, never a PASS, nothing signalled."""
        self.cells(['start', 'second-stat', 'open', 'cg-error', 'verify-close', 'pass-unreadable', 'truncated'])

    def test_pk1_r305_every_release_and_handler_restore_runs_in_its_own_boundary(self):
        """phase.log 26-112, 155-156: the scope identity read EIO and the gate's release EIO leave no pidfd; each of the
        four closes failing EINTR never escapes; the timeout and refusal branches restore the handlers, so the old
        handler never signals a released number reused by another process."""
        self.cells(['ident', 'release', 'close', 'timeout-close', 'residue-close', 'reject-close', 'timeout-stale',
                    'reject-stale'])

    # DC-PK1-LIFE P10 (PK1-R-450): the timeout path's stages as the fakes see them. Before the fault: the phase start,
    # its two handlers, the registration, the gate's release, the wait that ends late. After it, in this order: the
    # SIGTERM to the leader, a wait for it, the readback, cgroup.kill of the scope, the kill's readback, the scope's
    # recorded readback, a second wait, the leader's pidfd close, the gate's abort (the unwinding), the phase record
    # (written last), then the two handler restores.
    R303_BEFORE = ['phase_start', 'handler SIGTERM install', 'handler SIGHUP install', 'register', 'release', 'wait']
    R303_STOP = ['child wait', 'readback populated', 'cgroup.kill hoh-m4-prepare-first.scope', 'readback empty',
                 'readback empty', 'child wait', 'pidfd close 5000001', 'abort', 'publish', 'handler SIGHUP restore',
                 'handler SIGTERM restore']
    R303_TABLE = {  # injected fault: (the stages up to it, the fault, every later stage)
        'publish': (['publish'], ['publish failed EIO'], ['phase_timeout', 'signal 5000001 SIGTERM', *R303_STOP]),
        'notice': (['publish', 'phase_timeout'], ['phase_timeout refused'], ['signal 5000001 SIGTERM', *R303_STOP]),
        'signal-error': (['publish', 'phase_timeout'], ['signal 5000001 SIGTERM failed EIO'], R303_STOP),
    }

    def test_pk1_r303_a_publish_or_send_that_failed_does_not_skip_the_later_stages(self):
        """phase.log 113-154: the timeout's first publish fails EIO, the guardian refuses the timeout notice, or the
        SIGTERM fails EIO: the SIGTERM, the group cleanup and the releases still run, and the phase record is written
        last with the fault.

        DC-PK1-LIFE P10 (PK1-R-450): a TABLE. Per injected fault, the fakes' whole ordered stage log (R303_TABLE: the
        stages before it, the fault, every later stage) is compared by EQUALITY, never by membership. The old oracle
        (Codex's `meets`: SIGTERM checked only for timeout/term/hup, the group cleanup never) is kept for each row; it
        passed agy's probe-r303-publish-skips-later and probe-r303-send-skips-kill mutants, which these rows kill. The
        row without a fault (`timeout`) is the reference."""
        rows = {'timeout': (['publish', 'phase_timeout'], ['signal 5000001 SIGTERM'], self.R303_STOP),
                **self.R303_TABLE}
        for mode, (before, fault, later) in rows.items():
            with self.subTest(mode=mode):
                root = self.root / mode
                root.mkdir()
                log = []
                meets, detail = _r3_phase(self, root, mode, log)
                self.assertTrue(meets, detail)
                self.assertEqual(log, [*self.R303_BEFORE, *before, *fault, *later], detail)
                self.assertEqual(json.loads((root / 'm4/phases/measure.json').read_text())['status'], 'FAIL')

    def test_pk1_r305_the_handlers_are_restored_on_every_exit_and_the_cells_that_passed_still_pass(self):
        """phase.log 1-8: success, a cancel (TERM, HUP), a timeout, a residue, a refused registration, a leader gone or
        moved: Codex's oracle held for each; the timeout, refusal, gone and moved branches left the phase's handlers
        installed (R-305), which P4's handler restore removes."""
        self.cells(['success', 'term', 'hup', 'timeout', 'residue', 'reject', 'gone', 'moved'])


class Pk1F3Exits(unittest.TestCase):
    """DC-PK1-LIFE Amendment 3 P4, P5 (PK1-R-307, PK1-R-309, PK1-R-310, PK1-R-311, PK1-R-312, PK1-R-313): one Exit per
    entry point, every release in its own boundary, the faults in one sequence, the terminal record written last."""

    def setUp(self):
        self.root = low24._root(self)

    def check(self, run, *args):
        root = self.root / '-'.join(map(str, (run.__name__, *args)))
        root.mkdir()
        meets, detail = run(self, root, *args)
        self.assertTrue(meets, detail)

    # DC-PK1-LIFE P10 (PK1-R-450): Run.run's stages as the fakes see them. Before the fault: its three handlers, the two
    # registrations, the gate's release, the wait, the guardian's cleanup. After it, in this order: the other lock's
    # close, the workload's and the guardian's pidfd closes, the terminal record (finish), the three handler restores.
    R307_BEFORE = ['handler SIGTERM install', 'handler SIGINT install', 'handler SIGHUP install', 'register scope',
                   'register process', 'release', 'wait', 'guardian cleanup normal']
    R307_RESTORE = ['handler SIGHUP restore', 'handler SIGINT restore', 'handler SIGTERM restore']
    R307_TABLE = {  # injected fault: (the stages up to it, the fault, every later stage)
        'locks': ([], ['close slot lock failed EINTR'],
                  ['close measure lock', 'close pidfd 5000001', 'close guardian pidfd', 'finish 1 DONE normal',
                   *R307_RESTORE]),
        'pidfd': (['close slot lock', 'close measure lock'], ['close pidfd 5000001 failed EIO'],
                  ['close guardian pidfd failed EINTR', 'finish 1 DONE normal', *R307_RESTORE]),
    }

    def test_pk1_r307_a_lock_close_that_failed_never_skips_the_other_releases_or_the_terminal_record(self):
        """run.log 3-4: Run.run's first lock close fails EINTR (the second lock and both pidfds were left, no finish),
        or both pidfds fail their closes.

        DC-PK1-LIFE P10 (PK1-R-450): a TABLE. Per injected fault, the fakes' whole ordered stage log (R307_TABLE) is
        compared by EQUALITY. The old oracle (no fake descriptor left, an int rc that is not 0, a finish, every fired
        errno named) is kept for each row."""
        for mode, (before, fault, later) in self.R307_TABLE.items():
            with self.subTest(mode=mode):
                root = self.root / f'r307-{mode}'
                root.mkdir()
                log = []
                meets, detail = _r3_run_cancel(self, root, mode, log)
                self.assertTrue(meets, detail)
                self.assertEqual(log, [*self.R307_BEFORE, *before, *fault, *later], detail)

    def test_pk1_r310_send_child_names_the_signal_fault_before_the_close_fault(self):
        self.check(_r3_send_child)

    def test_pk1_r310_r311_a_gate_spawn_or_record_write_that_failed_is_named_with_its_close_in_order(self):
        """deep.log 56-58, extra.log 9."""
        for mode in ('gate', 'spawn', 'append'):
            with self.subTest(mode=mode):
                self.check(_r3_wrap_run, mode)

    def test_pk1_r311_reap_names_the_open_fsync_and_close_faults_in_order(self):
        """deep.log 49."""
        self.check(_r3_reap_final)

    def test_pk1_r312_the_cleanup_problem_list_is_the_ledger_order(self):
        """run.log 6."""
        self.check(_r3_order)

    def test_pk1_r313_the_wrapper_entry_resolves_constructs_and_checks_its_directory_inside_its_exit(self):
        """deep.log 61-63, extra.log 3-4."""
        for mode in ('init', 'path', 'scandir', 'statdir'):
            with self.subTest(mode=mode):
                self.check(_r3_wrap_entry, mode)

    def test_pk1_r309_the_teardown_thread_start_is_inside_the_hand_over_boundary(self):
        """extra.log 2. Fix 4 (PK1-R-452): the reply, the retry (`not_started` with the start failure and both dup
        faults) and the proof each asserted."""
        self.check(_r3_thread_start)

    def test_pk1_r307_p4_a_release_that_raises_is_entered_and_every_earlier_release_and_the_record_still_run(self):
        """PK1-R-307, DC-PK1-LIFE P4 (mutant own-P4): the Exit's unwinding runs every release in reverse order, each in
        its own boundary. A release that raises (a programming error, an interrupted close) is entered as a fault and
        the earlier ones still run; the terminal record is written once, last, with every fault in sequence, and
        nothing escapes the entry point. The product's releases return their faults, so only this exit object shows a
        release that raises.

        DC-PK1-LIFE P10 (PK1-R-450): a TABLE. Per injected fault (which of the three releases fails, and how), the whole
        ordered log of the unwinding (each release, then the record with the problems it was given) is compared by
        EQUALITY. The old oracle (fix 3's single row: c RuntimeError, b EINTR, a a returned Fault) is the first row,
        its assertions kept."""
        def raising(exc):
            def release(resource):
                log.append(f'release {resource}')
                raise exc
            return release

        def returning(resource):
            log.append(f'release {resource}')
            return lifecycle.Fault(f'{resource} not released', 'close', errno.EIO, 'Input/output error')

        def fine(resource):
            log.append(f'release {resource}')
        runtime, eintr = RuntimeError('a broken release'), InterruptedError(errno.EINTR, 'Interrupted system call')
        table = {  # row: ({resource: its release}, the faults the record names, in order)
            'c RuntimeError, b EINTR, a Fault': ({'a': returning, 'b': raising(eintr), 'c': raising(runtime)},
                                                 ['c not released', 'b not released', 'a not released']),
            'c RuntimeError': ({'a': fine, 'b': fine, 'c': raising(runtime)}, ['c not released']),
            'b EINTR': ({'a': fine, 'b': raising(eintr), 'c': fine}, ['b not released']),
            'a RuntimeError': ({'a': raising(runtime), 'b': fine, 'c': fine}, ['a not released']),
        }
        for row, (releases, named) in table.items():
            with self.subTest(row=row):
                log, written, said = [], [], []
                with lifecycle.Exit('own-P4', said.append) as ex:
                    ex.terminal(lambda e: written.append(e.problems()) or log.append(
                        'record ' + ' | '.join(p.split(':')[1].strip() for p in e.problems())) or 7)
                    for name in ('a', 'b', 'c'):
                        ex.hold(name, releases[name], f'{name} not released', 'close')
                self.assertEqual(log, ['release c', 'release b', 'release a', 'record ' + ' | '.join(named)], written)
                self.assertEqual(len(written), 1, written)
                self.assertEqual((ex.rc, ex.escaped, ex.holds), (7, None, []))
                if row == 'c RuntimeError, b EINTR, a Fault':
                    self.assertEqual([p.split(':')[1].strip() for p in written[0]],
                                     ['c not released', 'b not released', 'a not released'], written)
                    self.assertIn('RuntimeError: a broken release', written[0][0])
                    self.assertIn('errno=EINTR', written[0][1])
                    self.assertIn('errno=EIO', written[0][2])


# ---- fix 4: DC-PK1-LIFE Amendment 4 (PK1 round 4 = THE CAP, Grok half A and agy half B) -----------------------------

def _p9_child(root, ready, path):
    """The child of the P9 window cells (PK1-R-400; Grok's deeper.py residue_child): run_phase through the fakes of
    _r3_phase (synthetic cgroups, /proc and pidfds: no signal reaches any process but this one, from its parent), with
    the REAL signal dispositions of this process. The leader exits 0 at once; the first read of the phase scope after
    that exit writes where the handler of SIGTERM stands to `ready` and waits (at most 20 s) until the parent's SIGTERM
    was forwarded. `path`: 'residue' (the scope stays populated: the residue wait, then cgroup.kill) or 'success' (the
    scope is empty). Prints one JSON line: the rc, what the fakes saw, the forwards and the disposition after."""
    root, ready = Path(root), Path(ready)
    case = _Sweep(root, 'reap_pass')
    pid = case.pids[0]
    (root / case.first / 'cgroup.events').write_text('populated 1\n' if path == 'residue' else 'populated 0\n')
    events, said, forwarded = [], [], []
    gate = mock.Mock(cgroup='/' + case.first, child=mock.Mock(pid=pid, wait=lambda **kw: 0),
                     abort=lambda: events.append('abort'), release=lambda: events.append('release'))
    real_state, real_send = lifecycle.cgroup_state, lifecycle.send

    def disposition():
        now = signal.getsignal(signal.SIGTERM)
        return 'DFL' if now == signal.SIG_DFL else 'IGN' if now == signal.SIG_IGN else 'HANDLER'

    def state(cgroup, ident):
        if not ready.exists():
            tmp = ready.with_name('ready.tmp')
            tmp.write_text(disposition())
            tmp.rename(ready)
            end = time.monotonic() + 20
            while not forwarded and time.monotonic() < end:
                time.sleep(0.01)
        return real_state(cgroup, ident)

    def send(held, sig):
        result = real_send(held, sig)
        forwarded.append([type(held).__name__, int(sig), str(result)])
        return result

    def rpc(request):
        events.append(request['op'])
        return {'ok': True}
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        for obj, key, value in ((os, 'environ', {'HOH_EVIDENCE_DIR': str(root), 'HOH_M4_LOCKS': 'fake',
                                                 'HOH_M4_EXEC_ID': 'p9-window'}),
                                (phases.locks, 'verify_inherited', lambda _env: {'exec_id': 'fake', 'gate': False}),
                                (phases.client, 'from_env', rpc), (lifecycle, 'Scoped', lambda *a, **kw: gate),
                                (lifecycle, 'bounded', lambda limit: limit),
                                (phases, 'wait_end', lambda child, deadline: (0, deadline - 0.9, False)),
                                (phases, 'STOP_GRACE', 0.05), (lifecycle, 'cgroup_state', state),
                                (lifecycle, 'send', send)):
            stack.enter_context(mock.patch.object(obj, key, value))
        rc = phases.run_phase('measure', ['stub'], None, {p: 1 for p in phases.PHASES}, said.append)
        left = sorted(case.fds.values())
    print(json.dumps({'rc': rc, 'sent': case.sent, 'killed': case.killed, 'forwarded': forwarded, 'left': left,
                      'events': events, 'said': said, 'after': disposition()}, default=str), flush=True)


P9_CHILD = 'import sys; sys.path.insert(0, sys.argv[1]); import test_m4measure_pk1 as k; k._p9_child(*sys.argv[2:])'


def _p9_window(test, root, path):
    """Grok's R303-residue-sigterm-window (deeper.log 12) as a test: this test's own child runs the phase (_p9_child);
    once it says it reads the scope after its leader's exit, the test sends it SIGTERM (its own child, not yet reaped:
    the pid is still that child's). Returns (the child's returncode, what it printed, the phase record, the ready
    word, the child's stderr tail)."""
    ready = root / 'ready'
    child = subprocess.Popen([sys.executable, '-c', P9_CHILD, str(Path(__file__).resolve().parent), str(root),
                              str(ready), path], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    try:
        end = time.monotonic() + 60
        while not ready.exists() and child.poll() is None and time.monotonic() < end:
            time.sleep(0.02)
        kind = ready.read_text() if ready.exists() else None
        if kind is not None and child.poll() is None:
            child.send_signal(signal.SIGTERM)
        out, err = child.communicate(timeout=60)
    finally:
        if child.poll() is None:
            child.kill()
            child.communicate()
    lines = [line for line in out.splitlines() if line.startswith('{')]
    got = json.loads(lines[-1]) if lines else None
    dest = root / 'm4/phases/measure.json'
    record = json.loads(dest.read_text()) if dest.exists() else None
    return child.returncode, got, record, kind, err[-1500:]


class Pk1F4Handlers(unittest.TestCase):
    """DC-PK1-LIFE Amendment 4 P9 (PK1-R-400): a handler hold is its own kind. Exit.let_go and Exit.transfer refuse it
    (a typed misuse error, raised, never entered as a fault); its only restore is Exit.__exit__ after the terminal
    record. The phase runner keeps SIGTERM and SIGHUP held after its leader exits: a signal in the residue wait or
    before the record is the entry point's own (cancelled_by recorded, the forward to the gone leader answers
    not_held, nothing signalled), the residue path still runs cgroup.kill, the record is written and rc is 1."""

    def setUp(self):
        self.root = low24._root(self)

    def test_pk1_r400_a_sigterm_in_the_residue_wait_is_recorded_and_the_group_still_killed(self):
        """Grok's deeper.log 12 (R303-residue-sigterm-window: kind=DFL, rc -15, no measure.json, no cgroup.kill)."""
        code, got, record, kind, err = _p9_window(self, self.root, 'residue')
        detail = {'returncode': code, 'kind': kind, 'got': got, 'record': record, 'stderr': err}
        self.assertEqual((code, kind), (0, 'HANDLER'), detail)  # the process survived: its handler was still held
        self.assertIsNotNone(record, detail)
        self.assertEqual((got['rc'], record['status'], record['reason'], record['cancelled_by']),
                         (1, 'FAIL', 'PHASE_RESIDUE', int(signal.SIGTERM)), detail)
        self.assertEqual(got['killed'], ['hoh-m4-prepare-first.scope'], detail)  # cgroup.kill was sent
        self.assertEqual([s['signal'] for s in record['stop_signals']], ['SIGKILL'], detail)
        self.assertEqual((got['sent'], got['forwarded'], got['left'], got['after']),
                         ([], [['NoneType', int(signal.SIGTERM), 'not_held']], [], 'DFL'), detail)

    def test_pk1_r400_a_sigterm_after_the_leaders_exit_on_the_success_path_is_recorded_and_rc_1(self):
        """The same signal on the no-residue path, between the leader's exit and the record."""
        code, got, record, kind, err = _p9_window(self, self.root, 'success')
        detail = {'returncode': code, 'kind': kind, 'got': got, 'record': record, 'stderr': err}
        self.assertEqual((code, kind), (0, 'HANDLER'), detail)
        self.assertIsNotNone(record, detail)
        self.assertEqual((got['rc'], record['status'], record['cancelled_by'], record.get('exit')),
                         (1, 'FAIL', int(signal.SIGTERM), 0), detail)
        self.assertEqual((got['killed'], got['sent'], got['forwarded'], got['left'], got['after']),
                         ([], [], [['NoneType', int(signal.SIGTERM), 'not_held']], [], 'DFL'), detail)

    def test_pk1_r400_p9_let_go_and_transfer_refuse_a_handler_hold(self):
        """Exit.let_go and Exit.transfer of a handler hold raise the typed misuse error (not a STAGE_ERRORS error: no
        step or exit boundary swallows it, it is never entered as a fault); the handler stays installed and is restored
        once, after the terminal record; a transfer's start is never called."""
        misuse = getattr(lifecycle, 'HoldMisuse', None)
        installed, order, said, started, tried = {}, [], [], [], {}

        def fake_signal(sig, fn):
            old = installed.get(int(sig), signal.SIG_DFL)
            installed[int(sig)] = fn
            order.append(('restore' if fn is signal.SIG_DFL else 'install', int(sig)))
            return old

        def handler(_sig, _frame):
            pass
        attempts = (('let_go', lambda ex: ex.let_go(signal.SIGTERM)),
                    ('let_go by number', lambda ex: ex.let_go(int(signal.SIGHUP))),
                    ('transfer', lambda ex: ex.transfer(lambda: started.append('start'), signal.SIGHUP)),
                    ('let_go inside a step', lambda ex: ex.step('s', lambda: ex.let_go(signal.SIGTERM))))
        with mock.patch.object(signal, 'signal', fake_signal):
            with lifecycle.Exit('p9', said.append) as ex:
                ex.terminal(lambda e: order.append(('record', installed.get(int(signal.SIGTERM)) is handler,
                                                    installed.get(int(signal.SIGHUP)) is handler)) and None or 0)
                ex.handler(signal.SIGTERM, handler)
                ex.handler(signal.SIGHUP, handler)
                for verb, attempt in attempts:
                    try:
                        attempt(ex)
                        tried[verb] = 'returned'
                    except Exception as exc:  # noqa: BLE001 -- the cell records what was raised
                        tried[verb] = type(exc).__name__
                    tried[verb] += ' / still installed' if all(installed.get(int(s)) is handler
                                                               for s in (signal.SIGTERM, signal.SIGHUP)) else ' / restored'
        self.assertEqual(tried, {verb: 'HoldMisuse / still installed' for verb, _a in attempts}, order)
        self.assertTrue(isinstance(misuse, type) and issubclass(misuse, Exception)
                        and not issubclass(misuse, lifecycle.STAGE_ERRORS), misuse)
        self.assertEqual((started, ex.entries, ex.rc), ([], [], 0))
        self.assertEqual(order, [('install', int(signal.SIGTERM)), ('install', int(signal.SIGHUP)), ('record', True, True),
                                 ('restore', int(signal.SIGHUP)), ('restore', int(signal.SIGTERM))])



# DC-PK1-LIFE Amendment 5 P11 (PK1-R-500, PK1-R-550): no delivered signal is lost. Every signal a held handler receives
# before the restore is either recorded in the terminal record (the cancel, a FAIL, rc >= 1) or, arriving after the
# record's last check, takes its default action after the restore. Each cell below runs in a child this test starts;
# the child signals only ITSELF (its own pid) and resets the dispositions of the held signals first (a lane started
# under nohup or in the background inherits SIGHUP or SIGINT ignored).

P11_SIGNALS = (signal.SIGTERM, signal.SIGINT, signal.SIGHUP)
P11_CHILD = ('import sys; sys.path.insert(0, sys.argv[1]); import test_m4measure_pk1 as k; '
             'getattr(k, sys.argv[2])(*sys.argv[3:])')


def _p11_disposition(sig=signal.SIGTERM):
    now = signal.getsignal(sig)
    return 'DFL' if now == signal.SIG_DFL else 'IGN' if now == signal.SIG_IGN else 'HANDLER'


def _p11_note(root, name, line):
    """One line appended to `root/name` at once: the child may die by its signal before it prints anything."""
    with (Path(root) / name).open('a') as fh:
        fh.write(line + '\n')


def _p11_lines(root, name):
    path = Path(root) / name
    return path.read_text().splitlines() if path.exists() else []


def _p11_default():
    for s in P11_SIGNALS:
        signal.signal(s, signal.SIG_DFL)


def _p11_run(test, root, child, *args):
    """`child` of this module run with `args` in a child process (its own pid only is signalled, by itself). Returns
    (its returncode, its last JSON line or None, its stderr tail)."""
    proc_ = subprocess.Popen([sys.executable, '-c', P11_CHILD, str(Path(__file__).resolve().parent), child, str(root),
                              *args], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    try:
        out, err = proc_.communicate(timeout=90)
    finally:
        if proc_.poll() is None:
            proc_.kill()
            proc_.communicate()
    lines = [line for line in out.splitlines() if line.startswith('{')]
    return proc_.returncode, (json.loads(lines[-1]) if lines else None), err[-1500:]


def _p11_phase_child(root, point, sig_name, path):
    """Grok's points.py publish cells (PK1-R-500) and the hook between the record's last check and the restore, as
    this module's child: run_phase through the _Sweep fakes (synthetic cgroups, /proc and pidfds), the leader ends 0;
    `path` 'success' (the scope is empty) or 'residue' (it stays populated: the residue wait, then cgroup.kill). The
    child sends `sig_name` to ITSELF once: `publish` at _publish_phase's entry for the terminal record (after write()
    read the cancel, before the record exists), `restore` when the first handler restore begins (after the record's
    last check). Each forward the phase's handler makes is appended to `forwarded` as it happens."""
    _p11_default()
    root = Path(root)
    sig = signal.Signals[sig_name]
    case = _Sweep(root, 'reap_pass')
    pid = case.pids[0]
    (root / case.first / 'cgroup.events').write_text('populated 1\n' if path == 'residue' else 'populated 0\n')
    said, fired = [], []
    gate = mock.Mock(cgroup='/' + case.first, child=mock.Mock(pid=pid, wait=lambda **kw: 0),
                     abort=lambda: None, release=lambda: True)
    real_publish, real_send, real_signal = phases._publish_phase, lifecycle.send, signal.signal

    def fire():
        if not fired:
            fired.append(_p11_disposition(sig))
            _p11_note(root, 'fired', fired[0])
            os.kill(os.getpid(), sig)

    def publish(out, rec, say, before_stop=False):
        if point == 'publish' and not before_stop:
            fire()
        return real_publish(out, rec, say, before_stop=before_stop)

    def send(held, signum):
        result = real_send(held, signum)
        _p11_note(root, 'forwarded', json.dumps([type(held).__name__, int(signum), str(result)]))
        return result

    def install(s, fn):  # after the installs, the only signal.signal calls are the handlers' restores
        if point == 'restore' and fn in (signal.SIG_DFL, signal.SIG_IGN):
            fire()
        return real_signal(s, fn)

    def rpc(request):
        return {'ok': True}
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        for obj, key, value in ((os, 'environ', {'HOH_EVIDENCE_DIR': str(root), 'HOH_M4_LOCKS': 'fake',
                                                 'HOH_M4_EXEC_ID': 'p11-' + point}),
                                (phases.locks, 'verify_inherited', lambda _env: {'exec_id': 'fake', 'gate': False}),
                                (phases.client, 'from_env', rpc), (lifecycle, 'Scoped', lambda *a, **kw: gate),
                                (lifecycle, 'bounded', lambda limit: limit),
                                (phases, 'wait_end', lambda child, deadline: (0, deadline - 0.9, False)),
                                (phases, 'STOP_GRACE', 0.05), (phases, '_publish_phase', publish),
                                (lifecycle, 'send', send), (signal, 'signal', install)):
            stack.enter_context(mock.patch.object(obj, key, value))
        rc = phases.run_phase('measure', ['stub'], None, {p: 1 for p in phases.PHASES}, said.append)
        left = sorted(case.fds.values())
    print(json.dumps({'rc': rc, 'sent': case.sent, 'killed': case.killed, 'left': left, 'fired': fired,
                      'after': _p11_disposition(sig), 'said': said[-4:]}, default=str), flush=True)


def _p11_exit_child(root, mode):
    """A generic Exit with SIGTERM and SIGHUP held whose terminal writer decides its record from ONE read of the
    cancel (as the phase's write() does) and then writes it. `mid-write`: the writer's first run sends SIGTERM to this
    process after that read; `flood`: every run does. Prints the rc, each run's read, the dispositions and the mask."""
    _p11_default()
    root = Path(root)
    state, writes, said = {'sig': None}, [], []
    mask_before = sorted(int(s) for s in signal.pthread_sigmask(signal.SIG_BLOCK, ()))

    def handler(sig, _frame):
        state['sig'] = int(sig)
        _p11_note(root, 'handled', str(int(sig)))

    def write(_ex):
        seen = state['sig']
        writes.append(seen)
        if mode == 'flood' or (mode == 'mid-write' and len(writes) == 1):
            os.kill(os.getpid(), signal.SIGTERM)
        (root / 'record.json').write_text(json.dumps({'cancelled_by': seen, 'writes': len(writes)}))
        return 1 if seen is not None else 0
    with lifecycle.Exit('p11', said.append) as ex:
        ex.terminal(write)
        ex.handler(signal.SIGTERM, handler)
        ex.handler(signal.SIGHUP, handler)
    print(json.dumps({'rc': ex.rc, 'writes': writes, 'said': said,
                      'after': [_p11_disposition(s) for s in (signal.SIGTERM, signal.SIGHUP)],
                      'mask': [mask_before, sorted(int(s) for s in signal.pthread_sigmask(signal.SIG_BLOCK, ()))]}),
          flush=True)


def _p11_run_child(root):
    """wrapper.Run.run through the fakes of _r3_run_cancel (synthetic cgroups, /proc and pidfds; the workload ends 0,
    the guardian's cleanup is proven) with the REAL dispositions of this process: its terminal record's first write
    (`finish`) sends SIGTERM to this process. Each finish call is listed: rc, result, reason, cancelled_by."""
    _p11_default()
    root = Path(root)
    case = _Sweep(root, 'reap_pass')
    pid, cg = case.pids[0], '/' + case.first
    r = wrapper.Run.__new__(wrapper.Run)
    r.rec, r.out, r.a, r.scope_max_s, r.exec_id = {'cpu_isolation': {}}, root, mock.Mock(cpus=None), 60, 'pk1f5'
    r.child_fd, r.stop = None, {'signal': None, 'at': None, 'killed': False}
    r.held = locks.Held(case.pidfd(case.outside), case.pidfd(case.outside), [])
    r.guardian_fd = case.pidfd(case.pids[1])
    said, finishes = [], []
    r.workload_env, r.say = (lambda: {}), said.append
    r.register = lambda item: True
    r.work_deadline = lambda: time.monotonic() + 60
    r.guardian_alive = lambda: True
    r.guardian_cleanup = lambda reason: {'ok': True, 'proof': {'ok': True}}
    gate = mock.Mock(child=mock.Mock(pid=pid, wait=lambda **kw: 0), cgroup=cg, release=lambda: None,
                     abort=lambda: None)

    def finish(rc, **kw):
        finishes.append([rc, kw.get('result'), kw.get('reason'), kw.get('cancelled_by')])
        if len(finishes) == 1:
            os.kill(os.getpid(), signal.SIGTERM)  # a cancel during the terminal record's write
        return rc
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        for obj, key, value in ((lifecycle, 'Scoped', lambda *a, **kw: gate),
                                (wrapper, 'identity', lambda p: {'pid': p, 'start': '41', 'cgroup': cg}),
                                (lifecycle, 'process_cgroup', lambda p: proc.process_cgroup(p)),
                                (wrapper, 'observe_cpus', lambda x: {})):
            stack.enter_context(mock.patch.object(obj, key, value))
        rc = r.run(['stub'], finish)
    print(json.dumps({'rc': rc, 'finishes': finishes, 'sent': case.sent, 'open': sorted(case.fds.values()),
                      'after': _p11_disposition(), 'said': said[-4:]}, default=str), flush=True)


def _p11_wrap_child(root):
    """prepare_wrap.Wrap.run through the fakes of _r3_wrap_run with no fault (the command exits 0, the reap pass
    proves the scope empty) and the REAL dispositions of this process: the reap pass, after the forward loop ended,
    sends SIGTERM to this process. Prints the rc, the record's exit, result and signal rows and every systemctl call."""
    _p11_default()
    root = Path(root)
    said, calls = [], []
    w = prepare_wrap.Wrap.__new__(prepare_wrap.Wrap)
    w.out, w.env, w.unit, w.exec_id = root / 'out', {}, 'hoh-m4-prepare-p11.scope', 'p11'
    w.out.mkdir()
    w.ls = locks.LockSet.fixture(root / 'locks')
    cg = '/' + w.unit
    w.argv, w.pending, w.rec, w.root, w.say = ['stub'], [], {'signals': []}, None, said.append
    w.forward_grace, w.kill_grace, w.lock_fd, w.right = 0, 0, -1, None
    w.scope_argv = lambda: []
    w.take_lock = lambda: setattr(w, 'lock_fd', 71)

    def close(fd):
        assert fd in (71, 72, 73, 74, 75), fd

    def show(unit, env):
        return {'Id': unit, 'ControlGroup': cg, 'InvocationID': 'ours', 'LoadState': 'loaded', 'exit': 0}

    class Gate(proc.Gated):
        def __init__(self, *a, **kw):
            self.child = mock.Mock(pid=5000001, poll=lambda: None, wait=lambda **kw: 0)
            self.w = 74

    def reap_pass(*a):
        os.kill(os.getpid(), signal.SIGTERM)  # after the forward loop ended, while the lock is held
        return {'ok': True, 'problems': [], 'processes': []}
    real_text = Path.read_text

    def text(path, *a, **kw):
        if str(path) == '/proc/self/fdinfo/72':
            return 'Pid:\t5000001\n'
        return real_text(path, *a, **kw)
    with contextlib.ExitStack() as stack:
        for obj, key, value in ((prepare_wrap.disk, 'on_disk', lambda _p: True),
                                (prepare_wrap, 'loaded_scopes', lambda *a: []), (prepare_wrap, 'Gated', Gate),
                                (prepare_wrap, 'process_cgroup', lambda p: cg), (prepare_wrap, 'show', show),
                                (lifecycle, 'cgroup_id', lambda c: (1, 2)), (prepare_wrap, 'start_time', lambda p: '41'),
                                (os, 'getpgid', lambda p: 1), (lifecycle, 'pidfd_for', lambda p, start: 72),
                                (lifecycle, 'process_cgroup', lambda p: cg), (Path, 'read_text', text),
                                (prepare_wrap, 'ids', lambda p: {}), (prepare_wrap, 'reap_pass', reap_pass),
                                (prepare_wrap, 'systemctl', lambda args, env: calls.append(args) or {'exit': 0}),
                                (os, 'close', close), (os, 'write', lambda fd, data: len(data)),
                                (os, 'pipe', lambda: (75, 74))):
            stack.enter_context(mock.patch.object(obj, key, value))
        rc = w.run()
    record = json.loads((w.out / 'wrapper.json').read_text())
    print(json.dumps({'rc': rc, 'exit': record.get('exit'), 'result': record.get('result'),
                      'signals': record.get('signals'), 'systemctl': calls, 'after': _p11_disposition(),
                      'said': said[-4:]}, default=str), flush=True)


class Pk1F5Deliveries(unittest.TestCase):
    """DC-PK1-LIFE Amendment 5 P11 (PK1-R-500): no delivered signal is lost, for every Exit entry point with handlers
    (the phase runner, wrapper.Run.run, prepare_wrap's Wrap.run) and the Exit itself; PK1-R-550: Exit.terminal refuses
    a handler hold registered before it."""

    def setUp(self):
        self.root = low24._root(self)

    def publish_cell(self, sig, path):
        code, got, err = _p11_run(self, self.root, '_p11_phase_child', 'publish', sig.name, path)
        dest = self.root / 'm4/phases/measure.json'
        record = json.loads(dest.read_text()) if dest.exists() else None
        forwarded = [json.loads(line) for line in _p11_lines(self.root, 'forwarded')]
        detail = {'returncode': code, 'got': got, 'record': record, 'forwarded': forwarded, 'stderr': err}
        self.assertEqual(code, 0, detail)  # the process survived to its record: the handler was still held
        self.assertIsNotNone(record, detail)
        self.assertEqual((got['rc'], record['status'], record['cancelled_by'], record.get('exit'), got['fired']),
                         (1, 'FAIL', int(sig), 0, ['HANDLER']), detail)
        self.assertEqual((got['sent'], got['left'], forwarded), ([], [], [['NoneType', int(signal.SIGTERM), 'not_held']]),
                         detail)  # the forward to the gone leader answers not_held: no signal to any pid
        if path == 'residue':
            self.assertEqual((record['reason'], got['killed'], [s['signal'] for s in record['stop_signals']]),
                             ('PHASE_RESIDUE', ['hoh-m4-prepare-first.scope'], ['SIGKILL']), detail)
        else:
            self.assertEqual(got['killed'], [], detail)
        self.assertEqual(got['after'], 'DFL', detail)

    def test_pk1_r500_a_sigterm_at_publish_on_the_success_path_is_recorded_fail_rc_1(self):
        """Grok's success/publish/SIGTERM (points-summary.json: PASS, cancelled_by null, exit 0, phase rc 0)."""
        self.publish_cell(signal.SIGTERM, 'success')

    def test_pk1_r500_a_sighup_at_publish_on_the_success_path_is_recorded_fail_rc_1(self):
        """Grok's success/publish/SIGHUP (the same, by SIGHUP)."""
        self.publish_cell(signal.SIGHUP, 'success')

    def test_pk1_r500_a_sigterm_at_publish_on_the_residue_path_is_recorded_with_the_kill_rc_1(self):
        """Grok's residue/publish/SIGTERM (FAIL/PHASE_RESIDUE, cgroup.kill sent, cancelled_by null)."""
        self.publish_cell(signal.SIGTERM, 'residue')

    def test_pk1_r500_a_sighup_at_publish_on_the_residue_path_is_recorded_with_the_kill_rc_1(self):
        """Grok's residue/publish/SIGHUP (the same, by SIGHUP)."""
        self.publish_cell(signal.SIGHUP, 'residue')

    def test_pk1_r500_p11_a_terminal_writer_signalled_mid_write_writes_again_with_the_cancel_rc_1(self):
        """A generic Exit: the terminal writer read no cancel, then its own process got SIGTERM during the write. The
        record is written again, the second time with the cancel; rc 1; the process lives; SIGTERM and SIGHUP are back
        to their dispositions and the mask is as before."""
        code, got, err = _p11_run(self, self.root, '_p11_exit_child', 'mid-write')
        record = json.loads((self.root / 'record.json').read_text()) if (self.root / 'record.json').exists() else None
        detail = {'returncode': code, 'got': got, 'record': record, 'stderr': err}
        self.assertEqual(code, 0, detail)
        self.assertEqual((got['writes'], got['rc'], record), ([None, int(signal.SIGTERM)], 1,
                                                              {'cancelled_by': int(signal.SIGTERM), 'writes': 2}), detail)
        self.assertEqual(_p11_lines(self.root, 'handled'), [str(int(signal.SIGTERM))], detail)
        self.assertEqual((got['after'], got['mask'][1]), (['DFL', 'DFL'], got['mask'][0]), detail)

    def test_pk1_r500_p11_a_signal_after_the_last_check_kills_the_child_after_its_record(self):
        """The hook between the record's last check and the restore (the first handler restore begins): the phase's
        SIGTERM there never reaches the handler whose record is written; the record exists and the child dies by that
        signal (never rc 0 with a record that lacks a cancel it received)."""
        code, got, err = _p11_run(self, self.root, '_p11_phase_child', 'restore', 'SIGTERM', 'success')
        dest = self.root / 'm4/phases/measure.json'
        record = json.loads(dest.read_text()) if dest.exists() else None
        detail = {'returncode': code, 'got': got, 'record': record, 'stderr': err,
                  'forwarded': _p11_lines(self.root, 'forwarded'), 'fired': _p11_lines(self.root, 'fired')}
        self.assertEqual(code, -signal.SIGTERM, detail)
        self.assertIsNone(got, detail)  # it never printed: it died in the restore's unmask
        self.assertIsNotNone(record, detail)
        self.assertEqual((record['status'], record['cancelled_by'], record.get('exit')), ('PASS', None, 0), detail)
        self.assertEqual((_p11_lines(self.root, 'fired'), _p11_lines(self.root, 'forwarded')), (['HANDLER'], []),
                         detail)  # the handler never ran for it

    def test_pk1_r500_p11_a_stream_of_signals_ends_after_the_rewrite_bound_by_the_default_action(self):
        """A writer that signals its own process on every write: the Exit writes the record 1 + TERMINAL_REWRITES
        times (each delivery before a re-check reaches the handler), then the one still pending takes its default
        action after the restore: the exit is never held open and no delivery is lost."""
        bound = getattr(lifecycle, 'TERMINAL_REWRITES', None)
        code, got, err = _p11_run(self, self.root, '_p11_exit_child', 'flood')
        record = json.loads((self.root / 'record.json').read_text()) if (self.root / 'record.json').exists() else None
        detail = {'returncode': code, 'got': got, 'record': record, 'stderr': err, 'bound': bound}
        self.assertIsInstance(bound, int, detail)
        self.assertEqual((code, got), (-signal.SIGTERM, None), detail)
        self.assertEqual(record, {'cancelled_by': int(signal.SIGTERM), 'writes': 1 + bound}, detail)
        self.assertEqual(_p11_lines(self.root, 'handled'), [str(int(signal.SIGTERM))] * bound, detail)

    def test_pk1_r500_p11_wrapper_run_a_cancel_during_its_terminal_record_is_recorded_rc_1(self):
        """wrapper.Run.run: a SIGTERM during wrapper.json's write, after the workload ended 0. The record is written
        again with cancelled_by and rc 1; no signal to any pid (the workload's pidfd was released); every descriptor
        closed; the handler restored."""
        code, got, err = _p11_run(self, self.root, '_p11_run_child')
        detail = {'returncode': code, 'got': got, 'stderr': err}
        self.assertEqual(code, 0, detail)
        self.assertEqual((got['rc'], got['finishes']), (1, [[0, 'DONE', 'normal', None],
                                                            [1, 'DONE', 'normal', int(signal.SIGTERM)]]), detail)
        self.assertEqual((got['sent'], got['open'], got['after']), ([], [], 'DFL'), detail)

    def test_pk1_r500_p11_prepare_wrap_a_signal_after_the_forward_loop_is_recorded_rc_1(self):
        """prepare_wrap's Wrap.run: a SIGTERM during the reap pass (the forward loop has ended; the command exited 0).
        wrapper.json is written again with that signal's row (not forwarded: no systemctl call) and exit 1, FAIL."""
        code, got, err = _p11_run(self, self.root, '_p11_wrap_child')
        detail = {'returncode': code, 'got': got, 'stderr': err}
        self.assertEqual(code, 0, detail)
        rows = [(row['signal'], row['forwarded'], row.get('why')) for row in got['signals']]
        self.assertEqual((got['rc'], got['exit'], got['result'], rows, got['systemctl'], got['after']),
                         (1, 1, 'FAIL', [('SIGTERM', False,
                                          'received after the forward loop ended: recorded, not forwarded')], [], 'DFL'),
                         detail)

    def test_pk1_r550_terminal_after_a_handler_raises_the_misuse_error(self):
        """PK1-R-550 (agy, final round half B): Exit.terminal's misuse check counted only the ordinary holds. A terminal
        registered after a handler hold raises the misuse error (TypeError, as after a hold), and the first stays."""
        def first(_ex):
            return 0

        def second(_ex):
            return 0
        with mock.patch.object(signal, 'signal', lambda sig, fn: signal.SIG_DFL):
            with lifecycle.Exit('r550', [].append) as ex:
                ex.terminal(first)
                ex.handler(signal.SIGTERM, lambda *_a: None)
                with self.assertRaises(TypeError):
                    ex.terminal(second)
            with lifecycle.Exit('r550b', [].append) as late:
                late.handler(signal.SIGTERM, lambda *_a: None)
                with self.assertRaises(TypeError):
                    late.terminal(first)
        self.assertIs(ex._terminal, first)
        self.assertIsNone(late._terminal)


# DC-PK1-LIFE Amendment 6 P12 (PK1-R-600): a let-in signal is discharged only by a durable record that carries it. When
# the rewrite after a let-in does not land (the writer raised, or reported its record not written) or a held handler
# raised during the let-in, the signals let in are raised again to the process under the mask, after the restore: the
# child dies by its signal, never lives on with a record on disk that lacks it. Each cell runs in a child this test
# starts; the child signals only ITSELF and appends what it saw to files at once (it dies before it could print).

def _p12_said(root):
    return lambda line: _p11_note(root, 'said', line)


def _p12_phase_child(root, sig_name):
    """Grok's phase-rewrite-eio through run_phase on the _Sweep fakes (the leader ends 0, the scope is empty): the
    child sends `sig_name` to ITSELF at the terminal publish's entry (pending under the Exit's mask: the PASS record
    is written, then the delivery is let in and the forward runs), and collect.bound_json fails with EIO on the phase
    record's second write (the rewrite that would carry the cancel). Each write's cancel goes to `writes`."""
    _p11_default()
    root = Path(root)
    sig = signal.Signals[sig_name]
    case = _Sweep(root, 'reap_pass')
    pid = case.pids[0]
    (root / case.first / 'cgroup.events').write_text('populated 0\n')
    gate = mock.Mock(cgroup='/' + case.first, child=mock.Mock(pid=pid, wait=lambda **kw: 0),
                     abort=lambda: None, release=lambda: True)
    real_publish, real_bound, real_send = phases._publish_phase, phases.collect.bound_json, lifecycle.send

    def publish(out, rec, say, before_stop=False):
        if not before_stop and not _p11_lines(root, 'fired'):
            _p11_note(root, 'fired', _p11_disposition(sig))
            os.kill(os.getpid(), sig)
        return real_publish(out, rec, say, before_stop=before_stop)

    def bound(evidence, path, data):
        if Path(path).name == 'measure.json':
            _p11_note(root, 'writes', json.dumps(data.get('cancelled_by')))
            if len(_p11_lines(root, 'writes')) == 2:
                raise OSError(errno.EIO, 'injected rewrite')
        return real_bound(evidence, path, data)

    def send(held, signum):
        result = real_send(held, signum)
        _p11_note(root, 'forwarded', json.dumps([type(held).__name__, int(signum), str(result)]))
        return result
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        for obj, key, value in ((os, 'environ', {'HOH_EVIDENCE_DIR': str(root), 'HOH_M4_LOCKS': 'fake',
                                                 'HOH_M4_EXEC_ID': 'p12-' + sig_name}),
                                (phases.locks, 'verify_inherited', lambda _env: {'exec_id': 'fake', 'gate': False}),
                                (phases.client, 'from_env', lambda request: {'ok': True}),
                                (lifecycle, 'Scoped', lambda *a, **kw: gate), (lifecycle, 'bounded', lambda limit: limit),
                                (phases, 'wait_end', lambda child, deadline: (0, deadline - 0.9, False)),
                                (phases, 'STOP_GRACE', 0.05), (phases, '_publish_phase', publish),
                                (phases.collect, 'bound_json', bound), (lifecycle, 'send', send)):
            stack.enter_context(mock.patch.object(obj, key, value))
        rc = phases.run_phase('measure', ['stub'], None, {p: 1 for p in phases.PHASES}, _p12_said(root))
    print(json.dumps({'rc': rc, 'after': _p11_disposition(sig)}), flush=True)


def _p12_exit_child(root, mode):
    """A generic Exit with SIGTERM and SIGHUP held whose writer decides its record from ONE read of the cancel (and the
    Exit's problems), noted in `writes` before it writes. Its first run sends SIGTERM to this process after that read.
    `rewrite-eio` (Grok's exit-rewrite-eio): the second run raises EIO before it writes. `handler-raises` (Grok's
    exit-handler-raises): the handler records the cancel, then raises OSError. `handler-raises-first`: the handler
    raises before it records anything (the rewrite after it carries no cancel)."""
    _p11_default()
    root = Path(root)
    state = {'sig': None}

    def handler(sig, _frame):
        _p11_note(root, 'handled', str(int(sig)))
        if mode == 'handler-raises-first':
            raise OSError(errno.EIO, 'injected handler')
        state['sig'] = int(sig)
        if mode == 'handler-raises':
            raise OSError(errno.EIO, 'injected handler')

    def write(ex):
        seen = state['sig']
        _p11_note(root, 'writes', json.dumps([seen, ex.problems()]))
        if len(_p11_lines(root, 'writes')) == 1:
            os.kill(os.getpid(), signal.SIGTERM)
        elif mode == 'rewrite-eio':
            raise OSError(errno.EIO, 'injected rewrite')
        (root / 'record.json').write_text(json.dumps({'cancelled_by': seen, 'problems': ex.problems(),
                                                      'status': 'PASS' if seen is None and not ex.entries else 'FAIL'}))
        return 0 if seen is None and not ex.entries else 1
    with lifecycle.Exit('p12', _p12_said(root)) as ex:
        ex.terminal(write)
        ex.handler(signal.SIGTERM, handler)
        ex.handler(signal.SIGHUP, handler)
    print(json.dumps({'rc': ex.rc, 'after': [_p11_disposition(s) for s in (signal.SIGTERM, signal.SIGHUP)]}),
          flush=True)


def _p12_run_child(root):
    """Grok's wrapper-rewrite-eio: wrapper.Run.run through the fakes of _p11_run_child (the workload ends 0, the
    guardian's cleanup is proven): the terminal record's first write (`finish`) sends SIGTERM to this process, its
    second (the rewrite with the cancel) raises EIO before anything is written. Each finish call goes to `finishes`."""
    _p11_default()
    root = Path(root)
    case = _Sweep(root, 'reap_pass')
    pid, cg = case.pids[0], '/' + case.first
    r = wrapper.Run.__new__(wrapper.Run)
    r.rec, r.out, r.a, r.scope_max_s, r.exec_id = {'cpu_isolation': {}}, root, mock.Mock(cpus=None), 60, 'pk1f6'
    r.child_fd, r.stop = None, {'signal': None, 'at': None, 'killed': False}
    r.held = locks.Held(case.pidfd(case.outside), case.pidfd(case.outside), [])
    r.guardian_fd = case.pidfd(case.pids[1])
    r.workload_env, r.say = (lambda: {}), _p12_said(root)
    r.register = lambda item: True
    r.work_deadline = lambda: time.monotonic() + 60
    r.guardian_alive = lambda: True
    r.guardian_cleanup = lambda reason: {'ok': True, 'proof': {'ok': True}}
    gate = mock.Mock(child=mock.Mock(pid=pid, wait=lambda **kw: 0), cgroup=cg, release=lambda: None,
                     abort=lambda: None)

    def finish(rc, **kw):
        _p11_note(root, 'finishes', json.dumps([rc, kw.get('result'), kw.get('reason'), kw.get('cancelled_by')]))
        if len(_p11_lines(root, 'finishes')) == 1:
            os.kill(os.getpid(), signal.SIGTERM)  # a cancel during the terminal record's write
        else:
            raise OSError(errno.EIO, 'injected rewrite')
        return rc
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        for obj, key, value in ((lifecycle, 'Scoped', lambda *a, **kw: gate),
                                (wrapper, 'identity', lambda p: {'pid': p, 'start': '41', 'cgroup': cg}),
                                (lifecycle, 'process_cgroup', lambda p: proc.process_cgroup(p)),
                                (wrapper, 'observe_cpus', lambda x: {})):
            stack.enter_context(mock.patch.object(obj, key, value))
        rc = r.run(['stub'], finish)
    print(json.dumps({'rc': rc, 'sent': case.sent, 'after': _p11_disposition()}, default=str), flush=True)


def _p12_wrap_child(root, mode):
    """prepare_wrap's Wrap.run through the fakes of _p11_wrap_child (the command exits 0, the reap pass proves the
    scope empty): the Exit's first terminal call (`_fallback`, nothing late yet) sends SIGTERM to this process; it is
    let in (on_signal) and the record written again with its row. `rewrite-eio` (Grok's wrap-rewrite-eio): every write
    of wrapper.json that carries a signal row fails with EIO (finish catches it). `transient`: the first such write
    sends SIGHUP to this process and fails with EIO, a later one lands. Each write attempt's rows go to `writes`."""
    _p11_default()
    root = Path(root)
    calls = []
    w = prepare_wrap.Wrap.__new__(prepare_wrap.Wrap)
    w.out, w.env, w.unit, w.exec_id = root / 'out', {}, 'hoh-m4-prepare-p12.scope', 'p12'
    w.out.mkdir()
    w.ls = locks.LockSet.fixture(root / 'locks')
    cg = '/' + w.unit
    w.argv, w.pending, w.rec, w.root, w.say = ['stub'], [], {'signals': []}, None, _p12_said(root)
    w.forward_grace, w.kill_grace, w.lock_fd, w.right = 0, 0, -1, None
    w.scope_argv = lambda: []
    w.take_lock = lambda: setattr(w, 'lock_fd', 71)

    def close(fd):
        assert fd in (71, 72, 73, 74, 75), fd

    def show(unit, env):
        return {'Id': unit, 'ControlGroup': cg, 'InvocationID': 'ours', 'LoadState': 'loaded', 'exit': 0}

    class Gate(proc.Gated):
        def __init__(self, *a, **kw):
            self.child = mock.Mock(pid=5000001, poll=lambda: None, wait=lambda **kw: 0)
            self.w = 74
    real_text, real_fallback, real_write = Path.read_text, w._fallback, w.write

    def text(path, *a, **kw):
        if str(path) == '/proc/self/fdinfo/72':
            return 'Pid:\t5000001\n'
        return real_text(path, *a, **kw)

    def fallback(ex):
        if not _p11_lines(root, 'fallback'):
            os.kill(os.getpid(), signal.SIGTERM)  # during the Exit's first terminal call: pending under its mask
        _p11_note(root, 'fallback', json.dumps([sig for sig, _at in w.pending]))
        return real_fallback(ex)

    def write():
        rows = [row['signal'] for row in w.rec.get('signals', [])]
        _p11_note(root, 'writes', json.dumps(rows))
        if rows and (mode == 'rewrite-eio' or [line != '[]' for line in _p11_lines(root, 'writes')].count(True) == 1):
            if mode == 'transient':
                os.kill(os.getpid(), signal.SIGHUP)  # pending under the mask: the Exit lets it in and writes again
            raise OSError(errno.EIO, 'injected rewrite')
        return real_write()
    w._fallback, w.write = fallback, write
    with contextlib.ExitStack() as stack:
        for obj, key, value in ((prepare_wrap.disk, 'on_disk', lambda _p: True),
                                (prepare_wrap, 'loaded_scopes', lambda *a: []), (prepare_wrap, 'Gated', Gate),
                                (prepare_wrap, 'process_cgroup', lambda p: cg), (prepare_wrap, 'show', show),
                                (lifecycle, 'cgroup_id', lambda c: (1, 2)), (prepare_wrap, 'start_time', lambda p: '41'),
                                (os, 'getpgid', lambda p: 1), (lifecycle, 'pidfd_for', lambda p, start: 72),
                                (lifecycle, 'process_cgroup', lambda p: cg), (Path, 'read_text', text),
                                (prepare_wrap, 'ids', lambda p: {}),
                                (prepare_wrap, 'reap_pass', lambda *a: {'ok': True, 'problems': [], 'processes': []}),
                                (prepare_wrap, 'systemctl', lambda args, env: calls.append(args) or {'exit': 0}),
                                (os, 'close', close), (os, 'write', lambda fd, data: len(data)),
                                (os, 'pipe', lambda: (75, 74))):
            stack.enter_context(mock.patch.object(obj, key, value))
        rc = w.run()
    print(json.dumps({'rc': rc, 'pending': [sig for sig, _at in w.pending], 'systemctl': calls,
                      'after': _p11_disposition()}, default=str), flush=True)


class Pk1F6Rewrites(unittest.TestCase):
    """DC-PK1-LIFE Amendment 6 P12 (PK1-R-600): Grok's five cells (phase-rewrite-eio, exit-rewrite-eio, wrap-rewrite-eio,
    wrapper-rewrite-eio, exit-handler-raises) and their neighbours: a let-in signal whose record did not land is never
    lost (the child dies by it after the restore); prepare_wrap's pending list keeps a signal until the record carrying
    it was replaced."""

    def setUp(self):
        self.root = low24._root(self)

    def died_by(self, sig, code, got, err, **detail):
        """The child died by `sig` (never printed: it died in the mask's lift after the restore)."""
        detail = dict(detail, returncode=code, got=got, stderr=err)
        self.assertEqual((code, got), (-sig, None), detail)
        return detail

    def phase_cell(self, sig):
        code, got, err = _p11_run(self, self.root, '_p12_phase_child', sig.name)
        dest = self.root / 'm4/phases/measure.json'
        record = json.loads(dest.read_text()) if dest.exists() else None
        detail = self.died_by(sig, code, got, err, record=record, said=_p11_lines(self.root, 'said'))
        # the PASS of the first write is what is on disk: the rewrite with the cancel failed, so the process died by it
        self.assertEqual((record['status'], record['cancelled_by'], record.get('exit')), ('PASS', None, 0), detail)
        self.assertEqual(_p11_lines(self.root, 'writes'), ['null', str(int(sig))], detail)
        self.assertEqual(_p11_lines(self.root, 'fired'), ['HANDLER'], detail)
        # let in once: the forward ran once (to the released leader: not_held); the re-raise reached no handler
        self.assertEqual(_p11_lines(self.root, 'forwarded'), [json.dumps(['NoneType', int(signal.SIGTERM), 'not_held'])],
                         detail)
        self.assertTrue(any('the terminal record not written' in line and 'EIO' in line
                            for line in _p11_lines(self.root, 'said')), detail)

    def test_pk1_r600_phase_a_sigterm_let_in_whose_rewrite_fails_eio_kills_the_child(self):
        """Grok's phase-rewrite-eio (verify 5: the phase record stayed PASS / cancelled_by null, the process lived, rc 1
        only from the swallowed write)."""
        self.phase_cell(signal.SIGTERM)

    def test_pk1_r600_phase_a_sighup_let_in_whose_rewrite_fails_eio_kills_the_child(self):
        """The same by SIGHUP: the child dies by -1."""
        self.phase_cell(signal.SIGHUP)

    def exit_cell(self, mode):
        code, got, err = _p11_run(self, self.root, '_p12_exit_child', mode)
        record = json.loads((self.root / 'record.json').read_text()) if (self.root / 'record.json').exists() else None
        writes = [json.loads(line) for line in _p11_lines(self.root, 'writes')]
        detail = self.died_by(signal.SIGTERM, code, got, err, record=record, writes=writes,
                              said=_p11_lines(self.root, 'said'))
        self.assertEqual(_p11_lines(self.root, 'handled'), [str(int(signal.SIGTERM))], detail)  # let in once
        return record, writes, detail

    def test_pk1_r600_exit_a_rewrite_that_raises_after_a_let_in_kills_the_child(self):
        """Grok's exit-rewrite-eio: the first record (no cancel) is on disk, the rewrite with the cancel raised EIO."""
        record, writes, detail = self.exit_cell('rewrite-eio')
        self.assertEqual((record, writes), ({'cancelled_by': None, 'problems': [], 'status': 'PASS'},
                                            [[None, []], [int(signal.SIGTERM), []]]), detail)
        self.assertTrue(any('the terminal record not written' in line and 'EIO' in line
                            for line in _p11_lines(self.root, 'said')), detail)

    def test_pk1_r600_exit_a_handler_that_raises_during_the_let_in_is_entered_and_kills_the_child(self):
        """Grok's exit-handler-raises: the handler's OSError is caught under the re-set mask and entered as a fault
        (never escaping the Exit), the record is written again with it, and the signal let in is raised again."""
        record, writes, detail = self.exit_cell('handler-raises')
        self.assertEqual(len(writes), 2, detail)
        self.assertEqual((writes[0], writes[1][0], record['cancelled_by'], record['status']),
                         ([None, []], int(signal.SIGTERM), int(signal.SIGTERM), 'FAIL'), detail)
        self.assertEqual(record['problems'], writes[1][1], detail)
        self.assertTrue(len(writes[1][1]) == 1 and 'EIO' in writes[1][1][0] and 'injected handler' in writes[1][1][0],
                        detail)

    def test_pk1_r600_exit_a_handler_that_raises_before_it_records_kills_the_child(self):
        """A held handler that raised before it recorded anything: the rewrite after it lands without the cancel, so
        only the re-raise keeps the signal (never a live child whose record reads PASS without it)."""
        record, writes, detail = self.exit_cell('handler-raises-first')
        self.assertEqual([w[0] for w in writes], [None, None], detail)
        self.assertEqual((record['cancelled_by'], record['status'], len(record['problems'])), (None, 'FAIL', 1),
                         detail)

    def test_pk1_r600_wrapper_run_a_rewrite_that_raises_after_a_let_in_kills_the_child(self):
        """Grok's wrapper-rewrite-eio: wrapper.Run.run's second finish (the cancel) raised EIO before it wrote."""
        code, got, err = _p11_run(self, self.root, '_p12_run_child')
        finishes = [json.loads(line) for line in _p11_lines(self.root, 'finishes')]
        detail = self.died_by(signal.SIGTERM, code, got, err, finishes=finishes, said=_p11_lines(self.root, 'said'))
        self.assertEqual(finishes, [[0, 'DONE', 'normal', None], [1, 'DONE', 'normal', int(signal.SIGTERM)]], detail)
        self.assertTrue(any('the terminal record not written' in line and 'EIO' in line
                            for line in _p11_lines(self.root, 'said')), detail)

    def test_pk1_r600_prepare_wrap_a_write_failure_after_a_let_in_is_reported_and_kills_the_child(self):
        """Grok's wrap-rewrite-eio: finish caught the EIO of wrapper.json's write (said, exit 1); it reports the record
        not written to the Exit, so the SIGTERM let in is raised again; wrapper.json on disk is the body's (exit 0,
        DONE, no signal row)."""
        code, got, err = _p11_run(self, self.root, '_p12_wrap_child', 'rewrite-eio')
        path = self.root / 'out/wrapper.json'
        record = json.loads(path.read_text()) if path.exists() else None
        detail = self.died_by(signal.SIGTERM, code, got, err, record=record, said=_p11_lines(self.root, 'said'),
                              writes=_p11_lines(self.root, 'writes'), fallback=_p11_lines(self.root, 'fallback'))
        self.assertEqual((record['exit'], record['result'], record['signals']), (0, 'DONE', []), detail)
        self.assertEqual(_p11_lines(self.root, 'fallback'), ['[]', json.dumps([int(signal.SIGTERM)])], detail)
        self.assertTrue(any('wrapper.json not written' in line and 'EIO' in line
                            for line in _p11_lines(self.root, 'said')), detail)

    def test_pk1_r600_prepare_wrap_the_pending_list_keeps_a_signal_until_its_record_was_replaced(self):
        """The write of the record with the SIGTERM row fails (EIO) once and a SIGHUP comes; the next write lands.
        The SIGTERM stayed pending until a record carrying it was replaced: the record has both rows (never forwarded:
        no systemctl call), exit 1, FAIL; the process lives (that record carries every signal let in)."""
        code, got, err = _p11_run(self, self.root, '_p12_wrap_child', 'transient')
        path = self.root / 'out/wrapper.json'
        record = json.loads(path.read_text()) if path.exists() else None
        detail = {'returncode': code, 'got': got, 'stderr': err, 'record': record,
                  'writes': _p11_lines(self.root, 'writes'), 'fallback': _p11_lines(self.root, 'fallback')}
        self.assertEqual(code, 0, detail)
        rows = [(row['signal'], row['forwarded']) for row in record['signals']]
        self.assertEqual((got['rc'], record['exit'], record['result'], rows, got['pending'], got['systemctl'],
                          got['after']),
                         (1, 1, 'FAIL', [('SIGTERM', False), ('SIGHUP', False)], [], [], 'DFL'), detail)
        self.assertEqual(_p11_lines(self.root, 'fallback'),
                         ['[]', json.dumps([int(signal.SIGTERM)]),
                          json.dumps([int(signal.SIGTERM), int(signal.SIGHUP)])], detail)


class Pk1F6Reports(unittest.TestCase):
    """DC-PK1-LIFE Amendment 6 P12 (PK1-R-600): how a terminal writer reports a record it did not write to its Exit.
    Exit._write_terminal says whether the record LANDED (its writer returned, and not a lifecycle.NotWritten); the
    phase's and wrapper.Run.run's writers raise; prepare_wrap's three writers that catch their own write failure
    (Wrap.finish, the wrap entry's terminal, --reap's _reap_refused) return a NotWritten, an int equal to their rc."""

    def setUp(self):
        self.root = low24._root(self)
        (self.root / 'file').write_text('')  # a file where a record's directory would be: its write fails

    @staticmethod
    def raising(_ex):
        raise OSError(errno.EIO, 'injected write')

    def test_pk1_r600_write_terminal_lands_only_for_a_writer_that_returned_and_not_a_notwritten(self):
        got = {}
        for name, writer in (('zero', lambda _ex: 0), ('none', lambda _ex: None), ('one', lambda _ex: 1),
                             ('not-written', lambda _ex: lifecycle.NotWritten(1)), ('raised', self.raising)):
            said = []
            ex = lifecycle.Exit('r600', said.append)
            ex.terminal(writer)
            got[name] = (ex._write_terminal(), ex.rc, type(ex.rc).__name__, len(said))
        self.assertEqual(got, {'zero': (True, 0, 'int', 0), 'none': (True, None, 'NoneType', 0),
                               'one': (True, 1, 'int', 0), 'not-written': (False, 1, 'NotWritten', 0),
                               'raised': (False, 1, 'int', 1)})
        self.assertFalse(lifecycle.Exit('r600-none', [].append)._write_terminal())  # no record: nothing landed
        self.assertEqual((lifecycle.NotWritten(4), json.dumps({'exit': lifecycle.NotWritten(4)})), (4, '{"exit": 4}'))

    def test_pk1_r600_prepare_wrap_finish_reports_a_record_it_did_not_write(self):
        said = []
        w = prepare_wrap.Wrap.__new__(prepare_wrap.Wrap)
        w.say, w.rec = said.append, {'signals': []}
        w.out = self.root / 'file' / 'out'
        failed = (w.finish(0, result='DONE'), w.finish(4, result='FAIL'))
        w.out = self.root / 'out'
        landed = w.finish(0, result='DONE')
        self.assertEqual([(type(rc).__name__, rc) for rc in failed + (landed,)],
                         [('NotWritten', 1), ('NotWritten', 4), ('int', 0)], said)
        self.assertEqual(len([line for line in said if 'wrapper.json not written' in line]), 2, said)

    def test_pk1_r600_reap_refused_reports_a_reap_record_it_did_not_write(self):
        said = []
        failed = prepare_wrap._reap_refused(self.root / 'file' / 'w', said.append, 'refused')
        landed = prepare_wrap._reap_refused(self.root / 'w', said.append, 'refused')
        self.assertEqual([(type(rc).__name__, rc) for rc in (failed, landed)], [('NotWritten', 1), ('int', 1)], said)
        self.assertEqual(json.loads((self.root / 'w/reap.json').read_text())['problems'], ['refused'])

    def test_pk1_r600_the_wrap_entrys_terminal_reports_a_record_it_did_not_write(self):
        """prepare_wrap.wrap: a fault before Wrap.run (the --out check raised EIO) is written to an exclusively created
        wrapper.json in --out; --out that is gone: the record is not written, its rc a NotWritten; --out empty: 1."""
        said = []
        ls = locks.LockSet.fixture(self.root / 'locks')
        (self.root / 'empty').mkdir()

        def out_empty(_where, _say):
            raise OSError(errno.EIO, 'injected out check')
        with mock.patch.object(prepare_wrap, 'out_empty', out_empty):
            failed = prepare_wrap.wrap(self.root / 'gone', ls, ['stub'], None, said.append)
            landed = prepare_wrap.wrap(self.root / 'empty', ls, ['stub'], None, said.append)
        self.assertEqual([(type(rc).__name__, rc) for rc in (failed, landed)], [('NotWritten', 1), ('int', 1)], said)
        self.assertEqual(json.loads((self.root / 'empty/wrapper.json').read_text())['reason'], 'WRAPPER_ERROR')
        self.assertTrue(any('wrapper.json not written' in line for line in said), said)


# ---- fix 6b: DC-PK1-LIFE Amendment 7 P13 (PK1-F6-BODY, PK1-F6-IGN) ----------------------------------------------------
# P13: every signal a held handler took between its install and its restore is discharged only by a LANDED terminal
# record that carries it. A terminal write that did not land (it raised, or returned a NotWritten) leaves the signals
# its writer had to record owed, with the let-in ones; every owed signal is raised again after the restore, under the
# mask, with SIG_DFL as its disposition for that re-raise (a caller's SIG_IGN never swallows a signal the entry point's
# own handler took). Each cell runs in a child this test starts; the child signals only ITSELF and appends what it saw
# to files at once (it dies before it could print).

def _p13_dispose(sig, disposition):
    """The held signals at their default (as _p11_default), then `sig` ignored when `disposition` is 'ign' (a process
    started with it ignored, as under nohup)."""
    _p11_default()
    if disposition == 'ign':
        signal.signal(sig, signal.SIG_IGN)


def _p13_phase_child(root, sig_name, disposition):
    """PK1-F6-BODY and PK1-F6-IGN through run_phase on the _Sweep fakes (the leader ends 0, the scope is empty), with
    `sig_name` at `disposition` ('dfl' or 'ign') before the phase: the child sends it to ITSELF in the body (inside
    wait_end, the leader still held: the phase's own handler takes it and forwards SIGTERM to the leader through the
    fakes), and collect.bound_json fails with EIO on the phase record's FIRST write (the terminal record, which would
    carry the cancel). Each write's cancel goes to `writes`, each forward to `forwarded`."""
    root = Path(root)
    sig = signal.Signals[sig_name]
    _p13_dispose(sig, disposition)
    case = _Sweep(root, 'reap_pass')
    pid = case.pids[0]
    (root / case.first / 'cgroup.events').write_text('populated 0\n')
    gate = mock.Mock(cgroup='/' + case.first, child=mock.Mock(pid=pid, wait=lambda **kw: 0),
                     abort=lambda: None, release=lambda: True)
    real_bound, real_send = phases.collect.bound_json, lifecycle.send

    def wait_end(child, deadline):
        _p11_note(root, 'fired', _p11_disposition(sig))
        os.kill(os.getpid(), sig)  # in the body: the phase's own held handler takes it here
        return 0, deadline - 0.9, False

    def bound(evidence, path, data):
        if Path(path).name == 'measure.json':
            _p11_note(root, 'writes', json.dumps(data.get('cancelled_by')))
            if len(_p11_lines(root, 'writes')) == 1:
                raise OSError(errno.EIO, 'injected first write')
        return real_bound(evidence, path, data)

    def send(held, signum):
        result = real_send(held, signum)
        _p11_note(root, 'forwarded', json.dumps([type(held).__name__, int(signum)]))
        return result
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        for obj, key, value in ((os, 'environ', {'HOH_EVIDENCE_DIR': str(root), 'HOH_M4_LOCKS': 'fake',
                                                 'HOH_M4_EXEC_ID': 'p13-' + sig_name}),
                                (phases.locks, 'verify_inherited', lambda _env: {'exec_id': 'fake', 'gate': False}),
                                (phases.client, 'from_env', lambda request: {'ok': True}),
                                (lifecycle, 'Scoped', lambda *a, **kw: gate), (lifecycle, 'bounded', lambda limit: limit),
                                (phases, 'wait_end', wait_end), (phases, 'STOP_GRACE', 0.05),
                                (phases.collect, 'bound_json', bound), (lifecycle, 'send', send)):
            stack.enter_context(mock.patch.object(obj, key, value))
        rc = phases.run_phase('measure', ['stub'], None, {p: 1 for p in phases.PHASES}, _p12_said(root))
    print(json.dumps({'rc': rc, 'sent': case.sent, 'after': _p11_disposition(sig)}, default=str), flush=True)


def _p13_run_child(root):
    """PK1-F6-BODY through wrapper.Run.run on the fakes of _p12_run_child (the workload ends 0, the guardian's cleanup is
    proven): the child sends SIGTERM to ITSELF in the body (inside the guardian's cleanup, after the workload ended:
    Run.cancel takes it and sends SIGTERM to the held workload through the fakes), and the terminal record's FIRST
    write (`finish`) raises EIO before anything is written. Each finish call goes to `finishes`."""
    _p11_default()
    root = Path(root)
    case = _Sweep(root, 'reap_pass')
    pid, cg = case.pids[0], '/' + case.first
    r = wrapper.Run.__new__(wrapper.Run)
    r.rec, r.out, r.a, r.scope_max_s, r.exec_id = {'cpu_isolation': {}}, root, mock.Mock(cpus=None), 60, 'pk1f6b'
    r.child_fd, r.stop = None, {'signal': None, 'at': None, 'killed': False}
    r.held = locks.Held(case.pidfd(case.outside), case.pidfd(case.outside), [])
    r.guardian_fd = case.pidfd(case.pids[1])
    r.workload_env, r.say = (lambda: {}), _p12_said(root)
    r.register = lambda item: True
    r.work_deadline = lambda: time.monotonic() + 60
    r.guardian_alive = lambda: True

    def cleanup(reason):
        _p11_note(root, 'fired', _p11_disposition())
        os.kill(os.getpid(), signal.SIGTERM)  # in the body: Run.cancel, the held handler, takes it here
        return {'ok': True, 'proof': {'ok': True}}
    r.guardian_cleanup = cleanup
    gate = mock.Mock(child=mock.Mock(pid=pid, wait=lambda **kw: 0), cgroup=cg, release=lambda: None,
                     abort=lambda: None)

    def finish(rc, **kw):
        _p11_note(root, 'finishes', json.dumps([rc, kw.get('result'), kw.get('reason'), kw.get('cancelled_by')]))
        raise OSError(errno.EIO, 'injected first write')
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        for obj, key, value in ((lifecycle, 'Scoped', lambda *a, **kw: gate),
                                (wrapper, 'identity', lambda p: {'pid': p, 'start': '41', 'cgroup': cg}),
                                (lifecycle, 'process_cgroup', lambda p: proc.process_cgroup(p)),
                                (wrapper, 'observe_cpus', lambda x: {})):
            stack.enter_context(mock.patch.object(obj, key, value))
        rc = r.run(['stub'], finish)
    print(json.dumps({'rc': rc, 'sent': case.sent, 'after': _p11_disposition()}, default=str), flush=True)


def _p13_wrap_child(root, mode):
    """PK1-F6-BODY through prepare_wrap's Wrap.run on the fakes of _p11_wrap_child (the command exits 0, the reap pass
    proves the scope empty); every write of wrapper.json that carries a signal row fails with EIO (finish catches it).
    `late` (fix 6's bodyprobe): the reap pass sends SIGTERM to this process after the forward loop ended (on_signal
    puts it on the pending list), the body's own DONE record lands without it, and the Exit's first terminal write (the
    record with its row) fails. `row`: SIGTERM comes before the forward loop (as the gate starts), the loop forwards it
    and its row's write fails, so does the failure record's (failed_run): the body's NotWritten, then the Exit's
    terminal. Each write attempt's rows go to `writes`, each forward to `systemctl`."""
    _p11_default()
    root = Path(root)
    w = prepare_wrap.Wrap.__new__(prepare_wrap.Wrap)
    w.out, w.env, w.unit, w.exec_id = root / 'out', {}, 'hoh-m4-prepare-p13.scope', 'p13'
    w.out.mkdir()
    w.ls = locks.LockSet.fixture(root / 'locks')
    cg = '/' + w.unit
    w.argv, w.pending, w.rec, w.root, w.say = ['stub'], [], {'signals': []}, None, _p12_said(root)
    w.forward_grace, w.kill_grace, w.lock_fd, w.right = 0, 0, -1, None
    w.scope_argv = lambda: []
    w.take_lock = lambda: setattr(w, 'lock_fd', 71)

    def close(fd):
        assert fd in (71, 72, 73, 74, 75), fd

    def show(unit, env):
        return {'Id': unit, 'ControlGroup': cg, 'InvocationID': 'ours', 'LoadState': 'loaded', 'exit': 0}

    class Gate(proc.Gated):
        def __init__(self, *a, **kw):
            if mode == 'row':
                _p11_note(root, 'fired', _p11_disposition())
                os.kill(os.getpid(), signal.SIGTERM)  # before the forward loop: on_signal, then the loop forwards it
            self.child = mock.Mock(pid=5000001, poll=lambda: None, wait=lambda **kw: 0)
            self.w = 74

    def reap_pass(*a):
        if mode == 'late':
            _p11_note(root, 'fired', _p11_disposition())
            os.kill(os.getpid(), signal.SIGTERM)  # after the forward loop ended: on_signal, the pending list
        return {'ok': True, 'problems': [], 'processes': []}
    real_text, real_write = Path.read_text, w.write

    def text(path, *a, **kw):
        if str(path) == '/proc/self/fdinfo/72':
            return 'Pid:\t5000001\n'
        return real_text(path, *a, **kw)

    def write():
        rows = [row['signal'] for row in w.rec.get('signals', [])]
        _p11_note(root, 'writes', json.dumps(rows))
        if rows:
            raise OSError(errno.EIO, 'injected write')
        return real_write()
    w.write = write
    with contextlib.ExitStack() as stack:
        for obj, key, value in ((prepare_wrap.disk, 'on_disk', lambda _p: True),
                                (prepare_wrap, 'loaded_scopes', lambda *a: []), (prepare_wrap, 'Gated', Gate),
                                (prepare_wrap, 'process_cgroup', lambda p: cg), (prepare_wrap, 'show', show),
                                (lifecycle, 'cgroup_id', lambda c: (1, 2)), (prepare_wrap, 'start_time', lambda p: '41'),
                                (os, 'getpgid', lambda p: 1), (lifecycle, 'pidfd_for', lambda p, start: 72),
                                (lifecycle, 'process_cgroup', lambda p: cg), (Path, 'read_text', text),
                                (prepare_wrap, 'ids', lambda p: {}), (prepare_wrap, 'reap_pass', reap_pass),
                                (prepare_wrap, 'systemctl', lambda args, env: _p11_note(root, 'systemctl', json.dumps(args))
                                 or {'exit': 0}),
                                (os, 'close', close), (os, 'write', lambda fd, data: len(data)),
                                (os, 'pipe', lambda: (75, 74))):
            stack.enter_context(mock.patch.object(obj, key, value))
        rc = w.run()
    print(json.dumps({'rc': rc, 'pending': [sig for sig, _at in w.pending], 'after': _p11_disposition()},
                     default=str), flush=True)


def _p13_exit_child(root, sig_name, mode):
    """PK1-F6-IGN through a generic Exit (fix 6's ignprobe): `sig_name` ignored before the Exit (as under nohup); the
    Exit holds SIGTERM and SIGHUP. Its writer's first run sends `sig_name` to this process (pending under the mask: let
    in, the handler records it); the second (the rewrite with the cancel) raises EIO before it writes (`rewrite-eio`)
    or lands (`rewrite-lands`: the control, the record carries the cancel and the process lives)."""
    root = Path(root)
    sig = signal.Signals[sig_name]
    _p13_dispose(sig, 'ign')
    state = {'sig': None}

    def handler(got, _frame):
        _p11_note(root, 'handled', str(int(got)))
        state['sig'] = int(got)

    def write(ex):
        seen = state['sig']
        _p11_note(root, 'writes', json.dumps(seen))
        if len(_p11_lines(root, 'writes')) == 1:
            os.kill(os.getpid(), sig)
        elif mode == 'rewrite-eio':
            raise OSError(errno.EIO, 'injected rewrite')
        (root / 'record.json').write_text(json.dumps({'cancelled_by': seen, 'status': 'PASS' if seen is None else 'FAIL'}))
        return 0 if seen is None else 1
    with lifecycle.Exit('p13', _p12_said(root)) as ex:
        ex.terminal(write)
        ex.handler(signal.SIGTERM, handler)
        ex.handler(signal.SIGHUP, handler)
    print(json.dumps({'rc': ex.rc, 'after': [_p11_disposition(s) for s in (signal.SIGTERM, signal.SIGHUP)]}),
          flush=True)


class Pk1F6bSignals(unittest.TestCase):
    """DC-PK1-LIFE Amendment 7 P13 (PK1-F6-BODY, PK1-F6-IGN): a signal a held handler took in the BODY (before the
    Exit's mask) whose terminal record's write did not land is owed as a let-in one is (the child dies by it, through
    each entry point with handlers: prepare_wrap's Wrap.run, run_phase, wrapper.Run.run); an owed signal is raised again
    with SIG_DFL as its disposition, so one ignored at the child's start (SIGHUP or SIGTERM) still ends the child. Never
    a live child whose record on disk lacks a signal its handler took."""

    def setUp(self):
        self.root = low24._root(self)

    def died_by(self, sig, code, got, err, **detail):
        """The child died by `sig` (never printed: it died in the mask's lift after the restore)."""
        detail = dict(detail, returncode=code, got=got, stderr=err)
        self.assertEqual((code, got), (-sig, None), detail)
        return detail

    def said(self, *words):
        return any(all(word in line for word in words) for line in _p11_lines(self.root, 'said'))

    def wrap_cell(self, mode):
        code, got, err = _p11_run(self, self.root, '_p13_wrap_child', mode)
        path = self.root / 'out/wrapper.json'
        record = json.loads(path.read_text()) if path.exists() else None
        detail = self.died_by(signal.SIGTERM, code, got, err, record=record, said=_p11_lines(self.root, 'said'),
                              writes=_p11_lines(self.root, 'writes'), systemctl=_p11_lines(self.root, 'systemctl'))
        self.assertEqual(_p11_lines(self.root, 'fired'), ['HANDLER'], detail)  # the preparation's handler took it
        self.assertTrue(self.said('wrapper.json not written', 'EIO'), detail)
        return record, detail

    def test_pk1_f6_body_prepare_wrap_a_signal_pending_after_the_forward_loop_whose_first_terminal_write_fails_kills_the_child(self):
        """Fix 6's bodyprobe (lane3/bodyprobe.log: rc 1, the process lived, wrapper.json exit 0 DONE without the row,
        the SIGTERM left on the pending list): the Exit's first terminal write (the record with the late row) fails
        EIO; its NotWritten names the pending SIGTERM, so the child dies by it. What is on disk is the body's DONE."""
        record, detail = self.wrap_cell('late')
        self.assertEqual((record['exit'], record['result'], record['signals']), (0, 'DONE', []), detail)
        self.assertEqual(_p11_lines(self.root, 'writes')[-1], json.dumps(['SIGTERM']), detail)  # the late row's write
        self.assertEqual(_p11_lines(self.root, 'systemctl'), [], detail)  # after the loop: never forwarded

    def test_pk1_f6_body_prepare_wrap_a_signal_the_forward_loop_took_whose_row_never_landed_kills_the_child(self):
        """A further cell of the class (fix 6b): the forward loop takes the SIGTERM (its row: forwarded or not), the
        row's write fails EIO, so does the failure record's (failed_run's finish: a NotWritten the body returns). Before
        P13 the Exit's terminal saw nothing late and returned None (landed): the child lived, rc 1, with a wrapper.json
        on disk that lacks the row. The row is a signal no landed record carries: the Exit's terminal writes it again,
        and when that fails too, its NotWritten names it and the child dies by it."""
        record, detail = self.wrap_cell('row')
        self.assertEqual(record.get('signals'), [], detail)  # on disk: the identity record, before the loop took it
        self.assertNotIn('exit', record, detail)
        self.assertEqual(_p11_lines(self.root, 'writes')[-1], json.dumps(['SIGTERM']), detail)

    def phase_cell(self, sig, disposition):
        code, got, err = _p11_run(self, self.root, '_p13_phase_child', sig.name, disposition)
        dest = self.root / 'm4/phases/measure.json'
        detail = self.died_by(sig, code, got, err, record=dest.exists(), said=_p11_lines(self.root, 'said'),
                              writes=_p11_lines(self.root, 'writes'), forwarded=_p11_lines(self.root, 'forwarded'))
        self.assertFalse(dest.exists(), detail)  # no record at all: never a stale PASS
        self.assertEqual(_p11_lines(self.root, 'fired'), ['HANDLER'], detail)  # the phase's handler took it
        self.assertEqual(_p11_lines(self.root, 'writes'), [str(int(sig))], detail)  # the one write carried it, failed
        self.assertEqual(_p11_lines(self.root, 'forwarded'), [json.dumps(['Verified', int(signal.SIGTERM)])], detail)
        self.assertTrue(self.said('the terminal record not written', 'EIO'), detail)

    def test_pk1_f6_body_phase_a_sigterm_taken_in_the_body_whose_first_terminal_write_fails_kills_the_child(self):
        """run_phase: a cancel its handler took in the body (cancelled_by read by the terminal record), and the
        record's first write fails EIO: before P13 the child lived, rc 1, nothing on disk carried the cancel."""
        self.phase_cell(signal.SIGTERM, 'dfl')

    def test_pk1_f6_body_phase_a_sighup_taken_in_the_body_whose_first_terminal_write_fails_kills_the_child(self):
        self.phase_cell(signal.SIGHUP, 'dfl')

    def test_pk1_f6_body_wrapper_run_a_cancel_taken_in_the_body_whose_first_terminal_write_fails_kills_the_child(self):
        """wrapper.Run.run: Run.cancel took a SIGTERM in the body (after the workload ended), the terminal record's first
        write (finish) raised EIO: before P13 the child lived, rc 1. What is on disk is the body's wrapper.json written
        before the wait (no exit, no result): never a stale success."""
        code, got, err = _p11_run(self, self.root, '_p13_run_child')
        path = self.root / 'wrapper.json'
        record = json.loads(path.read_text()) if path.exists() else None
        finishes = [json.loads(line) for line in _p11_lines(self.root, 'finishes')]
        detail = self.died_by(signal.SIGTERM, code, got, err, record=record, finishes=finishes,
                              said=_p11_lines(self.root, 'said'))
        self.assertEqual(finishes, [[1, 'DONE', 'normal', int(signal.SIGTERM)]], detail)
        self.assertEqual(_p11_lines(self.root, 'fired'), ['HANDLER'], detail)
        self.assertTrue(record is not None and 'exit' not in record and 'result' not in record, detail)
        self.assertTrue(self.said('the terminal record not written', 'EIO'), detail)

    def exit_cell(self, sig, mode):
        code, got, err = _p11_run(self, self.root, '_p13_exit_child', sig.name, mode)
        record = json.loads((self.root / 'record.json').read_text()) if (self.root / 'record.json').exists() else None
        writes = _p11_lines(self.root, 'writes')
        detail = {'returncode': code, 'got': got, 'stderr': err, 'record': record, 'writes': writes,
                  'said': _p11_lines(self.root, 'said')}
        self.assertEqual(_p11_lines(self.root, 'handled'), [str(int(sig))], detail)  # let in once, its handler ran
        self.assertEqual(writes, ['null', str(int(sig))], detail)
        return code, got, err, record, detail

    def test_pk1_f6_ign_exit_a_sighup_ignored_at_start_let_in_whose_rewrite_fails_kills_the_child(self):
        """Fix 6's ignprobe (lane5/ignprobe-summary.json: exit-ignored-hup-eio rc 0, the record PASS without the
        cancel): SIGHUP ignored before the Exit, let in, its rewrite fails EIO: the re-raise takes SIG_DFL, so the
        child dies by -1 although the restore put the caller's SIG_IGN back."""
        code, got, err, record, detail = self.exit_cell(signal.SIGHUP, 'rewrite-eio')
        self.died_by(signal.SIGHUP, code, got, err, record=record, writes=detail['writes'], said=detail['said'])
        self.assertEqual(record, {'cancelled_by': None, 'status': 'PASS'}, detail)

    def test_pk1_f6_ign_exit_a_sigterm_ignored_at_start_let_in_whose_rewrite_fails_kills_the_child(self):
        code, got, err, record, detail = self.exit_cell(signal.SIGTERM, 'rewrite-eio')
        self.died_by(signal.SIGTERM, code, got, err, record=record, writes=detail['writes'], said=detail['said'])
        self.assertEqual(record, {'cancelled_by': None, 'status': 'PASS'}, detail)

    def test_pk1_f6_ign_exit_a_landed_rewrite_keeps_the_callers_sig_ign(self):
        """The control: SIGHUP ignored before the Exit, let in, the rewrite with the cancel LANDS: nothing is owed, the
        child lives (rc 1, the record carries the cancel) and the caller's SIG_IGN is back after the restore (P13's
        SIG_DFL is the disposition of a re-raise only)."""
        code, got, err, record, detail = self.exit_cell(signal.SIGHUP, 'rewrite-lands')
        self.assertEqual(code, 0, detail)
        self.assertEqual((got['rc'], got['after'], record), (1, ['DFL', 'IGN'], {'cancelled_by': int(signal.SIGHUP),
                                                                                 'status': 'FAIL'}), detail)

    def test_pk1_f6_ign_phase_a_sighup_ignored_at_start_taken_in_the_body_whose_first_write_fails_kills_the_child(self):
        """run_phase under SIGHUP ignored at its start (nohup): its handler takes the SIGHUP in the body, the record's
        first write fails EIO: the child dies by -1."""
        self.phase_cell(signal.SIGHUP, 'ign')

    def test_pk1_f6_ign_phase_a_sigterm_ignored_at_start_taken_in_the_body_whose_first_write_fails_kills_the_child(self):
        self.phase_cell(signal.SIGTERM, 'ign')


def _p13_named_child(root, mode):
    """A generic Exit holding SIGTERM and SIGHUP whose handler took SIGTERM in the BODY (this child sent it to ITSELF
    inside the with block, before the Exit's mask): its writer reports the record not written, `named`: a NotWritten
    naming the cancel it read; `raised`: it raises EIO, and the handlers' `taken` reader shows the cancel."""
    _p11_default()
    root = Path(root)
    state = {'sig': None}

    def handler(got, _frame):
        _p11_note(root, 'handled', str(int(got)))
        state['sig'] = int(got)

    def write(_ex):
        _p11_note(root, 'writes', json.dumps(state['sig']))
        if mode == 'raised':
            raise OSError(errno.EIO, 'injected write')
        return lifecycle.NotWritten(1, signals=[state['sig']] if state['sig'] is not None else [])
    with lifecycle.Exit('p13', _p12_said(root)) as ex:
        ex.terminal(write)
        taken = (lambda: () if state['sig'] is None else (state['sig'],)) if mode == 'raised' else None
        ex.handler(signal.SIGTERM, handler, taken=taken)
        ex.handler(signal.SIGHUP, handler, taken=taken)
        os.kill(os.getpid(), signal.SIGTERM)  # in the body: the held handler takes it before the mask
    print(json.dumps({'rc': ex.rc, 'after': _p11_disposition()}), flush=True)


class Pk1F6bReports(unittest.TestCase):
    """DC-PK1-LIFE Amendment 7 P13 (PK1-F6-BODY): what a terminal write that did not land had to record. A NotWritten
    names its signals (an int like any rc); Exit._write_terminal's `unlanded` is a NotWritten's own signals, or, for a
    writer that raised, every signal the handlers' `taken` readers show (each reader read once, only then); the handler
    installed is `fn` itself (P9's identity), its reader kept beside its hold; prepare_wrap's finish names every signal
    no landed wrapper.json carries (the pending list and the rows after the last landed write)."""

    def setUp(self):
        self.root = low24._root(self)

    def test_pk1_f6b_a_notwritten_names_its_signals_and_stays_an_int(self):
        both = lifecycle.NotWritten(1, signals=[int(signal.SIGHUP), signal.SIGTERM])
        self.assertEqual((both, type(both).__name__, both.signals, json.dumps({'exit': both})),
                         (1, 'NotWritten', frozenset({signal.SIGTERM, signal.SIGHUP}), '{"exit": 1}'))
        self.assertEqual((lifecycle.NotWritten(4).signals, lifecycle.NotWritten(4, signals=()).signals),
                         (frozenset(), frozenset()))
        self.assertTrue(all(isinstance(sig, signal.Signals) for sig in both.signals), both.signals)

    def test_pk1_f6b_write_terminal_unlanded_is_a_notwritten_s_signals_or_a_raised_writer_s_handler_state(self):
        installed, reads = {}, []

        def fake_signal(sig, fn):
            old = installed.get(int(sig), signal.SIG_DFL)
            installed[int(sig)] = fn
            return old

        def fn(_sig, _frame):
            pass

        def taken():
            reads.append('read')
            return [int(signal.SIGTERM)]

        def raising(_ex):
            raise OSError(errno.EIO, 'injected write')
        got = {}
        with mock.patch.object(signal, 'signal', fake_signal):
            for name, writer in (('landed', lambda _ex: 0), ('none', lambda _ex: None),
                                 ('not-written', lambda _ex: lifecycle.NotWritten(1, signals=[signal.SIGHUP])),
                                 ('not-written-unnamed', lambda _ex: lifecycle.NotWritten(1)), ('raised', raising)):
                ex = lifecycle.Exit('p13', [].append)
                ex.terminal(writer)
                ex.handler(signal.SIGTERM, fn, taken=taken)
                ex.handler(signal.SIGHUP, fn, taken=taken)
                self.assertTrue(installed[int(signal.SIGTERM)] is fn and installed[int(signal.SIGHUP)] is fn,
                                'P9: the handler installed is fn itself, never a wrapper')
                reads.clear()
                got[name] = (ex._write_terminal(), ex.unlanded, len(reads))
        self.assertEqual(got, {'landed': (True, frozenset(), 0), 'none': (True, frozenset(), 0),
                               'not-written': (False, frozenset({signal.SIGHUP}), 0),
                               'not-written-unnamed': (False, frozenset(), 0),
                               'raised': (False, frozenset({signal.SIGTERM}), 1)})  # one reader, read once

    def test_pk1_f6b_a_notwritten_naming_a_signal_the_body_took_kills_the_child(self):
        """A generic Exit: its handler took SIGTERM in the body, its writer's NotWritten names it: the child dies by
        it (no let-in, no reader)."""
        code, got, err = _p11_run(self, self.root, '_p13_named_child', 'named')
        detail = {'returncode': code, 'got': got, 'stderr': err, 'writes': _p11_lines(self.root, 'writes')}
        self.assertEqual((code, got), (-signal.SIGTERM, None), detail)
        self.assertEqual((_p11_lines(self.root, 'handled'), _p11_lines(self.root, 'writes')),
                         ([str(int(signal.SIGTERM))], [str(int(signal.SIGTERM))]), detail)

    def test_pk1_f6b_a_raising_writer_owes_what_the_handlers_taken_reader_shows_and_kills_the_child(self):
        code, got, err = _p11_run(self, self.root, '_p13_named_child', 'raised')
        detail = {'returncode': code, 'got': got, 'stderr': err, 'said': _p11_lines(self.root, 'said')}
        self.assertEqual((code, got), (-signal.SIGTERM, None), detail)
        self.assertTrue(any('the terminal record not written' in line for line in _p11_lines(self.root, 'said')),
                        detail)

    def test_pk1_f6b_prepare_wrap_finish_names_the_rows_no_landed_write_carried_and_unrecorded_the_pending_too(self):
        """finish's NotWritten names the signal rows after the last landed write (what it had to make durable); the
        handlers' reader (`unrecorded`) shows those and the pending list (what _fallback would add as late rows)."""
        said = []
        w = prepare_wrap.Wrap.__new__(prepare_wrap.Wrap)
        w.say, w.pending = said.append, [(signal.SIGHUP, 1.0)]
        w.rec = {'signals': [{'signal': 'SIGTERM', 'received_mono': 0.5, 'forwarded': True}]}
        (self.root / 'file').write_text('')
        w.out = self.root / 'file' / 'out'
        failed = w.finish(1, result='FAIL')
        self.assertEqual((type(failed).__name__, failed, failed.signals, w.durable, w.unrecorded()),
                         ('NotWritten', 1, frozenset({signal.SIGTERM}), 0, [signal.SIGHUP, signal.SIGTERM]), said)
        w.out = self.root
        landed = w.finish(1, result='FAIL')
        self.assertEqual((type(landed).__name__, w.durable, w.unrecorded()), ('int', 1, [signal.SIGHUP]), said)
        w.rec['signals'].append({'signal': 'SIGINT', 'received_mono': 0.7, 'forwarded': False})
        self.assertEqual(w.unrecorded(), [signal.SIGHUP, signal.SIGINT])


# ---- fix 6c: DC-PK1-LIFE Amendment 8 P14 (PK1-F6B-Q1) -----------------------------------------------------------------
# P14: no signal delivered during the hold is discarded by a restored SIG_IGN. The hold lasts until the mask is lifted: a
# held signal still pending after the restore (it came after the terminal record's last check) is owed like P13's and
# takes SIG_DFL for its delivery at the lift, whatever the restored disposition. Each cell runs in a child this test
# starts, with `sig` ignored at its start (as under nohup: `caller` 'ign') or given the caller's own handler (`caller`
# 'handler'); the other held signals at their default. The child signals only ITSELF, once, at `point`: 'restore' is the
# hook of test_pk1_r500_p11_a_signal_after_the_last_check_kills_the_child_after_its_record (the first handler restore
# begins: after the record's last check, under the Exit's mask); 'lift' as the mask is lifted (the last SIG_SETMASK);
# 'ign' as the caller's SIG_IGN is put back; 'none' never (the control). The record lands without the signal (no handler
# runs for it), so the child either dies by it or, in the control, lives with the caller's disposition back.

def _p14_hook(root, sig, point, stack):
    real_signal, real_mask = signal.signal, signal.pthread_sigmask

    def fire(at):
        if not _p11_lines(root, 'fired'):
            _p11_note(root, 'fired', json.dumps([at, _p11_disposition(sig)]))
            os.kill(os.getpid(), sig)

    def install(s, fn):  # after the installs, the only signal.signal calls are the handlers' restores (and P13/P14's)
        if (point == 'restore' and fn in (signal.SIG_DFL, signal.SIG_IGN)) or (point == 'ign' and fn is signal.SIG_IGN):
            fire(point)
        return real_signal(s, fn)

    def mask(how, sigs):
        if point == 'lift' and how == signal.SIG_SETMASK:  # no let-in in these cells: the one SETMASK is the lift
            fire(point)
        return real_mask(how, sigs)
    stack.enter_context(mock.patch.object(signal, 'signal', install))
    stack.enter_context(mock.patch.object(signal, 'pthread_sigmask', mask))


def _p14_exit(root, unrestored=None):
    """A generic Exit holding SIGTERM and SIGHUP; its writer records the cancel its handler saw (PASS without one).
    `unrestored`: that signal's hold restore raises (an injected EIO)."""
    state = {'sig': None}

    def handler(got, _frame):
        _p11_note(root, 'handled', str(int(got)))
        state['sig'] = int(got)

    def write(_ex):
        _p11_note(root, 'writes', json.dumps(state['sig']))
        (root / 'record.json').write_text(json.dumps({'cancelled_by': state['sig'],
                                                      'status': 'PASS' if state['sig'] is None else 'FAIL'}))
        return 0 if state['sig'] is None else 1
    def broken():
        raise OSError(errno.EIO, 'injected restore')
    with lifecycle.Exit('p14', _p12_said(root)) as ex:
        ex.terminal(write)
        ex.handler(signal.SIGTERM, handler)
        ex.handler(signal.SIGHUP, handler)
        ex.handlers = [hold._replace(restore=broken) if hold.sig == unrestored else hold for hold in ex.handlers]
    return ex.rc


def _p14_phase(root):
    """run_phase on the _Sweep fakes of _p11_phase_child's success path (the leader ends 0, the scope is empty); each
    forward its handler makes goes to `forwarded`."""
    case = _Sweep(root, 'reap_pass')
    pid = case.pids[0]
    (root / case.first / 'cgroup.events').write_text('populated 0\n')
    gate = mock.Mock(cgroup='/' + case.first, child=mock.Mock(pid=pid, wait=lambda **kw: 0),
                     abort=lambda: None, release=lambda: True)
    real_send = lifecycle.send

    def send(held, signum):
        result = real_send(held, signum)
        _p11_note(root, 'forwarded', json.dumps([type(held).__name__, int(signum), str(result)]))
        return result
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        for obj, key, value in ((os, 'environ', {'HOH_EVIDENCE_DIR': str(root), 'HOH_M4_LOCKS': 'fake',
                                                 'HOH_M4_EXEC_ID': 'p14'}),
                                (phases.locks, 'verify_inherited', lambda _env: {'exec_id': 'fake', 'gate': False}),
                                (phases.client, 'from_env', lambda request: {'ok': True}),
                                (lifecycle, 'Scoped', lambda *a, **kw: gate), (lifecycle, 'bounded', lambda limit: limit),
                                (phases, 'wait_end', lambda child, deadline: (0, deadline - 0.9, False)),
                                (phases, 'STOP_GRACE', 0.05), (lifecycle, 'send', send)):
            stack.enter_context(mock.patch.object(obj, key, value))
        return phases.run_phase('measure', ['stub'], None, {p: 1 for p in phases.PHASES}, _p12_said(root))


def _p14_run(root):
    """wrapper.Run.run on the fakes of _p11_run_child (the workload ends 0, the guardian's cleanup is proven); each
    finish call (its terminal record) goes to `finishes`."""
    case = _Sweep(root, 'reap_pass')
    pid, cg = case.pids[0], '/' + case.first
    r = wrapper.Run.__new__(wrapper.Run)
    r.rec, r.out, r.a, r.scope_max_s, r.exec_id = {'cpu_isolation': {}}, root, mock.Mock(cpus=None), 60, 'pk1f6c'
    r.child_fd, r.stop = None, {'signal': None, 'at': None, 'killed': False}
    r.held = locks.Held(case.pidfd(case.outside), case.pidfd(case.outside), [])
    r.guardian_fd = case.pidfd(case.pids[1])
    r.workload_env, r.say = (lambda: {}), _p12_said(root)
    r.register = lambda item: True
    r.work_deadline = lambda: time.monotonic() + 60
    r.guardian_alive = lambda: True
    r.guardian_cleanup = lambda reason: {'ok': True, 'proof': {'ok': True}}
    gate = mock.Mock(child=mock.Mock(pid=pid, wait=lambda **kw: 0), cgroup=cg, release=lambda: None,
                     abort=lambda: None)

    def finish(rc, **kw):
        _p11_note(root, 'finishes', json.dumps([rc, kw.get('result'), kw.get('reason'), kw.get('cancelled_by')]))
        return rc
    with contextlib.ExitStack() as stack:
        case.instrument(stack)
        for obj, key, value in ((lifecycle, 'Scoped', lambda *a, **kw: gate),
                                (wrapper, 'identity', lambda p: {'pid': p, 'start': '41', 'cgroup': cg}),
                                (lifecycle, 'process_cgroup', lambda p: proc.process_cgroup(p)),
                                (wrapper, 'observe_cpus', lambda x: {})):
            stack.enter_context(mock.patch.object(obj, key, value))
        return r.run(['stub'], finish)


def _p14_wrap(root):
    """prepare_wrap's Wrap.run on the fakes of _p11_wrap_child with no fault and no signal (the command exits 0, the
    reap pass proves the scope empty); every systemctl call goes to `systemctl`."""
    w = prepare_wrap.Wrap.__new__(prepare_wrap.Wrap)
    w.out, w.env, w.unit, w.exec_id = root / 'out', {}, 'hoh-m4-prepare-p14.scope', 'p14'
    w.out.mkdir()
    w.ls = locks.LockSet.fixture(root / 'locks')
    cg = '/' + w.unit
    w.argv, w.pending, w.rec, w.root, w.say = ['stub'], [], {'signals': []}, None, _p12_said(root)
    w.forward_grace, w.kill_grace, w.lock_fd, w.right = 0, 0, -1, None
    w.scope_argv = lambda: []
    w.take_lock = lambda: setattr(w, 'lock_fd', 71)

    def close(fd):
        assert fd in (71, 72, 73, 74, 75), fd

    def show(unit, env):
        return {'Id': unit, 'ControlGroup': cg, 'InvocationID': 'ours', 'LoadState': 'loaded', 'exit': 0}

    class Gate(proc.Gated):
        def __init__(self, *a, **kw):
            self.child = mock.Mock(pid=5000001, poll=lambda: None, wait=lambda **kw: 0)
            self.w = 74
    real_text = Path.read_text

    def text(path, *a, **kw):
        if str(path) == '/proc/self/fdinfo/72':
            return 'Pid:\t5000001\n'
        return real_text(path, *a, **kw)
    with contextlib.ExitStack() as stack:
        for obj, key, value in ((prepare_wrap.disk, 'on_disk', lambda _p: True),
                                (prepare_wrap, 'loaded_scopes', lambda *a: []), (prepare_wrap, 'Gated', Gate),
                                (prepare_wrap, 'process_cgroup', lambda p: cg), (prepare_wrap, 'show', show),
                                (lifecycle, 'cgroup_id', lambda c: (1, 2)), (prepare_wrap, 'start_time', lambda p: '41'),
                                (os, 'getpgid', lambda p: 1), (lifecycle, 'pidfd_for', lambda p, start: 72),
                                (lifecycle, 'process_cgroup', lambda p: cg), (Path, 'read_text', text),
                                (prepare_wrap, 'ids', lambda p: {}),
                                (prepare_wrap, 'reap_pass', lambda *a: {'ok': True, 'problems': [], 'processes': []}),
                                (prepare_wrap, 'systemctl', lambda args, env: _p11_note(root, 'systemctl', json.dumps(args))
                                 or {'exit': 0}),
                                (os, 'close', close), (os, 'write', lambda fd, data: len(data)),
                                (os, 'pipe', lambda: (75, 74))):
            stack.enter_context(mock.patch.object(obj, key, value))
        return w.run()


P14_ENTRIES = {'exit': _p14_exit, 'phase': _p14_phase, 'run': _p14_run, 'wrap': _p14_wrap}


def _p14_child(root, entry, sig_name, point, caller):
    """One P14 cell: `sig_name` at the caller's `caller` disposition ('ign': SIG_IGN; 'handler': a handler of the
    caller's own, which notes `caller` when it runs) before the entry point `entry` runs with the hook at `point`.
    Prints the entry point's rc and the held signals' dispositions after it (and whether `sig` has the caller's own
    handler back)."""
    root = Path(root)
    sig = signal.Signals[sig_name]
    _p13_dispose(sig, caller)

    def own(got, _frame):
        _p11_note(root, 'caller', str(int(got)))
    if caller == 'handler':
        signal.signal(sig, own)
    with contextlib.ExitStack() as stack:
        _p14_hook(root, sig, point, stack)
        rc = _p14_exit(root, sig) if entry == 'exit-unrestored' else P14_ENTRIES[entry](root)
    print(json.dumps({'rc': rc, 'after': {s.name: _p11_disposition(s) for s in P11_SIGNALS},
                      'own': signal.getsignal(sig) is own}), flush=True)


class Pk1F6cRestore(unittest.TestCase):
    """DC-PK1-LIFE Amendment 8 P14 (PK1-F6B-Q1; fix 6b's p13probe restore-ign-hup: rc 0, the record PASS, the child
    lived): a held signal that came after the terminal record's last check, under the caller's SIG_IGN, was still
    pending under the mask when the handlers were restored, and the restore of SIG_IGN discarded it (a pending signal is
    discarded when its action is set to SIG_IGN, blocked or not: fix6c/semantics.log). The hold lasts until the mask is
    lifted: such a signal takes SIG_DFL for its delivery at the lift, whatever the caller's disposition, and the child
    dies by it, through the generic Exit and every entry point with handlers (run_phase, wrapper.Run.run, prepare_wrap's
    Wrap.run). The controls: no signal during the hold leaves the caller's SIG_IGN (or its own handler) back and the
    child alive."""

    # what each entry point's landed terminal record shows when no handler ran for the signal: no cancel
    LANDED = {'exit': {'cancelled_by': None, 'status': 'PASS'},
              'exit-unrestored': {'cancelled_by': None, 'status': 'PASS'}, 'phase': ['PASS', None, 0],
              'run': [[0, 'DONE', 'normal', None]], 'wrap': [0, 'DONE', []]}

    def setUp(self):
        self.root = low24._root(self)

    def landed(self, entry):
        def read(rel):
            path = self.root / rel
            return json.loads(path.read_text()) if path.exists() else None
        if entry in ('exit', 'exit-unrestored'):
            return read('record.json')
        if entry == 'phase':
            record = read('m4/phases/measure.json')
            return record and [record['status'], record['cancelled_by'], record.get('exit')]
        if entry == 'run':
            return [json.loads(line) for line in _p11_lines(self.root, 'finishes')]
        record = read('out/wrapper.json')
        return record and [record.get('exit'), record.get('result'), record.get('signals')]

    def cell(self, entry, sig, point, caller='ign'):
        code, got, err = _p11_run(self, self.root, '_p14_child', entry, sig.name, point, caller)
        detail = {'returncode': code, 'got': got, 'stderr': err, 'landed': self.landed(entry),
                  'fired': _p11_lines(self.root, 'fired'), 'said': _p11_lines(self.root, 'said'),
                  'forwarded': _p11_lines(self.root, 'forwarded'), 'systemctl': _p11_lines(self.root, 'systemctl'),
                  'handled': _p11_lines(self.root, 'handled'), 'caller': _p11_lines(self.root, 'caller')}
        self.assertEqual(detail['landed'], self.LANDED[entry], detail)  # the record landed, without the signal
        self.assertEqual((detail['forwarded'], detail['systemctl'], detail['handled'], detail['caller']),
                         ([], [], [], []), detail)  # no handler ran for it: the entry point's, nor the caller's own
        return code, got, detail

    def dies(self, entry, sig, point='restore', caller='ign'):
        code, got, detail = self.cell(entry, sig, point, caller)
        self.assertEqual((code, got), (-sig, None), detail)  # it never printed: it died at the lift by the signal
        fired = [json.loads(line) for line in detail['fired']]
        self.assertEqual([at for at, _disposition in fired], [point], detail)
        if point == 'restore':  # the first restore begins: the entry point's handler still installed, never run
            self.assertEqual(fired, [['restore', 'HANDLER']], detail)

    def lives(self, entry, sig, caller='ign'):
        code, got, detail = self.cell(entry, sig, 'none', caller)
        self.assertEqual((code, detail['fired']), (0, []), detail)
        want = {s.name: 'DFL' for s in P11_SIGNALS}
        want[sig.name] = 'IGN' if caller == 'ign' else 'HANDLER'
        self.assertEqual((got['rc'], got['after'], got['own']), (0, want, caller == 'handler'), detail)

    # PK1-F6B-Q1 reds: the hook after the last check, the caller's SIG_IGN, through each entry point
    def test_pk1_f6b_q1_exit_a_sighup_after_the_last_check_under_the_callers_sig_ign_kills_the_child(self):
        """Fix 6b's p13probe restore-ign-hup as a named cell (its rc 0, the record PASS, the child alive)."""
        self.dies('exit', signal.SIGHUP)

    def test_pk1_f6b_q1_exit_a_sigterm_after_the_last_check_under_the_callers_sig_ign_kills_the_child(self):
        self.dies('exit', signal.SIGTERM)

    def test_pk1_f6b_q1_phase_a_sighup_after_the_last_check_under_the_callers_sig_ign_kills_the_child(self):
        """run_phase on its success path (PASS, phase rc 0), SIGHUP ignored at its start (nohup)."""
        self.dies('phase', signal.SIGHUP)

    def test_pk1_f6b_q1_phase_a_sigterm_after_the_last_check_under_the_callers_sig_ign_kills_the_child(self):
        self.dies('phase', signal.SIGTERM)

    def test_pk1_f6b_q1_wrapper_run_a_sighup_after_the_last_check_under_the_callers_sig_ign_kills_the_child(self):
        """wrapper.Run.run (the workload ended 0, its record DONE), SIGHUP ignored at its start."""
        self.dies('run', signal.SIGHUP)

    def test_pk1_f6b_q1_wrapper_run_a_sigterm_after_the_last_check_under_the_callers_sig_ign_kills_the_child(self):
        self.dies('run', signal.SIGTERM)

    def test_pk1_f6b_q1_prepare_wrap_a_sighup_after_the_last_check_under_the_callers_sig_ign_kills_the_child(self):
        """prepare_wrap's Wrap.run (the command exited 0, wrapper.json DONE with no signal row), SIGHUP ignored."""
        self.dies('wrap', signal.SIGHUP)

    def test_pk1_f6b_q1_prepare_wrap_a_sigterm_after_the_last_check_under_the_callers_sig_ign_kills_the_child(self):
        self.dies('wrap', signal.SIGTERM)

    # further cells of the class (fix 6c): the same signal at the lift itself and as the caller's SIG_IGN is put back
    def test_pk1_f6b_q1_exit_a_sighup_at_the_lift_under_the_callers_sig_ign_kills_the_child(self):
        self.dies('exit', signal.SIGHUP, 'lift')

    def test_pk1_f6b_q1_exit_a_sigterm_at_the_lift_under_the_callers_sig_ign_kills_the_child(self):
        self.dies('exit', signal.SIGTERM, 'lift')

    def test_pk1_f6b_q1_phase_a_sighup_at_the_lift_under_the_callers_sig_ign_kills_the_child(self):
        self.dies('phase', signal.SIGHUP, 'lift')

    def test_pk1_f6b_q1_exit_a_sighup_as_the_callers_sig_ign_is_put_back_kills_the_child(self):
        self.dies('exit', signal.SIGHUP, 'ign')

    def test_pk1_f6b_q1_exit_a_sigterm_as_the_callers_sig_ign_is_put_back_kills_the_child(self):
        self.dies('exit', signal.SIGTERM, 'ign')

    def test_pk1_f6b_q1_exit_a_sighup_at_the_lift_under_the_callers_own_handler_kills_the_child(self):
        """'whatever the restored disposition': the caller's own handler is not run for a signal delivered during the
        hold; it takes SIG_DFL at the lift."""
        self.dies('exit', signal.SIGHUP, 'lift', 'handler')

    def test_pk1_f6b_q1_exit_a_hold_whose_restore_raised_still_ends_and_a_sighup_at_the_lift_kills_the_child(self):
        """A further cell (fix 6c, P11's 'never a handler whose record is already written'): the restore of SIGHUP's
        hold raises (an injected EIO: said, rc 1). Before fix 6c the entry point's handler stayed installed through the
        lift and took the SIGHUP delivered there: the child lived, its record PASS without it. The hold still ends with
        SIG_DFL under the mask, so the child dies by it."""
        self.dies('exit-unrestored', signal.SIGHUP, 'lift', 'dfl')
        self.assertTrue(any('the handler of SIGHUP not restored' in line and 'injected restore' in line
                            for line in _p11_lines(self.root, 'said')), _p11_lines(self.root, 'said'))

    # the controls: no signal during the hold; the caller's disposition is back and the child lives
    def test_pk1_f6b_q1_exit_a_landed_record_with_no_signal_keeps_the_callers_sig_ign(self):
        self.lives('exit', signal.SIGHUP)
        self.root = low24._root(self)
        self.lives('exit', signal.SIGTERM)

    def test_pk1_f6b_q1_phase_a_landed_record_with_no_signal_keeps_the_callers_sig_ign(self):
        self.lives('phase', signal.SIGHUP)

    def test_pk1_f6b_q1_wrapper_run_a_landed_record_with_no_signal_keeps_the_callers_sig_ign(self):
        self.lives('run', signal.SIGHUP)

    def test_pk1_f6b_q1_prepare_wrap_a_landed_record_with_no_signal_keeps_the_callers_sig_ign(self):
        self.lives('wrap', signal.SIGHUP)

    def test_pk1_f6b_q1_exit_a_landed_record_with_no_signal_keeps_the_callers_own_handler(self):
        self.lives('exit', signal.SIGHUP, 'handler')



# ---- lead check of fixes 6-6c (lead mutant L9 survived this module) ---------------------------------------------------
# P11: 'one the caller blocks stays the caller's: never let in here' (Exit._finish's `held -= mask`) had no named cell:
# with it removed the whole module still passed. Each cell runs in a child this test starts, with `sig` BLOCKED by the
# caller and at its default disposition; a generic Exit holds SIGTERM and SIGHUP and its writer sends `sig` to this
# process once, during the first write. The signal is never let in: no handler runs, the record is written once, the
# caller's mask is back with `sig` still in it and the signal still pending (the caller's to deliver).

def _pl9_child(root, sig_name):
    root = Path(root)
    sig = signal.Signals[sig_name]
    _p11_default()
    signal.pthread_sigmask(signal.SIG_BLOCK, {sig})
    mask_before = sorted(int(s) for s in signal.pthread_sigmask(signal.SIG_BLOCK, ()))
    state = {'sig': None}

    def handler(got, _frame):
        _p11_note(root, 'handled', str(int(got)))
        state['sig'] = int(got)

    def write(_ex):
        _p11_note(root, 'writes', json.dumps(state['sig']))
        if len(_p11_lines(root, 'writes')) == 1:
            os.kill(os.getpid(), sig)
        return 0 if state['sig'] is None else 1
    with lifecycle.Exit('pl9', _p12_said(root)) as ex:
        ex.terminal(write)
        ex.handler(signal.SIGTERM, handler)
        ex.handler(signal.SIGHUP, handler)
    print(json.dumps({'rc': ex.rc, 'after': _p11_disposition(sig), 'mask_before': mask_before,
                      'mask': sorted(int(s) for s in signal.pthread_sigmask(signal.SIG_BLOCK, ())),
                      'pending': sorted(int(s) for s in signal.sigpending())}), flush=True)


class Pk1LeadCallerBlocked(unittest.TestCase):
    """P11 (DC-PK1-LIFE Amendment 5): a held signal the caller blocks before the Exit stays the caller's. Lead mutant L9
    (no `held -= mask`) lets it into the re-check: it is never delivered (the caller's mask still blocks it), so every
    re-check sees it pending again and the record is rewritten TERMINAL_REWRITES times, then the signal is owed and
    raised again; these cells fail on it by the writes."""

    def setUp(self):
        self.root = low24._root(self)

    def check(self, sig):
        code, got, err = _p11_run(self, self.root, '_pl9_child', sig.name)
        detail = {'returncode': code, 'got': got, 'stderr': err, 'writes': _p11_lines(self.root, 'writes'),
                  'handled': _p11_lines(self.root, 'handled'), 'said': _p11_lines(self.root, 'said')}
        self.assertEqual(code, 0, detail)
        self.assertIn(int(sig), got['mask_before'], detail)
        self.assertEqual((got['rc'], got['after'], got['mask'], got['pending']),
                         (0, 'DFL', got['mask_before'], [int(sig)]), detail)
        self.assertEqual((detail['writes'], detail['handled'], detail['said']), (['null'], [], []), detail)

    def test_pk1_lead_l9_a_sigterm_the_caller_blocked_is_never_let_in_and_stays_pending(self):
        self.check(signal.SIGTERM)

    def test_pk1_lead_l9_a_sighup_the_caller_blocked_is_never_let_in_and_stays_pending(self):
        self.check(signal.SIGHUP)


if __name__ == '__main__':
    unittest.main()

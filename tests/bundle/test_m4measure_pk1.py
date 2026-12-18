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
import json
import os
import signal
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


if __name__ == '__main__':
    unittest.main()

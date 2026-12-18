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


if __name__ == '__main__':
    unittest.main()

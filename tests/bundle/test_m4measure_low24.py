"""M4 low 24 (REQ-064): a failed read of cgroup.procs is not an empty cgroup.

FLAKE-64: cgroup_signal skips any OSError at open and lets os.read raise, so a cgroup removed between the open and
the read crashes --reap with ENODEV. T10S2B-R-613: subtree_pids treats every OSError as no members. The same silence
in the reap scan and the two envelope walks makes a live process look absent. GONE (ENOENT, ENODEV) is a removed
cgroup; any other error must be raised or reported.
"""
import errno
import os
import shutil
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
import envelope  # noqa: E402
import lifecycle  # noqa: E402
import prepare_wrap  # noqa: E402
import private  # noqa: E402
import scopes  # noqa: E402
import setup  # noqa: E402

ENV = {'allowed_cpus': [0, 1, 2, 3], 'memory_max': 8589934592, 'memory_swap_max': 0, 'cpu_quota': '400%'}


def _root(test):
    path = Path(tempfile.mkdtemp(prefix='low24cg-'))
    test.addCleanup(shutil.rmtree, path, True)
    return path


def _limits(directory):
    (directory / 'memory.max').write_text('8589934592\n')
    (directory / 'memory.swap.max').write_text('0\n')
    (directory / 'cpu.max').write_text('400000 100000\n')


def _procs_reader(real, errno_no, *, kind=OSError, child_only=False):
    """A Path.read_text that fails on cgroup.procs. A new exception each call (one instance cannot be raised twice)."""
    def read_text(self, *args, **kwargs):
        if self.name == 'cgroup.procs' and (not child_only or 'sub' in self.parts):
            raise kind(errno_no, os.strerror(errno_no), str(self))
        return real(self, *args, **kwargs)
    return read_text


class Low24CgroupProcs(unittest.TestCase):
    """What a failed cgroup.procs read means. Injected readers, never a sleep."""

    def fake(self, rel='/u.slice/a.scope', procs='42\n', child=None):
        root = _root(self)
        directory = root / rel.lstrip('/')
        directory.mkdir(parents=True)
        _limits(directory)
        (directory / 'cgroup.procs').write_text(procs)
        if child is not None:
            sub = directory / 'sub'
            sub.mkdir()
            _limits(sub)
            (sub / 'cgroup.procs').write_text(child)
        return root

    def _signal(self, root, rel, read=None, open_procs=None):
        with mock.patch.object(lifecycle, 'CGROUP_ROOT', root):
            ident = lifecycle.cgroup_id(rel)
            self.assertIsNotNone(ident)
            real_open, real_read = os.open, os.read
            procs = set()

            def opened(path, flags, mode=0o777, *, dir_fd=None):
                if path == 'cgroup.procs' and open_procs is not None:
                    raise type(open_procs)(open_procs.errno, open_procs.strerror, path)
                fd = real_open(path, flags, mode, dir_fd=dir_fd)
                if path == 'cgroup.procs':
                    procs.add(fd)
                return fd

            def reading(fd, size):
                if fd in procs and read is not None:
                    procs.discard(fd)
                    raise read
                return real_read(fd, size)

            with mock.patch.object(os, 'open', opened), mock.patch.object(os, 'read', reading):
                return lifecycle.cgroup_signal(rel, ident, 0)

    def test_flake64_enodev_between_open_and_read_is_skipped(self):
        # FLAKE-64: the open of cgroup.procs succeeds and the read raises ENODEV (the cgroup was removed). --reap
        # must not crash. The cgroup was empty, so the signal count stays zero.
        root = self.fake()
        gone = OSError(errno.ENODEV, 'No such device')
        got = self._signal(root, '/u.slice/a.scope', read=gone)
        self.assertEqual(got, {'signalled': 0, 'ended': 0, 'skipped': 0})

    def test_flake64_permission_at_open_is_not_skipped(self):
        # Any OSError at open is continued past today, so an unreadable cgroup looks process-free and is not signalled.
        root = self.fake()
        denied = PermissionError(errno.EACCES, 'Permission denied', 'cgroup.procs')
        with self.assertRaises(PermissionError):
            self._signal(root, '/u.slice/a.scope', open_procs=denied)

    def test_flake64_eio_at_read_is_not_skipped(self):
        # A read error other than GONE is not an empty cgroup either. Swallowing every OSError would hide it.
        root = self.fake()
        with self.assertRaises(OSError) as caught:
            self._signal(root, '/u.slice/a.scope', read=OSError(errno.EIO, 'Input/output error'))
        self.assertEqual(caught.exception.errno, errno.EIO)

    def test_flake64_an_unreadable_child_directory_is_not_skipped(self):
        # os.fwalk's default onerror drops a child it cannot open, so that child's members are never signalled.
        root = self.fake(procs='', child='')
        sub = root / 'u.slice/a.scope/sub'
        sub.chmod(0)
        try:
            with self.assertRaises(PermissionError):
                self._signal(root, '/u.slice/a.scope')
        finally:
            sub.chmod(0o755)

    def test_r613_permission_error_reader_is_not_an_empty_member_list(self):
        # T10S2B-R-613: every OSError becomes `continue`, so a PermissionError reader returns [].
        root = self.fake(procs='7\n', child='8\n')
        real = Path.read_text
        with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                mock.patch.object(Path, 'read_text', _procs_reader(real, errno.EACCES, kind=PermissionError)):
            with self.assertRaises(PermissionError):
                private.subtree_pids('/u.slice/a.scope')

    def test_r613_enodev_skips_that_cgroup_and_keeps_the_others(self):
        # ENOENT/ENODEV is the removed cgroup (empty). A sibling's pid is still a member.
        root = self.fake(procs='7\n', child='8\n')
        real = Path.read_text
        with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                mock.patch.object(Path, 'read_text', _procs_reader(real, errno.ENODEV, child_only=True)):
            self.assertEqual(private.subtree_pids('/u.slice/a.scope'), [7])

    def test_r613_an_unreadable_child_directory_is_not_an_empty_subtree(self):
        # os.walk's default onerror ignores a directory it cannot list, so the processes under it disappear.
        root = self.fake(procs='7\n', child='8\n')
        sub = root / 'u.slice/a.scope/sub'
        sub.chmod(0)
        try:
            with mock.patch.object(lifecycle, 'CGROUP_ROOT', root):
                with self.assertRaises(PermissionError):
                    private.subtree_pids('/u.slice/a.scope')
        finally:
            sub.chmod(0o755)

    def _tracked(self, root):
        with mock.patch.object(lifecycle, 'CGROUP_ROOT', root):
            ident = lifecycle.cgroup_id('/u.slice/a.scope')
            return prepare_wrap.Tracked('/u.slice/a.scope', ident, None), lifecycle

    def test_prepare_scan_permission_error_does_not_look_empty(self):
        # Reap inventory: a swallowed OSError adds no row, and all_ended() of no rows is true.
        root = self.fake()
        tracked, _life = self._tracked(root)
        real = Path.read_text
        with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                mock.patch.object(Path, 'read_text', _procs_reader(real, errno.EACCES, kind=PermissionError)):
            tracked.scan()
        self.assertFalse(tracked.all_ended(), 'an unreadable cgroup.procs looked empty')

    def test_prepare_scan_unreadable_child_does_not_look_empty(self):
        # The same walk silence: a child directory that cannot be listed adds no row, and no rows means all ended.
        root = self.fake(procs='', child='')
        tracked, _life = self._tracked(root)
        sub = root / 'u.slice/a.scope/sub'
        sub.chmod(0)
        try:
            with mock.patch.object(lifecycle, 'CGROUP_ROOT', root):
                tracked.scan()
            self.assertFalse(tracked.all_ended(), 'an unlistable child cgroup looked empty')
        finally:
            sub.chmod(0o755)

    def test_prepare_scan_enodev_is_a_removed_cgroup(self):
        root = self.fake()
        tracked, _life = self._tracked(root)
        real = Path.read_text
        with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                mock.patch.object(Path, 'read_text', _procs_reader(real, errno.ENODEV)):
            tracked.scan()
        self.assertEqual(tracked.rows, {})
        self.assertTrue(tracked.all_ended())

    def test_setup_envelope_permission_error_is_a_problem(self):
        # setup.envelope: OSError becomes procs=[], so the affinity check never sees that cgroup.
        root = self.fake()
        real = Path.read_text
        with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                mock.patch.object(Path, 'read_text', _procs_reader(real, errno.EACCES, kind=PermissionError)):
            got = setup.envelope('/u.slice/a.scope')
        self.assertTrue(any(row.get('unreadable') for row in got['problems']), got)
        self.assertEqual(got['pids'], [])

    def test_setup_envelope_unreadable_child_is_a_problem(self):
        root = self.fake(procs='', child='')
        sub = root / 'u.slice/a.scope/sub'
        sub.chmod(0)
        try:
            with mock.patch.object(lifecycle, 'CGROUP_ROOT', root):
                got = setup.envelope('/u.slice/a.scope')
            self.assertTrue(any(row.get('unreadable') for row in got['problems']), got)
        finally:
            sub.chmod(0o755)

    def test_setup_envelope_enodev_is_not_a_problem(self):
        root = self.fake()
        real = Path.read_text
        with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                mock.patch.object(Path, 'read_text', _procs_reader(real, errno.ENODEV)):
            got = setup.envelope('/u.slice/a.scope')
        self.assertFalse(any(row.get('unreadable') for row in got['problems']), got)

    def test_envelope_scan_permission_error_is_a_violation(self):
        # The guardian's scan: OSError becomes members=[], so a live process is never judged.
        root = self.fake()
        real = Path.read_text
        with mock.patch.object(envelope, 'CGROUP_ROOT', root), \
                mock.patch.object(Path, 'read_text', _procs_reader(real, errno.EACCES, kind=PermissionError)):
            got = envelope.scan('/u.slice/a.scope')
        self.assertTrue(got.get('unreadable'), got)
        found = envelope.judge(ENV, '/u.slice/a.scope', got, {'/u.slice/a.scope'}, {'seen': {}, 'pending': {}},
                               mono=0.0)
        self.assertIn('unreadable', [row['kind'] for row in found])

    def test_envelope_scan_unreadable_child_is_a_violation(self):
        root = self.fake(procs='', child='')
        sub = root / 'u.slice/a.scope/sub'
        sub.chmod(0)
        try:
            with mock.patch.object(envelope, 'CGROUP_ROOT', root):
                got = envelope.scan('/u.slice/a.scope')
            self.assertTrue(got.get('unreadable'), got)
        finally:
            sub.chmod(0o755)

    def test_envelope_scan_enodev_is_not_unreadable(self):
        root = self.fake()
        real = Path.read_text
        with mock.patch.object(envelope, 'CGROUP_ROOT', root), \
                mock.patch.object(Path, 'read_text', _procs_reader(real, errno.ENODEV)):
            got = envelope.scan('/u.slice/a.scope')
        self.assertFalse(got.get('unreadable'), got)
        self.assertEqual(got['pids'], [])

    def test_scopes_enodev_between_open_and_read_is_empty_not_incomplete(self):
        # scopes.members already treats ENODEV at the read as a removed (empty) cgroup. A GONE set that drops ENODEV
        # makes this look incomplete.
        root = self.fake(procs='42\n')
        def reading(_fd, _size):
            raise OSError(errno.ENODEV, 'No such device')

        with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), mock.patch.object(os, 'read', reading):
            self.assertEqual(scopes.look('/u.slice/a.scope', os.getpid())['state'], 'empty')

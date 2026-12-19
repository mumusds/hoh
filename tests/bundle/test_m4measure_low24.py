"""M4 low 24 (REQ-064): a failed read of cgroup.procs is not an empty cgroup.

FLAKE-64: cgroup_signal skips any OSError at open and lets os.read raise, so a cgroup removed between the open and
the read crashes --reap with ENODEV. T10S2B-R-613: subtree_pids treats every OSError as no members. The same silence
in the reap scan and the two envelope walks makes a live process look absent. GONE (ENOENT, ENODEV) is a removed
cgroup; any other error must be raised or reported.
"""
import ast
import collections
import contextlib
import errno
import io
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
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
import proc  # noqa: E402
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


class Low24Support:
    """Fakes shared by the low24 cases. Not a TestCase: a subclass of Low24CgroupProcs ran those tests twice
    (LOW24-R-206)."""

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


class Low24CgroupProcs(Low24Support, unittest.TestCase):
    """What a failed cgroup.procs read means. Injected readers, never a sleep."""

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


class Low24Fix1(Low24Support, unittest.TestCase):
    """LOW24 round-1 fixes. Pins are green on 19a27b4b and kill the named mutants.
    Behavior tests are red on 19a27b4b. Injected seams, never a sleep and never a live agent."""

    def _assert_no_raise(self, call):
        caught = None
        try:
            got = call()
        except OSError as exc:
            caught, got = exc, None
        self.assertIsNone(caught, f'raised {type(caught).__name__}: {caught}')
        return got

    def _scandir_raising(self, errno_no):
        real = os.scandir

        def scandir(path):
            if os.fspath(path).endswith(os.sep + 'sub'):
                raise OSError(errno_no, os.strerror(errno_no), os.fspath(path))
            return real(path)

        return scandir

    def _manifest(self):
        manifest = lifecycle.Manifest.__new__(lifecycle.Manifest)
        manifest.real_env = {}
        manifest.processes, manifest.cgroups, manifest.units, manifest.roots = [], [], [], []
        manifest.scopes = [
            {'name': 'a.scope', 'cgroup': '/low24/a.scope', 'dev': 1, 'ino': 11, 'role': 'work'},
            {'name': 'b.scope', 'cgroup': '/low24/b.scope', 'dev': 1, 'ino': 12, 'role': 'work'},
        ]
        return manifest

    def test_r100_cleanup_continues_after_an_unreadable_member_list(self):
        # M1f / Pi m01 drop the catch: the raise stops cleanup before the other cgroup is signalled.
        # M1g drops the problem line: cleanup finishes and the proof looks ok.
        manifest = self._manifest()
        calls = []

        def signal(path, ident, sig):
            calls.append(path)
            if path.endswith('/a.scope'):
                raise PermissionError(errno.EACCES, 'Permission denied', 'cgroup.procs')
            return {'signalled': 1, 'ended': 0, 'skipped': 0}

        with mock.patch.object(lifecycle, 'cgroup_signal', signal):
            proof = self._assert_no_raise(lambda: manifest.cleanup(time.monotonic() + 5))
        self.assertEqual(calls, ['/low24/a.scope', '/low24/b.scope'], calls)
        self.assertFalse(proof['ok'], proof)
        self.assertTrue(any('cgroup.procs unreadable' in item for item in proof['problems']), proof)
        by_name = {row['name']: row for row in proof['steps']['scopes']}
        self.assertEqual(set(by_name), {'a.scope', 'b.scope'})
        for name in ('a.scope', 'b.scope'):
            self.assertIn('SIGTERM', by_name[name]['actions'][0], by_name[name])

    def test_r100_reap_pass_records_an_unreadable_member_list(self):
        # M1h / Pi m02 drop the catch: --reap raises. M1i drops the problem: the pass looks proved.
        tracked = prepare_wrap.Tracked('/hoh-m4-prepare-bundle-absent.scope', (1, 2), None)
        state = {'exit': 0, 'Id': 'u.scope', 'LoadState': 'not-found', 'ActiveState': 'inactive',
                 'ControlGroup': '', 'InvocationID': ''}

        def boom(*_args, **_kwargs):
            raise PermissionError(errno.EACCES, 'Permission denied', 'cgroup.procs')

        with mock.patch.object(lifecycle, 'cgroup_signal', boom), \
                mock.patch.object(prepare_wrap, 'show', return_value=state), \
                mock.patch.object(prepare_wrap, 'SETTLE_S', 0.05), \
                mock.patch.object(prepare_wrap, 'systemctl', return_value={'exit': 0}):
            proof = self._assert_no_raise(
                lambda: prepare_wrap.reap_pass(tracked, 'u.scope', 'ours', {}, 0))
        self.assertFalse(proof['ok'], proof)
        self.assertIn('sigterm_unreadable', proof['steps'])
        self.assertTrue(any('unreadable' in item for item in proof['problems']), proof)

    def test_r100_private_start_wraps_an_unreadable_member_list(self):
        # M2d lets PermissionError out of Private.start. The setup failure is ENVELOPE_SETUP.
        parent = _root(self)
        runtime = parent / 'real-run'
        (runtime / 'systemd').mkdir(parents=True)
        (runtime / 'systemd' / 'private').write_text('')
        holder = {}

        def stop():
            proc = holder.get('child')
            if isinstance(proc, subprocess.Popen) and proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    proc.kill()

        self.addCleanup(stop)
        manager = private.Private(parent, 'low24fix', register=lambda item: None)
        manager.real_env['XDG_RUNTIME_DIR'] = str(runtime)
        cg = '/user.slice/' + manager.scope

        def fake_popen(*_args, **_kwargs):
            (manager.runtime / 'systemd' / 'private').write_text('')
            proc = mock.Mock()
            proc.poll.return_value = None
            proc.pid = 424242
            holder['child'] = proc
            return proc

        def fake_systemctl(*args, **_kwargs):
            return subprocess.CompletedProcess(list(args), 0, stdout=cg + '\n', stderr='')

        manager.systemctl = fake_systemctl
        manager.real_show = lambda unit, props: {'Id': manager.scope, 'ControlGroup': cg, 'InvocationID': 'inv-low24'}
        denied = PermissionError(errno.EACCES, 'Permission denied', 'cgroup.procs')
        # scope_argv asks systemd-run --version through owned.run before Popen. Patching Popen makes that
        # context manager fail, so the pin never reaches the cgroup.procs wrap. The version is not the pin.
        with mock.patch.object(private.subprocess, 'Popen', fake_popen), \
                mock.patch.object(lifecycle, 'systemd_run_version', return_value=259), \
                mock.patch.object(lifecycle, 'bounded', return_value=30), \
                mock.patch.object(private, 'MANAGER_WAIT', 0.5), \
                mock.patch.object(private, 'subtree_pids', side_effect=denied):
            with self.assertRaises(private.SetupError) as caught:
                manager.start()
        self.assertEqual(caught.exception.reason, 'ENVELOPE_SETUP')
        self.assertIn('cgroup.procs', caught.exception.detail)
        self.assertIn('PermissionError', str(caught.exception.detail))

    def _chain(self, show):
        host = setup.cgroup_of(os.getpid())
        chain = setup.Chain.__new__(setup.Chain)
        chain.path = 'scope'
        chain.info = {'pid': os.getpid()}
        chain.record = {}
        chain.host = {'cgroup': host}
        chain.helper = Path('/no/such/helper')
        chain.project = Path('/no/such/project')
        chain.host_unit = lambda: show.get('Id') or 'hoh-m4-host.scope'
        chain.p = mock.Mock()
        chain.p.cgroup = host
        chain.p.records = {'slice': {'ControlGroup': '/user.slice/app.slice'}}
        chain.p.show.return_value = dict(show)
        return chain

    def _run_identity(self, show, subtree, problems=None):
        chain = self._chain(show)
        envelope = {'problems': [] if problems is None else problems, 'cgroups': [], 'pids': []}
        with mock.patch.object(setup.candidate_readback, 'attempt_registrations', return_value=[]), \
                mock.patch.object(setup, 'envelope', return_value=envelope), \
                mock.patch.object(private, 'subtree_pids', side_effect=subtree) as spy:
            try:
                got = chain.identity(1)
            except private.SetupError as exc:
                got = exc
        return got, [call.args[0] for call in spy.call_args_list]

    def test_r100_identity_wraps_an_unreadable_member_list(self):
        # M2e lets the OSError out of Chain.identity. It is IDENTITY_UNREAD, naming cgroup.procs.
        host = setup.cgroup_of(os.getpid())
        show = {'Id': 'hoh-m4-host.scope', 'MainPID': '0', 'ControlGroup': host, 'InvocationID': 'inv',
                'LoadState': 'loaded', 'ActiveState': 'active'}
        denied = PermissionError(errno.EACCES, 'Permission denied', 'cgroup.procs')
        got, calls = self._run_identity(show, denied)
        self.assertIsInstance(got, private.SetupError, got)
        self.assertEqual(got.reason, 'IDENTITY_UNREAD')
        self.assertIn('cgroup.procs', got.detail)
        self.assertIn('PermissionError', str(got.detail))
        self.assertEqual(calls, [host])

    def test_r150_scan_resets_unreadable_when_a_later_scan_succeeds(self):
        # Pi m11 deletes the reset before the walk. One failed read then makes every later pass unreadable.
        root = self.fake(procs='')
        tracked, _life = self._tracked(root)
        real = Path.read_text
        calls = {'n': 0}

        def read_text(path, *args, **kwargs):
            if path.name == 'cgroup.procs':
                calls['n'] += 1
                if calls['n'] == 1:
                    raise PermissionError(errno.EACCES, 'Permission denied', str(path))
            return real(path, *args, **kwargs)

        with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), mock.patch.object(Path, 'read_text', read_text):
            tracked.scan()
            self.assertIsNotNone(tracked.unreadable, 'the failed read was stored as an empty cgroup')
            tracked.scan()
        self.assertIsNone(tracked.unreadable, tracked.unreadable)
        self.assertTrue(tracked.all_ended())

    def test_r150_scan_resets_unreadable_when_the_cgroup_is_gone(self):
        # The other reset: a cgroup whose id no longer matches was removed, so the earlier failure is gone too.
        root = self.fake()
        tracked, _life = self._tracked(root)
        real = Path.read_text
        with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                mock.patch.object(Path, 'read_text', _procs_reader(real, errno.EACCES, kind=PermissionError)):
            tracked.scan()
        self.assertIsNotNone(tracked.unreadable)
        with mock.patch.object(lifecycle, 'cgroup_id', return_value=None):
            tracked.scan()
        self.assertIsNone(tracked.unreadable)
        self.assertTrue(tracked.all_ended())

    def test_r101_enodev_at_cgroup_procs_open_is_a_removed_cgroup(self):
        # M1e treats only ENOENT at open as gone. kernfs_fop_open also returns ENODEV for a dead node.
        root = self.fake()
        gone = OSError(errno.ENODEV, 'No such device', 'cgroup.procs')
        got = self._assert_no_raise(lambda: self._signal(root, '/u.slice/a.scope', open_procs=gone))
        self.assertEqual(got, {'signalled': 0, 'ended': 0, 'skipped': 0})

    def test_r101_a_child_removed_during_the_walk_is_skipped(self):
        # M3j raises from the walk onerror for GONE too, so --reap dies on a child that disappeared.
        root = self.fake(procs='7\n', child='8\n')
        for number in (errno.ENOENT, errno.ENODEV):
            with self.subTest(errno=number):
                with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                        mock.patch.object(os, 'scandir', self._scandir_raising(number)):
                    self.assertEqual(private.subtree_pids('/u.slice/a.scope'), [7])

    def test_r101_envelope_scan_skips_a_child_removed_during_the_walk(self):
        # M3k records that GONE walk error as unreadable, so every stopped unit becomes a violation.
        root = self.fake(procs='', child='')
        for number in (errno.ENOENT, errno.ENODEV):
            with self.subTest(errno=number):
                with mock.patch.object(envelope, 'CGROUP_ROOT', root), \
                        mock.patch.object(os, 'scandir', self._scandir_raising(number)):
                    got = envelope.scan('/u.slice/a.scope')
                self.assertFalse(got.get('unreadable'), got)

    def test_r101_setup_envelope_skips_a_child_removed_during_the_walk(self):
        # M3l records the same GONE walk error as an envelope problem.
        root = self.fake(procs='', child='')
        for number in (errno.ENOENT, errno.ENODEV):
            with self.subTest(errno=number):
                with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                        mock.patch.object(os, 'scandir', self._scandir_raising(number)):
                    got = setup.envelope('/u.slice/a.scope')
                self.assertFalse(any(row.get('unreadable') for row in got['problems']), got)

    def _empty_show(self, **over):
        show = {'Id': 'hoh-m4-host-x.scope', 'MainPID': '0', 'ControlGroup': '', 'InvocationID': '',
                'LoadState': 'not-found', 'ActiveState': 'inactive'}
        show.update(over)
        return show

    def _walks_root(self, cgroup):
        return cgroup in ('', '/') or lifecycle.cgroup_path(cgroup) == '/'

    def test_r102_an_unloaded_units_empty_control_group_does_not_walk_the_cgroup_root(self):
        # The reviewer's probe: systemctl show of an unloaded unit returns ControlGroup= (empty).
        # subtree_pids('') is cgroup_dir('') == /sys/fs/cgroup, so the host looks held.
        self.assertEqual(lifecycle.cgroup_dir(''), lifecycle.CGROUP_ROOT)
        got, calls = self._run_identity(self._empty_show(), lambda cgroup: [os.getpid()])
        self.assertIsInstance(got, private.SetupError, (got, calls))
        self.assertEqual(got.reason, 'IDENTITY_UNREAD')
        self.assertIn('hoh-m4-host-x.scope', str(got))
        self.assertFalse(any(self._walks_root(cgroup) for cgroup in calls), calls)

    def test_r102_a_loaded_active_unit_with_an_empty_control_group_is_identity_unread(self):
        # Holding nothing is only for a unit systemd says is not loaded or not active.
        got, calls = self._run_identity(
            self._empty_show(LoadState='loaded', ActiveState='active'), lambda cgroup: [os.getpid()])
        self.assertIsInstance(got, private.SetupError, (got, calls))
        self.assertEqual(got.reason, 'IDENTITY_UNREAD')
        self.assertIn('hoh-m4-host-x.scope', str(got))
        self.assertFalse(any(self._walks_root(cgroup) for cgroup in calls), calls)

    def test_r102_a_nonempty_control_group_is_still_read(self):
        host = setup.cgroup_of(os.getpid())
        show = self._empty_show(ControlGroup=host, LoadState='loaded', ActiveState='active', InvocationID='inv')
        got, calls = self._run_identity(show, lambda cgroup: [os.getpid()])
        self.assertEqual(calls, [host])
        self.assertIsInstance(got, dict, got)
        self.assertTrue(got['unit_main_pid_is_host'])

    def test_r102_identity_docstring_states_the_empty_control_group_rule(self):
        text = setup.Chain.identity.__doc__ or ''
        self.assertIn('empty ControlGroup', text)
        self.assertIn('cgroup root', text)
        self.assertIn('never walked', text)
        self.assertIn('holding nothing', text)
        self.assertIn('not loaded', text)
        self.assertIn('not active', text)

    def _cgroup_state(self, root, open_hook=None, read_hook=None, *, propagate=False):
        directory = root / 'u.slice/a.scope'
        (directory / 'cgroup.events').write_text('populated 0\n')
        with mock.patch.object(lifecycle, 'CGROUP_ROOT', root):
            ident = lifecycle.cgroup_id('/u.slice/a.scope')
            target = os.fspath(lifecycle.cgroup_dir('/u.slice/a.scope'))
            real_open, real_read = os.open, os.read
            events = set()

            def opened(path, flags, mode=0o777, *, dir_fd=None):
                if open_hook is not None:
                    open_hook(path, dir_fd, target)
                fd = real_open(path, flags, mode, dir_fd=dir_fd)
                if path == 'cgroup.events':
                    events.add(fd)
                return fd

            def reading(fd, size):
                if read_hook is not None and fd in events:
                    read_hook()
                return real_read(fd, size)

            with mock.patch.object(os, 'open', opened), mock.patch.object(os, 'read', reading):
                call = lambda: lifecycle.cgroup_state('/u.slice/a.scope', ident)
                if propagate:
                    return call()
                return self._assert_no_raise(call)

    def test_r103_cgroup_state_enodev_at_directory_open_is_removed(self):
        # Seam: the directory open returns ENODEV (the node is already dead). That is removed, not a raise.
        root = self.fake()

        def hook(path, dir_fd, target):
            if dir_fd is None and os.fspath(path) == target:
                raise OSError(errno.ENODEV, 'No such device')

        self.assertEqual(self._cgroup_state(root, open_hook=hook), 'removed')

    def test_r103_cgroup_state_enodev_at_events_open_is_removed(self):
        root = self.fake()

        def hook(path, dir_fd, _target):
            if path == 'cgroup.events':
                raise OSError(errno.ENODEV, 'No such device')

        self.assertEqual(self._cgroup_state(root, open_hook=hook), 'removed')

    def test_r103_cgroup_state_enodev_at_events_read_is_removed(self):
        root = self.fake()

        def hook():
            raise OSError(errno.ENODEV, 'No such device')

        self.assertEqual(self._cgroup_state(root, read_hook=hook), 'removed')

    def _envelope_proc(self, root, exc):
        with mock.patch.object(envelope, 'CGROUP_ROOT', root), \
                mock.patch.object(envelope, 'stat_fields', side_effect=exc):
            return envelope.scan('/u.slice/a.scope')

    def _setup_proc(self, root, exc):
        with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                mock.patch.object(setup, 'start_time', side_effect=exc):
            return setup.envelope('/u.slice/a.scope')

    def test_r104_envelope_permission_on_proc_is_recorded(self):
        # Any OSError other than ENOENT/ESRCH used to be skipped, so a live process escaped the affinity check.
        root = self.fake(procs='42\n')
        denied = PermissionError(errno.EACCES, 'Permission denied')
        got = self._envelope_proc(root, denied)
        self.assertTrue(any('PermissionError' in row.get('error', '') and row.get('pid') == 42
                            for row in got['unreadable']), got)
        self.assertEqual(got['pids'], [])

    def test_r104_envelope_enoent_and_esrch_are_gone(self):
        root = self.fake(procs='42\n')
        for kind, number in ((FileNotFoundError, errno.ENOENT), (ProcessLookupError, errno.ESRCH)):
            with self.subTest(kind=kind.__name__):
                got = self._envelope_proc(root, kind(number, os.strerror(number)))
                self.assertFalse(got.get('unreadable'), got)
                self.assertEqual(got['pids'], [])

    def test_r104_envelope_a_readable_proc_is_still_a_member(self):
        root = self.fake(procs='42\n')
        stat = ['0'] * 22
        stat[0], stat[19] = 'R', '100'
        status = ['Name:\tfake', 'Cpus_allowed_list:\t0-3']
        with mock.patch.object(envelope, 'CGROUP_ROOT', root), \
                mock.patch.object(envelope, 'stat_fields', return_value=stat), \
                mock.patch.object(envelope, 'status_lines', return_value=status):
            got = envelope.scan('/u.slice/a.scope')
        self.assertFalse(got.get('unreadable'), got)
        self.assertEqual([row['pid'] for row in got['pids']], [42])

    def test_r104_setup_permission_on_proc_is_recorded(self):
        root = self.fake(procs='42\n')
        denied = PermissionError(errno.EACCES, 'Permission denied')
        got = self._setup_proc(root, denied)
        rows = [row for row in got['problems'] if row.get('unreadable')]
        self.assertTrue(any(row.get('pid') == 42 and 'PermissionError' in row['unreadable'] for row in rows), got)
        self.assertEqual(got['pids'], [])

    def test_r104_setup_enoent_and_esrch_are_gone(self):
        root = self.fake(procs='42\n')
        for kind, number in ((FileNotFoundError, errno.ENOENT), (ProcessLookupError, errno.ESRCH)):
            with self.subTest(kind=kind.__name__):
                got = self._setup_proc(root, kind(number, os.strerror(number)))
                self.assertFalse(any(row.get('unreadable') for row in got['problems']), got)
                self.assertEqual(got['pids'], [])

    def test_r104_setup_a_readable_proc_is_still_a_member(self):
        root = self.fake(procs='42\n')
        with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                mock.patch.object(setup, 'start_time', return_value='100'), \
                mock.patch.object(setup, 'cpus_allowed', return_value='0-3'):
            got = setup.envelope('/u.slice/a.scope')
        self.assertFalse(any(row.get('unreadable') for row in got['problems']), got)
        self.assertEqual([row['pid'] for row in got['pids']], [42])

    def test_r107_an_unreadable_member_list_is_identity_unread(self):
        # setup.identity used to raise REFERENCE_ENV_MISMATCH for an unreadable cgroup.procs.
        host = setup.cgroup_of(os.getpid())
        show = self._empty_show(ControlGroup=host, LoadState='loaded', ActiveState='active', InvocationID='inv')
        row = {'cgroup': '/u.slice/a.scope', 'unreadable': 'PermissionError: denied'}
        got, _calls = self._run_identity(show, lambda cgroup: [os.getpid()], problems=[row])
        self.assertIsInstance(got, private.SetupError, got)
        self.assertEqual(got.reason, 'IDENTITY_UNREAD')
        self.assertIsNone(got.category)
        self.assertIn(row, got.detail)

    def test_r107_a_limit_problem_stays_reference_env_mismatch(self):
        host = setup.cgroup_of(os.getpid())
        show = self._empty_show(ControlGroup=host, LoadState='loaded', ActiveState='active', InvocationID='inv')
        row = {'cgroup': '/u.slice/a.scope', 'effective': {'memory.max': None}}
        got, _calls = self._run_identity(show, lambda cgroup: [os.getpid()], problems=[row])
        self.assertIsInstance(got, private.SetupError, got)
        self.assertEqual(got.reason, 'REFERENCE_ENV_MISMATCH')
        self.assertEqual(got.category, 'envelope')

    def _assert_cgroup_form(self, rows):
        self.assertTrue(rows, rows)
        for row in rows:
            cg = str(row['cgroup'])
            self.assertTrue(cg.startswith('/u.slice/'), row)
            self.assertNotIn('low24cg-', cg, row)

    def test_r107_setup_walk_error_uses_the_cgroup_path_form(self):
        # A walk error stored the filesystem path; a read error stored the cgroup path. One form.
        root = self.fake(procs='', child='')
        sub = root / 'u.slice/a.scope/sub'
        sub.chmod(0)
        try:
            with mock.patch.object(lifecycle, 'CGROUP_ROOT', root):
                got = setup.envelope('/u.slice/a.scope')
            rows = [row for row in got['problems'] if row.get('unreadable')]
            self._assert_cgroup_form(rows)
            self.assertNotIn(str(root), ' '.join(str(row['cgroup']) for row in rows))
        finally:
            sub.chmod(0o755)

    def test_r107_setup_read_error_uses_the_cgroup_path_form(self):
        root = self.fake()
        real = Path.read_text
        with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                mock.patch.object(Path, 'read_text', _procs_reader(real, errno.EACCES, kind=PermissionError)):
            got = setup.envelope('/u.slice/a.scope')
        rows = [row for row in got['problems'] if row.get('unreadable')]
        self.assertEqual([row['cgroup'] for row in rows], ['/u.slice/a.scope'])

    def test_r107_envelope_scan_walk_error_uses_the_cgroup_path_form(self):
        root = self.fake(procs='', child='')
        sub = root / 'u.slice/a.scope/sub'
        sub.chmod(0)
        try:
            with mock.patch.object(envelope, 'CGROUP_ROOT', root):
                got = envelope.scan('/u.slice/a.scope')
            rows = got.get('unreadable') or []
            self._assert_cgroup_form(rows)
            self.assertNotIn(str(root), ' '.join(str(row['cgroup']) for row in rows))
        finally:
            sub.chmod(0o755)

    def test_r107_envelope_scan_read_error_uses_the_cgroup_path_form(self):
        root = self.fake()
        real = Path.read_text
        with mock.patch.object(envelope, 'CGROUP_ROOT', root), \
                mock.patch.object(Path, 'read_text', _procs_reader(real, errno.EACCES, kind=PermissionError)):
            got = envelope.scan('/u.slice/a.scope')
        self.assertEqual([row['cgroup'] for row in got['unreadable']], ['/u.slice/a.scope'])

    def test_r151_reap_docs_say_the_pass_loop_is_unbounded_fail_closed_and_self_healing(self):
        # LOW24-R-200 / R-254: each entry point's own text. Wrap.reap loops. Standalone --reap runs one
        # reap_pass and returns 1 when the scope is unproven. A joined blob hid that the two were described
        # as the same loop.
        wrap = prepare_wrap.Wrap.reap.__doc__ or ''
        standalone = prepare_wrap.reap.__doc__ or ''
        module = prepare_wrap.__doc__ or ''
        for phrase in ('unbounded by design', 'fail-closed', 'self-healing', 'cgroup is removed'):
            self.assertIn(phrase, wrap, phrase)
        self.assertIn('unbounded by design', module)
        self.assertIn('one reap_pass', module)
        self.assertIn('returns 1', module)
        self.assertNotIn('same pass loop', module)
        self.assertNotIn('unbounded', standalone)
        self.assertIn('reap_pass', standalone)
        self.assertIn('returns 1', standalone)
        self.assertIn('does not loop', standalone)

    def test_r153_scopes_does_not_import_the_errno_module(self):
        # GONE is lifecycle.PROCS_GONE. `import errno` no longer names anything in this module.
        tree = ast.parse((PKG / 'scopes.py').read_text())
        imported = [alias.name for node in tree.body if isinstance(node, ast.Import) for alias in node.names]
        self.assertNotIn('errno', imported)

    def test_r206_a_cgroup_procs_test_is_loaded_once(self):
        # Low24Fix1 used to subclass Low24CgroupProcs, so each of those tests ran under both class names.
        suite = unittest.defaultTestLoader.loadTestsFromModule(sys.modules[__name__])
        names = [case.id().rsplit('.', 1)[-1] for case in _iter_tests(suite)]
        duplicated = sorted(name for name in set(names) if names.count(name) > 1)
        self.assertEqual(duplicated, [], duplicated)


def _iter_tests(suite):
    for item in suite:
        if isinstance(item, unittest.TestSuite):
            yield from _iter_tests(item)
        else:
            yield item


class Low24Fix2(Low24Support, unittest.TestCase):
    """LOW24 round-2 fixes. Behavior that a5ace0c4 gets wrong fails here. Pins of behavior it already has
    kill the reviewer's mutants. Injected readers and ordinary-file modes, never a live agent."""

    def _populated(self, *names):
        root = _root(self)
        dirs = {}
        for name in names:
            directory = root / name
            directory.mkdir(parents=True)
            (directory / 'cgroup.events').write_text('populated 1\n')
            (directory / 'cgroup.procs').write_text('')
            (directory / 'cgroup.kill').write_text('')
            dirs[name] = directory
        return root, dirs

    def _deny(self, directory, filenames):
        held = []
        for filename in filenames:
            path = directory / filename
            path.chmod(0)
            held.append(path)
        return held

    def _restore(self, held):
        for path in held:
            try:
                path.chmod(0o644)
            except OSError:
                pass

    def _run_cleanup(self, root, names, deny, *, read_hook=None):
        """Real cgroup_signal and cgroup_kill on ordinary files. `deny` maps a scope name to filenames made mode 0.
        After a kill the events file is populated 0, so a later read can see the escalation."""
        manifest = lifecycle.Manifest({})
        attempted, killed = [], []
        real_signal, real_kill = lifecycle.cgroup_signal, lifecycle.cgroup_kill
        real_open, real_read = os.open, os.read
        watched = set()
        first = root / names[0]
        first_ino = first.stat().st_ino
        held = []

        def term(path, *args):
            attempted.append(path)
            return real_signal(path, *args)

        def escalate(path, ident):
            killed.append(path)
            rc = real_kill(path, ident)
            events = lifecycle.cgroup_dir(path) / 'cgroup.events'
            mode = events.stat().st_mode & 0o777
            if mode == 0:
                events.chmod(0o644)
            events.write_text('populated 0\n')
            if mode == 0:
                events.chmod(0)
            return rc

        def opened(path, flags, mode=0o777, *, dir_fd=None):
            fd = real_open(path, flags, mode, dir_fd=dir_fd)
            if read_hook is not None and path == 'cgroup.events' and dir_fd is not None \
                    and os.fstat(dir_fd).st_ino == first_ino:
                watched.add(fd)
            return fd

        def reading(fd, size):
            if fd in watched:
                watched.discard(fd)
                read_hook()
            return real_read(fd, size)

        try:
            with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                    mock.patch.object(lifecycle, 'KILL_GRACE', 0), \
                    mock.patch.object(lifecycle, 'cgroup_signal', term), \
                    mock.patch.object(lifecycle, 'cgroup_kill', escalate), \
                    mock.patch.object(os, 'open', opened), \
                    mock.patch.object(os, 'read', reading):
                for name in names:
                    manifest.register({'kind': 'scope', 'name': name, 'role': 'work', 'cgroup': '/' + name})
                for name, filenames in deny.items():
                    held.extend(self._deny(root / name, filenames))
                try:
                    proof = manifest.cleanup(time.monotonic() + 0.3)
                except OSError as exc:
                    self.fail(f'cleanup aborted on {type(exc).__name__}: {exc}')
            return attempted, killed, proof
        finally:
            self._restore(held)
            manifest.close()

    def _assert_every_scope(self, names, attempted, killed, proof):
        paths = ['/' + name for name in names]
        self.assertEqual(attempted, paths, attempted)
        self.assertEqual(killed, paths, killed)
        self.assertFalse(proof['ok'], proof)
        blob = '\n'.join(proof['problems'])
        self.assertIn(names[0], blob, proof)
        self.assertIn('unreadable', blob, proof)

    def test_r250_an_unreadable_member_list_still_kills_every_populated_scope(self):
        # The reviewer's members-only case. a5ace0c4 already continues. The pin is that the others are killed.
        names = ('a.scope', 'b.scope')
        root, _dirs = self._populated(*names)
        attempted, killed, proof = self._run_cleanup(root, names, {'a.scope': ['cgroup.procs']})
        self._assert_every_scope(names, attempted, killed, proof)
        self.assertIn('cgroup.procs', '\n'.join(proof['problems']), proof)

    def test_r250_unreadable_members_and_events_still_kill_every_populated_scope(self):
        # check_permissions.py members-and-events: cgroup.events EACCES aborts before any cgroup.kill.
        names = ('a.scope', 'b.scope')
        root, _dirs = self._populated(*names)
        attempted, killed, proof = self._run_cleanup(
            root, names, {'a.scope': ['cgroup.procs', 'cgroup.events']})
        self._assert_every_scope(names, attempted, killed, proof)

    def test_r250_unreadable_events_still_kill_every_populated_scope(self):
        # Events alone, on the first of two populated scopes. The second must still be SIGTERM'd and killed.
        names = ('a.scope', 'b.scope')
        root, _dirs = self._populated(*names)
        attempted, killed, proof = self._run_cleanup(root, names, {'a.scope': ['cgroup.events']})
        self._assert_every_scope(names, attempted, killed, proof)

    def test_r250_an_events_read_error_still_kills_every_populated_scope(self):
        # cgroup.events opens, then the read raises EIO. That is not GONE and must not skip the other scope.
        names = ('a.scope', 'b.scope')
        root, _dirs = self._populated(*names)

        def read_hook():
            raise OSError(errno.EIO, 'Input/output error')

        attempted, killed, proof = self._run_cleanup(root, names, {}, read_hook=read_hook)
        self._assert_every_scope(names, attempted, killed, proof)
        self.assertIn('a.scope', '\n'.join(proof['problems']))

    def test_r253_three_populated_scopes_are_killed_after_a_member_error(self):
        # Mutant H skips every cgroup.kill once any problem is recorded. Three populated scopes, the first
        # member list fails, and the other two are still forced.
        names = ('a.scope', 'b.scope', 'c.scope')
        root, dirs = self._populated(*names)
        attempted, killed = [], []

        def term(path, ident, sig):
            attempted.append(path)
            if path.endswith('/a.scope'):
                raise OSError(errno.EIO, 'Input/output error', 'cgroup.procs')
            return {'signalled': 1, 'ended': 0, 'skipped': 0}

        def escalate(path, ident):
            killed.append(path)
            (dirs[path[1:]] / 'cgroup.events').write_text('populated 0\n')
            return 'killed'

        manifest = lifecycle.Manifest({})
        try:
            with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                    mock.patch.object(lifecycle, 'KILL_GRACE', 0), \
                    mock.patch.object(lifecycle, 'cgroup_signal', term), \
                    mock.patch.object(lifecycle, 'cgroup_kill', escalate):
                for name in names:
                    manifest.register({'kind': 'scope', 'name': name, 'role': 'work', 'cgroup': '/' + name})
                try:
                    proof = manifest.cleanup(time.monotonic() + 0.3)
                except OSError as exc:
                    self.fail(f'cleanup aborted on {type(exc).__name__}: {exc}')
        finally:
            manifest.close()
        self._assert_every_scope(names, attempted, killed, proof)
        self.assertEqual(len(proof['problems']), 1, proof)

    def test_r250_standalone_reap_writes_the_failure_and_releases_pidfds(self):
        # check_permissions.py test_cli_error: events and members unreadable. --reap must write reap.json,
        # close the pidfds it opened, and return 1. It must not raise before show or cgroup.kill.
        # The recorded descendant is a pipe this test opened, not a live process: nothing is signalled.
        root, dirs = self._populated('hoh-m4-prepare-low24fix2.scope')
        name = 'hoh-m4-prepare-low24fix2.scope'
        directory = dirs[name]
        path = '/' + name
        read_fd, write_fd = os.pipe()

        def release(fd):
            try:
                os.close(fd)
            except OSError:
                pass

        self.addCleanup(release, read_fd)
        self.addCleanup(release, write_fd)
        sent = []

        def fake_pidfd(pid, start):
            if pid == 42004 and start == '456':
                return read_fd
            return None

        def fake_send(fd, sig):
            sent.append((fd, sig))
            return 'ended'

        kills = []
        real_kill = lifecycle.cgroup_kill

        def escalate(cgroup, ident):
            kills.append(cgroup)
            return real_kill(cgroup, ident)

        stopped = {'exit': 0, 'LoadState': 'not-found', 'ActiveState': 'inactive', 'ControlGroup': '',
                   'InvocationID': ''}
        show = mock.Mock(return_value=stopped)
        held = []
        try:
            with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                    mock.patch.object(lifecycle, 'cgroup_kill', escalate), \
                    mock.patch.object(lifecycle, 'pidfd_for', fake_pidfd), \
                    mock.patch.object(prepare_wrap, 'process_cgroup', lambda pid: path), \
                    mock.patch.object(lifecycle, 'send', fake_send), \
                    mock.patch.object(prepare_wrap, 'real_env', return_value={}), \
                    mock.patch.object(prepare_wrap, 'show', show), \
                    mock.patch.object(prepare_wrap, 'systemctl', side_effect=AssertionError('unplanned systemctl')), \
                    mock.patch.object(prepare_wrap, 'SETTLE_S', 0), \
                    mock.patch.object(prepare_wrap, 'DRAIN_S', 0):
                dev, ino = lifecycle.cgroup_id(path)
                record = {'exec_id': 'low24fix2',
                          'scope': {'name': name, 'cgroup': path, 'dev': dev, 'ino': ino, 'invocation_id': 'ours'},
                          'wrapper': {'pid': 42003, 'start': '123'}}
                (root / 'wrapper.json').write_text(json.dumps(record))
                (root / 'descendants.jsonl').write_text(
                    json.dumps({'pid': 42004, 'start': '456', 'role': 'descendant'}) + '\n')
                held = self._deny(directory, ['cgroup.procs', 'cgroup.events'])
                try:
                    rc = prepare_wrap.reap(root, lambda text: None, kill_grace=0)
                except OSError as exc:
                    self.fail(f'reap aborted on {type(exc).__name__}: {exc}')
            self.assertEqual(rc, 1)
            self.assertGreaterEqual(show.call_count, 1, 'show did not run')
            self.assertEqual(kills, [path], kills)
            self.assertIn((read_fd, signal.SIGTERM), sent, sent)
            try:
                os.fstat(read_fd)
            except OSError as exc:
                self.assertEqual(exc.errno, errno.EBADF, exc)
            else:
                self.fail('a pidfd opened by --reap was not closed')
            body = json.loads((root / 'reap.json').read_text())
            self.assertFalse(body['ok'], body)
            self.assertTrue(body.get('problems'), body)
        finally:
            self._restore(held)

    def _proc_case(self, module_name, root, stage, code):
        stat_ok = ['R'] + ['0'] * 18 + ['300']
        status_ok = ['Name:\tunit', 'Cpus_allowed_list:\t0-3']

        def stat_fields(pid, stage=stage, code=code):
            if pid == 42001 and stage == 'stat':
                raise OSError(code, os.strerror(code))
            return list(stat_ok)

        def status_lines(pid, stage=stage, code=code):
            if pid == 42001 and stage == 'status':
                raise OSError(code, os.strerror(code))
            return list(status_ok)

        if module_name == 'envelope':
            with mock.patch.object(envelope, 'CGROUP_ROOT', root), \
                    mock.patch.object(envelope, 'stat_fields', side_effect=stat_fields), \
                    mock.patch.object(envelope, 'status_lines', side_effect=status_lines):
                got = envelope.scan('/u.slice/a.scope')
            rows = [row for row in got.get('unreadable') or [] if row.get('pid') == 42001]
            text_of = lambda row: row.get('error', '')
        else:
            def start_time(pid, stage=stage, code=code):
                if pid == 42001 and stage == 'stat':
                    raise OSError(code, os.strerror(code))
                return '300'

            def cpus_allowed(pid, stage=stage, code=code):
                if pid == 42001 and stage == 'status':
                    raise OSError(code, os.strerror(code))
                return '0-3'

            with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                    mock.patch.object(setup, 'start_time', side_effect=start_time), \
                    mock.patch.object(setup, 'cpus_allowed', side_effect=cpus_allowed):
                got = setup.envelope('/u.slice/a.scope')
            rows = [row for row in got['problems'] if row.get('pid') == 42001 and row.get('unreadable')]
            text_of = lambda row: row.get('unreadable', '')
        if code in (errno.ENOENT, errno.ESRCH):
            self.assertEqual(rows, [], got)
        else:
            self.assertEqual(len(rows), 1, got)
            self.assertIn(str(code), text_of(rows[0]), rows)
            self.assertIn('42001', text_of(rows[0]) + str(rows[0].get('pid')), rows)
        self.assertEqual([row['pid'] for row in got['pids']], [42002], got)
        return got

    def test_r251_envelope_stat_and_status_each_keep_a_later_pid(self):
        # Mutant C puts ENODEV in PROC_GONE. Mutant D swallows a status OSError. Both reads, both loops.
        root = self.fake(procs='42001\n42002\n')
        for stage in ('stat', 'status'):
            for code in (errno.ENOENT, errno.ESRCH, errno.EACCES, errno.EIO, errno.ENODEV):
                with self.subTest(stage=stage, errno=code):
                    self._proc_case('envelope', root, stage, code)

    def test_r251_setup_stat_and_status_each_keep_a_later_pid(self):
        root = self.fake(procs='42001\n42002\n')
        for stage in ('stat', 'status'):
            for code in (errno.ENOENT, errno.ESRCH, errno.EACCES, errno.EIO, errno.ENODEV):
                with self.subTest(stage=stage, errno=code):
                    self._proc_case('setup', root, stage, code)

    def test_r252_judge_keeps_the_pid_and_the_sample_distinguishes_two_errors(self):
        # Two filename-less EIO rows. judge used to drop the pid, so the written sample could not tell them apart.
        import guardian
        root = self.fake(procs='42001\n42002\n')
        stat_ok = ['R'] + ['0'] * 18 + ['300']

        def status_lines(_pid):
            raise OSError(errno.EIO, 'Input/output error')

        state = _root(self)
        guardian_proc = guardian.Guardian(state, state / 'sock')
        guardian_proc.manifest = lifecycle.Manifest({})
        guardian_proc.hello = {'declared_cgroups': [], 'cpus': [0, 1, 2, 3]}
        guardian_proc.sample_start = time.monotonic() - 1
        guardian_proc.runner_cgroup = '/r'
        self.assertTrue(guardian_proc.register_envelope(
            {'kind': 'slice', 'cgroup': '/u.slice/a.scope', 'envelope': ENV, 'group': 'release'})['ok'])
        with mock.patch.object(envelope, 'CGROUP_ROOT', root), \
                mock.patch.object(envelope, 'stat_fields', return_value=stat_ok), \
                mock.patch.object(envelope, 'status_lines', side_effect=status_lines):
            found = envelope.scan('/u.slice/a.scope')
            judged = envelope.judge(ENV, '/u.slice/a.scope', found, {'/u.slice/a.scope'},
                                    {'seen': {}, 'pending': {}}, mono=0.0)
            guardian_proc.take_envelope_sample()
        unread = [row for row in judged if row['kind'] == 'unreadable']
        self.assertEqual([row.get('pid') for row in unread], [42001, 42002], unread)
        sample = json.loads((state / 'envelope-samples.jsonl').read_text())
        stored = [row for row in sample['violations'] if row['kind'] == 'unreadable']
        self.assertEqual([row.get('pid') for row in stored], [42001, 42002], stored)
        self.assertEqual(len({json.dumps(row, sort_keys=True) for row in stored}), 2, stored)
        verdict = guardian_proc.verdict(time.monotonic())
        self.assertEqual(verdict['status'], 'MISMATCH', verdict)
        self.assertEqual(verdict['reason'], 'REFERENCE_ENV_MISMATCH')

    def test_r203_a_non_gone_directory_open_is_raised(self):
        # O8: any directory-open error becomes 'removed'. EACCES must stay a PermissionError.
        root = self.fake()

        def hook(path, dir_fd, target):
            if dir_fd is None and os.fspath(path) == target:
                raise PermissionError(errno.EACCES, 'Permission denied')

        with self.assertRaises(PermissionError) as caught:
            self._cgroup_state(root, open_hook=hook, propagate=True)
        self.assertEqual(caught.exception.errno, errno.EACCES)

    def test_r203_a_non_gone_events_open_is_raised(self):
        # O9 swallows every events-open error. Mutant F reports EACCES as removed. Neither is removed.
        root = self.fake()

        def hook(path, _dir_fd, _target):
            if path == 'cgroup.events':
                raise PermissionError(errno.EACCES, 'Permission denied')

        with self.assertRaises(PermissionError) as caught:
            self._cgroup_state(root, open_hook=hook, propagate=True)
        self.assertEqual(caught.exception.errno, errno.EACCES)

    def test_r203_a_non_gone_events_read_is_raised(self):
        root = self.fake()

        def hook():
            raise OSError(errno.EIO, 'Input/output error')

        with self.assertRaises(OSError) as caught:
            self._cgroup_state(root, read_hook=hook, propagate=True)
        self.assertEqual(caught.exception.errno, errno.EIO)

    def test_r204_setup_proc_permission_reaches_the_identity_verdict(self):
        # Probe P1. O6 stores a pid row and does not judge it, so identity passes.
        root = self.fake(procs='42\n')
        host = setup.cgroup_of(os.getpid())
        show = {'Id': 'hoh-m4-host.scope', 'MainPID': '0', 'ControlGroup': host, 'InvocationID': 'inv',
                'LoadState': 'loaded', 'ActiveState': 'active'}
        chain = self._chain(show)
        chain.p.records = {'slice': {'ControlGroup': '/u.slice/a.scope'}}
        denied = PermissionError(errno.EACCES, 'Permission denied', '/proc/42/stat')
        with mock.patch.object(setup.candidate_readback, 'attempt_registrations', return_value=[]), \
                mock.patch.object(private, 'subtree_pids', return_value=[os.getpid()]), \
                mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                mock.patch.object(setup, 'start_time', side_effect=lambda pid: (_ for _ in ()).throw(denied)
                                  if pid == 42 else '1'):
            try:
                got = chain.identity(1)
            except private.SetupError as exc:
                got = exc
        self.assertIsInstance(got, private.SetupError, got)
        self.assertEqual(got.reason, 'IDENTITY_UNREAD', got)
        self.assertTrue(any(isinstance(row, dict) and row.get('pid') == 42
                            and 'PermissionError' in row.get('unreadable', '') for row in got.detail), got.detail)

    def test_r204_envelope_proc_permission_is_a_judged_violation(self):
        # Probe P2. O7 drops an unreadable row that carries a pid, so judge reports no violation.
        root = self.fake(procs='42\n')
        denied = PermissionError(errno.EACCES, 'Permission denied', '/proc/42/stat')
        with mock.patch.object(envelope, 'CGROUP_ROOT', root), \
                mock.patch.object(envelope, 'stat_fields', side_effect=denied):
            found = envelope.scan('/u.slice/a.scope')
        state = {'seen': {}, 'pending': {}}
        out = envelope.judge(ENV, '/u.slice/a.scope', found, {'/u.slice/a.scope'}, state)
        rows = [row for row in out if row['kind'] == 'unreadable']
        self.assertTrue(rows, out)
        self.assertTrue(any(row.get('pid') == 42 for row in rows), rows)
        self.assertTrue(any('/proc/42/stat' in (row.get('error') or '') for row in rows), rows)

    def test_r205_a_slash_control_group_is_not_the_cgroup_root_walk(self):
        # O1 refuses only ''. ControlGroup='/' is the same root and must not be walked.
        got, calls = self._run_identity(self._empty_show(ControlGroup='/'), lambda cgroup: [os.getpid()])
        self.assertIsInstance(got, private.SetupError, (got, calls))
        self.assertEqual(got.reason, 'IDENTITY_UNREAD')
        self.assertFalse(any(self._walks_root(cgroup) for cgroup in calls), calls)

    def test_r205_each_empty_control_group_branch_names_itself(self):
        # O2 swaps the two messages. Each branch keeps its own sentence.
        unit = 'hoh-m4-host-x.scope'
        cases = (
            ('loaded-active', {'LoadState': 'loaded', 'ActiveState': 'active'},
             'empty ControlGroup is the cgroup root', 'holding nothing'),
            ('unloaded', {'LoadState': 'not-found', 'ActiveState': 'inactive'},
             'holding nothing', 'cgroup root'),
        )
        for name, over, present, absent in cases:
            with self.subTest(branch=name):
                got, calls = self._run_identity(self._empty_show(**over), lambda cgroup: [os.getpid()])
                self.assertIsInstance(got, private.SetupError, (got, calls))
                self.assertEqual(got.reason, 'IDENTITY_UNREAD')
                text = str(got.detail)
                self.assertIn(unit, text)
                self.assertIn(present, text, text)
                self.assertNotIn(absent, text, text)
                self.assertFalse(any(self._walks_root(cgroup) for cgroup in calls), calls)

    def test_r205_show_asks_for_load_state_and_active_state(self):
        # O11 drops LoadState and ActiveState from the show properties.
        show = self._empty_show(LoadState='loaded', ActiveState='active')
        chain = self._chain(show)
        with mock.patch.object(setup.candidate_readback, 'attempt_registrations', return_value=[]), \
                mock.patch.object(setup, 'envelope', return_value={'problems': [], 'cgroups': [], 'pids': []}), \
                mock.patch.object(private, 'subtree_pids', return_value=[os.getpid()]):
            try:
                chain.identity(1)
            except private.SetupError:
                pass
        props = chain.p.show.call_args.args[1]
        self.assertIn('LoadState', props, props)
        self.assertIn('ActiveState', props, props)

    def test_r255_a_transient_or_missing_state_does_not_claim_the_unit_is_empty(self):
        # activating / deactivating / a missing state is an unconfirmed read. It records the states and does not
        # say the unit holds nothing.
        shows = []
        activating = self._empty_show(LoadState='loaded', ActiveState='activating')
        deactivating = self._empty_show(LoadState='loaded', ActiveState='deactivating')
        missing_active = self._empty_show(LoadState='loaded')
        del missing_active['ActiveState']
        missing_load = self._empty_show(ActiveState='inactive')
        del missing_load['LoadState']
        shows = (
            ('activating', activating, 'activating'),
            ('deactivating', deactivating, 'deactivating'),
            ('missing-active', missing_active, 'ActiveState'),
            ('missing-load', missing_load, 'LoadState'),
        )
        for name, show, needle in shows:
            with self.subTest(state=name):
                got, calls = self._run_identity(show, lambda cgroup: [os.getpid()])
                self.assertIsInstance(got, private.SetupError, (got, calls))
                self.assertEqual(got.reason, 'IDENTITY_UNREAD')
                text = str(got.detail)
                self.assertIn('LoadState=', text, text)
                self.assertIn('ActiveState=', text, text)
                self.assertIn(needle, text, text)
                self.assertNotIn('holding nothing', text, text)
                self.assertNotIn('does not hold the host', text, text)
                self.assertFalse(any(self._walks_root(cgroup) for cgroup in calls), calls)


# Helpers live on Low24Fix1. Low24Fix2 does not subclass it (that would run its tests twice, R-206).
for _helper in ('_assert_no_raise', '_scandir_raising', '_manifest', '_chain', '_run_identity',
                '_empty_show', '_walks_root', '_cgroup_state', '_envelope_proc', '_setup_proc',
                '_assert_cgroup_form'):
    setattr(Low24Support, _helper, Low24Fix1.__dict__[_helper])
# _tracked stayed on Low24CgroupProcs. Low24Fix1 no longer subclasses it (R-206), so publish the helper.
setattr(Low24Support, '_tracked', Low24CgroupProcs.__dict__['_tracked'])


class Low24Fix3(Low24Support, unittest.TestCase):
    """DC-LOW24-CLEANUP C5: one fault matrix per entry point.

    Three populated scopes, one persistent fault (step x errno x position). Cleanup must return, every other
    scope's cgroup.kill must receive 1, and the failing scope must be named with its step and errno. Standalone
    reap writes reap.json, stops the unit only after the inode was confirmed, and recorded_gone follows C3.
    Claude P1-P3 and the Codex edge.py cells are rows of this matrix. Red on 5f427162 where the directory open
    still escapes.

    DC-LOW24-CLEANUP-2 D5 extends both matrices: the identity check (and, for reap, the scan's identity stat) and
    the cgroup.procs open are steps; each step starts failing before any confirmation ('start'), after the failing
    object's first descriptor identity match ('confirmed'), or only once ('once': the recovery rows, R-401). Every
    cell also asserts that its fault fired, the failing object's own kill file per D2 (R-405), its fault in
    `problems` with step and errno and 'still populated' first (R-402, R-403), the recorded pid in `problems`
    (R-455), and for standalone reap a stop iff some observation confirmed the identity.
    """

    _NAMES = (
        'hoh-m4-prepare-low24fix3-first.scope',
        'hoh-m4-prepare-low24fix3-later.scope',
        'hoh-m4-prepare-low24fix3-last.scope',
    )
    _POS = {'first': 0, 'middle': 1, 'last': 2}
    _STEPS = (
        'directory open',
        'identity check',
        'cgroup.events open',
        'cgroup.events read',
        'cgroup.kill open',
        'kill write',
        'cgroup.procs open',
        'cgroup.procs read',
    )
    # The scan's path identity stat is a reap step only: cleanup reads every registered cgroup beneath a descriptor.
    _REAP_STEPS = _STEPS + ('identity stat',)
    _ONSETS = ('start', 'confirmed', 'once')
    _ERRNOS = (('EACCES', errno.EACCES), ('EIO', errno.EIO))
    # The steps before the descriptor identity match: a fault there leaves that call unconfirmed.
    _UNCONFIRMED = frozenset({'directory open', 'identity check'})

    def _oserr(self, eno, filename):
        if eno == errno.EACCES:
            return PermissionError(eno, os.strerror(eno), filename)
        return OSError(eno, os.strerror(eno), filename)

    def _killed(self, step, onset):
        """D2: the failing object's cgroup.kill is written iff the read made for the kill decision saw it populated
        or confirmed its identity, and the kill itself did not fail."""
        if step in ('cgroup.kill open', 'kill write'):
            return False
        if step in self._UNCONFIRMED:
            return onset == 'once'  # only the first descriptor call failed; the decision read confirmed it
        return True

    def _stopped(self, step, onset):
        """D2: the standalone stop runs iff some observation of the pass confirmed the identity (monotone)."""
        return not (step in self._UNCONFIRMED and onset == 'start')

    def _assert_object_lines(self, problems, name, step, eno):
        """The failing object's lines: its fault names step and errno, every errno line names a step, and a
        'still populated' sentence comes before every fault line (D1)."""
        lines = [line for line in problems if name in line]
        code = errno.errorcode[eno]
        self.assertTrue(any(f'step={step};' in line and f'errno={code}' in line for line in lines),
                        f'{step}/{code} is not in the problems of {name}: {problems}')
        for line in problems:
            if 'errno=' in line:
                self.assertRegex(line, r'step=[^;=\s][^;]*;', f'a fault without a step: {line}')
        faults = [i for i, line in enumerate(lines) if 'step=' in line]
        populated = [i for i, line in enumerate(lines) if 'still populated' in line]
        if populated:
            self.assertTrue(all(populated[0] < i for i in faults), f'still populated is not first: {lines}')

    def _scopes(self, names):
        root = _root(self)
        dirs = {}
        for name in names:
            directory = root / name
            directory.mkdir(parents=True)
            (directory / 'cgroup.events').write_text('populated 1\n')
            (directory / 'cgroup.procs').write_text('')
            (directory / 'cgroup.kill').write_text('')
            dirs[name] = directory
        return root, dirs

    def _fault(self, step, eno, fail_dir, onset='start', fired=None):
        """An OS error at one step of the failing scope only. `onset` 'start': from the first call; 'confirmed':
        from the failing scope's first descriptor identity match on; 'once': the first occurrence of the step only.
        Every injected error is appended to `fired`, so a cell proves its fault reached production code."""
        real_open, real_read, real_write, real_close = os.open, os.read, os.write, os.close
        real_stat, real_fstat = os.stat, os.fstat
        fail_st = real_stat(fail_dir)
        fail_id = (fail_st.st_dev, fail_st.st_ino)
        fail_ino = fail_st.st_ino
        fail_path = os.fspath(fail_dir)
        fired = [] if fired is None else fired
        gate = {'active': onset == 'start', 'seen': 0}
        fd_kind = {}
        events_of = {}
        parent = fail_dir.parent
        for name in self._NAMES:
            directory = parent / name
            if directory.is_dir():
                events_of[directory.stat().st_ino] = directory / 'cgroup.events'

        def hit(this):
            if this != step:
                return False
            if onset == 'once':
                gate['seen'] += 1
                go = gate['seen'] == 1
            else:
                go = gate['active']
            if go:
                fired.append(this)
            return go

        def stat(path, *args, **kwargs):
            if isinstance(path, (str, bytes, os.PathLike)) and kwargs.get('dir_fd') is None \
                    and os.fspath(path) == fail_path and hit('identity stat'):
                raise self._oserr(eno, fail_path)
            return real_stat(path, *args, **kwargs)

        def fstat(fd):
            st = real_fstat(fd)
            if (st.st_dev, st.st_ino) == fail_id:
                if hit('identity check'):
                    raise self._oserr(eno, fail_path)
                if onset == 'confirmed':
                    gate['active'] = True
            return st

        def opened(path, flags, mode=0o777, *, dir_fd=None):
            name = os.fspath(path)
            ino = real_fstat(dir_fd).st_ino if dir_fd is not None else None
            if dir_fd is None and name == fail_path and hit('directory open'):
                raise self._oserr(eno, name)
            if ino == fail_ino and name in ('cgroup.events', 'cgroup.kill', 'cgroup.procs') and hit(f'{name} open'):
                raise self._oserr(eno, name)
            fd = real_open(path, flags, mode, dir_fd=dir_fd)
            if ino is not None and name in ('cgroup.events', 'cgroup.kill', 'cgroup.procs'):
                fd_kind[fd] = (ino, name)
            return fd

        def reading(fd, size):
            kind = fd_kind.get(fd)
            if kind is not None and kind[0] == fail_ino and kind[1] != 'cgroup.kill' and hit(f'{kind[1]} read'):
                raise self._oserr(eno, kind[1])
            return real_read(fd, size)

        def writing(fd, data):
            kind = fd_kind.get(fd)
            if kind is not None and kind[0] == fail_ino and kind[1] == 'cgroup.kill' and hit('kill write'):
                raise self._oserr(eno, 'cgroup.kill')
            n = real_write(fd, data)
            if kind is not None and kind[1] == 'cgroup.kill' and data == b'1':
                ev = events_of.get(kind[0])
                if ev is not None:
                    efd = real_open(ev, os.O_WRONLY | os.O_TRUNC)
                    try:
                        real_write(efd, b'populated 0\n')
                    finally:
                        real_close(efd)
            return n

        def closing(fd):
            fd_kind.pop(fd, None)
            return real_close(fd)

        return (
            mock.patch.object(os, 'stat', stat),
            mock.patch.object(os, 'fstat', fstat),
            mock.patch.object(os, 'open', opened),
            mock.patch.object(os, 'read', reading),
            mock.patch.object(os, 'write', writing),
            mock.patch.object(os, 'close', closing),
        )

    def _fds(self):
        return set(os.listdir('/proc/self/fd'))

    def _release_new_fds(self, before):
        for name in set(os.listdir('/proc/self/fd')) - before:
            try:
                os.close(int(name))
            except (OSError, ValueError):
                pass

    def _assert_reported(self, blob, name, step, eno):
        self.assertIn(name, blob, blob)
        self.assertIn(step, blob, blob)
        self.assertIn(errno.errorcode[eno], blob, blob)

    def _cleanup_cell(self, step, eno, position, onset):
        names = self._NAMES
        index = self._POS[position]
        root, dirs = self._scopes(names)
        manifest = lifecycle.Manifest({})
        before = self._fds()
        raised = None
        proof = None
        fired = []
        patches = self._fault(step, eno, dirs[names[index]], onset, fired)
        try:
            with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                    mock.patch.object(lifecycle, 'KILL_GRACE', 0):
                for name in names:
                    manifest.register({'kind': 'scope', 'name': name, 'role': 'work', 'cgroup': '/' + name})
                for patch in patches:
                    patch.start()
                try:
                    try:
                        proof = manifest.cleanup(time.monotonic() + 0.25)
                    except Exception as exc:  # noqa: BLE001 -- the cell's assertion is that this does not escape
                        raised = exc
                finally:
                    for patch in reversed(patches):
                        patch.stop()
        finally:
            manifest.close()
        leaked = self._fds() - before
        self._release_new_fds(before)
        kills = {name: (dirs[name] / 'cgroup.kill').read_text() for name in names}
        problems = [] if proof is None else [str(item) for item in proof.get('problems', [])]
        blob = '\n'.join(problems)
        self.assertIsNone(
            raised,
            f'cleanup raised {type(raised).__name__}: {raised}; kills={kills}; problems={blob}')
        self.assertIsNotNone(proof)
        self.assertTrue(fired, f'the {step} fault never reached production code')
        self.assertIs(proof['ok'], False, proof)
        failing = names[index]
        self._assert_reported(blob, failing, step, eno)
        self._assert_object_lines(problems, failing, step, eno)
        for name in names:
            if name == failing:
                continue
            self.assertEqual(kills[name], '1', f'{name} did not get cgroup.kill; kills={kills}; problems={blob}')
        # The failing scope's own kill file follows the read made for the kill decision (D2, R-405).
        self.assertEqual(kills[failing], '1' if self._killed(step, onset) else '', f'kills={kills}; problems={blob}')
        if any('still populated' in line for line in problems):
            self.assertIn('still populated', problems[0], problems)
        self.assertEqual(leaked, set(), 'a pidfd or directory fd stayed open')

    def test_dc_low24_cleanup_fault_matrix(self):
        # P1 and edge.py test_1 are the directory-open / EACCES / first row; Codex round 4's cleanup_term_directory
        # is the directory-open / once row (R-402), cleanup_fstat the identity-check rows (R-404).
        for step in self._STEPS:
            for ename, eno in self._ERRNOS:
                for position in self._POS:
                    for onset in self._ONSETS:
                        with self.subTest(entry='cleanup', step=step, errno=ename, position=position, onset=onset):
                            self._cleanup_cell(step, eno, position, onset)

    def test_d1_a_persistent_fault_is_one_line_per_phase(self):
        # D1: one append-only ledger per object, deduplicated on (phase, step, errno) only. A persistent events
        # read EIO on the first scope is read in several phases (grace, forced, drain, readback): one line each,
        # none repeated however often the drain loop reads it. A single slot (R-403) or 'the first error only'
        # (fix 3's state_exc) keeps one line.
        names = self._NAMES
        root, dirs = self._scopes(names)
        manifest = lifecycle.Manifest({})
        self.addCleanup(manifest.close)
        patches = self._fault('cgroup.events read', errno.EIO, dirs[names[0]])
        with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), mock.patch.object(lifecycle, 'KILL_GRACE', 0):
            for name in names:
                manifest.register({'kind': 'scope', 'name': name, 'role': 'work', 'cgroup': '/' + name})
            with contextlib.ExitStack() as stack:
                for patch in patches:
                    stack.enter_context(patch)
                proof = manifest.cleanup(time.monotonic() + 0.25)
        lines = [line for line in proof['problems'] if names[0] in line and 'step=cgroup.events read;' in line]
        self.assertGreaterEqual(len(lines), 2, proof['problems'])
        self.assertEqual(len(lines), len(set(lines)), proof['problems'])

    def _reap_one(self, root, out, name, step, eno, fail_dir, opened, onset='start', fired=None):
        path = '/' + name
        leader = os.getpid()
        start = lifecycle.start_time(leader)
        loaded = {'exit': 0, 'LoadState': 'loaded', 'ActiveState': 'active', 'ControlGroup': path,
                  'InvocationID': 'ours', 'Id': name}
        show = mock.Mock(return_value=loaded)
        stops = []

        def systemctl(args, env):
            stops.append(list(args))
            return {'exit': 0}

        def open_fd(pid, start_token):
            if int(pid) == 42003:
                return None
            fd = os.pidfd_open(os.getpid())
            opened.append(fd)
            return fd

        patches = [
            mock.patch.object(lifecycle, 'CGROUP_ROOT', root),
            mock.patch.object(lifecycle, 'pidfd_for', open_fd),
            mock.patch.object(prepare_wrap, 'process_cgroup', lambda pid: path),
            mock.patch.object(lifecycle, 'send', lambda fd, sig: 'signalled'),
            mock.patch.object(prepare_wrap, 'real_env', return_value={}),
            mock.patch.object(prepare_wrap, 'show', show),
            mock.patch.object(prepare_wrap, 'systemctl', systemctl),
            mock.patch.object(prepare_wrap, 'SETTLE_S', 0),
            mock.patch.object(prepare_wrap, 'DRAIN_S', 0),
            mock.patch.object(prepare_wrap, 'KILL_GRACE', 0),
        ]
        raised = None
        rc = None
        fault = self._fault(step, eno, fail_dir, onset, fired) if fail_dir is not None else ()
        try:
            for patch in patches:
                patch.start()
            dev, ino = lifecycle.cgroup_id(path)
            record = {
                'exec_id': 'low24fix3',
                'scope': {'name': name, 'cgroup': path, 'dev': dev, 'ino': ino, 'invocation_id': 'ours'},
                'wrapper': {'pid': 42003, 'start': 'dead-wrapper'},
                'leader': {'pid': leader, 'start': start, 'role': 'leader'},
            }
            (out / 'wrapper.json').write_text(json.dumps(record))
            (out / 'descendants.jsonl').write_text(
                json.dumps({'pid': leader + 1, 'start': 'synthetic-a', 'role': 'descendant'}) + '\n'
                + json.dumps({'pid': leader + 2, 'start': 'synthetic-b', 'role': 'descendant'}) + '\n')
            for patch in fault:
                patch.start()
            try:
                # A short grace, so the scan's identity stat after a confirmation is read (Codex's
                # test_stat_after_confirmation): the leader is this process, so the grace runs out.
                rc = prepare_wrap.reap(out, lambda text: None, kill_grace=0.05)
            except Exception as exc:  # noqa: BLE001
                raised = exc
        finally:
            for patch in reversed(fault):
                patch.stop()
            for patch in reversed(patches):
                patch.stop()
        body = json.loads((out / 'reap.json').read_text()) if (out / 'reap.json').is_file() else None
        return {'rc': rc, 'raised': raised, 'show': show.call_count, 'stops': stops, 'body': body,
                'leader': leader}

    def _reap_cell(self, step, eno, position, onset):
        names = self._NAMES
        index = self._POS[position]
        root, dirs = self._scopes(names)
        before = self._fds()
        opened = []
        fired = []
        results = {}
        try:
            for i, name in enumerate(names):
                out = root / f'out-{name}'
                out.mkdir()
                # The fault hook keys off the failing directory only; the other scopes run with no hook.
                fault_dir = dirs[name] if i == index else None
                results[name] = self._reap_one(root, out, name, step, eno, fault_dir, opened, onset, fired)
            closed = []
            for fd in opened:
                try:
                    os.fstat(fd)
                except OSError as exc:
                    closed.append(exc.errno == errno.EBADF)
                else:
                    closed.append(False)
        finally:
            for fd in opened:
                try:
                    os.close(fd)
                except OSError:
                    pass
        leaked = self._fds() - before
        self._release_new_fds(before)
        failing = names[index]
        got = results[failing]
        self.assertIsNone(
            got['raised'],
            f'{type(got["raised"]).__name__}: {got["raised"]}; rc={got["rc"]}; body={got["body"]}')
        self.assertEqual(got['rc'], 1, got)
        self.assertIsNotNone(got['body'], f'reap.json was not written; rc={got["rc"]} raised={got["raised"]}')
        self.assertTrue(fired, f'the {step} fault never reached production code')
        self.assertIs(got['body'].get('ok'), False, got['body'])
        blob = json.dumps(got['body'])
        problems = [str(item) for item in got['body'].get('problems', [])]
        self._assert_reported(blob, failing, step, eno)
        self._assert_object_lines(problems, failing, step, eno)
        self.assertIs(got['body'].get('recorded_gone'), False, got['body'])
        # R-455: the recorded leader (this process, alive) is named by a problem, not only echoed in `recorded`.
        self.assertTrue(any(str(got['leader']) in line for line in problems), problems)
        self.assertGreaterEqual(got['show'], 1, 'show did not run')
        stopped = any(args[:1] == ['stop'] for args in got['stops'])
        self.assertEqual(stopped, self._stopped(step, onset), got['stops'])
        kill = (dirs[failing] / 'cgroup.kill').read_text()
        self.assertEqual(kill, '1' if self._killed(step, onset) else '', f'kill={kill!r}; problems={problems}')
        if step in ('directory open', 'cgroup.events open', 'cgroup.events read'):
            self.assertIn('skipped:', blob, blob)
            self.assertNotIn('not settled within its', blob, blob)
        for name in names:
            if name == failing:
                continue
            kill = (dirs[name] / 'cgroup.kill').read_text()
            self.assertEqual(kill, '1', f'{name} kill={kill!r}; result={results[name]}')
            self.assertIsNotNone(results[name]['body'], name)
        self.assertTrue(opened, 'the reap opened no pidfd to release')
        self.assertTrue(all(closed), f'pidfds still open: {list(zip(opened, closed))}')
        self.assertEqual(leaked, set(), 'a pidfd or directory fd stayed open')

    def test_dc_low24_reap_fault_matrix(self):
        # P2 and edge.py test_6 are directory-open rows. Events rows are edge.py test_5. Codex round 4: stat_first
        # and stat_after_confirmation are the identity-stat start/confirmed rows (R-400), reap_fstat the
        # identity-check start rows (R-404); the directory-open / confirmed rows stop after the signal confirmed.
        # recorded_gone is false while this process is the recorded leader (C3, R-351 / R-302).
        for step in self._REAP_STEPS:
            for ename, eno in self._ERRNOS:
                for position in self._POS:
                    for onset in self._ONSETS:
                        with self.subTest(entry='reap', step=step, errno=ename, position=position, onset=onset):
                            self._reap_cell(step, eno, position, onset)

    def test_dc_low24_reap_pass_raise_does_not_claim_recorded_gone(self):
        # Claude P3: a pass that raises must not write recorded_gone true. The recorded pid is named.
        root, dirs = self._scopes(('hoh-m4-prepare-low24fix3.scope',))
        name = 'hoh-m4-prepare-low24fix3.scope'
        out = root / 'out'
        out.mkdir()
        opened = []
        before = self._fds()
        try:
            with mock.patch.object(prepare_wrap, 'reap_pass', side_effect=RuntimeError('probe pass failure')):
                got = self._reap_one(root, out, name, 'directory open', errno.EACCES, None, opened)
            closed = []
            for fd in opened:
                try:
                    os.fstat(fd)
                except OSError as exc:
                    closed.append(exc.errno == errno.EBADF)
                else:
                    closed.append(False)
        finally:
            for fd in opened:
                try:
                    os.close(fd)
                except OSError:
                    pass
            self._release_new_fds(before)
        self.assertIsNone(got['raised'], got['raised'])
        self.assertEqual(got['rc'], 1, got)
        self.assertIsNotNone(got['body'])
        self.assertIs(got['body'].get('ok'), False, got['body'])
        self.assertIs(got['body'].get('recorded_gone'), False, got['body'])
        self.assertIn(str(got['leader']), json.dumps(got['body']), got['body'])
        # R-455: a problem names the recorded pid; the `recorded` echo alone does not count.
        self.assertTrue(any(str(got['leader']) in str(line) for line in got['body'].get('problems', [])),
                        got['body'])
        self.assertTrue(opened and all(closed), closed)

    def test_dc_low24_reap_partial_registration_writes_reap_json_and_releases_pidfds(self):
        # C4 / edge.py test_7 / R-352: the third pidfd open raises. The fds already opened are closed and
        # reap.json names the failed registration.
        root, _dirs = self._scopes(('hoh-m4-prepare-low24fix3.scope',))
        name = 'hoh-m4-prepare-low24fix3.scope'
        out = root / 'out'
        out.mkdir()
        path = '/' + name
        opened = []
        before = self._fds()
        calls = {'n': 0}

        def open_fd(pid, start):
            if int(pid) == 42003:
                return None
            calls['n'] += 1
            if calls['n'] == 3:
                raise OSError(errno.EMFILE, 'Too many open files', 'pidfd_open')
            fd = os.pidfd_open(os.getpid())
            opened.append(fd)
            return fd

        dev, ino = None, None
        raised = None
        rc = None
        try:
            with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                    mock.patch.object(lifecycle, 'pidfd_for', open_fd), \
                    mock.patch.object(prepare_wrap, 'process_cgroup', lambda pid: path), \
                    mock.patch.object(lifecycle, 'send', lambda fd, sig: 'signalled'), \
                    mock.patch.object(prepare_wrap, 'real_env', return_value={}), \
                    mock.patch.object(prepare_wrap, 'show', return_value={
                        'exit': 0, 'LoadState': 'not-found', 'ActiveState': 'inactive', 'ControlGroup': '',
                        'InvocationID': ''}), \
                    mock.patch.object(prepare_wrap, 'systemctl', side_effect=AssertionError('no manager')), \
                    mock.patch.object(prepare_wrap, 'SETTLE_S', 0), \
                    mock.patch.object(prepare_wrap, 'DRAIN_S', 0):
                dev, ino = lifecycle.cgroup_id(path)
                leader = os.getpid()
                record = {
                    'exec_id': 'low24fix3',
                    'scope': {'name': name, 'cgroup': path, 'dev': dev, 'ino': ino, 'invocation_id': 'ours'},
                    'wrapper': {'pid': 42003, 'start': 'dead-wrapper'},
                    'leader': {'pid': leader, 'start': lifecycle.start_time(leader), 'role': 'leader'},
                }
                (out / 'wrapper.json').write_text(json.dumps(record))
                (out / 'descendants.jsonl').write_text(
                    json.dumps({'pid': leader + 1, 'start': 'synthetic-a'}) + '\n'
                    + json.dumps({'pid': leader + 2, 'start': 'synthetic-b'}) + '\n')
                try:
                    rc = prepare_wrap.reap(out, lambda text: None, kill_grace=0)
                except OSError as exc:
                    raised = exc
            closed = []
            for fd in opened:
                try:
                    os.fstat(fd)
                except OSError as exc:
                    closed.append(exc.errno == errno.EBADF)
                else:
                    closed.append(False)
        finally:
            for fd in opened:
                try:
                    os.close(fd)
                except OSError:
                    pass
            self._release_new_fds(before)
        self.assertIsNone(raised, f'registration error escaped: {raised}')
        self.assertEqual(rc, 1)
        body = json.loads((out / 'reap.json').read_text())
        self.assertIs(body.get('ok'), False, body)
        self.assertIs(body.get('recorded_gone'), False, body)
        text = json.dumps(body)
        self.assertIn('registration', text, body)
        self.assertIn('EMFILE', text, body)
        self.assertTrue(opened and all(closed), closed)
        self.assertEqual(self._fds(), before)

    def test_r304_early_reap_refusals_write_a_failure_record(self):
        # The three returns before a pass each write reap.json (ok false) and return 1.
        root = _root(self)

        def run(name, prepare):
            out = root / name
            out.mkdir()
            prepare(out)
            rc = prepare_wrap.reap(out, lambda text: None, kill_grace=0)
            body = json.loads((out / 'reap.json').read_text()) if (out / 'reap.json').is_file() else None
            return rc, body

        rc, body = run('missing', lambda out: None)
        self.assertEqual(rc, 1)
        self.assertIsNotNone(body, 'a missing scope record wrote no reap.json')
        self.assertIs(body.get('ok'), False, body)
        self.assertIs(body.get('recorded_gone'), False, body)

        def incomplete(out):
            (out / 'wrapper.json').write_text(json.dumps({
                'scope': {'name': 'not-a-prepare-scope', 'cgroup': '', 'dev': None, 'ino': None},
                'wrapper': {'pid': 1, 'start': 'x'}}))

        rc, body = run('incomplete', incomplete)
        self.assertEqual(rc, 1)
        self.assertIsNotNone(body, 'an incomplete scope record wrote no reap.json')
        self.assertIs(body.get('ok'), False, body)
        self.assertIs(body.get('recorded_gone'), False, body)

        out = root / 'running'
        out.mkdir()
        name = 'hoh-m4-prepare-low24fix3.scope'
        directory = root / name
        directory.mkdir()
        (directory / 'cgroup.events').write_text('populated 0\n')
        (directory / 'cgroup.procs').write_text('')
        (directory / 'cgroup.kill').write_text('')
        held = []

        def open_fd(pid, start):
            fd = os.pidfd_open(os.getpid())
            held.append(fd)
            return fd

        with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                mock.patch.object(lifecycle, 'pidfd_for', open_fd):
            dev, ino = lifecycle.cgroup_id('/' + name)
            (out / 'wrapper.json').write_text(json.dumps({
                'exec_id': 'low24fix3',
                'scope': {'name': name, 'cgroup': '/' + name, 'dev': dev, 'ino': ino, 'invocation_id': 'ours'},
                'wrapper': {'pid': os.getpid(), 'start': lifecycle.start_time(os.getpid())}}))
            rc = prepare_wrap.reap(out, lambda text: None, kill_grace=0)
        closed = []
        for fd in held:
            try:
                os.fstat(fd)
            except OSError as exc:
                closed.append(exc.errno == errno.EBADF)
            else:
                closed.append(False)
            try:
                os.close(fd)
            except OSError:
                pass
        body = json.loads((out / 'reap.json').read_text()) if (out / 'reap.json').is_file() else None
        self.assertEqual(rc, 1)
        self.assertIsNotNone(body, 'a live wrapper wrote no reap.json')
        self.assertIs(body.get('ok'), False, body)
        self.assertIs(body.get('recorded_gone'), False, body)
        self.assertTrue(held and all(closed), closed)


def _identity(st):
    return st.st_dev, st.st_ino


class Low24Fix4Probes(Low24Support, unittest.TestCase):
    """Codex round 4's probes (review4-codex-evidence/additional.py, ObjectChecks) as named rows of
    DC-LOW24-CLEANUP-2: three populated scopes on ordinary files, the first one the target, faults injected at the
    os calls. No signal is sent (send raises), no pidfd is held, the manager is a mock."""

    _NAMES = tuple(f'hoh-m4-prepare-low24fix4-{s}.scope' for s in ('first', 'middle', 'last'))

    def setUp(self):
        self.root = _root(self)
        self.stack = contextlib.ExitStack()
        self.addCleanup(self.stack.close)
        self.patch(lifecycle, 'CGROUP_ROOT', self.root)
        self.patch(lifecycle, 'KILL_GRACE', 0)
        self.patch(lifecycle, 'send', mock.Mock(side_effect=AssertionError('no signal')))
        self.patch(prepare_wrap, 'real_env', lambda: {})
        self.patch(prepare_wrap, 'DRAIN_S', 0)
        self.patch(prepare_wrap, 'SETTLE_S', 0.01)
        self.dirs = [self.root / name for name in self._NAMES]
        self.target = self.dirs[0]
        self.name = self._NAMES[0]
        self.path = '/' + self.name
        self.kill_map = {}
        for directory in self.dirs:
            directory.mkdir()
            (directory / 'cgroup.procs').write_text('')
            (directory / 'cgroup.events').write_text('populated 1\n')
            (directory / 'cgroup.kill').write_text('')
            self.kill_map[_identity((directory / 'cgroup.kill').stat())] = directory
        self.ident = lifecycle.cgroup_id(self.path)
        self.ev_id = _identity((self.target / 'cgroup.events').stat())
        self.stats = collections.Counter()
        self.trace = []
        self.stops = []
        self.show = mock.Mock(return_value={'exit': 0, 'Id': self.name, 'ControlGroup': self.path,
                                            'LoadState': 'loaded', 'ActiveState': 'active', 'InvocationID': 'ours'})
        self.patch(prepare_wrap, 'show', self.show)

        def stop(argv, env):
            self.stops.append(argv)
            return {'exit': 0}

        self.patch(prepare_wrap, 'systemctl', stop)
        self.patch(lifecycle, 'pidfd_for', lambda *args: None)
        self.base_fds = set(os.listdir('/proc/self/fd'))

    def patch(self, module, name, value, stack=None):
        (stack or self.stack).enter_context(mock.patch.object(module, name, value))

    def _fail(self, code, filename):
        raise (PermissionError if code == errno.EACCES else OSError)(code, os.strerror(code), str(filename))

    def inject(self, mode, stack=None):
        """additional.py's inject: `mode` names the fault. The caller of os.open tells the primitive apart."""
        real_stat, real_fstat, real_open = os.stat, os.fstat, os.open
        real_read, real_write, real_text = os.read, os.write, Path.read_text

        def stat(path, *args, **kwargs):
            if path == self.target:
                self.stats['stat'] += 1
                if mode == 'stat' or (mode == 'stat_later' and self.stats['stat'] > 1):
                    self.trace.append('stat EIO')
                    self._fail(errno.EIO, path)
            return real_stat(path, *args, **kwargs)

        def fstat(fd):
            st = real_fstat(fd)
            if _identity(st) == self.ident:
                caller = sys._getframe(1).f_code.co_name
                self.stats['fstat'] += 1
                if mode in ('fstat', 'fstat_gone'):
                    self.trace.append(caller + ': fstat fault')
                    self._fail(errno.EIO if mode == 'fstat' else errno.ENODEV, self.name)
                self.trace.append(caller + ': dev+ino match')
            return st

        def opened(path, flags, modebits=0o777, *, dir_fd=None):
            caller = sys._getframe(1).f_code.co_name
            if path == self.target:
                self.stats[caller] += 1
                if (caller == 'cgroup_state' and mode in ('state_once', 'mixed') and self.stats[caller] == 1
                        or caller == 'cgroup_signal' and mode == 'term_dir' or mode == 'dir_all'):
                    self.trace.append(caller + ': directory open EACCES')
                    self._fail(errno.EACCES, path)
            if path == 'cgroup.kill' and dir_fd is not None and _identity(real_fstat(dir_fd)) == self.ident:
                self.stats['kill_open'] += 1
                if mode == 'deny_kill' or (self.stats['kill_open'] == 1 and mode in ('double', 'retry')):
                    self.trace.append('cgroup.kill open EACCES')
                    self._fail(errno.EACCES, path)
            return real_open(path, flags, modebits, dir_fd=dir_fd)

        def reading(fd, size):
            if _identity(real_fstat(fd)) == self.ev_id:
                if mode in ('mixed', 'events', 'events_gone'):
                    self.trace.append('events read fault')
                    self._fail(errno.ENOENT if mode == 'events_gone' else errno.EIO, 'cgroup.events')
                result = real_read(fd, size)
                self.trace.append('events ' + result.decode().strip())
                return result
            return real_read(fd, size)

        def writing(fd, data):
            directory = self.kill_map.get(_identity(real_fstat(fd)))
            if directory == self.target and mode == 'double':
                self.trace.append('kill write EIO')
                self._fail(errno.EIO, 'cgroup.kill')
            n = real_write(fd, data)
            if directory and data == b'1':
                self.trace.append(directory.name + ': kill written')
                (directory / 'cgroup.events').write_text('populated 0\n')
            return n

        def members(path, *args, **kwargs):
            if mode == 'members' and path == self.target / 'cgroup.procs':
                self.trace.append('members read EIO')
                self._fail(errno.EIO, path)
            return real_text(path, *args, **kwargs)

        for name, value in (('stat', stat), ('fstat', fstat), ('open', opened), ('read', reading),
                            ('write', writing)):
            self.patch(os, name, value, stack)
        self.patch(Path, 'read_text', members, stack)

    def save(self, entry, proof):
        values = [(d / 'cgroup.kill').read_text() for d in self.dirs]
        leaked = sorted(set(os.listdir('/proc/self/fd')) - self.base_fds)
        self.assertFalse(leaked, f'{entry}: descriptors left open: {leaked}')
        return values

    def standalone(self, mode, grace=0):
        record = {'scope': {'name': self.name, 'cgroup': self.path, 'dev': self.ident[0], 'ino': self.ident[1],
                            'invocation_id': 'ours'},
                  'wrapper': {'pid': 42003, 'start': 'synthetic'}}
        (self.root / 'wrapper.json').write_text(json.dumps(record))
        self.inject(mode)
        rc = prepare_wrap.reap(self.root, lambda msg: None, kill_grace=grace)
        proof = json.loads((self.root / 'reap.json').read_text())
        if mode in ('stat', 'stat_later'):
            # The descriptor lookup still matches while the path stat fault is active.
            fd = os.open(self.target, os.O_DIRECTORY | os.O_RDONLY)
            try:
                self.assertTrue(lifecycle.same(fd, self.ident))
            finally:
                os.close(fd)
        writes = self.save('reap', proof)
        self.assertEqual(rc, 1, proof)
        self.assertFalse(proof['ok'], proof)
        return writes[0], proof

    def cleanup(self, mode, kind='scope'):
        manifest = lifecycle.Manifest({})
        self.addCleanup(manifest.close)
        for name in self._NAMES:
            manifest.register({'kind': kind, 'name': name, 'role': 'work', 'path': '/' + name, 'cgroup': '/' + name})
        self.inject(mode)
        proof = manifest.cleanup(time.monotonic() + 0.09)
        writes = self.save('cleanup', proof)
        self.assertEqual(writes[1:], ['1', '1'], proof)
        return writes[0], proof

    def test_r400_stat_first(self):
        # The scan's path identity stat fails from the first scan; the descriptor reads confirm the scope.
        value, proof = self.standalone('stat')
        self.assertEqual((value, self.stops), ('1', [['stop', self.name]]), proof)
        self.assertIn('step=identity stat; errno=EIO', str(proof['problems']), proof)

    def test_r400_stat_after_confirmation(self):
        value, proof = self.standalone('stat_later', 0.05)
        self.assertGreaterEqual(self.stats['stat'], 2)
        self.assertEqual((value, self.stops), ('1', [['stop', self.name]]), proof)
        self.assertIn('step=identity stat; errno=EIO', str(proof['problems']), proof)

    def test_r400_direct_pass_stat(self):
        self.inject('stat')
        tracked = prepare_wrap.Tracked(self.path, self.ident, None)
        try:
            proof = prepare_wrap.reap_pass(tracked, self.name, 'ours', {}, 0)
        finally:
            tracked.close()
        self.save('reap_pass', proof)
        self.assertFalse(proof['ok'], proof)
        self.assertIn('step=identity stat; errno=EIO', str(proof['problems']), proof)

    def test_r400_reap_members(self):
        # The scan's path-based member read (not the matrix's descriptor read) fails: the kill and the stop run, and
        # the fault names the step the walk primitive names.
        value, proof = self.standalone('members')
        self.assertEqual((value, self.stops), ('1', [['stop', self.name]]), proof)
        self.assertIn('members unreadable', str(proof['problems']), proof)
        self.assertIn('step=cgroup.procs read; errno=EIO', str(proof['problems']), proof)

    def test_r401_reap_recovered_state(self):
        # The first state read cannot open the directory; later reads confirm and read populated: kill and stop.
        value, proof = self.standalone('state_once', 0.045)
        self.assertIn('events populated 1', self.trace)
        self.assertEqual((value, self.stops), ('1', [['stop', self.name]]), proof)
        self.assertIn('step=directory open; errno=EACCES', str(proof['problems']), proof)

    def test_r401_cleanup_changed_error(self):
        # A directory error first, then a confirmed events read error: the kill follows the read made for it.
        value, proof = self.cleanup('mixed')
        self.assertIn('events read fault', self.trace)
        self.assertEqual(value, '1', proof)
        self.assertFalse(proof['ok'], proof)

    def test_r402_cleanup_term_directory(self):
        # Only the SIGTERM step's directory open fails; later reads succeed. The fault still fails the proof.
        value, proof = self.cleanup('term_dir')
        self.assertEqual(value, '1', proof)
        self.assertIs(proof['ok'], False, proof)
        self.assertIn('step=directory open; errno=EACCES', str(proof['problems']), proof)

    def test_r403_order_two_faults(self):
        # A kill open EACCES, then the retry's kill write EIO: both stay in problems, after 'still populated'.
        value, proof = self.cleanup('double', 'cgroup')
        self.assertEqual(value, '', proof)
        self.assertFalse(proof['ok'], proof)
        self.assertIn('still populated', proof['problems'][0], proof)
        self.assertIn('step=cgroup.kill open; errno=EACCES', str(proof['problems']), proof)
        self.assertIn('step=kill write; errno=EIO', str(proof['problems']), proof)

    def test_r403_order_still_populated(self):
        value, proof = self.cleanup('deny_kill', 'cgroup')
        self.assertEqual(value, '', proof)
        self.assertFalse(proof['ok'], proof)
        self.assertIn('still populated', proof['problems'][0], proof)
        self.assertIn('EACCES', str(proof['problems']), proof)

    def test_r403_order_retry(self):
        value, proof = self.cleanup('retry', 'cgroup')
        self.assertEqual(value, '1', proof)
        self.assertFalse(proof['ok'], proof)
        self.assertIn('EACCES', proof['problems'][0], proof)

    def test_r404_cleanup_identity_check_is_named(self):
        value, proof = self.cleanup('fstat')
        self.assertEqual(value, '', proof)
        self.assertFalse(proof['ok'], proof)
        self.assertIn('step=identity check; errno=EIO', str(proof['problems']), proof)
        self.assertNotIn('step=cgroup.procs read', str(proof['problems']), proof)

    def test_r404_reap_identity_check_is_named(self):
        value, proof = self.standalone('fstat')
        self.assertEqual((value, self.stops), ('', []), proof)
        self.assertIn('step=identity check; errno=EIO', str(proof['problems']), proof)
        self.assertNotIn('step=cgroup.procs read', str(proof['problems']), proof)

    def test_r404_gone_at_every_step(self):
        # PROCS_GONE at any step is removed: ENOENT at the events read, ENODEV at the identity check of each
        # descriptor primitive.
        for mode, calls in (('events_gone', ('state',)), ('fstat_gone', ('state', 'kill', 'signal'))):
            for call in calls:
                with self.subTest(mode=mode, primitive=call), contextlib.ExitStack() as sub:
                    self.inject(mode, sub)
                    if call == 'state':
                        got = lifecycle.cgroup_state(self.path, self.ident)
                    elif call == 'kill':
                        got = lifecycle.cgroup_kill(self.path, self.ident)
                    else:
                        got = lifecycle.cgroup_signal(self.path, self.ident, 0)
                    self.assertEqual(got, 'removed')


class Low24Fix4(Low24Support, unittest.TestCase):
    """DC-LOW24-CLEANUP-2 D4 and D6: the AST tripwire, and Pi round 4's R-450..456 cases. Injected /proc reads
    (proc.open), a mocked manager and pidfds of this process only; nothing is signalled."""

    _NAME = 'hoh-m4-prepare-low24fix4.scope'
    _GONE = {'exit': 0, 'LoadState': 'not-found', 'ActiveState': 'inactive', 'ControlGroup': '', 'InvocationID': ''}

    def _oserr(self, eno, filename):
        if eno == errno.EACCES:
            return PermissionError(eno, os.strerror(eno), filename)
        return OSError(eno, os.strerror(eno), filename)

    def _absent_pid(self, k):
        # Above pid_max: /proc/<pid> never exists, so the read says ENOENT (gone).
        return int(Path('/proc/sys/kernel/pid_max').read_text()) + 100 + k

    def _reap_records(self, leader, descendants, fail_pid=None, eno=None):
        """Standalone reap of a scope whose cgroup is gone and whose unit is not loaded, so the pass itself proves;
        only the recorded-pid checks can fail it. /proc/<fail_pid>/stat raises `eno`."""
        root = _root(self)
        out = root / 'out'
        out.mkdir()
        record = {'exec_id': 'low24fix4',
                  'scope': {'name': self._NAME, 'cgroup': '/' + self._NAME, 'dev': 1, 'ino': 2,
                            'invocation_id': 'ours'},
                  'wrapper': {'pid': 42003, 'start': 'dead-wrapper'}, 'leader': leader}
        (out / 'wrapper.json').write_text(json.dumps(record))
        (out / 'descendants.jsonl').write_text(''.join(json.dumps(row) + '\n' for row in descendants))
        real_open = open

        def proc_open(path, *args, **kwargs):
            if fail_pid is not None and os.fspath(path) == f'/proc/{fail_pid}/stat':
                raise self._oserr(eno, os.fspath(path))
            return real_open(path, *args, **kwargs)

        with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                mock.patch.object(lifecycle, 'pidfd_for', lambda pid, start: None), \
                mock.patch.object(prepare_wrap, 'real_env', return_value={}), \
                mock.patch.object(prepare_wrap, 'show', return_value=dict(self._GONE)), \
                mock.patch.object(prepare_wrap, 'systemctl', side_effect=AssertionError('no stop expected')), \
                mock.patch.object(prepare_wrap, 'SETTLE_S', 0.5), \
                mock.patch.object(prepare_wrap, 'DRAIN_S', 0), \
                mock.patch.object(prepare_wrap, 'pid_max', self._fake_pid_max), \
                mock.patch.object(proc, 'open', proc_open, create=True):
            rc = prepare_wrap.reap(out, lambda text: None, kill_grace=0)
        return rc, json.loads((out / 'reap.json').read_text())

    @staticmethod
    def _fake_pid_max():
        # Fake extension (PK1 fix 1, DC-PK1-LIFE M5: a recorded pid is validated against pid_max): the fake world's
        # pid_max lies above the absent pids, which stay above the machine's, so their /proc reads still say ENOENT.
        return int(Path('/proc/sys/kernel/pid_max').read_text()) + 1000

    def test_r450_r451_a_recorded_pid_whose_read_fails_is_unchecked_and_named(self):
        # R-450: alive_as swallowed EACCES/EIO as gone. R-451: every other recorded pid is gone, so only the
        # unchecked one keeps recorded_gone false (mutant C3b, recorded_gone = not left, survives otherwise).
        leader = {'pid': self._absent_pid(1), 'start': 'gone-leader', 'role': 'leader'}
        target = self._absent_pid(2)
        for ename, eno in (('EACCES', errno.EACCES), ('EIO', errno.EIO)):
            with self.subTest(errno=ename):
                rc, body = self._reap_records(leader, [{'pid': target, 'start': 'sb', 'role': 'descendant'}],
                                              fail_pid=target, eno=eno)
                self.assertEqual(rc, 1, body)
                self.assertIs(body['ok'], False, body)
                self.assertIs(body['recorded_gone'], False, body)
                named = [line for line in body['problems'] if str(target) in line and 'not checked' in line]
                self.assertTrue(named, body['problems'])
                self.assertTrue(any(ename in line for line in named), body['problems'])
                self.assertFalse(any(str(leader['pid']) in line for line in body['problems']), body['problems'])

    def test_r452_a_recorded_pid_without_start_is_unchecked_and_named(self):
        leader = {'pid': self._absent_pid(1), 'start': 'gone-leader', 'role': 'leader'}
        bare = self._absent_pid(3)
        rc, body = self._reap_records(leader, [{'pid': bare, 'role': 'descendant'}])
        self.assertEqual(rc, 1, body)
        self.assertIs(body['recorded_gone'], False, body)
        self.assertTrue(any(str(bare) in line and 'not checked' in line for line in body['problems']),
                        body['problems'])

    def test_r454_the_failed_registration_names_its_pid_and_role(self):
        root = _root(self)
        out = root / 'out'
        out.mkdir()
        leader = os.getpid()
        first, failed = self._absent_pid(4), self._absent_pid(5)
        opened = []

        def open_fd(pid, start):
            if int(pid) == 42003:
                return None
            if int(pid) == failed:
                raise OSError(errno.EMFILE, 'Too many open files', 'pidfd_open')
            fd = os.pidfd_open(os.getpid())
            opened.append(fd)
            return fd

        record = {'exec_id': 'low24fix4',
                  'scope': {'name': self._NAME, 'cgroup': '/' + self._NAME, 'dev': 1, 'ino': 2,
                            'invocation_id': 'ours'},
                  'wrapper': {'pid': 42003, 'start': 'dead-wrapper'},
                  'leader': {'pid': leader, 'start': lifecycle.start_time(leader), 'role': 'leader'}}
        (out / 'wrapper.json').write_text(json.dumps(record))
        (out / 'descendants.jsonl').write_text(
            json.dumps({'pid': first, 'start': 'sa', 'role': 'descendant'}) + '\n'
            + json.dumps({'pid': failed, 'start': 'sb', 'role': 'helper'}) + '\n')
        try:
            with mock.patch.object(lifecycle, 'CGROUP_ROOT', root), \
                    mock.patch.object(lifecycle, 'pidfd_for', open_fd), \
                    mock.patch.object(prepare_wrap, 'process_cgroup', lambda pid: '/' + self._NAME), \
                    mock.patch.object(prepare_wrap, 'real_env', return_value={}), \
                    mock.patch.object(prepare_wrap, 'show', return_value=dict(self._GONE)), \
                    mock.patch.object(prepare_wrap, 'pid_max', self._fake_pid_max), \
                    mock.patch.object(prepare_wrap, 'systemctl', side_effect=AssertionError('no stop expected')):
                rc = prepare_wrap.reap(out, lambda text: None, kill_grace=0)
            closed = []
            for fd in opened:
                try:
                    os.fstat(fd)
                except OSError as exc:
                    closed.append(exc.errno == errno.EBADF)
                else:
                    closed.append(False)
        finally:
            for fd in opened:
                try:
                    os.close(fd)
                except OSError:
                    pass
        body = json.loads((out / 'reap.json').read_text())
        self.assertEqual(rc, 1, body)
        self.assertIs(body['recorded_gone'], False, body)
        self.assertTrue(opened and all(closed), closed)
        self.assertTrue(any(str(failed) in line and 'helper' in line and 'EMFILE' in line
                            for line in body['problems']), body['problems'])

    def _scan(self, patches):
        root = self.fake(procs=f'{os.getpid()}\n')
        with mock.patch.object(lifecycle, 'CGROUP_ROOT', root):
            ident = lifecycle.cgroup_id('/u.slice/a.scope')
            tracked = prepare_wrap.Tracked('/u.slice/a.scope', ident, None)
            self.addCleanup(tracked.close)
            with contextlib.ExitStack() as stack:
                for patch in patches:
                    stack.enter_context(patch)
                tracked.scan()
        return tracked

    def test_r456_a_scan_records_a_pidfd_open_fault_and_does_not_raise(self):
        # The wrapper's own per-second scan: pidfd_open EMFILE is recorded, not raised (D3, R-456).
        def emfile(pid, start):
            raise OSError(errno.EMFILE, 'Too many open files', 'pidfd_open')

        tracked = self._scan([mock.patch.object(lifecycle, 'pidfd_for', emfile)])
        self.assertFalse(tracked.all_ended(), 'a member that could not be held looked ended')
        self.assertIn('step=pidfd open; errno=EMFILE', tracked.unreadable or '', tracked.unreadable)

    def test_r456_a_scan_records_a_proc_fault_and_does_not_raise(self):
        real_open = open
        target = f'/proc/{os.getpid()}/stat'

        def proc_open(path, *args, **kwargs):
            if os.fspath(path) == target:
                raise PermissionError(errno.EACCES, 'Permission denied', target)
            return real_open(path, *args, **kwargs)

        tracked = self._scan([mock.patch.object(proc, 'open', proc_open, create=True)])
        self.assertFalse(tracked.all_ended(), 'a member whose /proc read failed looked ended')
        self.assertIn('step=process stat; errno=EACCES', tracked.unreadable or '', tracked.unreadable)

    _RAISING = frozenset({'cgroup_state', 'cgroup_kill', 'cgroup_signal', 'cgroup_id', 'cgroup_ino', 'same',
                          'read_cgroup_procs', 'walk_cgroup_procs'})
    _OS_CALLS = frozenset({'stat', 'open', 'read', 'write', 'fstat'})
    _BODIES = (('lifecycle.py', 'Manifest', 'cleanup'), ('prepare_wrap.py', None, 'reap_pass'),
               ('prepare_wrap.py', 'Tracked', 'scan'), ('prepare_wrap.py', 'Tracked', 'add'))

    def _offences(self, function):
        """Calls in `function` (nested definitions included) of a raising primitive or a raw os call."""
        found = []
        for node in ast.walk(function):
            if not isinstance(node, ast.Call):
                continue
            func = node.func
            if isinstance(func, ast.Name) and func.id in self._RAISING:
                found.append(f'{function.name}:{node.lineno} {func.id}')
            elif isinstance(func, ast.Attribute):
                if func.attr in self._RAISING:
                    found.append(f'{function.name}:{node.lineno} {ast.unparse(func)}')
                elif isinstance(func.value, ast.Name) and func.value.id == 'os' and func.attr in self._OS_CALLS:
                    found.append(f'{function.name}:{node.lineno} {ast.unparse(func)}')
        return found

    def test_d4_cleanup_and_reap_bodies_use_only_caught_primitives(self):
        """A lexical tripwire, not a proof (DC-LOW24-CLEANUP-2 D4): the bodies of Manifest.cleanup, reap_pass,
        Tracked.scan and Tracked.add call no raising primitive and no raw os stat/open/read/write/fstat, only their
        caught forms. A call through another name or a helper is not seen; the fault matrices are the proof."""
        probe = ast.parse('def f(x):\n    lifecycle.cgroup_id(x)\n    os.stat(x)\n    caught_cgroup_id(x)\n')
        self.assertEqual(len(self._offences(probe.body[0])), 2, 'the tripwire does not see a raw call')
        offences = []
        for filename, owner, name in self._BODIES:
            tree = ast.parse((PKG / filename).read_text())
            scope = tree.body
            if owner is not None:
                scope = next(node for node in tree.body if isinstance(node, ast.ClassDef) and node.name == owner).body
            function = next((node for node in scope if isinstance(node, ast.FunctionDef) and node.name == name), None)
            self.assertIsNotNone(function, f'{filename}: {owner}.{name} not found')
            offences += [f'{filename} {item}' for item in self._offences(function)]
        self.assertEqual(offences, [], offences)


class _CleanupSweep:
    """AC-064-01 / TEST-064-01 component faults, DC-LOW24-CLEANUP-3 E5.

    Real directory/file descriptors, synthetic /proc and pidfds. No kernel signal or manager command.
    Discover primitive sites from the stack during a healthy pass. Re-run from fresh state for each
    (caller file:line, primitive, step, subject), failing that site on *every* visit for that subject.
    The expected step comes from the operation and file, never from the production diagnostic.
    """

    host = 'host.service'
    scopes = ('hoh-m4-prepare-first.scope', 'hoh-m4-prepare-second.scope')
    pids = (5000001, 5000002)
    outside = 5000003
    gone = {'exit': 0, 'LoadState': 'not-found', 'InvocationID': '', 'ControlGroup': ''}

    def __init__(self, root, entry, fault=None, code=None):
        self.root, self.entry = root, entry
        self.fault, self.code = fault, code
        self.sites = collections.Counter()
        self.sent, self.polled, self.ready = [], [], set()
        self.shows, self.stops, self.killed = [], [], []
        self.states = {}
        self.groups = dict(zip(self.pids, self.scopes if entry == 'cleanup' else self.scopes[:1] * 2))
        self.groups[self.outside] = 'elsewhere'
        self.fds, self.files = {}, {}
        self.next_fd = 10000000
        self.manifest = lifecycle.Manifest({})
        self.first = self.scopes[0]
        self.recorded = 'ours'
        for name in (self.host, *self.scopes):
            directory = root / name
            directory.mkdir(exist_ok=True)
            members = [pid for pid, group in self.groups.items() if group == name]
            if name == self.first and entry != 'cleanup':
                members.append(self.outside)  # moved since the walk: close the unowned pidfd
            (directory / 'cgroup.procs').write_text(''.join(f'{pid}\n' for pid in members))
            (directory / 'cgroup.events').write_text('populated 1\n')
            (directory / 'cgroup.kill').write_text('')
            for path in (directory, *directory.iterdir()):
                self.files[_identity(path.stat())] = (name, 'directory' if path == directory else path.name)
            # Lead ruling Q-N2: a loaded unit's answer prints its ActiveState and SubState too (the stop decision reads them).
            self.states[name] = {'exit': 0, 'LoadState': 'loaded', 'ActiveState': 'active', 'SubState': 'running',
                                 'InvocationID': 'ours', 'ControlGroup': '/' + name}
            dev, ino = _identity(directory.stat())
            if name == self.host:
                self.manifest.units.append(dict(name=name, runtime_dir='private', role='host', group='release',
                                                cgroup='/' + name, dev=dev, ino=ino, invocation_id='ours'))
            else:
                self.manifest.scopes.append(dict(name=name, role='work', cgroup='/' + name, dev=dev, ino=ino))
            if name == self.first:
                self.tracked = prepare_wrap.Tracked('/' + name, (dev, ino), None)
        if entry == 'cleanup':
            for pid in self.pids:
                held = self.held(pid)  # Q-N1b: the row as a registration records it, with its cgroup
                self.manifest.processes.append(dict(pid=pid, start='41', fd=held, cgroup=held.cgroup, role='member'))

    def held(self, pid, start='41'):
        """A pidfd of `pid` held through lifecycle.verify on the fake's pid, start and cgroup (lead ruling Q-N1: send
        signals only a Verified), outside every injection."""
        with mock.patch.object(os, 'pidfd_open', self.pidfd), \
                mock.patch.object(lifecycle, 'start_time', lambda p: start), \
                mock.patch.object(lifecycle, 'process_cgroup', lambda p: '/' + self.groups[p]):
            seen = lifecycle.verify(lifecycle.Claim(pid, start, '/' + self.groups[pid]), f'fixture member {pid}')
        assert isinstance(seen, lifecycle.Verified), seen
        return seen

    def pidfd(self, pid):
        self.next_fd += 1
        self.fds[self.next_fd] = pid
        return self.next_fd

    def hit(self, op, step, subject):
        if self.fault is False:
            return
        frame = sys._getframe(2)
        # os.walk/fwalk delegate the scan to os.scandir; pathlib delegates the open to Path.open.
        while frame.f_globals.get('__name__') not in ('lifecycle', 'prepare_wrap', 'proc'):
            frame = frame.f_back
        caller = f'{Path(frame.f_code.co_filename).name}:{frame.f_lineno}'
        if frame.f_globals['__name__'] == 'proc':
            while frame.f_globals['__name__'] == 'proc':
                frame = frame.f_back
            caller += f'<{Path(frame.f_code.co_filename).name}:{frame.f_lineno}'
        site = (caller, op, step, subject)
        self.sites[site] += 1
        if site == self.fault:
            raise OSError(self.code, os.strerror(self.code), str(subject))

    def manager(self, argv, **kw):
        verb, name = argv[2], argv[3]
        if verb == 'show':
            state = self.states[name].copy()
            self.shows.append((name, state))
            try:
                self.hit('systemctl', 'unit show', name)
            except (OSError, subprocess.SubprocessError):
                state['exit'] = None
                raise
            stdout = ''.join(f'{key}={value}\n' for key, value in state.items() if key != 'exit')
            return subprocess.CompletedProcess(argv, state['exit'], stdout, '')
        assert verb == 'stop'
        self.stops.append((name, self.shows[-1] if self.shows else None))
        self.hit('systemctl', 'unit stop', name)
        self.states[name] = self.gone.copy()
        (self.root / name / 'cgroup.events').write_text('populated 0\n')
        return subprocess.CompletedProcess(argv, 0, '', '')

    def instrument(self, stack):
        def patch(module, key, value):
            stack.enter_context(mock.patch.object(module, key, value))

        real_open, real_stat, real_fstat = os.open, os.stat, os.fstat
        real_read, real_write, real_close = os.read, os.write, os.close
        real_scan, text, path_open = os.scandir, Path.read_text, Path.open

        def file(fd):
            return self.files[_identity(real_fstat(fd))]

        def opened(path, flags, *args, dir_fd=None, **kw):
            if sys._getframe(1).f_globals.get('__name__') != 'os':
                if dir_fd is not None:
                    name, kind = file(dir_fd)[0], path
                elif flags & os.O_DIRECTORY:
                    name, kind = Path(path).name, 'directory'
                else:  # a file opened by its path: named by its directory, like the descriptor-relative opens
                    name, kind = Path(path).parent.name, Path(path).name
                self.hit('os.open', kind + ' open', name)
            return real_open(path, flags, *args, dir_fd=dir_fd, **kw)

        def reading(fd, size):
            name, kind = file(fd)
            self.hit('os.read', kind + ' read', name)
            return real_read(fd, size)

        def writing(fd, data):
            name, kind = file(fd)
            assert kind == 'cgroup.kill' and data == b'1'
            self.hit('os.write', 'kill write', name)
            count = real_write(fd, data)
            self.killed.append(name)
            (self.root / name / 'cgroup.events').write_text('populated 0\n')
            return count

        def closing(fd):
            # A Linux close that reports an error has already released the descriptor. Never retry it.
            if fd in self.fds:
                subject, kind = self.fds.pop(fd), 'pidfd'
            else:
                subject, kind = file(fd)
                real_close(fd)
            if sys._getframe(1).f_globals.get('__name__') != 'os':
                self.hit('os.close', kind + ' close', subject)

        def stat(path, *args, **kw):
            if sys._getframe(1).f_globals.get('__name__') == 'lifecycle':
                self.hit('os.stat', 'identity stat', Path(path).name)
            return real_stat(path, *args, **kw)

        def fstat(fd):
            if sys._getframe(1).f_globals.get('__name__') != 'os':
                self.hit('os.fstat', 'identity check', file(fd)[0])
            return real_fstat(fd)

        def scandir(path):
            name = file(path)[0] if isinstance(path, int) else Path(path).name
            self.hit('os.scandir', 'subtree walk', name)
            return real_scan(path)

        def member_open(path, *args, **kw):
            if path.name == 'cgroup.procs':
                self.hit('Path.open', 'cgroup.procs open', path.parent.name)
            return path_open(path, *args, **kw)

        def read_text(path, *args, **kw):
            if str(path.parent) == '/proc/self/fdinfo' and path.name.isdigit() and int(path.name) in self.fds:
                # DC-PK1-LIFE P7 (fix 3): send asks which process a held pidfd names now; a synthetic pidfd names the
                # pid it was opened for (the fake cannot express that read otherwise; extension only).
                return f'Pid:\t{self.fds[int(path.name)]}\n'
            if path.name == 'cgroup':
                pid = int(path.parent.name)
                self.hit('/proc/cgroup', 'process cgroup', pid)
                return f'0::/{self.groups[pid]}\n'
            if path.name == 'cgroup.procs':
                self.hit('Path.read_text', 'cgroup.procs read', path.parent.name)
            return text(path, *args, **kw)

        def proc_open(path, *args, **kw):
            if Path(path).name != 'stat':
                return open(path, *args, **kw)
            pid = int(Path(path).parent.name)
            assert pid in self.groups and Path(path).name == 'stat'
            self.hit('/proc/stat', 'process stat', pid)
            return io.BytesIO(b'1 (fixture) S ' + b'1 ' * 18 + b'41\n')

        def pidfd_open(pid):
            self.hit('os.pidfd_open', 'pidfd open', pid)
            return self.pidfd(pid)

        def poll(read, write, error, timeout):
            pid = self.fds[read[0]]
            self.polled.append(pid)
            self.hit('select.select', 'pidfd poll', pid)
            if self.groups[pid] in self.killed:
                self.ready.add(pid)
                return read, [], []
            return [], [], []

        def send(fd, sig):
            pid = self.fds[fd]
            self.hit('signal.pidfd_send_signal', 'signal', pid)
            self.sent.append((pid, sig))

        for key, fn in (('open', opened), ('read', reading), ('write', writing), ('close', closing),
                        ('stat', stat), ('fstat', fstat), ('scandir', scandir), ('pidfd_open', pidfd_open)):
            patch(os, key, fn)
        patch(Path, 'open', member_open)
        patch(Path, 'read_text', read_text)
        stack.enter_context(mock.patch.object(proc, 'open', proc_open, create=True))
        patch(lifecycle.select, 'select', poll)
        patch(signal, 'pidfd_send_signal', send)
        patch(lifecycle.owned, 'run', self.manager)
        patch(lifecycle, 'CGROUP_ROOT', self.root)
        patch(lifecycle, 'KILL_GRACE', 0)
        patch(prepare_wrap, 'DRAIN_S', 0)
        patch(prepare_wrap, 'SETTLE_S', 0.5)

    def run(self, deadline=0.08):
        """The entry point once. `deadline` bounds only the cleanup's waits: a fault row reads back after a short
        drain, a row that must prove ok gets a bound it never reaches when everything settles at once."""
        with contextlib.ExitStack() as stack:
            self.instrument(stack)
            try:
                if self.entry == 'cleanup':
                    return self.manifest.cleanup(time.monotonic() + deadline)
                if self.entry == 'reap_pass':
                    return prepare_wrap.reap_pass(self.tracked, self.first, self.recorded, {}, 0)
                faults = self.tracked.scan()
                return {'ok': not faults, 'problems': [f'{f.what}: {f.render()}' for f in faults],
                        'processes': self.tracked.describe(), 'ended': self.tracked.all_ended()}
            finally:
                # These are caller-owned releases, outside the entry point and the injection window.
                self.fault = False
                self.manifest.close()
                self.tracked.close()


class Low24Fix5Sweep(unittest.TestCase):
    """DC-LOW24-CLEANUP-3 E5: the call-site sweep of the three entry points (test_cleanup, test_reap_pass, test_scan:
    every discovered site x EACCES/EIO/ENOMEM, EINTR for a close) and the named rows.

    Codex's review5 boundaries.py cases are rows: n1_matched_events_error (= R-553) test_r553_*; n1_exec_error_*
    test_r502_*; n1_successor_at_events_fault test_r501_*; n2_replaced_empty_ids, n2_replacement_different_id,
    n2_failed_show_with_id, n2_no_confirmation_after_grace test_r500_*; n2_gone_after_match_then_denied test_r505_*;
    n3_skipped_after_fault test_r509_*; member_permission, member_cgroup_unreadable, n4_process_recheck test_r504_*;
    scan_procs_open test_r508_*; walk_before_member_fault test_r507_*; read_and_close_fault test_r506_*;
    pidfd_poll_error test_r503_*; cancel_preserves_ledger test_cancel_preserves_ledger_control (its ledger claim is
    the DC-3 backlog line). E1 is required for every stop by name and the DC-2 D2 descriptor condition stays beside
    it (Low24Fix3._stopped and test_r404_reap_identity_check_is_named pin it): n1_unconfirmed and n1_replaced keep
    the probes' no-stop (test_e1_n1_*), whatever the shown id; n2_replaced_matching_id and n2_removed_matching_id stop,
    since their kill-decision read had no fault (PrepareReap's removed-and-matching stop stays valid, DC-3 E1)."""

    def setUp(self):
        self.root = _root(self)

    def check_actions(self, case, proof, subject=None):
        for name, preceding in case.stops:
            self.assertIsNotNone(preceding, f'{name} stopped without show')
            shown, state = preceding
            self.assertEqual((shown, state['exit'], state.get('LoadState')), (name, 0, 'loaded'))
            expected = case.recorded if case.entry == 'reap_pass' else case.manifest.units[0]['invocation_id']
            self.assertTrue(expected, 'no recorded InvocationID')
            self.assertEqual(state.get('InvocationID'), expected)
        if case.entry == 'cleanup':
            scopes = proof['steps']['scopes']
            self.assertEqual([row['name'] for row in scopes], list(case.scopes))
            self.assertEqual(len(proof['steps']['units']), 1)
            if subject != case.host:
                self.assertEqual([s[0] for s in case.stops], [case.host])
            for row in scopes:
                self.assertIn('SIGTERM', row['actions'][0])
                if row['name'] != subject:
                    self.assertIn(row['name'], case.killed)
                    self.assertEqual((self.root / row['name'] / 'cgroup.kill').read_text(), '1')
                    self.assertEqual(row['result'], 'empty')
            for row in proof['steps']['processes']:
                if row['pid'] != subject:
                    self.assertIn('SIGTERM', row['signals'])
                    self.assertIn(row['pid'], case.polled)
                if row['result'] == 'ended':
                    self.assertIn(row['pid'], case.ready)
        else:
            if case.entry == 'reap_pass':
                order = [s['step'] for s in proof['steps']['order']]
                self.assertEqual((order[0], order[-1]), ('sigterm', 'stop'))
                if subject != case.first:
                    self.assertEqual(case.killed, [case.first])
                    self.assertEqual([s[0] for s in case.stops], [case.first])
            else:
                self.assertFalse(proof['ended'])
                if subject != case.first:
                    for pid in case.pids:
                        if pid != subject:
                            self.assertIn(pid, case.polled)
                            self.assertIn(pid, [row['pid'] for row in proof['processes']])
            for row in proof['processes']:
                if row['ended_mono'] is not None:
                    self.assertIn(row['pid'], case.ready)
        actions = ([row['actions'][0]['SIGTERM'] for row in proof['steps']['scopes']] if case.entry == 'cleanup'
                   else [proof['steps']['sigterm_cgroup']] if case.entry == 'reap_pass' else [])
        for counts in actions:
            if isinstance(counts, dict):
                self.assertEqual(counts['ended'], 0, counts)
        self.assertFalse(case.fds, 'pidfd leaked')

    def sweep(self, entry):
        healthy = _CleanupSweep(self.root, entry)
        proof = healthy.run(deadline=10)
        self.assertTrue(proof['ok'], proof)
        with self.subTest(control=entry):
            self.check_actions(healthy, proof)
        required = {'os.stat', 'os.scandir', '/proc/cgroup', 'select.select', 'os.pidfd_open', 'os.close'}
        if entry != 'cleanup':
            required.update({'/proc/stat', 'Path.open', 'Path.read_text'})
        if entry != 'scan':
            required.update({'os.open', 'os.read', 'os.fstat', 'os.write', 'signal.pidfd_send_signal', 'systemctl'})
        self.assertLessEqual(required, {op for _, op, _, _ in healthy.sites})
        for site in healthy.sites:
            caller, op, step, subject = site
            codes = [errno.EACCES, errno.EIO, errno.ENOMEM]
            if op == 'os.close':
                codes.append(errno.EINTR)
            for code in codes:
                with self.subTest(site=caller, primitive=op, step=step, subject=subject, error=errno.errorcode[code]):
                    case = _CleanupSweep(self.root, entry, site, code)
                    proof = case.run()
                    self.assertGreater(case.sites[site], 0, 'injection missed')
                    self.assertFalse(proof['ok'], proof)
                    detail = f'step={step}; errno={errno.errorcode[code]}'
                    self.assertTrue(any(detail in line for line in proof['problems']), (detail, proof['problems']))
                    self.check_actions(case, proof, subject)

    def test_cleanup(self):
        self.sweep('cleanup')

    def test_reap_pass(self):
        self.sweep('reap_pass')

    def test_scan(self):
        self.sweep('scan')

    def inject(self, case, effect):
        original = case.hit
        counts = collections.Counter()

        def hit(op, step, subject):
            if case.fault is False:
                return
            original(op, step, subject)
            counts[step, subject] += 1
            code = effect(step, subject, counts[step, subject])
            if code:
                raise OSError(code, os.strerror(code), str(subject))

        case.hit = hit
        return counts

    def check_fault(self, proof, step, code):
        self.assertFalse(proof['ok'], proof)
        self.assertIn(f'step={step}; errno={errno.errorcode[code]}', str(proof['problems']))

    def group(self, case):
        proof = case.run()
        self.assertEqual(case.killed, list(case.scopes))
        self.assertEqual(len(proof['steps']['units']), 1)
        return proof

    def test_r553_n1_matched_events_error(self):
        case = _CleanupSweep(self.root, 'cleanup')
        self.inject(case, lambda step, name, n: errno.EIO if (step, name) == ('cgroup.events read', case.host) else None)
        proof = self.group(case)
        self.check_fault(proof, 'cgroup.events read', errno.EIO)
        self.assertEqual([s[0] for s in case.stops], [case.host])
        self.check_actions(case, proof, case.host)

    def test_e1_n1_unconfirmed_read_still_refuses_the_stop(self):
        # DC-3 E1 is required for a stop, and the DC-2 descriptor condition stays beside it: the unit's own read is
        # refused (no dev/inode match), so not even the recorded InvocationID shown loaded stops it by name.
        for shown in ('ours', 'theirs'):
            with self.subTest(shown=shown):
                case = _CleanupSweep(self.root, 'cleanup')
                case.states[case.host]['InvocationID'] = shown
                self.inject(case, lambda step, name, n: errno.EACCES
                            if (step, name) == ('directory open', case.host) else None)
                proof = self.group(case)
                self.check_fault(proof, 'directory open', errno.EACCES)
                self.assertEqual(case.stops, [])
                self.check_actions(case, proof, case.host)

    def test_e1_n1_replaced_cgroup_still_refuses_the_stop(self):
        # The same when the registered cgroup reads `replaced`: a new unit at the old name is never stopped by name.
        for shown in ('ours', 'theirs'):
            with self.subTest(shown=shown):
                case = _CleanupSweep(self.root, 'cleanup')
                case.manifest.units[0]['ino'] += 1
                case.states[case.host]['InvocationID'] = shown
                proof = self.group(case)
                self.assertEqual(case.stops, [])
                self.assertEqual(proof['steps']['units'][0]['cgroup_result'], 'replaced')
                self.check_actions(case, proof, case.host)

    def test_r501_n1_successor_at_events_fault(self):
        case = _CleanupSweep(self.root, 'cleanup')

        def successor(step, name, n):
            if (step, name, n) == ('cgroup.events read', case.host, 1):
                target = self.root / name
                target.rename(self.root / 'old')
                target.mkdir()
                case.files[_identity(target.stat())] = (name, 'directory')
                case.states[name]['InvocationID'] = 'theirs'
                return errno.EIO

        self.inject(case, successor)
        proof = self.group(case)
        self.check_fault(proof, 'cgroup.events read', errno.EIO)
        self.assertFalse(case.stops, 'the old descriptor cannot authorize stopping the successor')
        self.assertEqual(proof['steps']['units'][0]['cgroup_result'], 'replaced')

    def test_r501_group_requires_a_successful_loaded_show_and_a_recorded_id(self):
        for record, state in (('ours', {'exit': 1}), ('ours', {'LoadState': 'masked'}),
                              ('ours', {'InvocationID': ''}), (None, {'InvocationID': ''})):
            with self.subTest(record=record, state=state):
                case = _CleanupSweep(self.root, 'cleanup')
                case.manifest.units[0]['invocation_id'] = record
                case.states[case.host].update(state)
                proof = self.group(case)
                self.assertFalse(case.stops)
                self.assertFalse(proof['ok'])
                if not record:
                    self.assertIn('missing InvocationID', str(proof['problems']))

    def exec_failure(self, events):
        case = _CleanupSweep(self.root, 'cleanup')
        errors = {'unit stop': errno.EACCES}
        if events:
            errors['cgroup.events read'] = errno.EIO
        self.inject(case, lambda step, name, n: errors.get(step) if name == case.host else None)
        proof = self.group(case)
        for step, code in errors.items():
            self.check_fault(proof, step, code)

    def test_r502_n1_exec_error_after_match(self):
        self.exec_failure(True)

    def test_r502_n1_exec_error_only(self):
        self.exec_failure(False)

    def test_r502_manager_timeouts_are_named(self):
        for entry in ('cleanup', 'reap_pass'):
            for verb in ('show', 'stop'):
                with self.subTest(entry=entry, verb=verb):
                    case = _CleanupSweep(self.root, entry)

                    def timeout(step, subject, n):
                        if step == 'unit ' + verb:
                            raise subprocess.TimeoutExpired('systemctl', 1)

                    self.inject(case, timeout)
                    proof = case.run()
                    self.assertFalse(proof['ok'])
                    self.assertIn('step=unit ' + verb, str(proof['problems']))
                    if entry == 'cleanup':
                        self.assertEqual(case.killed, list(case.scopes))

    def test_r500_n2_replaced_empty_ids(self):
        case = _CleanupSweep(self.root, 'reap_pass')
        case.tracked.ident = (1, 2)
        case.states[case.first]['InvocationID'] = ''
        case.recorded = ''
        proof = case.run()
        self.assertFalse(case.stops)
        self.assertFalse(proof['ok'])
        self.assertIn('missing InvocationID', str(proof['problems']))

    def test_r500_n2_replaced_matching_id(self):
        # D2 (the kill-decision read completed without a fault) and E1 (the recorded id shown loaded): stop. The
        # review probe asked for a descriptor confirmation too; PrepareReap's removed-and-matching stop (DC-3 E1)
        # keeps this.
        case = _CleanupSweep(self.root, 'reap_pass')
        case.tracked.ident = (1, 2)
        proof = case.run()
        self.assertEqual(proof['steps']['cgroup'], 'replaced')
        self.assertFalse(case.killed)
        self.assertEqual([s[0] for s in case.stops], [case.first])

    def test_r500_n2_removed_matching_id(self):
        case = _CleanupSweep(self.root, 'reap_pass')
        self.inject(case, lambda step, name, n: errno.ENOENT if step in ('directory open', 'identity stat') else None)
        proof = case.run()
        self.assertEqual(proof['steps']['cgroup'], 'removed')
        self.assertFalse(case.killed)
        self.assertEqual([s[0] for s in case.stops], [case.first])

    def test_r500_n2_replacement_different_id(self):
        case = _CleanupSweep(self.root, 'reap_pass')
        case.tracked.ident = (1, 2)
        case.states[case.first]['InvocationID'] = 'theirs'
        self.assertTrue(case.run()['ok'])
        self.assertFalse(case.stops)
        self.assertFalse(case.killed)

    def test_r500_n2_failed_show_with_id(self):
        for exit_code, load in ((1, None), (1, 'loaded'), (0, 'masked'), (0, None)):
            with self.subTest(exit=exit_code, load=load):
                case = _CleanupSweep(self.root, 'reap_pass')
                state = case.states[case.first]
                state['exit'] = exit_code
                if load is None:
                    del state['LoadState']
                else:
                    state['LoadState'] = load
                proof = case.run()
                self.assertFalse(case.stops)
                self.assertFalse(proof['ok'])
                self.assertEqual(case.killed, [case.first])

    def test_r500_n2_no_confirmation_after_grace(self):
        # Enter through standalone --reap with a null id, exercising the conversion of the persisted record.
        case = _CleanupSweep(self.root, 'reap_pass')
        record = dict(scope=dict(name=case.first, cgroup='/' + case.first, dev=1, ino=2, invocation_id=None),
                      wrapper=dict(pid=case.outside, start='other'))
        (self.root / 'wrapper.json').write_text(json.dumps(record))
        case.states[case.first]['InvocationID'] = ''
        counts = self.inject(case, lambda step, name, n: errno.EACCES if step == 'directory open' and n <= 2 else None)
        with contextlib.ExitStack() as stack:
            case.instrument(stack)
            stack.enter_context(mock.patch.object(prepare_wrap, 'real_env', return_value={}))
            # Fake extension (PK1 fix 1, DC-PK1-LIFE M5: a recorded pid is validated against pid_max): the synthetic
            # world's pid_max lies above its synthetic pids (5000001..5000003, above this kernel's limit).
            stack.enter_context(mock.patch.object(prepare_wrap, 'pid_max', lambda: 1 << 23))
            rc = prepare_wrap.reap(self.root, lambda msg: None, kill_grace=0.04)
        proof = json.loads((self.root / 'reap.json').read_text())
        self.assertEqual(rc, 1)
        self.assertGreaterEqual(counts['directory open', case.first], 3)
        self.assertEqual(proof['steps']['cgroup'], 'replaced')
        self.assertFalse(case.stops)
        self.assertIn('missing InvocationID', str(proof['problems']))

    def test_r505_n2_gone_after_match_then_denied(self):
        case = _CleanupSweep(self.root, 'reap_pass')
        (self.root / case.first / 'cgroup.procs').write_text('')

        def after_match(step, subject, n):
            if step == 'directory open' and n != 2:
                return errno.EACCES
            if step == 'cgroup.events open':
                return errno.ENODEV

        counts = self.inject(case, after_match)
        with contextlib.ExitStack() as stack:
            case.instrument(stack)
            proof = prepare_wrap.reap_pass(case.tracked, case.first, 'ours', {}, 0.04)
        self.check_fault(proof, 'directory open', errno.EACCES)
        self.assertEqual(counts['cgroup.events open', case.first], 1)
        self.assertEqual([s[0] for s in case.stops], [case.first])
        self.assertFalse(case.killed)

    def test_r505_removed_observations_keep_confirmation(self):
        for action, step in (('state', 'cgroup.events read'), ('kill', 'kill write'), ('signal', 'subtree walk')):
            with self.subTest(action=action):
                case = _CleanupSweep(self.root, 'reap_pass')
                self.inject(case, lambda op, name, n: errno.ENODEV if op == step else None)
                with contextlib.ExitStack() as stack:
                    case.instrument(stack)
                    fn = getattr(lifecycle, 'caught_cgroup_' + action)
                    seen = fn('/' + case.first, case.tracked.ident, *([signal.SIGTERM] if action == 'signal' else []))
                self.assertTrue(seen.confirmed, seen)
                self.assertIsNone(seen.fault)
                if action != 'signal':
                    self.assertEqual(seen.outcome, 'removed')

    def test_r509_n3_skipped_after_fault(self):
        case = _CleanupSweep(self.root, 'reap_pass')
        self.inject(case, lambda step, subject, n: errno.EIO if step == 'identity stat' else None)
        proof = case.run()
        self.assertEqual(len(case.shows), 1)
        self.assertEqual(len(case.stops), 1)
        self.check_fault(proof, 'identity stat', errno.EIO)
        text = ' '.join(proof['problems'])
        self.assertIn('settle skipped', text)
        self.assertIn('before the stop', text)
        self.assertIn('post-stop state was not read', text)
        self.assertNotIn('is still loaded', text)
        self.assertNotIn('not settled within', text)

    def test_r504_member_permission(self):
        case = _CleanupSweep(self.root, 'cleanup')
        self.inject(case, lambda step, pid, n: errno.EACCES if step == 'pidfd open' else None)
        proof = self.group(case)
        self.check_fault(proof, 'pidfd open', errno.EACCES)
        for row in proof['steps']['scopes']:
            action = row['actions'][0]['SIGTERM']
            if isinstance(action, dict):
                self.assertEqual(action['ended'], 0)

    def test_r504_member_cgroup_unreadable(self):
        case = _CleanupSweep(self.root, 'reap_pass')
        counts = self.inject(case, lambda step, pid, n: errno.EIO if step == 'process cgroup' else None)
        proof = case.run()
        self.check_fault(proof, 'process cgroup', errno.EIO)
        self.assertGreaterEqual(counts['process cgroup', case.pids[0]], 2)
        self.assertFalse(case.sent)
        self.assertFalse(case.fds)

    def test_r504_n4_process_recheck(self):
        case = _CleanupSweep(self.root, 'scan')
        self.inject(case, lambda step, pid, n: errno.EIO if step == 'process stat' and n == 2 else None)
        proof = case.run()
        self.assertFalse(proof['ended'], proof)
        self.check_fault(proof, 'process stat', errno.EIO)
        self.assertFalse(case.fds)

    def test_r503_pidfd_poll_error(self):
        for entry in ('scan', 'reap_pass', 'cleanup'):
            with self.subTest(entry=entry):
                case = _CleanupSweep(self.root, entry)
                self.inject(case, lambda step, pid, n: errno.ENOMEM if step == 'pidfd poll' else None)
                proof = case.run()
                self.check_fault(proof, 'pidfd poll', errno.ENOMEM)
                self.assertFalse(case.sent)
                self.assertFalse(case.ready)
                if entry == 'cleanup':
                    self.assertEqual(case.killed, list(case.scopes))
                    for row in proof['steps']['processes']:
                        self.assertNotEqual(row['result'], 'ended')
                else:
                    self.assertTrue(all(row['ended_mono'] is None for row in proof['processes']))
                    if entry == 'scan':
                        self.assertFalse(proof['ended'])

    def test_r506_read_and_close_fault(self):
        case = _CleanupSweep(self.root, 'cleanup')
        errors = {'cgroup.events read': errno.EIO, 'cgroup.events close': errno.EINTR}
        self.inject(case, lambda step, name, n: errors.get(step) if name == case.first else None)
        proof = self.group(case)
        for step, code in errors.items():
            self.check_fault(proof, step, code)
        text = ' '.join(proof['problems'])
        self.assertLess(text.index('errno=EIO'), text.index('errno=EINTR'))

    def test_r507_walk_before_member_fault(self):
        case = _CleanupSweep(self.root, 'reap_pass')
        child = self.root / case.first / 'child'
        child.mkdir()
        (child / 'cgroup.procs').write_text('')
        case.files[_identity(child.stat())] = ('child', 'directory')
        case.files[_identity((child / 'cgroup.procs').stat())] = ('child', 'cgroup.procs')
        self.inject(case, lambda step, name, n: errno.EIO if (step, name) == ('cgroup.procs read', 'child')
                    else errno.EACCES if (step, name) == ('process stat', case.pids[0]) else None)
        proof = case.run()
        lines = [line for line in proof['problems'] if ' scan:' in line]
        self.assertEqual(len(lines), 2, lines)
        self.assertIn('step=cgroup.procs read; errno=EIO', lines[0])
        self.assertIn('step=process stat; errno=EACCES', lines[1])

    def test_r508_scan_procs_open(self):
        case = _CleanupSweep(self.root, 'reap_pass')
        path = self.root / case.first / 'cgroup.procs'
        mode = path.stat().st_mode
        path.chmod(0)
        try:
            proof = case.run()
        finally:
            path.chmod(mode)
        self.assertTrue(any(' scan:' in line and 'step=cgroup.procs open; errno=EACCES' in line
                            for line in proof['problems']), proof)

    def test_r551_two_members_with_the_same_error(self):
        case = _CleanupSweep(self.root, 'reap_pass')
        self.inject(case, lambda step, pid, n: errno.EMFILE if step == 'pidfd open' and pid in case.pids else None)
        proof = case.run()
        lines = [line for line in proof['problems'] if ' scan:' in line and 'step=pidfd open; errno=EMFILE' in line]
        for pid in case.pids:
            self.assertEqual(sum(str(pid) in line for line in lines), 1, lines)

    def test_r552_process_stat_step_includes_the_subject(self):
        for read in (1, 2):
            with self.subTest(read=read):
                case = _CleanupSweep(self.root, 'scan')
                self.inject(case, lambda step, pid, n: errno.EACCES
                            if (step, pid, n) == ('process stat', case.pids[0], read) else None)
                proof = case.run()
                self.check_fault(proof, 'process stat', errno.EACCES)
                self.assertIn(str(case.pids[0]), case.tracked.unreadable)

    def test_cancel_preserves_ledger_control(self):
        # DC-3 backlog: the interrupted proof currently omits earlier faults. Pin the actual cancellation here;
        # the reviewer's separate red reproducer retains the stronger (still open) ledger claim.
        case = _CleanupSweep(self.root, 'cleanup')
        cancel = mock.Mock()
        fired = self.inject(case, lambda step, who, n: errno.EACCES if (step, who) == ('directory open', case.first)
                            else None)
        cancel.is_set.side_effect = lambda: bool(fired['directory open', case.first])
        with contextlib.ExitStack() as stack:
            case.instrument(stack)
            proof = case.manifest.cleanup(time.monotonic() + 1, cancel)
            case.manifest.close()
        self.assertFalse(proof['ok'])
        self.assertIn('interrupted', str(proof['problems']))
        self.assertFalse(case.killed)

    def test_e2_cleanup_boundary_keeps_the_second_scope(self):
        # Fail *above* the caught primitive. The per-object boundary must be independent of the step catches.
        for exc in (OSError(errno.EIO, 'unexpected'), subprocess.SubprocessError('unexpected')):
            with self.subTest(error=type(exc).__name__):
                case = _CleanupSweep(self.root, 'cleanup')
                real = lifecycle.caught_cgroup_signal

                def fail_first(path, ident, sig):
                    if path == '/' + case.first:
                        raise exc
                    return real(path, ident, sig)

                with mock.patch.object(lifecycle, 'caught_cgroup_signal', fail_first):
                    proof = self.group(case)
                self.assertFalse(proof['ok'])
                self.assertTrue(any(case.first in line and f'unhandled {type(exc).__name__} in cleanup' in line
                                    for line in proof['problems']), proof)
                if isinstance(exc, OSError):
                    self.assertIn('errno=EIO', str(proof['problems']))

    def test_e2_reap_pass_boundary_still_runs_forced_and_stop(self):
        case = _CleanupSweep(self.root, 'reap_pass')
        with mock.patch.object(lifecycle, 'caught_cgroup_signal', side_effect=subprocess.SubprocessError('unexpected')):
            proof = case.run()
        self.assertFalse(proof['ok'])
        self.assertIn('unhandled SubprocessError in reap_pass', str(proof['problems']))
        self.assertEqual(case.killed, [case.first])
        self.assertEqual([s[0] for s in case.stops], [case.first])

    def test_e2_scan_and_add_keep_the_next_member(self):
        for function in ('scan', 'add'):
            with self.subTest(function=function):
                case = _CleanupSweep(self.root, 'scan')
                target, key = (case.tracked, 'add') if function == 'scan' else (lifecycle, 'pidfd_for')
                original = getattr(target, key)

                def fail_first(pid, *args, **kw):
                    if pid == case.pids[0]:
                        raise subprocess.SubprocessError('unexpected')
                    return original(pid, *args, **kw)

                with mock.patch.object(target, key, fail_first):
                    proof = case.run()
                self.assertFalse(proof['ok'])
                self.assertIn(f'unhandled SubprocessError in {function}', str(proof['problems']))
                self.assertIn(str(case.pids[0]), str(proof['problems']))
                self.assertIn(case.pids[1], case.polled)

    def test_e2_direct_add_never_raises_or_proves_a_failed_registration_gone(self):
        for exc in (OSError(errno.EIO, 'unexpected'), subprocess.SubprocessError('unexpected')):
            with self.subTest(error=type(exc).__name__):
                tracked = prepare_wrap.Tracked('/scope', (1, 2), None)
                with mock.patch.object(lifecycle, 'pidfd_for', side_effect=exc):
                    tracked.add(5000001, '41')
                self.assertFalse(tracked.all_ended())
                self.assertIn('5000001', tracked.unreadable)
                self.assertIn('errno=EIO' if isinstance(exc, OSError) else 'unhandled SubprocessError in add',
                              tracked.unreadable)

    def test_e3_process_gone_is_specific_to_the_primitive(self):
        for step in ('process stat', 'process cgroup', 'pidfd open', 'pidfd poll', 'signal'):
            for code in (errno.ENOENT, errno.ESRCH, errno.ENODEV):
                with self.subTest(step=step, error=errno.errorcode[code]):
                    entry = 'scan' if step == 'process stat' else 'cleanup'
                    case = _CleanupSweep(self.root, entry)
                    # For cgroup_signal isolate the member from the registered process signal path.
                    case.manifest.processes.clear()
                    case.fds.clear()
                    pid = case.pids[0]
                    counts = self.inject(case, lambda op, subject, n: code if (op, subject) == (step, pid) else None)
                    gone = (step in ('process stat', 'process cgroup') and code in (errno.ENOENT, errno.ESRCH)
                            or step in ('pidfd open', 'signal') and code == errno.ESRCH)
                    proof = case.run(deadline=10 if gone else 0.08)
                    self.assertGreater(counts[step, pid], 0)
                    if gone:
                        self.assertTrue(proof['ok'], proof)
                    else:
                        self.check_fault(proof, step, code)
                    if entry == 'cleanup':
                        result = proof['steps']['scopes'][0]['actions'][0]['SIGTERM']
                        if gone:
                            self.assertEqual(result['ended'], 1)
                        elif isinstance(result, dict):
                            self.assertEqual(result['ended'], 0)
                        self.assertNotIn(pid, [p for p, sig in case.sent])
                    else:
                        self.assertNotIn(pid, case.tracked.rows)

    def test_e3_reused_pid_is_gone_and_releases_the_new_pidfd(self):
        case = _CleanupSweep(self.root, 'scan')
        with contextlib.ExitStack() as stack:
            case.instrument(stack)
            case.tracked.add(case.pids[0], '40')
            self.assertTrue(case.tracked.all_ended())
            self.assertFalse(case.fds)

    def test_e3_post_open_gone_or_fault_and_a_failed_release(self):
        case = _CleanupSweep(self.root, 'scan')
        pid = case.pids[0]

        def failure(step, subject, count):
            if subject == pid:
                if step == 'process stat' and count == 2:
                    return errno.EIO
                if step == 'pidfd close':
                    return errno.EINTR

        self.inject(case, failure)
        proof = case.run()
        self.check_fault(proof, 'process stat', errno.EIO)
        self.check_fault(proof, 'pidfd close', errno.EINTR)
        self.assertFalse(case.fds)

    def test_e1_service_show_or_stop_failure_does_not_skip_other_objects(self):
        for where in ('show', 'stop'):
            with self.subTest(where=where):
                case = _CleanupSweep(self.root, 'cleanup')
                name = 'one.service'
                case.manifest.scopes.append(dict(name=name, role='descendant', cgroup='/' + case.first,
                                                 dev=case.tracked.ident[0], ino=case.tracked.ident[1],
                                                 invocation_id='ours'))

                def show(unit, *args, **kw):
                    if unit != name:
                        return case.states[unit]
                    if where == 'show':
                        raise OSError(errno.EIO, 'manager unavailable')
                    # Fix 3 fake extension (DC-PK1-LIFE P1): the manager prints every property it is asked for.
                    return dict(exit=0, LoadState='loaded', ActiveState='inactive', SubState='dead', InvocationID='ours')

                def stop(args, runtime_dir):
                    if args[-1] == name:
                        self.assertEqual(where, 'stop')
                        raise OSError(errno.EIO, 'manager unavailable')
                    answer = case.manager(['systemctl', '--user', *args])  # Manifest.systemctl answers a dict
                    return {'argv': args, 'exit': answer.returncode, 'stderr': answer.stderr}

                with mock.patch.object(case.manifest, 'scope_state', show), \
                        mock.patch.object(case.manifest, 'systemctl', stop), \
                        mock.patch.object(lifecycle, 'SCOPE_STOP_S', 0):
                    proof = self.group(case)
                self.check_fault(proof, 'unit ' + where, errno.EIO)
                self.assertTrue(any(name in line and 'errno=EIO' in line for line in proof['problems']))


class _Halt(BaseException):
    """Ends a takeover loop that a test bounds (own_cleanup catches Exception only)."""


class Low24Fix5c(unittest.TestCase):
    """Fix 5c (lead ruling on fix 5b, DC-LOW24-CLEANUP-3 E1/E3). pidfd_for is three-valued and raises its step
    (`pidfd open`, `process stat`); its callers outside DC-3's bodies keep an unchecked process unchecked: (a) the
    restore and the wrapper's takeover keep it registered without a pidfd, never counted ended, its fault in its
    ledger, every other object still cleaned up; (b) a process registration is refused by name; (c) the guardian's
    runner handshake and (d) the wrapper's guardian check fail closed with a named error. (2) group_teardown stops a
    unit with a recorded identity only through ours_to_stop."""

    def setUp(self):
        self.root = _root(self)

    def child(self):
        """A process of this test's own: any signal a faulty cleanup sent would reach only it."""
        child = subprocess.Popen(['sleep', '60'])
        self.addCleanup(child.wait)
        self.addCleanup(lambda: child.poll() is None and child.kill())
        return child, proc.start_time(child.pid)

    @staticmethod
    def stat_fault(pid, code=errno.EIO, times=None):
        """pidfd_for's `process stat` step failing with `code` for `pid` (every read, or the first `times`)."""
        real, seen = lifecycle.start_time, collections.Counter()

        def start_time(p):
            if p == pid:
                seen[p] += 1
                if times is None or seen[p] <= times:
                    raise OSError(code, os.strerror(code), f'/proc/{p}/stat')
            return real(p)
        return mock.patch.object(lifecycle, 'start_time', start_time)

    def named(self, text, pid, start, step, code):
        for part in (f'process {pid}', f'start {start}', f'step={step}; errno={errno.errorcode[code]}'):
            self.assertIn(part, text)

    def test_fix5c_a_restore_keeps_an_unchecked_process_and_cleans_up_every_other_object(self):
        case = _CleanupSweep(self.root, 'cleanup')
        victim, other = case.pids
        described = case.manifest.describe()
        for row in case.manifest.processes:  # the restore opens its own pidfds
            case.fds.pop(row['fd'])
        Low24Fix5Sweep.inject(self, case, lambda step, subject, n: errno.EIO if (step, subject) == ('process stat',
                                                                                                   victim) else None)
        with contextlib.ExitStack() as stack:
            case.instrument(stack)
            case.manifest = lifecycle.Manifest.restore({}, described)
        rows = {row['pid']: row for row in case.manifest.processes}
        self.assertEqual(sorted(rows), sorted(case.pids))
        self.assertIsNone(rows[victim]['fd'])
        self.assertEqual((rows[victim]['unchecked']['step'], rows[victim]['unchecked']['errno']),
                         ('process stat', errno.EIO))
        self.assertIsNotNone(rows[other]['fd'])
        proof = case.run()
        self.assertFalse(proof['ok'], proof)
        self.named(next((line for line in proof['problems'] if line.startswith(f'process {victim} ')), ''), victim,
                   '41', 'process stat', errno.EIO)
        # Its row has no pidfd, so it is never signalled as a registered process and never counted ended. As a member
        # of its registered scope it still gets that scope's SIGTERM and cgroup.kill (cgroup_signal, unchanged).
        results = {row['pid']: row for row in proof['steps']['processes']}
        self.assertEqual((results[victim]['result'], results[victim]['signals']), ('unchecked', []))
        # Every other object still gets its phase: the other process its SIGTERM, both scopes their cgroup.kill,
        # the group unit its stop through ours_to_stop.
        Low24Fix5Sweep.check_actions(self, case, proof, victim)

    def test_fix5c_a_the_takeover_keeps_its_child_unchecked_and_checks_it_again(self):
        import argparse
        import wrapper
        child, start = self.child()
        state = self.root / 'guardian'
        state.mkdir()
        (state / 'manifest.json').write_text(json.dumps({'manifest': {'processes': [], 'protected': [],
                                                                      'protected_paths': {}}}))
        run = wrapper.Run.__new__(wrapper.Run)
        run.state, run.real_env, run.child, run.out, run.guardian_fd = state, {}, child, self.root, None
        # Q-N1b: the workload record as Run.run writes it, with the cgroup read after the child's pidfd.
        run.rec = {'work_scope': {}, 'workload': {'start': start, 'cgroup': proc.process_cgroup(child.pid)}}
        run.a = argparse.Namespace(barrier=None)
        run.deadlines = {'proof_s': 2.0, 'cleanup_mono': 0.0}
        said = []
        run.say = said.append
        with self.stat_fault(child.pid):
            m = run.restored_manifest()
        self.addCleanup(m.close)
        row = m.processes[0]
        self.assertEqual((row['pid'], row['fd'], row['unchecked']['step']), (child.pid, None, 'process stat'))
        with self.stat_fault(child.pid):
            proof = m.cleanup(time.monotonic() + 0.5)
        self.assertFalse(proof['ok'], proof)
        self.assertEqual(proof['steps']['processes'][0]['result'], 'unchecked')
        self.named(proof['problems'][0], child.pid, start, 'process stat', errno.EIO)
        self.assertIsNone(child.poll())
        # The takeover checks an unchecked child again at its next pass: a fault that cleared ends in a proof.
        overdue = []
        record = run.record

        def bounded(write, name, data):
            if name == 'wrapper-cleanup-overdue.jsonl':
                overdue.append(data)
                if len(overdue) > 2:
                    raise _Halt(f'the takeover never checked its child again: {data}')
            record(write, name, data)
        run.record = bounded
        with self.stat_fault(child.pid, times=1):
            result = run.own_cleanup('guardian_died')
        self.assertTrue(result['ok'], result)
        self.assertEqual(result['passes_failed'], 1)
        self.named(str(overdue[0]['problems']), child.pid, start, 'process stat', errno.EIO)
        self.assertEqual(child.wait(10), -signal.SIGTERM)

    def test_fix5c_b_a_process_registration_that_cannot_be_checked_is_refused_by_name(self):
        import guardian
        child, start = self.child()
        for step, code in (('process stat', errno.EIO), ('pidfd open', errno.EACCES)):
            with self.subTest(step=step):
                directory = self.root / step.replace(' ', '-')
                (directory / 'state').mkdir(parents=True)
                g = guardian.Guardian(directory / 'state', directory / 'sock')
                g.hello = {'exec_id': 'fix5c'}
                g.manifest = lifecycle.Manifest({})
                self.addCleanup(g.manifest.close)
                fault = (self.stat_fault(child.pid, code) if step == 'process stat' else
                         mock.patch.object(lifecycle.os, 'pidfd_open',
                                           side_effect=PermissionError(code, os.strerror(code))))
                item = {'kind': 'process', 'pid': child.pid, 'start': start, 'role': 'workload'}
                with fault:
                    reply = g.handle({'op': 'register', 'item': item}, [])
                self.assertFalse(reply['ok'], reply)
                self.named(reply['error'], child.pid, start, step, code)
                self.assertEqual(g.manifest.processes, [])
                lines = (directory / 'state' / 'guardian.jsonl').read_text().splitlines()
                logged = [json.loads(line) for line in lines]
                self.assertEqual([(line['event'], line['ok']) for line in logged], [('register', False)])

    def test_fix5c_c_the_guardian_refuses_a_runner_it_cannot_check(self):
        import guardian
        child, start = self.child()
        (self.root / 'state').mkdir()
        g = guardian.Guardian(self.root / 'state', self.root / 'sock')
        fds, held = [], {}
        for name in ('slot', 'measure'):
            path = self.root / name
            path.write_text('')
            fds.append(os.open(path, os.O_RDONLY))
            st = os.fstat(fds[-1])
            held[name] = {'path': str(path), 'dev': st.st_dev, 'ino': st.st_ino}
        msg = {'op': 'hello', 'exec_id': 'fix5c', 'runner': {'pid': child.pid, 'start': start}, 'locks': held,
               'deadlines': {}, 'real_env': {}}
        try:
            with mock.patch.object(guardian, 'holds_lock', return_value=True), self.stat_fault(child.pid):
                reply = g.handle(msg, list(fds))
        finally:
            still = []
            for fd in fds:
                with contextlib.suppress(OSError):
                    os.fstat(fd)
                    still.append(fd)
                    os.close(fd)
        self.assertFalse(reply['ok'], reply)
        self.assertNotIn('gone', reply['error'])
        self.assertIn('runner', reply['error'])
        self.named(reply['error'], child.pid, start, 'process stat', errno.EIO)
        self.assertEqual(still, [], 'a refused hello keeps the lock descriptors')
        self.assertEqual((g.hello, g.runner_fd, g.lock_fds), (None, None, []))

    def test_fix5c_d_the_wrapper_refuses_to_start_with_a_guardian_it_cannot_check(self):
        import argparse
        import types
        import wrapper
        child, start = self.child()
        out = self.root / 'out'
        out.mkdir()
        said, abandoned = [], []
        a = argparse.Namespace(work_s=None, cleanup_s=None, proof_s=None, barrier=None, cpus=[0], scope_max_s=None)
        rec = {'wrapper': {'start': '1'}, 'cpu_isolation': {}}
        held = types.SimpleNamespace(records=[], slot_fd=-1, measure_fd=-1, close=lambda: 'released')

        def finish(code, **kw):
            return code, kw
        with mock.patch.object(wrapper, 'real_manager_env', return_value={'XDG_RUNTIME_DIR': str(self.root)}), \
                mock.patch.object(wrapper, 'start_guardian', return_value={'unit': 'hoh-m4-guardian-fix5c.service'}), \
                mock.patch.object(wrapper.client, 'request',
                                  return_value={'ok': True, 'guardian': {'pid': child.pid, 'start': start}}), \
                mock.patch.object(wrapper, 'abandon_guardian',
                                  side_effect=lambda *args: abandoned.append(args) or {}), \
                mock.patch.object(wrapper, 'observe_cpus', return_value={}), \
                mock.patch.object(wrapper.lifecycle, 'Scoped', side_effect=AssertionError('the workload started')), \
                self.stat_fault(child.pid):
            code, kw = wrapper.measured(a, ['true'], said.append, rec, types.SimpleNamespace(gate=False), held, 'fix5c',
                                        out, time.monotonic(), 30, [], out / 'wrapper.json', finish)
        self.assertEqual((code, kw.get('result'), kw.get('reason')), (1, 'FAIL', 'GUARDIAN'), (kw, said))
        self.assertIn('guardian', kw['detail'])
        self.named(kw['detail'], child.pid, start, 'process stat', errno.EIO)
        self.assertEqual((len(abandoned), rec['released']), (1, 'released'))

    def test_fix5c_2_group_teardown_stops_a_group_unit_only_through_ours_to_stop(self):
        name = 'hoh-m4-host.service'
        loaded = {'exit': 0, 'LoadState': 'loaded', 'ActiveState': 'active', 'SubState': 'running',
                  'InvocationID': 'ours'}  # Q-N2: the fields the stop decision reads
        cases = {
            'ours': ({'invocation_id': 'ours'}, loaded, None),
            'successor': ({'invocation_id': 'ours'}, dict(loaded, InvocationID='successor'), None),
            'not loaded': ({'invocation_id': 'ours'}, {'exit': 0, 'LoadState': 'not-found', 'InvocationID': ''}, None),
            'failed show': ({'invocation_id': 'ours'}, {'exit': None, 'error': 'timeout'}, 'step=unit show'),
            'no recorded id': ({}, dict(loaded, InvocationID=''), 'missing InvocationID'),
            'empty ids': ({'invocation_id': ''}, dict(loaded, InvocationID=''), 'missing InvocationID'),
        }
        for label, (record, shown, named) in cases.items():
            with self.subTest(case=label):
                m = lifecycle.Manifest({})
                m.units.append({'name': name, 'runtime_dir': '/run/user/test', 'role': 'host', 'group': 'release',
                                'cgroup': '/' + name, 'dev': 1, 'ino': 2, **record})
                calls = []

                def show(unit, runtime_dir=None, *args, **kw):
                    calls.append(('show', unit))
                    return dict(shown)

                def stop(args, runtime_dir):
                    calls.append(('stop', args[-1]))
                    return {'argv': args, 'exit': 0, 'stderr': ''}

                def state(path, ident):
                    return 'empty' if ('stop', name) in calls else 'populated'
                with mock.patch.object(m, 'scope_state', show), mock.patch.object(m, 'systemctl', stop), \
                        mock.patch.object(lifecycle, 'cgroup_state', state):
                    proof = m.group_teardown(time.monotonic() + 5)
                row = proof['steps']['units'][0]
                if label == 'ours':
                    self.assertEqual(calls, [('show', name), ('stop', name)])
                    self.assertTrue(proof['ok'], proof)
                    continue
                self.assertEqual([c for c in calls if c[0] == 'stop'], [], proof)
                self.assertFalse(proof['ok'], proof)
                self.assertIn('not proven ours', row['result'])
                if named:
                    self.assertTrue(any(name in line and named in line for line in proof['problems']),
                                    proof['problems'])


class Low24Fix6(unittest.TestCase):
    """Review 6's findings on 83e23223 (agy LOW24-R-600..604, Pi LOW24-R-650 and R-654; R-655 is R-601), one named
    test per item. DC-LOW24-CLEANUP-3 stays the rule: every object and every member inside its own boundary (E2), an
    identity that could not be read is never GONE (E3), every fault named with its step and errno where the caller
    reads the proof (D1, E4). The R-604 rows pin three clauses that held already; each is red under its mutant."""

    inject = Low24Fix5Sweep.inject
    check_fault = Low24Fix5Sweep.check_fault
    child = Low24Fix5c.child
    stat_fault = staticmethod(Low24Fix5c.stat_fault)

    def setUp(self):
        self.root = _root(self)

    def raised(self):
        return OSError(errno.EIO, 'unexpected'), subprocess.SubprocessError('unexpected')

    @staticmethod
    def pidfds():
        """The pidfds this process holds."""
        held = set()
        for name in os.listdir('/proc/self/fd'):
            with contextlib.suppress(OSError):
                if 'pidfd' in os.readlink(f'/proc/self/fd/{name}'):
                    held.add(int(name))
        return held

    _CLOSE = staticmethod(os.close)

    def leaked(self, before):
        """The pidfds held now and not in `before`, released here (through the real close) for the next test."""
        left = self.pidfds() - before
        for fd in left:
            self._CLOSE(fd)
        return left

    def failing_close(self, *pids):
        """os.close, reporting EINTR once for the pidfd of each of `pids`. Linux released it: never a retry."""
        real, left = os.close, list(pids)

        def close(fd):
            pid = None
            with contextlib.suppress(OSError):
                lines = Path(f'/proc/self/fdinfo/{fd}').read_text().splitlines()
                pid = next((int(line.split()[1]) for line in lines if line.startswith('Pid:')), None)
            real(fd)
            if pid in left:
                left.remove(pid)
                raise InterruptedError(errno.EINTR, os.strerror(errno.EINTR))
        self.addCleanup(lambda: self.assertEqual(left, [], 'a close fault never fired'))
        return mock.patch.object(os, 'close', close)

    # -- R-600 ------------------------------------------------------------------------------------------------------
    @staticmethod
    def phase(case):
        """The reap_pass phase a readiness poll belongs to, read from its callers (not a call count)."""
        codes, frame = set(), sys._getframe(1)
        while frame is not None:
            codes.add(frame.f_code)
            frame = frame.f_back
        if prepare_wrap.Deadline.wait.__code__ in codes:
            return 'settle'
        if case.stops:
            return 'readback'
        return 'grace' if prepare_wrap.Tracked.all_ended.__code__ in codes else 'scan or SIGTERM'

    def test_r600_a_poll_fault_of_the_grace_settle_and_readback_is_named_in_the_problems(self):
        # 83e23223 dropped the list t.update() returns in these phases: the one-shot rows proved ok with a swallowed
        # ENOMEM, the persistent ones failed as a timeout that named no fault.
        for phase, visits, kill_grace in (('grace', 1, 0.05), ('grace', None, 0.05), ('settle', 1, 0),
                                          ('settle', None, 0), ('readback', 1, 0), ('readback', None, 0)):
            with self.subTest(phase=phase, visits=visits):
                case = _CleanupSweep(self.root, 'reap_pass')
                victim, fired = case.pids[0], []

                def effect(step, subject, n):
                    if step == 'unit stop' and phase == 'readback':
                        case.groups[victim] = 'elsewhere'  # it never ends: the readback has to poll it again
                    if (step, subject) == ('pidfd poll', victim) and self.phase(case) == phase \
                            and (visits is None or len(fired) < visits):
                        fired.append(n)
                        return errno.ENOMEM

                self.inject(case, effect)
                with contextlib.ExitStack() as stack:
                    case.instrument(stack)
                    try:
                        proof = prepare_wrap.reap_pass(case.tracked, case.first, case.recorded, {}, kill_grace)
                    finally:
                        case.fault = False
                        case.manifest.close()
                        case.tracked.close()
                self.assertTrue(fired, 'the poll fault never fired')
                named = f' {phase}: member {victim} not checked: step=pidfd poll; errno=ENOMEM'
                self.assertTrue(any(named in line for line in proof['problems']), (named, proof['problems']))
                self.assertFalse(proof['ok'], proof)
                rows = {row['pid']: row for row in proof['processes']}
                if phase == 'readback':
                    self.assertIsNone(rows[victim]['ended_mono'], 'a process that could not be polled counts as ended')
                self.assertIsNotNone(rows[case.pids[1]]['ended_mono'], 'the other process was not polled')

    # -- R-601 (Pi R-655) -------------------------------------------------------------------------------------------
    def test_r601_one_root_that_cannot_be_removed_never_costs_the_others_their_removal(self):
        # Cleanup step 7. 83e23223: an OSError of the resolves or of a close in remove_root's finally left
        # Manifest.cleanup, so no proof was returned and the second root stayed.
        real_resolve, real_close, real_fchmod = Path.resolve, os.close, os.fchmod
        cells = {  # cell: (the step its line names, errno)
            'resolve': ('root resolve', errno.EIO),
            'root close': ('root close', errno.EINTR),
            'parent close': ('root parent close', errno.EINTR),
            'entry close': ('root entry close', errno.EINTR),          # the mount scan's descriptor
            'emptied entry close': ('root entry close', errno.EINTR),  # the removal's, after the entry was emptied
            'entry fchmod': ('root entry fchmod', errno.EACCES),
            'boundary': ('unhandled OSError in cleanup', errno.EIO),
        }
        for cell, (step, code) in cells.items():
            with self.subTest(cell=cell):
                parent = (self.root / cell.replace(' ', '-')).resolve()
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
                target = _identity({'root close': first, 'parent close': parent}.get(cell, first / 'sub').stat())
                fired, passed = [], []

                def fail(*_args):
                    fired.append(cell)
                    raise OSError(code, os.strerror(code), str(first))

                def resolve(path, *args, **kw):
                    if cell == 'resolve' and not fired and path == first:
                        fail()
                    return real_resolve(path, *args, **kw)

                def close(fd):
                    hit = False
                    if cell.endswith('close') and not fired:
                        with contextlib.suppress(OSError):
                            hit = _identity(os.fstat(fd)) == target
                    real_close(fd)
                    if hit and cell == 'emptied entry close' and not passed:
                        passed.append(fd)
                        return
                    if hit:
                        fail()

                def fchmod(fd, mode):
                    if cell == 'entry fchmod' and not fired and _identity(os.fstat(fd)) == target:
                        fail()
                    return real_fchmod(fd, mode)

                before = set(os.listdir('/proc/self/fd'))
                real_remove = lifecycle.remove_root
                with contextlib.ExitStack() as stack:
                    stack.enter_context(mock.patch.object(lifecycle.disk, 'DISK_PARENT', parent))
                    stack.enter_context(mock.patch.object(Path, 'resolve', resolve))
                    stack.enter_context(mock.patch.object(os, 'close', close))
                    stack.enter_context(mock.patch.object(os, 'fchmod', fchmod))
                    if cell == 'boundary':  # above every named step: the boundary itself
                        stack.enter_context(mock.patch.object(
                            lifecycle, 'remove_root',
                            lambda path, ident=None: fail() if path == first else real_remove(path, ident)))
                    proof = m.cleanup(time.monotonic() + 10)
                self.assertEqual(fired, [cell])
                self.assertFalse(second.exists(), 'the other root was not removed')
                rows = [(row['path'], row['result']) for row in proof['steps']['roots']]
                self.assertEqual([path for path, _result in rows], [str(first), str(second)])
                self.assertEqual(rows[1][1], 'removed')
                self.assertNotIn(rows[0][1], ('removed', 'absent'))
                self.assertFalse(proof['ok'], proof)
                detail = f'step={step}; errno={errno.errorcode[code]}'
                self.assertTrue(any(line.startswith(f'root {first}') and detail in line for line in proof['problems']),
                                (detail, proof['problems']))
                self.assertFalse(any(str(second) in line for line in proof['problems']), proof['problems'])
                self.assertEqual(set(os.listdir('/proc/self/fd')), before, 'a descriptor stayed open')
                with mock.patch.object(lifecycle.disk, 'DISK_PARENT', parent):  # the next pass finishes the first
                    again = m.cleanup(time.monotonic() + 10)
                self.assertTrue(again['ok'], again)
                self.assertFalse(first.exists())

    # -- R-602 ------------------------------------------------------------------------------------------------------
    def failing_member(self, case, key, exc):
        """`lifecycle.<key>` (a caught primitive) raising `exc` for the first member: above its own catch, so only the
        per-member boundary is left."""
        real = getattr(lifecycle, key)

        def call(fd, *args, **kw):
            if case.fds.get(fd) == case.pids[0]:
                raise exc
            return real(fd, *args, **kw)
        return mock.patch.object(lifecycle, key, call)

    def test_r602_update_keeps_checking_the_other_members_and_leaves_no_stale_unreadable(self):
        # 83e23223: the exception left Tracked.update and Tracked.scan; the second member was never polled and
        # `unreadable` kept what an earlier scan had said.
        for exc in self.raised():
            with self.subTest(error=type(exc).__name__):
                case = _CleanupSweep(self.root, 'scan')
                case.tracked.unreadable = 'said by an earlier scan'
                with self.failing_member(case, 'caught_ended', exc):
                    proof = case.run()
                first, second = case.pids
                self.assertIn(second, case.polled, 'the other member was not checked')
                self.assertFalse(proof['ok'], proof)
                named = f'member {first} not checked: step=unhandled {type(exc).__name__} in update'
                self.assertTrue(any(line.startswith(named) for line in proof['problems']), proof['problems'])
                self.assertIn(named, case.tracked.unreadable)
                self.assertNotIn('earlier scan', case.tracked.unreadable)
                self.assertFalse(proof['ended'], 'a member that could not be checked looked ended')

    def test_r602_signal_keeps_signalling_the_other_members(self):
        # 83e23223: the exception left Tracked.signal, so the SIGTERM phase ended there: no SIGTERM to the second
        # member through its pidfd, none to the cgroup.
        for exc in self.raised():
            with self.subTest(error=type(exc).__name__):
                case = _CleanupSweep(self.root, 'reap_pass')
                with self.failing_member(case, 'caught_send', exc):
                    proof = case.run()
                first, second = case.pids
                signals = {row['pid']: row['signals'] for row in proof['processes']}
                self.assertEqual((signals[first], signals[second]), ([], ['SIGTERM']))
                self.assertIsInstance(proof['steps'].get('sigterm_cgroup'), dict, 'the cgroup got no SIGTERM')
                self.assertFalse(proof['ok'], proof)
                named = f'SIGTERM: member {first} not signalled: step=unhandled {type(exc).__name__} in signal'
                self.assertTrue(any(named in line for line in proof['problems']), proof['problems'])

    # -- R-603 ------------------------------------------------------------------------------------------------------
    def test_r603_a_service_record_without_an_identity_is_unproven_by_name(self):
        # 83e23223: no stop was sent, but the proof was ok with problems [] while a unit at that name was running.
        name = 'low24-fix6.service'
        directory = self.root / name
        directory.mkdir()
        for file, text in (('cgroup.events', 'populated 0\n'), ('cgroup.procs', ''), ('cgroup.kill', '')):
            (directory / file).write_text(text)
        dev, ino = _identity(directory.stat())
        running = {'exit': 0, 'LoadState': 'loaded', 'ActiveState': 'active', 'SubState': 'running',
                   'InvocationID': '', 'Environment': ''}
        gone = {'exit': 0, 'LoadState': 'not-found', 'ActiveState': 'inactive', 'SubState': 'dead',
                'InvocationID': '', 'Environment': ''}
        cells = {
            'absent': ({}, running, True),
            'empty': ({'invocation_id': '', 'mark': ''}, dict(running, InvocationID='theirs'), True),
            # Controls: a recorded identity that is not the one shown, and nothing loaded at the name.
            'another origin': ({'invocation_id': 'ours', 'mark': 'x1'}, dict(running, InvocationID='theirs'), False),
            'not loaded': ({}, gone, False),
        }
        for cell, (record, shown, unproven) in cells.items():
            with self.subTest(record=cell):
                m = lifecycle.Manifest({})
                m.scopes.append({'name': name, 'role': 'descendant', 'cgroup': '/' + name, 'dev': dev, 'ino': ino,
                                 **record})
                stops = []
                with mock.patch.object(lifecycle, 'CGROUP_ROOT', self.root), \
                        mock.patch.object(lifecycle, 'KILL_GRACE', 0), \
                        mock.patch.object(m, 'scope_state', lambda *args, **kw: dict(shown)), \
                        mock.patch.object(m, 'systemctl', lambda args, rt: stops.append(args) or {'exit': 0}):
                    proof = m.cleanup(time.monotonic() + 5)
                self.assertEqual(stops, [], 'a unit without a proven identity was stopped by name')
                if unproven:
                    self.assertFalse(proof['ok'], proof)
                    self.assertTrue(any(name in line and 'step=recorded identity' in line
                                        and 'missing InvocationID' in line for line in proof['problems']), proof)
                else:
                    self.assertTrue(proof['ok'], proof)

    # -- R-604 (agy's mutants M1-M3; green on 83e23223) --------------------------------------------------------------
    def test_r604_m1_group_teardown_never_stops_on_a_show_that_exited_1(self):
        # Mutant M1 drops ours_to_stop's exit check: loaded and the recorded id shown, but `show` exited 1.
        name = 'hoh-m4-host.service'
        m = lifecycle.Manifest({})
        m.units.append({'name': name, 'runtime_dir': '/run/user/test', 'role': 'host', 'group': 'release',
                        'cgroup': '/' + name, 'dev': 1, 'ino': 2, 'invocation_id': 'ours'})
        shown = {'exit': 1, 'LoadState': 'loaded', 'ActiveState': 'active', 'InvocationID': 'ours', 'error': 'refused'}
        stops = []
        with mock.patch.object(m, 'scope_state', lambda *args, **kw: dict(shown)), \
                mock.patch.object(m, 'systemctl', lambda args, rt: stops.append(args) or {'exit': 0, 'stderr': ''}), \
                mock.patch.object(lifecycle, 'cgroup_state', lambda *args: 'empty' if stops else 'populated'):
            proof = m.group_teardown(time.monotonic() + 5)
        self.assertEqual(stops, [], 'a failed show permitted a stop by name')
        self.assertFalse(proof['ok'], proof)
        row = proof['steps']['units'][0]
        self.assertIn('not proven ours', row['result'])
        self.assertEqual(row['show']['exit'], 1)

    def test_r604_m2_reap_refuses_a_wrapper_it_could_not_check(self):
        # Mutant M2 reads pidfd_for's OSError as a gone wrapper: the pass would then reap a running preparation.
        child, start = self.child()
        for step, code in (('process stat', errno.EIO), ('pidfd open', errno.EACCES)):
            with self.subTest(step=step):
                out = self.root / step.replace(' ', '-')
                out.mkdir()
                (out / 'wrapper.json').write_text(json.dumps({
                    'exec_id': 'low24fix6', 'wrapper': {'pid': child.pid, 'start': start},
                    'scope': {'name': 'hoh-m4-prepare-low24fix6.scope', 'cgroup': '/low24fix6.scope', 'dev': 1,
                              'ino': 2, 'invocation_id': 'ours'}}))
                fault = (self.stat_fault(child.pid, code) if step == 'process stat' else
                         mock.patch.object(lifecycle.os, 'pidfd_open',
                                           side_effect=PermissionError(code, os.strerror(code))))
                said = []
                with fault, mock.patch.object(prepare_wrap, 'real_env', return_value={}), \
                        mock.patch.object(prepare_wrap, 'reap_pass', return_value={
                            'ok': True, 'problems': [], 'processes': []}) as reap_pass:
                    rc = prepare_wrap.reap(out, said.append, kill_grace=0)
                reap_pass.assert_not_called()
                body = json.loads((out / 'reap.json').read_text())
                self.assertEqual((rc, body['ok'], body['recorded_gone']), (1, False, False), body)
                detail = f'{child.pid} could not be checked: step={step}; errno={errno.errorcode[code]}'
                self.assertIn(detail, body['problems'][0])
                self.assertIn(detail, said[0])
        self.assertIsNone(child.poll())

    def test_r604_m3_reap_passs_stop_phase_stays_inside_the_boundary(self):
        # Mutant M3 calls stop_unit outside `guarded`: an exception above caught_manager would leave the pass.
        real = lifecycle.caught_manager
        for exc in self.raised():
            with self.subTest(error=type(exc).__name__):
                case = _CleanupSweep(self.root, 'reap_pass')

                def manager(step, call):
                    if step == 'unit stop':
                        raise exc
                    return real(step, call)

                with mock.patch.object(lifecycle, 'caught_manager', manager):
                    proof = case.run()
                self.assertFalse(proof['ok'], proof)
                named = f' stop: pass step did not complete: step=unhandled {type(exc).__name__} in reap_pass'
                self.assertTrue(any(named in line for line in proof['problems']), proof['problems'])
                last = proof['steps']['order'][-1]
                self.assertEqual((last['step'], last['issued']), ('stop', False))
                self.assertEqual(proof['steps']['cgroup'], 'empty', 'the readback after the stop phase did not run')
                self.assertEqual(case.killed, [case.first])

    # -- R-650 ------------------------------------------------------------------------------------------------------
    def held(self, n):
        """A manifest holding the pidfds of `n` processes of this test's own."""
        m, children = lifecycle.Manifest({}), [self.child() for _ in range(n)]
        for child, start in children:
            m.register({'kind': 'process', 'pid': child.pid, 'start': start, 'role': 'member', 'group': 'release'})
        return m, [child for child, _start in children]

    def test_r650_close_releases_every_row_and_returns_the_faults(self):
        # 83e23223: the first failing os.close left Manifest.close, so the later rows kept their pidfds.
        before = self.pidfds()
        m, (first, second, third) = self.held(3)
        self.assertEqual(len(self.pidfds() - before), 3)
        faults, raised = None, None
        with self.failing_close(first.pid, third.pid):
            try:
                faults = m.close()
            except OSError as exc:
                raised = exc
            leaked = self.leaked(before)
        self.assertEqual(leaked, set(), f'pidfds stayed open after {raised!r}')
        self.assertIsNone(raised)
        self.assertEqual([row['fd'] for row in m.processes], [None] * 3)
        self.assertEqual([(fault.what, fault.step, fault.errno) for fault in faults],
                         [(f'pidfd of {pid} not released', 'pidfd close', errno.EINTR)
                          for pid in (first.pid, third.pid)])
        self.assertEqual(m.close(), [])

    def takeover(self, children):
        import argparse
        import wrapper
        state = self.root / 'guardian'
        state.mkdir(exist_ok=True)
        (state / 'manifest.json').write_text(json.dumps({'manifest': {
            # Q-N1b: each row as a registration persists it, with the cgroup read after its pidfd
            'processes': [{'pid': child.pid, 'start': start, 'role': 'member', 'cgroup': proc.process_cgroup(child.pid)}
                          for child, start in children],
            'protected': [], 'protected_paths': {}}}))
        run = wrapper.Run.__new__(wrapper.Run)
        run.state, run.real_env, run.child, run.out, run.guardian_fd = state, {}, children[0][0], self.root, None
        run.rec = {'work_scope': {}, 'workload': {'start': children[0][1],
                                                  'cgroup': proc.process_cgroup(children[0][0].pid)}}
        run.a = argparse.Namespace(barrier=None)
        run.deadlines = {'proof_s': 10.0, 'cleanup_mono': 0.0}
        run.say = lambda text: None
        return run

    def test_r650_the_takeovers_discarded_manifest_leaks_no_pidfd_and_records_the_fault(self):
        # FIX5C-ADD-1's path: a pass that left a process unchecked drops its manifest. 83e23223: a close that failed
        # there was swallowed and every later pidfd of that manifest leaked, once per failed pass.
        children = [self.child() for _ in range(3)]
        (unchecked, _), (first, _), (second, _) = children
        before = self.pidfds()
        run = self.takeover(children)
        with self.stat_fault(unchecked.pid, times=1), self.failing_close(first.pid):
            try:
                result = run.own_cleanup('guardian_died')
            finally:
                leaked = self.leaked(before)
        self.assertEqual(leaked, set(), f'pidfds of the discarded manifest stayed open ({second.pid})')
        self.assertEqual((result['ok'], result['passes_failed']), (True, 1), result)
        overdue = json.loads((self.root / 'wrapper-cleanup-overdue.jsonl').read_text().splitlines()[0])
        named = f'pidfd of {first.pid} not released: step=pidfd close; errno=EINTR'
        self.assertTrue(any(named in line for line in overdue['problems']), overdue)

    def test_r650_a_close_that_fails_after_the_takeovers_proof_is_recorded_and_not_raised(self):
        # 83e23223: the OSError left own_cleanup after the proof, before the wrapper released its locks and finished.
        children = [self.child() for _ in range(2)]
        before = self.pidfds()
        run = self.takeover(children)
        with self.failing_close(children[0][0].pid):
            try:
                result = run.own_cleanup('guardian_died')
            finally:
                leaked = self.leaked(before)
        self.assertEqual(leaked, set())
        self.assertTrue(result['ok'], result)
        named = [f'pidfd of {children[0][0].pid} not released: step=pidfd close; errno=EINTR']
        self.assertEqual([line[:len(named[0])] for line in result['not_released']], named)
        self.assertEqual(json.loads((self.root / 'wrapper-cleanup.json').read_text())['not_released'],
                         result['not_released'])

    def test_r650_a_snapshot_that_does_not_close_still_fails_the_teardown_by_name(self):
        # The teardown failed before too, as the close's bare exception; a close that returns its faults must not
        # turn that into a proof.
        import guardian
        (self.root / 'state').mkdir()
        g = guardian.Guardian(self.root / 'state', self.root / 'sock')
        g.manifest, (first, second) = self.held(2)
        self.addCleanup(g.manifest.close)
        g.teardown_ack = {'teardown_started_mono': time.monotonic()}
        snapshot = g.manifest.group_snapshot('release')
        copies = {row['fd'] for row in snapshot.processes}
        with self.failing_close(first.pid):
            g.teardown_pass(snapshot, 'release', time.monotonic() + 20)
        self.assertFalse(copies & self.pidfds(), 'the snapshot kept a pidfd')
        proof = g.teardown_proof
        self.assertIs(proof['ok'], False, proof)
        self.assertTrue(any(f'pidfd of {first.pid} not released: step=pidfd close; errno=EINTR' in line
                            for line in proof['problems']), proof['problems'])
        self.assertEqual(len(g.manifest.processes), 2, 'a group without a proof was forgotten')
        self.assertTrue(g.cleanup_gate.acquire(blocking=False), 'the cleanup gate leaked')
        self.assertEqual((first.wait(10), second.wait(10)), (-signal.SIGKILL, -signal.SIGKILL))

    # -- R-654 ------------------------------------------------------------------------------------------------------
    MALFORMED = {'no name': b'garbage', 'short': b'1 (fixture) S 1 1', 'empty': b'',
                 'not ascii': b'1 (fixture) S ' + b'1 ' * 18 + b'\xff\n'}

    def malformed_stat(self, pid, body, good=0):
        """/proc/<pid>/stat answering `body` after `good` readable answers."""
        seen, outer = collections.Counter(), getattr(proc, 'open', open)

        def opened(path, *args, **kw):
            if str(path) == f'/proc/{pid}/stat':
                seen[pid] += 1
                if seen[pid] > good:
                    return io.BytesIO(body)
            return outer(path, *args, **kw)
        return mock.patch.object(proc, 'open', opened, create=True)

    def test_r654_a_stat_that_does_not_parse_is_unchecked_never_gone(self):
        # 83e23223: an IndexError answered None, which every caller reads as a process that is gone; a ValueError
        # escaped with the pidfd left open.
        child, start = self.child()
        for label, body in self.MALFORMED.items():
            with self.subTest(stat=label), self.malformed_stat(child.pid, body):
                before = self.pidfds()
                with self.assertRaises(OSError) as caught:
                    try:
                        fd = lifecycle.pidfd_for(child.pid, start)
                        self.assertIsNotNone(fd, 'a process whose stat did not parse was reported gone')
                    finally:
                        leaked = self.leaked(before)
                self.assertEqual(leaked, set(), 'the pidfd stayed open')
                fault = lifecycle.identity_fault(caught.exception, child.pid, start, 'probe')
                self.assertEqual((fault.step, fault.errno), ('process stat', None))
                self.assertIn('does not parse', fault.text)
                # Its callers: the restore keeps it registered unchecked, a registration is refused by name.
                m = lifecycle.Manifest.restore({}, {'processes': [{'pid': child.pid, 'start': start, 'role': 'm'}],
                                                    'protected': [], 'protected_paths': {}})
                self.assertIsNone(m.processes[0]['fd'])
                self.assertEqual(json.loads(json.dumps(m.processes[0]))['unchecked']['step'], 'process stat')
                with self.assertRaisesRegex(ValueError, f'process {child.pid} .*not checked: step=process stat'):
                    lifecycle.Manifest({}).register({'kind': 'process', 'pid': child.pid, 'start': start})
        self.assertIsNone(child.poll())

    def test_r654_a_scanned_member_whose_stat_does_not_parse_is_a_fault(self):
        # The scan reads a member's stat twice: for its start time (Tracked.add), then in pidfd_for after the open.
        for good, read in ((0, 'add'), (1, 'pidfd_for')):
            for label, body in self.MALFORMED.items():
                with self.subTest(read=read, stat=label):
                    case = _CleanupSweep(self.root, 'scan')
                    first, second = case.pids
                    with contextlib.ExitStack() as stack:
                        case.instrument(stack)
                        stack.enter_context(self.malformed_stat(first, body, good))
                        try:
                            faults = case.tracked.scan()
                            ended = case.tracked.all_ended()
                        finally:
                            case.fault = False
                            case.tracked.close()
                            case.manifest.close()
                    self.assertEqual([(fault.what, fault.step) for fault in faults],
                                     [(f'member {first} not held', 'process stat')])
                    self.assertIn('does not parse', case.tracked.unreadable)
                    self.assertEqual(list(case.tracked.rows), [second])
                    self.assertFalse(ended)
                    self.assertFalse(case.fds, 'pidfd leaked')


if __name__ == '__main__':
    unittest.main()

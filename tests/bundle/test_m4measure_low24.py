"""M4 low 24 (REQ-064): a failed read of cgroup.procs is not an empty cgroup.

FLAKE-64: cgroup_signal skips any OSError at open and lets os.read raise, so a cgroup removed between the open and
the read crashes --reap with ENODEV. T10S2B-R-613: subtree_pids treats every OSError as no members. The same silence
in the reap scan and the two envelope walks makes a live process look absent. GONE (ENOENT, ENODEV) is a removed
cgroup; any other error must be raised or reported.
"""
import ast
import errno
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
    """

    _NAMES = (
        'hoh-m4-prepare-low24fix3-first.scope',
        'hoh-m4-prepare-low24fix3-later.scope',
        'hoh-m4-prepare-low24fix3-last.scope',
    )
    _POS = {'first': 0, 'middle': 1, 'last': 2}
    _STEPS = (
        'directory open',
        'cgroup.events open',
        'cgroup.events read',
        'cgroup.kill open',
        'kill write',
        'cgroup.procs read',
    )
    _ERRNOS = (('EACCES', errno.EACCES), ('EIO', errno.EIO))
    _CONFIRMED = frozenset({
        'cgroup.events open', 'cgroup.events read', 'cgroup.kill open', 'kill write', 'cgroup.procs read',
    })

    def _oserr(self, eno, filename):
        if eno == errno.EACCES:
            return PermissionError(eno, os.strerror(eno), filename)
        return OSError(eno, os.strerror(eno), filename)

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

    def _fault(self, step, eno, fail_dir):
        """Persistent OS error at one step of the failing scope. Other scopes are untouched."""
        real_open, real_read, real_write, real_close = os.open, os.read, os.write, os.close
        fail_ino = fail_dir.stat().st_ino
        fail_path = os.fspath(fail_dir)
        fd_kind = {}
        events_of = {}
        parent = fail_dir.parent
        for name in self._NAMES:
            directory = parent / name
            if directory.is_dir():
                events_of[directory.stat().st_ino] = directory / 'cgroup.events'

        def opened(path, flags, mode=0o777, *, dir_fd=None):
            name = os.fspath(path)
            ino = os.fstat(dir_fd).st_ino if dir_fd is not None else None
            if step == 'directory open' and dir_fd is None and name == fail_path:
                raise self._oserr(eno, name)
            if step == 'cgroup.events open' and name == 'cgroup.events' and ino == fail_ino:
                raise self._oserr(eno, name)
            if step == 'cgroup.kill open' and name == 'cgroup.kill' and ino == fail_ino:
                raise self._oserr(eno, name)
            fd = real_open(path, flags, mode, dir_fd=dir_fd)
            if ino is not None and name in ('cgroup.events', 'cgroup.kill', 'cgroup.procs'):
                fd_kind[fd] = (ino, name)
            return fd

        def reading(fd, size):
            kind = fd_kind.get(fd)
            if kind is not None and kind[0] == fail_ino:
                if step == 'cgroup.events read' and kind[1] == 'cgroup.events':
                    raise self._oserr(eno, kind[1])
                if step == 'cgroup.procs read' and kind[1] == 'cgroup.procs':
                    raise self._oserr(eno, kind[1])
            return real_read(fd, size)

        def writing(fd, data):
            kind = fd_kind.get(fd)
            if kind is not None and step == 'kill write' and kind[0] == fail_ino and kind[1] == 'cgroup.kill':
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

    def _cleanup_cell(self, step, eno, position):
        names = self._NAMES
        index = self._POS[position]
        root, dirs = self._scopes(names)
        manifest = lifecycle.Manifest({})
        before = self._fds()
        raised = None
        proof = None
        patches = self._fault(step, eno, dirs[names[index]])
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
        blob = '' if proof is None else '\n'.join(str(item) for item in proof.get('problems', []))
        self.assertIsNone(
            raised,
            f'cleanup raised {type(raised).__name__}: {raised}; kills={kills}; problems={blob}')
        self.assertIsNotNone(proof)
        self.assertIs(proof['ok'], False, proof)
        failing = names[index]
        self._assert_reported(blob, failing, step, eno)
        for name in names:
            if name == failing:
                continue
            self.assertEqual(kills[name], '1', f'{name} did not get cgroup.kill; kills={kills}; problems={blob}')
        if step == 'directory open':
            self.assertEqual(kills[failing], '', kills)
        elif step in ('cgroup.events open', 'cgroup.events read', 'cgroup.procs read'):
            self.assertEqual(kills[failing], '1', kills)
        else:
            self.assertNotEqual(kills[failing], '1', kills)
        self.assertEqual(leaked, set(), 'a pidfd or directory fd stayed open')

    def test_dc_low24_cleanup_fault_matrix(self):
        # P1 and edge.py test_1 are the directory-open / EACCES / first row.
        for step in self._STEPS:
            for ename, eno in self._ERRNOS:
                for position in self._POS:
                    with self.subTest(entry='cleanup', step=step, errno=ename, position=position):
                        self._cleanup_cell(step, eno, position)

    def _reap_one(self, root, out, name, step, eno, fail_dir, opened):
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
        fault = self._fault(step, eno, fail_dir) if fail_dir is not None else ()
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
                rc = prepare_wrap.reap(out, lambda text: None, kill_grace=0)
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

    def _reap_cell(self, step, eno, position):
        names = self._NAMES
        index = self._POS[position]
        root, dirs = self._scopes(names)
        before = self._fds()
        opened = []
        results = {}
        try:
            for i, name in enumerate(names):
                out = root / f'out-{name}'
                out.mkdir()
                fault_dir = dirs[name] if i == index else None
                # The fault hook keys off the failing directory only. Other scopes pass step checks
                # because their inodes differ; pass step=None by using a hook that never matches.
                if fault_dir is None:
                    results[name] = self._reap_one(root, out, name, step, eno, None, opened)
                else:
                    results[name] = self._reap_one(root, out, name, step, eno, fault_dir, opened)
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
        self.assertIs(got['body'].get('ok'), False, got['body'])
        blob = json.dumps(got['body'])
        self._assert_reported(blob, failing, step, eno)
        self.assertIs(got['body'].get('recorded_gone'), False, got['body'])
        self.assertIn(str(got['leader']), blob, got['body'])
        if step in self._CONFIRMED:
            self.assertGreaterEqual(got['show'], 1, got)
            self.assertTrue(any(args[:1] == ['stop'] for args in got['stops']), got['stops'])
        else:
            self.assertEqual(got['stops'], [], got['stops'])
            self.assertGreaterEqual(got['show'], 1, 'show did not run after a directory-open fault')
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
        # P2 and edge.py test_6 are directory-open rows. Events rows are edge.py test_5.
        # recorded_gone is false while this process is the recorded leader (C3, R-351 / R-302).
        for step in self._STEPS:
            for ename, eno in self._ERRNOS:
                for position in self._POS:
                    with self.subTest(entry='reap', step=step, errno=ename, position=position):
                        self._reap_cell(step, eno, position)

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

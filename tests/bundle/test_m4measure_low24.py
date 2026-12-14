"""M4 low 24 (REQ-064): a failed read of cgroup.procs is not an empty cgroup.

FLAKE-64: cgroup_signal skips any OSError at open and lets os.read raise, so a cgroup removed between the open and
the read crashes --reap with ENODEV. T10S2B-R-613: subtree_pids treats every OSError as no members. The same silence
in the reap scan and the two envelope walks makes a live process look absent. GONE (ENOENT, ENODEV) is a removed
cgroup; any other error must be raised or reported.
"""
import ast
import errno
import os
import shutil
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


class Low24Fix1(Low24CgroupProcs):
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

    def _cgroup_state(self, root, open_hook=None, read_hook=None):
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
                return self._assert_no_raise(lambda: lifecycle.cgroup_state('/u.slice/a.scope', ident))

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
        text = '\n'.join((prepare_wrap.__doc__ or '', prepare_wrap.Wrap.reap.__doc__ or '',
                          prepare_wrap.reap.__doc__ or ''))
        self.assertIn('unbounded by design', text)
        self.assertIn('fail-closed', text)
        self.assertIn('self-healing', text)
        self.assertIn('cgroup is removed', text)

    def test_r153_scopes_does_not_import_the_errno_module(self):
        # GONE is lifecycle.PROCS_GONE. `import errno` no longer names anything in this module.
        tree = ast.parse((PKG / 'scopes.py').read_text())
        imported = [alias.name for node in tree.body if isinstance(node, ast.Import) for alias in node.names]
        self.assertNotIn('errno', imported)

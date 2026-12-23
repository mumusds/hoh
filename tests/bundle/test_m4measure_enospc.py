"""S2-D part 1 (S2D-R1, R2, R3, R4, R9). Component tests, not acceptance.

Judges take hand-written facts. A fill of the shared 64 MiB mount runs only when HOH_S2D_SLOT=1
(the recovery tests share that mount). Names are test_s2d_*: a test_064_NN name would mint a TEST row.
"""
import ast
import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
import sys
sys.path.insert(0, str(PKG))
import enospc  # noqa: E402
import enospc_round  # noqa: E402


def _pass_rotation():
    """One rotation of a seeded log: .1→.2, .2→.3, .3→.4, oldest `d` gone, nothing over 8 MiB."""
    seeded = {'host.log': 'live', 'host.log.1': 'a', 'host.log.2': 'b', 'host.log.3': 'c', 'host.log.4': 'd'}
    after = {
        'host.log': {'sha256': 'fresh', 'bytes': 100},
        'host.log.1': {'sha256': 'live-filled', 'bytes': enospc.SEGMENT_BYTES},
        'host.log.2': {'sha256': 'a', 'bytes': enospc.SEGMENT_BYTES},
        'host.log.3': {'sha256': 'b', 'bytes': enospc.SEGMENT_BYTES},
        'host.log.4': {'sha256': 'c', 'bytes': enospc.SEGMENT_BYTES},
    }
    return {'seeded': seeded, 'after': after, 'attempts_same': True, 'objects_same': True,
            'disk_full': False, 'healthz': 200}


def _exchange_script():
    """Low-space SendInput and the full-disk SendInput are 503; the send after space returns is 202."""
    seen = {'send': 0}

    def exchange(host, method, path, body):
        del host, method, path
        if body.get('kind') != 'SendInput':
            return {'status': 202, 'body': {}}
        seen['send'] += 1
        return {'status': 503 if seen['send'] < 3 else 202, 'body': {}}

    return exchange


def _low(send=503, pause=202, cancel=202, **flags):
    facts = {'send': {'status': send}, 'pause': {'status': pause}, 'cancel': {'status': cancel},
             'command_row': False, 'input_row': False, 'input_accepted': False, 'public_message': False}
    facts.update(flags)
    return facts


class Facility(unittest.TestCase):
    def test_s2d_missing_facility_is_fail_not_skipped(self):
        with self.assertRaises(enospc.FacilityMissing) as cm:
            enospc.validate({})
        self.assertIn('FACILITY_MISSING', str(cm.exception))
        self.assertNotIn('SKIPPED', str(cm.exception))

    def test_s2d_facility_requires_ext4_mountinfo_owner_and_image(self):
        with tempfile.TemporaryDirectory(prefix='t10s2d1-fac-') as d:
            d = Path(d)
            mount = d / 'mnt'
            mount.mkdir()
            image = d / 'enospc.img'
            image.write_bytes(b'image')
            other = d / 'other.img'
            other.write_bytes(b'other')
            canon = os.path.realpath(mount)
            uid = os.stat(canon).st_uid
            record = {'mount': str(mount), 'image': str(image), 'fstype': 'ext4'}
            with self.assertRaises(enospc.FacilityMissing) as cm:
                enospc.validate(record, mountinfo='', owner_uid=uid)
            self.assertIn('FACILITY_MISSING', str(cm.exception))
            tmpfs = f'1 2 0:1 / {canon} rw - tmpfs tmpfs rw\n'
            with self.assertRaises(enospc.FacilityMissing) as cm:
                enospc.validate(record, mountinfo=tmpfs, owner_uid=uid)
            self.assertIn('tmpfs', str(cm.exception))
            ext4 = f'1 2 7:0 / {canon} rw - ext4 {image} rw\n'
            with self.assertRaises(enospc.FacilityMissing) as cm:
                enospc.validate(record, mountinfo=ext4, owner_uid=uid + 1)
            self.assertIn('FACILITY_MISSING', str(cm.exception))
            bad_image = dict(record, image=str(other))
            # The mount line names `image`; a record of a different file is not that image.
            ext4_other = f'1 2 7:0 / {canon} rw - ext4 {other} rw\n'
            with self.assertRaises(enospc.FacilityMissing) as cm:
                enospc.validate(record, mountinfo=ext4_other, owner_uid=uid)
            self.assertIn('FACILITY_MISSING', str(cm.exception))
            got = enospc.validate(record, mountinfo=ext4, owner_uid=uid)
            self.assertEqual(got['fstype'], 'ext4')
            self.assertEqual(got['mount'], canon)
            self.assertEqual(got['image'], os.path.realpath(image))
            self.assertEqual(got['owner'], uid)
            self.assertEqual(got['image_bytes'], os.path.getsize(image))
            del bad_image

    def test_s2d_fill_refuses_any_other_path(self):
        with tempfile.TemporaryDirectory(prefix='t10s2d1-fill-') as d:
            d = Path(d)
            recorded = d / 'mnt'
            recorded.mkdir()
            other = d / 'other'
            other.mkdir()
            before = list(other.iterdir())
            # S2D1-L1: a cap of 4 KiB keeps this harmless when the guard is gone; the message tells the guard's
            # refusal, which comes before any create, from the cap's.
            with self.assertRaisesRegex(enospc.FacilityMissing, 'refuse to write'):
                enospc.fill_leaving(other, 0, recorded_mount=recorded, cap=4096)
            self.assertEqual(list(other.iterdir()), before)
            with self.assertRaisesRegex(enospc.FacilityMissing, 'refuse to write'):
                enospc.fill_to_enospc(other, recorded_mount=recorded, cap=4096)
            self.assertEqual(list(other.iterdir()), before)

    def test_s2d_fill_never_writes_more_than_its_cap(self):
        """S2D1-L1: a filesystem that never fills ends the fill at the cap, and no filler is left behind."""
        from unittest import mock
        real, wrote = open, []

        def counting(path, mode='r', *a, **kw):
            fh = real(path, mode, *a, **kw)
            if 'filler' not in str(path):
                return fh
            write = fh.write

            class Count:
                def __getattr__(self, name):
                    return getattr(fh, name)

                def write(self, data):
                    wrote.append(len(data))
                    return write(data)
            return Count()

        with tempfile.TemporaryDirectory(prefix='t10s2d1-cap-') as d:
            recorded = Path(d) / 'mnt'
            recorded.mkdir()
            for what, call in (
                    ('leaving', lambda cap: enospc.fill_leaving(recorded, 0, recorded_mount=recorded, cap=cap)),
                    ('enospc', lambda cap: enospc.fill_to_enospc(recorded, recorded_mount=recorded, cap=cap))):
                for cap in (0, 4096, (1 << 20) + 4096):
                    with self.subTest(what=what, cap=cap):
                        del wrote[:]
                        with mock.patch('enospc.open', side_effect=counting, create=True), \
                                mock.patch.object(enospc, 'available_bytes', return_value=1 << 40), \
                                self.assertRaisesRegex(enospc.FacilityMissing, 'cap'):
                            call(cap)
                        self.assertLessEqual(sum(wrote), cap)
                        self.assertEqual(list(recorded.iterdir()), [])

    def test_s2d_the_tail_append_is_inside_the_same_cap(self):
        """The first pass reports a full disk, the 4 KiB tail then never does: the cap ends it."""
        from unittest import mock
        with tempfile.TemporaryDirectory(prefix='t10s2d1-tail-') as d:
            recorded = Path(d) / 'mnt'
            recorded.mkdir()
            opened = []

            class Sink:
                def __init__(self, full):
                    self.full, self.wrote = full, 0

                def write(self, data):
                    if self.full:
                        raise OSError(28, 'No space left on device')
                    self.wrote += len(data)

                def flush(self):
                    pass

                def fileno(self):
                    return devnull.fileno()

                def close(self):
                    pass

            def opener(path, mode):
                opened.append(Sink(mode == 'wb'))
                return opened[-1]

            with open(os.devnull, 'wb') as devnull, mock.patch('enospc.open', side_effect=opener, create=True), \
                    mock.patch('enospc.os.fsync'), \
                    self.assertRaisesRegex(enospc.FacilityMissing, 'cap'):
                enospc.fill_to_enospc(recorded, recorded_mount=recorded, cap=1 << 20)
            self.assertEqual(sum(s.wrote for s in opened), 1 << 20)

    def test_s2d_the_cap_is_the_recorded_image_and_a_small_margin(self):
        self.assertEqual(enospc.fill_cap({'image_bytes': 64 << 20}), (64 << 20) + (1 << 20))

    def test_s2d_fill_accepts_enospc_on_flush_and_close(self):
        """ENOSPC from flush and close is the filesystem being full, not a failed fill."""
        from unittest import mock

        def space_error():
            return OSError(28, 'No space left on device')

        class Full:
            def __init__(self):
                self.writes = 0

            def write(self, data):
                self.writes += 1
                if self.writes > 1:
                    raise space_error()
                return len(data)

            def flush(self):
                raise space_error()

            def fileno(self):
                raise AssertionError('fsync after a full flush')

            def close(self):
                raise space_error()

        class CloseFull:
            def write(self, data):
                raise AssertionError('leave already satisfied')

            def flush(self):
                raise space_error()

            def fileno(self):
                raise AssertionError('fsync after a full flush')

            def close(self):
                raise space_error()

        with tempfile.TemporaryDirectory(prefix='t10s2d1-flush-') as d:
            recorded = Path(d) / 'mnt'
            recorded.mkdir()
            with mock.patch('enospc.open', return_value=Full()):
                got = enospc.fill_to_enospc(recorded, recorded_mount=recorded, cap=4 << 20)
            self.assertTrue(got['enospc'])
            self.assertTrue(got['path'].endswith('t10s2d1-filler-enospc.bin'))
            with mock.patch('enospc.open', return_value=CloseFull()):
                left = enospc.fill_leaving(recorded, 1 << 62, recorded_mount=recorded, cap=0)
            self.assertTrue(left['path'].endswith('t10s2d1-filler-leaving.bin'))

    def test_s2d_copy_refuses_a_dest_outside_the_mount(self):
        with tempfile.TemporaryDirectory(prefix='t10s2d1-copy-') as d:
            d = Path(d)
            source = d / 'src'
            source.mkdir()
            (source / 'a.txt').write_text('a')
            dest = d / 'dest'
            mount = d / 'mnt'
            mount.mkdir()
            with self.assertRaises(enospc.FacilityMissing):
                enospc.copy_under(source, dest, mount)
            self.assertFalse(dest.exists())

    def test_s2d_emptiness_rejects_a_leftover(self):
        got = enospc.judge_emptiness({'entries': ['leftover.bin']})
        self.assertEqual((got['status'], got['reason']), ('FAIL', 'MOUNT_NOT_EMPTY'))
        self.assertEqual(enospc.judge_emptiness({'entries': []})['status'], 'PASS')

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
        unknown = self._run_infra(['--not-a-flag'])
        self.assertEqual(unknown.returncode, 64)

    def test_s2d_disk_allows_a_recorded_ext4_loop_and_still_rejects_tmpfs(self):
        from unittest import mock
        from fixture import disk
        # on_disk refuses /tmp before the recorded-loop allowance, so this tree cannot live there.
        scratch = ROOT / '.hoh-dev' / 'self-tests' / 'm4t10' / 's2d1'
        scratch.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix='t10s2d1-disk-', dir=scratch) as d:
            d = Path(d)
            parent = d / 'parent'
            parent.mkdir()
            image = parent / 'clone.img'
            image.write_bytes(b'img')
            mount = d / 'mnt'
            mount.mkdir()
            (mount / 'child').mkdir()
            other = d / 'other'
            other.mkdir()
            infra = d / 'test-infra.json'
            infra.write_text(json.dumps({'m4': {'enospc_clone': {
                'image': str(image), 'mount': str(mount), 'fstype': 'ext4'}}}))
            mount_real = os.path.realpath(mount)
            parent_real = os.path.realpath(parent)
            other_real = os.path.realpath(other)

            def mount_of(path):
                real = os.path.realpath(path)
                if real == mount_real or real.startswith(mount_real + '/'):
                    return {'mount_point': mount_real, 'source': '/dev/loop9', 'fstype': 'ext4', 'device': '7:9'}
                if real == other_real or real.startswith(other_real + '/'):
                    return {'mount_point': other_real, 'source': '/dev/loop1', 'fstype': 'ext4', 'device': '7:1'}
                return {'mount_point': parent_real, 'source': '/dev/sda2', 'fstype': 'ext4', 'device': '8:2'}

            with mock.patch.object(disk, 'mount_of', side_effect=mount_of):
                try:
                    got = disk.on_disk(mount / 'child', parent, infra=infra)
                except disk.DiskError as exc:
                    self.fail(f'recorded ext4 loop was refused: {exc}')
                self.assertTrue(got.get('recorded_ext4_loop'))
                with self.assertRaises(disk.DiskError) as cm:
                    disk.on_disk(other, parent, infra=infra)
                self.assertIn('project disk', str(cm.exception))

            def as_tmpfs(path):
                del path
                return {'mount_point': mount_real, 'source': 'tmpfs', 'fstype': 'tmpfs', 'device': '0:99'}

            with mock.patch.object(disk, 'mount_of', side_effect=as_tmpfs):
                with self.assertRaises(disk.DiskError) as cm:
                    disk.on_disk(mount, parent, infra=infra)
                self.assertIn('tmpfs', str(cm.exception))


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

    def test_s2d_rotation_accepts_one_shift(self):
        got = enospc.judge_log_rotation(_pass_rotation())
        self.assertEqual(got['status'], 'PASS', got)

    def test_s2d_rotation_rejects_an_oversize_segment(self):
        facts = _pass_rotation()
        facts['after']['host.log.2'] = {'sha256': 'a', 'bytes': enospc.SEGMENT_BYTES + 1}
        got = enospc.judge_log_rotation(facts)
        self.assertEqual((got['status'], got['reason']), ('FAIL', 'SEGMENT_OVERSIZE'))

    def test_s2d_rotation_rejects_a_sixth_segment(self):
        facts = _pass_rotation()
        facts['after']['host.log.5'] = {'sha256': 'e', 'bytes': 10}
        got = enospc.judge_log_rotation(facts)
        self.assertEqual(got['status'], 'FAIL')
        self.assertIn('SEGMENT_COUNT', [f['code'] for f in got['failures']])

    def test_s2d_rotation_rejects_no_rotation(self):
        seeded = {'host.log': 'live', 'host.log.1': 'a', 'host.log.2': 'b', 'host.log.3': 'c', 'host.log.4': 'd'}
        after = {name: {'sha256': sha, 'bytes': 10} for name, sha in seeded.items()}
        got = enospc.judge_log_rotation({'seeded': seeded, 'after': after, 'attempts_same': True,
                                         'objects_same': True, 'disk_full': False, 'healthz': 200})
        self.assertEqual(got['status'], 'FAIL')
        self.assertIn('NO_ROTATION', [f['code'] for f in got['failures']])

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


class Reference(unittest.TestCase):
    def test_s2d_reference_accepts_an_unchanged_readback(self):
        facts = {'objects': [{'path': '.hoh/objects/aa/bb', 'expected': 'abc', 'actual': 'abc', 'missing': False}],
                 'digest_same': True, 'deletions': 0}
        self.assertEqual(enospc.judge_reference(facts)['status'], 'PASS')

    def test_s2d_reference_rejects_a_missing_or_changed_object(self):
        missing = {'objects': [{'path': '.hoh/objects/aa/bb', 'expected': 'abc', 'actual': None, 'missing': True}],
                   'digest_same': True, 'deletions': 0}
        got = enospc.judge_reference(missing)
        self.assertEqual((got['status'], got['reason']), ('FAIL', 'OBJECT_MISSING'))
        changed = {'objects': [{'path': '.hoh/objects/aa/bb', 'expected': 'abc', 'actual': 'def', 'missing': False}],
                   'digest_same': True, 'deletions': 0}
        got = enospc.judge_reference(changed)
        self.assertEqual((got['status'], got['reason']), ('FAIL', 'OBJECT_CHANGED'))

    def test_s2d_readback_compares_every_registered_object_hash(self):
        # The helper's readback walks every artifacts row against the object file (candidate_readback.fixture_fields).
        text = (PKG / 'candidate_readback.py').read_text()
        self.assertIn("by_path[path] != (sha, size)", text)
        self.assertIn("'missing'", text)
        self.assertIn("'mismatched'", text)


class LowSpace(unittest.TestCase):
    def test_s2d_low_space_rejects_a_202(self):
        got = enospc.judge_low_space(_low(send=202))
        self.assertEqual((got['status'], got['reason']), ('FAIL', 'LOW_SPACE_ACCEPTED'))

    def test_s2d_low_space_accepts_503_and_requires_pause_and_cancel(self):
        self.assertEqual(enospc.judge_low_space(_low())['status'], 'PASS')
        got = enospc.judge_low_space(_low(pause=503))
        self.assertEqual(got['status'], 'FAIL')
        self.assertIn('PAUSE_NOT_ACCEPTED', [f['code'] for f in got['failures']])

    def test_s2d_low_space_rejects_a_command_row_or_a_public_message(self):
        for key in ('command_row', 'input_row', 'input_accepted', 'public_message'):
            with self.subTest(key=key):
                self.assertEqual(enospc.judge_low_space(_low(**{key: True}))['status'], 'FAIL')


class Round(unittest.TestCase):
    def test_s2d_missing_clone_records_facility_missing_and_starts_no_host(self):
        with tempfile.TemporaryDirectory(prefix='t10s2d1-round-') as d:
            rec = enospc_round.finish(d, gate=False)
            on_disk = json.loads((Path(d) / 'm4/enospc/record.json').read_text())
            self.assertEqual(rec['status'], 'FAIL')
            self.assertEqual(rec['reason'], 'FACILITY_MISSING')
            self.assertFalse(rec['gate'])
            self.assertFalse(rec['host_started'])
            self.assertEqual(on_disk['status'], 'FAIL')
            self.assertEqual(on_disk['reason'], 'FACILITY_MISSING')
            self.assertFalse(on_disk['gate'])

    def test_s2d_round_record_is_not_a_gate(self):
        with tempfile.TemporaryDirectory(prefix='t10s2d1-gate-') as d:
            rec = enospc_round.finish(d, gate=True)
            self.assertFalse(rec['gate'])
            self.assertFalse(json.loads((Path(d) / 'm4/enospc/record.json').read_text())['gate'])

    def _spec(self, ledger, **over):
        spec = {
            'ledger': ledger, 'mount': '/recorded', 'source': '/fixture/project', 'dest': '/recorded/clone',
            'copy': lambda source, dest, mount: {'files': 1},
            'rebind': lambda dest: {'project_id': 'p'},
            'seed': lambda log_dir: {'files': 5},
            'launch': lambda dest: {'port': 9, 'token': 't'},
            'stop': lambda host: {'exit': 0},
            'exchange': _exchange_script(),
            'fill_leaving': lambda mount, leave: {'path': 'filler'},
            'fill_to_enospc': lambda mount: {'enospc': True},
            'delete_filler': lambda: None,
            'delete_clone': lambda: None,
            'read_hashes': lambda host, dest: {'same': True},
            'readback': lambda dest: {'objects': [], 'digest_same': True, 'deletions': 0},
            'healthz': lambda host: 200,
            'segments': lambda dest: _pass_rotation(),
            'min_free': enospc.MIN_FREE,
            'run_id': 'run-1', 'revision': 1,
        }
        spec.update(over)
        return spec

    def test_s2d_round_writes_the_record_when_a_step_fails(self):
        class Ledger:
            def __init__(self):
                self.closed = False
                self.stops = []

            def register(self, kind, identity, *, stop, ended, **kw):
                del identity, ended, kw
                self.stops.append(stop)
                return kind

            def close(self):
                self.closed = True
                for stop in reversed(self.stops):
                    stop()
                return []

        ledger = Ledger()

        def copy(source, dest, mount):
            del source, dest, mount
            raise OSError('copy failed')

        rec = enospc_round.execute(self._spec(ledger, copy=copy))
        self.assertEqual(rec['status'], 'FAIL')
        self.assertTrue(ledger.closed)
        self.assertFalse(rec['gate'])

    def test_s2d_duties_are_registered_before_their_resource_starts(self):
        events = []

        class Ledger:
            def register(self, kind, identity, *, stop, ended, **kw):
                del identity, stop, ended, kw
                events.append(('register', kind))
                return kind

            def close(self):
                events.append(('close',))
                return []

        def launch(dest):
            del dest
            events.append(('start', 'host'))
            return {'port': 9, 'token': 't'}

        def copy(source, dest, mount):
            del source, dest, mount
            events.append(('start', 'copy'))
            return {'files': 1}

        def fill(mount, leave):
            del mount, leave
            events.append(('start', 'filler'))
            return {'path': 'filler'}

        rec = enospc_round.execute(self._spec(Ledger(), launch=launch, copy=copy, fill_leaving=fill))
        self.assertEqual(rec['status'], 'PASS', rec)
        self.assertIn(('register', 'clone'), events)
        self.assertIn(('start', 'copy'), events)
        self.assertLess(events.index(('register', 'clone')), events.index(('start', 'copy')))
        self.assertLess(events.index(('register', 'host')), events.index(('start', 'host')))
        self.assertLess(events.index(('register', 'filler')), events.index(('start', 'filler')))

    def test_s2d_round_fails_a_202_under_low_space(self):
        class Ledger:
            def register(self, kind, identity, *, stop, ended, **kw):
                del kind, identity, stop, ended, kw
                return None

            def close(self):
                return []

        def exchange(host, method, path, body):
            del host, method, path
            return {'status': 202, 'body': {}}

        rec = enospc_round.execute(self._spec(Ledger(), exchange=exchange))
        self.assertEqual(rec['status'], 'FAIL')
        self.assertEqual(rec['reason'], 'LOW_SPACE_ACCEPTED')

    def test_s2d_round_hooks_after_scale_probe_and_does_not_gate(self):
        from unittest import mock
        import phases
        import scale_probe
        rec = {'phase': 'backfill', 'status': 'PASS', 'reason': None}
        said = []
        out = Path('/x/ev/m4/phases')
        with mock.patch.object(phases.collect, 'bound_json') as published, \
                mock.patch.object(scale_probe, 'finish_backfill') as finished, \
                mock.patch.object(enospc_round, 'finish', return_value={'status': 'FAIL', 'gate': False}) as hooked:
            phases._publish_phase(out, rec, said.append)
        finished.assert_called_once()
        hooked.assert_called_once()
        self.assertIs(hooked.call_args.kwargs.get('gate'), False)
        self.assertEqual(published.call_args.args[2]['status'], 'PASS')
        self.assertLess(
            (PKG / 'phases.py').read_text().find('finish_backfill'),
            (PKG / 'phases.py').read_text().find('enospc_round.finish'))
        hooked.reset_mock()
        with mock.patch.object(phases.collect, 'bound_json'), \
                mock.patch.object(scale_probe, 'finish_backfill'), \
                mock.patch.object(enospc_round, 'finish', side_effect=RuntimeError('boom')):
            phases._publish_phase(out, rec, said.append, before_stop=False)
        self.assertTrue(any('enospc' in line for line in said))
        hooked.reset_mock()
        with mock.patch.object(phases.collect, 'bound_json'), \
                mock.patch.object(scale_probe, 'finish_backfill'), \
                mock.patch.object(enospc_round, 'finish') as skipped:
            phases._publish_phase(out, rec, said.append, before_stop=True)
        skipped.assert_not_called()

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


class StepTimes(unittest.TestCase):
    def test_s2d_step_times_reject_a_record_without_a_step(self):
        steps = {name: 1.0 for name in enospc.PHASE_STEPS}
        self.assertEqual(enospc.judge_step_times({'steps_s': steps})['status'], 'PASS')
        del steps['readback']
        got = enospc.judge_step_times({'steps_s': steps})
        self.assertEqual((got['status'], got['reason']), ('FAIL', 'STEP_MISSING'))

    def test_s2d_backfill_record_names_each_serial_step(self):
        import backfill
        from unittest import mock
        with tempfile.TemporaryDirectory(prefix='t10s2d1-steps-') as d:
            project = Path(d) / 'project'
            (project / '.hoh').mkdir(parents=True)
            ident = (os.getpid(), '1', 'b')
            line = (f'ui.backfill.progress host_pid={ident[0]} host_start_time={ident[1]} boot_id={ident[2]} '
                    f'generation=1 indexed_through=1 target_watermark=1 index_ready=true\n')
            (project / '.hoh/host.log').write_text(
                f'ui.backfill.begin host_pid={ident[0]} host_start_time={ident[1]} boot_id={ident[2]} '
                f'generation=1 indexed_through=0 target_watermark=1 index_ready=false\n' + line)
            launch = backfill.Launch(client=lambda ledger: type('C', (), {'poll': lambda self: 0,
                                                                          'result': lambda self: (0, '')})(),
                                    unit=lambda pid: {'MainPID': str(pid)}, stop=lambda: {'exit': 0})
            ready = {'identity': ident, 'host': {}, 'ready_mono': backfill.mono()}
            with mock.patch.object(backfill, 'wait_ready', return_value=ready):
                rec = backfill.subcase('backfill-normal', project, launch, kill_it=False, out=None,
                                       deadline=backfill.deadline_now() + 5)
            self.assertIn('steps_s', rec)
            for name in enospc.CLONE_STEPS:
                self.assertIn(name, rec['steps_s'], name)
            for name in ('first_ready', 'index', 'client', 'stop'):
                self.assertIsInstance(rec['steps_s'][name], (int, float), name)

    def test_s2d_phase_record_names_install_integrity_and_readback(self):
        import collect
        import backfill
        import types
        from unittest import mock
        with tempfile.TemporaryDirectory(prefix='t10s2d1-phase-') as raw:
            ev = Path(raw)
            env = mock.patch.dict(os.environ, {k: v for k, v in os.environ.items() if k != 'HOH_M4_EXEC_ID'}, clear=True)
            env.start()
            self.addCleanup(env.stop)
            collect.begin(ev)
            (ev / 'm4/fixture').mkdir(parents=True)

            def put(rel, data):
                p = ev / rel
                p.write_text(json.dumps(data))
                return {'path': rel, 'sha256': collect.sha256_file(p)}

            clones = [{'name': n, 'root': str(ev / 'clones' / n)} for n in ('backfill-normal', 'backfill-kill')]
            record = put('m4/fixture/record.json', {'record': {'status': 'PASS', 'clones': clones}})
            manifest = put('m4/fixture/manifest.json', {'readback': {'iterations': [['run-1', 1, 'c', 'repair', 1, 2, 'i']],
                                                                    'max_seq': 2}})
            collect.bound_json(ev, ev / 'm4/fixture.json', {'fixture': {'record': record, 'manifest': manifest,
                                                                        'root': '/prepared/fixture-root'}})
            collect.bound_json(ev, ev / 'm4/builds.json', {'builds': {
                'helper': {'binary': str(ev / 'no-helper')},
                'candidate': {'binaries': {'hoh': {'path': str(ev / 'no-hoh')}}}}})
            (ev / 'm4/fixture/ranges.txt').write_text('0 2\n')

            class Service:
                def __init__(self, parent, exec_id, hoh, projects, trace2_for=None):
                    del exec_id, hoh, projects, trace2_for
                    self.records = {'fake': True}
                    self.p = types.SimpleNamespace(root=Path(parent) / 't10s2d1-fake-private-root')
                    self.trace2 = None

                def start(self):
                    return None

                def launch(self, name, project, run):
                    return ('launch', name, str(project), run)

            def sub(name, project, launch, **kw):
                del project, launch, kw
                return {'clone': name, 'status': 'PASS', 'reason': None, 'failures': [], 'index': {'digest': 'd'},
                        'host_down': True, 'resources_ended': True,
                        'steps_s': {'integrity': 1.5, 'readback': 2.25}}

            with mock.patch.dict(sys.modules, {'private': types.SimpleNamespace(Backfill=Service)}), \
                    mock.patch.object(backfill, 'subcase', side_effect=sub):
                self.assertEqual(backfill.release_phase(ev, 500, lambda text: None), 0)
            summary = collect.read_bound(ev, ev / 'm4/backfill/phase.json')['backfill_phase']
            self.assertIn('steps_s', summary)
            self.assertIsInstance(summary['steps_s']['install'], (int, float))
            self.assertGreaterEqual(summary['steps_s']['install'], 0)
            self.assertEqual(summary['steps_s']['integrity'], 3.0)
            self.assertEqual(summary['steps_s']['readback'], 4.5)


class SlotFill(unittest.TestCase):
    def test_s2d_recorded_mount_fill_proves_empty(self):
        if os.environ.get('HOH_S2D_SLOT') != '1':
            self.skipTest('slot session only')
        infra = ROOT / '.hoh-dev' / 'test-infra.json'
        record = enospc.load_record(infra, key='enospc')
        info = enospc.validate(record)
        mount = Path(info['mount'])
        before = sorted(os.listdir(mount))
        slot = mount / f't10s2d1-{os.getpid()}'
        try:
            slot.mkdir()
            leaving = enospc.fill_leaving(slot, 8 << 20, recorded_mount=mount, cap=enospc.fill_cap(info))
            self.assertLessEqual(enospc.available_bytes(slot), 8 << 20)
            os.remove(leaving['path'])
            filled = enospc.fill_to_enospc(slot, recorded_mount=mount, cap=enospc.fill_cap(info))
            probe = slot / 't10s2d1-probe.bin'
            with self.assertRaises(OSError) as cm:
                with open(probe, 'wb') as fh:
                    fh.write(b'x' * 4096)
            self.assertIn(cm.exception.errno, (28, 122))
            os.remove(filled['path'])
        finally:
            if slot.exists():
                shutil.rmtree(slot)
            self.assertEqual(sorted(os.listdir(mount)), before)
            self.assertFalse(slot.exists())


if __name__ == '__main__':
    unittest.main()

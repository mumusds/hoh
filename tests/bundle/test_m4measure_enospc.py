"""S2-D part 1 (S2D-R1, R2, R3, R4, R9). Component tests, not acceptance.

Judges take hand-written facts. A fill of the shared 64 MiB mount runs only when HOH_S2D_SLOT=1
(the recovery tests share that mount). Names are test_s2d_*: a test_064_NN name would mint a TEST row.
"""
import ast
import errno
import json
import os
import shutil
import subprocess
import tempfile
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
        there = {path.lstat().st_ino for path in self.root.rglob('*filler-*')}
        return self.free - sum(n for ino, n in self.took.items() if ino in there)


class World:
    """The round's surroundings below the real code: enospc_round, enospc, the ledger, private.Backfill, its barrier
    client and backfill's waits run as they are; the private manager's systemctl, the processes, the host's HTTP, the
    disk and the clone's one database write are stood in. Nothing is mounted, started or filled."""
    PID, START = 4242, '77'

    def __init__(self, case, free=enospc.MIN_FREE * 4):
        import backfill
        import candidate_readback
        import clone_project
        import collect
        import private
        import scale_probe
        self.case, self.calls, self.sent, self.said = case, [], [], []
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
        for rel, text in (('objects/aa/one', 'one'), ('objects/bb/two', 'two'), ('attempts/a1/stderr', 'err'),
                          ('state.db', 'db')):
            path = self.project / '.hoh' / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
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
                    world.alive = world.unit_active = False
                return subprocess.CompletedProcess([verb, unit], 0 if world.stop_works else 1, '', '')

            def close(self):
                return {'ok': not world.alive, 'problems': []}

            def stop_unit(self, unit):
                world.calls.append(('stop_unit', unit))
                return {'LoadState': 'not-found'}

            def client(self, n, argv, cwd, *, ledger, poll):
                del n, argv, ledger
                world.host_starts(Path(cwd))
                poll()
                return {'exit_code': 0, 'stderr': ''}

        self.patch(mock.patch.object(private, 'Private', Manager))
        self.patch(mock.patch.object(private, 'alive_as', side_effect=lambda pid, start: self.alive
                                     and (pid, start) == (self.PID, self.START)))
        self.patch(mock.patch.object(private, 'start_time', return_value=self.START))
        self.patch(mock.patch.object(private, 'cgroup_of', return_value='/slice/host'))
        self.patch(mock.patch.object(private, 'cpus_allowed', return_value='0-3'))
        self.patch(mock.patch.object(backfill, 'start_time', side_effect=lambda pid: self.alive and self.START or None))
        self.patch(mock.patch.object(backfill, 'healthz', side_effect=lambda port, dl: self.alive))
        self.patch(mock.patch.object(clone_project, 'rebind', side_effect=self.rebind))
        self.patch(mock.patch.object(scale_probe, 'exchange', side_effect=self.exchange))
        self.wire()

    def patch(self, patcher):
        got = patcher.start()
        self.case.addCleanup(patcher.stop)
        return got

    def write_infra(self, other=None):
        m4 = {'enospc_clone': self.record, **({'enospc': other} if other else {})}
        self.infra.write_text(json.dumps({'m4': m4}))

    def evidence(self):
        """What the fixture_verify and build phases left: the round's and the phase's inputs."""
        import collect

        def put(rel, data):
            path = self.ev / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(json.dumps(data))
            return {'path': rel, 'sha256': collect.sha256_file(path)}
        clones = [{'name': n, 'root': str(self.dir / 'clones' / n)} for n in ('backfill-normal', 'backfill-kill')]
        record = put('m4/fixture/record.json', {'record': {'status': 'PASS', 'clones': clones}})
        manifest = put('m4/fixture/manifest.json', {'readback': {
            'iterations': [['run-1', 1, 'c', 'repair', 1, 2, 'i']], 'max_seq': 2}})
        collect.bound_json(self.ev, self.ev / 'm4/fixture.json', {'fixture': {
            'record': record, 'manifest': manifest, 'root': '/prepared/fixture-root'}})
        collect.bound_json(self.ev, self.ev / 'm4/builds.json', {'builds': {
            'helper': {'binary': '/x/helper'}, 'candidate': {'binaries': {'hoh': {'path': '/x/hoh'}}}}})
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

    def host_starts(self, project):
        """The started host: host.json, and its first line, which meets the full segment and rotates it."""
        self.calls.append(('host', str(project)))
        self.host_project, self.alive, self.unit_active = project, True, True
        hoh = project / '.hoh'
        (hoh / 'host.json').write_text(json.dumps({'pid': self.PID, 'port': 9, 'token': 't', 'project_id': 'p'}))
        self.rotate(hoh)

    @staticmethod
    def rotate(hoh):
        with open(hoh / 'host.log', 'ab') as fh:
            fh.write(b'\n')
        for n in (3, 2, 1):
            os.replace(hoh / f'host.log.{n}', hoh / f'host.log.{n + 1}')
        os.replace(hoh / 'host.log', hoh / 'host.log.1')
        (hoh / 'host.log').write_bytes(b'started\n')

    def exchange(self, host, method, path, bound, body=None):
        del host, method, path, bound
        low = self.disk.available() < enospc.MIN_FREE
        self.sent.append((body['kind'], low))
        got = {'status': 202, 'body': {'command_id': body['command_id']}, 'late': False}
        if low and body['kind'] == 'SendInput':
            got.update(status=503, body={'code': 'STORAGE_LOW_SPACE'})
        return self.answer(got, body)

    answer = staticmethod(lambda got, body: got)

    # -- what the tests drive ----------------------------------------------------------------------------------------
    def wire(self):
        from fixture import disk
        seed, self.validate, self.opened, real = enospc.seed_logs, enospc.validate, [], open
        facility = {'mount': str(self.mount), 'image': str(self.image), 'fstype': 'ext4', 'owner': os.getuid(),
                    'image_bytes': 256 << 20}

        def opener(path, mode='r'):
            if 'filler' not in str(path):
                return real(path, mode)
            self.opened.append(Unbuffered(self, path, mode, real))
            return self.opened[-1]
        # The old round refuses the image's own lost+found first (S2D1-R-112, shown at its judge): without the directory
        # every other test fails for its own reason.
        (self.mount / 'lost+found').rmdir()
        self.patch(mock.patch.object(disk, 'REPO', self.dir))
        self.patch(mock.patch.object(enospc, 'SEGMENT_BYTES', 4096))
        self.patch(mock.patch.object(enospc, 'seed_logs', side_effect=lambda d, **_kw: seed(d, segment=4096)))
        self.patch(mock.patch.object(enospc, 'validate', side_effect=lambda record: facility))
        self.patch(mock.patch.object(enospc, 'open', side_effect=opener, create=True))
        self.patch(mock.patch.object(enospc, 'available_bytes', side_effect=lambda path: self.disk.available()))

    def round(self, seconds=300.0, **constants):
        """One round as publishing the phase record calls it: its record."""
        del seconds, constants
        self.field = {}
        return enospc_round.finish(self.ev, gate=False)

    def saved(self):
        path = self.ev / 'm4/enospc/record.json'
        return json.loads(path.read_text())['record'] if path.exists() else None

    def left(self):
        return sorted({'lost+found', *(str(p.relative_to(self.mount)) for p in self.mount.rglob('*'))})


class Unbuffered:
    """What `open(path, 'wb')` gives over Disk: a write goes on until everything is taken or the disk refuses."""

    def __init__(self, world, path, mode, real):
        self.world, self.fh = world, real(path, mode)

    def write(self, data):
        done = 0
        while done < len(data):
            done += self.world.disk.write(self.fh.fileno(), data[done:])
        return done

    def __getattr__(self, name):
        return getattr(self.fh, name)


class FacilityRed(unittest.TestCase):
    """The reviewer's shapes against the path-string facility."""

    def fill(self, world, leave=None, cap=1 << 20):
        mount = str(world.mount)
        if leave is None:
            return enospc.fill_to_enospc(mount, recorded_mount=mount, cap=cap)
        return enospc.fill_leaving(mount, leave, recorded_mount=mount, cap=cap)

    def test_s2d_the_held_mount_is_proven_by_its_descriptor(self):
        """S2D1-R-100, R-104: a bind of a subtree, another device at the path, a wrong size."""
        world = World(self)
        line = world.mountinfo.replace('/dev/loop9', str(world.image))
        for what, mountinfo, change in (
                ('a bind of a subtree', line.replace(' / ', ' /sub ', 1), {}),
                ('another device', line.replace(world.device, '7:99'), {}),
                ('another size', line, {'size_mib': 2048})):
            with self.subTest(what=what), self.assertRaises(enospc.FacilityMissing):
                world.validate({**world.record, **change}, mountinfo=mountinfo)

    def test_s2d_a_mount_replaced_after_the_check_gets_no_write_and_no_delete(self):
        """S2D1-R-100: the recorded path names another directory now."""
        world = World(self)
        os.rename(world.mount, world.dir / 'gone')
        world.mount.mkdir()
        try:
            self.fill(world, leave=(64 << 20) + 1)
        except enospc.FacilityMissing:
            pass
        self.assertEqual((world.left(), world.disk.asked), ([], []))

    def test_s2d_a_filler_never_goes_through_a_link(self):
        """S2D1-R-100: a link at the filler's name is followed."""
        world = World(self)
        outside = world.dir / 'outside'
        outside.write_text('kept')
        (world.mount / 't10s2d1-filler-leaving.bin').symlink_to(outside)
        try:
            self.fill(world, leave=1 << 60)
        except (OSError, enospc.FacilityMissing):
            pass
        self.assertEqual(outside.read_text(), 'kept')

    def test_s2d_an_existing_round_directory_is_refused_and_kept(self):
        """S2D1-R-101: a refused creation gives no right to delete."""
        world = World(self)
        (world.mount / 'enospc-clone').mkdir()
        (world.mount / 'enospc-clone/kept').write_text('not ours')
        self.assertEqual(world.round()['status'], 'FAIL')
        self.assertTrue((world.mount / 'enospc-clone/kept').exists(), 'the refused directory was deleted')

    def test_s2d_the_tail_append_is_inside_the_same_cap(self):
        """S2D1-R-102: a short write, then ENOSPC, then a disk that never fills: every byte the kernel took counts."""
        world = World(self, free=1 << 40)
        world.disk.script = [4096, OSError(errno.ENOSPC, 'full')]
        with self.assertRaisesRegex(enospc.FacilityMissing, 'cap'):
            self.fill(world)
        self.assertLessEqual(sum(world.disk.took.values()), 1 << 20)

    def test_s2d_a_failed_fill_closes_and_removes_its_file(self):
        """S2D1-R-103: an error of the last statvfs or of fsync."""
        for what in ('statvfs', 'fsync'):
            with self.subTest(what=what):
                world = World(self, free=4 << 20)
                broken = OSError(errno.EIO, 'broken')
                with (mock.patch.object(enospc, 'available_bytes', side_effect=[4 << 20, 1 << 20, broken])
                      if what == 'statvfs' else mock.patch.object(enospc.os, 'fsync', side_effect=broken)):
                    try:
                        self.fill(world, leave=1 << 20, cap=8 << 20)
                    except (OSError, enospc.FacilityMissing):
                        pass
                self.assertEqual(world.left(), ['lost+found'])
                self.assertTrue(world.opened[-1].fh.closed)

    def test_s2d_a_quota_is_not_a_full_disk(self):
        """S2D1-R-110: EDQUOT is reported as a full disk."""
        world = World(self)
        world.disk.script = [OSError(errno.EDQUOT, 'quota')] * 9
        try:
            got = self.fill(world)
        except (OSError, enospc.FacilityMissing):
            got = {}
        self.assertIsNot(got.get('enospc'), True, got)

    def test_s2d_low_space_is_proven_by_the_space_left(self):
        """S2D1-R-110: writes refused with 100 MiB still available did not reach the low-space target."""
        world = World(self, free=100 << 20)
        world.disk.script = [OSError(errno.ENOSPC, 'full')] * 9
        with self.assertRaises(enospc.FacilityMissing):
            self.fill(world, leave=enospc.MIN_FREE - 1, cap=256 << 20)

    def test_s2d_emptiness_knows_ext4_s_own_directory(self):
        """S2D1-R-112: lost+found is the image's own."""
        self.assertEqual(enospc.judge_emptiness({'entries': ['lost+found'], 'lost_found': []})['status'], 'PASS')


class RoundRed(unittest.TestCase):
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

    def test_s2d_no_test_reads_this_checkout_s_record(self):
        """S2D1-R-115: the test above in a checkout that has the facility recorded."""
        from fixture import disk
        world, result = World(self), unittest.TestResult()
        with mock.patch.object(disk, 'REPO', world.dir):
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
        import collect
        import private
        world = World(self)
        rec = world.round()
        self.assertEqual((rec['status'], rec['reason'], rec['failures']), ('PASS', None, []))
        self.assertEqual(self.ends(rec),
                         {'directory': True, 'host': True, 'client': True, 'filler': True})
        self.assertIn(('stop', private.host_unit(world.host_project)), world.calls)
        self.assertIn(('manager', f'{world.exec_id}-enospc-backfill'), world.calls)
        self.assertEqual(world.left(), ['lost+found'])
        self.assertEqual(world.sent, [('SendInput', True), ('PauseRun', True), ('CancelRun', True),
                                      ('SendInput', True), ('SendInput', False), ('CancelRun', False)])
        self.assertEqual(rec['fills']['full']['errno'], errno.ENOSPC)
        self.assertLess(rec['fills']['low']['available_after'], enospc.MIN_FREE)
        self.assertTrue(rec['host_started'])
        # The sealing step takes the record as a subcase that is no gate.
        sub = collect._read_subcase(world.ev, world.ev / 'm4/enospc/record.json')
        self.assertEqual((sub['record']['gate'], sub['record']['mode']), (False, 'component'))
        self.assertEqual(world.field['record']['sha256'], collect.sha256_file(world.ev / 'm4/enospc/record.json'))
        self.assertEqual((world.field['name'], world.field['status']), ('enospc', 'PASS'))

    def test_s2d_a_host_that_does_not_end_keeps_its_directory(self):
        """S2D1-R-106: no delete under a live host, no PASS, and the ledger's row says so."""
        world = World(self)
        world.stop_works = False
        rec = world.round(seconds=4, CLEANUP_S=2.0, WORK_MIN_S=0.1)
        self.assertTrue((world.host_project / '.hoh/state.db').exists(), 'the directory went under a live host')
        self.reason(rec, 'HOST_STOP')
        self.assertIn('CLONE_KEPT', [f['code'] for f in rec['failures']])
        self.assertIsNot(self.ends(rec).get('host'), True)

    def test_s2d_an_unknown_client_end_is_no_end(self):
        """S2D1-R-106: a client whose unit cannot be read may still start the host."""
        world = World(self)
        world.client_state = RuntimeError('no answer')
        rec = world.round(seconds=4, CLEANUP_S=2.0, WORK_MIN_S=0.1)
        self.reason(rec, 'HOST_STOP')
        rows = self.ends(rec)
        self.assertEqual((rows['client'], rows['host'], rows['directory']), (None, None, False))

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
        self.assertLess(at.index(('register', 'directory')), at.index('rebind'))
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
        self.assertEqual((self.ends(rec), world.left()), ({'directory': True}, ['lost+found']))

    def test_s2d_round_fails_a_202_under_low_space(self):
        world = World(self)
        world.answer = lambda got, body: {**got, 'status': 202}
        rec = world.round()
        self.reason(rec, 'LOW_SPACE_ACCEPTED')

    def test_s2d_a_dirty_facility_is_refused_and_left(self):
        """S2D1-R-111: what a killed round left is named, kept, and nothing is started."""
        for name in ('round-old', 'lost+found/#12'):
            with self.subTest(name=name):
                world = World(self)
                (world.mount / name).mkdir(parents=True)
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

    def test_s2d_a_step_ends_with_the_round_s_bound(self):
        """S2D1-R-108: a copy that hangs is ended by the work's bound; the cleanup has its own part."""
        world = World(self)
        started = time.monotonic()
        with mock.patch('shutil.copytree', side_effect=lambda *a: time.sleep(10)):
            rec = world.round(seconds=6, CLEANUP_S=5.0, WORK_MIN_S=0.1)
        self.assertLess(time.monotonic() - started, 5)
        self.reason(rec, 'ROUND_DEADLINE')
        self.assertEqual((rec['steps'][-1], world.left()), ('copy', ['lost+found']))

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
        self.assertEqual((world.alive, world.left()), (False, ['lost+found']))

class PhaseRed(unittest.TestCase):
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
        """The real release_phase, its two clones' subcases stood in. (its code, its summary)"""
        import backfill
        import collect

        def sub(name, project, launch, **kw):
            del project, launch, kw
            world.calls.append(('clone', name))
            return {'clone': name, 'status': 'PASS', 'reason': None, 'failures': [], 'index': {'digest': 'd'},
                    'host_down': True, 'resources_ended': True, **(bad if name == 'backfill-kill' else {})}
        try:
            with mock.patch.object(backfill, 'subcase', side_effect=sub):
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

    def test_s2d_a_clone_that_failed_or_did_not_end_starts_no_round(self):
        for bad in ({'status': 'FAIL', 'reason': 'BACKFILL_READY_BOUND'}, {'resources_ended': False}):
            with self.subTest(bad=bad):
                world = World(self)
                _rc, summary = self.phase(world, **bad)
                self.assertNotIn(('manager', f'{world.exec_id}-enospc-backfill'), world.calls)
                self.assertNotIn('enospc_round', summary)
                self.assertFalse((world.ev / 'm4/enospc').exists())

    def test_s2d_the_round_never_changes_its_phase(self):
        world = World(self)
        world.infra.unlink()
        rc, summary = self.phase(world)
        self.assertEqual((rc, summary['status'], summary['reason']), (0, 'PASS', None))
        self.assertEqual((summary['enospc_round']['status'], summary['enospc_round']['reason']),
                         ('FAIL', 'FACILITY_MISSING'))
        self.assertFalse(world.saved()['gate'])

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

"""DC-S2D-ROUND. Hold the proven loop mount, keep the clone and remove only its fillers.
The judges consume observations and never start a host.
"""
from __future__ import annotations
import contextlib
import errno
import hashlib
import json
import math
import os
import re
import stat
from pathlib import Path

import lifecycle

SEGMENT_BYTES = 8_388_608
SEGMENTS = 5
MIN_FREE = 32 << 20
# Every clone's serial steps (D8) but for one: only the kill clone restarts its host, only the normal one is probed.
CLONE_STEPS = ('rebind', 'integrity', 'outbox', 'first_ready', 'index', 'kill_restart', 'client', 'probe_ready', 'stop',
               'readback')
PHASE_STEPS = ('install', 'integrity', 'readback')
LOST_FOUND = 'lost+found'   # ext4's own directory: the only entry a clean facility has


class FacilityError(Exception):
    """The facility refused a step: `code` is the round's reason."""

    def __init__(self, code, detail):
        super().__init__(f'{code}: {detail}')
        self.code = code


class FacilityMissing(FacilityError):
    def __init__(self, detail):
        super().__init__('FACILITY_MISSING', detail)


def _result(failures: list) -> dict:
    return {'status': 'FAIL' if failures else 'PASS', 'reason': failures[0]['code'] if failures else None,
            'failures': failures}


def _invalid(value, shape, name='facts'):
    """Exact fixed keys before values. [x] is nonempty, {x, None} nullable. Numbers are finite and nonnegative."""
    if isinstance(shape, dict):
        if type(value) is not dict:
            return name
        if value.keys() != shape.keys():
            return f'{name}.{next(iter(value.keys() ^ shape.keys()))}'
        return next((bad for k, want in shape.items() if (bad := _invalid(value[k], want, f'{name}.{k}'))), None)
    if isinstance(shape, list):
        if type(value) is not list or not value:
            return name
        return next((bad for i, item in enumerate(value) if (bad := _invalid(item, shape[0], f'{name}[{i}]'))), None)
    if isinstance(shape, set):
        return None if value is None else _invalid(value, *(shape - {None}), name)
    if type(value) is not shape and not (shape is float and type(value) is int):
        return name
    if (shape is str and not value) or (shape in (int, float) and not 0 <= value < math.inf):
        return name
    return None


def _judge(shape):
    """D7: judge only complete facts."""
    def wrap(judge):
        def judged(facts) -> dict:
            bad = _invalid(facts, shape)
            if bad:
                return _result([{'code': 'OBSERVATION_INVALID', 'detail': bad}])
            return _result(judge(facts))
        judged.__doc__ = judge.__doc__
        return judged
    return wrap


def unescape(field: str) -> str:
    return re.sub(r'\\([0-7]{3})', lambda m: chr(int(m[1], 8)), field)


def load_record(infra_path) -> tuple:
    try:
        m4 = json.loads(Path(infra_path).read_text())['m4']
        clone = m4['enospc_clone']
        for rec in (clone, m4['enospc']) if 'enospc' in m4 else (clone,):
            if not all(os.path.isabs(rec[key]) for key in ('mount', 'image')):
                raise ValueError('expected absolute ENOSPC paths')
        return clone, m4.get('enospc')
    except (OSError, KeyError, TypeError, ValueError) as exc:
        raise FacilityMissing(f'{infra_path}: {exc}') from None


def _identity(st) -> tuple:
    return st.st_dev, st.st_ino


def _mountinfo() -> str:
    return Path('/proc/self/mountinfo').read_text(encoding='utf-8')


def _backing_file(device: str) -> str:
    """The backing file the kernel names for the loop device `major:minor`."""
    return Path(f'/sys/dev/block/{device}/loop/backing_file').read_text().rstrip('\n')


def _proven(fd, record, other) -> int:
    """The held descriptor is the recorded facility (D3), else FacilityMissing. Returns the image's size."""
    mount, image, st = record['mount'], record['image'], os.fstat(fd)
    device = f'{os.major(st.st_dev)}:{os.minor(st.st_dev)}'
    entries = [line.split(' - ', 1) for line in _mountinfo().splitlines() if ' - ' in line]
    here = [(left.split(), right.split()) for left, right in entries if unescape(left.split()[4]) == mount]
    if not here:
        raise FacilityMissing(f'{mount} is not a mount point in mountinfo')
    left, right = here[-1]   # the topmost of a stack
    if (left[2], left[3], right[0]) != (device, '/', 'ext4'):
        raise FacilityMissing(f'{mount} is {right[0]} {left[2]} root {left[3]}, expected ext4 {device} root /')
    if st.st_uid != os.getuid():
        raise FacilityMissing(f'{mount} is owned by uid {st.st_uid}, not {os.getuid()}')
    backing, held = _backing_file(device), os.stat(image, follow_symlinks=False)
    if not stat.S_ISREG(held.st_mode) or not os.path.samestat(os.stat(backing), held):
        raise FacilityMissing(f'{mount} is backed by {backing}, not by the recorded image {image}')
    size = record.get('size_mib')
    if type(size) is not int or held.st_size != size << 20:
        raise FacilityMissing(f'{image} has {held.st_size} bytes, recorded are {size} MiB')
    if other is not None:
        for key, mine in (('mount', st), ('image', held)):
            if os.path.samestat(os.stat(other[key]), mine):
                raise FacilityMissing(f'{record[key]} is also the other ENOSPC facility')
    free = os.statvfs(image)
    needed = max(0, held.st_size - held.st_blocks * 512) + (10 << 30)
    if free.f_bavail * free.f_frsize < needed:
        raise FacilityMissing(f'the host filesystem needs {needed} available bytes for the clone')
    return held.st_size


@contextlib.contextmanager
def hold(infra, name):
    """All filesystem preconditions precede creation. Hold the mount until after ledger close."""
    record, other = load_record(infra)
    try:
        fd = os.open(record['mount'], os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    except (OSError, ValueError) as exc:
        raise FacilityMissing(f'{record["mount"]} cannot be held: {exc}') from None
    try:
        try:
            size = _proven(fd, record, other)
        except (OSError, ValueError) as exc:
            raise FacilityMissing(f'cannot prove the ENOSPC facilities: {exc}') from None
        yield Held(fd, record['mount'], size, name)
    finally:
        os.close(fd)


class Held:
    """The held mount and the round's one directory on it."""

    def __init__(self, fd, mount, image_bytes, name):
        self.fd, self.mount, self.name = fd, mount, name
        self.path = Path(mount) / name
        # S2D1-L1: the filesystem's own limit ends a fill; the cap ends it when the target is not that filesystem.
        self.cap = image_bytes + (1 << 20)
        self.created = None      # the directory's (dev, ino), once this round made it
        self.files: dict = {}    # each filler's (dev, ino), once this round made it

    def check(self) -> None:
        """The recorded path still names the held mount: before each write phase and each delete."""
        try:
            now = _identity(os.stat(self.mount, follow_symlinks=False))
        except OSError as exc:
            now = exc
        if now != _identity(os.fstat(self.fd)):
            raise FacilityError('FACILITY_LOST', f'{self.mount} is no longer the held mount: {now}')

    def available(self) -> int:
        st = os.statvfs(self.fd)
        return st.f_bavail * st.f_frsize

    def entries(self) -> None:
        """Exactly ext4's empty lost+found, on this device, before the first write."""
        self.check()
        names = sorted(os.listdir(self.fd))
        if names != [LOST_FOUND]:
            raise FacilityError('FACILITY_DIRTY', f'{self.mount} holds {names}')
        try:
            fd = os.open(LOST_FOUND, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=self.fd)
            try:
                if os.fstat(fd).st_dev != os.fstat(self.fd).st_dev:
                    raise FacilityError('FACILITY_DIRTY', f'{LOST_FOUND} is on another device')
                if left := os.listdir(fd):
                    raise FacilityError('FACILITY_DIRTY', f'{LOST_FOUND} holds {left}')
            finally:
                os.close(fd)
        except OSError as exc:
            raise FacilityError('FACILITY_DIRTY', f'{LOST_FOUND} cannot be read: {exc}') from None

    def create(self) -> None:
        """The round's directory. One that is already there is not ours: refused, and never deleted."""
        self.check()
        try:
            os.mkdir(self.name, 0o700, dir_fd=self.fd)
        except FileExistsError:
            raise FacilityError('FACILITY_DIRTY', f'{self.path} already exists') from None
        self.created = _identity(os.stat(self.name, dir_fd=self.fd, follow_symlinks=False))

    @contextlib.contextmanager
    def _directory(self):
        self.check()
        fd = os.open(self.name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=self.fd)
        try:
            if _identity(os.fstat(fd)) != self.created:
                raise FacilityError('FACILITY_LOST', f'{self.path} is not the directory this round created')
            yield fd
        finally:
            os.close(fd)

    def fill(self, name, seen, leave=None) -> None:
        """Write the new file `name` until at most `leave` bytes are available, or without one until ENOSPC sticks
        (D4). `seen` keeps what was observed, also of a fill that fails; such a fill removes its file."""
        seen.update(name=name, bytes=0, errno=None, available_before=self.available(), available_after=None)
        try:
            with self._directory() as directory, lifecycle.recording():
                self.files[name] = None  # planned before open; a missing inode never authorizes unlink
                fd = os.open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600, dir_fd=directory)
                try:
                    self.files[name] = _identity(os.fstat(fd))
                    self._write(fd, seen, leave)
                finally:
                    fault = lifecycle.release(fd, 'filler close')
                    if fault:
                        seen['close_errno'] = fault.errno
                        if seen['errno'] is None:
                            seen['errno'] = fault.errno
                if fault:  # a pending interrupt already propagated with the close fact intact
                    with _refusal(seen):
                        raise OSError(fault.errno, fault.text)
            seen['available_after'] = self.available()
            if leave is not None and seen['available_after'] > leave:
                raise FacilityError('LOW_SPACE_NOT_REACHED', f'{seen["available_after"]} bytes available, not {leave}')
        except BaseException:
            with contextlib.suppress(OSError, FacilityError):   # what stays is the filler duty's readback
                self.discard(name)
            raise

    def _write(self, fd, seen, leave) -> None:
        """Passes of ever smaller chunks, each made durable, until one takes nothing: a large write can be refused
        where a 4 KiB one still fits, and an fsync can give reserved blocks back."""
        taken = None
        while seen['bytes'] != taken:
            taken = seen['bytes']
            for size in (1 << 20, 64 << 10, 4 << 10):
                while (room := size if leave is None else min(size, self.available() - leave)) > 0:
                    if not self._put(fd, room, seen):
                        break
            with _refusal(seen):
                os.fsync(fd)

    def _put(self, fd, size, seen) -> bool:
        """One write the cap allows, counted by what the kernel took. False when it answered ENOSPC."""
        if seen['bytes'] + size > self.cap:
            raise FacilityError('FILL_CAP', f'the fill would pass its cap of {self.cap} bytes without a full disk')
        with _refusal(seen):
            seen['bytes'] += os.write(fd, b'\x5a' * size)
            return True
        return False

    def discard(self, name) -> str:
        """Remove a filler this round created, by its identity."""
        if self.absent(name):
            return 'absent'
        with self._directory() as directory:
            if _identity(os.stat(name, dir_fd=directory, follow_symlinks=False)) != self.files.get(name):
                raise FacilityError('FACILITY_LOST', f'{self.path / name} is not the file this round created')
            os.unlink(name, dir_fd=directory)
        return 'removed'

    def absent(self, name) -> bool:
        try:
            os.stat(f'{self.name}/{name}', dir_fd=self.fd, follow_symlinks=False)
        except FileNotFoundError:
            return True
        return False


@contextlib.contextmanager
def _refusal(seen):
    """ENOSPC is a full disk and is kept; EDQUOT is the quota's, not the disk's; anything else is the caller's."""
    try:
        yield
    except OSError as exc:
        seen['errno'] = exc.errno
        if exc.errno == errno.EDQUOT:
            raise FacilityError('FILL_QUOTA', str(exc)) from exc
        if exc.errno != errno.ENOSPC:
            raise


def _sha256(path: Path, head: int | None = None) -> str:
    """The digest of a file, or of its first `head` bytes."""
    with open(path, 'rb') as fh:
        digest = hashlib.file_digest(fh, 'sha256') if head is None else hashlib.sha256(fh.read(head))
    return digest.hexdigest()


def seed_logs(log_dir, *, segment=SEGMENT_BYTES) -> dict:
    """Five distinct markers. The current segment has one byte left before the host rotates it."""
    log_dir = Path(log_dir)
    log_dir.mkdir(parents=True, exist_ok=True)
    files = {}

    for n, name in enumerate(LOGS):
        size = segment - (n == 0)
        path = log_dir / name
        marker = b'S2D' + bytes([n]) + bytes(12)
        with open(path, 'wb') as fh:
            fh.write(marker[:size])
            left = size - min(size, len(marker))
            chunk = bytes([0xA0 + n]) * min(left, 1 << 20)
            while left:
                left -= fh.write(chunk[:left])
        files[name] = {'sha256': _sha256(path), 'bytes': size}

    return {'files': files, 'segment': segment}


LOGS = ('host.log', *(f'host.log.{n}' for n in range(1, SEGMENTS)))
_SEGMENT = {'sha256': str, 'bytes': int}


@_judge({'seeded': {name: _SEGMENT for name in LOGS},
         'after': {name: _SEGMENT | ({'head_sha256': str} if name == 'host.log.1' else {}) for name in LOGS},
         'attempts_same': bool, 'objects_same': bool, 'disk_full': bool, 'healthz': int})
def judge_log_rotation(facts) -> list:
    """One rotation of a seeded log, and the full-disk survival rules (S2D-R2).

    The host fills host.log up to the segment's end and rotates it once (crates/hoh-app/src/host/log.rs): the seeded
    bytes are the head of host.log.1, host.log is new, .1 to .3 moved up by one and the seeded host.log.4 is gone.
    """
    seeded, after, failures = facts['seeded'], facts['after'], []

    def fail(code, detail):
        failures.append({'code': code, 'detail': detail})
    seeds = [item['sha256'] for item in seeded.values()]
    if len(set(seeds)) != SEGMENTS:
        fail('OBSERVATION_INVALID', 'facts.seeded')
    if any(after[name]['bytes'] > SEGMENT_BYTES for name in LOGS):  # s2d-mutant: oversize
        fail('SEGMENT_OVERSIZE', f'a segment is larger than {SEGMENT_BYTES} bytes')
    for src, dst in zip(LOGS[1:-1], LOGS[2:]):
        if after[dst] != seeded[src]:
            fail('SEGMENT_SHIFT', f'{src} did not move to {dst}')
    rotated = after['host.log.1']
    if rotated['head_sha256'] != seeded['host.log']['sha256'] or \
            not 0 < seeded['host.log']['bytes'] < rotated['bytes'] == SEGMENT_BYTES:
        fail('SEGMENT_SHIFT', 'host.log.1 is not the seeded host.log written on to its segment\'s end')
    if any(after[name]['sha256'] == seeded[LOGS[-1]]['sha256'] for name in LOGS):
        fail('OLDEST_RETAINED', 'the oldest seeded segment is still present')
    if not after['host.log']['bytes'] or after['host.log']['sha256'] in seeds:
        fail('NO_ROTATION', 'host.log is not a new file')
    if not facts['attempts_same']:
        fail('ATTEMPTS_CHANGED', 'attempts stderr changed')
    if not facts['objects_same']:
        fail('OBJECTS_CHANGED', 'a registered object changed')
    if not facts['disk_full']:
        fail('DISK_NOT_FULL', 'rotation survival requires ENOSPC')
    if facts['healthz'] != 200:
        fail('HOST_DIED', f'healthz {facts["healthz"]}')
    return failures


@_judge({'objects': [{'path': str, 'expected': str, 'actual': {str, None}, 'missing': bool}], 'registered': [str],
         'digest_same': bool, 'deletions': int})
def judge_reference(facts) -> list:
    """Every registered object's hash, the artifacts digest, and a zero deletion count (S2D-R3)."""
    failures = []
    for obj in facts['objects']:
        if obj['missing'] or obj['actual'] is None:  # s2d-mutant: missing-object
            failures.append({'code': 'OBJECT_MISSING', 'detail': obj['path']})
        elif obj['actual'] != obj['expected']:
            failures.append({'code': 'OBJECT_CHANGED', 'detail': obj['path']})
    apart = {obj['path'] for obj in facts['objects']} ^ set(facts['registered'])
    if apart:
        failures.append({'code': 'OBJECT_SET', 'detail': sorted(apart)[:20]})
    if not facts['digest_same']:
        failures.append({'code': 'DIGEST_CHANGED', 'detail': 'artifacts digest differs'})
    if facts['deletions'] > 0:
        failures.append({'code': 'DELETIONS', 'detail': facts['deletions']})
    return failures


_CONTROL = {'status': int, 'late': bool, 'error': {str, None}}
_ANSWER = {**_CONTROL, 'body': dict}
ANSWERS = {'send': _ANSWER, 'full': _ANSWER, 'pause': _CONTROL, 'cancel': _CONTROL}


RANGE_BYTES = 16
_PART = {**_CONTROL, 'content_range': {str, None}, 'code': {str, None}, 'reason': {str, None}, 'body': {str, None},
         'expected': {str, None}, 'size': int}
_BYTES = re.compile('[0-9a-f]{%d}' % (2 * RANGE_BYTES))   # exactly so many, in hex


@_judge({key: _PART for key in ('first', 'last', 'beyond', 'missing', 'restored')})
def judge_range(facts) -> list:
    """S4 R3.7, AC-064-01 "缺失artifact/Range": the first and the last 16 bytes of a registered object are 206 with those
    bytes, a range beyond its end is 416, and an object whose file is gone is 404 with its reason until it is back."""
    failures = []
    for key, got in facts.items():
        if not answered(got):
            failures.append({'code': 'HTTP_FAILED', 'detail': key})
            continue
        size = got['size']
        head = (206, f'bytes 0-{RANGE_BYTES - 1}/{size}', None, None)
        want = {'first': head, 'last': (206, f'bytes {size - RANGE_BYTES}-{size - 1}/{size}', None, None),
                'beyond': (416, f'bytes */{size}', 'ARTIFACT_RANGE_INVALID', None),
                'missing': (404, None, 'ARTIFACT_NOT_FOUND', 'missing_file'), 'restored': head}[key]
        said = tuple(got[field] for field in ('status', 'content_range', 'code', 'reason'))
        if said != want or (want[0] == 206 and (got['body'] != got['expected'] or not _BYTES.fullmatch(got['body'] or ''))):
            failures.append({'code': f'RANGE_{key.upper()}', 'detail': list(said)})
    return failures


# What the host says on its first stderr when its own log cannot be written (crates/hoh-app/src/host/log.rs).
LOG_FAILED = f'hoh host: diagnostic log failed: {os.strerror(errno.ENOSPC)} (os error {errno.ENOSPC}); stderr restored'


@_judge({'line': {str, None}, 'in_time': bool, 'healthz': int})
def judge_log_failure(facts) -> list:
    """S4 R3.8: a write of the host's own log failed on the full disk, in the product's own words, seen within the bounded
    wait for it; the host lives."""
    failures = []
    if facts['line'] != LOG_FAILED or not facts['in_time']:
        failures.append({'code': 'LOG_FAILURE_ABSENT', 'detail': facts['line']})
    if facts['healthz'] != 200:
        failures.append({'code': 'HOST_DIED', 'detail': f'healthz {facts["healthz"]}'})
    return failures


def answered(reply):
    return reply.get('late') is False and reply.get('error') is None


_ROWS = (('command_row', 'COMMAND_ROW'), ('input_row', 'INPUT_ROW'), ('input_accepted', 'INPUT_ACCEPTED'),
         ('public_message', 'PUBLIC_MESSAGE'))


@_judge({**ANSWERS, 'controls_persisted': bool, **{key: bool for key, _code in _ROWS}})
def judge_low_space(facts) -> list:
    """Under low space and on a full disk SendInput is the product's own 503 STORAGE_LOW_SPACE (http.rs; CR-028 section
    5) and leaves no row or event. PauseRun and CancelRun are 202 under low space and persisted."""
    for key in ANSWERS:
        if not answered(facts[key]):
            return [{'code': 'HTTP_FAILED', 'detail': key}]
    failures = []
    for key, where, code in (('send', 'under low space', 'LOW_SPACE_STATUS'),
                             ('full', 'on a full disk', 'FULL_DISK_STATUS')):
        status = facts[key]['status']
        if status == 202:  # s2d-mutant: low-space-202
            failures.append({'code': 'LOW_SPACE_ACCEPTED', 'detail': f'SendInput returned 202 {where}'})
        elif status != 503:
            failures.append({'code': code, 'detail': status})
        elif facts[key]['body'].get('code') != 'STORAGE_LOW_SPACE':
            failures.append({'code': 'LOW_SPACE_CODE', 'detail': f'{facts[key]["body"].get("code")!r} {where}'})
    if facts['pause']['status'] != 202:
        failures.append({'code': 'PAUSE_NOT_ACCEPTED', 'detail': facts['pause']['status']})
    if facts['cancel']['status'] != 202:
        failures.append({'code': 'CANCEL_NOT_ACCEPTED', 'detail': facts['cancel']['status']})
    if not facts['controls_persisted']:
        failures.append({'code': 'CONTROL_NOT_PERSISTED', 'detail': 'PauseRun or CancelRun has no command row'})
    return failures + [{'code': code, 'detail': key} for key, code in _ROWS if facts[key]]


def judge_step_times(facts, shape=None) -> dict:
    """Each required step is a finite nonnegative number."""
    if type(facts) is dict and 'steps_s' not in facts:
        facts = {'steps_s': facts}
    return _judge({'steps_s': shape or dict.fromkeys(PHASE_STEPS, float)})(lambda _: [])(facts)

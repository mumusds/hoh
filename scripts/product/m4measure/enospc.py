"""The ENOSPC facility (DC-S2D-ROUND D3, D4) and the judges of its round (S2D-R2, R3, R9; D7).

`hold` proves the recorded loop mount once and keeps its directory descriptor for the whole round. Everything the round
writes lies in the one directory it creates below that descriptor, and only that directory, by its (dev, ino), is ever
removed. A facility that is missing or not what test-infra.json records is a failure, never a skip. Judges take facts
and do not drive a host.
"""
from __future__ import annotations
import contextlib
import errno
import hashlib
import json
import math
import os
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


def _fail(code, detail) -> dict:
    return _result([{'code': code, 'detail': detail}])


def _result(failures: list) -> dict:
    return {'status': 'FAIL' if failures else 'PASS', 'reason': failures[0]['code'] if failures else None,
            'failures': failures}


def _invalid(value, shape, name='facts'):
    """The name of the first field that is not what `shape` says, else None. A dict's keys are all required; `[x]` is a
    list with at least one x and `(x,)` one that may be empty; `{x, None}` is x or null; a type is meant exactly (an
    int is not a bool), a number is finite and not negative (`float` also takes an int), a text is not empty."""
    if isinstance(shape, dict):
        if type(value) is not dict:
            return name
        inner = [f'{name}.{key}' if key not in value else _invalid(value[key], want, f'{name}.{key}')
                 for key, want in shape.items()]
        return next((bad for bad in inner if bad), None)
    if isinstance(shape, (list, tuple)):
        if type(value) is not list or (isinstance(shape, list) and not value):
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
    """D7: a judge judges only complete facts. Anything else is OBSERVATION_INVALID with the field's name, never an
    exception and never PASS. The judge itself returns its failures."""
    def wrap(judge):
        def judged(facts) -> dict:
            bad = _invalid(facts, shape)
            return _fail('OBSERVATION_INVALID', bad) if bad else _result(judge(facts))
        judged.__doc__ = judge.__doc__
        return judged
    return wrap


def unescape(field: str) -> str:
    out, i = [], 0
    while i < len(field):
        if field[i] == '\\' and len(field[i + 1:i + 4]) == 3 and field[i + 1:i + 4].isdigit():
            out.append(chr(int(field[i + 1:i + 4], 8)))
            i += 4
        else:
            out.append(field[i])
            i += 1
    return ''.join(out)


def load_record(infra_path, key='enospc_clone') -> tuple:
    """(the `m4.<key>` object of test-infra.json, the other facility's or None). Absent or unreadable is
    FACILITY_MISSING."""
    path = Path(infra_path)
    try:
        data = json.loads(path.read_text())
    except (OSError, ValueError) as exc:
        raise FacilityMissing(f'{path} is unreadable: {exc}') from None
    m4 = data.get('m4') if isinstance(data, dict) else None
    m4 = m4 if isinstance(m4, dict) else {}
    rec = m4.get(key)
    if not isinstance(rec, dict) or not rec.get('mount') or not rec.get('image'):
        raise FacilityMissing(f'{path} has no m4.{key} image and mount')
    return rec, m4.get('enospc' if key == 'enospc_clone' else 'enospc_clone')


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
    try:
        backing, held = _backing_file(device), os.stat(image)
        if _identity(os.stat(backing)) != _identity(held) or not stat.S_ISREG(held.st_mode):
            raise FacilityMissing(f'{mount} is backed by {backing}, not by the recorded image {image}')
    except OSError as exc:
        raise FacilityMissing(f'{mount}: its image cannot be proven: {exc}') from None
    size = record.get('size_mib')
    if type(size) is not int or held.st_size != size << 20:
        raise FacilityMissing(f'{image} has {held.st_size} bytes, recorded are {size} MiB')
    for what, mine in (('mount', st), ('image', held)):
        with contextlib.suppress(OSError, KeyError, TypeError):   # no other facility, or not there: nothing shared
            if _identity(os.stat(other[what])) == _identity(mine):
                raise FacilityMissing(f'{record[what]} is also the other ENOSPC facility')
    return held.st_size


@contextlib.contextmanager
def hold(infra, name, key='enospc_clone'):
    """The recorded mount, proven and held by its descriptor (which also keeps it mounted); `name` is the one
    directory the holder may create on it."""
    record, other = load_record(infra, key)
    try:
        fd = os.open(record['mount'], os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    except OSError as exc:
        raise FacilityMissing(f'{record["mount"]} cannot be held: {exc}') from None
    try:
        yield Held(fd, record['mount'], _proven(fd, record, other), name)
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

    def entries(self) -> dict:
        """What the image holds: the names at its root and those in lost+found. One we cannot read is not empty."""
        self.check()
        names = sorted(os.listdir(self.fd))
        try:
            lost = sorted(os.listdir(f'{self.mount}/{LOST_FOUND}')) if LOST_FOUND in names else []
        except OSError as exc:
            raise FacilityError('FACILITY_DIRTY', f'{LOST_FOUND} cannot be read: {exc}') from None
        return {'entries': names, 'lost_found': lost}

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
            with self._directory() as directory:
                fd = os.open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600, dir_fd=directory)
                try:
                    self.files[name] = _identity(os.fstat(fd))
                    self._write(fd, seen, leave)
                finally:
                    os.close(fd)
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
        if name not in self.files or self.absent(name):
            return 'absent'
        with self._directory() as directory:
            if _identity(os.stat(name, dir_fd=directory, follow_symlinks=False)) != self.files[name]:
                raise FacilityError('FACILITY_LOST', f'{self.path / name} is not the file this round created')
            os.unlink(name, dir_fd=directory)
        return 'removed'

    def absent(self, name=None) -> bool:
        """A readback under the held descriptor: the filler `name`, or the round's directory, is not there."""
        try:
            os.stat(self.name if name is None else f'{self.name}/{name}', dir_fd=self.fd, follow_symlinks=False)
        except FileNotFoundError:
            return True
        return False

    def remove(self) -> str:
        """The round's directory, by the identity recorded when it was created. Without one nothing is removed."""
        if self.created is None:
            return 'not_created'
        self.check()
        return lifecycle.remove_root(self.path, self.created)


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
    digest = hashlib.sha256()
    with open(path, 'rb') as fh:
        if head is not None:
            return hashlib.sha256(fh.read(head)).hexdigest()
        for chunk in iter(lambda: fh.read(1 << 20), b''):
            digest.update(chunk)
    return digest.hexdigest()


def seed_logs(log_dir, *, segment=SEGMENT_BYTES) -> dict:
    """host.log.1..4 of exactly `segment` bytes and host.log of `segment - 1`, each with its own marker.

    The product default is 8 MiB, one byte under the host's rotate point, so the host's own writes rotate it.
    """
    log_dir = Path(log_dir)
    log_dir.mkdir(parents=True, exist_ok=True)
    files = {}

    def write(name: str, n: int, size: int) -> None:
        path = log_dir / name
        marker = b'S2D' + bytes([n]) + b'\x00' * 12
        fill = bytes([0xA0 + (n % 90)])
        with open(path, 'wb') as fh:
            if size <= len(marker):
                fh.write(marker[:size])
            else:
                fh.write(marker)
                left = size - len(marker)
                chunk = fill * min(left, 1 << 20)
                while left:
                    nwrite = min(left, len(chunk))
                    fh.write(chunk[:nwrite])
                    left -= nwrite
        files[name] = {'sha256': _sha256(path), 'bytes': size, 'path': str(path)}

    for n in (1, 2, 3, 4):
        write(f'host.log.{n}', n, segment)
    write('host.log', 0, segment - 1)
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
    if len(set(seeds)) != SEGMENTS or len(seeded) != SEGMENTS:
        fail('OBSERVATION_INVALID', 'facts.seeded')
    if any(after[name]['bytes'] > SEGMENT_BYTES for name in LOGS):  # s2d-mutant: oversize
        fail('SEGMENT_OVERSIZE', f'a segment is larger than {SEGMENT_BYTES} bytes')
    if set(after) != set(LOGS):
        fail('SEGMENT_COUNT', sorted(set(after) - set(LOGS)))
    for src, dst in zip(LOGS[1:-1], LOGS[2:]):
        if after[dst]['sha256'] != seeded[src]['sha256']:
            fail('SEGMENT_SHIFT', f'{src} did not move to {dst}')
    rotated = after['host.log.1']
    if rotated['head_sha256'] != seeded['host.log']['sha256'] or \
            not seeded['host.log']['bytes'] < rotated['bytes'] <= SEGMENT_BYTES:
        fail('SEGMENT_SHIFT', 'host.log.1 is not the seeded host.log written on to its segment\'s end')
    if any(after[name]['sha256'] == seeded[LOGS[-1]]['sha256'] for name in LOGS):
        fail('OLDEST_RETAINED', 'the oldest seeded segment is still present')
    if after['host.log']['sha256'] in seeds:
        fail('NO_ROTATION', 'host.log is not a new file')
    if not facts['attempts_same']:
        fail('ATTEMPTS_CHANGED', 'attempts stderr changed')
    if not facts['objects_same']:
        fail('OBJECTS_CHANGED', 'a registered object changed')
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


_ANSWER = {'status': int, 'body': dict}
_ROWS = (('command_row', 'COMMAND_ROW'), ('input_row', 'INPUT_ROW'), ('input_accepted', 'INPUT_ACCEPTED'),
         ('public_message', 'PUBLIC_MESSAGE'))


@_judge({'send': _ANSWER, 'full': _ANSWER, 'pause': {'status': int}, 'cancel': {'status': int},
         'controls_persisted': bool, **{key: bool for key, _code in _ROWS}})
def judge_low_space(facts) -> list:
    """Under low space and on a full disk SendInput is the product's own 503 STORAGE_LOW_SPACE (http.rs; CR-028 section
    5) and leaves no row or event. PauseRun and CancelRun are 202 under low space and persisted."""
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


@_judge({'entries': (str,), 'lost_found': (str,)})
def judge_emptiness(facts) -> list:
    """Nothing on the image but ext4's own lost+found, and nothing in that."""
    left = [name for name in facts['entries'] if name != LOST_FOUND]
    left += [f'{LOST_FOUND}/{name}' for name in facts['lost_found']]
    return [{'code': 'MOUNT_NOT_EMPTY', 'detail': left}] if left else []


def judge_step_times(facts, required=PHASE_STEPS) -> dict:
    """Each required step is present as a number that is finite and not negative. A step without one fails (S2D-R9)."""
    steps = facts['steps_s'] if type(facts) is dict and 'steps_s' in facts else facts
    if type(steps) is not dict:
        return _fail('OBSERVATION_INVALID', 'facts.steps_s')
    missing = [name for name in required if steps.get(name) is None]
    if missing:  # s2d-mutant: step-missing
        return _fail('STEP_MISSING', missing)
    return _judge({'steps_s': {name: float for name in required}})(lambda _facts: [])({'steps_s': steps})

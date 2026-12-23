"""S2D-R1 facility and the S2D-R2, R3, R9 judges.

Validation fails with FACILITY_MISSING (never SKIPPED). `fill_leaving` and `fill_to_enospc` refuse any path that is
not the recorded loop mount, before they create a file. Judges take facts and do not drive a host.
"""
from __future__ import annotations
import hashlib
import json
import os
import shutil
import time
from pathlib import Path

SEGMENT_BYTES = 8_388_608
SEGMENTS = 5
MIN_FREE = 32 << 20
CLONE_STEPS = ('rebind', 'integrity', 'outbox', 'first_ready', 'index', 'client', 'stop', 'readback')
PHASE_STEPS = ('install', 'integrity', 'readback')


class FacilityMissing(Exception):
    code = 'FACILITY_MISSING'


def _fail(code, detail) -> dict:
    return {'status': 'FAIL', 'reason': code, 'failures': [{'code': code, 'detail': detail}]}


def _ok() -> dict:
    return {'status': 'PASS', 'reason': None, 'failures': []}


def _result(failures: list) -> dict:
    if not failures:
        return _ok()
    return {'status': 'FAIL', 'reason': failures[0]['code'], 'failures': failures}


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


def load_record(infra_path, key='enospc_clone') -> dict:
    """The `m4.<key>` object of test-infra.json. Absent or unreadable is FACILITY_MISSING."""
    path = Path(infra_path)
    try:
        data = json.loads(path.read_text())
    except (OSError, ValueError) as exc:
        raise FacilityMissing(f'FACILITY_MISSING: {path} is unreadable: {exc}') from None
    m4 = data.get('m4') if isinstance(data, dict) else None
    rec = m4.get(key) if isinstance(m4, dict) else None
    if not isinstance(rec, dict) or not rec.get('mount') or not rec.get('image'):
        raise FacilityMissing(f'FACILITY_MISSING: {path} has no m4.{key} image and mount')
    return rec


def _mount_line(canonical: str, mountinfo: str):
    fstype = source = None
    for line in mountinfo.splitlines():
        if ' - ' not in line:
            continue
        left, right = line.split(' - ', 1)
        left_fields, right_fields = left.split(), right.split()
        if len(left_fields) < 5 or len(right_fields) < 2:
            continue
        if unescape(left_fields[4]) == canonical:
            fstype, source = right_fields[0], unescape(right_fields[1])
    return fstype, source


def _backing_file(source: str | None) -> str | None:
    """The file a mount is backed by: a loop device's sysfs backing file, or `source` when it is already a file."""
    if not source:
        return None
    if source.startswith('/dev/loop'):
        sysf = Path(f'/sys/block/{os.path.basename(source)}/loop/backing_file')
        try:
            text = sysf.read_text().strip()
        except OSError:
            return None
        return text or None
    if source.startswith('/') and os.path.isfile(source):
        return source
    return None


def validate(record, *, mountinfo=None, owner_uid=None) -> dict:
    """ext4, a mount point, present in mountinfo, owned by the user, backed by the recorded image.

    Raises FacilityMissing. Never returns a skip.
    """
    if not isinstance(record, dict) or not record.get('mount') or not record.get('image'):
        raise FacilityMissing('FACILITY_MISSING: recorded facility is absent')
    mount = record['mount']
    if not os.path.isdir(mount):
        raise FacilityMissing(f'FACILITY_MISSING: {mount} is not a directory')
    try:
        canonical = os.path.realpath(mount)
    except OSError as exc:
        raise FacilityMissing(f'FACILITY_MISSING: cannot canonicalize {mount}: {exc}') from None
    text = mountinfo if mountinfo is not None else Path('/proc/self/mountinfo').read_text(encoding='utf-8')
    fstype, source = _mount_line(canonical, text)
    if fstype is None:
        raise FacilityMissing(f'FACILITY_MISSING: {canonical} is not a mountpoint in mountinfo')
    if fstype != 'ext4':
        raise FacilityMissing(f'FACILITY_MISSING: {canonical} has fstype {fstype}, expected ext4')
    st = os.stat(canonical)
    uid = os.getuid() if owner_uid is None else owner_uid
    if st.st_uid != uid:
        raise FacilityMissing(f'FACILITY_MISSING: {canonical} is owned by uid {st.st_uid}, not {uid}')
    image = record['image']
    if not os.path.isfile(image):
        raise FacilityMissing(f'FACILITY_MISSING: recorded image {image} is not a regular file')
    image_real = os.path.realpath(image)
    backing = _backing_file(source)
    if backing is None or os.path.realpath(backing) != image_real:
        raise FacilityMissing(f'FACILITY_MISSING: {canonical} is not backed by the recorded image {image_real}')
    return {'mount': canonical, 'image': image_real, 'image_bytes': os.path.getsize(image_real),
            'fstype': fstype, 'source': source, 'owner': st.st_uid}


def _intended(path) -> str:
    """realpath of `path`, including components that do not exist yet (no file is created)."""
    path = os.path.abspath(path)
    cur, missing = path, []
    while not os.path.exists(cur):
        parent, name = os.path.split(cur)
        if parent == cur:
            break
        missing.append(name)
        cur = parent
    base = os.path.realpath(cur)
    for name in reversed(missing):
        base = os.path.join(base, name)
    return base


def _under_mount(path, mount) -> bool:
    if not os.path.exists(mount):
        return False
    mount_real = os.path.realpath(mount)
    intended = _intended(path)
    if mount_real == '/' or intended == '/':
        return False
    return intended == mount_real or intended.startswith(mount_real.rstrip('/') + '/')


def refuse_unless_mount(path, recorded_mount) -> str:
    """The canonical path, or FacilityMissing before any create. The root is never a fill target."""
    if not _under_mount(path, recorded_mount):  # s2d-mutant: foreign-fill
        mount_real = os.path.realpath(recorded_mount) if os.path.exists(recorded_mount) else recorded_mount
        raise FacilityMissing(
            f'FACILITY_MISSING: refuse to write {_intended(path)}, not the recorded mount {mount_real}')
    return _intended(path)


def available_bytes(path) -> int:
    st = os.statvfs(path)
    return int(st.f_bavail) * int(st.f_frsize)


def _space_error(exc: OSError) -> bool:
    return exc.errno in (28, 122)  # ENOSPC, EDQUOT


def _close_filled(fh) -> bool:
    """Flush, fsync and close. ENOSPC or EDQUOT means the filesystem is full.

    A space error on flush skips fsync. Any other error propagates. The file is always closed.
    """
    hit = False
    try:
        fh.flush()
    except OSError as exc:
        if not _space_error(exc):
            raise
        hit = True
    else:
        try:
            os.fsync(fh.fileno())
        except OSError as exc:
            if not _space_error(exc):
                raise
            hit = True
    try:
        fh.close()
    except OSError as exc:
        if not _space_error(exc):
            raise
        hit = True
    return hit


def fill_cap(validated) -> int:
    """The most a fill may write (S2D1-L1): the recorded image's size plus 1 MiB."""
    return int(validated['image_bytes']) + (1 << 20)


def _write_within(fh, data, wrote, cap) -> int:
    """`data` written, or FacilityMissing before the write that would pass the hard cap. Returns the new total.

    The filesystem's own limit ends a fill; the cap ends it when the target is not the filesystem it should be.
    """
    if wrote + len(data) > cap:
        raise FacilityMissing(f'FACILITY_MISSING: the fill passed its cap of {cap} bytes without a full filesystem')
    fh.write(data)
    return wrote + len(data)


def _remove(path) -> None:
    if os.path.lexists(path):
        os.remove(path)


def fill_leaving(path, leave_bytes, *, recorded_mount, cap, name='t10s2d1-filler-leaving.bin') -> dict:
    """Write under `path` until available bytes are at most `leave_bytes`. Refuses any other mount first.

    A fill that fails leaves no filler behind: its caller has no path to delete.
    """
    root = refuse_unless_mount(path, recorded_mount)
    target = os.path.join(root, name)
    block = b'\xA5' * (256 << 10)
    wrote = 0
    try:
        fh = open(target, 'wb')
        try:
            while True:
                avail = available_bytes(root)
                if avail <= int(leave_bytes):
                    break
                want = min(avail - int(leave_bytes), len(block))
                try:
                    wrote = _write_within(fh, block[:want], wrote, cap)
                except OSError as exc:
                    if _space_error(exc):
                        break
                    raise
        finally:
            _close_filled(fh)
    except BaseException:
        _remove(target)
        raise
    return {'path': target, 'available': available_bytes(root)}


def _append_until_enospc(target, wrote, cap) -> None:
    """After close, a failed buffered write can free a reservation. Append 4 KiB until one write fails."""
    chunk = bytes([0x5A]) * (4 << 10)
    while True:
        fh = open(target, 'ab')
        full = False
        try:
            wrote = _write_within(fh, chunk, wrote, cap)
            full = _close_filled(fh)
        except (OSError, FacilityMissing) as exc:
            try:
                fh.close()
            except OSError as close_exc:
                if not _space_error(close_exc):
                    raise
            if isinstance(exc, FacilityMissing) or not _space_error(exc):
                raise
            return
        if full:
            return


def fill_to_enospc(path, *, recorded_mount, cap, name='t10s2d1-filler-enospc.bin') -> dict:
    """Write 1 MiB, then 64 KiB, then 4 KiB chunks until the kernel returns ENOSPC or EDQUOT.

    A large write can fail while a later 4 KiB write still fits, because close releases the failed
    reservation. The tail appends 4 KiB blocks until one of those fails too. Both passes share one cap, and
    a fill that fails leaves no filler behind.
    """
    root = refuse_unless_mount(path, recorded_mount)
    target = os.path.join(root, name)
    wrote = 0
    try:
        fh = open(target, 'wb')
        try:
            for size in (1 << 20, 64 << 10, 4 << 10):
                chunk = bytes([0x5A]) * size
                while True:
                    try:
                        wrote = _write_within(fh, chunk, wrote, cap)
                    except OSError as exc:
                        if _space_error(exc):
                            break
                        raise
        finally:
            _close_filled(fh)
        _append_until_enospc(target, wrote, cap)
    except BaseException:
        _remove(target)
        raise
    return {'path': target, 'enospc': True}


def copy_under(source, dest, recorded_mount) -> dict:
    """Copy `source` to `dest`, which must lie on the recorded mount. The refusal happens before any write."""
    refuse_unless_mount(dest, recorded_mount)
    source_real = os.path.realpath(source)
    dest_real = _intended(dest)
    if dest_real == source_real or dest_real.startswith(source_real.rstrip('/') + '/'):
        raise FacilityMissing('FACILITY_MISSING: refuse to copy a tree onto itself')
    if os.path.lexists(dest):
        raise FacilityMissing(f'FACILITY_MISSING: {dest} already exists')
    started = time.monotonic()
    shutil.copytree(source, dest, symlinks=False)
    files = bytes_ = 0
    for dirpath, _dirs, names in os.walk(dest):
        for name in names:
            files += 1
            bytes_ += os.path.getsize(os.path.join(dirpath, name))
    return {'dest': os.path.realpath(dest), 'files': files, 'bytes': bytes_, 'seconds': time.monotonic() - started}


def prove_empty(mount) -> dict:
    entries = sorted(os.listdir(mount))
    return {'empty': not entries, 'entries': entries, 'mount': os.path.realpath(mount)}


def _sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with open(path, 'rb') as fh:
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


def _segment_index(name: str) -> int:
    if name == 'host.log':
        return 0
    prefix = 'host.log.'
    if not name.startswith(prefix):
        return 99
    try:
        return int(name[len(prefix):])
    except ValueError:
        return 99


def judge_log_rotation(facts) -> dict:
    """One rotation of a seeded log, and the full-disk survival rules (S2D-R2).

    After one rotate (segments=5): host.log.1 → .2, .2 → .3, .3 → .4, and the oldest seeded host.log.4 is gone.
    The live host.log is not byte-identical: the host appended to it before the rotate.
    """
    seeded = facts.get('seeded') or {}
    after = facts.get('after') or {}
    failures = []
    if any(int(item.get('bytes') or 0) > SEGMENT_BYTES for item in after.values()):  # s2d-mutant: oversize
        failures.append({'code': 'SEGMENT_OVERSIZE', 'detail': 'a segment is larger than 8 MiB'})
    if any(_segment_index(name) > SEGMENTS - 1 for name in after) or len(after) > SEGMENTS:
        failures.append({'code': 'SEGMENT_COUNT', 'detail': 'more than 5 segments'})
    for src, dst in (('host.log.1', 'host.log.2'), ('host.log.2', 'host.log.3'), ('host.log.3', 'host.log.4')):
        got = after.get(dst) or {}
        if got.get('sha256') != seeded.get(src):
            failures.append({'code': 'SEGMENT_SHIFT', 'detail': f'{src} did not move to {dst}'})
    oldest = seeded.get('host.log.4')
    if oldest is not None and any(item.get('sha256') == oldest for item in after.values()):
        failures.append({'code': 'OLDEST_RETAINED', 'detail': 'the oldest seeded segment is still present'})
    if seeded and all((after.get(name) or {}).get('sha256') == sha for name, sha in seeded.items()):
        failures.append({'code': 'NO_ROTATION', 'detail': 'no segment moved'})
    if facts.get('attempts_same') is not True:
        failures.append({'code': 'ATTEMPTS_CHANGED', 'detail': 'attempts stderr changed'})
    if facts.get('objects_same') is not True:
        failures.append({'code': 'OBJECTS_CHANGED', 'detail': 'a registered object changed'})
    if facts.get('disk_full') and facts.get('healthz') != 200:
        failures.append({'code': 'HOST_DIED', 'detail': f'healthz {facts.get("healthz")}'})
    return _result(failures)


def judge_reference(facts) -> dict:
    """Every registered object's hash, the artifacts digest, and a zero deletion count (S2D-R3)."""
    failures = []
    for obj in facts.get('objects') or []:
        if obj.get('missing') or obj.get('actual') is None:  # s2d-mutant: missing-object
            failures.append({'code': 'OBJECT_MISSING', 'detail': obj.get('path')})
        elif obj.get('actual') != obj.get('expected'):
            failures.append({'code': 'OBJECT_CHANGED', 'detail': obj.get('path')})
    if facts.get('digest_same') is False:
        failures.append({'code': 'DIGEST_CHANGED', 'detail': 'artifacts digest differs'})
    if int(facts.get('deletions') or 0) > 0:
        failures.append({'code': 'DELETIONS', 'detail': facts.get('deletions')})
    return _result(failures)


def judge_low_space(facts) -> dict:
    """Under low space SendInput is not 202. PauseRun and CancelRun are 202. No command or input row is written."""
    failures = []
    send = facts['send']['status']
    if send == 202:  # s2d-mutant: low-space-202
        failures.append({'code': 'LOW_SPACE_ACCEPTED', 'detail': 'SendInput returned 202 under low space'})
    elif send != 503:
        failures.append({'code': 'LOW_SPACE_STATUS', 'detail': send})
    if facts['pause']['status'] != 202:
        failures.append({'code': 'PAUSE_NOT_ACCEPTED', 'detail': facts['pause']['status']})
    if facts['cancel']['status'] != 202:
        failures.append({'code': 'CANCEL_NOT_ACCEPTED', 'detail': facts['cancel']['status']})
    for key, code in (('command_row', 'COMMAND_ROW'), ('input_row', 'INPUT_ROW'),
                      ('input_accepted', 'INPUT_ACCEPTED'), ('public_message', 'PUBLIC_MESSAGE')):
        if facts.get(key):
            failures.append({'code': code, 'detail': key})
    return _result(failures)


def judge_emptiness(facts) -> dict:
    entries = list(facts.get('entries') or [])
    if entries:
        return _fail('MOUNT_NOT_EMPTY', entries)
    return _ok()


def judge_step_times(facts, required=PHASE_STEPS) -> dict:
    """Each required step is present as a non-negative number. A missing name fails (S2D-R9)."""
    steps = facts.get('steps_s') if isinstance(facts, dict) and 'steps_s' in facts else facts
    if not isinstance(steps, dict):
        steps = {}
    missing = [name for name in required
               if not isinstance(steps.get(name), (int, float)) or steps.get(name) < 0]
    if missing:  # s2d-mutant: step-missing
        return _fail('STEP_MISSING', missing)
    return _ok()

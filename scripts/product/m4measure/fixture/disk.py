"""The project disk of the M4 measurement (docs/adr/ADR-042.md decision 1 `<项目盘父目录>`, decision 3 "前置核对").

The project disk's parent directory is the parent of this repository's checkout: test roots, the fixture root's parent
and the preparation work directory must lie on the same mount source and file system type as it, never on a tmpfs
and never under /tmp. Mounts are read from /proc/self/mountinfo: the mount of a path is the one with the path's device
whose mount point is the longest prefix of the path's real path. Standard library only.
"""
from __future__ import annotations
import json
import os
from pathlib import Path

REPO = Path(__file__).resolve().parents[4]
DISK_PARENT = REPO.parent


class DiskError(Exception):
    """A path is not on the project disk."""


def unescape(field: str) -> str:
    """A mountinfo path field: octal escapes (\\040 for a space) decoded."""
    out, i = [], 0
    while i < len(field):
        if field[i] == '\\' and len(field[i + 1:i + 4]) == 3 and field[i + 1:i + 4].isdigit():
            out.append(chr(int(field[i + 1:i + 4], 8)))
            i += 4
        else:
            out.append(field[i])
            i += 1
    return ''.join(out)


def mount_of(path: Path) -> dict:
    """{mount_point, source, fstype, device} of the mount holding `path` (which must exist)."""
    real = os.path.realpath(path)
    st = os.stat(real)
    device = f'{os.major(st.st_dev)}:{os.minor(st.st_dev)}'
    best = None
    with open('/proc/self/mountinfo', encoding='utf-8') as f:
        for line in f:
            fields = line.split()
            if '-' not in fields:
                continue
            sep = fields.index('-')
            point = unescape(fields[4])
            if fields[2] != device:
                continue
            inside = real == point or real.startswith(point.rstrip('/') + '/')
            if inside and (best is None or len(point) > len(best['mount_point'])):
                best = {'mount_point': point, 'source': unescape(fields[sep + 2]), 'fstype': fields[sep + 1],
                        'device': device}
    if best is None:
        raise DiskError(f'{real}: no mount of device {device} holds it in /proc/self/mountinfo')
    return best


def recorded_ext4_loop(real: str, mine: dict, parent: Path, infra: Path) -> bool:
    """True when `real` is on an ext4 mount recorded as m4.enospc or m4.enospc_clone.

    The image must be a regular file whose real path is under `parent` (the project disk). tmpfs is not accepted
    here; `on_disk` also rejects tmpfs and /tmp before this is called.
    """
    if mine.get('fstype') != 'ext4':
        return False
    try:
        data = json.loads(Path(infra).read_text())
    except (OSError, ValueError):
        return False
    m4 = data.get('m4') if isinstance(data, dict) else None
    if not isinstance(m4, dict):
        return False
    parent_real = os.path.realpath(parent)
    for key in ('enospc', 'enospc_clone'):
        rec = m4.get(key)
        if not isinstance(rec, dict):
            continue
        if rec.get('fstype', 'ext4') != 'ext4':
            continue
        image, mount = rec.get('image'), rec.get('mount')
        if not isinstance(image, str) or not isinstance(mount, str):
            continue
        if not os.path.isfile(image):
            continue
        image_real = os.path.realpath(image)
        if not (image_real == parent_real or image_real.startswith(parent_real.rstrip('/') + '/')):
            continue
        if not os.path.isdir(mount):
            continue
        mount_real = os.path.realpath(mount)
        if real == mount_real or real.startswith(mount_real.rstrip('/') + '/'):
            return True
    return False


def on_disk(path: Path, parent: Path = DISK_PARENT, *, infra: Path | None = None) -> dict:
    """The mount of `path`, checked against the project disk's parent directory: the same mount source and file system
    type, not a tmpfs, not under /tmp. A DiskError names what differs.

    One allowance (S2D-R1): after the tmpfs and /tmp checks, an ext4 mount recorded in test-infra.json whose image is
    a regular file under `parent`. A different source that is not that record still fails. `infra` selects the record
    file; the default is this checkout's `.hoh-dev/test-infra.json`.
    """
    real = os.path.realpath(path)
    if real == '/tmp' or real.startswith('/tmp/'):
        raise DiskError(f'{real}: under /tmp, not on the project disk')
    mine, disk = mount_of(Path(real)), mount_of(parent)
    for m in (mine, disk):
        if m['fstype'] == 'tmpfs':
            raise DiskError(f'{m["mount_point"]}: a tmpfs, not the project disk')
    if (mine['source'], mine['fstype']) != (disk['source'], disk['fstype']):
        infra_path = Path(infra) if infra is not None else REPO / '.hoh-dev' / 'test-infra.json'
        if recorded_ext4_loop(real, mine, parent, infra_path):
            return {'path': real, 'mount': mine, 'disk_parent': str(parent), 'disk': disk, 'recorded_ext4_loop': True}
        raise DiskError(f'{real}: on {mine["source"]} ({mine["fstype"]}), the project disk parent {parent} on '
                        f'{disk["source"]} ({disk["fstype"]})')
    return {'path': real, 'mount': mine, 'disk_parent': str(parent), 'disk': disk}

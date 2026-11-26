"""Kernel identities read from /proc and small file helpers shared by the M4 measurement tools (CR-028 §5.1)."""
from __future__ import annotations
import datetime, hashlib, json, os, time
from pathlib import Path


def boot_id() -> str:
    return Path('/proc/sys/kernel/random/boot_id').read_text().strip()


def stat_fields(pid: int, tid: int | None = None) -> list[str]:
    """The fields of /proc/<pid>/stat after the command name: index 0 is the state (field 3)."""
    path = f'/proc/{pid}/task/{tid}/stat' if tid is not None else f'/proc/{pid}/stat'
    with open(path) as f:
        return f.read().rsplit(')', 1)[1].split()


def start_time(pid: int) -> str:
    """Field 22 (starttime, clock ticks since boot): with the pid and boot_id it names one process."""
    return stat_fields(pid)[19]


def parent(pid: int) -> int:
    return int(stat_fields(pid)[1])


def alive_as(pid: int, start: str) -> bool:
    try:
        return start_time(pid) == start
    except (OSError, IndexError):
        return False


def ancestors(pid: int | None = None) -> list[tuple[int, str]]:
    """(pid, start_time) of every ancestor of `pid` (default: this process), nearest first."""
    out, cur = [], parent(pid or os.getpid())
    while cur > 0:
        try:
            out.append((cur, start_time(cur)))
            cur = parent(cur)
        except (OSError, IndexError):
            break
    return out


def cgroup_of(pid: int) -> str:
    try:
        for line in Path(f'/proc/{pid}/cgroup').read_text().splitlines():
            if line.startswith('0::'):
                return line[3:]
    except OSError:
        pass
    return ''


def identity(pid: int) -> dict:
    """PID, start_time, boot_id and cgroup of a live process, for a record."""
    return {'pid': pid, 'start': start_time(pid), 'boot_id': boot_id(), 'cgroup': cgroup_of(pid)}


def now() -> dict:
    return {'wall': datetime.datetime.now(datetime.timezone.utc).isoformat(timespec='milliseconds'),
            'mono': time.monotonic()}


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, 'rb') as f:
        for block in iter(lambda: f.read(1 << 20), b''):
            h.update(block)
    return h.hexdigest()


def write_json(path: Path, data) -> None:
    """Write `data` as JSON through a temporary file and a rename, so a reader never sees half a record."""
    path.parent.mkdir(parents=True, exist_ok=True)
    part = path.with_name(f'.{path.name}.{os.getpid()}.part')
    with open(part, 'w', encoding='utf-8') as f:
        json.dump(data, f, indent=2, ensure_ascii=False)
        f.write('\n')
        f.flush()
        os.fsync(f.fileno())
    os.replace(part, path)


def append_jsonl(path: Path, data) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, 'a', encoding='utf-8') as f:
        f.write(json.dumps(data, ensure_ascii=False) + '\n')
        f.flush()

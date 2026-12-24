"""Kernel identities read from /proc and small file helpers shared by the M4 measurement tools (CR-028 §5.1)."""
from __future__ import annotations
import contextlib, datetime, errno, hashlib, json, os, subprocess, sys, threading, time
from collections.abc import Iterator
from pathlib import Path


def boot_id() -> str:
    return Path('/proc/sys/kernel/random/boot_id').read_text().strip()


def stat_fields(pid: int, tid: int | None = None) -> list[str]:
    """The fields of /proc/<pid>/stat after the command name: index 0 is the state (field 3). Read as bytes: the name
    is whatever the process called itself, not necessarily UTF-8 (FLAKE-52); the fields after its last ')' are ASCII."""
    path = f'/proc/{pid}/task/{tid}/stat' if tid is not None else f'/proc/{pid}/stat'
    with open(path, 'rb') as f:
        return f.read().rsplit(b')', 1)[1].decode('ascii').split()


def comm_of(pid: int, tid: int | None = None) -> str:
    """The kernel's name of a process (or of one of its tasks), as /proc/<pid>[/task/<tid>]/comm gives it; bytes that
    are not UTF-8 kept as backslash escapes (FLAKE-52)."""
    path = f'/proc/{pid}/task/{tid}/comm' if tid is not None else f'/proc/{pid}/comm'
    return Path(path).read_bytes().decode('utf-8', 'backslashreplace').strip()


def status_lines(pid: int) -> list[str]:
    """The lines of /proc/<pid>/status; its Name line carries the process's own name unescaped, so bytes that are not
    UTF-8 are kept as backslash escapes (FLAKE-52)."""
    return Path(f'/proc/{pid}/status').read_bytes().decode('utf-8', 'backslashreplace').splitlines()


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


def _whole_stat(pid: int) -> list[bytes] | bool | None:
    """`stat_fields` of a whole stat line, one that its one newline ends and that has fields after a start time in digits;
    False when /proc has no such process, None (unknown) for every other error or content."""
    try:
        with open(f'/proc/{pid}/stat', 'rb') as f:
            raw = f.read()
    except OSError as exc:
        return False if exc.errno in (errno.ENOENT, errno.ESRCH) else None
    fields = raw.rpartition(b')')[2].split()
    return fields if raw.find(b'\n') == len(raw) - 1 and len(fields) > 20 and fields[19].isdigit() else None


def same_process(pid: int, start) -> bool | None:
    """Whether the process `pid` that started at `start` is still there (a zombie is): False only when /proc has no such
    process or a whole stat line shows another start time; None (unknown) for every other error or content."""
    fields, start = _whole_stat(pid), str(start).encode()
    if not fields:
        return fields
    return fields[19] == start if start.isdigit() else None


def children() -> tuple[list[tuple[int, int]], bool]:
    """((pid, start time) of this process's direct children, one not waited for included, by pid; whether the look was whole).
    One pass over /proc: a process that lives through it is listed, which /proc/<pid>/task/<tid>/children does not promise while
    processes run (proc(5)). A process that is no more is no child. One that was not read whole may be one: those listed are
    children all the same, but that there is no other is unknown."""
    mine, out, whole = str(os.getpid()).encode(), [], True
    try:
        pids = sorted(int(name) for name in os.listdir('/proc') if name.isdigit())
    except OSError:
        return [], False
    for pid in pids:
        fields = _whole_stat(pid)
        whole = whole and fields is not None
        if fields and fields[1] == mine:
            out.append((pid, int(fields[19])))
    return out, whole


def all_children() -> list[tuple[int, int]]:
    """`children` of a whole look; OSError for one that was not."""
    known, whole = children()
    if not whole:
        raise OSError('the children of this process were not read whole')
    return known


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


def lineage(pid: int, start: str) -> list[tuple[int, str]] | None:
    """(pid, start_time) of every ancestor of the process (`pid`, `start`), nearest first, or None when they could not
    be read for that process (C5FIX3-R-100): its parent and its start time come from one read of its stat, so a pid
    reaped and reused since is never read for it, and a read that fails, there or up the chain, leaves the ancestry
    unknown, never shorter (a chain without the runner reads 'not a descendant')."""
    try:
        f = stat_fields(pid)
        if f[19] != start:
            return None
        out, cur = [], int(f[1])
        while cur > 0:
            if len(out) > 4096:  # no consistent chain is this deep: pids reused during the walk
                return None
            g = stat_fields(cur)
            out.append((cur, g[19]))
            cur = int(g[1])
        return out
    except (OSError, ValueError, IndexError):
        return None


@contextlib.contextmanager
def proc_dir(pid: int) -> Iterator[int]:
    """A descriptor of the directory /proc/<pid> (DC-NG-ANCHOR A1), for the readers below, closed when the context
    ends. It names the process that had the pid when it was opened: once that process is reaped, every read relative to
    it fails ESRCH, even when the pid names another process by then. An open that fails raises at the entry."""
    d = os.open(f'/proc/{pid}', os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    try:
        yield d
    finally:
        os.close(d)


def read_at(d: int, rel: str) -> bytes:
    """The bytes of the file `rel` below the process directory `d` (`proc_dir`), opened relative to it, not by name."""
    fd = os.open(rel, os.O_RDONLY | os.O_CLOEXEC, dir_fd=d)
    try:
        chunks = []
        while chunk := os.read(fd, 65536):
            chunks.append(chunk)
        return b''.join(chunks)
    finally:
        os.close(fd)


def stat_at(d: int, tid: int | None = None) -> list[str]:
    """`stat_fields` of the process of the directory `d`, or of its task `tid`, read relative to `d`."""
    raw = read_at(d, 'stat' if tid is None else f'task/{tid}/stat')
    return raw.rsplit(b')', 1)[1].decode('ascii').split()


def start_at(d: int) -> str:
    """`start_time` of the process of the directory `d`, read relative to it."""
    return stat_at(d)[19]


def cgroup_at(d: int) -> str:
    """The `0::` cgroup of the process of the directory `d`, read relative to it. Unlike `cgroup_of`, a read that fails
    raises, and so does a file without a `0::` line (ValueError): never ''."""
    for line in read_at(d, 'cgroup').decode().splitlines():
        if line.startswith('0::'):
            return line[3:]
    raise ValueError('no 0:: line in the cgroup file')


def tasks_at(d: int) -> list[int]:
    """The task ids of the process of the directory `d`: its task directory, opened relative to `d`, listed and closed.
    A task directory opened before its process was reaped lists nothing after."""
    t = os.open('task', os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC, dir_fd=d)
    try:
        return [int(name) for name in os.listdir(t)]
    finally:
        os.close(t)


def comm_at(d: int, tid: int | None = None) -> str:
    """`comm_of` the process of the directory `d`, or of its task `tid`, read relative to `d`."""
    raw = read_at(d, 'comm' if tid is None else f'task/{tid}/comm')
    return raw.decode('utf-8', 'backslashreplace').strip()


def lineage_at(d: int, start: str) -> list[tuple[int, str]] | None:
    """`lineage` of the process of the directory `d` whose start time is `start`: its parent and its start time from one
    stat read relative to `d`, the ancestors above that parent by pid as `lineage` reads them; None when a read fails or
    the start time differs (unknown, never shorter)."""
    try:
        f = stat_at(d)
        if f[19] != start:
            return None
        out, cur = [], int(f[1])
        while cur > 0:
            if len(out) > 4096:  # no consistent chain is this deep: pids reused during the walk
                return None
            g = stat_fields(cur)
            out.append((cur, g[19]))
            cur = int(g[1])
        return out
    except (OSError, ValueError, IndexError):
        return None


def cgroup_of(pid: int) -> str:
    try:
        for line in Path(f'/proc/{pid}/cgroup').read_text().splitlines():
            if line.startswith('0::'):
                return line[3:]
    except OSError:
        pass
    return ''


def process_cgroup(pid: int) -> str | None:
    """The cgroup of `pid` (its `0::` line of /proc/<pid>/cgroup, '' without one), or None when the process is gone
    (ENOENT, ESRCH). Any other OSError is raised: unlike cgroup_of, a read that failed is never '' (DC-LOW24-CLEANUP-3
    E3, the cleanup paths' form)."""
    try:
        text = Path(f'/proc/{pid}/cgroup').read_text()
    except OSError as exc:
        if exc.errno in (errno.ENOENT, errno.ESRCH):
            return None
        raise
    for line in text.splitlines():
        if line.startswith('0::'):
            return line[3:]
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
    """Write `data` as JSON through a temporary file and a rename, so a reader never sees half a record. The temporary
    name is this thread's own: two threads persisting one record never write one file (C5FIX-206)."""
    path.parent.mkdir(parents=True, exist_ok=True)
    part = path.with_name(f'.{path.name}.{os.getpid()}.{threading.get_ident()}.part')
    with open(part, 'w', encoding='utf-8') as f:
        json.dump(data, f, indent=2, ensure_ascii=False)
        f.write('\n')
        f.flush()
        os.fsync(f.fileno())
    os.replace(part, path)


def write_json_new(path: Path, data) -> None:
    """Write `data` as JSON into a NEW file (exclusive create: an existing record is never replaced), flushed and
    synced; the file's close error is raised after the write's (its context)."""
    with open(path, 'x', encoding='utf-8') as f:
        json.dump(data, f, indent=2, ensure_ascii=False)
        f.write('\n')
        f.flush()
        os.fsync(f.fileno())


def append_jsonl(path: Path, data) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, 'a', encoding='utf-8') as f:
        f.write(json.dumps(data, ensure_ascii=False) + '\n')
        f.flush()


# The gate a registered child starts behind: it waits for one byte on a pipe and only then execs the command, so the
# child is registered (by pid and start time, which exec keeps) before it runs anything. If the parent dies first, the
# pipe closes empty and the gate exits 125 without running the command. Python ignores SIGPIPE and SIGXFSZ, and exec
# keeps ignored signals: the gate restores their defaults first, as a plain spawn would leave them.
GATE = ('import os, signal, sys\nfd = int(sys.argv[1])\ngo = os.read(fd, 1) == b"1"\nos.close(fd)\n'
        'if not go:\n    sys.exit(125)\n'
        'for s in (signal.SIGPIPE, signal.SIGXFSZ):\n    signal.signal(s, signal.SIG_DFL)\n'
        'try:\n    os.execvp(sys.argv[2], sys.argv[2:])\n'
        'except OSError as exc:\n    print(f"m4measure: cannot run {sys.argv[2]}: {exc}", file=sys.stderr)\n    sys.exit(127)\n')


class Gated:
    """A child started behind GATE (after `prefix`, e.g. a systemd-run that execs it): `release()` lets it exec its
    command, `abort()` makes it exit 125 unrun."""
    def __init__(self, argv: list[str], prefix: list[str] | tuple = (), **popen):
        r, self.w = os.pipe()
        try:
            self.child = subprocess.Popen([*prefix, sys.executable, '-c', GATE, str(r), *argv], pass_fds=(r,), **popen)
        except BaseException:
            # DC-PK1-LIFE P5 (PK1-R-310): a spawn that failed leaves neither end; the write end's holder cleared first,
            # each close in its own boundary, a close's error raised after the spawn's (its context), never instead.
            w, self.w = self.w, None
            try:
                os.close(r)
            finally:
                os.close(w)
            raise
        os.close(r)

    def release(self) -> None:
        """DC-PK1-LIFE N3 (PK1-R-212): the holder cleared before its close, so an abort after a release that failed
        never closes the pipe twice; a write that failed is raised before its close's error (its context)."""
        w, self.w = self.w, None
        try:
            os.write(w, b'1')
        finally:
            os.close(w)

    def abort(self) -> None:
        w, self.w = self.w, None
        if w is not None:
            os.close(w)

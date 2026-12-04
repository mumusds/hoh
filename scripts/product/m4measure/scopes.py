"""Transient scopes the measured run starts in the real user manager (ADR-042 decision 4 amendment, C5F-2).

The product starts its host in a transient scope of the user's manager (`systemd-run --user --scope -p Delegate=yes`,
hoh-client), and tests start private managers and nested measurements the same way: each lands in a slice of the real
manager (app.slice by default), outside the work and phase scopes the measurement registered. The guardian watches the
manager's slices (inotify IN_CREATE, and a rescan at each noise sample for anything the event queue missed) and looks at
each new scope once, at its first sight: the scope's cgroup path and (device, inode), and each process in its cgroup
subtree with its start time, its cgroup and its ancestry chain, read twice so that the second read confirms every link
(pid and start time) of the first. admission.scope_proof judges that observation; the guardian registers a proven scope
(role `descendant`), so that from then on its load is HoH's and the cleanup ends and proves it like every registered
scope. A scope that was not proven at its first sight is never looked at again: its runnable tasks stay unregistered load.

Scopes that existed when the watch began (the baseline) are never first seen: whatever runs in them stays outside the
tree. Only `.scope` directories below the manager's `.slice` directories are candidates: a service unit (forked by the
manager, never a descendant of the runner) and a cgroup a process made for itself (no unit) are not.
"""
from __future__ import annotations
import ctypes, os, re, struct, time
import lifecycle
from deadline import Deadline
from proc import cgroup_of, parent, start_time

IN_MOVED_TO = 0x00000080
IN_CREATE = 0x00000100
IN_Q_OVERFLOW = 0x00004000
IN_IGNORED = 0x00008000
IN_ONLYDIR = 0x01000000
IN_ISDIR = 0x40000000
IN_CLOEXEC = 0o2000000
IN_NONBLOCK = 0o4000
EVENT = struct.Struct('iIII')
# How long a new scope is looked at again while systemd is still attaching its first process, or a member could not be
# read (it ended between the listing and the read): then its first sight is decided with what was seen.
YOUNG_S = 2.0
MANAGER = re.compile(r'user@\d+\.service')


def manager_root(cgroup: str) -> str | None:
    """The real user manager's cgroup (`.../user@<uid>.service`) that contains `cgroup` (the guardian's), or None."""
    parts = lifecycle.cgroup_path(cgroup).split('/')
    for i in range(len(parts) - 1, 0, -1):
        if MANAGER.fullmatch(parts[i]):
            return '/'.join(parts[:i + 1])
    return None


class Inotify:
    """inotify(7) through libc: directory creations in the watched cgroup directories (cgroupfs reports mkdir)."""
    def __init__(self):
        libc = ctypes.CDLL(None, use_errno=True)
        self._add = libc.inotify_add_watch
        self._add.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_uint32]
        self._add.restype = ctypes.c_int
        fd = libc.inotify_init1(IN_CLOEXEC | IN_NONBLOCK)
        if fd < 0:
            err = ctypes.get_errno()
            raise OSError(err, f'inotify_init1: {os.strerror(err)}')
        self.fd = fd

    def add(self, path: str) -> int:
        wd = self._add(self.fd, os.fsencode(path), IN_CREATE | IN_MOVED_TO | IN_ONLYDIR)
        if wd < 0:
            err = ctypes.get_errno()
            raise OSError(err, f'inotify_add_watch {path}: {os.strerror(err)}')
        return wd

    def read(self) -> list[tuple[int, int, str]]:
        out = []
        while True:
            try:
                buf = os.read(self.fd, 1 << 16)
            except BlockingIOError:
                return out
            i = 0
            while i + EVENT.size <= len(buf):
                wd, mask, _cookie, size = EVENT.unpack_from(buf, i)
                name = buf[i + EVENT.size:i + EVENT.size + size].rstrip(b'\0').decode('utf-8', 'surrogateescape')
                i += EVENT.size + size
                out.append((wd, mask, name))

    def close(self) -> None:
        os.close(self.fd)


def lineage(pid: int, runner_pid: int) -> list[list]:
    """[pid, start time] of each ancestor of `pid`, nearest first, up to the runner's pid (included) or pid 1."""
    out, cur = [], parent(pid)
    while cur > 0:
        out.append([cur, start_time(cur)])
        if cur in (runner_pid, 1):
            break
        cur = parent(cur)
    return out


def members(path: str, ident: tuple[int, int]) -> list[int] | None:
    """Every pid in the cgroup subtree at `path`, listed beneath a descriptor whose inode is `ident`; None when that
    cgroup is gone or replaced."""
    try:
        dfd = os.open(lifecycle.cgroup_dir(path), os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    except (FileNotFoundError, NotADirectoryError):
        return None
    try:
        if not lifecycle.same(dfd, ident):
            return None
        pids: list[int] = []
        for _dirpath, _dirs, _files, sub in os.fwalk('.', dir_fd=dfd):
            try:
                fd = os.open('cgroup.procs', os.O_RDONLY | os.O_CLOEXEC, dir_fd=sub)
            except OSError:
                continue
            try:
                pids.extend(int(x) for x in os.read(fd, 1 << 20).split())
            except OSError:
                continue
            finally:
                os.close(fd)
        return pids
    finally:
        os.close(dfd)


def member(pid: int, runner_pid: int) -> dict | None:
    """One process of a scope: its start time, cgroup and ancestry chain, read through a pidfd held over two reads of
    the chain that must agree; None when it ended or changed in between (the look is then incomplete)."""
    try:
        fd = os.pidfd_open(pid)
    except (ProcessLookupError, PermissionError):
        return None
    try:
        start = start_time(pid)
        cgroup = cgroup_of(pid)
        chain = lineage(pid, runner_pid)
        again = lineage(pid, runner_pid)
        if chain != again or start_time(pid) != start or lifecycle.ended(fd) or not cgroup:
            return None
        return {'pid': pid, 'start': start, 'cgroup': cgroup, 'chain': chain}
    except (OSError, ValueError, IndexError):
        return None
    finally:
        os.close(fd)


def look(path: str, runner_pid: int) -> dict:
    """One look at the scope at `path`: state `gone`, `empty` (no process yet), `incomplete` (a process could not be
    read, or the cgroup was replaced during the look) or `observed` with the cgroup identity and every member."""
    ident = lifecycle.cgroup_id(path)
    if ident is None:
        return {'state': 'gone'}
    pids = members(path, ident)
    if pids is None:
        return {'state': 'gone'}
    if not pids:
        return {'state': 'empty', 'dev': ident[0], 'ino': ident[1]}
    found = []
    for pid in sorted(set(pids)):
        m = member(pid, runner_pid)
        if m is None:
            return {'state': 'incomplete', 'dev': ident[0], 'ino': ident[1], 'unread': pid}
        found.append(m)
    if lifecycle.cgroup_id(path) != ident:
        return {'state': 'incomplete', 'dev': ident[0], 'ino': ident[1], 'replaced': True}
    return {'state': 'observed', 'dev': ident[0], 'ino': ident[1], 'members': found}


class Watch:
    """New `.scope` cgroups below the real manager's slices since the watch began, each to be looked at once."""
    def __init__(self, root: str):
        self.root = lifecycle.cgroup_path(root)
        self.slices: dict[int, str] = {}
        self.watched: set[str] = set()
        self.seen: set[str] = set()
        self.baseline: list[str] = []
        self.pending: dict[str, float] = {}   # scope cgroup -> monotonic time of its first listing
        self.overflows = 0
        try:
            self.inotify: Inotify | None = Inotify()
            self.mode = 'inotify'
        except OSError as exc:  # the rescan at each sample still finds every scope, only later
            self.inotify = None
            self.mode = f'rescan only ({exc})'
        self._starting = True
        self._slice(self.root)
        self._starting = False

    def fileno(self) -> int | None:
        return self.inotify.fd if self.inotify else None

    def _slice(self, path: str) -> None:
        if path in self.watched:
            return
        self.watched.add(path)
        if self.inotify is not None:
            try:
                self.slices[self.inotify.add(str(lifecycle.cgroup_dir(path)))] = path
            except OSError:
                pass  # gone already, or the watch limit: the rescan still lists what it can
        self._list(path)

    def _list(self, path: str) -> None:
        try:
            with os.scandir(lifecycle.cgroup_dir(path)) as it:
                names = [e.name for e in it if e.is_dir(follow_symlinks=False)]
        except (FileNotFoundError, NotADirectoryError):
            self.watched.discard(path)
            return
        for name in names:
            self._entry(path, name)

    def _entry(self, parent_path: str, name: str) -> None:
        path = parent_path.rstrip('/') + '/' + name
        if name.endswith('.slice'):
            self._slice(path)
        elif name.endswith('.scope') and path not in self.seen:
            self.seen.add(path)
            if self._starting:
                self.baseline.append(path)
            else:
                self.pending[path] = time.monotonic()

    def drain(self) -> None:
        """Take the queued directory events; an overflowed queue is answered by a full rescan."""
        if self.inotify is None:
            return
        for wd, mask, name in self.inotify.read():
            if mask & IN_Q_OVERFLOW:
                self.overflows += 1
                self.rescan()
            elif mask & IN_IGNORED:
                gone = self.slices.pop(wd, None)
                if gone:
                    self.watched.discard(gone)
            elif mask & IN_ISDIR and wd in self.slices:
                self._entry(self.slices[wd], name)

    def rescan(self) -> None:
        for path in sorted(self.watched | {self.root}):
            self._list(path)

    def young(self) -> bool:
        """Whether a pending scope may still get its first process soon (the caller looks again shortly)."""
        return any(not Deadline.after(YOUNG_S, t).reached() for t in self.pending.values())

    def close(self) -> None:
        if self.inotify is not None:
            self.inotify.close()
            self.inotify = None

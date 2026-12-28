"""Transient scopes and services the measured run starts in the real user manager (ADR-042 decisions 4a and 4b).

The product starts its host in a transient scope of the user's manager (`systemd-run --user --scope -p Delegate=yes`,
hoh-client), and tests start private managers and nested measurements the same way: each lands in a slice of the real
manager (app.slice by default), outside the work and phase scopes the measurement registered. The guardian watches the
manager's slices (inotify IN_CREATE, and a rescan at each noise sample for anything the event queue missed) and looks at
each new unit cgroup once, at its first sight: the cgroup's path and (device, inode), and each process in its cgroup
subtree with its start time, its cgroup and its ancestry chain, read twice so that the second read confirms every link
(pid and start time) of the first, and its cgroup read again after both (one snapshot, C5FIX-101). A member list that
cannot be read, a child cgroup the walk cannot enter, or any other error that is not a removed cgroup, makes the look
incomplete (C5FIX-100). A slice the watch cannot list when it starts raises, so there is no baseline and no measurement;
a later failure is recorded. admission.scope_proof
judges that observation; the guardian registers a proven unit (role `descendant`), so that from then on its load is
HoH's and the cleanup ends and proves it like every registered scope. A cgroup object not proven at its first sight is
never looked at again: its runnable tasks stay unregistered load.

What the watch lists is a cgroup object, (path, device, inode): a cgroup made at the path of one listed before is a new
candidate (C5FIX-200). Objects that existed when the watch began (the baseline) are never first seen: whatever runs in
them stays outside the tree. Only `.scope` and `.service` directories below the manager's `.slice` directories are
candidates (a cgroup a process made for itself has no unit); a service is forked by the manager, so only the
measurement's mark in its unit environment can prove it (decision 4b).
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


class Unreadable(Exception):
    """A part of a cgroup subtree's member list could not be read: the look is incomplete."""


GONE = lifecycle.PROCS_GONE  # the one removed-cgroup set: ENOENT and ENODEV, empty, no member is missed


def _gone(exc: OSError) -> bool:
    """A removed cgroup: the same set members() already treats as empty, not as unread."""
    return isinstance(exc, (FileNotFoundError, NotADirectoryError)) or exc.errno in GONE


def _incomplete(exc: OSError, ident: tuple[int, int] | None) -> dict:
    out = {'state': 'incomplete', 'unreadable': str(exc)}
    if ident is not None:
        out['dev'], out['ino'] = ident
    return out


def members(path: str, ident: tuple[int, int]) -> list[int] | None:
    """Every pid in the cgroup subtree at `path`, listed beneath a descriptor whose inode is `ident`; None when that
    cgroup is gone or replaced. Opening that directory, a cgroup.procs, or a child the walk cannot enter raises
    Unreadable when the error is not a removed cgroup (C5FIX-100, FLAKE-127): only a removed cgroup was empty."""
    try:
        dfd = os.open(lifecycle.cgroup_dir(path), os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    except OSError as exc:
        if isinstance(exc, (FileNotFoundError, NotADirectoryError)) or exc.errno in GONE:
            return None
        raise Unreadable(f'{path}: {exc}') from exc
    try:
        if not lifecycle.same(dfd, ident):
            return None
        errors: list[OSError] = []
        pids: list[int] = []
        for dirpath, _dirs, _files, sub in os.fwalk('.', dir_fd=dfd, onerror=errors.append):
            try:
                fd = os.open('cgroup.procs', os.O_RDONLY | os.O_CLOEXEC, dir_fd=sub)
            except OSError as exc:
                if exc.errno in GONE:
                    continue
                raise Unreadable(f'{dirpath}/cgroup.procs: {exc}') from exc
            try:
                data = b''
                while chunk := os.read(fd, 1 << 16):
                    data += chunk
            except OSError as exc:
                if exc.errno in GONE:
                    continue
                raise Unreadable(f'{dirpath}/cgroup.procs: {exc}') from exc
            finally:
                os.close(fd)
            pids.extend(int(x) for x in data.split())
        bad = [e for e in errors if e.errno not in GONE]
        if bad:
            raise Unreadable(f'a child cgroup could not be walked: {bad[0]}')
        return pids
    finally:
        os.close(dfd)


def member(pid: int, runner_pid: int) -> dict | None:
    """One process of a scope: its start time, cgroup and ancestry chain, read through a pidfd held over two reads of
    the chain that must agree and a second read of its cgroup after them (one snapshot, C5FIX-101); None when it ended,
    moved or changed in between (the look is then incomplete). Any OSError from pidfd_open raises Unreadable
    ('this process could not be held'): a thread id or a permission error is not a removed cgroup."""
    try:
        fd = os.pidfd_open(pid)
    except OSError as exc:
        raise Unreadable('this process could not be held') from exc
    try:
        start = start_time(pid)
        cgroup = cgroup_of(pid)
        chain = lineage(pid, runner_pid)
        again = lineage(pid, runner_pid)
        if chain != again or not cgroup or cgroup_of(pid) != cgroup or start_time(pid) != start or lifecycle.ended(fd):
            return None
        return {'pid': pid, 'start': start, 'cgroup': cgroup, 'chain': chain}
    except (OSError, ValueError, IndexError):
        return None
    finally:
        os.close(fd)


def look(path: str, runner_pid: int, expect: tuple[int, int] | None = None) -> dict:
    """One look at the unit cgroup at `path`: state `gone` (no cgroup, or not the object `expect` the watch listed),
    `empty` (no process yet), `incomplete` (a process or a part of the member list could not be read, or the cgroup was
    replaced during the look, or an error that is not a removed cgroup) or `observed` with the cgroup identity and
    every member. An OSError leaves through this edge only: gone, or incomplete."""
    ident = None
    try:
        ident = lifecycle.cgroup_id(path)
        if ident is None or (expect is not None and tuple(ident) != tuple(expect)):
            return {'state': 'gone'}
        try:
            pids = members(path, ident)
        except Unreadable as exc:
            return {'state': 'incomplete', 'dev': ident[0], 'ino': ident[1], 'unreadable': str(exc)}
        if pids is None:
            return {'state': 'gone'}
        if not pids:
            return {'state': 'empty', 'dev': ident[0], 'ino': ident[1]}
        found = []
        for pid in sorted(set(pids)):
            try:
                m = member(pid, runner_pid)
            except Unreadable as exc:
                return {'state': 'incomplete', 'dev': ident[0], 'ino': ident[1], 'unreadable': str(exc)}
            if m is None:
                return {'state': 'incomplete', 'dev': ident[0], 'ino': ident[1], 'unread': pid}
            found.append(m)
        if lifecycle.cgroup_id(path) != ident:
            return {'state': 'incomplete', 'dev': ident[0], 'ino': ident[1], 'replaced': True}
        return {'state': 'observed', 'dev': ident[0], 'ino': ident[1], 'members': found}
    except OSError as exc:
        if _gone(exc):
            return {'state': 'gone'}
        return _incomplete(exc, ident)


def look_unit(path: str, expect: tuple[int, int]) -> dict:
    """The first look at a service's cgroup (decision 4b): only its identity. The manager forked its processes, so they
    prove nothing either way; its proof is the mark the manager answers for, read after this. An OSError that is not a
    removed cgroup is an incomplete look."""
    ident = None
    try:
        ident = lifecycle.cgroup_id(path)
        if ident is None or tuple(ident) != tuple(expect):
            return {'state': 'gone'}
        return {'state': 'observed', 'dev': ident[0], 'ino': ident[1]}
    except OSError as exc:
        if _gone(exc):
            return {'state': 'gone'}
        return _incomplete(exc, ident)


class Watch:
    """New `.scope` and `.service` cgroup objects (path, device, inode) below the real manager's slices since the watch
    began, each to be looked at once."""
    def __init__(self, root: str):
        self.root = lifecycle.cgroup_path(root)
        self.slices: dict[int, str] = {}
        self.watched: set[str] = set()
        self.seen: set[tuple[str, tuple[int, int]]] = set()
        self.baseline: list[str] = []
        # (cgroup path, (device, inode)) -> monotonic time of its first listing
        self.pending: dict[tuple[str, tuple[int, int]], float] = {}
        self.overflows = 0
        self.faults: list[str] = []
        self.blocked: set[str] = set()
        try:
            self.inotify: Inotify | None = Inotify()
            self.mode = 'inotify'
        except OSError as exc:  # the rescan at each sample still finds every scope, only later
            self.inotify = None
            self.mode = f'rescan only ({exc})'
        self._starting = True
        try:
            self._slice(self.root)
        except BaseException:
            self.close()
            raise
        finally:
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
        except OSError as exc:
            if _gone(exc):
                self.watched.discard(path)
                return
            if self._starting:
                raise
            self.faults.append(f'{path}: {exc}')
            return
        for name in names:
            self._entry(path, name)

    def _entry(self, parent_path: str, name: str) -> None:
        path = parent_path.rstrip('/') + '/' + name
        if name.endswith('.slice'):
            self._slice(path)
            return
        if not name.endswith(('.scope', '.service')):
            return
        try:
            ident = lifecycle.cgroup_id(path)
        except OSError as exc:
            if _gone(exc):
                return
            self.faults.append(f'{path}: {exc}')
            if self._starting:
                self.blocked.add(path)
                if path not in self.baseline:
                    self.baseline.append(path)
            return
        if ident is None or (path, ident) in self.seen:
            return  # gone already (nothing ran there to see), or this object was listed before
        self.seen.add((path, ident))
        if path in self.blocked or self._starting:
            if path not in self.baseline:
                self.baseline.append(path)
            return  # unreadable at the start stays outside the proof, even once it can be stated
        self.pending[(path, ident)] = time.monotonic()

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

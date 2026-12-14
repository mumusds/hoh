"""Ownership manifest and cleanup proof of one measurement execution (CR-028 §5.1 检查进程生命周期, ADR-021; DC-M4T03B).

Containment is by cgroup, not by sampling: the wrapper starts the workload inside a transient scope of the real user
manager (hoh-m4-work-<exec>.scope, RuntimeMaxSec bounded) and each measured phase inside one of its own
(hoh-m4-phase-<exec>-<phase>.scope), each registered with its cgroup path and inode before the command runs (`scoped`).
A forked, setsid or daemonized descendant stays in its scope's cgroup however its leader ends, so nothing is found by
PGID, by session or by name. The guardian keeps the manifest of everything the measured run registered: processes by
pid and start time (held by pidfd), cgroups by path and inode, units of the private manager, scopes of the real manager
(with their cgroup and inode; among them the transient scopes and services the guardian registered at their first
sight because every process in a scope descended from the runner, or a service carried the measurement's mark, role
`descendant`, ADR-042 decisions 4a and 4b), and the test root. Cleanup touches only those exact objects:

0. every registered service (a `descendant` .service) is stopped through the real manager first (`stop --no-block`):
   the stop job cancels any pending Restart=, which a signal or a cgroup kill alone would trigger (C5FIX-356). It is
   stopped only while the manager answers the InvocationID of its first sight, or, for an invocation of it that sight
   did not see (it restarted), the measurement's mark in the unit environment; a unit of another origin at the name is
   never stopped;
1. every registered process still alive gets SIGTERM through its pidfd;
2. every registered cgroup that is still the registered inode gets cgroup.kill; every process in a registered scope's
   cgroup gets SIGTERM through a pidfd opened for it and confirmed in that cgroup after the open;
3. registered private-manager units are stopped (that manager may be dead already: recorded, not fatal);
4. a scope registered before it had a cgroup (only its name is known) is asked to stop by that name;
5. after KILL_GRACE what is still alive gets SIGKILL: each registered process through its pidfd, each registered cgroup
   still populated through cgroup.kill (the cgroup opened and its inode checked first, the file written beneath it);
6. the proof: every pidfd reports its process ended; every registered cgroup is gone, empty (populated=0), or a cgroup of
   another inode at its path (the registered object was deleted, ADR-021; the newcomer is never touched); a scope
   registered before it had a cgroup proves empty only by systemd answering that no such unit is loaded; a registered
   service proves stopped only by the manager answering it not loaded, or inactive or failed with no restart pending
   (or the unit at the name being of another origin);
7. only after that proof the registered test root is removed.

A pid or a PGID alone is never signalled (no kill, no killpg): a process whose start time did not match at registration
gets no pidfd and no signal. Should the wrapper and the guardian both die, the work scope's own RuntimeMaxSec and its
user manager end the workload (the lock files are then free, the workload bounded by its scope).
"""
from __future__ import annotations
import errno, math, os, select, shlex, signal, stat, subprocess, time
from pathlib import Path
from typing import NamedTuple
from proc import Gated, alive_as, cgroup_of, start_time
from fixture import disk

import deadline
import owned
from deadline import Deadline

CGROUP_ROOT = Path('/sys/fs/cgroup')
KILL_GRACE = 5.0
SCOPE_STOP_S = 5
VERSION_S = 15        # `systemd-run --version`, once per process
SYSTEMCTL_S = 15      # one systemctl call of a cleanup, clamped to the cleanup's deadline
SCOPED_S = 10.0       # a gated child reaching its transient scope's cgroup
ABORT_S = 10.0        # an aborted gate's systemd-run ending
PROPS = 'LoadState,ActiveState,ControlGroup,InvocationID,MainPID,Transient'  # what scope_state asks the manager
SERVICE_PROPS = 'LoadState,ActiveState,SubState,InvocationID,Environment'  # a registered service's stop and readback
RESTARTING = ('auto-restart', 'auto-restart-queued')  # the SubStates of a service waiting to be started again
MARK = 'HOH_M4_ORIGIN'  # the measurement's mark in a transient service's unit environment (decision 4b)


def marked(environment: str | None, exec_id: str | None) -> bool:
    """Whether a unit's Environment (as `systemctl show` prints it: assignments separated by spaces, quoted when they
    hold one) sets MARK to a list of exec ids holding `exec_id` (decision 4b)."""
    if not environment or not exec_id:
        return False
    try:
        words = shlex.split(environment)
    except ValueError:
        return False
    return any(w.startswith(MARK + '=') and exec_id in w.split('=', 1)[1].split() for w in words)


def pidfd_for(pid: int, start: str) -> int | None:
    """A pidfd of `pid` if it is still the process started at `start` (opened first, identity checked after)."""
    try:
        fd = os.pidfd_open(pid)
    except ProcessLookupError:
        return None
    if not alive_as(pid, start):
        os.close(fd)
        return None
    return fd


def ended(pidfd: int) -> bool:
    return bool(select.select([pidfd], [], [], 0)[0])


def cgroup_path(path: str) -> str:
    """One spelling of a cgroup path: absolute, without `.`, `..`, trailing or doubled slashes (cgroupfs has no
    symlinks, so the lexical form is the directory the kernel resolves)."""
    return os.path.normpath('/' + path.lstrip('/'))


def cgroup_dir(path: str) -> Path:
    return CGROUP_ROOT / cgroup_path(path).lstrip('/')


def cgroup_form(filename, root: Path | None = None) -> str:
    """One cgroup-path spelling for an error row: '/' plus the path under the cgroup root.

    A walk error's filename is an absolute filesystem path. A read error is already stored as
    '/' + relative_to(root). Both become that spelling. Nothing is resolved: a removed path has
    no directory to resolve, and a path outside root stays a lexical absolute path."""
    root = CGROUP_ROOT if root is None else Path(root)
    if filename in (None, ''):
        return ''
    text = os.fspath(filename)
    root_s = os.fspath(root).rstrip('/')
    if text == root_s:
        return '/'
    prefix = root_s + '/'
    if text.startswith(prefix):
        return '/' + text[len(prefix):]
    if text.startswith('/'):
        return os.path.normpath(text)
    return '/' + text


def cgroup_id(path: str) -> tuple[int, int] | None:
    """(device, inode) of the cgroup directory at `path` (ADR-021): the identity of the object, None when it is gone.
    Any other OSError of the stat is raised, at the step `identity stat` (`caught_cgroup_id` reads it)."""
    try:
        st = os.stat(cgroup_dir(path))
    except FileNotFoundError:
        return None
    except OSError as exc:
        raise at_step(exc, 'identity stat', False)
    return st.st_dev, st.st_ino


def cgroup_ino(path: str) -> int | None:
    ident = cgroup_id(path)
    return ident[1] if ident else None


def same(fd: int, ident) -> bool:
    st = os.fstat(fd)
    return (st.st_dev, st.st_ino) == tuple(ident)


class Fault(NamedTuple):
    """One caught primitive failure (DC-LOW24-CLEANUP-2 D1, D3): what was not done, the step the primitive itself
    names, its errno and its message. No caller names a step: a fault of a primitive that was replaced (a test
    double) has none, and the fault matrices fail on such a fault."""
    what: str
    step: str
    errno: int | None
    text: str

    def render(self) -> str:
        """`step=<step>; errno=<NAME>: <message>`, the parts that are known."""
        code = errno.errorcode.get(self.errno, '') if self.errno is not None else ''
        parts = [part for part in (f'step={self.step}' if self.step else '', f'errno={code}' if code else '') if part]
        return f'{"; ".join(parts)}: {self.text}' if parts else self.text


class Observation(NamedTuple):
    """What one caught primitive call saw (D2): its outcome, its fault or None, and whether the registered dev/inode
    matched under that call's own open descriptor. It is about that call only; nothing of it is kept for a later
    decision."""
    outcome: object
    fault: Fault | None
    confirmed: bool

    def recorded(self):
        """The action record of the call: its outcome, or `error: <step, errno, message>`."""
        return self.outcome if self.fault is None else f'error: {self.fault.render()}'


class _At(NamedTuple):
    step: str
    confirmed: bool


def at_step(exc: OSError, step: str, confirmed: bool = False) -> OSError:
    """Where a raising primitive failed: its step, and whether the registered dev/inode had matched under its own
    descriptor by then. It travels on the OSError the primitive raises (type and errno unchanged); `observed`, in
    the caught form of that same call, turns it into the call's Observation. Callers never read it."""
    exc.cgroup_at = _At(step, confirmed)
    return exc


def observed(exc: OSError, outcome, what: str) -> Observation:
    """The Observation of the call that raised `exc`, with the step and confirmation its primitive named (`at_step`)."""
    at = getattr(exc, 'cgroup_at', None) or _At('', False)
    return Observation(outcome, Fault(what, at.step, exc.errno, str(exc)), at.confirmed)


class _Failed(str):
    """The `error: step=...; errno=...: ...` text of cgroup_kill, which never raises (C1). Like `at_step` on a raised
    OSError it carries that call's Observation, for caught_cgroup_kill only."""
    observation: Observation


class Ledger:
    """One registered object's append-only fault ledger (DC-LOW24-CLEANUP-2 D1). Each caught primitive failure is
    added where it happened, with its phase, in order; only a repeat of the same (phase, step, errno) is left out,
    the first kept. Nothing is overwritten, and nothing is left out because a later read may report it. A ledger
    with any entry fails the proof."""

    def __init__(self):
        self.entries: list[tuple[str, Fault]] = []

    def add(self, phase: str, fault: Fault | None) -> None:
        if fault is None:
            return
        if any((p, f.step, f.errno) == (phase, fault.step, fault.errno) for p, f in self.entries):
            return
        self.entries.append((phase, fault))

    def lines(self, label: str) -> list[str]:
        """One problem line per entry, in order, each naming its phase, step and errno."""
        return [f'{label} {phase}: {fault.what}: {fault.render()}' for phase, fault in self.entries]

    def __bool__(self) -> bool:
        return bool(self.entries)


def populated(path: str) -> bool | None:
    """populated from cgroup.events; None when the cgroup is gone."""
    try:
        for line in (cgroup_dir(path) / 'cgroup.events').read_text().splitlines():
            if line.startswith('populated '):
                return line.split()[1] == '1'
    except FileNotFoundError:
        return None
    except OSError as exc:
        if exc.errno == errno.ENODEV:  # removed after the open (FLK-19)
            return None
        raise
    return None


def cgroup_state(path: str, ident: tuple[int, int]) -> str:
    """removed (no cgroup at the path), replaced (another inode: the registered one was deleted), empty or populated;
    read beneath a descriptor of the directory whose inode was checked, so the answer is about the registered object.

    PROCS_GONE (ENOENT, ENODEV) at any step is removed: cgroupfs returns ENODEV from the open of a dead node as well as
    from a read after the cgroup went away. Any other OSError is raised with its step (`at_step`): `directory open` and
    `identity check` before the dev/inode matched, `cgroup.events open` and `cgroup.events read` after it."""
    try:
        dfd = os.open(cgroup_dir(path), os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    except OSError as exc:
        if procs_gone(exc):
            return 'removed'
        raise at_step(exc, 'directory open', False)
    try:
        try:
            matched = same(dfd, ident)
        except OSError as exc:
            if procs_gone(exc):
                return 'removed'
            raise at_step(exc, 'identity check', False)
        if not matched:
            return 'replaced'
        try:
            fd = os.open('cgroup.events', os.O_RDONLY | os.O_CLOEXEC, dir_fd=dfd)
        except OSError as exc:
            if procs_gone(exc):
                return 'removed'
            raise at_step(exc, 'cgroup.events open', True)
        try:
            text = os.read(fd, 4096).decode()
        except OSError as exc:
            if procs_gone(exc):  # cgroupfs: the cgroup was removed after the open (FLK-19)
                return 'removed'
            raise at_step(exc, 'cgroup.events read', True)
        finally:
            os.close(fd)
        pop = next((line.split()[1] for line in text.splitlines() if line.startswith('populated ')), '0')
        return 'populated' if pop == '1' else 'empty'
    finally:
        os.close(dfd)


def caught_cgroup_state(path: str, ident: tuple[int, int]) -> Observation:
    """cgroup_state for cleanup and reap (D2, D3): never raises. A non-GONE OSError is the outcome 'unreadable' with
    the fault its step named; `confirmed` is whether this call matched the dev/inode under its own descriptor."""
    try:
        outcome = cgroup_state(path, ident)
    except OSError as exc:
        return observed(exc, 'unreadable', 'cgroup state unreadable')
    return Observation(outcome, None, outcome in ('populated', 'empty'))


def _kill_failed(exc: OSError, step: str, confirmed: bool) -> str:
    seen = observed(at_step(exc, step, confirmed), 'error', 'cgroup.kill failed')
    text = _Failed(seen.recorded())
    text.observation = seen
    return text


def cgroup_kill(path: str, ident: tuple[int, int]) -> str:
    """cgroup.kill of the registered cgroup only: written beneath a descriptor of the directory whose inode matched.

    PROCS_GONE (ENOENT, ENODEV) at any step is `removed`. Any other OSError is `error: step=...; errno=...: ...`,
    never raised: a directory that cannot be opened is not `removed` and is not ours to kill (DC-LOW24-CLEANUP C1)."""
    try:
        dfd = os.open(cgroup_dir(path), os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    except OSError as exc:
        if procs_gone(exc):
            return 'removed'
        return _kill_failed(exc, 'directory open', False)
    try:
        try:
            matched = same(dfd, ident)
        except OSError as exc:
            if procs_gone(exc):
                return 'removed'
            return _kill_failed(exc, 'identity check', False)
        if not matched:
            return 'replaced'
        try:
            fd = os.open('cgroup.kill', os.O_WRONLY | os.O_CLOEXEC, dir_fd=dfd)
        except OSError as exc:
            if procs_gone(exc):
                return 'removed'
            return _kill_failed(exc, 'cgroup.kill open', True)
        try:
            try:
                os.write(fd, b'1')
            except OSError as exc:
                if procs_gone(exc):
                    return 'removed'
                return _kill_failed(exc, 'kill write', True)
            return 'killed'
        finally:
            os.close(fd)
    finally:
        os.close(dfd)


def caught_cgroup_kill(path: str, ident: tuple[int, int]) -> Observation:
    """cgroup_kill for cleanup and reap: never raises. 'killed' is confirmed (written beneath the matched inode)."""
    try:
        result = cgroup_kill(path, ident)
    except OSError as exc:  # a replaced primitive that raises
        return observed(exc, 'error', 'cgroup.kill failed')
    seen = getattr(result, 'observation', None)
    if seen is not None:
        return seen
    if isinstance(result, str) and result.startswith('error:'):  # a replaced primitive's error text: no step
        return Observation('error', Fault('cgroup.kill failed', '', None, result[len('error:'):].strip()), False)
    return Observation(result, None, result == 'killed')


# ENOENT: the path was already gone at open. ENODEV: cgroupfs returns this from os.read of a cgroup.procs whose
# cgroup was removed after the open (FLK-19, FLAKE-64), and from open of a dead kernfs node. Either one means that
# cgroup was removed and was empty, so no member is missed. One set for every reader in this package.
PROCS_GONE = (errno.ENOENT, errno.ENODEV)


def procs_gone(exc: BaseException) -> bool:
    """True only for that removed-cgroup case. Any other OSError is a member list that was not read."""
    return isinstance(exc, OSError) and exc.errno in PROCS_GONE


# /proc stat and status, for the envelope and setup member loops only. ENOENT or ESRCH means the process ended
# between the member list and the read. ESRCH is not a cgroup-gone errno and is not in PROCS_GONE.
PROC_GONE = (errno.ENOENT, errno.ESRCH)


def proc_gone(exc: BaseException) -> bool:
    """True when /proc says the process is gone. Any other OSError on that read is not a silent skip."""
    return isinstance(exc, OSError) and exc.errno in PROC_GONE


def _procs_walk_error(exc: OSError) -> None:
    """os.walk / os.fwalk onerror. A removed cgroup is skipped. Any other error aborts the walk (`subtree walk`)."""
    if not procs_gone(exc):
        raise at_step(exc, 'subtree walk', False)


def read_cgroup_procs(path: Path) -> list[int]:
    """The pids in one cgroup.procs. ENOENT or ENODEV means that cgroup was removed and was empty.
    Any other OSError is raised (`cgroup.procs read`): an unreadable member list is not an empty one."""
    try:
        text = Path(path).read_text()
    except OSError as exc:
        if procs_gone(exc):
            return []
        raise at_step(exc, 'cgroup.procs read', False)
    return [int(x) for x in text.split()]


def walk_cgroup_procs(top: Path):
    """(directory, pids) for every cgroup under `top`. A removed cgroup is skipped. Any other walk or read error is
    raised, so an unlistable child is not an empty subtree."""
    for dirpath, _dirs, files in os.walk(top, onerror=_procs_walk_error):
        if 'cgroup.procs' not in files:
            continue
        yield dirpath, read_cgroup_procs(Path(dirpath) / 'cgroup.procs')


def caught_cgroup_id(path: str) -> Observation:
    """cgroup_id for the reap scan (D3): the outcome is the (dev, ino) at the path, or None when it is gone (PROCS_GONE
    included); a failed stat is the fault `identity stat`. Never confirmed: a path stat is not a descriptor."""
    try:
        return Observation(cgroup_id(path), None, False)
    except OSError as exc:
        if procs_gone(exc):
            return Observation(None, None, False)
        return observed(exc, None, 'cgroup identity unreadable')


def caught_walk_cgroup_procs(top: Path) -> Observation:
    """walk_cgroup_procs for the reap scan (D3): the outcome is every pid read before a fault, the fault its step
    (`subtree walk`, `cgroup.procs read`). Never raises; never confirmed (a path walk)."""
    pids: list[int] = []
    try:
        for _dirpath, found in walk_cgroup_procs(top):
            pids += found
    except OSError as exc:
        return observed(exc, pids, 'cgroup members unreadable')
    return Observation(pids, None, False)


def cgroup_signal(path: str, ident: tuple[int, int], sig) -> dict | str:
    """`sig` to every process of the registered cgroup's subtree, each through a pidfd opened for it and confirmed in
    that subtree after the open (never a bare pid); the directory is walked beneath a descriptor whose inode matched.

    PROCS_GONE (ENOENT or ENODEV) at the directory open, the identity check or the walk's root is `removed`; a
    cgroup.procs that is gone at open or at read was removed and was empty: that cgroup is skipped. Any other OSError
    is raised with its step (`at_step`), including a child directory the walk cannot open (`subtree walk`). An
    unreadable member list is not treated as no processes (FLAKE-64)."""
    out = {'signalled': 0, 'ended': 0, 'skipped': 0}
    try:
        dfd = os.open(cgroup_dir(path), os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    except OSError as exc:
        if procs_gone(exc):
            return 'removed'
        raise at_step(exc, 'directory open', False)
    try:
        try:
            matched = same(dfd, ident)
        except OSError as exc:
            if procs_gone(exc):
                return 'removed'
            raise at_step(exc, 'identity check', False)
        if not matched:
            return 'replaced'
        path = cgroup_path(path)
        prefix = path.rstrip('/') + '/'
        walk = os.fwalk('.', dir_fd=dfd, onerror=_procs_walk_error)
        try:
            while True:
                try:
                    _dirpath, _dirs, _files, sub = next(walk)
                except StopIteration:
                    break
                except OSError as exc:
                    if procs_gone(exc):  # the walk's root: the cgroup went away after the identity check
                        return 'removed'
                    raise at_step(exc, 'subtree walk', True)
                try:
                    fd = os.open('cgroup.procs', os.O_RDONLY | os.O_CLOEXEC, dir_fd=sub)
                except OSError as exc:
                    if procs_gone(exc):
                        continue
                    raise at_step(exc, 'cgroup.procs open', True)
                try:
                    try:
                        raw = os.read(fd, 1 << 20)
                    except OSError as exc:
                        if procs_gone(exc):
                            continue
                        raise at_step(exc, 'cgroup.procs read', True)
                finally:
                    os.close(fd)
                for pid in (int(x) for x in raw.split()):
                    try:
                        pfd = os.pidfd_open(pid)
                    except (ProcessLookupError, PermissionError):
                        out['ended'] += 1
                        continue
                    except OSError as exc:
                        raise at_step(exc, 'pidfd open', True)
                    try:
                        cg = cgroup_of(pid)
                        inside = cg == path or cg.startswith(prefix)
                        try:
                            inside = inside and cgroup_id(path) == tuple(ident)
                        except OSError as exc:
                            if not procs_gone(exc):
                                raise at_step(exc, 'identity stat', True)
                            inside = False
                        if inside:
                            out[{'signalled': 'signalled', 'ended': 'ended'}.get(send(pfd, sig), 'skipped')] += 1
                        else:
                            out['skipped'] += 1
                    finally:
                        os.close(pfd)
        finally:
            walk.close()
        return out
    finally:
        os.close(dfd)


def caught_cgroup_signal(path: str, ident: tuple[int, int], sig) -> Observation:
    """cgroup_signal for cleanup and reap: never raises. A non-GONE OSError is the outcome 'error' with the fault its
    step named; a member list read beneath the matched inode (a dict) is confirmed."""
    try:
        outcome = cgroup_signal(path, ident, sig)
    except OSError as exc:
        return observed(exc, 'error', 'cgroup.procs unreadable')
    return Observation(outcome, None, isinstance(outcome, dict))


WORK_END_ENV = 'HOH_M4_WORK_SCOPE_END'


class BoundError(ValueError):
    pass


def bounded(runtime_max_s: float, env=None) -> int:
    """A RuntimeMaxSec for a scope the workload starts: at most `runtime_max_s`, and no later than the work scope's
    own end (HOH_M4_WORK_SCOPE_END, epoch seconds), so after a double death every registered scope is bounded by it.
    An end that is not a finite number, or less than one whole second left, is a BoundError: such a scope is not
    started (it could only outlive the work scope)."""
    env = os.environ if env is None else env
    if WORK_END_ENV not in env:
        return int(runtime_max_s)
    try:
        end = float(env[WORK_END_ENV])
    except ValueError:
        end = math.nan
    if not math.isfinite(end):
        raise BoundError(f'{WORK_END_ENV}={env[WORK_END_ENV]!r} is not the work scope\'s end: no scope is started')
    left = int(min(runtime_max_s, end - time.time()))
    if left < 1:
        raise BoundError(f'{WORK_END_ENV}: the work scope ends in less than a second: no scope is started')
    return left


_SYSTEMD_RUN_VERSION: list[int] = []


def systemd_run_version() -> int:
    if not _SYSTEMD_RUN_VERSION:
        r = owned.run(['systemd-run', '--version'], capture_output=True, text=True, timeout=VERSION_S)
        words = (r.stdout.splitlines() or [''])[0].split()
        _SYSTEMD_RUN_VERSION.append(int(words[1]) if len(words) > 1 and words[1].isdigit() else 0)
    return _SYSTEMD_RUN_VERSION[0]


def scope_argv(unit: str, runtime_max_s: int, properties: list[str] | tuple = ()) -> list[str]:
    """systemd-run of a transient scope of the calling user's manager, bounded by RuntimeMaxSec and stopped with SIGKILL
    after TimeoutStopSec (plus `properties`); systemd-run is the parent of the command and both run in the scope
    (systemd-run(1)). systemd 254 and later expand `$` in the command unless told not to; older ones never expand
    a scope's command."""
    no_expansion = ['--expand-environment=no'] if systemd_run_version() >= 254 else []
    extra = [x for prop in properties for x in ('-p', prop)]
    return ['systemd-run', '--user', '--scope', '--quiet', '--collect', *no_expansion, f'--unit={unit}',
            '-p', f'RuntimeMaxSec={int(runtime_max_s)}', '-p', f'TimeoutStopSec={SCOPE_STOP_S}', *extra, '--']


class Scoped(Gated):
    """A command started behind the gate inside a fresh transient scope: `cgroup` is the scope's cgroup once the child
    is in it (None if it never got there within `limit`). Register the scope (name, cgroup) before `release()`: from
    then on every descendant is in that cgroup, however its parent ends."""
    def __init__(self, argv: list[str], unit: str, runtime_max_s: int, limit: float = SCOPED_S, **popen):
        super().__init__(argv, prefix=scope_argv(unit, runtime_max_s), **popen)
        self.unit = unit
        self.cgroup = None
        def placed():
            if self.child.poll() is not None:
                return None
            cg = cgroup_of(self.child.pid)
            return cg if cg.endswith('/' + unit) else None
        # M4T03R23-100 pattern a: reached only after `limit` is not reached (the caller aborts the gate).
        got = Deadline.after(limit).wait(placed, 0.01, until=lambda: self.child.poll() is not None)
        self.cgroup = got.value if got.ok else None

    def abort(self, wait: float = ABORT_S) -> int | None:
        """The gate exits 125 unrun; a systemd-run that has not launched it yet is ended through a pidfd (our child)."""
        super().abort()
        ended = Deadline.after(wait).exit(self.child)
        if ended.value is not None:
            return ended.value
        send_child(self.child, signal.SIGKILL)
        return self.child.wait()


def send_child(child: subprocess.Popen, sig) -> str:
    """Signal our own unreaped child (its pid cannot be reused before we wait for it) through a pidfd."""
    if child.poll() is not None:
        return 'ended'
    fd = os.pidfd_open(child.pid)
    try:
        return send(fd, sig)
    finally:
        os.close(fd)


class Manifest:
    def __init__(self, real_env: dict, protected: list[str] | tuple = (), protected_paths: dict | None = None):
        self.real_env = real_env
        # The cgroups of the guardian and the runner: no registered cgroup may contain them.
        self.protected = [cgroup_path(c) for c in protected if c]
        # M4T03R1-006: the paths no registered root may be or hold (the wrapper's hello): the checkout, the wrapper's
        # --out, the evidence directory and the fixture root; nor may a root lie inside one of them but the checkout.
        self.protected_paths = {k: str(v) for k, v in (protected_paths or {}).items() if v}
        # A restored describe() that has no protected_paths key is a legacy manifest: fail closed (DC-LOW18-ROOTS).
        # An absent attribute (Manifest.__new__ in older fixtures) is not legacy.
        self.legacy_manifest = False
        self.processes: list[dict] = []   # {pid, start, role, fd}
        self.cgroups: list[dict] = []     # {path, ino, role}
        self.units: list[dict] = []       # {name, runtime_dir, role}
        self.scopes: list[dict] = []      # {name, cgroup, ino, role, phase}
        self.roots: list[dict] = []       # {path}

    def check_containment(self, path: str) -> str:
        """The normalised `path` unless it is, or is above, a protected cgroup: compared as normalised paths and by
        device and inode against each protected cgroup and every cgroup above it (M4T03A-500)."""
        norm = cgroup_path(path)
        inner = norm.rstrip('/') + '/'
        ident = cgroup_id(norm)
        for c in self.protected:
            above = [c] + [str(p) for p in Path(c).parents]
            if c == norm or c.startswith(inner) or (ident is not None and ident in (cgroup_id(a) for a in above)):
                raise ValueError(f'cgroup {path} contains {c} (the guardian or the runner): it is never registered')
        return norm

    def root_refusal(self, path: str) -> str | None:
        """Why the registered root `path` must never be removed (DC-LOW18-ROOTS), or None.

        Deny by default. A removable root is a direct child of the project-disk parent, named with a product call-site
        prefix (`m4-release-<exec>-` from release.root, `m4spec-` from Private, both under disk.DISK_PARENT), or the
        same kind of child of the integration fixture's `m4t03-r1-integ-*` directory (that copy's own disk parent).
        A root that is, holds, or lies inside any protected path is refused too; the checkout is not an exception.
        Comparison is on resolved paths, so a sibling prefix, a symlink and `..` do not sneak in."""
        root = Path(path).resolve()
        # Protected paths first: a root that is, holds, or lies inside one is refused even when it also misses the
        # allow-list, and the reason names that path (M4T03R1-006). is_relative_to is true of a path and itself, and
        # false of a sibling whose name only shares a prefix.
        for name, value in sorted(self.protected_paths.items()):
            guarded = Path(value).resolve()
            if root == guarded or (guarded != root and guarded.is_relative_to(root)):
                return f'root {path} is or holds the protected {name} {value}'
            if root.is_relative_to(guarded):
                return f'root {path} lies inside the protected {name} {value}'
        parent = disk.DISK_PARENT.resolve()
        prefixes = ('m4-release-', 'm4spec-')
        # Direct child of the project-disk parent: release.root and Private in this checkout.
        direct = root.parent == parent and root.name.startswith(prefixes)
        # IntegrationDispatch copies this package into <DISK_PARENT>/m4t03-r1-integ-*/repo, so that copy's
        # disk.DISK_PARENT is the integ directory and release.root is created as its direct child. No other
        # grandchild is an allowed parent (a sibling worktree is not).
        integ = (root.parent.parent == parent and root.parent.name.startswith('m4t03-r1-integ-')
                 and root.name.startswith(prefixes))
        if not (direct or integ):
            return f'root {path} is not inside an allowed scratch parent'
        return None

    def register(self, item: dict) -> dict:
        kind = item.get('kind')
        if kind == 'process':
            pid, start = int(item['pid']), str(item['start'])
            fd = pidfd_for(pid, start)
            rec = {'pid': pid, 'start': start, 'role': item.get('role', ''), 'fd': fd, 'alive_at_registration': fd is not None}
            self.processes.append(rec)
        elif kind == 'cgroup':
            path = self.check_containment(item['path'])
            ident = cgroup_id(path)
            if ident is None:
                raise ValueError(f'cgroup {item["path"]} does not exist: there is no object to record')
            rec = {'path': path, 'dev': ident[0], 'ino': ident[1], 'role': item.get('role', '')}
            self.cgroups.append(rec)
        elif kind == 'unit':
            rec = {'name': item['name'], 'runtime_dir': item['runtime_dir'], 'role': item.get('role', '')}
            if item.get('group'):
                state = self.scope_state(rec['name'], rec['runtime_dir'])
                cg = state.get('ControlGroup')
                ident = cgroup_id(cg) if cg else None
                if not ident or not state.get('InvocationID'):
                    raise ValueError(f'group unit {rec["name"]}: identity not readable')
                rec.update(cgroup=self.check_containment(cg), dev=ident[0], ino=ident[1], invocation_id=state['InvocationID'])
                pid = int(state.get('MainPID', '0'))
                if pid > 0:
                    self.register({'kind': 'process', 'pid': pid, 'start': start_time(pid),
                                   'role': rec['role'], 'group': item['group']})
            self.units.append(rec)
        elif kind == 'scope':
            rec = {'name': item['name'], 'cgroup': item.get('cgroup'), 'dev': None, 'ino': None,
                   'role': item.get('role', ''), 'phase': item.get('phase')}
            if rec['cgroup']:
                rec['cgroup'] = self.check_containment(rec['cgroup'])
                ident = cgroup_id(rec['cgroup'])
                if ident is None:
                    raise ValueError(f'scope {rec["name"]}: cgroup {rec["cgroup"]} does not exist')
                if item.get('expect') is not None and list(ident) != list(item['expect']):
                    # C5F-2: a scope registered for what its first sight saw, never for a cgroup made at its path since.
                    raise ValueError(f'scope {rec["name"]}: cgroup {rec["cgroup"]} is not the one seen ({ident} != '
                                     f'{tuple(item["expect"])})')
                rec['dev'], rec['ino'] = ident
            for k in ('invocation_id', 'mark'):  # a service the guardian proved by its mark (C5FIX-356)
                if item.get(k) is not None:
                    rec[k] = item[k]
            existing = next((s for s in self.scopes if s['name'] == rec['name']), None)
            if existing and item.get('expect') is not None and existing.get('ino') is not None \
                    and (existing['dev'], existing['ino']) != (rec['dev'], rec['ino']):
                # C5FIX-200: a new cgroup object at a registered unit's path, proven at its own first sight. The old
                # one is gone (a cgroup is removed only when empty): both rows stay, each proven by its own inode.
                existing = None
            if existing:  # the intent registered before the scope existed, now with its cgroup
                if existing['cgroup'] and existing['cgroup'] != rec['cgroup']:
                    raise ValueError(f'scope {rec["name"]} already registered with cgroup {existing["cgroup"]}')
                if existing.get('group') != item.get('group'):
                    # M4T03R1-004: a row keeps the group of its first registration, none included, so no re-registration
                    # moves the work scope into the release group past group_snapshot's alias check (or out of it).
                    raise ValueError(f'scope {rec["name"]}: an object cannot change its registered group '
                                     f'({existing.get("group")!r} -> {item.get("group")!r})')
                existing.update({k: v for k, v in rec.items() if v is not None})
                rec = existing
            else:
                self.scopes.append(rec)
        elif kind == 'root':
            rec = {'path': str(Path(item['path']).resolve())}
            refusal = self.root_refusal(rec['path'])
            if refusal:
                raise ValueError(f'{refusal}: never registered')
            # DC-LOW18-ROOTS: bind (st_dev, st_ino) through O_DIRECTORY|O_NOFOLLOW. The client payload stays
            # {kind, path, group}; the identity lives only on this row.
            try:
                fd = os.open(rec['path'], os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
            except OSError as exc:
                raise ValueError(f'root {item["path"]} is not a directory that can be recorded: {exc}') from exc
            try:
                st = os.fstat(fd)
            finally:
                os.close(fd)
            rec['dev'], rec['ino'] = st.st_dev, st.st_ino
            self.roots.append(rec)
        else:
            raise ValueError(f'unknown registration kind {kind!r}')
        if 'group' in item:
            if rec.get('group') not in (None, item['group']):
                raise ValueError('an object cannot change its registered group')
            rec['group'] = item['group']
        return {k: v for k, v in rec.items() if k != 'fd'}

    def group_snapshot(self, group: str) -> 'Manifest':
        """A frozen subset, with independent pidfds. Cleanup never visits objects outside this group."""
        # A mistakenly grouped alias must not let this subset stop the work scope or its process/root.
        def overlaps(a, b):
            return a == b or Path(a) in Path(b).parents or Path(b) in Path(a).parents
        for kind, key in (('processes', 'pid'), ('units', 'name'), ('scopes', 'name'), ('roots', 'path')):
            inside = [r for r in getattr(self, kind) if r.get('group') == group]
            outside = [r for r in getattr(self, kind) if r.get('group') != group]
            if any((overlaps(a[key], b[key]) if kind == 'roots' else a[key] == b[key]) for a in inside for b in outside):
                raise ValueError(f'{kind}: object also registered outside the group')
        cgs = self.cgroups + [dict(s, path=s['cgroup']) for s in self.scopes + self.units if s.get('cgroup')]
        if any(overlaps(a['path'], b['path']) for a in cgs if a.get('group') == group
               for b in cgs if b.get('group') != group):
            raise ValueError('cgroup overlaps an object outside the group')
        m = Manifest(self.real_env, self.protected, self.protected_paths)
        # A legacy manifest stays fail-closed in the group subset (DC-LOW18-ROOTS): the snapshot is that manifest.
        m.legacy_manifest = getattr(self, 'legacy_manifest', False)
        for kind in ('processes', 'cgroups', 'units', 'scopes', 'roots'):
            rows = [dict(r) for r in getattr(self, kind) if r.get('group') == group]
            for r in rows if kind == 'processes' else []:
                r['fd'] = os.dup(r['fd']) if r.get('fd') is not None else None
            setattr(m, kind, rows)
        return m

    def forget_group(self, group: str) -> None:
        """Only after proof: the later whole cleanup owns facilities, not the already released group."""
        for p in self.processes:
            if p.get('group') == group and p.get('fd') is not None:
                os.close(p['fd'])
        for kind in ('processes', 'cgroups', 'units', 'scopes', 'roots'):
            setattr(self, kind, [r for r in getattr(self, kind) if r.get('group') != group])

    def describe(self) -> dict:
        strip = lambda rows: [{k: v for k, v in r.items() if k != 'fd'} for r in rows]  # noqa: E731
        return {'processes': strip(self.processes), 'cgroups': strip(self.cgroups), 'units': self.units,
                'scopes': self.scopes, 'roots': self.roots, 'protected': self.protected,
                'protected_paths': self.protected_paths}

    @staticmethod
    def restore(real_env: dict, described: dict) -> 'Manifest':
        """A manifest rebuilt from a persisted describe() (the wrapper's own cleanup after its guardian died): every
        process is reopened by pid and start time, so one that ended in between gets no pidfd."""
        # A key that is absent (a manifest persisted before protected_paths) is legacy and fail-closed. A present
        # empty mapping means the paths are known. Manifest.__init__ cannot tell those apart from a missing argument.
        m = Manifest(real_env, described.get('protected', []), described.get('protected_paths'))
        m.legacy_manifest = 'protected_paths' not in described
        for p in described.get('processes', []):
            m.processes.append({**p, 'fd': pidfd_for(int(p['pid']), str(p['start']))})
        m.cgroups = [dict(c) for c in described.get('cgroups', [])]
        m.units = [dict(u) for u in described.get('units', [])]
        m.scopes = [dict(s) for s in described.get('scopes', [])]
        m.roots = [dict(r) for r in described.get('roots', [])]
        return m

    def command_bound(self) -> Deadline:
        """One systemctl call of a cleanup: SYSTEMCTL_S, clamped to the cleanup's deadline when one runs."""
        bound = Deadline.after(SYSTEMCTL_S)
        end = getattr(self, '_cleanup_deadline', None)
        return bound if end is None else bound.earliest(Deadline(end))

    def systemctl(self, args: list[str], runtime_dir: str) -> dict:
        env = {k: v for k, v in self.real_env.items() if k != 'DBUS_SESSION_BUS_ADDRESS'}
        env['XDG_RUNTIME_DIR'] = runtime_dir
        try:
            r = owned.run(['systemctl', '--user', *args], env=env, capture_output=True, text=True,
                          timeout=self.command_bound().remaining(floor=0.01))
            return {'argv': args, 'exit': r.returncode, 'stderr': r.stderr.strip()[-2000:]}
        except subprocess.TimeoutExpired:
            return {'argv': args, 'exit': None, 'stderr': 'timeout'}

    def scope_state(self, name: str, runtime_dir=None, props: str = PROPS, bound_s: float | None = None) -> dict:
        """What the real manager says about a unit: LoadState, ActiveState, ControlGroup, InvocationID (or why not)."""
        env = {k: v for k, v in self.real_env.items() if k != 'DBUS_SESSION_BUS_ADDRESS'}
        if runtime_dir is not None:
            env['XDG_RUNTIME_DIR'] = runtime_dir
        try:
            r = owned.run(['systemctl', '--user', 'show', name, '-p', props],
                          env=env, capture_output=True, text=True, timeout=self.query_bound(bound_s).remaining(floor=0.01))
        except subprocess.TimeoutExpired:
            return {'exit': None, 'error': 'timeout'}
        props = dict(line.split('=', 1) for line in r.stdout.splitlines() if '=' in line)
        return {'exit': r.returncode, **props, **({'error': r.stderr.strip()[-500:]} if r.returncode else {})}

    def query_bound(self, bound_s: float | None) -> Deadline:
        """command_bound, and no later than `bound_s` from now when given (the guardian's serve loop, C5FIX-203)."""
        bound = self.command_bound()
        return bound if bound_s is None else bound.earliest(Deadline.after(bound_s))

    def scope_states(self, names: list[str], bound_s: float | None = None) -> dict[str, dict]:
        """scope_state, with the unit's Environment, of each of `names` from one `systemctl --user show` of them all (one
        block per unit, in the order asked, separated by an empty line), each call within `bound_s` when given; a reply
        that does not split into one block per unit is asked unit by unit."""
        env = {k: v for k, v in self.real_env.items() if k != 'DBUS_SESSION_BUS_ADDRESS'}
        props = PROPS + ',Environment'
        try:
            r = owned.run(['systemctl', '--user', 'show', *names, '-p', props],
                          env=env, capture_output=True, text=True, timeout=self.query_bound(bound_s).remaining(floor=0.01))
        except subprocess.TimeoutExpired:
            return {n: {'exit': None, 'error': 'timeout'} for n in names}
        blocks = r.stdout.rstrip('\n').split('\n\n')
        if r.returncode != 0 or len(blocks) != len(names):
            return {n: self.scope_state(n, props=props, bound_s=bound_s) for n in names}
        return {n: {'exit': 0, **dict(line.split('=', 1) for line in b.splitlines() if '=' in line)}
                for n, b in zip(names, blocks)}

    def services(self) -> list[dict]:
        """The registered services (C5FIX-356): `descendant` rows of a .service, each to be stopped through its manager."""
        return [s for s in self.scopes if s.get('role') == 'descendant' and s['name'].endswith('.service')]

    @staticmethod
    def service_view(state: dict, mark: str | None) -> dict:
        """What a record keeps of the manager's answer about a service: never its environment, only whether it holds
        the mark."""
        return {**{k: state.get(k) for k in ('exit', 'LoadState', 'ActiveState', 'SubState', 'InvocationID', 'error')},
                'marked': marked(state.get('Environment'), mark)}

    @staticmethod
    def service_ours(s: dict, state: dict) -> bool:
        """Whether the loaded unit at the registered service's name is that service: the InvocationID of its first
        sight, or (an invocation the sight did not see: it restarted) the measurement's mark in its environment."""
        if state.get('exit') != 0 or state.get('LoadState') != 'loaded':
            return False
        if s.get('invocation_id') and state.get('InvocationID') == s['invocation_id']:
            return True
        return marked(state.get('Environment'), s.get('mark'))

    def stop_service(self, s: dict) -> dict:
        """Cleanup step 0 for one registered service: `systemctl --user stop --no-block` while the manager's unit at its
        name is that service (`service_ours`); the stop job ends a pending Restart= and runs beside the signals of the
        later steps."""
        state = self.scope_state(s['name'], props=SERVICE_PROPS)
        row = {'name': s['name'], 'invocation_id': s.get('invocation_id'), 'seen': self.service_view(state, s.get('mark')),
               'stopped': False}
        if state.get('exit') != 0:
            row['result'] = 'unreadable'
        elif state.get('LoadState') != 'loaded':
            row['result'] = 'not_loaded'
        elif not self.service_ours(s, state):
            row['result'] = 'another_unit'
        else:
            row['stop'] = self.systemctl(['stop', '--no-block', s['name']], self.real_env.get('XDG_RUNTIME_DIR', ''))
            row['stopped'] = row['stop'].get('exit') == 0
            row['result'] = 'stop_queued' if row['stopped'] else 'stop_failed'
        return row

    def service_stopped(self, s: dict) -> tuple[bool, dict]:
        """Whether the manager answers the registered service stopped for good: not loaded, inactive or failed with no
        restart pending, or the unit at its name of another origin; and what it answered."""
        state = self.scope_state(s['name'], props=SERVICE_PROPS)
        done = state.get('exit') == 0 and (
            state.get('LoadState') == 'not-found'
            or (state.get('ActiveState') in ('inactive', 'failed') and state.get('SubState') not in RESTARTING)
            or (state.get('LoadState') == 'loaded' and not self.service_ours(s, state)))
        return done, self.service_view(state, s.get('mark'))

    def held_cgroups(self) -> list[dict]:
        """Every registered cgroup with an identity: the cgroup rows and the scopes that have their cgroup."""
        rows = [{'kind': 'cgroup', 'path': c['path'], 'id': (c['dev'], c['ino']), 'role': c['role'], 'name': None}
                for c in self.cgroups]
        rows += [{'kind': 'scope', 'path': s['cgroup'], 'id': (s['dev'], s['ino']), 'role': s['role'], 'name': s['name']}
                 for s in self.scopes if s.get('cgroup') and s.get('ino') is not None]
        return rows

    def cleanup(self, deadline: float, cancel=None) -> dict:
        """Run the cleanup in the order above; the proof says ok only if every registered object is accounted for."""
        t0 = time.monotonic()
        self._cleanup_deadline = deadline
        bound = Deadline(deadline)
        def interrupted():
            return cancel is not None and (bound.expired() or cancel.is_set())
        def aborted():
            return {'ok': False, 'problems': ['cleanup interrupted or deadline reached'], 'steps': steps,
                    'elapsed_s': time.monotonic()-t0}
        steps: dict = {'cgroups': [], 'units': [], 'scopes': [], 'processes': [], 'roots': []}
        problems: list[str] = []
        # Step 0 (C5FIX-356): the registered services are stopped through their manager before any signal reaches them.
        services = {(s['name'], s.get('dev'), s.get('ino')): self.stop_service(s) for s in self.services()}
        procs = [{'row': p, 'signals': []} for p in self.processes]
        for t in procs:
            if interrupted():
                return aborted()
            if send(t['row'].get('fd'), signal.SIGTERM) == 'signalled':
                t['signals'].append('SIGTERM')
        cgs = self.held_cgroups()
        # DC-LOW24-CLEANUP-2 D1: one append-only fault ledger per registered object, written where each caught
        # primitive failed. It fails the proof; it never decides an action (D2).
        for c in cgs:
            c['ledger'] = Ledger()
        for c in cgs:
            if interrupted():
                return aborted()
            # A registered cgroup is killed at once; a scope's processes get SIGTERM first (the work scope holds the
            # workload, which ends its own children), cgroup.kill after the grace. A failed step is recorded and the
            # proof fails; cleanup still walks the other cgroups.
            if c['kind'] == 'cgroup':
                seen = caught_cgroup_kill(c['path'], c['id'])
                c['actions'] = [{'cgroup.kill': seen.recorded()}]
                c['ledger'].add('kill', seen.fault)
            else:
                seen = caught_cgroup_signal(c['path'], c['id'], signal.SIGTERM)
                c['actions'] = [{'SIGTERM': seen.recorded()}]
                c['ledger'].add('SIGTERM', seen.fault)
        unit_ledgers = [Ledger() for _u in self.units]
        for u, ledger in zip(self.units, unit_ledgers):
            if interrupted():
                return aborted()
            state = None
            if u.get('cgroup'):
                seen = caught_cgroup_state(u['cgroup'], (u['dev'], u['ino']))
                ledger.add('stop', seen.fault)
                if seen.fault is not None and not seen.confirmed:
                    # Not ours to stop: this read did not match the registered dev/inode under its own descriptor.
                    steps['units'].append({'name': u['name'], 'role': u['role'],
                                           'stopped_mono': time.monotonic(), 'exit': None,
                                           'result': f'unreadable: {seen.fault.render()}'})
                    continue
                state = seen.outcome
            if state in ('removed', 'replaced'):
                stopped = {'exit': 0, 'result': state}  # never stop a new unit at the old name
            else:
                stopped = self.systemctl(['stop', u['name']], u['runtime_dir'])
            steps['units'].append({'name': u['name'], 'role': u['role'], 'stopped_mono': time.monotonic(), **stopped})

        # A scope registered before it had a cgroup has only its name: the manager is asked to stop it by that name.
        rt = self.real_env.get('XDG_RUNTIME_DIR', '')
        stops = {s['name']: self.systemctl(['stop', '--no-block', s['name']], rt) for s in self.scopes
                 if not (s.get('cgroup') and s.get('ino') is not None)}

        forced: set[int] = set()

        def read(c, phase: str) -> Observation:
            """One state read of `c` for `phase`: its fault goes to c's ledger, its observation to the caller."""
            seen = caught_cgroup_state(c['path'], c['id'])
            c['ledger'].add(phase, seen.fault)
            return seen

        def settled(phase: str) -> bool:
            if not all(t['row'].get('fd') is None or ended(t['row']['fd']) for t in procs):
                return False
            for c in cgs:
                state = read(c, phase).outcome
                if state == 'populated':
                    return False
                # A hard unread is not empty, but once the forced phase has decided on it, it must not spin the
                # deadline.
                if state == 'unreadable' and id(c) not in forced:
                    return False
            return True
        grace = Deadline.after(KILL_GRACE).earliest(bound)
        while not settled('grace') and not grace.expired() and not interrupted():
            grace.sleep(0.05)
        if interrupted():
            return aborted()
        for t in procs:
            if t['row'].get('fd') is not None and not ended(t['row']['fd']):
                if send(t['row']['fd'], signal.SIGKILL) == 'signalled':
                    t['signals'].append('SIGKILL')
        for c in cgs:
            # D2: the read made for this decision decides, never an earlier fault. Populated, or unreadable after the
            # registered dev/inode matched under this read's own descriptor: cgroup.kill (which checks the identity
            # again before its write). Unreadable without that match: not ours to kill, unproven.
            decision = read(c, 'forced')
            if decision.outcome == 'populated' or (decision.outcome == 'unreadable' and decision.confirmed):
                seen = caught_cgroup_kill(c['path'], c['id'])
                c['actions'].append({'cgroup.kill': seen.recorded()})
                c['ledger'].add('forced kill', seen.fault)
                if seen.fault is not None:
                    forced.add(id(c))
            if decision.outcome == 'unreadable':
                forced.add(id(c))
        while not settled('drain') and not bound.expired() and not interrupted():
            bound.sleep(0.05)
        def readbacks() -> list:
            """Every registered object read back after the stops; the problems found."""
            for t in procs:
                r = t['row']
                done = r.get('fd') is None or ended(r['fd'])
                row = {'pid': r['pid'], 'start': r['start'], 'role': r.get('role', ''), 'signals': t['signals'],
                       'result': 'ended' if r.get('fd') is not None and done else ('alive' if not done else 'not_held')}
                steps['processes'].append(row)
                if not done:
                    problems.append(f'process {row["pid"]} ({row["role"]}) did not end')
            faults: list[str] = []
            for c in cgs:
                manager = services.get((c['name'], *c['id'])) if c['kind'] == 'scope' else None
                if manager is not None:
                    # A registered service: the manager must answer it stopped with no restart pending (C5FIX-356).
                    s = next(x for x in self.services() if (x['name'], x.get('dev'), x.get('ino')) == (c['name'], *c['id']))
                    last: dict = {}

                    def stopped(s=s, last=last):
                        done, last['view'] = self.service_stopped(s)
                        return done
                    got = Deadline.after(SCOPE_STOP_S).earliest(bound).wait(stopped, 0.1)
                    manager['readback'] = last.get('view')
                    manager['readback_result'] = 'stopped' if got.ok else ('late' if got.value else 'unconfirmed')
                    if not got.ok:
                        problems.append(f'service {c["name"]}: the manager does not answer it stopped with no restart '
                                        f'pending within the cleanup ({manager["readback_result"]}): {last.get("view")}')
                state = read(c, 'readback').outcome
                row = {'path': c['path'], 'role': c['role'], 'registered_id': list(c['id']), 'actions': c['actions'],
                       'result': state}
                if manager is not None:
                    row['manager'] = manager
                if c['kind'] == 'scope':
                    row['name'] = c['name']
                    steps['scopes'].append(row)
                else:
                    steps['cgroups'].append(row)
                label = f'{c["kind"]} {c["name"] or c["path"]}'
                if state == 'populated':
                    problems.append(f'{label} cgroup {c["path"]} is still populated')
                # D1: then every ledger entry, in order; after every still-populated sentence (M4T03A-201).
                faults += c['ledger'].lines(label)
            problems.extend(faults)
            for s in self.scopes:
                if s.get('cgroup') and s.get('ino') is not None:
                    continue
                # Registered before systemd-run made it: no cgroup of ours to look at. Only the manager answering that no
                # such unit is loaded (it never started, or it stopped and its cgroup went with it) proves it empty.
                last: dict = {}

                def unloaded(name=s['name']):
                    last['state'] = self.scope_state(name)
                    return self.not_loaded(last['state'])
                # DC-R23c item 3 (M4T03R23-403): a readback that completed after the bound is not proven unloaded.
                got = Deadline.after(SCOPE_STOP_S).earliest(bound).wait(unloaded, 0.1)
                state = last['state']
                row = {'name': s['name'], 'role': s['role'], 'cgroup': None, 'stop': stops.get(s['name']), 'show': state}
                if got.ok:
                    row['result'] = 'not_loaded'
                elif got.value:
                    row['result'] = 'late'
                    problems.append(f'scope {s["name"]} was read back unloaded only {round(got.late, 3)} s after the '
                                    'cleanup deadline: not proven within it')
                else:
                    row['result'] = 'unconfirmed'
                    problems.append(f'scope {s["name"]} was registered without its cgroup and the manager does not '
                                    f'confirm that no such unit is loaded: {state}')
                steps['scopes'].append(row)
            for u, step, ledger in zip(self.units, steps['units'], unit_ledgers):
                if u.get('group'):
                    cg = u.get('cgroup')
                    if cg:
                        seen = caught_cgroup_state(cg, (u['dev'], u['ino']))
                        ledger.add('readback', seen.fault)
                        state = seen.outcome if seen.fault is None else f'unreadable: {seen.fault.render()}'
                    else:
                        state = 'unknown'
                    step['cgroup_result'] = state
                    # A dead private manager cannot answer stop. The recorded cgroup's empty/removal proof still can.
                    if state not in ('empty', 'removed', 'replaced'):
                        problems.append(f'unit {u["name"]}: stop unproven ({state}, {step.get("stderr")})')
                problems.extend(ledger.lines(f'unit {u["name"]}'))
            return problems
        # DC-R23c item 3 (M4T03R23-403): the readbacks count only if they completed by the deadline; a pass whose
        # readbacks came late is unproven, also without a cancel event, and the caller's retry runs another pass.
        verified = bound.call(readbacks, success=lambda found: not found)
        if not verified.ok and not problems:
            problems.append(f'the cleanup readbacks completed {round(verified.late or 0, 3)} s after its deadline')
        if interrupted():
            return aborted()
        if not problems:
            for r in self.roots:
                if interrupted():
                    return aborted()
                removed = self.remove_registered_root(r)
                steps['roots'].append({'path': r['path'], 'result': removed})
                if removed not in ('removed', 'absent'):
                    problems.append(f'root {r["path"]}: {removed}')
        else:
            steps['roots'] = [{'path': r['path'], 'result': 'kept_for_diagnosis'} for r in self.roots]
        return {'ok': not problems, 'problems': problems, 'steps': steps,
                'elapsed_s': round(time.monotonic() - t0, 3)}

    def group_teardown(self, deadline: float, cancel=None) -> dict:
        """ADR-042 decision 4 step 2, for the release group only. The full cleanup above is unchanged.

        Order: product cancel (attempt cgroups) -> stop host/client/driver units -> stop the outer
        scope through the real manager and verify -> remove drop-ins, the slice and roots.
        cgroup.kill is the product-cancel action and the fallback after the outer scope's manager
        stop. It is not applied to a unit whose stop left the cgroup populated: that stop is
        unproven, the group stays registered, and the later full cleanup finishes it.
        """
        t0 = time.monotonic()
        self._cleanup_deadline = deadline
        bound = Deadline(deadline)
        steps: dict = {'order': [], 'cgroups': [], 'units': [], 'scopes': [], 'processes': [], 'roots': []}
        problems: list[str] = []

        def interrupted():
            return bound.expired() or (cancel is not None and cancel.is_set())

        def aborted():
            return {'ok': False, 'problems': problems + ['cleanup interrupted or deadline reached'], 'steps': steps,
                    'elapsed_s': time.monotonic() - t0}

        def stop_unit(u):
            ident = (u['dev'], u['ino']) if u.get('cgroup') and u.get('ino') is not None else None
            state = cgroup_state(u['cgroup'], ident) if ident else None
            stopped = {'exit': 0, 'result': state} if state in ('removed', 'replaced') \
                else self.systemctl(['stop', u['name']], u['runtime_dir'])
            step = {'name': u['name'], 'role': u.get('role', ''), 'stopped_mono': time.monotonic(), **stopped}
            if ident:
                after = cgroup_state(u['cgroup'], ident)
                step['cgroup_result'] = after
                if after not in ('empty', 'removed', 'replaced'):
                    problems.append(f'unit {u["name"]}: stop unproven ({after}, {step.get("stderr")})')
            elif stopped.get('exit') != 0:
                problems.append(f'unit {u["name"]}: stop unproven ({step.get("stderr")})')
            steps['units'].append(step)

        def stop_scope(s, fallback):
            rt = self.real_env.get('XDG_RUNTIME_DIR', '')
            if s.get('cgroup') and s.get('ino') is not None:
                ident = (s['dev'], s['ino'])
                state = cgroup_state(s['cgroup'], ident)
                stopped = {'exit': 0, 'result': state} if state in ('removed', 'replaced') \
                    else self.systemctl(['stop', s['name']], rt)
                after = cgroup_state(s['cgroup'], ident)
                row = {'name': s['name'], 'role': s.get('role', ''), 'path': s['cgroup'], 'stop': stopped,
                       'stopped_mono': time.monotonic(), 'result': after, 'registered_id': [s['dev'], s['ino']]}
                if after == 'populated' and fallback:
                    row['fallback_cgroup_kill'] = cgroup_kill(s['cgroup'], ident)
                    end = Deadline.after(KILL_GRACE).earliest(bound)
                    while cgroup_state(s['cgroup'], ident) == 'populated' and not end.expired() and not interrupted():
                        end.sleep(0.05)
                    after = cgroup_state(s['cgroup'], ident)
                    row['result'] = after
                if after == 'populated':
                    problems.append(f'scope {s["name"]} cgroup {s["cgroup"]} is still populated')
            else:
                stopped = self.systemctl(['stop', s['name']], rt)
                last: dict = {}

                def unloaded():
                    last['state'] = self.scope_state(s['name'])
                    return self.not_loaded(last['state'])
                # DC-R23c item 3 (M4T03R23-403): a readback that completed after the bound is not proven unloaded.
                got = Deadline.after(SCOPE_STOP_S).earliest(bound).wait(unloaded, 0.1, until=interrupted)
                state = last['state']
                row = {'name': s['name'], 'role': s.get('role', ''), 'cgroup': None, 'stop': stopped,
                       'show': state, 'stopped_mono': time.monotonic()}
                if got.ok:
                    row['result'] = 'not_loaded'
                elif got.value:
                    row['result'] = 'late'
                    problems.append(f'scope {s["name"]} was read back unloaded only {round(got.late, 3)} s after the '
                                    'teardown deadline: not proven within it')
                else:
                    row['result'] = 'unconfirmed'
                    problems.append(f'scope {s["name"]} was registered without its cgroup and the manager does not '
                                    f'confirm that no such unit is loaded: {state}')
            steps['scopes'].append(row)

        steps['order'].append('product_cancel')
        attempt = [c for c in self.cgroups if c.get('role') in ('attempt', 'attempt-cgroup')]
        attempt += [{'path': s['cgroup'], 'dev': s['dev'], 'ino': s['ino'], 'role': s.get('role'), 'name': s.get('name')}
                    for s in (*self.units, *self.scopes)
                    if s.get('role') in ('attempt', 'attempt-cgroup') and s.get('cgroup') and s.get('ino') is not None]
        if not attempt:
            steps['product_cancel'] = {'result': 'none'}
        else:
            actions = []
            for c in attempt:
                if interrupted():
                    return aborted()
                ident = (c['dev'], c['ino'])
                state = cgroup_state(c['path'], ident)
                action = {'path': c['path'], 'role': c.get('role'), 'before': state}
                if state == 'populated':
                    action['cgroup.kill'] = cgroup_kill(c['path'], ident)
                    end = Deadline.after(KILL_GRACE).earliest(bound)
                    while cgroup_state(c['path'], ident) == 'populated' and not end.expired() and not interrupted():
                        end.sleep(0.05)
                    action['after'] = cgroup_state(c['path'], ident)
                    if action['after'] == 'populated':
                        problems.append(f'attempt cgroup {c["path"]} still populated after product cancel')
                else:
                    action['after'] = state
                action['ended_mono'] = time.monotonic()  # M4T03R1-008: when `after` was read
                actions.append(action)
            steps['product_cancel'] = {'result': 'done', 'cgroups': actions}

        late = ('slice', 'drop-in', 'dropin')
        host_scope_roles = {'host', 'client', 'driver', 'tui'}
        early_units = [u for u in self.units if (u.get('role') or '') not in late]
        late_units = [u for u in self.units if u not in early_units]
        host_scopes = [s for s in self.scopes if s.get('role') in host_scope_roles]
        late_scopes = [s for s in self.scopes if s.get('role') in late]
        outer_scopes = [s for s in self.scopes if s not in host_scopes and s not in late_scopes]

        steps['order'].append('stop_units')
        for u in early_units:
            if interrupted():
                return aborted()
            stop_unit(u)
        for s in host_scopes:
            if interrupted():
                return aborted()
            stop_scope(s, True)

        steps['order'].append('stop_outer')
        for s in outer_scopes:
            if interrupted():
                return aborted()
            stop_scope(s, True)
        for p in self.processes:
            if interrupted():
                return aborted()
            fd, signals = p.get('fd'), []
            if fd is not None and not ended(fd) and send(fd, signal.SIGKILL) == 'signalled':
                signals.append('SIGKILL')
            end = Deadline.after(KILL_GRACE).earliest(bound)
            while fd is not None and not ended(fd) and not end.expired() and not interrupted():
                end.sleep(0.05)
            done = fd is None or ended(fd)
            row = {'pid': p['pid'], 'start': p['start'], 'role': p.get('role', ''), 'signals': signals,
                   'result': 'ended' if fd is not None and done else ('alive' if not done else 'not_held'),
                   'ended_mono': time.monotonic()}  # M4T03R1-008: when `result` was read
            steps['processes'].append(row)
            if not done:
                problems.append(f'process {row["pid"]} ({row["role"]}) did not end')

        if interrupted():
            return aborted()
        if problems:
            steps['roots'] = [{'path': r['path'], 'result': 'kept_for_diagnosis'} for r in self.roots]
        else:
            steps['order'].append('remove')
            for u in late_units:
                if interrupted():
                    return aborted()
                stop_unit(u)
            for s in late_scopes:
                if interrupted():
                    return aborted()
                stop_scope(s, True)
            if problems:
                steps['roots'] = [{'path': r['path'], 'result': 'kept_for_diagnosis'} for r in self.roots]
            else:
                for r in self.roots:
                    if interrupted():
                        return aborted()
                    removed = self.remove_registered_root(r)
                    steps['roots'].append({'path': r['path'], 'result': removed})
                    if removed not in ('removed', 'absent'):
                        problems.append(f'root {r["path"]}: {removed}')
        # DC-R23c item 3: the last readbacks after the last interrupted() check count only if they completed by the
        # deadline (as in cleanup); a late one leaves the group unproven for the full cleanup.
        verified = bound.call(lambda: list(problems), success=lambda found: not found)
        if not verified.ok and not problems:
            problems.append(f'the group teardown completed {round(verified.late or 0, 3)} s after its deadline')
        return {'ok': not problems, 'problems': problems, 'steps': steps,
                'elapsed_s': round(time.monotonic() - t0, 3)}

    def remove_registered_root(self, row) -> str:
        """remove_root for one manifest row (DC-LOW18-ROOTS). A legacy manifest, a missing identity, a protected path
        or a path outside the scratch allow-list keeps the directory and is not a successful removal."""
        path = row['path'] if isinstance(row, dict) else str(row)
        if getattr(self, 'legacy_manifest', False):
            return 'not_proven: legacy manifest has no protected_paths'
        refusal = self.root_refusal(path)
        if refusal:
            return f'refused: {refusal}'
        if not isinstance(row, dict) or row.get('dev') is None or row.get('ino') is None:
            return 'not_proven: root has no identity'
        return remove_root(Path(path), (row['dev'], row['ino']))

    @staticmethod
    def not_loaded(state: dict) -> bool:
        return state.get('exit') == 0 and state.get('LoadState') == 'not-found' and not state.get('ControlGroup') \
            and not state.get('InvocationID')

    def close(self):
        for row in self.processes:
            if row.get('fd') is not None:
                os.close(row['fd'])
                row['fd'] = None


def send(fd: int | None, sig) -> str:
    """Signal one process through its pidfd: the identity the pidfd was opened for, or nobody."""
    if fd is None:
        return 'not_held'
    if ended(fd):
        return 'ended'
    try:
        signal.pidfd_send_signal(fd, sig)
        return 'signalled'
    except ProcessLookupError:
        return 'ended'
    except PermissionError:
        return 'denied'


def _list_dirfd(fd: int) -> list[str]:
    """Names in a directory we already hold. os.listdir has no dir_fd; the /proc link is that descriptor."""
    return [n for n in os.listdir(f'/proc/self/fd/{fd}') if n not in ('.', '..')]


class _Unproven(Exception):
    """fchmod of a directory we hold failed. remove_root keeps the root and does not raise."""


def _open_dir(fd: int, name: str) -> tuple[int, bool]:
    """Open one directory entry. A 0o000 directory is chmod'd through the parent first (the owner can).

    The entry is a directory, never a symlink: chmod with dir_fd and follow_symlinks=False raises ValueError on a
    symlink (Python 3.14, LOW18-R-200). The bool is true when this call changed the mode."""
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    try:
        return os.open(name, flags, dir_fd=fd), False
    except PermissionError:
        os.chmod(name, 0o700, dir_fd=fd, follow_symlinks=False)
        return os.open(name, flags, dir_fd=fd), True


def _one_mount(fd: int, dev: int) -> bool:
    """False when any directory entry is on another device. Nothing is deleted while this is still running.

    A directory that cannot be opened (mode 0o000) is not a second device. It is opened after a temporary chmod and
    the mode is put back, so a scan that then finds a real mount boundary has not left the tree writable."""
    for name in _list_dirfd(fd):
        try:
            st = os.stat(name, dir_fd=fd, follow_symlinks=False)
        except OSError:
            return False
        if st.st_dev != dev:
            return False
        if stat.S_ISDIR(st.st_mode):
            old = stat.S_IMODE(st.st_mode)
            try:
                child, changed = _open_dir(fd, name)
            except OSError:
                return False
            failed = False
            try:
                if not _one_mount(child, dev):
                    failed = True
            finally:
                os.close(child)
                if changed:
                    try:
                        os.chmod(name, old, dir_fd=fd, follow_symlinks=False)
                    except OSError:
                        failed = True
            if failed:
                return False
    return True


def _rm_fd(fd: int) -> None:
    """Delete the contents of `fd`. The directory itself is left to the caller, which re-checks it through its parent.

    A non-directory is unlinked and never chmod'd (LOW18-R-200): unlink needs only the parent's permissions, and
    chmod(dir_fd=, follow_symlinks=False) raises ValueError on a symlink. A subdirectory is fchmod'd to 0o700 on the
    opened descriptor before the recursion (LOW18-R-201). An fchmod failure raises _Unproven; remove_root reports
    not proven and does not let it escape."""
    for name in _list_dirfd(fd):
        st = os.stat(name, dir_fd=fd, follow_symlinks=False)
        if not stat.S_ISDIR(st.st_mode):
            os.unlink(name, dir_fd=fd)
            continue
        child, _changed = _open_dir(fd, name)
        try:
            try:
                os.fchmod(child, 0o700)
            except OSError as exc:
                raise _Unproven(f'could not restore write permission: {exc}') from exc
            _rm_fd(child)
        finally:
            os.close(child)
        os.rmdir(name, dir_fd=fd)


def remove_root(path: Path, identity=None) -> str:
    """Remove one registered test root by the inode bound at registration (DC-LOW18-ROOTS).

    The root is opened O_DIRECTORY|O_NOFOLLOW and fstat'd. Contents are removed through that descriptor, never by
    walking the path again. The directory itself is removed only after its parent's descriptor still names the same
    inode. A missing identity, a mismatch, or another mount inside the tree keeps the root."""
    if identity is None:
        return 'not_proven: root has no identity'
    try:
        want = (int(identity[0]), int(identity[1]))
    except (TypeError, ValueError, IndexError):
        return 'not_proven: root has no identity'
    path = Path(path)
    try:
        fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    except FileNotFoundError:
        return 'absent'
    except OSError as exc:
        return f'not_proven: {exc}'
    try:
        st = os.fstat(fd)
        if (st.st_dev, st.st_ino) != want:
            return 'not_proven: root identity changed'
        if not _one_mount(fd, st.st_dev):
            return 'not_proven: mount boundary inside the root'
        try:
            os.fchmod(fd, 0o700)  # the inode we hold, not whatever the path names now
        except OSError:
            pass
        _rm_fd(fd)
        st = os.fstat(fd)
        if (st.st_dev, st.st_ino) != want:
            return 'not_proven: root identity changed'
    except _Unproven as exc:
        return f'not_proven: {exc}'
    except OSError as exc:
        return f'error: {exc}'
    finally:
        os.close(fd)
    parent = path.parent
    try:
        pfd = os.open(parent, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    except OSError as exc:
        return f'not_proven: {exc}'
    try:
        try:
            st = os.stat(path.name, dir_fd=pfd, follow_symlinks=False)
        except FileNotFoundError:
            return 'absent'
        if (st.st_dev, st.st_ino) != want or not stat.S_ISDIR(st.st_mode):
            return 'not_proven: root identity changed'
        os.rmdir(path.name, dir_fd=pfd)
        return 'removed'
    except OSError as exc:
        return f'error: {exc}'
    finally:
        os.close(pfd)


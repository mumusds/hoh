"""Noise admission and the result merge of the M4 measurement (CR-028 §5.1 测量排他, M4A-1502 NOISE).

The guardian samples, once a second from admission to cleanup, every runnable task (state R) whose last CPU is one of
the measured CPUs (0-3) with its kernel identity and cgroup. A task is allowed when it is a kernel thread, part of this
measurement's tree, or in a cgroup the frozen environment declares as a necessary service; a declared user manager's own
init.scope admits only that manager's main process, bound at admission and read again at cleanup (`bind_manager`).
The tree is judged by cgroup first (M4T03A-502): a task in a registered tree cgroup (the work scope, each phase scope,
the outer scope, a registered cgroup) is the measurement's; a descendant of the runner counts only there or as the runner itself or one of its direct
children in the runner's own cgroup (its systemd-run and systemctl helpers); the guardian's cgroup holds the guardian
and its helpers, none of which descends from the runner. A transient scope of the real user manager that a descendant
of the runner started (the product's delegated host scope, a test's private manager) is part of the tree when its first
sight proved it (`scope_proof`, ADR-042 decisions 4a and 4b): every process in it then was a descendant of the runner by
pid, start time and an ancestry chain read twice, and the guardian registered the scope, so the cleanup ends it.
A transient service of the real manager is part of the tree when its first sight proved it by the measurement's mark
(HOH_M4_ORIGIN holding this execution's exec id) in its unit environment, read through the manager: the manager forks a
service, so no ancestry can prove it.
Each window carries the first sights made since the previous one; the first sight of a cgroup object (path, device,
inode) decides, once, and a task belongs to a proven object only when its own sample read that object's identity at
the path (C5FIX-102/200): another cgroup made at the path later is a new object. A descendant of the runner anywhere
else has left the tree it was started in (a self-made sibling cgroup, a unit the manager forked without the mark, a scope not proven at
its first sight, the guardian's or the runner's cgroup below its direct children): the cleanup does not reach it, so it
is unregistered load.

A sampled task is attributed only inside its process's identity bracket (C5-FIX2 (c), C5FIX-355): the process's start
time, its cgroup and the identities of the unit cgroups on that path are read before its tasks' states and again after
them. Every read of the process is made relative to its directory /proc/<pid>, opened first (DC-NG-ANCHOR): the
directory names one process instance, so once that process is reaped every read relative to it fails ESRCH and none
answers a process that took the pid since (NG-R-100, NG-R-102). Every task read runnable on a measured CPU is an
observation and stays in its window (fail closed): it is attributed to its cgroup only when every read after equals the
one before (`identity` `held`); otherwise it is unregistered load whatever its cgroup (`identity` `lost`, with `lost`
`gone` when the process ended before its closing reads, as the baseline counted a task whose cgroup it could no longer
read, `changed`, or `unreadable`). A read that fails is gone only for ENOENT or ESRCH; any other error (EMFILE, ENFILE,
ENOMEM, EACCES, EIO, ...) or an answer that does not parse is unreadable (NG-R-101): a process or a task that could not
be read is one observation lost `unreadable`, never dropped. A process gone before its first reads, or before its pidfd
was bound, had no state read: it was never seen runnable. A process reaped before its closing reads (C5-FIX3) closes its
bracket on the kernel's exit record instead: a pidfd of its pid opened before the state reads, right after the first
start time read, and bound by the start time read again through the directory right after it (NOISE-GONE-01: opened
after the states, it missed a process reaped in between; DC-NG-ANCHOR: a binding read that succeeds proves the
directory's process was not reaped when the pidfd was opened), held through the closing reads (Linux keeps the cgroup a
process was in when it was reaped, PIDFD_GET_INFO with PIDFD_INFO_EXIT) names the cgroup the state read was attributed
to, and the unit identities on that path read again are unchanged: `held`, `closing` `exit`. Without a bound pidfd or
an exit record (an older kernel) the task stays `lost` `gone`; a closing read that is unreadable asks no exit record.
The directory, the pidfd and the task directory of a process are closed before the next process's directory is opened.
The ancestry is read for the bound process only (its parent and start time from one stat read through its directory):
one that could not be read is unknown, never 'not a descendant', and outside the tree cgroups a task of unknown ancestry
is unregistered load, since only its ancestry could tell an escaped descendant of the runner from the guardian's helpers
or a declared service (C5FIX3-R-100).

`evaluate` is pure: the same function judges real windows and injected synthetic ones (test_064_01_noise). Four
classes make the measurement MEASUREMENT_NOISE: an unregistered runnable workload, an observation gap > 2 s, lock
coverage that cannot be verified, and a declared user manager whose binding changed between admission and the final
verdict (verdict --final ends the window; a later change is recorded, never recomputed: ADR-042 item 22).
HoH's own load is never noise: a product overrun stays FAIL.

`merge` applies a verdict to test-result rows: affected rows become SKIPPED with detail reason MEASUREMENT_BUSY or
MEASUREMENT_NOISE, but an existing FAIL row is kept as FAIL; exit 78 for a skip, 1 whenever any row FAILS.
"""
from __future__ import annotations
import errno, fcntl, json, os, re, struct, subprocess, time
from pathlib import Path
import lifecycle, owned
from deadline import Deadline
from proc import cgroup_at, cgroup_of, comm_at, comm_of, lineage_at, proc_dir, start_at, start_time, stat_at, tasks_at

PF_KTHREAD = 0x00200000
MAX_GAP = 2.0
# <linux/pidfd.h>: the first published struct pidfd_info, mask and cgroupid up to exit_code (PIDFD_INFO_SIZE_VER0, which
# every kernel with PIDFD_GET_INFO takes; VER1 adds the coredump fields), the mask bits, and PIDFD_GET_INFO =
# _IOWR(PIDFS_IOCTL_MAGIC 0xFF, 11, struct pidfd_info) of that size (C5FIX3-R-103).
PIDFD_INFO_SIZE = 64
PIDFD_INFO_CGROUPID = 1 << 2
PIDFD_INFO_EXIT = 1 << 3
PIDFD_GET_INFO = (3 << 30) | (PIDFD_INFO_SIZE << 16) | (0xFF << 8) | 11
EXIT_SKIPPED = 78
CLASSES = ('unregistered_workload', 'observation_gap', 'lock_coverage_unverifiable', 'declared_identity_changed')


class DeclaredError(ValueError):
    pass


BROAD = (re.compile(r'.*\.slice$'), re.compile(r'^user@\d+\.service$'), re.compile(r'^session-[^/]+\.scope$'))


def validate_declared(entries) -> list[str]:
    """The necessary-service cgroups of the allow-set, one by one (CR-028 §5.1: declared item by item in the frozen
    environment, never a broad user slice): absolute cgroup paths of a .service or .scope that is not a slice, not a
    user manager (user@N.service) and not a login session (session-*.scope), each of which would mask other loads."""
    if not isinstance(entries, list):
        raise DeclaredError('declared_cgroups must be a list of cgroup paths')
    out = []
    for e in entries:
        if not isinstance(e, str) or not e.startswith('/') or e.endswith('/') or '//' in e or '/../' in e + '/' \
                or '/./' in e + '/':
            raise DeclaredError(f'declared cgroup {e!r} is not a normalised absolute cgroup path')
        leaf = e.rsplit('/', 1)[1]
        if not (leaf.endswith('.service') or leaf.endswith('.scope')) or any(b.match(leaf) for b in BROAD):
            raise DeclaredError(f'declared cgroup {e!r} is not one service or scope: a slice, a user manager or a login '
                                f'session would hide other loads')
        if e in out:
            raise DeclaredError(f'declared cgroup {e!r} appears twice')
        out.append(e)
    return out


# The user manager's own cgroup (systemd's DelegateSubgroup of user@UID.service), declarable for its main process only.
USER_MANAGER = re.compile(r'^(?:/[^/]+)*/user@(\d+)\.service/init\.scope$')
# One answer about the user manager (both systemctl calls): a bracket asks twice, so it stays well inside a guardian
# request's 30 s reply (client.REPLY_S) when it runs at the final verdict.
MANAGER_S = 5.0
BOUND = ('unit', 'pid', 'start', 'invocation_id', 'version', 'comm', 'cmdline')


def manager_of(cg: str) -> str | None:
    """user@UID.service when the cgroup `cg` is that user manager's own init.scope, else None."""
    m = USER_MANAGER.match(norm(cg)) if cg else None
    return f'user@{m.group(1)}.service' if m else None


def manager_answer(unit: str) -> dict:
    """What the managers say of the user manager `unit`: its MainPID, InvocationID and ControlGroup through the system
    manager, and the running user manager's Version through its own bus (this user's: `bind_manager` checks the uid).
    A manager that does not answer within MANAGER_S raises DeclaredError."""
    out, bound = {}, Deadline.after(MANAGER_S)
    env = dict(os.environ)  # `systemctl --user` finds this user's manager through it (as wrapper.real_manager_env)
    env.setdefault('XDG_RUNTIME_DIR', f'/run/user/{os.getuid()}')
    for argv in (['systemctl', 'show', unit, '-p', 'MainPID,InvocationID,ControlGroup'],
                 ['systemctl', '--user', 'show', '-p', 'Version']):
        try:
            r = owned.run(argv, capture_output=True, text=True, timeout=bound.remaining(floor=0.01), env=env)
        except (OSError, subprocess.SubprocessError) as exc:
            raise DeclaredError(f'{" ".join(argv)}: {exc}') from None
        if r.returncode != 0:
            raise DeclaredError(f'{" ".join(argv)} exited {r.returncode}: {r.stderr.strip()[-300:]}')
        out.update(line.split('=', 1) for line in r.stdout.splitlines() if '=' in line)
    return out


def manager_process(pid: int) -> dict:
    """The user manager process's own reads: its start time, cgroup, comm and cmdline, all readable by its user. Its exe
    is not: the manager holds CAP_WAKE_ALARM, which this user's processes lack, so the ptrace read check refuses them
    /proc/<pid>/exe (EACCES). A read that fails raises DeclaredError."""
    try:
        return {'start': start_time(pid), 'cgroup': cgroup_of(pid),
                'comm': comm_of(pid),
                'cmdline': Path(f'/proc/{pid}/cmdline').read_bytes().decode('utf-8', 'replace').split('\0')}
    except (OSError, ValueError, IndexError) as exc:
        raise DeclaredError(f'the user manager process {pid} cannot be read: {exc}') from None


def bind_manager(cg: str, answer=None, process=None) -> dict:
    """The identity a declared user manager's init.scope is admitted for (lead decision 2026-12-05, C5-FIX3): read in a
    bracket, the managers' answer (`manager_answer`), the main process's reads (`manager_process`), the managers'
    answer again, which must equal the first. This user's manager only, a MainPID inside that init.scope, an
    InvocationID and a Version: else (or when any read fails) DeclaredError, fail closed."""
    answer, process = answer or manager_answer, process or manager_process
    unit = manager_of(cg)
    if unit is None:
        raise DeclaredError(f'declared cgroup {cg!r} is not a user manager\'s init.scope')
    if unit != f'user@{os.getuid()}.service':
        raise DeclaredError(f'{unit} is not the manager of this user (uid {os.getuid()}): its Version cannot be read here')
    before = answer(unit)
    try:
        pid = int(before.get('MainPID') or 0)
    except ValueError:
        pid = 0
    if pid <= 0 or not before.get('InvocationID') or not before.get('Version'):
        raise DeclaredError(f'{unit}: no MainPID, InvocationID or Version: {before}')
    if norm(before.get('ControlGroup') or '') + '/init.scope' != norm(cg):
        raise DeclaredError(f'{unit}: its ControlGroup {before.get("ControlGroup")!r} does not hold {cg}')
    seen = process(pid)
    after = answer(unit)
    keys = ('MainPID', 'InvocationID', 'ControlGroup', 'Version')
    if [after.get(k) for k in keys] != [before.get(k) for k in keys]:
        raise DeclaredError(f'{unit} changed while it was read: {before} then {after}')
    if norm(seen.get('cgroup') or '') != norm(cg):
        raise DeclaredError(f'{unit}: its MainPID {pid} is in {seen.get("cgroup")!r}, not in {cg}')
    return {'cgroup': norm(cg), 'unit': unit, 'pid': pid, 'start': seen['start'], 'invocation_id': before['InvocationID'],
            'version': before['Version'], 'comm': seen['comm'], 'cmdline': seen['cmdline']}


def bind_declared(declared, answer=None, process=None) -> dict:
    """{cgroup: binding} of every declared user manager init.scope (`bind_manager`), at admission; {} when none is
    declared (no manager is asked)."""
    return {norm(cg): bind_manager(cg, answer, process) for cg in declared or [] if manager_of(cg)}


def rebind(bindings: dict, answer=None, process=None) -> list[str]:
    """Why the declared user managers' bindings no longer hold, read again in the same bracket (at verdict --final, and at
    cleanup only to record): a field of `BOUND` that changed since admission, or a read that failed (fail closed); [] when
    each holds or none is bound."""
    out = []
    for cg, was in (bindings or {}).items():
        try:
            now = bind_manager(cg, answer, process)
        except DeclaredError as exc:
            out.append(f'{cg}: {exc}')
            continue
        changed = [k for k in BOUND if now.get(k) != was.get(k)]
        if changed:
            out.append(f'{cg}: {", ".join(changed)} changed since admission')
    return out


def reread(bindings: dict, answer=None, process=None) -> list[str]:
    """`rebind` where any failure, not only a DeclaredError, is a reason too (fail closed): the guardian's reads at
    verdict --final and at cleanup, and the wrapper's in its own cleanup (C5FIX3-R-302)."""
    try:
        return rebind(bindings, answer, process)
    except Exception as exc:  # noqa: BLE001 -- unread is unproven
        return [f'the declared user managers could not be read again: {type(exc).__name__}: {exc}']


def norm(path: str) -> str:
    """One spelling of a cgroup path (lifecycle.cgroup_path); the empty path (not read) stays empty."""
    return lifecycle.cgroup_path(path) if path else ''


def within(cg: str, roots) -> bool:
    """Whether the cgroup `cg` is one of `roots` or below one, compared in their normal form (C5FIX-103)."""
    cg = norm(cg)
    return bool(cg) and any(cg == r or cg.startswith(r.rstrip('/') + '/') for r in (norm(p) for p in roots if p))


def classify(task: dict, tree: dict) -> str:
    if task.get('kthread'):
        return 'kernel'
    if task.get('identity') == 'lost':  # C5-FIX2 (c): not one process across the reads that attribute it
        return 'unregistered'
    cg = task.get('cgroup') or ''
    if within(cg, tree.get('tree_cgroups', [])):
        return 'measurement'
    if task.get('runner_descendant') is None:  # C5FIX3-R-100: an ancestry not read may be an escaped descendant's
        return 'unregistered'
    if task.get('runner_descendant'):
        runner_cg = tree.get('runner_cgroup')
        return 'measurement' if task.get('runner_child') is True and runner_cg and cg == runner_cg else 'unregistered'
    if within(cg, [tree.get('guardian_cgroup')]):
        return 'measurement'
    for path in tree.get('declared_cgroups', []):
        if within(cg, [path]):
            if manager_of(path) is None:
                return 'declared'
            # A user manager's init.scope admits its bound main process only (lead decision 2026-12-05): (sd-pam) and
            # any other process there stay load, and so does every one when the scope was not bound.
            b = (tree.get('declared_bindings') or {}).get(norm(path))
            mine = b is not None and norm(cg) == norm(path) and task.get('pid') == b.get('pid') \
                and task.get('process_start') == b.get('start')
            return 'declared' if mine else 'unregistered'
    return 'unregistered'


def descent(seen: dict, runner) -> str | None:
    """Why the processes of a scope's look do not all descend from the runner, or None when they do: at least one
    process, every one inside the scope's cgroup and not the runner, the runner's exact (pid, start time) in each one's
    ancestry chain. A pid of the runner under another start time is a reused pid, not the runner."""
    rpid, rstart = int(runner['pid']), str(runner['start'])
    cg = norm(seen.get('cgroup') or '')
    procs = seen.get('members') or []
    if not procs:
        return 'no process'
    for m in procs:
        try:
            ident = (int(m['pid']), str(m['start']))
            chain = [(int(p), str(s)) for p, s in m.get('chain') or []]
        except (KeyError, TypeError, ValueError):
            return 'a process record without its identity or chain'
        if not within(m.get('cgroup') or '', [cg]):
            return f'process {ident[0]} is outside the scope'
        if ident == (rpid, rstart):
            return 'the runner itself is in the scope'
        if (rpid, rstart) not in chain:
            if any(p == rpid for p, _ in chain):
                return f'process {ident[0]}: the runner\'s pid {rpid} with another start time (a reused pid)'
            return f'process {ident[0]} is not a descendant of the runner'
    return None


def scope_proof(seen: dict, runner) -> dict:
    """Whether the first sight `seen` of a transient unit's cgroup (scopes.look plus the manager's answer and the
    guardian's registration) proves it part of the measurement tree. Both kinds need a complete look with the cgroup's
    identity (device, inode) and a loaded transient unit whose ControlGroup is that cgroup, registered with the guardian
    for that identity. A `.scope` is proven by its processes (`descent`: each one a descendant of the runner); a
    `.service` is forked by the manager, so it is proven only by the measurement's mark in its unit environment (`marked`,
    read by the guardian through the manager), whatever its processes. Without a proof the object is outside the tree
    for good."""
    def no(why: str) -> dict:
        return {'proven': False, 'why': why}
    if not isinstance(runner, dict) or runner.get('pid') is None or runner.get('start') is None:
        return no('no runner identity')
    cg = norm(seen.get('cgroup') or '')
    service = cg.endswith('.service')
    if seen.get('state') != 'observed':
        return no(f'first sight {seen.get("state") or "missing"}: no complete look at its processes')
    if seen.get('dev') is None or seen.get('ino') is None:
        return no('no cgroup identity')
    if not (service or cg.endswith('.scope')):
        return no('not the cgroup of a transient scope or service')
    why = None if service else descent(seen, runner)
    if why:
        return no(why)
    unit = seen.get('unit') or {}
    if unit.get('LoadState') != 'loaded' or unit.get('Transient') != 'yes' or norm(unit.get('ControlGroup') or '') != cg:
        return no('not a loaded transient scope or service of the manager at that cgroup')
    if service and unit.get('marked') is not True:
        return no('a service without the mark of this measurement (HOH_M4_ORIGIN with its exec id) in its unit '
                  'environment')
    if seen.get('registered') is not True:
        return no(f'not registered with the guardian: {seen.get("registration_error") or "no registration"}')
    return {'proven': True, 'why': None}


def unit_paths(cg: str) -> list[str]:
    """The prefixes of the cgroup path `cg` that are a unit's cgroup (a `.scope` or `.service` leaf), shortest first."""
    parts = norm(cg).split('/')
    return [p for p in ('/'.join(parts[:i]) for i in range(2, len(parts) + 1)) if p.endswith(('.scope', '.service'))]


def idents(cg: str) -> dict:
    """{path: [device, inode]} of every unit cgroup on the path of `cg` that exists now; None for one whose identity
    could not be read (EACCES, EIO): no proven object adopts a task there, and no bracket holds across it (C5FIX-401)."""
    out = {}
    for p in unit_paths(cg):
        try:
            ident = lifecycle.cgroup_id(p)
        except OSError:  # not readable: an identity unknown, never one equal to another unknown one (fail closed)
            out[p] = None
            continue
        if ident is not None:
            out[p] = list(ident)
    return out


# A read of /proc that failed (OSError) or whose answer does not parse (ValueError, IndexError).
READ = (OSError, ValueError, IndexError)


def unread(exc: BaseException) -> str:
    """Why a read of a sampled process failed (DC-NG-ANCHOR A3), the one classifier of its reads: 'gone' for ENOENT (a
    task or file no longer there) and ESRCH (the process of the directory was reaped), 'unreadable' for any other
    OSError (EMFILE, ENFILE, ENOMEM, EACCES, EIO, ...) and for an answer that does not parse. Unreadable is never gone:
    the sampler could not see whether the process ran (NG-R-101)."""
    return 'gone' if isinstance(exc, OSError) and exc.errno in (errno.ENOENT, errno.ESRCH) else 'unreadable'


def unreadable(window: dict, exc: BaseException, pid: int, start: str | None = None, cgroup: str = '',
               tid: int | None = None) -> None:
    """A read of the process at `pid` (of its task `tid`) that failed with `exc` (DC-NG-ANCHOR A4): nothing when it is
    gone (never seen runnable, as a process gone before the listing), else one observation in `window` of identity
    lost, lost 'unreadable', with what was read of it (fail closed)."""
    if unread(exc) == 'gone':
        return
    window['tasks'].append({'pid': pid, 'tid': tid, 'start': start, 'comm': '?', 'cpu': None, 'cgroup': cgroup,
                            'idents': {}, 'kthread': False, 'runner_descendant': None, 'runner_child': None,
                            'identity': 'lost', 'lost': 'unreadable'})


def sample(cpus: set[int], runner: tuple[int, str] | None, lock_coverage: bool) -> dict:
    """One window: every task runnable now (state R) on one of `cpus`, from /proc, each read once inside its process's
    identity bracket (C5FIX-355), every read of a process relative to its directory /proc/<pid> (`anchored`,
    DC-NG-ANCHOR): per process the directory, its start time, a pidfd of the pid bound by the start time read again
    through the directory (`bound`, NOISE-GONE-01), its cgroup, its task list and the identities of the unit cgroups on
    the cgroup's path, then its tasks' states, then (`observe`, for a process with a task seen runnable) the cgroup, the
    unit identities and the start time again; the directory, the pidfd and the task directory are closed before the next
    process's directory is opened. The unit identities of a cgroup path are read once per window, before the first state
    read of a process in it, and that before-reading serves every later process of the window there."""
    window = {'mono': time.monotonic(), 'wall': time.time(), 'lock_coverage': lock_coverage, 'tasks': []}
    before: dict[str, dict] = {}
    leaves: dict[str, tuple | None] = {}
    for pid_name in os.listdir('/proc'):
        if pid_name.isdigit():
            anchored(window, int(pid_name), cpus, runner, before, leaves)
    return window


def anchored(window: dict, pid: int, cpus: set[int], runner: tuple[int, str] | None, before: dict,
             leaves: dict) -> None:
    """The reads of the process at `pid` in this window (DC-NG-ANCHOR). Its directory /proc/<pid> is opened first and
    every later read of the process is relative to it (A1). The directory names one process instance: once that process
    is reaped each such read fails ESRCH, so none answers a process that took the pid since (one that took it after the
    directory was opened is not this window's observation, as one born after the listing is not). Then its start time, a
    pidfd of the pid, and the binding read, the start time read again through the directory (`bound`, A2), whose
    success proves the directory's process was not reaped when the pidfd was opened, so the pidfd names it; then
    `states`. A read that fails is classified (`unread`, A3), with its outcome (A4): the directory or the first start
    time gone, no observation; unreadable, one observation lost 'unreadable'. A pidfd_open that fails leaves no pidfd
    (no exit record can close the bracket) and the reads go on. A binding read gone: the pidfd is closed, no state is
    read, no observation; unreadable, or another start time: the pidfd is closed before any further read of the process
    (NG-R-101) and the reads go on unbound. The directory, the pidfd and any task directory are closed on every path
    before this returns, so before the next process's directory is opened (A5)."""
    try:
        d = proc_dir(pid)
    except OSError as exc:
        return unreadable(window, exc, pid)
    pidfd = None
    try:
        try:
            start = start_at(d)
        except READ as exc:
            return unreadable(window, exc, pid)
        try:
            pidfd = os.pidfd_open(pid)
        except OSError:  # no pidfd, no exit record: the reads go on through the directory
            pass
        if pidfd is not None:
            try:
                why = None if bound(d, start) else 'changed'
            except READ as exc:
                why = unread(exc)
            if why:  # not bound: closed before any further read of the process
                fd, pidfd = pidfd, None
                os.close(fd)
            if why == 'gone':
                return  # reaped before its binding: no state of it read, never seen runnable
        states(window, d, pid, start, pidfd, cpus, runner, before, leaves)
    finally:
        try:
            if pidfd is not None:
                os.close(pidfd)
        finally:
            os.close(d)


def states(window: dict, d: int, pid: int, start: str, pidfd: int | None, cpus: set[int],
           runner: tuple[int, str] | None, before: dict, leaves: dict) -> None:
    """The reads of the process (`pid`, `start`) of the directory `d` after its binding (`pidfd`, None when none is
    bound), each relative to `d`: its cgroup and its task list, then, once per window and cgroup path, that cgroup's
    identity (`leaves`) and the unit identities on its path (`before`), then each task's state, then `observe` with the
    pidfd when a task was seen runnable on `cpus`. A cgroup or task-list read gone: no observation (no state of it was
    read); unreadable: one observation of the process lost 'unreadable'. A task's state read gone: that task is skipped
    (never seen runnable); unreadable: one observation of that task lost 'unreadable' (A4)."""
    try:
        cgroup = cgroup_at(d)
    except READ as exc:
        return unreadable(window, exc, pid, start)
    try:
        tids = tasks_at(d)
    except READ as exc:
        return unreadable(window, exc, pid, start, cgroup)
    if cgroup not in before:
        leaves[cgroup] = leaf_ident(cgroup)
        before[cgroup] = idents(cgroup)
    seen = []
    for tid in tids:
        try:
            f = stat_at(d, tid)
            runnable = f[0] == 'R' and int(f[36]) in cpus
        except READ as exc:
            unreadable(window, exc, pid, None, cgroup, tid)
            continue
        if runnable:
            seen.append((tid, f))
    if seen:
        observe(window, d, pid, start, cgroup, before[cgroup], seen, runner, leaves[cgroup], pidfd)


def leaf_ident(cg: str) -> tuple | None:
    """(device, inode) of the cgroup `cg` itself, or None when it is gone or could not be read: no exit record of a
    process can then be matched to it (C5-FIX3, fail closed)."""
    try:
        return lifecycle.cgroup_id(cg)
    except OSError:
        return None


def bound(d: int, start: str) -> bool:
    """Whether the process of the directory `d` still has the start time `start` (C5-FIX3, DC-NG-ANCHOR A2): the binding
    read, through the directory right after a pidfd of its pid was opened, before any state is read (NOISE-GONE-01). The
    directory names one process, so a read that succeeds proves that process was not reaped when the pidfd was opened:
    the pidfd names it. A read that fails raises; the caller classifies it (`unread`)."""
    return start_at(d) == start


def exit_cgroup(pidfd: int) -> int | None:
    """The id of the cgroup (its cgroupfs inode) the kernel recorded when the process behind `pidfd` was reaped
    (PIDFD_GET_INFO with PIDFD_INFO_EXIT, Linux 6.15 and later), or None: the process is not reaped yet, the kernel
    keeps no exit record (older kernels refuse the request), or the record has no cgroup."""
    buf = bytearray(PIDFD_INFO_SIZE)
    struct.pack_into('=Q', buf, 0, PIDFD_INFO_EXIT | PIDFD_INFO_CGROUPID)
    try:
        fcntl.ioctl(pidfd, PIDFD_GET_INFO, buf)
    except OSError:
        return None
    mask, cgroupid = struct.unpack_from('=QQ', buf, 0)
    if mask & PIDFD_INFO_EXIT and mask & PIDFD_INFO_CGROUPID:
        return cgroupid
    return None


def reaped(pidfd: int | None, cgroup: str, units: dict, leaf) -> tuple[str | None, str | None]:
    """(lost, closing) of a process whose closing reads failed (C5-FIX3): its bracket closes on the kernel's exit record
    when a bound pidfd has one naming the cgroup `cgroup` read before the states (inode `leaf`), and the unit identities
    on that path, read again now, equal `units` with none unknown: (None, 'exit'). An exit record naming another cgroup,
    or changed or unknown unit identities, is `changed`; no bound pidfd or no exit record is `gone` (fail closed)."""
    exited = exit_cgroup(pidfd) if pidfd is not None else None
    if exited is None or leaf is None:
        return 'gone', None
    if exited != leaf[1]:
        return 'changed', None
    units_again = idents(cgroup)
    if units_again != units or None in units.values() or None in units_again.values():
        return 'changed', None
    return None, 'exit'


def closing_reads(d: int, pid: int, start: str, cgroup: str, units: dict, runner: tuple[int, str] | None, leaf,
                  pidfd: int | None) -> tuple:
    """(descendant, child, lost, closing): the ancestry of the process (`pid`, `start`) of the directory `d`, then the
    closing reads of its bracket, the cgroup, the unit identities and the start time, each but the unit identities
    (cgroupfs) relative to `d`. The ancestry is read for that process only (`lineage_at`: its parent and start time from
    one stat read through the directory); one that could not be read is unknown (None), never 'not a descendant'
    (C5FIX3-R-100). `lost` is None only when each closing read equals its reading before the states, else `changed`; a
    unit identity that could not be read, on either side, is `changed` (C5FIX-401), and a change the cgroup or unit
    reads saw is decided before the start time is read again, so a reap right after them never discards it
    (C5FIX3-R-101). A closing read that fails is classified (`unread`, DC-NG-ANCHOR A3): gone, the process was reaped
    (through the directory, never a read of a process that took the pid since: NG-R-102), so its bracket closes on the
    exit record of the bound `pidfd` (`reaped`: `closing` `exit`, else `gone` or `changed`); unreadable, `lost`
    `unreadable` and no exit record is asked for."""
    descendant = child = False
    if runner:
        if (pid, start) == tuple(runner):
            descendant = child = True
        else:
            up = lineage_at(d, start)
            descendant, child = (None, None) if up is None else (tuple(runner) in up, up[:1] == [tuple(runner)])
    try:
        again = cgroup_at(d)
        units_again = idents(again)
        if again != cgroup or units_again != units or None in units.values() or None in units_again.values():
            return descendant, child, 'changed', None
        if start_at(d) != start:
            return descendant, child, 'changed', None
    except READ as exc:
        if unread(exc) == 'unreadable':
            return descendant, child, 'unreadable', None
        return (descendant, child, *reaped(pidfd, cgroup, units, leaf))
    return descendant, child, None, None


def observe(window: dict, d: int, pid: int, start: str, cgroup: str, units: dict, seen: list,
            runner: tuple[int, str] | None, leaf=None, pidfd: int | None = None) -> None:
    """The tasks `seen` runnable (tid, stat fields) of `pid`, read through its directory `d`, whose start time, cgroup
    (its identity `leaf`) and unit identities were read before their states, as was the pidfd bound to it (`pidfd`, None
    without one): each one is an observation in `window` (fail closed, C5FIX-355), with `identity` `held` when its
    bracket held (`closing_reads`), else `lost` with the reason, which classify counts as unregistered load. The main
    thread's state (tid == pid) carries the process's start time: read with another one, its observation is `lost`
    `changed` (DC-NG-ANCHOR A4, a guard: through the directory it cannot differ)."""
    descendant, child, lost, closing = closing_reads(d, pid, start, cgroup, units, runner, leaf, pidfd)
    for tid, f in seen:
        try:
            comm = comm_at(d, tid)
        except OSError:
            comm = '?'
        kthread = bool(int(f[6]) & PF_KTHREAD)
        why, end = ('changed', None) if tid == pid and f[19] != start else (lost, closing)
        task = {'pid': pid, 'tid': tid, 'start': f[19], 'comm': comm, 'cpu': int(f[36]), 'cgroup': cgroup,
                'idents': units, 'kthread': kthread, 'runner_descendant': False if kthread else descendant,
                'runner_child': False if kthread else child, 'identity': 'lost' if why else 'held'}
        if why:
            task['lost'] = why
        if end:
            task['closing'] = end
        if manager_of(cgroup):  # its bound main process is matched by the process's start (a thread's differs)
            task['process_start'] = start
        window['tasks'].append(task)


def evaluate(windows: list[dict], start: float, end: float, tree: dict, max_gap: float = MAX_GAP,
             sights=()) -> dict:
    """The admission verdict over the windows of [start, end] (monotonic seconds). `sights` are first sights no window
    carried yet (the guardian's final verdict, C5FIX-205)."""
    found: dict[str, list] = {c: [] for c in CLASSES}
    decided: dict[tuple, dict] = {}
    # The first sight of each cgroup object (path, device, inode) decides, once (C5F-2, C5FIX-102/200).
    for seen in [s for w in windows for s in (w.get('scopes') or [])] + list(sights):
        key = (norm(seen.get('cgroup') or ''), seen.get('dev'), seen.get('ino'))
        if key[0] and key not in decided:
            decided[key] = scope_proof(seen, tree.get('runner'))
    adopted = [key for key, proof in decided.items() if proof['proven']]
    marks = [start] + [w['mono'] for w in windows] + [end]
    for a, b in zip(marks, marks[1:]):
        if b - a > max_gap:
            found['observation_gap'].append({'from': a, 'to': b, 'gap_s': round(b - a, 3)})
    by_cgroup: dict[str, int] = {}
    lost: dict[str, int] = {}  # tasks counted whose identity bracket did not hold, by reason (C5FIX-355)
    for w in windows:
        if not w.get('lock_coverage', False):
            found['lock_coverage_unverifiable'].append({'mono': w['mono']})
        for t in w.get('tasks', []):
            # A proven object is the tree's for a task whose own sample read that object's identity at its path.
            own = t.get('idents') or {}
            mine = [cg for cg, dev, ino in adopted if own.get(cg) is not None and list(own[cg]) == [dev, ino]]
            if classify(t, {**tree, 'tree_cgroups': list(tree.get('tree_cgroups', [])) + mine}) == 'unregistered':
                found['unregistered_workload'].append({'mono': w['mono'], **{k: t.get(k) for k in ('pid', 'tid', 'start', 'comm', 'cgroup')},
                                                       **({'lost': t['lost']} if t.get('lost') else {})})
                if t.get('lost'):
                    lost[t['lost']] = lost.get(t['lost'], 0) + 1
                by_cgroup[t.get('cgroup') or ''] = by_cgroup.get(t.get('cgroup') or '', 0) + 1
    # A declared user manager whose binding changed between admission and the final verdict voids the run (lead
    # 2026-12-05; ADR-042 item 22: the window ends at verdict --final, a later change is only recorded).
    found['declared_identity_changed'] = [{'why': why} for why in tree.get('declared_changes') or []]
    classes = [c for c in CLASSES if found[c]]
    unproven = [{'cgroup': cg, 'dev': dev, 'ino': ino, 'why': proof['why']}
                for (cg, dev, ino), proof in decided.items() if not proof['proven']]
    return {'status': 'NOISE' if classes else 'OK', 'reason': 'MEASUREMENT_NOISE' if classes else None,
            'classes': classes, 'windows': len(windows), 'evidence': {c: found[c][:20] for c in classes},
            'counts': {c: len(found[c]) for c in CLASSES}, 'unregistered_by_cgroup': by_cgroup,
            'lost': lost,
            'scopes': {'adopted': len(adopted), 'unproven': len(unproven), 'unproven_first': unproven[:20]}}


def exclude_dry_runs(verdict: dict | None, phases) -> dict | None:
    """Caller-supplied phase limits are diagnostic, even in an otherwise quiet, admitted execution (F2-L02).
    Keep noise observations for diagnosis. Older phase records carry only formal=false; C5 feasibility is separate.
    """
    names = sorted({p.get('phase', p.get('name')) for p in phases
                    if p.get('dry_run') is True or (p.get('formal') is False and not p.get('feasibility'))} - {None})
    if not names:
        return verdict
    return {**(verdict or {}), 'status': 'NON_MEASUREMENT', 'reason': 'DRY_RUN_LIMITS', 'dry_run_phases': names}


def merge(rows: list[dict], affected: list[str], verdict: dict | None = None, busy: dict | None = None) -> tuple[list[dict], int]:
    """Apply a busy or noise verdict to test-result rows (contracts/test-result.schema.json)."""
    out = [dict(r) for r in rows]
    skip = None
    if busy is not None:
        skip = {'reason': 'MEASUREMENT_BUSY', **busy}
    elif verdict is not None and verdict.get('status') == 'NON_MEASUREMENT':
        skip = {'reason': 'DRY_RUN_LIMITS', 'phases': verdict.get('dry_run_phases', [])}
    elif verdict is not None and verdict.get('status') == 'NOISE':
        skip = {'reason': 'MEASUREMENT_NOISE', 'classes': verdict['classes']}
    elif verdict is not None and verdict.get('status') == 'MISMATCH':
        mismatches = verdict.get('mismatches', [])
        skip = {'reason': 'REFERENCE_ENV_MISMATCH', 'mismatch_count': len(mismatches),
                'keys': [str(m.get('key', 'envelope') if isinstance(m, dict) else m)[:80] for m in mismatches[:20]]}
    if skip:
        seen = set()
        for r in out:
            if r['test_id'] in affected:
                seen.add(r['test_id'])
                if r['status'] != 'FAIL':
                    r['detail'] = json.dumps({**skip, 'was': r['status']}, separators=(',', ':'))[:4096]
                    r['status'] = 'SKIPPED'
        for test_id in affected:
            if test_id not in seen:
                out.append({'schema_version': '1.0', 'test_id': test_id, 'name': f'm4-measurement::{test_id}',
                            'status': 'SKIPPED', 'detail': json.dumps({**skip, 'was': None}, separators=(',', ':'))[:4096]})
    if any(r['status'] == 'FAIL' for r in out):
        return out, 1
    return out, EXIT_SKIPPED if skip else 0


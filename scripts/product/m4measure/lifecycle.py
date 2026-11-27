"""Ownership manifest and cleanup proof of one measurement execution (CR-028 §5.1 检查进程生命周期, ADR-021; DC-M4T03B).

Containment is by cgroup, not by sampling: the wrapper starts the workload inside a transient scope of the real user
manager (hoh-m4-work-<exec>.scope, RuntimeMaxSec bounded) and each measured phase inside one of its own
(hoh-m4-phase-<exec>-<phase>.scope), each registered with its cgroup path and inode before the command runs (`scoped`).
A forked, setsid or daemonized descendant stays in its scope's cgroup however its leader ends, so nothing is found by
PGID, by session or by name. The guardian keeps the manifest of everything the measured run registered: processes by
pid and start time (held by pidfd), cgroups by path and inode, units of the private manager, scopes of the real manager
(with their cgroup and inode), and the test root. Cleanup touches only those exact objects:

1. every registered process still alive gets SIGTERM through its pidfd;
2. every registered cgroup that is still the registered inode gets cgroup.kill; every process in a registered scope's
   cgroup gets SIGTERM through a pidfd opened for it and confirmed in that cgroup after the open;
3. registered private-manager units are stopped (that manager may be dead already: recorded, not fatal);
4. a scope registered before it had a cgroup (only its name is known) is asked to stop by that name;
5. after KILL_GRACE what is still alive gets SIGKILL: each registered process through its pidfd, each registered cgroup
   still populated through cgroup.kill (the cgroup opened and its inode checked first, the file written beneath it);
6. the proof: every pidfd reports its process ended; every registered cgroup is gone, empty (populated=0), or a cgroup of
   another inode at its path (the registered object was deleted, ADR-021; the newcomer is never touched); a scope
   registered before it had a cgroup proves empty only by systemd answering that no such unit is loaded;
7. only after that proof the registered test root is removed.

A pid or a PGID alone is never signalled (no kill, no killpg): a process whose start time did not match at registration
gets no pidfd and no signal. Should the wrapper and the guardian both die, the work scope's own RuntimeMaxSec and its
user manager end the workload (the lock files are then free, the workload bounded by its scope).
"""
from __future__ import annotations
import math, os, select, shutil, signal, subprocess, time
from pathlib import Path
from proc import Gated, alive_as, cgroup_of

CGROUP_ROOT = Path('/sys/fs/cgroup')
KILL_GRACE = 5.0
SCOPE_STOP_S = 5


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


def cgroup_id(path: str) -> tuple[int, int] | None:
    """(device, inode) of the cgroup directory at `path` (ADR-021): the identity of the object, None when it is gone."""
    try:
        st = os.stat(cgroup_dir(path))
    except FileNotFoundError:
        return None
    return st.st_dev, st.st_ino


def cgroup_ino(path: str) -> int | None:
    ident = cgroup_id(path)
    return ident[1] if ident else None


def same(fd: int, ident) -> bool:
    st = os.fstat(fd)
    return (st.st_dev, st.st_ino) == tuple(ident)


def populated(path: str) -> bool | None:
    """populated from cgroup.events; None when the cgroup is gone."""
    try:
        for line in (cgroup_dir(path) / 'cgroup.events').read_text().splitlines():
            if line.startswith('populated '):
                return line.split()[1] == '1'
    except FileNotFoundError:
        return None
    return None


def cgroup_state(path: str, ident: tuple[int, int]) -> str:
    """removed (no cgroup at the path), replaced (another inode: the registered one was deleted), empty or populated;
    read beneath a descriptor of the directory whose inode was checked, so the answer is about the registered object."""
    try:
        dfd = os.open(cgroup_dir(path), os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    except FileNotFoundError:
        return 'removed'
    try:
        if not same(dfd, ident):
            return 'replaced'
        try:
            fd = os.open('cgroup.events', os.O_RDONLY | os.O_CLOEXEC, dir_fd=dfd)
        except FileNotFoundError:
            return 'removed'
        try:
            text = os.read(fd, 4096).decode()
        finally:
            os.close(fd)
        pop = next((line.split()[1] for line in text.splitlines() if line.startswith('populated ')), '0')
        return 'populated' if pop == '1' else 'empty'
    finally:
        os.close(dfd)


def cgroup_kill(path: str, ident: tuple[int, int]) -> str:
    """cgroup.kill of the registered cgroup only: written beneath a descriptor of the directory whose inode matched."""
    try:
        dfd = os.open(cgroup_dir(path), os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    except FileNotFoundError:
        return 'removed'
    try:
        if not same(dfd, ident):
            return 'replaced'
        try:
            fd = os.open('cgroup.kill', os.O_WRONLY | os.O_CLOEXEC, dir_fd=dfd)
        except FileNotFoundError:
            return 'removed'
        try:
            os.write(fd, b'1')
        finally:
            os.close(fd)
        return 'killed'
    except OSError as exc:
        return f'error: {exc}'
    finally:
        os.close(dfd)


def cgroup_signal(path: str, ident: tuple[int, int], sig) -> dict | str:
    """`sig` to every process of the registered cgroup's subtree, each through a pidfd opened for it and confirmed in
    that subtree after the open (never a bare pid); the directory is walked beneath a descriptor whose inode matched."""
    try:
        dfd = os.open(cgroup_dir(path), os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    except FileNotFoundError:
        return 'removed'
    out = {'signalled': 0, 'ended': 0, 'skipped': 0}
    try:
        if not same(dfd, ident):
            return 'replaced'
        path = cgroup_path(path)
        prefix = path.rstrip('/') + '/'
        for _dirpath, _dirs, _files, sub in os.fwalk('.', dir_fd=dfd):
            try:
                fd = os.open('cgroup.procs', os.O_RDONLY | os.O_CLOEXEC, dir_fd=sub)
            except OSError:
                continue
            try:
                pids = os.read(fd, 1 << 20).split()
            finally:
                os.close(fd)
            for pid in (int(x) for x in pids):
                try:
                    pfd = os.pidfd_open(pid)
                except (ProcessLookupError, PermissionError):
                    out['ended'] += 1
                    continue
                try:
                    cg = cgroup_of(pid)
                    if (cg == path or cg.startswith(prefix)) and cgroup_id(path) == tuple(ident):
                        out[{'signalled': 'signalled', 'ended': 'ended'}.get(send(pfd, sig), 'skipped')] += 1
                    else:
                        out['skipped'] += 1
                finally:
                    os.close(pfd)
        return out
    finally:
        os.close(dfd)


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
        r = subprocess.run(['systemd-run', '--version'], capture_output=True, text=True, timeout=15)
        words = (r.stdout.splitlines() or [''])[0].split()
        _SYSTEMD_RUN_VERSION.append(int(words[1]) if len(words) > 1 and words[1].isdigit() else 0)
    return _SYSTEMD_RUN_VERSION[0]


def scope_argv(unit: str, runtime_max_s: int, properties: list[str] | tuple = ()) -> list[str]:
    """systemd-run of a transient scope of the calling user's manager, bounded by RuntimeMaxSec and stopped with SIGKILL
    after TimeoutStopSec (plus `properties`); the command runs in it with the same pid (systemd-run moves itself into
    the scope, then execs). systemd 254 and later expand `$` in the command unless told not to; older ones never expand
    a scope's command."""
    no_expansion = ['--expand-environment=no'] if systemd_run_version() >= 254 else []
    extra = [x for prop in properties for x in ('-p', prop)]
    return ['systemd-run', '--user', '--scope', '--quiet', '--collect', *no_expansion, f'--unit={unit}',
            '-p', f'RuntimeMaxSec={int(runtime_max_s)}', '-p', f'TimeoutStopSec={SCOPE_STOP_S}', *extra, '--']


class Scoped(Gated):
    """A command started behind the gate inside a fresh transient scope: `cgroup` is the scope's cgroup once the child
    is in it (None if it never got there within `limit`). Register the scope (name, cgroup) before `release()`: from
    then on every descendant is in that cgroup, however its parent ends."""
    def __init__(self, argv: list[str], unit: str, runtime_max_s: int, limit: float = 10.0, **popen):
        super().__init__(argv, prefix=scope_argv(unit, runtime_max_s), **popen)
        self.unit = unit
        self.cgroup = None
        end = time.monotonic() + limit
        while time.monotonic() < end and self.child.poll() is None:
            cg = cgroup_of(self.child.pid)
            if cg.endswith('/' + unit):
                self.cgroup = cg
                break
            time.sleep(0.01)

    def abort(self, wait: float = 10.0) -> int | None:
        """The gate exits 125 unrun; a systemd-run that has not exec'd it yet is ended through a pidfd (our child)."""
        super().abort()
        try:
            return self.child.wait(timeout=wait)
        except subprocess.TimeoutExpired:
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
    def __init__(self, real_env: dict, protected: list[str] | tuple = ()):
        self.real_env = real_env
        # The cgroups of the guardian and the runner: no registered cgroup may contain them.
        self.protected = [cgroup_path(c) for c in protected if c]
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
            self.units.append(rec)
        elif kind == 'scope':
            rec = {'name': item['name'], 'cgroup': item.get('cgroup'), 'dev': None, 'ino': None,
                   'role': item.get('role', ''), 'phase': item.get('phase')}
            if rec['cgroup']:
                rec['cgroup'] = self.check_containment(rec['cgroup'])
                ident = cgroup_id(rec['cgroup'])
                if ident is None:
                    raise ValueError(f'scope {rec["name"]}: cgroup {rec["cgroup"]} does not exist')
                rec['dev'], rec['ino'] = ident
            existing = next((s for s in self.scopes if s['name'] == rec['name']), None)
            if existing:  # the intent registered before the scope existed, now with its cgroup
                if existing['cgroup'] and existing['cgroup'] != rec['cgroup']:
                    raise ValueError(f'scope {rec["name"]} already registered with cgroup {existing["cgroup"]}')
                existing.update({k: v for k, v in rec.items() if v is not None})
                rec = existing
            else:
                self.scopes.append(rec)
        elif kind == 'root':
            rec = {'path': str(Path(item['path']).resolve())}
            self.roots.append(rec)
        else:
            raise ValueError(f'unknown registration kind {kind!r}')
        return {k: v for k, v in rec.items() if k != 'fd'}

    def describe(self) -> dict:
        strip = lambda rows: [{k: v for k, v in r.items() if k != 'fd'} for r in rows]  # noqa: E731
        return {'processes': strip(self.processes), 'cgroups': strip(self.cgroups), 'units': self.units,
                'scopes': self.scopes, 'roots': self.roots, 'protected': self.protected}

    @staticmethod
    def restore(real_env: dict, described: dict) -> 'Manifest':
        """A manifest rebuilt from a persisted describe() (the wrapper's own cleanup after its guardian died): every
        process is reopened by pid and start time, so one that ended in between gets no pidfd."""
        m = Manifest(real_env, described.get('protected', []))
        for p in described.get('processes', []):
            m.processes.append({**p, 'fd': pidfd_for(int(p['pid']), str(p['start']))})
        m.cgroups = [dict(c) for c in described.get('cgroups', [])]
        m.units = [dict(u) for u in described.get('units', [])]
        m.scopes = [dict(s) for s in described.get('scopes', [])]
        m.roots = [dict(r) for r in described.get('roots', [])]
        return m

    def systemctl(self, args: list[str], runtime_dir: str) -> dict:
        env = {k: v for k, v in self.real_env.items() if k != 'DBUS_SESSION_BUS_ADDRESS'}
        env['XDG_RUNTIME_DIR'] = runtime_dir
        try:
            r = subprocess.run(['systemctl', '--user', *args], env=env, capture_output=True, text=True, timeout=15)
            return {'argv': args, 'exit': r.returncode, 'stderr': r.stderr.strip()[-2000:]}
        except subprocess.TimeoutExpired:
            return {'argv': args, 'exit': None, 'stderr': 'timeout'}

    def scope_state(self, name: str) -> dict:
        """What the real manager says about a unit: LoadState, ActiveState, ControlGroup, InvocationID (or why not)."""
        env = {k: v for k, v in self.real_env.items() if k != 'DBUS_SESSION_BUS_ADDRESS'}
        try:
            r = subprocess.run(['systemctl', '--user', 'show', name, '-p', 'LoadState,ActiveState,ControlGroup,InvocationID'],
                               env=env, capture_output=True, text=True, timeout=15)
        except subprocess.TimeoutExpired:
            return {'exit': None, 'error': 'timeout'}
        props = dict(line.split('=', 1) for line in r.stdout.splitlines() if '=' in line)
        return {'exit': r.returncode, **props, **({'error': r.stderr.strip()[-500:]} if r.returncode else {})}

    def held_cgroups(self) -> list[dict]:
        """Every registered cgroup with an identity: the cgroup rows and the scopes that have their cgroup."""
        rows = [{'kind': 'cgroup', 'path': c['path'], 'id': (c['dev'], c['ino']), 'role': c['role'], 'name': None}
                for c in self.cgroups]
        rows += [{'kind': 'scope', 'path': s['cgroup'], 'id': (s['dev'], s['ino']), 'role': s['role'], 'name': s['name']}
                 for s in self.scopes if s.get('cgroup') and s.get('ino') is not None]
        return rows

    def cleanup(self, deadline: float) -> dict:
        """Run the cleanup in the order above; the proof says ok only if every registered object is accounted for."""
        t0 = time.monotonic()
        steps: dict = {'cgroups': [], 'units': [], 'scopes': [], 'processes': [], 'roots': []}
        problems: list[str] = []
        procs = [{'row': p, 'signals': []} for p in self.processes]
        for t in procs:
            if send(t['row'].get('fd'), signal.SIGTERM) == 'signalled':
                t['signals'].append('SIGTERM')
        cgs = self.held_cgroups()
        for c in cgs:
            # A registered cgroup is killed at once; a scope's processes get SIGTERM first (the work scope holds the
            # workload, which ends its own children), cgroup.kill after the grace.
            c['actions'] = [{'cgroup.kill': cgroup_kill(c['path'], c['id'])} if c['kind'] == 'cgroup'
                            else {'SIGTERM': cgroup_signal(c['path'], c['id'], signal.SIGTERM)}]
        for u in self.units:
            steps['units'].append({'name': u['name'], 'role': u['role'],
                                   **self.systemctl(['stop', u['name']], u['runtime_dir'])})
        # A scope registered before it had a cgroup has only its name: the manager is asked to stop it by that name.
        rt = self.real_env.get('XDG_RUNTIME_DIR', '')
        stops = {s['name']: self.systemctl(['stop', '--no-block', s['name']], rt) for s in self.scopes
                 if not (s.get('cgroup') and s.get('ino') is not None)}

        def settled() -> bool:
            return all(t['row'].get('fd') is None or ended(t['row']['fd']) for t in procs) and \
                all(cgroup_state(c['path'], c['id']) != 'populated' for c in cgs)
        grace = min(deadline, time.monotonic() + KILL_GRACE)
        while not settled() and time.monotonic() < grace:
            time.sleep(0.05)
        for t in procs:
            if t['row'].get('fd') is not None and not ended(t['row']['fd']):
                if send(t['row']['fd'], signal.SIGKILL) == 'signalled':
                    t['signals'].append('SIGKILL')
        for c in cgs:
            if cgroup_state(c['path'], c['id']) == 'populated':
                c['actions'].append({'cgroup.kill': cgroup_kill(c['path'], c['id'])})
        while not settled() and time.monotonic() < deadline:
            time.sleep(0.05)
        for t in procs:
            r = t['row']
            done = r.get('fd') is None or ended(r['fd'])
            row = {'pid': r['pid'], 'start': r['start'], 'role': r.get('role', ''), 'signals': t['signals'],
                   'result': 'ended' if r.get('fd') is not None and done else ('alive' if not done else 'not_held')}
            steps['processes'].append(row)
            if not done:
                problems.append(f'process {row["pid"]} ({row["role"]}) did not end')
        for c in cgs:
            state = cgroup_state(c['path'], c['id'])
            row = {'path': c['path'], 'role': c['role'], 'registered_id': list(c['id']), 'actions': c['actions'],
                   'result': state}
            if c['kind'] == 'scope':
                row['name'] = c['name']
                steps['scopes'].append(row)
            else:
                steps['cgroups'].append(row)
            if state == 'populated':
                problems.append(f'{c["kind"]} {c["name"] or c["path"]} cgroup {c["path"]} is still populated')
        for s in self.scopes:
            if s.get('cgroup') and s.get('ino') is not None:
                continue
            # Registered before systemd-run made it: no cgroup of ours to look at. Only the manager answering that no
            # such unit is loaded (it never started, or it stopped and its cgroup went with it) proves it empty.
            end = min(deadline, time.monotonic() + SCOPE_STOP_S)
            state = self.scope_state(s['name'])
            while not self.not_loaded(state) and time.monotonic() < end:
                time.sleep(0.1)
                state = self.scope_state(s['name'])
            row = {'name': s['name'], 'role': s['role'], 'cgroup': None, 'stop': stops.get(s['name']), 'show': state}
            if self.not_loaded(state):
                row['result'] = 'not_loaded'
            else:
                row['result'] = 'unconfirmed'
                problems.append(f'scope {s["name"]} was registered without its cgroup and the manager does not '
                                f'confirm that no such unit is loaded: {state}')
            steps['scopes'].append(row)
        if not problems:
            for r in self.roots:
                steps['roots'].append({'path': r['path'], 'result': remove_root(Path(r['path']))})
        else:
            steps['roots'] = [{'path': r['path'], 'result': 'kept_for_diagnosis'} for r in self.roots]
        return {'ok': not problems, 'problems': problems, 'steps': steps,
                'elapsed_s': round(time.monotonic() - t0, 3)}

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


def remove_root(path: Path) -> str:
    """Remove one registered test root, giving back the permissions a private manager took from its directories."""
    if not path.exists():
        return 'absent'
    for dirpath, dirnames, _files in os.walk(path):
        for d in dirnames:
            p = os.path.join(dirpath, d)
            if not os.path.islink(p):
                try:
                    os.chmod(p, 0o700)
                except OSError:
                    pass
    try:
        os.chmod(path, 0o700)
        shutil.rmtree(path)
        return 'removed'
    except OSError as exc:
        return f'error: {exc}'


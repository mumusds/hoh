"""Ownership manifest and cleanup proof of one measurement execution (CR-028 §5.1 检查进程生命周期, ADR-021).

The guardian keeps the manifest of everything the measured run registered before starting it: processes by pid and
start time (held by pidfd), cgroups by path and inode, units of the private manager, the outer scope of the real
manager, phase process groups, and the test root. Cleanup touches only those exact objects, in this order:

1. phase process groups whose leader is still the registered process (pidfd + start time) get SIGKILL;
2. registered cgroups that are still the registered inode get cgroup.kill and must reach populated=0;
3. registered private-manager units are stopped (that manager may be dead already: recorded, not fatal);
4. registered real-manager scopes are stopped and their cgroup must be gone or populated=0;
5. every registered pidfd must report its process ended;
6. only after that proof the registered test root is removed.

A cgroup or process that is no longer the registered one (another inode, another start time) is never signalled: it is
reported as an identity mismatch and the proof fails. Nothing is found by name.
"""
from __future__ import annotations
import os, select, shutil, signal, subprocess, time
from pathlib import Path
from proc import alive_as

CGROUP_ROOT = Path('/sys/fs/cgroup')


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


def cgroup_dir(path: str) -> Path:
    return CGROUP_ROOT / path.lstrip('/')


def cgroup_ino(path: str) -> int | None:
    try:
        return os.stat(cgroup_dir(path)).st_ino
    except FileNotFoundError:
        return None


def populated(path: str) -> bool | None:
    """populated from cgroup.events; None when the cgroup is gone."""
    try:
        for line in (cgroup_dir(path) / 'cgroup.events').read_text().splitlines():
            if line.startswith('populated '):
                return line.split()[1] == '1'
    except FileNotFoundError:
        return None
    return None


class Manifest:
    def __init__(self, real_env: dict):
        self.real_env = real_env
        self.processes: list[dict] = []   # {pid, start, role, fd}
        self.cgroups: list[dict] = []     # {path, ino, role}
        self.units: list[dict] = []       # {name, runtime_dir, role}
        self.scopes: list[dict] = []      # {name, cgroup, ino, role}
        self.groups: list[dict] = []      # {pgid, leader_pid, leader_start, fd, phase}
        self.roots: list[dict] = []       # {path}

    def register(self, item: dict) -> dict:
        kind = item.get('kind')
        if kind == 'process':
            pid, start = int(item['pid']), str(item['start'])
            fd = pidfd_for(pid, start)
            rec = {'pid': pid, 'start': start, 'role': item.get('role', ''), 'fd': fd, 'alive_at_registration': fd is not None}
            self.processes.append(rec)
        elif kind == 'cgroup':
            ino = cgroup_ino(item['path'])
            rec = {'path': item['path'], 'ino': ino, 'role': item.get('role', '')}
            self.cgroups.append(rec)
        elif kind == 'unit':
            rec = {'name': item['name'], 'runtime_dir': item['runtime_dir'], 'role': item.get('role', '')}
            self.units.append(rec)
        elif kind == 'scope':
            rec = {'name': item['name'], 'cgroup': item.get('cgroup'), 'ino': None, 'role': item.get('role', '')}
            if rec['cgroup']:
                rec['ino'] = cgroup_ino(rec['cgroup'])
            existing = next((s for s in self.scopes if s['name'] == rec['name']), None)
            if existing:  # the intent registered before the scope existed, now with its cgroup
                if existing['cgroup'] and existing['cgroup'] != rec['cgroup']:
                    raise ValueError(f'scope {rec["name"]} already registered with cgroup {existing["cgroup"]}')
                existing.update({k: v for k, v in rec.items() if v is not None})
                rec = existing
            else:
                self.scopes.append(rec)
        elif kind == 'group':
            pid, start = int(item['leader_pid']), str(item['leader_start'])
            rec = {'pgid': int(item['pgid']), 'leader_pid': pid, 'leader_start': start, 'fd': pidfd_for(pid, start),
                   'phase': item.get('phase', '')}
            self.groups.append(rec)
        elif kind == 'root':
            rec = {'path': str(Path(item['path']).resolve())}
            self.roots.append(rec)
        else:
            raise ValueError(f'unknown registration kind {kind!r}')
        return {k: v for k, v in rec.items() if k != 'fd'}

    def describe(self) -> dict:
        strip = lambda rows: [{k: v for k, v in r.items() if k != 'fd'} for r in rows]  # noqa: E731
        return {'processes': strip(self.processes), 'cgroups': strip(self.cgroups), 'units': self.units,
                'scopes': self.scopes, 'groups': strip(self.groups), 'roots': self.roots}

    def kill_group(self, g: dict, sig=signal.SIGKILL) -> str:
        """Signal a registered phase group only while its leader is still the registered process."""
        if g.get('fd') is None or ended(g['fd']) or not alive_as(g['leader_pid'], g['leader_start']):
            return 'leader_gone'
        try:
            signal.pidfd_send_signal(g['fd'], sig)
            os.killpg(g['pgid'], sig)
            return 'signalled'
        except ProcessLookupError:
            return 'gone'

    def systemctl(self, args: list[str], runtime_dir: str) -> dict:
        env = {k: v for k, v in self.real_env.items() if k != 'DBUS_SESSION_BUS_ADDRESS'}
        env['XDG_RUNTIME_DIR'] = runtime_dir
        try:
            r = subprocess.run(['systemctl', '--user', *args], env=env, capture_output=True, text=True, timeout=15)
            return {'argv': args, 'exit': r.returncode, 'stderr': r.stderr.strip()[-2000:]}
        except subprocess.TimeoutExpired:
            return {'argv': args, 'exit': None, 'stderr': 'timeout'}

    def cleanup(self, deadline: float) -> dict:
        """Run the cleanup in the order above; the proof says ok only if every registered object is accounted for."""
        t0 = time.monotonic()
        steps: dict = {'groups': [], 'cgroups': [], 'units': [], 'scopes': [], 'processes': [], 'roots': []}
        problems: list[str] = []
        for g in self.groups:
            steps['groups'].append({'pgid': g['pgid'], 'phase': g['phase'], 'result': self.kill_group(g)})
        for c in self.cgroups:
            ino = cgroup_ino(c['path'])
            row = {'path': c['path'], 'role': c['role'], 'registered_ino': c['ino'], 'ino': ino}
            if ino is None:
                row['result'] = 'removed'
            elif ino != c['ino']:
                row['result'] = 'identity_mismatch'
                problems.append(f'cgroup {c["path"]} is another inode ({ino} != {c["ino"]}): not touched')
            else:
                try:
                    (cgroup_dir(c['path']) / 'cgroup.kill').write_text('1')
                    row['killed'] = True
                except OSError as exc:
                    row['kill_error'] = str(exc)
                while populated(c['path']) and time.monotonic() < deadline:
                    time.sleep(0.05)
                pop = populated(c['path'])
                row['result'] = 'removed' if pop is None else ('empty' if not pop else 'populated')
                if pop:
                    problems.append(f'cgroup {c["path"]} still populated')
            steps['cgroups'].append(row)
        for u in self.units:
            steps['units'].append({'name': u['name'], 'role': u['role'],
                                   **self.systemctl(['stop', u['name']], u['runtime_dir'])})
        for s in self.scopes:
            row = {'name': s['name'], 'cgroup': s['cgroup'], 'registered_ino': s['ino'],
                   'stop': self.systemctl(['stop', s['name']], self.real_env.get('XDG_RUNTIME_DIR', ''))}
            if s['cgroup']:
                while time.monotonic() < deadline:
                    ino = cgroup_ino(s['cgroup'])
                    if ino is None or (ino == s['ino'] and not populated(s['cgroup'])):
                        break
                    if ino != s['ino']:
                        break
                    time.sleep(0.05)
                ino = cgroup_ino(s['cgroup'])
                if ino is None:
                    row['result'] = 'removed'
                elif ino != s['ino']:
                    row['result'] = 'identity_mismatch'
                    problems.append(f'scope {s["name"]} cgroup is another inode')
                else:
                    row['result'] = 'populated' if populated(s['cgroup']) else 'empty'
                    if row['result'] == 'populated':
                        problems.append(f'scope {s["name"]} still populated')
            else:
                row['result'] = 'never_started'
            steps['scopes'].append(row)
        for p in self.processes:
            fd = p['fd']
            if fd is not None:
                while not ended(fd) and time.monotonic() < deadline:
                    time.sleep(0.05)
            done = fd is None or ended(fd)
            steps['processes'].append({'pid': p['pid'], 'start': p['start'], 'role': p['role'],
                                       'result': 'ended' if done else 'alive'})
            if not done:
                problems.append(f'process {p["pid"]} ({p["role"]}) did not end')
        for g in self.groups:
            if g.get('fd') is not None and not ended(g['fd']):
                problems.append(f'phase group leader {g["leader_pid"]} did not end')
        if not problems:
            for r in self.roots:
                steps['roots'].append({'path': r['path'], 'result': remove_root(Path(r['path']))})
        else:
            steps['roots'] = [{'path': r['path'], 'result': 'kept_for_diagnosis'} for r in self.roots]
        return {'ok': not problems, 'problems': problems, 'steps': steps,
                'elapsed_s': round(time.monotonic() - t0, 3)}

    def close(self):
        for row in self.processes + self.groups:
            if row.get('fd') is not None:
                os.close(row['fd'])
                row['fd'] = None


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


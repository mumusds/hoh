"""Ownership manifest and cleanup proof of one measurement execution (CR-028 §5.1 检查进程生命周期, ADR-021).

The guardian keeps the manifest of everything the measured run registered before starting it: processes by pid and
start time (held by pidfd), cgroups by path and inode, units of the private manager, the outer scope of the real
manager, process groups (the workload's session group and each phase group: the leader by pidfd, and every member by a
pidfd taken while the leader still lived), and the test root. Cleanup touches only those exact objects (DC-M4T03A):

1. every registered process, group leader and tracked group member still alive gets SIGTERM through its pidfd;
2. registered cgroups that are still the registered inode get cgroup.kill and must reach populated=0;
3. registered private-manager units are stopped (that manager may be dead already: recorded, not fatal);
4. registered real-manager scopes are stopped;
5. what has not ended after KILL_GRACE gets SIGKILL through its pidfd; every pidfd must then report its process ended;
6. a registered scope proves empty only by its registered cgroup being gone or populated=0, or, when it was registered
   before it had a cgroup, by systemd answering that no such unit is loaded (after the processes above ended);
7. only after that proof the registered test root is removed.

A PGID or a pid alone is never signalled (no kill, no killpg): a process whose start time did not match at registration
gets no pidfd and no signal; a cgroup that is no longer the registered inode is reported and the proof fails. Group
members are found by PGID only while the leader's pidfd shows it alive, so the PGID cannot have been reused; each
member's pidfd then carries its identity. Nothing is found by name.
"""
from __future__ import annotations
import os, select, shutil, signal, subprocess, time
from pathlib import Path
from proc import alive_as, stat_fields

CGROUP_ROOT = Path('/sys/fs/cgroup')
KILL_GRACE = 5.0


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
                   'phase': item.get('phase', ''), 'role': item.get('role', ''), 'members': []}
            self.groups.append(rec)
            self.track_members(rec)
        elif kind == 'root':
            rec = {'path': str(Path(item['path']).resolve())}
            self.roots.append(rec)
        else:
            raise ValueError(f'unknown registration kind {kind!r}')
        return {k: v for k, v in rec.items() if k != 'fd'}

    def describe(self) -> dict:
        strip = lambda rows: [{k: v for k, v in r.items() if k != 'fd'} for r in rows]  # noqa: E731
        groups = [dict({k: v for k, v in g.items() if k not in ('fd', 'members')}, members=strip(g['members']))
                  for g in self.groups]
        return {'processes': strip(self.processes), 'cgroups': strip(self.cgroups), 'units': self.units,
                'scopes': self.scopes, 'groups': groups, 'roots': self.roots}

    @staticmethod
    def restore(real_env: dict, described: dict) -> 'Manifest':
        """A manifest rebuilt from a persisted describe() (the wrapper's own cleanup after its guardian died): every
        process and group member is reopened by pid and start time, so one that ended in between gets no pidfd."""
        m = Manifest(real_env)
        for p in described.get('processes', []):
            m.processes.append({**p, 'fd': pidfd_for(int(p['pid']), str(p['start']))})
        m.cgroups = [dict(c) for c in described.get('cgroups', [])]
        m.units = [dict(u) for u in described.get('units', [])]
        m.scopes = [dict(s) for s in described.get('scopes', [])]
        for g in described.get('groups', []):
            members = [{**x, 'fd': pidfd_for(int(x['pid']), str(x['start']))} for x in g.get('members', [])]
            m.groups.append({**g, 'fd': pidfd_for(int(g['leader_pid']), str(g['leader_start'])), 'members': members})
        m.roots = [dict(r) for r in described.get('roots', [])]
        return m

    def leader_alive(self, g: dict) -> bool:
        """The registered leader still holds its pid (running or not yet reaped), so its PGID names its group."""
        return g.get('fd') is not None and alive_as(g['leader_pid'], g['leader_start'])

    def track_members(self, g: dict) -> int:
        """Take a pidfd of every process now in the group, while its leader still lives (the PGID is then the group);
        returns how many members are new."""
        if not self.leader_alive(g):
            return 0
        before = len(g['members'])
        known = {(x['pid'], x['start']) for x in g['members']} | {(g['leader_pid'], g['leader_start'])}
        for name in os.listdir('/proc'):
            if not name.isdigit():
                continue
            pid = int(name)
            try:
                if int(stat_fields(pid)[2]) != g['pgid']:
                    continue
                fd = os.pidfd_open(pid)
            except (OSError, IndexError, ValueError):
                continue
            try:
                f = stat_fields(pid)
                ident = (pid, f[19])
                ok = int(f[2]) == g['pgid'] and ident not in known and self.leader_alive(g)
            except (OSError, IndexError, ValueError):
                ok = False
            if ok:
                g['members'].append({'pid': pid, 'start': ident[1], 'fd': fd})
                known.add(ident)
            else:
                os.close(fd)
        return len(g['members']) - before

    def refresh_groups(self) -> int:
        return sum(self.track_members(g) for g in self.groups)

    def end_group(self, g: dict, sig=signal.SIGKILL) -> list[dict]:
        """Signal a registered group's leader and tracked members through their pidfds (never by PGID)."""
        self.track_members(g)
        rows = [{'pid': g['leader_pid'], 'role': 'leader', 'result': send(g.get('fd'), sig)}]
        rows += [{'pid': x['pid'], 'role': 'member', 'result': send(x.get('fd'), sig)} for x in g['members']]
        return rows

    def targets(self) -> list[dict]:
        """Every registered process, group leader and tracked member, with its pidfd (None: never signalled)."""
        out = [{'row': p, 'kind': 'process'} for p in self.processes]
        for g in self.groups:
            out.append({'row': g, 'kind': 'leader', 'pid': g['leader_pid']})
            out += [{'row': x, 'kind': 'member'} for x in g['members']]
        return out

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

    def cleanup(self, deadline: float) -> dict:
        """Run the cleanup in the order above; the proof says ok only if every registered object is accounted for."""
        t0 = time.monotonic()
        steps: dict = {'groups': [], 'cgroups': [], 'units': [], 'scopes': [], 'processes': [], 'roots': []}
        problems: list[str] = []
        self.refresh_groups()
        targets = self.targets()
        for t in targets:
            t['signals'] = []
            if send(t['row'].get('fd'), signal.SIGTERM) == 'signalled':
                t['signals'].append('SIGTERM')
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
        scope_rows = [{'name': s['name'], 'cgroup': s['cgroup'], 'registered_ino': s['ino'],
                       'stop': self.systemctl(['stop', s['name']], self.real_env.get('XDG_RUNTIME_DIR', ''))}
                      for s in self.scopes]
        # The registered processes: TERM went out above; KILL to what is still alive after the grace.
        grace = min(deadline, time.monotonic() + KILL_GRACE)
        while any(t['row'].get('fd') is not None and not ended(t['row']['fd']) for t in targets) and time.monotonic() < grace:
            time.sleep(0.05)
        for t in targets:
            if t['row'].get('fd') is not None and not ended(t['row']['fd']):
                if send(t['row']['fd'], signal.SIGKILL) == 'signalled':
                    t['signals'].append('SIGKILL')
        while any(t['row'].get('fd') is not None and not ended(t['row']['fd']) for t in targets) and time.monotonic() < deadline:
            time.sleep(0.05)
        for t in targets:
            r = t['row']
            done = r.get('fd') is None or ended(r['fd'])
            row = {'pid': t.get('pid', r.get('pid')), 'start': r.get('start', r.get('leader_start')), 'role': r.get('role', ''),
                   'kind': t['kind'], 'signals': t['signals'],
                   'result': 'ended' if r.get('fd') is not None and done else ('alive' if not done else 'not_held')}
            if t['kind'] == 'process':
                steps['processes'].append(row)
            if not done:
                problems.append(f'{t["kind"]} {row["pid"]} ({row["role"]}) did not end')
        for g in self.groups:
            steps['groups'].append({'pgid': g['pgid'], 'phase': g['phase'], 'role': g.get('role', ''),
                                    'leader': {'pid': g['leader_pid'], 'start': g['leader_start']},
                                    'members': [{'pid': x['pid'], 'start': x['start'],
                                                 'result': 'ended' if x.get('fd') is None or ended(x['fd']) else 'alive'}
                                                for x in g['members']]})
        for s, row in zip(self.scopes, scope_rows):
            if s['cgroup']:
                while time.monotonic() < deadline:
                    ino = cgroup_ino(s['cgroup'])
                    if ino is None or ino != s['ino'] or not populated(s['cgroup']):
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
                # Registered before systemd-run made it: no cgroup of ours to look at. Only the manager answering that
                # no such unit is loaded (it never started, or it stopped and its cgroup went with it) proves it empty.
                state = self.scope_state(s['name'])
                row['show'] = state
                if state.get('exit') == 0 and state.get('LoadState') == 'not-found' and not state.get('ControlGroup') \
                        and not state.get('InvocationID'):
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

    def close(self):
        for row in self.processes + self.groups + [x for g in self.groups for x in g['members']]:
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


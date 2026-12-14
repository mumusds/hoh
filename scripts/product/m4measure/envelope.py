"""The guardian's envelope sampling of the common slice (ADR-042 decision 1 身份与包络读回, M4T03R-402).

Once a second, beside the noise sample and from outside the slice, the guardian reads the subtree of every slice the
orchestrator registered (`register {"kind":"slice","cgroup":…,"envelope":{…}}`): each PID's Cpus_allowed_list, each
cgroup's limits with the strictest along its ancestors inside the slice, and the slice's child cgroups. A violation is
REFERENCE_ENV_MISMATCH, category envelope (decision 5's priority; never silently admitted):

- `affinity`: a PID whose allowed CPUs are not a subset of the envelope's (no PID is exempt: launchers and barrier
  shells included);
- `limit`: a cgroup whose effective MemoryMax, MemorySwapMax or CPU quota is wider than the envelope;
- `unregistered_cgroup`: a child cgroup of the slice that is no registered unit's cgroup for UNREGISTERED_GRACE s or
  more (a client, driver or host unit exists for a moment between its start and its registration);
- `escape`: a process seen in the slice that is later alive, as the same process, in a cgroup outside it.

After the group teardown removed the slice there is no subtree to read: sampling of that slice ends then (its end is
recorded), and nothing after it counts as an escape.
"""
from __future__ import annotations
import os, time
from deadline import Deadline
from pathlib import Path

import lifecycle
from proc import alive_as, cgroup_of as proc_cgroup_of, stat_fields, status_lines

CGROUP_ROOT = Path('/sys/fs/cgroup')
UNREGISTERED_GRACE = 2.0
LIMIT_FILES = ('memory.max', 'memory.swap.max', 'cpu.max')


def validate(item: dict) -> dict:
    cg, env = item.get('cgroup'), item.get('envelope')
    if not isinstance(cg, str) or not cg.startswith('/') or '..' in cg.split('/'):
        raise ValueError(f'slice cgroup {cg!r} is not an absolute cgroup path')
    if not isinstance(env, dict) or not all(k in env for k in ('allowed_cpus', 'memory_max', 'memory_swap_max', 'cpu_quota')):
        raise ValueError('slice envelope needs allowed_cpus, memory_max, memory_swap_max and cpu_quota')
    quota = str(env['cpu_quota'])
    if not quota.endswith('%') or not quota[:-1].isdigit():
        raise ValueError(f'slice cpu_quota {quota!r} is not a percentage')
    return {'cgroup': os.path.normpath(cg), 'envelope': dict(env)}


def cpus(text: str) -> set[int]:
    out: set[int] = set()
    for part in text.strip().split(','):
        lo, _, hi = part.partition('-')
        out.update(range(int(lo), int(hi or lo) + 1))
    return out


def scan(slice_cgroup: str) -> dict | None:
    """The slice subtree now (None once the slice's cgroup is gone): cgroups top-down with their limits, every PID.

    A removed cgroup (ENOENT, ENODEV) contributes no pids. Any other failure to read cgroup.procs, or to list a child,
    is recorded on `unreadable` and judged as a violation. It is not an empty member list, and it does not raise:
    the guardian samples this on its serve loop. ENOENT or ESRCH from /proc stat or status means the process ended
    between the member list and the read. Any other OSError on that read is recorded with the pid."""
    top = CGROUP_ROOT / slice_cgroup.lstrip('/')
    if not top.is_dir():
        return None
    cgroups, pids, unreadable = [], [], []

    def failed(exc: OSError) -> None:
        if lifecycle.procs_gone(exc):
            return
        unreadable.append({'cgroup': lifecycle.cgroup_form(getattr(exc, 'filename', None), CGROUP_ROOT),
                           'error': f'{type(exc).__name__}: {exc}'})

    for dirpath, _dirs, _files in os.walk(top, onerror=failed):
        d = Path(dirpath)
        rel = '/' + str(d.relative_to(CGROUP_ROOT))
        limits = {}
        for f in LIMIT_FILES:
            try:
                limits[f] = (d / f).read_text().strip()
            except OSError:
                limits[f] = None
        cgroups.append({'cgroup': rel, 'limits': limits})
        try:
            members = lifecycle.read_cgroup_procs(d / 'cgroup.procs')
        except OSError as exc:
            members = []
            unreadable.append({'cgroup': rel, 'error': f'{type(exc).__name__}: {exc}'})
        for pid in members:
            try:
                stat = stat_fields(pid)
                status = status_lines(pid)
            except OSError as exc:
                if not lifecycle.proc_gone(exc):
                    unreadable.append({'cgroup': rel, 'pid': pid, 'error': f'{type(exc).__name__}: {exc}'})
                continue  # ENOENT or ESRCH: ended between the read of cgroup.procs and its own
            allowed = next((l.split(':', 1)[1].strip() for l in status if l.startswith('Cpus_allowed_list:')), '')
            pids.append({'pid': pid, 'start': stat[19], 'cgroup': rel, 'cpus': allowed})
    return {'cgroups': cgroups, 'pids': pids, 'unreadable': unreadable}


def _memory(v):
    return None if v in (None, 'max') else int(v)


def _cpu(v):
    if not v:
        return None
    quota, period = v.split()
    return None if quota == 'max' else int(quota) / int(period)


def effective(chain: list[dict]) -> dict:
    """The strictest of each limit along a cgroup's ancestors inside the slice (None: unlimited)."""
    out = {}
    for key, conv in (('memory.max', _memory), ('memory.swap.max', _memory), ('cpu.max', _cpu)):
        values = [conv(c.get(key)) for c in chain if conv(c.get(key)) is not None]
        out[key] = min(values) if values else None
    return out


def wider(eff: dict, env: dict) -> bool:
    quota = int(str(env['cpu_quota'])[:-1]) / 100
    return eff['memory.max'] is None or eff['memory.max'] > int(env['memory_max']) \
        or eff['memory.swap.max'] is None or eff['memory.swap.max'] > int(env['memory_swap_max']) \
        or eff['cpu.max'] is None or eff['cpu.max'] > quota


def judge(env: dict, slice_cgroup: str, now_scan: dict, registered: set[str], state: dict,
          alive=alive_as, cgroup_of=proc_cgroup_of, mono: float | None = None) -> list[dict]:
    """The violations of one sample; `state` ({'seen', 'pending'}) carries what earlier samples saw."""
    allowed = set(env['allowed_cpus'])
    out = [{'kind': 'unreadable', 'cgroup': row.get('cgroup'), 'error': row.get('error'),
            **({'pid': row['pid']} if row.get('pid') is not None else {})}
           for row in now_scan.get('unreadable') or []]
    inside = slice_cgroup.rstrip('/') + '/'
    limits = {c['cgroup']: c['limits'] for c in now_scan['cgroups']}
    for c in now_scan['cgroups']:
        chain = [limits[a] for a in limits if c['cgroup'] == a or c['cgroup'].startswith(a.rstrip('/') + '/')]
        eff = effective(chain)
        if wider(eff, env):
            out.append({'kind': 'limit', 'cgroup': c['cgroup'], 'effective': eff})
    for p in now_scan['pids']:
        try:
            ok = cpus(p['cpus']) <= allowed
        except ValueError:
            ok = False
        if not ok:
            out.append({'kind': 'affinity', 'pid': p['pid'], 'start': p['start'], 'cgroup': p['cgroup'], 'cpus': p['cpus']})
    children = {c['cgroup'] for c in now_scan['cgroups'] if c['cgroup'].startswith(inside)
                and '/' not in c['cgroup'][len(inside):]}
    mono = time.monotonic() if mono is None else mono
    unregistered = {c for c in children if c not in registered}
    pending = {c: state['pending'].get(c, mono) for c in unregistered}
    for c in sorted(pending):
        if Deadline(pending[c] + UNREGISTERED_GRACE).reached(mono):
            out.append({'kind': 'unregistered_cgroup', 'cgroup': c, 'since_mono': pending[c]})
    state['pending'] = pending
    now_pids = {(p['pid'], p['start']) for p in now_scan['pids']}
    for (pid, start), where in list(state['seen'].items()):
        if (pid, start) in now_pids:
            continue
        if not alive(pid, start):
            del state['seen'][(pid, start)]
            continue
        cg = cgroup_of(pid)
        if cg != slice_cgroup and not cg.startswith(inside):
            out.append({'kind': 'escape', 'pid': pid, 'start': start, 'was': where, 'now': cg})
            del state['seen'][(pid, start)]
    for p in now_scan['pids']:
        state['seen'][(p['pid'], p['start'])] = p['cgroup']
    return out

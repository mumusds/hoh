"""The measurement CPU isolation as m4measure sees it: observed, never changed (ADR-042 decision 4b item 7, the lead's
DC-C5-ISO).

On the reference machine the measured CPUs (0-3 by default) are shared with every other load of the machine, and the
noise rule (admission.py) counts any unregistered runnable task on them as MEASUREMENT_NOISE. Taking the other loads
off those CPUs is an operator step of the step-2 procedure (scripts/dev/measure_isolation.py apply, the measurement,
then restore; docs/19), never a step of the wrapper, the guardian or the cleanup: a machine change made inside the
measured wrapper's lifetime turned every death and signal path into a restore obligation (C5FIX-350..354).

The wrapper reads, from cgroupfs only, the CPUs of the units outside the measurement once both locks are held (before
the guardian samples) and again before the locks go, into wrapper.json (`cpu_isolation`): system.slice, every login
session scope, and the real user manager's slices other than app.slice (where the measurement's own transient units are
made). Per unit `allowed` is its cpuset.cpus, which AllowedCPUs= sets ('' when unset; None where the cpuset controller
is not enabled for it, so nothing is set at that level), `effective` the cpuset.cpus.effective of its cgroup or of the
nearest cgroup above that has one, and `on_measured` whether that shares a measured CPU. The record also says whether
the operator tool's intent file is present. The noise rule judges as before: the observation only explains a verdict.
"""
from __future__ import annotations
import json, os, time
from pathlib import Path
import lifecycle

ONLINE = '/sys/devices/system/cpu/online'
MEASUREMENT_SLICE = 'app.slice'   # where systemd-run --user makes the work, phase and guardian units


def cpus(text: str) -> set[int]:
    """The CPU numbers of a kernel CPU list (`0-3,8,10-11`)."""
    out: set[int] = set()
    for part in text.strip().split(','):
        if not part:
            continue
        lo, _, hi = part.partition('-')
        out.update(range(int(lo), int(hi or lo) + 1))
    return out


def cpulist(numbers) -> str:
    """The kernel CPU list of `numbers`, ranges collapsed."""
    out, run = [], []
    for n in sorted(set(numbers)):
        if run and n == run[-1] + 1:
            run.append(n)
            continue
        if run:
            out.append(f'{run[0]}-{run[-1]}' if len(run) > 1 else str(run[0]))
        run = [n]
    if run:
        out.append(f'{run[0]}-{run[-1]}' if len(run) > 1 else str(run[0]))
    return ','.join(out)


def online() -> str:
    """The CPUs the cgroup tree has (the root's cpuset.cpus.effective), else the online ones."""
    try:
        return (lifecycle.CGROUP_ROOT / 'cpuset.cpus.effective').read_text().strip()
    except OSError:
        return Path(ONLINE).read_text().strip()


def system_units() -> list[dict]:
    """The system manager's units an operator may take off the measured CPUs: system.slice and every login session
    scope, with their cgroups."""
    root = lifecycle.CGROUP_ROOT
    out = [{'unit': 'system.slice', 'cgroup': '/system.slice', 'kind': 'system'}] if (root / 'system.slice').is_dir() else []
    sessions = sorted((d for d in (root / 'user.slice').glob('user-*.slice/session-*.scope') if d.is_dir()),
                      key=lambda d: d.name)
    out += [{'unit': d.name, 'cgroup': '/' + str(d.relative_to(root)), 'kind': 'session'} for d in sessions]
    return out


def user_slices() -> list[dict]:
    """The real user managers' slices other than the measurement's (app.slice)."""
    root = lifecycle.CGROUP_ROOT
    found = sorted(d for d in (root / 'user.slice').glob('user-*.slice/user@*.service/*.slice')
                   if d.is_dir() and d.name != MEASUREMENT_SLICE)
    return [{'unit': d.name, 'cgroup': '/' + str(d.relative_to(root)), 'kind': 'user', 'manager': d.parent.name}
            for d in found]


def read(path: Path) -> str | None:
    try:
        return path.read_text().strip()
    except OSError:
        return None


def effective(cgroup: str) -> tuple[str | None, str]:
    """cpuset.cpus.effective of `cgroup` or of the nearest cgroup above that has one, and the cgroup it came from."""
    rel = Path(lifecycle.cgroup_path(cgroup).lstrip('/'))
    for p in [rel, *rel.parents]:
        got = read(lifecycle.CGROUP_ROOT / p / 'cpuset.cpus.effective')
        if got is not None:
            return got, '/' + str(p) if str(p) != '.' else '/'
    return None, '/'


def intent_path() -> Path:
    """The intent file of scripts/dev/measure_isolation.py: $XDG_STATE_HOME (else ~/.local/state)/hoh-dev/."""
    base = os.environ.get('XDG_STATE_HOME') or str(Path.home() / '.local/state')
    return Path(base) / 'hoh-dev' / 'measure-isolation.json'


def observe(measured) -> dict:
    """One read-only look at the CPUs of the units outside the measurement (see the module text)."""
    want = set(measured)
    units = []
    for u in system_units() + user_slices():
        eff, source = effective(u['cgroup'])
        units.append(dict(u, allowed=read(lifecycle.CGROUP_ROOT / u['cgroup'].lstrip('/') / 'cpuset.cpus'),
                          effective=eff, effective_from=source,
                          on_measured=eff is None or bool(cpus(eff) & want)))
    path = intent_path()
    try:
        intent = json.loads(path.read_text())
        seen = {'path': str(path), 'present': True, 'applied_at': intent.get('applied_at'), 'note': intent.get('note'),
                'allowed': intent.get('allowed'), 'units': [r.get('unit') for r in intent.get('units', [])]}
    except FileNotFoundError:
        seen = {'path': str(path), 'present': False}
    except (OSError, ValueError, AttributeError) as exc:
        seen = {'path': str(path), 'present': True, 'unreadable': f'{type(exc).__name__}: {exc}'}
    return {'mono': time.monotonic(), 'measured': cpulist(want), 'units': units,
            'on_measured': [u['unit'] for u in units if u['on_measured']], 'operator_intent': seen}

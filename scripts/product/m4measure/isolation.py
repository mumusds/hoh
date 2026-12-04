"""The measurement CPU isolation step of `m4measure exclusive` (C5-FIX2 (b), ADR-042 decision 4b).

On the reference machine the measured CPUs (0-3 by default) are shared with every other load of the machine, and the
noise rule (admission.py) counts any unregistered runnable task on them as MEASUREMENT_NOISE. The step takes the
non-measurement slices off those CPUs for the measurement's duration, at runtime only: once both locks are held and
before the guardian starts sampling, `sudo -n systemctl set-property --runtime <unit> AllowedCPUs=<the other CPUs>` for
system.slice and every login session scope (session-*.scope under user.slice), each value read back; after the cleanup
proof and before the locks go, each unit gets back the AllowedCPUs it had (`AllowedCPUs=` when it had none), read back
again. The measurement's own units (the work and phase scopes, the guardian, the transient units the measured run
starts) live in the user manager's slices, which the step never restricts. Every command, value and result is recorded
in wrapper.json (`cpu_isolation`) and in the guardian's hello.

Fail closed: without `sudo -n` (it asks for a password, or there is no other CPU) the step is recorded as not applied and
nothing changes; a failure on one unit restores the units already changed and records the step as not applied. The
noise rule is the same either way: the step only removes load the rule would otherwise count.
"""
from __future__ import annotations
import subprocess
import lifecycle
import owned
from deadline import Deadline
from proc import now

SUDO_S = 15        # one `sudo -n systemctl set-property` (or the `sudo -n true` probe)
SHOW_S = 15        # one `systemctl show -p AllowedCPUs` readback
ONLINE = '/sys/devices/system/cpu/online'
TOOLS = {'sudo': 'sudo', 'systemctl': 'systemctl'}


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


def plan(measured, online: str | None = None) -> dict:
    """The units to restrict and the CPUs they keep: system.slice and every login session scope found in the cgroup
    tree, restricted to the online CPUs outside `measured`."""
    if online is None:
        with open(ONLINE, encoding='ascii') as f:
            online = f.read()
    keep = cpus(online) - set(measured)
    out = {'measured': cpulist(measured), 'online': cpulist(cpus(online)), 'units': [], 'allowed': None}
    if not keep:
        return dict(out, reason='no CPU is left outside the measured ones')
    root = lifecycle.CGROUP_ROOT
    sessions = sorted(d.name for d in (root / 'user.slice').glob('user-*.slice/session-*.scope') if d.is_dir())
    units = (['system.slice'] if (root / 'system.slice').is_dir() else []) + sessions
    return dict(out, units=units, allowed=cpulist(keep), reason=None if units else 'no slice or session scope found')


def tools_in(directory: str) -> dict:
    """The fixture seam (--isolation-tools DIR): `sudo` and `systemctl` stand-ins from DIR, never the machine's."""
    return {'sudo': f'{directory}/sudo', 'systemctl': f'{directory}/systemctl'}


def _run(argv: list[str], bound: Deadline) -> dict:
    try:
        r = owned.run(argv, capture_output=True, text=True, timeout=bound.remaining())
        return {'argv': argv, 'exit': r.returncode, 'stdout': r.stdout.strip()[-200:], 'stderr': r.stderr.strip()[-500:]}
    except (OSError, subprocess.TimeoutExpired) as exc:
        return {'argv': argv, 'exit': None, 'stdout': '', 'stderr': f'{type(exc).__name__}: {exc}'}


def show(unit: str, tools: dict) -> dict:
    return _run([tools['systemctl'], 'show', '-p', 'AllowedCPUs', '--value', unit], Deadline.after(SHOW_S))


def set_cpus(unit: str, value: str, tools: dict) -> dict:
    return _run([tools['sudo'], '-n', tools['systemctl'], 'set-property', '--runtime', unit, f'AllowedCPUs={value}'],
                Deadline.after(SUDO_S))


def effective(unit: str) -> str | None:
    """cpuset.cpus.effective of the unit's cgroup (a slice at the top, a session scope below user.slice), if present."""
    root = lifecycle.CGROUP_ROOT
    found = [root / unit] if unit.endswith('.slice') else list((root / 'user.slice').glob(f'user-*.slice/{unit}'))
    try:
        return (found[0] / 'cpuset.cpus.effective').read_text().strip() if found else None
    except OSError:
        return None


def apply(the_plan: dict, tools: dict = TOOLS) -> dict:
    """Restrict every unit of `the_plan` to its `allowed` CPUs; the record says applied only when every unit read back
    that value. Anything less restores what was changed and records why."""
    rec = {'applied': False, 'reason': None, 'measured': the_plan.get('measured'), 'allowed': the_plan.get('allowed'),
           'tools': tools, 'units': [], 'started': now()}
    if not the_plan.get('units') or not the_plan.get('allowed'):
        return dict(rec, reason=the_plan.get('reason') or 'nothing to restrict')
    probe = _run([tools['sudo'], '-n', 'true'], Deadline.after(SUDO_S))
    if probe['exit'] != 0:
        return dict(rec, reason=f'sudo -n is not available ({probe["exit"]}): {probe["stderr"]}', probe=probe)
    for unit in the_plan['units']:
        before = show(unit, tools)
        row = {'unit': unit, 'before': before['stdout'], 'show_before': before}
        if before['exit'] != 0:
            rec['units'].append(row)
            return _undo(rec, tools, f'{unit}: AllowedCPUs not readable ({before["exit"]}): {before["stderr"]}')
        row['set'] = set_cpus(unit, the_plan['allowed'], tools)
        rec['units'].append(row)
        if row['set']['exit'] != 0:
            return _undo(rec, tools, f'sudo -n systemctl set-property --runtime {unit} failed ({row["set"]["exit"]}): '
                                     f'{row["set"]["stderr"]}')
        row['applied'] = True
        after = show(unit, tools)
        row.update(after=after['stdout'], effective=effective(unit))
        if after['exit'] != 0 or after['stdout'] != the_plan['allowed']:
            return _undo(rec, tools, f'{unit}: AllowedCPUs read back {after["stdout"]!r}, not {the_plan["allowed"]!r}')
    rec.update(applied=True, finished=now())
    return rec


def _undo(rec: dict, tools: dict, why: str) -> dict:
    rec.update(reason=why, rollback=restore(rec, tools, partial=True), finished=now())
    return rec


def restore(rec: dict, tools: dict | None = None, partial: bool = False) -> dict:
    """Give every unit the step changed its AllowedCPUs from before, newest first, each read back."""
    rows = [u for u in rec.get('units') or [] if u.get('applied')]
    if not rows or not (rec.get('applied') or partial):
        return {'ok': True, 'units': [], 'skipped': 'not applied'}
    tools = tools or rec.get('tools') or TOOLS
    out = {'ok': True, 'units': [], 'started': now()}
    for row in reversed(rows):
        done = set_cpus(row['unit'], row['before'], tools)
        back = show(row['unit'], tools)
        ok = done['exit'] == 0 and back['exit'] == 0 and back['stdout'] == row['before']
        out['units'].append({'unit': row['unit'], 'to': row['before'], 'set': done, 'after': back['stdout'], 'ok': ok})
        out['ok'] = out['ok'] and ok
    out['finished'] = now()
    return out

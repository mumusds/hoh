"""The five measured phases and their frozen limits (CR-028 §5.1 阶段时限与重测, CR28D-205; C5).

The limits are positive integer seconds in the frozen environment, `.hoh-dev/environment.json` m4_reference.phase_limits:
one per phase, sum <= 3000, fixture_build and backfill <= 600 each. They are not prefilled here (C5): until the stage
durations are measured and recorded, the formal measurement refuses to start. A dry run passes its own limits and its
records say formal=false.

`run_phase` runs one phase inside a verified measurement context: it announces the phase to the guardian (refused after
an earlier PHASE_TIMEOUT, past the work deadline or once cleanup began), starts the command in a process group of its
own, registers that group before the command runs, and at the limit records PHASE_TIMEOUT{phase,limit_seconds,
elapsed_seconds}, stops the group (TERM, then KILL, through pidfds) and exits 1. The guardian enforces the same limit (plus a grace) should this runner die or hang.
"""
from __future__ import annotations
import json, os, signal, subprocess, time
from pathlib import Path
import admission, client, lifecycle, locks
from proc import Gated, now, start_time, write_json

PHASES = ('debug_integration', 'release_build', 'fixture_build', 'backfill', 'measure')
WORK_TOTAL = 3000
CAPPED = {'fixture_build': 600, 'backfill': 600}
STOP_GRACE = 5.0
EXIT_SKIPPED = 78


class LimitsError(Exception):
    pass


def validate(limits) -> dict:
    if not isinstance(limits, dict):
        raise LimitsError('phase_limits missing: the formal measurement needs the five measured limits (C5)')
    missing = [p for p in PHASES if p not in limits]
    extra = sorted(set(limits) - set(PHASES))
    if missing or extra:
        raise LimitsError(f'phase_limits must name exactly {list(PHASES)}; missing {missing}, unknown {extra}')
    for p in PHASES:
        v = limits[p]
        if isinstance(v, bool) or not isinstance(v, int) or v <= 0:
            raise LimitsError(f'phase limit {p}={v!r} is not a positive integer of seconds')
        if p in CAPPED and v > CAPPED[p]:
            raise LimitsError(f'phase limit {p}={v} exceeds its {CAPPED[p]} s bound')
    total = sum(limits[p] for p in PHASES)
    if total > WORK_TOTAL:
        raise LimitsError(f'phase limits sum to {total} s, more than the {WORK_TOTAL} s work budget')
    return {p: limits[p] for p in PHASES}


def reference(environment: Path) -> dict:
    try:
        env = json.loads(Path(environment).read_text())
    except (OSError, ValueError) as exc:
        raise LimitsError(f'frozen environment {environment}: {exc}') from None
    ref = env.get('m4_reference') if isinstance(env, dict) else None
    return ref if isinstance(ref, dict) else {}


def load_limits(environment: Path) -> dict:
    return validate(reference(environment).get('phase_limits'))


def load_declared(environment: Path) -> list[str]:
    """m4_reference.declared_cgroups of the frozen environment: the formal allow-set's necessary services, each named
    (an empty list declares none; a missing key is a FAIL, not an empty set)."""
    ref = reference(environment)
    if 'declared_cgroups' not in ref:
        raise LimitsError('m4_reference.declared_cgroups missing: the formal allow-set is declared item by item in the '
                          'frozen environment (an empty list declares none)')
    try:
        return admission.validate_declared(ref['declared_cgroups'])
    except admission.DeclaredError as exc:
        raise LimitsError(f'm4_reference.declared_cgroups: {exc}') from None


def record_dir() -> Path:
    base = os.environ.get('HOH_EVIDENCE_DIR') or os.environ.get('HOH_M4_OUT')
    if not base:
        raise LimitsError('neither HOH_EVIDENCE_DIR nor HOH_M4_OUT is set')
    return Path(base) / 'm4' / 'phases'


def run_phase(name: str, argv: list[str], environment: Path | None, dry_run_limits: dict | None, say) -> int:
    if name not in PHASES:
        say(f'unknown phase {name!r}; phases are {list(PHASES)}')
        return 64
    rec = {'phase': name, 'argv': argv, 'formal': dry_run_limits is None, 'started': None, 'pid': os.getpid()}
    try:
        out = record_dir()
    except LimitsError as exc:
        say(f'FAIL: {exc}')
        return 1
    if 'HOH_M4_LOCKS' not in os.environ:
        rec.update(status='SKIPPED', reason='MEASUREMENT_NOISE', classes=['lock_coverage_unverifiable'],
                   detail='no measurement wrapper above this phase')
        write_json(out / f'{name}.json', rec)
        say('MEASUREMENT_NOISE: lock coverage unverifiable (no measurement wrapper); the phase does not run')
        return EXIT_SKIPPED
    try:
        ctx = locks.verify_inherited(os.environ)
        rec['context'] = {'exec_id': ctx['exec_id'], 'gate': ctx['gate']}
        limits = validate(dry_run_limits) if dry_run_limits is not None else load_limits(environment)
    except (locks.InheritError, LimitsError) as exc:
        rec.update(status='FAIL', reason=type(exc).__name__, detail=str(exc))
        write_json(out / f'{name}.json', rec)
        say(f'FAIL: {exc}')
        return 1
    limit = limits[name]
    rec['limit_seconds'] = limit
    t0 = time.monotonic()
    try:
        r = client.from_env({'op': 'phase_start', 'phase': name, 'limit_seconds': limit, 'started_mono': t0})
    except client.GuardianError as exc:
        r = {'ok': False, 'error': str(exc)}
    if not r.get('ok'):
        rec.update(status='FAIL', reason='PHASE_REFUSED', detail=r.get('error'))
        write_json(out / f'{name}.json', rec)
        say(f'FAIL: phase {name} refused: {r.get("error")}')
        return 1
    rec['started'] = now()
    # The phase's own process group, registered with the guardian before it runs (Gated), and signalled only through
    # the pidfds of its leader and of the members found while the leader lived: never by PGID (DC-M4T03A 3).
    gate = Gated(argv, process_group=0)
    child = gate.child
    own = lifecycle.Manifest({})
    own.register({'kind': 'group', 'pgid': child.pid, 'leader_pid': child.pid, 'leader_start': start_time(child.pid),
                  'phase': name, 'role': 'phase'})
    group = own.groups[-1]  # the row with its pidfds (register returns a copy without them)
    stop = {'signal': None}

    def forward(sig, _frame):
        stop['signal'] = sig
        own.end_group(group, signal.SIGTERM)
    old = {s: signal.signal(s, forward) for s in (signal.SIGTERM, signal.SIGHUP)}
    try:
        r = client.from_env({'op': 'register', 'item': {'kind': 'group', 'pgid': child.pid, 'leader_pid': child.pid,
                                                        'leader_start': group['leader_start'], 'phase': name,
                                                        'role': 'phase'}})
    except client.GuardianError as exc:
        r = {'ok': False, 'error': str(exc)}
    if not r.get('ok'):
        gate.abort()
        child.wait()
        own.close()
        rec.update(status='FAIL', reason='PHASE_UNREGISTERED', detail=r.get('error'))
        write_json(out / f'{name}.json', rec)
        say(f'FAIL: phase {name} group not registered with the guardian: {r.get("error")}')
        return 1
    gate.release()
    deadline = t0 + limit
    rc = None
    while rc is None:
        rc = child.poll()
        if rc is None and time.monotonic() >= deadline:
            break
        if rc is None:
            time.sleep(0.05)
    elapsed = time.monotonic() - t0
    if rc is None:
        timeout = {'reason': 'PHASE_TIMEOUT', 'phase': name, 'limit_seconds': limit, 'elapsed_seconds': round(elapsed, 3)}
        rec.update(status='FAIL', **timeout)
        write_json(out / f'{name}.json', rec)
        say(f'PHASE_TIMEOUT: phase {name} exceeded its {limit} s limit; stopping it')
        try:
            client.from_env({'op': 'phase_timeout', **timeout})
        except client.GuardianError as exc:
            say(f'warning: {exc}')
        for sig, wait in ((signal.SIGTERM, STOP_GRACE), (signal.SIGKILL, STOP_GRACE)):
            rec.setdefault('stop_signals', []).append({'signal': sig.name, 'sent': own.end_group(group, sig)})
            try:
                child.wait(timeout=wait)
                break
            except subprocess.TimeoutExpired:
                continue
        own.close()
        rec['stopped'] = now()
        write_json(out / f'{name}.json', rec)
        return 1
    for s, h in old.items():
        signal.signal(s, h)
    own.close()
    rec.update(status='PASS' if rc == 0 else 'FAIL', exit=rc, elapsed_seconds=round(elapsed, 3), ended=now(),
               cancelled_by=stop['signal'])
    try:
        client.from_env({'op': 'phase_end', 'phase': name, 'status': rec['status'], 'elapsed_s': rec['elapsed_seconds']})
    except client.GuardianError as exc:
        say(f'warning: {exc}')
    write_json(out / f'{name}.json', rec)
    return rc if rc >= 0 else 128 - rc

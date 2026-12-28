"""The five measured phases and their frozen limits (CR-028 §5.1 阶段时限与重测, CR28D-205; C5).

The limits are positive integer seconds in the frozen environment, `.hoh-dev/environment.json` m4_reference.phase_limits:
one per phase, sum <= 3000, fixture_verify and backfill <= 600 each. They are not prefilled here (C5): until the stage
durations are measured and recorded, the formal measurement refuses to start. A dry run passes its own limits and its
records say formal=false.

`run_phase` runs one phase inside a verified measurement context: it announces the phase to the guardian (refused after
an earlier PHASE_TIMEOUT, past the work deadline or once cleanup began), starts the command in a transient scope of its
own (hoh-m4-phase-<exec>-<phase>.scope, registered with its cgroup before the command runs), and at the limit records
PHASE_TIMEOUT{phase,limit_seconds,elapsed_seconds}, stops the phase (SIGTERM to the leader through its pidfd, then
cgroup.kill of its registered scope) and exits 1. The guardian enforces the same limit (plus a grace) should this runner die or hang.
"""
from __future__ import annotations
import json, os, signal, subprocess, sys, time
from pathlib import Path
import admission, client, lifecycle, locks, collect
from proc import now
from deadline import Deadline, now as clock_now

PHASES = ('debug_integration', 'release_build', 'fixture_verify', 'backfill', 'measure')
WORK_TOTAL = 3000
CAPPED = {'fixture_verify': 600, 'backfill': 600}
STOP_GRACE = 5.0
SCOPE_SLACK = 60  # the phase scope's RuntimeMaxSec over its limit: a bound for when runner and guardian both died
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


def feasibility_limits(environment: Path) -> dict:
    """The limits of a C5 feasibility run (ADR-042 decision 7): no frozen limit but fixture_verify's. Every phase may use
    the work time left (start + 3000 s, HOH_M4_WORK_MONO), fixture_verify and backfill at most their 600 s cap, and
    fixture_verify at most its frozen limit."""
    work = Deadline(float(os.environ['HOH_M4_WORK_MONO']))
    if work.expired():
        raise LimitsError('no remaining work time')
    left = work.remaining()
    limits = {p: min(left, CAPPED.get(p, left)) for p in PHASES}
    frozen = reference(environment).get('phase_limits')
    fixture_limit = frozen.get('fixture_verify') if isinstance(frozen, dict) else None
    if type(fixture_limit) is not int or not 0 < fixture_limit <= CAPPED['fixture_verify']:
        raise LimitsError('REFERENCE_INCOMPLETE: phase_limits.fixture_verify')
    limits['fixture_verify'] = min(left, fixture_limit)
    return limits


def current_limits(environment: Path) -> dict:
    """The limits a phase command runs under: a feasibility run's (HOH_M4_FEASIBILITY=1, which reads no frozen limit
    but fixture_verify's: C5-FIX3), else the five frozen ones."""
    return feasibility_limits(environment) if os.environ.get('HOH_M4_FEASIBILITY') == '1' else load_limits(environment)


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


def wait_end(child, deadline: float, poll_s: float = 0.05) -> tuple:
    """(exit or None, when it was observed, late): the phase limit is judged by when the command's end was observed
    (M4T03R23-100 pattern a), so an end first seen after `deadline` is late (a PHASE_TIMEOUT, its exit kept)."""
    last: dict = {}

    def ended():
        last['rc'] = child.poll()
        return last['rc'] is not None
    got = Deadline(deadline).wait(ended, poll_s)
    return last['rc'], got.at, not got.ok


def settle(cgroup: str, ident, end: float, poll_s: float = 0.05) -> tuple:
    """(state, when it was read, emptied within `end`): the scope read until it is no longer populated or `end`
    passed. Pattern a (M4T03R23-100): a scope read empty only after `end` did not empty within it."""
    last: dict = {}

    def emptied():
        last['state'] = lifecycle.cgroup_state(cgroup, ident)
        return last['state'] != 'populated'
    got = Deadline(end).wait(emptied, poll_s)
    return last['state'], got.at, got.ok


def _clause_failed(rec: dict, clause: dict) -> bool:
    """The phase fails of clause (2) (S2D-R8), unless it failed of something else before: whether `rec` was changed."""
    before = dict(rec)
    if rec['status'] == 'PASS' or rec.get('reason') == 'RELEASE_CLAUSE' and str(rec.get('detail')).startswith('backfill: '):
        rec.update(status='FAIL', reason='RELEASE_CLAUSE', detail=f'backfill: {clause["reason"]}'[:2000])
    return rec != before


def _publish_phase(out: Path, rec: dict, say, *, verdict: dict | None = None, before_stop: bool = False) -> None:
    """Publish the phase first, then backfill's clause (2), whose source it is. A clause whose verdict is anything but PASS,
    or that cannot be written, fails the phase; the failed phase is on the disk before that clause, which names its bytes
    (T10S4A-R-102: scale_probe.finish_backfill). `verdict`: of the clause so far."""
    evidence = out.parent.parent
    name = rec['phase']

    def publish():
        collect.bound_json(evidence, out / f'{name}.json', rec)
    publish()
    if name != 'backfill':
        return

    def fail(clause):
        if _clause_failed(rec, clause):
            try:
                publish()
            except Exception as exc:   # the exit is a failure (rec), and the clause is still published as not PASS
                say(f'warning: m4/phases/backfill.json not written again: {type(exc).__name__}: {exc}')
    try:
        import scale_probe
        scale_probe.finish_backfill(evidence, verdict, fail, before_stop=before_stop)
    except Exception as exc:
        target = 'backfill-timeout-clause.json' if before_stop else 'backfill-clause.json'
        say(f'warning: m4/scale/{target}: {type(exc).__name__}: {exc}')
        fail({'reason': f'{type(exc).__name__}: {exc}'})


def run_phase(name: str, argv: list[str], environment: Path | None, dry_run_limits: dict | None, say) -> int:
    """One phase of the measurement. DC-PK1-LIFE P4, P5 (PK1-R-303, PK1-R-304, PK1-R-305): ONE Exit. Its terminal
    record is the phase record, registered before anything is held and written last on every exit, with the faults in
    the order they happened (a fault forbids a PASS); the leader's pidfd, the gate and the handlers are its holds,
    released in reverse order each in its own boundary; each stage after the release (the first publish, the notice,
    the SIGTERM, the group kill, the waits) is a step of its own, so one that failed skips no later one."""
    with lifecycle.Exit(f'phase {name}', say) as ex:
        ex.rc = _run_phase(ex, name, argv, environment, dry_run_limits, say)
    return ex.rc


def _terminal_phase(out: Path, rec: dict, say, stop: dict, publication: dict):
    """The phase record as the terminal record of the phase's Exit: its faults in their order; any fault fails it.
    DC-PK1-LIFE P9 (PK1-R-400): a cancel (SIGTERM, SIGHUP) that came before the record, whenever it came (the handlers
    are held until after it), is recorded as cancelled_by and fails the phase: rc at least 1, never a PASS.
    DC-PK1-LIFE P11 (PK1-R-500): re-runnable. A cancel delivered during this write waits pending (the Exit writes with
    the held signals blocked); the Exit then lets it in and calls this again, which reads the cancel anew and replaces
    the record (bound_json writes through a rename); ex.rc is the previous run's code, so the second run only raises it.
    DC-PK1-LIFE P12 (PK1-R-600): a write that failed raises (it never catches its own), so the Exit takes no signal it let
    in as recorded by it. P13 (PK1-F6-BODY): the state it reads is stop['signal'] (the cancel the phase's handler took,
    in the body or let in); its handlers' `taken` reader shows the Exit that state, owed when this write raised."""
    def write(ex) -> int | None:
        rc = ex.rc
        if stop['signal'] is not None:
            rec['cancelled_by'] = stop['signal']
            if rec.get('status') == 'PASS':
                rec['status'] = 'FAIL'
            if not rc:
                rc = 1
        if ex.entries:
            rec['problems'] = ex.problems()
            if rec.get('status') in (None, 'PASS'):
                rec.update(status='FAIL', reason=rec.get('reason') or 'PHASE_FAULT')
            if not rc:
                rc = 1
        if rec.get('status') is None:
            rec.update(status='FAIL', reason='PHASE_ERROR')
        _publish_phase(out, rec, say, **publication)
        return rc or int(rec['status'] == 'FAIL')
    return write


def _run_phase(ex, name: str, argv: list[str], environment: Path | None, dry_run_limits: dict | None, say) -> int:
    if name not in PHASES:
        say(f'unknown phase {name!r}; phases are {list(PHASES)}')
        return 64
    rec = {'phase': name, 'argv': argv, 'formal': dry_run_limits is None, 'dry_run': dry_run_limits is not None,
           'started': None, 'pid': os.getpid()}
    try:
        out = record_dir()
        collect.begin(out.parent.parent)
        if (out / f'{name}.json').exists():
            raise LimitsError(f'{name}: phase already recorded; no retry in this execution')
    except LimitsError as exc:
        say(f'FAIL: {exc}')
        return 1
    stop = {'signal': None}  # P9: the cancel the handlers below saw, read by the terminal record
    # The verdict of backfill's clause (2) so far (T10S4A-R-102); no other phase has one.
    publication = {'verdict': {}} if name == 'backfill' else {}
    ex.terminal(_terminal_phase(out, rec, say, stop, publication))  # P4: registered first, written last
    if 'HOH_M4_LOCKS' not in os.environ:
        rec.update(status='SKIPPED', reason='MEASUREMENT_NOISE', classes=['lock_coverage_unverifiable'],
                   detail='no measurement wrapper above this phase')
        say('MEASUREMENT_NOISE: lock coverage unverifiable (no measurement wrapper); the phase does not run')
        return EXIT_SKIPPED
    try:
        ctx = locks.verify_inherited(os.environ)
        rec['context'] = {'exec_id': ctx['exec_id'], 'gate': ctx['gate']}
        if os.environ.get('HOH_M4_FEASIBILITY') == '1':
            limits = feasibility_limits(environment)
            rec['formal'] = False
            rec['feasibility'] = True
        else:
            limits = validate(dry_run_limits) if dry_run_limits is not None else load_limits(environment)
    except (locks.InheritError, LimitsError) as exc:
        rec.update(status='FAIL', reason=type(exc).__name__, detail=str(exc))
        say(f'FAIL: {exc}')
        return 1
    limit = limits[name]
    rec['limit_seconds'] = limit
    try:
        runtime_max = lifecycle.bounded(limit + SCOPE_SLACK)
    except lifecycle.BoundError as exc:  # the phase could outlive the work scope: it does not start (M4T03A-501)
        rec.update(status='FAIL', reason='WORK_SCOPE_END', detail=str(exc))
        say(f'FAIL: {exc}')
        return 1
    t0 = time.monotonic()
    try:
        r = client.from_env({'op': 'phase_start', 'phase': name, 'limit_seconds': limit, 'started_mono': t0,
                             'dry_run': dry_run_limits is not None})
    except client.GuardianError as exc:
        r = {'ok': False, 'error': str(exc)}
    if not r.get('ok'):
        rec.update(status='FAIL', reason='PHASE_REFUSED', detail=r.get('error'))
        say(f'FAIL: phase {name} refused: {r.get("error")}')
        return 1
    rec['started'] = now()
    rec['started']['mono'] = t0
    # The phase's own transient scope, registered with the guardian (by cgroup and inode) before the command runs: the
    # whole phase, however its processes fork, setsid or daemonize, is that cgroup (DC-M4T03B). The leader is signalled
    # through its pidfd, the rest through the registered cgroup's cgroup.kill: never by pid or PGID.
    unit = f'hoh-m4-phase-{ctx["exec_id"]}-{name}.scope'
    # The command knows the phase's end as this runner does: the t0 its limit is judged from, not its own start.
    gate = ex.hold(lifecycle.Scoped(argv, unit, runtime_max, env=dict(os.environ, HOH_M4_PHASE_END_MONO=repr(t0 + limit))),
                   lambda g: g.abort(), 'the phase gate not aborted', 'gate abort')
    child = gate.child
    # Lead ruling Q-N1 (DC-PK1-LIFE N1): the leader is held only as Verified, by its pid, its start and its scope;
    # one that is not (gone, moved, unreadable) is never signalled (send refuses None) and has no pidfd to close.
    # P4, P5 (PK1-R-304): the start read and the verify's faults are this phase's, entered in order: a phase whose
    # leader could not be checked is never a PASS.
    try:
        start = lifecycle.start_time(child.pid)
    except (IndexError, ValueError) as exc:
        ex.enter('leader', lifecycle.observed(lifecycle.stat_unparsed(child.pid, exc), None,
                                              f'phase leader {child.pid} not checked').fault)
        start = None
    except OSError as exc:
        if not lifecycle.proc_gone(exc):
            ex.enter('leader', lifecycle.observed(lifecycle.at_step(exc, 'process stat'), None,
                                                  f'phase leader {child.pid} not checked').fault)
        start = None
    held = lifecycle.verify(lifecycle.Claim(child.pid, start, gate.cgroup), f'phase leader {child.pid} not checked')
    if isinstance(held, lifecycle.Verified):
        leader = ex.hold(held, lambda fd: lifecycle.release(fd, 'pidfd close', f'pidfd of the phase leader {child.pid} '
                                                                               'not released'),
                         f'pidfd of the phase leader {child.pid} not released', 'pidfd close')
    else:
        leader = None
        if start is not None:  # a gone leader (no fault) is no fault of the phase
            ex.enter_all('leader', held.faults)

    def forward(sig, _frame):
        stop['signal'] = sig
        # P4: the handler's send is a step of its own (a failed poll or signal is entered, never raised into the
        # code it interrupted); a released leader is None (its holder cleared before its release): not_held
        ex.step('SIGTERM', lambda: lifecycle.send(leader, signal.SIGTERM))
    def taken():  # DC-PK1-LIFE P13: the handler state the terminal record reads: stop['signal'], the cancel it saw
        return () if stop['signal'] is None else (stop['signal'],)
    handlers = (signal.SIGTERM, signal.SIGHUP)
    for s in handlers:
        ex.handler(s, forward, taken=taken)  # P4, P9: held to the end, restored by the unwinding after the record

    def let_leader_go():
        nonlocal leader
        held_leader, leader = leader, None  # M3: the holder cleared before its release
        ex.let_go(held_leader)
    item = {'kind': 'scope', 'name': unit, 'cgroup': gate.cgroup, 'role': 'phase', 'phase': name}
    if gate.cgroup is None:
        r = {'ok': False, 'error': f'the phase did not reach its scope {unit}'}
    else:
        try:
            r = client.from_env({'op': 'register', 'item': item})
        except client.GuardianError as exc:
            r = {'ok': False, 'error': str(exc)}
    if not r.get('ok'):
        ex.step('abort', gate.abort)
        rec.update(status='FAIL', reason='PHASE_UNREGISTERED', detail=r.get('error'))
        say(f'FAIL: phase {name} scope not registered with the guardian: {r.get("error")}')
        ex.step('notice', lambda: client.from_env({'op': 'phase_end', 'phase': name, 'status': 'FAIL',
                                                   'elapsed_s': time.monotonic()-t0}))
        return 1
    ident = ex.step('identity', lambda: lifecycle.cgroup_id(gate.cgroup))
    rec['scope'] = {'unit': unit, 'cgroup': gate.cgroup, 'dev': ident and ident[0], 'ino': ident and ident[1],
                    'runtime_max_s': runtime_max}
    if ident is None:  # P4 (PK1-R-305): an unread scope identity is never released into a running command
        ex.step('abort', gate.abort)
        rec.update(status='FAIL', reason='PHASE_SCOPE_UNREAD', detail='the scope identity was not read')
        say(f'FAIL: phase {name}: its scope identity was not read: {ex.problems()}')
        ex.step('notice', lambda: client.from_env({'op': 'phase_end', 'phase': name, 'status': 'FAIL',
                                                   'elapsed_s': time.monotonic()-t0}))
        return 1
    released = ex.step('release', lambda: gate.release() or True)
    if not released:  # the command never ran: its gate is aborted by the unwinding
        rec.update(status='FAIL', reason='PHASE_NOT_RELEASED', detail='the gate was not released')
        say(f'FAIL: phase {name}: the command was not released: {ex.problems()}')
        ex.step('notice', lambda: client.from_env({'op': 'phase_end', 'phase': name, 'status': 'FAIL',
                                                   'elapsed_s': time.monotonic()-t0}))
        return 1
    rc, seen, late = wait_end(child, t0 + limit)
    elapsed = seen - t0

    def state():
        return lifecycle.cgroup_state(gate.cgroup, ident)

    def kill_group(record):
        record['stop_signals'] = record.get('stop_signals') or []
        record['stop_signals'].append({'signal': 'SIGKILL', 'sent': [
            {'role': 'cgroup', 'path': gate.cgroup, 'result': lifecycle.cgroup_kill(gate.cgroup, ident)}]})
        end = Deadline.after(STOP_GRACE)
        while state() == 'populated' and not end.expired():
            end.sleep(0.05)
    if late:
        timeout = {'reason': 'PHASE_TIMEOUT', 'phase': name, 'limit_seconds': limit, 'elapsed_seconds': round(elapsed, 3)}
        rec.update(status='FAIL', **timeout, **({'exit': rc} if rc is not None else {}))
        # P4 (PK1-R-303): each stage in its own boundary; a publish or a send that failed skips none of the later ones
        ex.step('publish', lambda: _publish_phase(out, rec, say, before_stop=True, **publication))
        say(f'PHASE_TIMEOUT: phase {name} exceeded its {limit} s limit; stopping it')
        try:
            client.from_env({'op': 'phase_timeout', **timeout})
        except client.GuardianError as exc:
            say(f'warning: {exc}')
        rec['stop_signals'] = [{'signal': 'SIGTERM', 'sent': [{'role': 'leader', 'result': ex.step(
            'SIGTERM', lambda: lifecycle.send(leader, signal.SIGTERM)) or 'error: the step did not complete'}]}]
        try:
            child.wait(timeout=STOP_GRACE)
        except subprocess.TimeoutExpired:
            pass
        if ex.step('readback', state) in ('populated', None):      # unread is not ended (DC-T10S2C J4)
            ex.step('kill', lambda: kill_group(rec))
        rec['scope']['result'] = ex.step('readback', state)
        try:
            child.wait(timeout=STOP_GRACE)
        except subprocess.TimeoutExpired:
            pass
        let_leader_go()
        rec['stopped'] = now()
        return 1
    # P9 (PK1-R-400): the leader ended. Its pidfd goes now (a forward answers not_held: no signal to any pid); the
    # handlers stay held through the residue wait and the record, so a SIGTERM/SIGHUP there is this phase's own
    # (cancelled_by), never the default action ending the process before its cgroup.kill and its record.
    let_leader_go()
    # A setsid or daemonized descendant stays in the phase scope after the leader exits. ADR-042
    # decision 4 step 5: a sealed phase scope is empty. Wait out the stop grace, then cgroup.kill
    # and record PHASE_RESIDUE. The scope emptying during the grace keeps the leader's status.
    if ex.step('readback', state) in ('populated', None):
        grace = Deadline.after(STOP_GRACE)
        settled = ex.step('settle', lambda: settle(gate.cgroup, ident, grace.end))
        if settled is None or not settled[2]:
            ex.step('kill', lambda: kill_group(rec))
            rec['scope']['result'] = ex.step('readback', state)
            rec.update(status='FAIL', reason='PHASE_RESIDUE', exit=rc,
                       elapsed_seconds=round(time.monotonic() - t0, 3), ended=now(), cancelled_by=stop['signal'])
            try:
                client.from_env({'op': 'phase_end', 'phase': name, 'status': 'FAIL', 'elapsed_s': rec['elapsed_seconds']})
            except client.GuardianError as exc:
                say(f'warning: {exc}')
            say(f'FAIL: phase {name} PHASE_RESIDUE: its scope was still populated after the leader exited')
            return 1
    rec.update(status='PASS' if rc == 0 and not ex.entries else 'FAIL', exit=rc, elapsed_seconds=round(elapsed, 3),
               ended=now(), cancelled_by=stop['signal'])
    if name == 'fixture_verify':
        path = out.parent / 'fixture/record.json'
        try:
            verified = collect.read_bound(out.parent.parent, path)['record']
            rec['mismatches'] = verified['mismatches']
            rec['fixture_record'] = {'path': collect.relative(out.parent.parent, path),
                                     'sha256': collect.sha256_file(path)}
            if verified['status'] != 'PASS' or rc != 0:
                rec.update(status='FAIL', reason=verified.get('reason') or 'FIXTURE_PROCESS_FAILED')
                rc = rc or 1
        except (OSError, ValueError, KeyError, collect.CollectError) as exc:
            rec.update(status='FAIL', reason='FIXTURE_RECORD_MISSING', detail=str(exc))
            rc = rc or 1
    if name == 'backfill':  # R3: the phase's cause from its summary (backfill.release_phase), never null
        path = out.parent / 'backfill/phase.json'
        try:
            summary = collect.read_bound(out.parent.parent, path)['backfill_phase']
            rec['backfill_record'] = {'path': collect.relative(out.parent.parent, path), 'sha256': collect.sha256_file(path),
                                      'clones': summary['clones']}
            if summary['status'] != 'PASS' or rc != 0:
                rec.update(status='FAIL', reason=summary.get('reason') or 'BACKFILL_PROCESS_FAILED')
                if summary.get('detail'):
                    rec['detail'] = summary['detail']
                rc = rc or 1
            elif rec['status'] == 'PASS':   # S2D-R8: clause (2), judged from this record as it is published
                import scale_probe
                clause = scale_probe.worse(None, scale_probe.judge_backfill(out.parent.parent, rec)[0])
                publication['verdict']['clause'] = clause
                if clause['status'] != 'PASS':
                    _clause_failed(rec, clause)
                    rc = 1
        except (OSError, ValueError, KeyError, collect.CollectError) as exc:
            rec.update(status='FAIL', reason='BACKFILL_RECORD_MISSING', detail=str(exc))
            rc = rc or 1
    try:
        client.from_env({'op': 'phase_end', 'phase': name, 'status': rec['status'], 'elapsed_s': rec['elapsed_seconds']})
    except client.GuardianError as exc:
        say(f'warning: {exc}')
    return rc if rc >= 0 else 128 - rc


def not_executed(name: str, reason: str, cause_phase: str | None = None) -> int:
    out = record_dir()
    rec = {'phase': name, 'status': 'not_executed', 'reason': reason}
    if cause_phase:
        rec['cause_phase'] = cause_phase
    if reason == 'MEASUREMENT_NOISE':
        rec['classes'] = ['lock_coverage_unverifiable']
    target = out / (name + '.json')
    if target.exists():
        raise LimitsError(f'{name}: refusing to overwrite an earlier phase')
    _publish_phase(out, rec, lambda msg: print(f'm4measure: {msg}', file=sys.stderr, flush=True))
    return 0

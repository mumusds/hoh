"""The exclusive measurement wrapper (CR-028 §5.1 测量排他, C1; inventory §2.1 D-a..D-g; DC-M4T03A).

Outside run_check: takes the development test slot exclusively, then the D4 measurement lock, both within 30 s
(else MEASUREMENT_BUSY, exit 78, nothing started); checks the frozen phase limits and allow-set when formal (C5); starts
the guardian as a transient service of the real user manager and hands it both lock descriptors (SCM_RIGHTS); runs the
workload (normally `python3 tools/run_check.py --check-id integration ...`, unchanged and slot-free per BT-03) in a
session of its own and in a transient scope of its own (hoh-m4-work-<exec>.scope, RuntimeMaxSec=3600) with
HOH_M4_LOCKS/HOH_M4_GUARDIAN set, the scope (by cgroup and inode) and the process registered with the guardian before
it runs anything (DC-M4T03B); forwards a cancel to the workload by pidfd; and asks the guardian for the one cleanup and
its proof. From the handoff on it keeps its own copies of the descriptors and its own work (3000 s) and cleanup (3300 s)
deadlines: should the guardian die or a deadline pass without a proof, it performs the same cleanup itself from the
guardian's persisted manifest. It closes its copies only after a successful proof, never on an error; the guardian
closed its own before answering with its proof, so that close frees both locks and a return follows the guardian's
release record (FLK-18). Should this wrapper and the guardian both die, no holder is left: the lock files are free
again, and the workload is bounded by its work scope's RuntimeMaxSec (3600 s; its user manager stops the scope,
SIGKILL after TimeoutStopSec), which the guardian's manifest.json records with the scope's cgroup and inode. A NOISE
verdict exits 78 (MEASUREMENT_NOISE) unless the run already failed. Every record goes to --out.

Residuals of the same user (ADR-021; no privilege can prevent them, so they are detected, not contained): a workload
process can leave the work scope without the cleanup reaching it, either through a systemd-run --user unit it starts
and never registers (SA-F2-01) or by writing a descendant into a cgroup it made itself beside the work scope under the
user manager's app.slice, whose cgroup.procs it may write (M4T03A-502). A transient scope whose every process the
guardian saw, at its first sight, descend from this wrapper (the product's delegated host scope) is no longer one of
them: the guardian registers it, and the cleanup ends and proves it (C5F-2, ADR-042 decision 4 amendment). Any other
such process can outlive the proof and the released locks. While it runs, the noise sampler counts it as unregistered
load (admission.classify: a runner descendant outside every registered tree cgroup), so a formal measurement it shares
CPUs with fails closed as MEASUREMENT_NOISE (78), never PASS. A transient service the measured run starts is in the same
position unless it carries the mark this wrapper hands its workload (HOH_M4_ORIGIN: the exec ids of every enclosing
measurement and this one) in its unit environment (decision 4b): the guardian reads the mark through the manager and
registers the service like a proven scope. This wrapper's own guardian unit carries the caller's mark, so a measurement
nested in another (a component test) is the outer one's.

The measurement CPU isolation is an operator step around the measurement (scripts/dev/measure_isolation.py, docs/19;
decision 4b item 7, DC-C5-ISO), never this wrapper's: it changes no unit's CPUs. It observes them, read-only from
cgroupfs (isolation.py): once both locks are held and before the guardian starts, and again before the locks go, the
AllowedCPUs and effective CPUs of system.slice, the login session scopes and the user manager's other slices, and
whether the operator tool's intent file is present, into wrapper.json (`cpu_isolation`). The noise rule decides as
before.
"""
from __future__ import annotations
import json, os, secrets, signal, subprocess, sys, time
from pathlib import Path
import admission, client, isolation, lifecycle, locks, phases, prepare_wrap
from proc import append_jsonl, cgroup_of, identity, now, write_json
import owned
from deadline import Deadline, now as clock_now

PKG = Path(__file__).resolve().parent
CHECKOUT = Path(__file__).resolve().parents[3]  # the checkout this wrapper runs from (M4T03R1-006)
WORK_S = 3000.0
CLEANUP_S = 3300.0
PROOF_S = 30.0
REPORT_EVERY = 10.0
SYSTEMD_RUN_S = 30        # the guardian unit's systemd-run (it returns once the manager queued the unit)
GUARDIAN_SOCKET_S = 10    # the guardian opening its socket after its start
SHOW_S = 15               # one `systemctl --user show` readback
SYSTEMCTL_STOP_S = 30     # one `systemctl --user stop` (its result is read back after it)
WAIT_STEP_S = 0.2         # one wait for the workload's end between the deadline, guardian and cancel checks
SCOPE_MAX_S = 3600
CANCEL_GRACE = 10.0
EXIT_SKIPPED = 78
MARK = 'HOH_M4_ORIGIN'    # the exec ids of the enclosing measurements and this one, for the units the workload starts


def new_exec_id() -> str:
    return time.strftime('%Y%m%dT%H%M%S', time.gmtime()) + '-' + secrets.token_hex(3)


def real_manager_env() -> dict:
    """The caller's environment as it reaches the real user manager, saved at start (never the test's XDG)."""
    env = dict(os.environ)
    env.setdefault('XDG_RUNTIME_DIR', f'/run/user/{os.getuid()}')
    for k in [k for k in env if k.startswith('HOH_M4_')]:
        del env[k]
    return env


def socket_path(exec_id: str, real_env: dict, out: Path) -> Path:
    base = Path(real_env['XDG_RUNTIME_DIR']) / 'hoh-m4'
    try:
        base.mkdir(mode=0o700, exist_ok=True)
    except OSError:
        base = out
    return base / f'{exec_id}.sock'


def guardian_unit(exec_id: str) -> str:
    return f'hoh-m4-guardian-{exec_id}.service'


def start_guardian(exec_id: str, state: Path, sock: Path, real_env: dict) -> dict:
    unit = guardian_unit(exec_id)
    state.mkdir(parents=True, exist_ok=True)
    argv = ['systemd-run', '--user', '--quiet', '--collect', f'--unit={unit}', '-p', 'RuntimeMaxSec=3600',
            '-p', f'StandardOutput=append:{state}/guardian.out', '-p', f'StandardError=append:{state}/guardian.out',
            f'--setenv=XDG_RUNTIME_DIR={real_env["XDG_RUNTIME_DIR"]}', '--setenv=PYTHONDONTWRITEBYTECODE=1',
            # Decision 4b: a measurement nested in another one runs its guardian with the caller's mark.
            *([f'--setenv={MARK}={os.environ[MARK]}'] if os.environ.get(MARK) else []),
            '--', sys.executable, str(PKG), 'guardian', '--state', str(state), '--socket', str(sock)]
    r = owned.run(argv, env=real_env, capture_output=True, text=True, timeout=SYSTEMD_RUN_S)
    if r.returncode != 0:
        raise client.GuardianError(f'systemd-run of {unit} failed ({r.returncode}): {r.stderr.strip()}')
    opened = Deadline.after(GUARDIAN_SOCKET_S).wait(sock.exists, 0.05)
    if not opened.value:
        raise client.GuardianError(f'{unit} did not open {sock}')
    if not opened.ok:   # M4T03R23-100 pattern a: seen only after the wait is not within it
        raise client.GuardianError(f'{unit} did not open {sock} within {GUARDIAN_SOCKET_S} s')
    show = owned.run(['systemctl', '--user', 'show', unit, '-p', 'MainPID,ControlGroup,InvocationID,ActiveState,RuntimeMaxUSec'],
                     env=real_env, capture_output=True, text=True, timeout=SHOW_S).stdout
    props = dict(line.split('=', 1) for line in show.splitlines() if '=' in line)
    return {'unit': unit, 'argv': argv, 'show': props}


def abandon_guardian(unit: str, sock: Path, real_env: dict) -> dict:
    """After a failed hello (nothing started or registered): stop the guardian's unit. One without a hello removes its
    socket itself, one whose reply was lost proves its empty manifest and releases; one that is dead already cannot, so
    once the unit is no longer running its socket is removed here (M4T03A-303)."""
    out: dict = {'unit': unit, 'socket': str(sock)}
    try:
        stop = owned.run(['systemctl', '--user', 'stop', unit], env=real_env, capture_output=True, text=True,
                         timeout=SYSTEMCTL_STOP_S)
        out['stop'] = {'exit': stop.returncode, 'stderr': stop.stderr.strip()[-500:]}
        show = owned.run(['systemctl', '--user', 'show', unit, '-p', 'ActiveState', '--value'], env=real_env,
                         capture_output=True, text=True, timeout=SHOW_S)
        out['active_state'] = show.stdout.strip()
    except subprocess.TimeoutExpired as exc:
        out['error'] = f'timeout: {exc.cmd}'
        return out
    if out['active_state'] in ('inactive', 'failed', '') and sock.exists():
        sock.unlink(missing_ok=True)
        out['socket_removed'] = True
    return out


def unverifiable(why: str) -> dict:
    return {'status': 'NOISE', 'reason': 'MEASUREMENT_NOISE', 'classes': ['lock_coverage_unverifiable'], 'windows': 0,
            'evidence': {'lock_coverage_unverifiable': [{'why': why}]},
            'counts': {c: int(c == 'lock_coverage_unverifiable') for c in admission.CLASSES}}


def declared_reread(state: Path) -> list[str]:
    """The declared user managers' bindings of the persisted hello read again (admission.reread), at this wrapper's own
    cleanup; a hello that cannot be read is a reason too (fail closed)."""
    try:
        hello = json.loads((state / 'manifest.json').read_text()).get('hello') or {}
        bindings = hello.get('declared_bindings') or {}
    except (OSError, ValueError, AttributeError) as exc:
        return [f'the persisted hello cannot be read: {exc}']
    return admission.reread(bindings)


def fallback_verdict(state: Path, guardian_cgroup: str | None, described: dict, end: float) -> tuple[dict, str, dict]:
    """The noise verdict when this wrapper cleaned up itself (M4T03A-200), with its re-read of the declared user
    managers' bindings (`declared_rebind`): the verdict the guardian recorded at verdict --final or when its cleanup
    began (written only while its manifest held every registration, C5FIX-402) is final and frozen (lead decision
    2026-12-05 13:30): the re-read is only recorded beside it. Else its samples judged here with the hello's allow-set,
    the registered tree and the re-read, a first-sight registration only as far as the persisted manifest `described`
    (this wrapper's cleanup) holds it; without a hello or without samples the lock coverage is unverifiable, which is
    NOISE (fail closed)."""
    changes = declared_reread(state)
    try:
        frozen = json.loads((state / 'noise-verdict.json').read_text())
        return frozen, 'guardian noise-verdict.json', {'changes': changes, 'verdict': 'frozen'}
    except (OSError, ValueError):
        pass
    judged = {'changes': changes, 'verdict': 'judged'}
    try:
        persisted = json.loads((state / 'manifest.json').read_text())
        hello = persisted.get('hello')
        events = [json.loads(line) for line in (state / 'guardian.jsonl').read_text().splitlines() if line.strip()]
        windows = [json.loads(line) for line in (state / 'noise-samples.jsonl').read_text().splitlines() if line.strip()]
    except (OSError, ValueError) as exc:
        return unverifiable(f'guardian records unreadable: {exc}'), 'wrapper: no samples', judged
    start = next((e['mono'] for e in events if e.get('event') == 'hello'), None)
    if not hello or start is None:
        return unverifiable('no hello recorded'), 'wrapper: no hello', judged
    if not windows:
        return unverifiable('no noise sample recorded'), 'wrapper: no samples', judged
    # As the guardian's tree: a scope registered at its first sight joins through that sight in the samples (C5F-2).
    tree = {'tree_cgroups': [x['cgroup'] for x in described.get('scopes', []) + described.get('units', [])
                             if x.get('cgroup') and x.get('role') != 'descendant']
            + [x['path'] for x in described.get('cgroups', [])]
            + persisted.get('retired_tree_cgroups', []),
            'declared_cgroups': hello.get('declared_cgroups', []), 'guardian_cgroup': guardian_cgroup,
            'declared_bindings': hello.get('declared_bindings') or {},
            # read again at this cleanup, the window's end without a final verdict: a declared user manager changed
            # since admission voids the run (lead decision 2026-12-05)
            'declared_changes': changes,
            'runner_cgroup': cgroup_of(os.getpid()), 'runner': hello.get('runner')}
    # C5FIX-402: a first sight registered by the guardian joins the tree only when the persisted manifest this wrapper's
    # cleanup worked from holds that registration (its cgroup object): one the guardian died before persisting is
    # recorded in its windows or log as registered, yet no cleanup here reached it.
    held = {(admission.norm(x.get('cgroup') or ''), x.get('dev'), x.get('ino'))
            for x in described.get('scopes', []) if x.get('role') == 'descendant'}

    def durable(seen: dict) -> dict:
        if seen.get('registered') is True \
                and (admission.norm(seen.get('cgroup') or ''), seen.get('dev'), seen.get('ino')) not in held:
            return dict(seen, registered=False,
                        registration_error='not in the persisted manifest: the wrapper\'s own cleanup did not reach it')
        return seen
    windows = [dict(w, scopes=[durable(s) for s in w.get('scopes') or []]) for w in windows]
    # A first sight the guardian logged after its last window still decides (C5FIX-205).
    sights = [durable(e) for e in events if e.get('event') == 'scope_first_sight']
    verdict = admission.evaluate(windows, start, end, tree, sights=sights)
    return (admission.exclude_dry_runs(verdict, persisted.get('phases', {}).values()), 'wrapper: noise-samples.jsonl',
            judged)


def inherited_lock_fds(ls) -> list[dict]:
    """Descriptors this process got from its parent that open the slot or the measurement lock (M4T03A-213)."""
    want = {}
    for name, path in (('slot', ls.slot), ('measure', ls.measure)):
        try:
            st = os.stat(path)
            want[(st.st_dev, st.st_ino)] = name
        except (OSError, TypeError):
            pass
    out = []
    for fd in sorted((int(x) for x in os.listdir('/proc/self/fd')), key=int):
        try:
            st = os.fstat(fd)
        except OSError:
            continue
        if (st.st_dev, st.st_ino) in want:
            out.append({'fd': fd, 'lock': want[(st.st_dev, st.st_ino)], 'target': os.readlink(f'/proc/self/fd/{fd}')})
    return out


def open_fds() -> dict:
    """This process's open descriptors and what they name: no lock of an ancestor is inherited."""
    out = {}
    for fd in sorted(os.listdir('/proc/self/fd'), key=int):
        try:
            out[fd] = os.readlink(f'/proc/self/fd/{fd}')
        except OSError:
            pass
    return out


def exclusive(a, argv: list[str], say) -> int:
    exec_id = a.exec_id or new_exec_id()
    out = Path(a.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    if any(out.iterdir()):
        say(f'--out {out} is not empty: every execution writes a fresh directory')
        return 64
    ls = locks.LockSet.fixture(Path(a.fixture_locks)) if a.fixture_locks else locks.LockSet.machine()
    if ls.gate and (a.barrier or a.work_s or a.cleanup_s or a.scope_max_s or a.proof_s):
        say('--barrier, --work-s, --cleanup-s, --proof-s and --scope-max-s are fixture seams; the machine locks keep the '
            'production limits')
        return 64
    if a.declared_cgroup and (a.formal or getattr(a, 'feasibility', False) or ls.gate):
        say('--declared-cgroup is a component seam: a formal or feasibility measurement takes its allow-set from the '
            'frozen environment (m4_reference.declared_cgroups) and the machine locks take no other')
        return 64
    try:
        cap = locks.wait_cap(ls, a.wait_cap)
        declared = admission.validate_declared(a.declared_cgroup or [])
    except ValueError as exc:
        say(str(exc))
        return 64
    t_start = time.monotonic()
    rec = {'exec_id': exec_id, 'argv': sys.argv, 'command': argv, 'locks': ls.describe(), 'gate': ls.gate,
           'formal': bool(a.formal), 'started': now(), 'wrapper': identity(os.getpid()), 'wait_cap_s': cap,
           'fds_at_start': open_fds()}
    path = out / 'wrapper.json'

    def finish(code: int, **data) -> int:
        rec.update(data, exit=code, ended=now())
        write_json(path, rec)
        return code
    if 'HOH_M4_LOCKS' in os.environ:
        say('FAIL: a measurement wrapper never runs inside another one (no upgrade, no second take)')
        return finish(1, result='FAIL', reason='NESTED_WRAPPER')
    try:
        fac = locks.inspect_facility(ls)  # the registry comes after the preparation-scope check (M4T03F1-002)
    except locks.FacilityError as exc:
        say(f'FAIL: measurement facility: {exc}')
        return finish(1, result='FAIL', reason='MEASUREMENT_FACILITY', detail=str(exc))
    rec['facility'] = fac
    if not fac['registered']:
        say(f'FAIL: {fac["note"]}: no measurement can run here')
        return finish(1, result='FAIL', reason='MEASUREMENT_FACILITY_MISSING')
    inherited = inherited_lock_fds(ls)
    if inherited:
        say(f'FAIL: this wrapper inherited a descriptor of the {", ".join(sorted({x["lock"] for x in inherited}))} lock '
            f'(started under `flock`?): it takes both locks itself, so its request could only wait; run it outside')
        return finish(64, result='FAIL', reason='INHERITED_LOCK_DESCRIPTOR', inherited=inherited)
    # Any loaded preparation scope (a running fixture preparation or its residue) refuses at once, before any lock
    # wait, the registry's included (docs/adr/ADR-042.md decision 3, M4T03R-705, M4T03F1-002): MEASUREMENT_BUSY, class
    # prepare_residue. It is asked again once both locks are held (M4T03F1-001).
    try:
        residue = prepare_wrap.loaded_scopes(ls)
    except prepare_wrap.PrepareError as exc:
        say(f'FAIL: the preparation scopes cannot be read: {exc}')
        return finish(1, result='FAIL', reason='PREPARE_SCOPES_UNREADABLE', detail=str(exc))
    if residue:
        say(f'MEASUREMENT_BUSY: preparation scope(s) loaded: {residue}; nothing started')
        write_json(out / 'busy.json', {'reason': 'MEASUREMENT_BUSY', 'classes': ['prepare_residue'], 'scopes': residue,
                                       'checked': 'before_any_lock', 'waited_s': 0, 'load_started': 0})
        return finish(EXIT_SKIPPED, result='SKIPPED', reason='MEASUREMENT_BUSY', classes=['prepare_residue'],
                      scopes=residue, waited_s=0, load_started=0)
    # The registry's wait and the two locks' share one admission budget of `cap` seconds (M4T03F1-002).
    deadline = time.monotonic() + cap
    try:
        fac.update(locks.register_inode(ls, fac['lock'], deadline))
    except locks.RegistryBusy as busy:
        waited = busy.records[0]['waited_s']
        say(f'MEASUREMENT_BUSY: the lock registry was not free within {cap} s (waited {waited} s); nothing started')
        write_json(out / 'busy.json', {'reason': 'MEASUREMENT_BUSY', 'admission': busy.records, 'waited_s': waited,
                                       'load_started': 0})
        return finish(EXIT_SKIPPED, result='SKIPPED', reason='MEASUREMENT_BUSY', admission=busy.records,
                      waited_s=waited, load_started=0)
    except locks.FacilityError as exc:
        say(f'FAIL: measurement facility: {exc}')
        return finish(1, result='FAIL', reason='MEASUREMENT_FACILITY', detail=str(exc))
    registry_s = fac['registry']['waited_s']
    try:
        held = locks.acquire_exclusive(ls, cap, expect=fac['lock'], deadline=deadline)
    except locks.Busy as busy:
        waited = round(registry_s + sum(r['waited_s'] for r in busy.records), 3)
        say(f'MEASUREMENT_BUSY: the two locks were not free within {cap} s (waited {waited} s); nothing started')
        write_json(out / 'busy.json', {'reason': 'MEASUREMENT_BUSY', 'admission': busy.records, 'waited_s': waited,
                                       'load_started': 0})
        return finish(EXIT_SKIPPED, result='SKIPPED', reason='MEASUREMENT_BUSY', admission=busy.records,
                      waited_s=waited, load_started=0)
    # A preparation that started while this wrapper waited, and whose wrapper died before the locks were free, left its
    # scope (M4T03F1-001): asked again with both locks held, before the guardian or the workload. No preparation can
    # start from here on: its wrapper takes the D4 lock shared before it starts its scope.
    try:
        late = prepare_wrap.loaded_scopes(ls)
    except prepare_wrap.PrepareError as exc:
        rec['released'] = held.close()  # nothing started: no workload, no guardian
        say(f'FAIL: the preparation scopes cannot be read: {exc}')
        return finish(1, result='FAIL', reason='PREPARE_SCOPES_UNREADABLE', detail=str(exc), admission=held.records)
    if late:
        rec['released'] = held.close()  # nothing started: no workload, no guardian
        waited = round(registry_s + sum(r['waited_s'] for r in held.records), 3)
        say(f'MEASUREMENT_BUSY: preparation scope(s) loaded once both locks were held: {late}; both released, nothing '
            f'started')
        write_json(out / 'busy.json', {'reason': 'MEASUREMENT_BUSY', 'classes': ['prepare_residue'], 'scopes': late,
                                       'checked': 'both_locks_held', 'admission': held.records, 'waited_s': waited,
                                       'load_started': 0})
        return finish(EXIT_SKIPPED, result='SKIPPED', reason='MEASUREMENT_BUSY', classes=['prepare_residue'],
                      scopes=late, admission=held.records, waited_s=waited, load_started=0)
    rec['admission'] = held.records
    rec['declared_cgroups'] = {'source': 'cli (component)' if a.declared_cgroup else None, 'cgroups': declared}
    write_json(path, rec)  # the locks are held: recorded now, should this wrapper be SIGKILLed (M4T03A-212)
    if a.formal or getattr(a, 'feasibility', False):
        import reference
        try:
            fixture_ref = phases.reference(Path(a.environment))
            missing = reference.fixture_missing(fixture_ref)
            if missing:
                detail = '; phase_limits missing' if not isinstance(fixture_ref.get('phase_limits'), dict) else ''
                raise phases.LimitsError('REFERENCE_INCOMPLETE: ' + ', '.join(missing) + detail)
        except phases.LimitsError as exc:
            say(f'FAIL: {exc}')
            rec['released'] = held.close()
            return finish(1, result='FAIL', reason='REFERENCE_INCOMPLETE', detail=str(exc))
    if a.formal:
        try:
            rec['phase_limits'] = phases.load_limits(Path(a.environment))
            declared = phases.load_declared(Path(a.environment))
            rec['declared_cgroups'] = {'source': 'frozen environment m4_reference.declared_cgroups', 'cgroups': declared}
        except phases.LimitsError as exc:
            say(f'FAIL: {exc}')
            rec['released'] = held.close()  # nothing started: no workload, no guardian
            return finish(1, result='FAIL', reason='PHASE_LIMITS', detail=str(exc))
    elif getattr(a, 'feasibility', False) and 'declared_cgroups' in fixture_ref:  # read above (C5FIX3-R-302)
        # Feasibility honours the frozen allow-set when the environment names one, on the machine locks too (lead
        # decision 2026-12-05: the user manager's init.scope); without the key it declares none, as before.
        try:
            declared = phases.load_declared(Path(a.environment))
            rec['declared_cgroups'] = {'source': 'frozen environment m4_reference.declared_cgroups', 'cgroups': declared}
        except phases.LimitsError as exc:
            say(f'FAIL: {exc}')
            rec['released'] = held.close()  # nothing started: no workload, no guardian
            return finish(1, result='FAIL', reason='DECLARED_CGROUPS', detail=str(exc))
    # A declared user manager's init.scope is bound to its main process before the guardian (lead decision 2026-12-05).
    try:
        rec['declared_bindings'] = admission.bind_declared(declared)
    except admission.DeclaredError as exc:
        say(f'FAIL: DECLARED_BINDING: {exc}')
        rec['released'] = held.close()  # nothing started: no workload, no guardian
        return finish(1, result='FAIL', reason='DECLARED_BINDING', detail=str(exc))
    reserve = PROOF_S  # C5/component bound only; formal runs require the measured value.
    # M4T03R1-006: the paths no registered root may be or hold, handed to the guardian in the hello.
    rec['protected_paths'] = {'checkout': str(CHECKOUT), 'out': str(out.resolve()),
                              **({'evidence': str(Path(os.environ['HOH_EVIDENCE_DIR']).resolve())}
                                 if os.environ.get('HOH_EVIDENCE_DIR') else {})}
    if a.formal or getattr(a, 'feasibility', False):
        try:
            ref = phases.reference(Path(a.environment))
            if isinstance(ref.get('fixture_root'), str) and ref['fixture_root']:
                rec['protected_paths']['fixture_root'] = ref['fixture_root']
            if a.formal:
                reserve = ref.get('wrapper_reserve_seconds')
                if isinstance(reserve, bool) or not isinstance(reserve, int) or not 0 < reserve < CLEANUP_S-WORK_S:
                    raise phases.LimitsError('REFERENCE_INCOMPLETE: wrapper_reserve_seconds must be a positive integer <300')
            # Fixture identity and its verifier are delivered by F2. This check makes C5 fail closed beforehand.
            if not isinstance(ref.get('fixture'), str) or len(ref['fixture']) != 64 or not ref.get('fixture_root'):
                raise phases.LimitsError('REFERENCE_INCOMPLETE: fixture and fixture_root are required')
        except phases.LimitsError as exc:
            say(f'FAIL: {exc}')
            rec['released'] = held.close()
            return finish(1, result='FAIL', reason='REFERENCE_INCOMPLETE', detail=str(exc))
    rec['feasibility'] = bool(getattr(a, 'feasibility', False))
    rec['wrapper_reserve_seconds'] = reserve
    # Decision 4b item 7 (DC-C5-ISO): the CPUs of the units outside the measurement, observed with both locks held and
    # before the guardian samples, and again before the locks go (observe_cpus). Nothing here changes them.
    rec['cpu_isolation'] = {'mode': 'observed', 'measured': isolation.cpulist(a.cpus), 'at_admission': observe_cpus(a.cpus)}
    shared = rec['cpu_isolation']['at_admission'].get('on_measured')
    if shared and ls.gate:
        say(f'CPU isolation (observed, not applied here): {", ".join(shared)} may run on the measured CPUs '
            f'{rec["cpu_isolation"]["measured"]}; the noise rule decides')
    write_json(path, rec)
    return measured(a, argv, say, rec, ls, held, exec_id, out, t_start, reserve, declared, path, finish)


def observe_cpus(cpus) -> dict:
    """isolation.observe, read-only; a failure to read is recorded, never a reason not to measure."""
    try:
        return isolation.observe(cpus)
    except Exception as exc:  # noqa: BLE001 -- an observation only explains a verdict
        return {'mono': time.monotonic(), 'error': f'{type(exc).__name__}: {exc}'}


def measured(a, argv, say, rec, ls, held, exec_id, out, t_start, reserve, declared, path, finish) -> int:
    """The guardian's start and hello, then the measured workload (Run), with both locks held."""
    real_env = real_manager_env()
    sock = socket_path(exec_id, real_env, out)
    state = out / 'guardian'
    deadlines = {'work_mono': t_start + (a.work_s or WORK_S), 'cleanup_mono': t_start + (a.cleanup_s or CLEANUP_S),
                 'proof_s': a.proof_s or PROOF_S}
    # Fixture deadlines may be much shorter; keep a positive interval for the teardown-segment test seam.
    span = deadlines['cleanup_mono']-deadlines['work_mono']
    deadlines['segment_deadline_mono'] = deadlines['cleanup_mono'] - min(reserve, max(0, span)/2) if not ls.gate else deadlines['cleanup_mono']-reserve
    try:
        rec['guardian'] = start_guardian(exec_id, state, sock, real_env)
        hello = {'op': 'hello', 'exec_id': exec_id, 'runner': {'pid': os.getpid(), 'start': rec['wrapper']['start']},
                 'locks': {r['lock']: {'path': r['path'], 'dev': r['dev'], 'ino': r['ino']} for r in held.records},
                 'deadlines': deadlines, 'fixture': not ls.gate, 'barrier': a.barrier, 'cpus': a.cpus,
                 'declared_cgroups': declared, 'declared_bindings': rec.get('declared_bindings') or {},
                 'protected_paths': rec.get('protected_paths') or {},
                 'real_env': {k: real_env[k] for k in ('XDG_RUNTIME_DIR', 'PATH', 'HOME') if k in real_env}}
        reply = client.request(sock, hello, fds=[held.slot_fd, held.measure_fd])
        if not reply.get('ok'):
            raise client.GuardianError(reply.get('error'))
        rec['guardian']['identity'] = reply['guardian']
        write_json(path, rec)  # the handoff
        run = Run(a, rec, held, ls, exec_id, out, sock, state, deadlines, real_env, reply['guardian'], say)
    except (client.GuardianError, OSError, subprocess.SubprocessError) as exc:
        # Before the workload: nothing was started or registered, so this wrapper's copies may go. A guardian that did
        # take the descriptors keeps its own until its runner (this process) is gone and its empty manifest is proven.
        say(f'FAIL: guardian: {exc}')
        rec['guardian_abandoned'] = abandon_guardian(guardian_unit(exec_id), sock, real_env)
        rec['cpu_isolation']['at_end'] = observe_cpus(a.cpus)
        rec['released'] = held.close()
        return finish(1, result='FAIL', reason='GUARDIAN', detail=str(exc))
    return run.run(argv, finish)


class Run:
    """The measured workload from the handoff to the proof: the part where the locks may only go after a proof."""
    def __init__(self, a, rec, held, ls, exec_id, out, sock, state, deadlines, real_env, guardian, say):
        self.a, self.rec, self.held, self.ls, self.exec_id = a, rec, held, ls, exec_id
        self.out, self.sock, self.state, self.deadlines, self.real_env, self.say = out, sock, state, deadlines, real_env, say
        self.guardian = guardian
        self.scope_max_s = int(a.scope_max_s or SCOPE_MAX_S)
        try:
            self.guardian_fd = lifecycle.pidfd_for(int(guardian['pid']), str(guardian['start']))
        except OSError as exc:  # DC-LOW24-CLEANUP-3 E3 (fix 5c): fail closed, named; the workload never starts
            fault = lifecycle.identity_fault(exc, guardian['pid'], guardian['start'], 'the guardian check')
            raise client.GuardianError(f'the guardian could not be checked: {fault.what}: {fault.render()}') from exc
        self.stop = {'signal': None, 'at': None, 'killed': False}
        self.child = None
        self.child_fd = None

    def guardian_alive(self) -> bool:
        return self.guardian_fd is not None and not lifecycle.ended(self.guardian_fd)

    def register(self, item: dict) -> bool:
        try:
            r = client.request(self.sock, {'op': 'register', 'item': item})
        except client.GuardianError as exc:
            r = {'ok': False, 'error': str(exc)}
        if not r.get('ok'):
            self.say(f'FAIL: {item["kind"]} {item.get("pid", item.get("pgid"))} not registered: {r.get("error")}')
        return bool(r.get('ok'))

    def cancel(self, sig, _frame):
        if self.stop['signal'] is None:
            self.stop.update(signal=sig, at=time.monotonic())
        lifecycle.send(self.child_fd, signal.SIGTERM)

    def taken(self) -> tuple:
        """DC-PK1-LIFE P13 (PK1-F6-BODY): the handler state Run.run's terminal record reads, stop['signal'] (the cancel
        Run.cancel took); its Exit owes it when that record's write (finish) raised."""
        return () if self.stop['signal'] is None else (self.stop['signal'],)

    def workload_env(self) -> dict:
        """The measured workload's environment: this wrapper's, with its measurement context."""
        g = self.guardian
        env = dict(os.environ, HOH_M4_EXEC_ID=self.exec_id, HOH_M4_GUARDIAN=str(self.sock), HOH_M4_OUT=str(self.out),
                   HOH_M4_LOCKS=locks.export_context(self.ls, self.held, self.exec_id,
                                                     guardian={'pid': g['pid'], 'start': g['start']}))
        env[MARK] = ' '.join(os.environ.get(MARK, '').split() + [self.exec_id])  # decision 4b
        env['HOH_M4_ENVIRONMENT'] = str(Path(self.a.environment).resolve())
        env['HOH_M4_WORK_MONO'] = str(self.deadlines['work_mono'])
        env['HOH_M4_STARTED_MONO'] = str(self.rec['started']['mono'])
        # Only a feasibility wrapper's workload runs under the feasibility limits: a nested one without --feasibility
        # does not inherit the outer run's mark (C5FIX3-R-204).
        env.pop('HOH_M4_FEASIBILITY', None)
        if getattr(self.a, 'feasibility', False):
            env['HOH_M4_FEASIBILITY'] = '1'
        return env

    def run(self, argv: list[str], finish) -> int:
        """DC-PK1-LIFE P4, P5 (PK1-R-306, PK1-R-307, PK1-R-310): ONE Exit. Its terminal record is `finish` (wrapper.json),
        registered first and written last on every exit with every fault in order; the guardian's and the workload's
        pidfds and the cancel handlers are its holds; the locks go only after a proof, each in its own boundary.
        DC-PK1-LIFE P12 (PK1-R-600): `finish` raises when wrapper.json was not written (write_json), or returns a
        lifecycle.NotWritten, never a bare rc for a record it did not write. P13: the cancel handlers' `taken` reader
        (Run.taken) shows the Exit the cancel the record had to carry."""
        with lifecycle.Exit('Run.run', self.say) as ex:
            ex.rc = self._run(ex, argv, finish)
        # finish's code is the exit's rc (a restore that failed after it can only raise it); what a caller's own
        # finish returned otherwise is that caller's, returned as it was.
        return ex.rc if ex.written is None or isinstance(ex.written, int) else ex.written

    def _run(self, ex, argv: list[str], finish) -> int:
        rec = self.rec
        end: dict = {}

        def terminal(ex) -> int:
            code, data = end.get('code', 1), end.get('data') or {'result': 'FAIL', 'reason': 'WRAPPER_ERROR'}
            if self.stop['signal'] is not None and (rec.get('workload') or {}).get('cancelled_by') is None:
                # DC-PK1-LIFE P11 (PK1-R-500): a cancel the record does not carry yet (it came after the workload's
                # end was recorded, or during this record's write: the Exit writes it again) is recorded, never rc 0
                data = dict(data, cancelled_by=self.stop['signal'])
                code = code or 1
            if ex.entries:
                data = dict(data, problems=ex.problems())
                code = code or 1
                if data.get('result') == 'SKIPPED':
                    data.update(result='FAIL')
            return finish(code, **data)
        ex.terminal(terminal)  # P4: registered first, written last

        def holder(name):
            def release(_fd):
                fd = getattr(self, name)
                setattr(self, name, None)  # M3: the holder cleared before its release
                return lifecycle.release(fd, 'pidfd close', 'a pidfd of the run not released') if fd is not None \
                    else None
            return release
        if getattr(self, 'guardian_fd', None) is not None:
            ex.hold(self.guardian_fd, holder('guardian_fd'), 'a pidfd of the run not released', 'pidfd close')
        env = self.workload_env()
        for s in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            ex.handler(s, self.cancel, taken=self.taken)
        # The workload's own transient scope, registered with its cgroup before the workload runs (DC-M4T03B): every
        # descendant, forked, setsid or daemonized, stays in that cgroup; its RuntimeMaxSec bounds it should this wrapper
        # and the guardian both die.
        unit = f'hoh-m4-work-{self.exec_id}.scope'
        # A scope the workload starts (each phase's, the outer one) ends no later than this one (lifecycle.bounded).
        env[lifecycle.WORK_END_ENV] = f'{time.time() + self.scope_max_s:.3f}'
        gate = lifecycle.Scoped(argv, unit, self.scope_max_s, env=env, start_new_session=True)
        self.child = gate.child
        ident = lifecycle.cgroup_id(gate.cgroup) if gate.cgroup else None
        rec['work_scope'] = {'unit': unit, 'cgroup': gate.cgroup, 'runtime_max_s': self.scope_max_s,
                             'dev': ident and ident[0], 'ino': ident and ident[1]}
        trigger = None
        if gate.cgroup is None:
            self.say(f'FAIL: the workload did not reach its scope {unit}')
            gate.abort()
            trigger = 'scope_failed'
        else:
            rec['workload'] = identity(self.child.pid)
            start = rec['workload']['start']
            # DC-PK1-LIFE N1, lead rulings Q-N1 and Q-N1b: our unreaped child is held only as Verified, by its pid, its
            # start and its scope; the cgroup read after its pidfd is its record's, which the takeover's row claims.
            seen = lifecycle.verify(lifecycle.Claim(self.child.pid, start, gate.cgroup),
                                    f'the workload {self.child.pid} not checked')
            rec['workload']['cgroup'] = seen.cgroup if isinstance(seen, lifecycle.Verified) else None
            if isinstance(seen, lifecycle.Verified):
                self.child_fd = ex.hold(seen, holder('child_fd'), 'a pidfd of the run not released', 'pidfd close')
            else:
                self.say(f'FAIL: the workload {self.child.pid} not verified: '
                         f'{lifecycle.named(seen.faults) or "gone before it was verified"}')
            ok = isinstance(seen, lifecycle.Verified) and \
                self.register({'kind': 'scope', 'name': unit, 'cgroup': gate.cgroup, 'role': 'work'}) and \
                self.register({'kind': 'process', 'pid': self.child.pid, 'start': start, 'role': 'workload'})
            if ok and self.stop['signal'] is not None:
                # DC-PK1-LIFE P3 (PK1-R-306): a cancel that arrived while the child was being verified (no Verified to
                # send it to yet) is never left pending at the gate's release: the gate is aborted, the workload never
                # runs, and the wrapper ends by that cancel.
                gate.abort()
                rec['cancelled_before_release'] = {'signal': self.stop['signal'], 'at': self.stop['at']}
            elif ok:
                gate.release()
            else:
                gate.abort()
                trigger = 'registration_failed'
        write_json(self.out / 'wrapper.json', rec)  # the work scope and the workload, before the wait
        rc = None
        while trigger is None:
            try:
                rc = self.child.wait(timeout=WAIT_STEP_S)
                if Deadline(self.work_deadline()).reached():
                    # M4T03R23-100 pattern a: an end first seen after the work deadline is not within it.
                    trigger = 'CLEANUP_UNPROVEN' if self.rec.get('teardown_ack') else 'work_deadline'
                break
            except subprocess.TimeoutExpired:
                pass
            if not self.guardian_alive():
                trigger = 'guardian_died'
            elif Deadline(self.work_deadline()).reached():
                trigger = 'CLEANUP_UNPROVEN' if self.rec.get('teardown_ack') else 'work_deadline'
            elif self.stop['at'] is not None and not self.stop['killed'] \
                    and Deadline(self.stop['at'] + CANCEL_GRACE).expired():
                lifecycle.send(self.child_fd, signal.SIGKILL)
                self.stop['killed'] = True
        reason = trigger or ('cancel' if self.stop['signal'] else ('normal' if rc == 0 else 'workload_failed'))
        rec.setdefault('workload', {'pid': self.child.pid}).update(exit=rc, cancelled_by=self.stop['signal'],
                                                                 ended=now() if rc is not None else None)
        cleanup_started = time.monotonic()
        done = self.guardian_cleanup(reason) if trigger != 'guardian_died' else None
        if done is None:
            proof = self.own_cleanup(reason)
            verdict, source, reread = fallback_verdict(self.state, (self.guardian or {}).get('cgroup'),
                                                       proof.get('manifest') or {}, proof['trigger']['mono'])
            rec['cleanup'] = {'by': 'wrapper', 'ok': proof['ok'], 'verdict': verdict, 'verdict_source': source,
                              'timeouts': None, 'declared_rebind': reread}
        else:
            proof = done.get('proof') or {}
            rec['cleanup'] = {'by': 'guardian', **{k: done.get(k) for k in ('ok', 'error', 'timeouts', 'verdict')},
                              'declared_rebind': proof.get('declared_rebind')}
        reread = rec['cleanup']['declared_rebind'] or {}
        if reread.get('verdict') == 'frozen' and reread.get('changes'):  # recorded, never judged (lead 2026-12-05 13:30)
            self.say(f'a declared user manager changed after the final verdict (recorded in wrapper.json, the verdict '
                     f'stands): {reread["changes"]}')
        while not proof.get('ok'):  # neither path returns an unproven cleanup; should one, the locks still stay
            proof = self.own_cleanup(reason)
            rec['cleanup'].update(by='wrapper', ok=proof['ok'])
        # Only here, after a successful proof, do this wrapper's copies of the lock descriptors go. After the guardian's
        # proof they are the last ones: the guardian closed its copies before it answered (FLK-18). The CPUs of the
        # units outside the measurement are observed once more before them (decision 4b item 7).
        rec['cpu_isolation']['at_end'] = observe_cpus(self.a.cpus)
        # P4 (PK1-R-307): each lock in its own boundary, a close that failed recorded and the rest still released
        rec['released'] = released = ex.step('locks', self.held.close) or {}
        for f in released.get('faults', []):
            ex.enter('locks', lifecycle.Fault(f'the {f["lock"]} lock not released', f['step'], f['errno'], f['text']))
        if done is None and not self.guardian_alive():
            self.sock.unlink(missing_ok=True)  # the guardian unlinks its socket itself; a dead one cannot
        rec['proof_ok'] = bool(proof.get('ok'))
        rec['wrapper_cleanup_seconds'] = time.monotonic()-cleanup_started
        if rc is None:
            rc = self.child.wait()
            rec['workload'].update(exit=rc, ended=now())
        # DC-PK1-LIFE N3, P4: the holders cleared first, each pidfd released in its own boundary (the Exit's holds); a
        # release that failed after the proof is recorded and fails the run by name, never a raise past the terminal
        # record.
        not_released = [f'{f.what}: {f.render()}' for fd in (self.child_fd, self.guardian_fd) if fd is not None
                        for f in ex.let_go(fd)]
        if not_released:
            rec['pidfds_not_released'] = not_released
            self.say(f'FAIL: {not_released}')
        code = rc if rc >= 0 else 128 - rc
        if not_released:
            code = code or 1
        if trigger:
            self.say(f'FAIL: {trigger}: the workload was ended by the cleanup (its exit {rc})')
            code = 1
        if rec['cleanup'].get('timeouts'):
            code = code or 1
        if ex.entries:
            code = code or 1
        verdict = rec['cleanup'].get('verdict') or {}
        if code == 0 and verdict.get('status') == 'NON_MEASUREMENT':
            self.say('DRY_RUN_LIMITS: caller-supplied phase limits produce diagnostic records only')
            end.update(code=EXIT_SKIPPED, data={'result': 'SKIPPED', 'reason': 'DRY_RUN_LIMITS', 'cleanup_reason': reason})
        elif code == 0 and verdict.get('status') == 'NOISE':
            self.say(f'MEASUREMENT_NOISE: {verdict.get("classes")}: the measurement is skipped, not passed')
            end.update(code=EXIT_SKIPPED, data={'result': 'SKIPPED', 'reason': 'MEASUREMENT_NOISE',
                                                'cleanup_reason': reason})
        else:
            end.update(code=code, data={'result': 'DONE' if not trigger else 'FAIL', 'reason': reason})
        return end['code']

    def work_deadline(self):
        """Read the guardian's durable acknowledgement before comparing the work deadline (ADR-042 406)."""
        try:
            ack = json.loads((self.state / 'teardown-ack.json').read_text())
            g = ack['guardian']
            if (g['pid'], g['start']) == (self.guardian['pid'], self.guardian['start']) \
                    and ack['exec_id'] == self.exec_id \
                    and not Deadline(self.deadlines['work_mono']).reached(ack['teardown_started_mono']) \
                    and ack['segment_deadline_mono'] == self.deadlines['segment_deadline_mono']:
                self.rec['teardown_ack'] = ack
                return ack['segment_deadline_mono']
        except (OSError, ValueError, KeyError, TypeError):
            pass
        return self.deadlines['work_mono']

    def guardian_cleanup(self, reason: str) -> dict | None:
        """The guardian's cleanup reply with a successful proof, or None when this wrapper must clean up itself: the
        guardian died, or the cleanup deadline passed without a proof."""
        t0, reported = time.monotonic(), [None]

        def unproven(n: int) -> None:  # M4T03A-400: every wait of proof_s without the proof is recorded and reported
            since = round(time.monotonic() - t0, 3)
            self.record(append_jsonl, 'wrapper-guardian-unproven.jsonl', {'wait': n, 'since_request_s': since, **now()})
            if reported[0] is None or Deadline(reported[0] + REPORT_EVERY).reached():
                reported[0] = time.monotonic()
                self.say(f'the guardian\'s cleanup is still unproven after {round(since)} s: both locks stay held '
                         f'(records: {self.out})')
        cleanup = Deadline(self.deadlines['cleanup_mono'])
        while self.guardian_alive():
            if cleanup.reached():
                self.say('the cleanup deadline passed without the guardian\'s proof: cleaning up here')
                return None
            try:
                # M4T03R23-100 pattern a: the wait is clamped to the cleanup deadline, and a proof received after it
                # is not the guardian's proof within it (this wrapper cleans up itself; the guardian's stays recorded).
                done = client.request(self.sock, {'op': 'cleanup', 'reason': reason}, timeout=cleanup.remaining(),
                                      wait=self.deadlines['proof_s'], on_wait=unproven)
            except client.GuardianError as exc:
                self.rec.setdefault('cleanup_errors', []).append({'error': str(exc), **now()})
                cleanup.sleep(0.5)
                continue
            if cleanup.expired():
                self.rec.setdefault('cleanup_errors', []).append({'late_reply': {k: done.get(k) for k in ('ok', 'error')},
                                                                  **now()})
                self.say('the guardian\'s proof came after the cleanup deadline: cleaning up here')
                return None
            if (done.get('proof') or {}).get('ok'):
                return done
            self.rec.setdefault('cleanup_errors', []).append({'reply': {k: done.get(k) for k in ('ok', 'error')}, **now()})
            time.sleep(0.5)
        self.say('the guardian is gone: cleaning up here')
        return None

    def record(self, write, name: str, data) -> None:
        """A failed-pass record under --out (M4T03A-401): a write that fails (disk full, EIO) is reported on stderr and
        never raised, so the cleanup keeps retrying with both locks held."""
        try:
            write(self.out / name, data)
        except Exception as exc:  # noqa: BLE001 -- a record that cannot be written never ends the cleanup
            try:
                self.say(f'could not record {name} under {self.out}: {type(exc).__name__}: {exc}; the cleanup goes on')
            except Exception:  # noqa: BLE001
                pass

    def restored_manifest(self) -> lifecycle.Manifest:
        """The guardian's persisted manifest plus this wrapper's own work scope and child, should they be missing."""
        # DC-PK1-LIFE N1 (PK1-R-205): presence is decided by the read itself (FileNotFoundError: the guardian persisted
        # none); a read that failed or a manifest that does not parse raises, a failed pass the next one retries, never
        # an empty manifest proven clean. Manifest.restore validates every row before it holds one.
        try:
            text = (self.state / 'manifest.json').read_text()
        except FileNotFoundError:
            text = None
        described = {} if text is None else json.loads(text).get('manifest') or {}
        m = lifecycle.Manifest.restore(self.real_env, described)
        work = self.rec.get('work_scope') or {}
        if work.get('cgroup') and not any(sc['name'] == work['unit'] and sc.get('cgroup') for sc in m.scopes):
            m.scopes.append({'name': work['unit'], 'cgroup': work['cgroup'], 'dev': work['dev'], 'ino': work['ino'],
                             'role': 'work', 'phase': None})
        if self.rec['workload'].get('start') and not any(p['pid'] == self.child.pid for p in m.processes):
            # DC-LOW24-CLEANUP-3 E3 (fix 5c): a child whose identity read fails stays registered UNCHECKED (no pidfd,
            # never counted ended, its fault in its ledger); the other objects still get their cleanup.
            # Lead ruling Q-N1b: the row claims the cgroup Run.run read after the child's pidfd (pid, start AND cgroup).
            m.processes.append(lifecycle.reheld({'pid': self.child.pid, 'start': self.rec['workload']['start'],
                                                 'role': 'workload', 'cgroup': self.rec['workload'].get('cgroup') or None},
                                                'restored_manifest'))
        return m

    def own_cleanup(self, reason: str) -> dict:
        """The same cleanup as the guardian's, from its persisted manifest plus this wrapper's own child, repeated until
        it is proven (the locks stay held until then). A pass that raises (EMFILE, say) is a failed pass, recorded like
        any other; every failed pass is appended to wrapper-cleanup-overdue.jsonl and reported on stderr periodically.

        DC-PK1-LIFE P4 (PK1-R-308, deep.log 21): ONE Exit; the restored manifest is its hold from its restore on (its
        holder cleared before each release), so an error that leaves the cleanup between passes releases its pidfds,
        each in its own boundary, and says what failed; the error is raised as it came."""
        with lifecycle.Exit('Run.own_cleanup', self.say, reraise=True) as ex:
            held: dict = {'m': None}
            ex.terminal(lambda ex: self.say(f'FAIL: the wrapper cleanup was left: {ex.problems()}') if ex.entries
                        else None)

            def release(_held):
                m, held['m'] = held['m'], None  # M3: the holder cleared before its release
                return m.close() if m is not None else None
            ex.hold(held, release, 'a pidfd of the restored manifest not released', 'pidfd close')
            return self._own_cleanup(reason, held)

    def _own_cleanup(self, reason: str, held: dict) -> dict:
        trigger = {'reason': reason, 'by': 'wrapper', 'guardian_alive': self.guardian_alive(), **now()}
        barrier = self.a.barrier
        if barrier:  # fixture seam only, as in the guardian
            cleanup = Deadline(self.deadlines['cleanup_mono'])
            while not Path(barrier).exists() and not cleanup.reached():
                cleanup.sleep(0.05)
        m, failed, passes, reported = None, None, 0, None
        while True:
            passes += 1
            try:
                if m is None:
                    m = held['m'] = self.restored_manifest()
                result = m.cleanup(time.monotonic() + self.deadlines['proof_s'])
            except Exception as exc:  # noqa: BLE001 -- any failure of a pass keeps the locks and is retried
                result = {'ok': False, 'problems': [f'the cleanup pass raised {type(exc).__name__}: {exc}'], 'steps': {}}
            if result['ok']:
                break
            if m is not None and any(p.get('unchecked') for p in getattr(m, 'processes', ())):
                # E3 (fix 5c): an unchecked process is checked again by the next pass's restore, as a restore that
                # raised was: the passes go on from a fresh manifest until each process is held or gone. Every pidfd of
                # this one is released; a close that failed is in this pass's record (R-650).
                held['m'] = None
                result['problems'].extend(f'{fault.what}: {fault.render()}' for fault in m.close())
                m = None
            if failed is None:
                failed = result
                self.record(write_json, 'wrapper-cleanup-failed.json', dict(result, trigger=trigger))
            self.record(append_jsonl, 'wrapper-cleanup-overdue.jsonl', {'pass': passes, 'problems': result['problems'],
                                                                       'since_trigger_s': round(time.monotonic() - trigger['mono'], 3),
                                                                       **now()})
            if reported is None or Deadline(reported + REPORT_EVERY).reached():
                reported = time.monotonic()
                self.say(f'cleanup still unproven after {passes} pass(es), {round(reported - trigger["mono"])} s: both '
                         f'locks stay held; {result["problems"][:3]} (records: {self.out})')
            time.sleep(0.5)
        held['m'] = None
        manifest, released = m.describe(), m.close()
        result.update(trigger=trigger, finished=now(), proof_s=round(time.monotonic() - trigger['mono'], 3),
                      manifest=manifest, passes_failed=passes - 1)
        if released:  # after the proof: recorded, nothing depends on it (R-650)
            result['not_released'] = [f'{fault.what}: {fault.render()}' for fault in released]
        write_json(self.out / 'wrapper-cleanup.json', result)
        return result

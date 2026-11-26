"""The exclusive measurement wrapper (CR-028 §5.1 测量排他, C1; inventory §2.1 D-a..D-g).

Outside run_check: takes the development test slot exclusively, then the D4 measurement lock, both within 30 s
(else MEASUREMENT_BUSY, exit 78, nothing started); checks the frozen phase limits when formal (C5); starts the guardian
as a transient service of the real user manager and hands it both lock descriptors (SCM_RIGHTS); runs the workload
(normally `python3 tools/run_check.py --check-id integration ...`, unchanged and slot-free per BT-03) in a session of its
own with HOH_M4_LOCKS/HOH_M4_GUARDIAN set; forwards a cancel to the workload's group; asks the guardian for the one
cleanup and its proof; and only then closes its own copies of the descriptors. Every record goes to --out.
"""
from __future__ import annotations
import os, secrets, signal, subprocess, sys, time
from pathlib import Path
import client, locks, phases
from proc import identity, now, write_json

PKG = Path(__file__).resolve().parent
WORK_S = 3000.0
CLEANUP_S = 3300.0
PROOF_S = 30.0
CANCEL_GRACE = 10.0
EXIT_SKIPPED = 78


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


def start_guardian(exec_id: str, state: Path, sock: Path, real_env: dict) -> dict:
    unit = f'hoh-m4-guardian-{exec_id}.service'
    state.mkdir(parents=True, exist_ok=True)
    argv = ['systemd-run', '--user', '--quiet', '--collect', f'--unit={unit}', '-p', 'RuntimeMaxSec=3600',
            '-p', f'StandardOutput=append:{state}/guardian.out', '-p', f'StandardError=append:{state}/guardian.out',
            f'--setenv=XDG_RUNTIME_DIR={real_env["XDG_RUNTIME_DIR"]}', '--setenv=PYTHONDONTWRITEBYTECODE=1',
            '--', sys.executable, str(PKG), 'guardian', '--state', str(state), '--socket', str(sock)]
    r = subprocess.run(argv, env=real_env, capture_output=True, text=True, timeout=30)
    if r.returncode != 0:
        raise client.GuardianError(f'systemd-run of {unit} failed ({r.returncode}): {r.stderr.strip()}')
    end = time.monotonic() + 10
    while not sock.exists():
        if time.monotonic() > end:
            raise client.GuardianError(f'{unit} did not open {sock}')
        time.sleep(0.05)
    show = subprocess.run(['systemctl', '--user', 'show', unit, '-p', 'MainPID,ControlGroup,InvocationID,ActiveState,RuntimeMaxUSec'],
                          env=real_env, capture_output=True, text=True, timeout=15).stdout
    props = dict(line.split('=', 1) for line in show.splitlines() if '=' in line)
    return {'unit': unit, 'argv': argv, 'show': props}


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
    if ls.gate and (a.barrier or a.work_s or a.cleanup_s):
        say('--barrier, --work-s and --cleanup-s are fixture seams; the machine locks keep the production limits')
        return 64
    try:
        cap = locks.wait_cap(ls, a.wait_cap)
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
        fac = locks.check_facility(ls)
    except locks.FacilityError as exc:
        say(f'FAIL: measurement facility: {exc}')
        return finish(1, result='FAIL', reason='MEASUREMENT_FACILITY', detail=str(exc))
    rec['facility'] = fac
    if not fac['registered']:
        say(f'FAIL: {fac["note"]}: no measurement can run here')
        return finish(1, result='FAIL', reason='MEASUREMENT_FACILITY_MISSING')
    try:
        held = locks.acquire_exclusive(ls, cap, expect=fac['lock'])
    except locks.Busy as busy:
        waited = round(sum(r['waited_s'] for r in busy.records), 3)
        say(f'MEASUREMENT_BUSY: the two locks were not free within {cap} s (waited {waited} s); nothing started')
        write_json(out / 'busy.json', {'reason': 'MEASUREMENT_BUSY', 'admission': busy.records, 'waited_s': waited,
                                       'load_started': 0})
        return finish(EXIT_SKIPPED, result='SKIPPED', reason='MEASUREMENT_BUSY', admission=busy.records,
                      waited_s=waited, load_started=0)
    rec['admission'] = held.records
    if a.formal:
        try:
            rec['phase_limits'] = phases.load_limits(Path(a.environment))
        except phases.LimitsError as exc:
            say(f'FAIL: {exc}')
            rec['released'] = held.close()
            return finish(1, result='FAIL', reason='PHASE_LIMITS', detail=str(exc))
    real_env = real_manager_env()
    sock = socket_path(exec_id, real_env, out)
    state = out / 'guardian'
    deadlines = {'work_mono': t_start + (a.work_s or WORK_S), 'cleanup_mono': t_start + (a.cleanup_s or CLEANUP_S),
                 'proof_s': PROOF_S}
    try:
        rec['guardian'] = start_guardian(exec_id, state, sock, real_env)
        hello = {'op': 'hello', 'exec_id': exec_id, 'runner': {'pid': os.getpid(), 'start': rec['wrapper']['start']},
                 'locks': {r['lock']: {'path': r['path'], 'dev': r['dev'], 'ino': r['ino']} for r in held.records},
                 'deadlines': deadlines, 'fixture': not ls.gate, 'barrier': a.barrier, 'cpus': a.cpus,
                 'declared_cgroups': a.declared_cgroup or [], 'real_env': {k: real_env[k] for k in ('XDG_RUNTIME_DIR', 'PATH', 'HOME') if k in real_env}}
        reply = client.request(sock, hello, fds=[held.slot_fd, held.measure_fd])
        if not reply.get('ok'):
            raise client.GuardianError(reply.get('error'))
        rec['guardian']['identity'] = reply['guardian']
    except (client.GuardianError, OSError, subprocess.SubprocessError) as exc:
        say(f'FAIL: guardian: {exc}')
        rec['released'] = held.close()
        return finish(1, result='FAIL', reason='GUARDIAN', detail=str(exc))
    g = reply['guardian']
    env = dict(os.environ, HOH_M4_EXEC_ID=exec_id, HOH_M4_GUARDIAN=str(sock), HOH_M4_OUT=str(out),
               HOH_M4_LOCKS=locks.export_context(ls, held, exec_id, guardian={'pid': g['pid'], 'start': g['start']}))
    stop = {'signal': None, 'at': None}
    child = subprocess.Popen(argv, env=env, start_new_session=True)
    try:
        rec['workload'] = identity(child.pid)
    except (OSError, IndexError):
        rec['workload'] = {'pid': child.pid, 'start': ''}
    try:
        client.request(sock, {'op': 'register', 'item': {'kind': 'process', 'pid': child.pid,
                                                         'start': rec['workload'].get('start', ''), 'role': 'workload'}})
    except client.GuardianError as exc:
        say(f'warning: workload not registered: {exc}')

    def cancel(sig, _frame):
        if stop['signal'] is None:
            stop.update(signal=sig, at=time.monotonic())
        try:
            os.killpg(child.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
    for s in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(s, cancel)
    rc = None
    while rc is None:
        try:
            rc = child.wait(timeout=0.2)
        except subprocess.TimeoutExpired:
            if stop['at'] is not None and time.monotonic() - stop['at'] > CANCEL_GRACE:
                try:
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
    rec['workload'].update(exit=rc, ended=now(), cancelled_by=stop['signal'])
    reason = 'cancel' if stop['signal'] else ('normal' if rc == 0 else 'workload_failed')
    try:
        done = client.request(sock, {'op': 'cleanup', 'reason': reason},
                              timeout=max(30.0, deadlines['cleanup_mono'] - time.monotonic() + 30))
    except client.GuardianError as exc:
        done = {'ok': False, 'error': str(exc)}
    rec['cleanup'] = {k: done.get(k) for k in ('ok', 'error', 'timeouts', 'verdict')}
    proof = done.get('proof') or {}
    rec['released'] = held.close()
    rec['proof_ok'] = bool(proof.get('ok'))
    code = rc if rc >= 0 else 128 - rc
    if not proof.get('ok'):
        say(f'FAIL: no cleanup proof: {proof.get("problems") or done.get("error")}')
        code = 1
    if done.get('timeouts'):
        code = code or 1
    return finish(code, result='DONE', reason=reason)

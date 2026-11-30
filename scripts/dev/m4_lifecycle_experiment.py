#!/usr/bin/env python3
"""M4-T03 lifecycle delivery experiment (CR-028 §5.1 检查进程生命周期; M4A-1502: infrastructure delivery evidence,
never TEST-064-01 gate evidence). Development tool, not part of the product or of any check.

ADR-042 decision 10 (R2): the same facilities as the measure phase. The phase command is scripts/dev/
m4_lifecycle_driver.py: the release hoh (--hoh), the private manager and the common slice (scripts/product/m4measure
private.py), the scope path's systemd-run forwarder and the product preparation chain (setup.py, steps 1-13, no SQL
seed), so the fixture Attempt runs with a setsid descendant in its Attempt cgroup inside the envelope.

For each launch path (service: the installed hoh and its hoh-host@ unit; scope: the uninstalled release hoh through
client::delegated_scope) and each ending of decision 10's table (normal, fail, timeout = the phase limit, cancel =
SIGTERM to the runner, drvkill = SIGKILL to the driver process only, by its recorded identity, sigkill = SIGKILL to
the runner (the wrapper) only, setsid = an unregistered setsid child and SIGKILL to the runner, gkill = SIGKILL to the
guardian service only, forkexit = the driver leaves an unregistered forked child and ends normally, dkill = SIGKILL
to both the runner and the guardian, the work scope bounded to DKILL_BOUND s), it runs the measurement wrapper
(`m4measure exclusive`, on a fixture lock pair: the experiment is about lifecycle, not about the machine locks)
around `m4measure phase measure -- <the driver>`, and then checks from outside: the cleanup proof (the guardian's;
the wrapper's own after gkill) by lifecycle_checks' interval criteria from the ending (normal/fail/forkexit: the
phase command's end; timeout: the moment the limit was reached; the others: the signal) and from the trigger, the
outer scope's, the phase scope's and the work scope's cgroups gone, every registered (and the unregistered) process
ended, the test root removed and no unit of this execution left in the real manager. After a double death (dkill)
there is no proof: it checks that no cleanup record appears, the lock files are free, and the scopes' bounds end the
whole tree in time; the test root and the socket are left by design, recorded, then removed by the experiment. The
experiment signals nothing but the runner, the driver or the guardian it is told to end. rc_timeout, rc_cancel and
rcgkill (rows 4, 5 and 10, M4T03R23-103) run tools/run_check.py as the wrapper's workload with an experiment-only frozen
candidate: a temporary git repository of its own (run_check.py, candidate.py and common.py copied byte for byte from
this checkout, the check-plan schema) whose own one-check test plan runs the driver's phase command; never the real
candidate or tests/check-plan.json. rc_timeout: run_check's --timeout (RC_TIMEOUT) ends its command's process group, the
ending is the driver's receipt of that SIGTERM; rc_cancel: SIGTERM to run_check alone, by its recorded identity through a
pidfd; rcgkill: killpg(pgid(run_check), SIGKILL), the pgid read before the signal with its member list (refused unless
run_check leads the group and neither this experiment nor the wrapper is in it). A row is NOT_RUN only when it did not run.
normal_delayed (not one of the 2x13) is the expected-failure negative: it passes only when exactly
proof_within_30s_of_ending fails. Each cell records the real manager's units and the `__host` processes before and
after it (observations: other sessions' units and hosts are not this experiment's).

Usage (run under the development test slot): flock <the test slot> \
  python3 scripts/dev/m4_lifecycle_experiment.py --hoh <target/release/hoh> --m4-measure <target/release/examples/
  m4_measure> --helper <the release helper> --out <fresh dir> --root-parent <a directory on the project disk>
"""
from __future__ import annotations
import argparse, json, os, shutil, signal, subprocess, sys, tempfile, time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PKG = ROOT / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
import deadline  # noqa: E402
import owned  # noqa: E402
from deadline import Deadline, ordered, within  # noqa: E402
from owned import Owned  # noqa: E402
PATHS = ('service', 'scope')
# ADR-042 decision 10's thirteen rows, in its order. rc_timeout, rc_cancel and rcgkill run tools/run_check.py with an
# experiment-only frozen candidate as the wrapper's workload (frozen_candidate below).
ROWS = ('normal', 'fail', 'timeout', 'rc_timeout', 'rc_cancel', 'cancel', 'drvkill', 'sigkill', 'setsid', 'rcgkill',
        'gkill', 'forkexit', 'dkill')
RUN_CHECK_ROWS = ('rc_timeout', 'rc_cancel', 'rcgkill')
MODES = ROWS
RC_TIMEOUT = 90  # rc_timeout's run_check --timeout: after the driver's ready (about 15-40 s), long before the phase limit
CHECK_ID = 'lifecycle'
RC_TOOLS = ('tools/run_check.py', 'tools/candidate.py', 'tools/common.py', 'contracts/check-plan.schema.json')
DELAYED = 'normal_delayed'  # the expected-failure negative, outside the 2x13
DRIVER = ROOT / 'scripts/dev/m4_lifecycle_driver.py'
SETUP_LIMIT = 240
TIMEOUT_LIMIT = 150
DKILL_BOUND = 180  # dkill's work scope bound (--scope-max-s): every scope of the run must end by it (DC-M4T03B 4)


def alive(pid: int, start: str) -> bool:
    try:
        return Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()[19] == start
    except (OSError, IndexError):
        return False


PROOF_BOUND = 30
GIT_S = 60            # one git command of the experiment candidate's temporary repository
FREEZE_S = 120        # its `candidate.py freeze`
SHOW_S = 30           # one `systemctl --user list-units` of the real manager
KILL_S = 15           # `systemctl --user kill` of the guardian unit (gkill, dkill)
WRAPPER_EXIT_S = 120  # the wrapper's end after the phase limit
RECORDS_S = 60        # the cleanup record after the wrapper's end
CLEANUP_CMD_S = 60    # one removal command of a root this experiment made (dkill leaves it by design)


def phase_argv(limit: int) -> list:
    limits = {'debug_integration': 1, 'release_build': 1, 'fixture_verify': 1, 'backfill': 1, 'measure': limit}
    return [sys.executable, str(PKG), 'phase', 'measure', '--dry-run-limits', json.dumps(limits), '--',
            sys.executable, str(DRIVER)]


def sha256(path: Path) -> str:
    import hashlib
    return hashlib.sha256(path.read_bytes()).hexdigest()


def frozen_candidate(parent: Path) -> dict:
    """The experiment-only frozen candidate of rows 4, 5 and 10 (M4T03R23-103): a temporary git repository of its own
    under `parent`, never the real candidate or tests/check-plan.json. run_check.py, candidate.py and common.py are
    copied byte for byte from this checkout (their sha256 recorded and compared); its own test plan has one check,
    CHECK_ID, whose argv is the driver's phase command (the same as the other rows' workload). Frozen with its own
    tools/candidate.py; run_check verifies it before and after the command, as it would any candidate."""
    root = Path(tempfile.mkdtemp(prefix='m4t03-lifecycle-rccand-', dir=parent))
    for rel in RC_TOOLS:
        (root / rel).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / rel, root / rel)
    (root / '.gitignore').write_text('.hoh-dev/\n__pycache__/\n')
    plan = {'schema_version': '1.0', 'plan_id': 'm4t03-lifecycle-experiment',
            'description': 'Experiment only (ADR-042 decision 10 rows 4, 5, 10): never acceptance evidence.',
            'checks': {CHECK_ID: {'mode': 'product', 'argv': phase_argv(SETUP_LIMIT + 600), 'timeout_seconds': 1800,
                                  'description': 'the lifecycle driver phase command under the measurement wrapper'}}}
    (root / 'plan.json').write_text(json.dumps(plan, indent=2) + '\n')
    (root / 'spec.json').write_text(json.dumps({'experiment': 'M4-T03 lifecycle rows 4, 5, 10; not a spec'}) + '\n')
    (root / 'environment.json').write_text(json.dumps({'experiment': True}) + '\n')
    git = ['git', '-c', 'user.name=m4-lifecycle-experiment', '-c', 'user.email=experiment@localhost',
           '-c', 'core.hooksPath=/dev/null', '-c', 'commit.gpgsign=false']
    for args in (['init', '-q'], ['add', '-A'], ['commit', '-q', '-m', 'experiment-only candidate']):
        owned.run([*git, *args], cwd=root, check=True, capture_output=True, text=True, timeout=GIT_S)
    manifest = root / '.hoh-dev/candidate.json'
    r = owned.run([sys.executable, str(root / 'tools/candidate.py'), 'freeze', '--spec', str(root / 'spec.json'),
                   '--environment', str(root / 'environment.json'), '--test-plan', str(root / 'plan.json'),
                   '--out', str(manifest)], cwd=root, capture_output=True, text=True,
                  env=dict(os.environ, PYTHONDONTWRITEBYTECODE='1'), timeout=FREEZE_S)
    if r.returncode != 0:
        raise RuntimeError(f'freezing the experiment candidate failed: {r.stderr}')
    return {'root': str(root), 'candidate_file': str(manifest), 'candidate': json.loads(manifest.read_text()),
            'plan': plan, 'tools': {rel: {'copied': sha256(root / rel), 'checkout': sha256(ROOT / rel)} for rel in RC_TOOLS}}


def group_members(pgid: int) -> list:
    """Every process whose process group is `pgid`: pid, start time and argv, read from /proc."""
    out = []
    for d in Path('/proc').iterdir():
        if not d.name.isdigit():
            continue
        try:
            fields = (d / 'stat').read_text().rsplit(')', 1)[1].split()
            if int(fields[2]) == pgid:
                out.append({'pid': int(d.name), 'start': fields[19],
                            'argv': (d / 'cmdline').read_bytes().decode(errors='replace').split('\0')[:8]})
        except (OSError, IndexError, ValueError):
            pass
    return out


def lifecycle_checks(ending_mono, trigger_mono, proof_mono, bound: float = PROOF_BOUND) -> dict:
    """ADR-042 decision 10 interval criteria of rows 1-12 (M4T03R-501), all CLOCK_MONOTONIC of one boot:
    0 <= proof - ending <= 30 (proof_within_30s_of_ending), and ending <= trigger with 0 <= proof - trigger <= 30
    (proof_within_30s_of_trigger). Any negative difference is LIFECYCLE_ORDER, never clamped to zero; an endpoint
    that was not measured is LIFECYCLE_UNMEASURED. The wrapper's exit is no endpoint (it waits for the proof)."""
    if None in (ending_mono, trigger_mono, proof_mono):
        checks = {'proof_within_30s_of_ending': False, 'proof_within_30s_of_trigger': False}
        return {'status': 'FAIL', 'reason': 'LIFECYCLE_UNMEASURED', 'checks': checks, 'failed': list(checks),
                'differences': {}}
    d_end, d_trig, d_order = proof_mono - ending_mono, proof_mono - trigger_mono, trigger_mono - ending_mono
    checks = {'proof_within_30s_of_ending': ordered(ending_mono, proof_mono) and within(ending_mono, proof_mono, bound),
              'proof_within_30s_of_trigger': ordered(ending_mono, trigger_mono) and ordered(trigger_mono, proof_mono)
              and within(trigger_mono, proof_mono, bound)}
    failed = [k for k, v in checks.items() if not v]
    order = not (ordered(ending_mono, proof_mono) and ordered(trigger_mono, proof_mono)
                 and ordered(ending_mono, trigger_mono))
    return {'status': 'FAIL' if failed else 'PASS', 'reason': 'LIFECYCLE_ORDER' if order else ('LIFECYCLE_BOUND' if failed else None),
            'checks': checks, 'failed': failed,
            'differences': {'proof_minus_ending_s': round(d_end, 6), 'proof_minus_trigger_s': round(d_trig, 6),
                            'trigger_minus_ending_s': round(d_order, 6)}}


def delayed_negative(intervals: dict, other_checks: dict) -> bool:
    """normal_delayed (decision 10): the expected failure holds only when the cell FAILS on exactly
    proof_within_30s_of_ending (cleanup itself ran and proved); a PASS, an order failure or any other failing check
    means the negative did not show what it is for."""
    return intervals['status'] == 'FAIL' and intervals['reason'] == 'LIFECYCLE_BOUND' \
        and intervals['failed'] == ['proof_within_30s_of_ending'] and all(other_checks.values())


def free(path: Path) -> bool:
    import fcntl
    fd = os.open(path, os.O_RDONLY)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return True
    except BlockingIOError:
        return False
    finally:
        os.close(fd)


def units(exec_id: str) -> list[str]:
    r = owned.run(['systemctl', '--user', 'list-units', '--all', '--plain', '--no-legend', f'*{exec_id}*'],
                  capture_output=True, text=True, timeout=SHOW_S)
    return [line.split()[0] for line in r.stdout.splitlines() if line.strip()]


def real_state() -> dict:
    """The real manager's units and every process whose argv has `__host` (pid, start time): recorded before and
    after each cell (decision 10). Other sessions on a shared machine run hosts and units of their own, so these are
    observations, not assertions."""
    r = owned.run(['systemctl', '--user', 'list-units', '--all', '--plain', '--no-legend'], capture_output=True,
                  text=True, timeout=SHOW_S)
    units = {}
    for line in r.stdout.splitlines():
        f = line.split()
        if len(f) >= 4:
            units[f[0]] = f[2]
    hosts = []
    for d in Path('/proc').iterdir():
        if d.name.isdigit():
            try:
                if b'__host' in (d / 'cmdline').read_bytes().split(b'\0'):
                    hosts.append([int(d.name), (d / 'stat').read_text().rsplit(')', 1)[1].split()[19]])
            except OSError:
                pass
    return {'units': units, 'hosts': hosts}


def signal_run_check(mode: str, wrapper_out: Path, wrapper_pid: int, out: Path) -> dict:
    """Rows 5 and 10 (M4T03R23-103): the exact victim, read before the signal from the wrapper's record of its workload
    (run_check's pid and start time). rc_cancel: SIGTERM to run_check alone through a pidfd. rcgkill:
    killpg(pgid(run_check), SIGKILL), the pgid and its member list read before the signal while run_check, its leader,
    is held alive by the pidfd (so the pgid cannot be reused); refused, and nothing signalled, unless run_check leads its
    group and neither this experiment nor the wrapper is a member."""
    rec: dict = {'mode': mode, 'signalled': False}
    try:
        work = json.loads((wrapper_out / 'wrapper.json').read_text())['workload']
        pid, start = int(work['pid']), str(work['start'])
        fd = os.pidfd_open(pid)
    except (OSError, ValueError, KeyError, TypeError) as exc:
        rec['refused'] = f'run_check not read or not alive: {type(exc).__name__}: {exc}'
        (out / f'{mode}.json').write_text(json.dumps(rec, indent=2) + '\n')
        return rec
    rec['run_check'] = {'pid': pid, 'start': start}
    try:
        if not alive(pid, start):
            rec['refused'] = 'the pid is no longer the recorded run_check'
        elif mode == 'rc_cancel':
            rec.update(signal='SIGTERM', signal_mono=time.monotonic())
            signal.pidfd_send_signal(fd, signal.SIGTERM)
            rec['signalled'] = True
        else:
            pgid = os.getpgid(pid)
            members = group_members(pgid)
            rec.update(pgid=pgid, members=members, own_pgid=os.getpgid(0), wrapper_pid=wrapper_pid)
            if pgid != pid or {os.getpid(), wrapper_pid} & {m['pid'] for m in members} or os.getpgid(0) == pgid:
                rec['refused'] = 'run_check does not lead its own group, or the group holds this experiment or the wrapper'
            elif not alive(pid, start):
                rec['refused'] = 'run_check ended while its group was read'
            else:
                rec.update(signal='SIGKILL', signal_mono=time.monotonic())
                os.killpg(pgid, signal.SIGKILL)
                rec['signalled'] = True
    finally:
        os.close(fd)
    (out / f'{mode}.json').write_text(json.dumps(rec, indent=2) + '\n')
    return rec


def case(release: dict, path: str, mode: str, out: Path, root_parent: Path, rc_cand: dict | None = None) -> dict:
    out = Path(out).resolve()
    out.mkdir(parents=True)
    locks = out / 'locks'
    sys.path.insert(0, str(PKG))
    import locks as lk
    lk.fixture_init(lk.LockSet.fixture(locks))
    limit = TIMEOUT_LIMIT if mode == 'timeout' else SETUP_LIMIT + 600
    driver_mode = {'normal': 'normal', DELAYED: 'normal', 'fail': 'fail', 'forkexit': 'forkexit',
                   'setsid': 'setsid'}.get(mode, 'hang')
    exec_id = time.strftime('%Y%m%dT%H%M%S', time.gmtime()) + f'-{path[:2]}{mode[:2]}'
    wrapper_out = out / 'wrapper'
    env = dict(os.environ, M4_ROOT_PARENT=str(root_parent), M4_DRIVER_PATH=path, M4_DRIVER_MODE=driver_mode, M4_DRIVER_OUT=str(out / 'driver'),
               M4_HOH=str(release['hoh']), M4_MEASURE=str(release['m4_measure']), M4_HELPER=str(release['helper']),
               PYTHONDONTWRITEBYTECODE='1')
    bound = ['--scope-max-s', str(DKILL_BOUND)] if mode == 'dkill' else []
    argv = [sys.executable, str(PKG), 'exclusive', '--fixture-locks', str(locks), '--wait-cap', '5', '--exec-id', exec_id,
            '--out', str(wrapper_out), *bound, '--']
    command = phase_argv(limit)
    rc_out = None
    if mode in RUN_CHECK_ROWS:
        # Rows 4, 5, 10: the workload is run_check with the experiment-only frozen candidate; its one check is the same
        # phase command (M4T03R23-103).
        rc_out = Path(rc_cand['root']) / '.hoh-dev/evidence' / f'{path}-{mode}'
        command = [sys.executable, str(Path(rc_cand['root']) / 'tools/run_check.py'), '--check-id', CHECK_ID,
                   '--candidate-file', rc_cand['candidate_file'], '--out', str(rc_out),
                   *(['--timeout', str(RC_TIMEOUT)] if mode == 'rc_timeout' else [])]
    # normal_delayed: the phase command ends at E, the workload about E+40, so the cleanup is triggered only then.
    argv += (['sh', '-c', '"$@"; rc=$?; sleep 40; exit $rc', 'sh', *command] if mode == DELAYED else command)
    before = real_state()
    t0 = time.monotonic()
    victim = None
    setup = Deadline.after(SETUP_LIMIT, t0)
    # DC-R23b item 2: the wrapper is this cell's from before its start; any early end of the cell stops and waits for it.
    with open(out / 'wrapper.stdout', 'wb') as so, open(out / 'wrapper.stderr', 'wb') as se, \
            Owned(f'cell-{mode}') as cell_owner:
        p = cell_owner.popen(argv, env=env, stdout=so, stderr=se, start_new_session=True)
        ready = out / 'driver/ready'
        while not ready.exists() and p.poll() is None and not setup.reached():
            setup.sleep(0.2)
        ready_seen = deadline.now() if ready.exists() else None
        # M4T03R23-100 pattern a: a ready first seen after SETUP_LIMIT is not ready within it.
        got_ready = setup.accept(ready_seen)
        identities = json.loads((out / 'driver/identities.json').read_text()) if got_ready else None
        ended_at = None
        if got_ready and mode in ('rc_cancel', 'rcgkill'):
            victim = signal_run_check(mode, wrapper_out, p.pid, out)
            ended_at = victim.get('signal_mono')
        elif got_ready and mode == 'cancel':
            ended_at = time.monotonic()
            p.send_signal(signal.SIGTERM)
        elif got_ready and mode in ('sigkill', 'setsid'):
            ended_at = time.monotonic()
            p.send_signal(signal.SIGKILL)  # the wrapper only: an unreaped child of this script, nothing else
        elif got_ready and mode == 'dkill':  # the guardian and the wrapper: nobody is left to clean up
            ended_at = time.monotonic()
            k = owned.run(['systemctl', '--user', 'kill', '-s', 'KILL', f'hoh-m4-guardian-{exec_id}.service'],
                          capture_output=True, text=True, timeout=KILL_S)
            p.send_signal(signal.SIGKILL)
            victim = {'guardian_kill_exit': k.returncode, 'stderr': k.stderr}
            (out / 'dkill.json').write_text(json.dumps(victim) + '\n')
        elif got_ready and mode == 'drvkill':  # only the driver process, by its recorded identity, through a pidfd
            drv = identities['driver']
            fd = os.pidfd_open(drv['pid'])
            try:
                if not alive(drv['pid'], drv['start']):
                    raise RuntimeError(f'the driver {drv} is not the recorded process')
                ended_at = time.monotonic()
                signal.pidfd_send_signal(fd, signal.SIGKILL)
            finally:
                os.close(fd)
            (out / 'drvkill.json').write_text(json.dumps({'victim': drv, 'signal_mono': ended_at}) + '\n')
        elif got_ready and mode == 'gkill':
            ended_at = time.monotonic()
            k = owned.run(['systemctl', '--user', 'kill', '-s', 'KILL', f'hoh-m4-guardian-{exec_id}.service'],
                          capture_output=True, text=True, timeout=KILL_S)
            victim = {'guardian_kill_exit': k.returncode, 'stderr': k.stderr}
            (out / 'gkill.json').write_text(json.dumps(victim) + '\n')
        elif not got_ready and p.poll() is None:
            p.send_signal(signal.SIGTERM)
        try:
            rc = p.wait(timeout=Deadline.after(limit + WRAPPER_EXIT_S).remaining())
        except subprocess.TimeoutExpired:
            p.kill()
            rc = p.wait()
        wrapper_exit_mono = time.monotonic()  # an observation only, never an interval's endpoint (decision 10)
    released = wrapper_out / 'guardian/released.json'
    own = wrapper_out / 'wrapper-cleanup.json'
    records = Deadline.after(RECORDS_S)
    while mode != 'dkill' and not (released.exists() or own.exists()) and not records.reached():
        records.sleep(0.2)
    cleanup_path = own if own.exists() else wrapper_out / 'guardian/cleanup.json'
    cleanup = json.loads(cleanup_path.read_text()) if cleanup_path.exists() else {}
    wrapper_rec = json.loads((wrapper_out / 'wrapper.json').read_text()) if (wrapper_out / 'wrapper.json').exists() else {}
    manifest = json.loads((wrapper_out / 'guardian/manifest.json').read_text()) if (wrapper_out / 'guardian/manifest.json').exists() else {}
    man = cleanup.get('manifest') or manifest.get('manifest') or {}
    scope = next((x for x in man.get('scopes', []) if x.get('role') == 'outer'), {})
    scopes_gone = [x['name'] for x in man.get('scopes', []) if x.get('cgroup')
                   and Path('/sys/fs/cgroup', x['cgroup'].lstrip('/')).exists()]
    ids = [(pr['pid'], pr['start']) for pr in man.get('processes', [])]
    extra = (identities or {}).get('unregistered_child') or {}
    unregistered = [(extra['pid'], extra['start'])] if extra else []
    dead_after_s = dead_at = None
    if mode == 'dkill':  # nobody cleans up: the work scope's bound and the user manager end the tree, or nothing does
        end = Deadline(t0 + DKILL_BOUND + 90)
        while not end.reached() and (any(alive(*i) for i in ids + unregistered) or any(
                Path('/sys/fs/cgroup', x['cgroup'].lstrip('/')).exists() for x in man.get('scopes', []) if x.get('cgroup'))):
            end.sleep(0.5)
        dead_at = deadline.now()
        dead_after_s = round(dead_at - t0, 3)
        scopes_gone = [x['name'] for x in man.get('scopes', []) if x.get('cgroup')
                       and Path('/sys/fs/cgroup', x['cgroup'].lstrip('/')).exists()]
    still = [i for i in ids + unregistered if alive(*i)]
    left = units(exec_id)
    roots_left = [r['path'] for r in man.get('roots', []) if Path(r['path']).exists()]
    proof_mono = (cleanup.get('finished') or {}).get('mono')
    trigger_mono = (cleanup.get('trigger') or {}).get('mono')
    phase = {}
    evidence = rc_out / 'artifacts' if rc_out is not None else wrapper_out   # run_check's HOH_EVIDENCE_DIR
    if (evidence / 'm4/phases/measure.json').exists():
        phase = json.loads((evidence / 'm4/phases/measure.json').read_text())
    execution = {}
    if rc_out is not None:
        if (rc_out / 'execution.json').exists():
            execution = json.loads((rc_out / 'execution.json').read_text())
        if rc_out.exists():
            shutil.copytree(rc_out, out / 'run_check')   # run_check's own records, kept with this cell
    received = []
    if (out / 'driver/signals.jsonl').exists():
        received = [json.loads(line) for line in (out / 'driver/signals.jsonl').read_text().splitlines() if line.strip()]
    if mode == 'rc_timeout':
        # The ending is run_check's timeout: the moment its SIGTERM to the command's process group reached the driver.
        ended_at = next((r['mono'] for r in received if r['signal'] == 'SIGTERM'), None)
    # The ending, measured: normal/fail end when the phase's command ended; a timeout when the runner reached the limit.
    if mode in ('normal', 'fail', 'forkexit', DELAYED):
        ended_at = (phase.get('ended') or {}).get('mono')
    elif mode == 'timeout':
        start = (phase.get('started') or {}).get('mono')
        ended_at = start + phase['elapsed_seconds'] if start is not None and phase.get('elapsed_seconds') is not None else None
    by = {'gkill': 'wrapper'}.get(mode, 'guardian')
    intervals = lifecycle_checks(ended_at, trigger_mono, proof_mono)
    checks = {
        'driver_ready': got_ready,
        'attempt_cgroup_with_setsid_descendant': bool(identities) and '/attempt-' in identities['agent']['cgroup']
            and identities['setsid_descendant']['cgroup'] == identities['agent']['cgroup'],
        'cleanup_proof_ok': cleanup.get('ok') is True,
        'cleanup_by_expected': (own.exists() and by == 'wrapper' and wrapper_rec.get('reason') == 'guardian_died')
            or (not own.exists() and by == 'guardian' and released.exists()),
        **intervals['checks'],
        'outer_scope_cgroup_gone': bool(scope.get('cgroup')) and not Path('/sys/fs/cgroup', scope['cgroup'].lstrip('/')).exists(),
        'work_and_phase_scopes_registered': {x.get('role') for x in man.get('scopes', [])} >= {'work', 'phase', 'outer'},
        'every_scope_cgroup_gone': not scopes_gone,
        'registered_processes_ended': bool(ids) and not still,
        'no_units_of_this_execution': not left,
        'test_root_removed': bool(man.get('roots')) and not roots_left,
        'phase_timeout_recorded': mode != 'timeout' or phase.get('reason') == 'PHASE_TIMEOUT',
    }
    if mode in ('forkexit', 'setsid'):
        checks['unregistered_child_recorded'] = bool(unregistered) and (mode != 'setsid' or extra.get('pgid') == extra['pid'])
    if mode in ('gkill', 'dkill'):   # M4T03R23-102 pattern c: the kill's own result is checked
        checks['guardian_kill_sent'] = (victim or {}).get('guardian_kill_exit') == 0
    if mode in RUN_CHECK_ROWS:
        checks['driver_ready_before_the_ending'] = deadline.before(ready_seen, ended_at)
        if mode == 'rc_timeout':
            checks['run_check_timed_out'] = execution.get('timed_out') is True and execution.get('exit_code') == 124
        elif mode == 'rc_cancel':
            checks['run_check_cancelled'] = bool(victim and victim.get('signalled')) and execution.get('exit_code') == 130
        else:
            ws = (wrapper_rec.get('workload') or {})
            checks['run_check_group_killed'] = bool(victim and victim.get('signalled')) and not execution \
                and ws.get('exit') == -signal.SIGKILL
            checks['group_members_ended'] = bool(victim and victim.get('members')) and not any(
                alive(m['pid'], m['start']) for m in victim['members'])
    socket = Path(os.environ.get('XDG_RUNTIME_DIR', f'/run/user/{os.getuid()}'), 'hoh-m4', f'{exec_id}.sock')
    socket_left = socket.exists()
    if mode == 'dkill':
        for k in ('cleanup_proof_ok', 'cleanup_by_expected', 'proof_within_30s_of_ending', 'proof_within_30s_of_trigger',
                  'test_root_removed'):
            del checks[k]
        checks['no_cleanup_after_the_double_death'] = not (released.exists() or own.exists()
                                                           or (wrapper_out / 'guardian/cleanup.json').exists())
        checks['lock_files_free'] = all(free(f) for f in (locks / 'slot.lock', locks / 'measure.lock'))
        checks['ended_by_the_work_scope_bound'] = not still and within(t0, dead_at, DKILL_BOUND + 30)
        checks['work_scope_bound_recorded'] = (wrapper_rec.get('work_scope') or {}).get('runtime_max_s') == DKILL_BOUND
        # Left by design after a double death, recorded here, then removed by this experiment (its own files).
        for r in roots_left:
            owned.run(['chmod', '-R', 'u+rwx', r], capture_output=True, timeout=CLEANUP_CMD_S)
            owned.run(['rm', '-rf', r], capture_output=True, timeout=CLEANUP_CMD_S)
        socket.unlink(missing_ok=True)
    after = real_state()
    observed = {'before': before, 'after': after,
                'other_units_changed': sorted(u for u in set(before['units']) & set(after['units'])
                                              if exec_id not in u and before['units'][u] != after['units'][u])}
    result = {'path': path, 'mode': mode, 'exec_id': exec_id, 'argv': argv, 'wrapper_exit': rc, 'real_manager': observed,
              'wrapper_exit_mono': wrapper_exit_mono,
              'cleanup_trigger': cleanup.get('trigger'), 'proof_s': cleanup.get('proof_s'),
              'cleanup_by': by if cleanup else None, 'cleanup_path': str(cleanup_path), 'ended_at_mono': ended_at,
              'ending_to_proof_s': round(proof_mono - ended_at, 3) if None not in (proof_mono, ended_at) else None,
              'trigger_after_ending_s': round(trigger_mono - ended_at, 3) if None not in (trigger_mono, ended_at) else None,
              'intervals': intervals,
              'phase': {k: phase.get(k) for k in ('status', 'reason', 'limit_seconds', 'elapsed_seconds', 'exit')},
              'still_alive': still, 'units_left': left, 'roots_left': roots_left, 'socket_left': socket_left,
              'unregistered_child': extra or None, 'dead_after_s': dead_after_s, 'victim': victim,
              'ready_seen_mono': ready_seen, 'driver_signals': received,
              'run_check': ({'execution': execution, 'out': str(out / 'run_check'),
                             'timeout_s': RC_TIMEOUT if mode == 'rc_timeout' else None} if rc_out is not None else None),
              'checks': checks, 'ok': all(checks.values())}
    if mode == DELAYED:
        # The negative passes only when exactly proof_within_30s_of_ending fails (decision 10).
        others = {k: v for k, v in checks.items() if k not in intervals['checks']}
        result['expected_failure'] = {'cell_ok': result['ok'], 'failed': intervals['failed']}
        result['ok'] = delayed_negative(intervals, others)
    (out / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    return result


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--hoh', type=Path, required=True, help='the release hoh (cargo build --release ... --bin hoh)')
    ap.add_argument('--m4-measure', type=Path, required=True, help='the release example m4_measure of the same build')
    ap.add_argument('--helper', type=Path, required=True, help='the release measurement helper built by fixture/build.py')
    ap.add_argument('--out', type=Path, required=True)
    ap.add_argument('--root-parent', type=Path, required=True,
                    help='where the private manager roots go: a directory on the project disk, never a tmpfs')
    ap.add_argument('--paths', default=','.join(PATHS))
    ap.add_argument('--modes', default=','.join(MODES + (DELAYED,)))
    a = ap.parse_args()
    # Absolute: every path handed to the workload must not depend on its cwd (run_check runs its command in the
    # candidate root: a relative M4_DRIVER_OUT put the driver's ready file there, M4T03R23-103's first run).
    a.out = a.out.resolve()
    if a.out.exists() and any(a.out.iterdir()):
        print(f'{a.out} is not empty', file=sys.stderr)
        return 64
    a.out.mkdir(parents=True, exist_ok=True)
    release = {'hoh': a.hoh.resolve(), 'm4_measure': a.m4_measure.resolve(), 'helper': a.helper.resolve()}
    modes = a.modes.split(',')
    unknown = [m for m in modes if m not in ROWS + (DELAYED,)]
    if unknown:
        print(f'unknown modes: {unknown}', file=sys.stderr)
        return 64
    results, rc_cand = [], None
    try:
        if any(m in RUN_CHECK_ROWS for m in modes):
            rc_cand = frozen_candidate(a.root_parent.resolve())
            (a.out / 'rc-candidate').mkdir()
            for name in ('plan.json', '.hoh-dev/candidate.json'):
                shutil.copyfile(Path(rc_cand['root']) / name, a.out / 'rc-candidate' / Path(name).name)
        for path in a.paths.split(','):
            for mode in modes:
                r = case(release, path, mode, a.out / f'{path}-{mode}', a.root_parent.resolve(), rc_cand)
                results.append(r)
                print(f'{path:8} {mode:10} ok={r["ok"]} proof_s={r["proof_s"]} ending_to_proof_s={r["ending_to_proof_s"]} '
                      f'failed={[k for k, v in r["checks"].items() if not v]}', flush=True)
    finally:
        if rc_cand is not None:   # this experiment's own temporary repository, by its recorded path
            shutil.rmtree(rc_cand['root'], ignore_errors=True)
    matrix = [{'row': i + 1, 'mode': m, 'path': path,
               'status': next(('PASS' if r['ok'] else 'FAIL' for r in results if r['mode'] == m and r['path'] == path),
                              'NOT_RUN')}
              for path in PATHS for i, m in enumerate(ROWS)]
    summary = {'label': 'M4-T03 lifecycle delivery experiment (product+synthetic fixture agent; not live, not gate evidence)',
               'release': {k: str(v) for k, v in release.items()}, 'matrix': matrix,
               'rc_candidate': None if rc_cand is None else {
                   'candidate_id': rc_cand['candidate']['candidate_id'], 'git_commit': rc_cand['candidate']['git_commit'],
                   'plan': rc_cand['plan'], 'tools': rc_cand['tools'], 'root_removed': not Path(rc_cand['root']).exists(),
                   'label': 'experiment-only frozen candidate; never the real candidate or tests/check-plan.json'},
               'results': results, 'ok': all(r['ok'] for r in results)}
    (a.out / 'summary.json').write_text(json.dumps(summary, indent=2) + '\n')
    return 0 if summary['ok'] else 1


if __name__ == '__main__':
    sys.exit(main())

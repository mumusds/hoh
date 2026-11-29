#!/usr/bin/env python3
"""M4-T03 lifecycle delivery experiment (CR-028 §5.1 检查进程生命周期; M4A-1502: infrastructure delivery evidence,
never TEST-064-01 gate evidence). Development tool, not part of the product or of any check.

For each launch path (service: the installed hoh and its hoh-host@ unit; scope: this build's hoh through
client::delegated_scope) and each ending (normal, fail, timeout = the phase limit, cancel = SIGTERM to the runner,
sigkill = SIGKILL to the runner (the wrapper) only, gkill = SIGKILL to the guardian service only, forkexit = the
driver leaves an unregistered forked child and ends normally, setsid = an unregistered setsid child and SIGKILL to the
runner, dkill = SIGKILL to both the runner and the guardian, the work scope bounded to DKILL_BOUND s), it runs the
measurement wrapper (`m4measure exclusive`, on a fixture lock pair: the experiment is about lifecycle, not about the
machine locks) around `m4measure phase measure -- <m4measure test binary> m4_lifecycle_driver`, and then checks from
outside: the cleanup proof (the guardian's; the wrapper's own after gkill) within 30 s of the ending, measured for every
ending (normal/fail: the phase's end; timeout: the moment the limit was reached; the others: the signal), the outer
scope's, the phase scope's and the work scope's cgroups gone, every registered (and the unregistered) process ended, the
test root removed and no unit of this execution left in the real manager. After a double death (dkill) there is no
proof: it checks that no cleanup record appears, the lock files are free, and the scopes' bounds end the whole tree in
time; the test root and the socket are left by design, recorded, then removed by the experiment. The experiment signals nothing but the runner or the guardian it is told to end.

Usage (run under the development test slot): flock <the test slot> \
  python3 scripts/dev/m4_lifecycle_experiment.py --binary <target/debug/deps/m4measure-*> --out <fresh dir> \
  --root-parent <a directory on the project disk>
"""
from __future__ import annotations
import argparse, json, os, signal, subprocess, sys, time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PKG = ROOT / 'scripts/product/m4measure'
PATHS = ('service', 'scope')
MODES = ('normal', 'fail', 'timeout', 'cancel', 'sigkill', 'gkill', 'forkexit', 'setsid', 'dkill')
SETUP_LIMIT = 240
TIMEOUT_LIMIT = 150
DKILL_BOUND = 180  # dkill's work scope bound (--scope-max-s): every scope of the run must end by it (DC-M4T03B 4)


def alive(pid: int, start: str) -> bool:
    try:
        return Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()[19] == start
    except (OSError, IndexError):
        return False


PROOF_BOUND = 30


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
    checks = {'proof_within_30s_of_ending': 0 <= d_end <= bound,
              'proof_within_30s_of_trigger': ending_mono <= trigger_mono and 0 <= d_trig <= bound}
    failed = [k for k, v in checks.items() if not v]
    order = min(d_end, d_trig, d_order) < 0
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
    r = subprocess.run(['systemctl', '--user', 'list-units', '--all', '--plain', '--no-legend', f'*{exec_id}*'],
                       capture_output=True, text=True)
    return [line.split()[0] for line in r.stdout.splitlines() if line.strip()]


def case(binary: Path, path: str, mode: str, out: Path, root_parent: Path) -> dict:
    out.mkdir(parents=True)
    locks = out / 'locks'
    sys.path.insert(0, str(PKG))
    import locks as lk
    lk.fixture_init(lk.LockSet.fixture(locks))
    limit = TIMEOUT_LIMIT if mode == 'timeout' else SETUP_LIMIT + 600
    limits = {'debug_integration': 1, 'release_build': 1, 'fixture_verify': 1, 'backfill': 1, 'measure': limit}
    driver_mode = {'normal': 'normal', 'fail': 'fail', 'forkexit': 'forkexit', 'setsid': 'setsid'}.get(mode, 'hang')
    exec_id = time.strftime('%Y%m%dT%H%M%S', time.gmtime()) + f'-{path[:2]}{mode[:2]}'
    wrapper_out = out / 'wrapper'
    env = dict(os.environ, M4_ROOT_PARENT=str(root_parent), M4_DRIVER_PATH=path, M4_DRIVER_MODE=driver_mode, M4_DRIVER_OUT=str(out / 'driver'),
               PYTHONDONTWRITEBYTECODE='1')
    bound = ['--scope-max-s', str(DKILL_BOUND)] if mode == 'dkill' else []
    argv = [sys.executable, str(PKG), 'exclusive', '--fixture-locks', str(locks), '--wait-cap', '5', '--exec-id', exec_id,
            '--out', str(wrapper_out), *bound, '--', sys.executable, str(PKG), 'phase', 'measure', '--dry-run-limits',
            json.dumps(limits), '--', str(binary), '--exact', 'm4_lifecycle_driver', '--ignored', '--nocapture']
    t0 = time.monotonic()
    with open(out / 'wrapper.stdout', 'wb') as so, open(out / 'wrapper.stderr', 'wb') as se:
        p = subprocess.Popen(argv, env=env, stdout=so, stderr=se, start_new_session=True)
        ready = out / 'driver/ready'
        while not ready.exists() and p.poll() is None and time.monotonic() - t0 < SETUP_LIMIT:
            time.sleep(0.2)
        got_ready = ready.exists()
        identities = json.loads((out / 'driver/identities.json').read_text()) if got_ready else None
        ended_at = None
        if got_ready and mode == 'cancel':
            ended_at = time.monotonic()
            p.send_signal(signal.SIGTERM)
        elif got_ready and mode in ('sigkill', 'setsid'):
            ended_at = time.monotonic()
            p.send_signal(signal.SIGKILL)  # the wrapper only: an unreaped child of this script, nothing else
        elif got_ready and mode == 'dkill':  # the guardian and the wrapper: nobody is left to clean up
            ended_at = time.monotonic()
            k = subprocess.run(['systemctl', '--user', 'kill', '-s', 'KILL', f'hoh-m4-guardian-{exec_id}.service'],
                               capture_output=True, text=True, timeout=15)
            p.send_signal(signal.SIGKILL)
            (out / 'dkill.json').write_text(json.dumps({'exit': k.returncode, 'stderr': k.stderr}) + '\n')
        elif got_ready and mode == 'gkill':
            ended_at = time.monotonic()
            k = subprocess.run(['systemctl', '--user', 'kill', '-s', 'KILL', f'hoh-m4-guardian-{exec_id}.service'],
                               capture_output=True, text=True, timeout=15)
            (out / 'gkill.json').write_text(json.dumps({'exit': k.returncode, 'stderr': k.stderr}) + '\n')
        elif not got_ready and p.poll() is None:
            p.send_signal(signal.SIGTERM)
        try:
            rc = p.wait(timeout=limit + 120)
        except subprocess.TimeoutExpired:
            p.kill()
            rc = p.wait()
    released = wrapper_out / 'guardian/released.json'
    own = wrapper_out / 'wrapper-cleanup.json'
    deadline = time.monotonic() + 60
    while mode != 'dkill' and not (released.exists() or own.exists()) and time.monotonic() < deadline:
        time.sleep(0.2)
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
    dead_after_s = None
    if mode == 'dkill':  # nobody cleans up: the work scope's bound and the user manager end the tree, or nothing does
        end = t0 + DKILL_BOUND + 90
        while time.monotonic() < end and (any(alive(*i) for i in ids + unregistered) or any(
                Path('/sys/fs/cgroup', x['cgroup'].lstrip('/')).exists() for x in man.get('scopes', []) if x.get('cgroup'))):
            time.sleep(0.5)
        dead_after_s = round(time.monotonic() - t0, 3)
        scopes_gone = [x['name'] for x in man.get('scopes', []) if x.get('cgroup')
                       and Path('/sys/fs/cgroup', x['cgroup'].lstrip('/')).exists()]
    still = [i for i in ids + unregistered if alive(*i)]
    left = units(exec_id)
    roots_left = [r['path'] for r in man.get('roots', []) if Path(r['path']).exists()]
    proof_mono = (cleanup.get('finished') or {}).get('mono')
    trigger_mono = (cleanup.get('trigger') or {}).get('mono')
    phase = {}
    if (wrapper_out / 'm4/phases/measure.json').exists():
        phase = json.loads((wrapper_out / 'm4/phases/measure.json').read_text())
    # The ending, measured: normal/fail end when the phase's command ended; a timeout when the runner reached the limit.
    if mode in ('normal', 'fail', 'forkexit'):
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
    socket = Path(os.environ.get('XDG_RUNTIME_DIR', f'/run/user/{os.getuid()}'), 'hoh-m4', f'{exec_id}.sock')
    socket_left = socket.exists()
    if mode == 'dkill':
        for k in ('cleanup_proof_ok', 'cleanup_by_expected', 'proof_within_30s_of_ending', 'proof_within_30s_of_trigger',
                  'test_root_removed'):
            del checks[k]
        checks['no_cleanup_after_the_double_death'] = not (released.exists() or own.exists()
                                                           or (wrapper_out / 'guardian/cleanup.json').exists())
        checks['lock_files_free'] = all(free(f) for f in (locks / 'slot.lock', locks / 'measure.lock'))
        checks['ended_by_the_work_scope_bound'] = not still and dead_after_s is not None \
            and dead_after_s <= DKILL_BOUND + 30
        checks['work_scope_bound_recorded'] = (wrapper_rec.get('work_scope') or {}).get('runtime_max_s') == DKILL_BOUND
        # Left by design after a double death, recorded here, then removed by this experiment (its own files).
        for r in roots_left:
            subprocess.run(['chmod', '-R', 'u+rwx', r], capture_output=True)
            subprocess.run(['rm', '-rf', r], capture_output=True)
        socket.unlink(missing_ok=True)
    result = {'path': path, 'mode': mode, 'exec_id': exec_id, 'argv': argv, 'wrapper_exit': rc,
              'cleanup_trigger': cleanup.get('trigger'), 'proof_s': cleanup.get('proof_s'),
              'cleanup_by': by if cleanup else None, 'cleanup_path': str(cleanup_path), 'ended_at_mono': ended_at,
              'ending_to_proof_s': round(proof_mono - ended_at, 3) if None not in (proof_mono, ended_at) else None,
              'trigger_after_ending_s': round(trigger_mono - ended_at, 3) if None not in (trigger_mono, ended_at) else None,
              'intervals': intervals,
              'phase': {k: phase.get(k) for k in ('status', 'reason', 'limit_seconds', 'elapsed_seconds', 'exit')},
              'still_alive': still, 'units_left': left, 'roots_left': roots_left, 'socket_left': socket_left,
              'unregistered_child': extra or None, 'dead_after_s': dead_after_s, 'checks': checks,
              'ok': all(checks.values())}
    (out / 'result.json').write_text(json.dumps(result, indent=2) + '\n')
    return result


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--binary', type=Path, required=True)
    ap.add_argument('--out', type=Path, required=True)
    ap.add_argument('--root-parent', type=Path, required=True,
                    help='where the private manager roots go: a directory on the project disk, never a tmpfs')
    ap.add_argument('--paths', default=','.join(PATHS))
    ap.add_argument('--modes', default=','.join(MODES))
    a = ap.parse_args()
    if a.out.exists() and any(a.out.iterdir()):
        print(f'{a.out} is not empty', file=sys.stderr)
        return 64
    results = []
    for path in a.paths.split(','):
        for mode in a.modes.split(','):
            r = case(a.binary.resolve(), path, mode, a.out / f'{path}-{mode}', a.root_parent.resolve())
            results.append(r)
            print(f'{path:8} {mode:8} ok={r["ok"]} proof_s={r["proof_s"]} ending_to_proof_s={r["ending_to_proof_s"]} '
                  f'failed={[k for k, v in r["checks"].items() if not v]}', flush=True)
    summary = {'label': 'M4-T03 lifecycle delivery experiment (product+synthetic fixture agent; not live, not gate evidence)',
               'results': results, 'ok': all(r['ok'] for r in results)}
    (a.out / 'summary.json').write_text(json.dumps(summary, indent=2) + '\n')
    return 0 if summary['ok'] else 1


if __name__ == '__main__':
    sys.exit(main())

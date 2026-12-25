"""python3 scripts/product/m4measure <command>: the M4 measurement wrapper and its parts (CR-028 §5.1, D4, C1, C5).

  shared      -- CMD   run CMD under the shared D4 lock (ordinary cargo/check loads); a no-op with a note where the
                       host registers no measurement lock (Q4); inside a verified exclusive holder no request is made.
  shared --held        exit 0 if the calling process already holds that lock (or is inside a verified exclusive
                       context, or the host registers none), else 1: the entry points' guard (scripts/product/m4shared.sh).
  facility             check (and on first use in this boot register) the machine's D4 lock; exit 1 on a FAIL.
  verify-inherited     print the verified exclusive context of HOH_M4_LOCKS (exit 1 when it does not verify).
  exclusive   -- CMD   the measurement wrapper: both locks exclusively (<=30 s, else MEASUREMENT_BUSY/78), the guardian
                       service with the lock descriptors, CMD in its own session, then the guardian's cleanup proof (or
                       its own, should the guardian die); a NOISE verdict exits 78 (MEASUREMENT_NOISE).
  guardian             the guardian service's main (started by `exclusive` through the real user manager only).
  phase NAME  -- CMD   one of the five measured phases under its frozen limit (PHASE_TIMEOUT -> FAIL).
  limits               validate the frozen m4_reference.phase_limits of an environment file.
  outer-scope -- CMD   CMD in the transient real-manager scope hoh-m4-manager-<exec>.scope (Delegate=yes,
                       RuntimeMaxSec=3600 and no later than the work scope's end, TimeoutStopSec=5), registered with the
                       guardian before it starts; without a valid bound it starts nothing (exit 1).
  register JSON        register one owned object (process/cgroup/unit/scope/root) with the guardian.
  verdict              the guardian's verdict (exit 0 OK, 78 MEASUREMENT_NOISE or DRY_RUN_LIMITS), for the EXIT merge.
  admit                judge injected or recorded noise windows and merge the verdict into test-result rows.
  subrecord            write one subcase record ($HOH_EVIDENCE_DIR/m4/<name>/record.json) with its raw files' digests.
  collect              merge every subcase record into $HOH_EVIDENCE_DIR/m4-measurements.json, once.
  fixture-prepare --out W --root R   the fixture preparation command (fixture/prepare.py) under the shared D4 lock in
                       its own transient scope, signals forwarded to the scope, its descendants reaped (ADR-042).
  fixture-prepare --reap W           end the scope a SIGKILLed preparation wrapper left, by W's records.
"""
from __future__ import annotations
import argparse, fcntl, json, os, sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import client, locks, phases, wrapper  # noqa: E402


def lockset(a) -> locks.LockSet:
    return locks.LockSet.fixture(Path(a.fixture_locks)) if a.fixture_locks else locks.LockSet.machine()


def say(text: str) -> None:
    print(f'm4measure: {text}', file=sys.stderr, flush=True)


def held_by_caller(ls) -> int:
    """`shared --held`: 0 when the calling process (this one's parent: the entry point that asks) already holds the
    measurement lock, sits in a verified exclusive context, or the host registers no lock (a recorded no-op); else 1."""
    if 'HOH_M4_LOCKS' in os.environ:
        try:
            ctx = locks.verify_inherited(os.environ)
        except locks.InheritError as exc:
            say(f'FAIL: inherited measurement locks do not verify: {exc}')
            return 1
        return 0 if ctx['measure']['path'] == str(ls.measure) else 1
    try:
        fac = locks.check_facility(ls)
    except locks.FacilityError as exc:
        say(f'FAIL: measurement facility: {exc}')
        return 1
    if not fac['registered']:
        say(f'{fac["note"]}; running without the shared measurement lock')
        return 0
    dev_ino = (fac['lock']['dev'], fac['lock']['ino'])
    return 0 if locks.holds_lock(os.getppid(), ls.measure, write=False, dev_ino=dev_ino) else 1


def cmd_shared(a) -> int:
    ls = lockset(a)
    if a.held:
        return held_by_caller(ls)
    argv = command(a)
    if not argv:
        say('shared needs a command')
        return 64
    if 'HOH_M4_LOCKS' in os.environ:
        try:
            ctx = locks.verify_inherited(os.environ)
        except locks.InheritError as exc:
            say(f'FAIL: inherited measurement locks do not verify: {exc}')
            return 1
        if ctx['measure']['path'] != str(ls.measure):
            say(f'FAIL: the inherited measurement lock {ctx["measure"]["path"]} is not {ls.measure}')
            return 1
        os.execvp(argv[0], argv)
    try:
        fac = locks.check_facility(ls)
    except locks.FacilityError as exc:
        say(f'FAIL: measurement facility: {exc}')
        return 1
    if not fac['registered']:
        say(f'{fac["note"]}; running without the shared measurement lock')
        os.execvp(argv[0], argv)
    fd = os.open(ls.measure, os.O_RDONLY | os.O_NOFOLLOW)
    st = os.fstat(fd)
    if (st.st_dev, st.st_ino) != (fac['lock']['dev'], fac['lock']['ino']):
        say('FAIL: the measurement lock changed between its check and its open')
        return 1
    try:
        fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
    except BlockingIOError:
        say(f'waiting for the shared measurement lock {ls.measure} (a measurement holds it)')
        fcntl.flock(fd, fcntl.LOCK_SH)
    os.set_inheritable(fd, True)
    os.execvp(argv[0], argv)
    return 127


def cmd_facility(a) -> int:
    try:
        print(json.dumps(locks.check_facility(lockset(a)), indent=2))
        return 0
    except locks.FacilityError as exc:
        say(f'FAIL: measurement facility: {exc}')
        return 1


def cmd_verify(a) -> int:
    try:
        print(json.dumps(locks.verify_inherited(os.environ)))
        return 0
    except locks.InheritError as exc:
        say(f'FAIL: {exc}')
        return 1


def command(a) -> list:
    return a.command


def cmd_exclusive(a) -> int:
    argv = command(a)
    if not argv:
        say('exclusive needs a command')
        return 64
    return wrapper.exclusive(a, argv, say)


def cmd_guardian(a) -> int:
    import guardian
    return guardian.main(Path(a.state), Path(a.socket))


def cmd_phase(a) -> int:
    argv = command(a)
    if a.not_executed:
        return phases.not_executed(a.name, a.not_executed, a.cause_phase)
    if not argv:
        say('phase needs a command')
        return 64
    limits = json.loads(a.dry_run_limits) if a.dry_run_limits else None
    return phases.run_phase(a.name, argv, Path(a.environment), limits, say)


def cmd_limits(a) -> int:
    try:
        print(json.dumps(phases.load_limits(Path(a.environment))))
        return 0
    except phases.LimitsError as exc:
        say(f'FAIL: {exc}')
        return 1


def cmd_register(a) -> int:
    try:
        r = client.from_env({'op': 'register', 'item': json.loads(a.item)})
    except (client.GuardianError, ValueError) as exc:
        say(f'FAIL: {exc}')
        return 1
    print(json.dumps(r))
    return 0 if r.get('ok') else 1


OUTER_CGROUP_S = 10.0     # the outer scope's ControlGroup read back after its systemd-run
TEARDOWN_STATUS_S = 5.0   # one teardown_status request, clamped to the guardian's segment deadline


def cmd_outer_scope(a) -> int:
    import subprocess
    from proc import start_time
    argv = command(a)
    if not a.name.startswith('hoh-m4-manager-') or not argv:
        say('outer-scope needs --name hoh-m4-manager-<exec> and a command')
        return 64
    unit = a.name + '.scope'
    import lifecycle
    try:
        runtime_max = lifecycle.bounded(3600)
    except lifecycle.BoundError as exc:
        say(f'FAIL: {exc}')
        return 1
    try:
        r = client.from_env({'op': 'register', 'item': {'kind': 'scope', 'name': unit, 'role': 'outer', **({'group': a.group} if a.group else {})}})
        if not r.get('ok'):
            raise client.GuardianError(r.get('error'))
    except client.GuardianError as exc:
        say(f'FAIL: outer scope not registered: {exc}')
        return 1
    import deadline, owned
    env = wrapper.real_manager_env()
    child = subprocess.Popen([*lifecycle.scope_argv(unit, runtime_max, ['Delegate=yes']), *argv], env=env)
    bound = deadline.Deadline.after(OUTER_CGROUP_S)

    def control_group():
        try:
            return owned.run(['systemctl', '--user', 'show', unit, '-p', 'ControlGroup', '--value'], env=env,
                             capture_output=True, text=True, timeout=bound.remaining(floor=0.01)).stdout.strip()
        except subprocess.TimeoutExpired:
            return ''
    # M4T03R23-100 pattern a, DC-R23c item 3: read only after the 10 s is not read.
    got = bound.wait(control_group, 0.05, until=lambda: child.poll() is not None)
    cg = got.value if got.ok else ''
    if not cg:
        say(f'FAIL: {unit} has no cgroup')
        child.kill()
        child.wait()
        return 1
    for item in ({'kind': 'scope', 'name': unit, 'cgroup': cg, 'role': 'outer'},
                 {'kind': 'process', 'pid': child.pid, 'start': start_time(child.pid), 'role': 'outer-scope-main'}):
        try:
            r = client.from_env({'op': 'register', 'item': dict(item, **({'group': a.group} if a.group else {}))})
        except client.GuardianError as exc:
            r = {'ok': False, 'error': str(exc)}
        if not r.get('ok'):  # the guardian's cleanup stops the scope by its registered name and proves it gone
            say(f'FAIL: {item["kind"]} of {unit} not registered: {r.get("error")}')
            child.kill()
            child.wait()
            return 1
    if a.ready:
        Path(a.ready).write_text(json.dumps({'unit': unit, 'cgroup': cg, 'pid': child.pid}))
    return child.wait()


def cmd_verdict(a) -> int:
    try:
        r = client.from_env({'op': 'verdict', 'final': a.final})
    except client.GuardianError as exc:
        say(f'FAIL: {exc}')
        return 1
    print(json.dumps(r))
    if a.final:
        save_protocol_record('admission', r)
    if not r.get('ok'):
        return 1
    return 78 if r['verdict']['status'] in ('NOISE', 'NON_MEASUREMENT', 'MISMATCH') else 0


def evidence_path(a=None):
    ev = getattr(a, 'evidence', None) or os.environ.get('HOH_EVIDENCE_DIR') or os.environ.get('HOH_M4_OUT')
    if not ev:
        raise ValueError('HOH_EVIDENCE_DIR or HOH_M4_OUT is required')
    return Path(ev)


def save_protocol_record(name, data):
    import collect
    ctx = locks.verify_inherited(os.environ)
    collect.subrecord(evidence_path(), name, dict(data, gate=ctx['gate'], mode='gate' if ctx['gate'] else 'component'), [])


def cmd_teardown(a):
    from deadline import Deadline
    try:
        ack = client.from_env({'op': 'teardown', 'group': a.group})
        if not ack.get('ok'):
            say(f'CLEANUP_UNPROVEN: {ack.get("error")}')
            return 1
        segment = Deadline(ack['segment_deadline_mono'])
        while not segment.reached():
            r = client.from_env({'op': 'teardown_status'}, timeout=segment.remaining(TEARDOWN_STATUS_S, floor=0.01))
            if r.get('done'):
                proof = r['proof']
                save_protocol_record('teardown', proof)
                print(json.dumps(proof))
                return 0 if proof['ok'] else 1
            segment.sleep(.2)
        say('CLEANUP_UNPROVEN: segment deadline')
        return 1
    except (client.GuardianError, locks.InheritError, OSError, ValueError) as exc:
        say(f'CLEANUP_UNPROVEN: {exc}')
        return 1


def cmd_derive(a):
    import collect
    try:
        return collect.derive_files(evidence_path(a), say)
    except (collect.CollectError, OSError, ValueError) as exc:
        say(f'FAIL: {exc}')
        return 1


def cmd_reference(a):
    import reference
    try:
        if a.merge:
            reference.merge(Path(a.merge[0]), Path(a.merge[1]))
            return 0
        return reference.preflight(Path(a.environment), evidence_path(a), say)
    except (OSError, ValueError, phases.LimitsError) as exc:
        say(f'REFERENCE_INCOMPLETE: {exc}')
        return 1


def cmd_release(a):
    import release, traceback
    if a.setup_only and a.phase != 'measure':
        say('--setup-only is a measure option')
        return 64

    def leave(ends, error):
        """The process ends here, its handler still in place: `ends()` is read last of all. What cannot be written is no
        success, and changes no other code."""
        unsaid = 0
        for write in (lambda: error is not None and traceback.print_exception(error),
                      lambda: sys.stdout.flush(), lambda: sys.stderr.flush()):
            try:
                write()
            except Exception:  # noqa: BLE001 -- of these writes alone
                unsaid = 1
        os._exit(ends() or unsaid)
    return release.entry(a.phase, Path(a.environment), evidence_path(a), say, a.setup_only, leave)


def cmd_begin(a):
    import collect
    try:
        collect.begin(evidence_path(a), start=True)
        return 0
    except (collect.CollectError, OSError, ValueError) as exc:
        say(f'FAIL: {exc}')
        return 1


def cmd_debug_log(a):
    import collect
    sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
    import test_results
    ev = evidence_path(a)
    path = ev / 'm4/phases/debug_integration.json'
    if path.exists():
        record = collect.read_bound(ev, path)
        names = [m['name'] for l in Path(a.log).read_text().splitlines() if (m := test_results.LINE.match(l))]
        record.update(selector=['--test', '*'], tests={'names': names, 'count': len(names)})
        collect.bound_json(ev, path, record)
    return 0


def cmd_admit(a) -> int:
    import admission
    from proc import write_json
    windows = [json.loads(line) for line in Path(a.windows).read_text().splitlines() if line.strip()]
    tree = json.loads(Path(a.tree).read_text())
    rows = [json.loads(line) for line in Path(a.rows).read_text().splitlines() if line.strip()] if a.rows else []
    verdict = admission.evaluate(windows, a.start, a.end, tree)
    merged, code = admission.merge(rows, a.affected.split(','), verdict=verdict)
    out = Path(a.out)
    write_json(out / 'verdict.json', verdict)
    out.joinpath('rows.jsonl').write_text(''.join(json.dumps(r) + '\n' for r in merged))
    write_json(out / 'exit.json', {'exit': code})
    say(f'admission {verdict["status"]} {verdict["classes"]} -> exit {code}')
    return code


def cmd_subrecord(a) -> int:
    import collect
    ev = os.environ.get('HOH_EVIDENCE_DIR')
    if not ev:
        say('subrecord needs HOH_EVIDENCE_DIR')
        return 64
    try:
        print(collect.subrecord(Path(ev), a.name, json.loads(Path(a.record).read_text()), [Path(f) for f in a.raw or []]))
        return 0
    except (collect.CollectError, OSError, ValueError) as exc:
        say(f'FAIL: {exc}')
        return 1


def cmd_collect(a) -> int:
    import collect
    try:
        merged = collect.collect(Path(a.evidence))
        say(f'collected {sorted(merged["subcases"])}')
        return 0
    except (collect.CollectError, OSError, ValueError) as exc:
        say(f'FAIL: {exc}')
        return 1


def cmd_fixture_prepare(a) -> int:
    import prepare_wrap
    if a.command:
        say('fixture-prepare runs only the preparation command: no command after --')
        return 64
    if a.reap:
        if a.out or a.root:
            say('--reap takes only the work directory')
            return 64
        return prepare_wrap.reap(Path(a.reap), say)
    if not (a.out and a.root):
        say('fixture-prepare needs --out W and --root R (or --reap W)')
        return 64
    out = Path(a.out).resolve()
    argv = [sys.executable, str(prepare_wrap.COMMAND), '--root', str(Path(a.root).resolve()), '--work',
            str(out / 'build')]
    return prepare_wrap.wrap(out, locks.LockSet.machine(), argv, Path(a.root), say)


def main(argv=None) -> int:
    p = argparse.ArgumentParser(prog='m4measure', description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest='cmd', required=True)
    s = sub.add_parser('shared')
    s.add_argument('--fixture-locks', help='component seam: the lock pair under this directory, never the machine locks')
    s.add_argument('--held', action='store_true', help='only answer whether the calling process holds the lock already')
    s.set_defaults(func=cmd_shared)
    s = sub.add_parser('facility')
    s.add_argument('--fixture-locks')
    s.set_defaults(func=cmd_facility)
    s = sub.add_parser('verify-inherited')
    s.set_defaults(func=cmd_verify)
    s = sub.add_parser('exclusive')
    s.add_argument('--out', required=True, help='a fresh directory for this execution\'s records')
    s.add_argument('--exec-id')
    s.add_argument('--fixture-locks', help='component seam: the lock pair under this directory, never the machine locks')
    s.add_argument('--wait-cap', type=float, help='fixture seam only: a lower admission budget than 30 s')
    s.add_argument('--work-s', type=float, help='fixture seam only: a lower work deadline than 3000 s')
    s.add_argument('--cleanup-s', type=float, help='fixture seam only: a lower cleanup deadline than 3300 s')
    s.add_argument('--barrier', help='fixture seam only: the guardian waits for this file before its cleanup')
    s.add_argument('--proof-s', type=float, help='fixture seam only: a lower bound of one cleanup pass than 30 s')
    s.add_argument('--scope-max-s', type=int, help='fixture seam only: a lower RuntimeMaxSec of the work scope than 3600 s')
    mode = s.add_mutually_exclusive_group()
    mode.add_argument('--formal', action='store_true', help='the formal measurement: frozen phase limits required (C5)')
    mode.add_argument('--feasibility', action='store_true', help='C5 observation only; CR caps, no frozen phase limits')
    s.add_argument('--environment', default=os.environ.get('HOH_M4_ENVIRONMENT', str(Path(__file__).resolve().parents[3] / '.hoh-dev/environment.json')))
    s.add_argument('--cpus', type=lambda v: [int(c) for c in v.split(',')], default=[0, 1, 2, 3])
    s.add_argument('--declared-cgroup', action='append',
                   help='component seam only (fixture locks, not --formal): one necessary service or scope cgroup of the '
                        'allow-set; a formal measurement reads m4_reference.declared_cgroups of the frozen environment')
    s.set_defaults(func=cmd_exclusive)
    s = sub.add_parser('guardian')
    s.add_argument('--state', required=True)
    s.add_argument('--socket', required=True)
    s.set_defaults(func=cmd_guardian)
    s = sub.add_parser('phase')
    s.add_argument('name', choices=phases.PHASES)
    s.add_argument('--environment', default=os.environ.get('HOH_M4_ENVIRONMENT', str(Path(__file__).resolve().parents[3] / '.hoh-dev/environment.json')))
    s.add_argument('--dry-run-limits', help='a dry run\'s own limits (JSON); its records say formal=false')
    s.add_argument('--not-executed', help='record a phase the integration dispatcher did not start')
    s.add_argument('--cause-phase')
    s.set_defaults(func=cmd_phase)
    s = sub.add_parser('limits')
    s.add_argument('--environment', default=os.environ.get('HOH_M4_ENVIRONMENT', str(Path(__file__).resolve().parents[3] / '.hoh-dev/environment.json')))
    s.set_defaults(func=cmd_limits)
    s = sub.add_parser('register')
    s.add_argument('item')
    s.set_defaults(func=cmd_register)
    s = sub.add_parser('outer-scope')
    s.add_argument('--name', required=True)
    s.add_argument('--ready')
    s.add_argument('--group', choices=['release'])
    s.set_defaults(func=cmd_outer_scope)
    s = sub.add_parser('verdict')
    s.add_argument('--final', action='store_true')
    s.set_defaults(func=cmd_verdict)
    s = sub.add_parser('teardown')
    s.add_argument('--group', choices=['release'], required=True)
    s.set_defaults(func=cmd_teardown)
    s = sub.add_parser('derive')
    s.add_argument('--evidence')
    s.set_defaults(func=cmd_derive)
    s = sub.add_parser('begin')
    s.add_argument('--evidence')
    s.set_defaults(func=cmd_begin)
    s = sub.add_parser('debug-log')
    s.add_argument('--log', required=True)
    s.add_argument('--evidence')
    s.set_defaults(func=cmd_debug_log)
    s = sub.add_parser('reference')
    s.add_argument('--merge', nargs=2, metavar=('REFERENCE', 'ENVIRONMENT'))
    s.add_argument('--environment', default=os.environ.get('HOH_M4_ENVIRONMENT', str(Path(__file__).resolve().parents[3] / '.hoh-dev/environment.json')))
    s.add_argument('--evidence')
    s.set_defaults(func=cmd_reference)
    s = sub.add_parser('admit')
    s.add_argument('--windows', required=True)
    s.add_argument('--start', type=float, required=True)
    s.add_argument('--end', type=float, required=True)
    s.add_argument('--tree', required=True)
    s.add_argument('--rows')
    s.add_argument('--affected', required=True)
    s.add_argument('--out', required=True)
    s.set_defaults(func=cmd_admit)
    s = sub.add_parser('subrecord')
    s.add_argument('--name', required=True)
    s.add_argument('--record', required=True)
    s.add_argument('--raw', action='append')
    s.set_defaults(func=cmd_subrecord)
    s = sub.add_parser('collect')
    s.add_argument('--evidence', required=True)
    s.set_defaults(func=cmd_collect)
    s = sub.add_parser('fixture-prepare')
    s.add_argument('--out', help='the work directory W: an existing empty directory on the project disk')
    s.add_argument('--root', help='the new fixture root R (it must not exist)')
    s.add_argument('--reap', metavar='W', help='end the scope recorded in W/wrapper.json (its wrapper died)')
    s.set_defaults(func=cmd_fixture_prepare)
    s = sub.add_parser('release', help='dispatch one release phase; fixture verification always uses full constants')
    s.add_argument('phase', choices=phases.PHASES[1:])
    s.add_argument('--environment', default=os.environ.get('HOH_M4_ENVIRONMENT', str(Path(__file__).resolve().parents[3] / '.hoh-dev/environment.json')))
    s.add_argument('--evidence')
    s.add_argument('--setup-only', action='store_true',
                   help='measure: the preparation chain of both paths (steps 1-13) without load (m4_setup_release_paths)')
    s.set_defaults(func=cmd_release)
    argv = list(sys.argv[1:] if argv is None else argv)
    head, tail = (argv[:argv.index('--')], argv[argv.index('--') + 1:]) if '--' in argv else (argv, [])
    a = p.parse_args(head)
    a.command = tail
    return a.func(a)


if __name__ == '__main__':
    sys.exit(main())

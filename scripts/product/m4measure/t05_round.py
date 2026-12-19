"""The serial AC-012-01 release round, after both SSE hosts (Q12).

One Blocks preparation and one PTY. The phase runner and guardian still own the
measure deadline, the private manager and group teardown. Keep setup output
private: only typed identities, public observations and static failures cross out.
"""
from __future__ import annotations

from dataclasses import asdict
import hashlib
import json
import os
from pathlib import Path
import subprocess
import time

import collect
from deadline import Deadline
import owned
import private
import proc
import setup
import t05_judge as judge
from t05_setup import Blocks, ROUND, check
import tui_bind
import tui_chain
import tui_path
import tui_perturb

REPLAY = 't05-replay'


def _drive(chain, d, plan, rec, ledger, arm):
    p = chain.p
    d.mkdir()
    unit = private.tui_unit(p.exec_id, 1)
    argv = tui_path.driver_argv(exe=chain.m4_measure, d=d, project=chain.project, run=chain.load_run,
                                hoh=chain.hoh, unit=unit, slice_name=p.slice, no_expansion=bool(p.no_expansion()),
                                scenario=ROUND, expectations=plan, extra=('--no-capture',) if arm == 'off' else ())
    sock = chain.project / '.hoh/host.sock'
    original = sock.stat()
    scope = tui_path.scope_duty(p, ledger, unit)
    # The launcher creates the driver scope, the driver creates the TUI. On
    # early exit prove both creators stopped before proving the TUI's end.
    driver = ledger.child('t05-driver')
    owned.link(driver.place, scope)
    launch = p.launcher(ROUND, argv, chain.project, d, owner=driver)
    done = Path(launch['exit_file'])
    ready = tui_path.ready_readback(p, launch, d, until=done.exists)
    processes = {'driver': ready['ready']['driver'], 'proxy': ready['proxy']}
    check('proxy', not os.path.samestat(original, sock.stat()), 'socket not replaced')
    if arm:
        watch = tui_perturb.Watch(
            Path('/sys/fs/cgroup' + p.records['slice']['ControlGroup']),
            {name: (row['pid'], row['start_time']) for name, row in processes.items()})
        watch.start()
    proc.write_json(d / 'release', {'released_mono_ns': time.monotonic_ns()})
    read = tui_path.tui_readback(p, d, chain.hoh, until=done.exists)
    processes['tui'] = read['tui']
    rec['ctty'] = read['checks']
    barriers = list(range(1, len(plan['blocks']) + 1))

    def exited():
        if done.exists():
            return True
        if barriers:
            n = barriers[0]
            hold = d / f'hold-240x120-{n}.json'
            if hold.exists():
                check('barrier', json.loads(hold.read_bytes()) == {'id': f't05-append/{n}', 'hold_ms': 0},
                      'wrong append request')
                (chain.agent / f'append-{n}').touch(exist_ok=False)
                proc.write_json(hold.with_suffix('.on'), {'n': n})
                barriers.pop(0)
        return False

    check('driver', Deadline.after(setup.SSE_S).wait(exited, tui_path.STEP_S).ok, 'exit deadline')
    rec['driver_exit'] = int(done.read_text())
    rec['missing_barriers'] = barriers
    if arm:
        rec['watch'] = watch.result()
    check('socket', os.path.samestat(original, sock.stat()) and not (sock.parent / 'm4px.sock').exists(),
          'socket not restored')
    check('exit', not any(proc.alive_as(int(r['pid']), str(r['start_time'])) for r in processes.values()),
          'producer still alive')


def _observe(ev, chain, before, rec):
    at = ev / 'm4' / REPLAY
    model = tui_path.read_run(ev, REPLAY)
    driver, last = judge.replay_check(at)
    plan = rec['expectations']
    check('replay', not model.invalid and json.loads(tui_chain.read(at / 'driver-plan.json')) == plan,
          'invalid model or plan')
    result = judge.release(model, plan)
    rec.update(groups=result.get('groups', []), k4_tool_ns=result.get('k4_tool_ns'), last_recheck_ns=last,
               matrix_reason=result['reason'])
    # A slow kind still needs the common evidence for every other kind.
    check('matrix', result['reason'] in (None, 'FIRST_SCREEN_P95'), 'release matrix rejected')
    # The copy frame is a confirmed predicate over path, length, digest and
    # block identity. The extra source fields come only from the preparation.
    bodies, receipts = {}, {}
    for group in rec['groups']:
        kind = group['kind']
        source = chain.records[kind]
        bodies[kind] = dict(source, raw=(chain.expected / (kind + '.txt')).read_bytes())
        [copy] = [s for s in group['actions'] if s['input'] == 'copy']
        _, target, size, digest, block = copy['expected'].split('/', 4)
        receipts[kind] = dict(source, kind=target, bytes=int(size), sha256=digest, block_id=block,
                              path=str(chain.project / '.hoh/exports' / (digest + '.txt')))
    rec['copies'] = judge.copy_and_commands(
        model, chain.project, bodies, receipts, before, run_id=chain.load_run, candidate_id=chain.c1,
        events=rec['events'], barrier=judge.Barrier(**rec['barrier']), driver=driver, last_recheck_ns=last)
    rec['proxy'] = judge.proxy_pages(model, tool_artifacts=bodies['tool']['artifact_ids'],
                                     driver=driver, last_recheck_ns=last)
    for key in ('copies', 'proxy'):
        check(key, rec[key]['status'] == 'PASS', 'release clause rejected')


def _preparation_settled(chain, run_id):
    """The handoff can precede the verification wakes, especially in release.
    Wait for their actual turns and horizon (ADR-025) before taking the first
    snapshot. A quiet prefix, or a horizon from a previous run, is insufficient.
    """
    check('verification turns', not chain.event_error, 'SSE lost')
    triggers = set()
    for kind in ('iteration.completed', 'milestone_ready', 'release_request'):
        events = chain.matching(kind, run_id)
        if not events:
            return False
        triggers.update(e['seq'] for e in events)
    wakes = {}
    for event in chain.matching('supervisor.woken', run_id):
        payload = event['payload']
        covered = triggers.intersection(payload['event_seqs'])
        if covered:
            triggers -= covered
            wakes[payload['wake']] = event['seq']
    if triggers:
        return False
    attempts = {e['payload']['wake']: e['payload']['attempt_id']
                for e in chain.matching('supervisor.allocated', run_id)}
    states = {e['payload']['attempt_id']: e['payload']['to'] for e in chain.matching('attempt.moved', run_id)}
    horizons = chain.matching('supervisor.horizon', run_id)
    return (bool(horizons) and horizons[-1]['payload']['seq'] >= max(wakes.values())
            and all(states.get(attempts.get(w)) == 'SETTLED' for w in wakes))


def _scenario(ev, chain, rec, ledger, say, arm):
    run_id = chain.build(ev / 'm4/t05/expected')
    ready = Deadline.after(60).wait(lambda: _preparation_settled(chain, run_id))
    check('verification turns', ready.ok, 'preparation not settled')
    snap = chain.snapshot(run_id)
    chain.caught_up(10, snap, 'before T05')
    plan = chain.driver_plan(snap['watermark'])
    before = judge.before_copy(chain.project, chain.records)
    rec.update(expectations=plan, appender=chain.record['appender'], blocks=chain.records,
               before_copy_ns=before.at)
    d = chain.base / 'driver'
    with ledger.child('t05-pty') as active:
        _drive(chain, d, plan, rec, active, arm)
    check('stop', active.ended(), 'unproven driver or TUI end')
    final = chain.snapshot(run_id)
    chain.caught_up(10, final, 'after T05')
    barrier = judge.Barrier(snap['watermark'], final['watermark'], run_id, rec['appender']['attempt_id'])
    # Independent public watermarks. No filtering by message, attempt or run.
    delta = [e for e in chain.events if barrier.first < e['seq'] <= barrier.last]
    window = barrier._matches_window(run_id, delta) and all(e['run_id'] == run_id for e in delta)
    rec.update(barrier=asdict(barrier), events=delta, barrier_ok=window)
    if arm != 'off':
        start = time.monotonic_ns()
        binding = tui_bind.bind_run(ev, d, REPLAY, Deadline.after(setup.SSE_S), say)
        rec['replay_ns'] = time.monotonic_ns() - start
        rec['replay_sha256'] = binding.get('replay_sha256')
        rec['replay_reasons'] = binding['reasons']
        check('replay', binding['valid'], 'capture or replay failed')
        if rec['driver_exit'] != 0:
            _failure_clock(ev / 'm4' / REPLAY, rec)
    else:
        rec['replay_ns'] = None
    check('driver', rec['driver_exit'] == 0, 'nonzero driver exit')
    check('barrier', not rec['missing_barriers'] and window, 'UNEXPECTED_EVENT')
    if arm != 'off':
        _observe(ev, chain, before, rec)
    if arm:
        rec['arm'] = tui_perturb.facts(d, arm, rec['watch'], plan['openings'], blocks=plan)
        if arm == 'on':
            for group in rec['groups']:
                check('perturbation', rec['arm']['kinds'][group['kind']]['p95_ns'] == group['p95_ns'],
                      'journal and replay p95 differ')


def _failure_clock(at, rec):
    """Preserve a partial observation. A timeout has no invented visible time."""
    rows, errors = tui_path.read_driver(at)
    if errors:
        return
    for row in rows:
        if row['kind'] == 'timeout':
            source = rows[row['of']]
            rec['timeout'] = dict(action=source['expected'], elapsed_ns=row['mono_ns'] - source['mono_ns'])
        elif row['kind'] == 'outcome':
            frame = rows[row['of']]
            source = rows[frame['of']]
            if source.get('expected') == 'K4 n tool':
                rec['k4_tool_ns'] = frame['mono_ns'] - source['mono_ns']


def run(ev, priv, hoh, exe, helper, ledger, say, *, arm=None):
    """The caller owns the path ledger and publishes its final readback after close."""
    chain = Blocks(priv, hoh, exe, helper=helper, ledger=ledger)
    chain.host_duty = ledger.register('host', ROUND, stop=chain.stop_host, ended=chain.host_ended)
    rec = dict(mode='component', gate=False, status='FAIL', reason=None, driver_exit=None, groups=[])
    try:
        try:
            _scenario(ev, chain, rec, ledger, say, arm)
        finally:
            try:
                errors = chain.cancel_runs()
                rec['cancel_errors'] = len(errors)
            finally:
                chain.close()
        check('cancel', not errors, 'run cancellation failed')
        rows = [r for r in chain.http_log if r['request']['kind'] == 'CancelRun'
                and r['request']['run_id'] == chain.load_run and r['status'] == 202]
        check('cancel', len(rows) == 1 and judge.cancelled(rows[0], chain.load_run, rows[0]['request']['command_id']),
              'missing or wrong cancellation receipt')
        rec.update(status='PASS', cancel=rows[0])
        if rec.get('matrix_reason'):
            rec.update(status='FAIL', reason=rec['matrix_reason'])
    except setup.StepFailed as exc:
        rec.update(reason='DRIVER_EXIT' if rec['driver_exit'] not in (None, 0) else 'T05_STEP_FAILED',
                   step=exc.step, detail=getattr(exc, 'public_detail', None))
    except private.SetupError as exc:
        rec.update(reason=exc.reason, step='setup')
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError, collect.CollectError,
            tui_chain.Refused, tui_perturb.Unusable) as exc:
        rec.update(reason='T05_INVALID', detail=type(exc).__name__)
    if rec['status'] == 'FAIL':
        rec['preparation'] = dict(events=[[e.get('seq'), e.get('kind')] for e in chain.events],
                                  clients=[[r.get('step'), r.get('exit_code')] for r in chain.record['clients']])
    return rec


def _inputs(evidence, record, refs):
    plan = record['expectations']
    run_id = plan['run_id']
    barrier = judge.Barrier(**record['barrier'])
    cancel = record['cancel']
    if (barrier.first != plan['watermark'] or record['appender']['run_id'] != run_id
            or barrier.attempt_id != record['appender']['attempt_id']
            or record['barrier_ok'] is not True or not barrier._matches_window(run_id, record['events'])
            or any(e['run_id'] != run_id for e in record['events'])
            or not judge.cancelled(cancel, run_id, cancel['request']['command_id'])):
        raise collect.CollectError('T05 event or cancellation identity')
    expected = {f'm4/t05/expected/{k}.{ext}' for k in judge.KINDS for ext in ('txt', 'json')}
    digests = {ref['path']: ref['sha256'] for ref in refs}
    if (set(digests) != expected or set(record['blocks']) != set(judge.KINDS)
            or {p.name for p in (evidence / 'm4/t05/expected').iterdir()} != {Path(p).name for p in expected}):
        raise collect.CollectError('incomplete T05 public bodies')
    for b in plan['blocks']:
        k = b['kind']
        source = record['blocks'][k]
        path = f'm4/t05/expected/{k}'
        raw = tui_chain.read(evidence / (path + '.txt'))
        marker = plan['marker'].encode()
        if (len(raw) != b['bytes'] or (k == 'tool' and len(raw) != 20 << 20)
                or hashlib.sha256(raw).hexdigest() != b['sha256']
                or not marker or raw.find(marker) != b['x1'] or raw.find(marker, b['x1'] + 1) != b['x2']
                or raw.find(marker, b['x2'] + 1) != -1
                or json.loads(tui_chain.read(evidence / (path + '.json'))) != source
                or b['sha256'] != digests[path + '.txt'] or source['X'] != plan['marker']
                or any(source[f] != b[f] for f in ('kind', 'seq', 'block_id', 'sha256', 'bytes', 'x1', 'x2'))
                or any(source[f] != plan[f] for f in ('exec_id', 'run_id', 'project_id', 'candidate_id'))):
            raise collect.CollectError('T05 preparation differs from plan')


def validate(evidence, subcase, *, require_gate=True):
    """Check the record against this execution and return a fresh evaluation.
    A diagnostic component can be inspected separately, never used for admission.
    """
    record = subcase['record']
    if record['gate'] is True:
        if record['mode'] != 'gate' or record.get('measure_exec_id') != subcase['run']['exec_id']:
            raise collect.CollectError('T05 measure identity')
    elif require_gate or record['mode'] != 'component' or 'measure_exec_id' in record:
        raise collect.CollectError('T05 component is not a gate observation')
    paths = [ref['path'] for ref in subcase['files']]
    if len(paths) != len(set(paths)):
        raise collect.CollectError('duplicate T05 artifact')
    slow = record.get('reason') == 'FIRST_SCREEN_P95' and record.get('status') == 'FAIL'
    if not slow and record.get('status') == 'FAIL' and record.get('reason'):
        return dict(status='FAIL', reason=record['reason'])
    try:
        plan = record['expectations']
        resources = record['resources']
        if ((not slow and (record['status'] != 'PASS' or record['reason'] is not None))
                or type(record['driver_exit']) is not int or record['driver_exit'] != 0
                or not resources or not owned.all_ended(resources)
                or not {'host', 'scope', 'unit'} <= {r['kind'] for r in resources}
                or any(r['stop']['ok'] is not True for r in resources if r['kind'] == 'host')
                or record['replay_reasons'] != [] or record['missing_barriers'] != []
                or record['cancel_errors'] != 0
                or record['ctty']['ctty_is_slave'] is not True
                or any(ok is not True for ok in record['ctty'].values())
                or record['copies']['status'] != 'PASS' or record['copies']['copies'] != len(judge.KINDS)
                or record['copies']['commands'] != 0 or record['proxy']['status'] != 'PASS'
                or plan['exec_id'] != subcase['run']['exec_id']):
            raise collect.CollectError('T05 execution, exit or resources')
        _inputs(evidence, record, subcase['files'])
        model = tui_path.read_run(evidence, REPLAY)
        if (model.invalid or record['replay_sha256'] != model.source.replay_sha256
                or json.loads(tui_chain.read(evidence / 'm4' / REPLAY / 'driver-plan.json')) != plan):
            raise collect.CollectError('T05 unbound replay or plan')
        driver, last = judge.replay_check(evidence / 'm4' / REPLAY)
        evaluated = judge.evaluate(model, record, driver, last)
        if slow and evaluated['status'] != 'FAIL':
            raise collect.CollectError('T05 unconfirmed failure')
        return evaluated
    except (ValueError, OSError, KeyError, TypeError, AttributeError, IndexError, OverflowError,
            RecursionError, tui_chain.Refused) as exc:
        raise collect.CollectError('malformed T05 record') from exc

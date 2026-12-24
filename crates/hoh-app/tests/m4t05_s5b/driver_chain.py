# After m4measure_bound::BOUND. Real product host, TUI, driver and replay, scripted native roles.
import copy
import json
import os
from pathlib import Path
import shlex
import signal
import subprocess
import sys
import time
import uuid

import owned
import private
import proc
import setup
import t05_round
import t05_setup
import tui_bind
import tui_path

# S5B3-K4-01: also run this two-opening PTY probe with the release product
# and driver. This is a functional regression, never an 800-opening sample.
assert sys.argv[6] in ('debug', 'release')
release = sys.argv[6] == 'release'


def only(rows, kind):
    [row] = (r for r in rows if r['kind'] == kind)
    return row


def observed(rows):
    """Rebuild the sample clock directly from ordered journal links."""
    frames = {}
    inputs = []
    checked = set()
    hit = {}
    for i, row in enumerate(rows):
        assert row['seq'] == i
        if row['kind'] == 'input':
            inputs.append(i)
        elif row['kind'] == 'out':
            read = row['read_ns']
        elif row['kind'] == 'frame':
            frames[i] = read
        elif row['kind'] == 'outcome':
            frame = rows[row['of']]
            assert row['status'] == 'seen' and frame['kind'] == 'frame'
            if rows[frame['of']]['kind'] == 'input':
                assert frame['of'] not in hit
                hit[frame['of']] = frame
        elif row['kind'] == 'check':
            assert row['ok']
            checked.add(row['of'])
    assert inputs and list(hit) == inputs and checked.issuperset(inputs), 'input, frame and check sets'
    return [(rows[i], frames[hit[i]['seq']], hit[i]) for i in inputs]


def matrix(model, rows, plan):
    assert tui_path.sealed(model) and not model.invalid, 'normal run must seal'
    [(_, samples)] = model.samples
    inputs = observed(rows)
    assert len(samples) == len(inputs)
    opened, copies = [], []
    assert sum(s.expected == 'K4 n tool' for s in samples) == 1, 'one K4 n tool sample'
    for sample, (sent, read, frame) in zip(samples, inputs):
        assert (sample.start, sample.read, sample.visible) == (sent['mono_ns'], read, frame['mono_ns'])
        assert sample.start <= read < sample.visible
        if sample.expected == 'K4 n tool':
            print('K4 n tool ns', sample.visible - sample.start, flush=True)
            if release:
                assert sample.visible - sample.start <= 2_000_000_000, 'K4 n tool first visible effect'
        else:
            assert sample.visible - sample.start <= 2_000_000_000, 'ordinary input deadline'
        if sample.expected.startswith('t05-first/'):
            opened.append((sample.input, sample.expected))
        if sample.input == 'copy':
            copies.append(sample.expected)
    assert opened == [(key, f"t05-first/{b['kind']}/{n}/{b['sha256']}/{b['block_id']}")
                      for b in plan['blocks'] for n, key in enumerate(['double_click', 'enter'], 1)]
    assert copies == [f"t05-copy/{b['kind']}/{b['bytes']}/{b['sha256']}/{b['block_id']}" for b in plan['blocks']]
    assert [r['outcome'] for r in rows if r['kind'] == 'settle'] == ['quiet', 'quiet']
    # Diagnostic only. These gaps include ordinary processing as well as any
    # history or split-frame wait. Keep M1's existing double-click guard separate.
    gaps = dict(scroll=0, click=0, double_click=0, wheel=0, arrow=0)
    for (_, _, frame), (sent, _, _) in zip(inputs, inputs[1:]):
        if sent['key'] in gaps:
            gaps[sent['key']] += sent['mono_ns'] - frame['mono_ns']
    print('before row inputs ns', gaps, flush=True)
    print('driver samples', len(samples), 'openings', len(opened), 'copies', len(copies), flush=True)


def tamper(d, exe):
    # Replay copies, never rewrite or reuse the original capture.
    bad = d.parent / 'changed'
    bad.mkdir()
    for name in tui_bind.SEALED:
        data = (d / name).read_bytes()
        (bad / name).write_bytes(data + (b' ' if name == 'driver-plan.json' else b''))
    result = subprocess.run([exe, 'replay', '--dir', bad], stdin=subprocess.DEVNULL,
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=120)
    report = json.loads((bad / 'replay.json').read_bytes())
    assert result.returncode != 0 and not report['driver']['verdict']['valid']
    assert any(p['reason'] == 'plan_digest' for p in report['driver']['verdict']['problems']), 'plan digest'
    assert 'journal' not in report['driver'] and 'journal' not in report


def refused_plans(chain, p, root, hoh, exe, expected):
    # Exercise the actual CLI before it could own the host socket. No caller-selected
    # actions, duplicate fields, unbound identifiers or smaller release sample counts.
    socket = chain.project / '.hoh/host.sock'
    original = socket.stat()
    for i, (field, why) in enumerate((('action', b'unknown field'), ('missing', b'missing field'),
                                      ('duplicate', b'duplicate field'), ('run', b'options'),
                                      ('scenario', b'options'), ('count', b'invalid T05 plan')), 1):
        d = root / ('closed-' + field)
        d.mkdir()
        argv = tui_path.driver_argv(exe=exe, d=d, project=chain.project, run=chain.load_run, hoh=hoh,
                                    unit=private.tui_unit(p.exec_id, i), slice_name=p.slice,
                                    no_expansion=bool(p.no_expansion()), scenario='t05-blocks', expectations=expected)
        file = Path(argv[argv.index('--plan') + 1])
        plan = json.loads(file.read_bytes())
        if field == 'action':
            plan['blocks'][0]['key'] = 'enter'
        if field == 'missing':
            del plan['blocks'][0]['sha256']
        if field == 'run':
            plan['run_id'] += '-stale'
        if field == 'scenario':
            argv[argv.index('--scenario') + 1] = 'other'
        if field == 'count':
            plan['openings'] = 99
        if field in ('action', 'missing', 'duplicate', 'count'):
            # Keep an independent admission guard behind deserialization, including
            # for a mutant that accepts unknown fields. Require the earlier error.
            argv += ['--inputs', '1']
        text = json.dumps(plan)
        if field == 'duplicate':
            text = '{"scenario": "t05-blocks", ' + text[1:]
        file.write_text(text, encoding='utf-8')
        result = subprocess.run(argv, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                stderr=subprocess.PIPE, timeout=15)
        assert result.returncode == 1 and why in result.stderr, ('plan not rejected', field)
        assert os.path.samestat(original, socket.stat()) and not (d / 'ready.json').exists()
    print('closed plan refusals', i, flush=True)


def run_case(chain, p, root, hoh, exe, expected, case, number):
    d = root / case
    d.mkdir()
    plan = copy.deepcopy(expected)
    if case == 'required':
        # The heading and identity will be right. The first actual body row cannot match.
        plan['blocks'][0]['head'][1] += ' missing'
    unit = private.tui_unit(p.exec_id, number)
    argv = tui_path.driver_argv(exe=exe, d=d, project=chain.project, run=chain.load_run, hoh=hoh,
                                unit=unit, slice_name=p.slice, no_expansion=bool(p.no_expansion()),
                                scenario='t05-blocks', expectations=plan)
    # Same debug functional wait as matrix.rs for scanning 20 MiB. No timing result from
    # this two-opening component is a release sample. Keep the ordinary input bound below.
    if case == 'normal' and not release:
        argv += ['--bound-ms', '12000']
    if case == 'timeout':
        argv += ['--first-screen-s', '0']
    sock = chain.project / '.hoh/host.sock'
    original = sock.stat()
    with owned.Owned('t05-' + case) as ledger:
        tui_path.scope_duty(p, ledger, unit)
        launch = p.launcher('t05-' + case, argv, chain.project, d, owner=ledger)
        done = Path(launch['exit_file'])
        ready = tui_path.ready_readback(p, launch, d, until=done.exists)
        assert not os.path.samestat(original, sock.stat())
        driver = ready['ready']['driver']
        processes = [driver, ready['proxy']]
        proc.write_json(d / 'release', {'released_mono_ns': time.monotonic_ns()})
        if case != 'timeout':
            read = tui_path.tui_readback(p, d, hoh, until=done.exists)
            assert all(read['checks'].values()) and read['checks']['ctty_is_slave']
            processes.append(read['tui'])
        if case == 'cancel':
            pid = int(driver['pid'])
            assert pid > 1 and proc.alive_as(pid, str(driver['start_time']))
            os.kill(pid, signal.SIGTERM)
        barriers = list(range(1, len(plan['blocks']) + 1))
        next_barrier = 0
        limit = time.monotonic() + 300
        while not done.exists() and time.monotonic() < limit:
            if case == 'normal' and next_barrier < len(barriers):
                n = barriers[next_barrier]
                hold = d / f'hold-240x120-{n}.json'
                if hold.exists():
                    obj = json.loads(hold.read_bytes())
                    assert obj == {'id': f't05-append/{n}', 'hold_ms': 0}
                    (chain.agent / f'append-{n}').touch(exist_ok=False)
                    proc.write_json(hold.with_suffix('.on'), {'n': n})
                    next_barrier += 1
            time.sleep(0.02)
        assert done.exists(), f'driver deadline {case}'
        status = int(done.read_text())
        assert os.path.samestat(original, sock.stat()) and not (sock.parent / 'm4px.sock').exists()
        for process in processes:
            assert not proc.alive_as(int(process['pid']), str(process['start_time'])), 'process survived'
        group = p.records['slice']['ControlGroup'].rstrip('/') + '/' + unit + '.scope'
        assert not private.subtree_pids(group), 'TUI scope still populated'
        model, said = bound(d, str(exe))
        assert not said, (f'{case} replay refused', said, tui_path.read_driver(d)[1][:5],
                          tui_path.read_proxy(d)[1][:5])
        rows, errors = tui_path.read_driver(d)
        proxy, problems = tui_path.read_proxy(d)
        assert not errors and not problems
        assert rows == [json.loads(line) for line in (d / 'driver.jsonl').read_bytes().splitlines()]
        assert proxy == [json.loads(line) for line in (d / 'proxy.jsonl').read_bytes().splitlines()]
        assert json.loads((d / 'driver-plan.json').read_bytes()) == plan
        assert only(rows, 'hangup')['master_closed'] and not only(rows, 'tui_exit')['killed']
        assert only(proxy, 'swap_back')['restored'] and only(rows, 'proxy_exit')['exit'] == 0
        assert all(r['method'] == 'GET' for r in proxy if r['kind'] == 'request')
        assert only(rows, 'exit')['status'] == status
        stops = [r['why'] for r in rows if r['kind'] == 'stop']
        if case == 'timeout':
            assert status == 1 and stops == ['error: the TUI drew no first screen']
            assert not any(r['kind'] in ('registered', 'input', 'tui') for r in rows)
        elif case == 'cancel':
            assert status == 143 and stops == ['signal']
        elif case == 'required':
            # An earlier required input can stop with the same status. Keep its predicate in the failure.
            timed_out = [rows[r['of']]['key'] for r in rows if r['kind'] == 'timeout']
            assert status == 1 and len(stops) == 1 and stops[0].startswith('predicate:'), (
                'heading cannot pay', status, stops)
            assert '(header and first line only)' in stops[0], ('wrong body must be visible', stops, timed_out)
            assert timed_out == ['double_click'], ('body predicate', stops, timed_out)
        else:
            if stops:
                print('normal barriers released', next_barrier, flush=True)
                for outcome in (r for r in rows if r['kind'] == 'outcome' and r['status'] == 'seen'):
                    frame = rows[outcome['of']]
                    sent = rows[frame['of']]
                    if sent.get('expected') == 'K4 n tool':
                        print('K4 n tool before stop ns', frame['mono_ns'] - sent['mono_ns'], flush=True)
            for timeout in (r for r in rows if r['kind'] == 'timeout'):
                sent = rows[timeout['of']]
                if release and sent.get('expected') == 'K4 n tool':
                    elapsed = timeout['mono_ns'] - sent['mono_ns']
                    raise AssertionError(f'K4 n tool: no x2 frame within 2 s (timeout at {elapsed} ns)')
            assert status == 0 and not stops, ('normal driver stop', stops)
            assert next_barrier == len(barriers)
            matrix(model, rows, plan)
            tamper(d, exe)
    assert owned.all_ended(ledger.rows())
    print(case, 'exit', status, 'replayed, socket restored, no process, ctty or ledger residue', flush=True)


def component(root, hoh, test, exe):
    index = root / 'index'
    index.write_text('#!/bin/sh\n[ "$1" = spec-index ] || exit 2\n'
                     'HOH_T05_SPEC_INDEX=1 exec ' + shlex.quote(str(test)) +
                     ' --exact t05::test_012_01_seventh_role_and_eight_product_blocks\n')
    index.chmod(0o755)
    registered = []
    p = private.Private(root, uuid.uuid4().hex[:16], register=registered.append)
    try:
        p.start()
        p.start_slice()
        with owned.Owned('t05-driver') as ledger:
            chain = t05_setup.Blocks(p, hoh, index, helper=root / 'no-helper', ledger=ledger)
            chain.host_duty = ledger.register('host', 't05-blocks', stop=chain.stop_host, ended=chain.host_ended)
            try:
                run = chain.build(root / 'expected')
                if release:
                    assert Deadline.after(60).wait(lambda: t05_round._preparation_settled(chain, run)).ok
                snapshot = chain.snapshot(run)
                chain.caught_up(10, snapshot, 'driver')
                plan = chain.driver_plan(snapshot['watermark'], openings=2)
                refused_plans(chain, p, root, hoh, exe, plan)
                for i, case in enumerate(('timeout', 'cancel', 'required', 'normal'), 1):
                    run_case(chain, p, root, hoh, exe, plan, case, i)
                final = chain.snapshot(run)
                chain.caught_up(10, final, 'barriers')
                first = plan['watermark']
                events = [e for e in chain.events if first < e['seq'] <= final['watermark']]
                appender = chain.record['appender']['attempt_id']
                assert [e['seq'] for e in events] == list(range(first + 1, first + 9))
                assert all(e['run_id'] == run and e['kind'] == 'public.message' and e['attempt_id'] == appender
                           and e['payload']['attempt_id'] == appender for e in events)
                assert [e['payload']['text'] for e in events] == [f't05 appended block {n}' for n in range(1, 9)]
                assert len({e['payload']['block_id'] for e in events}) == 8
            finally:
                errors = chain.cancel_runs()
                chain.close()
                assert not errors, 'cancellation failed'
        assert owned.all_ended(ledger.rows())
    finally:
        assert not p.close()['problems'], 'manager cleanup'


try:
    component(*map(Path, sys.argv[2:6]))
except (setup.StepFailed, private.SetupError) as error:
    raise AssertionError(getattr(error, 'step', None) or getattr(error, 'reason', None)) from None

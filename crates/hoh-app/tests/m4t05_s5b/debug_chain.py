"""Own the seven-role product fixture for the Rust debug PTY. No terminal input here."""
from collections import Counter
from contextlib import contextmanager
import json
import os
import subprocess
from pathlib import Path
import select
import shlex
import sys
import uuid

sys.path.insert(0, '../../scripts/product/m4measure')
import owned
import private
import setup
import t05_setup
import t05_judge
import proc
import tui_path


def paints(path):
    trace = path.read_text().splitlines()
    samples = [json.loads(line.removeprefix('owners ')) for line in trace if line.startswith('owners ')]
    assert len(samples) == sum(line.startswith('queue ') for line in trace)
    assert t05_judge._owners_ok(samples), 'invalid owner sample or peak'
    peak = samples[-1]['peak']
    assert 0 < peak[0] <= 1000 and 0 < peak[1] <= 4194304 and 0 < peak[3] <= 1000
    assert 0 < peak[25] <= 1000 and 0 < peak[29] <= 4194304
    assert 0 < peak[31] <= 2 and 0 < peak[55] <= 2
    return dict(paints=len(samples), descriptors=peak[0], body=peak[1], parts=peak[3],
                block_slots=peak[31], page_slots=peak[55], reserved=peak[30])


def turns(chain, run):
    received = {row['wake']['attempt_id'] for row in chain.fixture_rows('commander.jsonl')
                if row['wake']['run_id'] == run and not row['messages']}
    states = {e['payload']['attempt_id']: e['payload']['to'] for e in chain.matching('attempt.moved', run)}
    assert received and all(states.get(x) == 'SETTLED' for x in received), 'later Commander turn did not settle'
    assert not any(e['attempt_id'] in received for e in chain.matching('public.gap', run))
    return dict(later=len(received), settled=len(received))


@contextmanager
def counted(exe, project, d):
    """Same standalone proxy and replay as m4measure_tui::Proxy, around only the PTY.

    This is the debug POST count. No driver timings, Model or release verdict
    can be obtained from this producer alone.
    """
    d.mkdir()
    log, ready = d / 'proxy.jsonl', d.parent / 'proxy-ready.json'
    sock = project / '.hoh/host.sock'
    original = sock.stat()
    facts = {}
    args = [exe, 'proxy', '--project', project, '--log', log, '--capture', d,
            '--token-file', project / '.hoh/host.json', '--ready', ready, '--parent', str(os.getpid())]
    child = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    pid = child.pid
    start = proc.start_time(pid)
    try:
        tui_path.wait_json(ready, 20, until=lambda: child.poll() is not None)
        assert not os.path.samestat(original, sock.stat())
        yield facts
    finally:
        if child.poll() is None:
            assert pid > 1 and proc.alive_as(pid, start)
            child.terminate()
        assert child.wait(timeout=30) == 0 and not proc.alive_as(pid, start)
        assert os.path.samestat(original, sock.stat())
    status = subprocess.run([exe, 'replay', '--dir', d, '--log', log], stdin=subprocess.DEVNULL,
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90)
    if status.returncode != 0:
        report = json.loads((d / 'replay.json').read_bytes())
        raise AssertionError((status.returncode, report['verdict']['reasons'], 'driver' in report))
    rows, errors = tui_path.read_proxy(d)
    assert not errors, 'debug proxy replay failed'
    assert [r['restored'] for r in rows if r['kind'] == 'swap_back'] == [True]
    requests = [r for r in rows if r['kind'] == 'request']
    assert requests and all(r['method'] == 'GET' for r in requests)
    assert not any(r['kind'] in ('command', 'invalid') for r in rows)
    assert any(r['path'].startswith('/v1/artifacts/') for r in requests)
    facts.update(get=len(requests), commands=0, restored=True)


def run(root, hoh, test, example):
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
        with owned.Owned('t05-pty') as ledger:
            chain = t05_setup.Blocks(p, hoh, index, helper=root / 'no-helper', ledger=ledger, debug_decision=True)
            chain.host_duty = ledger.register('host', 't05-blocks', stop=chain.stop_host, ended=chain.host_ended)
            try:
                load = chain.build(root / 'expected')
                snapshot = chain.snapshot(load)
                chain.caught_up(10, snapshot, 'pre-attach')
                first = snapshot['watermark']
                # Count only this Run at the attach watermark. Project seqs can have gaps.
                attach_events = sum(e.get('run_id') == load and e['seq'] <= first for e in list(chain.events))
                n = len(chain.http_log)
                before = t05_judge.before_copy(chain.project, chain.records)
                with counted(example, chain.project, root / 'capture') as counts:
                    print(json.dumps(dict(project=str(chain.project), run=load, agent=str(chain.agent),
                                          first=first, attach_events=attach_events, exec_id=p.exec_id,
                                          before_copy=before.at)), flush=True)
                    if not select.select([sys.stdin], [], [], 900)[0]:
                        raise AssertionError('missing PTY close')
                    success = sys.stdin.readline() == 'closed\n'
                snapshot = chain.snapshot(load)
                chain.caught_up(10, snapshot, 'final append')
                last = snapshot['watermark']
                events = [e for e in chain.events if first < e['seq'] <= last]
                assert [e['seq'] for e in events] == list(range(first+1, last+1))
                assert all(e['run_id'] == load for e in events)
                messages = [e['payload'] for e in events if e['kind'] == 'public.message'
                            and e['payload'].get('attempt_id') == chain.record['appender']['attempt_id']]
                summary = dict(proxy=counts, turns=turns(chain, load), first=first, last=last, kinds=dict(Counter(e['kind'] for e in events)),
                               order=[e['kind'] for e in events],
                               appended=[m['text'] for m in messages], blocks=len({m['block_id'] for m in messages}))
                if success or len(messages) == 8:
                    summary['owners'] = paints(root / 'transport')
                print(json.dumps(summary), flush=True)
                assert not chain.event_error and len(chain.http_log) == n
                assert not any(e['kind'] in ('public.tool_started', 'evidence.recorded', 'command.rejected')
                               or 'command_id' in e['payload'] for e in events)
            finally:
                errors = chain.cancel_runs()
                chain.close()
                assert not errors, 'cancellation failed'
            [cancel] = chain.http_log[n:]
            request, answer = cancel['request'], cancel['response']
            assert t05_judge.cancelled(cancel, load, request['command_id'])
            assert request['kind'] == 'CancelRun' and request['run_id'] == load
            assert cancel['status'] == 202 and answer['status'] == 'ACCEPTED'
            assert answer['run_id'] == load and answer['command_id'] == request['command_id']
            assert chain.snapshot(load)['state'] == 'CANCELLED'
        assert owned.all_ended(ledger.rows())
    finally:
        assert not p.close()['problems'], 'manager cleanup failed'


if __name__ == '__main__':
    try:
        run(*map(Path, sys.argv[1:]))
    except setup.StepFailed as error:
        print('fixture step failed', error.step, getattr(error, 'public_detail', ''), file=sys.stderr)
        raise SystemExit(1) from None
    except private.SetupError as error:
        print('private setup failed', error.reason, file=sys.stderr)
        raise SystemExit(1) from None

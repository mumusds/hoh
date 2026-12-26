"""The t10-block round's Claude fixture (tui_setup.py): the SSE fixture's wire (fixtures/claude), its own Commander plan (two
reader Tasks for the project's one requirement) and an appender that runs one event burst per barrier file, then ends.

argv: <base fixture> <requirement> <state dir> <recordings> <m4_measure> <mode> <claude args...>. Product+synthetic, never
live.
"""
import hashlib
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
import re
import subprocess
import sys
import time
import uuid


def decisions(prompt, wake):
    state, run = wake['Run 状态'], wake['run_id']
    order = ['CREATED', 'DISCOVERING', 'SPECIFYING', 'READY', 'RUNNING']
    payloads = []

    def task(suffix, role):
        return dict(task_id=run + '-' + suffix, title='t10 ' + role, role=role, writer=False, depends_on=[],
                    requirement_ids=[REQUIREMENT])
    if 'm4 load' in prompt and state in order[:-1]:
        for target in order[order.index(state) + 1:]:
            if target == 'READY':
                payloads.append(dict(kind='create_tasks', plan=dict(tasks=[task('tool', 't10reader'),
                                                                           task('append', 'researcher')])))
            payloads.append(dict(kind='transition_run', to_state=target))
    digest = re.search(r'spec_sha256：([0-9a-f]{64})', prompt)
    messages = []
    for i, payload in enumerate(payloads):
        key = 't10-' + hashlib.sha256(wake['attempt_id'].encode()).hexdigest()[:20] + f'-{i}'
        messages.append(dict(nonce=wake['nonce'], message=dict(
            schema_version='1.0', message_id=key, run_id=run, task_id=wake['task_id'],
            attempt_id=wake['attempt_id'], sender_role='commander', recipient_role='runtime',
            role_epoch=int(wake['role_epoch']), correlation_id=key, causation_id=wake.get('causation_id'),
            idempotency_key=key, expected_revision=int(wake['expected_revision']) + i,
            spec_sha256=digest.group(1) if digest else '0' * 64, candidate_id=None, kind='decision', payload=payload)))
    return 't10 decisions\n```hoh-decisions\n' + '\n'.join(map(json.dumps, messages)) + '\n```'


def burst(n, load, ident):
    """The `n`th burst: a run of the load with ids of its own (the product takes a repeated native id once). It waits for the
    orchestrator's word before its first line and leaves its ledger (tui_setup.CloneChain.ask_burst, witness)."""
    sys.stdout.flush()
    argv = [str(base.M4_MEASURE), 'agent', '--mode', 'load', '--load-id', str(n), '--rate', str(load['rate']),
            '--count', str(load['events']), '--bytes', '64', '--session', base.SESSION,
            '--record', str(base.ROOT / 't10-load.jsonl'), '--ident', json.dumps(dict(ident, burst=n), ensure_ascii=False),
            '--release', str(base.ROOT / f't10-load-{n}.release'), '--ledger', str(base.ROOT / f't10-load-{n}.json')]
    code = subprocess.run(argv, stdin=subprocess.DEVNULL).returncode
    if code:
        raise SystemExit(f't10 load exited {code}')


def turn(prompt):
    answer = original_turn(prompt)
    ident = base.section(prompt, '#### 本次 Attempt')
    if answer is not None or ident.get('role') != 'researcher':
        return answer
    print(json.dumps(dict(type='assistant', session_id=base.SESSION, uuid=str(uuid.uuid4()), parent_tool_use_id=None,
                          message=dict(model='claude-opus-5-5', id='msg_t10_ready', type='message', role='assistant',
                                       content=[dict(type='text', text='t10 appender ready')], stop_reason=None))),
          flush=True)
    base.record('t10-append.jsonl', dict(attempt_id=ident['attempt_id'], run_id=ident['run_id']))
    deadline = time.monotonic() + 1200
    taken = 0
    while time.monotonic() < deadline:   # an early teardown cancels this Attempt
        barrier = base.ROOT / f't10-burst-{taken + 1}'
        if barrier.exists():
            taken += 1
            burst(taken, json.loads(barrier.read_text()), ident)
        elif (base.ROOT / 't10-append-end').exists():
            base.result(ident)
            return 't10 appender done'
        time.sleep(0.01)
    raise SystemExit('t10 teardown deadline')


if __name__ == '__main__':
    # The extensionless fixture expects state, recordings, example, developer mode and then its own argv.
    launcher, REQUIREMENT = sys.argv.pop(1), sys.argv.pop(1)
    spec = spec_from_loader('t10_base', SourceFileLoader('t10_base', launcher))
    base = module_from_spec(spec)
    spec.loader.exec_module(base)
    original_turn = base.turn
    base.turn, base.commander = turn, decisions
    base.main()

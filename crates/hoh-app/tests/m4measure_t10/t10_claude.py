"""The small t10-block project's Claude fixture: the SSE fixture's wire and CTO (scripts/product/m4measure/fixtures/
claude), its own Commander plan (two reader Tasks) and an appender that runs one event burst per barrier file.

argv: <base fixture> <state dir> <recordings> <m4_measure> <mode> <claude args...>. Product+synthetic, never live.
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
                    requirement_ids=['REQ-901'])
    if 'm4 load' in prompt and state in order[:-1]:
        for target in order[order.index(state) + 1:]:
            if target == 'READY':
                payloads.append(dict(kind='create_tasks', plan=dict(tasks=[task('tool', 't05reader'),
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
    """One burst: the load's native lines, their ids this burst's own (the product takes a repeated id once)."""
    argv = [str(base.M4_MEASURE), 'agent', '--mode', 'load', '--rate', str(load['rate']), '--count', str(load['events']),
            '--bytes', '64', '--session', base.SESSION, '--record', str(base.ROOT / 't10-load.jsonl'),
            '--ident', json.dumps(ident, ensure_ascii=False)]
    with subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, text=True) as agent:
        for line in agent.stdout:
            for old, new in (('"00000000-0000-', f'"00000000-{n:04}-'), ('"msg_m4_', f'"msg_m4_{n}_'),
                             ('"toolu_m4_', f'"toolu_m4_{n}_')):
                line = line.replace(old, new)
            sys.stdout.write(line)
            sys.stdout.flush()
    if agent.returncode:
        raise SystemExit(f't10 load exited {agent.returncode}')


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
    while time.monotonic() < deadline:   # the teardown cancels this attempt
        barrier = base.ROOT / f't10-burst-{taken + 1}'
        if barrier.exists():
            taken += 1
            load = json.loads(barrier.read_text())
            burst(taken, load, ident)
        time.sleep(0.01)
    raise SystemExit('t10 teardown deadline')


if __name__ == '__main__':
    launcher = sys.argv.pop(1)
    spec = spec_from_loader('t10_base', SourceFileLoader('t10_base', launcher))
    base = module_from_spec(spec)
    spec.loader.exec_module(base)
    original_turn = base.turn
    base.turn, base.commander = turn, decisions
    base.main()

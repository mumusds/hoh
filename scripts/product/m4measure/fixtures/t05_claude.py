"""The t05-blocks project's Claude fixture. Reuse the SSE fixture's wire, CTO and verifier."""
import hashlib
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
from pathlib import Path
import re
import subprocess
import sys
import time
import uuid


def text(kind, x):
    return x + '\n' + ''.join(f'{kind} · {i:04} public text\n' for i in range(200)) + x


def decisions(prompt, wake):
    state, run = wake['Run 状态'], wake['run_id']
    order = ['CREATED', 'DISCOVERING', 'SPECIFYING', 'READY', 'RUNNING']
    payloads = []

    def task(suffix, role, deps=()):
        return dict(task_id=run + '-' + suffix, title='t05 ' + role, role=role, writer=role == 'developer',
                    depends_on=[run + '-' + d for d in deps], requirement_ids=['REQ-901'])

    if 'm4 load' in prompt and state in order[:-1]:
        for target in order[order.index(state) + 1:]:
            if target == 'READY':
                # The waiting task has a stable identity, no lease, and both public dependency lists.
                # Pin the same dependency in the first and last entries of the applied decision.
                tasks = [task(X, 'researcher', ['work']), task('work', 'developer'),
                         task('tool', 't05reader', ['work']), task('target', 'researcher', [X, 'work'])]
                payloads.append(dict(kind='create_tasks', plan=dict(tasks=tasks)))
            payloads.append(dict(kind='transition_run', to_state=target))
    digest = re.search(r'spec_sha256：([0-9a-f]{64})', prompt)
    messages = []
    for i, payload in enumerate(payloads):
        key = 't05-' + hashlib.sha256(wake['attempt_id'].encode()).hexdigest()[:20] + f'-{i}'
        messages.append(dict(nonce=wake['nonce'], message=dict(
            schema_version='1.0', message_id=key, run_id=run, task_id=wake['task_id'],
            attempt_id=wake['attempt_id'], sender_role='commander', recipient_role='runtime',
            role_epoch=int(wake['role_epoch']), correlation_id=key, causation_id=wake.get('causation_id'),
            idempotency_key=key, expected_revision=int(wake['expected_revision']) + i,
            spec_sha256=digest.group(1) if digest else '0' * 64, candidate_id=None, kind='decision', payload=payload)))
    base.record('commander.jsonl', dict(wake=wake, messages=messages))
    return 't05 decisions\n```hoh-decisions\n' + '\n'.join(map(json.dumps, messages)) + '\n```'


def emit(name, body):
    print(json.dumps(dict(type='assistant', session_id=base.SESSION, uuid=str(uuid.uuid4()),
                          parent_tool_use_id=None, message=dict(model='claude-opus-5-5', id='msg_t05_' + name,
                          type='message', role='assistant', content=[dict(type='text', text=body)],
                          stop_reason=None))), flush=True)


def work(ident):
    emit('message', text('message', X))
    source = 't05-work.txt'
    Path(source).write_text(text('diff', X) + '\n', encoding='utf-8')
    git = ['git', '-c', 'user.name=fixture', '-c', 'user.email=fixture@example.invalid']
    for args in (['add', source], ['commit', '-qm', 't05 work']):
        subprocess.run(git + args, check=True, stdout=sys.stderr, timeout=30)
    base.result(ident)
    return 'fixture work done'


def turn(prompt):
    answer = original_turn(prompt)
    ident = base.section(prompt, '#### 本次 Attempt')
    if answer is None and ident.get('role') == 'researcher':
        # A separate, already running native source for the later PTY barriers. No SendInput.
        emit('ready', 't05 appender ready')
        base.record('t05-append.jsonl', dict(attempt_id=ident['attempt_id'], run_id=ident['run_id']))
        deadline = time.monotonic() + 1200
        barriers = ['append-' + str(i) for i in range(1, 9)]
        for n, barrier in enumerate(barriers, 1):
            while not (base.ROOT / barrier).exists():
                if time.monotonic() >= deadline:
                    raise SystemExit('t05 append deadline')
                time.sleep(0.05)
            emit(str(n), f't05 appended block {n}')
        # Do not let the scheduler release the pending target inside the observation window.
        # The normal teardown cancels this attempt after the eighth append.
        while time.monotonic() < deadline:
            time.sleep(0.1)
        raise SystemExit('t05 teardown deadline')
    return answer


if __name__ == '__main__':
    # The extensionless fixture expects state, recordings, example, developer mode and then its own argv.
    launcher = sys.argv.pop(1)
    spec = spec_from_loader('t05_base', SourceFileLoader('t05_base', launcher))
    base = module_from_spec(spec)
    spec.loader.exec_module(base)
    X = (base.ROOT / 'marker').read_text()
    original_turn = base.turn
    base.turn, base.commander, base.load = turn, decisions, work
    base.main()

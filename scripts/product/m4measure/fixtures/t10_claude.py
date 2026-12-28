"""The t10-block round's Claude fixture (tui_setup.py): the SSE fixture's wire (fixtures/claude), its own Commander plan (two
reader Tasks for the project's one requirement) and an appender that runs one event burst per barrier file, then ends.

argv: <base fixture> <requirement> <state dir> <recordings> <m4_measure> <mode> <claude args...>. Product+synthetic, never
live.
"""
import hashlib
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
import uuid

keys = False    # full round only, set by tui_setup


def decisions(prompt, wake):
    state, run = wake['Run 状态'], wake['run_id']
    order = ['CREATED', 'DISCOVERING', 'SPECIFYING', 'READY', 'RUNNING']
    payloads = []

    def task(suffix, role):
        return dict(task_id=run + '-' + suffix, title='t10 ' + role, role=role, writer=False, depends_on=[],
                    requirement_ids=[REQUIREMENT])
    readers = [task('tool', 't10reader'), task('append', 'researcher')]
    if keys:
        # The whole block goes first. The window reader can take its slot once that reader settles.
        readers[0]['user_value'], readers[1]['user_value'] = 5, 3
    # Later sections can name other pending inputs. Never answer one of them on this wake.
    question = prompt.partition('\n本次唤醒要回答的问题：')[2]
    current = re.match(r'用户输入 "p4-(P4STEER000[0123])/input"（"STEER"）：\n\1(?:\n|$)', question)
    if 'm4 load' in prompt and state in order[:-1]:
        for target in order[order.index(state) + 1:]:
            if target == 'READY':
                first = [dict(task('work', 'developer'), writer=True)] if keys else readers
                payloads.append(dict(kind='create_tasks', plan=dict(tasks=first)))
            payloads.append(dict(kind='transition_run', to_state=target))
    elif keys and state == 'RUNNING' and current:
        tag = current[1]
        follow = dict(task('follow-' + tag, 'researcher'), depends_on=[run + '-append'])
        tasks = {'0': readers, '3': [task('slow', 'researcher')]}.get(tag[-1], [follow])
        payloads.append(dict(kind='create_tasks', plan=dict(tasks=tasks)))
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
    if keys and state == 'RUNNING' and current and tag[-1] in '12':        # the measured bursts' alone
        sent = messages[0]['message']
        base.record('t10-answers.jsonl', dict(
            input_id='p4-' + tag + '/input', wake=sent['causation_id'], task_id=sent['task_id'],
            attempt_id=sent['attempt_id'], role_epoch=sent['role_epoch'], revision=sent['expected_revision'],
            nonce_sha256=hashlib.sha256(wake['nonce'].encode()).hexdigest(), spec_sha256=sent['spec_sha256'],
            message_id=sent['message_id'], at=time.monotonic_ns()))
    return 't10 decisions\n```hoh-decisions\n' + '\n'.join(map(json.dumps, messages)) + '\n```'


def work(ident):
    """A real, clean developer commit on the disposable project. Runtime freezes it."""
    path = Path('tests/work.txt')
    with path.open('x') as out:
        out.write(ident['attempt_id'] + '\n')
    git = ['git', '-c', 'user.name=fixture', '-c', 'user.email=fixture@example.invalid']
    for args in (['add', '--', path], ['commit', '-qm', 'M4 load work']):
        subprocess.run(git + args, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=60)
    base.result(ident)
    return 't10 work committed'


def verify(role, ident, _text):
    """Run the candidate's own check before waiting. Only the final Reviewer reply is delayed."""
    check, ac = ('integration', 'AC-900-01') if REQUIREMENT == 'REQ-900' else ('m4-check', 'AC-901-01')
    done = subprocess.run([os.environ['HOH_RUN_CHECK'], check], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                          stderr=subprocess.DEVNULL, timeout=120)
    if role == 'reviewer' and done.returncode == 0:
        hold = base.ROOT / 'review.hold'
        if not hold.is_file():
            raise SystemExit('review hold absent')
        base.record('t10-review.jsonl', dict(at=time.monotonic_ns(), attempt_id=ident['attempt_id']))
        deadline = time.monotonic() + 1200
        while hold.exists():
            if time.monotonic() >= deadline:
                raise SystemExit('review release deadline')
            time.sleep(0.01)
        base.record('t10-review.jsonl', dict(at=time.monotonic_ns(), attempt_id=ident['attempt_id']))
    base.result(ident)
    report = dict(role=role, status='FAIL' if done.returncode else 'PASS', scope=[ac], findings=[])
    return 't10 verification\n```hoh-report\n' + json.dumps(report) + '\n```'


def burst(n, load, ident, record='t10-load', name=None):
    """The `n`th burst: a run of the load with ids of its own (the product takes a repeated native id once). It waits for the
    orchestrator's word before its first line and leaves its ledger (tui_setup.CloneChain.ask_burst, witness)."""
    sys.stdout.flush()
    name = name or f't10-load-{n}'
    argv = [str(base.M4_MEASURE), 'agent', '--mode', 'load', '--load-id', str(n), '--rate', str(load['rate']),
            '--count', str(load['events']), '--bytes', str(load.get('bytes', 64)), '--session', base.SESSION,
            '--record', str(base.ROOT / f'{record}.jsonl'), '--ident', json.dumps(dict(ident, burst=n), ensure_ascii=False),
            '--release', str(base.ROOT / f'{name}.release'), '--ledger', str(base.ROOT / f'{name}.json')]
    code = subprocess.run(argv, stdin=subprocess.DEVNULL).returncode
    if code:
        raise SystemExit(f't10 load exited {code}')


def slow(ident):
    """The slow client's load (tui_setup.CloneChain.slow_load): one burst of a Task of its own, under names of its own."""
    base.record('t10-slow-ready.jsonl', {k: ident[k] for k in ('run_id', 'task_id', 'attempt_id')})
    barrier, deadline = base.ROOT / 't10-slow-burst', time.monotonic() + 120
    while not barrier.exists():
        if time.monotonic() >= deadline:
            raise SystemExit('t10 slow load deadline')
        time.sleep(0.01)
    burst(3, json.loads(barrier.read_text()), ident, 't10-slow', 't10-slow')
    base.result(ident)
    return 't10 slow load done'


def resize():
    """Forty public messages on their own absolute schedule, with no timed load marker."""
    start = time.monotonic_ns()
    for i in range(40):
        left = start + i * 25_000_000 - time.monotonic_ns()
        if left > 0:
            time.sleep(left / 1e9)
        print(json.dumps(dict(type='assistant', session_id=base.SESSION, parent_tool_use_id=None,
                              uuid=f'00000001-0000-4000-8000-{i + 1:012}',
                              message=dict(model='claude-opus-5-5', id=f'msg_t10_resize_{i}', type='message',
                                           role='assistant', content=[dict(type='text', text=f't10 resize {i}')],
                                           stop_reason=None))), flush=True)


def turn(prompt):
    answer = original_turn(prompt)
    ident = base.section(prompt, '#### 本次 Attempt')
    if answer is not None or ident.get('role') != 'researcher':
        return answer
    if ident.get('task_id') == ident['run_id'] + '-slow':
        return slow(ident)
    print(json.dumps(dict(type='assistant', session_id=base.SESSION, uuid=str(uuid.uuid4()), parent_tool_use_id=None,
                          message=dict(model='claude-opus-5-5', id='msg_t10_ready', type='message', role='assistant',
                                       content=[dict(type='text', text='t10 appender ready')], stop_reason=None))),
          flush=True)
    base.record('t10-append.jsonl', dict(attempt_id=ident['attempt_id'], run_id=ident['run_id']))
    deadline = time.monotonic() + 1200
    taken, resized = 0, False
    while time.monotonic() < deadline:   # an early teardown cancels this Attempt
        barrier = base.ROOT / f't10-burst-{taken + 1}'
        if taken == 1 and not resized and (base.ROOT / 't10-resize').exists():
            resize()
            resized = True
        elif barrier.exists():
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

"""Scripted Claude for DC-ADR042a. Never opens the HoH database; all decisions use the wake header."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
import uuid

ROOT, RECORDINGS, INDEXER = map(Path, sys.argv[1:4])
ARGS = sys.argv[4:]


def record(name, value):
    with (ROOT / name).open('a') as output:
        output.write(json.dumps(value, ensure_ascii=False) + '\n')


def identity(pid):
    fields = Path(f'/proc/{pid}/stat').read_bytes().rsplit(b')', 1)[1].decode('ascii').split()
    return {'pid': pid, 'start_time': fields[19]}


def section(text, title):
    start = text.find('\n' + title)
    fields = {}
    if start < 0:
        return fields
    for line in text[start + 1:].split('\n')[1:]:
        if line.startswith('#'):
            break
        if line.startswith('- ') and '：' in line:
            key, value = line[2:].split('：', 1)
            fields[key.split('（', 1)[0].strip()] = value.strip()
    return fields


def result(ident):
    value = {'schema_version': '1.0', 'run_id': ident['run_id'], 'task_id': ident['task_id'],
             'attempt_id': ident['attempt_id'], 'role': ident['role'], 'role_epoch': int(ident['role_epoch']),
             'status': 'COMPLETED', 'summary': 'scripted setup fixture', 'candidate_id': None,
             'evidence': [], 'issues': [], 'next_action': 'continue setup'}
    with Path(ident['输出文件']).open('a') as output:
        output.write(json.dumps(value) + '\n')


def commander(text, wake):
    state, run = wake.get('Run 状态'), wake['run_id']
    payloads = []
    # The drafting run is Runtime-owned. A load run has the committed specification and a distinct goal.
    if 'm4 load' in text:
        order = ['CREATED', 'DISCOVERING', 'SPECIFYING', 'READY', 'RUNNING']
        if state in order[:-1]:
            # Importing the same task is rejected if already imported; a fresh wake retries transitions using
            # its own revision. No fabricated APPLIED receipt, private API or database lookup.
            for target in order[order.index(state) + 1:]:
                if target == 'READY':
                    payloads.append({'kind': 'create_tasks', 'plan': {'tasks': [{
                        'task_id': run + '-load', 'title': 'm4 fixture developer', 'role': 'developer',
                        'writer': True, 'depends_on': [], 'requirement_ids': ['REQ-901']}]}})
                payloads.append({'kind': 'transition_run', 'to_state': target})
    digest = re.search(r'spec_sha256：([0-9a-f]{64})', text)
    messages = []
    for i, payload in enumerate(payloads):
        key = 'setup-' + hashlib.sha256(wake['attempt_id'].encode()).hexdigest()[:20] + f'-{i}'
        messages.append({'nonce': wake['nonce'], 'message': {
            'schema_version': '1.0', 'message_id': key, 'run_id': run, 'task_id': wake['task_id'],
            'attempt_id': wake['attempt_id'], 'sender_role': 'commander', 'recipient_role': 'runtime',
            'role_epoch': int(wake['role_epoch']), 'correlation_id': key,
            'causation_id': wake.get('causation_id'), 'idempotency_key': key,
            'expected_revision': int(wake['expected_revision']) + i,
            'spec_sha256': digest.group(1) if digest else '0' * 64, 'candidate_id': None,
            'kind': 'decision', 'payload': payload}})
    record('commander.jsonl', {'wake': wake, 'messages': messages})
    return 'fixture decisions\n```hoh-decisions\n' + '\n'.join(map(json.dumps, messages)) + '\n```'


def turn(text):
    wake = section(text, '#### 本次唤醒')
    ident = wake if 'nonce' in wake else section(text, '#### 本次 Attempt')
    role = 'commander' if 'nonce' in wake else ident.get('role')
    record('processes.jsonl', identity(os.getpid()))
    record('turns.jsonl', {'role': role, 'ident': ident, 'process': identity(os.getpid())})
    (ROOT / f'prompt-{os.getpid()}.txt').write_text(text)
    if role == 'commander':
        return commander(text, wake)
    if role == 'cto':
        spec = Path('docs/spec')
        assert (spec / 'spec.md').exists(), 'Runtime must create the default draft template'
        (spec / 'm4.md').write_text('# 用户\nFixture\n# 范围\nFixture\n# 非目标\n无\n'
                                  '# 决策\n无\n# 开放问题\n无\n# 需求\n## REQ-901 Setup\n'
                                  '### AC-901-01\ngiven: fixture\nwhen: checked\nthen: ready\ncheck: m4-check\n')
        subprocess.run([str(INDEXER), '--exact', 'm4_setup_reaches_developer_running', '--nocapture'],
                       env=dict(os.environ, HOH_M4_SETUP_SPEC_INDEX=os.getcwd()), check=True,
                       stdout=sys.stderr)
        git = ['git', '-c', 'user.name=fixture', '-c', 'user.email=fixture@example.invalid']
        subprocess.run(git + ['add', 'docs'], check=True, stdout=sys.stderr)
        subprocess.run(git + ['commit', '-qm', 'm4 setup specification'], check=True, stdout=sys.stderr)
        result(ident)
        return 'fixture specification committed'
    if role == 'reviewer':
        # A review opened in D must be cancelled with D, so the load run exercises the intake itself.
        if 'm4 load' not in text:
            time.sleep(300)
        result(ident)
        return 'fixture review\n```hoh-report\n' + json.dumps({
            'role': 'reviewer', 'status': 'PASS', 'scope': ['REQ-901'], 'findings': []}) + '\n```'
    if role == 'developer':
        child = subprocess.Popen(['sleep', '300'], start_new_session=True)
        descendant = identity(child.pid)
        record('processes.jsonl', descendant)
        record('developer.jsonl', {'ident': ident, 'process': identity(os.getpid()), 'descendant': descendant})
        # This adapter's one-shot stdin may already be closed. Keep the Attempt live for delivery observation.
        try:
            time.sleep(300)
        finally:
            child.terminate()
            child.wait()
        return 'fixture stopped'
    return None


def main():
    if ARGS == ['--version']:
        print('2.1.318 (Claude Code)')
        return
    if ARGS == ['--help']:
        print((RECORDINGS / 'help.txt').read_text(), end='')
        return
    if ARGS and ARGS[0] == 'auth':
        sys.exit(1)
    text = sys.stdin.read()
    session = ARGS[ARGS.index('--resume') + 1] if '--resume' in ARGS else str(uuid.uuid4())
    frames = [json.loads(line) for line in (RECORDINGS / 'success/stdout.jsonl').read_text().splitlines()]

    def emit(frame):
        if 'session_id' in frame:
            frame['session_id'] = session
        print(json.dumps(frame, ensure_ascii=False), flush=True)

    emit(frames[0])
    final = turn(text)
    for frame in frames[1:]:
        if frame.get('type') == 'result' and final is not None:
            frame['result'] = final
        emit(frame)


if __name__ == '__main__':
    main()

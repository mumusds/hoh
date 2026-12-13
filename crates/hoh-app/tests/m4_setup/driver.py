"""DC-ADR042a debug experiment: real client/host, product HTTP/SSE, scripted agents, no SQL."""
import hashlib
import http.client
import json
import os
from pathlib import Path
import select
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import traceback

HOH, INDEXER = map(Path, sys.argv[1:])
HERE = Path(__file__).resolve().parent
REPO = HERE.parents[3]
ROLES = ['commander', 'cto', 'developer', 'qa', 'reviewer', 'researcher']


def read_json(path):
    return json.loads(path.read_text())


def start_time(pid):
    return Path(f'/proc/{pid}/stat').read_bytes().rsplit(b')', 1)[1].split()[19].decode('ascii')


class Setup:
    def __init__(self, root):
        self.root = root
        self.project = root / 'p'
        self.info = None
        self.host_identity = None
        self.runs = []
        self.events = []
        self.event_error = None
        self.stream = None
        self.thread = None
        self.stopping = False
        self.env = {'HOME': str(root / 'h'), 'PATH': str(root / 'bin'), 'LANG': 'C.UTF-8',
                    'XDG_RUNTIME_DIR': os.environ['XDG_RUNTIME_DIR']}
        for name in ['p/.hoh', 'p/src', 'p/tests', 'h', 'bin']:
            (root / name).mkdir(parents=True, exist_ok=True)
        for name in ['sh', 'bash', 'python3', 'git', 'cat', 'sleep', 'systemd-run', 'systemctl']:
            found = shutil.which(name)
            assert found, name
            (root / 'bin' / name).symlink_to(found)
        recordings = REPO / 'tests/fixtures/protocol/claude/2.1.318'
        executable = root / 'bin/claude'
        executable.write_text('#!/bin/sh\nexec python3 ' + shlex.join([
            str(HERE / 'agent.py'), str(root), str(recordings), str(INDEXER)]) + ' "$@"\n')
        executable.chmod(0o755)
        config = 'config_version="1.0"\n[project]\ndefault_mode="BUILD"\n'
        config += ''.join(f'[team.{role}]\nagent="claude"\n' for role in ROLES)
        (self.project / '.hoh/config.toml').write_text(config)
        (self.project / '.gitignore').write_text('.hoh/\n')
        (self.project / 'src/lib.rs').write_text('pub fn fixture() {}\n')
        line = json.dumps({'schema_version': '1.0', 'test_id': 'TEST-901-01', 'name': 'fixture', 'status': 'PASS'})
        (self.project / 'tests/check-plan.json').write_text(json.dumps({
            'schema_version': '1.0', 'plan_id': 'setup-fixture', 'checks': {'m4-check': {
                'mode': 'product', 'artifacts': ['test-results.jsonl'], 'timeout_seconds': 60,
                'argv': ['sh', '-c', f'printf "%s\\n" \'{line}\' > "$HOH_EVIDENCE_DIR/test-results.jsonl"']}}}))
        self.git('init', '-q')
        self.git('add', '.')
        self.git('commit', '-qm', 'empty setup project')
        self.base = self.git('rev-parse', 'HEAD').strip()
        assert not (self.project / '.hoh/state.db').exists()
        assert not (self.project / 'docs').exists()

    def record(self, name, data):
        with (self.root / name).open('a') as output:
            output.write(json.dumps(data, ensure_ascii=False) + '\n')

    def command(self, argv, env=None):
        done = subprocess.run(argv, cwd=self.project, env=env or self.env,
                              capture_output=True, text=True, timeout=60)
        self.record('commands.jsonl', {'argv': list(map(str, argv)), 'exit_code': done.returncode,
                                      'stdout': done.stdout, 'stderr': done.stderr})
        assert done.returncode == 0, (argv, done.returncode, done.stdout, done.stderr)
        return done.stdout

    def git(self, *args):
        return self.command(['git', '-c', 'user.name=fixture', '-c', 'user.email=fixture@example.invalid', *args])

    def cli(self, text, resume=None):
        argv = [str(HOH), '-p', text, '--detach', '--output', 'json', '--project', str(self.project)]
        if resume:
            argv += ['--resume', resume]
        # A known same-uid user peer below sudo's root-owned boundary, as world/approval.rs does. This excludes
        # the outer development agent's ancestry from the user's spec-approval provenance (ADR-038).
        user = ['sudo', '-n', '-u', f'#{os.getuid()}', '--', '/usr/bin/env', '-i']
        answer = json.loads(self.command(user + [f'{k}={v}' for k, v in self.env.items()] + argv,
                                        env=os.environ.copy()))
        if not resume:
            self.runs.append(answer['run_id'])
        if self.info is None:
            self.info = read_json(self.project / '.hoh/host.json')
            pid = self.info['pid']
            self.host_identity = {'pid': pid, 'start_time': start_time(pid)}
            self.record('processes.jsonl', self.host_identity)
            self.record('host-info.jsonl', self.info)
            self.start_events()
        return answer

    def http(self, method, path, body=None):
        connection = http.client.HTTPConnection('127.0.0.1', self.info['port'], timeout=10)
        headers = {'X-HoH-Token': self.info['token']}
        if body is not None:
            headers['Content-Type'] = 'application/json'
        try:
            connection.request(method, path, body=None if body is None else json.dumps(body), headers=headers)
            response = connection.getresponse()
            answer = json.loads(response.read())
            return response.status, answer
        finally:
            connection.close()

    def get(self, path):
        status, answer = self.http('GET', path)
        assert status == 200, (path, status, answer)
        return answer

    def snapshot(self, run):
        return self.get('/v1/runs/' + run)

    def submit(self, run, kind, payload):
        for attempt in range(20):
            revision = self.snapshot(run)['revision']
            key = f'setup-{kind}-{time.monotonic_ns()}'
            body = {'schema_version': '1.0', 'command_id': key, 'idempotency_key': key,
                    'expected_revision': revision, 'run_id': run, 'kind': kind, 'payload': payload}
            status, answer = self.http('POST', '/v1/commands', body)
            self.record('http.jsonl', {'request': body, 'status': status, 'response': answer})
            if status == 409 and answer.get('code') == 'STALE_REVISION':
                continue
            assert status == 202, (status, answer)
            return answer
        raise AssertionError('command remained stale')

    def start_events(self):
        self.stream = http.client.HTTPConnection('127.0.0.1', self.info['port'], timeout=90)
        self.stream.request('GET', '/v1/events?after=0', headers={'X-HoH-Token': self.info['token']})
        response = self.stream.getresponse()
        assert response.status == 200

        def collect():
            try:
                while line := response.readline():
                    if line.startswith(b'data:'):
                        event = json.loads(line[5:])
                        self.record('events.jsonl', event)
                        self.events.append(event)
            except Exception as error:
                if not self.stopping:
                    self.event_error = repr(error)
            finally:
                response.close()
        self.thread = threading.Thread(target=collect, daemon=True)
        self.thread.start()

    def matching(self, kind, run=None):
        return [e for e in self.events if e['kind'] == kind and (run is None or e.get('run_id') == run)]

    def fixture_rows(self, name):
        # The scripted agents append to these files while a poll reads them (developer.jsonl, step 13): the bytes are
        # cut at the last LF before any text is decoded, as a snapshot can end inside a line or inside a multibyte
        # character (FLK3639-R-200). A line without its LF is not a record yet; a finished one must parse.
        path = self.root / name
        if not path.exists():
            return []
        data = path.read_bytes()
        end = data.rfind(b'\n') + 1
        # LF only: str.splitlines() would also split on U+2028/U+2029 inside JSON strings.
        return [json.loads(line) for line in data[:end].decode('utf-8').split('\n') if line.strip()]

    def tasks(self, run):
        page = self.get(f'/v1/runs/{run}/tasks?limit=500')
        assert page['next_cursor'] is None, page
        return page['items']

    def quiescent(self, run):
        snapshot = self.snapshot(run)
        self.wait('SSE caught up to cancellation', lambda: self.events[-1]['seq'] >= snapshot['watermark'])
        tasks = self.tasks(run)
        # The task API joins the permanent lease slot, including its ended holder (leases.rs:1-8).
        # A non-null historical lease is not evidence that an Attempt is still running.
        assert all(t['state'] in ('ACCEPTED', 'CANCELLED', 'FAILED') for t in tasks), tasks
        attempts = {}
        for event in self.matching('attempt.moved', run):
            attempts[event['payload']['attempt_id']] = event['payload']['to']
        assert attempts and all(s in ('SETTLED', 'FAILED', 'CANCELLED', 'UNKNOWN_EFFECT') for s in attempts.values()), attempts
        for turn in self.fixture_rows('turns.jsonl'):
            if turn['ident']['run_id'] == run:
                process = turn['process']
                proc = Path(f'/proc/{process["pid"]}/stat')
                assert not proc.exists() or start_time(process['pid']) != process['start_time'], turn
        return {'snapshot': snapshot, 'tasks': tasks, 'attempts': attempts}

    def wait(self, what, predicate, seconds=60):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            assert not self.event_error, self.event_error
            value = predicate()
            if value:
                return value
            time.sleep(0.05)
        raise AssertionError(f'{what}: not observed within {seconds}s; last events: {self.events[-5:]}')

    def step(self, step, facts):
        record = {'step': step, 'status': 'PASS', 'mode': 'product+synthetic', 'facts': facts}
        self.record('steps.jsonl', record)
        print(json.dumps(record, ensure_ascii=False), file=sys.stderr, flush=True)

    def prove(self):
        draft = self.cli('m4 draft')['run_id']
        team = self.get(f'/v1/runs/{draft}/team')
        self.record('team.jsonl', team)
        assert len(team['items']) == 6, team
        assert all(m['agent'] == 'claude' for m in team['items']), team
        assert not self.matching('config.invalid')
        self.step(1, team)
        self.wait('compat suite', lambda: self.matching('compat.suite_completed'))
        compat = self.matching('compat.suite_completed')
        manifest = read_json(self.project / '.hoh/compat-manifest.json')
        assert manifest['agents']['claude']['suite']['status'] == 'PASS', manifest
        assert all(e['payload']['agent'] == 'claude' and e['payload']['status'] == 'PASS' for e in compat)
        assert all(m['blocked_reason'] != 'COMPAT_UNVERIFIED' for m in self.get(f'/v1/runs/{draft}/team')['items'])
        self.step(2, {'events': compat, 'manifest': manifest})
        snapshot = self.snapshot(draft)
        self.record('snapshots.jsonl', snapshot)
        assert snapshot['state'] == 'BLOCKED', snapshot
        assert snapshot['projection']['mode'] == 'BUILD'
        assert len(snapshot['projection']['questions']) == 1
        questions = self.matching('question.asked', draft)
        assert len(questions) == 1 and questions[0]['payload']['reason'] == 'no_spec', questions
        self.step(3, {'snapshot': snapshot, 'questions': questions})
        self.cli('draft', draft)
        self.wait('draft request', lambda: self.matching('spec.draft_requested', draft))
        assert len(self.matching('spec.draft_requested', draft)) == 1
        released = self.wait('no_spec released', lambda: [e for e in self.matching('run.blocker_released', draft)
                                                         if e['payload']['source'] == 'runtime:no_spec'])
        self.step(4, {'requested': self.matching('spec.draft_requested', draft), 'released': released})
        self.wait('baseline', lambda: self.matching('run.baseline', draft))
        baseline = self.matching('run.baseline', draft)
        assert len(baseline) == 1 and baseline[0]['payload']['test_commands'] == ['unknown'], baseline
        assert not any(e['payload'].get('reason') == 'baseline_tests' for e in self.matching('question.asked', draft))
        self.step(5, baseline)
        ended = self.wait('draft completion or rejection', lambda: self.matching('spec.draft_completed', draft)
                          or self.matching('task.protocol_correction', draft)
                          or self.matching('spec.draft_rejected', draft))
        dispatched = self.matching('spec.draft_dispatched', draft)
        assert dispatched and dispatched[0]['payload']['lease']['kind'] == 'writer', dispatched
        attempt = dispatched[0]['payload']['attempt_id']
        terminal = self.wait('CTO settled', lambda: [e for e in self.matching('attempt.moved', draft)
                                                   if e['payload']['attempt_id'] == attempt
                                                   and e['payload']['to'] == 'SETTLED'])
        assert any(t['role'] == 'cto' and t['ident']['attempt_id'] == attempt for t in self.fixture_rows('turns.jsonl'))
        self.step(6, {'dispatched': dispatched, 'ended': terminal})
        assert ended[0]['kind'] == 'spec.draft_completed', ended
        assert len(self.matching('spec.draft_completed', draft)) == 1
        commit = ended[0]['payload']['git_commit']
        files = self.git('ls-tree', '-r', '--name-only', commit, 'docs/spec').splitlines()
        assert files == ['docs/spec/index.json', 'docs/spec/m4.md', 'docs/spec/spec.md'], files
        index = self.git('show', commit + ':docs/spec/index.json').encode()
        assert hashlib.sha256(index).hexdigest() == ended[0]['payload']['spec_sha256']
        indexed = json.loads(index)['files']
        assert [f['path'] for f in indexed] == [p for p in files if p.endswith('.md')], indexed
        for source in indexed:
            assert source['sha256'] == hashlib.sha256(self.git('show', commit + ':' + source['path']).encode()).hexdigest()
        changed = self.git('diff', '--name-only', self.base, commit).splitlines()
        assert changed and all(p.startswith('docs/') for p in changed), changed
        self.step(7, {'completed': ended, 'committed_files': files, 'changed': changed})
        self.cli('approve', draft)
        approved = self.wait('approved specification', lambda: self.matching('spec.changed', draft))
        assert len(approved) == 1 and approved[0]['payload']['cause'] == 'approved', approved
        assert approved[0]['payload']['command_id'].endswith('/spec-approval'), approved
        assert approved[0]['payload']['spec_revision'] == 1, approved
        assert self.snapshot(draft)['projection']['mode'] == 'PLAN'
        self.step(8, {'approved': approved, 'snapshot': self.snapshot(draft)})
        self.submit(draft, 'CancelRun', {'reason': 'draft setup finished'})
        self.wait('draft cancelled', lambda: self.snapshot(draft)['state'] == 'CANCELLED')
        self.step(9, self.quiescent(draft))
        load = self.cli('m4 load')['run_id']
        adopted = self.wait('load adopted specification', lambda: self.matching('spec.changed', load))
        assert len(adopted) == 1 and adopted[0]['payload']['cause'] == 'adopted', adopted
        assert adopted[0]['payload']['spec_id'] == approved[0]['payload']['spec_id']
        assert self.snapshot(load)['projection']['mode'] == 'BUILD'
        assert not any(e['payload'].get('reason') == 'no_spec' for e in self.matching('question.asked', load))
        self.step(10, {'adopted': adopted, 'snapshot': self.snapshot(load)})
        self.wait('plan imported', lambda: self.matching('plan.imported', load))
        self.wait('spec review report', lambda: self.matching('spec_review.reported', load))
        reports = self.matching('spec_review.reported', load)
        assert len(reports) == 1 and reports[0]['payload']['state'] == 'CURRENT', reports
        assert reports[0]['payload']['status'] == 'PASS', reports
        assert reports[0]['payload']['spec_id'] == approved[0]['payload']['spec_id']
        assert not reports[0]['payload']['reasons'], reports
        self.step(12, reports)
        self.wait('load RUNNING', lambda: self.snapshot(load)['state'] == 'RUNNING')
        applied = self.matching('decision.applied', load)
        imports = [e for e in applied if e['payload']['kind'] == 'create_tasks']
        assert len(imports) == 1 and len(self.matching('plan.imported', load)) == 1, applied
        running = [e for e in applied if e['payload'].get('run') == {'from': 'READY', 'to': 'RUNNING'}]
        assert len(running) == 1, applied
        ready = self.matching('readiness.passed', load)
        assert ready and ready[0]['seq'] < running[0]['seq'], (ready, running)
        self.step(11, {'plan': self.matching('plan.imported', load), 'applied': applied, 'readiness': ready})
        developer = self.wait('developer process', lambda: self.fixture_rows('developer.jsonl'))[0]
        attempt = developer['ident']['attempt_id']
        self.wait('developer RUNNING event', lambda: [e for e in self.matching('attempt.moved', load)
                                                      if e['payload']['attempt_id'] == attempt and e['payload']['to'] == 'RUNNING'])
        tracking = [e for e in self.matching('attempt.tracking', load) if e['payload']['attempt_id'] == attempt]
        assert len(tracking) == 1 and tracking[0]['payload']['tracking'] == 'cgroup', tracking
        host_group = Path('/sys/fs/cgroup') / Path(f'/proc/{self.info["pid"]}/cgroup').read_text().strip().split('::')[1].lstrip('/')
        attempt_group = Path(tracking[0]['payload']['cgroup'])
        assert attempt_group.is_relative_to(host_group) and attempt_group != host_group, (attempt_group, host_group)
        for member in [developer['process'], developer['descendant']]:
            assert start_time(member['pid']) == member['start_time'], member
            group = Path('/sys/fs/cgroup') / Path(f'/proc/{member["pid"]}/cgroup').read_text().strip().split('::')[1].lstrip('/')
            assert group == attempt_group, (member, group)
        assert os.getsid(developer['descendant']['pid']) == developer['descendant']['pid']
        assert not any(e['payload']['kind'] == 'dispatch' for e in applied)
        assert all(t['state'] != 'BLOCKED' for t in self.tasks(load))
        self.step(13, {'snapshot': self.snapshot(load), 'tracking': tracking, 'developer': developer,
                       'host_cgroup': str(host_group)})
        assert not self.matching('config.invalid')
        if os.environ.get('HOH_M4_SETUP_PROBE_STEER') == '1':
            self.probe_steer(load)

    def probe_steer(self, load):
        # Separate, opt-in ADR step 14 diagnosis. Keep its delivery assertion: the observed queue fallback is
        # a blocker for that ADR claim, not a passing delivery result. The required setup test covers steps 1-13.
        answer = self.submit(load, 'SendInput', {'text': 'setup steering', 'target_role': 'developer', 'input_kind': 'STEER'})
        input_id = answer['command_id'] + '/input'
        delivered = self.wait('developer input delivered', lambda: [e for e in self.matching('input.delivered', load)
                                                                    if e['payload']['input_id'] == input_id])
        self.step(14, delivered)

    def cleanup(self):
        errors = []
        if self.info:
            try:
                for run in self.runs:
                    if self.snapshot(run)['state'] not in ('CANCELLED', 'COMPLETED', 'FAILED'):
                        self.submit(run, 'CancelRun', {'reason': 'setup cleanup'})
                        self.wait('cleanup cancellation', lambda: self.snapshot(run)['state'] == 'CANCELLED')
            except Exception as error:
                errors.append(repr(error))
        self.stopping = True
        records = self.root / 'processes.jsonl'
        identities = [json.loads(line) for line in records.read_text().splitlines()] if records.exists() else []
        if self.host_identity:
            identities.insert(0, self.host_identity)
        for identity in identities:
            pid, expected = identity['pid'], identity['start_time']
            try:
                fd = os.pidfd_open(pid)
            except ProcessLookupError:
                continue
            try:
                if start_time(pid) != expected:
                    continue
                signal.pidfd_send_signal(fd, signal.SIGTERM)
                if not select.select([fd], [], [], 10)[0]:
                    signal.pidfd_send_signal(fd, signal.SIGKILL)
                assert select.select([fd], [], [], 10)[0], identity
            except (ProcessLookupError, FileNotFoundError):
                pass
            finally:
                os.close(fd)
        if self.thread:
            self.thread.join(timeout=15)
            assert not self.thread.is_alive(), 'SSE collector did not stop'
        if self.stream:
            self.stream.close()
        self.record('cleanup.jsonl', {'status': 'FAIL' if errors else 'PASS', 'identities': identities,
                                     'errors': errors})
        assert not errors, errors


def main():
    root = Path(tempfile.mkdtemp(prefix='m4s-'))
    cleaned = False
    try:
        # Diagnostics go to stderr: stdout is libtest's parsed log in the integration check (C5F-1).
        print(f'setup temporary root: {root}', file=sys.stderr, flush=True)
        setup = Setup(root)
        try:
            setup.prove()
        except BaseException:
            (root / 'failure.txt').write_text(traceback.format_exc())
            raise
        finally:
            try:
                setup.cleanup()
                cleaned = True
            finally:
                destination = os.environ.get('HOH_M4_SETUP_LOG_DIR')
                if destination:
                    saved = Path(destination)
                    saved.mkdir(parents=True, exist_ok=False)
                    for path in root.iterdir():
                        if path.is_file():
                            shutil.copy2(path, saved / path.name)
                    for relative in ['.hoh/host.log', '.hoh/compat-manifest.json', '.hoh/attempts', '.hoh/objects', 'docs/spec']:
                        path = setup.project / relative
                        if path.is_dir():
                            shutil.copytree(path, saved / path.name)
                        elif path.is_file():
                            shutil.copy2(path, saved / path.name)
                    print(f'setup evidence: {saved}', file=sys.stderr, flush=True)
    finally:
        if cleaned:
            shutil.rmtree(root)
            assert not root.exists()
        else:
            print(f'setup cleanup incomplete; retained owned root: {root}', file=sys.stderr)


if __name__ == '__main__':
    main()

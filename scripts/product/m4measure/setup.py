"""The product preparation chain of one release path, in its release form (ADR-042 decision 1, steps 1-13; R2).

Ported from the proven debug experiment crates/hoh-app/tests/m4_setup/driver.py (DC-ADR042a), with the release
differences decision 1 lists: the candidate's release `hoh`, a private manager, the service path (installed hoh, its
hoh-host@ instance with the envelope drop-in) and the scope path (the uninstalled release hoh through
client::delegated_scope and the transparent systemd-run forwarder), the common slice, every client a transient service
of the private manager behind a start barrier except step 8's approval at the sudo user boundary, and the spec index by
the release example. Every assertion reads only: client output, `GET /v1/runs/{id}`, `/team`, `/tasks`, the project SSE
stream and `.hoh/compat-manifest.json`; no SQL is written and the fixture agent never opens the database.

Each step's facts are recorded; a step that does not hold FAILS the path with SETUP_STEP_FAILED and its number. After
step 13 the host's identity and envelope are read back (`m4/identity/<path>-<k>.json`).
"""
from __future__ import annotations
import hashlib, http.client, json, os, shutil, subprocess, threading, time, traceback
from pathlib import Path

import candidate_readback
import lifecycle
import owned
import private
from deadline import Deadline
from owned import Owned, all_ended
from private import SetupError, cpu_list, cpus_allowed
from proc import alive_as, boot_id, cgroup_of, now, start_time

PKG = Path(__file__).resolve().parent
REPO = PKG.parents[2]
RECORDINGS = REPO / 'tests/fixtures/protocol/claude/2.1.318'
ROLES = ['commander', 'cto', 'developer', 'qa', 'reviewer', 'researcher']
TOOLS = ['sh', 'bash', 'python3', 'git', 'cat', 'sleep', 'systemctl']
TERMINAL_TASK = ('ACCEPTED', 'CANCELLED', 'FAILED')
TERMINAL_ATTEMPT = ('SETTLED', 'FAILED', 'CANCELLED', 'UNKNOWN_EFFECT')
COMMAND_S = 60        # one preparation command (git in the project, step 8's approval at the sudo boundary)
HTTP_S = 10           # one request to the host's API
SSE_S = 300           # the SSE connection's socket timeout: a stream silent this long has failed
SSE_JOIN_S = 5        # the SSE reader's thread after its connection was closed
HOST_STOP_S = 60      # D-R2-4: the service path's `systemctl stop` of its host unit (its result is checked)


class StepFailed(Exception):
    def __init__(self, step, detail):
        super().__init__(f'step {step}: {detail}')
        self.step, self.detail = step, detail


def check(step, cond, detail):
    if not cond:
        raise StepFailed(step, detail)


class Chain:
    def __init__(self, priv: private.Private, path: str, candidate_hoh: Path, m4_measure: Path, helper: Path,
                 developer: str = 'hold', *, ledger: Owned):
        assert path in ('service', 'scope')
        self.p, self.path, self.developer = priv, path, developer
        # DC-R23c item 1: the path's ledger (measure.run's): every client and the driver are children of it.
        self.ledger = ledger
        self.candidate, self.m4_measure, self.helper = Path(candidate_hoh), Path(m4_measure), Path(helper)
        self.base = priv.root / path
        self.project = self.base / 'p'
        self.agent = self.base / 'agent'
        self.bin = self.base / 'bin'
        self.fwd = self.base / 'fwd'
        self.hoh = None
        self.host_duty = None
        self.host_registered = None
        self.clients = 0
        self.info = None
        self.host = None
        self.events: list[dict] = []
        self.event_error = None
        self.stream = None
        self.thread = None
        self.stopping = False
        self.runs: list[str] = []
        self.steps: list[dict] = []
        self.commands: list[dict] = []
        self.http_log: list[dict] = []
        self.record = {'path': path, 'label': 'product+synthetic', 'steps': self.steps, 'clients': [],
                       'commands': self.commands}

    # -- preparation -------------------------------------------------------------------------------------------
    def search_path(self) -> str:
        dirs = ([self.fwd] if self.path == 'scope' else []) + [self.bin]
        return ':'.join(map(str, dirs)) + ':/usr/bin:/bin'

    def prepare(self) -> None:
        for d in (self.project / '.hoh', self.project / 'src', self.project / 'tests', self.agent, self.bin):
            d.mkdir(parents=True, exist_ok=True)
        tools = TOOLS + (['systemd-run'] if self.path == 'service' else [])
        for name in tools:
            found = shutil.which(name, path='/usr/bin:/bin')
            if not found:
                raise SetupError('ENVELOPE_SETUP', f'{name} is not installed')
            (self.bin / name).symlink_to(found)
        launcher = self.bin / 'claude'
        launcher.write_text('#!/bin/sh\nexec python3 ' + ' '.join(map(shell_quote, [
            str(PKG / 'fixtures/claude'), str(self.agent), str(RECORDINGS), str(self.m4_measure), self.developer]))
            + ' "$@"\n')
        launcher.chmod(0o755)
        (self.project / '.gitignore').write_text('.hoh/\n')
        (self.project / 'src/lib.rs').write_text('pub fn fixture() {}\n')
        line = json.dumps({'schema_version': '1.0', 'test_id': 'TEST-901-01', 'name': 'fixture', 'status': 'PASS'})
        (self.project / 'tests/check-plan.json').write_text(json.dumps({
            'schema_version': '1.0', 'plan_id': 'm4-fixture', 'checks': {'m4-check': {
                'mode': 'product', 'artifacts': ['test-results.jsonl'], 'timeout_seconds': 60,
                'argv': ['sh', '-c', f'printf "%s\\n" \'{line}\' > "$HOH_EVIDENCE_DIR/test-results.jsonl"']}}}))
        self.git('init', '-q')
        self.git('add', '.')
        self.git('commit', '-qm', 'empty m4 project')
        self.initial = self.git('rev-parse', 'HEAD').strip()
        if (self.project / '.hoh/state.db').exists() or (self.project / 'docs').exists():
            raise SetupError('SETUP_STEP_FAILED', 'the project is not empty')
        if self.path == 'service':
            self.p.dropin(self.project)
            self.record['install'] = self.p.install(self.candidate, self.project)
            self.hoh = Path(self.record['install']['installed'])
        else:
            self.fwd.mkdir()
            cfg = {'real': shutil.which('systemd-run', path='/usr/bin:/bin'),
                   'taskset': shutil.which('taskset', path='/usr/bin:/bin'), 'hoh': str(self.candidate),
                   'project': str(self.project.resolve()), 'exec_id': self.p.exec_id, 'slice': self.p.slice,
                   'log': str(self.base / 'forward.jsonl')}
            if not cfg['real'] or not cfg['taskset']:
                raise SetupError('ENVELOPE_SETUP', {'forwarder': cfg})
            (self.base / 'forward.json').write_text(json.dumps(cfg))
            fwd = self.fwd / 'systemd-run'
            fwd.write_text('#!/bin/sh\nexec python3 ' + shell_quote(str(PKG / 'systemd-run-forward')) + ' '
                           + shell_quote(str(self.base / 'forward.json')) + ' "$@"\n')
            fwd.chmod(0o755)
            self.record['forwarder'] = cfg
            self.hoh = self.candidate
        self.record['hoh'] = str(self.hoh)

    def command(self, argv, env=None, cwd=None):
        done = owned.run(argv, cwd=cwd or self.project, env=env or self.p.env(self.search_path()),
                         capture_output=True, text=True, timeout=COMMAND_S)
        self.commands.append({'argv': list(map(str, argv)), 'exit_code': done.returncode,
                              'stdout': done.stdout[-4000:], 'stderr': done.stderr[-4000:]})
        if done.returncode != 0:
            raise SetupError('SETUP_STEP_FAILED', {'command': list(map(str, argv)), 'stderr': done.stderr[-2000:]})
        return done.stdout

    def git(self, *args):
        return self.command(['git', '-c', 'user.name=fixture', '-c', 'user.email=fixture@example.invalid', *args])

    # -- clients -----------------------------------------------------------------------------------------------
    def cli(self, step, text, resume=None):
        argv = [self.hoh, '-p', text, '--detach', '--output', 'json', '--project', self.project]
        if resume:
            argv += ['--resume', resume]
        self.clients += 1
        creates = (self.host_duty,) if self.host_duty is not None else ()
        rec = self.p.client(self.p_client_number(), argv, cwd=self.project, ledger=self.ledger,
                            path_env=self.search_path(), poll=self.register_host_early, creates=creates)
        rec['step'] = step
        self.record['clients'].append(rec)
        check(step, rec['exit_code'] == 0, {'client': rec['unit'], 'exit': rec['exit_code'], 'stderr': rec['stderr'][-2000:]})
        answer = json.loads(rec['stdout'])
        if not resume:
            self.runs.append(answer['run_id'])
        if self.info is None:
            self.host_started(step)
        return answer

    def p_client_number(self) -> int:
        # Unit names are unique within the private manager: number this path's clients after the other path's.
        return (0 if self.path == 'service' else 100) + self.clients

    def approve(self, step, run):
        """Step 8 only: at the sudo user boundary (decision 1), the host unchanged before and after."""
        before = self.host_identity()
        env = self.p.env(self.search_path())
        argv = ['sudo', '-n', '-u', f'#{os.getuid()}', '--', '/usr/bin/env', '-i', f'HOME={env["HOME"]}',
                f'XDG_RUNTIME_DIR={env["XDG_RUNTIME_DIR"]}', f'PATH={env["PATH"]}', 'LANG=C.UTF-8', str(self.hoh), '-p',
                'approve', '--resume', run, '--detach', '--output', 'json', '--project', str(self.project)]
        done = owned.run(argv, cwd=self.project, capture_output=True, text=True, timeout=COMMAND_S)
        rec = {'argv': argv, 'exit_code': done.returncode, 'stdout': done.stdout[-4000:], 'stderr': done.stderr[-4000:],
               'host_before': before, 'host_after': self.host_identity()}
        self.record['approval'] = rec
        if done.returncode != 0 and 'password' in done.stderr.lower():
            raise SetupError('SETUP_FACILITY', {'sudo -n': done.stderr[-500:]})
        if rec['host_after'] != before:
            raise SetupError('SETUP_HOST_CHANGED', rec)
        check(step, done.returncode == 0, rec)

    def expected_host_unit(self) -> str | None:
        if self.path == 'service':
            return f'hoh-host@{private.instance(self.project)}.service'
        try:
            starts = [json.loads(l) for l in (self.base / 'forward.jsonl').read_text().splitlines()]
        except FileNotFoundError:
            return None
        starts = [r for r in starts if r['host_start']]
        return f'hoh-m4-host-{self.p.exec_id}-{starts[-1]["n"]}.scope' if starts else None

    def register_host_early(self) -> None:
        """While the first client waits for the host it started: register the host's unit as soon as the manager
        shows its cgroup, so the guardian's envelope sampling never sees it as an unregistered child of the slice."""
        if self.host_registered:
            return
        unit = self.expected_host_unit()
        if not unit:
            return
        props = self.p.show(unit, 'ControlGroup,InvocationID,ActiveState')
        if props.get('ControlGroup') and props.get('InvocationID'):
            self.p.register({'kind': 'unit', 'name': unit, 'runtime_dir': str(self.p.runtime), 'role': 'host',
                             'group': 'release'})
            self.host_registered = {'unit': unit, **props, **now()}

    def host_identity(self) -> dict:
        info = json.loads((self.project / '.hoh/host.json').read_text())
        return {'pid': info['pid'], 'start_time': start_time(info['pid'])}

    def host_started(self, step) -> None:
        self.info = json.loads((self.project / '.hoh/host.json').read_text())
        pid = self.info['pid']
        self.host = {'pid': pid, 'start_time': start_time(pid), 'cgroup': cgroup_of(pid)}
        unit = self.host_unit()
        self.record['host'] = dict(self.host, unit=unit, host_json=self.info)
        inside = self.p.records['slice']['ControlGroup'].rstrip('/') + '/'
        if self.info.get('process_tracking') == 'proc' or not self.host['cgroup'].startswith(inside):
            raise SetupError('HOST_UNCONFINED', {'host': self.record['host'], 'slice': self.p.slice})
        self.register_host_early()
        if not self.host_registered or self.host_registered['unit'] != unit:
            raise SetupError('HOST_UNCONFINED', {'host': self.record['host'], 'registered': self.host_registered})
        self.record['host']['registered'] = self.host_registered
        self.start_events()

    def host_unit(self) -> str:
        if self.path == 'service':
            return f'hoh-host@{private.instance(self.project)}.service'
        leaf = self.host['cgroup'].rstrip('/').rsplit('/', 1)[-1]
        return leaf

    # -- HTTP and SSE (the TCP listener: one Host, the token, no Origin) ---------------------------------------
    def http(self, method, path, body=None):
        conn = http.client.HTTPConnection('127.0.0.1', self.info['port'], timeout=HTTP_S)
        headers = {'X-HoH-Token': self.info['token'], 'Host': f'127.0.0.1:{self.info["port"]}'}
        if body is not None:
            headers['Content-Type'] = 'application/json'
        try:
            conn.request(method, path, body=None if body is None else json.dumps(body), headers=headers)
            response = conn.getresponse()
            return response.status, json.loads(response.read() or b'null')
        finally:
            conn.close()

    def get(self, path):
        status, answer = self.http('GET', path)
        if status != 200:
            raise SetupError('SETUP_STEP_FAILED', {'GET': path, 'status': status, 'answer': answer})
        return answer

    def snapshot(self, run):
        return self.get('/v1/runs/' + run)

    def submit(self, run, kind, payload):
        for _ in range(20):
            revision = self.snapshot(run)['revision']
            key = f'm4-{self.path}-{kind}-{time.monotonic_ns()}'
            body = {'schema_version': '1.0', 'command_id': key, 'idempotency_key': key, 'expected_revision': revision,
                    'run_id': run, 'kind': kind, 'payload': payload}
            status, answer = self.http('POST', '/v1/commands', body)
            self.http_log.append({'request': body, 'status': status, 'response': answer})
            if status == 409 and (answer or {}).get('code') == 'STALE_REVISION':
                continue
            if status != 202:
                raise SetupError('SETUP_STEP_FAILED', {'POST': kind, 'status': status, 'answer': answer})
            return answer
        raise SetupError('SETUP_STEP_FAILED', {'POST': kind, 'stale': 20})

    def start_events(self):
        self.stream = http.client.HTTPConnection('127.0.0.1', self.info['port'], timeout=SSE_S)
        self.stream.request('GET', '/v1/events?after=0', headers={
            'X-HoH-Token': self.info['token'], 'Host': f'127.0.0.1:{self.info["port"]}', 'Accept': 'text/event-stream'})
        response = self.stream.getresponse()
        if response.status != 200:
            raise SetupError('SETUP_STEP_FAILED', {'events': response.status})

        def collect():
            try:
                while line := response.readline():
                    if line.startswith(b'data:'):
                        self.events.append(json.loads(line[5:]))
            except Exception as error:  # noqa: BLE001 -- reported by wait(), unless this chain is stopping
                if not self.stopping:
                    self.event_error = repr(error)
            finally:
                response.close()
        self.thread = threading.Thread(target=collect, daemon=True, name=f'm4-setup-sse-{self.path}')
        self.thread.start()

    def matching(self, kind, run=None):
        return [e for e in list(self.events) if e['kind'] == kind and (run is None or e.get('run_id') == run)]

    def tasks(self, run):
        page = self.get(f'/v1/runs/{run}/tasks?limit=500')
        if page['next_cursor'] is not None:
            raise SetupError('SETUP_STEP_FAILED', {'tasks': 'more than one page'})
        return page['items']

    def fixture_rows(self, name):
        path = self.agent / name
        return [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []

    def wait(self, step, what, predicate, seconds=60):
        def observed():
            if self.event_error:
                raise StepFailed(step, {'events': self.event_error})
            return predicate()
        # DC-R23c item 3: judged when the observation completed (an observation after the bound is none).
        got = Deadline.after(seconds).wait(observed)
        if got.ok:
            return got.value
        raise StepFailed(step, f'{what}: not observed within {seconds}s; last events: {self.events[-5:]}')

    def caught_up(self, step, snapshot, what):
        """Wait until this connection's SSE buffer reached the snapshot's watermark, so a match on the buffer sees
        every event the snapshot reflects (M4T03R23-200: the projection can be ahead of this connection's stream)."""
        self.wait(step, f'SSE caught up to {what}',
                  lambda: self.events and self.events[-1]['seq'] >= snapshot['watermark'])

    def quiescent(self, step, run):
        snapshot = self.snapshot(run)
        self.caught_up(step, snapshot, 'the cancellation')
        tasks = self.tasks(run)
        # The task API joins the permanent lease slot (leases.rs:1-8): a historical lease is no live Attempt.
        check(step, all(t['state'] in TERMINAL_TASK for t in tasks), tasks)
        attempts = {}
        for event in self.matching('attempt.moved', run):
            attempts[event['payload']['attempt_id']] = event['payload']['to']
        check(step, attempts and all(s in TERMINAL_ATTEMPT for s in attempts.values()), attempts)
        for turn in self.fixture_rows('turns.jsonl'):
            if turn['ident'].get('run_id') == run:
                pid, start = turn['process']['pid'], turn['process']['start_time']
                check(step, not Path(f'/proc/{pid}/stat').exists() or start_time(pid) != start, turn)
        return {'snapshot': snapshot, 'tasks': tasks, 'attempts': attempts}

    def step(self, step, facts):
        self.steps.append({'step': step, 'status': 'PASS', 'mode': 'product+synthetic', **now(), 'facts': facts})

    # -- steps 1-13 ---------------------------------------------------------------------------------------------
    def prove(self) -> dict:
        config = 'config_version="1.0"\n[project]\ndefault_mode="BUILD"\n'
        config += ''.join(f'[team.{role}]\nagent="claude"\n' for role in ROLES)
        (self.project / '.hoh/config.toml').write_text(config)
        draft = self.cli(3, 'm4 draft')['run_id']
        team = self.get(f'/v1/runs/{draft}/team')
        check(1, len(team['items']) == 6 and all(m['agent'] == 'claude' for m in team['items']), team)
        # M4T03R23-503: the negative match only once this connection's stream reached what the projection reflects.
        self.caught_up(1, self.snapshot(draft), 'the draft snapshot')
        check(1, not self.matching('config.invalid'), self.matching('config.invalid'))
        self.step(1, team)
        self.wait(2, 'compat suite', lambda: self.matching('compat.suite_completed'))
        compat = self.matching('compat.suite_completed')
        manifest = json.loads((self.project / '.hoh/compat-manifest.json').read_text())
        check(2, manifest['agents']['claude']['suite']['status'] == 'PASS', manifest)
        check(2, all(e['payload']['agent'] == 'claude' and e['payload']['status'] == 'PASS' for e in compat), compat)
        check(2, all(m['blocked_reason'] != 'COMPAT_UNVERIFIED' for m in self.get(f'/v1/runs/{draft}/team')['items']), 'team')
        self.step(2, {'events': compat, 'manifest': manifest})
        snapshot = self.snapshot(draft)
        check(3, snapshot['state'] == 'BLOCKED' and snapshot['projection']['mode'] == 'BUILD', snapshot)
        check(3, len(snapshot['projection']['questions']) == 1, snapshot)
        self.caught_up(3, snapshot, 'the BLOCKED snapshot')
        questions = self.matching('question.asked', draft)
        check(3, len(questions) == 1 and questions[0]['payload']['reason'] == 'no_spec', questions)
        self.step(3, {'snapshot': snapshot, 'questions': questions})
        self.cli(4, 'draft', draft)
        self.wait(4, 'draft request', lambda: self.matching('spec.draft_requested', draft))
        check(4, len(self.matching('spec.draft_requested', draft)) == 1, 'one draft request')
        released = self.wait(4, 'no_spec released', lambda: [e for e in self.matching('run.blocker_released', draft)
                                                             if e['payload']['source'] == 'runtime:no_spec'])
        self.step(4, {'requested': self.matching('spec.draft_requested', draft), 'released': released})
        self.wait(5, 'baseline', lambda: self.matching('run.baseline', draft))
        baseline = self.matching('run.baseline', draft)
        check(5, len(baseline) == 1 and baseline[0]['payload']['test_commands'] == ['unknown'], baseline)
        check(5, not any(e['payload'].get('reason') == 'baseline_tests' for e in self.matching('question.asked', draft)), 'baseline_tests')
        self.step(5, baseline)
        ended = self.wait(7, 'draft completion or rejection', lambda: self.matching('spec.draft_completed', draft)
                          or self.matching('task.protocol_correction', draft) or self.matching('spec.draft_rejected', draft))
        dispatched = self.matching('spec.draft_dispatched', draft)
        check(6, dispatched and dispatched[0]['payload']['lease']['kind'] == 'writer', dispatched)
        attempt = dispatched[0]['payload']['attempt_id']
        terminal = self.wait(6, 'CTO settled', lambda: [e for e in self.matching('attempt.moved', draft)
                                                       if e['payload']['attempt_id'] == attempt and e['payload']['to'] == 'SETTLED'])
        check(6, any(t['role'] == 'cto' and t['ident'].get('attempt_id') == attempt for t in self.fixture_rows('turns.jsonl')), 'cto turn')
        self.step(6, {'dispatched': dispatched, 'ended': terminal})
        check(7, ended[0]['kind'] == 'spec.draft_completed' and len(self.matching('spec.draft_completed', draft)) == 1, ended)
        commit = ended[0]['payload']['git_commit']
        files = self.git('ls-tree', '-r', '--name-only', commit, 'docs/spec').splitlines()
        check(7, files == ['docs/spec/index.json', 'docs/spec/m4.md', 'docs/spec/spec.md'], files)
        index = self.git('show', commit + ':docs/spec/index.json').encode()
        check(7, hashlib.sha256(index).hexdigest() == ended[0]['payload']['spec_sha256'], 'spec_sha256')
        indexed = json.loads(index)['files']
        check(7, [f['path'] for f in indexed] == [p for p in files if p.endswith('.md')], indexed)
        for source in indexed:
            body = self.git('show', commit + ':' + source['path']).encode()
            check(7, source['sha256'] == hashlib.sha256(body).hexdigest(), source)
        changed = self.git('diff', '--name-only', self.initial, commit).splitlines()
        check(7, changed and all(p.startswith('docs/') for p in changed), changed)
        self.step(7, {'completed': ended, 'committed_files': files, 'changed': changed})
        self.approve(8, draft)
        approved = self.wait(8, 'approved specification', lambda: self.matching('spec.changed', draft))
        check(8, len(approved) == 1 and approved[0]['payload']['cause'] == 'approved', approved)
        check(8, approved[0]['payload']['command_id'].endswith('/spec-approval'), approved)
        check(8, approved[0]['payload']['spec_revision'] == 1, approved)
        check(8, self.snapshot(draft)['projection']['mode'] == 'PLAN', 'D stays PLAN')
        self.step(8, {'approved': approved, 'snapshot': self.snapshot(draft), 'host': self.record['approval']['host_after']})
        self.submit(draft, 'CancelRun', {'reason': 'm4 draft finished'})
        self.wait(9, 'draft cancelled', lambda: self.snapshot(draft)['state'] == 'CANCELLED')
        self.step(9, self.quiescent(9, draft))
        self.after = self.snapshot(draft)['watermark']
        self.record['sse_after'] = self.after
        return {'draft': draft, 'approved': approved}

    def load(self, approved, on_run=None) -> str:
        """Steps 10-13: the load Run L to its Developer Attempt RUNNING (the driver's streams are opened before)."""
        load = self.cli(10, 'm4 load')['run_id']
        if on_run is not None:
            on_run(load)
        adopted = self.wait(10, 'load adopted specification', lambda: self.matching('spec.changed', load))
        check(10, len(adopted) == 1 and adopted[0]['payload']['cause'] == 'adopted', adopted)
        check(10, adopted[0]['payload']['spec_id'] == approved[0]['payload']['spec_id'], adopted)
        check(10, self.snapshot(load)['projection']['mode'] == 'BUILD', 'L is BUILD')
        check(10, not any(e['payload'].get('reason') == 'no_spec' for e in self.matching('question.asked', load)), 'no_spec')
        self.step(10, {'adopted': adopted, 'snapshot': self.snapshot(load)})
        self.wait(12, 'plan imported', lambda: self.matching('plan.imported', load))
        self.wait(12, 'spec review report', lambda: self.matching('spec_review.reported', load))
        reports = self.matching('spec_review.reported', load)
        check(12, len(reports) == 1 and reports[0]['payload']['state'] == 'CURRENT', reports)
        check(12, reports[0]['payload']['status'] == 'PASS' and not reports[0]['payload']['reasons'], reports)
        check(12, reports[0]['payload']['spec_id'] == approved[0]['payload']['spec_id'], reports)
        self.step(12, reports)
        running_snapshot = self.wait(11, 'load RUNNING',
                                     lambda: (lambda s: s if s['state'] == 'RUNNING' else None)(self.snapshot(load)))
        self.caught_up(11, running_snapshot, 'the RUNNING snapshot')
        applied = self.matching('decision.applied', load)
        imports = [e for e in applied if e['payload']['kind'] == 'create_tasks']
        check(11, len(imports) == 1 and len(self.matching('plan.imported', load)) == 1, applied)
        running = [e for e in applied if e['payload'].get('run') == {'from': 'READY', 'to': 'RUNNING'}]
        check(11, len(running) == 1, applied)
        ready = self.matching('readiness.passed', load)
        check(11, ready and ready[0]['seq'] < running[0]['seq'], (ready, running))
        retriggers = [e for e in self.matching('supervisor.retrigger', load)]
        wakes = [{'mono_ns': c.get('mono_ns'), 'state': c['wake'].get('Run 状态'), 'attempt_id': c['wake'].get('attempt_id')}
                 for c in self.fixture_rows('commander.jsonl') if c['wake'].get('run_id') == load]
        self.step(11, {'plan': self.matching('plan.imported', load), 'applied': applied, 'readiness': ready,
                       'retriggers': {'count': len(retriggers), 'events': retriggers}, 'commander_wakes': wakes})
        developer = self.wait(13, 'developer process', lambda: [d for d in self.fixture_rows('developer.jsonl')
                                                                 if d['ident'].get('run_id') == load])[0]
        attempt = developer['ident']['attempt_id']
        self.wait(13, 'developer RUNNING event', lambda: [e for e in self.matching('attempt.moved', load)
                                                          if e['payload']['attempt_id'] == attempt and e['payload']['to'] == 'RUNNING'])
        tracking = self.wait(13, 'developer tracking', lambda: [e for e in self.matching('attempt.tracking', load)
                                                               if e['payload']['attempt_id'] == attempt])
        check(13, len(tracking) == 1 and tracking[0]['payload']['tracking'] == 'cgroup', tracking)
        host_group = lifecycle.cgroup_dir(self.host['cgroup'])
        attempt_group = Path(tracking[0]['payload']['cgroup'])
        check(13, attempt_group.is_relative_to(host_group) and attempt_group != host_group, (str(attempt_group), str(host_group)))
        for member in (developer['process'], developer['descendant']):
            check(13, start_time(member['pid']) == member['start_time'], member)
            check(13, lifecycle.cgroup_dir(cgroup_of(member['pid'])) == attempt_group, member)
        check(13, os.getsid(developer['descendant']['pid']) == developer['descendant']['pid'], developer['descendant'])
        check(13, not any(e['payload']['kind'] == 'dispatch' for e in applied), 'no dispatch decision')
        check(13, all(t['state'] != 'BLOCKED' for t in self.tasks(load)), 'no BLOCKED task')
        check(13, not self.matching('config.invalid'), 'config.invalid')
        self.p.register({'kind': 'cgroup', 'path': '/' + str(attempt_group.relative_to(lifecycle.CGROUP_ROOT)),
                         'role': 'attempt', 'group': 'release'})
        for member, role in ((developer['process'], 'agent'), (developer['descendant'], 'setsid-descendant')):
            self.p.register({'kind': 'process', 'pid': member['pid'], 'start': member['start_time'], 'role': role,
                             'group': 'release'})
        self.step(13, {'snapshot': self.snapshot(load), 'tracking': tracking, 'developer': developer,
                       'host_cgroup': self.host['cgroup']})
        self.load_run = load
        return load

    # -- identity and envelope ----------------------------------------------------------------------------------
    def identity(self, k: int) -> dict:
        """Decision 1 身份与包络读回, before sampling: the host, its unit, the cgroup chain to the outer scope, every
        Attempt the database registered (candidate_readback over the helper) under the host's cgroup, and the
        slice subtree's limits and every PID's affinity.

        An empty ControlGroup is the cgroup root and is never walked. The unit is treated as holding nothing only
        when systemd says it is not loaded or not active. A loaded and active unit whose ControlGroup is empty is
        IDENTITY_UNREAD, and the detail names the unit. A transient state (activating, deactivating) or a missing
        LoadState or ActiveState is IDENTITY_UNREAD and records those states; it does not prove the unit is empty."""
        pid = self.info['pid']
        rec = {'boot_id': boot_id(), 'host_json': self.info, 'k': k, 'path': self.path, **now()}
        try:
            fd = os.pidfd_open(pid)
            try:
                rec['pidfd'] = True
            finally:
                os.close(fd)
        except OSError as exc:
            rec['pidfd'] = f'failed: {exc}'
        rec['host'] = {'pid': pid, 'start_time': start_time(pid), 'pgid': os.getpgid(pid), 'cgroup': cgroup_of(pid)}
        unit = self.host_unit()
        rec['unit'] = self.p.show(unit, 'Id,MainPID,ControlGroup,InvocationID,LoadState,ActiveState')
        if self.path == 'service':
            rec['unit_main_pid_is_host'] = int(rec['unit'].get('MainPID') or 0) == pid
        else:
            rec['unit']['MainPID'] = None
            cg = rec['unit'].get('ControlGroup', '')
            # An empty ControlGroup is the cgroup root and is never walked. Holding nothing is only when systemd
            # says the unit is not loaded or not active; a loaded active unit is refused here, before any walk.
            if not cg or lifecycle.cgroup_path(cg) == '/':
                load = rec['unit'].get('LoadState')
                active_state = rec['unit'].get('ActiveState')
                loaded = load == 'loaded'
                active = active_state == 'active'
                states = f'LoadState={load!r}, ActiveState={active_state!r}'
                transient = active_state in ('activating', 'deactivating', 'reloading', 'maintenance')
                missing = load in (None, '') or active_state in (None, '')
                if loaded and active:
                    why = (f'the unit {unit} has an empty ControlGroup: an empty ControlGroup is the cgroup root '
                           f'and is never walked ({states})')
                elif missing or transient:
                    why = (f'the unit {unit} identity is unconfirmed ({states}): an empty ControlGroup is never '
                           'walked and this read does not prove the unit holds nothing')
                else:
                    why = (f'the unit {unit} does not hold the host: an empty ControlGroup is holding nothing '
                           f'because systemd says the unit is not loaded or not active ({states})')
                raise SetupError('IDENTITY_UNREAD', why)
            try:
                procs = private.subtree_pids(rec['unit'].get('ControlGroup', ''))
            except OSError as exc:
                raise SetupError('IDENTITY_UNREAD', {'cgroup.procs': f'{type(exc).__name__}: {exc}'}) from None
            rec['unit_main_pid_is_host'] = pid in procs
        chain, cg = [], rec['host']['cgroup']
        while cg and cg != '/':
            ident = lifecycle.cgroup_id(cg)
            chain.append({'cgroup': cg, 'ino': ident[1] if ident else None})
            if cg == self.p.cgroup:
                break
            cg = cg.rsplit('/', 1)[0]
        rec['cgroup_chain'] = chain
        rec['chain_reaches_outer_scope'] = bool(chain) and chain[-1]['cgroup'] == self.p.cgroup
        try:
            regs = candidate_readback.attempt_registrations(self.helper, self.project / '.hoh/state.db')
        except (candidate_readback.ReadbackError, OSError, subprocess.SubprocessError) as exc:
            raise SetupError('IDENTITY_UNREAD', {'attempt_tracking': str(exc)}) from None
        host_dir = str(lifecycle.cgroup_dir(rec['host']['cgroup']))
        rec['attempts'] = [dict(r, under_host=r['tracking'] == 'cgroup' and bool(r['cgroup'])
                                and candidate_readback.under(r['cgroup'], host_dir)) for r in regs]
        rec['envelope'] = envelope(self.p.records['slice']['ControlGroup'])
        problems = []
        if not rec['unit_main_pid_is_host']:
            problems.append('the unit does not hold the host')
        if not rec['chain_reaches_outer_scope']:
            problems.append('the host cgroup is not below the outer scope')
        if not all(a['under_host'] for a in rec['attempts']):
            problems.append('an Attempt cgroup is not below the host cgroup')
        envelope_problems = rec['envelope']['problems']
        unread = [row for row in envelope_problems if isinstance(row, dict) and 'unreadable' in row]
        rest = [row for row in envelope_problems if row not in unread]
        rec['problems'] = problems + envelope_problems
        self.record.setdefault('identities', []).append({'k': k, 'problems': rec['problems']})
        # An unreadable member list is IDENTITY_UNREAD. A limit or affinity row stays REFERENCE_ENV_MISMATCH.
        # Identity problems with no unread row keep the previous detail (the identity problems alone).
        if unread:
            raise SetupError('IDENTITY_UNREAD', problems + unread)
        if problems:
            raise SetupError('IDENTITY_UNREAD', problems)
        if rest:
            raise SetupError('REFERENCE_ENV_MISMATCH', rest, category='envelope')
        return rec

    # -- end ----------------------------------------------------------------------------------------------------
    def cancel_runs(self) -> list:
        errors = []
        if self.info:
            for run in self.runs:
                try:
                    if self.snapshot(run)['state'] not in ('CANCELLED', 'COMPLETED', 'FAILED'):
                        self.submit(run, 'CancelRun', {'reason': 'm4 setup end'})
                        self.wait('end', 'cancellation', lambda: self.snapshot(run)['state'] == 'CANCELLED')
                except (SetupError, StepFailed, OSError, ValueError, KeyError) as error:
                    errors.append(repr(error))
        return errors

    def close(self) -> None:
        self.stopping = True
        if self.stream:
            self.stream.close()
        if self.thread:
            Deadline.after(SSE_JOIN_S).join(self.thread)

    def run_setup(self) -> dict:
        """Steps 1-13 and the end of the runs (no load): the record m4/setup/<path>.json is made of."""
        try:
            self.prepare()
            proven = self.prove()
            self.load(proven['approved'])
            self.record['identity'] = self.identity(1)
            self.record['status'] = 'PASS'
        except StepFailed as exc:
            self.record.update(status='FAIL', reason='SETUP_STEP_FAILED', step=exc.step, detail=exc.detail,
                               traceback=traceback.format_exc()[-4000:])
        except SetupError as exc:
            self.record.update(status='FAIL', **exc.record(), traceback=traceback.format_exc()[-4000:])
        finally:
            self.record['cancel_errors'] = self.cancel_runs()
            self.record['http'] = self.http_log[-50:]
            self.close()
        if self.record['cancel_errors'] and self.record['status'] == 'PASS':
            self.record.update(status='FAIL', reason='SETUP_STEP_FAILED', step='end', detail=self.record['cancel_errors'])
        return self.record


    # -- the load (decision 2; R2) --------------------------------------------------------------------------------
    def run_load(self, count: int = 10000, steers: int = 100) -> dict:
        """Steps 1-9; the host's identity before any sample; the driver in its launcher service and literal scope,
        read back before its release; its auth assertion and three streams; then steps 10-13 (the load Run's
        Developer turn runs the load), this chain's own stream ended before the driver's ordered closes; the
        driver's end. The SSE records are the driver's (m4/sse/<path>.json, written by measure.py)."""
        self.driver = None
        try:
            self.prepare()
            proven = self.prove()
            self.record['identity'] = self.identity(1)
            self.driver = Driver(self, count, steers)
            self.driver.start()
            if self.driver.streams.get('ok'):
                self.load(proven['approved'], on_run=self.driver.load_run)
                self.close()
            self.driver.wait_exit()
            self.record['status'] = 'PASS' if self.driver.streams.get('ok') else 'FAIL'
            if not self.driver.streams.get('ok'):
                self.record.update(reason=self.driver.streams.get('reason', 'DRIVER_STREAMS'), step=14)
        except StepFailed as exc:
            self.record.update(status='FAIL', reason='SETUP_STEP_FAILED', step=exc.step, detail=exc.detail,
                               traceback=traceback.format_exc()[-4000:])
        except SetupError as exc:
            self.record.update(status='FAIL', **exc.record(), traceback=traceback.format_exc()[-4000:])
        finally:
            if self.driver is not None:
                self.record['driver'] = self.driver.finish()
            self.record['cancel_errors'] = self.cancel_runs()
            self.record['http'] = self.http_log[-50:]
            self.close()
        if self.record['cancel_errors'] and self.record['status'] == 'PASS':
            self.record.update(status='FAIL', reason='SETUP_STEP_FAILED', step='end', detail=self.record['cancel_errors'])
        return self.record

    def host_ended(self) -> bool:
        """A fresh readback of the host's end (the path ledger's host duty, DC-R23c item 2): its unit inactive or
        failed and its process gone; no host started is ended."""
        unit = self.host_unit() if self.host is not None or self.path == 'service' else None
        if unit is None:
            return True
        state = self.p.show(unit, 'ActiveState,SubState,MainPID')
        gone = self.host is None or not alive_as(self.host['pid'], self.host['start_time'])
        return state.get('ActiveState') in ('inactive', 'failed') and gone

    def stop_host(self) -> dict:
        """D-R2-4: the service path's host stops before the next path's load (group teardown proves it later). The stop
        is checked (M4T03R23-102): `ok` only when systemctl stop exited 0, the unit reads back inactive or failed and
        the host process (when one started) has ended; the caller starts no further path otherwise."""
        unit = self.host_unit() if self.host is not None or self.path == 'service' else None
        if unit is None:   # the scope path's host unit is named by its cgroup: no host started, nothing to stop
            rec = {'unit': None, 'stop_exit': None, 'state': None, 'host_ended': True, 'ok': True, **now()}
            self.record['host_stopped'] = rec
            return rec
        try:
            stop = self.p.systemctl('stop', unit, timeout=HOST_STOP_S)
            state = self.p.show(unit, 'ActiveState,SubState,MainPID')
            code, error = stop.returncode, None
        except (SetupError, OSError, subprocess.SubprocessError) as exc:
            state, code, error = None, None, f'{type(exc).__name__}: {exc}'
        gone = self.host is None or not alive_as(self.host['pid'], self.host['start_time'])
        ok = code == 0 and (state or {}).get('ActiveState') in ('inactive', 'failed') and gone
        rec = {'unit': unit, 'stop_exit': code, 'state': state, 'host_ended': gone, 'ok': ok, 'error': error, **now()}
        self.record['host_stopped'] = rec
        return rec


class Driver:
    """`m4_measure drive` of one path (decision 1): the launcher service waits only, the driver runs in the literal
    scope it asks for; ready file, identity readback, release file; the load Run handed over in load.json."""

    def __init__(self, chain: Chain, count: int, steers: int):
        self.chain, self.count, self.steers = chain, count, steers
        self.dir = chain.base / 'driver'
        self.dir.mkdir()
        self.rec = None
        self.streams = {}
        self.done = False
        # DC-R23b item 2, DC-R23c item 1 (M4T03R23-301, -400): the launcher service and its scope are duties of this
        # driver's child of the path ledger from before their systemd-run; finish() stops them by name (the launcher
        # first) and reads back whether they ended.
        self.owner = chain.ledger.child(f'driver-{chain.path}')

    def start(self) -> None:
        c = self.chain
        unit = c.host_unit()
        host = dict(c.host, unit=unit, invocation_id=c.p.show(unit, 'InvocationID').get('InvocationID'))
        host.pop('cgroup', None)
        argv = [c.m4_measure, 'drive', '--dir', self.dir, '--path', c.path, '--project', c.project, '--after', c.after,
                '--host-identity', json.dumps(host), '--agent-record', c.agent / 'developer.jsonl', '--exec',
                c.p.exec_id, '--count', self.count, '--steers', self.steers]
        # The driver needs no test PATH (and never the scope path's systemd-run forwarder).
        self.rec = c.p.launcher(c.path, argv, cwd=c.project, files=self.dir, owner=self.owner)
        ready = self.wait_file('ready.json', 60)
        self.rec['ready'] = ready
        c.p.driver_readback(self.rec, int(ready['pid']))
        (self.dir / 'release').write_text('{}\n')
        self.rec['released'] = now()
        self.streams = self.wait_file('streams.json', 120)
        self.rec['streams'] = self.streams

    def wait_file(self, name: str, seconds: float) -> dict:
        def read():
            try:
                return {'value': json.loads((self.dir / name).read_text())}
            except (OSError, ValueError):
                pass
            if (self.dir / 'driver.exit').exists():
                raise SetupError('DRIVER_ENDED', {'waiting_for': name, 'exit': (self.dir / 'driver.exit').read_text().strip(),
                                                  'stderr': self.stderr()})
            return None
        got = Deadline.after(seconds).wait(read, 0.02)   # DC-R23c item 3: read only after the wait is not within it
        if got.ok:
            return got.value['value']
        raise SetupError('DRIVER_TIMEOUT', {'waiting_for': name, 'stderr': self.stderr()})

    def stderr(self) -> str:
        try:
            return (self.dir / 'driver.stderr').read_text(errors='replace')[-2000:]
        except OSError:
            return ''

    def load_run(self, run: str) -> None:
        tmp = self.dir / 'load.json.tmp'
        tmp.write_text(json.dumps({'run_id': run}))
        tmp.rename(self.dir / 'load.json')

    def wait_exit(self, seconds: float = 1200) -> None:
        if not Deadline.after(seconds).wait((self.dir / 'driver.exit').exists, 0.2):   # seen late is not seen
            raise SetupError('DRIVER_TIMEOUT', {'waiting_for': 'driver.exit', 'stderr': self.stderr()})
        self.done = True

    def finish(self) -> dict:
        """The driver's record. Its units are stopped by name and read back on every end (a driver that already
        ended leaves nothing to stop): `stop_ok` is True only when every one ended; measure.run starts no further path
        otherwise, unknown included (M4T03R23-102, -301)."""
        out = {'dir': str(self.dir), 'launch': self.rec}
        rows = self.owner.close()
        out['resources'] = rows
        out['stopped'] = (self.rec or {}).get('stopped')
        out['stop_ok'] = all_ended(rows)
        try:
            out['exit'] = int((self.dir / 'driver.exit').read_text().strip())
        except (OSError, ValueError):
            out['exit'] = None
        out['stderr'] = self.stderr()
        result = self.dir / 'result.json'
        out['result'] = str(result) if result.exists() else None
        return out


def envelope(slice_cgroup: str) -> dict:
    """The slice subtree: each cgroup's limits and the strictest along its ancestors within the slice; every PID's
    affinity (a subset of 0-3); a limit wider than the envelope or an affinity wider than 0-3 is a problem.

    A removed cgroup (ENOENT, ENODEV) was empty. Any other failure to read cgroup.procs, or to list a child cgroup,
    is a problem (`unreadable`). It is not an empty member list. The error stays in this dict so identity() raises
    SetupError rather than an uncaught OSError. ENOENT or ESRCH from /proc means that process ended. Any other
    OSError on its stat or status is recorded with the pid and is not a silent skip."""
    cgroups, pids, problems = [], [], []
    top = lifecycle.cgroup_dir(slice_cgroup)

    def failed(exc: OSError) -> None:
        if lifecycle.procs_gone(exc):
            return
        problems.append({'cgroup': lifecycle.cgroup_form(getattr(exc, 'filename', None)),
                         'unreadable': f'{type(exc).__name__}: {exc}'})

    for dirpath, _dirs, _files in os.walk(top, onerror=failed):
        d = Path(dirpath)
        rel = '/' + str(d.relative_to(lifecycle.CGROUP_ROOT))
        limits = {}
        for f in ('memory.max', 'memory.swap.max', 'cpu.max'):
            try:
                limits[f] = (d / f).read_text().strip()
            except OSError:
                limits[f] = None
        chain = [c for c in cgroups if rel == c['cgroup'] or rel.startswith(c['cgroup'] + '/')]
        effective = strictest([*(c['limits'] for c in chain), limits])
        cgroups.append({'cgroup': rel, 'limits': limits, 'effective': effective})
        if not within_envelope(effective):
            problems.append({'cgroup': rel, 'effective': effective})
        try:
            procs = lifecycle.read_cgroup_procs(d / 'cgroup.procs')
        except OSError as exc:
            procs = []
            problems.append({'cgroup': rel, 'unreadable': f'{type(exc).__name__}: {exc}'})
        for pid in procs:
            try:
                row = {'pid': pid, 'start_time': start_time(pid), 'cgroup': rel, 'Cpus_allowed_list': cpus_allowed(pid)}
            except (ValueError, IndexError):
                continue
            except OSError as exc:
                if lifecycle.proc_gone(exc):
                    continue
                problems.append({'cgroup': rel, 'pid': pid, 'unreadable': f'{type(exc).__name__}: {exc}'})
                continue
            pids.append(row)
            if not cpu_list(row['Cpus_allowed_list']) <= private.CPU_SET:
                problems.append({'pid': pid, 'affinity': row['Cpus_allowed_list']})
    return {'slice_cgroup': slice_cgroup, 'cgroups': cgroups, 'pids': pids, 'problems': problems}


def strictest(rows: list[dict]) -> dict:
    def mem(v):
        return None if v in (None, 'max') else int(v)

    def cpu(v):
        if not v:
            return None
        quota, period = v.split()
        return None if quota == 'max' else int(quota) / int(period)
    out = {}
    for key, conv in (('memory.max', mem), ('memory.swap.max', mem), ('cpu.max', cpu)):
        values = [conv(r.get(key)) for r in rows if conv(r.get(key)) is not None]
        out[key] = min(values) if values else None
    return out


def within_envelope(effective: dict) -> bool:
    return effective['memory.max'] is not None and effective['memory.max'] <= private.MEMORY_MAX \
        and effective['memory.swap.max'] == 0 and effective['cpu.max'] is not None and effective['cpu.max'] <= 4.0


def shell_quote(text: str) -> str:
    return "'" + text.replace("'", "'\\''") + "'"

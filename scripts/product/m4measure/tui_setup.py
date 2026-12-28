"""The t10-block round's project: one Tool block of 100 MiB on the million-event clone (M4-T10 S2-C, plan section 2).

Product commands only, on the clone the backfill phase left (`backfill-normal`, rebound there once): the installed host is
started by a product client, the team is configured over the API and Run L is started by `hoh -p`. Nothing here opens the
database, writes SQL, uses a debug hook or changes a prepared fixture. R5 creates Git only on the disposable clone. Everything is read over the host's API and event stream, the
stream from the clone's head on, so the million events before it are never asked for.

`CloneChain` keeps setup.Chain's clients, HTTP, waits and host stop, and none of its preparation: that one needs an empty
project. The caller owns the ledger; `end` is the round's bound, which its cleanup replaces by its own.
"""
import hashlib
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
import http.client
import json
import os
import shutil
import socket
import sys
import threading
import time
from pathlib import Path
from urllib.parse import quote

import backfill_log
import candidate_readback
import lifecycle
import private
import proc
import setup
import slow_judge
import tui_chain
import tui_event
import tui_keys
from deadline import Deadline, held

HERE = Path(__file__).resolve().parent / 'fixtures'
CODEX = setup.REPO / 'tests/fixtures/protocol/codex/0.174.0'
ROUND = 'tui-block'
REQUIREMENT = 'REQ-900'             # the million-event fixture's one requirement (fixture/m4_fixture.rs)
AFTER = 'event-stream-after.jsonl'   # the raw file of the stream that is there after the slow client's pair
READER = 't10reader'                # a read-only role of its own: Focus's member, the block's author
WINDOWS = 't10windows'             # its newest Attempt must not replace the Tool in Focus
APPENDER = 'researcher'             # its Attempt runs the event bursts
BYTES, PART = 100 << 20, 256 << 10  # the block, and one part of it as the product stores it
CLIENTS = 300                       # client numbers: service 0+, scope 100+, t05 200+
STEP_S = 0.02
SUITES_S, RUNNING_S, BLOCK_S, READY_S, END_S, INDEX_S = 120, 120, 180, 60, 60, 60
CUT_S = 10                          # the host's line on a stream that this side closed
SLOW = 3                            # the slow client's load: its STEER, its burst, behind both measured ones


def check(step, cond, detail: str):
    """A step's fact; `detail` is this module's own text, so the record may carry it."""
    if not cond:
        error = setup.StepFailed(step, detail)
        error.public_detail = detail
        raise error


def slice_state(cgroup, ident):
    """What lives in the measure phase's one slice, the cgroup of this (device, inode): 'empty' (a removed one had no process
    left), 'populated' or 'unknown'. Every unit of the phase is below it: its hosts, agents, clients, launchers and scopes."""
    try:
        state = 'unknown' if ident is None else lifecycle.cgroup_state(cgroup, ident)
    except OSError:
        return 'unknown'
    return {'removed': 'empty', 'replaced': 'unknown'}.get(state, state)


def gone(process):
    """Whether this process is no more: True, False, or None when /proc gave no whole answer."""
    same = proc.same_process(process['pid'], process['start_time'])
    return None if same is None else not same


def confirmed(process):
    """This identity, once /proc said that its process is there: a cut one would read as another process's, so as its end."""
    check('confirm', gone(process) is False, 'a process was not confirmed')
    return process


def socket_names(project):
    """What the two names of the host's socket hold: [device, inode], null for none, else the error's name."""
    def held(name):
        try:
            st = (project / '.hoh' / name).lstat()
        except OSError as exc:
            return None if isinstance(exc, FileNotFoundError) else type(exc).__name__
        return [st.st_dev, st.st_ino]
    return {name: held(name) for name in ('host.sock', 'm4px.sock')}


class CloneChain(setup.Chain):
    def __init__(self, priv, hoh, m4_measure, helper, *, ledger, project, fixture_run, end, requirement=REQUIREMENT):
        super().__init__(priv, 'service', hoh, m4_measure, helper, ledger=ledger)
        self.base = priv.root / ROUND
        self.project, self.fixture_run, self.end = Path(project), fixture_run, end
        self.agent, self.bin, self.fwd = self.base / 'agent', self.base / 'bin', self.base / 'fwd'
        self.requirement, self.size = requirement, BYTES
        self.seed = hashlib.sha256(priv.exec_id.encode('ascii')).hexdigest()
        self.nonce = hashlib.sha256(self.seed.encode('ascii')).hexdigest()[:16]
        self.head = self.run_id = self.appender = self.stream_socket = None
        self.parts, self.read_to, self.appended = [], 0, 0
        self.keys = False
        self.frames = None              # tui_event.Stream, the stream's raw file
        self.run_state = None
        self.window_reads = {}
        self.facts = {}                 # what each step saw, for the record: public values only
        self.record.update(path=ROUND, mode='component', gate=False)
        self.cut_at = None              # the last seq of the round's own stream, once that was cut (cut_events)
        self.look = lambda: None        # the round's guard's (deadline.Guard.look), where one has the signals

    def _take_host(self, seen):
        self._host = None               # nothing of a host that was not confirmed is kept
        self._host = seen and confirmed(seen)
    host = property(lambda self: self._host, _take_host)

    # -- the resources: registered before their starts, stopped by the ledger ------------------------------------------
    def own_host(self):
        self.host_duty = self.ledger.register('host', private.host_unit(self.project), stop=self.stop_host,
                                              ended=self.host_ended, stop_s=setup.HOST_STOP_S)

    def process_ended(self):
        """The host's process: as /proc says once it was confirmed. Before that unknown, unless no client that can start it ran."""
        return gone(self.host) if self.host else None if self.clients else True

    def host_ended(self):
        return super().host_ended() and self.process_ended()

    def stop_host(self):
        """The chain's stop, with this one word on the process's end: with an unknown one the stop is not ok."""
        said, ended = super().stop_host(), self.process_ended()
        said.update(host_ended=ended, ok=said['ok'] and ended is True)
        return said

    def own_run(self):
        """Run L, cancelled before its host stops (a later duty is stopped first)."""
        self.run_duty = self.ledger.register('run', 'Run L', stop=self.end_runs, ended=self.runs_ended)

    def end_runs(self):
        errors = self.cancel_runs()
        try:
            self.run_state = {run: self.snapshot(run)['state'] for run in self.runs} if self.info else {}
        except (private.SetupError, OSError, ValueError, KeyError) as exc:
            errors.append(type(exc).__name__)       # the states stay as they were last read
        return {'ok': not errors, 'errors': len(errors), 'states': self.run_state}

    def runs_ended(self):
        """Whether every Run this round started reads terminal: over the API while its host lives, else as the host last said.
        Unknown (null) when a start was asked for and no Run's id came back."""
        if not self.runs:
            return None
        if self.host is not None and not self.host_ended():
            self.run_state = {run: self.snapshot(run)['state'] for run in self.runs}
        return all((self.run_state or {}).get(run) in ('CANCELLED', 'COMPLETED', 'FAILED') for run in self.runs)

    # -- setup.Chain's parts that differ on a clone ----------------------------------------------------------------------
    def snapshot(self, run):
        """The host's answer on this Run. One that names another Run, or none, says nothing of it."""
        said = super().snapshot(run)
        if said.get('run_id') != run:
            raise private.SetupError('SETUP_STEP_FAILED', {'GET': 'run', 'asked': run, 'answer': said.get('run_id')})
        return said

    @staticmethod
    def accepted(command, answer):
        """The answer of a 202 is this command's, in its Run."""
        return isinstance(answer, dict) and all(answer.get(k) == v for k, v in dict(
            command_id=command['command_id'], run_id=command['run_id'], status='ACCEPTED').items())

    def submit(self, run, kind, payload):
        answer = super().submit(run, kind, payload)
        if not self.accepted(self.http_log[-1]['request'], answer):
            raise private.SetupError('SETUP_STEP_FAILED', {'POST': kind, 'asked': run, 'answer': answer})
        return answer

    def p_client_number(self):
        return CLIENTS + self.clients

    def wait(self, step, what, predicate, seconds=60):
        def observed():
            if self.event_error:
                raise setup.StepFailed(step, {'events': self.event_error})
            return predicate()
        got = Deadline.after(seconds).earliest(self.end).wait(observed)
        check(step, got.ok, f'{what}: not observed in time')
        return got.value

    def _launcher(self, name, *args):
        path = self.bin / name
        path.write_text('#!/bin/sh\nexec python3 -B ' + ' '.join(setup.shell_quote(str(a)) for a in args) + ' "$@"\n')
        path.chmod(0o755)

    def enable_keys(self):
        self.keys = True

    def fixture_git(self):
        """Recreate the approved input on the disposable clone only. Remove only our own entries, after the host."""
        root = self.project
        check('fixture-git', not root.is_symlink() and not (root / '.hoh').is_symlink()
              and list(root.iterdir()) == [root / '.hoh'], 'unexpected clone contents')
        made = {}

        def create(path):
            if path.name == '.gitignore':
                path.touch(exist_ok=False)
            else:
                path.mkdir()
            st = path.lstat()
            made[path] = st.st_dev, st.st_ino

        def stop():
            check('fixture-git', not self.clients or self.host_ended(), 'host end not proven')
            for path, identity in made.items():
                if os.path.lexists(path):
                    st = path.lstat()
                    check('fixture-git', identity == (st.st_dev, st.st_ino), 'replaced project entry')
                    if path.is_dir():
                        shutil.rmtree(path)
                    else:
                        path.unlink()

        self.ledger.register('fixture-git', str(root), stop=stop, ended=lambda: not any(map(os.path.lexists, made)))
        for entry in ('.git', '.gitignore', 'docs', 'tests'):
            held(lambda: create(root / entry))
            self.look()
        self.git('init', '-q')
        (root / '.gitignore').write_text('.hoh/\n')
        spec = root / 'docs/spec'
        spec.mkdir()
        (spec / 'm4-fixture.md').write_text(
            '# 用户\nM4 fixture\n# 范围\nM4 fixture\n# 非目标\n无\n# 决策\n无\n# 开放问题\n无\n# 需求\n'
            '## REQ-900 M4 fixture requirement\n### AC-900-01\ngiven: fixture\nwhen: checked\nthen: fixture result\n'
            'check: integration\n')
        self.command([self.m4_measure, 'spec-index'])
        check('fixture-git', self.spec_hash() == '47e589b126006785338d934aa873438424c689650c1c739591cc4482acd0590e',
              'the generated index differs from the approved fixture')
        line = json.dumps(dict(schema_version='1.0', test_id='TEST-900-01', name='fixture', status='PASS'))
        command = f'test -s tests/work.txt && printf "%s\\n" \'{line}\' > "$HOH_EVIDENCE_DIR/test-results.jsonl"'
        integration = dict(mode='product', artifacts=['test-results.jsonl'], timeout_seconds=60, argv=['sh', '-c', command])
        (root / 'tests/check-plan.json').write_text(json.dumps(dict(schema_version='1.0', plan_id='t10',
                                                                    checks=dict(integration=integration))))
        self.git('add', '.gitignore', 'docs/spec', 'tests/check-plan.json')
        self.git('commit', '-qm', 'M4 approved load specification')
        check('fixture-git', not self.git('status', '--porcelain'), 'dirty project')

    def spec_hash(self):
        return hashlib.sha256(tui_chain.read(self.project / 'docs/spec/index.json')).hexdigest()

    def hold_review(self):
        path = self.agent / 'review.hold'
        identity = []

        def create():
            path.touch(exist_ok=False)
            identity.append(path.lstat())

        def remove():
            if identity and os.path.lexists(path):
                check('review', os.path.samestat(identity[0], path.lstat()), 'review hold replaced')
                path.unlink()

        self.ledger.register('review-hold', str(path), stop=remove, ended=lambda: not identity or not os.path.lexists(path))
        held(create)
        self.look()
        self.remove_hold = remove

    def release_review(self):
        at = time.monotonic_ns()
        check('review', (self.agent / 'review.hold').is_file(), 'review hold lost')
        self.remove_hold()
        end = time.monotonic_ns()
        proc.append_jsonl(self.agent / 't10-control.jsonl', dict(at=at, end=end, attempt_id=self.reviewer))
        return end - at

    @staticmethod
    def steer_id(n):
        return f'p4-P4STEER{n:04}'

    def steer(self, n):
        """One SendInput from the second client, never retried. Zero starts the readers before the measured bursts."""
        start = time.monotonic_ns()
        revision = self.snapshot(self.run_id)['revision']
        tag = f'P4STEER{n:04}'
        key = self.steer_id(n)
        command = dict(schema_version='1.0', command_id=key, idempotency_key=key, run_id=self.run_id,
                       expected_revision=revision, kind='SendInput',
                       payload=dict(text=tag, target_role='commander', input_kind='STEER'))
        status, answer = self.http('POST', '/v1/commands', command)
        end = time.monotonic_ns()
        if 0 < n < SLOW:
            proc.append_jsonl(self.agent / 't10-control.jsonl', dict(start=start, end=end, command_id=key, run_id=self.run_id,
                                                                     revision=revision, tag=tag, status=status))
        check('steer', status == 202 and self.accepted(command, answer), 'STEER was refused, or another command answered')
        return end - start

    def prepare(self, *, windows=False):
        check('project', (self.project / '.hoh/state.db').is_file(), 'the clone has no database')
        for d in (self.agent, self.bin):
            d.mkdir(parents=True)
        for name in [*setup.TOOLS, 'systemd-run']:
            found = shutil.which(name, path='/usr/bin:/bin')
            check('tools', found is not None, 'a tool of the agents is not installed')
            (self.bin / name).symlink_to(found)
        # Only the two full bursts run the train. Short component and perturbation
        # sessions keep their original plan and barrier count.
        if self.keys and self.requirement == REQUIREMENT:
            start = time.monotonic()
            self.fixture_git()
            self.facts['git_s'] = time.monotonic() - start
        self.facts['merge_windows'] = windows
        planner = Path(__file__) if windows else HERE / 't10_claude.py'
        self._launcher('claude', planner, HERE / 'claude', self.requirement, self.agent, setup.RECORDINGS,
                       self.m4_measure, 'load' if self.keys else 'hold')
        self._launcher('codex', HERE / 't10_codex', self.agent, CODEX)
        self.install()

    def install(self):
        """The clone as one more project of the installation the service path made."""
        self.p.dropin(self.project, merge_windows=self.facts['merge_windows'])
        self.record['install'] = self.p.enable(self.project)
        self.hoh = Path(self.record['install']['installed'])

    def produce(self):
        """The block's native frame, before the host starts, so that its time is in no step of the product's."""
        said = json.loads(self.command(['python3', '-B', HERE / 'tool20.py', '--out', self.agent / 'tool.jsonl', '--seed',
                                        self.seed, '--bytes', str(self.size)]))
        text = {m['name']: m['text'] for m in said['markers']}
        check('producer', said['bytes'] == self.size and text.get('first') == f'M4T10-FIRST-{self.nonce}',
              'the producer made another block')
        self.producer = said

    def _client(self, step, argv, creates):
        self.clients += 1
        done = self.p.client(self.p_client_number(), [self.hoh, *argv, '--output', 'json', '--project', self.project],
                             cwd=self.project, ledger=self.ledger, path_env=self.search_path(),
                             poll=self.register_host_early, creates=creates)
        done['step'] = step
        self.record['clients'].append(done)
        check(step, done['exit_code'] == 0, 'a product client failed')
        return done

    def start_host(self):
        self.own_host()
        self._client('host', ['attach', self.fixture_run], (self.host_duty,))
        self.host_started('host')

    def start_events(self):
        """The event stream from the clone's head on. Its reader is a duty of its own: ended after Run L's cancellation, which
        it shows, and before the host's stop, where its end is no failure."""
        self.ledger.register('events', 'the event stream', stop=self.close,
                             ended=lambda: self.thread is None or not self.thread.is_alive())
        self.head = self.open_events(tui_event.STREAM)

    def open_events(self, name=AFTER):
        """A stream from the project's head as it is now, its raw file `name`: that head."""
        head = self.snapshot(self.fixture_run)['watermark']
        check('head', type(head) is int and head > 0, 'the clone has no events')
        self.stopping = False
        self.stream = http.client.HTTPConnection('127.0.0.1', self.info['port'], timeout=self.end.remaining(setup.SSE_S))
        self.stream.connect()
        self.stream_socket = self.stream.sock        # the connection gives it to its answer and forgets it
        path = f'/v1/events?after={head}'
        self.frames = tui_event.Stream(self.base / name, dict(
            peer=list(self.stream_socket.getpeername()[:2]), local_port=self.stream_socket.getsockname()[1], path=path,
            run=self.fixture_run, host=self.host_identity(), execution=self.p.exec_id, mono_ns=time.monotonic_ns()))
        self.stream.request('GET', path, headers=dict(self._headers(), Accept='text/event-stream'))
        response = self.stream.getresponse()
        check('events', response.status == 200, 'the event stream was refused')

        def collect():
            try:
                while line := response.readline():
                    at = time.monotonic_ns()
                    event = self.frames.line(line, at)
                    if event is not None:
                        if event.get('kind') == 'public.message' and (event.get('payload') or {}).get(
                                'task_id') == f'{self.run_id}-windows':
                            self.window_reads[event['seq']] = at
                        self.events.append(event)
                if not self.stopping:
                    self.event_error = 'the event stream ended'
            except Exception as error:  # noqa: BLE001 -- reported by wait(), unless this chain is stopping
                if not self.stopping:
                    self.event_error = type(error).__name__
            finally:
                response.close()
        self.thread = threading.Thread(target=collect, daemon=True, name='m4-tui-block-sse')
        self.thread.start()
        return head

    def stream_ends(self):
        """How many events the host sent on each stream that ended, by its own log (http.rs StreamGauges), and those lines."""
        log = backfill_log.HostLog(self.project / '.hoh', 8 << 20, 5)
        try:
            log.reread()
            found = [slow_judge._ENDED.fullmatch(line.decode(errors='replace')) for _, line in log.lines()]
            return [(int(m[3]), m[0]) for m in found if m]
        finally:
            log.close()

    def cut_events(self):
        """The round's own stream ends here and its one line in the host's log is claimed, so that the slow client's judge finds no
        line but its own three. From now on `matching` asks the host's pages for what came after it."""
        before = len(self.stream_ends())
        self.close()
        check('cut', not self.thread.is_alive(), 'the reader of the stream did not end')
        self.cut_at = self.events[-1]['seq'] if self.events else self.head
        got = Deadline.after(CUT_S).earliest(self.end).wait(lambda: self.stream_ends()[before:], 0.1)
        new = got.value
        check('cut', got.ok and len(new) == 1 and new[0][0] >= self.frames.n and self.stream_ends()[before:] == new,
              'the end of the stream is not one line of its own, seen in time')
        self.facts['cut'] = dict(seq=self.cut_at, line=new[0][1])

    def matching(self, kind, run=None):
        rows = super().matching(kind, run)
        if self.cut_at is None:
            return rows
        check('events', run is not None, 'no page is of every Run')
        page = self.get(f'/v1/runs/{run}/events?kinds={kind}&after_seq={self.cut_at}&limit=500')
        check('events', page['next_cursor'] is None, 'more than one page')
        check('events', all(e['run_id'] == run and e['kind'] == kind and e['seq'] > self.cut_at for e in page['items']),
              'an event that was not asked for')
        return [e for e in rows if e['seq'] <= self.cut_at] + page['items']

    def close(self):
        """The stream's end: its reader is woken by the socket's end, not by the next event or the join's bound."""
        self.stopping = True
        if self.stream_socket is not None:
            try:
                self.stream_socket.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass                                 # the host closed it first
        super().close()

    def host_identity(self):
        return dict(pid=int(self.host['pid']), start_time=int(self.host['start_time']))

    def _headers(self):
        return {'X-HoH-Token': self.info['token'], 'Host': f'127.0.0.1:{self.info["port"]}'}

    def _asked(self, method, path, body=None):
        """(status, body) of one exchange, which takes no longer than what is left of the round's bound."""
        conn = http.client.HTTPConnection('127.0.0.1', self.info['port'], timeout=self.end.remaining(setup.HTTP_S))
        try:
            conn.request(method, path, body=None if body is None else json.dumps(body),
                         headers=dict(self._headers(), **({} if body is None else {'Content-Type': 'application/json'})))
            answer = conn.getresponse()
            return answer.status, answer.read()
        finally:
            conn.close()

    def http(self, method, path, body=None):
        status, raw = self._asked(method, path, body)
        return status, json.loads(raw or b'null')

    # -- Run L -----------------------------------------------------------------------------------------------------------
    def configure(self):
        """The team of new Runs. The clone's own defaults differ; no config file is written."""
        bindings = {'commander': dict(agent='claude'), APPENDER: dict(agent='claude'),
                    READER: dict(agent='codex', prompt='builtin:reviewer')}

        if self.keys:
            bindings.update({role: dict(agent='claude') for role in setup.ROLES})
        if self.facts['merge_windows']:
            bindings[WINDOWS] = bindings[READER].copy()

        def sent():
            revision = self.snapshot(self.fixture_run)['projection']['team_revision']
            key = f'{ROUND}-team-{revision}'
            command = dict(schema_version='1.0', command_id=key, idempotency_key=key, run_id=None,
                           expected_revision=revision, kind='ConfigureTeam',
                           payload=dict(bindings=bindings, apply_at='checkpoint'))
            status, answer = self.http('POST', '/v1/commands', command)
            self.http_log.append(dict(request=command, status=status, response=answer))
            check('team', status in (202, 409), 'ConfigureTeam was refused')
            return status == 202
        self.wait('team', 'ConfigureTeam', sent)

        def suites():
            try:
                agents = json.loads((self.project / '.hoh/compat-manifest.json').read_text())['agents']
                got = {a: agents[a]['suite']['status'] for a in ('claude', 'codex')}
            except (OSError, ValueError, KeyError, TypeError):
                return None
            return got if None not in got.values() else None
        self.facts['suites'] = got = self.wait('suites', 'the compatibility suites', suites, SUITES_S)
        check('suites', set(got.values()) == {'PASS'}, 'a compatibility suite did not pass')

    def start_run(self):
        """Run L on the fixture's own approved specification, to RUNNING: its Commander plans the reader Tasks."""
        self.own_run()
        if self.keys:
            self.hold_review()
        done = self._client('run', ['-p', 'm4 load ' + ROUND, '--detach'], (self.host_duty, self.run_duty))
        run = self.run_id = json.loads(done['stdout'])['run_id']
        self.runs.append(run)
        adopted = self.wait('specification', 'the adopted specification', lambda: self.matching('spec.changed', run))
        check('specification', adopted[0]['payload']['cause'] == 'adopted', "not the fixture's specification")
        team = {m['role']: m['agent'] for m in self.get(f'/v1/runs/{run}/team')['items']}
        check('team', team.get(READER) == 'codex' and (not self.facts['merge_windows'] or team.get(WINDOWS) == 'codex')
              and team.get('commander') == team.get(APPENDER) == 'claude',
              'unexpected bindings')
        self.wait('running', 'Run L RUNNING', lambda: self.snapshot(run)['state'] == 'RUNNING', RUNNING_S)
        if self.keys:
            start = time.monotonic()
            spec = adopted[0]['payload']
            check('specification', spec['spec_revision'] == 1 and spec['spec_sha256'] == self.spec_hash(),
                  'adoption does not match the working tree')
            check('team', all(team.get(role) == 'claude' for role in setup.ROLES), 'unexpected scripted team')
            [ready] = self.wait('review', 'review held', lambda: self.fixture_rows('t10-review.jsonl'))
            self.reviewer = ready['attempt_id']
            qa = self.wait('qa', 'QA report', lambda: [e['payload'] for e in self.matching('verification.report', run)
                                                       if e['payload']['role'] == 'qa'])[0]
            self.wait('qa', 'QA settled', lambda: self.settled(qa['attempt_id']))
            check('review', qa['status'] == 'PASS' and not self.matching('candidate.accepted', run), 'unexpected QA or join')
            self.steer(0)
            self.wait('staged', 'reader plan', lambda: len(self.matching('plan.imported', run)) == 2)
            self.facts['setup_s'] = time.monotonic() - start + self.facts.get('git_s', 0)
        tasks = {t['task_id'] for t in self.tasks(run)}
        check('plan', {f'{run}-tool', f'{run}-append'} <= tasks, 'the two reader Tasks are not there')
        self.facts['run'] = dict(run_id=run, head=self.head, specification=adopted[0]['payload'].get('spec_id'), team=team,
                                 tasks=sorted(tasks))

    def block(self):
        """The Tool block whole and its author settled, the appender waiting: what the plan names of them."""
        run = self.run_id
        done = self.wait('block', 'the Tool block', lambda: [
            e for e in self.matching('public.tool_completed', run) if e['payload']['complete']], BLOCK_S)[0]
        self.parts = self.matching('public.tool_completed', run)
        block, attempt = done['payload']['block_id'], done['payload']['attempt_id']
        check('parts', len(self.parts) == self.size // PART and all(
            e['payload']['block_id'] == block and e['payload']['first_offset'] == i * PART
            for i, e in enumerate(self.parts)), 'the block is not whole')
        self.wait('reader', 'the reader settled', lambda: self.settled(attempt))
        [ready] = self.wait('appender', 'the appender', lambda: self.fixture_rows('t10-append.jsonl'), READY_S)
        self.appender = ready['attempt_id']
        # public.diagnostic may arrive first. Wait for the message before taking the burst baseline.
        [message] = self.wait('appender', "the appender's message", lambda: [
            e for e in self.matching('public.message', run) if e.get('attempt_id') == self.appender], READY_S)
        if self.keys:
            spec = self.matching('spec.changed', run)[0]['payload']
            proc.append_jsonl(self.agent / 't10-control.jsonl', dict(
                project_id=done['project_id'], spec_id=spec['spec_id'], spec_sha256=spec['spec_sha256'],
                requirement=self.requirement, role_epoch=message['payload']['role_epoch']))
        self.facts['block'] = dict(block_id=block, seq=done['seq'], bytes=self.size, parts=len(self.parts),
                                   project_id=done['project_id'], run_id=run)
        return self.facts['block']

    def settled(self, attempt):
        return [e for e in self.matching('attempt.moved', self.run_id)
                if e['payload']['attempt_id'] == attempt and e['payload']['to'] == 'SETTLED']

    def of_the_load(self, kind, attempt, task):
        """The events of the slow load's Attempt. One that has its name at the top or in the payload has it in both, and its Task."""
        rows = [e for e in self.matching(kind, self.run_id) if attempt in (e.get('attempt_id'), e['payload'].get('attempt_id'))]
        check('identity', all((e.get('attempt_id'), e['payload'].get('attempt_id'), e['payload'].get('task_id')) == (attempt, attempt, task)
                              for e in rows), f"{kind} of the slow load names another Attempt or Task")
        return rows

    def under_host(self, tracking):
        """This Attempt is tracked by a cgroup below the live host's."""
        return tracking.get('tracking') == 'cgroup' and candidate_readback.under(
            str(tracking.get('cgroup')), str(lifecycle.cgroup_dir(self.host['cgroup'])))

    def identity(self):
        """Every Attempt registered since the head runs below the live host; the clone's older ones are history. The slice's
        limits and affinities as the other paths read them."""
        rows = [dict(attempt_id=e['payload'].get('attempt_id'), run_id=e.get('run_id'), under_host=self.under_host(e['payload']))
                for e in self.matching('attempt.tracking')]
        self.facts['attempts'] = rows
        check('identity', {self.appender, self.parts[0]['payload']['attempt_id']} <= {r['attempt_id'] for r in rows}
              and all(r['under_host'] and r['run_id'] == self.run_id for r in rows), 'an Attempt is not below the host')
        problems = setup.envelope(self.p.records['slice']['ControlGroup'])['problems']
        check('envelope', not problems, 'the slice is not within the envelope')

    def build(self):
        self.start_host()
        self.configure()
        self.start_run()
        block = self.block()
        self.identity()
        return block

    def verify_block(self):
        """Before attach, compare every artifact with the independent stream's part and the whole with the producer."""
        whole, parts = hashlib.sha256(), []
        self.facts['block']['verified_parts'] = parts
        for i, event in enumerate(self.parts):
            part = event['payload']
            [ref] = part['refs']
            raw = self.artifact(ref['artifact_id'])
            digest = hashlib.sha256(raw).hexdigest()
            parts.append(dict(seq=event['seq'], artifact_id=ref['artifact_id'], bytes=len(raw), sha256=digest,
                              committed_bytes=ref['bytes'], committed_sha256=ref['sha256'], part_sha256=part['sha256']))
            check('block', len(raw) == ref['bytes'] == PART and digest == ref['sha256'] == part['sha256']
                  and part['complete'] is (i == len(self.parts) - 1), f'part {i + 1} differs')
            whole.update(raw)
        size = len(parts) * PART
        self.facts['block'].update(verified_bytes=size, verified_sha256=whole.hexdigest(), generated_sha256=self.producer['sha256'])
        check('block', size == self.size == self.producer['bytes'] and whole.hexdigest() == self.producer['sha256'],
              'the complete block differs from the generated text')

    def served(self, offset, length):
        """The block's bytes as the host serves them (its parts' artifacts)."""
        out = b''
        while length:
            i, at = divmod(offset, PART)
            [ref] = self.parts[i]['payload']['refs']
            raw = self.artifact(ref['artifact_id'])[at:at + length]
            check('artifact', raw, 'a part ends early')
            out, offset, length = out + raw, offset + len(raw), length - len(raw)
        return out

    def artifact(self, artifact_id):
        status, raw = self._asked('GET', '/v1/artifacts/' + quote(artifact_id, safe=''))
        check('artifact', status == 200, 'an artifact was refused')
        return raw

    # -- the load, as the event stream shows it ----------------------------------------------------------------------------
    def loaded(self):
        """How many public events of the appender's Attempt the stream has shown: one a line of its load."""
        while self.read_to < len(self.events):
            event = self.events[self.read_to]
            self.appended += event['kind'].startswith('public.') and event.get('attempt_id') == self.appender
            self.read_to += 1
        return self.appended

    def ask_burst(self, n, load):
        """The `n`th burst asked for. Its process says who it is and waits; it writes its first line once /proc said the same,
        which is in the round's raw file by then. The word that lets it go is new, and that one process's."""
        proc.write_json(self.agent / f't10-burst-{n}', load)
        process, seen = self.agent_of(n)
        proc.append_jsonl(self.base / tui_event.PROCS, dict(burst=n, asked=dict(load), seen=seen))
        proc.write_json_new(self.agent / f't10-load-{n}.release', dict(run=self.run_id, attempt=self.appender, burst=n, **process))

    def record_of(self, n, name=tui_event.LOADS):
        """The record the process of the `n`th burst wrote of itself, the `n`th line of the file, as the witness's reader has it;
        None before that line is there whole. One that is there and is no such record is refused."""
        path = self.agent / name
        *lines, _half = path.read_bytes().split(b'\n') if path.exists() else [b'']
        check('agent', len(lines) <= n, 'more processes than bursts')
        if len(lines) < n:
            return None
        try:
            return tui_event.record_of(lines[n - 1])
        except ValueError as exc:
            check('agent', False, f'burst {n}: the record of the load\'s process: {exc}')

    def agent_of(self, n, attempt=None, record=None, task=None):
        """(who runs the `n`th burst by its own record, what /proc says of it, all from one directory of it): its identity, its
        clock, that it is the measured program and lives below the cgroup its Attempt is tracked by. Raises when the two
        differ in anything, or it is no process of this burst, Attempt, clock or program. `attempt` and `record`, which reads
        its record: the appender's unless given. With `task` the load is the slow client's: its record names that Task, and the same
        one tracking event says that the Attempt is below the live host; that event is in what was seen."""
        attempt = attempt or self.appender
        record = self.wait('agent', 'the load\'s process', record or (lambda: self.record_of(n)), READY_S)
        pid = record['process']['pid']
        try:
            with proc.proc_dir(pid) as d:
                own, start = lifecycle.cgroup_dir(proc.cgroup_at(d)), int(proc.start_at(d))
                clock = dict(boot_id=proc.boot_id(), time_ns=os.readlink('ns/time', dir_fd=d))
                program = os.stat('exe', dir_fd=d)
        except OSError as exc:
            check('agent', False, f'the load\'s process was not read: {type(exc).__name__}')
        at = time.monotonic_ns()
        rows = [e for e in self.matching('attempt.tracking', self.run_id) if e['payload'].get('attempt_id') == attempt] \
            if task is None else self.of_the_load('attempt.tracking', attempt, task)
        tracked = [e['payload'].get('cgroup') for e in rows]
        measured, ident = Path(self.m4_measure).stat(), record['ident']
        under = len(tracked) == 1 and (str(own) == str(tracked[0]) or candidate_readback.under(str(own), str(tracked[0])))
        same = {'program': (program.st_dev, program.st_ino) == (measured.st_dev, measured.st_ino), 'cgroup': under,
                'process': tui_chain.same(record['process'], dict(pid=pid, start_time=str(start))),
                'clock': record['clock'] == clock and clock['time_ns'] == os.readlink('/proc/self/ns/time'),
                'ident': tui_chain.same([ident.get(k) for k in ('burst', 'attempt_id', 'run_id')], [n, attempt, self.run_id])
                and task in (None, ident.get('task_id'))}
        check('agent', all(same.values()), 'the load\'s process is another one: ' + ', '.join(k for k, v in same.items() if not v))
        seen = dict(process=dict(pid=pid, start_time=start), clock=clock, mono_ns=at, under_attempt=under,
                    measured_program=same['program'])
        if task is not None:
            check('identity', self.under_host(rows[0]['payload']), "the slow load's Attempt is not below the host")
            seen['tracking'] = dict(seq=rows[0]['seq'], cgroup=tracked[0])
        return record['process'], seen

    def witness(self, evidence, name):
        """What the client's stream is held to, bound as m4/<name>/ (tui_event.bind): this chain's own read of the stream from
        the clone's head to a watermark read now, frame by frame as it came, and the record, /proc's word and the ledger of each
        process of the load. `through` is null when the read did not come that far in time."""
        through = self.snapshot(self.run_id)['watermark']
        got = Deadline.after(END_S).earliest(self.end).wait(
            lambda: self.event_error or (self.events and self.events[-1]['seq'] >= through), STEP_S)
        whole = got.ok and not self.event_error
        files = {path.name: path.read_bytes() if path.exists() else b'' for path in (
            self.agent / tui_event.LOADS, self.base / tui_event.PROCS)}
        # A ledger that is not there: the clause says that it is not whole.
        files.update({path.name: path.read_bytes() for path in sorted(self.agent.glob('t10-load-*.json'))})
        if self.keys:
            for file in tui_keys.FILES:
                path = self.agent / file
                files[file] = tui_chain.read(path) if path.exists() else b''
        return tui_event.bind(evidence, name, {tui_event.STREAM: self.frames.held(), **files}, execution=self.p.exec_id,
                              host=self.host_identity(), run=self.run_id, attempt=self.appender, through=through if whole else None)

    def end_load(self):
        """The appender told to finish; its Attempt's end, or null when none was seen within the bound."""
        proc.write_json(self.agent / 't10-append-end', {})
        got = Deadline.after(END_S).earliest(self.end).wait(lambda: self.settled(self.appender), STEP_S)
        return dict(attempt_id=self.appender, state='SETTLED' if got.ok else None,
                    ended_mono_ns=time.monotonic_ns() if got.ok else None)

    def slow_load(self, load):
        """`start` of slow_round.measure: one STEER, never sent again, has the Commander make the Task of this load in the same Run;
        its Attempt runs it under names of its own. (that Attempt, what waits for its end and gives the load's facts)."""
        try:
            self.steer(SLOW)
            [ready] = self.wait('slow', "the slow load's Attempt", lambda: self.fixture_rows('t10-slow-ready.jsonl'), READY_S)
            check('slow', (ready['run_id'], ready['task_id']) == (self.run_id, self.run_id + '-slow'), 'another Task answered')
        except (setup.StepFailed, private.SetupError, http.client.HTTPException, OSError, ValueError, KeyError) as exc:
            raise private.SetupError('CLONE_LOAD_UNAVAILABLE', type(exc).__name__) from exc
        attempt, ledger = ready['attempt_id'], self.agent / 't10-slow.json'
        proc.write_json(self.agent / 't10-slow-burst', load)

        def record():
            return self.record_of(1, 't10-slow.jsonl')
        process, seen = self.agent_of(SLOW, attempt, record, task=ready['task_id'])
        proc.write_json_new(self.agent / 't10-slow.release', dict(run=self.run_id, attempt=attempt, burst=SLOW, **process))

        def finish():
            self.wait('ledger', "the slow load's ledger", ledger.exists, END_S)
            self.wait('settled', 'the end of its Attempt', lambda: [
                e for e in self.of_the_load('attempt.moved', attempt, ready['task_id']) if e['payload']['to'] == 'SETTLED'], END_S)
            return dict(asked=load, seen=seen, record=record(), ledger=json.loads(ledger.read_text()))
        return attempt, finish

    def standing(self):
        """What the measured bursts and the slow client's pair have in common, as it is now."""
        host = confirmed(self.host_identity())
        exe, project = os.stat(f'/proc/{host["pid"]}/exe'), self.project.stat()
        said, run = json.loads((self.project / '.hoh/host.json').read_text())['pid'], self.snapshot(self.run_id)
        cgroup = self.p.records['slice']['ControlGroup']
        place, held_by = proc.cgroup_of(host['pid']), lifecycle.cgroup_id(cgroup)
        check('standing', said == host['pid'] and run['state'] == 'RUNNING' and place == self.host['cgroup']
              and candidate_readback.under(place, cgroup) and held_by is not None and not setup.envelope(cgroup)['problems'],
              'the host, the Run or the slice is not as it was')
        return dict(host=host, exe=[exe.st_dev, exe.st_ino], run=run['run_id'], project=[project.st_dev, project.st_ino],
                    slice=[cgroup, held_by], cgroup=place)

    def index(self):
        """One read of Run L's index state over TCP, between two stamps."""
        start = time.monotonic_ns()
        snapshot = self.snapshot(self.run_id)
        status = snapshot['projection']['ui']['index_status']
        return dict(start_mono_ns=start, end_mono_ns=time.monotonic_ns(), watermark=snapshot.get('watermark'),
                    **{k: status.get(k) for k in ('state', 'generation', 'indexed_through')})

    def load_runs(self):
        """Each run of the load, as its own process recorded itself: which burst, its process, its clock."""
        try:
            return self.fixture_rows(tui_event.LOADS)
        except (OSError, ValueError) as exc:
            return dict(unreadable=type(exc).__name__)


def windows_plan(decisions, prompt, wake):
    """Add one task to the fixture Commander's create_tasks, preserving every envelope and revision."""
    lines = decisions(prompt, wake).splitlines()
    for i, line in enumerate(lines):
        if line.startswith('{'):
            proposal = json.loads(line)
            payload = proposal['message']['payload']
            if payload['kind'] == 'create_tasks':
                tasks = payload['plan']['tasks']
                tool = next((t for t in tasks if t['task_id'] == wake['run_id'] + '-tool'), None)
                if tool is None:
                    continue
                # A settled reader leaves its task IMPLEMENTED. A dependency would
                # wait for ACCEPTED (join), which the Tool turn never produces.
                # The burst files already order the train after the Tool block.
                tasks.append(dict(tool, task_id=wake['run_id'] + '-windows', title='t10 merge windows',
                                  role=WINDOWS, depends_on=[]))
                tasks[-1].pop('user_value', None)
                lines[i] = json.dumps(proposal)
    return '\n'.join(lines)


if __name__ == '__main__':
    # The scripted Claude entry point for the full round. Use the existing appender
    # and Commander, with just the extra reader in the plan.
    def fixture(name, path):
        spec = spec_from_loader(name, SourceFileLoader(name, str(path)))
        module = module_from_spec(spec)
        spec.loader.exec_module(module)
        return module

    agent = fixture('t10_agent', HERE / 't10_claude.py')
    launcher, agent.REQUIREMENT = sys.argv.pop(1), sys.argv.pop(1)
    agent.base = fixture('t10_base', launcher)
    if agent.base.DEVELOPER == 'load':
        agent.keys = True
        agent.base.load, agent.base.verifier = agent.work, agent.verify
    agent.original_turn = agent.base.turn
    agent.base.turn = agent.turn
    agent.base.commander = lambda text, wake: windows_plan(agent.decisions, text, wake)
    agent.base.main()

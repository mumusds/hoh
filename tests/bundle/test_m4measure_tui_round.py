"""M4-T10 S2-C C2: the record-only TUI round on the million-event clone: its project (tui_setup.py) against a stand-in host,
its place, preconditions, cleanup and record (tui_round.py, measure.py) with every start faked. The product side of the same
code runs in crates/hoh-app/tests/m4measure_tui.rs's component row; the million-event round itself is the lead's. Nothing
here is measurement evidence, and no test name carries a TEST id."""
import ast, hashlib, http.server, json, os, re, subprocess, sys, tempfile, threading, time, types, unittest
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
from pathlib import Path
from unittest import mock
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
sys.path[:0] = [str(PKG), str(PKG / 'fixtures')]
import owned, private, setup  # noqa: E402
from deadline import Deadline  # noqa: E402
from proc import cgroup_of  # noqa: E402

HEAD = 1_003_032                       # any watermark: the clone's own events are at or below it
FIXTURE_RUN, RUN = 'fixture-run', 'run-L'
PART = 262_144
BLOCK = RUN + '-tool/attempt-1/public/codex/tool/exec-1'
READER_ATTEMPT, APPENDER_ATTEMPT = RUN + '-tool/attempt-1', RUN + '-append/attempt-1'


class FakeHost:
    """The host's API as the round uses it: every request is kept, the event stream answers from `after` on."""

    def __init__(self, test):
        self.requests, self.commands, self.events = [], [], []
        self.lock = threading.Lock()
        self.states, self.stale, self.index = {FIXTURE_RUN: 'COMPLETED'}, 1, None
        self.closing = False
        host = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = 'HTTP/1.1'

            def log_message(self, *_a):
                pass

            def answer(self, status, value, raw=None):
                body = json.dumps(value).encode() if raw is None else raw
                self.send_response(status)
                self.send_header('Content-Length', str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                host.requests.append(('GET', self.path))
                parts = self.path.split('?')[0].split('/')[2:]
                if parts == ['events']:
                    return self.stream(int(self.path.partition('after=')[2]))
                if parts[0] == 'artifacts':
                    return self.answer(200, None, host.part(int(parts[1].partition('-')[2])))
                if len(parts) == 2:
                    return self.answer(200, host.snapshot(parts[1]))
                if parts[2] == 'team':
                    return self.answer(200, {'items': [
                        dict(role='commander', agent='claude'), dict(role='researcher', agent='claude'),
                        dict(role='t10reader', agent='codex'), dict(role='cto', agent='claude')]})
                return self.answer(200, {'next_cursor': None, 'items': [
                    dict(task_id=f'{RUN}-{t}', state='RUNNING') for t in ('tool', 'append')]})

            def do_POST(self):
                body = json.loads(self.rfile.read(int(self.headers['Content-Length'])))
                host.requests.append(('POST', self.path))
                status, answer = host.command(body)
                self.answer(status, answer)

            def stream(self, after):
                self.send_response(200)
                self.send_header('Content-Type', 'text/event-stream')
                self.send_header('Connection', 'close')
                self.end_headers()
                sent = 0
                while not host.closing:
                    while sent < len(host.events):
                        event = host.events[sent]
                        sent += 1
                        if event['seq'] > after:
                            self.wfile.write(b'data: ' + json.dumps(event).encode() + b'\n\n')
                    self.wfile.flush()
                    time.sleep(0.005)

        self.server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        self.server.daemon_threads = True
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        test.addCleanup(self.stop)

    def stop(self):
        self.closing = True
        self.server.shutdown()
        self.server.server_close()

    def snapshot(self, run):
        mark = self.events[-1]['seq'] if self.events else HEAD
        index = self.index or dict(state='ready', generation=1, indexed_through=mark)
        return dict(run_id=run, state=self.states[run], watermark=mark, revision=3,
                    projection=dict(team_revision=1, ui=dict(index_status=index)))

    def command(self, body):
        if body['kind'] == 'ConfigureTeam' and self.stale:
            self.stale -= 1
            return 409, dict(code='STALE_REVISION')
        self.commands.append(body)
        if body['kind'] == 'CancelRun':
            self.states[body['run_id']] = 'CANCELLED'
        return 202, dict(status='ACCEPTED')

    def add(self, kind, payload, attempt=None):
        with self.lock:
            seq = (self.events[-1]['seq'] if self.events else HEAD) + 1
            self.events.append(dict(seq=seq, kind=kind, run_id=RUN, project_id='P', attempt_id=attempt, payload=payload))

    @staticmethod
    def part(i):
        return bytes([65 + i % 26]) * PART

    def history(self):
        """The clone's own events: no reader of the round may ever ask for them."""
        self.events.append(dict(seq=HEAD, kind='attempt.tracking', run_id=FIXTURE_RUN, attempt_id='old', project_id='P',
                                payload=dict(attempt_id='old', tracking='cgroup', cgroup='/sys/fs/cgroup/gone')))

    def start_run(self, host_dir):
        """What Run L shows until its load starts: adopted, both Attempts, the whole block, its author settled."""
        self.states[RUN] = 'RUNNING'
        self.add('spec.changed', dict(cause='adopted', spec_id='S'))
        for attempt in (READER_ATTEMPT, APPENDER_ATTEMPT):
            self.add('attempt.tracking', dict(attempt_id=attempt, tracking='cgroup', cgroup=f'{host_dir}/{attempt}'))
            self.add('attempt.moved', dict(attempt_id=attempt, to='RUNNING'))
        for i in range(400):
            self.add('public.tool_completed', dict(
                attempt_id=READER_ATTEMPT, block_id=BLOCK, first_offset=i * PART, complete=i == 399,
                refs=[dict(artifact_id=f'part-{i}')]), READER_ATTEMPT)
        self.add('attempt.moved', dict(attempt_id=READER_ATTEMPT, to='SETTLED'))
        self.add('public.message', dict(attempt_id=APPENDER_ATTEMPT, text='t10 appender ready'), APPENDER_ATTEMPT)


class FakePrivate:
    """The private manager's calls, in order; the host is a child of this test."""

    def __init__(self, test, host):
        self.test, self.host, self.calls, self.child = test, host, [], None
        self.exec_id, self.slice, self.runtime = 'x' * 16, 's.slice', Path('/nowhere')
        self.root = Path(tempfile.mkdtemp(prefix='m4t10c2-'))
        test.addCleanup(subprocess.run, ['rm', '-rf', '--', str(self.root)], check=True, timeout=60)
        self.group = cgroup_of(os.getpid())
        self.records = {'slice': {'ControlGroup': self.group.rsplit('/', 1)[0]}}
        self.host_dir = '/sys/fs/cgroup' + self.group
        self.run_ok = True

    def env(self, path='/usr/bin:/bin'):
        return dict(PATH=path)

    def register(self, item):
        self.calls.append(('register', item['kind']))

    def dropin(self, project):
        self.calls.append(('dropin', str(project)))

    def enable(self, project):
        self.calls.append(('enable', str(project)))
        return dict(installed=str(self.root / 'home/hoh'))

    def show(self, unit, _props):
        alive = self.child is not None and self.child.poll() is None
        return dict(Id=unit, ControlGroup=self.group, InvocationID='i', ActiveState='active' if alive else 'inactive')

    def systemctl(self, *args, **_kw):
        self.calls.append(('systemctl', *args))
        self.end_host()
        return types.SimpleNamespace(returncode=0, stderr='')

    def end_host(self):
        if self.child is not None:
            self.child.kill()
            self.child.wait(10)

    def client(self, n, argv, cwd, *, ledger, path_env, poll, creates):
        words = [str(a) for a in argv]
        self.calls.append(('client', n, *words[1:]))
        made = [d.kind for d in creates]
        self.calls.append(('creates', *made))
        if words[1] == 'attach':
            self.child = subprocess.Popen(['sleep', '600'])
            self.test.addCleanup(self.end_host)
            (Path(cwd) / '.hoh/host.json').write_text(json.dumps(dict(
                pid=self.child.pid, port=self.host.server.server_port, token='t' * 8)))
            (Path(cwd) / '.hoh/compat-manifest.json').write_text(json.dumps(dict(agents={
                a: dict(suite=dict(status='PASS')) for a in ('claude', 'codex')})))
            poll()
        elif self.run_ok:
            self.host.start_run(self.host_dir)
            (self.root / 'tui-block/agent/t10-append.jsonl').write_text(
                json.dumps(dict(attempt_id=APPENDER_ATTEMPT, run_id=RUN)) + '\n')
        return dict(unit=f'c{n}', argv=words, exit_code=0 if self.run_ok or words[1] == 'attach' else 1,
                    stdout=json.dumps(dict(run_id=RUN)), stderr='')


def clone(test):
    """A clone's directory with its database file, which no code of the round may open."""
    project = Path(tempfile.mkdtemp(prefix='m4t10c2-')) / 'project'
    test.addCleanup(subprocess.run, ['rm', '-rf', '--', str(project.parent)], check=True, timeout=60)
    (project / '.hoh').mkdir(parents=True)
    (project / '.hoh/state.db').write_bytes(b'the million events')
    return project


def said_by_tool20(argv, **_kw):
    """tool20.py's answer for the round's block without its 106 MB frame."""
    argv = [str(a) for a in argv]
    seed, size = argv[argv.index('--seed') + 1], int(argv[argv.index('--bytes') + 1])
    nonce = hashlib.sha256(seed.encode()).hexdigest()[:16]
    return json.dumps(dict(bytes=size, sha256='0' * 64, markers=[
        dict(name=n, text=f'M4T10-{n.upper()}-{nonce}', byte_offset=at)
        for n, at in (('first', 0), ('middle', 52_428_800), ('last', 104_857_573))]))


def chain_of(test, ledger, **kw):
    import tui_setup
    host = FakeHost(test)
    host.history()
    priv = FakePrivate(test, host)
    for stub in (mock.patch.object(setup, 'envelope', return_value=dict(problems=[])),
                 mock.patch.object(tui_setup.CloneChain, 'command', lambda self, argv, **k: said_by_tool20(argv))):
        stub.start()
        test.addCleanup(stub.stop)
    chain = tui_setup.CloneChain(priv, '/b/hoh', '/b/m4_measure', '/b/helper', ledger=ledger, project=clone(test),
                                 fixture_run=FIXTURE_RUN, end=Deadline.after(60), **kw)
    test.addCleanup(chain.close)
    return chain, host, priv


def fixture(name):
    """A scripted agent as a module, its main not run."""
    loader = SourceFileLoader('under_test_' + name, str(PKG / 'fixtures' / name))
    module = module_from_spec(spec_from_loader(loader.name, loader))
    loader.exec_module(module)
    return module


class T10S2CEnable(unittest.TestCase):
    """private.Private.enable: the clone joins the installation the service path made."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix='m4t10c2-'))
        self.addCleanup(subprocess.run, ['rm', '-rf', '--', str(self.root)], check=True, timeout=60)
        self.p = private.Private(self.root, 't10c2', register=lambda item: item)
        self.installed = self.p.home / '.local/bin/hoh'
        self.installed.parent.mkdir(parents=True)
        self.installed.write_bytes(b'hoh')
        self.ran, self.exit = [], 0
        self.unit = dict(Id='u', LoadState='loaded', ActiveState='inactive', Slice=self.p.slice)

        def run(argv, **kw):
            self.ran.append((argv, kw['cwd']))
            return types.SimpleNamespace(returncode=self.exit, stdout='', stderr='')
        for stub in (mock.patch.object(owned, 'run', run), mock.patch.object(self.p, 'check_affinity'),
                     mock.patch.object(self.p, 'show', lambda unit, props: dict(self.unit, asked=unit))):
            stub.start()
            self.addCleanup(stub.stop)

    def installs(self):
        self.p.records['install'] = dict(installed=str(self.installed), installed_sha256=hashlib.sha256(b'hoh').hexdigest())

    def test_s2c_enable_adds_a_second_project_without_a_second_install(self):
        project = self.root / 'clone/project'
        with self.assertRaises(private.SetupError):
            self.p.enable(project)
        self.assertEqual(self.ran, [], 'an installer ran before the installation')
        self.installs()
        before = json.dumps(self.p.records['install'])
        rec = self.p.enable(project)
        # The bundle staged by install, never staged again; this project alone.
        self.assertEqual(self.ran, [(['bash', str(self.p.root / 'bundle/hoh/install.sh'), '--project', str(project)],
                                     self.p.root)])
        self.assertFalse((self.p.root / 'bundle').exists(), 'enable staged a bundle')
        self.assertEqual(rec['installed'], str(self.installed))
        self.assertEqual(rec['unit']['asked'], private.host_unit(project))
        self.assertEqual(self.p.records['enabled'], [rec])
        self.assertEqual(json.dumps(self.p.records['install']), before)

    def test_s2c_enable_is_refused_unless_the_unit_reads_back_ready_and_the_binary_unchanged(self):
        self.installs()
        good = dict(self.unit)
        for why, change in (('the installer failed', dict(exit=1)),
                            ('not loaded', dict(LoadState='not-found')), ('already running', dict(ActiveState='active')),
                            ('another slice', dict(Slice='app.slice')), ('nothing read', dict(LoadState=None)),
                            ('another binary', dict(binary=b'other'))):
            with self.subTest(why):
                self.exit = change.pop('exit', 0)
                self.installed.write_bytes(change.pop('binary', b'hoh'))
                self.unit = dict(good, **change)
                with self.assertRaises(private.SetupError):
                    self.p.enable(self.root / 'p')


class T10S2CCloneChain(unittest.TestCase):
    """tui_setup.CloneChain: product commands on the clone, its events read from the head on."""

    def build(self):
        ledger = owned.Owned('test-tui-block')
        chain, host, priv = chain_of(self, ledger)
        chain.prepare()
        chain.produce()
        return chain, host, priv, ledger, chain.build()

    def test_s2c_clone_chain_reads_events_after_the_head_and_plans_only_known_requirements(self):
        chain, host, priv, ledger, block = self.build()
        # One stream, from the head: the clone's million events are never asked for.
        streams = [path for _, path in host.requests if path.startswith('/v1/events')]
        self.assertEqual(streams, [f'/v1/events?after={HEAD}'])
        self.assertTrue(chain.events)
        self.assertGreater(min(e['seq'] for e in chain.events), HEAD)
        self.assertEqual({r['attempt_id'] for r in chain.facts['attempts']}, {READER_ATTEMPT, APPENDER_ATTEMPT})
        self.assertEqual((block['block_id'], block['parts'], block['bytes']), (BLOCK, 400, 104_857_600))
        self.assertEqual(chain.served(PART - 2, 4), b'AABB')
        # Its clients: the attach that starts the host, then Run L; numbered after every other path's.
        clients = [c[1:] for c in priv.calls if c[0] == 'client']
        self.assertEqual([c[:3] for c in clients], [(301, 'attach', FIXTURE_RUN), (302, '-p', 'm4 load tui-block')])
        self.assertEqual([c[1:] for c in priv.calls if c[0] == 'creates'], [('host',), ('host', 'run')])
        # The plan names the fixture's one requirement and no other (an unknown one makes the plan invalid).
        known = set(re.findall(r'## (REQ-[0-9]+)', (PKG / 'fixture/m4_fixture.rs').read_text()))
        self.assertEqual(known, {'REQ-900'})
        words = (chain.bin / 'claude').read_text().replace("'", '').split()
        self.assertEqual(words[words.index(str(PKG / 'fixtures/claude')) + 1], 'REQ-900')
        agent = fixture('t10_claude.py')
        agent.REQUIREMENT = 'REQ-900'
        agent.base = types.SimpleNamespace(record=lambda *_a: None)
        wake = {'Run 状态': 'CREATED', 'run_id': RUN, 'attempt_id': 'a', 'nonce': 'n', 'task_id': 't', 'role_epoch': '1',
                'expected_revision': '1'}
        said = [json.loads(line)['message']['payload'] for line in agent.decisions('m4 load x', wake).splitlines()
                if line.startswith('{')]
        self.assertEqual([p.get('to_state', p['kind']) for p in said],
                         ['DISCOVERING', 'SPECIFYING', 'create_tasks', 'READY', 'RUNNING'])
        tasks = said[2]['plan']['tasks']
        self.assertEqual([(t['task_id'], t['role'], t['writer'], t['requirement_ids']) for t in tasks],
                         [(RUN + '-tool', 't10reader', False, ['REQ-900']),
                          (RUN + '-append', 'researcher', False, ['REQ-900'])])
        rows = ledger.close()
        self.assertEqual([(r['kind'], r['ended']) for r in rows], [('host', True), ('run', True)])
        self.assertEqual(host.states[RUN], 'CANCELLED')
        self.assertEqual(rows[1]['stop']['states'], {RUN: 'CANCELLED'})

    def test_s2c_the_block_is_made_by_the_producer_itself(self):
        # The one step the other tests answer for: the producer run as the round runs it.
        import tui_setup
        chain = tui_setup.CloneChain(FakePrivate(self, FakeHost(self)), '/b/hoh', '/b/m4_measure', '/b/helper', ledger=None,
                                     project=clone(self), fixture_run=FIXTURE_RUN, end=Deadline.after(60))
        chain.agent.mkdir(parents=True)
        chain.produce()
        self.assertEqual(chain.producer['bytes'], 100 << 20)
        self.assertEqual({m['text'] for m in chain.producer['markers']},
                         {f'M4T10-{n}-{chain.nonce}' for n in ('FIRST', 'MIDDLE', 'LAST')})
        self.assertGreater((chain.agent / 'tool.jsonl').stat().st_size, 100 << 20)

    def test_s2c_clone_chain_never_opens_the_database_for_writing(self):
        chain, host, priv, ledger, _ = self.build()
        ledger.close()
        self.assertFalse(chain.thread.is_alive(), 'the reader of the events outlived its stream')
        self.assertEqual((chain.project / '.hoh/state.db').read_bytes(), b'the million events')
        self.assertEqual([c['kind'] for c in host.commands], ['ConfigureTeam', 'CancelRun'])
        self.assertEqual(host.commands[0]['run_id'], None)
        self.assertEqual({c[2] for c in priv.calls if c[0] == 'client'}, {'attach', '-p'})
        self.assertEqual([c[0] for c in priv.calls if c[0] in ('dropin', 'enable')], ['dropin', 'enable'])
        # No code of the round knows a way to: it imports these alone, no database module among them; no helper, no rebind, no
        # hook.
        known = {'hashlib', 'http.client', 'importlib.machinery', 'importlib.util', 'json', 'os', 'pathlib', 're', 'shutil',
                 'subprocess', 'sys', 'threading', 'time', 'urllib.parse', 'uuid',
                 'candidate_readback', 'collect', 'deadline', 'judge', 'lifecycle', 'owned', 'phases', 'private', 'proc',
                 'setup', 'socket', 'tui_bind', 'tui_judge', 'tui_path', 'tui_setup'}
        for name in ('tui_setup.py', 'tui_round.py', 'fixtures/t10_claude.py', 'fixtures/t10_codex'):
            source = PKG / name
            if name == 'tui_round.py' and not source.exists():
                continue
            tree = ast.parse(source.read_text())
            names = {i.module if isinstance(i, ast.ImportFrom) else n.name
                     for i in ast.walk(tree) if isinstance(i, (ast.Import, ast.ImportFrom)) for n in i.names}
            self.assertEqual(names - known, set(), name)
            words = {n.attr for n in ast.walk(tree) if isinstance(n, ast.Attribute)}
            self.assertEqual(words & {'clone_project', 'rebind', 'select', 'run_helper', 'attempt_registrations'}, set(), name)
            # A statement of its own would be a hit of persistence_scan.py, which reads these files (none is listed there).
            self.assertIsNone(re.search(r'HOH_(TEST|DEBUG)', source.read_text()), name)

    def test_s2c_a_failed_client_leaves_a_run_unproven_until_its_host_ended(self):
        ledger = owned.Owned('test-tui-block')
        chain, host, priv = chain_of(self, ledger)
        priv.run_ok = False
        chain.prepare()
        with self.assertRaises(setup.StepFailed):
            chain.build()
        self.assertIs(chain.runs_ended(), False, 'a Run nobody named, its host alive')
        self.assertEqual([(r['kind'], r['ended']) for r in ledger.close()], [('host', True), ('run', True)])

    def test_s2c_the_run_is_not_ended_when_its_cancellation_was_not_seen(self):
        ledger = owned.Owned('test-tui-block')
        chain, host, priv = chain_of(self, ledger)
        chain.prepare()
        chain.build()
        with mock.patch.object(host, 'command', lambda body: (202, dict(status='ACCEPTED'))):
            chain.end = Deadline.after(0.2)
            rows = ledger.close()
        self.assertEqual([(r['kind'], r['ended']) for r in rows], [('host', True), ('run', False)])
        self.assertEqual(rows[1]['stop']['ok'], False)

    def test_s2c_an_attempt_outside_the_host_refuses_the_round(self):
        for change in (dict(tracking='proc'), dict(cgroup='/sys/fs/cgroup/elsewhere/a')):
            with self.subTest(change=change):
                ledger = owned.Owned('test-tui-block')
                chain, host, priv = chain_of(self, ledger)
                chain.prepare()
                original = host.add
                with mock.patch.object(host, 'add', lambda kind, payload, attempt=None: original(
                        kind, dict(payload, **change) if kind == 'attempt.tracking' else payload, attempt)):
                    with self.assertRaises(setup.StepFailed) as refused:
                        chain.build()
                self.assertEqual(refused.exception.step, 'identity')
                ledger.close()


class T10S2CAgents(unittest.TestCase):
    """The two scripted agents: the reader's receipt, the appender's bursts."""

    def test_s2c_every_burst_runs_the_load_under_its_own_ids_and_the_appender_ends_when_told(self):
        root = Path(tempfile.mkdtemp(prefix='m4t10c2-'))
        self.addCleanup(subprocess.run, ['rm', '-rf', '--', str(root)], check=True, timeout=60)
        agent = fixture('t10_claude.py')
        ran, ended = [], []
        agent.base = types.SimpleNamespace(
            ROOT=root, SESSION='s1', M4_MEASURE='/b/m4', record=lambda *_a: None, result=ended.append,
            section=lambda *_a: dict(role='researcher', attempt_id='A', run_id='L'))
        agent.original_turn = lambda _prompt: None
        for n, size in ((1, '80x24'), (2, '180x40')):
            (root / f't10-burst-{n}').write_text(json.dumps(dict(size=size, events=1300, rate=40)))
        (root / 't10-append-end').write_text('{}')
        with mock.patch.object(agent.subprocess, 'run', lambda argv, **_k: ran.append(argv) or types.SimpleNamespace(
                returncode=0)), mock.patch('builtins.print'):
            self.assertEqual(agent.turn('p'), 't10 appender done')
        self.assertEqual([[a[a.index(k) + 1] for k in ('--mode', '--load-id', '--rate', '--count')] for a in ran],
                         [['load', '1', '40', '1300'], ['load', '2', '40', '1300']])
        self.assertEqual([i['attempt_id'] for i in ended], ['A'])

    def test_s2c_the_reader_delivers_its_receipt_for_its_own_task_alone(self):
        source = ROOT / 'tests/fixtures/protocol/codex/0.174.0'
        frames = (source / 'app-server-read-file-success/stdout.jsonl').read_bytes()
        for role, task, ok in (('t10reader', 'L-tool', True), ('t05reader', 'L-tool', False), ('t10reader', 'L-x', False)):
            with self.subTest(role=role, task=task), tempfile.TemporaryDirectory(prefix='m4t10c2-') as d:
                (Path(d) / 'tool.jsonl').write_bytes(frames)
                prompt = ('x\n#### 本次 Attempt\n' + ''.join(f'- {k}：{v}\n' for k, v in (
                    ('role', role), ('task_id', task), ('run_id', 'L'), ('attempt_id', 'A'), ('role_epoch', '1'),
                    ('输出文件', d + '/out.jsonl'))))
                asked = [dict(id=1, method='initialize'), dict(method='initialized'), dict(id=2, method='thread/start'),
                         dict(id=3, method='turn/start', params=dict(input=[dict(text=prompt)]))]
                done = subprocess.run([sys.executable, '-B', str(PKG / 'fixtures/t10_codex'), d, str(source), 'app-server'],
                                      input=''.join(json.dumps(a) + '\n' for a in asked), capture_output=True, text=True,
                                      timeout=60)
                self.assertEqual(done.returncode == 0, ok, done.stderr[-500:])
                self.assertEqual((Path(d) / 't10-result.jsonl').exists(), ok)
                if ok:
                    self.assertEqual(len(done.stdout.splitlines()), len(frames.splitlines()))
                    self.assertEqual(json.loads((Path(d) / 'out.jsonl').read_text())['role'], 't10reader')


if __name__ == '__main__':
    unittest.main()

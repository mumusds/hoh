"""M4-T10 S2-C C2: the record-only TUI round on the million-event clone: its project (tui_setup.py) against a stand-in host,
its place, preconditions, cleanup and record (tui_round.py, measure.py) with every start faked. The product side of the same
code runs in crates/hoh-app/tests/m4measure_tui.rs's component row; the million-event round itself is the lead's. Nothing
here is measurement evidence, and no test name carries a TEST id."""
import ast, contextlib, copy, hashlib, http.server, io, itertools, json, os, re, signal, socket, subprocess, sys, tempfile, threading, time, types, unittest
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
from pathlib import Path
from unittest import mock
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
sys.path[:0] = [str(PKG), str(PKG / 'fixtures')]
import owned, private, setup, tui_event  # noqa: E402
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
        self.closing, self.log, self.steers = False, None, 202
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
                if parts[2] == 'events':
                    asked = dict(q.split('=') for q in self.path.partition('?')[2].split('&'))
                    return self.answer(200, dict(next_cursor=None, watermark=host.events[-1]['seq'], items=[
                        e for e in host.events if e['run_id'] == parts[1] and e['kind'] in asked['kinds'].split(',')
                        and e['seq'] > int(asked['after_seq'])]))
                if parts[2] == 'team':
                    return self.answer(200, {'items': [
                        dict(role='commander', agent='claude'), dict(role='researcher', agent='claude'),
                        dict(role='t10windows', agent='codex'), dict(role='t10reader', agent='codex'),
                        dict(role='cto', agent='claude')]})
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
                            self.wfile.write(b'id: %d\ndata: %s\n\n' % (event['seq'], json.dumps(event).encode()))
                    self.wfile.flush()
                    if host.log is not None and not self.held():
                        return host.ended(sent)
                    time.sleep(0.005)

            def held(self):
                try:
                    return self.connection.recv(1, socket.MSG_PEEK | socket.MSG_DONTWAIT) != b''
                except BlockingIOError:
                    return True
                except OSError:
                    return False

        self.server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Handler)
        self.server.daemon_threads = True
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        test.addCleanup(self.stop)

    def ended(self, sent):
        """The host's one line on a stream that ended (http.rs StreamGauges)."""
        with contextlib.suppress(FileNotFoundError), self.lock, open(self.log, 'r+') as log:      # the test may be over: never made
            log.seek(0, os.SEEK_END)
            log.write(f'hoh host: sse.stream_ended max_pending_items=1 max_pending_bytes=900 events_sent={sent} oversized_events=0\n')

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
        answer = dict(command_id=body['command_id'], run_id=body['run_id'], revision=4, status='ACCEPTED')
        if body['kind'] == 'SendInput':
            return self.steers, answer
        if body['kind'] == 'CancelRun':
            self.states[body['run_id']] = 'CANCELLED'
        return 202, answer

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
    """The private manager's calls, in order. The host is a child of the manager's stand-in, which was there before the round
    begins, as the real one is: a child of this process that the round did not find there is one whose start was cut (L1)."""
    MANAGER = """while read -r _; do sleep 600 & echo $!; read -r _; kill -9 $!; wait $!; echo ended; done 2>/dev/null"""

    def __init__(self, test, host):
        self.test, self.host, self.calls, self.host_pid = test, host, [], None
        self.manager = subprocess.Popen(['/bin/sh', '-c', self.MANAGER], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        test.addCleanup(lambda: (self.end_host(), self.manager.communicate(timeout=10)))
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

    def dropin(self, project, *, merge_windows=False):
        self.calls.append(('dropin', str(project), merge_windows))

    def enable(self, project):
        self.calls.append(('enable', str(project)))
        return dict(installed=str(self.root / 'home/hoh'))

    def show(self, unit, _props):
        return dict(Id=unit, ControlGroup=self.group, InvocationID='i', ActiveState='active' if self.host_pid else 'inactive')

    def systemctl(self, *args, **_kw):
        self.calls.append(('systemctl', *args))
        self.end_host()
        return types.SimpleNamespace(returncode=0, stderr='')

    def told(self):
        """The manager's one line for this one: the host's pid, or that it ended."""
        print(file=self.manager.stdin, flush=True)
        return self.manager.stdout.readline().strip()

    def end_host(self):
        if self.host_pid is not None:
            self.test.assertEqual(self.told(), 'ended')
            self.host_pid = None

    def client(self, n, argv, cwd, *, ledger, path_env, poll, creates):
        words = [str(a) for a in argv]
        self.calls.append(('client', n, *words[1:]))
        made = [d.kind for d in creates]
        self.calls.append(('creates', *made))
        if words[1] == 'attach':
            self.host_pid = int(self.told())
            (Path(cwd) / '.hoh/host.json').write_text(json.dumps(dict(
                pid=self.host_pid, port=self.host.server.server_port, token='t' * 8)))
            (Path(cwd) / '.hoh/compat-manifest.json').write_text(json.dumps(dict(agents={
                a: dict(suite=dict(status='PASS')) for a in ('claude', 'codex')})))
            poll()
        elif self.run_ok:
            self.host.start_run(self.host_dir)
            (self.root / 'tui-block/agent/t10-append.jsonl').write_text(
                json.dumps(dict(attempt_id=APPENDER_ATTEMPT, run_id=RUN)) + '\n')
        return dict(unit=f'c{n}', argv=words, exit_code=0 if self.run_ok or words[1] == 'attach' else 1,
                    stdout=json.dumps(dict(run_id=RUN)), stderr='')


def stat_line(pid, start, state='S'):
    """/proc/<pid>/stat of a process whose name has a space and a parenthesis."""
    return f'{pid} (a) b) {state} {" ".join("1" * 18)} {start} 4096 7\n'.encode()


@contextlib.contextmanager
def stat_of(answer):
    """Every /proc/<pid>/stat that proc.py opens is `answer(pid)`: its bytes, an error to raise, or None for the real one."""
    import proc

    def opened(path, *args, **kw):
        pid = re.fullmatch(r'/proc/(\d+)/stat', str(path))
        got = answer(int(pid[1])) if pid else None
        if isinstance(got, OSError):
            raise got
        return open(path, *args, **kw) if got is None else io.BytesIO(got)
    with mock.patch.object(proc, 'open', opened, create=True):
        yield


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

    def test_only_the_full_round_opts_its_host_into_window_logging(self):
        for full in (False, True):
            chain, _, priv = chain_of(self, owned.Owned('test-tui-block'))
            chain.prepare(windows=full)
            self.assertEqual([c[2] for c in priv.calls if c[0] == 'dropin'], [full])
            self.assertIs(chain.facts.get('merge_windows', False), full)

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
        self.assertEqual([(r['kind'], r['ended']) for r in rows], [('host', True), ('events', True), ('run', True)])
        self.assertEqual(host.states[RUN], 'CANCELLED')
        self.assertEqual(rows[2]['stop']['states'], {RUN: 'CANCELLED'})

    def loads(self, chain, n, program='sleep', **other):
        """A real process in the place of the `n`th run of the load, with the record that run writes of itself; `other`: what it
        says otherwise."""
        child = subprocess.Popen([program, '600'])
        self.addCleanup(child.wait, 60)
        self.addCleanup(child.kill)
        import proc
        row = dict(process=dict(pid=child.pid, start_time=proc.start_time(child.pid)), descendant=None, started_mono_ns=1,
                   clock=dict(boot_id=proc.boot_id(), time_ns=os.readlink(f'/proc/{child.pid}/ns/time')),
                   ident=dict(burst=n, run_id=RUN, attempt_id=APPENDER_ATTEMPT))
        for place, change in other.items():
            row[place] = dict(row[place], **change)
        with (chain.agent / 't10-load.jsonl').open('a') as f:
            f.write(json.dumps(row) + '\n')
        return child, row

    def tracked(self, chain, child, below=''):
        """The Attempt's tracking event names the child's own cgroup (`below`: another one)."""
        import lifecycle, proc
        with proc.proc_dir(child.pid) as d:
            own = str(lifecycle.cgroup_dir(proc.cgroup_at(d)))
        rows = [dict(payload=dict(attempt_id=APPENDER_ATTEMPT, cgroup=own + below)), dict(payload=dict(attempt_id='x', cgroup='/'))]
        return mock.patch.object(chain, 'matching', lambda kind, run: rows if (kind, run) == ('attempt.tracking', RUN) else [])

    def test_s3a_a_burst_begins_after_proc_said_who_its_process_is(self):
        import shutil
        chain, host, priv, ledger, _ = self.build()
        chain.m4_measure = shutil.which('sleep')
        load, seen = dict(size='80x24', events=1300, rate=40), []
        child, row = self.loads(chain, 1)
        original = chain.agent_of

        def asked(n):
            seen.append(sorted(p.name for p in chain.agent.glob('t10-*') if p.name != 't10-append.jsonl'))
            return original(n)
        with self.tracked(chain, child), mock.patch.object(chain, 'agent_of', asked):
            before = time.monotonic_ns()
            chain.ask_burst(1, load)
        self.assertEqual(seen, [['t10-burst-1', 't10-load.jsonl']])        # asked for, and not yet let go
        # The word that lets it go is that process's alone.
        self.assertEqual(json.loads((chain.agent / 't10-load-1.release').read_text()),
                         dict(run=RUN, attempt=APPENDER_ATTEMPT, burst=1, **row['process']))
        [said] = [json.loads(line) for line in (chain.base / 'event-proc.jsonl').read_text().splitlines()]
        at = said['seen'].pop('mono_ns')
        self.assertTrue(before < at < time.monotonic_ns())
        self.assertEqual(said, dict(burst=1, asked=load, seen=dict(
            process=dict(pid=child.pid, start_time=int(row['process']['start_time'])), clock=row['clock'], under_attempt=True,
            measured_program=True)))
        ledger.close()

    def looked(self, chain, n):
        """(what the refusal of the `n`th burst says, whether /proc was asked for its process)."""
        import proc
        with mock.patch.object(proc, 'proc_dir', wraps=proc.proc_dir) as look, self.assertRaises(setup.StepFailed) as refused:
            chain.ask_burst(n, dict(size='80x24', events=1300, rate=40))
        self.assertEqual(refused.exception.step, 'agent')
        self.assertFalse((chain.agent / f't10-load-{n}.release').exists(), 'it was let go')
        return str(refused.exception), bool(look.call_count)

    def test_s3a_f2_a_process_that_is_gone_is_refused_by_what_proc_says(self):
        # R-155: its record is the one there is, so that nothing but /proc refuses it.
        import shutil
        chain, host, priv, ledger, _ = self.build()
        chain.m4_measure = shutil.which('sleep')
        child, _ = self.loads(chain, 1)
        child.kill()
        child.wait(60)
        said, asked = self.looked(chain, 1)
        self.assertTrue(asked, said)
        self.assertIn('was not read', said)
        ledger.close()

    def test_s3a_f2_more_records_than_bursts_let_none_of_them_go(self):
        import shutil
        chain, host, priv, ledger, _ = self.build()
        chain.m4_measure = shutil.which('sleep')
        child, _ = self.loads(chain, 1)
        for n in (2, 2):
            child, _ = self.loads(chain, n)
        with self.tracked(chain, child):
            for n in (1, 2):
                self.assertEqual(self.looked(chain, n), ('step agent: more processes than bursts', False))
        ledger.close()

    def test_s3a_f2_the_record_of_a_process_is_whole_before_proc_is_asked(self):
        # R-154: a pid that is text, and an ident given twice, were let go; a missing one ended in a KeyError.
        import shutil
        chain, host, priv, ledger, _ = self.build()
        chain.m4_measure = shutil.which('sleep')
        child, row = self.loads(chain, 1)
        at, line = chain.agent / 't10-load.jsonl', json.dumps(row)

        def without(place, key=None):
            bad = json.loads(line)
            del (bad[place] if key else bad)[key or place]
            return bad

        def other(place, **kw):
            return dict(row, **{place: dict(row[place], **kw)})
        pid = row['process']['pid']
        cases = [('process.pid', other('process', pid=v)) for v in (str(pid), float(pid), True, 1, 2 ** 31, None)]
        cases += [('process.start_time', other('process', start_time=v)) for v in (int(row['process']['start_time']), '', '-5', '0', None)]
        cases += [(f'{place}.{key}', without(place, key)) for place in ('process', 'clock', 'ident') for key in row[place]]
        cases += [(place, value) for place in ('process', 'clock', 'ident') for value in (without(place), dict(row, **{place: None}))]
        cases += [('clock.boot_id', other('clock', boot_id=7)), ('ident.burst', other('ident', burst=True)),
                  ('ident.burst', other('ident', burst='1')), ('ident.run_id', other('ident', run_id=None)),
                  ('started_mono_ns', dict(row, started_mono_ns='1')), ('started_mono_ns', dict(row, started_mono_ns=0)),
                  ('started_mono_ns', without('started_mono_ns')), ('a repeated key', '{"ident": {"burst": 9}, ' + line[1:]),
                  ('NaN', line.replace('"descendant": null', '"descendant": NaN')), ('no object', [row]), ('no object', None),
                  ('line 1 column', line[:-1])]
        with self.tracked(chain, child):
            for field, bad in cases:
                with self.subTest(field=field, bad=str(bad)[:90]):
                    (chain.agent / 't10-load-1.release').unlink(missing_ok=True)
                    at.write_text((bad if isinstance(bad, str) else json.dumps(bad)) + '\n')
                    said, asked = self.looked(chain, 1)
                    self.assertIn('burst 1', said)
                    self.assertIn(field, said)
                    self.assertFalse(asked, '/proc was asked for it')
            # A last line that is half there is its writer's, not a bad one; whole, it is let go.
            for half in ('', line[:9], line):
                at.write_text(half)
                self.assertIsNone(chain.record_of(1))
            at.write_text(line + '\n')
            chain.ask_burst(1, dict(size='80x24', events=1300, rate=40))
        self.assertTrue((chain.agent / 't10-load-1.release').exists())
        ledger.close()

    def test_s3a_f1_no_process_is_let_go_that_differs_from_its_record_in_anything(self):
        # R-104: each was told in the witness, and its load had already run.
        import shutil
        chain, host, priv, ledger, _ = self.build()
        load, sleep = dict(size='80x24', events=1300, rate=40), shutil.which('sleep')
        for why, words, program, below in (
                ('the program', {}, 'sh', ''), ('the cgroup', {}, 'sleep', '/elsewhere'),
                ('the start time', dict(process=dict(start_time='7')), 'sleep', ''),
                ('the boot', dict(clock=dict(boot_id='another')), 'sleep', ''),
                ('the time namespace', dict(clock=dict(time_ns='time:[1]')), 'sleep', ''),
                ('the Attempt', dict(ident=dict(attempt_id='another')), 'sleep', ''),
                ('the Run', dict(ident=dict(run_id='another')), 'sleep', ''),
                ('the burst', dict(ident=dict(burst=2)), 'sleep', '')):
            with self.subTest(why):
                (chain.agent / 't10-load.jsonl').unlink(missing_ok=True)
                child, _ = self.loads(chain, 1, **words)
                with self.tracked(chain, child, below=below), \
                        mock.patch.object(chain, 'm4_measure', sleep if program == 'sleep' else shutil.which(program)), \
                        self.assertRaises(setup.StepFailed) as refused:
                    chain.ask_burst(1, load)
                self.assertEqual(refused.exception.step, 'agent')
                self.assertFalse((chain.agent / 't10-load-1.release').exists(), 'it was let go')
        ledger.close()

    def test_s3a_f1_a_release_that_is_there_is_not_taken_over(self):
        # R-104: the word of an earlier burst, or of another round, is no word for this process.
        import shutil
        chain, host, priv, ledger, _ = self.build()
        chain.m4_measure = shutil.which('sleep')
        child, _ = self.loads(chain, 1)
        there = chain.agent / 't10-load-1.release'
        there.write_text('{"burst": 1}')
        with self.tracked(chain, child), self.assertRaises((setup.StepFailed, FileExistsError)):
            chain.ask_burst(1, dict(size='80x24', events=1300, rate=40))
        self.assertEqual(there.read_text(), '{"burst": 1}')
        ledger.close()

    def test_s3a_f1_the_loads_records_are_read_in_the_files_order(self):
        # R-103: the first process of the file is the first burst's, whatever number the second one gives itself.
        import shutil
        chain, host, priv, ledger, _ = self.build()
        chain.m4_measure = shutil.which('sleep')
        for n, given in ((1, 2), (2, 1)):        # as many records as bursts asked for: /proc knows each (R-155)
            child, _ = self.loads(chain, given)
            with self.tracked(chain, child):
                self.assertEqual(self.looked(chain, n), ("step agent: the load's process is another one: ident", True))
        ledger.close()

    def test_s3a_the_witness_is_the_chains_own_read_of_the_run_and_its_loads_records(self):
        import shutil, tui_event
        chain, host, priv, ledger, _ = self.build()
        chain.m4_measure = shutil.which('sleep')
        ev = priv.root / 'ev'
        child, row = self.loads(chain, 1)
        load = dict(size='80x24', events=2, rate=40)
        with self.tracked(chain, child):
            chain.ask_burst(1, load)
        for k in (1, 2):
            host.add('public.message', dict(attempt_id=APPENDER_ATTEMPT, native_item_id=f'n{k}', text=f'm4s:{k}:{70 + k} xx'),
                     APPENDER_ATTEMPT)
        host.events.append(dict(host.events[-1], seq=host.events[-1]['seq'] + 1, run_id='another'))
        (chain.agent / 't10-load-1.json').write_text('[[1, 70, 71, 72], [2, 71, 72, 73]]')
        chain.witness(ev, 'one')
        got = tui_event.read(ev, 'one')
        # R-102: the raw frames of the whole stream, each with the bytes it was, under the connection they came over.
        mine = [e for e in host.events if e['seq'] > HEAD]
        self.assertEqual([{k: r[k] for k in tui_event.ROW} for r in got['rows']], [tui_event.row(e) for e in mine])
        self.assertEqual([r['marker'] for r in got['rows'][-3:-1]], [[1, 71], [2, 72]])
        data = json.dumps(mine[-2]).encode()
        said = got['rows'][-2]
        self.assertEqual((said['n'], said['id'], said['bytes'], said['sha256'], said['text']),
                         (len(mine) - 1, str(mine[-2]['seq']), len(data), hashlib.sha256(data).hexdigest(), 'm4s:2:72 xx'))
        self.assertIsNone(got['rows'][0]['text'], 'only a load line needs its text')
        head = got['stream']
        self.assertEqual((head['path'], head['peer'], head['run'], head['execution'], head['host']), (
            f'/v1/events?after={HEAD}', ['127.0.0.1', host.server.server_port], FIXTURE_RUN, 'x' * 16,
            dict(pid=chain.host['pid'], start_time=int(chain.host['start_time']))))
        self.assertEqual(type(head['local_port']), int)
        self.assertEqual((got['run'], got['attempt'], got['through']), (RUN, APPENDER_ATTEMPT, host.events[-1]['seq']))
        [had] = got['loads']
        self.assertEqual((had['burst'], had['asked'], had['record'], had['ledger']), (1, load, row, [[1, 70, 71, 72], [2, 71, 72, 73]]))
        self.assertEqual(had['seen']['process']['pid'], child.pid)
        # No ledger, and a stream that stays behind the watermark or broke off, are said, never made up.
        (chain.agent / 't10-load-1.json').unlink()
        chain.witness(ev, 'two')
        self.assertEqual(tui_event.read(ev, 'two')['loads'][0]['ledger'], [])
        chain.end = Deadline.after(1)
        with mock.patch.object(chain, 'snapshot', lambda _run: dict(watermark=host.events[-1]['seq'] + 9)):
            chain.witness(ev, 'three')
        self.assertIsNone(tui_event.read(ev, 'three')['through'])
        chain.end = Deadline.after(60)
        with mock.patch.object(chain, 'event_error', 'x'):
            chain.witness(ev, 'four')
        self.assertIsNone(tui_event.read(ev, 'four')['through'])
        ledger.close()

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
                 'candidate_readback', 'collect', 'contextlib', 'deadline', 'judge', 'lifecycle', 'owned', 'phases', 'private',
                 'proc', 'release', 'rss_poll', 'setup', 'signal', 'socket', 'tui_bind', 'tui_chain', 'tui_detach', 'tui_event',
                 'tui_judge', 'tui_keys', 'tui_path', 'tui_setup', 'tui_windows', 'backfill_log', 'ctypes', 'gc', 'slow_judge',
                 'slow_round'}
        for name in ('tui_setup.py', 'tui_round.py', 'tui_keys.py', 'tui_windows.py', 'tui_detach.py', 'lock_poll.py', 'fixtures/t10_claude.py',
                     'fixtures/t10_codex'):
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

    def test_s2c_a_start_without_a_run_id_leaves_an_unknown_run(self):
        ledger = owned.Owned('test-tui-block')
        chain, host, priv = chain_of(self, ledger)
        priv.run_ok = False
        chain.prepare()
        with self.assertRaises(setup.StepFailed):
            chain.build()
        self.assertIsNone(chain.runs_ended(), 'a Run nobody named, its host alive')
        self.assertEqual([(r['kind'], r['ended']) for r in ledger.close()],
                         [('host', True), ('events', True), ('run', None)])

    def test_s2c_a_host_that_proc_does_not_answer_for_is_not_ended(self):
        # Its row, and the chain's own word on its stop, which says no more than /proc does (S2C2-R-202).
        whole = lambda pid: stat_line(pid, 999)  # noqa: E731
        for why, answer, ended in (
                ('EACCES', lambda _p: PermissionError(13, 'stat'), None), ('EIO', lambda _p: OSError(5, 'stat'), None),
                ('a cut start time', lambda pid: whole(pid)[:-9], None), ('ESRCH', lambda _p: ProcessLookupError(3, 'stat'), True),
                ('ENOENT', lambda _p: FileNotFoundError(2, 'stat'), True), ('another process', whole, True)):
            with self.subTest(why):
                ledger = owned.Owned('test-tui-block')
                chain, host, priv = chain_of(self, ledger)
                chain.prepare()
                chain.start_host()
                with stat_of(answer):
                    rows = {r['kind']: r for r in ledger.close()}
                self.assertEqual(rows['host']['ended'], ended)
                self.assertEqual((rows['host']['stop']['host_ended'], rows['host']['stop']['ok']), (ended, ended is True))
                self.assertIs(chain.record['host_stopped'], rows['host']['stop'])

    def test_s2c_the_hosts_end_is_unknown_until_its_identity_was_confirmed(self):
        # S2C2-R-301: a real host that outlives its stop, whatever its unit says. What was read of it when it was there decides
        # whether its end can be known at all.
        import proc
        normal, eio = lambda _pid, _start: None, lambda _pid, _start: OSError(5, 'stat')  # noqa: E731
        cut = lambda pid, start: stat_line(pid, start).partition(start.encode())[0] + start.encode()[:-1]  # noqa: E731
        for why, answer, reads, kept, ended in (
                ('whole', normal, 0, True, False), ('EIO at the first read', eio, 1, False, None),
                ('a cut start time at the first read', cut, 1, False, None), ('cut at every read', cut, 99, False, None),
                ('EIO at the second read', eio, 2, False, None), ('no client asked for it', None, 0, False, True)):
            for unit in ('active', 'inactive'):
                with self.subTest(why, unit=unit):
                    ledger = owned.Owned('test-tui-block')
                    chain, host, priv = chain_of(self, ledger)
                    chain.prepare()
                    seen, went_on = [], False

                    def stat(pid):
                        if pid != priv.host_pid:
                            return None
                        seen.append(pid)
                        first = 2 if why == 'EIO at the second read' else 1
                        with open(f'/proc/{pid}/stat', 'rb') as f:
                            start = f.read().rpartition(b')')[2].split()[19].decode()
                        return answer(pid, start) if first <= len(seen) <= reads else None
                    with stat_of(stat), contextlib.suppress(setup.StepFailed, OSError):
                        chain.own_host() if answer is None else chain.start_host()
                        went_on = True
                    show = priv.show
                    timeout = subprocess.TimeoutExpired('systemctl stop', 1)
                    with mock.patch.object(priv, 'systemctl', side_effect=None if answer is None else timeout, return_value=
                                           types.SimpleNamespace(returncode=0)), \
                            mock.patch.object(priv, 'show', lambda *a: dict(show(*a), ActiveState=unit)):
                        rows = {r['kind']: r for r in ledger.close()}
                    alive = priv.host_pid is not None and proc.alive_as(priv.host_pid, proc.start_time(priv.host_pid))
                    self.assertEqual(alive, answer is not None)
                    stop = rows['host']['stop']
                    self.assertIs(stop['host_ended'], ended)
                    self.assertIs(stop['ok'], answer is None and unit == 'inactive')
                    self.assertIs(rows['host']['ended'], ended if unit == 'inactive' else False)
                    self.assertEqual((went_on, chain.host is not None), (kept or answer is None, kept))

    def test_s2c_a_cgroup_is_empty_only_when_its_events_say_so_whole(self):
        import errno, lifecycle, tui_setup
        root = Path(tempfile.mkdtemp(prefix='m4t10c2-'))
        self.addCleanup(subprocess.run, ['rm', '-rf', '--', str(root)], check=True, timeout=60)
        st, events = root.stat(), root / 'cgroup.events'
        first = len('populated 0\n')
        rows = [(f'{text!r} cut at {n}', text[:n], state if n in (first, len(text)) else None)
                for state, text in (('empty', 'populated 0\nfrozen 0\n'), ('populated', 'populated 1\nfrozen 0\n'))
                for n in range(len(text) + 1)]
        rows += [('frozen first', 'frozen 0\npopulated 0\n', 'empty'), ('twice', 'populated 0\n' * 2, None),
                 ('both', 'populated 0\npopulated 1\n', None), ('another value', 'populated 2\n', None),
                 ('no value', 'populated \n', None), ('no such line', 'frozen 0\n', None), ('empty', '', None),
                 ('no text', 'populated 0\n\udcff', None),
                 ('EIO', OSError(errno.EIO, 'read'), None)]
        for why, text, want in rows:
            with self.subTest(why), mock.patch.object(lifecycle, 'cgroup_dir', lambda _path: root):
                events.write_bytes(text.encode(errors='surrogateescape') if isinstance(text, str) else b'')
                error = mock.patch.object(lifecycle.os, 'read', side_effect=text) if isinstance(text, OSError) \
                    else contextlib.nullcontext()
                with error:
                    seen = lifecycle.caught_cgroup_state('/x', (st.st_dev, st.st_ino))
                    self.assertEqual((seen.outcome, seen.confirmed), (want or 'unreadable', True))
                    self.assertEqual(tui_setup.slice_state('/x', (st.st_dev, st.st_ino)), want or 'unknown')

    def test_s2c_the_phase_runner_kills_a_group_whose_events_are_torn(self):
        root = Path(tempfile.mkdtemp(prefix='m4t10c2-'))
        self.addCleanup(subprocess.run, ['rm', '-rf', '--', str(root)], check=True, timeout=60)
        (root / 'ready').write_text('')
        done = subprocess.run([sys.executable, '-c', '''import sys; sys.path.insert(0, sys.argv[1])
import test_m4measure_pk1 as k
read = k.lifecycle._read_beneath
k.lifecycle._read_beneath = lambda dfd, name, size: (read(dfd, name, size) or "").replace("populated 1\\n", "populated 1")
k._p9_child(sys.argv[2], sys.argv[3], "residue")''', str(Path(__file__).parent), str(root), str(root / 'ready')],
                              capture_output=True, text=True, timeout=120)
        got = json.loads(done.stdout.splitlines()[-1])
        self.assertEqual((got['rc'], got['killed']), (1, ['hoh-m4-prepare-first.scope']), got)
        # The other kill, of a phase that ran out of its time (S2C2-R-350).
        import test_m4measure_pk1 as pk1
        read = pk1.lifecycle._read_beneath
        for why, answer in (('torn', lambda *a: (read(*a) or '').replace('populated 1\n', 'populated 1')),
                            ('EIO', mock.Mock(side_effect=OSError(5, 'read')))):
            with self.subTest(why), mock.patch.object(pk1.lifecycle, '_read_beneath', answer):
                late, log = root / why, []
                late.mkdir()
                pk1._r3_phase(self, late, 'timeout', log)
                said = json.loads((late / 'm4/phases/measure.json').read_text())
                self.assertEqual((said['status'], said['reason']), ('FAIL', 'PHASE_TIMEOUT'))
                self.assertEqual([e for e in log if e.startswith('cgroup.kill ')], ['cgroup.kill hoh-m4-prepare-first.scope'])

    def test_s2c_proc_says_of_a_process_what_a_whole_answer_does_and_else_nothing(self):
        import proc
        here, line = os.getpid(), stat_line(7, 4711)
        self.assertEqual([proc.same_process(here, proc.start_time(here)), proc.same_process(here, 1)], [True, False])
        self.assertIsNone(proc.same_process(here, None))
        rows = [('whole', line, True), ('a zombie', stat_line(7, 4711, 'Z'), True), ('another start', stat_line(7, 4712), False),
                ('twice', stat_line(7, 4712) * 2, None), ('empty', b'', None), ('a sign', stat_line(7, '+4712'), None),
                ('no number', stat_line(7, '?'), None), ('no start time', b'7 (a) S ' + b'1 ' * 18 + b'\n', None),
                ('nothing after it', b'7 (a) S ' + b'1 ' * 18 + b'4712\n', None),
                ('ENOENT', FileNotFoundError(2, 'stat'), False), ('ESRCH', ProcessLookupError(3, 'stat'), False),
                ('EIO', OSError(5, 'stat'), None), ('EACCES', PermissionError(13, 'stat'), None)]
        rows += [(f'cut at {n}', text[:n], None) for text in (line, stat_line(7, 4712)) for n in range(len(text))]
        for why, answer, want in rows:
            with self.subTest(why), stat_of(lambda _pid, answer=answer: answer):
                self.assertIs(proc.same_process(7, '4711'), want)
                self.assertIs(proc.same_process(7, 4711), want)

    def test_s2c_the_known_children_of_this_process_and_whether_the_look_was_whole(self):
        import proc
        before, whole = proc.children()
        self.assertIs(whole, True)
        held = subprocess.Popen(['/bin/sh', '-c', 'sleep 600 & echo $!; read -r _; kill -9 $!'], stdin=subprocess.PIPE,
                                stdout=subprocess.PIPE, text=True)
        self.addCleanup(lambda: held.communicate('x', timeout=10))
        other = int(held.stdout.readline())             # a child's child is none of this process's
        ended = subprocess.Popen(['true'])
        self.addCleanup(ended.wait, 10)
        os.waitid(os.P_PID, ended.pid, os.WEXITED | os.WNOWAIT)         # not waited for: it is still there
        mine = [(p.pid, int(proc.start_time(p.pid))) for p in (held, ended)]
        self.assertEqual(proc.children(), (sorted(before + mine), True))
        whole = lambda pid: proc.Path(f'/proc/{pid}/stat').read_bytes()  # noqa: E731
        for why, answer, want in (
                ('ENOENT', FileNotFoundError(2, 'stat'), 'gone'), ('ESRCH', ProcessLookupError(3, 'stat'), 'gone'),
                ('EIO', OSError(5, 'stat'), None), ('EACCES', PermissionError(13, 'stat'), None), ('empty', b'', None),
                ('cut', whole(held.pid)[:-1], None), ('cut in its parent', whole(held.pid).rpartition(b')')[0] + b') S 1', None)):
            with self.subTest(why), stat_of(lambda pid, answer=answer: answer if pid == held.pid else None):
                # What was read whole is known (S2C2-R-400); one that was not may be one, or may have been.
                self.assertEqual(proc.children(), (sorted(before + mine[1:]), want == 'gone'))
        # One that is not this process's at all is read by the same rule: whose it is stands in the line that is not whole.
        with stat_of(lambda pid: OSError(5, 'stat') if pid == other else None):
            self.assertEqual(proc.children(), (sorted(before + mine), False))
        with mock.patch.object(proc.os, 'listdir', side_effect=OSError(5, '/proc')):
            self.assertEqual(proc.children(), ([], False))

    def test_s2c_the_run_is_not_ended_when_its_cancellation_was_not_seen(self):
        ledger = owned.Owned('test-tui-block')
        chain, host, priv = chain_of(self, ledger)
        chain.prepare()
        chain.build()
        with mock.patch.object(host, 'command', lambda body: (202, dict(status='ACCEPTED'))):
            chain.end = Deadline.after(0.2)
            rows = ledger.close()
        self.assertEqual([(r['kind'], r['ended']) for r in rows], [('host', True), ('events', True), ('run', False)])
        self.assertEqual(rows[2]['stop']['ok'], False)

    def test_s2c_the_reader_of_the_events_ends_between_the_run_and_the_host_or_is_not_ended(self):
        for stuck in (False, True):
            with self.subTest(stuck=stuck):
                ledger = owned.Owned('test-tui-block')
                chain, host, priv = chain_of(self, ledger)
                chain.prepare()
                chain.build()
                order, out = [], threading.Event()
                self.addCleanup(out.set)
                for name in ('end_runs', 'close', 'stop_host'):
                    duty = next(d for d in ledger.duties if d.stop == getattr(chain, name))
                    duty.stop = lambda stop=duty.stop, name=name: order.append(name) or stop()
                if stuck:                   # a reader that its stream's end does not wake
                    chain.close()
                    chain.thread = threading.Thread(target=out.wait, daemon=True)
                    chain.thread.start()
                with mock.patch.object(setup, 'SSE_JOIN_S', 0.15):
                    rows = ledger.close()
                self.assertEqual(order, ['end_runs', 'close', 'stop_host'])
                self.assertEqual([(r['kind'], r['ended']) for r in rows], [('host', True), ('events', not stuck), ('run', True)])
        # No stream was opened: nothing of it can be left.
        ledger = owned.Owned('test-tui-block')
        chain, host, priv = chain_of(self, ledger)
        chain.info = dict(port=9)
        with mock.patch.object(chain, 'snapshot', return_value=dict(watermark=5)), mock.patch.object(
                http.client.HTTPConnection, 'connect', side_effect=ConnectionRefusedError(111, 'x')), \
                self.assertRaises(OSError):
            chain.start_events()
        self.assertEqual([(r['kind'], r['ended']) for r in ledger.close()], [('events', True)])

    def test_s2c_no_exchange_outlives_the_rounds_bound(self):
        import http.client
        ledger = owned.Owned('test-tui-block')
        chain, host, priv = chain_of(self, ledger)
        chain.prepare()
        chain.start_host()
        asked, original = [], http.client.HTTPConnection
        with mock.patch.object(http.client, 'HTTPConnection', lambda *a, **kw: asked.append(kw['timeout']) or original(*a, **kw)):
            for left, most in ((60, setup.HTTP_S), (2, 2)):
                chain.end = Deadline.after(left)
                chain.snapshot(FIXTURE_RUN)
                chain.artifact('part-0')
                self.assertEqual(len(asked), 2)
                self.assertTrue(all(most - 1 < t <= most for t in asked), asked)
                asked.clear()
        ledger.close()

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


SLOW_ATTEMPT = RUN + '-slow/attempt-1'


class T10S3Slow(unittest.TestCase):
    """The slow client's pair in the round (DC-S3A-P5B): its load, the cut of the round's own stream, what goes before it."""
    build, tracked = T10S2CCloneChain.build, T10S2CCloneChain.tracked

    def setUp(self):
        import slow_judge, tui_round
        self.round, self.design = tui_round, dict(slow_judge.DESIGN)
        self.chain, self.host, self.priv, self.ledger, _ = self.build()
        self.chain.end = Deadline.after(600)
        self.host.log = self.chain.project / '.hoh/host.log'
        self.host.log.write_text('hoh host: started\n')
        self.addCleanup(self.ledger.close)

    def reopened(self):
        """The round opens one stream after its one pair; a test that makes several begins each with that file gone."""
        (self.chain.base / 'event-stream-after.jsonl').unlink(missing_ok=True)
        self.chain.open_events()

    def posts(self):
        return [c['payload']['text'] for c in self.host.commands if c['kind'] == 'SendInput']

    def ends(self):
        return self.host.log.read_text().count('sse.stream_ended')

    def ready(self, **other):
        row = dict(dict(run_id=RUN, task_id=RUN + '-slow', attempt_id=SLOW_ATTEMPT), **other)
        (self.chain.agent / 't10-slow-ready.jsonl').write_text(json.dumps(row) + '\n')

    def running(self, **tracked):
        """The process of the pair's load with its record, its Attempt tracked by the host's own page alone, below the host."""
        import lifecycle, proc, shutil
        self.chain.m4_measure = shutil.which('sleep')
        child = subprocess.Popen(['sleep', '600'])
        self.addCleanup(child.wait, 60)
        self.addCleanup(child.kill)
        with proc.proc_dir(child.pid) as d:
            place = proc.cgroup_at(d)
            clock = dict(boot_id=proc.boot_id(), time_ns=os.readlink('ns/time', dir_fd=d))
        own = str(lifecycle.cgroup_dir(place))
        row = dict(process=dict(pid=child.pid, start_time=proc.start_time(child.pid)), descendant=None, started_mono_ns=1, clock=clock,
                   ident=dict(burst=3, run_id=RUN, task_id=RUN + '-slow', attempt_id=SLOW_ATTEMPT))
        (self.chain.agent / 't10-slow.jsonl').write_text(json.dumps(row) + '\n')
        self.chain.host['cgroup'] = place.rsplit('/', 1)[0] or '/'
        self.of_the_load('attempt.tracking', **dict(dict(tracking='cgroup', cgroup=own), **tracked))
        return row

    def of_the_load(self, kind, **payload):
        """An event of the pair's load as the host's page has it: its Attempt at the top and in the payload, its Task there."""
        self.host.add(kind, dict(dict(attempt_id=SLOW_ATTEMPT, task_id=RUN + '-slow'), **payload), SLOW_ATTEMPT)

    def misnamed(self):
        """The last event as it would be with one of its names another's or gone: (what, that event)."""
        kept = self.host.events[-1]
        for place, field in (('top', 'attempt_id'), ('payload', 'attempt_id'), ('payload', 'task_id')):
            for other in ('another', None, 'gone'):
                made = copy.deepcopy(kept)
                held = made if place == 'top' else made['payload']
                held[field] = other
                if other == 'gone':
                    del held[field]
                yield (place, field, other), made

    def test_s3a_the_pairs_load_is_a_task_of_its_own_and_touches_no_file_of_the_measured_bursts(self):
        chain = self.chain
        chain.cut_events()
        for name in ('t10-load.jsonl', 't10-load-1.json', 't10-control.jsonl'):
            (chain.agent / name).write_text('measured\n')
        kept = {f.name: f.read_bytes() for f in chain.agent.iterdir()}
        procs = chain.base / 'event-proc.jsonl'
        row = self.running()
        self.ready()
        attempt, finish = chain.slow_load(self.design)
        self.assertEqual((attempt, self.posts()), (SLOW_ATTEMPT, ['P4STEER0003']))
        self.assertEqual(json.loads((chain.agent / 't10-slow-burst').read_text()), self.design)
        self.assertEqual(json.loads((chain.agent / 't10-slow.release').read_text()),
                         dict(run=RUN, attempt=SLOW_ATTEMPT, burst=3, **row['process']))
        ledger = [[1, 70, 71, 72]]
        (chain.agent / 't10-slow.json').write_text(json.dumps(ledger))
        self.of_the_load('attempt.moved', to='RUNNING')
        with mock.patch.object(sys.modules['tui_setup'], 'END_S', 0.3), self.assertRaises(setup.StepFailed) as unsettled:
            finish()                                             # it is there whole, and its Attempt has not settled
        self.assertEqual(unsettled.exception.step, 'settled')
        self.of_the_load('attempt.moved', to='SETTLED')
        got = finish()
        self.assertEqual((got['asked'], got['record'], got['ledger']), (self.design, row, ledger))
        self.assertEqual((got['seen']['process']['pid'], got['seen']['under_attempt'], got['seen']['measured_program']),
                         (row['process']['pid'], True, True))
        self.assertEqual({name: (chain.agent / name).read_bytes() for name in kept}, kept)
        self.assertFalse(procs.exists(), 'the measured bursts have another process')
        self.assertEqual({f.name for f in chain.agent.iterdir()} - {*kept}, {
            't10-slow-ready.jsonl', 't10-slow-burst', 't10-slow.release', 't10-slow.jsonl', 't10-slow.json'})

    def not_below(self, moved=None, **tracked):
        # Its process may live where its Attempt says, and that place be no part of the host's (T10S3P5-R-163).
        chain = self.chain
        chain.cut_events()
        self.running(**tracked)
        self.ready()
        chain.host['cgroup'] = moved or chain.host['cgroup']
        with self.assertRaises(setup.StepFailed) as refused:
            chain.slow_load(self.design)
        self.assertEqual(refused.exception.step, 'identity')
        self.assertFalse((chain.agent / 't10-slow.release').exists(), 'it was let go')

    def test_s3a_an_event_of_a_page_names_the_run_kind_and_time_that_were_asked_for(self):
        # DC-S3A-P5B Amendment 4: what the host's page gives is held to what each event says of itself.
        chain = self.chain
        chain.cut_events()
        self.running()
        kept = dict(self.host.events[-1])
        self.assertIn(kept, chain.matching('attempt.tracking', RUN))
        for name, change in (('another Run', dict(run_id=FIXTURE_RUN)), ('no Run', dict(run_id=None)),
                             ('another kind', dict(kind='attempt.moved')), ('before the cut', dict(seq=chain.cut_at))):
            page = dict(next_cursor=None, items=[dict(kept, **change)])
            with self.subTest(name), mock.patch.object(chain, 'get', return_value=page):
                with self.assertRaises(setup.StepFailed) as refused:
                    chain.matching('attempt.tracking', RUN)
                self.assertEqual(refused.exception.step, 'events')
        with self.assertRaises(setup.StepFailed) as refused:
            chain.matching('attempt.tracking')                   # of every Run: no page is
        self.assertEqual(refused.exception.step, 'events')

    def test_s3a_the_attempts_tracking_is_read_once_and_is_in_what_was_seen(self):
        # T10S3P5-R-172: the process's place and the place below the host come from one row, and the judge finds it again.
        chain, original, asked = self.chain, self.chain.matching, []
        chain.cut_events()
        self.running()
        self.ready()

        def matching(kind, run=None):
            asked.append(kind)
            return original(kind, run)
        with mock.patch.object(chain, 'matching', matching):
            _attempt, finish = chain.slow_load(self.design)
        self.assertEqual(asked.count('attempt.tracking'), 1)
        tracked = self.host.events[-1]
        (chain.agent / 't10-slow.json').write_text('[]')
        self.of_the_load('attempt.moved', to='SETTLED')
        self.assertEqual(finish()['seen']['tracking'], dict(seq=tracked['seq'], cgroup=tracked['payload']['cgroup']))

    def test_s3a_the_tracking_of_the_load_names_it_everywhere_or_nothing_is_let_go(self):
        # T10S3P5-R-190: a row that says this Attempt in one place and another, no one or another Task in the next is no proof.
        chain = self.chain
        chain.cut_events()
        self.running()
        self.ready()
        tried = 0
        for what, row in list(self.misnamed()):
            self.host.events[-1] = row
            for name in ('t10-slow-burst', 't10-slow.release'):
                (chain.agent / name).unlink(missing_ok=True)
            with self.subTest(what):
                tried += 1
                with self.assertRaises(setup.StepFailed) as refused:
                    chain.slow_load(self.design)
                self.assertEqual(refused.exception.step, 'identity')
                self.assertFalse((chain.agent / 't10-slow.release').exists(), 'it was let go')
        self.assertEqual(tried, 9)

    def test_s3a_the_end_of_the_load_names_it_everywhere_or_it_is_none(self):
        chain = self.chain
        chain.cut_events()
        self.running()
        self.ready()
        _attempt, finish = chain.slow_load(self.design)
        (chain.agent / 't10-slow.json').write_text('[]')
        self.of_the_load('attempt.moved', to='SETTLED')
        whole, tried = self.host.events[-1], 0
        for what, row in list(self.misnamed()):
            self.host.events[-1] = row
            with self.subTest(what):
                tried += 1
                with self.assertRaises(setup.StepFailed) as refused:
                    finish()
                self.assertEqual(refused.exception.step, 'identity')
        self.assertEqual(tried, 9)
        # Another Attempt's end is not this one's, and says nothing against it.
        self.host.events[-1] = whole
        self.host.add('attempt.moved', dict(attempt_id='late', task_id=RUN + '-append', to='SETTLED'), 'late')
        self.assertEqual(finish()['ledger'], [])

    def test_s3a_the_load_of_another_task_is_not_let_go(self):
        self.chain.cut_events()
        row = self.running()
        row['ident']['task_id'] = RUN + '-append'
        (self.chain.agent / 't10-slow.jsonl').write_text(json.dumps(row) + '\n')
        self.ready()
        with self.assertRaises(setup.StepFailed) as refused:
            self.chain.slow_load(self.design)
        self.assertEqual(refused.exception.step, 'agent')
        self.assertFalse((self.chain.agent / 't10-slow.release').exists(), 'it was let go')

    def test_s3a_a_commands_answer_names_the_command_and_the_run(self):
        original = self.host.command
        for change in (dict(command_id='another'), dict(run_id=FIXTURE_RUN), dict(run_id=None), dict(status='REFUSED')):
            def command(body, change=change):
                status, answer = original(body)
                return status, dict(answer, **change)
            with self.subTest(change), mock.patch.object(self.host, 'command', command):
                with self.assertRaises(setup.StepFailed) as refused:
                    self.chain.steer(3)
                self.assertEqual(refused.exception.step, 'steer')
                with self.assertRaises(private.SetupError) as unsaid:
                    self.chain.submit(RUN, 'CancelRun', dict(reason='x'))
                self.assertEqual(unsaid.exception.reason, 'SETUP_STEP_FAILED')

    def test_s3a_the_pairs_load_beside_the_live_host_is_not_let_go(self):
        self.not_below(moved='/elsewhere.slice/host.service')

    def test_s3a_the_pairs_load_that_no_cgroup_tracks_is_not_let_go(self):
        self.not_below(tracking='proc')

    def test_s3a_a_dispatch_that_does_not_come_is_unavailable_and_asked_for_once(self):
        import private, tui_setup
        self.enterContext(mock.patch.object(tui_setup, 'READY_S', 0.3))
        for name, prepare in (('refused', lambda: setattr(self.host, 'steers', 409)), ('no Attempt', lambda: None),
                              ("another task's", lambda: self.ready(task_id=RUN + '-append')),
                              ('unreadable', lambda: (self.chain.agent / 't10-slow-ready.jsonl').write_text('{'))):
            with self.subTest(name):
                self.host.commands.clear()
                self.host.steers = 202
                prepare()
                with self.assertRaises(private.SetupError) as failed:
                    self.chain.slow_load(self.design)
                self.assertEqual((failed.exception.reason, self.posts()), ('CLONE_LOAD_UNAVAILABLE', ['P4STEER0003']))
                self.assertFalse((self.chain.agent / 't10-slow-burst').exists())

    def test_s3a_the_rounds_stream_is_cut_claimed_and_opened_anew(self):
        chain, before = self.chain, len(self.chain.events)
        settled = chain.matching('attempt.moved', RUN)
        chain.cut_events()
        self.assertFalse(chain.thread.is_alive())
        self.assertEqual(self.ends(), 1)
        self.assertIn('sse.stream_ended', chain.facts['cut']['line'])
        self.assertEqual(chain.facts['cut']['seq'], chain.events[-1]['seq'])
        # What comes now is the host's page's to say, once, and what came before is not asked for again.
        self.host.add('attempt.moved', dict(attempt_id=SLOW_ATTEMPT, to='SETTLED'))
        self.assertEqual(chain.matching('attempt.moved', RUN), [*settled, self.host.events[-1]])
        self.assertEqual(len(chain.events), before)
        kept = (chain.base / 'event-stream.jsonl').read_bytes()
        chain.open_events()
        self.host.add('attempt.moved', dict(attempt_id='late', to='RUNNING'))
        self.host.add('run.moved', dict(to='CANCELLED'))
        chain.wait('new', 'the new stream', lambda: chain.events[-1]['kind'] == 'run.moved', 10)
        self.assertEqual(self.host.requests[-1][1], f'/v1/events?after={self.host.events[-3]["seq"]}')
        self.assertEqual(chain.matching('attempt.moved', RUN), [*settled, *self.host.events[-3:-1]], 'one event twice or not at all')
        self.assertEqual((chain.base / 'event-stream.jsonl').read_bytes(), kept)
        rows = self.ledger.close()
        self.assertEqual([(r['kind'], r['ended']) for r in rows], [('host', True), ('events', True), ('run', True)])
        self.assertFalse(chain.thread.is_alive())

    def test_s3a_a_cut_without_its_one_line_is_none(self):
        write = self.host.ended
        for name, stand_in in (('one of fewer events', lambda _sent: write(3)), ('no line', lambda _sent: None),
                               ('two lines', lambda sent: (write(sent), write(sent)))):
            with self.subTest(name), mock.patch.object(self.host, 'ended', stand_in), mock.patch.object(sys.modules['tui_setup'], 'CUT_S', 1):
                with self.assertRaises(setup.StepFailed) as refused:
                    self.chain.cut_events()
                self.assertEqual(refused.exception.step, 'cut')
            self.reopened()

    def test_s3a_a_line_that_is_seen_after_the_bound_is_no_cut(self):
        # T10S3P5-R-162: the look that found it was over after the bound, so a second look must not make it good.
        chain, seen, original = self.chain, [], self.chain.stream_ends

        def late():
            seen.append(original())
            if len(seen) == 2:                                   # the first look after the stream's end
                found = Deadline.after(10).wait(original, 0.01).value
                self.assertTrue(found, 'the host wrote no line')
                time.sleep(0.4)
                return found
            return seen[-1]
        with mock.patch.object(chain, 'stream_ends', late), mock.patch.object(sys.modules['tui_setup'], 'CUT_S', 0.3):
            with self.assertRaises(setup.StepFailed) as refused:
                chain.cut_events()
        self.assertEqual((refused.exception.step, 'cut' in chain.facts), ('cut', False))

    def paired(self, clause=None, during=lambda: None, begun='x' * 16):
        """tui_round.pair on this chain with the entry stood in for: (the round, what the entry was given and saw)."""
        this, given = self.round.Round(self.chain.base, [].append), {}
        this.marked, this.seen['processes'] = time.monotonic(), []

        def measure(p, ledger, evidence, end, **kw):
            given.update(kw, p=p, ledger=ledger, evidence=evidence, end=end, alive=self.chain.thread.is_alive(), ends=self.ends())
            during()
            return dict(status='FAIL', reason='of the entry itself')

        def read(evidence, said):
            given.update(read=(evidence, said))
            return clause or dict(status='PASS', fast=dict(count=10_000))
        with mock.patch.object(self.round.slow_round, 'measure', measure), mock.patch.object(self.round.slow_judge, 'read', read), \
                mock.patch.object(self.round.collect, 'begin', lambda _evidence: dict(exec_id=begun)):
            self.given = given
            self.round.pair(this, self.chain, self.ledger)
        return this, given

    def test_s3a_the_pair_has_the_rounds_own_host_run_and_execution_and_no_stream_beside_it(self):
        this, given = self.paired()
        pid, start = int(self.chain.host['pid']), int(self.chain.host['start_time'])
        self.assertEqual((given['alive'], given['ends']), (False, 1), "the round's own stream is open beside the two")
        self.assertEqual(given['host'], dict(pid=pid, start_time=start, project=self.chain.project, exe=self.chain.m4_measure))
        self.assertEqual((given['run'], given['steer'], given['p'], given['ledger'], given['end'], given['look']),
                         (RUN, 'p4-P4STEER0003', self.priv, self.ledger, self.chain.end, self.chain.look))
        # The decision is read from the bound files for the round's own words, and says what it does not ask for.
        self.assertEqual(given['read'], (self.chain.base, dict(execution='x' * 16, run=RUN, steer='p4-P4STEER0003',
                                                               host=dict(pid=pid, start_time=str(start)))))
        self.assertEqual(this.clauses['slow'], dict(status='PASS', fast=dict(count=10_000), not_asked=dict(acceptance='AC-064-05')))
        self.assertEqual(self.chain.facts['standing']['run'], RUN)
        self.assertTrue(self.chain.thread.is_alive(), 'the cancellation has no stream')
        with mock.patch.object(self.chain, 'slow_load') as load:
            given['start']()
        load.assert_called_once_with(self.design)

    def refused(self, step, **kw):
        with self.assertRaises(setup.StepFailed) as failed:
            self.paired(**kw)
        self.assertEqual(failed.exception.step, step)
        return self.given

    def test_s3a_no_pair_before_the_end_of_everything_of_the_tui_is_proven(self):
        import proc
        me = dict(pid=os.getpid(), start_time=int(proc.start_time(os.getpid())))
        ended = []
        driver = self.ledger.child('tui-block-driver-2')
        driver.register('unit', 'u', stop=lambda: None, ended=lambda: ended == [1])
        self.assertEqual(self.refused('over'), {})
        self.assertEqual(self.ends(), 0, 'the stream was cut before')
        ended.append(1)
        this = self.round.Round(self.chain.base, [].append)
        this.marked, this.seen['processes'] = time.monotonic(), [me]
        with mock.patch.object(self.round.slow_round, 'measure') as measure, self.assertRaises(setup.StepFailed) as failed:
            self.round.pair(this, self.chain, self.ledger)
        measure.assert_not_called()
        self.assertEqual(failed.exception.step, 'over')
        self.assertTrue(self.paired()[1])

    def test_s3a_what_stands_on_both_sides_of_the_pair_is_the_same(self):
        original = self.chain.standing()
        for field in original:
            with self.subTest(field):
                sides = iter((original, dict(original, **{field: 'another'})))
                with mock.patch.object(self.chain, 'standing', lambda sides=sides: next(sides)):
                    self.assertTrue(self.refused('standing'))
            self.reopened()
        with mock.patch.object(setup, 'envelope', return_value=dict(problems=['MemoryMax'])):
            self.assertEqual(self.refused('standing'), {})
        self.host.states[RUN] = 'PAUSED'
        self.assertEqual(self.refused('standing'), {})
        self.host.states[RUN] = 'RUNNING'
        # The host moved out of the place it was started in, or the slice is another one or gone (T10S3P5-R-163).
        import lifecycle
        with mock.patch.dict(self.chain.host, cgroup=self.chain.host['cgroup'] + '/before'):
            self.assertEqual(self.refused('standing'), {})
        with mock.patch.dict(self.priv.records['slice'], ControlGroup='/another.slice'):
            self.assertEqual(self.refused('standing'), {})
        with mock.patch.object(lifecycle, 'cgroup_id', return_value=None):
            self.assertEqual(self.refused('standing'), {})

    def test_s3a_the_hosts_answer_on_another_run_is_no_word_on_this_one(self):
        # T10S3P5-R-160: the identity on both sides is the answer's own, not the one that was asked for.
        original = self.host.snapshot
        for name, change in (('another Run', dict(run_id=FIXTURE_RUN)), ('no Run', dict(run_id=None))):
            answers = []

            def other(run, change=change, answers=answers):
                answers.append(run)
                return dict(original(run), state='RUNNING', **change)
            with self.subTest(name, side='before'), mock.patch.object(self.host, 'snapshot', other):
                with self.assertRaises(private.SetupError):
                    self.paired()
                self.assertEqual((self.given, answers), ({}, [RUN]))
            with self.subTest(name, side='after'):
                patch = mock.patch.object(self.host, 'snapshot', other)
                try:
                    with self.assertRaises(private.SetupError):
                        self.paired(during=patch.start)
                    self.assertNotIn('read', self.given)
                finally:
                    patch.stop()
            self.reopened()
        (self.chain.base / 'event-stream-after.jsonl').unlink()
        self.assertTrue(self.paired()[1])

    def test_flake133_a_stream_that_ends_after_the_test_makes_no_file(self):
        # Its thread may write between the removal of the log and the removal of its directory, which then was not empty.
        self.host.log.unlink()
        self.host.ended(7)
        self.assertFalse(self.host.log.exists())

    def test_s3a_a_manifest_of_another_execution_or_too_little_time_starts_no_pair(self):
        self.assertEqual(self.refused('execution', begun='y' * 16), {})
        self.chain.end = Deadline.after(self.round.SLOW_S - 1)
        this, given = self.paired()
        self.assertEqual(given, {})
        self.assertEqual((this.clauses['slow'], self.ends()), (dict(status='NOT_RUN', reason='ROUND_BUDGET'), 0))

    def test_s3a_a_round_that_failed_or_has_no_steer_starts_no_pair(self):
        for name, change, want in (('whole', {}, 1), ('the driver failed', dict(code=1), 0), ('unbound', dict(valid=False), 0),
                                   ('an earlier failure', dict(failures=['x']), 0), ('no key stimuli', dict(keys=False), 0)):
            given = dict(dict(code=0, valid=True, failures=[], keys=True), **change)
            this, chain, ev = mock.MagicMock(files={}, clauses={}, clocks={}), mock.MagicMock(keys=given['keys']), self.chain.base
            this.evidence, this.failures = ev, list(given['failures'])
            this.fail.side_effect = this.failures.append
            this.seen = dict(driver_exit=given['code'])
            r = self.round
            with self.subTest(name), mock.patch.object(r, 'tui_detach'), mock.patch.object(r, 'tui_windows'), \
                    mock.patch.object(r, 'drive'), mock.patch.object(r, '_process'), mock.patch.object(r.tui_setup, 'check'), \
                    mock.patch.object(r, 'tui_path'), mock.patch.object(r, 'tui_event'), mock.patch.object(r, 'start_identity'), \
                    mock.patch.object(r.tui_bind, 'bind_run', return_value=dict(valid=given['valid'])), \
                    mock.patch.object(r, 'pair') as pair:
                r._session(this, chain, None)
                self.assertEqual(pair.call_count, want)
        self.assertEqual(self.round.LEAST_S, 120 + self.round.SLOW_S)
        self.assertGreater(self.round.SLOW_S, 107.3, 'less than the pair took on the small project (2026-12-27)')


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
        # Its process waits for the orchestrator's word and leaves its own ledger (S3-A R2), a run of the load each.
        self.assertEqual([[a[a.index(k) + 1] for k in ('--release', '--ledger')] for a in ran],
                         [[str(root / f't10-load-{n}.release'), str(root / f't10-load-{n}.json')] for n in (1, 2)])
        self.assertEqual([i['attempt_id'] for i in ended], ['A'])

    def test_s2c_the_reader_delivers_its_receipt_for_its_own_task_alone(self):
        source = ROOT / 'tests/fixtures/protocol/codex/0.174.0'
        frames = (source / 'app-server-read-file-success/stdout.jsonl').read_bytes()
        for role, task, ok in (('t10reader', 'L-tool', True), ('t05reader', 'L-tool', False),
                               ('t10windows', 'L-tool', False), ('t10reader', 'L-windows', False), ('t10reader', 'L-x', False)):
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


JUDGED = ('input', 'event', 'keys', 'windows', 'start_identity', 'rss', 'markers', 'anchors', 'cache', 'slow')


STEPS = ('children', 'ledger', 'session', 'files', 'slice', 'diagnostics', 'proofs')          # of the end, in order
SIGNALS = {s.name: s for s in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP)}
ENDS = {                                       # how the session can end: the failures of the round after a clean end
    'well': [], 'a step': ['TUI_STEP_FAILED: block: not observed in time'], 'its bound': ['ROUND_LATE'],
    'an error': ['TUI_ROUND_ERROR: RuntimeError'], 'a setup error': ['CLIENT_STOP: setup'],
    **dict.fromkeys(SIGNALS, ['INTERRUPTED']), 'SIGTERM, SIGHUP in a finally': ['INTERRUPTED'],
    'SIGINT, SIGINT in a finally': ['INTERRUPTED'], 'SIGTERM, its bound in a finally': ['INTERRUPTED'],
    'SIGHUP, an error in a finally': ['INTERRUPTED'], 'SIGTERM that nobody let out': ['INTERRUPTED'],
    'SIGTERM in a handover': ['INTERRUPTED'], 'its bound in a handover': ['ROUND_LATE'],
    'SIGTERM in a handover, its bound before it is raised': ['INTERRUPTED']}
WRITES = ('private', 'units')                  # what measure.run writes between the round's end and the release


@contextlib.contextmanager
def hearing(error=None):
    """The phase's one handler, as release.entry installs it, where there is none yet."""
    import deadline, release
    heard = signal.getsignal(signal.SIGTERM)
    if isinstance(heard, deadline.Handler):
        yield heard
    else:
        heard = deadline.Handler(error or release.Interrupted)
        with heard:
            yield heard


def edges(_table):
    """The body of a child of the test of the guard's own edges, real signals sent by the child to itself and W's real timer.
    `left`: SIGTERM at the first thing that runs once the session is left, W then ends before the first step of the end. The
    session is the RSS sampler's real handover. One line of JSON a cell."""
    import deadline, proc, release
    test = T10S2CRound()
    test.setUp()
    me = dict(pid=os.getpid(), start_time=proc.start_time(os.getpid()))
    outside = {deadline.Guard.attempt.__code__, contextlib._GeneratorContextManager.__exit__.__code__}

    def cell(session):
        ev, raised = test.evidence(), None
        try:
            test.measured(ev, session)
        except release.Interrupted as exc:
            raised = signal.Signals(exc.sig).name
        finally:
            sys.settrace(None)
        base = ev / 'm4/tui-block'
        said = json.loads((base / 'session.json').read_text()) if (base / 'session.json').exists() else {}
        return dict(raised=raised, steps=said.get('end_steps'), timer=signal.getitimer(signal.ITIMER_REAL)[0],
                    failures=json.loads((base / 'record.json').read_text())['record']['failures'])
    for late in (False, True):
        left, sent, held, mark = [], [], [], test.round.Round.mark

        def traced(frame, _event, _arg):
            if frame.f_code not in outside:
                return None
            if left and not sent:
                sent.append(frame.f_code.co_name)
                os.kill(me['pid'], signal.SIGTERM)
            return traced

        def session(this, ledger):
            test.chain._host = me
            ledger.register('unit', 'u', stop=lambda: None, ended=lambda: True)
            sampler = test.round._sample(test.chain, me, ledger, this.seen, this.files, this.evidence / 'driver')
            held.append(sampler.duties[0].value)
            time.sleep(max(0.0, this.end.remaining() - 0.3))
            left.append(1)
            raise setup.StepFailed('driver', 'x')

        def marked(this, step):         # the end's first call: it is not at once that the end's first step begins
            time.sleep(0.6 if late and step == 'other' else 0)
            mark(this, step)
        with test.budget(3, 8), mock.patch.object(test.round.Round, 'mark', marked):
            sys.settrace(traced)
            got = cell(session)
        signal.setitimer(signal.ITIMER_REAL, 0)
        [child], ticks = held, test.root / f'ev{test.count}/driver-rss/rss-ticks.jsonl'
        alive, size = child.poll() is None, ticks.stat().st_size
        time.sleep(0.25)
        print(json.dumps(dict(got, late=late, sent=len(sent), alive=alive, grew=ticks.stat().st_size - size)))
        if child.poll() is None:
            child.kill()
        child.wait(10)
    test.doCleanups()


def phases_life(_table):
    """The body of a child of the tests of a whole phase: the real release.entry, real signals the child sends to itself. `run` is
    the real measure.run on each of its ways, TERM and then HUP sent at the first handler that `own` or `release` installs (the
    HUP of `release` once the TERM is being raised); or it is a small one of the test's. One line of JSON a cell."""
    import release
    test = T10S2CRound()
    test.setUp()
    put, init, sent = signal.signal, release.Interrupted.__init__, []

    def send(name):
        sent.append(name)
        os.kill(os.getpid(), SIGNALS[name])

    def mine(*_a):
        pass

    def cell(run, **more):
        sent.clear()
        test.said = []
        put(signal.SIGALRM, mine)
        was, raised = [signal.getsignal(sig) for sig in SIGNALS.values()], None
        with mock.patch.object(release, 'run', run):
            try:
                code = release.entry('measure', None, None, test.said.append)
            except Exception as exc:  # noqa: BLE001 -- the cell's answer
                code, raised = None, type(exc).__name__
        print(json.dumps(dict(more, code=code, raised=raised, sent=list(sent), said=test.said, timer=signal.getitimer(signal.ITIMER_REAL)[0],
                              back=[signal.getsignal(sig) for sig in SIGNALS.values()] == was, alarm=signal.getsignal(signal.SIGALRM) is mine)),
              flush=True)
    for way, kw in (('a round', {}), ('refused', {}), ('not reached', dict(broken=True))):
        for at in ('own', 'release'):
            test.populated(way == 'refused')
            ev, todo = test.evidence(), ['SIGTERM', 'SIGHUP']

            def puts(sig, handler):
                before = put(sig, handler)
                if sys._getframe(1).f_code.co_name == at and len(todo) == 2:
                    send(todo.pop(0))
                    if at == 'own':
                        send(todo.pop(0))
                return before

            def made(self, sig):
                init(self, sig)
                if len(todo) == 1:
                    send(todo.pop())

            def run(*_a):
                with mock.patch.object(signal, 'signal', puts), mock.patch.object(release.Interrupted, '__init__', made):
                    return test.measured(ev, lambda _this, ledger: ledger.register(
                        'host', 'h', stop=lambda: dict(ok=True), ended=lambda: True), **kw)[0]
            cell(run, what='owner', way=way, at=at)
            record = ev / 'm4/tui-block/record.json'
            print(json.dumps(json.loads(record.read_text())['record']['failures'] if record.exists() else None))

    def cut(*names, last=None):
        """These signals, each caught; then `last` is raised, or 0 returned."""
        def run(*_a):
            for name in names:
                try:
                    send(name)
                    test.said.append('not cut')
                except release.Interrupted as exc:
                    test.said.append(signal.Signals(exc.sig).name)
            if last:
                raise last
            return 0

        def unwinding(*_a):
            try:
                send(names[0])
            finally:
                if last:
                    raise last
                send(names[1])
        cell(run, what='caught', signals=names, last=type(last).__name__)
        if names:
            cell(unwinding, what='unwinding', signals=names, last=type(last).__name__)
    for last in (None, OSError(5, 'x'), RuntimeError('x')):
        cut(last=last)
        cut('SIGTERM', 'SIGHUP', last=last)
        cut('SIGHUP', 'SIGTERM', last=last)
    cut(last=release.Interrupted(signal.SIGHUP))        # raised by the work itself, no signal came
    test.doCleanups()


def life(table):
    """The body of a child of the table tests: every cell is one whole measure.run in the work of the phase's handler, as
    release.entry has it, its signals sent by the child to itself; one line of JSON a cell. `given`: what was raised."""
    import collect, deadline, release, tui_judge, tui_setup
    test = T10S2CRound()
    test.setUp()
    given = []

    def interrupted(sig):
        given.append(signal.Signals(sig).name)
        return release.Interrupted(sig)

    # One more thread, as an earlier path's reader may be: whichever the kernel picks for a signal, nothing changes.
    threading.Thread(target=threading.Event().wait, daemon=True).start()

    def send(name):
        os.kill(os.getpid(), SIGNALS[name])

    class Broken(list):
        def append(self, _text):
            raise BrokenPipeError(32, 'the log')

    def ended(how, done):
        if how == 'a step':
            raise setup.StepFailed('block', 'x')
        if how == 'its bound':
            raise deadline.Late
        if how == 'an error':
            raise RuntimeError('x')
        if how == 'a setup error':
            raise private.SetupError('CLIENT_STOP', {})
        if how == 'its bound in a handover':
            deadline.held(lambda: (time.sleep(0.5), done.append('handed over')))
            test.chain.look()
        first, _, then = how.partition(', ')
        first, _, where = first.partition(' ')
        if first in SIGNALS:
            try:
                if where == 'in a handover':
                    deadline.held(lambda: (send(first), done.append('handed over')))
                    test.chain.look()
                else:
                    send(first)
                done.append('went on')
            except release.Interrupted:
                if where != 'that nobody let out':
                    raise
            finally:
                if then.startswith('its bound in'):
                    time.sleep(0.6)
                elif then.startswith('an error'):
                    raise OSError(5, 'x')
                elif then and not where:
                    send(then.partition(' ')[0])
                    done.append('unwound')

    def cell(at, act, end='well', session=True, **kw):
        kept, acted, stops, records, done = [], [], [], [], []
        test.said = Broken() if act == 'log' else []
        test.populated(kw.pop('refused', False))
        given.clear()

        def go():
            acted.append(act)
            if act == 'an exception':
                raise RuntimeError('x')
            if act == 'Late':
                raise deadline.Late
            if act == 'log':
                kept[0].say('a line')
            elif act in SIGNALS:
                send(act)
                send('SIGHUP' if act == 'SIGTERM' else 'SIGTERM')

        def acting(original, when=lambda *_a: True, after=False):
            def wrapped(*args, **options):
                now = not acted and when(*args)
                got = original(*args, **options) if after or not now else None
                if now:
                    go()
                return got if after or not now else original(*args, **options)
            return wrapped

        class Kept(test.round.Round):
            def __init__(self, *args):
                super().__init__(*args)
                kept.append(self)

        def stop(kind):
            stops.append([kind, len(test.said), round(test.chain.end.remaining(), 1)])
            if at == 'ledger' and act in (*SIGNALS, 'log') and not acted:
                go()
                mask = subprocess.check_output(['grep', 'SigBlk', '/proc/self/status'], text=True, timeout=30)
                done.append(int(mask.split()[1], 16) & sum(1 << s - 1 for s in SIGNALS.values()))
            return dict(ok=True)

        def seen(this, ledger):
            this.clauses.update({c: dict(status='PASS') for c in JUDGED if c != 'rss' or end == 'well'})
            this.files['rss-ticks.jsonl'] = test.root / 'ticks'         # still to be taken when the session ends
            this.files['rss-ticks.jsonl'].write_bytes(b'the ticks\n')
            for kind in ('host', 'run'):
                ledger.register(kind, kind, stop=lambda kind=kind: stop(kind), ended=lambda: True)
            ended(end, done)
        mine = lambda ledger, *_a: ledger.label == 'measure-tui-block'  # noqa: E731
        points = dict(children=(Kept, 'children'), ledger=(owned.Owned, 'close', mine, True), session=(Kept, 'ended_by'), files=(test.round, '_take'),
                      slice=(tui_setup, 'slice_state', lambda *_a: kept[0].started), diagnostics=(tui_setup, 'socket_names'),
                      proofs=(Kept, 'prove'), publish=(tui_judge, 'record_problems'), units=(test.measure, 'units_record'),
                      private=(collect, 'bound_json', lambda _ev, path, _data: path.name == 'private.json'))
        ev, raised, code = test.evidence(), None, None
        original, look = collect.subrecord, deadline.Guard.look

        def alarmed(self):                      # what a handover noted, about to be raised: the bound ends first
            if done[-1:] == ['handed over']:
                done.append('the bound')
                os.kill(os.getpid(), signal.SIGALRM)
            look(self)

        def passed_on(name):                    # after the round each later signal is the phase's, and says the first one's name
            try:
                send(name)
            except release.Interrupted as exc:
                return signal.Signals(exc.sig).name == raised
            return False

        def phase():
            """(what measure.run raised, its exit code, what was raised by then, whether all is as it was before the guard)"""
            nonlocal raised, code
            try:
                complete = end == 'well' and act not in ('an exception', 'Late')
                code, _ = test.measured(ev, seen if session else None, complete=complete, **kw)
            except BaseException as exc:  # noqa: BLE001 -- the cell's answer
                raised = signal.Signals(exc.sig).name if isinstance(exc, release.Interrupted) else type(exc).__name__
            return list(given), heard.owner is heard and signal.getsignal(signal.SIGALRM) == signal.SIG_DFL and all(
                signal.getsignal(sig) is heard for sig in SIGNALS.values()) and (raised not in SIGNALS or all(map(passed_on, SIGNALS)))

        def subrecord(evidence, name, *args):
            got = original(evidence, name, *args)
            records.extend([name] * (name == 'tui-block'))
            return got
        with contextlib.ExitStack() as stack:
            stack.enter_context(mock.patch.object(test.round, 'Round', Kept))
            stack.enter_context(mock.patch.object(collect, 'subrecord', subrecord))
            if at in points and not (at == 'ledger' and act in (*SIGNALS, 'log')):
                owner, name, *more = points[at]
                stack.enter_context(mock.patch.object(owner, name, acting(getattr(owner, name, None), *more), create=True))
            if end.endswith('before it is raised'):
                stack.enter_context(mock.patch.object(deadline.Guard, 'look', alarmed))
            if 'its bound in a' in end:
                stack.enter_context(test.budget(0.3, 5))
            heard = stack.enter_context(hearing(interrupted))
            gave, restored = heard.work(phase)
        files = sorted(p.name for p in (ev / 'm4/tui-block').iterdir()) if (ev / 'm4/tui-block').exists() else []
        record = json.loads((ev / 'm4/tui-block/record.json').read_text())['record'] if 'record.json' in files else {}
        said = json.loads((ev / 'm4/tui-block/session.json').read_text()) if 'session.json' in files else {}
        print(json.dumps(dict(
            at=at, act=act, end=end, acted=acted, stops=stops, records=len(records), failures=record.get('failures'),
            clauses={c: [v['status'], v.get('reason')] for c, v in record.get('clauses', {}).items() if c in JUDGED},
            ran=[s for s, sign in dict(slice=(said.get('slice') or {}).get('after') == 'empty', diagnostics='socket_left' in said,
                                       proofs='resources' in said).items() if sign],
            steps=said.get('end_steps'), ticks=(ev / 'm4/tui-block/rss-ticks.jsonl').read_text() if 'rss-ticks.jsonl' in files
            else None, raised=raised, code=code, given=gave, done=done, log=said.get('log'), files=files,
            private=(ev / 'm4/private.json').exists() and (ev / 'm4/units/record.json').exists(),
            restored=restored and signal.getitimer(signal.ITIMER_REAL) == (0.0, 0.0))), flush=True)
    if table == 'steps':
        for step in STEPS:
            for act in ('an exception', 'Late', *SIGNALS, 'log'):
                cell(step, act)
        for act in (*SIGNALS, 'log'):
            cell('publish', act)
    elif table == 'ends':
        for end in ENDS:
            for act in (None, 'log'):
                cell('session', act, end)
        for end in ('well', 'SIGINT', 'a step'):
            for at in WRITES:
                for act in SIGNALS:
                    cell(at, act, end)
    else:
        for act in (*SIGNALS, 'log'):
            cell('publish', act, end='refused', refused=True)
            cell('publish', act, end='not reached', broken=True)
    test.doCleanups()


class T10S2CRound(unittest.TestCase):
    """The round's place in measure.run, what it refuses to start on, its cleanup and its one record. measure.run is the real
    one; the paths before the round are stand-ins that leave their real records."""

    def setUp(self):
        import collect, measure, tui_round
        self.collect, self.measure, self.round = collect, measure, tui_round
        self.root = Path(tempfile.mkdtemp(prefix='m4t10c2-'))
        self.addCleanup(subprocess.run, ['rm', '-rf', '--', str(self.root)], check=True, timeout=60)
        self.said, self.order, self.count = [], [], 0
        clean = mock.patch.dict(os.environ, HOH_M4_PHASE_END_MONO=repr(time.monotonic() + 2000), HOH_M4_FEASIBILITY='0')
        clean.start()
        self.addCleanup(clean.stop)
        os.environ.pop('HOH_M4_EXEC_ID', None)      # restored with the rest
        # The phase's slice: what the kernel says of it, as a cgroup tree of files.
        import lifecycle
        root = mock.patch.object(lifecycle, 'CGROUP_ROOT', self.root / 'cgroup')
        root.start()
        self.addCleanup(root.stop)
        self.slice = self.root / 'cgroup/s.slice'
        self.slice.mkdir(parents=True)
        self.populated(False)

    @contextlib.contextmanager
    def budget(self, work, cleanup):
        """These seconds for the session and for the clean-up, from the moment the round may start: what the machine took to
        come there is no part of them (FLAKE-132)."""
        clear = self.round.Round.clear

        def cleared(this, *args):
            may = clear(this, *args)
            if may:
                this.end = Deadline.after(work)
                this.over = Deadline(this.end.end + cleanup)
            return may
        with mock.patch.object(self.round.Round, 'clear', cleared):
            yield

    def slowly(self, seconds=0.7):
        """A machine on which the round comes to its start only after this long (FLAKE-132)."""
        clear = self.round.Round.clear
        return mock.patch.object(self.round.Round, 'clear', lambda *args: time.sleep(seconds) or clear(*args))

    def populated(self, value):
        (self.slice / 'cgroup.events').write_text(f'populated {int(value)}\nfrozen 0\n')

    def bound(self, ev, path, data):
        self.collect.bound_json(ev, ev / 'm4' / path, data)

    def evidence(self):
        """An execution whose four phases before `measure` passed: their records, the two clones, the builds."""
        self.count += 1
        ev = self.root / f'ev{self.count}'
        ev.mkdir()
        for phase in ('debug_integration', 'release_build', 'fixture_verify', 'backfill'):
            self.bound(ev, f'phases/{phase}.json', dict(phase=phase, status='PASS'))
        self.bound(ev, 'builds.json', dict(builds=dict(candidate=dict(binaries=dict(
            hoh=dict(path='/b/hoh'), m4_measure=dict(path='/b/m4'))), helper=dict(binary='/b/helper'))))
        # The release root of this execution, the fixture phase's work directory, with its two clones.
        work = self.root / f'work{self.count}'
        for name in ('backfill-normal', 'backfill-kill'):
            (work / name / 'project').mkdir(parents=True)
        st = work.stat()
        self.bound(ev, 'release-root.json', dict(path=str(work), dev=st.st_dev, ino=st.st_ino))
        self.bound(ev, 'fixture/record.json', dict(record=dict(status='PASS', clones=[
            dict(name=n, root=str(work / n)) for n in ('backfill-normal', 'backfill-kill')])))
        self.bound(ev, 'fixture/manifest.json', dict(readback=dict(iterations=[[FIXTURE_RUN, 1]])))
        for name in ('backfill-normal', 'backfill-kill'):
            self.bound(ev, f'backfill/{name}.json', dict(backfill=dict(
                clone=name, project=str(work / name / 'project'), kill=name == 'backfill-kill', status='PASS', reason=None,
                resources_ended=True)))
        self.refer(ev)
        return ev

    def refer(self, ev, **phase):
        """The two records that name others by their digests, as those are now."""
        def ref(path):
            return dict(path='m4/' + path, sha256=hashlib.sha256((ev / 'm4' / path).read_bytes()).hexdigest())
        self.bound(ev, 'fixture.json', dict(fixture=dict(record=ref('fixture/record.json'),
                                                         manifest=ref('fixture/manifest.json'))))
        summary = dict(dict(status='PASS', clones=[
            dict(clone=n, status='PASS', reason=None, record=ref(f'backfill/{n}.json'))
            for n in ('backfill-normal', 'backfill-kill') if (ev / f'm4/backfill/{n}.json').exists()]), **phase)
        self.bound(ev, 'backfill/phase.json', dict(backfill_phase=summary))
        # And the two phases that name these by theirs (phases.run_phase).
        self.bound(ev, 'phases/fixture_verify.json', dict(phase='fixture_verify', status='PASS', mismatches=[],
                                                          fixture_record=ref('fixture/record.json')))
        self.bound(ev, 'phases/backfill.json', dict(phase='backfill', status='PASS', backfill_record=dict(
            ref('backfill/phase.json'), clones=summary['clones'])))

    def clone_of(self, ev):
        return self.root / ('work' + ev.name[2:]) / 'backfill-normal'

    def edit(self, ev, path, change):
        """One record of this execution changed, and named again by its digest."""
        data = json.loads((ev / 'm4' / path).read_text())
        change(data)
        (ev / 'm4' / path).write_text(json.dumps(data))
        self.refer(ev)

    def measured(self, ev, session=None, *, unended=(), path=None, t05='PASS', paste='PASS', broken=False,
                 unrun=None, complete=False, detach=None, gate=False):
        """measure.run with the round's session replaced by `session(round, ledger)`: (its exit, the round's record)."""
        test = self

        class Chain:
            def __init__(self, _priv, name, *_a, **_kw):
                self.name = name

            def run_load(self):
                test.order.append(self.name)
                return dict(path or dict(status='PASS'))

            def stop_host(self):
                return dict(ok=self.name not in unended)

            def host_ended(self):
                return self.name not in unended

        def t05_run(_ev, _priv, _hoh, _exe, _helper, ledger, _say):
            return round_run('t05', t05, ledger)

        def paste_run(_ev, _priv, _hoh, _exe, _helper, ledger, _say):
            return round_run('paste', paste, ledger)

        def round_run(name, status, ledger):
            test.order.append(name)
            ledger.register('host', name, stop=lambda: dict(ok=True), ended=lambda: name not in unended)
            return dict(gate=False, mode='component', status=status, reason=None if status == 'PASS' else 'DRIVER_EXIT')

        def tui_session(this, chain, ledger):
            test.order.append('tui-block')
            test.chain, test.given_end = chain, chain.end.end
            if complete:
                this.clauses = {k: dict(status='PASS') for k in JUDGED}
                this.detach = dict(status='PASS')
            if session is not None:
                session(this, ledger)
        priv = mock.Mock(records=dict(slice=dict(ControlGroup='/s.slice')), root=self.root / 'priv', exec_id='x' * 16)
        if broken:
            priv.start.side_effect = private.SetupError('ENVELOPE_SETUP', 'no manager')
        m = self.measure
        with mock.patch.object(m.private, 'Private', return_value=priv), mock.patch.object(m.disk, 'on_disk'), \
                mock.patch.object(m, 'real_state', return_value=dict(units={}, hosts=[])), \
                mock.patch.object(m.setup, 'Chain', Chain), mock.patch.object(m.t05_round, 'run', t05_run), \
                mock.patch.object(m.paste_round, 'run', paste_run), \
                mock.patch.object(self.round, '_session', tui_session), hearing():
            code = m.run(ev, self.said.append, False, lock_context=dict(gate=gate))
        return code, self.record(ev, unrun, dict(status='PASS') if complete else detach, gate=gate)

    def sub(self, ev):
        """The round's subcase, its files' digests checked (the stand-in T05 record is no whole one)."""
        return self.collect._read_subcase(ev, ev / 'm4/tui-block/record.json')

    def record(self, ev, unrun=None, detach=None, *, gate=False):
        """The round's record; its `detach` is not run, for `unrun` or the round's first failure if it has one, unless one is given."""
        import tui_judge
        record = self.sub(ev)['record']
        self.assertEqual(tui_judge.record_problems(record), [])
        self.assertEqual((record['gate'], record['mode']), (gate, 'gate' if gate else 'component'))
        why = unrun or [*record['failures'], 'NOT_REACHED'][0].partition(':')[0]
        self.assertEqual(record['detach'], detach or dict(status='NOT_RUN', reason=why))
        return record

    def reasons(self, record):
        got = {(record['clauses'][c]['status'], record['clauses'][c].get('reason')) for c in JUDGED}
        self.assertEqual(len(got), 1, record['clauses'])
        return got.pop()

    def test_s2c_tui_round_runs_after_the_t05_round_on_the_normal_clone_only(self):
        ev = self.evidence()

        def passed(this, _ledger):
            this.clauses.update({c: dict(status='PASS') for c in JUDGED})
            _ledger.register('host', 'h', stop=lambda: dict(ok=True), ended=lambda: True)
        code, record = self.measured(ev, passed, complete=True)
        self.assertEqual(self.order, ['service', 'scope', 't05', 'paste', 'tui-block'])
        self.assertEqual(self.chain.project, self.clone_of(ev) / 'project')
        self.assertEqual(self.chain.fixture_run, FIXTURE_RUN)
        self.assertEqual((code, self.reasons(record), record['failures']), (0, ('PASS', None), []))
        self.assertEqual(set(record['seconds']), {'other', 'cleanup'})
        # S4 R2: a judged FAIL is recorded before the phase fails.
        code, record = self.measured(self.evidence(), lambda this, ledger: (
            passed(this, ledger), this.clauses.update(rss=dict(status='FAIL', reason='RSS_LIMIT'))), complete=True)
        self.assertEqual((code, record['clauses']['rss']['reason']), (1, 'RSS_LIMIT'))

    def refused(self, ev, reason, **kw):
        before = len(self.order)
        code, record = self.measured(ev, **kw)
        self.assertNotIn('tui-block', self.order[before:], 'the round started')
        self.assertEqual(self.reasons(record), ('NOT_RUN', reason), record)
        self.assertTrue(record['failures'][0].startswith(reason + ': '), record['failures'])
        self.assertEqual(record['identities'], dict.fromkeys(('timer', 'renderer', 'host', 'agent')))
        self.assertEqual(self.sub(ev)['files'], [])
        return code

    def test_s2c_round_never_starts_when_an_earlier_resource_is_not_proven_stopped(self):
        for name in ('service', 'scope', 't05', 'paste'):
            with self.subTest(unended=name):
                self.assertEqual(self.refused(self.evidence(), 'EARLIER_FAILED', unended=(name,)), 1)

    def test_s2c_the_round_never_starts_in_a_slice_not_proven_empty(self):
        # Their rows all say ended; the kernel does not (S2C2-R-104).
        for why, change in (('a process', lambda: self.populated(True)),
                            ('unreadable', lambda: ((self.slice / 'cgroup.events').unlink(),
                                                    (self.slice / 'cgroup.events').mkdir())),
                            ('no slice', lambda: ((self.slice / 'cgroup.events').rmdir(), self.slice.rmdir()))):
            with self.subTest(why), self.budget(5, 1):
                change()
                ev = self.evidence()
                self.assertEqual(self.refused(ev, 'EARLIER_NOT_ENDED'), 1)
        self.slice.mkdir()
        self.populated(False)
        self.measured(self.evidence())
        self.assertEqual(self.order[-1], 'tui-block')

    def test_s2c_round_never_starts_when_an_earlier_round_or_phase_did_not_pass(self):
        self.assertEqual(self.refused(self.evidence(), 'EARLIER_FAILED', t05='FAIL'), 1)
        self.assertEqual(self.refused(self.evidence(), 'EARLIER_FAILED', paste='FAIL'), 1)
        self.assertEqual(self.refused(self.evidence(), 'EARLIER_FAILED', path=dict(status='FAIL', reason='X')), 1)
        for phase in ('debug_integration', 'release_build', 'fixture_verify', 'backfill'):
            for status, reason, code in (('FAIL', 'EARLIER_FAILED', 1), ('SKIPPED', 'EARLIER_NOT_PROVEN', 1),
                                         ('another', 'EARLIER_NOT_PROVEN', 1), (None, 'EARLIER_NOT_PROVEN', 1)):
                with self.subTest(phase=phase, status=status):
                    ev = self.evidence()
                    if status is None:
                        (ev / f'm4/phases/{phase}.json').unlink()
                    elif status == 'another':       # a whole record, of another phase
                        self.bound(ev, f'phases/{phase}.json', dict(phase='measure', status='PASS'))
                    else:
                        self.bound(ev, f'phases/{phase}.json', dict(phase=phase, status=status))
                    # S4 R2: even a refusal explained by an earlier phase leaves the round NOT_RUN.
                    self.assertEqual(self.refused(ev, reason), code)
        ev = self.evidence()
        code, record = self.measured(ev, broken=True)
        early = ['NOT_REACHED: the phase ended before the round']      # no clause of it is worth a row (S2C2-R-251)
        self.assertEqual((code, self.reasons(record), record['failures']), (1, ('NOT_RUN', 'NOT_REACHED'), early))
        # A phase that fails before it has anything leaves the round's record too (S2C2-R-112).
        ev = self.evidence()
        (ev / 'm4/builds.json').unlink()
        with self.assertRaises(self.collect.CollectError):
            self.measured(ev)
        self.assertEqual((self.reasons(self.record(ev)), self.record(ev)['failures']), (('NOT_RUN', 'NOT_REACHED'), early))
        self.assertEqual([(ev / 'm4' / n).exists() for n in ('private.json', 'units/record.json')], [False, False])

    def test_s2c_round_refuses_a_clone_whose_backfill_did_not_pass(self):
        kill = json.loads((self.evidence() / 'm4/backfill/backfill-kill.json').read_text())['backfill']
        for why, change in (
                ('failed', dict(status='FAIL')), ('not ended', dict(resources_ended=False)),
                ('unknown end', dict(resources_ended=None)), ('no word of the end', dict(resources_ended=KeyError)),
                ('the kill clone', kill), ('a killed host', dict(kill=True)), ('of the other name', dict(clone='backfill-kill')),
                ('another project', dict(project='/x/project')),
                ('no record', None), ('missing', 'missing'), ('another execution', 'other'), ('not the one named', 'digest')):
            with self.subTest(why):
                ev = self.evidence()
                path = ev / 'm4/backfill/backfill-normal.json'
                if change == 'missing':
                    path.unlink()
                elif change == 'other':
                    self.edit(ev, 'backfill/backfill-normal.json', lambda data: data['run'].update(exec_id='another'))
                elif change == 'digest':
                    self.bound(ev, 'backfill/backfill-normal.json', json.loads(path.read_text()) | dict(more=1))
                else:
                    def done(data):
                        data['backfill'] = None if change is None else {
                            k: v for k, v in dict(data['backfill'], **change).items() if v is not KeyError}
                    self.edit(ev, 'backfill/backfill-normal.json', done)
                self.assertEqual(self.refused(ev, 'EARLIER_NOT_PROVEN'), 1)
        # A refused clone means the TUI clauses were not run, so S4 also fails measure.
        ev = self.evidence()
        self.edit(ev, 'backfill/backfill-normal.json', lambda data: data['backfill'].update(status='FAIL'))
        self.refer(ev, status='FAIL')
        self.bound(ev, 'phases/backfill.json', dict(phase='backfill', status='FAIL'))
        self.assertEqual(self.refused(ev, 'EARLIER_FAILED'), 1)
        for change in (dict(status='FAIL'), dict(clones=[])):
            ev = self.evidence()
            self.refer(ev, **change)
            self.assertEqual(self.refused(ev, 'EARLIER_NOT_PROVEN'), 1)

    def test_s2c_records_that_contradict_each_other_start_nothing(self):
        # S2C2-R-207: each of these is whole and named by its digest; what another one says of it is something else.
        def entry(change):
            def edit(ev):
                clones = json.loads((ev / 'm4/backfill/phase.json').read_text())['backfill_phase']['clones']
                clones[0].update(change)
                self.refer(ev, clones=[{k: v for k, v in c.items() if v is not KeyError} for c in clones])
            return edit

        def phase(name, key, change):
            def edit(ev):
                data = json.loads((ev / f'm4/phases/{name}.json').read_text())
                data[key] = None if change is None else dict(data[key], **change)
                self.bound(ev, f'phases/{name}.json', data)
            return edit
        for why, change in (
                ('the entry failed', entry(dict(status='FAIL'))), ('the entry says nothing', entry(dict(status=KeyError))),
                *((f'{key}: {what}', phase(name, key, changed))
                  for name, key in (('fixture_verify', 'fixture_record'), ('backfill', 'backfill_record'))
                  for what, changed in (('another digest', dict(sha256='0' * 64)), ('another file', dict(path='m4/builds.json')),
                                        ('none', None)))):
            with self.subTest(why):
                ev = self.evidence()
                change(ev)
                self.assertEqual(self.refused(ev, 'EARLIER_NOT_PROVEN'), 1)

    def test_s2c_round_takes_the_fixtures_own_two_clones_and_no_other(self):
        def clones(change):
            return lambda ev: self.edit(ev, 'fixture/record.json', lambda data: change(data['record']['clones']))

        def linked(ev):
            real = self.clone_of(ev)
            real.rename(real.with_name('elsewhere'))
            real.symlink_to(real.with_name('elsewhere'))

        def another_root(ev):
            root = self.clone_of(ev).parent
            root.rename(root.with_name(root.name + '-old'))
            (root / 'backfill-normal/project').mkdir(parents=True)
        for why, change in (
                ('the fixture failed', lambda ev: self.edit(
                    ev, 'fixture/record.json', lambda data: data['record'].update(status='FAIL'))),
                ('of another execution', lambda ev: self.edit(
                    ev, 'fixture/record.json', lambda data: data['run'].update(exec_id='another'))),
                ('one clone', clones(lambda rows: rows.pop())), ('a third one', clones(lambda rows: rows.append(rows[0]))),
                ('the kill clone under its name', clones(lambda rows: rows[0].update(root=rows[1]['root']))),
                ('a link', linked), ('another release root', another_root),
                ('no release root', lambda ev: (ev / 'm4/release-root.json').unlink()),
                ('a record nobody named', lambda ev: (ev / 'm4/fixture/record.json').write_text('{}'))):
            with self.subTest(why):
                ev = self.evidence()
                change(ev)
                self.assertEqual(self.refused(ev, 'EARLIER_NOT_PROVEN'), 1)
                if why == 'no release root':
                    self.assertFalse((ev / 'm4/release-root.json').exists(), 'the round made one')

    def test_s2c_round_without_its_time_starts_nothing_and_fails_the_phase(self):
        # The phase's end less its own reserve and the round's cleanup leaves less than the round needs at least.
        need = self.round.LEAST_S + self.round.PHASE_RESERVE_S + self.round.CLEANUP_S
        for left, starts in ((need - 1, False), (need + 30, True)):
            for feasibility in '01':
                with self.subTest(left=left, feasibility=feasibility):
                    end = time.monotonic() + left
                    with mock.patch.dict(os.environ, HOH_M4_PHASE_END_MONO=repr(end), HOH_M4_FEASIBILITY=feasibility):
                        if starts:
                            self.measured(self.evidence())
                            self.assertEqual(self.order[-1], 'tui-block')
                            self.assertAlmostEqual(self.given_end, end - 20 - 90, places=3)
                        else:
                            self.assertEqual(self.refused(self.evidence(), 'ROUND_BUDGET'), 1)
        for value in (None, 'soon', 'nan'):         # nobody said when the phase ends: the round guesses nothing
            with self.subTest(value=value), mock.patch.dict(os.environ, HOH_M4_PHASE_END_MONO=str(value)):
                if value is None:
                    del os.environ['HOH_M4_PHASE_END_MONO']
                self.assertEqual(self.refused(self.evidence(), 'ROUND_BUDGET' if value == 'nan' else 'ROUND_INPUT'), 1)

    def test_s2c_the_phase_runner_hands_its_own_end_to_the_command(self):
        import phases

        class Started(Exception):
            pass
        environment = self.root / 'environment.json'
        environment.write_text(json.dumps(dict(m4_reference=dict(phase_limits=dict(fixture_verify=20)))))
        for feasibility, limit in (('0', 100), ('1', None)):
            given = {}

            def scoped(_argv, _unit, _bound, **popen):
                given.update(popen['env'])
                raise Started
            with self.subTest(feasibility=feasibility):
                self.count += 1
                ev = self.root / f'phase{self.count}'
                ev.mkdir()
                with mock.patch.dict(os.environ, HOH_EVIDENCE_DIR=str(ev), HOH_M4_LOCKS='x', HOH_M4_FEASIBILITY=feasibility,
                                     HOH_M4_WORK_MONO=repr(time.monotonic() + 700)), \
                        mock.patch.object(phases.locks, 'verify_inherited', lambda _e: dict(exec_id='x', gate=False)), \
                        mock.patch.object(phases.client, 'from_env', lambda _r: dict(ok=True)), \
                        mock.patch.object(phases.lifecycle, 'bounded', lambda limit: limit), \
                        mock.patch.object(phases.lifecycle, 'Scoped', scoped):
                    with self.assertRaises(Started):
                        phases.run_phase('measure', ['stub'], environment, limit and dict.fromkeys(phases.PHASES, limit),
                                         self.said.append)
                said = json.loads((ev / 'm4/phases/measure.json').read_text())
                self.assertEqual(float(given['HOH_M4_PHASE_END_MONO']), said['started']['mono'] + said['limit_seconds'])
                self.assertEqual(given['HOH_M4_LOCKS'], 'x', 'the rest of the environment is not the runner\'s own')

    def test_s2c_the_work_and_the_clean_up_end_when_their_bounds_do(self):
        # A step whose own wait is longer than what is left: a private manager's constant, a copy, an fsync.
        turns = []

        def host(ledger, stop=lambda: dict(ok=True)):
            ledger.register('host', 'h', stop=lambda: turns.append('host') or dict(ok=True), ended=lambda: True)
            ledger.register('unit', 'u', stop=stop, ended=lambda: True)

        def work(this, ledger):
            this.clauses['input'] = dict(status='PASS')
            host(ledger)
            time.sleep(20)

        def clean_up(this, ledger):
            this.clauses['input'] = dict(status='PASS')
            host(ledger, lambda: time.sleep(20))
            this.over = Deadline.after(1)               # the clean-up's own bound, from where it begins
        for session, reason, unproven, others in ((work, 'ROUND_LATE', (), ('NOT_RUN', 'ROUND_LATE')), (
                clean_up, 'CLEANUP_LATE', ('END_NOT_PROVEN',), ('NOT_RUN', 'CLEANUP_LATE'))):
            ev = self.evidence()
            with self.subTest(reason), self.slowly(), self.budget(2 if session is work else 60, 5):
                began = time.monotonic()
                code, record = self.measured(ev, session)
                self.assertLess(time.monotonic() - began, 8)
                self.assertEqual((code, record['failures']), (1, [reason, *unproven]))
                self.assertEqual(record['clauses']['input'], dict(status='FAIL', reason=reason))
                self.assertEqual((record['clauses']['rss']['status'], record['clauses']['rss']['reason']), others)
                self.assertEqual(turns.pop(), 'host', 'a later stop had no turn')
                self.assertEqual(signal.getitimer(signal.ITIMER_REAL), (0.0, 0.0))

    def children(self, ev):
        """The round's own readings of this process's children: those before it, how many it ended, those after it."""
        said = json.loads((ev / 'm4/tui-block/session.json').read_text())['children']
        return said['before'], said['cut'], said['after']

    @contextlib.contextmanager
    def unread(self, *looks, hangs=False):
        """Which looks at the children of this process are not whole: one stat of the pass is an EIO, this process's own.
        `hangs`: the third one of the last step does, so that its timer alone ends it, and says so (S2C2-R-550)."""
        seen, last, prove = [], [], self.round.Round.prove

        def proving(*args):
            last.append(len(seen))
            return prove(*args)

        def stat(pid):
            if pid == os.getpid():
                seen.append(pid)
                if hangs and last and len(seen) == last[0] + 3:
                    time.sleep(20)
                if len(seen) - 1 in looks:
                    return OSError(5, 'stat')
            return None
        with stat_of(stat), mock.patch.object(self.round.Round, 'prove', proving):
            yield

    def test_s2c_a_command_whose_start_was_cut_is_ended_before_the_ledger_stops_what_it_asks_for(self):
        # S2C2-R-300 and, with one look at the children that was not whole, S2C2-R-400, with real processes: private.py's own
        # launcher and client, W's real timer, and in systemd-run's place a harmless program that would bring its "unit" up
        # once the record is there. Its handle is on its way (Popen has not returned) when W ends.
        import proc, tui_path
        launcher, client = private.Private.launcher, private.Private.client             # measured() stands in for them
        original = subprocess.Popen._execute_child
        for kind, unread in (('launcher', ()), ('launcher', (1,)), ('client', ()), ('client', (1,)), ('launcher', (1, 2, 4))):
            with self.subTest(kind, unread=unread):
                d = self.root / f'{kind}{len(unread)}{self.count}'
                d.mkdir()
                made, seen, read = [], [], []
                (d / 'systemd-run').write_text(f'#!{sys.executable}\nimport os, time\nfor _ in range(2000):\n    if os.path.exists('
                                               f'{str(d / "published")!r}):\n        open({str(d / "appeared")!r}, "x")\n'
                                               '        break\n    time.sleep(0.005)\n')
                (d / 'systemd-run').chmod(0o755)

                def forked(popen, *args, **kw):
                    original(popen, *args, **kw)
                    made.append((popen, popen.pid, proc.start_time(popen.pid)))
                    self.addCleanup(popen.wait, 10)
                    self.addCleanup(popen.kill)
                    time.sleep(5)

                def session(this, ledger):
                    p = types.SimpleNamespace(exec_id='x' * 16, slice='s.slice', no_expansion=lambda: [], root=d, env=lambda *_a:
                                              dict(PATH=str(d)), stop_unit=lambda u: seen.append(
                                                  (u.rpartition('.')[2], proc.same_process(*made[0][1:]))),
                                              unit_ended=lambda _u: read.append(proc.same_process(*made[0][1:])) or True)
                    with mock.patch.object(subprocess.Popen, '_execute_child', forked):
                        if kind == 'client':
                            client(p, 301, ['stub'], d, ledger=ledger)
                        scope = tui_path.scope_duty(p, ledger, 'tui')
                        driver = ledger.child('driver')
                        owned.link(driver.place, scope)
                        launcher(p, 'tui-block-2', ['stub'], d, d, driver)
                ev = self.evidence()
                with self.budget(0.7, 6), self.unread(*unread):
                    code, record = self.measured(ev, session)
                self.assertEqual(len(made), 1)
                self.assertIs(proc.same_process(*made[0][1:]), False, 'the command outlived the record')
                # The launcher's units are the ledger's to stop. A client stops its own on the way out, which cannot wait; that
                # it is not there is read once more after the command's end.
                self.assertEqual(seen, [('service', True)] if kind == 'client' else [
                    ('service', False), ('scope', False), ('scope', False)], 'a stop came before its end')
                self.assertIs(read[-1], False)
                before, cut, after = self.children(ev)
                self.assertEqual((cut, after), (1, before))
                # The end is proven, of the command too; what was cut is a failure of its own.
                self.assertEqual((code, record['failures']), (1, ['ROUND_LATE', 'START_CUT: 1']))
                (d / 'published').touch()
                time.sleep(0.1)
                self.assertFalse((d / 'appeared').exists(), 'its unit came after the record')

    def test_s2c_a_child_that_is_left_or_not_read_keeps_the_end_unproven(self):
        import proc

        def drops(this, ledger):                        # a start of the end's own, whose handle is nobody's
            def stop():
                child = subprocess.Popen(['sleep', '600'])
                self.addCleanup(child.wait, 10)
                self.addCleanup(child.kill)
                return dict(ok=True)
            ledger.register('host', 'h', stop=stop, ended=lambda: True)
            this.clauses['input'] = dict(status='PASS')

        def well(this, ledger):
            ledger.register('host', 'h', stop=lambda: dict(ok=True), ended=lambda: True)
        ev = self.evidence()
        code, record = self.measured(ev, drops)
        self.assertEqual((code, record['failures']), (1, ['END_NOT_PROVEN']))
        self.assertEqual(record['clauses']['input'], dict(status='FAIL', reason='END_NOT_PROVEN'))
        before, cut, after = self.children(ev)
        self.assertEqual((cut, len(after)), (0, len(before) + 1))
        # A look that is not whole is no answer. The first one starts nothing; the end's are repeated, and prove nothing when
        # none is whole.
        for unread, failures in (((0,), ['ROUND_INPUT: OSError']), ((1,), []), ((1, 2, 4, 5), [])):
            started = len(self.order)
            with self.subTest(unread=unread), self.unread(*unread):
                code, record = self.measured(self.evidence(), well, complete=not failures)
                self.assertEqual((code, record['failures']), (int(failures != []), failures))
                self.assertEqual('tui-block' in self.order[started:], unread != (0,))
        with self.subTest('none in the last step'), self.budget(1, 1), self.unread(*range(2, 9999), hangs=True):
            ev = self.evidence()
            code, record = self.measured(ev, well)
            self.assertEqual((code, record['failures'], self.children(ev)[2]), (1, ['CLEANUP_ERROR: proofs: Late', 'END_NOT_PROVEN'],
                                                                                None))

    def test_s2c_a_known_child_ends_though_no_look_at_the_children_was_whole(self):
        # S2C2-R-400: the read that keeps failing is another's. The ledger's stops still have their turn.
        import proc
        made, turns = [], []

        def session(this, ledger):
            ledger.register('host', 'h', stop=lambda: turns.append(proc.same_process(*made[0][1:])) or dict(ok=True),
                            ended=lambda: True)
            popen = subprocess.Popen(['sleep', '600'])
            made.append((popen, popen.pid, proc.start_time(popen.pid)))
            self.addCleanup(popen.wait, 10)
            self.addCleanup(popen.kill)
        ev = self.evidence()
        with self.budget(1, 1.5), self.unread(*range(1, 9999), hangs=True):
            code, record = self.measured(ev, session)
        self.assertEqual(turns, [False], 'it was not ended before the stops')
        self.assertEqual((code, self.children(ev)[1:]), (1, (1, None)))
        self.assertEqual(record['failures'], ['CLEANUP_ERROR: children: StepFailed', 'START_CUT: 1', 'CLEANUP_ERROR: proofs: Late',
                                              'END_NOT_PROVEN'])

    def test_s2c_a_child_from_before_the_round_and_the_ledgers_own_are_left_to_their_owners(self):
        import proc
        mine = subprocess.Popen(['sleep', '600'])
        self.addCleanup(mine.wait, 10)
        self.addCleanup(mine.kill)
        ev = self.evidence()

        def session(this, ledger):
            ledger.popen(['sleep', '600'])
            ledger.register('unit', 'a-pid.service', stop=lambda: None, ended=lambda: True)     # known by a name
        code, record = self.measured(ev, session, complete=True)
        self.assertIsNone(mine.poll())
        self.assertIn([mine.pid, int(proc.start_time(mine.pid))], self.children(ev)[0])
        self.assertEqual((code, record['failures'], self.children(ev)[1]), (0, [], 0))
        row, _ = json.loads((ev / 'm4/tui-block/session.json').read_text())['resources']
        self.assertEqual((row['ended'], row['stop']), (True, dict(exit=-signal.SIGTERM)), 'not the ledger ended it')

    def test_s2c_a_step_that_swallows_its_end_is_ended_again(self):
        import deadline
        guard, turns = deadline.Guard(), []
        self.enterContext(hearing())
        guard.own()
        self.addCleanup(guard.release)

        def step():
            try:
                time.sleep(8)
            except deadline.Late:
                turns.append(1)
            time.sleep(8)
            turns.append(2)
        _, raised = guard.attempt(step, Deadline.after(0.1))
        self.assertIsInstance(raised, deadline.Late)
        self.assertEqual(turns, [1], 'the second wait had no end')

    def test_s2c_a_guard_that_would_hear_nothing_is_refused(self):
        # Amendment 8 Q2: before anything is started.
        import deadline
        with mock.patch.object(self.round, 'Round', side_effect=lambda *a: mock.Mock(guard=deadline.Guard())):
            with self.assertRaisesRegex(RuntimeError, 'no handler of the phase'):
                self.measure.run(self.evidence(), self.said.append, False)
        self.assertEqual(self.order, [])
        for sig in SIGNALS.values():
            with self.subTest(sig), hearing():
                signal.signal(sig, signal.SIG_DFL)          # another took one of them; `hearing` puts them all back
                with self.assertRaises(RuntimeError):
                    deadline.Guard().own()
        self.assertEqual(signal.getsignal(signal.SIGALRM), signal.SIG_DFL)

    def test_s2c_the_old_alarm_is_back_after_a_block_and_after_a_late_one(self):
        # S2C2-R-210, M3: the timer is disarmed after each attempt, the handler goes back with the others.
        import deadline
        mine = lambda *_a: None  # noqa: E731
        self.addCleanup(signal.signal, signal.SIGALRM, signal.signal(signal.SIGALRM, mine))
        self.enterContext(hearing())
        for left, late in ((60, False), (0.05, True)):
            with self.subTest(late=late):
                guard = deadline.Guard()
                guard.own()
                _, raised = guard.attempt(lambda: (self.assertIsNot(signal.getsignal(signal.SIGALRM), mine), self.assertGreater(
                    signal.getitimer(signal.ITIMER_REAL)[0], 0), time.sleep(1 if late else 0)), Deadline.after(left))
                self.assertEqual(type(raised), deadline.Late if late else type(None))
                self.assertEqual(signal.getitimer(signal.ITIMER_REAL), (0.0, 0.0))
                guard.release()
                self.assertIs(signal.getsignal(signal.SIGALRM), mine)

    def test_s2c_nothing_starts_once_the_works_bound_is_over(self):
        # The last look at the slice took what was left (S2C2-R-209).
        import tui_setup
        original, clear, rounds = tui_setup.slice_state, self.round.Round.clear, []

        def slow(*args):
            rounds[0].end = Deadline.after(0)
            time.sleep(0.01)
            return original(*args)
        with mock.patch.object(self.round.Round, 'clear', lambda this, *args: rounds.append(this) or clear(this, *args)), \
                mock.patch.object(tui_setup, 'slice_state', slow):
            code, record = self.measured(self.evidence())
        self.assertNotIn('tui-block', self.order, 'the round started')
        self.assertEqual((code, record['failures'][0], self.reasons(record)), (1, 'ROUND_LATE', ('NOT_RUN', 'ROUND_LATE')))

    def test_s2c_what_ends_after_its_bound_is_late_though_no_timer_said_so(self):
        import deadline, tui_setup
        names = tui_setup.socket_names

        # The late step sets its bound as it begins and ends after it, so that no other step is late on any machine (FLAKE-132).
        for late, reason in (('session', 'ROUND_LATE'), ('stop', 'CLEANUP_LATE'), ('diagnostics', 'CLEANUP_LATE'), (None, None)):
            rounds = []

            def step(name, bound):
                if late == name:
                    getattr(rounds[0], bound).end = time.monotonic() + 0.1
                    time.sleep(0.2)

            def judged(this, ledger):
                rounds.append(this)
                this.clauses.update({c: dict(status='PASS') for c in JUDGED})
                ledger.register('host', 'h', stop=lambda: step('stop', 'over') or dict(ok=True), ended=lambda: True)
                step('session', 'end')

            def socket_names(project):
                step('diagnostics', 'over')
                return names(project)
            with self.subTest(late=late), self.slowly(), mock.patch.object(tui_setup, 'socket_names', socket_names), \
                    mock.patch.object(deadline.signal, 'setitimer'):
                code, record = self.measured(self.evidence(), judged, complete=reason is None)
                self.assertEqual((code, self.reasons(record)), (0, ('PASS', None)) if reason is None
                                 else (1, ('FAIL', reason)))

    def test_s2c_record_is_written_when_the_session_fails(self):
        def seen(this, ledger):
            ledger.register('host', 'h', stop=lambda: dict(ok=True), ended=lambda: True)
            this.identities['host'] = dict(pid=7, start_time=9)
            this.mark('host')

        def step(this, ledger):
            seen(this, ledger)
            error = setup.StepFailed('block', 'a detail that is not public')
            error.public_detail = 'the block is not whole'
            raise error

        def facility(this, ledger):
            seen(this, ledger)
            raise private.SetupError('DRIVER_IDENTITY_UNREAD', dict(host_json=dict(token='SECRET')))

        def bug(this, ledger):
            seen(this, ledger)
            raise RuntimeError('what it says goes to the log')

        def late(this, ledger):
            seen(this, ledger)
            this.clauses['input'] = dict(status='FAIL', reason='P95')
            raise OSError('gone')
        for session, reason, failure in (
                (step, 'TUI_STEP_FAILED', 'TUI_STEP_FAILED: block: the block is not whole'),
                (facility, 'DRIVER_IDENTITY_UNREAD', 'DRIVER_IDENTITY_UNREAD: setup'),
                (bug, 'TUI_ROUND_ERROR', 'TUI_ROUND_ERROR: RuntimeError'),
                (late, 'TUI_ROUND_ERROR', 'TUI_ROUND_ERROR: OSError')):
            with self.subTest(session=session.__name__):
                ev = self.evidence()
                code, record = self.measured(ev, session)
                self.assertEqual(code, 1)
                self.assertEqual(record['failures'], [failure])
                # What was seen before the failure stays; the rest is not run, for its reason.
                self.assertEqual(record['identities']['host'], dict(pid=7, start_time=9))
                self.assertEqual(set(record['seconds']), {'host', 'other', 'cleanup'})
                self.assertEqual(record['clauses']['rss'], dict(status='NOT_RUN', reason=reason))
                self.assertEqual(record['clauses']['input'], dict(status='FAIL', reason='P95') if session is late
                                 else dict(status='NOT_RUN', reason=reason))
                self.assertEqual([f['path'] for f in self.sub(ev)['files']],
                                 ['m4/tui-block/session.json'])
                [row] = json.loads((ev / 'm4/tui-block/session.json').read_text())['resources']
                self.assertEqual((row['kind'], row['ended']), ('host', True))
                # The phase's log says why, and nothing of what a setup error carries (host.json has the host's token).
                self.assertIn(failure, ' '.join(self.said))
                self.assertNotIn('SECRET', ' '.join(self.said) + (ev / 'm4/tui-block/session.json').read_text())

    def test_s2c_a_stop_that_raises_leaves_its_type_alone_in_the_record(self):
        def session(this, ledger):
            def stop():
                raise private.SetupError('HOST_STOP', dict(host_json=dict(token='SECRET')))
            ledger.register('host', 'h', stop=stop, ended=lambda: True)
        ev = self.evidence()
        self.measured(ev, session)
        text = (ev / 'm4/tui-block/session.json').read_text()
        self.assertEqual([r['stop_error'] for r in json.loads(text)['resources']], ['SetupError'])
        self.assertNotIn('SECRET', text + ' '.join(self.said))

    def session(self, ev, left=()):
        """The round's own session with a fake host, the eight detaches' steps noted (`left`: what they say is left of them) and the
        main attach stood in for: (the round, what was asked, the steps)."""
        import tui_path, tui_setup
        host = FakeHost(self)
        host.history()
        priv = FakePrivate(self, host)
        asked, steps = dict(commands=host.commands), []

        def plan(**kw):
            asked.update(kw, first=kw['served'](PART - 2, 4))
            return {}

        class Eight:
            """tui_detach.Eight: which of its steps the session takes, and when."""
            def __init__(self, chain, _ledger):
                self.chain, self.left = chain, left

            def hold(self):
                steps.append(('hold', self.chain.run_id))

            def attach(self):
                steps.append(('attach', self.chain.run_id))

            def leave(self):
                steps.append(('leave', self.chain.parts))

            def bind(self, *_a):
                steps.append(('bind', len(self.chain.parts)))

            def files(self):
                return {'detach.json': b'{}'}

        def drive(chain, d, _plan, _ledger, seen, _files):
            d.mkdir()
            asked['host'] = chain.host
            seen.update(driver_exit=0, bursts=[], idle=None)
        this = self.round.Round(ev, self.said.append)
        project = clone(self)
        with mock.patch.object(setup, 'envelope', return_value=dict(problems=[])), \
                mock.patch.object(tui_setup.lifecycle, 'CGROUP_ROOT', Path('/sys/fs/cgroup')), \
                mock.patch.object(tui_setup, 'slice_state', lambda *_a: 'populated' if priv.host_pid else 'empty'), \
                mock.patch.object(self.round, '_given', lambda *_a: (project, FIXTURE_RUN)), \
                mock.patch.object(tui_setup.CloneChain, 'enable_keys', lambda self: None), \
                mock.patch.object(tui_setup.CloneChain, 'command', lambda _self, argv, **_k: said_by_tool20(argv)), \
                mock.patch.object(tui_path, 'block_expectations', plan), mock.patch.object(self.round, 'drive', drive), \
                mock.patch.object(self.round.tui_detach, 'Eight', Eight), \
                mock.patch.object(self.round.tui_detach, 'verdict', lambda evidence, files, witness: dict(
                    status='PASS', on=[str(evidence), sorted(files)], stream=len(witness['rows']))):
            self.enterContext(hearing())
            this.guard.own()
            self.addCleanup(this.guard.release)
            this.run([], priv, '/b/hoh', '/b/m4', '/b/helper', owned.Owned('test-tui-block'))
        return this, asked, steps

    def test_t10s3a_what_is_left_of_the_eight_ends_the_round_before_the_main_attach(self):
        ev = self.evidence()
        this, asked, steps = self.session(ev, left=['the socket names'])
        self.assertEqual([s[0] for s in steps], ['hold', 'attach', 'leave'])
        self.assertNotIn('host', asked, 'the main attach was made')
        record = self.record(ev)
        self.assertEqual(record['failures'], [
            'TUI_STEP_FAILED: detach: something of the eight detaches did not end'], record['failures'])
        self.assertTrue(this.blocked)

    def test_s2c_the_session_goes_step_by_step_and_an_unbound_run_passes_no_clause(self):
        ev = self.evidence()
        this, asked, steps = self.session(ev)
        # The eight are gone before the main attach; their verdict is the record's, and passes no more than another one does.
        record = self.record(ev, detach=dict(status='FAIL', reason='RUN_NOT_BOUND', on=[str(ev), ['detach.json']],
                                              stream=len(tui_event.read(ev, self.round.EVENTS)['rows'])))
        self.assertEqual(steps, [('hold', None), ('attach', RUN), ('leave', []), ('bind', this.seen['chain']['block']['parts'])])
        self.assertIn('m4/tui-block/detach.json', [f['path'] for f in self.sub(ev)['files']])
        self.assertEqual((asked['block_id'], asked['run'], asked['reader_role'], asked['inputs'], asked['first']),
                         (BLOCK, RUN, 't10reader', 1000, b'AABB'))
        # Even with another Codex member before the Tool, the driver asks for Focus by role.
        team = next(c['payload']['bindings'] for c in asked['commands'] if c['kind'] == 'ConfigureTeam')
        self.assertEqual(team.get('t10windows'), dict(agent='codex', prompt='builtin:reviewer'))
        self.assertEqual(team[asked['reader_role']], team['t10windows'])
        # /proc's start time is text, the judges' a number.
        self.assertEqual(record['identities']['host'], dict(pid=asked['host']['pid'],
                                                            start_time=int(asked['host']['start_time'])))
        self.assertEqual(list(record['seconds']), ['prepare', 'producer', 'host', 'team', 'run', 'detach_attach', 'detach', 'block',
                                                   'plan', 'driver', 'bind', 'judge', 'detach_judge', 'other', 'cleanup'])
        # No measured binary is there to replay the run: bound as invalid, and no clause passes on it.
        self.assertEqual(record['failures'], ['RUN_NOT_BOUND'])
        self.assertTrue(this.blocked)
        self.assertEqual({c: record['clauses'][c]['status'] for c in JUDGED}, dict(dict.fromkeys(JUDGED, 'FAIL'), slow='NOT_RUN'))
        self.assertEqual(record['clauses']['slow'], dict(status='NOT_RUN', reason='RUN_NOT_BOUND'))        # no pair for it
        text = (ev / 'm4/tui-block/session.json').read_text()
        self.assertNotIn('t' * 8, text, "the host's token is in the record")
        said = json.loads(text)
        self.assertEqual([(r['kind'], r['ended']) for r in said['resources']],
                         [('host', True), ('events', True), ('run', True)])
        self.assertEqual(said['chain']['block']['block_id'], BLOCK)

    def lives(self, table, body='life'):
        """The cells of one table of `life`, or of another body, run by a child of this test."""
        done = subprocess.run([sys.executable, '-B', '-c', 'import sys; sys.path.insert(0, sys.argv[1]); '
                               'import test_m4measure_tui_round as t; getattr(t, sys.argv[3])(sys.argv[2])',
                               str(Path(__file__).parent), table, body],
                              capture_output=True, text=True, timeout=300)
        self.assertEqual(done.returncode, 0, done.stderr[-2000:])
        return [json.loads(line) for line in done.stdout.splitlines()]

    def lived(self, got, stopped=True):
        """What holds in every cell: the injection came, all was stopped before a word was said, one record was written, the
        phase's own files too, and the handler is the phase's again, which each later signal cuts for the first one's reason."""
        self.assertEqual((got['records'], got['private'], got['restored']), (1, True, True))
        self.assertEqual([s[:2] for s in got['stops']], [['run', 0], ['host', 0]] if stopped else [])
        self.assertEqual(got['acted'], [got['act']])
        self.assertEqual(got['log'], 'BrokenPipeError' if got['act'] == 'log' else None)
        # Every step of the end came to its end, in the order, but the one that was broken; what was still to be taken of the
        # sampler's files is in the evidence (S2C2-R-306).
        broken = got['at'] if got['act'] in ('an exception', 'Late') else None
        self.assertEqual(got['steps'], [s for s in STEPS if s != broken] if stopped else None)
        self.assertEqual(got['ticks'], 'the ticks\n' if stopped and broken != 'files' else None)

    def test_s2c_no_step_of_the_end_keeps_another_from_running_or_leaves_a_success(self):
        cells = self.lives('steps')
        self.assertEqual([(c['at'], c['act']) for c in cells], [
            (step, act) for step in STEPS for act in ('an exception', 'Late', *SIGNALS, 'log')] + [
                ('publish', act) for act in (*SIGNALS, 'log')])
        for got in cells:
            with self.subTest(at=got['at'], act=got['act']):
                self.lived(got)
                states = {status for status, _ in got['clauses'].values()}
                broken = got['at'] if got['act'] in ('an exception', 'Late') else None
                self.assertEqual(got['ran'], [s for s in ('slice', 'diagnostics', 'proofs') if s != broken], 'a step was skipped')
                if broken:
                    kind = 'RuntimeError' if got['act'] == 'an exception' else 'Late'
                    self.assertEqual(got['failures'][0], f'CLEANUP_ERROR: {got["at"]}: {kind}')
                    self.assertEqual(got['failures'][-1], 'END_NOT_PROVEN')
                    self.assertEqual((got['code'], got['raised'], states), (1, None, {'FAIL'}))
                    continue
                # A signal, two of them here, waits for the record and is then given once, the first one; no log is a verdict.
                sent = got['act'] in SIGNALS
                self.assertEqual((got['raised'], got['given'], got['code']),
                                 (got['act'], [got['act']], None) if sent else (None, [], 0))
                self.assertEqual((got['failures'], states), ([], {'PASS'}))
                if got['at'] == 'ledger':
                    self.assertEqual(got['done'], [0], 'a child of the end inherits a mask')

    def test_s2c_every_end_of_the_session_is_stopped_recorded_and_no_success(self):
        cells = self.lives('ends')
        ends, writes = cells[:2 * len(ENDS)], cells[2 * len(ENDS):]
        self.assertEqual([(c['end'], c['act']) for c in ends], [(end, act) for end in ENDS for act in (None, 'log')])
        self.assertEqual([(c['end'], c['at'], c['act']) for c in writes], [
            (end, at, act) for end in ('well', 'SIGINT', 'a step') for at in WRITES for act in SIGNALS])
        for got in writes:
            # S2C2-R-304: two more while measure.run writes its own records after the round. They wait too, each file is
            # there, and the first signal of all is the one that is raised: once more after one that ended the session.
            with self.subTest(end=got['end'], at=got['at'], act=got['act']):
                self.lived(got)
                first = got['end'] if got['end'] in SIGNALS else got['act']
                self.assertEqual((got['failures'], got['raised']), (ENDS[got['end']], first))
                self.assertEqual(got['given'], [first] * (2 if got['end'] in SIGNALS else 1))
        for got in ends:
            with self.subTest(end=got['end'], log=got['act']):
                self.lived(got)
                self.assertEqual(got['failures'], ENDS[got['end']])
                first = got['end'].replace(',', ' ').split()[0]
                if first in SIGNALS:
                    # Raised in the session, once, and once more after the record. The phase runner gives its leader 5 s.
                    late = got['end'].endswith('before it is raised')
                    self.assertEqual((got['raised'], got['given']), (first, [first] if late else [first, first]))
                    self.assertLess(max(left for *_, left in got['stops']), 5)
                    # What was judged stays (`failures` makes it worthless); the rest is not run.
                    self.assertEqual(got['clauses'], {c: ['NOT_RUN', 'INTERRUPTED'] if c == 'rss' else ['PASS', None]
                                                      for c in JUDGED})
                else:
                    self.assertEqual((got['raised'], got['given'], got['code']), (None, [], int(got['end'] != 'well')))
                    self.assertEqual({s for s, _ in got['clauses'].values()},
                                     {'PASS'} if got['end'] == 'well' else {'FAIL', 'NOT_RUN'})
                self.assertEqual('unwound' in got['done'], 'in a finally' in got['end'] and first + ', SIG' in got['end'])
                self.assertEqual('handed over' in got['done'], 'handover' in got['end'])
                self.assertNotIn('went on', got['done'])

    def test_s2c_a_signal_as_the_session_is_left_costs_no_step_of_the_end(self):
        # S2C2-R-401, with the real sampler, a real signal and W's real timer.
        cells = self.lives('', 'edges')
        self.assertEqual([(c['late'], c['sent']) for c in cells], [(False, 1), (True, 1)])
        for got in cells:
            with self.subTest(late=got['late']):
                self.assertEqual((got['steps'], got['failures']), ([*STEPS], ['INTERRUPTED']))
                self.assertEqual((got['alive'], got['grew']), (False, 0), 'the sampler outlived the record')
                self.assertEqual((got['raised'], got['timer']), ('SIGTERM', 0))

    def test_s2c_a_second_signal_while_the_handlers_are_taken_or_go_back_does_not_displace_the_first(self):
        # S2C2-R-403, R-500, R-501, R-505.
        cells = self.lives('', 'phases_life')
        cells = [dict(got, failures=failures) for got, failures in zip(cells[:12:2], cells[1:12:2])]
        self.assertEqual([(c['way'], c['at']) for c in cells], [
            (way, at) for way in ('a round', 'refused', 'not reached') for at in ('own', 'release')])
        reasons = {'a round': [], 'refused': ['EARLIER_NOT_ENDED'], 'not reached': ['NOT_REACHED']}
        for got in cells:
            with self.subTest(got['way'], at=got['at']):
                self.assertEqual(got['sent'], ['SIGTERM', 'SIGHUP'])
                self.assertEqual((got['code'], got['raised'], got['timer']), (143, None, 0))
                self.assertIn('RELEASE_INTERRUPTED: SIGTERM', got['said'][-1])
                self.assertIsNotNone(got['failures'], 'the round has no record')
                # Taken: nothing began, and the record says so. Given back: the round is what it was.
                self.assertEqual([f.partition(':')[0] for f in got['failures']], ['NOT_REACHED'] if got['at'] == 'own' else
                                 reasons[got['way']])
                self.assertTrue(got['back'])
            with self.subTest(got['way'], at=got['at'], what='the alarm'):
                self.assertTrue(got['alarm'], 'the old alarm is not back')

    def test_s2c_the_phase_ends_for_its_first_signal_whatever_its_work_made_of_it(self):
        # S2C2-R-504: each later one cuts again, and says the name of the first.
        cells = self.lives('', 'phases_life')[12:]
        self.assertEqual(len(cells), 16)
        for got in cells:
            with self.subTest(got['what'], signals=got['signals'], last=got['last']):
                self.assertEqual((got['sent'], got['back']), (got['signals'][:1 if got['what'] == 'unwinding' and got['last'] !=
                                                                               'NoneType' else None], True))
                if got['signals']:
                    first = got['signals'][0]
                    self.assertEqual((got['code'], got['raised']), (128 + SIGNALS[first], None))
                    self.assertEqual(got['said'][-1], f'RELEASE_INTERRUPTED: {first}; registered objects go to teardown')
                    self.assertEqual(got['said'][:2] if got['what'] == 'caught' else [first] * 2, [first] * 2)
                else:
                    self.assertEqual((got['code'], got['raised']), {
                        'NoneType': (0, None), 'OSError': (1, None), 'RuntimeError': (None, 'RuntimeError'),
                        'Interrupted': (129, None)}[got['last']])

    def test_s2c_a_round_that_did_not_start_still_leaves_its_one_record(self):
        cells = self.lives('without')
        self.assertEqual(len(cells), 8)
        for got in cells:
            with self.subTest(end=got['end'], act=got['act']):
                self.lived(got, stopped=False)
                # Without a log the earlier path's own line raises, as before: the record is there all the same.
                self.assertEqual((got['raised'], got['given']), (got['act'], [got['act']]) if got['act'] in SIGNALS else (
                    'BrokenPipeError' if got['end'] == 'not reached' else None, []))
                reason = 'EARLIER_NOT_ENDED' if got['end'] == 'refused' else 'NOT_REACHED'
                self.assertEqual([f.partition(':')[0] for f in got['failures']], [reason])
                self.assertEqual({tuple(c) for c in got['clauses'].values()}, {('NOT_RUN', reason)})

    def test_s2c_a_torn_diagnostic_is_a_named_fact(self):
        def session(this, ledger):
            ledger.register('host', 'h', stop=lambda: dict(ok=True), ended=lambda: True)
            self.chain.agent.mkdir(parents=True)
            (self.chain.agent / 't10-load.jsonl').write_text('{"ident":')
        ev = self.evidence()
        code, record = self.measured(ev, session, complete=True)
        self.assertEqual((code, record['failures']), (0, []))
        self.assertEqual(json.loads((ev / 'm4/tui-block/session.json').read_text())['load_runs'],
                         dict(unreadable='JSONDecodeError'))

    def test_s2c_no_clause_passes_when_a_resource_of_the_round_is_not_read_back_ended(self):
        for why, ended in (('alive', lambda: False), ('unknown', lambda: None), ('unreadable', lambda: 1 / 0)):
            with self.subTest(why):
                def session(this, ledger):
                    this.clauses.update({c: dict(status='PASS') for c in JUDGED})
                    this.clauses['rss'] = dict(status='FAIL', reason='RSS_LIMIT')
                    ledger.register('host', 'the host', stop=lambda: dict(ok=True), ended=ended)
                ev = self.evidence()
                code, record = self.measured(ev, session)
                self.assertEqual(code, 1)
                self.assertEqual(record['clauses']['input'], dict(status='FAIL', reason='RESOURCES_NOT_ENDED'))
                self.assertEqual(record['clauses']['rss'], dict(status='FAIL', reason='RSS_LIMIT'))
                self.assertIn('the host', record['failures'][0])
        # A round that registered nothing proved nothing.
        code, record = self.measured(self.evidence(), lambda this, _l: this.clauses.update(
            {c: dict(status='PASS') for c in JUDGED}))
        self.assertEqual((code, self.reasons(record)), (1, ('FAIL', 'RESOURCES_NOT_ENDED')))

    def test_s2c_no_clause_passes_unless_the_slice_is_empty_after_the_ledger_closed(self):
        def replaced():
            self.slice.rename(self.slice.with_name('old'))
            self.slice.mkdir()
            self.populated(False)

        def removed():
            (self.slice / 'cgroup.events').unlink()
            self.slice.rmdir()
        for why, change, after in (('a process', lambda: self.populated(True), 'populated'),
                                   ('another slice', replaced, 'unknown'), ('removed', removed, 'empty')):
            with self.subTest(why), self.budget(1, 0.4):
                def session(this, ledger):
                    this.clauses.update({c: dict(status='PASS') for c in JUDGED})
                    ledger.register('host', 'h', stop=lambda: dict(ok=change() is None), ended=lambda: True)
                    time.sleep(this.end.remaining(floor=0.2) - 0.2)      # the end has less than a step's turn left
                ev = self.evidence()
                code, record = self.measured(ev, session, complete=after == 'empty')
                said = json.loads((ev / 'm4/tui-block/session.json').read_text())
                self.assertEqual(said['slice'], dict(before='empty', after=after))
                self.assertEqual([r['ended'] for r in said['resources']], [True])
                if after == 'empty':
                    self.assertEqual((code, self.reasons(record), record['failures']), (0, ('PASS', None), []))
                else:
                    self.assertEqual((code, self.reasons(record)), (1, ('FAIL', 'RESOURCES_NOT_ENDED')))
                    self.assertIn(after, record['failures'][0])
                self.slice.mkdir(exist_ok=True)
                self.populated(False)

    def test_s2c_a_run_or_a_host_whose_stop_went_wrong_fails_the_round_whatever_its_end(self):
        good, bad = lambda: dict(ok=True, errors=0), lambda: dict(ok=False, errors=1)  # noqa: E731
        for (kind, reason), (why, first, again, ok) in itertools.product((('run', 'CANCEL_ERRORS'), ('host', 'HOST_STOP')), (
                ('well', good, None, True), ('errors', bad, None, False), ('raised', lambda: 1 / 0, None, False),
                ('unknown', lambda: dict(ok=None), None, False), ('no answer', lambda: None, None, False), ('twice well', good, good, True),
                # Its creator ended late, so the ledger stopped it again (S2C2-R-204).
                ('errors at the second stop', good, bad, False), ('the second stop raised', good, lambda: 1 / 0, False),
                ('errors at the first of two', bad, good, False))):
            with self.subTest(why, kind=kind):
                stops, asked = iter([first, again]), []

                def session(this, ledger):
                    this.clauses.update({c: dict(status='PASS') for c in JUDGED})
                    made = ledger.register(kind, 'Run L', stop=lambda: next(stops)(), ended=lambda: True)
                    if again is not None:
                        ledger.register('unit', 'the client', stop=lambda: dict(ok=True), stop_s=0.05, creates=(made,),
                                        ended=lambda: asked.append(1) or len(asked) > 2)
                ev = self.evidence()
                code, record = self.measured(ev, session, complete=ok)
                self.assertEqual((code, self.reasons(record)), (0, ('PASS', None)) if ok else (1, ('FAIL', reason)))
                self.assertEqual(record['failures'], [] if ok else [reason, 'END_NOT_PROVEN'])
                rows = json.loads((ev / 'm4/tui-block/session.json').read_text())['resources']
                self.assertEqual({'restop', 'restop_error'} & rows[0].keys() != set(), again is not None)

    def test_s2c_a_host_whose_stop_did_not_say_that_it_ended_fails_the_round(self):
        # S2C2-R-402, with a real host process that really ends: one read of /proc fails, in the stop's own answer or in the
        # reading after it. A later good reading does not take the first one back. Each asks twice: setup.Chain, then this chain.
        import lifecycle
        for why, unread, host_ended, ok, ended, failures in (
                ('whole', (), True, True, True, []), ('the stop', (1,), None, False, True, ['HOST_STOP']),
                ('the reading', (3,), True, True, None, ['RESOURCES_NOT_ENDED']),
                ('both', (1, 3), None, False, None, ['RESOURCES_NOT_ENDED', 'HOST_STOP'])):
            with self.subTest(why):
                ev, reads = self.evidence(), []
                priv, project = FakePrivate(self, FakeHost(self)), self.clone_of(ev) / 'project'
                (project / '.hoh').mkdir(parents=True, exist_ok=True)

                def session(this, ledger):
                    chain = self.chain
                    chain.p, chain.search_path = priv, lambda: '/usr/bin:/bin'
                    with mock.patch.object(lifecycle, 'CGROUP_ROOT', Path('/sys/fs/cgroup')), \
                            mock.patch.object(chain, 'start_events'):
                        chain.start_host()
                    reads.append(chain.host['pid'])
                    this.clauses.update({c: dict(status='PASS') for c in JUDGED})

                def stat(pid):
                    if reads and pid == reads[0] and priv.host_pid is None:
                        reads.append(pid)
                        return OSError(5, 'stat') if len(reads) - 2 in unread else None
                    return None
                with stat_of(stat):
                    code, record = self.measured(ev, session, complete=not failures)
                [row] = json.loads((ev / 'm4/tui-block/session.json').read_text())['resources']
                self.assertEqual((row['kind'], row['stop']['host_ended'], row['stop']['ok'], row['ended']),
                                 ('host', host_ended, ok, ended))
                self.assertEqual([f.partition(':')[0] for f in record['failures']], failures + ['END_NOT_PROVEN'] * bool(failures))
                self.assertEqual((code, self.reasons(record)), (1, ('FAIL', failures[0])) if failures else (0, ('PASS', None)))

    def test_s2c_a_sample_file_that_is_there_and_not_read_is_named(self):
        # S2C2-R-450: none is null and no failure of its own (the clause refuses it); one that is there says which.
        for at in ('the session', 'the end'):
            for why, make, unread in (('none', lambda _f: None, False), ('a directory', Path.mkdir, True),
                                      ('no right to it', lambda f: (f.write_bytes(b'x'), f.chmod(0)), True)):
                with self.subTest(why, at=at):
                    ev = self.evidence()
                    ticks, facts = ev / 'rss-ticks.jsonl', ev / 'rss-facts.json'
                    make(ticks)
                    facts.write_bytes(b'the facts\n')

                    def session(this, ledger):
                        this.files.update({f.name: f for f in (ticks, facts)})
                        ledger.register('host', 'h', stop=lambda: dict(ok=True), ended=lambda: True)
                        if at == 'the session':
                            self.round._take(this.files, this.seen)
                    code, record = self.measured(ev, session, complete=not unread)
                    self.assertEqual((code, record['failures']), (
                        1, ['SAMPLE_UNREAD: rss-ticks.jsonl']) if unread else (0, []))
                    self.assertEqual([f['path'] for f in self.sub(ev)['files']],
                                     ['m4/tui-block/session.json', 'm4/tui-block/rss-facts.json'])

    def test_s2c_the_samplers_files_are_read_once_and_published_as_they_were_judged(self):
        d = self.root / 'rss'
        d.mkdir()

        def session(this, ledger):
            ledger.register('host', 'h', stop=lambda: dict(ok=True), ended=lambda: True)
            this.files.update({n: d / n for n in ('rss-ticks.jsonl', 'rss-facts.json')})
            (d / 'rss-ticks.jsonl').write_bytes(b'ticks\n')
            self.round._take(this.files, this.seen)
            (d / 'rss-ticks.jsonl').write_bytes(b'other ticks\n')
            (d / 'rss-facts.json').write_bytes(b'late\n')       # there was none when they were read
        ev = self.evidence()
        self.measured(ev, session)
        self.assertEqual((ev / 'm4/tui-block/rss-ticks.jsonl').read_bytes(), b'ticks\n')
        self.assertEqual([f['path'] for f in self.sub(ev)['files']],
                         ['m4/tui-block/session.json', 'm4/tui-block/rss-ticks.jsonl'])
        self.assertEqual(json.loads((ev / 'm4/tui-block/session.json').read_text())['rss_files'],
                         {'rss-ticks.jsonl': hashlib.sha256(b'ticks\n').hexdigest()})

    def test_s2c_the_record_is_one_and_an_invalid_one_says_so(self):
        def session(this, ledger):
            ledger.register('host', 'h', stop=lambda: dict(ok=True), ended=lambda: True)
            this.identities['host'] = dict(pid='7')
        code, record = self.measured(self.evidence(), session, unrun='RECORD_INVALID')
        self.assertEqual((code, self.collect and record['clauses']['input']['reason']), (1, 'RECORD_INVALID'))
        self.assertIn('identities', ' '.join(record['failures']))
        # Beside the round's own failures, the standing one among them (S2C2-R-305).
        code, record = self.measured(self.evidence(), lambda this, ledger: (session(this, ledger), ledger.register(
            'run', 'Run L', stop=lambda: dict(ok=True), ended=lambda: None)), unrun='RECORD_INVALID')
        self.assertEqual((code, [f.partition(':')[0] for f in record['failures']]),
                         (1, ['RESOURCES_NOT_ENDED', 'END_NOT_PROVEN', 'identities']))
        # A record that cannot be written is said in the phase's log and fails the phase; no other file takes its place.
        ev = self.evidence()
        self.bound(ev, 'tui-block/record.json', dict(subcase='tui-block', record=dict(gate=False, mode='component'),
                                                     files=[]))
        before = (ev / 'm4/tui-block/record.json').read_bytes()
        this = self.round.Round(ev, self.said.append)
        this.publish()
        self.assertTrue(this.blocked)
        self.assertIn('RECORD_NOT_WRITTEN', self.said[-1])
        self.assertEqual((ev / 'm4/tui-block/record.json').read_bytes(), before)

    def test_s4_record_supplies_only_the_required_tui_rows(self):
        import derive
        from test_m4measure import T10_RELEASE
        for test in T10_RELEASE:
            self.assertEqual(derive.REQUIRED[test]['release'], T10_RELEASE[test])
        self.assertNotIn('detach', str(T10_RELEASE))

    def test_s4_measure_publishes_then_fails_on_each_clause_or_detach(self):
        def session(this, ledger):
            ledger.register('host', 'h', stop=lambda: dict(ok=True), ended=lambda: True)
            this.clauses = {k: dict(status='PASS') for k in JUDGED}
            this.detach = dict(status='PASS')
            if name == 'detach':
                this.detach = decision
            elif name is not None:
                this.clauses[name] = decision
        for name in (None, *JUDGED, 'detach'):
            for status in ('FAIL', 'NOT_RUN'):
                with self.subTest(name=name, status=status):
                    decision = dict(status=status, reason='CUT')
                    code, record = self.measured(self.evidence(), session, detach=decision if name == 'detach' else dict(status='PASS'))
                    self.assertEqual(record['failures'], [])
                    if name and name != 'detach':
                        self.assertEqual(record['clauses'][name], decision)
                    self.assertEqual(code, int(name is not None))

    def test_s4_only_a_verified_formal_measure_stamps_the_gate(self):
        def whole(this, ledger):
            ledger.register('host', 'h', stop=lambda: dict(ok=True), ended=lambda: True)
        with mock.patch.dict(os.environ, HOH_M4_FEASIBILITY='0'):
            self.assertEqual(self.measured(self.evidence(), whole, complete=True, gate=True)[0], 0)

    def test_s2c_only_measure_run_starts_the_round_and_a_published_record_starts_nothing(self):
        callers = {}
        for source in sorted(PKG.glob('*.py')):
            for node in ast.walk(ast.parse(source.read_text())):
                if isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute) \
                        and isinstance(node.func.value, ast.Name) and node.func.value.id == 'tui_round':
                    callers.setdefault(source.name, []).append(node.func.attr)
        self.assertEqual(callers, {'measure.py': ['Round']})
        # The real publications of a phase, refused, failed or passed, and of one never executed: no session begins.
        import phases
        with mock.patch.object(self.round.Round, 'run', side_effect=AssertionError('a round began')) as began, \
                mock.patch.object(self.round, '_session', side_effect=AssertionError('a session began')) as session:
            for status in ('PASS', 'FAIL', 'SKIPPED'):
                ev = self.evidence()
                phases._publish_phase(ev / 'm4/phases', dict(phase='measure', status=status), self.said.append)
            with mock.patch.dict(os.environ, HOH_EVIDENCE_DIR=str(self.evidence())):
                phases.not_executed('measure', 'PHASE_NOT_EXECUTED')
            this = self.round.Round(self.evidence(), self.said.append)
            this.publish()
        self.assertEqual((began.call_count, session.call_count), (0, 0))


class T10S2CBarriers(unittest.TestCase):
    """The driver's two kinds of question, answered from the event stream and the API: its bursts and its idle hold. The two
    burst tests that C1 had of the component's own copy are here: the component runs this one."""

    def setUp(self):
        import tui_round
        self.round = tui_round
        self.d = Path(tempfile.mkdtemp(prefix='m4t10c2-'))
        self.addCleanup(subprocess.run, ['rm', '-rf', '--', str(self.d)], check=True, timeout=60)
        self.done = self.d / 'driver.exit'
        (self.d / 'burst-80x24.json').write_text('{"size": "80x24", "events": 120, "rate": 40}')
        (self.d / 'hold-180x40-1.json').write_text('{"id": "t10-idle", "hold_ms": 0}')

    def burst(self, counts, end=60):
        """`burst` over a chain whose stream shows these counts, one a look (the last one from then on): what it asked, what
        it wrote with the count seen by then, its row."""
        shown = iter(counts)
        now, asked, wrote = [5], [], []
        chain = types.SimpleNamespace(end=Deadline.after(end), loaded=lambda: 5)

        def loaded():
            now[0] = next(shown, now[0] - 5) + 5        # five events of the appender came before the load
            return now[0]
        original = self.round.proc.write_json

        def write_json(path, value):
            wrote.append((Path(path).name, value, now[0] - 5))
            original(path, value)
        seen = dict(bursts=[])

        def ask(n, load):
            asked.append((n, load))
            chain.loaded = loaded
        chain.ask_burst = ask
        with mock.patch.object(self.round.proc, 'write_json', write_json):
            self.round.burst(chain, self.d, '80x24', 1, self.done, seen)
        self.assertEqual(asked, [(1, dict(size='80x24', events=120, rate=40))])
        return wrote, seen['bursts'][0]

    def test_s2c_a_burst_is_signalled_from_its_third_event_on_and_after_its_last(self):
        wrote, row = self.burst([0, 1, 2, 2, 3, 60, 119, 119, 120])
        # The first two may come before a pause of the agent's start (S2C1-R4); no signal carries a time (S2C1-R-101).
        self.assertEqual(wrote, [('burst-80x24.on', dict(size='80x24'), 3), ('burst-80x24.off', dict(size='80x24'), 120)])
        self.assertEqual((row['size'], row['events']), ('80x24', 120))
        self.assertLess(row['first_mono_ns'], row['last_mono_ns'])

    def test_s2c_a_burst_that_is_whole_at_the_first_look_ends(self):
        wrote, _ = self.burst([120])
        self.assertEqual([w[0] for w in wrote], ['burst-80x24.on', 'burst-80x24.off'])

    def test_s2c_a_burst_that_does_not_come_whole_says_so_unless_the_driver_ended(self):
        with self.assertRaises(setup.StepFailed) as refused:
            self.burst([0], end=0)
        self.assertEqual(refused.exception.step, 'burst')
        with self.assertRaises(setup.StepFailed):
            self.burst([0, 3, 119], end=0.1)
        self.assertFalse((self.d / 'burst-80x24.off').exists())
        self.done.write_text('1')                    # the driver ended first: its own exit says why
        wrote, row = self.burst([0, 1])
        self.assertEqual((wrote, row['last_mono_ns']), ([], None))

    def test_s2c_a_burst_the_plan_does_not_have_is_refused(self):
        for load in (dict(size='180x40', events=120, rate=40), dict(size='80x24', events=True, rate=40),
                     dict(size='80x24', events=120, rate=80), dict(size='80x24', events=2, rate=40)):
            with self.subTest(load=load), self.assertRaises(setup.StepFailed):
                (self.d / 'burst-80x24.json').write_text(json.dumps(load))
                self.burst([120])

    def test_s2c_the_idle_window_lies_between_a_ready_index_read_and_a_second_one(self):
        order, row = self.idle_of([])
        self.assertEqual(order, ['end', 'index', 'index'])
        times = [row['bursts_ended_mono_ns'], row['load']['ended_mono_ns'], row['before']['start_mono_ns'], row['before']['end_mono_ns'],
                 row['start_mono_ns'], row['end_mono_ns'], row['after']['start_mono_ns'], row['after']['end_mono_ns']]
        self.assertEqual(times, sorted(times))
        self.assertGreaterEqual(row['end_mono_ns'] - row['start_mono_ns'], 50_000_000)

    def test_s2c_the_idle_window_is_not_begun_before_the_index_is_ready(self):
        order, row = self.idle_of([dict(state='rebuilding', generation=None, indexed_through=None),
                                   dict(indexed_through=8), {}])
        self.assertEqual(order, ['end', 'index', 'index', 'index', 'index'])
        self.assertEqual((row['before']['state'], row['before']['indexed_through']), ('ready', 9))
        # An index that does not become ready in time is recorded as it was read, and the driver goes on.
        order, row = self.idle_of([dict(indexed_through=8)] * 99, end=0.3)
        self.assertEqual((row['before']['indexed_through'], row['after']['indexed_through']), (8, 8))
        self.assertEqual((row['start_mono_ns'], row['end_mono_ns']), (None, None))

    def test_s2c_a_ready_index_read_that_came_after_its_bound_opens_no_window(self):
        with mock.patch.object(self.round.tui_setup, 'INDEX_S', 0.1):
            order, row = self.idle_of([], slow=0.2)
        self.assertEqual((order, row['before']['state']), (['end', 'index', 'index'], 'ready'))
        self.assertEqual((row['start_mono_ns'], row['end_mono_ns']), (None, None))

    def idle_of(self, changes, end=60, slow=0):
        """`idle` with these reads: each differs from a ready one by its own change, and takes `slow` seconds."""
        order, changes = [], iter(changes)

        def index():
            order.append('index')
            at = time.monotonic_ns()
            time.sleep(slow)
            read = dict(state='ready', generation=1, indexed_through=9, watermark=9)
            return dict(read, start_mono_ns=at, end_mono_ns=time.monotonic_ns()) | next(changes, {})
        chain = types.SimpleNamespace(end=Deadline.after(end), index=index, end_load=lambda: order.append('end') or dict(
            attempt_id='a', state='SETTLED', ended_mono_ns=time.monotonic_ns()))
        seen = dict(idle=None, bursts=[dict(last_mono_ns=1), dict(last_mono_ns=time.monotonic_ns())])
        self.round.idle(chain, self.d, self.done, seen, 0.05)
        self.assertEqual(json.loads((self.d / 'hold-180x40-1.on').read_text()), dict(id='t10-idle'))
        return order, seen['idle']


class T10S2CAttach(unittest.TestCase):
    """What one attach reads back once its driver ended by itself: its processes and the two names of the host's socket."""

    def attached(self, name, end=lambda *_a: None, stat=lambda _pid: ProcessLookupError(3, 'stat'),
                 first=lambda pid: stat_line(pid, 111)):
        """`attach` with every start faked; the driver exits 0, then `end(socket, side)` is what it left, and `stat(pid)`
        what /proc has of its processes: the driver 2002, the proxy 2003, the TUI 2004; `first(pid)` is what it had before."""
        import tui_path, tui_round
        project = clone(self)
        d, sock = project.parent / name, project / '.hoh/host.sock'
        side, done = sock.with_name('m4px.sock'), d / 'driver.exit'
        sock.write_text('host')

        def launcher(*_a, **_kw):
            sock.rename(side)
            sock.write_text('proxy')
            return dict(exit_file=str(done))

        def popen(argv, **_kw):
            Path(argv[-2]).write_text('{}')
            side.replace(sock)
            end(sock, side)
            done.write_text('0')
            return types.SimpleNamespace(pid=2005, poll=lambda: 0, returncode=0)
        one = lambda pid: dict(pid=pid, start_time='111')  # noqa: E731
        priv = types.SimpleNamespace(exec_id='x' * 16, slice='s.slice', no_expansion=lambda: [], launcher=launcher,
                                     stop_unit=lambda _u: dict(ok=True), unit_ended=lambda _u: True)
        chain = types.SimpleNamespace(p=priv, project=project, run_id=RUN, hoh='/b/hoh', m4_measure='/b/m4', host=one(2001),
                                      end=Deadline.after(60), look=lambda: None)
        seen = {}
        with owned.Owned('test-attach') as ledger, stat_of(lambda pid: (stat if done.exists() else first)(pid)), \
                mock.patch.object(tui_path, 'ready_readback', lambda *_a, **_k: dict(
                    ready=dict(driver=one(2002)), proxy=one(2003))), \
                mock.patch.object(tui_path, 'tui_readback', lambda *_a, **_k: dict(tui=one(2004))), \
                mock.patch.object(owned.subprocess, 'Popen', popen):
            try:
                tui_round.attach(chain, d, [], ledger, seen, {})
                step = None
            except setup.StepFailed as exc:
                step = exc.step
        return step, seen

    def test_s2c_the_two_names_of_the_socket_are_as_they_were_after_the_driver(self):
        step, seen = self.attached('clean')
        self.assertEqual((step, seen['driver_exit'], seen['socket']['m4px.sock']), (None, 0, None))
        for why, end in (('the side name left', lambda sock, side: side.write_text('proxy')),
                         ('another socket', lambda sock, side: (sock.rename(sock.with_name('kept')), sock.write_text('x'))),
                         ('no socket', lambda sock, side: sock.unlink())):
            with self.subTest(why):
                step, seen = self.attached('driver', end)
                self.assertEqual(step, 'socket')
                self.assertEqual(sorted(seen['socket']), ['host.sock', 'm4px.sock'])

    def test_s2c_a_process_of_the_driver_is_gone_only_when_proc_says_so(self):
        gone, alive = ProcessLookupError(3, 'stat'), lambda pid: stat_line(pid, 111)
        for why, stat, step in (
                ('others by now', lambda pid: stat_line(pid, 112), None), ('all alive', alive, 'exit'),
                ('EACCES', lambda _p: PermissionError(13, 'stat'), 'exit'), ('EIO', lambda _p: OSError(5, 'stat'), 'exit'),
                ('a cut start time', lambda pid: stat_line(pid, 112)[:-9], 'exit'),
                # One of the three is enough (S2C2-R-210, M1).
                *((f'{one} alive', lambda pid, one=one: alive(pid) if pid == one else gone, 'exit')
                  for one in (2002, 2003, 2004))):
            with self.subTest(why):
                self.assertEqual(self.attached('driver', stat=stat)[0], step)


    def test_s2c_a_process_of_the_driver_is_known_only_when_proc_confirmed_it(self):
        # S2C2-R-301's rule at the other three: one that was never read whole would later read as gone.
        there = lambda pid: stat_line(pid, 111)  # noqa: E731
        for why, answer in (('EIO', lambda _p: OSError(5, 'stat')), ('ENOENT', lambda _p: FileNotFoundError(2, 'stat')),
                            ('a cut start time', lambda pid: there(pid)[:-9]), ('another', lambda pid: stat_line(pid, 11))):
            for one in (2002, 2003, 2004):
                with self.subTest(why, process=one):
                    step, seen = self.attached('driver', first=lambda pid, one=one, answer=answer: (
                        answer if pid == one else there)(pid))
                    self.assertEqual(step, 'confirm')
                    self.assertNotIn(one, [r['pid'] for r in seen.get('processes', [])])
                    self.assertIsNone(seen['driver_exit'])


class T10S2CHandover(unittest.TestCase):
    """The sampler from its fork until the ledger has its handle, and what a child's row says of a start that went wrong."""

    def test_s2c_the_sampler_is_the_ledgers_whenever_the_bound_ends(self):
        import deadline, tui_round
        root = Path(tempfile.mkdtemp(prefix='m4t10c2-'))
        self.addCleanup(subprocess.run, ['rm', '-rf', '--', str(root)], check=True, timeout=60)
        made, original = [], subprocess.Popen

        def popen(*args, **kw):
            made.append(original(*args, **kw))
            self.addCleanup(made[0].wait, 10)
            self.addCleanup(made[0].kill)
            time.sleep(0.5)                     # the child is there; its handle is on its way
            return made[0]
        me = dict(pid=os.getpid(), start_time='1')
        guard = deadline.Guard()
        chain = types.SimpleNamespace(host=me, end=Deadline.after(60), look=guard.look)
        ledger = owned.Owned('test-sampler')
        self.enterContext(hearing())
        guard.own()
        self.addCleanup(guard.release)
        with mock.patch.object(owned.subprocess, 'Popen', popen):
            _, raised = guard.attempt(lambda: tui_round._sample(chain, me, ledger, {}, {}, root / 'driver'), Deadline.after(0.2))
        self.assertIsInstance(raised, deadline.Late)
        [row] = ledger.close()
        self.assertEqual((row['kind'], row['started'], row['ended'], row['identity'].get('pid')),
                         ('rss-sampler', True, True, made[0].pid))
        self.assertIsNotNone(made[0].returncode, 'the ledger did not wait for its child')

    def test_s2c_a_child_whose_handle_never_came_is_not_ended(self):
        def refuses():
            raise ValueError('x')
        for why, argv, kw, ended in (
                ('it ran', ['true'], {}, True), ('no such program', ['/nowhere/x'], {}, True),
                ('a wrong argument', ['true'], dict(bufsize=0, cwd='a\0b'), True),
                ('it failed before its exec', ['true'], dict(preexec_fn=refuses), True),
                ('interrupted', None, {}, None)):
            with self.subTest(why):
                ledger = owned.Owned('test-popen')
                cut = mock.patch.object(owned.subprocess, 'Popen', side_effect=KeyboardInterrupt) if argv is None \
                    else contextlib.nullcontext()
                with cut, contextlib.suppress(OSError, ValueError, subprocess.SubprocessError, KeyboardInterrupt):
                    child = ledger.popen(argv or ['true'], **kw)
                    child.wait(10)
                self.assertEqual([r['ended'] for r in ledger.close()], [ended])


class T10S2CWindows(unittest.TestCase):
    """The clauses of the round on a derived model: its RSS windows, the search requests beside the pages, the paced
    inputs' own figures. The logs are test_m4measure_t10.py's: the first reach at 2 s, the paced inputs from 3 s and 9 s."""

    @classmethod
    def setUpClass(cls):
        import test_m4measure_t10 as t10
        import tui_judge, tui_path, tui_round
        cls.t10, cls.path, cls.judges, cls.round = t10, tui_path, tui_judge, tui_round
        MS = t10.MS

        def before(p, d):
            # The attach's getRun; two body pages and, over the second's end, a search; all long before the inputs.
            c, e = p.conn(1250 * MS), p.conn()
            p.response(p.request(c, '/v1/runs/r1', 1252 * MS), 1254 * MS, body=40, watermark=5)
            p.response(p.request(c, '/v1/artifacts/a', 1310 * MS, rng=[0, 9]), 1320 * MS, status=206, body=10)
            r = p.request(c, '/v1/artifacts/a', 1330 * MS, rng=[10, 19])
            q = p.request(e, '/v1/artifacts/a/search?q=x', 1340 * MS)
            p.response(r, 1350 * MS, status=206, body=10)
            p.response(q, 1360 * MS, body=10)
            p.response(p.request(e, '/v1/artifacts/a/search?q=y', 1370 * MS), 1380 * MS, body=10)
            p.close(c, 1390 * MS)
            p.close(e)
            d.key('reach_edge', '>', 2000 * MS)
            d.sight('workspace', 'page', 'first')
        loads = {size: t10.every_25_ms(size) for size in t10.SIZES}
        cls.model = t10.model(*t10.paced_run(loads, before=before))
        cls.last = 9000 * MS + 39 * 30 * MS           # the last paced input at the second size, answered 2 ms later

    def idle(self, **change):
        """The round's facts of a proven idle window, one second after the last answer."""
        at, second = self.last, 1_000_000_000
        read = dict(state='ready', generation=4, indexed_through=900, watermark=900)
        idle = dict(bursts_ended_mono_ns=at + second - 5, load=dict(attempt_id='a', state='SETTLED', ended_mono_ns=at + second),
                    before=dict(read, start_mono_ns=at + 2 * second, end_mono_ns=at + 2 * second + 5),
                    start_mono_ns=at + 2 * second + 6, end_mono_ns=at + 13 * second,
                    after=dict(read, start_mono_ns=at + 13 * second + 1, end_mono_ns=at + 13 * second + 7))
        for path, value in change.items():
            *parents, name = path.split('__')
            place = idle
            for parent in parents:
                place = place[parent]
            if value is KeyError:
                del place[name]
            else:
                place[name] = value
        return idle

    def test_s2c_idle_window_is_bracketed_by_two_ready_index_reads(self):
        self.assertEqual(self.model.invalid, ())
        got = self.round.rss_windows(self.model, self.idle())
        self.assertEqual(got['status'], 'PASS', got)
        # Active: from the key that led to the first reach to the last paced input's start at the second size.
        self.assertEqual(got['windows'], [
            dict(phase='active', start_mono_ns=2_000_000_000, end_mono_ns=self.last),
            dict(phase='idle', start_mono_ns=self.last + 2_000_000_006, end_mono_ns=self.last + 13_000_000_000)])
        at, second = self.last, 1_000_000_000
        for why, change, reason in (
                ('a stale generation', dict(after__generation=5), 'INDEX_REBUILT'),
                ('indexed below its watermark', dict(before__indexed_through=899), 'INDEX_NOT_READY'),
                ('events not indexed at the end', dict(after__watermark=901), 'INDEX_NOT_READY'),
                ('rebuilding, with nulls', dict(before__state='rebuilding', before__generation=None,
                                                before__indexed_through=None), 'INDEX_NOT_READY'),
                ('the first read inside the window', dict(before__end_mono_ns=at + 2 * second + 7), 'IDLE_NOT_BRACKETED'),
                ('the second read inside the window', dict(after__start_mono_ns=at + 13 * second - 1), 'IDLE_NOT_BRACKETED'),
                ('the load ended after the first read', dict(load__ended_mono_ns=at + 2 * second + 1), 'IDLE_NOT_BRACKETED'),
                ('the load ended before its last burst', dict(bursts_ended_mono_ns=at + second + 1), 'IDLE_NOT_BRACKETED'),
                ('a lower watermark', dict(after__watermark=1), 'INDEX_REGRESSED'),
                ('a lower index', dict(before__indexed_through=901), 'INDEX_REGRESSED'),
                ('a window that did not open', dict(start_mono_ns=None, end_mono_ns=None), 'IDLE_NOT_OPENED'),
                ('no window after a read that was not ready', dict(
                    before__indexed_through=1, start_mono_ns=None, end_mono_ns=None), 'INDEX_NOT_READY'),
                ('the load alive', dict(load__state=None, load__ended_mono_ns=None), 'LOAD_ALIVE'),
                ('the load running', dict(load__state='RUNNING'), 'LOAD_ALIVE'),
                ('an input at its start', dict(bursts_ended_mono_ns=at - 10, load__ended_mono_ns=at - 9, before__start_mono_ns=at - 8,
                                               before__end_mono_ns=at - 7, start_mono_ns=at + 2_000_000), 'INPUT_IN_IDLE')):
            with self.subTest(why):
                got = self.round.rss_windows(self.model, self.idle(**change))
                self.assertEqual((got['status'], got.get('reason')), ('NOT_RUN', reason), got)
                clause = self.round.rss_clause(self.model, dict(idle=self.idle(**change)), None)
                self.assertEqual((clause['status'], clause['reason']), ('NOT_RUN', reason))

    def test_s2c_events_in_the_idle_window_are_counted_by_when_they_can_have_been_written(self):
        # E7: an event's write lies after `since` and at or before `by`; when it was logged says nothing (S2C2-R-110).
        start, end = self.idle()['start_mono_ns'], self.idle()['end_mono_ns']
        for since, by, at, want in (
                (start, start + 1, start + 2, (1, 1)), (end - 1, end, end + 9, (1, 1)), (start - 1, start + 1, start + 2, (0, 1)),
                (end - 1, end + 1, end + 1, (0, 1)),
                (start - 1, start, start + 1, (0, 1)), (start - 9, end + 9, end + 9, (0, 1)), (start - 9, start - 1, start + 5, (0, 0)),
                (end, end + 1, end + 1, (0, 0))):
            with self.subTest(since=since - start, by=by - start):
                event = types.SimpleNamespace(since=since, by=by, at=at)
                model = mock.Mock(wraps=self.model, events=(event,), invalid=(), **{
                    k: getattr(self.model, k) for k in ('sights', 'paced', 'samples', 'attach')})
                with mock.patch.object(self.path, '_why', lambda _m: None):
                    got = self.round.rss_windows(model, self.idle())
                self.assertEqual(got['events_in_idle'], dict(zip(('surely', 'possibly'), want)), got)

    def test_s2c_a_missing_or_mistyped_window_fact_fails_and_is_named(self):
        for path in ('load', 'load__attempt_id', 'load__state', 'load__ended_mono_ns', 'bursts_ended_mono_ns', 'start_mono_ns',
                     'end_mono_ns', 'before', 'after',
                     *(f'{read}__{k}' for read in ('before', 'after') for k in (
                         'start_mono_ns', 'end_mono_ns', 'state', 'generation', 'indexed_through', 'watermark'))):
            for value in (KeyError, True, 1.5, [7], -1):
                with self.subTest(path=path, value=value):
                    got = self.round.rss_windows(self.model, self.idle(**{path: value}))
                    self.assertEqual((got['status'], got['reason']), ('FAIL', 'OBSERVATION_INVALID'), got)
                    self.assertTrue(('idle.' + path.replace('__', '.')).startswith(got['error'].removesuffix('.attempt_id'))
                                    or got['error'].startswith('idle.' + path.replace('__', '.')), got)
        for idle in (None, [], 'idle'):
            self.assertEqual(self.round.rss_windows(self.model, idle)['reason'], 'OBSERVATION_INVALID')
        refused = self.path.Model(self.path._SEAL, invalid=('x',))
        self.assertEqual(self.round.rss_windows(refused, self.idle())['reason'], 'OBSERVATION_INVALID')

    @staticmethod
    def files(rows, clock, host=9, tui=7, **change):
        """The two files a sampler that took these rows leaves, its facts changed so."""
        import rss_poll
        made = rss_poll.Sampler(host, tui)
        made.ended_by = 'stop'
        for row in rows or ():
            made.t0 = row['t_mono_ns'] - row['slot'] * 100_000_000 if made.t0 is None else made.t0
            made.take(row)
            made.wrote(rss_poll.line(row))
        return {'rss-ticks.jsonl': None if rows is None else b''.join(map(rss_poll.line, rows)),
                'rss-facts.json': rss_poll.line(made.facts(clock) | change)}

    def test_s2c_the_samplers_files_count_only_whole_and_as_its_own_accounting_has_them(self):
        import rss_poll
        clock, now, emitted = dict(boot_id='b', time_ns='t'), [1_000], []

        def slept(seconds):
            now[0] += round(seconds * 1e9) + 7
        made = rss_poll.Sampler(9, 7, clock=lambda: now[0], sleep=slept)

        def read(pid, _root):
            now[0] += 250_000_000 if made.ticks == 4 else 1_000      # one read that takes two and a half slots
            return dict(pid=pid, start_time=pid + 1, vm_rss_kib=60_000) if pid == 9 or made.ticks < 8 \
                else dict(pid=pid, start_time=None, vm_rss_kib=None, gone='absent')
        with mock.patch.object(rss_poll, 'read', read):
            made.run(lambda row: emitted.append(row) or made.wrote(rss_poll.line(row)), lambda: made.ticks == 10)
        made.ended_by = 'stop'
        facts = made.facts(clock)
        self.assertGreater(facts['skipped_slots'], 0)
        good = {'rss-ticks.jsonl': b''.join(json.dumps(r, sort_keys=True).encode() + b'\n' for r in emitted),
                'rss-facts.json': (json.dumps(facts, sort_keys=True) + '\n').encode()}
        ours = dict(pid=9, start_time=10), dict(pid=7, start_time=8)
        self.assertEqual(self.round._sampled(good, *ours), (emitted, json.loads(json.dumps(facts))))
        lines = good['rss-ticks.jsonl'].splitlines(keepends=True)

        def ticks(*rows):
            return {'rss-ticks.jsonl': b''.join(rows)}

        def said(**change):
            return {'rss-facts.json': (json.dumps(facts | change, sort_keys=True) + '\n').encode()}
        again = json.loads(lines[3]) | dict(slot=json.loads(lines[2])['slot'])

        def rewritten(change, *skip):
            """Rows changed so, and the facts that a sampler that wrote these very bytes would have."""
            rows = [json.loads(line) for line in lines[len(skip):]]
            change(rows)
            return self.files(rows, clock)

        def bound_to(ticks):
            return {'rss-ticks.jsonl': ticks, 'rss-facts.json': rss_poll.line(facts | dict(
                ticks_bytes=len(ticks), ticks_sha256=hashlib.sha256(ticks).hexdigest()))}
        self.assertIsNotNone(self.round._sampled(rewritten(lambda _rows: None), *ours))
        for why, change in (
                ('a tick removed', ticks(*lines[:3], *lines[4:])), ('the first one removed', ticks(*lines[1:])),
                ('the last one removed', ticks(*lines[:-1])), ('a half line', ticks(*lines[:-1], lines[-1][:-9])),
                ('no last line end', ticks(*lines[:-1], lines[-1][:-1])), ('no tick', ticks()),
                ('a slot twice', ticks(*lines[:3], json.dumps(again).encode() + b'\n', *lines[4:])),
                ('two ticks in the wrong order', ticks(*lines[:2], lines[3], lines[2], *lines[4:])),
                ('no file of ticks', {'rss-ticks.jsonl': None}), ('no facts', {'rss-facts.json': None}),
                ('another count', said(ticks=9)), ('another gap', said(largest_gap_ns=100_000_000)),
                ('no skipped slot', said(skipped_slots=0)), ('another first tick', said(first_ns=1)),
                ('another last tick', said(last_ns=1)), ('an error', said(error_count=1)), ('true for one', said(ticks=True)),
                ('nobody gone', said(roles={r: dict(v, gone=dict(ticks=0, first_ns=None, last_ns=None))
                                            for r, v in facts['roles'].items()})),
                ('its starter ended', said(ended_by='starter ended')), ('not its own', {'rss-facts.json': b'[]\n'}),
                # One digit less in one value, and nothing else (S2C2-R-200).
                ('a digit less', ticks(*lines[:5], lines[5].replace(b'60000', b'6000', 1), *lines[6:])),
                ('another digest', said(ticks_sha256='0' * 64)), ('another length', said(ticks_bytes=1)),
                ('no digest', {'rss-facts.json': rss_poll.line({k: v for k, v in facts.items() if k != 'ticks_sha256'})}),
                # Bytes that are the facts' own, and not as the sampler writes them.
                ('a key twice', bound_to(good['rss-ticks.jsonl'].replace(b'{"host"', b'{"slot": 0, "host"', 1))),
                ('reformatted', bound_to(good['rss-ticks.jsonl'].replace(b': ', b':'))),
                ('two lines in one', bound_to(good['rss-ticks.jsonl'].replace(b'\n', b'\r\n'))),
                # Whole and in agreement, but from the second slot on (S2C2-R-210, M2).
                ('no slot 0', rewritten(lambda _rows: None, 'the first')),
                # Of another process: one of the rows' pids, one of the facts'.
                *((f'a row of another {role}', rewritten(lambda rows, role=role: rows[-1][role].update(pid=5)))
                  for role in rss_poll.ROLES)):
            with self.subTest(why):
                self.assertIsNone(self.round._sampled(good | change, *ours))
        self.assertIsNone(self.round._sampled({}, *ours))
        for why, host, tui in (('another host', dict(pid=5), ours[1]), ('another TUI', ours[0], dict(pid=5)),
                               ('no host', None, ours[1]), ('the two exchanged', *ours[::-1])):
            with self.subTest(why):
                self.assertIsNone(self.round._sampled(good, host, tui))

    def sampled(self, rows, clock):
        """The two files of rss_poll.main when its ticks read these rows."""
        import rss_poll

        def run(made, emit, _stopped, _ready):
            made.t0 = rows[0]['t_mono_ns']
            for row in rows:
                made.take(row)
                emit(row)
        root = Path(tempfile.mkdtemp(prefix='m4t10c2-'))
        self.addCleanup(subprocess.run, ['rm', '-rf', '--', str(root)], check=True, timeout=60)
        names = ('rss-ticks.jsonl', 'rss-facts.json', 'rss-ready.json')
        with mock.patch.object(rss_poll.signal, 'signal'), mock.patch.object(rss_poll, 'die_with_starter', return_value=True), \
                mock.patch.object(rss_poll, 'clock_identity', return_value=clock), mock.patch.object(rss_poll.Sampler, 'run', run):
            self.assertEqual(rss_poll.main([str(rows[0][role]['pid']) for role in rss_poll.ROLES]
                                           + [str(root / name) for name in names] + [str(os.getppid())]), 0)
        return {name: (root / name).read_bytes() for name in names[:2]}

    def test_s2c_rss_is_judged_on_the_drivers_clock_over_both_windows_or_not_at_all(self):
        boot = dict(zip(('boot_id', 'time_ns'), self.model.boot))
        host = dict(pid=9, start_time=11)
        seen = dict(idle=self.idle(), host=host)
        # Nine seconds of inputs are no active minute, and the clause says so.
        got = self.round.rss_clause(self.model, seen, ([], dict(clock=boot)))
        self.assertEqual((got['status'], got['reason'], got['phase']), ('FAIL', 'RSS_WINDOW', 'active'), got)
        self.assertEqual(len(got['windows']), 2)
        tui = dict(pid=self.model.tui[0], start_time=self.model.tui[1])
        minute = dict(self.round.rss_windows(self.model, seen['idle']))
        minute['windows'] = [dict(minute['windows'][0], start_mono_ns=self.last - 60_000_000_000), minute['windows'][1]]
        first, last = minute['windows'][0]['start_mono_ns'], minute['windows'][1]['end_mono_ns']

        def ticks(tui_kib=60_000):
            return [dict(t_mono_ns=t, slot=k, source='proc_status_vmrss', host=dict(host, vm_rss_kib=80_000),
                         tui=dict(tui, vm_rss_kib=tui_kib)) for k, t in enumerate(range(first, last + 1, 100_000_000))]
        with mock.patch.object(self.round, 'rss_windows', lambda *_a: minute):
            # From the sampler's own files to the clause: one digit less in one value is never a number (S2C2-R-200).
            rows = ticks()
            rows[-1]['tui']['vm_rss_kib'] = 80_001
            files = self.sampled(rows, boot)
            for why, cut, reason in (('156 MiB', b'80001', 'RSS_IDLE'), ('a digit less', b'8001', 'OBSERVATION_INVALID')):
                with self.subTest(why):
                    one = self.round.Round(Path('/nowhere'), print)
                    ticked = files['rss-ticks.jsonl'].replace(b'80001', cut)
                    one.seen, one.files = dict(seen, driver_exit=0), dict(files, **{'rss-ticks.jsonl': ticked})
                    one.judge(self.model, 'n')
                    got = one.clauses['rss']
                    self.assertEqual((got['status'], got.get('reason'), got.get('max_total_kib')),
                                     ('FAIL', reason, 160_001 if reason == 'RSS_IDLE' else None), got)

            def judged(ticks=ticks(), clock=boot, seen=seen, **kw):
                files = self.files(ticks, clock, host['pid'], tui['pid'], **kw)
                return self.round.rss_clause(self.model, seen, self.round._sampled(files, seen['host'], tui))
            self.assertEqual(judged()['status'], 'PASS', judged())
            self.assertEqual(judged(ticks=ticks(80_000))['reason'], 'RSS_IDLE', '156 MiB idle')
            for why, change, reason in (
                    ('another clock', dict(clock=dict(boot, boot_id='b')), 'CLOCK_IDENTITY'),
                    ('an error', dict(errors=['x']), 'OBSERVATION_INVALID'), ('no facts', dict(errors=None),
                                                                            'OBSERVATION_INVALID'),
                    ('not stopped', dict(ended_by='starter ended'), 'OBSERVATION_INVALID'),
                    ('no ticks', dict(ticks=None), 'OBSERVATION_INVALID'), ('no tick', dict(ticks=[]), 'OBSERVATION_INVALID'),
                    ('no host', dict(seen=dict(seen, host=None)), 'OBSERVATION_INVALID'),
                    ('another host', dict(seen=dict(seen, host=dict(host, start_time=12))), 'RSS_IDENTITY')):
                with self.subTest(why):
                    got = judged(**change)
                    self.assertEqual((got['status'], got['reason']), ('FAIL', reason), got)

    def test_s2c_the_record_has_the_search_requests_and_the_paced_inputs_own_figures(self):
        search = self.round.search_facts(self.path.cache_facts(self.model))
        self.assertEqual(search, dict(requests=2, in_flight_peak=1, with_pages_in_flight_peak=2, invalid=[]))
        figures = self.judges.paced_figures((
            ('80x24', ((0, 0, 2), (30, 30, 35), (60, 61, None), (90, 90_000_000, 90_000_009))),
            ('180x40', ((5, 5, None),))))
        self.assertEqual(figures['80x24'], dict(
            inputs=4, timeouts=1, p95_ns=9, late_ns=dict(p50=0, p95=89_999_910, max=89_999_910, over_one_slot=1),
            span_ns=90_000_000, rate_hz=33.333))
        self.assertEqual(figures['180x40'], dict(
            inputs=1, timeouts=1, p95_ns=None, late_ns=dict(p50=0, p95=0, max=0, over_one_slot=0), span_ns=0,
            rate_hz=None))
        clauses = self.round.judged(self.model, dict(driver_exit=0, idle=None), None, self.t10.NONCE, None)
        # _session has three more: the windows need the independent stream and the host's log, the readers the poller's clock, the
        # slow client a load of its own.
        self.assertEqual(sorted([*clauses, 'windows', 'start_identity', 'slow']), sorted(JUDGED))
        self.assertEqual(clauses['cache']['search'], search)
        self.assertEqual(clauses['input']['pace']['status'], 'PASS')
        self.assertEqual(clauses['input']['paced']['80x24']['inputs'], 40)

    def test_s2c_the_input_clause_does_not_pass_without_its_load_nor_any_clause_after_a_failed_driver(self):
        good, bad = dict(status='PASS'), dict(status='FAIL', reason='LOAD_GAP', size='80x24')
        for pace, code, want in ((good, 0, ('PASS', None)), (bad, 0, ('FAIL', 'LOAD_GAP')),
                                 (good, 1, ('FAIL', 'DRIVER_EXIT')), (good, None, ('FAIL', 'DRIVER_EXIT')),
                                 (bad, 1, ('FAIL', 'LOAD_GAP'))):
            with self.subTest(pace=pace['status'], code=code), \
                    mock.patch.object(self.path, 'input_verdict', lambda _m: dict(good, sizes={})), \
                    mock.patch.object(self.judges, 'pace_clause', lambda _f: dict(pace)):
                got = self.round.judged(self.model, dict(driver_exit=code, idle=None), None, self.t10.NONCE,
                                        None)
                self.assertEqual((got['input']['status'], got['input'].get('reason')), want)
                self.assertTrue(code == 0 or all(c['status'] != 'PASS' for c in got.values()), got)


if __name__ == '__main__':
    unittest.main()

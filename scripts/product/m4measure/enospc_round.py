"""Record the ENOSPC round inside backfill. The release group owns its private manager.
Keep the clone, stop the client and host, and publish observations even on interruption.
"""
from __future__ import annotations
import contextlib
import errno
import os
import shutil
import signal
import stat
import threading
from pathlib import Path
from urllib.parse import quote

import backfill
import candidate_readback
import clone_project
import collect
import deadline
import enospc
import proc
from deadline import Deadline, now
from owned import STOP_S, Owned, all_ended

INFRA = Path(__file__).resolve().parents[3] / '.hoh-dev/test-infra.json'
CLEANUP_S = 40.0     # the cleanup's own part of the bound: the client's and the host's stops, the fillers and the record
WORK_MIN_S = 60.0    # less could not even reach the bound of the host's first ready: nothing is started
REQUEST_S = 30.0
LOG_REQUESTS = 82      # each has the host log at least 50 bytes: more than one 4 KiB block of its log
LOG_WAIT_S = 5.0
INTERRUPTS = {signal.SIGINT, signal.SIGTERM, signal.SIGHUP}
JUDGED = ('range', 'low_space', 'rotation', 'log_failure', 'reference')   # one that was not reached is `not_observed`


class Late(deadline.Late):
    """The bound of the round's work, or of its cleanup, ended: a stop it cuts is owed (owned.py, T10S3P3-R-204)."""
    code = 'ROUND_DEADLINE'


@contextlib.contextmanager
def _ends(bound: 'Deadline'):
    """Every step inside ends with `bound`, also one whose own waits are longer (another module's constants, a copy, an
    fsync): SIGALRM raises Late there, and again each second, so each later stop still gets its turn. Main thread only."""
    def late(_sig, _frame):
        raise Late(f'the bound ended ({bound!r})')
    before = signal.signal(signal.SIGALRM, late)
    try:
        try:
            signal.setitimer(signal.ITIMER_REAL, bound.remaining(floor=0.001), 1.0)
            yield
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
    finally:   # again: an alarm that hit the line above left it armed, and the next one is a second away
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, before)


@contextlib.contextmanager
def _on_time(bound):
    """A stop may catch Late. Check both ends even when the alarm did not reach us."""
    if bound.expired():
        raise Late('round deadline expired')
    with _ends(bound):
        yield
    if bound.expired():
        raise Late('round deadline expired')


def _fail(rec, code, detail) -> None:
    rec['failures'].append({'code': code, 'detail': detail})


def _tree_shas(root: Path) -> dict:
    return {str(path.relative_to(root)): enospc._sha256(path)
            for path in root.rglob('*') if not path.is_symlink() and path.is_file()}


class Round:
    """The steps in their order, each a method; every resource is a duty of `ledger` before it can exist."""

    def __init__(self, inputs, held, ledger, work, rec, kept):
        self.inputs, self.held, self.ledger, self.work, self.rec = inputs, held, ledger, work, rec
        self.kept = kept   # what the judges decide from, for the file beside the record (S4 R1)
        self.project = held.path / 'project'
        self.service = self.handle = self.host = self.host_duty = self.client_duty = None
        self.identity = None     # (pid, start time, boot id) of the round's host
        self.steps = (self.clean, held.create, self.copy, self.rebind, self.seed, self.start, self.start_runs,
                      self.range, self.low_space, self.full_disk, self.log_failure, self.recover, self.stop, self.rows,
                      self.readback)

    def _host_ended(self):
        """Fresh: the unit is inactive and the recorded process is gone. Not launched: only the client starts a host."""
        import private
        if self.handle is None:
            return True
        state = self.service.p.show(private.host_unit(self.project), 'LoadState,ActiveState,SubState')
        if not private.unit_gone(state):
            return False
        if not self.identity:
            return None
        try:
            start = proc.start_time(self.identity[0])
        except OSError as exc:
            if exc.errno in (errno.ENOENT, errno.ESRCH):
                return True
            raise  # Owned records an unreadable end as unknown
        return start != self.identity[1] if start.isdecimal() else None

    def _discard(self):
        return {name: self.held.discard(name) for name in list(self.held.files)}

    def _fillers_gone(self):
        return all(self.held.absent(name) for name in self.held.files)

    def clean(self):
        self.held.entries()

    def copy(self):
        shutil.copytree(self.inputs['source'], self.project)

    def rebind(self):
        self.rec['project_row'] = clone_project.rebind(self.inputs['helper'], self.project,
                                                       self.inputs['fixture_root'])

    def seed(self):
        self.seeded = enospc.seed_logs(self.project / '.hoh', segment=enospc.SEGMENT_BYTES)['files']
        self.trees = self._trees()
        self.registered = self._artifacts()
        self.kept.update(facts={}, trees={'seeded': self.trees}, registered={'before': self.registered})
        self.watermark = self._select('SELECT coalesce(max(seq), 0) FROM events')[0][0]

    def _trees(self):
        return {name: _tree_shas(self.project / '.hoh' / name) for name in ('attempts', 'objects')}

    def _compare(self, step):
        trees = self.kept['trees'][step] = self._trees()
        self.rec.setdefault('added', {})[step] = {
            name: sorted(trees[name].keys() - before.keys()) for name, before in self.trees.items()}
        same = {name: before.items() <= trees[name].items() for name, before in self.trees.items()}
        return trees, same

    def _select(self, sql):
        return candidate_readback.select(self.inputs['helper'], self.project / '.hoh/state.db', sql, '--readonly')

    def _artifacts(self):
        """Every registered object by its id: [sha256, path, bytes, mime]."""
        return {row[0]: row[1:] for row in self._select('SELECT artifact_id, sha256, path, bytes, mime FROM artifacts')}

    def start(self):
        import private
        from fixture import disk
        self.host_duty = self.ledger.register('host', str(self.project), stop=lambda: self.handle and self.handle.stop(),
                                              ended=self._host_ended)
        self.service = private.Backfill(disk.DISK_PARENT, f'{self.inputs["exec_id"]}-enospc', self.inputs['hoh'],
                                        [self.project])
        self.rec['private'] = self.service.records
        self.service.start()
        handle = self.handle = self.service.launch('enospc', self.project, self.inputs['run_id'])
        kid = self.ledger.child('enospc-client')
        # The ledger waits twice for an unproven creator. Leave half the cleanup for the host and record
        # even when the entire reserve is shorter than two alarm intervals.
        self.ledger.own('client', handle.client_identity, start=lambda: handle.client(kid),
                        stop_s=min(STOP_S, CLEANUP_S / 4),
                        stop=lambda: handle.client_stop(None), ended=lambda: handle.client_ended(None),
                        creates=[self.host_duty, kid.place])
        self.client_duty = self.ledger.duties[-1]
        self.rec['host_started'] = True if self.service.records['clones']['enospc']['registered'] else None
        first = backfill.wait_ready(self.project, now(), self.work.remaining(backfill.FIRST_READY_S))
        self.identity, self.host = first['identity'], first['host']
        self.rec.update(host_started=True if self.identity else self.rec['host_started'],
                        host_identity=self.identity, ready=bool(first['ready_mono']))
        if not first['ready_mono']:
            raise RuntimeError('the candidate host did not become ready')
        bad = backfill.unit_mismatch(self.identity, handle.unit(self.identity[0]), restarts=0)
        if bad:
            raise RuntimeError(f'the ready host is not its unit: {bad}')

    def _post(self, kind, step, run, revision, payload):
        """Keep each attempt before judging it. Fixed-width ids also keep a refused id out of later ids in events."""
        import scale_probe
        answers = self.rec['starts' if kind == 'StartRun' else 'answers']
        command = f's2d-{self.inputs["exec_id"]}-{kind}-{len(answers):02d}'
        request = {'schema_version': '1.0', 'command_id': command, 'idempotency_key': f'{command}-key', 'kind': kind,
                   'run_id': run, 'expected_revision': revision}
        got = scale_probe.exchange(self.host, 'POST', '/v1/commands', self.work.earliest(Deadline.after(REQUEST_S)),
                                   {**request, 'payload': payload})
        answer = {**request, 'step': step, 'status': got['status'], 'body': got['body'],
                  'late': got.get('late'), 'error': got.get('error')}
        answers.append(answer)
        if not enospc.answered(answer):
            raise enospc.FacilityError('HTTP_FAILED', command)
        if answer['status'] == 202:
            body = answer['body']
            current = scale_probe.dig(body, 'revision')
            if (type(current) is not int or current < 0
                    or body.get('command_id') != command or body.get('status') != 'ACCEPTED'
                    or (kind != 'StartRun' and (body.get('run_id') != run or current <= revision))):
                raise enospc.FacilityError('INVALID_ACK', command)
        return answer

    def start_runs(self):
        """The fixture Run is for attach only. Cancel the first new Run under low space, the second after recovery."""
        runs = []
        for _ in range(2):
            reply = self._post('StartRun', 'start_runs', None, 0,
                               {'goal': 'ENOSPC round', 'mode': 'BUILD', 'interactive': True})
            run = reply['body'].get('run_id') if reply['status'] == 202 else None
            if not isinstance(run, str) or not run or run == self.inputs['run_id'] or run in runs:
                raise enospc.FacilityError('START_RUN', reply['command_id'])
            runs.append(run)
        self.control, self.survivor = runs

    def _revision(self, run):
        import scale_probe
        got = scale_probe.exchange(self.host, 'GET', f'/v1/runs/{quote(run, safe="")}',
                                   self.work.earliest(Deadline.after(REQUEST_S)))
        body = got['body']
        revision = scale_probe.dig(body, 'revision')
        self.rec['reads'].append(scale_probe.answer('getRun', got, run_id=run, revision=revision,
                                                   state=scale_probe.dig(body, 'state')))
        if (not enospc.answered(got) or got['status'] != 200 or scale_probe.dig(body, 'run_id') != run
                or type(revision) is not int or revision < 0):
            raise enospc.FacilityError('GET_RUN', run)
        return revision

    def _send(self, kind, step, run):
        import scale_probe
        payload = {'text': 'x' * (32 << 10), 'target_role': None, 'input_kind': 'REPLY'} if kind == 'SendInput' \
            else {'reason': kind}
        for _ in range(4):   # one request and at most three retries, even if the host keeps advancing
            reply = self._post(kind, step, run, self._revision(run), payload)
            if reply['status'] != 409 or scale_probe.dig(reply['body'], 'code') != 'STALE_REVISION':
                break
        return reply

    def range(self):
        """Artifact ranges on the running host, before the disk is filled (S4 R3.7). One object's file is moved aside on
        this disposable copy and is back before the step ends."""
        import scale_probe
        began = now()
        objects = {path: name for name, (_sha, path, size, _mime) in sorted(self.registered.items())
                   if size >= 2 * enospc.RANGE_BYTES}
        if len(objects) < 2:
            raise enospc.FacilityError('RANGE_OBJECTS', f'{len(objects)} registered objects to read ranges of')
        read, gone = list(objects)[:2]
        file, aside = self.project / gone, self.held.path / 'object-aside'

        def ask(path, wanted, part, file=None):
            name, body = objects[path], (file or self.project / path).read_bytes()
            got = scale_probe.exchange(self.host, 'GET', f'/v1/artifacts/{quote(name, safe="")}',
                                       self.work.earliest(Deadline.after(REQUEST_S)), headers={'Range': f'bytes={wanted}'})
            return {**{key: got.get(key) for key in ('status', 'late', 'error', 'content_range')},
                    'code': scale_probe.dig(got['body'], 'code'), 'reason': scale_probe.dig(got['body'], 'details', 'reason'),
                    'body': got['raw'].hex() if got['status'] == 206 else None,
                    'expected': body[part].hex() or None, 'size': len(body)}
        n = enospc.RANGE_BYTES
        head = f'0-{n - 1}'
        facts = {'first': ask(read, head, slice(n)), 'last': ask(read, f'-{n}', slice(-n, None)),
                 'beyond': ask(read, f'{(self.project / read).stat().st_size}-', slice(0))}
        os.rename(file, aside)
        try:
            facts['missing'] = ask(gone, head, slice(0), aside)
        finally:
            os.rename(aside, file)
        facts['restored'] = ask(gone, head, slice(n))
        self.rec['range_s'] = round(now() - began, 3)
        self._judge('range', enospc.judge_range, facts)

    def _fill(self, name, leave=None):
        if 'fills' not in self.rec:
            self.ledger.register('filler', f'{self.held.path}/filler-*', stop=self._discard, ended=self._fillers_gone)
        seen = self.rec.setdefault('fills', {})[name] = {}
        self.held.fill(f'filler-{name}', seen, leave)
        return seen

    def low_space(self):
        self._fill('low', enospc.MIN_FREE - 1)
        self.sent = {key: self._send(kind, 'low_space', self.control) for key, kind in
                     (('send', 'SendInput'), ('pause', 'PauseRun'), ('cancel', 'CancelRun'))}

    def full_disk(self):
        import private
        self.stderr = self.service.p.runtime / private.host_unit(self.project).replace('.service', '.stderr')
        filled = self._fill('full')
        # The mark of log_failure: only what the host says once the disk is proven full counts (T10S4A-R-105).
        self.said = self.stderr.stat().st_size if filled['errno'] == errno.ENOSPC else None
        self.sent['full'] = self._send('SendInput', 'full_disk', self.survivor)
        after = {path.name: {'sha256': enospc._sha256(path), 'bytes': path.stat().st_size}
                 for path in (self.project / '.hoh').glob('host.log*')}
        if 'host.log.1' in after:
            after['host.log.1']['head_sha256'] = enospc._sha256(self.project / '.hoh/host.log.1',
                                                                self.seeded['host.log']['bytes'])
        _, same = self._compare('full')
        self._judge('rotation', enospc.judge_log_rotation, {
            'seeded': self.seeded, 'after': after, 'attempts_same': same['attempts'],
            'objects_same': same['objects'],
            'disk_full': filled['errno'] == errno.ENOSPC, 'healthz': self._healthz()})

    def _healthz(self):
        """Of the same host, not one its unit restarted."""
        import private
        alive = private.alive_as(*self.identity[:2]) and \
            backfill.healthz(self.host['port'], self.work.earliest(Deadline.after(backfill.HEALTHZ_S)))
        return 200 if alive else 0

    def _log_failed(self):
        """The host's word, since the disk was full, that its log failed: its unit's stderr is outside the full disk."""
        if self.said is None:
            return None
        said = self.stderr.read_bytes()[self.said:].decode(errors='replace').splitlines()
        return next((line for line in said if line.startswith('hoh host: diagnostic log failed')), None)

    def log_failure(self):
        """The host's own log write that fails on the full disk (S4 R3.8). Each read of an object whose file is not
        readable on this disposable copy is a line of the host's log, until the log needs a block the disk has not."""
        import scale_probe
        name, (_sha, path, _bytes, _mime) = min(self.registered.items())
        file = self.project / path
        mode = stat.S_IMODE(file.stat().st_mode)
        os.chmod(file, 0)
        try:
            for _ in range(LOG_REQUESTS):
                scale_probe.exchange(self.host, 'GET', f'/v1/artifacts/{quote(name, safe="")}',
                                     self.work.earliest(Deadline.after(REQUEST_S)))
                if self._log_failed():
                    break
        finally:
            os.chmod(file, mode)
        within = Deadline.after(LOG_WAIT_S).earliest(self.work)
        looks = []

        def seen():
            looks.append(self._log_failed())
            return looks[-1] == enospc.LOG_FAILED
        got = within.wait(seen, 0.05)   # this one observation decides: no look after it (T10S4A-R-105)
        self._judge('log_failure', enospc.judge_log_failure,
                    {'line': looks[-1], 'in_time': got.ok, 'healthz': self._healthz()})

    def recover(self):
        self._discard()
        for kind, code in (('SendInput', 'RECOVER_SEND'), ('CancelRun', 'RECOVER_CANCEL')):
            status = self._send(kind, 'recover', self.survivor)['status']
            if status != 202:
                _fail(self.rec, code, status)

    def stop(self):
        for duty in (self.client_duty, self.host_duty):
            self.ledger.end(duty)
        if self.host_duty.proof is None:
            raise enospc.FacilityError('HOST_STOP', 'the host is not proven ended: its store is not read')

    def rows(self):
        """What the stopped host's store holds of the refused and of the accepted commands (D7: read, not assumed)."""
        def named(table, column, ids):
            listed = candidate_readback.sql_ids(ids)
            return self._select(f'SELECT {column} FROM {table} WHERE {column} IN ({listed})')
        # Only the accepted recovery input may leave rows. Include every stale request, even before a successful retry.
        refused = [a['command_id'] for a in self.rec['answers'] if a['kind'] == 'SendInput'
                   and (a['step'] != 'recover' or a['status'] != 202)]
        controls = [self.sent[key]['command_id'] for key in ('pause', 'cancel')]
        about = ' OR '.join(f'instr(payload_json, {candidate_readback.sql_ids([cmd])}) > 0' for cmd in refused)
        kinds = {kind for kind, in self._select(f'SELECT DISTINCT kind FROM events WHERE seq > {self.watermark} '
                                                f'AND ({about})')}
        self.rec['rows'] = rows = {
            'commands': named('commands', 'command_id', refused),
            'inputs': named('input_queue', 'input_id', [f'{command}/input' for command in refused]),
            'event_kinds': sorted(kinds), 'controls': named('commands', 'command_id', controls)}
        self._judge('low_space', enospc.judge_low_space, {
            **{k: {field: self.sent[k][field] for field in shape} for k, shape in enospc.ANSWERS.items()},
            'command_row': bool(rows['commands']), 'input_row': bool(rows['inputs']),
            'input_accepted': 'input.accepted' in kinds, 'public_message': 'public.message' in kinds,
            'controls_persisted': len(rows['controls']) == len(controls)})

        recovery = {a['kind']: a['command_id'] for a in self.rec['answers'] if a['step'] == 'recover'}
        rows['recovery'] = named('commands', 'command_id', recovery.values())
        key = candidate_readback.sql_ids([recovery['SendInput'] + '/input'])
        inputs = rows['recovery_input'] = self._select("SELECT input_id, state, json_extract(payload_json, '$.reason') "
                                                      f'FROM input_queue WHERE input_id = {key}')
        # The round's own cancel ends the Run: the product then rejects an input that still waited, for one of these two reasons.
        swept = ('run_ended', 'commander_wake_closed')
        if len(rows['recovery']) != 2 or len(inputs) != 1 or (inputs[0][1] == 'REJECTED' and inputs[0][2] not in swept):
            _fail(self.rec, 'RECOVERY_NOT_PERSISTED', recovery)

        # A missing Run is not proof of inactivity. Inspect the attempts of both Runs, and every new process/turn
        # event on this clone (the fixture's old events precede the watermark).
        ids = candidate_readback.sql_ids([self.control, self.survivor])
        activity = self.rec['agent_activity'] = {
            'runs': self._select(f'SELECT run_id FROM runs WHERE run_id IN ({ids}) ORDER BY run_id'),
            'attempts': self._select('SELECT attempt_id, pid IS NOT NULL, process_start_id IS NOT NULL, '
                                     f'session_id IS NOT NULL FROM attempts JOIN tasks USING(task_id) WHERE run_id IN ({ids}) '
                                     'AND (pid IS NOT NULL OR process_start_id IS NOT NULL OR session_id IS NOT NULL)'),
            'events': self._select(f'SELECT kind, count(*) FROM events WHERE seq > {self.watermark} AND kind IN '
                                   "('attempt.tracking','adapter.agent_start','adapter.turn','adapter.turn_failed',"
                                   "'session.native') GROUP BY kind")}
        if (activity['runs'] != sorted([[self.control], [self.survivor]]) or activity['attempts'] or activity['events']):
            _fail(self.rec, 'AGENT_ACTIVITY', activity)

    def readback(self):
        """The registered objects of before the round are still registered as they were, and every registered one, a new
        one of the recovered host too, has its file with its bytes."""
        before, after = self.registered, self._artifacts()
        rows = {**after, **before}
        self.kept['registered']['after'] = after
        trees, same = self._compare('stopped')
        files = trees['objects']
        objects = [{'path': path, 'expected': sha, 'actual': files.get(path.removeprefix('.hoh/objects/'))}
                   for sha, path, _bytes, _mime in rows.values()]
        for item in objects:
            item['missing'] = item['actual'] is None
        self._judge('reference', enospc.judge_reference, {
            'objects': objects, 'registered': [row[1] for row in after.values()],
            'digest_same': all(after.get(name) == row for name, row in before.items()),
            'deletions': len(before.keys() - after.keys()) + sum(item['missing'] for item in objects)})

        for name, kept in same.items():
            if not kept:
                _fail(self.rec, f'{name.upper()}_CHANGED', 'stopped')

    def _judge(self, name, judge, facts):
        self.kept['facts'][name] = facts
        self.rec[name] = got = judge(facts)
        self.rec['failures'] += got['failures']


def run(evidence, inputs, bound, field, say) -> None:
    """One absolute end, with stop time reserved before even inspecting the mount."""
    from release import Interrupted
    if bound.reached():
        field.update(name='enospc', status='NOT_EXECUTED', reason='ROUND_BUDGET', record=None)
        return
    mask = signal.pthread_sigmask(signal.SIG_BLOCK, [])
    interrupted = None

    def block_interrupts():
        nonlocal interrupted
        try:
            signal.pthread_sigmask(signal.SIG_BLOCK, INTERRUPTS)
        except (Interrupted, KeyboardInterrupt) as exc:
            # Delivery can precede the syscall or its return. Keep the first interrupt and ensure the mask is set.
            interrupted = interrupted or exc
            signal.pthread_sigmask(signal.SIG_BLOCK, INTERRUPTS)

    rec = {'gate': False, 'mode': 'component', 'status': 'FAIL', 'reason': None, 'host_started': False,
           'failures': [], 'steps': [], 'starts': [], 'reads': [], 'answers': [], 'ready': False}
    kept = {}
    ledger, stack = Owned('enospc-round'), contextlib.ExitStack()
    work = Deadline(bound.end - CLEANUP_S)
    stopping = False
    try:
        if Deadline(work.end - WORK_MIN_S).expired():
            rec.update(status='NOT_EXECUTED', reason='ROUND_BUDGET', left_s=bound.remaining())
        else:
            with _on_time(work):
                held = stack.enter_context(enospc.hold(INFRA, f'round-{inputs["exec_id"]}'))
                task = Round(inputs, held, ledger, work, rec, kept)
            for step in task.steps:
                if step == task.stop:
                    block_interrupts()
                    stopping = True
                    bound = bound.earliest(Deadline.after(CLEANUP_S))
                    work = work.earliest(Deadline(bound.end - min(1, CLEANUP_S / 10)))
                with _on_time(work), candidate_readback.budget(work):
                    rec['steps'].append(step.__name__)
                    held.check()
                    step()
                if stopping and (interrupted or signal.sigpending() & INTERRUPTS):
                    break
    except Exception as exc:
        where = rec['steps'][-1] if rec['steps'] else None
        _fail(rec, getattr(exc, 'code', 'ENOSPC_STEP' if where else 'ENOSPC_ROUND'), f'{where}: {type(exc).__name__}: {exc}')
    except BaseException as exc:
        interrupted = interrupted or exc
    finally:
        block_interrupts()
        try:
            cleanup = bound.earliest(Deadline.after(CLEANUP_S))
            try:
                with stack, _on_time(Deadline(cleanup.end - min(1, cleanup.remaining() / 10))):
                    ledger.close()
            except BaseException as exc:
                if not isinstance(exc, Exception):
                    interrupted = interrupted or exc
                _fail(rec, getattr(exc, 'code', 'CLEANUP'), f'{type(exc).__name__}: {exc}')
            rec['resources'] = ledger.rows()
            if not all_ended(rec['resources']):
                _fail(rec, 'ROUND_STOP', [r['kind'] for r in rec['resources'] if r.get('ended') is not True])
            rec['not_observed'] = [name for name in JUDGED if name not in rec]
            for name in JUDGED:   # T10S4A-R-104: PASS is every clause's own status, not an empty list of failures
                got = rec.get(name) if isinstance(rec.get(name), dict) else {}
                status = got.get('status')
                if name in rec and not (isinstance(status, str) and status):   # T10S4A-R-151: it judged nothing
                    _fail(rec, 'CLAUSE_STATUS_INVALID', name)
                elif name in rec and status != 'PASS' and not got.get('failures'):
                    _fail(rec, 'CLAUSE_NOT_PASS', name)
            if rec.get('private', {}).get('clones', {}).get('enospc', {}).get('registered'):
                rec['host_started'] = True
            if interrupted or signal.sigpending() & INTERRUPTS:
                rec.update(status='FAIL', reason='ROUND_INTERRUPTED')
            elif rec['failures']:
                rec.update(status='FAIL', reason=rec['failures'][0]['code'])
            elif rec['reason'] is None:
                if rec['not_observed']:
                    rec.update(status='INCOMPLETE', reason='NOT_OBSERVED')
                else:
                    rec['status'] = 'PASS'
            _write(Path(evidence), rec, kept, field, say, cleanup)
        finally:
            try:
                signal.pthread_sigmask(signal.SIG_SETMASK, mask)
            finally:
                if interrupted:
                    raise interrupted


def _write(evidence, rec, kept, field, say, bound) -> None:
    """The one writer (D6). A record that cannot be written is said and named in the field, with what was seen."""
    path, files = evidence / 'm4/enospc/record.json', []
    inputs = path.with_name('inputs.json')
    field.update(name='enospc', status=rec['status'], reason=rec['reason'], record=None)
    try:
        with _on_time(bound):
            if kept:
                proc.write_json(inputs, kept)   # bound to this run by its digest in the record
                files.append({'path': collect.relative(evidence, inputs), 'sha256': collect.sha256_file(inputs)})
            collect.bound_json(evidence, path, {'subcase': 'enospc', 'record': rec, 'files': files})
            field['record'] = {'path': collect.relative(evidence, path), 'sha256': collect.sha256_file(path)}
    except Exception as exc:
        field.update(status='FAIL', reason='RECORD_WRITE', record=None, error=f'{type(exc).__name__}: {exc}', seen=rec)
        # Only this thread's part (proc.write_json); no directory scan and no fallback record.
        for name in (path.name, inputs.name):
            try:
                path.with_name(f'.{name}.{os.getpid()}.{threading.get_ident()}.part').unlink(missing_ok=True)
            except OSError as error:
                field['part_error'] = str(error)
        try:
            with _on_time(bound):
                say(f'warning: m4/enospc/record.json: {type(exc).__name__}: {exc}')
        except Exception as error:
            field['warning_error'] = str(error)

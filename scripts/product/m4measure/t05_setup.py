"""Build the dedicated t05-blocks release project via the product (ADR-042, Q7).

The caller owns the scope, its host duty and final cancellation, as for setup.Chain.
Only the seven-role project has these launchers. The two SSE load paths are unchanged.
"""
from datetime import datetime
from enum import Enum, unique
from functools import wraps
import hashlib
import http.client
import json
import math
from pathlib import Path
import re
import shlex
import time
from typing import LiteralString
from urllib.parse import quote

from deadline import Deadline
import setup

HERE = Path(__file__).resolve().parent / 'fixtures'
ROUND = 't05-blocks'
UTC_SECOND = r'[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z'
CHECK = """import json, os, sys
from pathlib import Path
x = sys.argv[1]
if x != sys.argv[-1] or Path('t05-work.txt').read_text() != x + '\\n' + ''.join(
        f'diff · {i:04} public text\\n' for i in range(200)) + x + '\\n':
    raise SystemExit('unexpected work file')
print(x + '\\n' + ''.join(f'test · {i:04} public text\\n' for i in range(200)) + x, end='')
results = [dict(schema_version='1.0', test_id=f'TEST-{n}-01', name='t05 fixture work', status='PASS')
           for n in (901, 902, 903)]
(Path(os.environ['HOH_EVIDENCE_DIR']) / 'test-results.jsonl').write_text(
    ''.join(json.dumps(result) + '\\n' for result in results))
"""


@unique
class Reason(Enum):
    DECISION_COUNT = 'decision.count'
    PLAN_COUNT = 'plan.count'
    PLAN_IDENTITY = 'plan.identity'
    DECISION_IDENTITY = 'decision.identity'
    DECISION_TIME = 'decision.time'
    DECISION_PAYLOAD = 'decision.payload'
    TASK_IMPORT_COUNT = 'task.import_count'
    TASK_TITLE = 'task.title'
    TASK_COUNT = 'task.count'
    TASK_PAYLOAD = 'task.payload'
    HANDOFF_COUNT = 'handoff.count'
    HANDOFF_CTO_COUNT = 'handoff.cto_count'
    HANDOFF_BINDING = 'handoff.binding'
    HANDOFF_DECISIONS = 'handoff.decisions'
    HANDOFF_PAYLOAD = 'handoff.payload'
    RECORD_MARKER_COUNT = 'record.marker_count'
    RECORD_BOUNDARIES = 'record.boundaries'
    RECORD_IDENTITY = 'record.identity'
    ARTIFACT_COUNT = 'artifact.count'
    FALLBACK = 'SETUP_STEP_FAILED'


class _PublicFailure(setup.StepFailed):
    def __init__(self, reason: Reason):
        super().__init__(reason.value, None)


def closed_reasons(operation):
    """The debug driver prints step alone. Never forward an arbitrary step, detail or exception."""
    @wraps(operation)
    def guarded(*args, **kwargs):
        try:
            return operation(*args, **kwargs)
        except _PublicFailure:
            raise
        except Exception:
            raise _PublicFailure(Reason.FALLBACK) from None
    return guarded


def check(step, cond, detail: LiteralString | int):
    # Only this module's literal diagnostics can reach stderr. Chain also raises
    # StepFailed with raw client output, event tails and other private data.
    if not cond:
        if isinstance(step, Reason):
            raise _PublicFailure(step)
        error = setup.StepFailed(step, detail)
        if isinstance(detail, str):
            error.public_detail = detail
        raise error


def digest(data):
    return hashlib.sha256(data).hexdigest()


def one(step, rows):
    rows = list(rows)
    check(step, len(rows) == 1, 'expected one matching row')
    return rows[0]


@closed_reasons
def artifact(payload, kind):
    return one(Reason.ARTIFACT_COUNT, (a for a in payload['artifacts'] if a['kind'] == kind))


def public_lines(kind, x):
    return '\n'.join([x, *[f'{kind} · {i:04} public text' for i in range(200)], x])


def pretty(value):
    # serde_json's default object order on the public JSON, independently of the TUI.
    return json.dumps(value, ensure_ascii=False, sort_keys=True, indent=2).encode()


def _utc_seconds(value):
    if not isinstance(value, str) or not re.fullmatch(UTC_SECOND, value):
        return None
    try:
        return int(datetime.fromisoformat(value).timestamp())
    except ValueError:
        return None


def _decision_diff(checks, actual, expected):
    """Only fixed labels. Never echo a runtime key, task ID or plan."""
    failed = [name for name, ok in checks.items() if not ok]
    changed = [key for key in expected if key not in actual or pretty(actual[key]) != pretty(expected[key])]
    if actual.keys() - expected.keys():
        changed.append('extra')
    return f"failed={','.join(failed)} changed={','.join(changed)}"


class Blocks(setup.Chain):
    def __init__(self, priv, hoh: Path, m4_measure: Path, *, helper: Path, ledger, debug_decision=False):
        super().__init__(priv, 'scope', hoh, m4_measure, helper, ledger=ledger)
        self.debug_decision = debug_decision
        self.base = priv.root / ROUND
        self.project, self.agent = self.base / 'p', self.base / 'agent'
        self.bin, self.fwd = self.base / 'bin', self.base / 'fwd'
        self.record.update(path=ROUND, mode='component', gate=False)
        self.seed = digest(priv.exec_id.encode('ascii'))
        self.x = 'HOH-T20-' + digest(self.seed.encode('ascii'))[:16]

    def p_client_number(self):
        return 200 + self.clients

    def _launcher(self, name, *args):
        path = self.bin / name
        path.write_text('#!/bin/sh\nexec python3 -B ' + shlex.join([str(a) for a in args]) + ' "$@"\n')
        path.chmod(0o755)

    def prepare(self):
        # before_copy walks the original absolute path with O_NOFOLLOW.
        check('project', self.project.is_absolute() and '..' not in self.project.parts, 'invalid project path')
        check('project', not any(p.is_symlink() for p in (*reversed(self.project.parents), self.project)),
              'symlink in project path')
        super().prepare()
        (self.agent / 'marker').write_text(self.x)
        self._launcher('claude', HERE / 't05_claude.py', setup.PKG / 'fixtures/claude',
                       self.agent, setup.RECORDINGS, self.m4_measure, 'load')
        (self.project / 'tests/work.py').write_text(CHECK)
        self.argv = ['python3', 'tests/work.py', self.x, *[str(i) for i in range(100)], self.x]
        entry = dict(mode='product', artifacts=['test-results.jsonl'], timeout_seconds=60, argv=self.argv)
        plan = dict(schema_version='1.0', plan_id=ROUND, checks={'m4-check': entry})
        (self.project / 'tests/check-plan.json').write_text(json.dumps(plan))
        self.git('add', 'tests')
        self.git('commit', '-qm', 't05 work check')
        self.initial = self.git('rev-parse', 'HEAD').strip()

    def _configure(self, run, bindings):
        rev = self.snapshot(run)['projection']['team_revision']
        key = f't05-team-{rev}'
        command = dict(schema_version='1.0', command_id=key, idempotency_key=key,
                       run_id=None, expected_revision=rev, kind='ConfigureTeam',
                       payload=dict(bindings=bindings, apply_at='checkpoint'))
        status, answer = self.http('POST', '/v1/commands', command)
        self.http_log.append(dict(request=command, status=status, response=answer))
        check('ConfigureTeam', status == 202, status)
        return answer

    def _await(self, what, observe):
        def read():
            check(what, not self.event_error, 'SSE lost')
            return observe()
        got = Deadline.after(80).wait(read, 0.05)
        check(what, got.ok, 'deadline')
        return got.value

    def _dispatches(self, checkpoint, *, watermark=None):
        # ADR-024 decision 1 includes runtime notices for the whole run. A supervision
        # dispatch can straddle the CTO checkpoint even though C1 is already accepted.
        run = self.load_run
        allocated = self.matching('supervisor.allocated', run)
        resolved = self.matching('runner.received', run) + self.matching('supervisor.withdrawn', run)
        if watermark is not None:
            # Replay sees only the events through the preparation snapshot.
            allocated = [e for e in allocated if e['seq'] <= watermark]
            resolved = [e for e in resolved if e['seq'] <= watermark]
        pending = {e['payload']['attempt_id'] for e in allocated if e['seq'] < checkpoint}
        pending -= {e['payload']['attempt_id'] for e in resolved if e['seq'] < checkpoint}
        resolved_later = {e['payload']['attempt_id'] for e in resolved if e['seq'] > checkpoint}
        return pending, resolved_later

    def build(self, expected: Path) -> str:
        self.prepare()
        proof = self.prove()
        wire = self.agent / 'tool.jsonl'
        self.command(['python3', '-B', HERE / 'tool20.py', '--out', wire,
                      '--seed', self.seed, '--bytes', '20971520'])
        with wire.open('rb') as stream:
            self.record['tool_input'] = dict(seed=self.seed, sha256=hashlib.file_digest(stream, 'sha256').hexdigest())
        self._launcher('codex', HERE / 't05_codex', self.agent,
                       setup.REPO / 'tests/fixtures/protocol/codex/0.174.0')
        self.initial_bindings = {
            't05reader': dict(agent='codex', prompt='builtin:reviewer'),
            'cto': dict(model=self.x + '-before')}
        self._configure(proof['draft'], self.initial_bindings)
        self.t0 = math.floor(time.time())
        run = self.cli(10, 'm4 load t05-blocks')['run_id']
        self.load_run = run
        team = self.get(f'/v1/runs/{run}/team')['items']
        bindings = {r['role']: r['agent'] for r in team}
        check('team', len(team) == 7 and bindings == {**dict.fromkeys(setup.ROLES, 'claude'), 't05reader': 'codex'},
              'unexpected bindings')
        self.old_cto = one('cto', (r for r in team if r['role'] == 'cto'))
        self.spec = proof['approved'][0]['payload']
        self._await('adoption', lambda: self.matching('spec.changed', run))
        adoption = self.matching('spec.changed', run)[0]['payload']
        check('adoption', adoption['cause'] == 'adopted'
              and adoption['spec_id'] == self.spec['spec_id']
              and adoption['spec_revision'] == self.spec['spec_revision'], 'wrong specification')
        self._await('readiness', lambda: self.matching('readiness.passed', run))
        self._await('C1', lambda: self.matching('candidate.frozen', run))
        result = one('reader', self._await('reader', lambda: self.fixture_rows('t05-result.jsonl')))
        appender = one('appender', self._await('appender', lambda: self.fixture_rows('t05-append.jsonl')))
        reader = one('reader binding', (r for r in team if r['role'] == 't05reader'))
        check('TaskResult', result['role'] == 't05reader' and result['role_epoch'] == reader['role_epoch']
              and result['run_id'] == run and result['task_id'] == run + '-tool'
              and result['status'] == 'COMPLETED', 'wrong reader receipt')
        self.reader_result = result
        attempt = result['attempt_id']
        self._await('settled', lambda: [e for e in self.matching('attempt.moved', run)
                    if e['payload']['attempt_id'] == attempt and e['payload']['to'] == 'SETTLED'])
        self._await('appender message', lambda: [e for e in self.matching('public.message', run)
                    if e['payload']['attempt_id'] == appender['attempt_id']
                    and e['payload'].get('text') == 't05 appender ready' and e['payload']['complete']])
        self.next_bindings = {'cto': dict(model='after-' + self.x)}
        self._configure(run, self.next_bindings)
        prepared = one('handoff', self._await('handoff', lambda: self.matching('handoff.prepared', run)))
        message_id = prepared['payload']['message_id']
        delivered = one('delivery', self._await('delivery', lambda: [
            e for e in self.matching('handoff.delivered', run)
            if e['payload'].get('role') == 'cto' and e['payload'].get('message_id') == message_id
            and e['payload'].get('role_epoch') == prepared['payload']['role_epoch']]))

        # CTO delivery can precede the runner's receipt or the supervisor's withdrawal.
        def dispatches_resolved():
            pending, resolved_later = self._dispatches(prepared['seq'])
            return pending <= resolved_later

        self._await(Reason.HANDOFF_PAYLOAD.value, dispatches_resolved)
        snapshot = self.snapshot(run)
        self.caught_up(10, snapshot, 'block preparation')
        self.watermark = snapshot['watermark']
        check('delivery', prepared['seq'] < delivered['seq'] <= self.watermark, 'delivery outside preparation')
        frozen = one('C1', self.matching('candidate.frozen', run))
        check('appender', appender['run_id'] == run and any(
            e['payload']['attempt_id'] == appender['attempt_id'] and e['payload']['to'] == 'RUNNING'
            for e in self.matching('attempt.moved', run)), 'appender not running')
        self.c1 = frozen['payload']['candidate_id']
        self.expected, self.records = expected, {}
        # A partial directory is never reused. Publish the manifest in self.record only after all eight reads.
        expected.mkdir(parents=True, exist_ok=False)
        self._work(frozen)
        self._checks()
        self._structured()
        self._tool(wire, attempt)
        check('block set', len({r['sha256'] for r in self.records.values()}) == 8
              and len({r['block_id'] for r in self.records.values()}) == 8, 'missing or reused body')
        self.record.update(candidate_id=self.c1, run_id=run, watermark=self.watermark, blocks=self.records,
                           appender=appender, reader=result)
        return run

    def driver_plan(self, watermark, *, openings=100):
        """Only public expectations. The driver owns all actions, coordinates, clocks and predicates."""
        check('plan', type(watermark) is int and watermark >= self.watermark
              and type(openings) is int and openings in (2, 100), 'invalid barrier or opening count')
        targets = []
        for kind in ('message', 'task', 'tool', 'diff', 'test', 'evidence', 'decision', 'handoff'):
            r = self.records[kind]
            raw = (self.expected / (kind + '.txt')).read_bytes()
            check('plan', r['exec_id'] == self.p.exec_id and r['run_id'] == self.load_run
                  and r['candidate_id'] == self.c1 and r['kind'] == kind and r['X'] == self.x
                  and r['project_id'] == self.records['message']['project_id']
                  and digest(raw) == r['sha256'] and len(raw) == r['bytes'], 'unbound block')
            def lines(data):
                return data.decode('utf-8').splitlines()
            # The head, interior and physical tail are independent of the two search contexts.
            head = lines(raw[:262144])
            suffix = raw.rfind(b'\n', 0, r['x2']) + 1
            targets.append(dict(kind=kind, block_id=r['block_id'], seq=r['seq'], sha256=r['sha256'],
                                entity=r['task_id'] if kind == 'task' else r['evidence_id'] if kind == 'test' else '',
                                bytes=len(raw), head=head[:2], interior=head[2:128],
                                tail=lines(raw[suffix:]), last=lines(raw[-262144:])[-2:],
                                x1=r['x1'], x2=r['x2'], first_hit=lines(raw[r['x1']:r['x1']+262144])[:2],
                                last_hit=lines(raw[r['x2']:])[:2]))
        return dict(scenario=ROUND, exec_id=self.p.exec_id, run_id=self.load_run, project=str(self.project),
                    project_id=self.records['message']['project_id'], candidate_id=self.c1, watermark=watermark,
                    marker=self.x, openings=openings, blocks=targets)

    def _artifact(self, ref):
        """Read immutable public bytes by id. A descriptor or a generator digest alone is insufficient."""
        size = ref['bytes']
        check('artifact size', 0 < size <= 262144, 'not a fixture page')
        path = '/v1/artifacts/' + quote(ref['artifact_id'], safe='')
        deadline = Deadline.after(10)
        conn = http.client.HTTPConnection('127.0.0.1', self.info['port'], timeout=deadline.remaining())
        try:
            conn.request('GET', path, headers={'X-HoH-Token': self.info['token']})
            response = conn.getresponse()
            check('artifact response', response.status == 200, response.status)
            data = deadline.call(lambda: response.read(size + 1))
            check('artifact read', data.ok and len(data.value) == size
                  and digest(data.value) == ref['sha256'], 'size, digest or time')
            return data.value
        finally:
            conn.close()

    @closed_reasons
    def _record(self, kind, event, raw, *, block_id=None, **source):
        # Offsets are in the original public UTF-8. Search one byte past each hit, including overlaps.
        raw.decode('utf-8')
        marker = self.x.encode('ascii')
        hits = [m.start() for m in re.finditer(b'(?=' + re.escape(marker) + b')', raw)]
        check(Reason.RECORD_MARKER_COUNT, len(hits) == 2, 'marker count')
        if kind in ('message', 'test', 'tool'):
            check(Reason.RECORD_BOUNDARIES, hits == [0, len(raw) - len(marker)], 'marker boundaries')
        seq = event['seq']
        check(Reason.RECORD_IDENTITY, event['run_id'] == self.load_run and 0 < seq <= self.watermark, 'event identity')
        if block_id is None:
            block_id = f"event:{event['project_id']}:{seq}:0"
        record = dict(kind=kind, exec_id=self.p.exec_id, project_id=event['project_id'],
                      run_id=self.load_run, candidate_id=self.c1, watermark=self.watermark,
                      block_id=block_id, seq=seq, event_id=event['event_id'], X=self.x, x1=hits[0], x2=hits[1],
                      bytes=len(raw), sha256=digest(raw), **source)
        with (self.expected / (kind + '.txt')).open('xb') as body:
            body.write(raw)
        with (self.expected / (kind + '.json')).open('x', encoding='utf-8') as meta:
            json.dump(record, meta, sort_keys=True)
        self.records[kind] = record

    def _tool(self, wire, attempt):
        run = self.load_run
        task = one('reader', (t for t in self.tasks(run) if t['role'] == 't05reader'))
        check('reader', task['writer'] is False and task['task_id'] == run + '-tool'
              and task['state'] == 'IMPLEMENTED', 'not a completed reader')
        # SETTLED and the fixture's private receipt alone do not prove delivery.
        receipt = self.reader_result

        def product_row(kind, step):
            event = one(step, (e for e in self.matching(kind, run) if e['attempt_id'] == attempt
                               and e['seq'] <= self.watermark))
            check(step, event['payload']['attempt_id'] == attempt, 'wrong product attempt')
            return event['payload']

        output = product_row('attempt.outputs', 'TaskResult')
        check('TaskResult', output['success'] is True and output['truncated'] is False
              and output['lines'] == [json.dumps(receipt)] and receipt['attempt_id'] == attempt,
              'missing or different product result')
        grant = product_row('schedule.round', 'reader lease')
        check('reader lease', grant['task_id'] == task['task_id']
              and re.fullmatch(r'reader-[1-9][0-9]*', (grant.get('lease') or {}).get('kind', '')),
              'expected a reader slot')
        start = one('tool start', self.matching('public.tool_started', run))
        block = start['payload']['block_id']
        check('tool start', start['payload']['attempt_id'] == attempt
              and start['payload']['stream'] == 'input', 'wrong attempt or stream')
        events = self.matching('public.tool_completed', run)
        check('tool count', len(events) == 80 and not any(
            e['payload'].get('attempt_id') == attempt or e['payload'].get('block_id') == block
            for e in self.matching('public.gap', run)), 'expected 80 parts and no gap')
        with wire.open('rb') as frames:
            line = next(line for n, line in enumerate(frames, 1) if n == 27)
        raw = json.loads(line)['params']['item']['aggregatedOutput'].encode('utf-8')
        check('tool size', len(raw) == 20 << 20, 'wrong size')
        artifacts = []
        for i, event in enumerate(events):
            part = event['payload']
            pos = i * 262144
            check('tool continuity', part['attempt_id'] == attempt and part['block_id'] == block
                  and part['stream'] == 'output' and part['first_offset'] == pos and part['part'] == i + 1
                  and part['complete'] is (i == 79) and not part.get('text') and not part['redacted'],
                  'block, stream, part or offset')
            ref = one('tool ref', part['refs'])
            check('tool bytes', part['sha256'] == ref['sha256']
                  and self._artifact(ref) == raw[pos:pos + 262144], 'wire/part mismatch')
            artifacts.append(ref['artifact_id'])
        self._record('tool', events[-1], raw, block_id=block, attempt_id=attempt, artifact_ids=artifacts,
                     first_seq=events[0]['seq'], start_seq=start['seq'])

    def _work(self, frozen):
        run = self.load_run
        msg = one('message', (e for e in self.matching('public.message', run)
                              if e['payload']['role'] == 'developer' and self.x in e['payload'].get('text', '')))
        data = msg['payload']
        check('message', data['text'] == public_lines('message', self.x) and data['complete']
              and data['first_offset'] == 0 and not data.get('refs')
              and data['sha256'] == digest(data['text'].encode()), 'not one complete message')
        self._record('message', msg, data['text'].encode(), block_id=data['block_id'], attempt_id=data['attempt_id'])
        candidate = frozen['payload']
        base, head = candidate['diff_base'], candidate['git_commit']
        check('C1 commit', head == self.git('rev-parse', 'HEAD').strip()
              and base == self.git('rev-parse', 'HEAD^').strip(), 'unexpected commit range')
        patch = self.git('diff', '--binary', '--no-color', '--no-ext-diff', '--no-textconv', base, head)
        ref = artifact(candidate, 'candidate_diff')
        added = ''.join(line[1:] for line in patch.splitlines(keepends=True)
                        if line.startswith('+') and not line.startswith('+++'))
        check('diff', patch.startswith('diff --git a/t05-work.txt b/t05-work.txt\n')
              and added == public_lines('diff', self.x) + '\n' and self._artifact(ref) == patch.encode(),
              'wrong change or frozen diff')
        self._record('diff', frozen, patch.encode(), block_id='entity:diff:' + self.c1,
                     artifact_id=ref['artifact_id'], diff_base=base, commit=head)

    def _checks(self):
        # QA and Review both execute m4-check. Bind the QA execution, never the first matching filename.
        run = self.load_run
        qa = one('QA', (r for r in self.fixture_rows('checks.jsonl') if r['role'] == 'qa' and r['exit'] == 0))
        event = one('QA event', (e for e in self.matching('evidence.recorded', run)
                                 if e['payload']['attempt_id'] == qa['attempt_id']))
        payload = event['payload']
        eid = payload['evidence_id']
        page = self.get(f'/v1/runs/{run}/evidence?limit=500')
        item = one('QA evidence', (r for r in page['items'] if r['evidence_id'] == eid))
        for source in (payload, item):
            check('QA identity', source['candidate_id'] == self.c1 and source['kind'] == 'check'
                  and source['check_id'] == 'm4-check' and source['outcome'] == 'PASS'
                  and source['attempt_id'] == qa['attempt_id'], 'wrong execution')
        execution, output = artifact(payload, 'execution'), artifact(payload, 'stdout')
        check('execution', all(item['artifact'][k] == execution[k] for k in ('artifact_id', 'bytes', 'sha256'))
              and execution['name'] == 'execution.json' and output['name'] == 'stdout.log'
              and output['artifact_id'] != execution['artifact_id'], 'wrong artifacts')
        raw = self._artifact(execution)
        record = json.loads(raw)
        check('record', record['candidate_id'] == self.c1 and record['record_id'] == payload['record_id']
              and record['check_id'] == 'm4-check' and record['command'] == self.argv
              and record['producer_attempt_id'] == qa['attempt_id'] and record['source_unchanged']
              and record['exit_code'] == 0 and record['stdout']['sha256'] == output['sha256'], 'wrong record')
        stdout = public_lines('test', self.x).encode()
        check('stdout', self._artifact(output) == stdout, 'unexpected check output')
        self._record('test', event, stdout, block_id='entity:test:' + eid, evidence_id=eid,
                     attempt_id=qa['attempt_id'], artifact_id=output['artifact_id'])
        self._record('evidence', event, raw, evidence_id=eid, attempt_id=qa['attempt_id'],
                     artifact_id=execution['artifact_id'])

    @closed_reasons
    def _structured(self):
        run = self.load_run
        # The fixture's emitted envelopes precede import. Never rebuild the
        # proposed plan from the route whose serialization we are testing.
        sent = [(index, entry['message']) for turn in self.fixture_rows('commander.jsonl')
                for index, entry in enumerate(turn['messages']) if entry['message']['run_id'] == run]
        index, proposal = one(Reason.DECISION_COUNT, ((i, m) for i, m in sent if m['payload']['kind'] == 'create_tasks'))
        decision_id = proposal['attempt_id'] + '/' + proposal['message_id']
        plan = one(Reason.PLAN_COUNT, self.matching('plan.imported', run))
        check(Reason.PLAN_IDENTITY, plan['payload']['decision_id'] == decision_id, 'wrong plan identity')
        decisions = self.matching('decision.applied', run)
        t1 = math.ceil(time.time())
        decision = one(Reason.DECISION_IDENTITY, (e for e in decisions if e['payload']['decision_id'] == decision_id))
        expected = dict(decision_id=decision_id, causation_id=proposal['causation_id'],
                        output_id=proposal['attempt_id'] + '/output/' + str(index),
                        kind='create_tasks', payload=proposal['payload'])
        payload = decision['payload']
        check(Reason.DECISION_TIME, isinstance(decision.get('at'), str) and decision['at'], 'missing decision time')
        # Supervision uses the host's SystemTime anchor plus elapsed CLOCK_BOOTTIME
        # (host/mod.rs:149, delivery.rs:43-70). Insertion samples SystemTime again
        # (writer.rs:2610-2619), so the envelope can cross a second boundary.
        # Run creation and our event read bracket the decision. With no clock step
        # and NTP slew <= 500 ppm during this short run, drift stays subsecond.
        # Floor/ceil express that observation window at the product's whole-second resolution.
        seconds = _utc_seconds(payload.get('decided_at'))
        if seconds is None or not self.t0 <= seconds <= t1:
            error = _PublicFailure(Reason.DECISION_PAYLOAD)
            if self.debug_decision:
                error.public_detail = 'failed=format' if seconds is None else 'failed=window'
            raise error
        expected['decided_at'] = payload['decided_at']
        tasks = proposal['payload']['plan']['tasks']
        target, dependency = run + '-target', run + '-' + self.x
        checks = dict(first=tasks[0]['task_id'] == dependency, last=tasks[-1]['task_id'] == target,
                      depends_on=dependency in tasks[-1]['depends_on'], pretty=pretty(payload) == pretty(expected))
        try:
            check(Reason.DECISION_PAYLOAD, all(checks.values()), 'applied decision differs from emitted plan')
        except _PublicFailure as error:
            if self.debug_decision:
                error.public_detail = _decision_diff(checks, payload, expected)
            raise
        self._record('decision', decision, pretty(expected), decision_id=decision_id)
        self._task(plan, target, tasks[-1])
        self._handoff(decisions, sent)

    def _task(self, plan, target, proposed):
        run = self.load_run
        imported = one(Reason.TASK_IMPORT_COUNT, (t for t in plan['payload']['tasks'] if t['task_id'] == target))
        check(Reason.TASK_TITLE, imported['title'] == proposed['title'], 'wrong imported title')
        task = one(Reason.TASK_COUNT, (t for t in self.tasks(run) if t['task_id'] == target))
        # As in the client, only task.* events and plan.imported name a Task block.
        changes = [e for e in list(self.events) if e['run_id'] == run and plan['seq'] < e['seq'] <= self.watermark
                   and e['kind'].startswith('task.') and e['payload'].get('task_id') == target]
        latest = max(changes, key=lambda e: e['seq'], default=plan)
        deps = sorted(proposed['depends_on'])
        expected = dict(task_id=proposed['task_id'], role=proposed['role'], writer=proposed['writer'],
                        requirement_ids=sorted(proposed['requirement_ids']), dependencies=deps, depends_on=deps,
                        spec_id=self.spec['spec_id'], lease=None, lease_holder=None, parent_task_id=None,
                        deadline=None, budget={}, revision=len(changes),
                        state=latest['payload'].get('to', imported['state']))
        check(Reason.TASK_PAYLOAD, proposed['writer'] is False and pretty(task) == pretty(expected),
              'task differs from emitted plan or latest version')
        self._record('task', latest, pretty(expected), block_id='entity:task:' + target, task_id=target)

    def _handoff(self, decisions, sent):
        run = self.load_run
        handoff = one(Reason.HANDOFF_COUNT, self.matching('handoff.prepared', run))
        data = handoff['payload']
        cto = one(Reason.HANDOFF_CTO_COUNT, (r for r in self.get(f'/v1/runs/{run}/team')['items'] if r['role'] == 'cto'))
        before = self.initial_bindings['cto']['model']
        after = self.next_bindings['cto']['model']
        epoch = self.old_cto['role_epoch']
        check(Reason.HANDOFF_BINDING, self.old_cto['agent'] == cto['agent'] == 'claude'
              and self.old_cto['model'] == before == self.x + '-before'
              and cto['model'] == after == 'after-' + self.x and cto['role_epoch'] == epoch + 1,
              'checkpoint binding not applied')
        applied = sorted(e['payload']['decision_id'] for e in decisions if e['seq'] < handoff['seq'])
        emitted = {m['attempt_id'] + '/' + m['message_id'] for _, m in sent}
        check(Reason.HANDOFF_DECISIONS, set(applied) <= emitted, 'unknown applied decision')
        pending, resolved_later = self._dispatches(handoff['seq'], watermark=self.watermark)
        check(Reason.HANDOFF_PAYLOAD, pending <= resolved_later, 'pending dispatch never received or withdrawn')
        unacked = sorted(attempt + '/dispatch' for attempt in pending)
        expected = {
            'run_id': run, 'role': 'cto', 'role_epoch': epoch + 1,
            'message_id': f'{run}/session-start/cto/{epoch + 1}',
            'from': dict(agent='claude', model=before, role_epoch=epoch, session_id=f'{run}/session/cto/{epoch}'),
            'to': dict(agent='claude', model=after, role_epoch=epoch + 1),
            'candidate_id': None, 'spec_revision': self.spec['spec_revision'],
            'state': dict(applied_decision_ids=applied, open_issue_ids=[], queued_input_ids=[],
                          unacked_message_ids=unacked),
        }
        check(Reason.HANDOFF_PAYLOAD, pretty(data) == pretty(expected), 'handoff differs from checkpoint inputs')
        self._record('handoff', handoff, pretty(expected), role_epoch=epoch + 1)

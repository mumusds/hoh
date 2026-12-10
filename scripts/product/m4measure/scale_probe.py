"""M4-T10 S1: the release probe of TEST-064-01's clauses (3)-(5) on the normal clone (lead rulings Q1-Q15, 2026-12-10).

backfill._subcase calls it at three points of the normal clone of the release entry only (the kill clone and the
tests pass no probe):

- `rebuild(host, identity, cgroup)`: right after the first ready, while the index rebuilds: a getRun of a fixture Run,
  StartRun of one control Run, PauseRun (at the revision a getRun read), getRuns until the pause settled (PAUSED, or
  the revision moved: ruling G2), CancelRun at the last of them (each command one more try at the revision a getRun
  reads after a STALE_REVISION), the three paging routes and a getRun again (clause 3; Q1 A). From StartRun on, the
  processes of the host's unit cgroup (`cgroup`, the release path; else the host's children) are polled every
  CHILD_POLL_S until the part ends, each one's argv read while it is readable (ruling G1);
- `ready(host, index_ready)`: once index_ready=true was read and the client's end judged: a getRun that shows the index
  ready, then timeline chains per filter (Run, iteration, attempt; Q4) and limit (100, 500), each followed to its last
  page and the last page replayed, until each pair has QUERY_MIN_SAMPLES requests (Q3); each request is timed on this
  process's CLOCK_MONOTONIC from the request's write to the end of its body (outer_http, Q13); then the error answers
  of both routes and the first input page of every fixture Run (Q5, Q6); last, before the host's stop, one more read
  of the host's processes and of every child seen: ended or not (ruling G1);
- `stopped(helper, db)`: after T03's invariants and index digest, on the stopped clone through the helper: the control
  Run's persisted rows (state, commands, and its tasks, attempts, sessions and leases), EXPLAIN QUERY PLAN of the
  golden timeline statements (Q8) and the authoritative seq lists of every chain at its H (Q9: the events table, never
  ui_event_index; an iteration's key is the index's own `<run>/iteration/<n>`, n from the Run's iteration.completed
  events).

Facts only: nothing here judges a fact; `finish` hands them to scale_judge. Every part has its own bound: PROBE_S, and
never past the phase end minus the reserves of what still follows it (Q15): the kill clone (KILL_CLONE_RESERVE_S) and,
for the parts before the normal clone's stop, its post-stop readback (NORMAL_READBACK_RESERVE_S). A part its bound cut
short records `truncated`, which fails clauses (4) and (5). A probe failure is recorded in the scale record and never
raised into the clone: T03's clone record stays T03's.
"""
from __future__ import annotations
import http.client
import json
import os
from pathlib import Path
import threading
import time
from urllib.parse import quote

import backfill
import candidate_readback
from deadline import Deadline
import scale_judge

# Q15: each part's cap; the reserves are the C5 attempt-11 spans (kill clone t0 -> end of its readback 163.2 s; normal
# clone stop -> end of its readback 141.9 s) plus a margin.
PROBE_S = 30.0
KILL_CLONE_RESERVE_S = 175.0
NORMAL_READBACK_RESERVE_S = 150.0
REQUEST_S = 10.0          # one HTTP exchange, clamped to what is left of its part's bound
POLL_S = 0.05             # the ready getRun's and the settling pause's polling step
SETTLE_S = 10.0           # ruling G2: how long the probe waits for the pause to settle (within the part's bound)
CHILD_POLL_S = 0.001      # ruling G1: the host's processes, polled while the control commands run
JOIN_S = 5.0              # the end of the children watch's thread (one poll at most)
MAX_ID = 160              # crates/hoh-core/src/ids.rs MAX_ID: an iteration key `<run>/iteration/<n>` up to it is kept whole
CONTROL_GOAL = 'm4 control probe'
UNKNOWN_RUN = 'm4-scale-no-such-run'
GOLDEN = Path(__file__).with_name('timeline-register.json')
PARTS = ('rebuild', 'ready', 'stopped')
RAW = ('rebuild.json', 'control-readback.json', 'children.json', 'query-samples.json', 'pages.json', 'errors.json',
       'inputs.json', 'explain.json', 'reference-seqs.json', 'probe.json')


def dig(value, *keys):
    """value[k1][k2]... or None when a level is missing or not a dict."""
    for key in keys:
        if not isinstance(value, dict):
            return None
        value = value.get(key)
    return value


def exchange(host, method, path, bound, body=None):
    """One HTTP exchange with the host within `bound` (at most REQUEST_S): {status, body (JSON or None), bytes,
    start_ns, end_ns}, the clock read right before the request is written and right after its body was read. A failed
    exchange has status None and its error; nothing is raised."""
    port, token = host['port'], host['token']
    out = {'method': method, 'path': path, 'status': None, 'body': None, 'bytes': None, 'start_ns': None,
           'end_ns': None}
    if bound.expired():
        out['error'] = 'bound ended'
        return out
    headers = {'Host': f'127.0.0.1:{port}', 'X-HoH-Token': token}
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        headers['Content-Type'] = 'application/json'
    c = http.client.HTTPConnection('127.0.0.1', port, timeout=bound.remaining(REQUEST_S))
    try:
        out['start_ns'] = time.monotonic_ns()
        c.request(method, path, body=data, headers=headers)
        r = c.getresponse()
        raw = r.read()
        out['end_ns'] = time.monotonic_ns()
        out['status'], out['bytes'] = r.status, len(raw)
        try:
            out['body'] = json.loads(raw) if raw else None
        except ValueError:
            out['error'] = 'body is not JSON'
    except (OSError, http.client.HTTPException) as exc:
        out['error'] = f'{type(exc).__name__}: {exc}'[:300]
    finally:
        c.close()
    return out


def answer(op, got, **extra):
    """The sequence entry of one answer: what scale_judge.rebuild_control_clause reads."""
    body = got['body']
    entry = {'op': op, 'status': got['status'], 'code': dig(body, 'code'), 'details_reason': dig(body, 'details', 'reason'),
             'index_status': dig(body, 'projection', 'ui', 'index_status'), 'run_id': None, 'command_id': None,
             'expected_revision': None, 'state': None, 'revision': None, 'error': got.get('error')}
    entry.update(extra)
    return entry


def timer_identity():
    """This orchestrator process: the outer clock's owner (never the host)."""
    start = backfill.start_time(os.getpid())
    return {'pid': os.getpid(), 'start_time': int(start) if start is not None else None}


def _argv(pid):
    """/proc/<pid>/cmdline as a list (None when unreadable or empty: an ended, unreaped process shows none)."""
    try:
        raw = Path(f'/proc/{pid}/cmdline').read_bytes()
    except OSError:
        return None
    return [a.decode('utf-8', 'replace') for a in raw.split(b'\0') if a] or None


class Children:
    """Ruling G1's watch: the processes of the host's unit cgroup and its descendants (`cgroup`, a ControlGroup path:
    the release path) or else the children of the host's threads, polled every CHILD_POLL_S on a thread of this
    process from `start()` to `stop()`; `close()` reads them once more and reads every one seen back: ended (its pid
    gone or another process's). The host itself is never listed; an argv equal to the host's (a child between fork
    and exec) is skipped."""

    def __init__(self, host_pid, cgroup=None):
        self.host_pid = int(host_pid)
        self.cgroup = cgroup
        self.procs, self.polls, self.errors = {}, 0, []
        self.own = _argv(self.host_pid)
        self.on = threading.Event()
        self.thread = None

    def pids(self):
        if self.cgroup:
            import lifecycle
            out = set()
            for d, _dirs, _files in os.walk(lifecycle.cgroup_dir(self.cgroup)):
                try:
                    out |= {int(x) for x in (Path(d) / 'cgroup.procs').read_text().split()}
                except OSError:
                    continue
            return out - {self.host_pid}
        out = set()
        for task in Path(f'/proc/{self.host_pid}/task').glob('*/children'):
            try:
                out |= {int(x) for x in task.read_text().split()}
            except OSError:
                continue
        return out

    def poll(self):
        self.polls += 1
        for pid in self.pids():
            start = backfill.start_time(pid)
            if start is None:
                continue
            key = f'{pid}/{start}'
            entry = self.procs.setdefault(key, {'pid': pid, 'start_time': int(start), 'argv': None, 'argvs': [],
                                                'first_poll': self.polls})
            entry['last_poll'] = self.polls
            argv = _argv(pid)
            if argv is not None and argv != self.own:
                entry['argv'] = argv
                if not entry['argvs'] or entry['argvs'][-1] != argv:
                    entry['argvs'].append(argv)

    def _run(self):
        while self.on.is_set():
            try:
                self.poll()
            except OSError as exc:
                self.errors.append(f'{type(exc).__name__}: {exc}'[:300])
            time.sleep(CHILD_POLL_S)

    def start(self):
        self.on.set()
        self.thread = threading.Thread(target=self._run, name='s1-children', daemon=True)
        self.thread.start()

    def stop(self):
        self.on.clear()
        if self.thread is not None:
            Deadline.after(JOIN_S).join(self.thread)

    def close(self):
        """The last read before the host's stop: once more, then each one seen ended or not."""
        self.stop()
        self.poll()
        for entry in self.procs.values():
            start = backfill.start_time(entry['pid'])
            entry['ended'] = start is None or int(start) != entry['start_time']
        return self.facts()

    def facts(self):
        return {'watched': self.polls > 0, 'source': 'cgroup' if self.cgroup else 'children', 'cgroup': self.cgroup,
                'polls': self.polls, 'errors': self.errors[:20],
                'procs': [dict(e, ended=e.get('ended')) for _k, e in sorted(self.procs.items())]}


class Probe:
    """The facts of one normal clone's probe (see the module text). `end` is the backfill phase's CLOCK_MONOTONIC end;
    `readback` the fixture manifest's readback (its Runs, iterations and attempts name the targets)."""

    def __init__(self, end, readback, golden=GOLDEN):
        self.end = float(end)
        self.readback = readback
        self.golden = Path(golden)
        self.timer = timer_identity()
        self.host = None
        self.sequence, self.control = [], []
        self.ready_getrun = None
        self.samples, self.chains, self.errors, self.inputs = [], [], [], []
        self.persisted, self.plans, self.register, self.reference = None, {}, None, {}
        self.truncated = {p: False for p in PARTS}
        self.ran = {p: False for p in PARTS}
        self.seconds = {}
        self.failures = []
        self.watermark = None
        self.children = None

    # -- bounds ---------------------------------------------------------------------------------------------------
    def bound(self, part):
        """The part's bound: PROBE_S from now, never past the phase end minus what still follows (Q15)."""
        reserve = KILL_CLONE_RESERVE_S + (0.0 if part == 'stopped' else NORMAL_READBACK_RESERVE_S)
        return Deadline.after(PROBE_S).earliest(Deadline(self.end - reserve))

    def run_part(self, part, fn, *args):
        """One part, its failure recorded and never raised (the clone stays T03's)."""
        self.ran[part] = True
        bound = self.bound(part)
        start = time.monotonic()
        try:
            done = fn(bound, *args)
        except Exception as exc:   # recorded: the probe never fails the clone
            self.failures.append({'part': part, 'error': f'{type(exc).__name__}: {exc}'[-1000:]})
            done = False
        if not done and bound.expired():
            self.truncated[part] = True
        self.seconds[part] = time.monotonic() - start

    def control_runs(self):
        return frozenset(self.control)

    # -- targets --------------------------------------------------------------------------------------------------
    def fixture_runs(self):
        return sorted({row[0] for row in self.readback['iterations']})

    def targets(self, name):
        """The targets of one filter, in a fixed order, from the manifest's readback: Runs; closed iterations by the
        index's key `<run>/iteration/<n>` (crates/hoh-core/src/persistence/ui.rs index_base: n is 1 + the Run's
        iteration.completed events before it; kept whole up to MAX_ID), with run and number; attempts (id, run)."""
        if name == 'run':
            return [(r, r, None) for r in self.fixture_runs()]
        if name == 'iteration':
            rows = sorted((r[0], r[1]) for r in self.readback['iterations'] if r[5] is not None)
            return [(f'{run}/iteration/{number}', run, number) for run, number in rows
                    if len(f'{run}/iteration/{number}') <= MAX_ID]
        return [(row[0], row[2], None) for row in self.readback['fixture_attempts'] if row[2] is not None]

    # -- part 1: during the rebuild ---------------------------------------------------------------------------------
    def rebuild(self, host, identity, cgroup=None):
        self.run_part('rebuild', self._rebuild, host, identity, cgroup)

    def _rebuild(self, bound: Deadline, host, identity, cgroup):
        self.host = {'pid': identity[0], 'start_time': int(identity[1])}
        fixture = self.fixture_runs()[0]
        seq = self.sequence

        def get(run):
            got = exchange(host, 'GET', f'/v1/runs/{quote(run, safe="")}', bound)
            entry = answer('getRun', got, run_id=run, state=dig(got['body'], 'state'),
                           revision=dig(got['body'], 'revision'), watermark=dig(got['body'], 'watermark'))
            seq.append(entry)
            return entry

        def command(run, kind, revision):
            """`kind` at `revision`; after a STALE_REVISION one more try at the revision a getRun reads (G2)."""
            for n in range(2):
                cid = f'm4-scale-{kind}-{n}'
                got = exchange(host, 'POST', '/v1/commands', bound, {
                    'schema_version': '1.0', 'command_id': cid, 'idempotency_key': cid, 'expected_revision': revision,
                    'run_id': run, 'kind': kind, 'payload': {'reason': CONTROL_GOAL}})
                entry = answer(kind, got, run_id=run, command_id=cid, expected_revision=revision)
                seq.append(entry)
                if (entry['status'], entry['code']) != scale_judge.STALE or n == 1:
                    return entry
                revision = get(run)['revision']
            return entry

        def settle(run):
            """Ruling G2: getRuns until the run is PAUSED or its revision moved past the first read's (SETTLE_S at
            most): the last read."""
            within = bound.earliest(Deadline.after(SETTLE_S))
            first = last = get(run)
            while not (last['state'] == 'PAUSED' or (isinstance(last['revision'], int)
                                                       and isinstance(first['revision'], int)
                                                       and last['revision'] > first['revision'])):
                if within.expired() or last['status'] is None:
                    break
                within.sleep(POLL_S)
                last = get(run)
            return last

        opened = get(fixture)
        self.children = Children(identity[0], cgroup)
        self.children.start()
        try:
            cid = 'm4-scale-StartRun'
            got = exchange(host, 'POST', '/v1/commands', bound, {
                'schema_version': '1.0', 'command_id': cid, 'idempotency_key': cid, 'expected_revision': 0,
                'run_id': None, 'kind': 'StartRun', 'payload': {'goal': CONTROL_GOAL, 'mode': 'BUILD',
                                                                'interactive': True}})
            started = answer('StartRun', got, run_id=dig(got['body'], 'run_id'), command_id=cid, expected_revision=0)
            seq.append(started)
            run = started['run_id']
            if started['status'] == 202 and isinstance(run, str) and run:
                self.control.append(run)
                paused = command(run, 'PauseRun', get(run)['revision'])
                if paused['status'] == 202:
                    command(run, 'CancelRun', settle(run)['revision'])
            mark = opened.get('watermark')
            at = f'watermark={mark}&' if isinstance(mark, int) else ''
            quoted = quote(fixture, safe='')
            for op, path in (('timeline_run', f'/v1/runs/{quoted}/timeline?limit=100'),
                             ('timeline_project', '/v1/timeline?limit=100'),
                             ('inputs', f'/v1/runs/{quoted}/inputs?{at}limit=100')):
                seq.append(answer(op, exchange(host, 'GET', path, bound), run_id=fixture))
            get(fixture)
        finally:
            self.children.stop()
        return all(e['status'] is not None for e in seq)

    # -- part 2: after the index is ready ---------------------------------------------------------------------------
    def ready(self, host, index_ready):
        try:
            if not index_ready:
                self.failures.append({'part': 'ready', 'error': 'index_ready=true was not read: no query was sent'})
                self.ran['ready'] = True
                return
            self.run_part('ready', self._ready, host)
        finally:
            self.close_children()

    def close_children(self):
        """Ruling G1: the last read of the host's processes before its stop (recorded, never raised)."""
        if self.children is None:
            return
        try:
            self.children.close()
        except Exception as exc:   # recorded: the probe never fails the clone
            self.failures.append({'part': 'children', 'error': f'{type(exc).__name__}: {exc}'[-1000:]})

    def _ready(self, bound: Deadline, host):
        fixture = self.fixture_runs()[0]

        def probe():
            got = exchange(host, 'GET', f'/v1/runs/{quote(fixture, safe="")}', bound)
            status = dig(got['body'], 'projection', 'ui', 'index_status')
            if got['status'] == 200 and dig(status, 'state') == 'ready':
                return {'index_status': status, 'end_ns': got['end_ns'], 'watermark': dig(got['body'], 'watermark')}
            return None
        seen = bound.wait(probe, POLL_S)
        if not seen.ok:
            return False
        self.ready_getrun = seen.value
        self.watermark = mark = seen.value['watermark']
        if not isinstance(mark, int):
            self.failures.append({'part': 'ready', 'error': 'the ready getRun named no integer watermark'})
            return False
        for name in scale_judge.FILTERS:
            for limit in scale_judge.LIMITS:
                if not self._pairs(bound, host, name, limit, mark):
                    return False
        if not self._errors(bound, host, fixture):
            return False
        for run in self.fixture_runs():
            got = exchange(host, 'GET', f'/v1/runs/{quote(run, safe="")}/inputs?watermark={mark}&limit=100', bound)
            if got['status'] is None:
                return False
            self.inputs.append({'run_id': run, 'status': got['status'], 'items': dig(got['body'], 'items'),
                                'next_cursor': dig(got['body'], 'next_cursor'),
                                'watermark': dig(got['body'], 'watermark'), 'run_watermark': mark})
        return True

    def _pairs(self, bound, host, name, limit, mark):
        """Chains of one (filter, limit) over successive targets until QUERY_MIN_SAMPLES requests were timed. False when
        the bound ended or an exchange failed."""
        taken = 0
        for target, run, number in self.targets(name):
            if taken >= scale_judge.QUERY_MIN_SAMPLES:
                return True
            query = {'run': '', 'iteration': f'&iteration_id={quote(target, safe="")}',
                     'attempt': f'&attempt_id={quote(target, safe="")}'}[name]
            base = f'/v1/runs/{quote(run, safe="")}/timeline?limit={limit}&watermark={mark}{query}'
            chain = {'filter': name, 'limit': limit, 'target': target, 'run': run, 'number': number, 'pages': [],
                     'replay': None}
            self.chains.append(chain)
            cursor = None
            while True:
                path = base + (f'&cursor={quote(cursor, safe="")}' if cursor else '')
                got = self._timed(host, path, bound, name, limit, target)
                if got is None:
                    return False
                page = self._page(got)
                chain['pages'].append(dict(page, path=path))
                taken += 1
                if page['status'] != 200 or not isinstance(page['next_cursor'], str):
                    break
                cursor = page['next_cursor']
            got = self._timed(host, chain['pages'][-1]['path'], bound, name, limit, target)
            if got is None:
                return False
            chain['replay'] = self._page(got)
            taken += 1
            if chain['pages'][-1]['status'] != 200:
                return True   # the failure is a fact for scale_judge; more chains would only repeat it
        return True

    def _timed(self, host, path, bound, name, limit, target):
        got = exchange(host, 'GET', path, bound)
        if got['status'] is None:
            self.failures.append({'part': 'ready', 'path': path, 'error': got.get('error')})
            return None
        self.samples.append({'filter': name, 'limit': limit, 'target': target, 'start_ns': got['start_ns'],
                             'end_ns': got['end_ns'], 'latency_ns': got['end_ns'] - got['start_ns'],
                             'status': got['status'], 'clock': scale_judge.OUTER_HTTP, 'timer': self.timer})
        return got

    @staticmethod
    def _page(got):
        items = dig(got['body'], 'items')
        seqs = [dig(i, 'seq') for i in items] if isinstance(items, list) else []
        return {'status': got['status'], 'seqs': seqs, 'bytes': got['bytes'], 'watermark': dig(got['body'], 'watermark'),
                'next_cursor': dig(got['body'], 'next_cursor'), 'code': dig(got['body'], 'code')}

    def _errors(self, bound, host, fixture):
        quoted = quote(fixture, safe='')
        cases = (('project', 'limit0', '/v1/timeline?limit=0'), ('project', 'limit501', '/v1/timeline?limit=501'),
                 ('run', 'limit0', f'/v1/runs/{quoted}/timeline?limit=0'),
                 ('run', 'limit501', f'/v1/runs/{quoted}/timeline?limit=501'),
                 ('run', 'unknown_run', f'/v1/runs/{UNKNOWN_RUN}/timeline?limit=100'),
                 ('inputs', 'unknown_run', f'/v1/runs/{UNKNOWN_RUN}/inputs?limit=100'))
        for route, case, path in cases:
            got = exchange(host, 'GET', path, bound)
            if got['status'] is None:
                return False
            self.errors.append({'route': route, 'case': case, 'status': got['status'], 'code': dig(got['body'], 'code'),
                                'path': path})
        return True

    # -- part 3: the stopped clone ------------------------------------------------------------------------------------
    def stopped(self, helper, db):
        self.run_part('stopped', self._stopped, helper, db)

    def _stopped(self, bound: Deadline, helper, db):
        outer = candidate_readback.budget_end()
        within = bound if outer is None else bound.earliest(Deadline(outer))
        with candidate_readback.budget(within):
            q = lambda sql: candidate_readback.select(helper, db, sql, '--readonly')
            if self.control:
                run = self.control[0]
                ids = candidate_readback.sql_ids([run])
                state = q(f'SELECT state FROM runs WHERE run_id IN ({ids})')
                commands = q(f'SELECT kind, command_id FROM commands WHERE run_id IN ({ids}) ORDER BY accepted_at, command_id')
                # Ruling G1: nothing dispatched for it: its tasks, their attempts, those attempts' sessions and leases.
                rows = q(f'SELECT (SELECT count(*) FROM tasks WHERE run_id IN ({ids})), '
                         f'(SELECT count(*) FROM attempts a JOIN tasks t ON t.task_id = a.task_id WHERE t.run_id IN ({ids})), '
                         '(SELECT count(DISTINCT a.session_id) FROM attempts a JOIN tasks t ON t.task_id = a.task_id '
                         f'WHERE t.run_id IN ({ids}) AND a.session_id IS NOT NULL), '
                         '(SELECT count(*) FROM leases l JOIN attempts a ON a.attempt_id = l.attempt_id '
                         f'JOIN tasks t ON t.task_id = a.task_id WHERE t.run_id IN ({ids}))')[0]
                self.persisted = {'run_id': run, 'state': state[0][0] if state else None, 'commands': commands,
                                  **dict(zip(scale_judge.DISPATCH_ROWS, rows))}
            self.register = json.loads(self.golden.read_text())
            for stmt, entry in sorted(self.register.items()):
                self.plans[stmt] = [row[-1] for row in q('EXPLAIN QUERY PLAN ' + entry['sql'])]
            self.reference = self._reference(q)
        return True

    def _reference(self, q):
        """{'<filter>:<target>:<watermark>': [seq, ...]} from the events table at each chain's H (Q9): a Run's events;
        an iteration's events after the (n-1)-th and up to the n-th iteration.completed of its Run (the index's own
        rule: the number is 1 + the closes before it); an attempt's events of its Run naming it in $.attempt_id, the
        attempt registered under that Run (the index keeps an attempt id only then)."""
        def lit(value):
            return "'" + str(value).replace("'", "''") + "'"
        keys = {}
        for chain in self.chains:
            mark = chain['pages'][0]['watermark'] if chain['pages'] else None
            if isinstance(mark, int):
                keys.setdefault(chain['filter'], {})[(chain['target'], chain['run'], mark)] = chain['number']
        out = {}
        if keys.get('run'):
            values = ', '.join(f'({lit(t)}, {int(m)})' for t, _r, m in sorted(keys['run']))
            rows = q(f'WITH t(run, w) AS (VALUES {values}) SELECT t.run, t.w, e.seq FROM t JOIN events e '
                     'ON e.run_id = t.run AND e.seq <= t.w ORDER BY 1, 2, 3')
            self._fold(out, 'run', keys['run'], rows)
        if keys.get('iteration'):
            numbers = keys['iteration']
            values = ', '.join(f'({lit(t)}, {lit(r)}, {int(numbers[(t, r, m)])}, {int(m)})'
                               for t, r, m in sorted(numbers))
            runs = ', '.join(sorted({lit(r) for _t, r, _m in keys['iteration']}))
            rows = q(f'WITH t(ik, run, n, w) AS (VALUES {values}), '
                     'c AS (SELECT run_id, seq, row_number() OVER (PARTITION BY run_id ORDER BY seq) AS n FROM events '
                     f"WHERE kind = 'iteration.completed' AND run_id IN ({runs})), "
                     'b AS (SELECT t.ik, t.run, t.w, coalesce((SELECT c.seq FROM c WHERE c.run_id = t.run AND c.n = t.n - 1), 0) '
                     'AS lo, (SELECT c.seq FROM c WHERE c.run_id = t.run AND c.n = t.n) AS hi FROM t) '
                     'SELECT b.ik, b.w, e.seq FROM b JOIN events e ON e.run_id = b.run AND e.seq > b.lo AND e.seq <= b.hi '
                     'AND b.hi <= b.w ORDER BY 1, 2, 3')
            self._fold(out, 'iteration', keys['iteration'], rows)
        if keys.get('attempt'):
            values = ', '.join(f'({lit(t)}, {lit(r)}, {int(m)})' for t, r, m in sorted(keys['attempt']))
            rows = q(f'WITH t(attempt, run, w) AS (VALUES {values}) SELECT t.attempt, t.w, e.seq FROM t JOIN events e '
                     "ON e.run_id = t.run AND e.seq <= t.w AND json_extract(e.payload_json, '$.attempt_id') = t.attempt "
                     'WHERE EXISTS (SELECT 1 FROM attempts a JOIN tasks k ON k.task_id = a.task_id '
                     'WHERE a.attempt_id = t.attempt AND k.run_id = t.run) ORDER BY 1, 2, 3')
            self._fold(out, 'attempt', keys['attempt'], rows)
        return out

    @staticmethod
    def _fold(out, name, wanted, rows):
        for target, _run, mark in wanted:
            out.setdefault(f'{name}:{target}:{mark}', [])
        for target, mark, seq in rows:
            out.setdefault(f'{name}:{target}:{mark}', []).append(seq)

    # -- facts for the record -----------------------------------------------------------------------------------------
    def raw(self):
        """The raw files (name -> JSON value), each bound into the scale record by its sha256."""
        return {'rebuild.json': self.sequence, 'control-readback.json': self.persisted,
                'children.json': None if self.children is None else self.children.facts(),
                'query-samples.json': {'samples': self.samples, 'ready': self.ready_getrun, 'timer': self.timer,
                                       'host': self.host},
                'pages.json': self.chains, 'errors.json': self.errors, 'inputs.json': self.inputs,
                'explain.json': {'plans': self.plans, 'register': self.register},
                'reference-seqs.json': self.reference,
                'probe.json': {'truncated': self.truncated, 'ran': self.ran, 'seconds': self.seconds,
                               'failures': self.failures, 'control_runs': self.control, 'watermark': self.watermark,
                               'bounds_s': {'probe': PROBE_S, 'kill_clone_reserve': KILL_CLONE_RESERVE_S,
                                            'normal_readback_reserve': NORMAL_READBACK_RESERVE_S,
                                            'request': REQUEST_S, 'settle': SETTLE_S, 'child_poll': CHILD_POLL_S}}}


def clauses(raw):
    """scale_judge's results from the raw files' values (read back from disk by `finish`): facts only."""
    probe = raw['probe.json']
    truncated = any(v is not False for v in probe['truncated'].values()) or not all(probe['ran'].values())
    samples = raw['query-samples.json']
    return {
        'rebuild_control': scale_judge.rebuild_control_clause(raw['rebuild.json'], raw['control-readback.json'],
                                                              raw['children.json']),
        'query_p95': scale_judge.query_p95_clause(samples['samples'], samples['ready'], samples['timer'],
                                                  samples['host'], truncated),
        'paging': scale_judge.paging_clause([dict(c, pages=[{k: v for k, v in p.items() if k != 'path'}
                                                            for p in c['pages']]) for c in raw['pages.json']],
                                            raw['reference-seqs.json'], raw['errors.json'], raw['inputs.json'],
                                            truncated),
        'explain': scale_judge.explain_clause(raw['explain.json']['plans'], raw['explain.json']['register']),
    }


def finish(evidence, probe):
    """Write the probe's raw files under m4/scale/, read them back, judge clauses (3)-(5) from what was read and bind
    everything into m4/scale/record.json (gate/mode as fixture_verify sets them). The record lists; it changes no phase
    status (Q11: S4 wires the clauses)."""
    import collect
    import locks
    evidence = Path(evidence)
    out = evidence / 'm4/scale'
    out.mkdir(parents=True, exist_ok=True)
    paths = []
    for name, value in probe.raw().items():
        path = out / name
        path.write_text(json.dumps(value, sort_keys=True) + '\n')
        paths.append(path)
    raw = {p.name: json.loads(p.read_text()) for p in paths}
    try:
        gate = locks.verify_inherited(os.environ)['gate'] if 'HOH_M4_LOCKS' in os.environ else False
    except locks.InheritError:
        gate = False
    record = {'gate': gate, 'mode': 'gate' if gate else 'component', 'clauses': clauses(raw),
              'control_runs': raw['probe.json']['control_runs'], 'truncated': raw['probe.json']['truncated'],
              'seconds': raw['probe.json']['seconds'], 'failures': raw['probe.json']['failures'],
              'bounds_s': raw['probe.json']['bounds_s']}
    return collect.subrecord(evidence, 'scale', record, paths)


def failed(evidence, exc):
    """A scale record that could not be written: the error kept beside it (the phase stays T03's, Q11)."""
    out = Path(evidence) / 'm4/scale'
    out.mkdir(parents=True, exist_ok=True)
    (out / 'failed.txt').write_text(f'{type(exc).__name__}: {exc}'[-4000:] + '\n')

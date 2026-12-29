"""M4-T10 S1: the release probe of TEST-064-01's clauses (3)-(5) on the normal clone (lead rulings Q1-Q15, 2026-12-10;
DC-T10S1-CHILDREN).

backfill._subcase calls it at four points of the normal clone of the release entry only (the kill clone and the tests
of T03 pass no probe); release_phase names its work directory and git's trace2 target first (`observe`):

- `rebuild(host, identity, cgroup, ledger)`: right after the first ready, while the index rebuilds: a getRun of a
  fixture Run; the children poller (child_poll.py, a process of its own owned by the clone's ledger) started and its
  first poll waited for; the window's CLOCK_REALTIME and CLOCK_MONOTONIC read; StartRun of one control Run, PauseRun
  (at the revision a getRun read), getRuns until the pause settled (PAUSED, or the revision moved: ruling G2), CancelRun
  at the last of them (each command one more try at the revision a getRun reads after a STALE_REVISION), the three
  paging routes and a getRun again (clause 3; Q1 A);
- `ready(host, index_ready)`: once index_ready=true was read and the client's end judged: a getRun that shows the index
  ready, then timeline chains per filter (Run, iteration, attempt; Q4) and limit (100, 500), each followed to its last
  page and the last page replayed, until each pair has QUERY_MIN_SAMPLES requests (Q3); each request is timed on this
  process's CLOCK_MONOTONIC from the request's write to the end of its body (outer_http, Q13); then the error answers
  of both routes and the first input page of every fixture Run (Q5, Q6); last, right before the host's stop, one read
  of the host's processes: alive or not (ruling G1);
- `host_ended()`: once the host's stop was proven: the poller ended (its ledger's bounded stop, the outcome recorded),
  its facts and git's trace2 stream of the host's gits read (rules 1-5);
- `stopped(helper, db)`: after T03's invariants and index digest, on the stopped clone through the helper: the control
  Run's persisted rows (state, commands, its cancel workspace records, and its tasks, attempts, sessions and leases),
  the runs count, EXPLAIN QUERY PLAN of the golden statements (Q8), the authoritative seq lists of every chain at
  its H (Q9: the events table, never ui_event_index; an iteration's key is the index's own `<run>/iteration/<n>`, n
  from the Run's iteration.completed events) and, by the measuring example, each recorded page's request answered again
  by the product's own query function with the work it did (S4 R3.9).

Facts only: nothing here judges a fact; `finish` hands them to scale_judge. Every part has its own bound: PROBE_S, and
never past the phase end minus the reserves of what still follows it (Q15): the kill clone (KILL_CLONE_RESERVE_S) and,
for the parts before the normal clone's stop, its post-stop readback (NORMAL_READBACK_RESERVE_S). Every exchange is
judged by that bound (deadline.call): its socket timeout is set to what is left of it before each read, and an answer
completed after it is `late`. A part whose bound passed records `truncated`, which fails clauses (4) and (5) (T10S1-R-404:
the paging and p95 clauses count on every part having run whole); clause (3) fails on each answer that completed after
its part's bound (PROBE_TRUNCATED on its `late` entries), the rebuild part's bound passing with no late answer being a
fact of that part alone (its answers are judged one by one). The one read not clamped here is the standard library's
own header read inside http.client's getresponse() (T10S1-R-402: it reads the status line and the headers line by line
under the one timeout set before it, so a peer that dribbles header lines outlives the bound by up to that timeout;
the answer is still never a PASS: the bound has passed when it completes, so the exchange is `late`, or it is cut at
the first body read; the product's host writes its headers whole). A probe failure is recorded in the scale record and
never raised into the clone: T03's clone record stays T03's.
"""
from __future__ import annotations
import hashlib
import http.client
import json
import os
from pathlib import Path
import subprocess
import sys
import time
from urllib.parse import parse_qsl, quote, unquote, urlsplit

import backfill
import candidate_readback
from deadline import Deadline
import scale_judge

# Q15: each part's cap; the reserves are component round 4's spans (the whole kill clone, its integrity check and its
# readback included, 93.5 s; the normal clone's readback 8.2 s) plus a margin. The ENOSPC round after them has a start rule
# of its own (enospc_round) and is not in them.
PROBE_S = 30.0
KILL_CLONE_RESERVE_S = 110.0
NORMAL_READBACK_RESERVE_S = 20.0
REQUEST_S = 10.0          # one read of an HTTP exchange, clamped to what is left of its part's bound
READ_FLOOR_S = 0.001      # a read's timeout once the bound is nearly over (0 would make the socket non-blocking)
POLL_S = 0.05             # the ready getRun's and the settling pause's polling step
SETTLE_S = 10.0           # ruling G2: how long the probe waits for the pause to settle (within the part's bound)
CHILD_POLL_S = 0.001      # the ready file of the children poller, polled this often
POLLER_READY_S = 5.0      # the children poller's first poll, waited for before StartRun (within the part's bound)
POLLER_STOP_S = 5.0       # the children poller's end after SIGTERM (its ledger kills it past that)
POLLER = Path(__file__).with_name('child_poll.py')
POLLER_STDERR_TAIL = 2000  # the tail of the poller's stderr kept in the facts (empty while it ran clean)
TRACE2_MAX_BYTES = 4 * 1024 * 1024   # git's trace2 stream of the host's gits in one clone (a few KiB per git)
MAX_ID = 160              # crates/hoh-core/src/ids.rs MAX_ID: an iteration key `<run>/iteration/<n>` up to it is kept whole
CONTROL_GOAL = 'm4 control probe'
UNKNOWN_RUN = 'm4-scale-no-such-run'
GOLDEN = Path(__file__).with_name('timeline-register.json')
PARTS = ('rebuild', 'ready', 'stopped')
RAW = ('rebuild.json', 'control-readback.json', 'children.json', 'query-samples.json', 'pages.json', 'errors.json',
       'inputs.json', 'explain.json', 'reference-seqs.json', 'decoded.json', 'probe.json')
# Clauses (1) and (2): their source files in the evidence directory (a missing one makes its clause NOT_RUN).
FIXTURE_PHASE = 'm4/phases/fixture_verify.json'
BACKFILL_PHASE = 'm4/phases/backfill.json'
# What clause (2) is judged from beside the phase record and the run marker.
BACKFILL_SOURCES = ('m4/scale/record.json', 'm4/fixture.json', 'm4/fixture/manifest.json',
                    *(f'm4/backfill/{c}.json' for c in scale_judge.CLONES))


def dig(value, *keys):
    """value[k1][k2]... or None when a level is missing or not a dict."""
    for key in keys:
        if not isinstance(value, dict):
            return None
        value = value.get(key)
    return value


def exchange(host, method, path, bound, body=None, *, headers=None):
    """One HTTP exchange with the host within `bound`: {status, body (JSON or None), bytes, start_ns, end_ns, late},
    the clock read right before the request is written and right after its body was read. Every socket wait is set to
    what is left of the bound (at most REQUEST_S) before it starts, so no read outlives it; the exchange is judged by
    the bound (deadline.call): one that completed after it is `late` (kept, and failing its part). A failed exchange
    has status None and its error; nothing is raised. With `headers` (an artifact's Range) the answer has its raw bytes
    and its Content-Range too, and need not be JSON."""
    port, token = host['port'], host['token']
    out = {'method': method, 'path': path, 'status': None, 'body': None, 'bytes': None, 'start_ns': None,
           'end_ns': None, 'late': False}
    if bound.expired():
        out['error'] = 'bound ended'
        return out
    asked, headers = headers, {'Host': f'127.0.0.1:{port}', 'X-HoH-Token': token, **(headers or {})}
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        headers['Content-Type'] = 'application/json'

    def once():
        c = http.client.HTTPConnection('127.0.0.1', port, timeout=bound.remaining(REQUEST_S, floor=READ_FLOOR_S))
        try:
            out['start_ns'] = time.monotonic_ns()
            c.request(method, path, body=data, headers=headers)
            sock = c.sock   # the response reads through it after getresponse() let go of it (Connection: close)
            sock.settimeout(bound.remaining(REQUEST_S, floor=READ_FLOOR_S))
            r = c.getresponse()
            chunks = []
            while not r.isclosed():   # a body read whole closes the response (and the socket with it)
                if bound.expired():
                    raise TimeoutError('the bound ended while the body was read')
                sock.settimeout(bound.remaining(REQUEST_S, floor=READ_FLOOR_S))
                chunk = r.read1(65536)
                if not chunk:
                    break
                chunks.append(chunk)
            raw = b''.join(chunks)
            out['end_ns'] = time.monotonic_ns()
            out['status'], out['bytes'] = r.status, len(raw)
            try:
                out['body'] = json.loads(raw) if raw else None
            except ValueError:
                if asked is None:
                    out['error'] = 'body is not JSON'
            if asked is not None:
                out.update(raw=raw, content_range=r.getheader('Content-Range'))
        except (OSError, http.client.HTTPException) as exc:
            out['error'] = f'{type(exc).__name__}: {exc}'[:300]
        finally:
            c.close()
        return out['status'] is not None
    done = bound.call(once)
    if out['status'] is not None and not done.ok:
        out['late'] = True
        out['error'] = f'answered {done.late} s after its bound'
    return out


def answer(op, got, **extra):
    """The sequence entry of one answer: what scale_judge.rebuild_control_clause reads."""
    body = got['body']
    entry = {'op': op, 'status': got['status'], 'code': dig(body, 'code'), 'details_reason': dig(body, 'details', 'reason'),
             'index_status': dig(body, 'projection', 'ui', 'index_status'), 'run_id': None, 'command_id': None,
             'expected_revision': None, 'state': None, 'revision': None, 'error': got.get('error'),
             'start_ns': got.get('start_ns'), 'end_ns': got.get('end_ns'), 'late': got.get('late', False)}
    entry.update(extra)
    return entry


def timer_identity():
    """This orchestrator process: the outer clock's owner (never the host)."""
    start = backfill.start_time(os.getpid())
    return {'pid': os.getpid(), 'start_time': int(start) if start is not None else None}


def read_trace2(path):
    """git's trace2 event stream at `path` (rule 1a): {path, bytes, dev, ino, events, errors}; a missing, oversized or
    unparsable stream is recorded in `errors` (an unwritable target leaves no file: git disables tracing silently)."""
    out = {'path': None if path is None else str(path), 'bytes': None, 'dev': None, 'ino': None, 'events': [],
           'errors': []}
    if path is None:
        out['errors'].append('no trace2 target was named')
        return out
    try:
        with open(path, 'rb') as f:
            st = os.fstat(f.fileno())
            raw = f.read(TRACE2_MAX_BYTES + 1)
    except OSError as exc:
        out['errors'].append(f'{type(exc).__name__}: {exc}'[:300])
        return out
    out.update(bytes=st.st_size, dev=st.st_dev, ino=st.st_ino)
    if len(raw) > TRACE2_MAX_BYTES:
        out['errors'].append(f'over {TRACE2_MAX_BYTES} bytes')
        return out
    for n, line in enumerate(raw.splitlines(), 1):
        try:
            event = json.loads(line)
            if not isinstance(event, dict) or not isinstance(event.get('event'), str) \
                    or not isinstance(event.get('sid'), str):
                raise ValueError('not a trace2 event')
        except ValueError as exc:
            out['errors'].append(f'line {n}: {exc}'[:300])
            continue
        out['events'].append(event)
    return out


class Probe:
    """The facts of one normal clone's probe (see the module text). `end` is the backfill phase's CLOCK_MONOTONIC end;
    `readback` the fixture manifest's readback (its Runs, iterations and attempts name the targets); `work` the
    directory of the children poller's files and `trace2` git's trace2 target of the host's unit (`observe`); `stats` the
    command of `m4_measure stats` without its project."""

    def __init__(self, end, readback, golden=GOLDEN, work=None, trace2=None, stats=None):
        self.end = float(end)
        self.readback = readback
        self.golden = Path(golden)
        self.work = None if work is None else Path(work)
        self.trace2_path = trace2
        self.stats = stats
        self.timer = timer_identity()
        self.host = None
        self.cgroup = None
        self.sequence, self.control = [], []
        self.ready_getrun = None
        self.samples, self.chains, self.errors, self.inputs = [], [], [], []
        self.persisted, self.plans, self.register, self.reference, self.decoded = None, {}, None, {}, None
        self.truncated = {p: False for p in PARTS}
        self.ran = {p: False for p in PARTS}
        self.done = {p: False for p in PARTS}
        self.seconds = {}
        self.failures = []
        self.watermark = None
        self.poller = None
        self.children = {'window': None, 'host_ended_ns': None, 'poll': None,
                         'poller': {'rows': None, 'ready': None, 'stderr': None, 'stderr_tail': None},
                         'prestop': None, 'trace2': None}

    def observe(self, work, trace2):
        """The children poller's directory and git's trace2 target (both inside the release group's private root)."""
        self.work, self.trace2_path = Path(work), trace2

    # -- bounds ---------------------------------------------------------------------------------------------------
    def bound(self, part):
        """The part's bound: PROBE_S from now, never past the phase end minus what still follows (Q15)."""
        reserve = KILL_CLONE_RESERVE_S + (0.0 if part == 'stopped' else NORMAL_READBACK_RESERVE_S)
        return Deadline.after(PROBE_S).earliest(Deadline(self.end - reserve))

    def run_part(self, part, fn, *args):
        """One part, its failure recorded and never raised (the clone stays T03's); `truncated` whenever its bound
        passed, whatever the part returned."""
        self.ran[part] = True
        bound = self.bound(part)
        start = time.monotonic()
        try:
            done = fn(bound, *args)
        except Exception as exc:   # recorded: the probe never fails the clone
            self.failures.append({'part': part, 'error': f'{type(exc).__name__}: {exc}'[-1000:]})
            done = False
        self.done[part] = done is True
        if bound.expired():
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

    # -- the children poller (DC-T10S1-CHILDREN rule 1b) -------------------------------------------------------------
    def _watch(self, bound: Deadline, identity, cgroup, ledger):
        """Start the children poller through the clone's ledger and wait (within POLLER_READY_S and the part's bound)
        for its first poll. False when it could not start or did not report it (recorded)."""
        if ledger is None or self.work is None:
            self.failures.append({'part': 'children', 'error': 'no ledger or work directory: the poller cannot start'})
            return False
        self.work.mkdir(parents=True, exist_ok=True)
        out, ready = self.work / 'child-poll.json', self.work / 'child-poll-ready.json'
        # T10S1-R-304: the poller's stderr in a file of the work directory (the private root's), its tail read into the
        # facts once it ended: a crash leaves its traceback beside its exit code.
        err = self.work / 'child-poll.stderr'
        self.children['poller']['stderr'] = err.name
        for path in (out, ready, err):
            path.unlink(missing_ok=True)
        self.poller = ledger.child('scale-children')
        # The last argument is this process, the poller's starter: it ends with it (child_poll.py, T10S1-R-301).
        with open(err, 'wb') as stderr:
            self.poller.popen([sys.executable, '-I', str(POLLER), str(int(identity[0])), str(int(identity[1])),
                               cgroup or '', str(out), str(ready), str(os.getpid())], kind='scale-children',
                              stop_s=POLLER_STOP_S, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=stderr)
        within = bound.earliest(Deadline.after(POLLER_READY_S))
        seen = within.wait(ready.exists, CHILD_POLL_S)
        self.children['poller']['ready'] = seen.ok
        if not seen.ok:
            self.failures.append({'part': 'children', 'error': 'the poller did not report its first poll'})
        return seen.ok

    def pre_stop(self):
        """Ruling G1's read right before the host's stop: the host's processes, alive or not (recorded, never raised)."""
        if self.host is None:
            return
        try:
            import child_poll
            errors = []
            pids, host = child_poll.source(self.host['pid'], str(self.host['start_time']), self.cgroup, errors)
            alive = [{'pid': pid, 'start_time': child_poll.start_time(pid),
                      'cmdline': (child_poll.cmdline(pid) or b'').decode('utf-8', 'replace')[:500]} for pid in sorted(pids)]
            self.children['prestop'] = {'host_present': host, 'alive': alive, 'errors': errors,
                                        'mono_ns': time.monotonic_ns()}
        except Exception as exc:   # recorded: the probe never fails the clone
            self.failures.append({'part': 'children', 'error': f'pre-stop read: {type(exc).__name__}: {exc}'[-1000:]})

    def host_ended(self):
        """Once the host's stop was proven: the poller ended through its ledger (SIGTERM, then a bounded wait; the rows
        are the outcome), its facts read, and git's trace2 stream of the host's gits read (rules 1, 2 and 5)."""
        if self.poller is None:
            return
        try:
            self.children['host_ended_ns'] = time.monotonic_ns()
            self.children['poller']['rows'] = self.poller.close()
            err = self.work / 'child-poll.stderr'
            if err.exists():
                tail = err.read_bytes()[-POLLER_STDERR_TAIL:].decode('utf-8', 'replace')
                if tail:
                    self.children['poller']['stderr_tail'] = tail
            out = self.work / 'child-poll.json'
            self.children['poll'] = json.loads(out.read_text()) if out.exists() else None
            if self.children['poll'] is None:
                self.failures.append({'part': 'children', 'error': 'the poller wrote no facts',
                                      'stderr_tail': self.children['poller']['stderr_tail']})
        except Exception as exc:   # recorded: the probe never fails the clone
            self.failures.append({'part': 'children', 'error': f'{type(exc).__name__}: {exc}'[-1000:]})
        self.children['trace2'] = read_trace2(self.trace2_path)

    # -- part 1: during the rebuild ---------------------------------------------------------------------------------
    def rebuild(self, host, identity, cgroup=None, ledger=None):
        self.run_part('rebuild', self._rebuild, host, identity, cgroup, ledger)

    def _rebuild(self, bound: Deadline, host, identity, cgroup, ledger):
        self.host = {'pid': identity[0], 'start_time': int(identity[1])}
        self.cgroup = cgroup
        fixture = self.fixture_runs()[0]
        seq = self.sequence

        def get(run, within=bound):
            got = exchange(host, 'GET', f'/v1/runs/{quote(run, safe="")}', within)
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
            """Ruling G2: getRuns, each within SETTLE_S (and the part's bound), until the run is PAUSED or its
            revision moved past the first read's: the last read."""
            within = bound.earliest(Deadline.after(SETTLE_S))
            reads = []

            def read():
                last = get(run, within)
                reads.append(last)
                moved = isinstance(last['revision'], int) and isinstance(reads[0]['revision'], int) \
                    and last['revision'] > reads[0]['revision']
                return last if last['status'] is None or last['state'] == 'PAUSED' or moved else None
            within.wait(read, POLL_S)
            return reads[-1]

        opened = get(fixture)
        self._watch(bound, identity, cgroup, ledger)
        # Rule 2: the window opens here; git starts before this CLOCK_REALTIME reading are listed apart.
        self.children['window'] = {'realtime_ns': time.time_ns(), 'mono_ns': time.monotonic_ns()}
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
            self.pre_stop()

    def _ready(self, bound: Deadline, host):
        fixture = self.fixture_runs()[0]

        def probe():
            got = exchange(host, 'GET', f'/v1/runs/{quote(fixture, safe="")}', bound)
            status = dig(got['body'], 'projection', 'ui', 'index_status')
            if got['status'] == 200 and not got['late'] and dig(status, 'state') == 'ready':
                return {'index_status': status, 'end_ns': got['end_ns'], 'watermark': dig(got['body'], 'watermark')}
            return None
        seen = bound.wait(probe, POLL_S)
        if not seen.ok:
            self.failures.append({'part': 'ready', 'error': 'no getRun showed the index ready within the bound'})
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
            path = f'/v1/runs/{quote(run, safe="")}/inputs?watermark={mark}&limit=100'
            got = exchange(host, 'GET', path, bound)
            if got['status'] is None or got['late']:
                self.failures.append({'part': 'ready', 'path': path, 'error': got.get('error')})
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
        if got['status'] is None or got['late']:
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
            if got['status'] is None or got['late']:
                self.failures.append({'part': 'ready', 'path': path, 'error': got.get('error')})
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
                # DC-T10S1-CHILDREN rule 3: the cancel workspace records persisted for it (each names its git reads).
                records = q(f"SELECT payload_json FROM events WHERE run_id IN ({ids}) AND kind = 'cancel.workspace' "
                            'ORDER BY seq')
                # R-104: the control Run is a new one: the runs table holds the manifest's Runs and it.
                runs = q('SELECT count(*) FROM runs')[0][0]
                self.persisted = {'run_id': run, 'state': state[0][0] if state else None, 'commands': commands,
                                  **dict(zip(scale_judge.DISPATCH_ROWS, rows)),
                                  'workspace_records': [json.loads(r[0]) for r in records], 'runs': runs,
                                  'fixture_runs': sum(self.readback['runs_by_state'].values()),
                                  'fixture_run_ids': self.fixture_runs()}
            self.register = json.loads(self.golden.read_text())
            for stmt, entry in sorted(self.register.items()):
                self.plans[stmt] = [row[-1] for row in q('EXPLAIN QUERY PLAN ' + entry['sql'])]
            self.reference = self._reference(q)
            if self.stats:
                self.decoded = self._decoded(Path(db).parent.parent)
        return True

    def _decoded(self, project):
        """`m4_measure stats` over the stopped clone for the request of each recorded page, in pages.json's order."""
        requests = []
        for path in (page['path'] for chain in self.chains for page in chain['pages']):
            url = urlsplit(path)
            query = dict(parse_qsl(url.query))
            requests.append(dict(query, run_id=unquote(url.path.split('/')[3]), limit=int(query['limit']),
                                 watermark=int(query['watermark'])))
        got = candidate_readback.run_helper([*self.stats, '--project', project], stdin=json.dumps(requests))
        if got.returncode != 0:
            raise candidate_readback.ReadbackError(f'm4_measure stats failed ({got.returncode}): {got.stderr[-500:]}')
        return json.loads(got.stdout)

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
                'children.json': dict(self.children, host=self.host, cgroup=self.cgroup),
                'query-samples.json': {'samples': self.samples, 'ready': self.ready_getrun, 'timer': self.timer,
                                       'host': self.host},
                'pages.json': self.chains, 'errors.json': self.errors, 'inputs.json': self.inputs,
                'explain.json': {'plans': self.plans, 'register': self.register},
                'reference-seqs.json': self.reference, 'decoded.json': self.decoded,
                'probe.json': {'truncated': self.truncated, 'ran': self.ran, 'done': self.done,
                               'seconds': self.seconds, 'failures': self.failures, 'control_runs': self.control,
                               'watermark': self.watermark, 'fixture_runs': self._runs_or_none(),
                               'bounds_s': {'probe': PROBE_S, 'kill_clone_reserve': KILL_CLONE_RESERVE_S,
                                            'normal_readback_reserve': NORMAL_READBACK_RESERVE_S,
                                            'request': REQUEST_S, 'settle': SETTLE_S, 'poller_ready': POLLER_READY_S,
                                            'poller_stop': POLLER_STOP_S,
                                            'child_gap_max': scale_judge.CHILD_GAP_MAX_S}}}

    def _runs_or_none(self):
        try:
            return self.fixture_runs()
        except (KeyError, TypeError, IndexError):
            return None


def clauses(raw):
    """scale_judge's results from the raw files' values (read back from disk by `finish`): facts only. Clauses (4) and
    (5) count as cut short when any part's bound passed, a part never ran, or the ready or stopped part did not
    complete (its failure recorded)."""
    probe = raw['probe.json']
    done = probe.get('done') or {}
    truncated = any(v is not False for v in probe['truncated'].values()) or not all(probe['ran'].values()) \
        or done.get('ready') is not True or done.get('stopped') is not True
    samples = raw['query-samples.json']
    return {
        'rebuild_control': scale_judge.rebuild_control_clause(raw['rebuild.json'], raw['control-readback.json'],
                                                              raw['children.json']),
        'query_p95': scale_judge.query_p95_clause(samples['samples'], samples['ready'], samples['timer'],
                                                  samples['host'], truncated),
        'paging': scale_judge.paging_clause([dict(c, pages=[{k: v for k, v in p.items() if k != 'path'}
                                                            for p in c['pages']]) for c in raw['pages.json']],
                                            raw['reference-seqs.json'], raw['errors.json'], raw['inputs.json'],
                                            truncated, probe['fixture_runs']),
        'decoded': scale_judge.decoded_clause(raw['pages.json'], raw['decoded.json'], truncated),
        'explain': scale_judge.explain_clause(raw['explain.json']['plans'], raw['explain.json']['register']),
    }


class SourceMissing(Exception):
    """A source file of clause (1) or (2) is not in the evidence directory (yet): that clause is NOT_RUN."""


def release_clauses(evidence, probe):
    """Clauses (1) and (2) from the phase, fixture and clone records already in the evidence directory (R-108):
    ({'fixture': result, 'backfill': result}, {relative path: sha256 of every source read}). A missing source makes its
    clause NOT_RUN naming the path, never PASS; m4/phases/backfill.json is the phase runner's record, written after
    this phase returns. Preserve that NOT_RUN observation here. finish_backfill records the later judgement separately."""
    import collect
    evidence = Path(evidence)
    sources = {}

    def read(rel):
        path = evidence / rel
        if not path.is_file():
            raise SourceMissing(rel)
        data = path.read_bytes()
        sources[rel] = collect.sha256_file(path)
        return data

    def parsed(rel):
        return json.loads(read(rel))

    def lines(rel):
        return [json.loads(line) for line in read(rel).splitlines() if line.strip()]

    out = {}
    try:
        fixture = collect.read_bound(evidence, evidence / 'm4/fixture.json')['fixture'] \
            if (evidence / 'm4/fixture.json').is_file() else None
        if fixture is None:
            raise SourceMissing('m4/fixture.json')
        sources['m4/fixture.json'] = collect.sha256_file(evidence / 'm4/fixture.json')
        read('m4/fixture/manifest.json')
        facts = {'reference_digest': fixture.get('digest'), 'manifest_sha256': sources['m4/fixture/manifest.json'],
                 'manifest': parsed('m4/fixture/manifest.json'),
                 'listings': [lines('m4/fixture/listing-1.jsonl'), lines('m4/fixture/listing-2.jsonl')],
                 'readback': parsed('m4/fixture/readback.stdout'),
                 'integrity': {c: parsed(f'm4/fixture/{c}-integrity.stdout').get('integrity_check')
                               for c in scale_judge.CLONES}}
        out['fixture'] = scale_judge.fixture_clause(parsed(FIXTURE_PHASE), parsed('m4/fixture/record.json')['record'],
                                                    facts)
    except SourceMissing as exc:
        out['fixture'] = scale_judge.result('NOT_RUN', 'SOURCE_MISSING', path=str(exc))
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
        out['fixture'] = scale_judge.result('FAIL', 'OBSERVATION_INVALID', error=f'{type(exc).__name__}: {exc}'[:500])
    try:
        clones = {c: collect.read_bound(evidence, evidence / f'm4/backfill/{c}.json')['backfill']
                  for c in scale_judge.CLONES if (evidence / f'm4/backfill/{c}.json').is_file()}
        for c in scale_judge.CLONES:
            if c not in clones:
                raise SourceMissing(f'm4/backfill/{c}.json')
            sources[f'm4/backfill/{c}.json'] = collect.sha256_file(evidence / f'm4/backfill/{c}.json')
        out['backfill'] = scale_judge.backfill_clause(parsed(BACKFILL_PHASE), clones, probe.readback,
                                                      list(probe.control))
    except SourceMissing as exc:
        out['backfill'] = scale_judge.result('NOT_RUN', 'SOURCE_MISSING', path=str(exc))
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
        out['backfill'] = scale_judge.result('FAIL', 'OBSERVATION_INVALID', error=f'{type(exc).__name__}: {exc}'[:500])
    return out, sources


def finish(evidence, probe):
    """Write the probe's raw files under m4/scale/, read them back, judge clauses (3)-(5) from what was read and clauses
    (1) and (2) from the records already written (release_clauses), and bind everything into m4/scale/record.json
    (gate/mode as fixture_verify sets them). The record lists; the phase that asked decides by it (S2D-R8)."""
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
    early, sources = release_clauses(evidence, probe)
    record = {'gate': gate, 'mode': 'gate' if gate else 'component', 'clauses': dict(early, **clauses(raw)),
              'sources': sources,
              'control_runs': raw['probe.json']['control_runs'], 'truncated': raw['probe.json']['truncated'],
              'seconds': raw['probe.json']['seconds'], 'failures': raw['probe.json']['failures'],
              'bounds_s': raw['probe.json']['bounds_s']}
    return collect.subrecord(evidence, 'scale', record, paths)


def worse(first, second):
    """The worse of two verdicts of one clause, the first of two that are as bad. Only the status PASS is none, whatever the
    reason; a verdict that is not PASS has a reason to say (T10S4A-R-102)."""
    def bad(clause):
        return 0 if clause['status'] == 'PASS' else 1 if clause['status'] == 'NOT_RUN' else 2
    clause = max((c for c in (first, second) if c is not None), key=bad)
    if bad(clause) and not (isinstance(clause.get('reason'), str) and clause['reason'].strip()):
        clause = dict(clause, reason='CLAUSE_NOT_PASS')
    return clause


def _digests(evidence, phase_path):
    """{source of clause (2): sha256} of the files as they are now; one that cannot be read is not named."""
    import collect
    out = {}
    for rel in ('.m4-run.json', phase_path, *BACKFILL_SOURCES):
        try:
            collect.relative(evidence, evidence / rel)
            out[rel] = collect.sha256_file(evidence / rel)
        except (OSError, collect.CollectError):
            pass
    return out


def finish_backfill(evidence, held=None, fail=lambda clause: None, *, before_stop=False):
    """Publish clause (2) beside the phase record that is on the disk: ONE verdict, ONE pair (T10S4A-R-102). `held['clause']`
    is the verdict so far (None: none was taken); it is taken once more here, and the worse of the two is final. One that
    is not PASS goes to `fail` first, which writes the phase as failed (and never raises), and then the clause is published
    with the digests of the files as they are after it. A publication of the same phase again (`held['final']`: a cancel
    came during it) takes no third verdict: it binds the same one to the new record. Never patch the in-phase scale record."""
    import collect
    evidence = Path(evidence)
    held = {} if held is None else held
    again = held.get('final', False)
    target = evidence / 'm4/scale' / ('backfill-timeout-clause.json' if before_stop else 'backfill-clause.json')
    if not again and (target.exists() or target.is_symlink()):
        raise collect.CollectError('backfill clause already recorded')
    phase_path = BACKFILL_PHASE
    if before_stop:
        # PHASE_TIMEOUT is published immediately, then replaced with the stop details. Keep the first bytes
        # separately so both judgements stay verifiable and neither has to overwrite an existing clause.
        phase_path = 'm4/scale/backfill-timeout-phase.json'
        source = evidence / BACKFILL_PHASE
        collect.relative(evidence, source)
        target.parent.mkdir(parents=True, exist_ok=True)
        with (evidence / phase_path).open('xb') as snapshot:
            snapshot.write(source.read_bytes())
    sources = None
    if not again:
        clause, sources = judge_backfill(evidence, phase_path=phase_path)
        held.update(clause=worse(held.get('clause'), clause), final=not before_stop)
    if held['clause']['status'] != 'PASS':
        fail(held['clause'])
        sources = None
    try:
        collect.bound_json(evidence, target, {'clause': held['clause'], 'sources': sources or _digests(evidence, phase_path)})
    except Exception as exc:
        # No PASS stays beside a phase that this fails, should the file have come to its place and the phase not.
        held['clause'] = {'status': 'FAIL', 'reason': f'CLAUSE_WRITE: {type(exc).__name__}: {exc}'[:500]}
        target.unlink(missing_ok=True)
        raise


def judge_backfill(evidence, phase=None, phase_path=BACKFILL_PHASE):
    """(clause (2), {source: sha256}) from the records there; `phase`: the phase record that is about to be published."""
    import collect
    evidence = Path(evidence)
    sources = {}

    def read(rel, *, bound=True):
        # As in collect.read_bound, require a local file and this execution. Hash exactly the bytes we parse.
        path = evidence / rel
        if not path.is_file():
            raise SourceMissing(rel)
        collect.relative(evidence, path)
        data = path.read_bytes()
        sources[rel] = hashlib.sha256(data).hexdigest()
        value = json.loads(data)
        if bound and value['run'] != run:
            raise collect.CollectError(f'{rel}: old run identity')
        return value

    try:
        run = collect.begin(evidence)
        sources['.m4-run.json'] = collect.sha256_file(evidence / '.m4-run.json')
        phase = phase or read(phase_path)
        if phase['phase'] != 'backfill':
            raise ValueError('wrong phase')
        scale = read('m4/scale/record.json')['record']
        fixture = read('m4/fixture.json')['fixture']
        manifest = 'm4/fixture/manifest.json'
        readback = read(manifest, bound=False)['readback']
        paths = {c: f'm4/backfill/{c}.json' for c in scale_judge.CLONES}
        clones = {c: read(path)['backfill'] for c, path in paths.items()}
        if fixture['manifest']['path'] != manifest or fixture['manifest']['sha256'] != sources[manifest]:
            raise collect.CollectError('fixture manifest reference differs')
        # These inputs were already bound at finish. Do not mix the probe's control Runs with changed facts.
        for rel in ('m4/fixture.json', manifest, *paths.values()):
            if scale['sources'][rel] != sources[rel]:
                raise collect.CollectError(f'{rel}: digest changed since scale probe')
        clause = scale_judge.backfill_clause(phase, clones, readback, scale['control_runs'])
    except SourceMissing as exc:
        clause = scale_judge.result('NOT_RUN', 'SOURCE_MISSING', path=str(exc))
    except Exception as exc:   # whatever it is, it is no verdict that passes (T10S4A-R-102)
        clause = scale_judge.result('FAIL', 'OBSERVATION_INVALID', error=f'{type(exc).__name__}: {exc}'[:500])
    return clause, sources


def failed(evidence, exc):
    """A scale record that could not be written: the error kept beside it (S2D-R8: its phase fails)."""
    out = Path(evidence) / 'm4/scale'
    out.mkdir(parents=True, exist_ok=True)
    (out / 'failed.txt').write_text(f'{type(exc).__name__}: {exc}'[-4000:] + '\n')

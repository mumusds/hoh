"""M4-T10 S1: pure evaluators of TEST-064-01's release-scale clauses (1)-(5) (AC-064-01; CR-028 §5.1; ADR-042 §9).

(1) fixture_clause: fixture_verify <= 600 s, the manifest digest equal to m4_reference.fixture, no unregistered file
    in the fixture root (-wal/-shm/-journal included), each item's hash and the readback equal to the manifest, the
    readback's own counts (100 Runs x 10 rounds, >= 1,000,000 events, 10,000 x 16 KiB registered objects) and
    integrity_check = ok on both clones; a missing fixture is FAIL, never SKIPPED.
(2) backfill_clause: both clones and the stop/restart within <= 600 s, each first open listed, the kill at
    0 < indexed_through < H, the resume without resetting the clock, kill->reconcile and host-ready <= 30 s without the
    full index, the new control/reconcile events listed apart, both clones' final index equal at the same H.
(3) rebuild_control_clause: during the rebuild Pause/Cancel answer 202 and persist, getRun says rebuilding (200) and
    the paging routes answer 503 DB_BUSY index_rebuilding (CR-044 CR044-104); the control Run is new, dispatched
    nothing and ended CANCELLED with its cancel workspace record persisted; every git the host started in the window is
    one of the cancel workspace records' git reads (git's own trace2 stream), and every process a poll of the host saw
    is one of those gits (lead rulings G1, G2; DC-T10S1-CHILDREN).
(4) paging_clause and explain_clause: pages <= limit, <= 256 KiB, seq complete against the authoritative events at
    the chain's H, H fixed per chain, the error codes of both routes, one empty input page per fixture Run; the plans
    of every registered statement a timeline request runs use their named indexes, with no table scan and no temporary
    B-tree.
(5) query_p95_clause: per filter and limit >= 100 samples after the index is ready, p95 <= 500 ms on the outer HTTP
    clock of a timer that is not the host.

Each function takes facts the caller read from retained raw files and records (each verified by
collect.checked_file) and returns derive.result(): PASS only when the facts prove every obligation; a missing or
malformed fact is FAIL with its reason, never a PASS. No function reads the `status` of a record it judges, opens a
file, starts a process or reads a clock. The AC's numbers are module constants, not parameters. Nothing here registers
an obligation: derive.REQUIRED['TEST-064-01']['release'] stays None, so no result here becomes a test row (S1 closes
no AC; S4 wires them).
"""
from __future__ import annotations
import calendar
import json
import re

from derive import result
import judge

# AC-064-01 Then: "fixture_verify≤600s", "backfill阶段含两克隆/停机重启总计≤600s".
CAP_S = 600
# AC-064-01 Then: "100Run×10轮、≥1,000,000事件、10,000×16KiB已登记对象".
FIXTURE_RUNS = 100
FIXTURE_ROUNDS = 10
FIXTURE_EVENTS = 1_000_000
FIXTURE_OBJECTS = 10_000
FIXTURE_OBJECT_BYTES = 16 * 1024
TERMINAL = ('CANCELLED', 'COMPLETED', 'FAILED', 'INCOMPLETE')
CLONES = ('backfill-normal', 'backfill-kill')
# The clauses of the scale record that decide the backfill phase (S2D-R8): all but the early `backfill`.
SCALE_CLAUSES = ('decoded', 'explain', 'fixture', 'paging', 'query_p95', 'rebuild_control')
SIDECARS = ('-wal', '-shm', '-journal')
# CR042-402: recorded, never judged.
READBACK_NOT_JUDGED = ('journal_mode_immutable',)
# AC-064-01 Then: "各首次open单列", "kill→reconcile和host-ready各≤30s"; CR-028 l.317 "首次ready≤30s".
FIRST_READY_S = 30
KILL_RECONCILE_S = 30
KILL_READY_S = 30
CLOCK_TOLERANCE_S = 1e-6   # float rounding of index_ready_mono - t0_mono against the recorded index_ready_s
# AC-064-01 Then "新增控制/reconcile事件单列": what a host start writes after H besides a control Run's events. The
# diagnostics count equals the fixture's attempt.tracking count (lead notes D-R23-6, Q10): a count from the readback,
# never a literal.
RECONCILE_KINDS = ('reconcile.completed', 'reconcile.started')
DIAGNOSTIC_KIND = 'runner.diagnostic'
TRACKING_KIND = 'attempt.tracking'
HEADS_TABLE = 'ui_task_heads'
# CR-044 CR044-104: getRun keeps 200 with this marker while the index rebuilds; paging answers 503.
REBUILDING = {'state': 'rebuilding', 'generation': None, 'indexed_through': None}
COMMANDS = ('StartRun', 'PauseRun', 'CancelRun')
PAGING_OPS = ('timeline_run', 'timeline_project', 'inputs')
CONTROL_STATES = ('CANCEL_REQUESTED', 'CANCELLED')
# T10S1-R-302: and its state at the stopped clone is CANCELLED, with at least one cancel workspace record (as the debug
# gate requires). REQ-043 keeps a Run CANCEL_REQUESTED only while a process group of its still lives (a timeout is not a
# cancel) and writes CANCELLED in one transaction with the workspace record; the control Run dispatches nothing, so no
# group of it can live: CANCEL_REQUESTED at the stopped clone means its cancel never completed.
CANCELLED = 'CANCELLED'
STALE = (409, 'STALE_REVISION')
# Lead ruling G1: what the control Run may leave behind: none of these rows, and no host child but the cancel workspace
# record's git reads (crates/hoh-app/src/host/control.rs `git` and `workspace_within`), each argv exactly.
DISPATCH_ROWS = ('tasks', 'attempts', 'sessions', 'leases')
GIT_PREFIX = ('git', '--no-optional-locks', '-c', 'core.fsmonitor=false')
# DC-T10S1-CHILDREN rule 3: workspace_within runs these in this order, the diff against HEAD (or git's empty tree when
# HEAD is unreadable); a git that fails ends the record there, its error naming that git ("git <args>: exit status: N").
WORKSPACE_GIT_DIFF = ('diff', '--binary', '--no-ext-diff', '--no-textconv')   # then HEAD's (or the empty tree's) id
EMPTY_TREE = '4b825dc642cb6eb9a060e54bf8d69288fbee4904'
OBJECT_ID = re.compile(r'[0-9a-f]{40}|[0-9a-f]{64}')
WORKSPACE_ERROR = re.compile(r'git (?P<args>.+): exit status: -?[0-9]+')
# DC-T10S1-CHILDREN rule 5: the largest gap between two consecutive polls of the host's processes.
CHILD_GAP_MAX_S = 0.050
CHILD_GAP_MAX_NS = int(CHILD_GAP_MAX_S * 1_000_000_000)
# Rule 6, stated with every PASS of clause (3).
CHILD_LIMIT = ('a non-git process that starts and ends inside one poll gap (at most largest_gap_ns) is not seen; an '
               'agent process lives for seconds, and the persisted facts (no Attempt, session, lease or task) prove '
               'no dispatch independently')
TRACE2_END = ('exit',)
# AC-064-01 Then "查询p95≤500ms"; When "按Run/iteration/attempt各查100页，limit100/500" (Q3: per filter and limit; Q4:
# the AC's own enumeration of filters); CR-028 l.300 "每种过滤与每种块≥100次；不能只量renderer".
QUERY_P95_LIMIT_NS = 500_000_000
QUERY_MIN_SAMPLES = 100
FILTERS = ('run', 'iteration', 'attempt')
LIMITS = (100, 500)
OUTER_HTTP = 'outer_http'   # Q13: the orchestrator's CLOCK_MONOTONIC around one HTTP request (judge.OUTER_CLOCK is the TUI's)
# AC-064-01 Then "每页描述反序列化≤500/正文≤256KiB"; contracts/openapi.json TimelinePage.
PAGE_BODY_BYTES = 256 * 1024
DECODED_MAX = 500
# AC-064-01 Then "EXPLAIN用指定索引，无全库加载": every registered statement one timeline request runs (crates/hoh-core/src/
# persistence/timeline.rs query_in_tx, validate_cross_run, fetch_window; ui.rs status_counted, tail_hidden_counted).
EXPLAIN_REQUIRED = ('AttemptRun', 'AttemptSessionAfter', 'AttemptSessionBefore', 'AttemptSessionBound', 'AttemptTurn',
                    'DeliveredInputs', 'DeliveredPayload', 'IterationRange', 'IterationRun', 'LegacyIterationRun', 'RunExists',
                    'ServingGeneration', 'TailKind', 'TailReconcile', 'TailResumed', 'TimelineAttempt', 'TimelineIteration',
                    'TimelineRun', 'Watermark')
# AC-064-01 Then: the error answers of both routes and the missing Run.
ERRORS = {('project', 'limit0'): (400, 'QUERY_INVALID'), ('project', 'limit501'): (400, 'QUERY_INVALID'),
          ('run', 'limit0'): (404, 'BAD_REQUEST'), ('run', 'limit501'): (404, 'BAD_REQUEST'),
          ('run', 'unknown_run'): (404, 'RUN_NOT_FOUND'), ('inputs', 'unknown_run'): (404, 'RUN_NOT_FOUND')}
# AC-064-01 Then "旧二进制遇新user_version返回78且DB不变" (S4 R3.3): the line both the old release and this one say.
VERSION_REFUSAL = re.compile(r'database schema version (\d+) is newer than this binary supports \((\d+)\)')
OLD_SCHEMA = 2   # what the release supports whose digest the manifest pins, exactly (T10S4A-R-110)
_INVALID = (KeyError, TypeError, ValueError, AttributeError, IndexError)


def _num(value) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool)


def _int(value) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _guard(fn):
    def wrapped(*args):
        try:
            return fn(*args)
        except _INVALID as exc:
            return result('FAIL', 'OBSERVATION_INVALID', error=str(exc)[:500])
    wrapped.__name__, wrapped.__doc__ = fn.__name__, fn.__doc__
    return wrapped


@_guard
def fixture_clause(phase, record, facts):
    """Clause (1). `phase`: m4/phases/fixture_verify.json (elapsed_seconds, limit_seconds); `record`: the `record` of
    m4/fixture/record.json (`copied`); `facts`: {reference_digest (m4_reference.fixture), manifest_sha256 (of the
    retained manifest.json), manifest (parsed), listings ([listing-1 rows, listing-2 rows]), readback (the helper's
    readback.stdout), integrity ({clone: integrity_check rows})}. A missing phase or record is FIXTURE_MISSING (FAIL)."""
    if not isinstance(phase, dict) or not isinstance(record, dict) or not isinstance(facts, dict):
        return result('FAIL', 'FIXTURE_MISSING')
    elapsed, limit = phase['elapsed_seconds'], phase['limit_seconds']
    if not _num(elapsed) or not _num(limit) or elapsed < 0 or limit <= 0:
        return result('FAIL', 'OBSERVATION_INVALID', error='elapsed_seconds/limit_seconds')
    bound = min(CAP_S, limit)
    if elapsed > bound:
        return result('FAIL', 'FIXTURE_ELAPSED', elapsed_s=elapsed, bound_s=bound)
    ref, got = facts['reference_digest'], facts['manifest_sha256']
    if not isinstance(ref, str) or not judge.SHA256.fullmatch(ref) or got != ref:
        return result('FAIL', 'FIXTURE_DIGEST', reference=str(ref)[:80], manifest=str(got)[:80])
    listed = {f['path']: f for f in facts['manifest']['files']}
    listings = facts['listings']
    if not isinstance(listings, list) or len(listings) != 2:
        return result('FAIL', 'OBSERVATION_INVALID', error='two listings expected')
    for number, rows in enumerate(listings, 1):
        seen = {}
        for row in rows:
            path = row['path']
            if path == 'manifest.json':
                continue
            if row['type'] != 'file' or path.endswith(SIDECARS) or path not in listed:
                return result('FAIL', 'FIXTURE_UNLISTED', listing=number, path=str(path)[:200])
            seen[path] = row
        missing = sorted(set(listed) - set(seen))
        if missing:
            return result('FAIL', 'FIXTURE_ITEM', why='missing', listing=number, paths=missing[:5])
        sizes = [p for p, row in seen.items() if row['bytes'] != listed[p]['bytes']]
        if sizes:
            return result('FAIL', 'FIXTURE_ITEM', why='size', listing=number, paths=sorted(sizes)[:5])
    copied = {c['path']: c for c in record['copied']}
    project = sorted(p for p in listed if p.startswith('project/'))
    if not project or sorted(copied) != project:
        return result('FAIL', 'FIXTURE_ITEM', why='copied', missing=sorted(set(project) - set(copied))[:5],
                      extra=sorted(set(copied) - set(project))[:5])
    hashes = [p for p in project if (copied[p]['sha256'], copied[p]['bytes']) != (listed[p]['sha256'], listed[p]['bytes'])]
    if hashes:
        return result('FAIL', 'FIXTURE_ITEM', why='hash', paths=hashes[:5])
    rb, expected = facts['readback'], facts['manifest']['readback']
    differ = [k for k in sorted(set(rb) | set(expected)) if k not in READBACK_NOT_JUDGED and rb.get(k) != expected.get(k)]
    if differ:
        return result('FAIL', 'FIXTURE_READBACK', fields=differ[:10])
    counts, short = fixture_counts(rb)
    if short:
        return result('FAIL', 'FIXTURE_COUNTS', counts=counts, short=short)
    integrity = facts['integrity']
    for clone in CLONES:
        if integrity.get(clone) != [['ok']]:
            return result('FAIL', 'FIXTURE_INTEGRITY', clone=clone, rows=str(integrity.get(clone))[:200])
    return result('PASS', elapsed_s=elapsed, bound_s=bound, counts=counts)


@_guard
def old_binary_clause(facts):
    """S4 R3.3: the pinned old release refuses an upgraded database (fixture_verify.Verifier.old_binary's facts; None: the
    debug subcase that upgrades one did not run)."""
    if facts is None:
        return result('NOT_RUN', 'NO_UPGRADED_DATABASE')
    binary = facts['binary']
    if not judge.SHA256.fullmatch(binary['pinned']) or binary['sha256'] != binary['pinned']:
        return result('FAIL', 'OLD_BINARY_DIGEST', binary=binary)   # it was not started: there are no other facts
    database = facts['database']
    says = VERSION_REFUSAL.search(facts['stderr'])
    if facts['exit'] != 78 or says is None:
        return result('FAIL', 'OLD_BINARY_NOT_REFUSED', exit=facts['exit'], stderr=facts['stderr'][-500:])
    found, supported = map(int, says.groups())
    if found != database['version'] or supported >= found or supported != OLD_SCHEMA:
        return result('FAIL', 'OLD_BINARY_VERSIONS', found=found, supported=supported, upgraded=database['version'])
    if database['before'] != {'state.db': database['sha256']} or database['after'] != database['before']:
        return result('FAIL', 'OLD_BINARY_DATABASE_CHANGED', before=database['before'], after=database['after'])
    return result('PASS', found=found, supported=supported)


def fixture_counts(rb):
    """The AC's scale from the helper's readback alone: ({name: value}, [short names])."""
    runs = rb['runs_by_state']
    per_run = {}
    for run, number, _candidate, _verdict, start, close, _iteration in rb['iterations']:
        if _int(start) and _int(close) and close > start:
            per_run.setdefault(run, set()).add(number)
    rounds = sorted({len(n) for n in per_run.values()})
    sixteen = str(FIXTURE_OBJECT_BYTES)
    counts = {'runs': sum(runs.values()), 'terminal_runs': sum(v for k, v in runs.items() if k in TERMINAL),
              'runs_with_rounds': len(per_run), 'rounds_per_run': rounds,
              'unclosed_rounds': len(rb['iteration_rows_unclosed']),
              'events': sum(rb['events_by_kind'].values()), 'max_seq': rb['max_seq'],
              'objects_16k': rb['artifacts_by_bytes'].get(sixteen, 0),
              'objects_16k_referenced': rb['references']['referenced_by_bytes'].get(sixteen, 0),
              'object_files_missing': len(rb['objects']['missing']),
              'object_files_mismatched': len(rb['objects']['mismatched'])}
    need = {'runs': counts['runs'] == FIXTURE_RUNS, 'terminal_runs': counts['terminal_runs'] == FIXTURE_RUNS,
            'runs_with_rounds': counts['runs_with_rounds'] == FIXTURE_RUNS,
            'rounds_per_run': rounds == [FIXTURE_ROUNDS] and all(n == set(range(1, FIXTURE_ROUNDS + 1))
                                                                 for n in per_run.values()),
            'unclosed_rounds': counts['unclosed_rounds'] == 0,
            'events': counts['events'] >= FIXTURE_EVENTS and _int(rb['max_seq']) and rb['max_seq'] >= FIXTURE_EVENTS,
            'objects_16k': counts['objects_16k'] >= FIXTURE_OBJECTS,
            'objects_16k_referenced': counts['objects_16k_referenced'] >= FIXTURE_OBJECTS,
            'object_files_missing': counts['object_files_missing'] == 0,
            'object_files_mismatched': counts['object_files_mismatched'] == 0}
    return counts, sorted(k for k, ok in need.items() if not ok)


def unpassed(clauses, enospc_round):
    """S2D-R8: [what of the backfill phase's release clauses is not PASS], from the scale record's clauses and the ENOSPC
    round's field: a list whatever they are. Each of SCALE_CLAUSES must be there. The early `backfill` clause is not one: it
    is judged from the phase's own record (phases.py)."""
    given = clauses if isinstance(clauses, dict) else {}
    named = {f'scale.{name}': given.get(name, {'reason': 'MISSING'}) for name in sorted({*SCALE_CLAUSES, *given} - {'backfill'})}
    named['enospc'] = enospc_round
    bad = []
    for name, clause in named.items():
        clause = clause if isinstance(clause, dict) else {'reason': 'OBSERVATION_INVALID'}
        if clause.get('status') != 'PASS':
            bad.append(f'{name}: {clause.get("reason") or "NOT_RUN"}')
    return bad


@_guard
def backfill_clause(phase, clones, fixture_readback, control):
    """Clause (2). `phase`: m4/phases/backfill.json (elapsed_seconds, limit_seconds); `clones`: {clone name: the
    `backfill` record of m4/backfill/<clone>.json}; `fixture_readback`: the manifest's readback (max_seq = H,
    events_by_kind, tasks_by_role_state); `control`: the control Run ids the S1 probe recorded (normal clone only).
    integrity_s (taken after the rebind UPDATE, before t0) is listed per clone inside the phase total (Q12, D-R23-2)."""
    if not isinstance(phase, dict) or not isinstance(clones, dict) or any(c not in clones for c in CLONES):
        return result('FAIL', 'BACKFILL_CLONE_MISSING', clones=sorted(clones) if isinstance(clones, dict) else None)
    if not isinstance(control, list) or not all(isinstance(r, str) and r for r in control):
        return result('FAIL', 'OBSERVATION_INVALID', error='control run ids')
    elapsed, limit = phase['elapsed_seconds'], phase['limit_seconds']
    if not _num(elapsed) or not _num(limit) or elapsed < 0 or limit <= 0:
        return result('FAIL', 'OBSERVATION_INVALID', error='elapsed_seconds/limit_seconds')
    bound = min(CAP_S, limit)
    h = fixture_readback['max_seq']
    normal, kill = clones['backfill-normal'], clones['backfill-kill']
    spans = {}
    for name in CLONES:
        rec = clones[name]
        t0, stop, integrity = rec['t0_mono'], rec['stop']['mono'], rec['project_row']['integrity_s']
        if not _num(t0) or not _num(stop) or stop < t0 or not _num(integrity) or integrity < 0:
            return result('FAIL', 'OBSERVATION_INVALID', error=f'{name}: t0/stop/integrity_s')
        spans[name] = {'t0_mono': t0, 'stop_mono': stop, 'span_s': stop - t0, 'integrity_s': integrity,
                       'first_ready_s': rec.get('first_ready_s')}
    listed = sum(s['span_s'] + s['integrity_s'] for s in spans.values())
    if elapsed > bound:
        return result('FAIL', 'BACKFILL_ELAPSED', elapsed_s=elapsed, bound_s=bound, spans=spans)
    if listed > elapsed:
        return result('FAIL', 'BACKFILL_SPANS', elapsed_s=elapsed, listed_s=listed, spans=spans)
    for name in CLONES:
        first = clones[name]['first_ready_s']
        if not _num(first) or not 0 <= first <= FIRST_READY_S:
            return result('FAIL', 'BACKFILL_FIRST_READY', clone=name, first_ready_s=first)
        if clones[name]['failures'] != []:
            return result('FAIL', 'BACKFILL_CLONE_FAILURES', clone=name,
                          codes=[f.get('code') for f in clones[name]['failures']][:10])
    if not _num(normal['index_ready_s']):
        return result('FAIL', 'BACKFILL_NOT_READY', clone='backfill-normal')
    trigger = kill['trigger']
    through, target = trigger['indexed_through'], trigger['target_watermark']
    # "中断发生于0<indexed_through<H": below the fixture's H and below the rebuild's own target.
    if not _int(through) or not _int(target) or not _int(h) or not 0 < through < h or through >= target or target < h:
        return result('FAIL', 'BACKFILL_KILL_POINT', indexed_through=through, target_watermark=target, h=h)
    for key, limit_s in (('kill_reconcile_s', KILL_RECONCILE_S), ('kill_ready_s', KILL_READY_S)):
        if not _num(kill[key]) or not 0 <= kill[key] <= limit_s:
            return result('FAIL', 'BACKFILL_KILL_BOUND', field=key, value=kill[key], limit_s=limit_s)
    point = kill['checkpoint']
    if point['g_r'] != point['g_kill'] or not _int(point['T_r']) or not _int(point['P_last']) \
            or point['T_r'] < point['P_last'] or point['ready_r'] is not False or point['P_seen'] != through:
        return result('FAIL', 'BACKFILL_RESUME', checkpoint=point)
    # "断点续跑不重置计时": the kill clone's index_ready_s is counted from its t0 across the kill: it equals the time
    # index_ready=true was read (index_ready_mono) minus t0_mono, and that read follows the restarted host's ready.
    ready_mono, ready_s = kill.get('index_ready_mono'), kill['index_ready_s']
    restarted = kill['kill_mono'] + kill['kill_ready_s']
    if not _num(ready_mono) or not _num(ready_s) or abs((ready_mono - kill['t0_mono']) - ready_s) > CLOCK_TOLERANCE_S \
            or not ready_mono > restarted:
        return result('FAIL', 'BACKFILL_CLOCK_RESET', index_ready_s=ready_s, index_ready_mono=ready_mono,
                      t0_mono=kill['t0_mono'], restarted_ready_mono=restarted)
    tracking = fixture_readback['events_by_kind'].get(TRACKING_KIND, 0)
    apart = {}
    for name in CLONES:
        inv = clones[name]['invariants']
        split = inv.get('control', {'runs': [], 'events_by_kind': {}})
        expected = control if name == 'backfill-normal' else []
        if sorted(split['runs']) != sorted(expected):
            return result('FAIL', 'BACKFILL_CONTROL_RUNS', clone=name, recorded=sorted(expected),
                          readback=sorted(split['runs']))
        added, own = inv['events_after_upgrade_by_kind'], split['events_by_kind']
        if any(not _int(v) or v < 0 or v > added.get(k, 0) for k, v in own.items()):
            return result('FAIL', 'OBSERVATION_INVALID', error=f'{name}: control events exceed the events after H')
        rest = {k: v - own.get(k, 0) for k, v in added.items() if v - own.get(k, 0)}
        unlisted = sorted(k for k in rest if k not in RECONCILE_KINDS + (DIAGNOSTIC_KIND,))
        if unlisted:
            return result('FAIL', 'BACKFILL_UNLISTED_KIND', clone=name, kinds={k: rest[k] for k in unlisted})
        if rest.get(DIAGNOSTIC_KIND, 0) != tracking:
            return result('FAIL', 'BACKFILL_DIAGNOSTICS', clone=name, diagnostics=rest.get(DIAGNOSTIC_KIND, 0),
                          attempt_tracking=tracking)
        apart[name] = {'reconcile': {k: rest.get(k, 0) for k in RECONCILE_KINDS}, 'diagnostics': rest.get(DIAGNOSTIC_KIND, 0),
                       'control': own, 'control_rows': split.get('rows', {})}
    index = {name: clones[name]['index'] for name in CLONES}
    for name, ix in index.items():
        if ix['h'] != h or ix['complete'] is not True:
            return result('FAIL', 'BACKFILL_INDEX', clone=name, h=ix['h'], expected_h=h, complete=ix['complete'])
    if not isinstance(index['backfill-normal']['digest'], str) \
            or index['backfill-normal']['digest'] != index['backfill-kill']['digest']:
        return result('FAIL', 'BACKFILL_INDEX', why='digests differ',
                      digests={n: ix['digest'] for n, ix in index.items()})
    tasks = sum(fixture_readback['tasks_by_role_state'].values())
    heads = {n: ix['tables'][HEADS_TABLE] for n, ix in index.items()}
    if any(hd['rows'] != tasks for hd in heads.values()) or heads[CLONES[0]]['sha256'] != heads[CLONES[1]]['sha256']:
        return result('FAIL', 'BACKFILL_HEADS', heads=heads, tasks=tasks)
    return result('PASS', elapsed_s=elapsed, bound_s=bound, spans=spans, listed_s=listed, apart=apart,
                  index={'h': h, 'digest': index['backfill-normal']['digest']},
                  heads={'rows': tasks, 'histogram': {n: clones[n].get('heads_histogram') for n in CLONES}})




def workspace_reads(record):
    """The exact argv of every git one cancel workspace record ran (crates/hoh-app/src/host/control.rs
    workspace_within), in order: both rev-parses, the diff against the record's head (git's empty tree when it is
    null), ls-files, status; a record with an error stops at the git its error names. None when the record cannot be
    accounted for (no dict, a head that is no object id, an error naming no git of the record)."""
    if not isinstance(record, dict):
        return None
    head = record.get('head')
    if head is not None and (not isinstance(head, str) or OBJECT_ID.fullmatch(head) is None):
        return None
    reads = [GIT_PREFIX + rest for rest in (('rev-parse', '--verify', 'HEAD'), ('rev-parse', '--verify', 'HEAD^{tree}'),
                                             WORKSPACE_GIT_DIFF + (head or EMPTY_TREE,),
                                             ('ls-files', '-z', '--others', '--exclude-standard'),
                                             ('status', '--porcelain', '-z'))]
    error = record.get('error')
    if error is None:
        return [list(r) for r in reads]
    named = WORKSPACE_ERROR.fullmatch(error) if isinstance(error, str) else None
    tails = [' '.join(r[len(GIT_PREFIX):]) for r in reads]
    if named is None or named.group('args') not in tails[2:]:
        return None
    return [list(r) for r in reads[:tails.index(named.group('args')) + 1]]


def _trace2_us(value):
    """A trace2 event's `time` (UTC, microseconds: 2026-12-10T06:12:00.726023Z) as microseconds since the epoch."""
    day, clock = value.split('T')
    if not clock.endswith('Z'):
        raise ValueError(f'trace2 time {value!r}')
    whole, micro = clock[:-1].split('.')
    hours, minutes, seconds = (int(x) for x in whole.split(':'))
    year, month, mday = (int(x) for x in day.split('-'))
    stamp = calendar.timegm((year, month, mday, hours, minutes, seconds, 0, 0, 0))
    if len(micro) != 6:
        raise ValueError(f'trace2 time {value!r}')
    return stamp * 1_000_000 + int(micro)


def _command(sequence, op, run):
    """The tries of a Pause/Cancel command: (index of the accepted try, answers) when they are exactly a 202, or one
    409 STALE_REVISION and then a 202 at the revision a getRun of the Run read between them (ruling G2); else
    (None, answers)."""
    tries = [i for i, e in enumerate(sequence) if e['op'] == op]
    answers = [[sequence[i]['status'], sequence[i]['code']] for i in tries]
    if not tries or any(sequence[i]['run_id'] != run for i in tries):
        return None, answers
    if len(tries) == 1 and sequence[tries[0]]['status'] == 202:
        return tries[0], answers
    if len(tries) == 2 and (sequence[tries[0]]['status'], sequence[tries[0]]['code']) == STALE \
            and sequence[tries[1]]['status'] == 202:
        reads = [e for e in sequence[tries[0] + 1:tries[1]] if e['op'] == 'getRun' and e['run_id'] == run]
        if reads and _int(reads[-1]['revision']) and sequence[tries[1]]['expected_revision'] == reads[-1]['revision']:
            return tries[1], answers
    return None, answers


@_guard
def children_clause(sequence, run, persisted, children):
    """Ruling G1 by DC-T10S1-CHILDREN (rules 2-6): None when every process of the host in the window is accounted for,
    else the failing result. `children`: {window: {realtime_ns, mono_ns} read right before StartRun was sent,
    host_ended_ns (read once the host's stop was proven), poll (the poller's facts: polls, first_ns, last_ns,
    largest_gap_ns, host_at_first, errors, procs [{pid, start_time, argvs, own, empty, unreadable, first_ns,
    last_ns}]), poller ({rows: its ledger rows, ready}), prestop ({host_present, alive: [...], errors}: the read right
    before the host's stop), trace2 ({events, errors}: git's event stream of every git the host ran)}."""
    poll, trace2, prestop = children['poll'], children['trace2'], children['prestop']
    window, ended_ns = children['window'], children['host_ended_ns']
    start = [e for e in sequence if e['op'] == 'StartRun'][0]
    rows = children['poller']['rows']
    if not isinstance(rows, list) or len(rows) != 1 or rows[0].get('ended') is not True \
            or (rows[0].get('stop') or {}).get('exit') != 0:
        return result('FAIL', 'OBSERVATION_INVALID', why='the poller did not end within its bound', rows=rows)
    if not isinstance(poll, dict) or poll['errors'] != [] or poll.get('error_count', 0) != 0:
        return result('FAIL', 'OBSERVATION_INVALID', why='the poll is missing or reported errors',
                      errors=None if not isinstance(poll, dict) else poll['errors'][:5])
    if poll['host_at_first'] is not True or prestop['host_present'] is not True or prestop['errors'] != []:
        return result('FAIL', 'OBSERVATION_INVALID', why='the host was not in the polled source',
                      host_at_first=poll['host_at_first'], prestop=prestop['host_present'])
    for key in ('first_ns', 'last_ns', 'largest_gap_ns'):
        if not _int(poll[key]):
            return result('FAIL', 'OBSERVATION_INVALID', why=f'poll {key}')
    if not _int(window['mono_ns']) or not _int(window['realtime_ns']) or not _int(ended_ns) \
            or not _int(start['start_ns']) or not _int(poll['polls']) or poll['polls'] < 2:
        return result('FAIL', 'OBSERVATION_INVALID', why='the window was not recorded')
    if not poll['first_ns'] <= window['mono_ns'] <= start['start_ns'] or poll['last_ns'] < ended_ns:
        return result('FAIL', 'OBSERVATION_INVALID', why='the polls do not cover the window', first_ns=poll['first_ns'],
                      window_ns=window['mono_ns'], start_ns=start['start_ns'], last_ns=poll['last_ns'],
                      host_ended_ns=ended_ns)
    if poll['largest_gap_ns'] > CHILD_GAP_MAX_NS:
        return result('FAIL', 'OBSERVATION_INVALID', why='poll gap', largest_gap_ns=poll['largest_gap_ns'],
                      limit_ns=CHILD_GAP_MAX_NS)
    if not isinstance(trace2, dict) or trace2['errors'] != [] or not isinstance(trace2['events'], list):
        return result('FAIL', 'OBSERVATION_INVALID', why='the trace2 stream is missing or unparsed',
                      errors=None if not isinstance(trace2, dict) else trace2['errors'][:5])
    alive = prestop['alive']
    if alive:
        return result('FAIL', 'CONTROL_CHILD', why='alive at the host stop', child=alive[0])
    # Rule 2: git starts before the window's CLOCK_REALTIME reading are listed apart, never judged in it.
    events = trace2['events']
    sid_pid = {}
    starts, apart = [], []
    for e in events:
        if e['event'] == 'start':
            sid = e['sid'].rsplit('-P', 1)
            if len(sid) != 2:
                return result('FAIL', 'OBSERVATION_INVALID', why='a trace2 start without a pid in its sid', event=e)
            pid = int(sid[1], 16)
            entry = {'sid': e['sid'], 'pid': pid, 'argv': e['argv'], 'time': e['time']}
            # trace2 times are microseconds: a start in the window reading's own microsecond counts as in it.
            (starts if _trace2_us(e['time']) >= window['realtime_ns'] // 1000 else apart).append(entry)
            sid_pid[e['sid']] = pid
    sids = {s['sid'] for s in starts}
    ends = {e['sid']: e.get('code') for e in events if e['event'] in TRACE2_END and e['sid'] in sids}
    spawned = [e for e in events if e['event'] == 'child_start' and e['sid'] in sids]
    if spawned:
        return result('FAIL', 'CONTROL_CHILD', why='a traced git started a child', event=spawned[0])
    unended = [s for s in starts if s['sid'] not in ends]
    if unended:
        return result('FAIL', 'CONTROL_CHILD', why='a traced git has no exit', git=unended[0])
    # Rule 3: exactly the reads of every persisted cancel workspace record (a multiset).
    records = persisted['workspace_records']
    if not isinstance(records, list):
        return result('FAIL', 'OBSERVATION_INVALID', why='workspace records')
    expected = []
    for record in records:
        reads = workspace_reads(record)
        if reads is None:
            return result('FAIL', 'CONTROL_CHILD', why='a workspace record without its git reads',
                          record={k: record.get(k) for k in ('head', 'error')} if isinstance(record, dict) else None)
        expected += reads
    if expected and not starts and not apart:
        # git-config(1) trace2.destinationDebug: a target git cannot open silently disables tracing.
        return result('FAIL', 'OBSERVATION_INVALID', why='git wrote no trace2 event while a record names its reads',
                      records=len(records))
    traced = sorted(json_key(s['argv']) for s in starts)
    if traced != sorted(json_key(r) for r in expected):
        return result('FAIL', 'CONTROL_CHILD', why='the traced gits are not the workspace records\' reads',
                      traced=[s['argv'] for s in starts][:12], expected=expected[:12], records=len(records))
    # Rule 4: every process a poll saw in the window is one of those gits (or a traced git's child), by pid.
    known = {s['pid'] for s in starts} | {e['pid'] for e in events if e['event'] == 'child_exit' and e['sid'] in sids
                                          and _int(e.get('pid'))}
    seen = [c for c in poll['procs'] if c['last_ns'] >= window['mono_ns']]
    for c in seen:
        if c['pid'] not in known:
            return result('FAIL', 'CONTROL_CHILD', why='a process no trace2 start names', child=c)
    return result('PASS', gits=[{'pid': s['pid'], 'argv': s['argv'], 'exit': ends[s['sid']]} for s in starts],
                  apart=apart, seen=[{'pid': c['pid'], 'argvs': c['argvs'], 'own': c['own'], 'empty': c['empty']}
                                     for c in seen],
                  polls=poll['polls'], largest_gap_ns=poll['largest_gap_ns'], pid_max=poll.get('pid_max'),
                  limit=CHILD_LIMIT)


def json_key(argv):
    """A sortable key of one argv (a list of strings): its JSON text."""
    return json.dumps(argv)


@_guard
def rebuild_control_clause(sequence, persisted, children):
    """Clause (3). `sequence`: the probes in the order they were answered, each {op, status, code, details_reason,
    index_status, run_id, command_id, expected_revision, state, revision, start_ns, end_ns, late}: getRun
    (index_status, state, revision), StartRun/PauseRun/CancelRun (one entry per try) and the paging routes
    (timeline_run, timeline_project, inputs). An answer that completed after its part's bound (`late`) FAILs it.
    Order, not a clock: a getRun rebuilding before StartRun and one after the accepted CancelRun hold the window open.
    StartRun answers 202; Pause and Cancel each exactly 202, or one 409 STALE_REVISION then 202 at the revision read
    again, in the order StartRun, Pause, Cancel; Cancel is sent at the revision of the last getRun after the pause
    settled (PAUSED, or the revision moved past the first read after the pause: ruling G2). `persisted`: the post-stop
    readback of the control Run {run_id, state, commands: [[kind, command_id]], tasks, attempts, sessions, leases,
    workspace_records (the payloads of its cancel.workspace events), runs (count of the runs table), fixture_runs (the
    manifest's Run count), fixture_run_ids (the manifest's Run ids, as many as fixture_runs)}: the control Run is a new
    one (runs = fixture_runs + 1, its id not a fixture Run's) and ended CANCELLED with its workspace record
    (T10S1-R-302: CANCEL_REQUESTED, or no record, FAILs: the children half would else judge nothing). `children`: see
    children_clause (ruling G1, DC-T10S1-CHILDREN)."""
    if not isinstance(sequence, list) or not sequence or not isinstance(persisted, dict) \
            or not isinstance(children, dict):
        return result('FAIL', 'OBSERVATION_INVALID', error='no sequence, persisted or children facts')
    ops = [e['op'] for e in sequence]
    if any(op not in ('getRun',) + COMMANDS + PAGING_OPS for op in ops):
        return result('FAIL', 'OBSERVATION_INVALID', error='unknown op')
    late = [i for i, e in enumerate(sequence) if e.get('late')]
    if late:
        return result('FAIL', 'PROBE_TRUNCATED', why='an answer completed after its bound', at=late[:5])
    starts = [i for i, op in enumerate(ops) if op == 'StartRun']
    run = sequence[starts[0]]['run_id'] if len(starts) == 1 else None
    if len(starts) != 1 or sequence[starts[0]]['status'] != 202 or not isinstance(run, str) or not run:
        return result('FAIL', 'CONTROL_STATUS', op='StartRun',
                      answers=[[sequence[i]['status'], sequence[i]['code']] for i in starts])
    accepted = {'StartRun': starts[0]}
    for op in ('PauseRun', 'CancelRun'):
        index, answers = _command(sequence, op, run)
        if index is None:
            return result('FAIL', 'CONTROL_STATUS', op=op, answers=answers)
        accepted[op] = index
    first_cancel = ops.index('CancelRun')
    if not accepted['StartRun'] < ops.index('PauseRun') <= accepted['PauseRun'] < first_cancel:
        return result('FAIL', 'CONTROL_STATUS', why='command order', ops=ops)
    reads = [e for e in sequence[accepted['PauseRun'] + 1:first_cancel] if e['op'] == 'getRun' and e['run_id'] == run]
    settled = bool(reads) and _int(reads[0]['revision']) and _int(reads[-1]['revision']) \
        and (reads[-1]['state'] == 'PAUSED' or reads[-1]['revision'] > reads[0]['revision'])
    if not settled or sequence[first_cancel]['expected_revision'] != reads[-1]['revision']:
        return result('FAIL', 'CONTROL_CANCEL_UNSETTLED', reads=[[e['state'], e['revision']] for e in reads][-5:],
                      cancel_revision=sequence[first_cancel]['expected_revision'])
    opened = [i for i, e in enumerate(sequence) if e['op'] == 'getRun' and e['index_status'] == REBUILDING]
    if not opened or opened[0] > accepted['StartRun'] or opened[-1] < accepted['CancelRun']:
        return result('FAIL', 'REBUILD_WINDOW_MISSED', getrun_rebuilding=opened, start=accepted['StartRun'],
                      cancel=accepted['CancelRun'])
    window = sequence[opened[0]:opened[-1] + 1]
    for e in window:
        if e['op'] == 'getRun' and (e['status'] != 200 or e['index_status'] != REBUILDING):
            return result('FAIL', 'GETRUN_STATUS', http_status=e['status'], index_status=e['index_status'])
    for op in PAGING_OPS:
        pages = [e for e in window if e['op'] == op]
        if not pages:
            return result('FAIL', 'PAGING_STATUS', op=op, why='not probed during the rebuild')
        for e in pages:
            if (e['status'], e['code'], e['details_reason']) != (503, 'DB_BUSY', 'index_rebuilding'):
                return result('FAIL', 'PAGING_STATUS', op=op, http_status=e['status'], code=e['code'],
                              details_reason=e['details_reason'])
    ids = {tuple(c) for c in persisted['commands']}
    if persisted['run_id'] != run or persisted['state'] not in CONTROL_STATES \
            or any((op, sequence[accepted[op]]['command_id']) not in ids for op in ('PauseRun', 'CancelRun')):
        return result('FAIL', 'CONTROL_NOT_PERSISTED', run_id=run, state=persisted['state'],
                      commands=sorted(ids)[:10])
    # T10S1-R-302: the cancel ran to its end (the debug gate's `cancelled`): the Run CANCELLED and its workspace
    # record persisted; a Run still CANCEL_REQUESTED has no record, and an empty record set would leave the children
    # half of this clause with nothing to judge.
    records = persisted['workspace_records']
    if not isinstance(records, list):
        return result('FAIL', 'OBSERVATION_INVALID', error='workspace records')
    if persisted['state'] != CANCELLED or not records:
        return result('FAIL', 'CONTROL_NOT_CANCELLED', run_id=run, state=persisted['state'],
                      workspace_records=len(records))
    total, fixture = persisted['runs'], persisted['fixture_runs']
    ids = persisted['fixture_run_ids']
    # T10S1-R-404: as many fixture Run ids as the manifest counts (the list is what proves the id is no fixture Run's).
    if not _int(total) or not _int(fixture) or total != fixture + 1 or not isinstance(ids, list) \
            or len(ids) != fixture or run in ids:
        return result('FAIL', 'CONTROL_RUN_NOT_NEW', run_id=run, runs=total, fixture_runs=fixture,
                      fixture_run_ids=len(ids) if isinstance(ids, list) else None)
    rows = {k: persisted[k] for k in DISPATCH_ROWS}
    if any(not _int(v) or v != 0 for v in rows.values()):
        return result('FAIL', 'CONTROL_DISPATCHED', run_id=run, rows=rows)
    failed = children_clause(sequence, run, persisted, children)
    if failed['status'] != 'PASS':
        return failed
    return result('PASS', run_id=run, state=persisted['state'], window=len(window),
                  children={k: v for k, v in failed.items() if k not in ('status', 'reason')})


def _identity(value):
    return judge._identity(value)


@_guard
def query_p95_clause(samples, ready, timer, host, truncated):
    """Clause (5). `samples`: {filter, limit, start_ns, end_ns, latency_ns, status, clock, timer: {pid, start_time}}
    taken by the orchestrator around each whole HTTP exchange; `ready`: the getRun that showed the index ready
    {index_status, end_ns}; `timer`: the orchestrator's declared {pid, start_time}; `host`: the host's; `truncated`:
    the probe hit its cap (Q15: never a PASS on fewer samples). Per (filter, limit) >= 100 samples, all 200, each
    started after the ready getRun ended, p95 (judge.p95, nearest rank) <= 500 ms."""
    if truncated is not False:
        return result('FAIL', 'PROBE_TRUNCATED')
    if not isinstance(ready, dict) or not isinstance(ready.get('index_status'), dict) \
            or ready['index_status'].get('state') != 'ready' or not _int(ready.get('end_ns')):
        return result('FAIL', 'QUERY_BEFORE_READY', why='no ready getRun')
    declared, own = _identity(timer), _identity(host)
    if declared is None or own is None or declared == own:
        return result('FAIL', 'CLOCK_SOURCE', why='timer identity')
    latencies = {(f, n): [] for f in FILTERS for n in LIMITS}
    for index, s in enumerate(samples):
        if any(not _int(s[k]) for k in ('start_ns', 'end_ns', 'latency_ns')) or s['end_ns'] < s['start_ns'] \
                or s['latency_ns'] != s['end_ns'] - s['start_ns'] or (s['filter'], s['limit']) not in latencies:
            return result('FAIL', 'SAMPLE_INVALID', sample=index)
        if s['clock'] != OUTER_HTTP or _identity(s['timer']) != declared:
            return result('FAIL', 'CLOCK_SOURCE', sample=index)
        if s['status'] != 200:
            return result('FAIL', 'QUERY_STATUS', sample=index, http_status=s['status'])
        if s['start_ns'] < ready['end_ns']:
            return result('FAIL', 'QUERY_BEFORE_READY', sample=index)
        latencies[(s['filter'], s['limit'])].append(s['latency_ns'])
    counts = {f'{f}/{n}': len(v) for (f, n), v in latencies.items()}
    if any(n < QUERY_MIN_SAMPLES for n in counts.values()):
        return result('FAIL', 'QUERY_SAMPLES_SHORT', counts=counts, minimum=QUERY_MIN_SAMPLES)
    p95 = {f'{f}/{n}': judge.p95(v) for (f, n), v in latencies.items()}
    if any(v > QUERY_P95_LIMIT_NS for v in p95.values()):
        return result('FAIL', 'QUERY_P95', p95_ns=p95, limit_ns=QUERY_P95_LIMIT_NS)
    return result('PASS', counts=counts, p95_ns=p95, limit_ns=QUERY_P95_LIMIT_NS)


@_guard
def paging_clause(chains, reference, errors, inputs, truncated, runs):
    """Clause (4), paging. `chains`: [{filter, limit, target, pages: [{status, seqs, bytes, watermark, next_cursor}],
    replay: {status, seqs, watermark, next_cursor}}], each followed from its first page to next_cursor null;
    `reference`: {'<filter>:<target>:<watermark>': [seq, ...]} from the authoritative events table at that H (Q9);
    `errors`: [{route, case, status, code}]; `inputs`: the first input page of each fixture Run [{run_id, status,
    items, next_cursor, watermark, run_watermark}]; `truncated`: the probe hit its cap or a part did not complete;
    `runs`: the fixture Runs of the manifest's readback, each of which needs exactly one input page."""
    if truncated is not False:
        return result('FAIL', 'PROBE_TRUNCATED')
    if not isinstance(chains, list) or not chains:
        return result('FAIL', 'PAGING_MISSING', why='no chain')
    seen = set()
    for n, chain in enumerate(chains):
        f, limit, pages = chain['filter'], chain['limit'], chain['pages']
        if f not in FILTERS or limit not in LIMITS or not pages:
            return result('FAIL', 'OBSERVATION_INVALID', chain=n)
        seen.add((f, limit))
        marks = {p['watermark'] for p in pages}
        if len(marks) != 1 or not _int(pages[0]['watermark']):
            return result('FAIL', 'PAGING_WATERMARK', chain=n, watermarks=sorted(map(str, marks))[:5])
        got = []
        for i, page in enumerate(pages):
            if page['status'] != 200:
                return result('FAIL', 'PAGING_STATUS', chain=n, page=i, http_status=page['status'])
            if len(page['seqs']) > limit:
                return result('FAIL', 'PAGING_LIMIT', chain=n, page=i, items=len(page['seqs']), limit=limit)
            if not _int(page['bytes']) or page['bytes'] > PAGE_BODY_BYTES:
                return result('FAIL', 'PAGING_BYTES', chain=n, page=i, bytes=page['bytes'])
            if (page['next_cursor'] is None) != (i == len(pages) - 1):
                return result('FAIL', 'PAGING_LAST_PAGE', chain=n, page=i)
            got += page['seqs']
        if any(not _int(s) for s in got) or any(a >= b for a, b in zip(got, got[1:])):
            return result('FAIL', 'PAGING_ORDER', chain=n)
        key = f"{f}:{chain['target']}:{pages[0]['watermark']}"
        if reference.get(key) != got:
            want = reference.get(key)
            return result('FAIL', 'PAGING_INCOMPLETE', chain=n, key=key, got=len(got),
                          expected=None if want is None else len(want),
                          missing=None if want is None else sorted(set(want) - set(got))[:5],
                          unexpected=None if want is None else sorted(set(got) - set(want))[:5])
        replay = chain['replay']
        if (replay['status'], replay['seqs'], replay['watermark']) != (200, pages[-1]['seqs'], pages[0]['watermark']) \
                or (replay['next_cursor'] is None) != (pages[-1]['next_cursor'] is None):
            return result('FAIL', 'PAGING_REPLAY', chain=n)
    missing = sorted(f'{f}/{n}' for f in FILTERS for n in LIMITS if (f, n) not in seen)
    if missing:
        return result('FAIL', 'PAGING_MISSING', combinations=missing)
    answered = {(e['route'], e['case']): (e['status'], e['code']) for e in errors}
    for key, want in ERRORS.items():
        if answered.get(key) != want:
            return result('FAIL', 'PAGING_ERROR_CODE', route=key[0], case=key[1], expected=list(want),
                          answered=answered.get(key))
    if not isinstance(inputs, list) or not inputs or not isinstance(runs, list) or not runs:
        return result('FAIL', 'PAGING_INPUTS', why='no input page')
    paged = sorted(str(page['run_id']) for page in inputs)
    if paged != sorted(runs) or len(set(runs)) != len(runs):
        return result('FAIL', 'PAGING_INPUTS', why='not one input page per fixture Run', pages=len(paged),
                      runs=len(runs), missing=sorted(set(runs) - set(paged))[:5],
                      unexpected=sorted(set(paged) - set(runs))[:5])
    for page in inputs:
        if (page['status'], page['items'], page['next_cursor']) != (200, [], None) \
                or not _int(page['watermark']) or page['watermark'] != page['run_watermark']:
            return result('FAIL', 'PAGING_INPUTS', run_id=str(page.get('run_id'))[:80], http_status=page['status'],
                          items=len(page['items']) if isinstance(page['items'], list) else None)
    return result('PASS', chains=len(chains), pages=sum(len(c['pages']) for c in chains), inputs=len(inputs))


@_guard
def decoded_clause(chains, decoded, truncated):
    """Clause (4), "解码descriptor≤500、无全库加载" (S4 R3.9). `decoded`: for each page of `chains`, in order, what the product's
    query function gave for the same request over the stopped clone (`m4_measure stats`): {seqs, next_cursor, watermark,
    descriptors_decoded, fullscan_steps}. A chain's replay is its last page's request again."""
    if truncated is not False:
        return result('FAIL', 'PROBE_TRUNCATED')
    pages = [page for chain in chains for page in chain['pages']]
    if not pages or not isinstance(decoded, list) or len(decoded) != len(pages):
        return result('FAIL', 'DECODED_MISSING', pages=len(pages))
    for n, (page, got) in enumerate(zip(pages, decoded)):
        if any(got[k] != page[k] for k in ('seqs', 'next_cursor', 'watermark')):
            return result('FAIL', 'DECODED_OTHER_PAGE', page=n)
        if not _int(got['descriptors_decoded']) or got['descriptors_decoded'] > DECODED_MAX:
            return result('FAIL', 'DECODED_OVER', page=n, decoded=got['descriptors_decoded'])
        if got['descriptors_decoded'] < len(page['seqs']):
            return result('FAIL', 'DECODED_UNDER', page=n, decoded=got['descriptors_decoded'], items=len(page['seqs']))
        if not _int(got['fullscan_steps']) or got['fullscan_steps'] != 0:
            return result('FAIL', 'DECODED_FULL_SCAN', page=n, steps=got['fullscan_steps'])
    return result('PASS', pages=len(pages), most=max(got['descriptors_decoded'] for got in decoded))


@_guard
def explain_clause(plans, register):
    """Clause (4), EXPLAIN. `plans`: {statement id: [detail lines]} of EXPLAIN QUERY PLAN on the stopped normal clone;
    `register`: the golden {statement id: {sql, indexes, searches}} (scripts/product/m4measure/timeline-register.json,
    proven equal to hoh-core's REGISTER by its unit test). The register holds every statement of EXPLAIN_REQUIRED (what
    one timeline request runs); every registered SEARCH line in the plan, every named index in one of them, no table
    scan (even through an index) and no temporary B-tree (AC-064-01 "EXPLAIN用指定索引，无全库加载")."""
    if not isinstance(register, dict) or not register or not isinstance(plans, dict):
        return result('FAIL', 'OBSERVATION_INVALID', error='plans/register')
    absent = sorted(set(EXPLAIN_REQUIRED) - set(register))
    if absent:
        return result('FAIL', 'EXPLAIN_MISSING', statements=absent)
    for stmt, entry in sorted(register.items()):
        # T10S1-R-404: an entry names its searches and its indexes; one with neither (a tampered register) judges nothing.
        if not isinstance(entry, dict) or not isinstance(entry.get('searches'), list) or not entry['searches'] \
                or not all(isinstance(s, str) and s for s in entry['searches']) \
                or not isinstance(entry.get('indexes'), list) or not entry['indexes']:
            return result('FAIL', 'OBSERVATION_INVALID', statement=stmt, error='register entry: searches/indexes')
        lines = plans.get(stmt)
        if not isinstance(lines, list) or not lines:
            return result('FAIL', 'EXPLAIN_MISSING', statement=stmt)
        absent = [s for s in entry['searches'] if s not in lines]
        if absent:
            return result('FAIL', 'EXPLAIN_INDEX', statement=stmt, absent=absent, plan=lines[:10])
        unnamed = [i for i in entry['indexes'] if not any(i in s for s in entry['searches'])]
        if unnamed:
            return result('FAIL', 'EXPLAIN_INDEX', statement=stmt, unnamed=unnamed)
        # Only the SELECT without FROM is exempt (S4-E1, docs/m4-fixture-verification.md). Check its subquery as usual.
        scans = [line for line in lines if line.startswith('SCAN ') and line != 'SCAN CONSTANT ROW']
        if scans:
            return result('FAIL', 'EXPLAIN_SCAN', statement=stmt, scans=sorted(set(scans))[:5])
        sorts = [line for line in lines if 'TEMP B-TREE' in line]
        if sorts:
            return result('FAIL', 'EXPLAIN_TEMP_BTREE', statement=stmt, sorts=sorted(set(sorts))[:5])
    return result('PASS', statements=sorted(register))

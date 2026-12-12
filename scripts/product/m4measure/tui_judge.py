"""M4-T10 S2-A: pure evaluators of the TUI round (AC-064-02, AC-015-05, the M4-T10 done_when; plan P2-L, P3, P5, P11).

rss_phase_ticks: label the VmRSS sampler's ticks (rss_poll.py) by the driver's active and idle windows for
    judge.rss_bounds; the sampler's clock is the driver's (boot_id, time namespace), a tick outside every window is not
    counted, a tick inside one belongs to the round's host and TUI (pid, start_time) and to no gone process.
marker_clause: AC-064-02 "首/中/尾唯一标记 ... 所有标记可达": every marker, with the producer's exact nonce, reached in
    Workspace and in Focus after the action that reached it; first and last also by paging ("末页", "往返滚动").
anchor_clause: AC-064-02 "锚点稳定": every round trip returns to the same anchor (row, text, block), in both views; an
    edit made while events commit leaves the top transcript row where it was.
cache_clause: AC-064-02 "在途页≤2" and "初始不回放百万正文" as a counting proxy on the TUI's host socket observes them
    (lead ruling Q5 (i); the retained "描述≤1000/正文≤4MiB" are the debug half's at S4, Q5 (ii)): at most 2 page
    requests in flight from request start to body end, every body page <= 256 KiB, every descriptor page limit 1-500,
    and attach to the first stable screen reads at most one getRun, <= 1000 descriptors and <= 4 MiB of body pages, with
    no SSE replay that carries a body of an event at or before the attach head (Q6).
detach_clause: done_when "writer忙时脱离≤1s" (lead ruling Q11): 5 samples, each <= 1 s from the Enter on 脱离 to the
    later of the TUI's exit and the outer screen's restore; each with its busy proof (the writer's lock held across the
    sample, a SendInput outstanding at the Enter), else OBSERVATION_INVALID; no command but that SendInput.
start_identity: lead ruling R-106: the reader of each sample's start_mono_ns is the outer timer (input) or the load
    agent on the driver's clock (event: boot_id and time namespace, as derive.evaluate's CLOCK_IDENTITY), never the
    renderer.
record_problems: the shape of m4/tui/record.json's `record` (collect.subrecord(evidence, 'tui', record, raw)).

Facts only: no file, process or clock access. The caller verifies each raw file (collect.checked_file) and passes what
it read. Each evaluator returns derive.result(): PASS only when the facts prove every obligation; a missing or
malformed fact is FAIL (OBSERVATION_INVALID, SAMPLE_INVALID or the clause's own reason), never a PASS on fewer facts.
The numbers the spec states are module constants, not parameters. Nothing here registers an obligation:
derive.REQUIRED keeps TEST-015-05 and TEST-064-02 release None (NOT_DELIVERED), and the detach result is a done_when
fact that never becomes a test row; every result stays inside m4/tui/record.json until S4 wires the clauses.
"""
from __future__ import annotations
import judge
from derive import result

# AC-064-02 When "开Workspace/Focus"; Given "首/中/尾唯一标记"; plan P4: M4T10-FIRST-<nonce>, -MIDDLE-, -LAST-.
VIEWS = ('workspace', 'focus')
MARKERS = ('first', 'middle', 'last')
MARKER_PREFIX = 'M4T10'
VIAS = ('search', 'page')
PAGED_MARKERS = ('first', 'last')   # "末页" reaches the last marker and the round trip the first, by paging

# CR-028 l.96: "新客户端最多缓存 1000 个块描述、4 MiB 正文、2 个在途页面请求；每页正文最多 256 KiB"; "分页 limit 沿用缺省
# 100、合法 1–500" (the client's constants: crates/hoh-client/src/block_action.rs MAX_CACHED_DESCRIPTORS ..).
MAX_DESCRIPTORS = 1000
MAX_BODY_BYTES = 4 * 1024 * 1024
MAX_IN_FLIGHT_PAGES = 2
MAX_PAGE_BYTES = 256 * 1024
MAX_PAGE_LIMIT = 500
PAGE_KINDS = ('descriptors', 'body')   # every page request counts toward the in-flight bound ("2 个在途页面请求")
REQUEST_KINDS = PAGE_KINDS + ('run', 'events', 'command', 'other')

# M4-T10 done_when "参考测量含writer忙时脱离≤1s"; CR-028 §5.1 "writer busy期间脱离 ≤1s"; lead ruling Q11: 5 samples, the
# limit applies to each (max, not p95), a sample without busy proof is OBSERVATION_INVALID (FAIL, no retry over it).
DETACH_LIMIT_NS = 1_000_000_000
DETACH_SAMPLES = 5
DETACH_COMMANDS = ('SendInput',)   # the one command a detach sample carries: its outstanding SendInput

START_KINDS = ('input', 'event')

# m4/tui/record.json: the record collect.subrecord(evidence, 'tui', record, raw) binds with the raw sample files.
TUI_CLAUSES = ('input', 'event', 'windows', 'start_identity', 'rss', 'markers', 'anchors', 'cache')
RECORD_KEYS = ('gate', 'mode', 'clauses', 'detach', 'identities', 'clocks', 'seconds', 'failures')
RECORD_IDENTITIES = ('timer', 'renderer', 'host')
DECISION_STATUSES = ('PASS', 'FAIL', 'NOT_RUN')

_INVALID = (KeyError, TypeError, ValueError, AttributeError, IndexError)


def _int(value) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _identity(value):
    """(pid, start_time) of a process record, or None when it does not identify one (judge._identity's rule)."""
    if not isinstance(value, dict) or not _int(value.get('pid')) or not _int(value.get('start_time')) or value['pid'] <= 0:
        return None
    return value['pid'], value['start_time']


def _clock(value):
    """(boot_id, time namespace) of a clock identity {boot_id, time_ns}, or None when either is missing or empty."""
    if not isinstance(value, dict) or not isinstance(value.get('boot_id'), str) or not isinstance(value.get('time_ns'), str) \
            or not value['boot_id'] or not value['time_ns']:
        return None
    return value['boot_id'], value['time_ns']


def _guarded(fn, *args):
    try:
        return fn(*args)
    except _INVALID as exc:
        return result('FAIL', 'OBSERVATION_INVALID', error=str(exc)[:500])


# -- P2-L: RSS ticks by the driver's windows -------------------------------------------------------------------------
def rss_phase_ticks(ticks: list[dict], windows: list[dict], clocks: dict, processes: dict) -> dict:
    """The sampler's ticks {t_mono_ns, slot, source, host, tui} labelled for judge.rss_bounds.

    `windows`: the driver's [{phase, start_mono_ns, end_mono_ns}], exactly one per phase of judge.RSS_PHASE_NS (active,
    idle), start < end, not overlapping (else WINDOWS_INVALID). `clocks`: {'sampler', 'driver'} clock identities; both
    present and equal, else CLOCK_IDENTITY (the windows are on the driver's clock, the ticks on the sampler's).
    `processes`: {'host', 'tui'} the round's (pid, start_time). A tick in [start, end] (both inclusive) gets that phase;
    a tick outside every window is not counted (`outside`). Inside a window a role whose process is gone fails
    RSS_PROCESS_GONE and a role of another identity fails RSS_IDENTITY (a reused pid is another process). PASS carries
    `ticks` (each tick with its phase, in order), `counted` per phase and `outside`."""
    return _guarded(_rss_phase_ticks, ticks, windows, clocks, processes)


def _rss_phase_ticks(ticks, windows, clocks, processes):
    if not isinstance(clocks, dict) or _clock(clocks.get('sampler')) is None \
            or _clock(clocks['sampler']) != _clock(clocks.get('driver')):
        return result('FAIL', 'CLOCK_IDENTITY')
    own = {role: _identity(processes.get(role)) for role in judge.RSS_ROLES}
    if any(v is None for v in own.values()):
        return result('FAIL', 'OBSERVATION_INVALID', error='host and tui identities {pid, start_time} required')
    if not isinstance(windows, list) or sorted(w.get('phase') for w in windows) != sorted(judge.RSS_PHASE_NS) \
            or any(not _int(w.get('start_mono_ns')) or not _int(w.get('end_mono_ns'))
                   or w['start_mono_ns'] >= w['end_mono_ns'] for w in windows):
        return result('FAIL', 'WINDOWS_INVALID', why='one active and one idle window, start < end')
    spans = sorted(windows, key=lambda w: w['start_mono_ns'])
    if spans[0]['end_mono_ns'] >= spans[1]['start_mono_ns']:
        return result('FAIL', 'WINDOWS_INVALID', why='windows overlap')
    labelled, counted, outside = [], dict.fromkeys(judge.RSS_PHASE_NS, 0), 0
    for index, tick in enumerate(ticks):
        if not isinstance(tick, dict) or not _int(tick.get('t_mono_ns')):
            return result('FAIL', 'SAMPLE_INVALID', tick=index)
        inside = [w for w in spans if w['start_mono_ns'] <= tick['t_mono_ns'] <= w['end_mono_ns']]
        if not inside:
            outside += 1
            continue
        phase = inside[0]['phase']
        for role in judge.RSS_ROLES:
            proc = tick.get(role)
            if not isinstance(proc, dict):
                return result('FAIL', 'RSS_SAMPLE_MISSING', tick=index, role=role)
            if proc.get('gone') is not None:
                return result('FAIL', 'RSS_PROCESS_GONE', tick=index, role=role, phase=phase, gone=str(proc['gone'])[:40])
            if _identity(proc) != own[role]:
                return result('FAIL', 'RSS_IDENTITY', tick=index, role=role, phase=phase,
                              seen=[proc.get('pid'), proc.get('start_time')], expected=list(own[role]))
        labelled.append(dict(tick, phase=phase))
        counted[phase] += 1
    return result('PASS', ticks=labelled, counted=counted, outside=outside)


# -- P5: markers and anchors -----------------------------------------------------------------------------------------
def marker_text(marker: str, nonce: str) -> str:
    """The exact text of a marker the block producer wrote (plan P4): M4T10-FIRST-<nonce>, -MIDDLE-, -LAST-."""
    return f'{MARKER_PREFIX}-{marker.upper()}-{nonce}'


def marker_clause(facts: dict) -> dict:
    """AC-064-02 "所有标记可达" from the driver's reach facts {nonce, reaches: [{marker, view, via, action_mono_ns,
    frame_mono_ns, row, text}]} (one clock, the driver's). A reach counts only when its frame came after its action
    (frame_mono_ns > action_mono_ns: a sighting before the action does not count) and its text is exactly the marker
    with the producer's nonce (an older block's marker does not count). Every marker needs a counted reach in Workspace
    and in Focus, and first and last a counted reach by paging in each view; else MARKER_UNREACHED naming the marker,
    view and (for paging) via. A malformed reach is OBSERVATION_INVALID."""
    return _guarded(_marker_clause, facts)


def _marker_clause(facts):
    nonce = facts['nonce']
    if not isinstance(nonce, str) or not nonce or any(c.isspace() for c in nonce):
        raise ValueError('nonce: the producer nonce (non-empty, no whitespace)')
    reached, early, foreign = set(), 0, 0
    for index, r in enumerate(facts['reaches']):
        if not isinstance(r, dict) or r.get('marker') not in MARKERS or r.get('view') not in VIEWS or r.get('via') not in VIAS \
                or any(not _int(r.get(k)) for k in ('action_mono_ns', 'frame_mono_ns', 'row')) or r['row'] < 0 \
                or not isinstance(r.get('text'), str):
            return result('FAIL', 'OBSERVATION_INVALID', error=f'reach {index} malformed')
        if r['frame_mono_ns'] <= r['action_mono_ns']:
            early += 1
            continue
        if r['text'] != marker_text(r['marker'], nonce):
            foreign += 1
            continue
        reached.add((r['marker'], r['view'], r['via']))
    for view in VIEWS:
        for marker in MARKERS:
            if not any((marker, view, via) in reached for via in VIAS):
                return result('FAIL', 'MARKER_UNREACHED', marker=marker, view=view, early=early, foreign=foreign)
            if marker in PAGED_MARKERS and (marker, view, 'page') not in reached:
                return result('FAIL', 'MARKER_UNREACHED', marker=marker, view=view, via='page', early=early, foreign=foreign)
    return result('PASS', reached=sorted('/'.join(k) for k in reached), early=early, foreign=foreign)


def _anchor(value):
    if not isinstance(value, dict) or not _int(value.get('row')) or value['row'] < 0 or not isinstance(value.get('text'), str) \
            or not (value.get('block') is None or isinstance(value.get('block'), str)):
        raise ValueError('anchor: {row >= 0, text, block (str or null)}')
    return value['row'], value['text'], value['block']


def anchor_clause(facts: dict) -> dict:
    """AC-064-02 "锚点稳定" from the driver's facts {round_trips: [{view, before, after}], edits: [{before, after,
    committed}]}; an anchor is {row, text, block} as the outer screen showed it. Every round trip returns to the same
    anchor (row, text and block, not a row count), else ANCHOR_LOST; every edit leaves the top transcript row as it
    was, also while events commit, else ANCHOR_MOVED. Observed, not vacuous: each view needs a round trip and at least
    one edit needs committed >= 1 (ANCHOR_UNOBSERVED)."""
    return _guarded(_anchor_clause, facts)


def _anchor_clause(facts):
    trips, edits = facts['round_trips'], facts['edits']
    if not isinstance(trips, list) or not isinstance(edits, list):
        raise TypeError('round_trips and edits: lists')
    for index, trip in enumerate(trips):
        if trip.get('view') not in VIEWS:
            raise ValueError(f'round trip {index}: view')
        if _anchor(trip['before']) != _anchor(trip['after']):
            return result('FAIL', 'ANCHOR_LOST', view=trip['view'], round_trip=index)
    for view in VIEWS:
        if not any(t['view'] == view for t in trips):
            return result('FAIL', 'ANCHOR_UNOBSERVED', what='round_trip', view=view)
    for index, edit in enumerate(edits):
        if not _int(edit.get('committed')) or edit['committed'] < 0:
            raise ValueError(f'edit {index}: committed')
        if _anchor(edit['before']) != _anchor(edit['after']):
            return result('FAIL', 'ANCHOR_MOVED', edit=index, committed=edit['committed'])
    if not any(e['committed'] >= 1 for e in edits):
        return result('FAIL', 'ANCHOR_UNOBSERVED', what='edit while events commit')
    return result('PASS', round_trips=len(trips), edits=len(edits))


# -- P3: the cache bounds and the attach rule, as the counting proxy observes them -----------------------------------
def cache_clause(facts: dict) -> dict:
    """AC-064-02 "在途页≤2" and "初始不回放百万正文" (lead rulings Q5 (i), Q6) from the counting proxy's facts:
    requests [{kind, start_mono_ns, headers_mono_ns, end_mono_ns (body end; null: never ended), bytes, limit, items,
    range: [first, last]}], attach {start_mono_ns, stable_mono_ns, head_seq}, sse_frames [{seq, body_bytes}].

    Pages (kind descriptors or body): at no instant more than 2 in flight, each from its request start to its body end
    (an unended page stays in flight), CACHE_IN_FLIGHT; a body page's range is bounded and <= 256 KiB, as are its bytes,
    CACHE_PAGE_BYTES; a descriptor page's limit is 1-500 and its items <= limit, CACHE_PAGE_LIMIT. Attach to the first
    stable screen (requests that start in [attach.start, attach.stable]): at most one getRun, at most 1000 descriptors,
    at most 4 MiB of body pages, else ATTACH_READS; an SSE frame of seq <= head_seq that carries a body is a replay of
    a body, INITIAL_REPLAY. No body page at all is CACHE_UNOBSERVED. The retained descriptors and body bytes are not
    observable from outside the TUI: the debug half's (Q5 (ii)), with the release RSS as corroboration (Q5 (iii))."""
    return _guarded(_cache_clause, facts)


def _cache_clause(facts):
    requests, attach, frames = facts['requests'], facts['attach'], facts['sse_frames']
    if not isinstance(requests, list) or not isinstance(frames, list):
        raise TypeError('requests and sse_frames: lists')
    if any(not _int(attach.get(k)) for k in ('start_mono_ns', 'stable_mono_ns', 'head_seq')) \
            or attach['stable_mono_ns'] < attach['start_mono_ns']:
        raise ValueError('attach: start_mono_ns <= stable_mono_ns, head_seq')
    pages = []
    for index, r in enumerate(requests):
        if not isinstance(r, dict) or r.get('kind') not in REQUEST_KINDS or not _int(r.get('start_mono_ns')) \
                or not (r.get('end_mono_ns') is None or (_int(r['end_mono_ns']) and r['end_mono_ns'] >= r['start_mono_ns'])) \
                or not _int(r.get('bytes')) or r['bytes'] < 0:
            return result('FAIL', 'OBSERVATION_INVALID', error=f'request {index} malformed')
        if r['kind'] == 'body':
            span = r.get('range')
            if not isinstance(span, list) or len(span) != 2 or not _int(span[0]) or span[0] < 0 \
                    or not (span[1] is None or (_int(span[1]) and span[1] >= span[0])):
                return result('FAIL', 'OBSERVATION_INVALID', error=f'request {index}: range')
            length = None if span[1] is None else span[1] - span[0] + 1
            if length is None or length > MAX_PAGE_BYTES or r['bytes'] > MAX_PAGE_BYTES:
                return result('FAIL', 'CACHE_PAGE_BYTES', request=index, range=span, bytes=r['bytes'], limit_bytes=MAX_PAGE_BYTES)
        if r['kind'] == 'descriptors':
            if not _int(r.get('limit')) or not _int(r.get('items')) or r['items'] < 0:
                return result('FAIL', 'OBSERVATION_INVALID', error=f'request {index}: limit/items')
            if not 1 <= r['limit'] <= MAX_PAGE_LIMIT or r['items'] > r['limit']:
                return result('FAIL', 'CACHE_PAGE_LIMIT', request=index, limit=r['limit'], items=r['items'])
        if r['kind'] in PAGE_KINDS:
            pages.append(r)
    if not any(p['kind'] == 'body' for p in pages):
        return result('FAIL', 'CACHE_UNOBSERVED', what='no body page')
    # In flight from request start to body end: at equal times a start counts before an end (a page that starts the
    # moment another ends overlaps it), an unended page never leaves.
    edges = sorted([(p['start_mono_ns'], 0, 1) for p in pages]
                   + [(p['end_mono_ns'], 1, -1) for p in pages if p['end_mono_ns'] is not None])
    level = peak = 0
    at = None
    for t, _order, step in edges:
        level += step
        if level > peak:
            peak, at = level, t
    if peak > MAX_IN_FLIGHT_PAGES:
        return result('FAIL', 'CACHE_IN_FLIGHT', in_flight=peak, at_mono_ns=at, limit=MAX_IN_FLIGHT_PAGES)
    window = [r for r in requests if attach['start_mono_ns'] <= r['start_mono_ns'] <= attach['stable_mono_ns']]
    reads = {'run': sum(r['kind'] == 'run' for r in window),
             'descriptors': sum(r['items'] for r in window if r['kind'] == 'descriptors'),
             'body_bytes': sum(r['bytes'] for r in window if r['kind'] == 'body')}
    for what, limit in (('run', 1), ('descriptors', MAX_DESCRIPTORS), ('body_bytes', MAX_BODY_BYTES)):
        if reads[what] > limit:
            return result('FAIL', 'ATTACH_READS', what=what, read=reads[what], limit=limit)
    replayed = []
    for index, f in enumerate(frames):
        if not isinstance(f, dict) or not _int(f.get('seq')) or not _int(f.get('body_bytes')) or f['body_bytes'] < 0:
            return result('FAIL', 'OBSERVATION_INVALID', error=f'sse frame {index} malformed')
        if f['seq'] <= attach['head_seq'] and f['body_bytes'] > 0:
            replayed.append(f)
    if replayed:
        return result('FAIL', 'INITIAL_REPLAY', frames=len(replayed), body_bytes=sum(f['body_bytes'] for f in replayed),
                      head_seq=attach['head_seq'])
    return result('PASS', pages=len(pages), max_in_flight=peak, attach_reads=reads)


# -- P11: writer-busy detach -----------------------------------------------------------------------------------------
def detach_clause(samples: list[dict], clocks: dict) -> dict:
    """The done_when "writer忙时脱离≤1s" reference samples (lead ruling Q11), each {enter_mono_ns (the Enter on 脱离),
    exit_mono_ns (the TUI's exit), restore_mono_ns (the outer screen's ESC[?1049l), lock {held_from_mono_ns,
    held_until_mono_ns} (the lock poller's contiguous span of the host's write lock), send_input {start_mono_ns,
    response_mono_ns or null}, commands [the command names the TUI sent during the sample]}. `clocks`: the clock
    identity of every source of these times ('driver' and the others), all equal, else CLOCK_IDENTITY.

    The end is the later of exit and restore. Busy proof, else OBSERVATION_INVALID (FAIL; never skipped or retried
    over): the lock held from at or before the Enter to at or after the end, and the SendInput started at or before
    the Enter and not answered by then. Its commands are exactly that SendInput, else DETACH_COMMAND (a PauseRun or
    CancelRun from a detach fails). Each sample's end - Enter <= 1 s (inclusive), else DETACH_LATENCY. Exactly
    DETACH_SAMPLES samples, else DETACH_SAMPLE_COUNT. A reference sample of the release run only: a debug run is never
    judged against the 1 s (done_when "普通debug不以1s抖动判失败")."""
    return _guarded(_detach_clause, samples, clocks)


def _detach_clause(samples, clocks):
    if not isinstance(clocks, dict) or _clock(clocks.get('driver')) is None \
            or any(_clock(c) != _clock(clocks['driver']) for c in clocks.values()):
        return result('FAIL', 'CLOCK_IDENTITY')
    if not isinstance(samples, list):
        raise TypeError('samples: a list')
    durations = []
    for index, s in enumerate(samples):
        if not isinstance(s, dict) or any(not _int(s.get(k)) for k in ('enter_mono_ns', 'exit_mono_ns', 'restore_mono_ns')) \
                or not isinstance(s.get('commands'), list):
            return result('FAIL', 'SAMPLE_INVALID', sample=index)
        enter = s['enter_mono_ns']
        end = max(s['exit_mono_ns'], s['restore_mono_ns'])
        if end < enter:
            return result('FAIL', 'CLOCK_ORDER', sample=index)
        lock, send = s.get('lock'), s.get('send_input')
        if not isinstance(lock, dict) or not _int(lock.get('held_from_mono_ns')) or not _int(lock.get('held_until_mono_ns')) \
                or not (lock['held_from_mono_ns'] <= enter and lock['held_until_mono_ns'] >= end):
            return result('FAIL', 'OBSERVATION_INVALID', sample=index, busy='lock not held across the sample')
        if not isinstance(send, dict) or not _int(send.get('start_mono_ns')) \
                or not (send.get('response_mono_ns') is None or _int(send['response_mono_ns'])) \
                or not (send['start_mono_ns'] <= enter and (send['response_mono_ns'] is None or send['response_mono_ns'] > enter)):
            return result('FAIL', 'OBSERVATION_INVALID', sample=index, busy='no SendInput outstanding at the Enter')
        if tuple(s['commands']) != DETACH_COMMANDS:
            return result('FAIL', 'DETACH_COMMAND', sample=index, commands=[str(c)[:40] for c in s['commands']][:10])
        if end - enter > DETACH_LIMIT_NS:
            return result('FAIL', 'DETACH_LATENCY', sample=index, duration_ns=end - enter, limit_ns=DETACH_LIMIT_NS)
        durations.append(end - enter)
    if len(samples) != DETACH_SAMPLES:
        return result('FAIL', 'DETACH_SAMPLE_COUNT', count=len(samples), required=DETACH_SAMPLES)
    return result('PASS', samples=len(durations), max_ns=max(durations), limit_ns=DETACH_LIMIT_NS)


# -- R-106: who read start_mono_ns ----------------------------------------------------------------------------------
def start_identity(kind: str, samples: list[dict], readers: dict, clocks: dict) -> dict:
    """Lead ruling R-106: every sample's start_reader {pid, start_time} is the process that read its start_mono_ns.
    input: the outer timer itself (readers['timer']; it reads both ends on one clock), else START_READER. event: the
    load agent (readers['agent']), whose clock is the driver's: clocks['agent'] and clocks['driver'] both present and
    equal (boot_id, time namespace; derive.evaluate's CLOCK_IDENTITY), else CLOCK_IDENTITY. The renderer
    (readers['renderer']) is never a start reader (RENDERER_CLOCK). No samples is OBSERVATION_INVALID."""
    return _guarded(_start_identity, kind, samples, readers, clocks)


def _start_identity(kind, samples, readers, clocks):
    if kind not in START_KINDS:
        return result('FAIL', 'KIND_UNKNOWN', kind=str(kind)[:80])
    timer, renderer = _identity(readers.get('timer')), _identity(readers.get('renderer'))
    expected = timer if kind == 'input' else _identity(readers.get('agent'))
    if timer is None or renderer is None or expected is None:
        return result('FAIL', 'OBSERVATION_INVALID', error='timer, renderer and (event) agent identities required')
    if kind == 'event' and (_clock(clocks.get('agent')) is None or _clock(clocks['agent']) != _clock(clocks.get('driver'))):
        return result('FAIL', 'CLOCK_IDENTITY', kind=kind)
    if not isinstance(samples, list) or not samples:
        return result('FAIL', 'OBSERVATION_INVALID', error='no samples')
    for index, s in enumerate(samples):
        reader = _identity(s.get('start_reader')) if isinstance(s, dict) else None
        if reader is None or s.get('kind') != kind:
            return result('FAIL', 'SAMPLE_INVALID', sample=index)
        if reader == renderer:
            return result('FAIL', 'RENDERER_CLOCK', why='start', sample=index)
        if reader != expected:
            return result('FAIL', 'START_READER', sample=index, kind=kind)
    return result('PASS', kind=kind, samples=len(samples))


# -- m4/tui/record.json ---------------------------------------------------------------------------------------------
def _decision_problem(value):
    if not isinstance(value, dict) or value.get('status') not in DECISION_STATUSES:
        return 'status PASS, FAIL or NOT_RUN'
    reason = value.get('reason')
    if value['status'] == 'PASS':
        return 'a PASS carries no reason' if 'reason' in value else None
    return None if isinstance(reason, str) and reason else f"a {value['status']} needs its reason"


def record_problems(record) -> list[str]:
    """What is wrong with the `record` of m4/tui/record.json (collect.subrecord(evidence, 'tui', record, raw)); [] when
    it has the shape: exactly RECORD_KEYS; gate (bool) and the matching mode (collect.check_mode); clauses: exactly
    TUI_CLAUSES, each a decision (derive.result: status PASS with no reason, or FAIL/NOT_RUN with a reason; a clause
    not yet delivered is NOT_RUN with its reason); detach: a decision (done_when, never a test row); identities: timer,
    renderer and host, each {pid, start_time} or null; clocks: name -> {boot_id, time_ns} or null, 'driver' included;
    seconds: step -> non-negative number; failures: a list of strings."""
    if not isinstance(record, dict):
        return ['record: a JSON object']
    problems = []
    if sorted(record) != sorted(RECORD_KEYS):
        problems.append(f'keys: exactly {list(RECORD_KEYS)}')
    if not isinstance(record.get('gate'), bool) or record.get('mode') not in ('gate', 'component') \
            or record['gate'] != (record.get('mode') == 'gate'):
        problems.append('gate (bool) and the matching mode (gate|component)')
    clauses = record.get('clauses')
    if not isinstance(clauses, dict) or sorted(clauses) != sorted(TUI_CLAUSES):
        problems.append(f'clauses: exactly {list(TUI_CLAUSES)}')
    else:
        problems += [f'clauses.{k}: {p}' for k, p in ((k, _decision_problem(v)) for k, v in clauses.items()) if p]
    p = _decision_problem(record.get('detach'))
    if p:
        problems.append(f'detach: {p}')
    identities = record.get('identities')
    if not isinstance(identities, dict) or sorted(identities) != sorted(RECORD_IDENTITIES) \
            or any(v is not None and _identity(v) is None for v in identities.values()):
        problems.append(f'identities: exactly {list(RECORD_IDENTITIES)}, each {{pid, start_time}} or null')
    clocks = record.get('clocks')
    if not isinstance(clocks, dict) or 'driver' not in clocks \
            or any(not isinstance(k, str) or (v is not None and _clock(v) is None) for k, v in clocks.items()):
        problems.append('clocks: name -> {boot_id, time_ns} or null, driver included')
    seconds = record.get('seconds')
    if not isinstance(seconds, dict) or any(not isinstance(k, str) or isinstance(v, bool) or not isinstance(v, (int, float))
                                            or v < 0 for k, v in seconds.items()):
        problems.append('seconds: step -> non-negative number')
    failures = record.get('failures')
    if not isinstance(failures, list) or any(not isinstance(f, str) for f in failures):
        problems.append('failures: a list of strings')
    return problems

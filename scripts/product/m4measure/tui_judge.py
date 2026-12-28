"""M4-T10 S2-A: pure evaluators of the TUI round (AC-064-02, AC-015-05, the M4-T10 done_when; plan P2-L, P3, P5, P11).

rss_phase_ticks: label the VmRSS sampler's ticks (rss_poll.py) by the driver's active and idle windows for
    judge.rss_bounds; the sampler's clock is the driver's (boot_id, time namespace), each window lasts its phase's
    duration (active >= 60 s, idle >= 10 s) and its ticks cover it from start to end with no gap above 200 ms (S2A-R-100),
    a tick outside every window is not counted, a tick inside one belongs to the round's host and TUI (pid, start_time:
    two processes, S2A-R-101) and to no gone process.
marker_clause: AC-064-02 "首/中/尾唯一标记 ... 末页/搜索/往返 ... 所有标记可达": every marker, with the producer's exact
    nonce, reached by search in Workspace and in Focus after the action that reached it, first and last also by paging
    ("末页", "往返滚动"); a search for a marker that ends without its hit fails (S2A-R-102).
anchor_clause: AC-064-02 "锚点稳定": every round trip returns to the same anchor (block id, grapheme offset and the text
    there; CR-028 §1, docs/07 §8; the screen row is a diagnostic, S2A-R-103), in both views; an edit made while events
    commit leaves the anchor where it was.
pace_clause: AC-015-05 "并发提交事件": at each size the proxy forwarded events to the TUI from before its first paced input
    until after the last one's answer, never more than 250 ms apart (S2C1-R-100, R-101).
cache_clause: AC-064-02 "在途页≤2" and "初始不回放百万正文" as a counting proxy on the TUI's host socket observes them
    (lead ruling Q5 (i); the retained "描述≤1000/正文≤4MiB" are the debug half's at S4, Q5 (ii)): at most 2 page
    requests in flight from request start to body end, every body page <= 256 KiB, every descriptor page limit 1-500,
    and attach to the first stable screen reads at most one getRun, <= 1000 descriptors and <= 4 MiB of body pages in
    all (re-reads after an eviction count: Q6 as S2A-R-104 states it), with no SSE replay that carries a body of an
    event at or before the attach head (Q6), the head a valid watermark (S2A-R-105).
detach_clause: done_when "writer忙时脱离≤1s" (S3-A ruling R4): eight distinct samples (own id, own TUI: S2A-R-107), each
    <= 1 s from the Enter on 脱离 to the later of the TUI's own exit and the outer screen's restore, both after the Enter, on
    the round's clocks (clock_check; S2A-R-106, DC-T10S2A-CLOCKS), with no command; at least five of them while the batch
    task occupied the writer, read from the lock poller's raw journal and the block's parts, else OBSERVATION_INVALID.
start_identity: lead ruling R-106: the reader of each sample's start_mono_ns is the outer timer (input) or the load
    agent (event), never the renderer; the timer, the renderer and the agent are three processes (S2A-R-101); the
    round's clocks pass clock_check, for both kinds (DC-T10S2A-CLOCKS).
clock_check: start_identity and detach_clause return only a failing verdict unchanged. On PASS each judges its samples.
record_problems: the shape of m4/tui-block/record.json's `record` (collect.subrecord(evidence, 'tui-block', record,
    raw)): the round's roles, the load agent included, and a clocks key for every required source of them.

The round's clock sources (DC-T10S2A-CLOCKS): required_clock_sources(readers) is ROUND_CLOCK_SOURCES (the driver,
the counting proxy, the lock poller) and 'agent' when the round declares a load agent (readers['agent'] a valid
{pid, start_time}; absent or null: none; anything else OBSERVATION_INVALID), never the keys `clocks` has.
clock_check(clocks, readers) compares only the (boot_id, time_ns) pair of non-empty strings, ignoring extra metadata.
Every required source must carry the driver's clock. An optional source may carry the same clock, be absent or be null.
On PASS, `sources` lists all sources carrying clocks in name order. CLOCK_IDENTITY reports `required` and four lists
of names. Missing required keys go in `absent` and required keys with null values go in `null`. The `invalid` list names
sources with malformed clocks or non-string keys, or 'clocks' if the table is not a dict. The `differs` list names
sources with valid clocks unequal to the driver's.

Facts only: no file, process or clock access. The caller verifies each raw file (collect.checked_file) and passes what
it read. Each evaluator returns derive.result(): PASS only when the facts prove every obligation the docstring names; a
missing or malformed fact is FAIL (OBSERVATION_INVALID, SAMPLE_INVALID or the clause's own reason), never a PASS on
fewer facts; a NaN or an infinity anywhere in an evaluator's input is OBSERVATION_INVALID (S2A-R-109).
The numbers the spec states are module constants, not parameters. Nothing here registers an obligation:
derive.REQUIRED keeps TEST-015-05 and TEST-064-02 release None (NOT_DELIVERED), and the detach result is a done_when
fact that never becomes a test row; every result stays inside m4/tui-block/record.json until S4 wires the clauses.
"""
from __future__ import annotations
import bisect
import itertools
import math
import judge
from derive import result
from tui_rules import PACE_NS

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

# M4-T10 done_when "参考测量含writer忙时脱离≤1s"; CR-028 §5.1 "writer busy期间脱离 ≤1s"; S3-A ruling R4: the limit applies to
# each of the eight (max, not p95), DETACH_BUSY of them have both busy proofs, and no ninth is taken.
DETACH_LIMIT_NS = 1_000_000_000
DETACH_SAMPLES = 8
DETACH_BUSY = 5
DETACH_CHOICE = '脱离'
# The poller's: state.db's WAL_WRITE_LOCK is byte 120 of the -shm file; polls of one hold at most 1 ms apart; the word at 3 ms.
WRITE_BYTE = 120
POLL_GAP_NS = 1_000_000
HOLD_NS = 3_000_000

# DC-T10S2A-CLOCKS D1 (lead ruling R-106's list): the outer timer (the driver), the counting proxy and the lock poller;
# the load agent too when the round declares one (required_clock_sources). D2: names listed cut and capped.
ROUND_CLOCK_SOURCES = ('driver', 'proxy', 'lock_poller')
CLOCK_NAME_CHARS = 80
CLOCK_NAMES_LISTED = 10

START_KINDS = ('input', 'event')
START_ROLES = ('timer', 'renderer', 'agent')   # three processes (S2A-R-101)

# m4/tui-block/record.json: what collect.subrecord(evidence, 'tui-block', record, raw) binds with the raw sample files.
TUI_CLAUSES = ('input', 'event', 'keys', 'windows', 'start_identity', 'rss', 'markers', 'anchors', 'cache', 'slow')
RECORD_KEYS = ('gate', 'mode', 'clauses', 'detach', 'identities', 'clocks', 'seconds', 'failures')
RECORD_IDENTITIES = ('timer', 'renderer', 'host', 'agent')
DECISION_STATUSES = ('PASS', 'FAIL', 'NOT_RUN')

_INVALID = (KeyError, TypeError, ValueError, AttributeError, IndexError)


def _int(value) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _identity(value):
    """(pid, start_time) of a process record, or None when it does not identify one (judge._identity's rule)."""
    if not isinstance(value, dict) or not _int(value.get('pid')) or not _int(value.get('start_time')) or value['pid'] <= 0:
        return None
    return value['pid'], value['start_time']


def _text(value) -> bool:
    return isinstance(value, str) and value != ''


def _nonfinite(value, path='$'):
    """The path of the first float in `value` (dicts and lists, nested) that is NaN or infinite, else None."""
    if isinstance(value, float):
        return None if math.isfinite(value) else path
    if isinstance(value, dict):
        items = ((f'{path}.{k}', v) for k, v in value.items())
    elif isinstance(value, (list, tuple)):
        items = ((f'{path}[{k}]', v) for k, v in enumerate(value))
    else:
        return None
    for where, item in items:
        found = _nonfinite(item, where)
        if found:
            return found
    return None


def _clock(value):
    """(boot_id, time namespace) of a clock identity {boot_id, time_ns}, or None when either is missing or empty."""
    if not isinstance(value, dict) or not isinstance(value.get('boot_id'), str) or not isinstance(value.get('time_ns'), str) \
            or not value['boot_id'] or not value['time_ns']:
        return None
    return value['boot_id'], value['time_ns']


def required_clock_sources(readers: dict) -> tuple:
    """DC-T10S2A-CLOCKS D1, the round's required clock sources from its declared roles: ROUND_CLOCK_SOURCES (the
    driver, the counting proxy, the lock poller) and 'agent' when the round declares a load agent (readers['agent'] a
    valid {pid, start_time}). Absent or null: no load agent; anything else raises ValueError (OBSERVATION_INVALID in
    the evaluators), never "no agent"; `readers` not a dict raises TypeError. Never the keys `clocks` has."""
    if not isinstance(readers, dict):
        raise TypeError('readers: role -> {pid, start_time}')
    agent = readers.get('agent')
    if agent is None:
        return ROUND_CLOCK_SOURCES
    if _identity(agent) is None:
        raise ValueError("readers['agent']: the load agent {pid, start_time} (pid > 0), or absent or null for none")
    return ROUND_CLOCK_SOURCES + ('agent',)


def _listed(names):
    return sorted(str(name)[:CLOCK_NAME_CHARS] for name in names)[:CLOCK_NAMES_LISTED]


def _guarded(fn, *args):
    where = _nonfinite(list(args))
    if where:
        return result('FAIL', 'OBSERVATION_INVALID', error=f'non-finite number at {where[:200]}')
    try:
        return fn(*args)
    except _INVALID as exc:
        return result('FAIL', 'OBSERVATION_INVALID', error=str(exc)[:500])


# -- P2-L: RSS ticks by the driver's windows -------------------------------------------------------------------------
def rss_phase_ticks(ticks: list[dict], windows: list[dict], clocks: dict, processes: dict) -> dict:
    """The sampler's ticks {t_mono_ns, slot, source, host, tui} labelled for judge.rss_bounds.

    `windows`: the driver's [{phase, start_mono_ns, end_mono_ns}], exactly one per phase of judge.RSS_PHASE_NS (active,
    idle), start < end, not overlapping (else WINDOWS_INVALID); each lasts at least its phase's judge.RSS_PHASE_NS
    (active 60 s, idle 10 s: AC-064-02 "活动60s", "idle10s"), else RSS_WINDOW (S2A-R-100). `clocks`: {'sampler',
    'driver'} clock identities; both present and equal, else CLOCK_IDENTITY (the windows are on the driver's clock, the
    ticks on the sampler's). `processes`: {'host', 'tui'} the round's (pid, start_time), two processes, else
    ROLE_IDENTITY (S2A-R-101). The ticks' times strictly increase, else SAMPLE_INVALID. A tick in [start, end] (both
    inclusive) gets that phase; a tick outside every window is not counted (`outside`). Inside a window a role whose
    process is gone fails RSS_PROCESS_GONE and a role of another identity fails RSS_IDENTITY (a reused pid is another
    process). Each window's ticks cover it from its start to its end under S0's gap rule: no gap above 2 x 100 ms,
    counting the window's start to its first tick and its last tick to its end; a window with no tick, a head or tail
    unobserved, or a gap inside fails RSS_COVERAGE (S2A-R-100). PASS carries `ticks` (each tick with its phase, in
    order), `counted` per phase and `outside`; judge.rss_bounds then judges the bounds, the span, the rate and the
    sources."""
    return _guarded(_rss_phase_ticks, ticks, windows, clocks, processes)


def _rss_phase_ticks(ticks, windows, clocks, processes):
    if not isinstance(clocks, dict) or _clock(clocks.get('sampler')) is None \
            or _clock(clocks['sampler']) != _clock(clocks.get('driver')):
        return result('FAIL', 'CLOCK_IDENTITY')
    own = {role: _identity(processes.get(role)) for role in judge.RSS_ROLES}
    if any(v is None for v in own.values()):
        return result('FAIL', 'OBSERVATION_INVALID', error='host and tui identities {pid, start_time} required')
    if own['host'] == own['tui']:
        return result('FAIL', 'ROLE_IDENTITY', roles=['host', 'tui'], identity=list(own['host']))
    if not isinstance(windows, list) or sorted(w.get('phase') for w in windows) != sorted(judge.RSS_PHASE_NS) \
            or any(not _int(w.get('start_mono_ns')) or not _int(w.get('end_mono_ns'))
                   or w['start_mono_ns'] >= w['end_mono_ns'] for w in windows):
        return result('FAIL', 'WINDOWS_INVALID', why='one active and one idle window, start < end')
    spans = sorted(windows, key=lambda w: w['start_mono_ns'])
    if spans[0]['end_mono_ns'] >= spans[1]['start_mono_ns']:
        return result('FAIL', 'WINDOWS_INVALID', why='windows overlap')
    for w in spans:
        if w['end_mono_ns'] - w['start_mono_ns'] < judge.RSS_PHASE_NS[w['phase']]:
            return result('FAIL', 'RSS_WINDOW', phase=w['phase'], duration_ns=w['end_mono_ns'] - w['start_mono_ns'],
                          minimum_ns=judge.RSS_PHASE_NS[w['phase']])
    labelled, counted, outside = [], dict.fromkeys(judge.RSS_PHASE_NS, 0), 0
    times = {w['phase']: [] for w in spans}
    previous = None
    for index, tick in enumerate(ticks):
        if not isinstance(tick, dict) or not _int(tick.get('t_mono_ns')):
            return result('FAIL', 'SAMPLE_INVALID', tick=index)
        if previous is not None and tick['t_mono_ns'] <= previous:
            return result('FAIL', 'SAMPLE_INVALID', tick=index, why='time not increasing')
        previous = tick['t_mono_ns']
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
        times[phase].append(tick['t_mono_ns'])
    for w in spans:
        edges = [w['start_mono_ns']] + times[w['phase']] + [w['end_mono_ns']]
        gap = max(b - a for a, b in zip(edges, edges[1:]))
        if gap > 2 * judge.RSS_INTERVAL_NS:
            return result('FAIL', 'RSS_COVERAGE', part='window', phase=w['phase'], count=len(times[w['phase']]),
                          max_gap_ns=gap, limit_gap_ns=2 * judge.RSS_INTERVAL_NS)
    return result('PASS', ticks=labelled, counted=counted, outside=outside)


# -- P5: markers and anchors -----------------------------------------------------------------------------------------
def marker_text(marker: str, nonce: str) -> str:
    """The exact text of a marker the block producer wrote (plan P4): M4T10-FIRST-<nonce>, -MIDDLE-, -LAST-."""
    return f'{MARKER_PREFIX}-{marker.upper()}-{nonce}'


def marker_clause(facts: dict) -> dict:
    """AC-064-02 "所有标记可达" from the driver's reach facts {nonce, reaches: [{marker, view, via, action_mono_ns,
    frame_mono_ns, row, text}]} (one clock, the driver's). A reach counts only when its frame came after its action
    (frame_mono_ns > action_mono_ns: a sighting before the action does not count) and its text is exactly the marker
    with the producer's nonce (an older block's marker does not count). AC-064-02 When "末页/搜索/往返" (S2A-R-102):
    every marker needs a counted reach BY SEARCH in Workspace and in Focus, and first and last also a counted reach BY
    PAGING in each view ("末页" to the last, the round trip back to the first); one reach by paging does not stand for
    the search. Else MARKER_UNREACHED naming the marker, view and via. A search for a marker that ends without its hit
    (frame_mono_ns, row and text all present and null: no hit; or a frame at or before its action, or another text)
    fails MARKER_UNREACHED (via search), even when another search reached that marker; a reach by paging that showed
    something else is only not counted. A malformed reach is OBSERVATION_INVALID: a reach without one of the three hit
    keys (all three or some: a lost observation is no product miss, S2A-R-301), a hit with a field null or invalid, a
    page reach without a hit."""
    return _guarded(_marker_clause, facts)


def _marker_clause(facts):
    nonce = facts['nonce']
    if not isinstance(nonce, str) or not nonce or any(c.isspace() for c in nonce):
        raise ValueError('nonce: the producer nonce (non-empty, no whitespace)')
    reached, missed, early, foreign = set(), [], 0, 0
    for index, r in enumerate(facts['reaches']):
        if not isinstance(r, dict) or r.get('marker') not in MARKERS or r.get('view') not in VIEWS or r.get('via') not in VIAS \
                or not _int(r.get('action_mono_ns')):
            return result('FAIL', 'OBSERVATION_INVALID', error=f'reach {index} malformed')
        if r['via'] == 'search' and all(k in r and r[k] is None for k in ('frame_mono_ns', 'row', 'text')):
            missed.append(r)   # the search ended without a hit
            continue
        if any(not _int(r.get(k)) for k in ('frame_mono_ns', 'row')) or r['row'] < 0 or not isinstance(r.get('text'), str):
            return result('FAIL', 'OBSERVATION_INVALID', error=f'reach {index} malformed')
        if r['frame_mono_ns'] <= r['action_mono_ns']:
            early += 1
        elif r['text'] != marker_text(r['marker'], nonce):
            foreign += 1
        else:
            reached.add((r['marker'], r['view'], r['via']))
            continue
        if r['via'] == 'search':
            missed.append(r)
    if missed:
        return result('FAIL', 'MARKER_UNREACHED', marker=missed[0]['marker'], view=missed[0]['view'], via='search',
                      missed_searches=len(missed), early=early, foreign=foreign)
    for view in VIEWS:
        for marker in MARKERS:
            for via in VIAS if marker in PAGED_MARKERS else ('search',):
                if (marker, view, via) not in reached:
                    return result('FAIL', 'MARKER_UNREACHED', marker=marker, view=view, via=via, early=early, foreign=foreign)
    return result('PASS', reached=sorted('/'.join(k) for k in reached), early=early, foreign=foreign)


def _anchor(value):
    """(block id, grapheme offset, text at that offset) of an anchor {block, grapheme_offset, text, row}; the row is
    the outer screen's, a diagnostic only, never compared: absent or null allowed, when given a non-negative integer,
    else the anchor is malformed (S2A-R-303)."""
    if not isinstance(value, dict) or not _text(value.get('block')) or not _int(value.get('grapheme_offset')) \
            or value['grapheme_offset'] < 0 or not isinstance(value.get('text'), str) \
            or not (value.get('row') is None or (_int(value['row']) and value['row'] >= 0)):
        raise ValueError('anchor: {block (the block id), grapheme_offset >= 0, text, row (>= 0 or null: diagnostic)}')
    return value['block'], value['grapheme_offset'], value['text']


def anchor_clause(facts: dict) -> dict:
    """AC-064-02 "锚点稳定" from the driver's facts {round_trips: [{view, before, after}], edits: [{before, after,
    events_drawn}]}. An anchor is {block, grapheme_offset, text, row}: the scroll anchor (block id, grapheme offset) of
    CR-028 §1 and docs/07 §8 (block_action.rs Anchor) with the text at that offset; the outer screen's row is a
    diagnostic, never a criterion (S2A-R-103: a reflow moves the row, a repeated line moves only the offset). Every
    round trip returns to the same (block, offset, text), else ANCHOR_LOST; every edit leaves it as it was, also while
    events commit, else ANCHOR_MOVED. An anchor without a block id or an offset is OBSERVATION_INVALID. Observed, not
    vacuous: each view needs a round trip and at least one edit needs events_drawn >= 1 (ANCHOR_UNOBSERVED):
    an event the screen showed between its two frames, not one only forwarded (S2C1-R-103)."""
    return _guarded(_anchor_clause, facts)


def _anchor_clause(facts):
    trips, edits = facts['round_trips'], facts['edits']
    if not isinstance(trips, list) or not isinstance(edits, list):
        raise TypeError('round_trips and edits: lists')
    for index, trip in enumerate(trips):
        if trip.get('view') not in VIEWS:
            raise ValueError(f'round trip {index}: view')
        if _anchor(trip['before']) != _anchor(trip['after']):
            return result('FAIL', 'ANCHOR_LOST', view=trip['view'], round_trip=index,
                          rows=[trip['before'].get('row'), trip['after'].get('row')])
    for view in VIEWS:
        if not any(t['view'] == view for t in trips):
            return result('FAIL', 'ANCHOR_UNOBSERVED', what='round_trip', view=view)
    for index, edit in enumerate(edits):
        if not _int(edit.get('events_drawn')) or edit['events_drawn'] < 0:
            raise ValueError(f'edit {index}: events_drawn')
        if _anchor(edit['before']) != _anchor(edit['after']):
            return result('FAIL', 'ANCHOR_MOVED', edit=index, events_drawn=edit['events_drawn'],
                          rows=[edit['before'].get('row'), edit['after'].get('row')])
    if not any(e['events_drawn'] >= 1 for e in edits):
        return result('FAIL', 'ANCHOR_UNOBSERVED', what='edit while events commit')
    return result('PASS', round_trips=len(trips), edits=len(edits))


# AC-015-05 "并发提交事件": the load of a size is some 25 ms between two events (plan 3.4); a hole ten times as long under the
# paced inputs is no load (lead ruling E1: fixed, never raised).
MAX_LOAD_GAP_NS = 250_000_000


def pace_clause(facts: dict) -> dict:
    """The load covered the paced inputs of both terminal sizes, from tui_path.pace_facts: {sizes: [{size, before_mono_ns,
    after_mono_ns, max_gap_ns, ..}], invalid}. The proxy's lines are the only proof. A size without paced inputs, or without
    an event proved to be forwarded at or before its first one or at or after its last one's answer, is LOAD_NOT_COVERING;
    consecutive events not proved to be at most 250 ms apart from the one to the other are LOAD_GAP, however many came after
    the hole. `max_gap_ns` is an upper bound (E7), so it may exceed the time between the two ends; what the ends must hold is
    the span of the inputs' starts."""
    return _guarded(_pace_clause, facts)


def _pace_clause(facts):
    if facts['invalid']:
        raise ValueError(f'pace: {facts["invalid"]}')
    sizes = {}
    for s in facts['sizes']:
        ends = (s['before_mono_ns'], s['after_mono_ns'])
        whole = None not in ends
        if s['size'] not in judge.TERMINAL_SIZES or s['size'] in sizes \
                or not all(e is None or (_int(e) and 0 <= e < 1 << 63) for e in ends) \
                or (whole and not (_int(s['max_gap_ns']) and s['max_gap_ns'] >= 0 and _int(s['inputs']) and s['inputs'] > 0
                                   and _int(s['span_ns']) and 0 <= s['span_ns'] <= ends[1] - ends[0])):
            raise ValueError(f'pace: size {s["size"]} unknown, repeated or malformed')
        sizes[s['size']] = s['max_gap_ns'] if whole else None
    for size in judge.TERMINAL_SIZES:
        if sizes.get(size) is None:
            return result('FAIL', 'LOAD_NOT_COVERING', size=size)
    for size in judge.TERMINAL_SIZES:
        if sizes[size] > MAX_LOAD_GAP_NS:
            return result('FAIL', 'LOAD_GAP', size=size, max_gap_ns=sizes[size], limit_ns=MAX_LOAD_GAP_NS)
    return result('PASS', max_gap_ns=sizes)


def paced_figures(paced) -> dict:
    """The paced inputs' own figures per terminal size, beside the overall p95 that keeps the search keys (E6): from the
    model's schedule ((size, ((slot, start, answer), ...)), ...), an answer null for an input unseen within its bound.
    `p95_ns` is of the answered ones; `late_ns` how long after its slot an input was sent; `rate_hz` how many were really
    sent a second. Reported, never judged."""
    out = {}
    for size, rows in paced:
        starts, late = [start for _, start, _ in rows], [start - slot for slot, start, _ in rows]
        seen = [answer - start for _, start, answer in rows if answer is not None]
        span = starts[-1] - starts[0]
        out[size] = {'inputs': len(rows), 'timeouts': len(rows) - len(seen), 'p95_ns': judge.p95(seen) if seen else None,
                     'late_ns': {'p50': sorted(late)[(len(late) - 1) // 2], 'p95': judge.p95(late), 'max': max(late),
                                 'over_one_slot': sum(v > PACE_NS for v in late)},
                     'span_ns': span, 'rate_hz': round((len(rows) - 1) * 1e9 / span, 3) if span else None}
    return out


# -- P3: the cache bounds and the attach rule, as the counting proxy observes them -----------------------------------
def cache_clause(facts: dict) -> dict:
    """AC-064-02 "在途页≤2" and "初始不回放百万正文" (lead rulings Q5 (i), Q6) from the counting proxy's facts:
    requests [{kind, start_mono_ns, headers_mono_ns, end_mono_ns (body end; null: never ended), bytes, limit, items,
    range: [first, last]}], attach {start_mono_ns, stable_mono_ns, head_seq}, sse_frames [{seq, body_bytes}].

    Pages (descriptors, body and searches): at no instant more than 2 in flight, each from its request start to its body end
    (an unended page stays in flight), CACHE_IN_FLIGHT; a body page's range is bounded and <= 256 KiB, as are its bytes,
    CACHE_PAGE_BYTES; a descriptor page's limit is 1-500 and its items <= limit, CACHE_PAGE_LIMIT. Attach to the first
    stable screen (requests that start in [attach.start, attach.stable], both instants included) reads in all at most
    one getRun, at most 1000 descriptors and at most 4 MiB of body pages, else ATTACH_READS: Q6 as S2A-R-104 states it,
    a budget of reads over that interval, so a page read again after an eviction counts again (a first screen needs
    no eviction). An SSE frame of seq <= head_seq that carries a body is a replay of a body, INITIAL_REPLAY. head_seq is
    the getRun watermark, an integer >= 0, and every frame's seq an integer >= 1 (events' AUTOINCREMENT), else
    OBSERVATION_INVALID (S2A-R-105). No body page at all is CACHE_UNOBSERVED. The retained descriptors and body bytes
    (the peak after evictions) are not observable from outside the TUI: the debug half's (Q5 (ii)), with the release
    RSS as corroboration (Q5 (iii))."""
    return _guarded(_cache_clause, facts)


def searches(requests):
    return [r for r in requests if r['kind'] == 'other' and r.get('path', '').partition('?')[0].endswith('/search')]


def paged(requests):
    """Every page request of the client (CR-028 §2: 2 page requests in flight): descriptors, bodies, a search, and the
    Run's inputs (T10S4B-R-100)."""
    inputs = [r for r in requests if r['kind'] == 'other' and r.get('path', '').partition('?')[0].endswith('/inputs')]
    return [r for r in requests if r['kind'] in PAGE_KINDS] + searches(requests) + inputs


def in_flight(pages):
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
    return peak, at


def _cache_clause(facts):
    requests, attach, frames = facts['requests'], facts['attach'], facts['sse_frames']
    if not isinstance(requests, list) or not isinstance(frames, list):
        raise TypeError('requests and sse_frames: lists')
    if any(not _int(attach.get(k)) for k in ('start_mono_ns', 'stable_mono_ns', 'head_seq')) \
            or attach['stable_mono_ns'] < attach['start_mono_ns'] or attach['head_seq'] < 0:
        raise ValueError('attach: start_mono_ns <= stable_mono_ns, head_seq >= 0 (the getRun watermark)')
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
    peak, at = in_flight(paged(requests))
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
        if not isinstance(f, dict) or not _int(f.get('seq')) or f['seq'] < 1 or not _int(f.get('body_bytes')) or f['body_bytes'] < 0:
            return result('FAIL', 'OBSERVATION_INVALID', error=f'sse frame {index} malformed')
        if f['seq'] <= attach['head_seq'] and f['body_bytes'] > 0:
            replayed.append(f)
    if replayed:
        return result('FAIL', 'INITIAL_REPLAY', frames=len(replayed), body_bytes=sum(f['body_bytes'] for f in replayed),
                      head_seq=attach['head_seq'])
    return result('PASS', pages=len(pages), max_in_flight=peak, attach_reads=reads)


# -- DC-T10S2A-CLOCKS: the round's clock sources, one verdict ---------------------------------------------------------
def clock_check(clocks: dict, readers: dict) -> dict:
    """DC-T10S2A-CLOCKS D2. Both callers return a FAIL unchanged. On PASS they continue with their samples (D3).
    Each name of required_clock_sources(readers) and each name `clocks` carries is one of: absent (required, no key),
    null (required, null), invalid (neither null nor a clock {boot_id, time_ns} of two non-empty strings; a non-string
    name; 'clocks' when `clocks` is not a dict), differs (a valid clock not the driver's (boot_id, time_ns); with no
    valid driver clock, every other valid clock), or fine. A source not required may be absent or null (unused), but a
    clock it carries must be the driver's (round 1's "every entry equal": the sampler's too). Any of the four lists
    non-empty: FAIL CLOCK_IDENTITY with `required` (list) and the four lists (sorted names, each cut to 80 characters,
    at most 10 names a list): absent and null fail alike and are told apart. Else PASS with `sources`, the sorted
    names that carry a clock. A malformed `readers` is OBSERVATION_INVALID."""
    return _guarded(_clock_check, clocks, readers)


def _clock_check(clocks, readers):
    required = required_clock_sources(readers)
    found = {'absent': [], 'null': [], 'invalid': [], 'differs': []}
    if not isinstance(clocks, dict):
        found['invalid'].append('clocks')
    else:
        driver = _clock(clocks.get('driver'))
        for name in list(required) + [k for k in clocks if k not in required]:
            if not isinstance(name, str):
                found['invalid'].append(name)
            elif name not in clocks:
                found['absent'].append(name)   # a required source: a name not required is only iterated when carried
            elif clocks[name] is None:
                if name in required:
                    found['null'].append(name)
            elif _clock(clocks[name]) is None:
                found['invalid'].append(name)
            elif _clock(clocks[name]) != driver:
                found['differs'].append(name)
    if any(found.values()):
        return result('FAIL', 'CLOCK_IDENTITY', required=list(required), **{k: _listed(v) for k, v in found.items()})
    return result('PASS', sources=sorted(k for k, v in clocks.items() if v is not None))


# -- P11: writer-busy detach (S3-A R4) ------------------------------------------------------------------------------
def detach_clause(samples: list[dict], locks: dict, parts: list, clocks: dict, readers: dict) -> dict:
    """The done_when "writer忙时脱离≤1s" reference samples (S3-A R4), each {id (the sample's own), tui {pid, start_time} (the
    fresh TUI of this sample), choice (the menu's, under the cursor in the last complete frame before the Enter), poll (the
    poll after which the poller gave its word), enter_mono_ns and entered_mono_ns (before and after the write of the Enter),
    exit_mono_ns (the TUI's own end seen), restore_mono_ns (the outer screen's ESC[?1049l and the last byte after it), exit,
    signal (how it ended), commands [{name, command_id}] (every command request this TUI ever sent), before and after
    {start_mono_ns, end_mono_ns, watermark} (the Run's watermark read before its turn and after its end)}. `locks`: {host
    (the host's pid), file (state.db-shm as /proc/locks names it), rows (lock_poll.py's journal, its values in order)};
    `parts`: the seqs of the block's parts in the independent stream. `clocks`, `readers`: the round's clock identities and
    the roles start_identity gets; the first check is clock_check(clocks, readers), its FAIL returned as is.

    A journal that is no poller's, or no part, is OBSERVATION_INVALID. A sample without its id or a valid tui identity, or
    with a malformed fact, is SAMPLE_INVALID; one whose id or TUI identity an earlier sample has is DETACH_SAMPLE_DUPLICATE
    (S2A-R-107). The end points come after the Enter, and each watermark read ends no earlier than it began, else
    CLOCK_ORDER; the end is the later of the two; a watermark that goes back is SAMPLE_INVALID. The poller's word was for
    this TUI, begun before the Enter, after HOLD_NS inside one run of positive polls as (a) below has them, else
    OBSERVATION_INVALID. The choice is 脱离, else
    DETACH_CHOICE; the TUI exited 0 and by no signal, else DETACH_EXIT; it sent no command, else DETACH_COMMAND; end - Enter
    <= 1 s (inclusive), else DETACH_LATENCY: each of these for EVERY sample, busy or not. Exactly DETACH_SAMPLES samples, else
    DETACH_SAMPLE_COUNT. At least DETACH_BUSY of them busy, else OBSERVATION_INVALID. Busy is both: (a) one run of positive
    polls, neighbours at most POLL_GAP_NS from the start of one to the end of the next, has a poll that ended by the Enter's
    write and one that began after it; (b) a part of the block had committed before the Enter and another one did after the
    end: at or below a watermark read before the one, above a watermark read after the other.
    `observed` says of each sample its times, its holds and the poll gaps above POLL_GAP_NS from the Enter to the end, in ns
    from the Enter. A reference sample of the release run only: a debug run is never judged against the 1 s (done_when
    "普通debug不以1s抖动判失败")."""
    return _guarded(_detach_clause, samples, locks, parts, clocks, readers)


def _writes(text: str, host: int, file: str) -> bool:
    """Whether a line of /proc/locks is the host's own granted, exclusive POSIX lock over the write byte of the file (a waiter's
    line begins with `->`)."""
    words = text.split()
    return len(words) == 7 and words[:5] == ['POSIX', 'ADVISORY', 'WRITE', str(host), file] and words[5].isdigit() \
        and int(words[5]) <= WRITE_BYTE and (words[6] == 'EOF' or (words[6].isdigit() and int(words[6]) >= WRITE_BYTE))


def _lock_journal(locks) -> tuple:
    """lock_poll.py's journal read again: ([(begin, end, held)] of its polls, {poll: (the TUI it gave its word for, when it began
    to)}). The poller has one clock and does one thing after the other: over its polls, questions and words the time never
    goes back (T10S3P3-R-152), a question follows a poll, and a word names the last poll before it, which has no other."""
    host, file, rows = locks['host'], locks['file'], locks['rows']
    if not _int(host) or not _text(file) or not isinstance(rows, list):
        raise ValueError('lock journal: a host, a file and rows')
    sets, polls, words, armed, last = [], [], {}, None, 0
    for index, row in enumerate(rows):
        if isinstance(row, list) and len(row) == 3 and all(map(_int, row)) and last <= row[0] <= row[1] \
                and 0 <= row[2] < len(sets):
            polls.append((row[0], row[1], sets[row[2]]))
            last = row[1]
        elif isinstance(row, dict) and set(row) == {'set', 'locks'} and _int(row['set']) and row['set'] == len(sets) \
                and isinstance(row['locks'], list) and all(isinstance(x, str) for x in row['locks']):
            sets.append(any(_writes(x, host, file) for x in row['locks']))
        elif isinstance(row, dict) and set(row) == {'arm', 'mono_ns'} and _int(row['arm']) and row['arm'] > 0 \
                and polls and armed is None and _int(row['mono_ns']) and last <= row['mono_ns']:
            armed, last = row['arm'], row['mono_ns']
        elif isinstance(row, dict) and set(row) == {'edge', 'poll', 'mono_ns', 'said_mono_ns'} \
                and all(map(_int, row.values())) and armed is not None and row['edge'] == armed \
                and row['poll'] == len(polls) - 1 and row['poll'] not in words and last <= row['mono_ns'] <= row['said_mono_ns']:
            words[row['poll']], armed, last = (armed, row['mono_ns']), None, row['said_mono_ns']
        else:
            raise ValueError(f'lock journal: row {index} is none of the poller\'s')
    if not polls:
        raise ValueError('lock journal: no poll')
    return polls, words


def _holds(polls) -> list:
    """The runs of positive polls, each (its first poll, its last one)."""
    runs = []
    for k, (_, end, held) in enumerate(polls):
        if held and runs and runs[-1][1] == k - 1 and end - polls[k - 1][0] <= POLL_GAP_NS:
            runs[-1][1] = k
        elif held:
            runs.append([k, k])
    return runs


def _worded(sample, polls, words, runs) -> bool:
    """Whether the poller gave its word for this TUI at the poll the driver's Enter names, before that Enter, the lock seen held for
    HOLD_NS before it: that long inside the one run of `_holds` which has this poll."""
    who, at = words.get(sample['poll'], (None, None))
    if who != sample['tui']['pid'] or at > sample['enter_mono_ns']:
        return False
    return any(i <= sample['poll'] <= j and polls[sample['poll']][0] - polls[i][0] >= HOLD_NS for i, j in runs)


def _observed(sample, polls, runs, parts) -> dict:
    enter, entered = sample['enter_mono_ns'], sample['entered_mono_ns']
    end = max(sample['exit_mono_ns'], sample['restore_mono_ns'])
    spans = [(polls[i][0], polls[j][1]) for i, j in runs]
    across = [span for (i, j), span in zip(runs, spans) if polls[i][1] <= enter and polls[j][0] >= entered]
    apart = [(polls[k - 1][0], polls[k][1]) for k in range(1, len(polls)) if polls[k][1] >= enter and polls[k - 1][0] <= end]
    before, after = sample['before'], sample['after']
    done = bisect.bisect_right(parts, before['watermark']) if before['end_mono_ns'] <= enter else 0
    left = len(parts) - bisect.bisect_right(parts, after['watermark']) if after['start_mono_ns'] >= end else 0

    def since(spans):
        return [[a - enter, b - enter] for a, b in spans]
    return dict(id=sample['id'], duration_ns=end - enter, exit_ns=sample['exit_mono_ns'] - enter,
                restore_ns=sample['restore_mono_ns'] - enter, busy=bool(across) and done > 0 and left > 0,
                hold=since(across)[0] if across else None, holds=since([s for s in spans if s[1] >= enter and s[0] <= end]),
                gaps=since([g for g in apart if g[1] - g[0] > POLL_GAP_NS]), max_gap_ns=max((b - a for a, b in apart), default=None),
                parts_before=done, parts_after=left)


def _sample_shaped(s) -> bool:
    return isinstance(s, dict) and _text(s.get('id')) and _identity(s.get('tui')) is not None \
        and all(_int(s.get(k)) for k in ('poll', 'enter_mono_ns', 'entered_mono_ns', 'exit_mono_ns', 'restore_mono_ns')) \
        and all(s.get(k) is None or _int(s[k]) for k in ('exit', 'signal')) and isinstance(s.get('commands'), list) \
        and all(isinstance(c, dict) and _text(c.get('name')) and _text(c.get('command_id')) for c in s['commands']) \
        and all(isinstance(s.get(k), dict) and all(_int(s[k].get(x)) for x in ('start_mono_ns', 'end_mono_ns', 'watermark'))
                and s[k]['start_mono_ns'] >= 0 for k in ('before', 'after')) and 0 <= s['before']['watermark'] <= s['after']['watermark']


def _detach_clause(samples, locks, parts, clocks, readers):
    check = clock_check(clocks, readers)
    if check['status'] != 'PASS':
        return check
    if not isinstance(samples, list):
        raise TypeError('samples: a list')
    if not isinstance(parts, list) or not parts or not all(map(_int, parts)) or any(a >= b for a, b in zip(parts, parts[1:])):
        raise ValueError('parts: the block\'s seqs in order')
    polls, words = _lock_journal(locks)
    runs = _holds(polls)
    ids, tuis = {}, {}
    for index, s in enumerate(samples):
        if not _sample_shaped(s):
            return result('FAIL', 'SAMPLE_INVALID', sample=index)
        tui = _identity(s['tui'])
        for same, seen, key in (('id', ids, s['id']), ('tui', tuis, tui)):
            if key in seen:
                return result('FAIL', 'DETACH_SAMPLE_DUPLICATE', sample=index, of=seen[key], same=same)
        ids[s['id']], tuis[tui] = index, index
        enter = s['enter_mono_ns']
        if s['exit_mono_ns'] <= enter or s['restore_mono_ns'] <= enter or s['entered_mono_ns'] < enter \
                or any(s[k]['end_mono_ns'] < s[k]['start_mono_ns'] for k in ('before', 'after')):
            return result('FAIL', 'CLOCK_ORDER', sample=index)
        if not _worded(s, polls, words, runs):
            return result('FAIL', 'OBSERVATION_INVALID', sample=index, error='no word of the lock poller for this Enter')
    observed = [_observed(s, polls, runs, parts) for s in samples]
    for index, (s, seen) in enumerate(zip(samples, observed)):
        if s['choice'] != DETACH_CHOICE:
            return result('FAIL', 'DETACH_CHOICE', sample=index, choice=str(s['choice'])[:40], observed=observed)
        if (s['exit'], s['signal']) != (0, None):
            return result('FAIL', 'DETACH_EXIT', sample=index, exit=s['exit'], signal=s['signal'], observed=observed)
        if s['commands']:
            return result('FAIL', 'DETACH_COMMAND', sample=index, observed=observed, commands=sorted(
                {f"{c['name'][:40]}:{c['command_id'][:80]}" for c in s['commands']})[:10])
        if seen['duration_ns'] > DETACH_LIMIT_NS:
            return result('FAIL', 'DETACH_LATENCY', sample=index, duration_ns=seen['duration_ns'], limit_ns=DETACH_LIMIT_NS,
                          observed=observed)
    if len(samples) != DETACH_SAMPLES:
        return result('FAIL', 'DETACH_SAMPLE_COUNT', count=len(samples), required=DETACH_SAMPLES, observed=observed)
    busy = sum(o['busy'] for o in observed)
    facts = dict(samples=len(samples), busy=busy, observed=observed)
    if busy < DETACH_BUSY:
        return result('FAIL', 'OBSERVATION_INVALID', required=DETACH_BUSY, **facts)
    return result('PASS', max_ns=max(o['duration_ns'] for o in observed), limit_ns=DETACH_LIMIT_NS, **facts)


# -- R-106: who read start_mono_ns ----------------------------------------------------------------------------------
def start_identity(kind: str, samples: list[dict], readers: dict, clocks: dict) -> dict:
    """Lead ruling R-106: every sample's start_reader {pid, start_time} is the process that read its start_mono_ns.
    input: the outer timer itself (readers['timer']; it reads both ends on one clock), else START_READER. event: the
    load agent (readers['agent']), else START_READER. The renderer (readers['renderer']) is never a start reader
    (RENDERER_CLOCK). The timer (the driver), the renderer and the agent (when given; the event kind needs it) are
    three processes: two of them with one (pid, start_time) is ROLE_IDENTITY (S2A-R-101). After these role checks, for
    both kinds, clock_check(clocks, readers), its FAIL returned as is (DC-T10S2A-CLOCKS D3; the round's clock sources
    in the module docstring): a declared agent, which the event kind always has, makes 'agent' a required source, its
    clock the driver's (boot_id, time namespace; derive.evaluate's CLOCK_IDENTITY). No samples is OBSERVATION_INVALID."""
    return _guarded(_start_identity, kind, samples, readers, clocks)


def _start_identity(kind, samples, readers, clocks):
    if kind not in START_KINDS:
        return result('FAIL', 'KIND_UNKNOWN', kind=str(kind)[:80])
    roles = {role: _identity(readers.get(role)) for role in START_ROLES}
    timer, renderer = roles['timer'], roles['renderer']
    expected = timer if kind == 'input' else roles['agent']
    if timer is None or renderer is None or expected is None:
        return result('FAIL', 'OBSERVATION_INVALID', error='timer, renderer and (event) agent identities required')
    for a, b in itertools.combinations([role for role in START_ROLES if roles[role] is not None], 2):
        if roles[a] == roles[b]:
            return result('FAIL', 'ROLE_IDENTITY', roles=[a, b], identity=list(roles[a]))
    check = clock_check(clocks, readers)
    if check['status'] != 'PASS':
        return check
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


# -- m4/tui-block/record.json ---------------------------------------------------------------------------------------
def _decision_problem(value):
    if not isinstance(value, dict) or value.get('status') not in DECISION_STATUSES:
        return 'status PASS, FAIL or NOT_RUN'
    reason = value.get('reason')
    if value['status'] == 'PASS':
        return 'a PASS carries no reason' if 'reason' in value else None
    return None if isinstance(reason, str) and reason else f"a {value['status']} needs its reason"


def _record_sources(identities):
    """required_clock_sources of the record's identities, the timer as the driver: the agent's identity decides 'agent'
    (a malformed one, already a problem of the identities, still requires its clock)."""
    try:
        return required_clock_sources({'agent': identities.get('agent') if isinstance(identities, dict) else None})
    except ValueError:
        return ROUND_CLOCK_SOURCES + ('agent',)


def record_problems(record) -> list[str]:
    """What is wrong with the `record` of m4/tui-block/record.json (collect.subrecord(evidence, 'tui-block', record, raw));
    [] when it has the shape: exactly RECORD_KEYS; gate (bool) and the matching mode (collect.check_mode); clauses: exactly
    TUI_CLAUSES, each a decision (derive.result: status PASS with no reason, or FAIL/NOT_RUN with a reason; a clause
    not yet delivered is NOT_RUN with its reason); detach: a decision (done_when, never a test row); identities: timer,
    renderer, host and agent (DC-T10S2A-CLOCKS D3: the record declares the round's roles; agent null: no single load
    agent is named: none ran, or, in tui-block, two did, which its session.json's load_runs name with their clocks), each
    {pid, start_time} or null; clocks: name -> {boot_id, time_ns} or null, 'driver' included, with a
    key for every source in required_clock_sources of the identities (the timer as the driver: identities['agent']
    decides 'agent'): a missing key is a problem ('clocks: missing key <name>'), an explicit null is no shape problem
    (the evaluators fail it); seconds: step -> non-negative number, a float finite (an integer of any size is finite:
    S2A-R-302); failures: a list of strings. No NaN or infinity anywhere in it (S2A-R-109: Python's json writes and
    reads them, strict JSON has none)."""
    if not isinstance(record, dict):
        return ['record: a JSON object']
    problems = []
    where = _nonfinite(record)
    if where:
        problems.append(f'non-finite number at {where[:200]}')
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
    if isinstance(clocks, dict):
        problems += [f'clocks: missing key {name}' for name in _record_sources(identities) if name not in clocks]
    seconds = record.get('seconds')
    if not isinstance(seconds, dict) or any(not isinstance(k, str) or isinstance(v, bool) or not isinstance(v, (int, float))
                                            or (isinstance(v, float) and not math.isfinite(v)) or v < 0
                                            for k, v in seconds.items()):
        problems.append('seconds: step -> finite non-negative number')
    failures = record.get('failures')
    if not isinstance(failures, list) or any(not isinstance(f, str) for f in failures):
        problems.append('failures: a list of strings')
    return problems

"""M4-T10 S0: shared judgement functions for the T05/T07/T10 release sub-cases (CR-028 §5.1; ADR-042 decisions 2, 5, §9).

Pure functions over recorded observations: no file, process or clock access. The caller verifies each raw file
(collect.checked_file) and passes its parsed records. terminal_p95, rss_bounds and coalesce_windows return
derive.result(): PASS only when the records prove every obligation; a missing, malformed or short record is FAIL with
its reason, never a PASS on fewer samples. p95_rank and p95 return an integer; measured_row returns a release row;
descriptors returns sample descriptors. Limits the AC states (100 ms, 500 ms, 1000 samples, 150 MiB, 256 MiB, 50 ms,
16 KiB) are module constants, not parameters, so a driver cannot lower them. RSS coverage is not one of those
sentences: it is derived from CR-028's table "活动60s、idle10s，100ms采样" (lead ruling 2026-12-09). Span must reach
duration - interval, every adjacent gap must be <= two intervals (a wider gap leaves a peak unobserved), and the mean
interval must be <= 1.05 intervals. Nothing here registers an obligation: derive.REQUIRED still lists TEST-015-05,
TEST-064-01 and TEST-064-02 as not delivered, so no row built here for them can become a release PASS until a later slice
adds its sub-case to REQUIRED. TEST-015-03's is there (M4-T07 S5b: paste_rss, rowed by collect.paste_rows); TEST-012-01's
rows come from t05_judge.
"""
from __future__ import annotations
import re
from collect import NAME
from derive import result

# AC-015-05 Given "80×24与180×40各≥1000样本", Then "各尺寸输入p95≤100ms、事件p95≤500ms"; AC-064-02 "每种尺寸输入≥1000次",
# "输入p95≤100ms". The minimum applies to each kind and each size (the strictest reading of both texts).
TERMINAL_SIZES = ('80x24', '180x40')
MIN_SAMPLES_PER_SIZE = 1000
P95_LIMIT_NS = {'input': 100_000_000, 'event': 500_000_000}
OUTER_CLOCK = 'outer_pty'   # AC-015-05 "非renderer独立计时"; ADR-042 §9 "外层PTY时钟", "不能只量renderer"

# AC-064-02 "idle host+TUI总RSS≤150MiB且分别记录/各≤150MiB，活动各≤256MiB"; CR-028 §5.1: VmRSS of /proc/<pid>/status,
# "不能把memory.current冒称RSS"; its table: "活动60s、idle10s，100ms采样" (the coverage rule is derived from this table,
# lead ruling 2026-12-09: span, gap <= 2 intervals, mean <= 1.05 intervals; not a tick-count gate). VmRSS is in kB (KiB).
RSS_SOURCE = 'proc_status_vmrss'
RSS_IDLE_TOTAL_KIB = 150 * 1024
RSS_ACTIVE_EACH_KIB = 256 * 1024
RSS_INTERVAL_NS = 100_000_000
RSS_PHASE_NS = {'idle': 10_000_000_000, 'active': 60_000_000_000}
RSS_ROLES = ('host', 'tui')

# AC-015-05 "每个合并窗口≤50ms或16KiB先到，关键事件计数完整；无丢键/重复提交"; CR-028 §5.1 "最长50 ms或16 KiB先到".
WINDOW_NS = 50_000_000
WINDOW_BYTES = 16 * 1024
KEY_EVENTS = ('tool', 'decision', 'acceptance')

# The obligations measured_row makes a row of: those still marked not delivered in derive.REQUIRED, TEST-015-03 and
# TEST-012-01; TEST-064-05 is T03's and has its own evaluate().
OWNED = ('TEST-012-01', 'TEST-015-03', 'TEST-015-05', 'TEST-064-01', 'TEST-064-02')
SHA256 = re.compile(r'^[0-9a-f]{64}$')
_INVALID = (KeyError, TypeError, ValueError, AttributeError, IndexError)


def _int(value) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _identity(value):
    """(pid, start_time) of a process record, or None when it does not identify one."""
    if not isinstance(value, dict) or not _int(value.get('pid')) or not _int(value.get('start_time')) or value['pid'] <= 0:
        return None
    return value['pid'], value['start_time']


def p95_rank(n: int) -> int:
    """1-based rank ceil(0.95 N) in exact integer arithmetic (CR-028 §5.1; ADR-042 decision 2; derive.py's sse_fast)."""
    return (95 * n + 99) // 100


def p95(values) -> int:
    """The ascending ceil(0.95 N)-th value; every sample counts, cold-start and slow ones included (CR-028 §5.1)."""
    ordered = sorted(values)
    if not ordered:
        raise ValueError('p95 of no samples')
    return ordered[p95_rank(len(ordered)) - 1]


def terminal_p95(kind: str, samples: list[dict], renderer: dict, sent: dict | None = None,
                 timer: dict | None = None) -> dict:
    """Input (<= 100 ms) or event (<= 500 ms) p95 per terminal size from outer-terminal clock samples.

    A sample is {kind, size, id, start_mono_ns, visible_mono_ns, latency_ns, clock, timer: {pid, start_time}}. Its
    visible time must come from the outer terminal (clock == outer_pty). `renderer` is the TUI's {pid, start_time}.
    `timer` is the outer timer's {pid, start_time}: every sample's timer equals it, else CLOCK_SOURCE (R-106). `sent`
    is the ids the load sent, per size, for this kind: seen != sent is SAMPLE_LOST (R-103). Both sizes need >= 1000
    distinct sent ids and >= 1000 distinct seen ids, including event (AC-015-05 Given, R-104). The start clock's
    boot_id and time namespace stay with the caller, as in derive.evaluate's CLOCK_IDENTITY. Omitting sent or timer
    is OBSERVATION_INVALID, not a pass."""
    try:
        return _terminal_p95(kind, samples, renderer, sent, timer)
    except _INVALID as exc:
        return result('FAIL', 'OBSERVATION_INVALID', error=str(exc)[:500])


def _terminal_p95(kind, samples, renderer, sent, outer_timer):
    if kind not in P95_LIMIT_NS:
        return result('FAIL', 'KIND_UNKNOWN', kind=str(kind)[:80])
    own = _identity(renderer)
    if own is None:
        return result('FAIL', 'OBSERVATION_INVALID', error='renderer identity {pid, start_time} missing')
    outer = _identity(outer_timer)
    if outer is None:
        return result('FAIL', 'OBSERVATION_INVALID', error='outer timer identity {pid, start_time} missing')
    if not isinstance(sent, dict) or any(size not in sent for size in TERMINAL_SIZES):
        return result('FAIL', 'OBSERVATION_INVALID', error='sent ids per size missing')
    latencies = {size: [] for size in TERMINAL_SIZES}
    ids = {size: set() for size in TERMINAL_SIZES}
    for index, s in enumerate(samples):
        if not isinstance(s, dict) or s.get('kind') != kind or s.get('size') not in TERMINAL_SIZES \
                or not (_int(s.get('id')) or isinstance(s.get('id'), str)) \
                or any(not _int(s[k]) for k in ('start_mono_ns', 'visible_mono_ns', 'latency_ns')):
            return result('FAIL', 'SAMPLE_INVALID', sample=index)
        if s.get('clock') != OUTER_CLOCK:
            return result('FAIL', 'RENDERER_CLOCK', why='label', sample=index)
        timer = _identity(s.get('timer'))
        if timer is None or timer == own:
            return result('FAIL', 'RENDERER_CLOCK', why='identity', sample=index)
        if timer != outer:
            return result('FAIL', 'CLOCK_SOURCE', sample=index)
        if s['visible_mono_ns'] < s['start_mono_ns']:
            return result('FAIL', 'CLOCK_ORDER', sample=index)
        if s['latency_ns'] != s['visible_mono_ns'] - s['start_mono_ns']:
            return result('FAIL', 'LATENCY_INVALID', sample=index)
        if s['id'] in ids[s['size']]:
            return result('FAIL', 'DUPLICATE_SAMPLE', size=s['size'], sample=index)
        ids[s['size']].add(s['id'])
        latencies[s['size']].append(s['latency_ns'])
    sent_ids = {}
    for size in TERMINAL_SIZES:
        values = sent[size]
        if not isinstance(values, list) or any(not (_int(v) or isinstance(v, str)) for v in values) \
                or len(set(values)) != len(values):
            return result('FAIL', 'OBSERVATION_INVALID', error='sent ids must be unique int or str values')
        sent_ids[size] = set(values)
    for size in TERMINAL_SIZES:
        if sent_ids[size] != ids[size]:
            return result('FAIL', 'SAMPLE_LOST', kind=kind, size=size, missing=len(sent_ids[size] - ids[size]),
                          unknown=len(ids[size] - sent_ids[size]))
    counts = {size: len(v) for size, v in latencies.items()}
    if any(n < MIN_SAMPLES_PER_SIZE for n in counts.values()):
        return result('FAIL', 'SAMPLE_COUNT', kind=kind, counts=counts, minimum=MIN_SAMPLES_PER_SIZE)
    limit = P95_LIMIT_NS[kind]
    sizes = {size: {'count': len(v), 'p95_ns': p95(v)} for size, v in latencies.items()}
    if any(s['p95_ns'] > limit for s in sizes.values()):
        return result('FAIL', 'LATENCY', kind=kind, limit_ns=limit, sizes=sizes)
    return result('PASS', kind=kind, limit_ns=limit, sizes=sizes)


def rss_bounds(ticks: list[dict]) -> dict:
    """AC-064-02 RSS from VmRSS ticks {phase: idle|active, t_mono_ns, source, host: {pid, start_time, vm_rss_kib},
    tui: {...}}. Idle: every tick's host+TUI <= 150 MiB (each <= 150 MiB follows: RSS > 0 is enforced). Active: every
    tick's host and TUI each <= 256 MiB. Coverage per phase is derived from CR-028's "活动60s、idle10s，100ms采样" (lead
    ruling R-101/R-102), not a tick count: span >= duration - interval (9.9 s idle, 59.9 s active); every adjacent gap
    <= 2 x 100 ms (a wider gap leaves a peak unobserved); mean interval <= 1.05 x 100 ms, i.e.
    (count - 1) * 21 * interval >= span * 20. RSS_COVERAGE names the failed part: span, gap or rate. A host restart is
    a new (pid, start_time) identity, listed per role."""
    try:
        return _rss_bounds(ticks)
    except _INVALID as exc:
        return result('FAIL', 'OBSERVATION_INVALID', error=str(exc)[:500])


def _rss_bounds(ticks):
    phases = {phase: [] for phase in RSS_PHASE_NS}
    identities = {role: [] for role in RSS_ROLES}
    for index, tick in enumerate(ticks):
        if not isinstance(tick, dict) or tick.get('phase') not in RSS_PHASE_NS or not _int(tick.get('t_mono_ns')):
            return result('FAIL', 'SAMPLE_INVALID', tick=index)
        if tick.get('source') != RSS_SOURCE:
            return result('FAIL', 'RSS_SOURCE', tick=index, source=str(tick.get('source'))[:80])
        for role in RSS_ROLES:
            proc = tick.get(role)
            if not isinstance(proc, dict):
                return result('FAIL', 'RSS_SAMPLE_MISSING', tick=index, role=role)
            ident = _identity(proc)
            if ident is None or not _int(proc.get('vm_rss_kib')) or proc['vm_rss_kib'] <= 0:
                return result('FAIL', 'SAMPLE_INVALID', tick=index, role=role)
            if list(ident) not in identities[role]:
                identities[role].append(list(ident))
        seen = phases[tick['phase']]
        if seen and tick['t_mono_ns'] <= seen[-1]['t_mono_ns']:
            return result('FAIL', 'SAMPLE_INVALID', tick=index, why='time not increasing')
        seen.append(tick)
    detail = {}
    for phase, seen in phases.items():
        times = [t['t_mono_ns'] for t in seen]
        span = times[-1] - times[0] if len(times) >= 2 else 0
        gaps = [b - a for a, b in zip(times, times[1:])]
        gap = max(gaps, default=0)
        # Derived: duration - interval; 2 x interval; 1.05 x interval via (count-1)*21*interval >= span*20.
        minimum_span = RSS_PHASE_NS[phase] - RSS_INTERVAL_NS
        if span < minimum_span:
            return result('FAIL', 'RSS_COVERAGE', part='span', phase=phase, count=len(seen), span_ns=span,
                          minimum_span_ns=minimum_span, max_gap_ns=gap)
        if any(g > 2 * RSS_INTERVAL_NS for g in gaps):
            return result('FAIL', 'RSS_COVERAGE', part='gap', phase=phase, count=len(seen), span_ns=span,
                          max_gap_ns=gap, limit_gap_ns=2 * RSS_INTERVAL_NS)
        if (len(seen) - 1) * 21 * RSS_INTERVAL_NS < span * 20:
            return result('FAIL', 'RSS_COVERAGE', part='rate', phase=phase, count=len(seen), span_ns=span, max_gap_ns=gap)
        detail[phase] = {'count': len(seen), 'span_ns': span, 'max_gap_ns': gap}
    idle_total = max(t['host']['vm_rss_kib'] + t['tui']['vm_rss_kib'] for t in phases['idle'])
    detail['idle'].update(max_total_kib=idle_total, **{f'max_{role}_kib': max(t[role]['vm_rss_kib'] for t in phases['idle'])
                                                        for role in RSS_ROLES})
    if idle_total > RSS_IDLE_TOTAL_KIB:
        return result('FAIL', 'RSS_IDLE', max_total_kib=idle_total, limit_kib=RSS_IDLE_TOTAL_KIB, idle=detail['idle'])
    for role in RSS_ROLES:
        peak = max(t[role]['vm_rss_kib'] for t in phases['active'])
        detail['active'][f'max_{role}_kib'] = peak
        if peak > RSS_ACTIVE_EACH_KIB:
            return result('FAIL', 'RSS_ACTIVE', role=role, max_kib=peak, limit_kib=RSS_ACTIVE_EACH_KIB)
    return result('PASS', **detail, identities=identities)


# TEST-015-03's paste RSS sub-case (AC-015-03, CR-028 §4 and §5.1; ADR-042's budget row: 粘贴 RSS 增量 <= 16 MiB).
PASTE_BODY_BYTES = 64 << 20
PASTE_MARKER_BYTES = 6                    # ESC [ 2 0 0 ~
PASTE_LIMIT_KIB = 16 * 1024
PASTE_WINDOW_NS = {'idle': 3 * 10**9, 'settle': 2 * 10**9}   # the least each window lasts
PASTE_REFUSED = 'UI_INPUT_TOO_LARGE'


def after_settle(times: list[int], seen: dict) -> list[int]:
    """The sampler's times past the settle window: with one of them the window's last interval is observed whole."""
    return [t for t in times if t > seen['settle']['to_ns']]


def paste_rss(ticks: list[dict], seen: dict) -> dict:
    """AC-015-03 "release 未完成 paste RSS 增量合格" from the sampler's raw ticks (rss_poll.py) and what the outer terminal
    recorded (`m4_measure paste`, paste.json): the largest VmRSS of the TUI from the paste's first byte to the end of the
    settle window minus the largest of the idle window before it is at most 16 MiB; and so is the kernel's own peak.

    - Windows: idle, paste and settle in order, idle >= 3 s, settle >= 2 s, the end marker and the key after them.
    - The high-water mark (S5B-N1): the whole paste takes less than two ticks to read, so a peak between them is in no
      tick. The terminal reads the TUI's VmHWM between the idle window and the paste, and between the settle window and
      the end marker. The second minus the idle window's largest VmRSS is at most 16 MiB too, unless the mark did not
      rise between the two: then a peak of the TUI's start is above everything the paste took (PASTE_HWM).
    - The paste: its start marker and all 64 MiB written, the last byte included (PASTE_SHORT).
    - One TUI: every tick of the run is of the pid and start time the terminal read before and after (PASTE_IDENTITY).
    - Coverage, as rss_bounds judges it (R-101, R-102: a 100 ms schedule; adjacent gap <= 2 intervals, mean interval
      <= 1.05): over the whole range from the tick before the idle window to the tick after the settle window, both of
      which exist, so no part of a window is unobserved (RSS_COVERAGE).
    - The answer (PASTE_ANSWER): the old draft before the paste; after the end marker the refusal with the old draft
      unchanged; after the key the old draft with that key. The terminal is one FIFO, so the TUI has then read every
      byte of the paste."""
    try:
        return _paste_rss(ticks, seen)
    except _INVALID as exc:
        return result('FAIL', 'OBSERVATION_INVALID', error=str(exc)[:500])


def _paste_rss(ticks, seen):
    stamps = [seen['idle']['from_ns'], seen['idle']['to_ns'], seen['paste']['from_ns'], seen['paste']['to_ns'],
              seen['settle']['from_ns'], seen['settle']['to_ns'], seen['end_marker_ns'], seen['key_ns']]
    marks = [seen['hwm']['idle'], seen['hwm']['settle']]
    order = [*stamps[:2], marks[0]['read_ns'], *stamps[2:6], marks[1]['read_ns'], *stamps[6:]]
    if not all(_int(s) for s in order) or order != sorted(order):
        return result('FAIL', 'PASTE_WINDOW', part='order')
    for name, least in PASTE_WINDOW_NS.items():
        if seen[name]['to_ns'] - seen[name]['from_ns'] < least:
            return result('FAIL', 'PASTE_WINDOW', part=name, minimum_ns=least)
    written = seen['paste']['marker_bytes'], seen['paste']['body_bytes']
    if written != (PASTE_MARKER_BYTES, PASTE_BODY_BYTES):
        return result('FAIL', 'PASTE_SHORT', written=list(written), expected=[PASTE_MARKER_BYTES, PASTE_BODY_BYTES])
    own = _identity(seen['tui'])
    if own is None or _identity(seen['tui_after']) != own:
        return result('FAIL', 'PASTE_IDENTITY', part='terminal')
    for name, mark in zip(('idle', 'settle'), marks):
        if _identity(mark) != own:
            return result('FAIL', 'PASTE_IDENTITY', part='hwm')
        if not _int(mark['vm_hwm_kib']) or mark['vm_hwm_kib'] <= 0:
            return result('FAIL', 'SAMPLE_INVALID', part=name)
    hwm_idle, hwm_settle = (mark['vm_hwm_kib'] for mark in marks)
    if hwm_settle < hwm_idle:
        return result('FAIL', 'PASTE_HWM', part='fell', hwm_idle_kib=hwm_idle, hwm_settle_kib=hwm_settle)
    times = []
    for index, tick in enumerate(ticks):
        if tick['source'] != RSS_SOURCE:
            return result('FAIL', 'RSS_SOURCE', tick=index)
        if _identity(tick['tui']) != own:
            return result('FAIL', 'PASTE_IDENTITY', part='tick', tick=index)
        if not _int(tick['t_mono_ns']) or not _int(tick['tui']['vm_rss_kib']) or tick['tui']['vm_rss_kib'] <= 0 \
                or (times and tick['t_mono_ns'] <= times[-1]):
            return result('FAIL', 'SAMPLE_INVALID', tick=index)
        times.append(tick['t_mono_ns'])
    first, last = stamps[0], stamps[5]
    before = [t for t in times if t < first]
    after = after_settle(times, seen)
    if not before or not after:
        return result('FAIL', 'RSS_COVERAGE', part='range', count=len(times))
    covered = [t for t in times if before[-1] <= t <= after[0]]
    gap = max(b - a for a, b in zip(covered, covered[1:]))
    if gap > 2 * RSS_INTERVAL_NS:
        return result('FAIL', 'RSS_COVERAGE', part='gap', max_gap_ns=gap, limit_gap_ns=2 * RSS_INTERVAL_NS)
    if (len(covered) - 1) * 21 * RSS_INTERVAL_NS < (covered[-1] - covered[0]) * 20:
        return result('FAIL', 'RSS_COVERAGE', part='rate', count=len(covered), max_gap_ns=gap)
    draft, key = seen['draft'], seen['key']
    if not draft.strip() or len(key) != 1:
        raise ValueError('a draft and one key')
    for name, since, line in (('before', None, draft), ('refused', stamps[6], draft), ('answered', stamps[7], draft + key)):
        shown = seen[name]
        if shown['rows'][-2] != seen['prompt'] + line or (since is not None and shown['read_ns'] < since) \
                or (name == 'refused' and not any(PASTE_REFUSED in row for row in shown['rows'])):
            return result('FAIL', 'PASTE_ANSWER', part=name)
    rss = {'idle': [], 'paste': []}
    for tick in ticks:
        for name, low, high in (('idle', first, stamps[1]), ('paste', stamps[2], last)):
            if low <= tick['t_mono_ns'] <= high:
                rss[name].append(tick['tui']['vm_rss_kib'])
    idle, during = max(rss['idle']), max(rss['paste'])
    facts = {'idle_max_kib': idle, 'paste_max_kib': during, 'delta_kib': during - idle, 'limit_kib': PASTE_LIMIT_KIB,
             'idle_ticks': len(rss['idle']), 'paste_ticks': len(rss['paste']), 'max_gap_ns': gap,
             'paste_ns': stamps[3] - stamps[2], 'hwm_idle_kib': hwm_idle, 'hwm_settle_kib': hwm_settle,
             'hwm_rise_kib': hwm_settle - hwm_idle, 'hwm_delta_kib': hwm_settle - idle}
    if during - idle > PASTE_LIMIT_KIB:
        return result('FAIL', 'PASTE_RSS', **facts)
    if hwm_settle > hwm_idle and hwm_settle - idle > PASTE_LIMIT_KIB:
        return result('FAIL', 'PASTE_HWM', **facts)
    return result('PASS', **facts)


def coalesce_windows(windows: list[dict], facts: dict) -> dict:
    """AC-015-05 coalescing windows {opened_mono_ns, closed_mono_ns, bytes, key_events: {tool, decision, acceptance}},
    in order and not overlapping. Each window lasts <= 50 ms and holds <= 16 KiB. `facts`: key_events (the load's
    committed boundary events per kind, each >= 1), keys_sent/keys_seen and submits_sent/submits_committed (ids):
    every key seen exactly once, every submit committed exactly once. submits_sent empty is SUBMITS_MISSING (R-105):
    the load submits at least once, so 'no duplicate submit' is observed rather than vacuous."""
    try:
        return _coalesce_windows(windows, facts)
    except _INVALID as exc:
        return result('FAIL', 'OBSERVATION_INVALID', error=str(exc)[:500])


def _ids(values, what):
    if not isinstance(values, list) or any(not (_int(v) or isinstance(v, str)) for v in values):
        raise ValueError(f'{what}: a list of int or str ids')
    return values


def _coalesce_windows(windows, facts):
    expected = {kind: facts['key_events'][kind] for kind in KEY_EVENTS}
    if any(not _int(n) or n < 0 for n in expected.values()):
        raise ValueError('key_events: counts must be non-negative integers')
    keys_sent, keys_seen = _ids(facts['keys_sent'], 'keys_sent'), _ids(facts['keys_seen'], 'keys_seen')
    submits_sent, committed = _ids(facts['submits_sent'], 'submits_sent'), _ids(facts['submits_committed'], 'submits_committed')
    if not keys_sent or len(set(keys_sent)) != len(keys_sent) or len(set(submits_sent)) != len(submits_sent):
        raise ValueError('keys_sent must be non-empty; sent keys and submits must be unique')
    if not isinstance(windows, list):
        raise TypeError('windows: a list of window records')
    if not windows:
        return result('FAIL', 'WINDOWS_MISSING')
    seen = dict.fromkeys(KEY_EVENTS, 0)
    longest = largest = 0
    previous = None
    for index, w in enumerate(windows):
        if not isinstance(w, dict) or any(not _int(w.get(k)) for k in ('opened_mono_ns', 'closed_mono_ns', 'bytes')) \
                or w['bytes'] < 0 or w['closed_mono_ns'] < w['opened_mono_ns'] \
                or (previous is not None and w['opened_mono_ns'] < previous) \
                or not isinstance(w.get('key_events'), dict) \
                or any(not _int(w['key_events'].get(k)) or w['key_events'][k] < 0 for k in KEY_EVENTS):
            return result('FAIL', 'WINDOW_INVALID', window=index)
        duration = w['closed_mono_ns'] - w['opened_mono_ns']
        if duration > WINDOW_NS:
            return result('FAIL', 'WINDOW_TIME', window=index, duration_ns=duration, limit_ns=WINDOW_NS)
        if w['bytes'] > WINDOW_BYTES:
            return result('FAIL', 'WINDOW_BYTES', window=index, bytes=w['bytes'], limit_bytes=WINDOW_BYTES)
        previous = w['closed_mono_ns']
        longest, largest = max(longest, duration), max(largest, w['bytes'])
        for kind in KEY_EVENTS:
            seen[kind] += w['key_events'][kind]
    for kind in KEY_EVENTS:
        if expected[kind] < 1 or seen[kind] != expected[kind]:
            return result('FAIL', 'KEY_EVENT_COUNT', kind=kind, expected=expected[kind], seen=seen[kind])
    if not submits_sent:
        return result('FAIL', 'SUBMITS_MISSING')
    for sent, got, (lost, duplicate, unexpected) in (
            (keys_sent, keys_seen, ('KEY_LOST', 'KEY_DUPLICATE', 'KEY_UNEXPECTED')),
            (submits_sent, committed, ('SUBMIT_LOST', 'DUPLICATE_SUBMIT', 'SUBMIT_UNEXPECTED'))):
        if set(sent) - set(got):
            return result('FAIL', lost, missing=len(set(sent) - set(got)))
        if len(set(got)) != len(got):
            return result('FAIL', duplicate, duplicates=len(got) - len(set(got)))
        if set(got) - set(sent):
            return result('FAIL', unexpected, unexpected=len(set(got) - set(sent)))
    return result('PASS', windows=len(windows), max_duration_ns=longest, max_bytes=largest, key_events=seen,
                  keys=len(keys_sent), submits=len(submits_sent))


def _ref_ok(ref) -> bool:
    if not isinstance(ref, dict) or set(ref) != {'path', 'sha256', 'lines'}:
        return False
    path = ref['path']
    return isinstance(path, str) and bool(path) and not path.startswith('/') and '..' not in path.split('/') \
        and isinstance(ref['sha256'], str) and SHA256.fullmatch(ref['sha256']) is not None and _int(ref['lines']) and ref['lines'] >= 0


def measured_row(test_id: str, subscenario: str, path: str, decision: dict, files: list[dict]) -> dict:
    """One evaluated release row in collect.release_data's shape, dict(decision, test_id, subscenario, path), plus
    `samples`: the evidence-relative path, sha256 and line count of each raw sample file it was judged from (refs the
    caller verified with collect.checked_file). A PASS without sample digests is FAIL SAMPLE_DIGEST_MISSING; a
    malformed ref is FAIL SAMPLE_REF_INVALID (sha256 via fullmatch; a trailing newline fails). A FAIL decision's reason
    is kept as `failed_reason` and does not overwrite a `cause` the decision already carries (R-108). A caller error (foreign TEST id,
    bad token, a decision that is not PASS or FAIL with reason iff FAIL) raises ValueError."""
    if test_id not in OWNED:
        raise ValueError(f'{test_id!r} is not one of {OWNED}')
    for token in (subscenario, path):
        if not isinstance(token, str) or not NAME.match(token):
            raise ValueError(f'bad subscenario/path token {token!r}')
    if not isinstance(decision, dict) or decision.get('status') not in ('PASS', 'FAIL') \
            or (decision['status'] == 'FAIL') != bool(decision.get('reason')) \
            or {'test_id', 'subscenario', 'path', 'samples'} & set(decision):
        raise ValueError(f'not a PASS/FAIL decision of derive.result: {decision!r}'[:300])
    row = dict(decision, test_id=test_id, subscenario=subscenario, path=path)
    if not isinstance(files, list) or not all(_ref_ok(f) for f in files):
        row = {k: v for k, v in row.items() if k != 'reason'}
        row.update(status='FAIL', reason='SAMPLE_REF_INVALID', samples=[])
        if decision.get('reason'):
            row['failed_reason'] = decision['reason']
        return row
    row['samples'] = [dict(f) for f in files]
    if row['status'] == 'PASS' and not files:
        row.update(status='FAIL', reason='SAMPLE_DIGEST_MISSING')
    return row


def descriptors(row: dict) -> list[dict]:
    """The m4-measurements.json `samples` entries of one measured row (collect.release_data's descriptor keys)."""
    base = {'subscenario': row['subscenario'], 'path': row['path']}
    if not row['samples']:
        return [dict(base, file=None, sha256=None, lines=0, reason=row.get('reason'))]
    return [dict(base, file=f['path'], sha256=f['sha256'], lines=f['lines'], reason=row.get('reason')) for f in row['samples']]

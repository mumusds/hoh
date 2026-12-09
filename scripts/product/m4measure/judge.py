"""M4-T10 S0: shared judgement functions for the T05/T07/T10 release sub-cases (CR-028 §5.1; ADR-042 decisions 2, 5, §9).

Pure functions over recorded observations: no file, process or clock access. The caller verifies each raw file
(collect.checked_file) and passes its parsed records. Every judgement returns derive.result(): PASS only when the
records prove every obligation; a missing, malformed or short record is FAIL with its reason, never a PASS on fewer
samples. Limits and minimum counts are constants taken verbatim from the AC text, not parameters, so a driver cannot
lower them. Nothing here registers an obligation: derive.REQUIRED still lists TEST-012-01, TEST-015-03, TEST-015-05,
TEST-064-01 and TEST-064-02 as not delivered, so no row built here can become a release PASS until a later slice
adds its sub-case to REQUIRED.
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
# "不能把memory.current冒称RSS"; its table: "活动60s、idle10s，100ms采样". VmRSS is reported in kB (KiB).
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

# The obligations still marked not delivered in derive.REQUIRED; TEST-064-05 is T03's and has its own evaluate().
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


def terminal_p95(kind: str, samples: list[dict], renderer: dict) -> dict:
    """Input (<= 100 ms) or event (<= 500 ms) p95 per terminal size from outer-terminal clock samples.

    A sample is {kind, size, id, start_mono_ns, visible_mono_ns, latency_ns, clock, timer: {pid, start_time}}. Its
    visible time must come from the outer terminal (clock == outer_pty) read by a process other than the renderer
    (`renderer` is the TUI's {pid, start_time}). Both sizes need >= 1000 distinct samples. The start clock's identity
    across processes (boot_id, time namespace) stays with the caller, as in derive.evaluate's CLOCK_IDENTITY."""
    try:
        return _terminal_p95(kind, samples, renderer)
    except _INVALID as exc:
        return result('FAIL', 'OBSERVATION_INVALID', error=str(exc)[:500])


def _terminal_p95(kind, samples, renderer):
    if kind not in P95_LIMIT_NS:
        return result('FAIL', 'KIND_UNKNOWN', kind=str(kind)[:80])
    own = _identity(renderer)
    if own is None:
        return result('FAIL', 'OBSERVATION_INVALID', error='renderer identity {pid, start_time} missing')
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
        if s['visible_mono_ns'] < s['start_mono_ns']:
            return result('FAIL', 'CLOCK_ORDER', sample=index)
        if s['latency_ns'] != s['visible_mono_ns'] - s['start_mono_ns']:
            return result('FAIL', 'LATENCY_INVALID', sample=index)
        if s['id'] in ids[s['size']]:
            return result('FAIL', 'DUPLICATE_SAMPLE', size=s['size'], sample=index)
        ids[s['size']].add(s['id'])
        latencies[s['size']].append(s['latency_ns'])
    counts = {size: len(v) for size, v in latencies.items()}
    if any(n < MIN_SAMPLES_PER_SIZE for n in counts.values()):
        return result('FAIL', 'SAMPLE_COUNT', kind=kind, counts=counts, minimum=MIN_SAMPLES_PER_SIZE)
    limit = P95_LIMIT_NS[kind]
    sizes = {size: {'count': len(v), 'p95_ns': p95(v)} for size, v in latencies.items()}
    if any(s['p95_ns'] > limit for s in sizes.values()):
        return result('FAIL', 'LATENCY', kind=kind, limit_ns=limit, sizes=sizes)
    return result('PASS', kind=kind, limit_ns=limit, sizes=sizes)


def rss_bounds(ticks: list[dict]) -> dict:
    """AC-064-02 RSS from 100 ms VmRSS ticks {phase: idle|active, t_mono_ns, source, host: {pid, start_time,
    vm_rss_kib}, tui: {...}}. Idle: every tick's host+TUI <= 150 MiB (each <= 150 MiB follows: RSS > 0 is enforced).
    Active: every tick's host and TUI each <= 256 MiB. Coverage per phase: at least duration/interval ticks spanning at
    least duration - interval (idle 100 over 9.9 s, active 600 over 59.9 s); the largest gap is recorded, not judged
    (the spec gives no tolerance). A host restart is a new (pid, start_time) identity, listed per role."""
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
        span = times[-1] - times[0] if times else 0
        gap = max((b - a for a, b in zip(times, times[1:])), default=0)
        need = RSS_PHASE_NS[phase] // RSS_INTERVAL_NS
        if len(seen) < need or span < RSS_PHASE_NS[phase] - RSS_INTERVAL_NS:
            return result('FAIL', 'RSS_COVERAGE', phase=phase, count=len(seen), minimum=need, span_ns=span)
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


def coalesce_windows(windows: list[dict], facts: dict) -> dict:
    """AC-015-05 coalescing windows {opened_mono_ns, closed_mono_ns, bytes, key_events: {tool, decision, acceptance}},
    in order and not overlapping. Each window lasts <= 50 ms and holds <= 16 KiB. `facts`: key_events (the load's
    committed boundary events per kind, each >= 1), keys_sent/keys_seen and submits_sent/submits_committed (ids):
    every key seen exactly once, every submit committed exactly once."""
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
        and isinstance(ref['sha256'], str) and bool(SHA256.match(ref['sha256'])) and _int(ref['lines']) and ref['lines'] >= 0


def measured_row(test_id: str, subscenario: str, path: str, decision: dict, files: list[dict]) -> dict:
    """One evaluated release row in collect.release_data's shape, dict(decision, test_id, subscenario, path), plus
    `samples`: the evidence-relative path, sha256 and line count of each raw sample file it was judged from (refs the
    caller verified with collect.checked_file). A PASS without sample digests is FAIL SAMPLE_DIGEST_MISSING; a
    malformed ref is FAIL SAMPLE_REF_INVALID (a FAIL's own reason kept as `cause`). A caller error (foreign TEST id,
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
        cause = {'cause': decision['reason']} if decision.get('reason') else {}
        row = {k: v for k, v in row.items() if k != 'reason'}
        return dict(row, status='FAIL', reason='SAMPLE_REF_INVALID', samples=[], **cause)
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

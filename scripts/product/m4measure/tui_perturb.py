"""The perturbation A/B of the TUI's instrument (M4-T10 S2-B r6 phase C; DC-T10S2B-OBS r6 A1.8, B7): does recording every
call (capture=on) change what the instrument measures, against the arm that keeps the live journals alone
(`m4_measure tui --no-capture`, capture=off)?

DC-B7-RATE: alternating on-off and off-on arm pairs. Each quiet arm runs AC-015-05's input scenario once.
`facts` gives one arm's numbers with ONE reader for both arms: their live journals, the only record the off arm has.
They are a diagnostic of the instrument: no Model is built here, no converter reads them, and an off arm's run stays refused
by every converter (tui_rules R4 `run.capture`). Each p95 difference is bounded. Each size's mean log rate ratio has a one-sided
95% bound. These bounds check the instrument. Only WITHIN passes, with no retry.

`loaded_facts` and `loaded_verdict` hold the same two arms to the same bounds under the event load (S2-C): the scenario
t10-block's paced inputs and paging across arms, and unpaced pairs inside each arm on the same host and appender.
T05 keeps its own three on-off pairs and its per-kind verdict.

`Watch` is what the journals cannot say, read the same way in both arms: the slice's `memory.current`, each producer's peak
RSS (VmHWM), and when each producer ended (a pidfd's readiness). A producer's write-out time is from its last journal line
before the write-out (the proxy's `swap_back`, the driver's `proxy_exit`) to that end: it has the process's own teardown.
"""
from __future__ import annotations

import hashlib
import json
import math
import os
import re
import statistics
import threading
from pathlib import Path

import judge
import lifecycle
import tui_event
import tui_judge
import tui_path
import tui_rules
from deadline import Deadline

ARMS = ('on', 'off')
PAIRS = 3
QUIET_PAIRS = 48  # DC-B7-RATE B3, docs/m4-fixture-verification.md
LOADED_REPEATS = 8     # D4: by the lead's study of 2026-12-27, before the one judging run (docs/m4-fixture-verification.md).
UNPACED_INPUTS = 7000  # D1: per size, rounded up to whole edit units (budget in m4-fixture-verification.md).
RATE_WINDOW = 500      # D2: non-overlapping groups, diagnostic only.
_DEFAULT_PAIRS = object()
# Student's t, one-sided 95%, keyed by sample size (df = n - 1). Fixed design choices only.
T95 = {6: 2.015048373, 12: 1.795884819, 24: 1.713871528, 36: 1.689572458, 48: 1.677926722}
BLOCK_DIFF_NS = 50_000_000  # Q13: the event bound, in both directions: first-screen p95 of each kind, loaded event p95 (DC-S3A R1)
P95_DIFF_NS = 10_000_000     # the input p95 difference at most, either way (A1.8: 10% of AC-015-05's 100 ms)
RATE_DROP = 0.05             # the input rate's drop at most (A1.8)
LOG_LIMIT = -math.log(1 - RATE_DROP)
EVERY_S = 0.02               # the watch's period
ENDED_S = 60                 # both producers' end after the driver's exit file, at most
LOGS = {'proxy': 'proxy.jsonl', 'driver': 'driver.jsonl'}
NOT_YET = {'status': 'NOT_RUN', 'reason': 'S3-A'}   # the merge windows need the host's own lines (DC-S3A R3)
LAST = {'proxy': 'swap_back', 'driver': 'proxy_exit'}   # the last line before each producer's write-out


class Unusable(Exception):
    """An arm whose journals are not a whole run of the scenario."""


def _check_design(design):
    if design not in ('study', 'judge'):
        raise Unusable('expected study or judge design')


def facts(d: Path, arm: str, watch: dict, inputs: int, *, blocks=None, design=None) -> dict:
    """The numbers of the arm in `d` (module docstring), or Unusable: a journal `load`, R4 (but for the row that refuses the
    off arm) or the driver's one pass refuses, another arm's `capture`, a size without `inputs` confirmed inputs."""
    if blocks is None:
        _check_design(design)
    both, run, measured = _read(d, arm, watch)
    if blocks is not None:
        return _block_facts(run, blocks, inputs, measured)
    return dict(measured, design=design, sizes=_sizes(run, inputs), **_interval(both, watch))


def _interval(both, watch):
    """R4 run.boot already matched both producers. Keep their earliest start and both pidfd ends."""
    begin = both.one('driver', 'begin')
    return dict(boot_id=begin['boot_id'], time_ns=begin['time_ns'],
                begin_mono_ns=min(begin.mono_ns, both.one('proxy', 'begin').mono_ns),
                ended_mono_ns=watch['ended_mono_ns'])


def _read(d: Path, arm: str, watch: dict) -> tuple:
    """(both journals, the driver's run, what the watch measured of the arm in `d`), or Unusable (`facts`)."""
    logs = {}
    for producer, name in LOGS.items():
        raw = [json.loads(line) for line in (Path(d) / name).read_bytes().splitlines()]
        logs[producer], problems = tui_path.load(raw, producer)
        if problems:
            raise Unusable(f'{producer}: {"; ".join(problems[:3])}')
        if logs[producer][0]['capture'] != arm:
            raise Unusable(f'{producer}: capture={logs[producer][0]["capture"]} in the {arm} arm')
    both = tui_rules.Logs(logs['proxy'], logs['driver'])
    driver = tui_path._Driver(logs['driver'])
    try:
        for rule in tui_rules.R4:
            if rule.name != 'run.capture':
                rule.check(both)
        driver.run()
        run = driver.model()
    except (tui_rules.Refused, tui_path.Unplaced) as exc:
        raise Unusable(str(exc)) from None
    write_out = {producer: watch['ended_mono_ns'][producer] - both.one(producer, kind).mono_ns
                 for producer, kind in LAST.items()}
    return both, run, dict(capture=arm, write_out_ns=write_out, memory_peak_bytes=watch['memory_peak_bytes'],
                           rss_peak_bytes=watch['rss_peak_bytes'], loadavg=watch['loadavg'])


def _sizes(run, inputs: int, *, study=False) -> dict:
    """Per size the confirmed inputs' number, p95 and rate; Unusable without `inputs` of them at each."""
    sizes = {}
    for (size, ids), (_, samples) in zip(run['sent'], run['samples']):
        if len(samples) != len(ids) or len(ids) < inputs:
            raise Unusable(f'{size}: {len(samples)} of {len(ids)} inputs confirmed, {inputs} needed')
        span = samples[-1].visible - samples[0].start
        sizes[size] = {'inputs': len(ids), 'p95_ns': judge.p95([s.visible - s.start for s in samples]),
                       'rate_per_s': len(ids) / (span / 1e9)}
        if study:
            # Same endpoints as the whole attach. A partial tail counts only in the whole.
            sizes[size]['rates_500_per_s'] = [
                RATE_WINDOW * 1e9 / (samples[end - 1].visible - samples[end - RATE_WINDOW].start)
                for end in range(RATE_WINDOW, len(samples) + 1, RATE_WINDOW)]
    if set(sizes) != set(judge.TERMINAL_SIZES):
        raise Unusable(f'the sizes {sorted(sizes)}')
    return sizes


def unpaced_inputs(repeats: int, inputs: int) -> int:
    """Only the one-pair harness smoke test uses the short paced count for both scenarios."""
    return inputs if repeats == 1 else UNPACED_INPUTS


def unpaced_order(arm: int, repeats: int) -> list[str]:
    """D3: Thue-Morse by parity of the zero-based pair's set bits, inverted on even (one-based) arms."""
    return [setting for i in range(repeats) for setting in (ARMS if (arm + i.bit_count()) % 2 else ARMS[::-1])]


def loaded_facts(unpaced: list[Path], session: Path, capture: str, watches: dict, inputs: int, witness, *,
                 arm: int, design: str, load: dict | None = None) -> dict:
    """The numbers of one arm of the loaded A/B (S2-C, plan section 6), from the live journals of all its runs, or Unusable:

    - `unpaced`: whole edit units, each input sent once the one before it was seen, inside one burst a size:
      p95 and rate, as `facts` gives them, and in a study the rates of complete 500-input groups;
    - `paced`: the scenario t10-block's inputs on their schedule under its bursts: p95, lateness and real rate;
    - `paging`: the same run's attach to its first screen, its Home and End before the load, its page keys under it: one p95
      over all of them;
    - `event_p95`: the same run's events, emit to first frame that shows them, a size, by the round's own reader
      (tui_event.p95s) with that session's `witness`; `load`: the scenario's own for `inputs` when none is given.

    All runs' inputs of a size lie inside their load by the proxy's event lines (tui_judge.pace_clause's own rule). The merge
    windows are not run before their own package."""
    def read(path, setting):
        watch = watches[path.name]
        both, run, measured = _read(path, setting, watch)
        measured.update(_interval(both, watch))
        return both, run, measured

    _check_design(design)
    if not unpaced or len(unpaced) % 2:
        raise Unusable('incomplete unpaced pair')
    out = dict(arm=arm, design=design, capture=capture, unpaced=[])
    repeats = len(unpaced) // 2
    settings = unpaced_order(arm, repeats)
    count = unpaced_inputs(repeats, inputs)
    for i, (path, setting) in enumerate(zip(unpaced, settings, strict=True), 1):
        if path != session.with_name(f'unpaced-{i}'):
            raise Unusable(f'arm {arm}: foreign or out-of-order attach')
        both, run, watch = read(path, setting)
        spans = {size: (len(mine), mine[0].start, mine[-1].start, mine[-1].visible) for size, mine in run['samples'] if mine}
        out['unpaced'].append(dict(arm=arm, repetition=(i + 1) // 2, sizes=_sizes(run, count, study=design == 'study'),
                                   load=_covered(both, spans), watched=watch))
    both, run, session_watch = read(session, capture)
    paced = dict(run['paced'])
    if set(paced) != set(judge.TERMINAL_SIZES) or any(len(rows) < inputs or None in [r[2] for r in rows]
                                                      for rows in paced.values()):
        raise Unusable(f'the paced inputs of {sorted(paced)}: {inputs} confirmed ones a size needed')
    out['load'] = _covered(both, {size: (len(rows), rows[0][1], rows[-1][1], rows[-1][2]) for size, rows in paced.items()})
    out['paced'] = tui_judge.paced_figures(run['paced'])
    pages = [s.frame - s.action for s in run['sights'] if s.via == 'page']
    pages += [s.visible - s.start for _, mine in run['samples'] for s in mine if s.input == 'paced_page']
    if not pages:
        raise Unusable('no page of the session')
    screen = run['attach'][1] - run['attach'][0]
    out['paging'] = dict(first_screen_ns=screen, pages=len(pages), p95_ns=judge.p95([screen, *pages]))
    return dict(out, watched=session_watch, event_p95=_events(both, run, witness, load or tui_event.load_of(inputs)),
                merge_windows=dict(NOT_YET))


def _events(both, run, witness, load) -> dict:
    """{size: {count, p95_ns}} of the session's events, or Unusable with the reader's own reason."""
    try:
        requests, events = _proxy(both).model()
    except tui_path.Unplaced as exc:
        raise Unusable(str(exc)) from None
    start, _, _, stable, _ = run['attach']
    got = tui_event.p95s(tui_path.event_rows(events, requests, run['shown'], tui_path.watermark(requests, start, stable, frozenset()),
                                             run['driver'], run['tui'], run['proxy'], run['boot']), witness, load)
    if 'broken' in got:
        raise Unusable(f'the events: {got["broken"]}')
    resize = tui_path.resize_load(events, run['samples'], witness)
    if resize['status'] != 'PASS':
        raise Unusable(f'the resize: {resize["reason"]}')
    return got


def _proxy(both):
    """The proxy's one pass over its log, or Unusable."""
    proxy = tui_path._Proxy(both.proxy)
    try:
        proxy.run()
    except tui_path.Unplaced as exc:
        raise Unusable(str(exc)) from None
    return proxy


def _covered(both, spans: dict) -> dict:
    """tui_judge.pace_clause on the load under each size's inputs (`spans`: how many, the first and the last one's start, the
    last one's answer), bounded as the round's is (tui_path.load_under on the proxy's one pass); Unusable when it does not
    pass."""
    proxy = _proxy(both)
    got = tui_judge.pace_clause(dict(invalid=[], sizes=[
        dict(size=size, inputs=inputs, span_ns=last - first, **tui_path.load_under(proxy.events, first, end))
        for size, (inputs, first, last, end) in spans.items()]))
    if got['status'] != 'PASS':
        raise Unusable(f'the inputs were not inside their load: {got}')
    return got['max_gap_ns']


def order(pairs: int) -> list[str]:
    """Capture settings in execution order; neither sorting arms nor choosing the first arm after the run is allowed."""
    return [capture for i in range(pairs) for capture in (ARMS[::-1] if i % 2 else ARMS)]


def _drop(x):
    try:
        return -math.expm1(-x)
    except OverflowError:
        raise Unusable('non-finite drop') from None


def _sample_variance(values, mean):
    return math.fsum((x - mean) ** 2 for x in values) / (len(values) - 1)


def rate_bound(values: list[float]) -> dict:
    """One size. Units are log ratios for quiet pairs, means of log ratios for loaded processes."""
    n = len(values)
    if n not in T95 or any(type(x) is not float or not math.isfinite(x) for x in values):
        raise Unusable('incomplete or invalid rate series')
    # Avoid rounding the sum before dividing at the inclusive 5% boundary.
    mean = statistics.mean(values)
    sd = math.sqrt(_sample_variance(values, mean))
    t = T95[n]
    half = t * sd / math.sqrt(n)
    lower, upper = mean - half, mean + half
    if not math.isfinite(lower) or not math.isfinite(upper):
        raise Unusable('non-finite rate bound')
    status = 'WITHIN' if upper <= LOG_LIMIT else 'OUTSIDE' if lower > LOG_LIMIT else 'UNDECIDED'
    return dict(n=n, mean=mean, sd=sd, t=t, half=half, lower=lower, upper=upper, status=status,
                mean_drop=_drop(mean), lower_drop=_drop(lower), upper_drop=_drop(upper))


def _check_times(watches):
    clock = None
    previous = 0
    for watch in watches:
        current = (watch['boot_id'], watch['time_ns'])
        if not all(isinstance(v, str) and v for v in current) or (clock is not None and current != clock):
            raise Unusable('different boot or time namespace')
        clock = current
        start = watch['begin_mono_ns']
        ends = [watch['ended_mono_ns'][name] for name in LOGS]
        if (type(start) is not int or start <= previous
                or any(type(end) is not int or end <= start for end in ends)):
            raise Unusable('arm or attach time out of order')
        previous = max(ends)


def _paired(arms, count, design):
    if not isinstance(arms, list) or any(not isinstance(a, dict) or a.get('design') != design for a in arms):
        raise Unusable(f'expected {design} design on every arm')
    if [a.get('capture') for a in arms] != order(count):
        raise Unusable(f'expected {count} alternating pairs starting on-off')
    for i in range(count):
        a, b = arms[2 * i:2 * i + 2]
        on, off = (a, b) if a['capture'] == 'on' else (b, a)
        yield i + 1, on, off


def _row(pair, scenario, size, on, off, **extra):
    if any(type(x['p95_ns']) is not int or x['p95_ns'] < 0 for x in (on, off)):
        raise Unusable(f'{scenario}: invalid p95')
    diff = on['p95_ns'] - off['p95_ns']
    row = dict(pair=pair, scenario=scenario, size=size, p95_diff_ns=diff, p95_within=abs(diff) <= P95_DIFF_NS, **extra)
    if size is not None:
        key = 'rate_hz' if scenario == 'paced' else 'rate_per_s'
        if any(type(x[key]) is not float or not math.isfinite(x[key]) or x[key] <= 0 for x in (on, off)):
            raise Unusable(f'{scenario}: invalid {key}')
        ratio = on[key] / off[key]
        if not math.isfinite(ratio) or ratio == 0:
            raise Unusable(f'{scenario}: invalid rate ratio')
        row['log_ratio'] = -math.log(ratio)
        row['rate_drop'] = _drop(row['log_ratio'])
    return row


def _event_row(pair, size, on, off):
    """One pair's event p95 at one size, both arms' over the design's whole load."""
    for x in (on, off):
        if type(x['count']) is not int or x['count'] != tui_event.load_of(1000)['events'] \
                or type(x['p95_ns']) is not int or x['p95_ns'] < 0:
            raise Unusable('event: invalid p95')
    diff = on['p95_ns'] - off['p95_ns']
    return dict(pair=pair, scenario='event', size=size, p95_diff_ns=diff, p95_within=abs(diff) <= BLOCK_DIFF_NS)


def _verdict(rows, rates):
    statuses = {rate['status'] for rate in rates.values()}
    if 'OUTSIDE' in statuses or not all(r['p95_within'] for r in rows):
        status = 'OUTSIDE'
    else:
        status = 'UNDECIDED' if 'UNDECIDED' in statuses else 'WITHIN'
    return dict(status=status, rows=rows, rates=rates,
                bounds=dict(p95_diff_ns=P95_DIFF_NS, rate_drop=RATE_DROP, log_ratio=LOG_LIMIT))


def _check_load(run):
    for size in judge.TERMINAL_SIZES:
        gap = run['load'][size]
        if type(gap) is not int or not 0 <= gap <= tui_judge.MAX_LOAD_GAP_NS:
            raise Unusable(f'{size}: invalid load gap')


def _checked_k(k):
    if type(k) is not int or k not in (4, 8):
        raise Unusable('DC-B7-RATE B5.2: expected 4 or 8 unpaced pairs per arm')
    return k


def loaded_repeats() -> int:
    """Refuse the formal row before launch as well as at judgment."""
    if LOADED_REPEATS is None:
        raise Unusable("DC-B7-RATE B5.4: awaiting the lead's documented study on a quiet machine")
    return _checked_k(LOADED_REPEATS)


def process_variance(groups: list[list[float]]) -> dict:
    """C2: log ratios of one size, grouped by host in execution order. Both variance components are diagnostic."""
    if len(groups) != 2 * PAIRS:
        raise Unusable('expected six process series')
    k = _checked_k(len(groups[0]))
    if any(len(g) != k or any(type(x) is not float or not math.isfinite(x) for x in g) for g in groups):
        raise Unusable('incomplete or invalid process series')
    means = [statistics.fmean(g) for g in groups]
    within = statistics.fmean(_sample_variance(g, m) for g, m in zip(groups, means, strict=True))
    between = max(0., _sample_variance(means, statistics.fmean(means)) - within / k)
    return dict(means=means, within=within, between=between, clustered=between > within)


def _unpaced_rows(arm, index, repeats):
    runs = arm['unpaced']
    if type(arm['arm']) is not int or arm['arm'] != index:
        raise Unusable('loaded arms out of order')
    if not isinstance(runs, list) or len(runs) != 2 * repeats:
        raise Unusable('wrong number of unpaced attaches')
    settings = unpaced_order(index, repeats)
    for i, half in enumerate(runs):
        if type(half['arm']) is not int or half['arm'] != index:
            raise Unusable(f'arm {index}: foreign half')
        if (type(half['repetition']) is not int or half['repetition'] != i // 2 + 1
                or half['watched']['capture'] != settings[i]):
            raise Unusable(f'arm {index}: unpaced attaches out of order')
        for size in judge.TERMINAL_SIZES:
            count = half['sizes'][size]['inputs']
            if type(count) is not int or count < UNPACED_INPUTS:
                raise Unusable(f'arm {index}: {size}: expected at least {UNPACED_INPUTS} unpaced inputs')
        _check_load(half)
    for i in range(0, len(runs), 2):
        first, second = runs[i:i + 2]
        on, off = (first, second) if settings[i] == 'on' else (second, first)
        for size in judge.TERMINAL_SIZES:
            yield _row(index, 'unpaced', size, on['sizes'][size], off['sizes'][size], repetition=i // 2 + 1)


def _loaded(arms: list, repeats: int, design: str) -> dict:
    """A complete six-host design. Report all pairs and the variance components without judging the rate."""
    _checked_k(repeats)
    rows = []
    try:
        for pair, on, off in _paired(arms, PAIRS, design):
            _check_load(on)
            _check_load(off)
            for size in judge.TERMINAL_SIZES:
                rows.append(_row(pair, 'paced', size, on['paced'][size], off['paced'][size]))
                rows.append(_event_row(pair, size, on['event_p95'][size], off['event_p95'][size]))
            rows.append(_row(pair, 'paging', None, on['paging'], off['paging']))
        for index, arm in enumerate(arms, 1):
            rows.extend(_unpaced_rows(arm, index, repeats))
        _check_times(item['watched'] for arm in arms for item in [arm, *arm['unpaced']])
    except (KeyError, TypeError, ValueError) as exc:
        raise Unusable(f'incomplete loaded facts: {exc}') from None
    variance = {}
    for size in judge.TERMINAL_SIZES:
        groups = [[r['log_ratio'] for r in rows if r['scenario'] == 'unpaced' and r['size'] == size and r['pair'] == i]
                  for i in range(1, len(arms) + 1)]
        variance[size] = process_variance(groups)
    return dict(rows=rows, variance=variance)


def loaded_study(arms: list, repeats: int) -> dict:
    return _loaded(arms, repeats, 'study')


def loaded_verdict(arms: list, pairs: int = PAIRS) -> dict:
    """Paced inputs, events and paging across the three arm pairs, unpaced drops only between neighbours on one host."""
    repeats = loaded_repeats()
    if type(pairs) is not int or pairs != PAIRS:
        raise Unusable('expected three loaded pairs')
    data = _loaded(arms, repeats, 'judge')
    rates = {size: rate_bound(data['variance'][size]['means']) for size in judge.TERMINAL_SIZES}
    said = _verdict(data['rows'], rates)
    return dict(said, bounds=dict(said['bounds'], event_p95_diff_ns=BLOCK_DIFF_NS), variance=data['variance'],
                merge_windows=dict(NOT_YET))


def _block_facts(run, plan, inputs, measured):
    """T05's live journals. The off arm stops here and never gets a Model."""
    from t05_judge import action_groups
    try:
        [(size, samples)] = run['samples']
        if (size != '240x120' or run['sent'] != ((size, tuple(s.id for s in samples)),)
                or inputs != 100):
            raise Unusable('missing T05 inputs')
        kinds = {}
        for kind, actions, opened in action_groups(samples, plan):
            span = actions[-1].visible - actions[0].start
            if len(opened) != inputs or span <= 0:
                raise Unusable('incomplete T05 group')
            # Addresses and rendered identities change with a fresh Run. Compare
            # the ordered logical inputs, including all navigation, and the marker.
            keys = [s.input for s in actions]
            kinds[kind] = dict(inputs=len(opened), actions=len(actions),
                               input_sha256=hashlib.sha256(json.dumps(keys).encode()).hexdigest(),
                               p95_ns=judge.p95([s.visible - s.start for s in opened]),
                               rate_per_s=len(actions) * 1e9 / span)
        return dict(measured, kinds=kinds, marker=plan['marker'])
    except (AttributeError, TypeError, IndexError, ValueError, KeyError) as exc:
        raise Unusable('invalid T05 arm') from exc


def _block_verdict(arms):
    """Each of the three A/B pairs, without pooling kinds or applying a product threshold."""
    from t05_judge import KINDS
    rows = []
    for arm in arms:
        kinds = arm.get('kinds')
        if (not isinstance(kinds, dict) or set(kinds) != set(KINDS)
                or not arm.get('marker') or arm['marker'] != arms[0]['marker']):
            raise Unusable('incomplete or different T05 input')
        measurements = [arm.get('memory_peak_bytes')]
        for key in ('rss_peak_bytes', 'write_out_ns'):
            measurements.extend(arm.get(key, {}).get(p) for p in LOGS)
        if any(type(n) is not int or n <= 0 for n in measurements):
            raise Unusable('incomplete T05 watch')
        for item in kinds.values():
            rate = item.get('rate_per_s')
            if (item.get('inputs') != 100 or type(item.get('actions')) is not int or item['actions'] < 100
                    or type(item.get('p95_ns')) is not int or item['p95_ns'] < 0
                    or (type(rate) is not int and type(rate) is not float)
                    or not math.isfinite(rate) or rate <= 0):
                raise Unusable('invalid T05 facts')
    for k, (on, off) in enumerate(zip(arms[::2], arms[1::2]), 1):
        for kind in KINDS:
            a, b = on['kinds'][kind], off['kinds'][kind]
            if not a.get('input_sha256') or a['input_sha256'] != b.get('input_sha256'):
                raise Unusable(f'pair {k}, {kind}: different inputs')
            diff = a['p95_ns'] - b['p95_ns']
            drop = (b['rate_per_s'] - a['rate_per_s']) / b['rate_per_s']
            rows.append(dict(pair=k, kind=kind, p95_diff_ns=diff, p95_within=abs(diff) <= BLOCK_DIFF_NS,
                             rate_drop=drop, rate_within=drop <= RATE_DROP))
    within = all(row['p95_within'] and row['rate_within'] for row in rows)
    return {'status': 'WITHIN' if within else 'OUTSIDE', 'rows': rows,
            'bounds': {'p95_diff_ns': BLOCK_DIFF_NS, 'rate_drop': RATE_DROP}}


def verdict(arms: list, pairs=_DEFAULT_PAIRS) -> dict:
    """Keep T05's original order and per-kind rule. Quiet B7 requires the whole predetermined design."""
    if isinstance(arms, (list, tuple)) and any(isinstance(a, dict) and 'kinds' in a for a in arms):
        if pairs is _DEFAULT_PAIRS:
            pairs = PAIRS
        if [a['capture'] for a in arms] != list(ARMS) * pairs or pairs != PAIRS:
            raise Unusable('T05 needs three on-off pairs')
        return _block_verdict(arms)
    if pairs is not _DEFAULT_PAIRS and (type(pairs) is not int or pairs != QUIET_PAIRS):
        raise Unusable('wrong number of quiet pairs')
    try:
        rows = [_row(pair, 'quiet', size, on['sizes'][size], off['sizes'][size])
                for pair, on, off in _paired(arms, QUIET_PAIRS, 'judge') for size in judge.TERMINAL_SIZES]
        _check_times(arms)
    except (KeyError, TypeError) as exc:
        raise Unusable(f'incomplete quiet facts: {exc}') from None
    rates = {size: rate_bound([row['log_ratio'] for row in rows if row['size'] == size])
             for size in judge.TERMINAL_SIZES}
    return _verdict(rows, rates)


def _rss_peak(pid: int) -> int:
    """VmHWM, the process's peak resident set so far; 0 when it has none any more."""
    try:
        found = re.search(rb'^VmHWM:\s+([0-9]+) kB$', Path(f'/proc/{pid}/status').read_bytes(), re.M)
    except OSError:
        return 0
    return int(found[1]) * 1024 if found else 0


class Watch:
    """Reads `cgroup`'s memory.current and each process's peak RSS every EVERY_S, and stamps each process's end (its pidfd
    ready), until both have ended. `processes`: {'driver': (pid, start time), 'proxy': ...}, alive when the watch is made."""

    def __init__(self, cgroup: Path, processes: dict):
        self.memory = Path(cgroup) / 'memory.current'
        self.before = os.getloadavg()
        self.memory_peak, self.rss, self.ended = dict.fromkeys(processes, 0), dict.fromkeys(processes, 0), {}
        self.threads, fds = [], []
        try:
            for name, (pid, start) in processes.items():
                fd = lifecycle.pidfd_for(int(pid), str(start))
                if fd is None:
                    raise Unusable(f'the {name} had ended before its watch')
                fds.append(fd)
                self.threads.append(threading.Thread(target=self._one, args=(name, int(pid), fd), daemon=True))
        except BaseException:
            lifecycle.release_fds(fds, 'pidfd close', 'pidfd of a watch that was not made')
            raise

    def start(self):
        for thread in self.threads:
            thread.start()

    def _one(self, name: str, pid: int, fd: int):
        try:
            while name not in self.ended:
                end = Deadline.after(EVERY_S).readable(fd)
                if end.value:
                    self.ended[name] = int(end.at * 1e9)
                    continue
                try:
                    self.memory_peak[name] = max(self.memory_peak[name], int(self.memory.read_text()))
                except OSError:
                    pass   # the slice is gone with its last process
                self.rss[name] = max(self.rss[name], _rss_peak(pid))
        finally:
            lifecycle.release(fd, 'pidfd close', f'pidfd of {pid} not released')

    def result(self) -> dict:
        """What was read, once both processes have ended."""
        bound = Deadline.after(ENDED_S)
        if not all([bound.join(thread) for thread in self.threads]) or len(self.ended) != len(self.threads):
            raise Unusable('a producer did not end within the watch')
        return {'memory_peak_bytes': max(self.memory_peak.values()), 'rss_peak_bytes': self.rss,
                'ended_mono_ns': self.ended, 'loadavg': {'before': self.before, 'after': os.getloadavg()}}

"""The perturbation A/B of the TUI's instrument (M4-T10 S2-B r6 phase C; DC-T10S2B-OBS r6 A1.8, B7): does recording every
call (capture=on) change what the instrument measures, against the arm that keeps the live journals alone
(`m4_measure tui --no-capture`, capture=off)?

The order is ABABAB: PAIRS pairs, each the on arm then the off arm, each arm one run of AC-015-05's input scenario.
`facts` gives one arm's numbers with ONE reader for both arms: their live journals, the only record the off arm has.
They are a diagnostic of the instrument: no Model is built here, no converter reads them, and an off arm's run stays refused
by every converter (tui_rules R4 `run.capture`). `verdict` holds each pair and size to A1.8's bounds. The bounds are a
validity check of the tool, not a product threshold: outside one, the numbers are reported and nothing is run again.

`loaded_facts` and `loaded_verdict` hold the same two arms to the same bounds under the event load (S2-C): the scenario
t10-block's paced inputs, unpaced inputs inside a burst, and the attach with its paging.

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
import threading
from pathlib import Path

import judge
import lifecycle
import tui_judge
import tui_path
import tui_rules
from deadline import Deadline

ARMS = ('on', 'off')
PAIRS = 3
BLOCK_DIFF_NS = 50_000_000  # Q13: the event bound on first-screen p95 for each kind, in both directions
P95_DIFF_NS = 10_000_000     # the input p95 difference at most, either way (A1.8: 10% of AC-015-05's 100 ms)
RATE_DROP = 0.05             # the input rate's drop at most (A1.8)
EVERY_S = 0.02               # the watch's period
ENDED_S = 60                 # both producers' end after the driver's exit file, at most
LOGS = {'proxy': 'proxy.jsonl', 'driver': 'driver.jsonl'}
NOT_YET = {'status': 'NOT_RUN', 'reason': 'S3-A'}   # an event's time to the screen needs its marker
LAST = {'proxy': 'swap_back', 'driver': 'proxy_exit'}   # the last line before each producer's write-out


class Unusable(Exception):
    """An arm whose journals are not a whole run of the scenario."""


def facts(d: Path, arm: str, watch: dict, inputs: int, *, blocks=None) -> dict:
    """The numbers of the arm in `d` (module docstring), or Unusable: a journal `load`, R4 (but for the row that refuses the
    off arm) or the driver's one pass refuses, another arm's `capture`, a size without `inputs` confirmed inputs."""
    _, run, measured = _read(d, arm, watch)
    return _block_facts(run, blocks, inputs, measured) if blocks is not None else dict(measured, sizes=_sizes(run, inputs))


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


def _sizes(run, inputs: int) -> dict:
    """Per size the confirmed inputs' number, p95 and rate; Unusable without `inputs` of them at each."""
    sizes = {}
    for (size, ids), (_, samples) in zip(run['sent'], run['samples']):
        if len(samples) != len(ids) or len(ids) < inputs:
            raise Unusable(f'{size}: {len(samples)} of {len(ids)} inputs confirmed, {inputs} needed')
        span = samples[-1].visible - samples[0].start
        sizes[size] = {'inputs': len(ids), 'p95_ns': judge.p95([s.visible - s.start for s in samples]),
                       'rate_per_s': len(ids) / (span / 1e9)}
    if set(sizes) != set(judge.TERMINAL_SIZES):
        raise Unusable(f'the sizes {sorted(sizes)}')
    return sizes


def loaded_facts(unpaced: Path, session: Path, arm: str, watches: dict, inputs: int) -> dict:
    """The numbers of one arm of the loaded A/B (S2-C, plan section 6), from the live journals of its two runs, or Unusable:

    - `unpaced`: the default plan's inputs, `inputs` a size, each sent once the one before it was seen, inside one burst a
      size: p95 and rate, as `facts` gives them;
    - `paced`: the scenario t10-block's inputs on their schedule under its bursts: p95, lateness and real rate;
    - `paging`: the same run's attach to its first screen, its Home and End before the load, its page keys under it: one p95
      over all of them.

    Both runs' inputs of a size lie inside their load by the proxy's event lines (tui_judge.pace_clause's own rule). What
    needs an event's marker on the screen is not run before S3-A."""
    both, run, first = _read(unpaced, arm, watches['unpaced'])
    spans = {size: (len(mine), mine[0].start, mine[-1].start, mine[-1].visible) for size, mine in run['samples'] if mine}
    out = dict(capture=arm, unpaced=_sizes(run, inputs), load={'unpaced': _covered(both, spans)})
    both, run, second = _read(session, arm, watches['session'])
    paced = dict(run['paced'])
    if set(paced) != set(judge.TERMINAL_SIZES) or any(len(rows) < inputs or None in [r[2] for r in rows]
                                                      for rows in paced.values()):
        raise Unusable(f'the paced inputs of {sorted(paced)}: {inputs} confirmed ones a size needed')
    out['load']['session'] = _covered(both, {size: (len(rows), rows[0][1], rows[-1][1], rows[-1][2]) for size, rows in paced.items()})
    out['paced'] = tui_judge.paced_figures(run['paced'])
    pages = [s.frame - s.action for s in run['sights'] if s.via == 'page']
    pages += [s.visible - s.start for _, mine in run['samples'] for s in mine if s.input == 'paced_page']
    if not pages:
        raise Unusable('no page of the session')
    screen = run['attach'][1] - run['attach'][0]
    out['paging'] = dict(first_screen_ns=screen, pages=len(pages), p95_ns=judge.p95([screen, *pages]))
    return dict(out, watched=dict(unpaced=first, session=second), event_p95=dict(NOT_YET), merge_windows=dict(NOT_YET))


def _covered(both, spans: dict) -> dict:
    """tui_judge.pace_clause on the load under each size's inputs (`spans`: how many, the first and the last one's start, the
    last one's answer), bounded as the round's is (tui_path.load_under on the proxy's one pass); Unusable when it does not
    pass."""
    proxy = tui_path._Proxy(both.proxy)
    try:
        proxy.run()
    except tui_path.Unplaced as exc:
        raise Unusable(str(exc)) from None
    got = tui_judge.pace_clause(dict(invalid=[], sizes=[
        dict(size=size, inputs=inputs, span_ns=last - first, **tui_path.load_under(proxy.events, first, end))
        for size, (inputs, first, last, end) in spans.items()]))
    if got['status'] != 'PASS':
        raise Unusable(f'the inputs were not inside their load: {got}')
    return got['max_gap_ns']


def loaded_verdict(arms: list, pairs: int = PAIRS) -> dict:
    """A1.8's bounds over the loaded arms in the order they ran: per pair the paced inputs' p95 of each size (their rate is
    the schedule's: reported), the unpaced ones' p95 and rate, and the paging p95. No scenario stands in for another. An arm
    counts only with its load's largest gap under both runs' inputs of both sizes, within the clause's own bound."""
    if type(pairs) is not int or pairs < 1 or not isinstance(arms, list) or not all(isinstance(a, dict) for a in arms):
        raise Unusable(f'{pairs!r} pairs of arms, each its facts, needed')
    if [a.get('capture') for a in arms] != list(ARMS) * pairs:
        raise Unusable(f'the arms ran as {[a.get("capture") for a in arms]}, not {pairs} pair(s) of {ARMS}')
    rows = []
    try:
        for gap in [arm['load'][run][size] for arm in arms for run in ('unpaced', 'session') for size in judge.TERMINAL_SIZES]:
            if type(gap) is not int or not 0 <= gap <= tui_judge.MAX_LOAD_GAP_NS:
                raise ValueError(f'load: {gap!r}')
        for k in range(pairs):
            on, off = arms[2 * k:2 * k + 2]
            for scenario, size in [(s, z) for s in ('paced', 'unpaced') for z in judge.TERMINAL_SIZES] + [('paging', None)]:
                a, b = ((arm[scenario] if size is None else arm[scenario][size]) for arm in (on, off))
                if any(type(x['p95_ns']) is not int or x['p95_ns'] < 0 for x in (a, b)):
                    raise ValueError(f'{scenario}: p95_ns')
                diff = a['p95_ns'] - b['p95_ns']
                row = dict(pair=k + 1, scenario=scenario, size=size, p95_diff_ns=diff, p95_within=abs(diff) <= P95_DIFF_NS)
                if size is not None:
                    key = 'rate_hz' if scenario == 'paced' else 'rate_per_s'
                    if any(type(x[key]) is not float or not math.isfinite(x[key]) or x[key] <= 0 for x in (a, b)):
                        raise ValueError(f'{scenario}: {key}')
                    row['rate_drop'] = (b[key] - a[key]) / b[key]
                if scenario == 'unpaced':
                    row['rate_within'] = row['rate_drop'] <= RATE_DROP
                rows.append(row)
    except (KeyError, TypeError, ValueError) as exc:
        raise Unusable(f'incomplete loaded facts: {type(exc).__name__}: {exc}') from None
    within = all(r['p95_within'] and r.get('rate_within', True) for r in rows)
    return {'status': 'WITHIN' if within else 'OUTSIDE', 'rows': rows, 'event_p95': dict(NOT_YET),
            'merge_windows': dict(NOT_YET), 'bounds': {'p95_diff_ns': P95_DIFF_NS, 'rate_drop': RATE_DROP}}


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


def verdict(arms: list, pairs: int = PAIRS) -> dict:
    """A1.8's bounds over the arms' facts in the order they ran: one row per pair and size; WITHIN when every row is,
    else OUTSIDE."""
    if [a['capture'] for a in arms] != list(ARMS) * pairs:
        raise Unusable(f'the arms ran as {[a["capture"] for a in arms]}, not {pairs} pair(s) of {ARMS}')
    if any('kinds' in a for a in arms):
        if pairs != PAIRS:
            raise Unusable('T05 needs three pairs')
        return _block_verdict(arms)
    rows = []
    for k in range(pairs):
        on, off = arms[2 * k:2 * k + 2]
        for size in judge.TERMINAL_SIZES:
            a, b = on['sizes'][size], off['sizes'][size]
            diff, drop = a['p95_ns'] - b['p95_ns'], (b['rate_per_s'] - a['rate_per_s']) / b['rate_per_s']
            rows.append({'pair': k + 1, 'size': size, 'p95_diff_ns': diff, 'p95_within': abs(diff) <= P95_DIFF_NS,
                         'rate_drop': drop, 'rate_within': drop <= RATE_DROP})
    within = all(r['p95_within'] and r['rate_within'] for r in rows)
    return {'status': 'WITHIN' if within else 'OUTSIDE', 'rows': rows,
            'bounds': {'p95_diff_ns': P95_DIFF_NS, 'rate_drop': RATE_DROP}}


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
        self.threads = []
        for name, (pid, start) in processes.items():
            fd = lifecycle.pidfd_for(int(pid), str(start))
            if fd is None:
                raise Unusable(f'the {name} had ended before its watch')
            self.threads.append(threading.Thread(target=self._one, args=(name, int(pid), fd), daemon=True))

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

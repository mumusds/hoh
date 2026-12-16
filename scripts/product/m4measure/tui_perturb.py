"""The perturbation A/B of the TUI's instrument (M4-T10 S2-B r6 phase C; DC-T10S2B-OBS r6 A1.8, B7): does recording every
call (capture=on) change what the instrument measures, against the arm that keeps the live journals alone
(`m4_measure tui --no-capture`, capture=off)?

The order is ABABAB: PAIRS pairs, each the on arm then the off arm, each arm one run of AC-015-05's input scenario.
`facts` gives one arm's numbers with ONE reader for both arms: their live journals, the only record the off arm has.
They are a diagnostic of the instrument: no Model is built here, no converter reads them, and an off arm's run stays refused
by every converter (tui_rules R4 `run.capture`). `verdict` holds each pair and size to A1.8's bounds. The bounds are a
validity check of the tool, not a product threshold: outside one, the numbers are reported and nothing is run again.

`Watch` is what the journals cannot say, read the same way in both arms: the slice's `memory.current`, each producer's peak
RSS (VmHWM), and when each producer ended (a pidfd's readiness). A producer's write-out time is from its last journal line
before the write-out (the proxy's `swap_back`, the driver's `proxy_exit`) to that end: it has the process's own teardown.
"""
from __future__ import annotations

import json
import os
import re
import threading
from pathlib import Path

import judge
import lifecycle
import tui_path
import tui_rules
from deadline import Deadline

ARMS = ('on', 'off')
PAIRS = 3
P95_DIFF_NS = 10_000_000     # the input p95 difference at most, either way (A1.8: 10% of AC-015-05's 100 ms)
RATE_DROP = 0.05             # the input rate's drop at most (A1.8)
EVERY_S = 0.02               # the watch's period
ENDED_S = 60                 # both producers' end after the driver's exit file, at most
LOGS = {'proxy': 'proxy.jsonl', 'driver': 'driver.jsonl'}
LAST = {'proxy': 'swap_back', 'driver': 'proxy_exit'}   # the last line before each producer's write-out


class Unusable(Exception):
    """An arm whose journals are not a whole run of the scenario."""


def facts(d: Path, arm: str, watch: dict, inputs: int) -> dict:
    """The numbers of the arm in `d` (module docstring), or Unusable: a journal `load`, R4 (but for the row that refuses the
    off arm) or the driver's one pass refuses, another arm's `capture`, a size without `inputs` confirmed inputs."""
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
    sizes = {}
    for (size, ids), (_, samples) in zip(run['sent'], run['samples']):
        if len(samples) != len(ids) or len(ids) < inputs:
            raise Unusable(f'{size}: {len(samples)} of {len(ids)} inputs confirmed, {inputs} needed')
        span = samples[-1].visible - samples[0].start
        sizes[size] = {'inputs': len(ids), 'p95_ns': judge.p95([s.visible - s.start for s in samples]),
                       'rate_per_s': len(ids) / (span / 1e9)}
    if set(sizes) != set(judge.TERMINAL_SIZES):
        raise Unusable(f'the sizes {sorted(sizes)}')
    write_out = {producer: watch['ended_mono_ns'][producer] - both.one(producer, kind).mono_ns
                 for producer, kind in LAST.items()}
    return {'capture': arm, 'sizes': sizes, 'write_out_ns': write_out, 'memory_peak_bytes': watch['memory_peak_bytes'],
            'rss_peak_bytes': watch['rss_peak_bytes'], 'loadavg': watch['loadavg']}


def verdict(arms: list, pairs: int = PAIRS) -> dict:
    """A1.8's bounds over the arms' facts in the order they ran: one row per pair and size; WITHIN when every row is,
    else OUTSIDE."""
    if [a['capture'] for a in arms] != list(ARMS) * pairs:
        raise Unusable(f'the arms ran as {[a["capture"] for a in arms]}, not {pairs} pair(s) of {ARMS}')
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

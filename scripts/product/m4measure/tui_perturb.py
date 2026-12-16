"""The red commit's stub: nothing compares the two arms (the old behaviour)."""
from __future__ import annotations

ARMS = ('on', 'off')
PAIRS = 3


class Unusable(Exception):
    pass


def facts(d, arm, watch, inputs) -> dict:
    none = {'p95_ns': None, 'rate_per_s': None, 'inputs': 0}
    return {'capture': arm, 'sizes': {'80x24': none, '180x40': none}, 'write_out_ns': {}, 'rss_peak_bytes': {},
            'memory_peak_bytes': 0, 'loadavg': {}}


def verdict(arms, pairs=PAIRS) -> dict:
    return {'status': None, 'rows': [], 'bounds': {}}


class Watch:
    def __init__(self, cgroup, processes):
        pass

    def start(self):
        pass

    def result(self) -> dict:
        return {'memory_peak_bytes': 0, 'rss_peak_bytes': {'driver': 0, 'proxy': 0}, 'loadavg': {},
                'ended_mono_ns': {'driver': 0, 'proxy': 0}}

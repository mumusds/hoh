"""M4-T10 S0: shared judgement functions for the T05/T07/T10 release sub-cases (red: not implemented yet)."""
from __future__ import annotations


def p95_rank(n):
    raise NotImplementedError('M4-T10 S0: judge.p95_rank')


def p95(values):
    raise NotImplementedError('M4-T10 S0: judge.p95')


def terminal_p95(kind, samples, renderer):
    raise NotImplementedError('M4-T10 S0: judge.terminal_p95')


def rss_bounds(ticks):
    raise NotImplementedError('M4-T10 S0: judge.rss_bounds')


def coalesce_windows(windows, facts):
    raise NotImplementedError('M4-T10 S0: judge.coalesce_windows')


def measured_row(test_id, subscenario, path, decision, files):
    raise NotImplementedError('M4-T10 S0: judge.measured_row')


def descriptors(row):
    raise NotImplementedError('M4-T10 S0: judge.descriptors')

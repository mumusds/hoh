"""The one place a CLOCK_MONOTONIC bound is judged (lead design correction DC-R23b item 1; ADR-042 decision 11).

A bound has an end on CLOCK_MONOTONIC. Two rules, for every bounded wait of the measurement (scripts/product/m4measure
and scripts/dev/m4_lifecycle_*.py; tests/bundle/test_m4measure_guard.py refuses a comparison of the clock anywhere else):

- `remaining()` clamps every I/O timeout to what is left of the bound (never negative), so no single wait outlives it;
- `accept(completed_at)` counts a success only if it completed by the end, and is called after the success with the
  moment it completed (the observation's own completion time, never the time the attempt started).

`expired()` is the loop condition of a bounded wait; `late(completed_at)` is how far after the end an observation came
(None when it was in time), for the records. Everything else here only reads the clock.
"""
from __future__ import annotations
import time


def now() -> float:
    """CLOCK_MONOTONIC in seconds: the completion time of an observation."""
    return time.monotonic()


class Deadline:
    """The end of one bound on CLOCK_MONOTONIC."""

    __slots__ = ('end',)

    def __init__(self, end: float):
        self.end = float(end)

    @classmethod
    def after(cls, seconds: float, start: float | None = None) -> 'Deadline':
        """The bound `seconds` after `start` (default: now)."""
        return cls((now() if start is None else start) + seconds)

    def remaining(self, cap: float | None = None, floor: float = 0.0) -> float:
        """What is left of the bound, at most `cap`: the timeout of the next I/O wait. At least `floor` (0 by
        default; a subprocess timeout of 0 would not even start the command, so a cleanup's last stop asks for a
        floor of 10 ms and its result is still judged by the bound afterwards)."""
        left = max(0.0, self.end - now())
        left = left if cap is None else max(0.0, min(cap, left))
        return max(floor, left)

    def expired(self, at: float | None = None) -> bool:
        """The bound has passed (at `at`, default now)."""
        return (now() if at is None else at) > self.end

    def reached(self, at: float | None = None) -> bool:
        """The end has come (at `at`, default now): `expired` with the end itself included, for a grace that ends a
        wait once it has fully passed."""
        return (now() if at is None else at) >= self.end

    def accept(self, completed_at: float | None) -> bool:
        """A success counts only if it completed by the end; None (nothing completed) never counts."""
        return completed_at is not None and completed_at <= self.end

    def late(self, completed_at: float | None) -> float | None:
        """Seconds after the end an observation completed, None when it was within the bound or never completed."""
        if completed_at is None or completed_at <= self.end:
            return None
        return completed_at - self.end

    def sleep(self, step: float) -> None:
        """One pacing step of a polling loop, never past the end."""
        time.sleep(self.remaining(step))

    def earliest(self, other: 'Deadline | None') -> 'Deadline':
        """The tighter of two bounds."""
        return self if other is None or self.end <= other.end else other

    def __repr__(self) -> str:
        return f'Deadline(end={self.end!r})'


def within(start: float | None, completed_at: float | None, bound: float) -> bool:
    """`completed_at` lies within `bound` seconds of `start`: Deadline.after(bound, start).accept(completed_at)."""
    return start is not None and Deadline(start + bound).accept(completed_at)


def before(first: float | None, then: float | None) -> bool:
    """Both moments known and `first` strictly before `then`."""
    return first is not None and then is not None and first < then


def ordered(first: float | None, then: float | None) -> bool:
    """Both moments known and `first` is not after `then` (an ordering of two observations on the same clock)."""
    return first is not None and then is not None and first <= then

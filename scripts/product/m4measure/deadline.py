"""The one place a CLOCK_MONOTONIC bound is judged (DC-R23b item 1, DC-R23c item 3; ADR-042 decision 11).

A bound has an end on CLOCK_MONOTONIC. Three rules, for every bounded wait of the measurement (scripts/product/m4measure,
its fixture package and scripts/dev/m4_lifecycle_*.py; tests/bundle/test_m4measure_guard.py refuses a comparison of the
clock, a call of `accept` and a blocking wait anywhere else):

- `remaining()` clamps every I/O timeout to what is left of the bound (never negative), so no single wait outlives it;
- a success counts only if it completed by the end. The wait primitives take the completion time themselves and judge
  it here (`accept` is called only inside this module, so no call site can forget it): `wait(probe)` polls,
  `call(fn)` judges one call, `exit(child)` waits for a process, `join(thread)` for a thread, `event(ev)` for an event
  and `readable(fd)` for a descriptor. Each returns a `Waited`: `ok` only for a success completed by the end, `value`
  what the last observation returned, `at` when it completed, `late` how far after the end it came;
- `expired()` is the loop condition of a bounded loop whose result is judged afterwards by one of the primitives.

`ends(bound)` holds a whole block of the main thread to its bound, whatever the waits inside it allow themselves. `held()`
is the handover inside such a block that neither its timer nor a signal owned by `Signals` may cut in two.
"""
from __future__ import annotations
import contextlib
import select
import signal
import subprocess
import time


def now() -> float:
    """CLOCK_MONOTONIC in seconds: the completion time of an observation."""
    return time.monotonic()


class Late(Exception):
    """The bound of a block run under `ends` passed."""


_noted = None       # inside `held`: the signals that came there, each to be taken again on leaving


@contextlib.contextmanager
def held():
    """Nothing raises inside: the alarm of `ends` does nothing (it comes again a second later) and a signal of `Signals` is
    noted and raised on leaving. For the start of a process until its owner has its handle; never nested, main thread only."""
    global _noted
    _noted = []
    try:
        yield
    finally:
        noted, _noted = _noted, None
        for again in noted:
            again()


class Signals:
    """The one owner of SIGTERM, SIGINT and SIGHUP from `own` to `release`. Python runs a handler in the main thread whichever
    thread the kernel picked, so what a signal does is decided here, by no mask, and no child inherits one.

    The first signal is noted, and in the `session` that it was `struck`, as it arrives: whatever is raised before its turn
    comes changes neither. Each is given to the handler that was found, which raises; in the session only the first one is,
    and from then on, or once `holding` is set, a signal is noted and nothing more. `release` puts the handlers back and
    gives the first signal to its own, once."""

    def __init__(self):
        self.found, self.first = {}, None
        self.session = self.struck = self.holding = False

    def own(self):
        self.found = {sig: signal.getsignal(sig) for sig in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP)}
        for sig in self.found:
            signal.signal(sig, self._take)

    def _take(self, sig, _frame=None):
        self.first = self.first or sig
        if self.holding:
            return
        self.struck = self.struck or self.session
        if _noted is not None:
            _noted.append(lambda: self._take(sig))
            return
        self.holding = self.session
        try:
            self._give(sig)
        finally:
            signal.signal(sig, self._take)

    def _give(self, sig):
        signal.signal(sig, self.found[sig])
        signal.raise_signal(sig)

    def release(self):
        """Python runs a handler after a call or at a jump, so each one is put back in a `finally` of its own, with neither
        between two of them: a signal that comes there is raised by a handler already back, and the next one goes back too."""
        self.holding = True
        if not self.found:
            return
        term, interrupt, hangup = self.found.values()
        try:
            signal.signal(signal.SIGTERM, term)
        finally:
            try:
                signal.signal(signal.SIGINT, interrupt)
            finally:
                try:
                    signal.signal(signal.SIGHUP, hangup)
                finally:
                    first, self.first = self.first, None
                    if first is not None:
                        signal.raise_signal(first)


@contextlib.contextmanager
def ends(bound: 'Deadline', turn: float = 0.001):
    """Every step inside ends with `bound`, also one whose own waits are longer (another module's constants, a copy, an
    fsync): SIGALRM raises Late there, and again each second, so each later stop still gets its turn. A block entered after
    its bound has `turn` seconds. Main thread only, and never where another timer runs: there is one, and it ends stopped."""
    def late(_sig, _frame):
        if _noted is None:
            raise Late(f'the bound ended ({bound!r})')
    before = signal.signal(signal.SIGALRM, late)
    try:
        try:
            signal.setitimer(signal.ITIMER_REAL, bound.remaining(floor=turn), 1.0)
            yield
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
    finally:   # again: an alarm that hit the line above left it armed, and the next one is a second away
        try:
            signal.setitimer(signal.ITIMER_REAL, 0)
        finally:   # as in `Signals.release`
            signal.signal(signal.SIGALRM, before)


class Waited:
    """The outcome of one bounded wait (truthy only when `ok`)."""

    __slots__ = ('ok', 'value', 'at', 'late')

    def __init__(self, ok: bool, value, at: float | None, late: float | None):
        self.ok, self.value, self.at, self.late = ok, value, at, late

    def __bool__(self) -> bool:
        return self.ok

    def __repr__(self) -> str:
        return f'Waited(ok={self.ok!r}, value={self.value!r}, at={self.at!r}, late={self.late!r})'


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
        """A success counts only if it completed by the end; None (nothing completed) never counts. Called only by
        the primitives below (the guard refuses it elsewhere)."""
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

    # -- the wait primitives (DC-R23c item 3): each takes the completion time and judges it itself ------------------
    def _judged(self, success: bool, value, at: float | None) -> Waited:
        """The one judgement of the primitives below (private: the guard refuses it outside this module, as
        `accept`, M4T03R23-702)."""
        ok = bool(success) and self.accept(at)
        return Waited(ok, value, at, self.late(at) if success else None)

    def wait(self, probe, step: float = 0.05, *, until=None) -> Waited:
        """Poll `probe()` every `step` s until it returns a truthy value or the bound passes; `until()` (optional)
        ends the wait early when it holds (the thing waited for can no longer come). A truthy value counts only if
        its observation completed by the end (a late one is returned, not ok, and the wait stops there)."""
        while True:
            value = probe()
            at = now()
            if value:
                return self._judged(True, value, at)
            if self.expired(at) or (until is not None and until()):
                return Waited(False, value, at, None)
            self.sleep(step)

    def call(self, fn, success=bool) -> Waited:
        """One call whose own waits are clamped by remaining(): its value counts only if `success(value)` and it
        completed by the end."""
        value = fn()
        at = now()
        return self._judged(success(value), value, at)

    def exit(self, child: subprocess.Popen) -> Waited:
        """A child process's exit within the bound: value is its exit code (None while it runs)."""
        try:
            rc = child.wait(timeout=self.remaining())
        except subprocess.TimeoutExpired:
            return Waited(False, None, now(), None)
        return self._judged(True, rc, now())

    def join(self, thread) -> Waited:
        """A thread's end within the bound: value is whether it ended."""
        thread.join(self.remaining())
        at = now()
        ended = not thread.is_alive()
        return self._judged(ended, ended, at)

    def event(self, ev) -> Waited:
        """A threading.Event set within the bound."""
        got = ev.wait(self.remaining())
        return self._judged(got, got, now())

    def readable(self, fd: int) -> Waited:
        """A descriptor readable (a pidfd: its process ended) within the bound."""
        p = select.poll()
        p.register(fd, select.POLLIN)
        events = p.poll(self.remaining() * 1000)
        return self._judged(bool(events), events, now())

    def __repr__(self) -> str:
        return f'Deadline(end={self.end!r})'


def within(start: float | None, completed_at: float | None, bound: float) -> bool:
    """`completed_at` lies within `bound` seconds of `start` (both recorded): judging two recorded moments."""
    return start is not None and Deadline(start + bound).accept(completed_at)


def before(first: float | None, then: float | None) -> bool:
    """Both moments known and `first` strictly before `then`."""
    return first is not None and then is not None and first < then


def ordered(first: float | None, then: float | None) -> bool:
    """Both moments known and `first` is not after `then` (an ordering of two observations on the same clock)."""
    return first is not None and then is not None and first <= then

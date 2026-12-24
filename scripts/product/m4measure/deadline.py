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

`Guard.attempt(fn, bound)` holds a whole piece of the main thread's work to its bound, whatever the waits inside it allow
themselves, and `held(fn)` is the handover inside it that neither its timer nor a signal may cut in two.
"""
from __future__ import annotations
import select
import signal
import subprocess
import sys
import time


def now() -> float:
    """CLOCK_MONOTONIC in seconds: the completion time of an observation."""
    return time.monotonic()


class Late(Exception):
    """The bound of an `attempt` passed."""


class Guard:
    """The one owner, from `own` to `release`, of what cuts the main thread's work: SIGTERM, SIGINT, SIGHUP and the alarm of a
    bound (ADR-042). Python runs a handler in the main thread, whichever thread the kernel picked, and gives it the frame it
    interrupts. It raises only when that frame is inside the work of an `attempt`, as the stack itself says, and else notes the
    signal and does nothing: no flag has to be set in time, no mask is used and no child inherits one. The first signal is
    noted as it arrives, and it alone is raised, by the handler that was found. Not for a thread, nor where another interval
    timer runs."""

    def __init__(self):
        self.found, self.first, self.passes = {}, None, False
        self.mark = self.end = self.signals = None
        self.given = False

    def own(self):
        self.found = {s: signal.getsignal(s) for s in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP, signal.SIGALRM)}
        for sig in self.found:
            signal.signal(sig, self._alarm if sig == signal.SIGALRM else self._take)

    def attempt(self, fn, bound: 'Deadline | None' = None, turn: float = 0.0, signals: str | None = None):
        """(what `fn` returned, None), or (None, what it raised): nothing is raised here. SIGALRM raises Late in it at `bound`,
        also in a wait that is longer, and again each second, so that each later stop in it gets its turn; one begun after its
        bound has `turn` seconds. `signals`: 'each' one is raised in it, the 'first' alone, or none. Never nested."""
        end = bound if bound is None or bound.remaining() >= turn else Deadline.after(turn)

        def work():
            self.mark = sys._getframe()
            self.look()
            return fn()
        self.end, self.signals, self.given = end, signals, False
        try:
            if end is not None:
                signal.setitimer(signal.ITIMER_REAL, end.remaining(floor=0.001), 1.0)
            return work(), None
        except BaseException as exc:  # noqa: BLE001 -- the caller's to judge
            return None, exc
        finally:
            signal.setitimer(signal.ITIMER_REAL, 0)
            self.mark = None

    def look(self):
        """What was only noted, raised: the first line of the work, and of what follows `held`."""
        if self.signals and self.first is not None:
            self._give(None)
        if self.end is not None and self.end.expired():
            raise Late(f'the bound ended ({self.end!r})')

    def release(self):
        """From here on every signal is the found handlers'. The first one is given to its own; without one all go back."""
        self.passes = True
        if self.first is not None:
            self._give(None)
        for sig, handler in self.found.items():
            signal.signal(sig, handler)

    def _take(self, sig, frame):
        inside, at = self._inside(frame), frame
        while at is not None:       # one that comes in the handler of another came after it
            sig, at = at.f_locals['sig'] if at.f_code is _TAKE else sig, at.f_back
        self.first = self.first or sig
        if self.passes or inside and (self.signals == 'each' or self.signals and not self.given):
            self._give(frame)

    def _alarm(self, _sig, frame):
        if self.end is not None and self._inside(frame):
            raise Late(f'the bound ended ({self.end!r})')

    def _give(self, frame):
        self.given, handler = True, self.found[self.first]
        if callable(handler):
            return handler(self.first, frame)
        signal.signal(self.first, handler)      # the default action, or none
        signal.raise_signal(self.first)

    def _inside(self, frame):
        """Whether `frame` is in the work, and neither in a handover nor in the handler of a signal."""
        while frame is not None and frame is not self.mark and frame.f_code not in (_HELD, _TAKE):
            frame = frame.f_back
        return frame is not None and frame is self.mark


def held(fn):
    """`fn()`, in which nothing is raised: the start of a process until its owner has its handle, which `fn` stores. The caller
    then calls `Guard.look`."""
    return fn()


_HELD, _TAKE = held.__code__, Guard._take.__code__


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

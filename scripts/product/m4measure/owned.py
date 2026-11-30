"""Owned: the ledger of what the measurement starts (DC-R23b item 2, DC-R23c items 1 and 2).

A ledger registers the stop and wait duties of a process, unit, scope, host, client, lock or descriptor before its
start runs:

- One ledger per path and per clone (DC-R23c item 1): measure.run (per path) and the backfill (per clone) construct
  the only top-level `Owned` before the first start of that path or clone and pass it down explicitly. A callee that
  needs a scope of its own takes `ledger.child(label)`; the child's duties stay the parent's (`rows()` of the parent
  holds every row of its children), so a child's per-resource results reach the parent when it exits, normally or by
  an exception, and the parent's own close stops a child still open. The path or clone continues only when the
  top-level ledger's results are all True. tests/bundle/test_m4measure_guard.py allows `Owned(` only at the listed
  entry points.
- `own(kind, identity, start=, stop=, ended=, creates=)` registers first and then calls `start()`. A start that
  partly succeeds and then raises keeps its duty: `stop()` finds the resource by `identity`, which is known before the
  start (a unit name, a pid and start time, a path), never by what the start returned. `register(...)` is the same
  duty for a resource another start brings up (a host the client starts), registered before that start; `popen(argv)`
  is `own` for a child process.
- Dependency order (DC-R23c item 2): `creates=` names the duties a registration can create (the driver's launcher
  creates its scope, a client its host); `child(label, created_by=duty)` makes a child created by `duty`. Leaving the
  ledger stops each creator first and waits (Deadline.wait, `stop_s`) until it reads back ended=True, then what it
  created; otherwise newest first. Every stop runs even when an earlier one raised. After every stop has run, `ended`
  of every resource is a fresh readback (`ended()` called again), so a cached readback never decides; each row says
  True, False or None (unknown: the readback failed or did not answer). An interrupt is raised again at the end.

`all_ended(rows)` is True only when every row is True: unknown blocks as False does, so callers test `is not True`,
never `is False` (M4T03R23-300, -301, -400, -401).

`run` and `check_output` are the synchronous commands: subprocess.run kills and waits for its child on every exit of
the call (its timeout, an exception), so the call itself owns it; their `timeout` has no default (the guard checks that
it is a Deadline.remaining() or an allowlisted constant).
"""
from __future__ import annotations
import subprocess
import threading

from deadline import Deadline, now

STOP_S = 10.0       # one resource's stop and wait, unless its own duty bounds it
CLOSE_WAIT_S = 600.0   # a second closer waits this long for the first one (a client thread and its owner)


class Duty:
    __slots__ = ('kind', 'identity', 'stop', 'ended', 'creates', 'stop_s', 'started', 'value', 'stopped', 'row',
                 'child')

    def __init__(self, kind, identity, stop, ended, creates=(), stop_s=STOP_S, child=None):
        self.kind, self.identity, self.stop, self.ended = kind, identity, stop, ended
        self.creates = list(creates)   # the duties this one can create: stopped only once it reads back ended
        self.stop_s = stop_s
        self.started = False     # the start returned (it may still have failed partway when this stays False)
        self.value = None
        self.stopped = False     # its stop ran (whatever it returned or raised)
        self.row = None
        self.child = child       # a child ledger's place in its parent: its rows are the child's


def all_ended(rows) -> bool:
    """True only when there is a row for every resource and each one's `ended` is True."""
    return rows is not None and all(r.get('ended') is True for r in rows)


def base_row(duty: Duty) -> dict:
    return {'kind': duty.kind, 'identity': duty.identity, 'started': duty.started}


class Owned:
    def __init__(self, label: str, *, parent: 'Owned | None' = None):
        self.label = label
        self.parent = parent
        self.duties: list[Duty] = []
        self.lock = threading.Lock()
        self.state = 'open'          # open -> closing -> closed
        self.done = threading.Event()
        self.place: Duty | None = None   # a child's duty in its parent (for `creates=`)

    def __enter__(self) -> 'Owned':
        return self

    def __exit__(self, *exc) -> bool:
        self.close()
        return False

    # -- registration ------------------------------------------------------------------------------------------
    def _add(self, duty: Duty) -> Duty:
        with self.lock:
            if self.state != 'open':
                raise RuntimeError(f'ledger {self.label} is {self.state}: nothing more can be registered on it')
            self.duties.append(duty)
        return duty

    def register(self, kind: str, identity, *, stop, ended, creates=(), stop_s: float = STOP_S) -> Duty:
        return self._add(Duty(kind, identity, stop, ended, creates, stop_s))

    def own(self, kind: str, identity, *, start, stop, ended, creates=(), stop_s: float = STOP_S):
        duty = self.register(kind, identity, stop=stop, ended=ended, creates=creates, stop_s=stop_s)
        duty.value = start()
        duty.started = True
        return duty.value

    def child(self, label: str, *, created_by: Duty | None = None) -> 'Owned':
        """A scope of this ledger: registered here before anything is started in it; its rows are this ledger's."""
        kid = Owned(label, parent=self)
        place = kid.place = self._add(Duty('ledger', label, kid.close, kid.ended, child=kid))
        if created_by is not None:
            created_by.creates.append(place)
        return kid

    def popen(self, argv, *, kind: str = 'process', stop_s: float = STOP_S, **popen) -> subprocess.Popen:
        """A child process owned from before its start: on close it is terminated, killed after `stop_s`, and waited."""
        held: list = []

        def stop():
            if not held or held[0].poll() is not None:
                return {'exit': held[0].returncode if held else None}
            child = held[0]
            child.terminate()
            if not Deadline.after(stop_s).exit(child):
                child.kill()
                Deadline.after(stop_s).exit(child)
            return {'exit': child.returncode}

        def ended():
            return True if not held else held[0].poll() is not None
        duty = self.register(kind, {'argv': [str(a) for a in argv]}, stop=stop, ended=ended, stop_s=stop_s)
        held.append(subprocess.Popen(argv, **popen))
        duty.identity['pid'] = held[0].pid
        duty.value, duty.started = held[0], True
        return held[0]

    # -- ending ------------------------------------------------------------------------------------------------
    def _stop(self, duty: Duty) -> None:
        """Run one duty's stop once; an error is recorded (the readback decides), an interrupt raised after it."""
        if duty.stopped:
            return
        duty.stopped = True
        if duty.child is not None:
            duty.child.close()
            return
        row = duty.row = base_row(duty)
        try:
            row['stop'] = duty.stop()
        except Exception as exc:  # noqa: BLE001 -- recorded; the readback decides
            row['stop_error'] = f'{type(exc).__name__}: {exc}'[-2000:]
        except BaseException as exc:
            row['stop_error'] = f'{type(exc).__name__}: {exc}'[-2000:]
            raise

    def _read(self, duty: Duty):
        """A fresh readback of one duty's end into its row: True, False or None (unknown)."""
        if duty.child is not None:
            duty.child.readback()
            return duty.child.ended()
        row = duty.row if duty.row is not None else base_row(duty)
        duty.row = row
        try:
            value = duty.ended()
            row['ended'] = value if value is True or value is False else None
            row.pop('ended_error', None)
        except Exception as exc:  # noqa: BLE001 -- an unreadable end is unknown, which blocks like False
            row['ended'] = None
            row['ended_error'] = f'{type(exc).__name__}: {exc}'[-2000:]
        row['ended_mono'] = now()
        return row['ended']

    def end(self, duty: Duty) -> dict | None:
        """Stop one duty now and read its end back; its row (read back again when the ledger closes)."""
        self._stop(duty)
        self._read(duty)
        return duty.row

    def stop_order(self) -> list[Duty]:
        """Newest first, except that a creator comes before everything it can create."""
        with self.lock:
            order = list(reversed(self.duties))
        for _ in range(len(order) ** 2 + 1):
            moved = False
            for i, duty in enumerate(order):
                first = min((order.index(c) for c in duty.creates if c in order), default=i)
                if first < i:
                    order.insert(first, order.pop(i))
                    moved = True
                    break
            if not moved:
                break
        return order

    def readback(self) -> None:
        """A fresh readback of every duty, children included."""
        with self.lock:
            duties = list(self.duties)
        for duty in duties:
            self._read(duty)

    def close(self) -> list[dict]:
        """Stop every duty (creators first and waited for, else newest first; each stop runs even when an earlier
        one raised), then read every resource back. Returns the rows in registration order. A second caller (the
        parent of a child its own thread is closing) waits for the first and returns the same rows."""
        with self.lock:
            first = self.state == 'open'
            if first:
                self.state = 'closing'
        if not first:
            if not self.done.is_set():
                Deadline.after(CLOSE_WAIT_S).event(self.done)
            return self.rows()
        interrupted = None
        try:
            for duty in self.stop_order():
                try:
                    self._stop(duty)
                    if duty.creates:
                        # A creator is ended before what it can create is stopped (M4T03R23-401).
                        Deadline.after(duty.stop_s).wait(lambda d=duty: self._read(d) is True)
                except BaseException as exc:  # noqa: BLE001 -- every other duty is still stopped first
                    interrupted = interrupted or exc
            try:
                self.readback()
            except BaseException as exc:  # noqa: BLE001
                interrupted = interrupted or exc
        finally:
            with self.lock:
                self.state = 'closed'
            self.done.set()
        if interrupted is not None:
            raise interrupted
        return self.rows()

    def rows(self) -> list[dict]:
        with self.lock:
            duties = list(self.duties)
        out = []
        for d in duties:
            if d.child is not None:
                out += d.child.rows()
            else:
                out.append(d.row if d.row is not None else {**base_row(d), 'ended': None, 'open': True})
        return out

    def ended(self) -> bool:
        return all_ended(self.rows())


def run(argv, *, timeout, **kw) -> subprocess.CompletedProcess:
    """One synchronous command (subprocess.run: killed and waited on its timeout and on any exception)."""
    return subprocess.run(argv, timeout=timeout, **kw)


def check_output(argv, *, timeout, **kw):
    """subprocess.check_output with the same ownership as `run`."""
    return subprocess.check_output(argv, timeout=timeout, **kw)

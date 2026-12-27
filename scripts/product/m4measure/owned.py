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
- What a stop still owes stands on one fact, written once and never taken back (T10S3P3-R-100, R-302, R-400, R-401): `over`,
  its end read in a readback begun after every duty that can make it (`_makers`) was over itself. No later readback of a creator,
  failed or repeated, changes it, and no stop settles anything, however it came back: until it is over each close stops it again.
- Who closes (T10S3P3-R-202) is decided in `_take` alone, from the state and what is owed, and again after each wait for
  another thread's close. A wait without an answer (CLOSE_WAIT_S) is an error, never the rows as they are: a parent records
  it as its child's `stop_error` (a row of the kind `ledger`), and until a close of that child came back (R-304) every row
  of it is unknown.
- Absence after the creators (DC-R23d items 1-3, M4T03R23-600). A resource others can create reads ended=True only
  when every creator's own latest readback was True and completed before this readback started (both CLOCK_MONOTONIC
  moments are recorded in the rows, `ended_start_mono` and `ended_mono`, and compared by deadline.ordered: the
  completion moment is taken after the readback returned, so one not after the start completed before it); otherwise
  its row is None: not found before its creators' proven end is "not yet created", never "ended". What can create a child
  ledger can create everything in it: its parent reads it so, and owes it a stop after that end (`_makers`); the child's
  own close, which a creator still running may make (a client its unit's), reads by its own creators. One close (`Turn`,
  with the children it closes) stops a thing again only if its creators are over since that stop began; that of a ledger that
  `insists`, once more if the stop failed and the last readback says it is alive (`_due`). The final readback
  reads creators first; `all_ended` of the final rows is the only verdict.

`all_ended(rows)` is True only when every row is True: unknown blocks as False does, so callers test `is not True`,
never `is False` (M4T03R23-300, -301, -400, -401).

`run` and `check_output` are the synchronous commands: subprocess.run kills and waits for its child on every exit of
the call (its timeout, an exception), so the call itself owns it; their `timeout` has no default (the guard checks that
it is a Deadline.remaining() or an allowlisted constant).
"""
from __future__ import annotations
import subprocess
import threading

from deadline import Deadline, Late, now, ordered

STOP_S = 10.0       # one resource's stop and wait, unless its own duty bounds it
CLOSE_WAIT_S = 600.0   # a second closer waits this long for the first one (a client thread and its owner)


class Unanswered(Exception):
    """Another thread's close of a ledger did not come to its end in CLOSE_WAIT_S."""


class Duty:
    __slots__ = ('kind', 'identity', 'stop', 'ended', 'creates', 'creators', 'stop_s', 'started', 'value', 'end',
                 'proof', 'row', 'child')

    def __init__(self, kind, identity, stop, ended, creates=(), stop_s=STOP_S, child=None):
        self.kind, self.identity, self.stop, self.ended = kind, identity, stop, ended
        self.creates: list[Duty] = []    # the duties this one can create: stopped only once it reads back ended
        self.creators: list[Duty] = []   # the duties that can create this one (DC-R23d item 1)
        for made in creates:
            link(self, made)
        self.stop_s = stop_s
        self.started = False     # the start returned (it may still have failed partway when this stays False)
        self.value = None
        self.end = None          # when it was over (`over`); written once
        self.proof = None        # completion moment of the latest readback, when it proved the end (else None)
        self.row = None          # of a child ledger's place: only that its close gave no answer
        self.child = child       # a child ledger's place in its parent: its rows are the child's

    @property
    def over(self) -> float | None:
        """When it had ended for good (`_read`), or None. Of a child: once nothing more can come into it, its last thing's."""
        if self.child is None:
            return self.end
        ends = [None] if self.child.state == 'open' else [d.over for d in self.child.duties]
        return None if None in ends else max(ends, default=0.0)


class Turn:
    """One close, from the ledger it began at: the duties it stopped, and whether all their makers were over as that began."""

    def __init__(self):
        self.insists = False                 # all was read back, and what a failed stop left alive is stopped once more
        self.begun: dict[Duty, bool] = {}
        self.failed: set[Duty] = set()       # its last stop raised an error of its own, or says itself that it failed
        self.tried: set[Duty] = set()        # stopped again for that


def failed(answer) -> bool:
    """Whether a stop that came back says that it failed (private.stop_unit, setup.stop_host)."""
    return isinstance(answer, dict) and (answer.get('ok') is False or bool(answer.get('stop_exit')))


def link(creator: Duty, made: Duty) -> None:
    """`creator` can create `made`."""
    if made not in creator.creates:
        creator.creates.append(made)
    if creator not in made.creators:
        made.creators.append(creator)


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
        self.state = 'open'          # open -> closing -> closed, or cut: an interrupt came into the close, so another looks again
        self.closer = None           # the thread that closes it
        self.turn = Turn()           # its last close
        self.insists = False         # nobody closes it again (a round's): `_late` tries what failed once more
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
            link(created_by, place)
        return kid

    def popen(self, argv, *, kind: str = 'process', stop_s: float = STOP_S, **popen) -> subprocess.Popen:
        """A child process owned from before its start: on close it is terminated, killed after `stop_s`, and waited. Its end
        is unknown when the start was interrupted before its handle was here."""
        held: list = []
        asked: list = []     # the start was asked for, and may have left a child whose handle never came back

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
            return held[0].poll() is not None if held else None if asked else True
        duty = self.register(kind, {'argv': [str(a) for a in argv]}, stop=stop, ended=ended, stop_s=stop_s)
        asked.append(True)
        try:
            held.append(subprocess.Popen(argv, **popen))
        except (OSError, ValueError, subprocess.SubprocessError):
            asked.clear()    # it says itself that it left no child
            raise
        duty.identity['pid'] = held[0].pid
        duty.value, duty.started = held[0], True
        return held[0]

    # -- ending ------------------------------------------------------------------------------------------------
    def _makers(self, duty: Duty) -> list[Duty]:
        """Every duty that can create this one: its own creators and those of each place above it."""
        found, ledger = list(duty.creators), self
        while ledger.place is not None:
            found += ledger.place.creators
            ledger = ledger.parent
        return found

    def _owes(self, duty: Duty) -> bool:
        """Whether it is still to be stopped: it is not `over`. Of a child: it gave no answer, or its close is owed."""
        if duty.child is not None:
            return duty.row is not None or duty.child.owed()
        return duty.over is None

    def _due(self, duty: Duty, turn: Turn) -> bool:
        """Whether this close is to stop it: it is owed, and was not stopped in it; or its makers are over since that stop began; or
        the close `insists`, that stop failed and it reads alive, once. By what is known, not by a clock: so `_late` ends."""
        if not self._owes(duty) or duty not in turn.begun:
            return self._owes(duty)
        if duty.child is not None:
            return duty.row is None and any(duty.child._due(d, turn) for d in duty.child.duties)
        return self._ready(duty) and not turn.begun[duty] or (
            turn.insists and duty in turn.failed - turn.tried and duty.row['ended'] is False)

    def _ready(self, duty: Duty) -> bool:
        return all(m.over is not None for m in self._makers(duty))

    def _stop(self, duty: Duty, turn: Turn) -> None:
        """Run one duty's stop. An error of its own is recorded (the readback decides), a bound's Late too, so that each later
        stop gets its turn, and an interrupt is raised after it."""
        ready = self._ready(duty)
        if duty.child is not None:
            turn.begun[duty] = ready
            try:
                duty.child.close()
                duty.row = None
            except Unanswered as exc:
                duty.row = {**base_row(duty), 'stop_error': f'{type(exc).__name__}: {exc}', 'ended': None}
            return
        if turn.begun.get(duty) is ready:
            turn.tried.add(duty)
        turn.begun[duty] = ready
        turn.failed.discard(duty)
        key = 'restop' if duty.row is not None and {'stop', 'stop_error'} & duty.row.keys() else 'stop'
        duty.proof = None        # what was read before this stop says nothing after it
        if key == 'stop':
            duty.row = base_row(duty)
        duty.row['ended'] = None
        try:
            answer = duty.stop()
            if not failed(duty.row.get(key)):        # the row keeps an answer that says so
                duty.row[key] = answer
            turn.failed.update({duty} if failed(answer) else ())
        except BaseException as exc:  # noqa: BLE001 -- recorded; the readback decides
            duty.row[f'{key}_error'] = f'{type(exc).__name__}: {exc}'[-2000:]
            if not isinstance(exc, Exception):
                raise
            if not isinstance(exc, Late):
                turn.failed.add(duty)

    def _read(self, duty: Duty, above=()):
        """A fresh readback of one duty's end into its row: True, False or None (unknown). A resource others can
        create (its creators, and what the reading parent has `above` this ledger) reads True only when every creator's latest
        readback proved it ended and completed before this one started (DC-R23d item 1); else None: its absence may be
        "not yet created". Whether it is `over` is asked of the makers' own `over`, not of their latest readbacks."""
        creators = [*above, *duty.creators]
        started = now()
        if duty.child is not None:
            if duty.row is None:
                duty.child.readback(creators)
            value = duty.child.ended() if duty.row is None else None
        else:
            row = duty.row if duty.row is not None else base_row(duty)
            duty.row = row
            try:
                value = duty.ended()
                value = value if value is True or value is False else None
                row.pop('ended_error', None)
            except Exception as exc:  # noqa: BLE001 -- an unreadable end is unknown, which blocks like False
                value = None
                row['ended_error'] = f'{type(exc).__name__}: {exc}'[-2000:]
        done = now()
        if duty.child is None and value is True and duty.over is None and all(ordered(m.over, started) for m in self._makers(duty)):
            duty.end = done
        unproven = [c.identity for c in creators if not ordered(c.proof, started)] if value is True else []
        if unproven:
            value = None
        if duty.child is None:
            row.update(ended=value, ended_start_mono=started, ended_mono=done)
            if unproven:
                row['ended_unproven'] = f'not yet created? its creators {unproven} were not proven ended before this readback'
            else:
                row.pop('ended_unproven', None)
        duty.proof = done if value is True else None
        return value

    def end(self, duty: Duty) -> dict | None:
        """Stop one duty now and read its end back; its row (read back again when the ledger closes, and stopped
        again there when it was not `over`)."""
        if self._owes(duty):
            self._stop(duty, Turn())
        self._read(duty)
        return duty.row

    def stop_order(self) -> list[Duty]:
        """Newest first, except that a creator comes before everything it can create (the dependency order of the
        stops and of the final readback, DC-R23d item 3)."""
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

    def readback(self, above=()) -> None:
        """A fresh readback of every duty, children included, creators first (DC-R23d item 3)."""
        for duty in self.stop_order():
            self._read(duty, above)

    def _halt(self, turn: Turn, again: bool = False):
        """Every stop that is due, in dependency order, each creator waited for (`stop_s`) until it reads back ended before what
        it can create is stopped; then one more pass, the only one of `again`: the creators not over are waited for again (at
        most the longest of their `stop_s`), and what is due since is stopped (DC-R23d item 2). Returns the first
        interrupt (raised by the caller after the readback)."""
        interrupted, order = None, self.stop_order()
        for last in (True,) if again else (False, True):
            bound = Deadline.after(max((d.stop_s for d in order if d.creates and d.over is None), default=0))
            for duty in order:
                try:
                    if stops := self._due(duty, turn):
                        self._stop(duty, turn)
                    if duty.creates and (stops or last and not again):
                        bound = bound if last else Deadline.after(duty.stop_s)
                        bound.wait(lambda d=duty: d.over is not None or self._read(d) is True)
                except BaseException as exc:  # noqa: BLE001 -- every other duty is still stopped first
                    interrupted = interrupted or exc
        return interrupted

    def _late(self, turn: Turn):
        """What the last readback made due is stopped, and all read again. It ends, for no end is taken back."""
        interrupted, turn.insists = None, turn.insists or self.insists
        while interrupted is None and any(self._due(duty, turn) for duty in self.duties):
            interrupted = self._halt(turn, again=True)
            self.readback()
        return interrupted

    def owed(self) -> bool:
        """Whether a close has something to make: it never ran, was cut before its end, or a stop in it was."""
        with self.lock:
            state, duties = self.state, list(self.duties)
        return state != 'closed' or any(self._owes(duty) for duty in duties)

    def _take(self) -> bool:
        """Whether this thread is to close the ledger: it is open, or its close left something (a cut one's rest, a stop that
        is owed), or this thread was cut in its own. While another thread closes it, wait and ask again (CLOSE_WAIT_S in all);
        False once it is closed and nothing is owed."""
        me = threading.get_ident()
        end = Deadline.after(CLOSE_WAIT_S)
        while True:
            with self.lock:
                if self.state == 'closed' and not any(self._owes(duty) for duty in self.duties):
                    return False
                if self.state != 'closing' or self.closer == me:
                    self.closer = me
                    self.state = 'closing'
                    return True
            if not end.wait(lambda: self.state != 'closing', 0.005):
                raise Unanswered(f'the close of ledger {self.label} by another thread gave no answer')

    def _give(self, state: str) -> None:
        """The ledger as this thread's close leaves it, for the next one to take; nothing if this thread does not hold it."""
        with self.lock:
            if self.closer == threading.get_ident():
                self.state = state
                self.closer = None

    def close(self) -> list[dict]:
        """Stop every duty (`_halt`), then read every resource back, creators first (and act on what that said, `_late`). Returns
        the rows in registration order: the final rows, the only ones `all_ended` judges. A second caller (the parent of a child
        another thread is closing) waits for the first; it makes what that one, or one that was cut, left (`_take`). It is given
        back on every way out (T10S3P3-R-303), twice, so that one cut anywhere, in the giving back too, leaves it `cut` and never
        `closing`; after two cuts in the giving back itself another thread has no answer (CLOSE_WAIT_S), and this one can close it."""
        interrupted, state = None, 'cut'
        try:
            try:
                if not self._take():
                    return self.rows()
                # Made by this thread's close of the ledger above, it is part of that one.
                part = self.parent is not None and self.parent.closer == threading.get_ident()
                turn = self.turn = self.parent.turn if part else Turn()
                interrupted = self._halt(turn, again=turn.insists)      # all was stopped and read back before that
                self.readback()
                interrupted = interrupted or self._late(turn)
                state = 'closed' if interrupted is None else 'cut'
            except BaseException as exc:  # noqa: BLE001 -- raised once it is given back
                interrupted = interrupted or exc
            finally:
                self._give(state)
        finally:
            self._give(state)
        if interrupted is not None:
            raise interrupted
        return self.rows()

    def rows(self) -> list[dict]:
        with self.lock:
            duties = list(self.duties)
        out = []
        for d in duties:
            if d.child is not None:
                rows = d.child.rows()
                out += rows if d.row is None else [d.row, *({**r, 'ended': None} for r in rows)]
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

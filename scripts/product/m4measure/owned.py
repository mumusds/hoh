"""Owned: the stop and wait duties of what the measurement starts (lead design correction DC-R23b item 2).

An `Owned` registers the duties of a process, unit, scope, host, client, lock or descriptor before its start runs:

- `own(kind, identity, start=, stop=, ended=)` registers first and then calls `start()`. A start that partly succeeds
  and then raises keeps its duty: `stop()` finds the resource by `identity`, which is known before the start (a unit
  name, a pid and start time, a path), never by what the start returned.
- `register(kind, identity, stop=, ended=)` is the same duty for a resource another start brings up (a host the
  client starts): registered before that start.
- `popen(argv, ...)` is `own` for a child process: Popen either returns a child or leaves none running.
- `end(duty)` stops one duty now (`close` keeps its row); `close()` (and leaving the `with` block, normally or by an
  exception) stops every open duty in reverse order of registration, waits for each through its `ended()` and returns
  one row per resource with `ended` True, False or None (unknown: the readback failed or did not answer).

`all_ended(rows)` is True only when every row is True. The next path or clone starts only then: unknown blocks as False
does, so callers test `is not True`, never `is False` (M4T03R23-300, -301).

`run` and `check_output` are the synchronous commands: subprocess.run kills and waits for its child on every exit of
the call (its timeout, an exception), so the call itself owns it; their `timeout` has no default (tests/bundle/
test_m4measure_guard.py checks that it is a Deadline.remaining() or an allowlisted constant).
"""
from __future__ import annotations
import subprocess
import time

from deadline import Deadline

STOP_S = 10.0     # one resource's stop and wait, unless its own duty bounds it


class Duty:
    __slots__ = ('kind', 'identity', 'stop', 'ended', 'started', 'value', 'row')

    def __init__(self, kind, identity, stop, ended):
        self.kind, self.identity, self.stop, self.ended = kind, identity, stop, ended
        self.started = False     # the start returned (it may still have failed partway when this stays False)
        self.value = None
        self.row = None          # set once the duty was ended


def all_ended(rows) -> bool:
    """True only when there is a row for every resource and each one's `ended` is True."""
    return rows is not None and all(r.get('ended') is True for r in rows)


class Owned:
    def __init__(self, label: str):
        self.label = label
        self.duties: list[Duty] = []

    def __enter__(self) -> 'Owned':
        return self

    def __exit__(self, *exc) -> bool:
        self.close()
        return False

    def register(self, kind: str, identity, *, stop, ended) -> Duty:
        duty = Duty(kind, identity, stop, ended)
        self.duties.append(duty)
        return duty

    def own(self, kind: str, identity, *, start, stop, ended):
        duty = self.register(kind, identity, stop=stop, ended=ended)
        duty.value = start()
        duty.started = True
        return duty.value

    def popen(self, argv, *, kind: str = 'process', stop_s: float = STOP_S, **popen) -> subprocess.Popen:
        """A child process owned from before its start: on close it is terminated, killed after `stop_s`, and waited."""
        held: list = []

        def stop():
            if not held or held[0].poll() is not None:
                return {'exit': held[0].returncode if held else None}
            child = held[0]
            child.terminate()
            try:
                child.wait(timeout=Deadline.after(stop_s).remaining())
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait(timeout=Deadline.after(stop_s).remaining())
            return {'exit': child.returncode}

        def ended():
            return True if not held else held[0].poll() is not None
        duty = self.register(kind, {'argv': [str(a) for a in argv]}, stop=stop, ended=ended)
        held.append(subprocess.Popen(argv, **popen))
        duty.identity['pid'] = held[0].pid
        duty.value, duty.started = held[0], True
        return held[0]

    def end(self, duty: Duty) -> dict:
        """Stop one duty now and wait for it; its row (also kept for close)."""
        if duty.row is not None:
            return duty.row
        row = {'kind': duty.kind, 'identity': duty.identity, 'started': duty.started}
        try:
            row['stop'] = duty.stop()
        except Exception as exc:  # noqa: BLE001 -- recorded; the readback below decides
            row['stop_error'] = f'{type(exc).__name__}: {exc}'[-2000:]
        try:
            value = duty.ended()
            row['ended'] = value if value is True or value is False else None
        except Exception as exc:  # noqa: BLE001 -- an unreadable end is unknown, which blocks like False
            row['ended'] = None
            row['ended_error'] = f'{type(exc).__name__}: {exc}'[-2000:]
        row['ended_mono'] = time.monotonic()
        duty.row = row
        return row

    def close(self) -> list[dict]:
        """Every duty ended, newest first; the rows in registration order. An interrupt in one stop still lets every
        other duty be stopped, and is raised again at the end."""
        interrupted = None
        for duty in reversed(self.duties):
            try:
                self.end(duty)
            except BaseException as exc:  # noqa: BLE001 -- the other duties are still stopped first
                duty.row = {'kind': duty.kind, 'identity': duty.identity, 'started': duty.started, 'ended': None,
                            'stop_error': f'{type(exc).__name__}: {exc}'}
                interrupted = interrupted or exc
        if interrupted is not None:
            raise interrupted
        return self.rows()

    def rows(self) -> list[dict]:
        return [d.row if d.row is not None else {'kind': d.kind, 'identity': d.identity, 'started': d.started,
                                                  'ended': None, 'open': True} for d in self.duties]

    def ended(self) -> bool:
        return all_ended(self.rows())


def run(argv, *, timeout, **kw) -> subprocess.CompletedProcess:
    """One synchronous command (subprocess.run: killed and waited on its timeout and on any exception)."""
    return subprocess.run(argv, timeout=timeout, **kw)


def check_output(argv, *, timeout, **kw):
    """subprocess.check_output with the same ownership as `run`."""
    return subprocess.check_output(argv, timeout=timeout, **kw)

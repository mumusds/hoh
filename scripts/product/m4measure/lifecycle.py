"""Ownership manifest and cleanup proof of one measurement execution (CR-028 §5.1 检查进程生命周期, ADR-021; DC-M4T03B).

Containment is by cgroup, not by sampling: the wrapper starts the workload inside a transient scope of the real user
manager (hoh-m4-work-<exec>.scope, RuntimeMaxSec bounded) and each measured phase inside one of its own
(hoh-m4-phase-<exec>-<phase>.scope), each registered with its cgroup path and inode before the command runs (`scoped`).
A forked, setsid or daemonized descendant stays in its scope's cgroup however its leader ends, so nothing is found by
PGID, by session or by name. The guardian keeps the manifest of everything the measured run registered: processes by
pid and start time (held by pidfd), cgroups by path and inode, units of the private manager, scopes of the real manager
(with their cgroup and inode; among them the transient scopes and services the guardian registered at their first
sight because every process in a scope descended from the runner, or a service carried the measurement's mark, role
`descendant`, ADR-042 decisions 4a and 4b), and the test root. Cleanup touches only those exact objects:

0. every registered service (a `descendant` .service) is stopped through the real manager first (`stop --no-block`):
   the stop job cancels any pending Restart=, which a signal or a cgroup kill alone would trigger (C5FIX-356). It is
   stopped only while the manager answers the InvocationID of its first sight, or, for an invocation of it that sight
   did not see (it restarted), the measurement's mark in the unit environment; a unit of another origin at the name is
   never stopped. This is `ours_to_stop`, the one predicate every stop by name of an object with a recorded identity
   requires (DC-LOW24-CLEANUP-3 E1): the `show` exited 0, the unit is loaded, and the record's InvocationID is
   non-empty and the one shown (or, a service only, the mark). Nothing else permits such a stop: not a descriptor
   confirmation, not the absence of a fault, not an empty id (the descriptor conditions of DC-2 D2 stay beside it,
   steps 3 and the standalone reap). A unit that is already not loaded is not stopped by name: it counts as stopped
   (`gone_before_stop`) only when the show is the collected-unit shape `not_loaded` already uses and MainPID is 0,
   and the cgroup the record holds is empty or absent; any other not-loaded read stays `not_loaded` and not stopped
   (FLAKE-48/54). A stop that exits non-zero is shown once more and decided the same way: a gone instance is
   stopped, and a live instance stays a stop failure. The later readback returns on the manager's first answer that
   the unit is stopped with no pending restart;
1. every registered process still alive gets SIGTERM through its pidfd;
2. every registered cgroup that is still the registered inode gets cgroup.kill; every process in a registered scope's
   cgroup gets SIGTERM through a pidfd opened for it and confirmed in that cgroup after the open;
3. registered private-manager units are stopped (that manager may be dead already: recorded, not fatal): a group unit,
   registered with its cgroup and InvocationID, only when `ours_to_stop` holds for its record (a record without an
   InvocationID is never stopped by name: unproven, its ledger names the missing identity) and its cgroup read did not
   refuse it (unreadable without the dev/inode match, removed, replaced: DC-2, unchanged); a unit registered without
   an identity is stopped by name, unchanged (the manager is the measurement's own private one);
4. a scope registered before it had a cgroup (only its name is known, a name that carries this measurement's exec id)
   is asked to stop by that name, unchanged (it has no recorded identity to check);
5. after KILL_GRACE what is still alive gets SIGKILL: each registered process through its pidfd, each registered cgroup
   still populated through cgroup.kill (the cgroup opened and its inode checked first, the file written beneath it);
6. the proof: every pidfd reports its process ended; every registered cgroup is gone, empty (populated=0), or a cgroup of
   another inode at its path (the registered object was deleted, ADR-021; the newcomer is never touched); a scope
   registered before it had a cgroup proves empty only by systemd answering that no such unit is loaded; a registered
   service proves stopped only by the manager answering it not loaded, or inactive or failed with no restart pending
   (or the unit at the name being of another origin);
7. only after that proof the registered test root is removed.

A pid or a PGID alone is never signalled (no kill, no killpg): a process whose start time did not match at registration
gets no pidfd and no signal. A process is counted ended only when it is GONE (ESRCH at pidfd_open or at the signal, a
pidfd that reports its end, ENOENT or ESRCH at its /proc reads, another start time at its pid); any other error of
those reads is a fault, never an end (DC-LOW24-CLEANUP-3 E3): a registration is then refused, and a process the
wrapper's takeover restores stays registered unchecked (no pidfd, never signalled, never counted ended, its fault in
its ledger). Each registered object's work in each phase runs inside its own fault boundary, so a failure of one
object never costs another its phase (E2). Should the wrapper and the
guardian both die, the work scope's own RuntimeMaxSec and its user manager end the workload (the lock files are then
free, the workload bounded by its scope).
"""
from __future__ import annotations
import contextlib, errno, itertools, math, os, select, shlex, signal, stat, subprocess, sys, threading, time
from pathlib import Path, PosixPath
from typing import NamedTuple
from proc import Gated, cgroup_of, process_cgroup, start_time
from fixture import disk

import deadline
import owned
from deadline import Deadline

CGROUP_ROOT = Path('/sys/fs/cgroup')
KILL_GRACE = 5.0
SCOPE_STOP_S = 5
VERSION_S = 15        # `systemd-run --version`, once per process
SYSTEMCTL_S = 15      # one systemctl call of a cleanup, clamped to the cleanup's deadline
SCOPED_S = 10.0       # a gated child reaching its transient scope's cgroup
ABORT_S = 10.0        # an aborted gate's systemd-run ending
PROPS = 'LoadState,ActiveState,ControlGroup,InvocationID,MainPID,Transient'  # what scope_state asks the manager
# ControlGroup and MainPID are the manager's half of the gone-before-stop evidence (FLAKE-48/54).
SERVICE_PROPS = 'LoadState,ActiveState,SubState,InvocationID,Environment,ControlGroup,MainPID'
RESTARTING = ('auto-restart', 'auto-restart-queued')  # the SubStates of a service waiting to be started again
MARK = 'HOH_M4_ORIGIN'  # the measurement's mark in a transient service's unit environment (decision 4b)


def marked(environment: str | None, exec_id: str | None) -> bool:
    """Whether a unit's Environment (as `systemctl show` prints it: assignments separated by spaces, quoted when they
    hold one) sets MARK to a list of exec ids holding `exec_id` (decision 4b)."""
    if not environment or not exec_id:
        return False
    try:
        words = shlex.split(environment)
    except ValueError:
        return False
    return any(w.startswith(MARK + '=') and exec_id in w.split('=', 1)[1].split() for w in words)


_TOKEN = object()  # module-private: only this module makes an Answer, a Proven or a Verified (DC-PK1-LIFE P1, P2, P7)


class AnswerMisuse(Exception):
    """DC-PK1-LIFE P1: a field read from an Answer outside its `need`. A programming error a test catches, never an
    answer's None or 0."""


class Answer:
    """DC-PK1-LIFE P1: a manager answer `answer` checked: the call completed and exited 0, and every field of its
    `need` is present, non-empty and well-formed (MainPID an int > 0, or >= 0 for `main_pid0`, a unit that may have no
    main process; an InvocationID one word). Its fields are read only as attributes, each only while its `need` names
    it (AnswerMisuse otherwise); a field named with a trailing `?` is read as it was printed, absent or empty included;
    a field named with a trailing `!` is one the unit's type never prints (UNIT-SHAPE-01: a slice's or a scope's
    MainPID): printed at all, empty included, the answer is refused, and it is never read. Only `answer` makes one (a
    module-private token). `record` is the one view of a raw answer for a record, never for a decision."""

    __slots__ = ('verb', 'need', '_raw')
    PROPERTY = {'load_state': 'LoadState', 'active_state': 'ActiveState', 'sub_state': 'SubState',
                'invocation_id': 'InvocationID', 'main_pid': 'MainPID', 'main_pid0': 'MainPID',
                'control_group': 'ControlGroup', 'result': 'Result', 'id': 'Id', 'environment': 'Environment',
                'transient': 'Transient'}

    def __init__(self, token, verb: str, raw: dict, need: frozenset):
        if token is not _TOKEN:
            raise TypeError('an Answer is made only by lifecycle.answer')
        self.verb, self.need, self._raw = verb, frozenset(need), raw

    @classmethod
    def refusal(cls, raw: dict, need) -> tuple[list, list]:
        """(missing, malformed): the fields of `need` absent or empty in `raw`, and those printed but not as the
        decision reads them; each named by its property."""
        missing, malformed = [], []
        for field in sorted(need):
            if field.endswith('?'):
                continue
            if field.endswith('!'):  # UNIT-SHAPE-01: a property this unit type has not, printed: not its type's answer
                name = cls.PROPERTY[field[:-1]]
                if name in raw:
                    malformed.append(f'field {name}: {raw[name]!r} printed, though its unit type has no {name}')
                continue
            name = cls.PROPERTY[field]
            value = raw.get(name)
            if field == 'environment':  # printed empty when the unit sets none: present is enough
                if value is None:
                    missing.append(name)
            elif not isinstance(value, str) or not value:
                missing.append(name)
            elif field in ('main_pid', 'main_pid0') and (not value.isdigit() or (field == 'main_pid' and int(value) < 1)):
                malformed.append(f'field {name}: {value!r} is not a {"main process" if field == "main_pid" else "pid or 0"}')
            elif field == 'invocation_id' and value.split() != [value]:
                malformed.append(f'field {name}: {value!r} is not one word')
        return missing, malformed

    def field(self, field: str):
        """One field of the answer; AnswerMisuse when its `need` does not name it."""
        strict = field in self.need or (field == 'main_pid' and 'main_pid0' in self.need)
        if not strict and field + '?' not in self.need:
            raise AnswerMisuse(f'manager {self.verb}: {self.PROPERTY.get(field, field)} read outside the answer\'s need '
                               f'{sorted(self.need)}')
        value = self._raw.get(self.PROPERTY[field])
        if field == 'main_pid':
            return int(value) if isinstance(value, str) and value.isdigit() else None
        return value

    load_state = property(lambda self: self.field('load_state'))
    active_state = property(lambda self: self.field('active_state'))
    sub_state = property(lambda self: self.field('sub_state'))
    invocation_id = property(lambda self: self.field('invocation_id'))
    main_pid = property(lambda self: self.field('main_pid'))
    control_group = property(lambda self: self.field('control_group'))
    result = property(lambda self: self.field('result'))
    id = property(lambda self: self.field('id'))
    environment = property(lambda self: self.field('environment'))
    transient = property(lambda self: self.field('transient'))

    def needing(self, more) -> 'Answer | Fault':
        """The same answer checked for `more` fields too: an Answer, or the Fault naming what is missing."""
        return answer(self.verb, self._raw, None, (*self.need, *more))

    def record(self, keys) -> dict:
        return Answer.view(self._raw, keys)

    @classmethod
    def printed(cls, raw: dict, field: str):
        """What a raw answer printed for `field`, for a record (the mark, never the environment): never a decision."""
        return raw.get(cls.PROPERTY[field]) if isinstance(raw, dict) else None

    @classmethod
    def view(cls, raw: dict, keys) -> dict:
        """What a record keeps of a raw answer (never a decision): `keys` are field names, `exit` and `error`."""
        return {cls.PROPERTY.get(k, k): raw.get(cls.PROPERTY.get(k, k)) for k in keys}

    def __copy__(self):
        return self

    def __deepcopy__(self, memo):
        return self


def manager_fault(verb: str, answer: dict, fault: 'Fault | None') -> 'Fault | None':
    """DC-PK1-LIFE M2: a manager answer is checked before any of its properties is used. A call that did not complete
    (`fault`, caught_manager's: a timeout, an exec failure, no exit status) or a non-zero exit is the named fault
    `manager <verb>: <reason>`, never a missing identity and never a success because properties were printed. None for
    an answer that exited 0."""
    if fault is not None:
        return Fault(f'manager {verb}: {fault.text}', fault.step, fault.errno, fault.text)
    if not isinstance(answer, dict):
        return Fault(f'manager {verb}: no answer', f'unit {verb}', None, f'{type(answer).__name__} is not an answer')
    if answer.get('exit') != 0:
        text = str(answer.get('error') or answer.get('stderr') or 'no message')
        return Fault(f'manager {verb}: exit {answer.get("exit")}', f'unit {verb}', None, text)
    return None


def answer(verb: str, raw: dict, fault: 'Fault | None' = None, need=()) -> 'Answer | Fault':
    """DC-PK1-LIFE P1, the one check of a manager answer before any of its properties is used: the call completed and
    exited 0 (`manager_fault`), and every field of `need` is present, non-empty and well-formed (`Answer.refusal`).
    The Answer, or the Fault, which the caller enters in its ledger the moment it is made and never replaces."""
    refused = manager_fault(verb, raw, fault)
    if refused is not None:
        return refused
    missing, malformed = Answer.refusal(raw, need)
    if missing or malformed:
        shown = {k: v for k, v in raw.items() if k != 'stdout'}
        if missing:
            return Fault(f'manager {verb}: no {", ".join(missing)} in its answer', f'unit {verb}', None,
                         f'the answer exited 0 without {", ".join(missing)}: {shown}')
        return Fault(f'manager {verb}: {"; ".join(malformed)} in its answer', f'unit {verb}', None,
                     f'the answer exited 0 with {"; ".join(malformed)}: {shown}')
    return Answer(_TOKEN, verb, raw, need)


# UNIT-SHAPE-01 (lead ruling 2026-12-20): what a group unit's `show` must answer for Manifest.register, chosen by the
# unit's type, a closed world. systemd prints MainPID only for a type with a main process (a service): a service's
# answer holds it (0: no main process; else the process is verified, DC-PK1-LIFE N1); a slice's or a scope's never does,
# so a MainPID printed there is an answer its type cannot give. ControlGroup and InvocationID are every group unit's
# identity (P1). Any other type has no rule and is never registered.
GROUP_UNIT_NEED = {
    '.service': ('control_group', 'invocation_id', 'main_pid0'),
    '.slice': ('control_group', 'invocation_id', 'main_pid!'),
    '.scope': ('control_group', 'invocation_id', 'main_pid!'),
}


def unit_type(name: str) -> str | None:
    """The type suffix of the unit name `name` (`.service`, `.slice`, ...), or None for a name without one."""
    stem, dot, suffix = name.rpartition('.')
    return '.' + suffix if dot and stem and suffix else None


def group_unit_need(name: str) -> tuple | None:
    """The `need` of the group unit `name`'s show (GROUP_UNIT_NEED), or None: a type with no rule."""
    return GROUP_UNIT_NEED.get(unit_type(name))


def unit_answer(raw: dict, fault: 'Fault | None', record: dict, verb: str = 'show',
                states: bool = True) -> 'Answer | Fault':
    """P1: a unit's answer checked for what a stop decision reads: its LoadState; for a loaded unit also its
    InvocationID (and its Environment for a record that holds a mark), and its ActiveState and SubState unless
    `states` is False (the standalone reap's scope, whose stop is decided by the settle, never by stop_proven)."""
    first = answer(verb, raw, fault, ('load_state', 'control_group?', 'invocation_id?', 'main_pid?'))
    if isinstance(first, Fault) or first.load_state != 'loaded':
        return first
    # The Environment is read only for a record's mark: required when the mark alone can prove it ours, read as
    # printed when a recorded InvocationID decides first.
    mark = (('environment' if not record.get('invocation_id') else 'environment?',) if record.get('mark') else ())
    return first.needing((*(('active_state', 'sub_state') if states else ()), 'invocation_id', *mark))


def loaded_answer(raw: dict, fault: 'Fault | None') -> 'Answer | Fault':
    """P1: the answer checked for its LoadState only, for `identity_unrecorded` (the record's side of E1)."""
    return answer('show', raw, fault, ('load_state',))


def ours_to_stop(record: dict, ans: 'Answer') -> bool:
    """DC-LOW24-CLEANUP-3 E1, the one predicate every stop by name of an object with a recorded identity requires (the
    standalone reap's scope, Manifest.cleanup's group units, a registered service): the manager's checked answer
    (P1: an Answer, never a raw one) shows the unit loaded, and either the record's InvocationID is non-empty and the
    one shown, or (a service the guardian proved by its mark) the measurement's mark is in the unit's Environment.
    Nothing else permits a stop: not a descriptor confirmation, not the absence of a fault, not an empty id. Where
    DC-2 D2 also asks a descriptor condition (the standalone reap, a group unit's own read), that condition stays
    beside it."""
    if not isinstance(ans, Answer):
        raise TypeError(f'ours_to_stop takes an Answer, not {type(ans).__name__} (DC-PK1-LIFE P1)')
    if ans.load_state != 'loaded':
        return False
    recorded = record.get('invocation_id')
    if recorded and ans.invocation_id == recorded:
        return True
    return bool(record.get('mark')) and marked(ans.environment, record.get('mark'))


def identity_unrecorded(record: dict, ans: 'Answer | Fault') -> Fault | None:
    """E1: a loaded unit at the name of a record that holds no InvocationID (and no mark) is never stopped by name;
    the object is unproven, with this fault naming the missing identity. `ans` is the answer checked for its LoadState
    (`loaded_answer`): the record's side is decided whatever else the answer lacks. A Fault answer (no LoadState) is
    its own fault (P1) and is entered by the caller."""
    if not isinstance(ans, Answer) or ans.load_state != 'loaded' or record.get('invocation_id') or record.get('mark'):
        return None
    return Fault('not stopped by name', 'recorded identity', None,
                 'missing InvocationID in the record: a loaded unit at its name is never stopped by name')


def caught_manager(step: str, call) -> tuple[dict, Fault | None]:
    """One manager call (`systemctl --user show` or `stop`, made by the zero-argument `call`) for cleanup and reap
    (DC-LOW24-CLEANUP-3 E2), the fault `step` (`unit show`, `unit stop`) when it did not complete: an exec failure
    (OSError), a timeout or another SubprocessError, or an answer without an exit status (the helper's own timeout or
    exec failure). Never raises. A call that ran and exited non-zero is an answer, not a fault."""
    try:
        result = call()
    except OSError as exc:
        fault = Fault(f'{step} failed', step, exc.errno, str(exc))
        return {'exit': None, 'error': fault.render()}, fault
    except subprocess.SubprocessError as exc:
        fault = Fault(f'{step} failed', step, None, f'{type(exc).__name__}: {exc}')
        return {'exit': None, 'error': fault.render()}, fault
    if isinstance(result, dict) and result.get('exit') is None:
        text = result.get('error') or result.get('stderr') or 'no exit status'
        return result, Fault(f'{step} failed', step, result.get('errno'), str(text))
    return result, None


SERVICE_ROW = ('exit', 'load_state', 'active_state', 'sub_state', 'invocation_id', 'control_group', 'main_pid', 'error')
SHOW_ROW = ('exit', 'load_state', 'active_state', 'invocation_id', 'error')  # a unit row's `show`
AFTER_ROW = ('exit', 'load_state', 'active_state', 'sub_state', 'invocation_id', 'error')  # its `show_after_stop`
PENDING = ('activating', 'reloading')  # the ActiveStates of a unit the manager is starting (again)


def unsettled(ans: 'Answer') -> bool:
    """DC-PK1-LIFE M2: the manager showed the unit starting, reloading, stopping or waiting to restart, so a stop job
    that completed does not by itself prove the recorded invocation ended: its answer after the stop decides. P1: an
    Answer that holds ActiveState and SubState."""
    return ans.active_state in (*PENDING, 'deactivating') or ans.sub_state in RESTARTING


def settled_before(before: 'Answer | Fault') -> bool:
    """DC-PK1-LIFE N2, Amendment 1, P1: whether the answer read before a stop is one a blocking stop that exited 0
    proves against: an Answer (exit 0; LoadState, InvocationID, and the ActiveState and SubState `unsettled` reads:
    lead ruling Q-N2), the unit was loaded, and the manager did not show it starting, reloading, stopping or waiting to
    restart. A Fault is never settled."""
    if not isinstance(before, Answer):
        return False
    checked = before.needing(('load_state', 'invocation_id', 'active_state', 'sub_state'))
    return isinstance(checked, Answer) and checked.load_state == 'loaded' and not unsettled(checked)


def ended_after(record: dict, after: 'Answer | Fault', stopped: dict) -> 'Fault | None':
    """N2, P1: whether the manager's checked answer after a stop shows the recorded invocation gone: not-found,
    inactive or failed with no restart pending, or a loaded unit of another invocation (and no mark of ours). None when
    it does; else the Fault: the answer refused or without a field the decision reads (LoadState; ActiveState and
    SubState of a loaded unit; its InvocationID while it is not ended), a LoadState that is neither, or the invocation
    still running."""
    if isinstance(after, Fault):
        return after
    if after.load_state == 'not-found':
        return None
    if after.load_state != 'loaded':  # P1 (PK1-R-314): an answer of another shape, a fault no later answer removes
        return Fault(f'manager show: LoadState {after.load_state!r} after the stop', 'unit show', None,
                     f'LoadState {after.load_state!r} after the stop is neither loaded nor not-found')
    states = after.needing(('active_state', 'sub_state'))
    if isinstance(states, Fault):
        return states
    active, sub = states.active_state, states.sub_state
    if active in ('inactive', 'failed') and sub not in RESTARTING:
        return None
    ids = states.needing(('invocation_id', *(('environment',) if record.get('mark') else ())))
    if isinstance(ids, Fault):
        return ids
    if not (record.get('invocation_id') or record.get('mark')):
        return Fault('stop not proven', 'recorded identity', None, f'the record holds no InvocationID: the {active}/'
                                                                   f'{sub} invocation at its name is not proven another')
    if not ours_to_stop(record, ids):
        return None  # another invocation at the name: ours is gone
    return Fault('stop not proven', 'unit stop', None,
                 f'the recorded invocation is still {active}/{sub} after its stop (exit {stopped.get("exit")})')


class Proven:
    """DC-PK1-LIFE P2: a stop `stop_proven` proved (a module-private token: nothing else makes one). `after` is the
    Answer read after the stop that proved it, or None for a blocking stop that exited 0 after a settled Answer.
    Writing a row stopped and forgetting a group take one (`proven_all`, `Manifest.forget_proven`)."""

    __slots__ = ('record', 'after', 'parts')

    def __init__(self, token, record, after, parts=()):
        if token is not _TOKEN:
            raise TypeError('a Proven is made only by lifecycle.stop_proven')
        self.record, self.after, self.parts = record, after, tuple(parts)

    def __copy__(self):
        raise TypeError('a Proven is not copied')

    def __deepcopy__(self, memo):
        raise TypeError('a Proven is not copied')

    def __reduce_ex__(self, protocol):
        raise TypeError('a Proven is not pickled')




def stop_proven(record: dict, before: 'Answer | Fault', stopped: dict, reread, blocking: bool = True) -> 'Proven | Fault':
    """DC-PK1-LIFE N2, P2, the one decision of a stop by name (cleanup's units and queued services, the teardown's units
    and scopes, the guardian's forget): the Proven, or the Fault. Only a blocking stop that exited 0 after a settled
    `before` Answer (Amendment 1, `settled_before`) proves without another read. Every other stop (refused, timed out,
    queued, of an unsettled invocation, or of an object with no settled Answer before it: a scope, a Fault) is proven
    only by ONE `reread()`'s (answer, fault) after it (`ended_after`). An empty cgroup never proves a stop. `before` is
    an Answer or a Fault, never None (TypeError): there is no shortcut without a settled Answer (R-301)."""
    if not isinstance(before, (Answer, Fault)):
        raise TypeError(f'stop_proven takes an Answer or a Fault before the stop, not {type(before).__name__} (P2)')
    if blocking and stopped.get('exit') == 0 and settled_before(before):
        return Proven(_TOKEN, record, None)
    raw, fault = reread()
    why = ended_after(record, answer('show', raw, fault, ('load_state', 'invocation_id?')), stopped)
    return why if why is not None else Proven(_TOKEN, record, raw)


def proven_all(verdicts, problems) -> 'Proven | None':
    """P2: a group's stops proven: every verdict a Proven (made by stop_proven) and no problem. None otherwise."""
    verdicts = list(verdicts)
    if problems or not all(isinstance(v, Proven) for v in verdicts):
        return None
    return Proven(_TOKEN, None, None, verdicts)


def stat_unparsed(pid: int, exc: Exception) -> OSError:
    """The OSError, without an errno, at the step `process stat`, for a /proc/<pid>/stat that was read but does not
    parse (`exc`: the IndexError or ValueError of start_time; LOW24-R-654). It names no process, so it proves neither
    an end nor another start time: the process is unchecked (E3), as after a read that failed."""
    return at_step(OSError(f'/proc/{pid}/stat does not parse: {type(exc).__name__}: {exc}'), 'process stat')


def pidfd_for(pid: int, start: str) -> int | None:
    """A pidfd of `pid` if it is still the process started at `start` (opened first, identity checked after).

    Three-valued (DC-LOW24-CLEANUP-3 E3): None only when the process is gone (ESRCH at pidfd_open; ENOENT or ESRCH
    at its /proc stat) or the pid names another process (another start time); the pidfd it opened is released. Any
    other OSError is raised with its step, `pidfd open` or `process stat` (the pidfd released first), and so is a stat
    that does not parse (`stat_unparsed`): a process that could not be checked is never a gone one."""
    try:
        fd = os.pidfd_open(pid)
    except ProcessLookupError:
        return None
    except OSError as exc:
        raise at_step(exc, 'pidfd open')
    what = f'pidfd of {pid} not released'
    try:
        now = start_time(pid)
    except (IndexError, ValueError) as exc:
        unparsed = stat_unparsed(pid, exc)  # named before the release, as below
        release(fd, 'pidfd close', what)
        raise unparsed from exc
    except OSError as exc:
        if proc_gone(exc):
            release(fd, 'pidfd close', what)
            return None
        at_step(exc, 'process stat')  # named before the release, so its fault comes first (E4)
        release(fd, 'pidfd close', what)
        raise
    if now != start:
        release(fd, 'pidfd close', what)
        return None
    return fd


def identity_fault(exc: OSError, pid, start, function: str) -> 'Fault':
    """What pidfd_for's OSError `exc` says about the process `pid` started at `start` (DC-LOW24-CLEANUP-3 E3, fix 5c):
    never that it is gone, only that `function` could not check it, at the step pidfd_for named (`pidfd open`,
    `process stat`, `pidfd close`) with its errno."""
    return unhandled(exc, function, f'process {pid} (start {start}) not checked')


class Claim(NamedTuple):
    """DC-PK1-LIFE N1: an identity to verify before a process is held or signalled: its pid, its start time and the
    cgroup it must be in (that path or beneath it)."""
    pid: object
    start: object
    cgroup: object


class Verified(int):
    """N1: a pidfd held for a claim whose start time and cgroup were read after the open and matched (and the
    manager's answer, for a unit's MainPID): the descriptor itself, so a row's `fd` is polled, duplicated and released
    as any descriptor, with its `claim` and `cgroup` (the path read). Only `verify` makes one, and `held_again` the dup
    of one (the same process: a pidfd names a process, never a number); `send` signals nothing else (lead ruling Q-N1).

    DC-PK1-LIFE P7 (PK1-R-317): its constructor takes a module-private token, so no copy, pickle, subclass or direct
    construction makes one (copy, deepcopy and pickling raise TypeError), and `send` checks before every signal that
    the descriptor still names the claim's process (`held_pid`)."""

    def __new__(cls, token, fd: int, claim: Claim, cgroup: str):
        if token is not _TOKEN or cls is not Verified:
            raise TypeError('a Verified is made only by lifecycle.verify and held_again')
        held = super().__new__(cls, fd)
        held.claim, held.cgroup = claim, cgroup
        return held

    def __copy__(self):
        raise TypeError('a Verified is not copied: hold it again (held_again)')

    def __deepcopy__(self, memo):
        raise TypeError('a Verified is not copied: hold it again (held_again)')

    def __reduce_ex__(self, protocol):
        raise TypeError('a Verified is not pickled')

    def __init_subclass__(cls, **kw):
        raise TypeError('a Verified is not subclassed')


def held_again(fd: int) -> int:
    """os.dup of a held pidfd (a group snapshot's copy): a Verified's dup is a Verified of the same claim, any other
    descriptor's a plain one (never signalled: `send`). Raises the dup's OSError."""
    dup = os.dup(fd)
    return Verified(_TOKEN, dup, fd.claim, fd.cgroup) if isinstance(fd, Verified) else dup


def held_pid(fd: int) -> int | None:
    """P7: the pid the pidfd `fd` names now (its /proc/self/fdinfo `Pid:` line; -1 once the process ended), or None
    when the descriptor is not a pidfd. A read that failed is raised with its step, `pidfd fdinfo` (its caught form
    enters it: the process is then neither signalled nor counted ended)."""
    try:
        text = Path(f'/proc/self/fdinfo/{int(fd)}').read_text()
    except OSError as exc:
        raise at_step(exc, 'pidfd fdinfo')
    for line in text.splitlines():
        if line.startswith('Pid:'):
            try:
                return int(line.split(':', 1)[1])
            except ValueError:
                return None
    return None


class Refused(NamedTuple):
    """N1: a claim that was not verified; any pidfd opened for it was released. `outcome`: 'gone' (the process ended,
    or the pid names another start time), 'mismatch' (read, and another cgroup or another answer) or 'unchecked' (a
    read failed, or a value was None, empty or unparsable). `fault` decided it (None when gone); `faults` is every
    fault, in the order it happened (a release that failed after it, too)."""
    outcome: str
    fault: 'Fault | None'
    faults: tuple


PID_BOUND = 2 ** 31 - 1  # a pid_t (pidfd_open's argument): a larger number is never a process (DC-PK1-LIFE P6)


def claim_refusal(claim: Claim) -> str | None:
    """Why `claim` cannot be verified as it stands (a pid that is not a positive int, a start or a cgroup that is not a
    non-empty string), or None."""
    pid, start, cgroup = claim
    if not isinstance(pid, int) or isinstance(pid, bool) or not 1 <= pid <= PID_BOUND:
        return f'field pid: {pid!r} is not a process id'
    if not isinstance(start, str) or not start:
        return f'field start: {start!r} is not a start time'
    if not isinstance(cgroup, str) or not cgroup.startswith('/'):
        return f'field cgroup: {cgroup!r} is not a cgroup path'
    return None


def beneath(path: str, top: str) -> bool:
    """Whether the cgroup `path` is `top` or a path beneath it."""
    return path == top or path.startswith(top.rstrip('/') + '/')


def verify(claim: Claim, what: str, read_cgroup=None, recheck=None) -> 'Verified | Refused':
    """DC-PK1-LIFE N1, the one identity primitive: `claim`'s pidfd held first, then its start time (pidfd_for) and its
    /proc cgroup (`read_cgroup`, proc.process_cgroup by default) read after the open, the cgroup `claim.cgroup` or
    beneath it, then `recheck()` (a unit's MainPID: the manager asked again; it returns why not, or None). Never
    raises for the claim: a claim that is not one, a read that fails, a value that is None, empty or unparsable, or a
    mismatch is Refused, its pidfd released inside the same record (a release that failed is entered after what
    refused it)."""
    with recording() as record:
        why = claim_refusal(claim)
        if why is not None:
            fault = Fault(what, 'identity claim', None, why)
            record.enter(fault)
            return Refused('unchecked', fault, record.ordered())
        pid = claim.pid
        try:
            fd = pidfd_for(pid, claim.start)
        except OSError as exc:
            if getattr(exc, 'cgroup_at', None) is None:  # pidfd_for names its own steps; else it is the open
                at_step(exc, 'pidfd open')
            fault = identity_fault(exc, pid, claim.start, 'verify')._replace(what=what)
            record.enter(fault, exc)
            return Refused('unchecked', fault, record.ordered())
        if fd is None:
            return Refused('gone', None, record.ordered())
        outcome, fault, cg = 'unchecked', None, None
        try:
            cg = (read_cgroup or process_cgroup)(pid)
        except OSError as exc:
            at_step(exc, 'process cgroup')
            fault = Fault(what, 'process cgroup', exc.errno, str(exc))
            record.enter(fault, exc)
        except ValueError as exc:  # P6 (PK1-R-308): a /proc/<pid>/cgroup that does not decode is unchecked, released
            fault = Fault(what, 'process cgroup', None, f'/proc/{pid}/cgroup does not decode: {type(exc).__name__}: {exc}')
            record.enter(fault)
        else:
            if cg is None:
                outcome = 'gone'
            elif not isinstance(cg, str) or not cg.startswith('/'):
                fault = Fault(what, 'process cgroup', None, f'field cgroup: /proc/{pid}/cgroup names {cg!r}, no path')
            elif not beneath(cg, claim.cgroup):
                outcome = 'mismatch'
                fault = Fault(what, 'identity check', None,
                              f'field cgroup: /proc/{pid}/cgroup names {cg!r}, not {claim.cgroup} or beneath it')
            elif recheck is not None:
                again = recheck()
                if again is not None:
                    outcome, fault = 'mismatch', again if isinstance(again, Fault) else \
                        Fault(what, 'identity check', None, str(again))
            if fault is not None:
                record.enter(fault)
        if fault is None and outcome != 'gone':
            return Verified(_TOKEN, fd, claim, cg)
        release(fd, 'pidfd close', f'pidfd of {pid} not released')
        return Refused(outcome, fault, record.ordered())


def reheld(row: dict, function: str) -> dict:
    """A registered process row held again by its pid and start time (Manifest.restore, the wrapper's takeover; E3,
    fix 5c): `fd` its pidfd, or None when it is gone. A process whose identity read failed stays registered UNCHECKED:
    no pidfd (it is never signalled), `unchecked` the fault naming the step and errno, which the cleanup enters in that
    process's ledger under `unchecked_by`, the `function` that could not check it (FIX5C-N4), and never counts as an
    end. A row is checked anew each time (an old `unchecked` is dropped).

    DC-PK1-LIFE N1 (PK1-R-205): a row whose pid or start is not one (None, empty, unparsable) is unchecked by its
    field, never held by a pid and a text made of None; a row that recorded its cgroup (a group unit's MainPID) is
    held only through `verify` (pid, start and cgroup), a cgroup that no longer matches is unchecked too.

    Lead ruling Q-N1b: a process registration and the wrapper's child record the cgroup read after their pidfd, so
    every such row is held by pid, start AND cgroup, a cgroup changed or gone refused. A row that recorded no cgroup (a
    process gone at its registration, the reap's check of the wrapper) is held by pid and start for its end only: a
    plain descriptor, which `send` refuses."""
    row = {k: v for k, v in row.items() if k not in ('unchecked', 'unchecked_by', 'faults')}
    pid, start = row.get('pid'), row.get('start')
    what = f'process {pid} (start {start}) not checked'
    cgroup = row.get('cgroup')
    seen = verify(Claim(pid, start, cgroup if cgroup is not None else '/'), what,
                  read_cgroup=None if cgroup is not None else _no_cgroup_claim)
    if isinstance(seen, Verified):
        return {**row, 'fd': seen if cgroup is not None else int(seen)}
    if seen.outcome == 'gone':
        return {**row, 'fd': None, **({'faults': [fault._asdict() for fault in seen.faults]} if seen.faults else {})}
    first, *later = seen.faults
    return {**row, 'fd': None, 'unchecked': first._asdict(), 'unchecked_by': function,
            **({'faults': [fault._asdict() for fault in later]} if later else {})}


def _no_cgroup_claim(pid: int) -> str:
    """The cgroup read of a row that recorded none (a process gone at its registration, the reap's check of the
    wrapper): its claim is pid and start, so nothing is read, and `reheld` keeps it a plain descriptor (lead ruling
    Q-N1b: never signalled)."""
    return '/'


def ended(pidfd: int) -> bool:
    return bool(select.select([pidfd], [], [], 0)[0])


def caught_ended(pidfd: int, what: str = 'process not checked') -> 'Observation':
    """ended() for cleanup and reap (DC-LOW24-CLEANUP-3 E3): never raises. The outcome is True or False; a readiness
    poll that fails is the fault `pidfd poll` and the outcome None: neither ended nor known to run."""
    try:
        return Observation(ended(pidfd), None, False)
    except OSError as exc:
        fault = Fault(what, 'pidfd poll', exc.errno, str(exc))
        return Observation(None, fault, False, (fault,))


def cgroup_path(path: str) -> str:
    """One spelling of a cgroup path: absolute, without `.`, `..`, trailing or doubled slashes (cgroupfs has no
    symlinks, so the lexical form is the directory the kernel resolves)."""
    return os.path.normpath('/' + path.lstrip('/'))


def cgroup_dir(path: str) -> Path:
    return CGROUP_ROOT / cgroup_path(path).lstrip('/')


def cgroup_form(filename, root: Path | None = None) -> str:
    """One cgroup-path spelling for an error row: '/' plus the path under the cgroup root.

    A walk error's filename is an absolute filesystem path. A read error is already stored as
    '/' + relative_to(root). Both become that spelling. Nothing is resolved: a removed path has
    no directory to resolve, and a path outside root stays a lexical absolute path."""
    root = CGROUP_ROOT if root is None else Path(root)
    if filename in (None, ''):
        return ''
    text = os.fspath(filename)
    root_s = os.fspath(root).rstrip('/')
    if text == root_s:
        return '/'
    prefix = root_s + '/'
    if text.startswith(prefix):
        return '/' + text[len(prefix):]
    if text.startswith('/'):
        return os.path.normpath(text)
    return '/' + text


def cgroup_id(path: str) -> tuple[int, int] | None:
    """(device, inode) of the cgroup directory at `path` (ADR-021): the identity of the object, None when it is gone.
    Any other OSError of the stat is raised, at the step `identity stat` (`caught_cgroup_id` reads it)."""
    try:
        st = os.stat(cgroup_dir(path))
    except FileNotFoundError:
        return None
    except OSError as exc:
        raise at_step(exc, 'identity stat', False)
    return st.st_dev, st.st_ino


def cgroup_ino(path: str) -> int | None:
    ident = cgroup_id(path)
    return ident[1] if ident else None


def same(fd: int, ident) -> bool:
    st = os.fstat(fd)
    return (st.st_dev, st.st_ino) == tuple(ident)


class Fault(NamedTuple):
    """One caught primitive failure (DC-LOW24-CLEANUP-2 D1, D3): what was not done, the step the primitive itself
    names, its errno and its message. No caller names a step: a fault of a primitive that was replaced (a test
    double) has none, and the fault matrices fail on such a fault."""
    what: str
    step: str
    errno: int | None
    text: str

    def render(self) -> str:
        """`step=<step>; errno=<NAME>: <message>`, the parts that are known."""
        code = errno.errorcode.get(self.errno, '') if self.errno is not None else ''
        parts = [part for part in (f'step={self.step}' if self.step else '', f'errno={code}' if code else '') if part]
        return f'{"; ".join(parts)}: {self.text}' if parts else self.text


# P2: what a stop has before it when nothing was asked (a scope, a queued service's readback): it is proven only by
# the answer read after it. A marker, never entered in a ledger.
NOT_ASKED = Fault('no answer before the stop', 'unit show', None, 'proven only by the answer read after the stop')


class Observation(NamedTuple):
    """What one caught primitive call saw (D2): its outcome, its fault or None, and whether the registered dev/inode
    matched under that call's own open descriptor, whatever the outcome (a `removed` read after the match keeps it,
    R-505). `faults` is every fault of the call in the order they happened (E4): `fault` (the one that decided the
    outcome) among them, and a release or a member that failed beside a readable outcome. It is about that call
    only; nothing of it is kept for a later decision."""
    outcome: object
    fault: Fault | None
    confirmed: bool
    faults: tuple = ()

    def recorded(self):
        """The action record of the call: its outcome, or `error: <step, errno, message>`."""
        return self.outcome if self.fault is None else f'error: {self.fault.render()}'


class _At(NamedTuple):
    step: str
    confirmed: bool


_SEQ = itertools.count(1)  # the order faults happened in, across one caught call (E4)


def at_step(exc: OSError, step: str, confirmed: bool = False) -> OSError:
    """Where a raising primitive failed: its step, and whether the registered dev/inode had matched under its own
    descriptor by then. It travels on the OSError the primitive raises (type and errno unchanged); `observed`, in
    the caught form of that same call, turns it into the call's Observation. Callers never read it. The first
    naming also fixes when it happened, so a release in a later `finally` is entered after it (E4)."""
    exc.cgroup_at = _At(step, confirmed)
    if getattr(exc, 'cgroup_seq', None) is None:
        exc.cgroup_seq = next(_SEQ)
    return exc


class FaultRecord:
    """The faults of one caught call, in the order they happened (DC-LOW24-CLEANUP-3 E4): a release that failed or
    a member that could not be signalled is entered when it happens; the OSError the call raised is entered by its
    caught form, at the time `at_step` named it. `confirmed` is set when the registered dev/inode matched under the
    call's own descriptor, whatever the call returned after that."""

    def __init__(self):
        self.items: list[tuple[int, Fault]] = []
        self.confirmed = False

    def enter(self, fault: Fault, exc: BaseException | None = None) -> None:
        seq = getattr(exc, 'cgroup_seq', None) if exc is not None else None
        self.items.append((seq or next(_SEQ), fault))

    def ordered(self) -> tuple:
        return tuple(fault for _seq, fault in sorted(self.items, key=lambda item: item[0]))

    def observation(self, exc: OSError | None, outcome, what: str, confirmed: bool = False) -> 'Observation':
        """The call's Observation: `exc` (what the call raised, or None) entered with its step, then every fault in
        order; confirmed when the primitive said so or the match happened before the end."""
        fault = None
        if exc is not None:
            seen = observed(exc, outcome, what)
            fault, confirmed = seen.fault, seen.confirmed
            self.enter(fault, exc)
        return Observation(outcome, fault, confirmed or self.confirmed, self.ordered())


_RECORDS = threading.local()


@contextlib.contextmanager
def recording():
    """A fault record for one caught call (or one registration) on this thread; the outer one comes back after."""
    outer = getattr(_RECORDS, 'current', None)
    _RECORDS.current = record = FaultRecord()
    try:
        yield record
    finally:
        _RECORDS.current = outer


def _recorder() -> FaultRecord | None:
    return getattr(_RECORDS, 'current', None)


def _matched() -> None:
    """The registered dev/inode matched under the call's own descriptor (the caught form's `confirmed`, R-505)."""
    record = _recorder()
    if record is not None:
        record.confirmed = True


def released(close, step: str, what: str = 'release failed') -> None:
    """One release (DC-LOW24-CLEANUP-3 E4, DC-PK1-LIFE M3): `close()`, an os.close of a descriptor a primitive opened
    or a generator's close (os.fwalk's descriptors, PK1-N1). Linux releases a descriptor whatever close returns, so it
    is never retried. In a caught call or a recording the failure is its own fault (`step`), entered when it happens:
    it never replaces the fault, step or confirmation of the read before it, nor an exception on its way out of a
    finally. Elsewhere it is raised with that step, as an os.close would.

    DC-PK1-LIFE N3: an OSError on its way out of the finally that runs this release happened first: it is given its
    place in the order now, if no primitive named it, so the release's fault is entered after it whoever enters it."""
    pending = sys.exc_info()[1]
    if isinstance(pending, OSError) and getattr(pending, 'cgroup_seq', None) is None:
        pending.cgroup_seq = next(_SEQ)
    try:
        close()
    except OSError as exc:
        record = _recorder()
        if record is None:
            raise at_step(exc, step)
        fault = Fault(what, step, exc.errno, str(exc))
        record.enter(fault)
        return fault
    return None


def release(fd: int, step: str, what: str = 'release failed') -> 'Fault | None':
    """os.close of a descriptor a primitive opened, through `released` (DC-PK1-LIFE N3: the one release primitive of
    a held descriptor; the guard refuses an os.close anywhere else). The fault it entered, or None."""
    return released(lambda: os.close(fd), step, what)


def release_fds(fds, step: str, what: str) -> list:
    """os.close of each descriptor of `fds`, each in its own boundary (DC-PK1-LIFE M3: the guardian's lock
    descriptors and runner pidfd; the caller clears its holder first). Never raises; the faults are returned in order
    for the caller's record. Linux releases a descriptor whatever its close returns: never retried."""
    faults = []
    for fd in fds:
        try:
            os.close(fd)
        except OSError as exc:
            faults.append(Fault(what, step, exc.errno, str(exc)))
    return faults


def chain_faults(exc: BaseException, what: str, step: str) -> list:
    """DC-PK1-LIFE N3 (PK1-R-208): the faults of `exc` and of every exception it interrupted (its context chain), the
    first that happened first: a record write whose fsync failed (EIO) and whose file close then failed (EINTR) is
    both, in that order, never only the close."""
    chain = []
    while exc is not None and exc not in chain:
        chain.append(exc)
        exc = exc.__context__
    return [Fault(what, getattr(getattr(e, 'cgroup_at', None), 'step', '') or step, getattr(e, 'errno', None),
                  f'{type(e).__name__}: {e}') for e in reversed(chain)]


def named(faults) -> str:
    """Faults in the order they happened, as a refusal names them: the first, then each later one."""
    return '; then '.join(f'{fault.what}: {fault.render()}' for fault in faults)


BOUNDARY = (OSError, subprocess.SubprocessError)


def unhandled(exc: BaseException, function: str, what: str) -> Fault:
    """What the per-object fault boundary of `function` enters for an exception that left one object's phase
    (DC-LOW24-CLEANUP-3 E2): the step a primitive named on it, else `unhandled <type> in <function>`, and its errno."""
    at = getattr(exc, 'cgroup_at', None)
    if at is not None and at.step:
        return Fault(what, at.step, getattr(exc, 'errno', None), str(exc))
    return Fault(what, f'unhandled {type(exc).__name__} in {function}', getattr(exc, 'errno', None), str(exc))


def observed(exc: OSError, outcome, what: str) -> Observation:
    """The Observation of the call that raised `exc`, with the step and confirmation its primitive named (`at_step`)."""
    at = getattr(exc, 'cgroup_at', None) or _At('', False)
    return Observation(outcome, Fault(what, at.step, exc.errno, str(exc)), at.confirmed)


class _Failed(str):
    """The `error: step=...; errno=...: ...` text of cgroup_kill, which never raises (C1). Like `at_step` on a raised
    OSError it carries that call's Observation and its OSError, for caught_cgroup_kill only."""
    observation: Observation
    exc: OSError


class Ledger:
    """One registered object's append-only fault ledger (DC-LOW24-CLEANUP-2 D1). Each caught primitive failure is
    added where it happened, with its phase, in order; only a repeat of the same (phase, step, errno, subject) is
    left out, the first kept (DC-LOW24-CLEANUP-3 E4). Nothing is overwritten, and nothing is left out because a
    later read may report it. A ledger with any entry fails the proof."""

    def __init__(self):
        self.entries: list[tuple[str, Fault]] = []
        self.seqs: list[int] = []  # DC-PK1-LIFE P5: each entry's number in the one sequence (_SEQ) it happened at

    def add(self, phase: str, fault: Fault | None, seq: int | None = None) -> None:
        """The dedup key is (phase, step, errno, subject): two members with one errno are two entries (E4, R-551)."""
        if fault is None:
            return
        if any((p, f.step, f.errno, f.what) == (phase, fault.step, fault.errno, fault.what) for p, f in self.entries):
            return
        self.entries.append((phase, fault))
        self.seqs.append(seq or next(_SEQ))

    def note(self, phase: str, seen: Observation | None) -> Observation | None:
        """Every fault of one caught call, in the order it happened (E4)."""
        if seen is not None:
            for fault in seen.faults or ((seen.fault,) if seen.fault is not None else ()):
                self.add(phase, fault)
        return seen

    def guarded(self, phase: str, work, function: str, what: str = 'step did not complete'):
        """DC-LOW24-CLEANUP-3 E2 and DC-PK1-LIFE M3, the one boundary of an object's step: `work` runs inside its own
        recording, so a release that fails inside it is entered when it happens (`release`, N3) and never raised over
        the step's own fault. An OSError or SubprocessError that left the step is entered at the time its primitive
        named it (else as `unhandled <type> in <function>`). Every fault goes to this ledger in the order it happened,
        the first error first, whether the step completed or not. Returns work's result, None when it raised."""
        with recording() as record:
            try:
                return work()
            except BOUNDARY as exc:
                record.enter(unhandled(exc, function, what), exc)
                return None
            finally:
                for seq, fault in sorted(record.items, key=lambda item: item[0]):
                    self.add(phase, fault, seq)

    def lines(self, label: str) -> list[str]:
        """One problem line per entry, in order, each naming its phase, step and errno."""
        return [f'{label} {phase}: {fault.what}: {fault.render()}' for phase, fault in self.entries]

    @staticmethod
    def in_sequence(labelled) -> list[str]:
        """DC-PK1-LIFE P5 (PK1-R-312): the lines of every (label, ledger) of one entry point in the one sequence they
        happened in, whatever object each belongs to (a service's show EIO before a process's signal EACCES)."""
        rows = [(seq, f'{label} {phase}: {fault.what}: {fault.render()}') for label, ledger in labelled
                for seq, (phase, fault) in zip(ledger.seqs, ledger.entries)]
        return [line for _seq, line in sorted(rows, key=lambda row: row[0])]

    def __bool__(self) -> bool:
        return bool(self.entries)


# DC-PK1-LIFE P4 (PK1-R-303..PK1-R-313): the errors a stage's boundary enters and goes on after (M4: stages stay
# independent). A programming error (TypeError, AnswerMisuse) is not a stage's fault: it leaves the entry point.
STAGE_ERRORS = (OSError, subprocess.SubprocessError, ValueError, IndexError, KeyError, RuntimeError)


class _Hold(NamedTuple):
    resource: object
    release: object   # release(resource): None, a Fault, a list of Faults, or it raises
    what: str
    step: str


class HoldMisuse(Exception):
    """DC-PK1-LIFE P9 (PK1-R-400): a handler hold given to Exit.let_go or Exit.transfer. A programming error, raised,
    never entered as a fault: not a STAGE_ERRORS error, so no step or exit boundary swallows it."""


class _HandlerHold(NamedTuple):
    """DC-PK1-LIFE P9 (PK1-R-400): a signal handler's hold, a kind of its own. Its only restore is its Exit's
    unwinding, after the terminal record; let_go and transfer refuse it (HoldMisuse)."""
    sig: signal.Signals
    restore: object   # restore(): the disposition before the handler, back
    what: str
    taken: object = None  # P13: taken() reads the entry point's handler state (the signals its handlers took)
    old: object = None  # P14: the disposition before the handler (SIG_IGN or a handler goes back after the lift)


# DC-PK1-LIFE Amendment 5 P11 (PK1-R-500): how often a delivery during the terminal record's write makes the Exit write
# it again. A signal still pending after the last of them takes SIG_DFL at the lift (its default action; P14: whatever
# the disposition restored), so a stream of signals cannot hold the exit open and none is lost.
TERMINAL_REWRITES = 8


def _after_lift(old) -> bool:
    """DC-PK1-LIFE Amendment 8 P14 (PK1-F6B-Q1): whether a handler hold's disposition before the handler goes back only
    after the mask is lifted: SIG_IGN (setting it discards a pending signal, blocked or not: POSIX sigaction, measured
    in fix6c/semantics.log) and a handler of the caller's own (it would run, at the lift, for a signal delivered during
    the hold). Until then the held signal's disposition is SIG_DFL. SIG_DFL itself, and a disposition Python did not
    install (None), are restored under the mask as before."""
    return old is signal.SIG_IGN or callable(old)


class NotWritten(int):
    """DC-PK1-LIFE Amendment 6 P12 (PK1-R-600): the rc of a terminal writer that caught its own record's write failure
    (and said it), typed so its Exit knows the record was NOT written: an rc like any other int to every caller, but
    the Exit never takes a signal it let in as recorded by it. A writer that does not catch raises instead.
    DC-PK1-LIFE Amendment 7 P13 (PK1-F6-BODY): it names the signals its writer had to record (`signals`, read from the
    entry point's handler state: which state, each writer says), and its Exit owes them with the let-in ones."""

    def __new__(cls, rc, signals=()):
        self = super().__new__(cls, rc)
        self.signals = frozenset(signal.Signals(sig) for sig in signals)
        return self


class Exit:
    """DC-PK1-LIFE P4, P5: the ONE exit object of an entry point (the wrapper's entry and Wrap.run, --reap/reap(),
    prepare_wrap's entry, the phase runner, Guardian.handle with its teardown thread start, Manifest.register,
    cleanup and reap_pass); its `with Exit(...)` is the entry point's first statement.

    - P5, one sequence: `enter` stamps each fault with this entry point's monotonic sequence number when it is entered;
      `problems()` is that order, whatever object a fault belongs to.
    - `hold(resource, release, what)` registers the release the moment the acquisition returned; `handler(sig, fn)`
      installs a signal handler and registers its restore; `transfer(start, *resources)` hands holdings to another
      owner (a thread) only after `start()` returned; `let_go(resource)` releases one now.
    - P9 (PK1-R-400): a handler hold is its own kind. let_go and transfer refuse it (HoldMisuse, raised, never entered):
      the only restore of a handler is the unwinding, after the terminal record, so a signal before the record is
      always the entry point's own, never the default action ending the process before it.
    - Unwinding runs every registered release in reverse order, each in its own boundary: an error is entered and the
      unwinding goes on (no release stops a later one, R-307). The handlers are restored after the terminal record.
    - P11 (PK1-R-500): no delivered signal is lost. With handlers held, every write of the terminal record runs with
      their signals blocked in this (the main) thread, so a delivery during a write waits in the kernel's pending set
      instead of changing, behind the write's back, the state the write already read. After each write the pending
      set is the re-check: a held signal pending there is let in (its handler runs, the mask lifted and set again)
      and the record written again, at most TERMINAL_REWRITES times. The handlers are restored under the mask and the
      mask lifted only after the restore: a signal that came after the last check takes SIG_DFL at the lift (its
      default action; P14: whatever the disposition restored), never a handler whose record is already written. So a
      signal delivered before the lift is either in the record or ends the process. The terminal writers are
      re-runnable (each replaces its record).
    - P12 (PK1-R-600): a let-in signal is discharged only by a durable record that carries it. The held signals pending
      at each let-in are read under the mask before it is lifted and owed from then on. A rewrite that LANDED (its
      writer returned, not a NotWritten) reads every handler's state anew, so it carries every signal let in before it
      and discharges them; one that did not (the writer raised, or returned NotWritten: it caught its own write
      failure) leaves them owed. A held handler that raised during the let-in is caught under the re-set mask and
      entered as a fault; its let-in signals stay owed whatever lands after it.
    - P13 (PK1-F6-BODY, PK1-F6-IGN; it subsumes P12's let-in text): every signal a held handler took between its
      install and its restore is discharged only by a LANDED terminal record that carries it. A terminal write that
      did not land owes the signals its writer had to record, with the let-in ones: a NotWritten names them (its
      `signals`); a writer that raised is taken to have had to record every signal its entry point's handler state
      shows, which the Exit reads through the `taken` reader each `handler(sig, fn, taken)` registers beside its hold
      (the handler `fn` itself is installed, never wrapped: P9). Every owed signal is raised again to this thread after
      the handlers' restore, still under the mask, with SIG_DFL as its disposition for that re-raise whatever the
      disposition before the hold (a caller's SIG_IGN, as under nohup, never swallows a signal the entry point's own
      handler took): lifting the mask then ends the process by it (P11's default action). 'A landed terminal record
      that carries it' (Amendment 8, Q2) means the record shows the run cancelled: one cancelled_by naming one of the
      taken signals, the result FAIL and rc >= 1. The record keeps one cancelled_by: two different signals taken make
      one cancellation, recorded by the signal its writer names (the phase record the last, wrapper.json the first).
    - P14 (PK1-F6B-Q1): no signal delivered during the hold is discarded by a restored SIG_IGN. The hold lasts until the
      mask is lifted: a held signal still pending after the restore (it came after the record's last check) is owed
      like P13's and takes SIG_DFL for its delivery at the lift, whatever the disposition restored. Setting SIG_IGN
      discards a pending signal at once (blocked or not), so a hold whose disposition before the handler is SIG_IGN,
      or a handler of the caller's own, ends under the mask with SIG_DFL and gets that disposition back only after
      the lift (`_after_lift`): a held signal delivered before it is put back (pending at the lift, or with the mask
      lifted) ends the process by SIG_DFL; one after it is the caller's. A hold whose old disposition is SIG_DFL is
      restored under the mask as before, and a held signal pending after the restores is owed (P13's SIG_DFL and
      re-raise).
    - `terminal(write)` registers the terminal record FIRST (before any hold): it is written LAST on every exit,
      `write(exit)` given this exit (its problems, its rc); one that cannot be written is said with its reason and
      the rc is 1 (N4).
    - `step(phase, work)` runs one stage in its own boundary (M4): its error is entered and the entry point goes on.
    An exception that leaves the body (a STAGE_ERRORS one) is entered as the entry point's fault, the unwinding and the
    terminal record still run, and it does not escape (rc 1) unless `reraise` (the Manifest entries, whose callers have
    their own boundary). A programming error is never swallowed: it leaves after the unwinding."""

    def __init__(self, entry: str, say=None, reraise: bool = False):
        self.entry, self.say, self.reraise = entry, say, reraise
        self._seq = itertools.count(1)
        self.entries: list[tuple[int, str, Fault]] = []
        self.holds: list[_Hold] = []
        self.handlers: list[_HandlerHold] = []  # P9: their own kind, restored only after the terminal record
        self._terminal = None
        self.rc = None
        self.written = None  # what the terminal record's write returned
        self.unlanded = frozenset()  # P13: the signals the last terminal write that did not land had to record
        self.escaped: BaseException | None = None

    def __enter__(self) -> 'Exit':
        return self

    # -- P5: the ledger, one sequence -------------------------------------------------------------------------------
    def enter(self, phase: str, fault: 'Fault | None') -> 'Fault | None':
        if fault is not None:
            self.entries.append((next(self._seq), phase, fault))
        return fault

    def enter_all(self, phase: str, faults) -> list:
        for fault in faults or ():
            self.enter(phase, fault)
        return list(faults or ())

    def enter_exc(self, phase: str, exc: BaseException, what: str) -> list:
        """Every fault of `exc` and of what it interrupted, the first first (chain_faults)."""
        return self.enter_all(phase, chain_faults(exc, what, f'unhandled {type(exc).__name__} in {self.entry}'))

    def faults(self) -> list:
        return [fault for _seq, _phase, fault in sorted(self.entries, key=lambda e: e[0])]

    def problems(self) -> list[str]:
        return [f'{phase}: {fault.what}: {fault.render()}' for _seq, phase, fault in sorted(self.entries,
                                                                                            key=lambda e: e[0])]

    def step(self, phase: str, work, what: str = 'step did not complete'):
        """One stage in its own boundary (M4): work's STAGE_ERRORS error is entered (its chain, the first first), then
        every release that failed inside it (recorded); work's result, or None when it raised."""
        with recording() as record:
            try:
                return work()
            except STAGE_ERRORS as exc:
                self.enter_exc(phase, exc, what)
                return None
            finally:
                self.enter_all(phase, record.ordered())

    # -- P4: holdings ------------------------------------------------------------------------------------------------
    def terminal(self, write) -> None:
        if self.holds or self.handlers or self._terminal is not None:  # PK1-R-550: a handler hold is a hold too
            raise TypeError('the terminal record is registered first, once (DC-PK1-LIFE P4)')
        self._terminal = write

    def hold(self, resource, release, what: str, step: str = 'release'):
        """`release(resource)` registered now, the moment the acquisition returned `resource` (returned)."""
        self.holds.append(_Hold(resource, release, what, step))
        return resource

    def handler(self, sig, fn, taken=None) -> None:
        """`fn` installed for `sig` (itself, never wrapped: P9), its restore registered at once as a handler hold (P9:
        its own kind). P13: `taken()` reads the entry point's handler state, the signals its handlers took that its
        terminal record has to carry (an iterable of signal numbers); the Exit owes them when its terminal writer
        raised. Every product entry point names it (the guard's rule)."""
        sig = signal.Signals(sig)
        old = signal.signal(sig, fn)
        self.handlers.append(_HandlerHold(sig, lambda s=sig, old=old: signal.signal(s, old),
                                          f'the handler of {sig.name} not restored', taken, old))

    def _taken(self) -> frozenset:
        """P13: every signal the entry point's handler state shows, read through each hold's `taken` reader (each
        reader once): what a terminal writer that raised had to record."""
        readers = []
        for hold in self.handlers:
            if hold.taken is not None and not any(hold.taken is seen for seen in readers):
                readers.append(hold.taken)
        return frozenset(signal.Signals(sig) for read in readers for sig in read())

    def _refuse_handler(self, resource, verb: str) -> None:
        """P9 (PK1-R-400): a handler hold (its signal, its number when no other hold is that object, or the hold
        itself) is never let go or transferred: HoldMisuse, raised before anything is released or started."""
        if isinstance(resource, (signal.Signals, _HandlerHold)) or (
                type(resource) is int and not any(hold.resource is resource for hold in self.holds)
                and any(resource == held.sig for held in self.handlers)):
            raise HoldMisuse(f'{self.entry}: {verb} of a signal handler hold ({resource!r}); a handler is restored only '
                             'by the unwinding, after the terminal record (DC-PK1-LIFE P9)')

    def _take(self, resource) -> '_Hold | None':
        for i in range(len(self.holds) - 1, -1, -1):
            if self.holds[i].resource is resource:
                return self.holds.pop(i)
        return None

    def let_go(self, resource) -> list:
        """The release of `resource` now, in its own boundary (its hold removed first); the faults entered. A handler
        hold is refused (P9: HoldMisuse)."""
        self._refuse_handler(resource, 'let_go')
        hold = self._take(resource)
        return self._release(hold) if hold is not None else []

    def transfer(self, start, *resources):
        """`start()` (a thread's start) inside this boundary; only once it returned are `resources` another owner's
        (their holds removed, not released). Should it raise, they are still this exit's, released by the unwinding.
        A handler hold among them is refused before `start()` is called (P9: HoldMisuse)."""
        for resource in resources:
            self._refuse_handler(resource, 'transfer')
        result = start()
        for resource in resources:
            self._take(resource)
        return result

    def _release(self, hold: '_Hold') -> list:
        with recording() as record:
            try:
                got = hold.release(hold.resource)
            except Exception as exc:  # noqa: BLE001 -- an error is entered and the unwinding goes on (R-307)
                got = chain_faults(exc, hold.what, getattr(getattr(exc, 'cgroup_at', None), 'step', '') or hold.step)
        faults = list(record.ordered())
        for f in [got] if isinstance(got, Fault) else got if isinstance(got, list) else []:
            if isinstance(f, Fault) and not any(f is seen for seen in faults):  # a primitive returns what it entered
                faults.append(f)
        return self.enter_all('release', faults)

    def __exit__(self, exc_type, exc, tb) -> bool:
        swallow = False
        if exc is not None and isinstance(exc, STAGE_ERRORS):
            self.escaped = exc
            self.enter_exc('exit', exc, f'{self.entry} did not complete')
            swallow = not self.reraise
            if self.rc is None or self.rc == 0:
                self.rc = 1
        # P4, M6: every holding released in reverse order, each in its own boundary; the signal handlers are restored
        # only after the terminal record (below), so a signal during its write is still the entry point's own (queued,
        # never the default action ending the process before its record).
        while self.holds:
            self._release(self.holds.pop())
        self._finish()
        return swallow

    def _finish(self) -> None:
        """P11 (PK1-R-500): the terminal record, re-checked against every delivery of a held signal, then the handlers
        restored under the mask, which is lifted last. The mask is read before it is changed, so whatever raises (a
        handler of a signal not held) the finally puts it back as it was. P12 (PK1-R-600), P13: `owed` is every signal
        a held handler took that no landed write carries yet: the let-in ones and those a write that did not land had
        to record (`unlanded`); `spoiled`: let in while a handler raised, never discharged. After the restore and
        before the lift each owed signal is given SIG_DFL and raised again, so the lift ends the process by it.
        P14 (PK1-F6B-Q1): a hold whose old disposition is SIG_IGN or the caller's own handler ends under the mask with
        SIG_DFL (`later`) and its disposition goes back only after the lift; a held signal pending after the restores
        is owed; a hold whose restore raised (said, rc 1) ends with SIG_DFL too (`unrestored`: P11, never the entry
        point's handler past its record). So every held signal delivered before the lift (and before its SIG_IGN is
        back) takes SIG_DFL."""
        holding = frozenset(hold.sig for hold in self.handlers)
        held, mask, owed, spoiled = set(holding), None, set(), set()
        try:
            if held:
                mask = signal.pthread_sigmask(signal.SIG_BLOCK, ())
                held -= mask  # one the caller blocks stays the caller's: never let in here
                signal.pthread_sigmask(signal.SIG_BLOCK, held)
            if not self._write_terminal():
                owed |= self.unlanded  # P13: taken before the mask (in the body), not carried by a landed record
            for _again in range(TERMINAL_REWRITES if held else 0):
                let_in = held & signal.sigpending()  # the re-check, read under the mask before it is lifted (P12)
                if not let_in:  # no delivery since the mask was set
                    break
                owed |= let_in
                try:
                    try:
                        signal.pthread_sigmask(signal.SIG_SETMASK, mask)  # the pending delivery reaches its handler here
                    finally:
                        signal.pthread_sigmask(signal.SIG_BLOCK, held)  # set again first, even when a handler raised
                except Exception as raised:  # noqa: BLE001 -- P12: caught under the re-set mask, entered; still owed
                    self.enter_exc('signal handler', raised, 'a held signal handler raised')
                    spoiled |= let_in
                if self._write_terminal():  # P12: landed, it carries every signal let in before it
                    owed = set(spoiled)
                else:
                    owed |= self.unlanded  # P13: what the rewrite that did not land had to record
        finally:
            later = []  # P14: the holds whose old disposition (SIG_IGN, the caller's handler) goes back after the lift
            unrestored = set()  # P11, P14: a hold whose restore raised still ends with SIG_DFL, never its handler left
            try:
                try:
                    while self.handlers:  # P9: the only restore of a handler hold, still under the mask (P11)
                        hold = self.handlers.pop()
                        try:
                            if _after_lift(hold.old):
                                signal.signal(hold.sig, signal.SIG_DFL)  # P14: never a SIG_IGN under the mask
                                later.append(hold)
                            else:
                                hold.restore()
                        except Exception as failed:  # noqa: BLE001 -- after the record: said, each restore still runs
                            self._unrestored(hold, failed)
                            unrestored.add(hold.sig)
                finally:
                    if mask is not None:  # P11: lifted only after the restore; a pending held signal takes SIG_DFL
                        try:
                            owed |= held & signal.sigpending()  # P14: delivered after the last check, still pending
                            for sig in sorted((owed & holding) | unrestored):  # P12: under the mask, after the restore
                                signal.signal(sig, signal.SIG_DFL)  # P13: the re-raise's, not a restored SIG_IGN
                                if sig in owed:
                                    signal.raise_signal(sig)
                        finally:
                            signal.pthread_sigmask(signal.SIG_SETMASK, mask)
            finally:
                for hold in later:  # P14: the old disposition back after the lift (an owed one keeps SIG_DFL: P13)
                    if hold.sig not in owed:
                        try:
                            hold.restore()
                        except Exception as failed:  # noqa: BLE001 -- after the record: said, each restore still runs
                            self._unrestored(hold, failed)

    def _unrestored(self, hold: '_HandlerHold', failed: Exception) -> None:
        if self.say is not None:
            self.say(f'FAIL: {self.entry}: {hold.what}: {type(failed).__name__}: {failed}')
        self.rc = self.rc or 1

    def _write_terminal(self) -> bool:
        """The terminal record written once; whether it LANDED (P12): its writer returned, and not a NotWritten (a
        record it caught its own write failure for). A writer that raised is said with its reason, rc 1 (N4); a
        NotWritten's rc is the exit's. No terminal registered: nothing landed. P13: `unlanded` is what a write that
        did not land had to record: a NotWritten's `signals`; for a writer that raised, every signal the entry
        point's handler state shows (`_taken`)."""
        self.unlanded = frozenset()
        if self._terminal is None:
            return False
        try:
            got = self._terminal(self)
        except Exception as failed:  # noqa: BLE001 -- N4: said with its reason, rc 1
            why = named(chain_faults(failed, 'the terminal record not written', 'record write'))
            if self.say is not None:
                self.say(f'FAIL: {self.entry}: {why}' + (f'; the faults before it: {self.problems()}'
                                                          if self.entries else ''))
            self.rc = self.rc or 1
            self.unlanded = self._taken()
            return False
        self.written = got
        if isinstance(got, int):
            self.rc = got
        if isinstance(got, NotWritten):
            self.unlanded = got.signals
            return False
        return True


def populated(path: str) -> bool | None:
    """populated from cgroup.events; None when the cgroup is gone."""
    try:
        for line in (cgroup_dir(path) / 'cgroup.events').read_text().splitlines():
            if line.startswith('populated '):
                return line.split()[1] == '1'
    except FileNotFoundError:
        return None
    except OSError as exc:
        if exc.errno == errno.ENODEV:  # removed after the open (FLK-19)
            return None
        raise
    return None


def cgroup_state(path: str, ident: tuple[int, int]) -> str:
    """removed (no cgroup at the path), replaced (another inode: the registered one was deleted), empty or populated;
    read beneath a descriptor of the directory whose inode was checked, so the answer is about the registered object.

    PROCS_GONE (ENOENT, ENODEV) at any step is removed: cgroupfs returns ENODEV from the open of a dead node as well as
    from a read after the cgroup went away. Any other OSError is raised with its step (`at_step`): `directory open` and
    `identity check` before the dev/inode matched, `cgroup.events open`, `cgroup.events read` and `cgroup.events content`
    (no newline at its end, or not exactly one `populated` line of 0 or 1) after it. A release
    that fails in a caught call is its own fault (`directory close`, `cgroup.events close`) and the state read stands
    (E4)."""
    try:
        dfd = os.open(cgroup_dir(path), os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    except OSError as exc:
        if procs_gone(exc):
            return 'removed'
        raise at_step(exc, 'directory open', False)
    try:
        return _state_beneath(dfd, ident)
    finally:
        release(dfd, 'directory close')  # N3: entered after the read it ends, never in its place


def _state_beneath(dfd: int, ident: tuple[int, int]) -> str:
    """cgroup_state beneath the directory descriptor `dfd`: its dev/inode checked, then cgroup.events read."""
    try:
        matched = same(dfd, ident)
    except OSError as exc:
        if procs_gone(exc):
            return 'removed'
        raise at_step(exc, 'identity check', False)
    if not matched:
        return 'replaced'
    _matched()
    try:
        text = _read_beneath(dfd, 'cgroup.events', 4096)
    except UnicodeDecodeError:
        text = ''               # not understood, below
    if text is None:
        return 'removed'
    said = [line for line in text.split('\n') if line.startswith('populated')]
    if not text.endswith('\n') or said not in (['populated 0'], ['populated 1']):
        raise at_step(OSError(errno.EBADMSG, 'not understood'), 'cgroup.events content', True)
    return 'populated' if said == ['populated 1'] else 'empty'


def _read_beneath(dfd: int, name: str, size: int) -> str | None:
    """`name` (cgroup.events, cgroup.procs) read once beneath a directory descriptor whose dev/inode matched; None when
    PROCS_GONE at its open or its read (cgroupfs: the cgroup was removed after the open, FLK-19). Any other OSError is
    raised with its step (`<name> open`, `<name> read`). A release that fails in a caught call is its own fault
    (`<name> close`) and the text read stands (E4)."""
    try:
        fd = os.open(name, os.O_RDONLY | os.O_CLOEXEC, dir_fd=dfd)
    except OSError as exc:
        if procs_gone(exc):
            return None
        raise at_step(exc, f'{name} open', True)
    try:
        try:
            return os.read(fd, size).decode()
        except OSError as exc:
            if not procs_gone(exc):
                raise at_step(exc, f'{name} read', True)
        return None
    finally:
        release(fd, f'{name} close')


def caught_cgroup_state(path: str, ident: tuple[int, int]) -> Observation:
    """cgroup_state for cleanup and reap (D2, D3): never raises. A non-GONE OSError is the outcome 'unreadable' with
    the fault its step named; `confirmed` is whether this call matched the dev/inode under its own descriptor,
    whatever its outcome (R-505); a release that failed is its own fault after the read's (E4, R-506)."""
    with recording() as record:
        try:
            outcome = cgroup_state(path, ident)
        except OSError as exc:
            return record.observation(exc, 'unreadable', 'cgroup state unreadable')
        return record.observation(None, outcome, 'cgroup state unreadable', outcome in ('populated', 'empty'))


def _kill_failed(exc: OSError, step: str, confirmed: bool) -> str:
    seen = observed(at_step(exc, step, confirmed), 'error', 'cgroup.kill failed')
    text = _Failed(seen.recorded())
    text.observation, text.exc = seen, exc
    return text


def cgroup_kill(path: str, ident: tuple[int, int]) -> str:
    """cgroup.kill of the registered cgroup only: written beneath a descriptor of the directory whose inode matched.

    PROCS_GONE (ENOENT, ENODEV) at any step is `removed`. Any other OSError is `error: step=...; errno=...: ...`,
    never raised: a directory that cannot be opened is not `removed` and is not ours to kill (DC-LOW24-CLEANUP C1). A
    release that fails in a caught call is its own fault (`directory close`, `cgroup.kill close`) and the result
    stands (E4); elsewhere it is raised, as os.close would."""
    try:
        dfd = os.open(cgroup_dir(path), os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    except OSError as exc:
        if procs_gone(exc):
            return 'removed'
        return _kill_failed(exc, 'directory open', False)
    try:
        return _kill_beneath(dfd, ident)
    finally:
        release(dfd, 'directory close')


def _kill_beneath(dfd: int, ident: tuple[int, int]) -> str:
    """cgroup_kill beneath the directory descriptor `dfd`: its dev/inode checked, then cgroup.kill written."""
    try:
        matched = same(dfd, ident)
    except OSError as exc:
        if procs_gone(exc):
            return 'removed'
        return _kill_failed(exc, 'identity check', False)
    if not matched:
        return 'replaced'
    _matched()
    try:
        fd = os.open('cgroup.kill', os.O_WRONLY | os.O_CLOEXEC, dir_fd=dfd)
    except OSError as exc:
        if procs_gone(exc):
            return 'removed'
        return _kill_failed(exc, 'cgroup.kill open', True)
    try:
        try:
            os.write(fd, b'1')
            return 'killed'
        except OSError as exc:
            return 'removed' if procs_gone(exc) else _kill_failed(exc, 'kill write', True)
    finally:
        release(fd, 'cgroup.kill close')


def caught_cgroup_kill(path: str, ident: tuple[int, int]) -> Observation:
    """cgroup_kill for cleanup and reap: never raises. 'killed' is confirmed (written beneath the matched inode), and
    so is a `removed` after the match (R-505); a release that failed is its own fault (E4)."""
    with recording() as record:
        try:
            result = cgroup_kill(path, ident)
        except OSError as exc:  # a replaced primitive that raises
            return record.observation(exc, 'error', 'cgroup.kill failed')
        if getattr(result, 'exc', None) is not None:
            return record.observation(result.exc, 'error', 'cgroup.kill failed')
        if isinstance(result, str) and result.startswith('error:'):  # a replaced primitive's error text: no step
            fault = Fault('cgroup.kill failed', '', None, result[len('error:'):].strip())
            record.enter(fault)
            return Observation('error', fault, False, record.ordered())
        return record.observation(None, result, 'cgroup.kill failed', result == 'killed')


# ENOENT: the path was already gone at open. ENODEV: cgroupfs returns this from os.read of a cgroup.procs whose
# cgroup was removed after the open (FLK-19, FLAKE-64), and from open of a dead kernfs node. Either one means that
# cgroup was removed and was empty, so no member is missed. One set for every reader in this package.
PROCS_GONE = (errno.ENOENT, errno.ENODEV)


def procs_gone(exc: BaseException) -> bool:
    """True only for that removed-cgroup case. Any other OSError is a member list that was not read."""
    return isinstance(exc, OSError) and exc.errno in PROCS_GONE


# /proc stat and status, for the envelope and setup member loops only. ENOENT or ESRCH means the process ended
# between the member list and the read. ESRCH is not a cgroup-gone errno and is not in PROCS_GONE.
PROC_GONE = (errno.ENOENT, errno.ESRCH)


def proc_gone(exc: BaseException) -> bool:
    """True when /proc says the process is gone. Any other OSError on that read is not a silent skip."""
    return isinstance(exc, OSError) and exc.errno in PROC_GONE


def _procs_walk_error(exc: OSError) -> None:
    """os.walk / os.fwalk onerror. A removed cgroup is skipped. Any other error aborts the walk (`subtree walk`)."""
    if not procs_gone(exc):
        raise at_step(exc, 'subtree walk', False)


class _ProcsFile(PosixPath):
    """A cgroup.procs path whose open names its own step (DC-LOW24-CLEANUP-3 E4, R-508): read_text opens through
    `open`, so an open that fails is `cgroup.procs open` and a read that fails is `cgroup.procs read`."""

    def open(self, *args, **kwargs):
        try:
            return super().open(*args, **kwargs)
        except OSError as exc:
            if not procs_gone(exc):
                at_step(exc, 'cgroup.procs open', False)
            raise


def read_cgroup_procs(path: Path) -> list[int]:
    """The pids in one cgroup.procs. ENOENT or ENODEV means that cgroup was removed and was empty.
    Any other OSError is raised with its step (`cgroup.procs open` or `cgroup.procs read`): an unreadable member list
    is not an empty one."""
    try:
        text = _ProcsFile(path).read_text()
    except OSError as exc:
        if procs_gone(exc):
            return []
        if getattr(exc, 'cgroup_at', None) is None:
            at_step(exc, 'cgroup.procs read', False)
        raise
    return [int(x) for x in text.split()]


def walk_cgroup_procs(top: Path):
    """(directory, pids) for every cgroup under `top`. A removed cgroup is skipped. Any other walk or read error is
    raised, so an unlistable child is not an empty subtree."""
    for dirpath, _dirs, files in os.walk(top, onerror=_procs_walk_error):
        if 'cgroup.procs' not in files:
            continue
        yield dirpath, read_cgroup_procs(Path(dirpath) / 'cgroup.procs')


def caught_cgroup_id(path: str) -> Observation:
    """cgroup_id for the reap scan (D3): the outcome is the (dev, ino) at the path, or None when it is gone (PROCS_GONE
    included); a failed stat is the fault `identity stat`. Never confirmed: a path stat is not a descriptor."""
    try:
        return Observation(cgroup_id(path), None, False)
    except OSError as exc:
        if procs_gone(exc):
            return Observation(None, None, False)
        return observed(exc, None, 'cgroup identity unreadable')


def caught_walk_cgroup_procs(top: Path) -> Observation:
    """walk_cgroup_procs for the reap scan (D3): the outcome is every pid read before a fault, the fault its step
    (`subtree walk`, `cgroup.procs read`). Never raises; never confirmed (a path walk)."""
    pids: list[int] = []
    try:
        for _dirpath, found in walk_cgroup_procs(top):
            pids += found
    except OSError as exc:
        return observed(exc, pids, 'cgroup members unreadable')
    return Observation(pids, None, False)


def _member_failed(exc: OSError, step: str, what: str) -> None:
    """One member of cgroup_signal that could not be checked or signalled (DC-LOW24-CLEANUP-3 E3): it is neither
    signalled nor counted ended. In a caught call it is that member's own fault, entered in the call's record when it
    happens, and the walk goes on with the next member; elsewhere it is raised with its step, as before."""
    at = getattr(exc, 'cgroup_at', None)
    at_step(exc, at.step if at is not None and at.step else step, True)
    record = _recorder()
    if record is None:
        raise exc
    record.enter(Fault(what, exc.cgroup_at.step, exc.errno, str(exc)), exc)


def _signal_member(pid: int, path: str, ident, sig, out: dict) -> None:
    """`sig` to one member of cgroup_signal through a pidfd `verify` held for it (DC-PK1-LIFE N1, lead ruling Q-N1):
    its claim is the start time read first and the subtree `path`, both read again after the open. GONE is ENOENT or
    ESRCH at that first read, ESRCH at pidfd_open or at the signal (or a pidfd that reports its end), another start
    time after the open and ENOENT or ESRCH at its /proc/<pid>/cgroup: counted ended. A member now outside the subtree
    is skipped. Any other error (EACCES at pidfd_open included) is that member's fault: `process stat`, `pidfd open`,
    `process cgroup`, `identity stat`, `pidfd poll`, `signal` (E3); a release that failed is `pidfd of <pid> not
    released` at `pidfd close` (E4, LOW24-R-651)."""
    what = f'member {pid} not signalled'
    try:
        start = start_time(pid)
    except (IndexError, ValueError) as exc:  # read but not parsed: unchecked, not gone (LOW24-R-654)
        _member_failed(stat_unparsed(pid, exc), 'process stat', what)
        return
    except OSError as exc:
        if proc_gone(exc):
            out['ended'] += 1
        else:
            _member_failed(exc, 'process stat', what)
        return
    seen = verify(Claim(pid, start, path), what)
    if isinstance(seen, Refused):
        if seen.outcome == 'gone':
            out['ended'] += 1
        elif seen.outcome == 'mismatch':
            out['skipped'] += 1  # moved out of the subtree since the walk: not ours, no fault
        _members_refused([f for f in seen.faults if not (seen.outcome == 'mismatch' and f is seen.fault)])
        return
    try:
        _signal_held(seen, pid, path, ident, sig, out, what)
    finally:
        # LOW24-R-651: the close is a release, whether the member was signalled or not (E4): its own wording.
        release(seen, 'pidfd close', f'pidfd of {pid} not released')


def _members_refused(faults) -> None:
    """The faults of a member `verify` refused (its reads, the release of its pidfd), entered in the call's record in
    the order they happened, as `_member_failed` enters one; elsewhere the first is raised with its step."""
    record = _recorder()
    if record is None and faults:
        raise at_step(OSError(faults[0].errno, named(faults)), faults[0].step, True)
    for fault in faults:
        record.enter(fault)


def _signal_held(pfd: 'Verified', pid: int, path: str, ident, sig, out: dict, what: str) -> None:
    """_signal_member once `verify` held its pidfd in the subtree: the subtree's identity, then the signal."""
    try:
        inside = cgroup_id(path) == tuple(ident)
    except OSError as exc:
        if not procs_gone(exc):
            _member_failed(exc, 'identity stat', what)
            return
        inside = False
    if not inside:
        out['skipped'] += 1
        return
    try:
        result = send(pfd, sig)
    except OSError as exc:
        _member_failed(exc, 'signal', what)
        return
    if result == 'denied':
        refused = getattr(result, 'exc', None) or PermissionError(errno.EPERM, 'pidfd_send_signal refused')
        _member_failed(refused, 'signal', what)
        return
    out['signalled' if result == 'signalled' else 'ended' if result == 'ended' else 'skipped'] += 1


def cgroup_signal(path: str, ident: tuple[int, int], sig) -> dict | str:
    """`sig` to every process of the registered cgroup's subtree, each through a pidfd opened for it and confirmed in
    that subtree after the open (never a bare pid); the directory is walked beneath a descriptor whose inode matched.

    PROCS_GONE (ENOENT or ENODEV) at the directory open, the identity check or the walk's root is `removed`; a
    cgroup.procs that is gone at open or at read was removed and was empty: that cgroup is skipped. Any other OSError
    is raised with its step (`at_step`), including a child directory the walk cannot open (`subtree walk`). An
    unreadable member list is not treated as no processes (FLAKE-64). A member is counted ended only when GONE; in a
    caught call a member that failed is its own fault and the walk goes on (`_signal_member`, E3); so is a release
    that failed (`directory close`, `cgroup.procs close`, `pidfd close`, E4)."""
    try:
        dfd = os.open(cgroup_dir(path), os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    except OSError as exc:
        if procs_gone(exc):
            return 'removed'
        raise at_step(exc, 'directory open', False)
    try:
        return _signal_beneath(dfd, path, ident, sig)
    finally:
        release(dfd, 'directory close')


def _signal_beneath(dfd: int, path: str, ident: tuple[int, int], sig) -> dict | str:
    """cgroup_signal beneath the directory descriptor `dfd`: its dev/inode checked, then the subtree walked."""
    out = {'signalled': 0, 'ended': 0, 'skipped': 0}
    try:
        matched = same(dfd, ident)
    except OSError as exc:
        if procs_gone(exc):
            return 'removed'
        raise at_step(exc, 'identity check', False)
    if not matched:
        return 'replaced'
    _matched()
    path = cgroup_path(path)
    walk = os.fwalk('.', dir_fd=dfd, onerror=_procs_walk_error)
    try:
        while True:
            try:
                _dirpath, _dirs, _files, sub = next(walk)
            except StopIteration:
                break
            except OSError as exc:
                if procs_gone(exc):  # the walk's root: the cgroup went away after the identity check
                    return 'removed'
                raise at_step(exc, 'subtree walk', True)
            raw = _read_beneath(sub, 'cgroup.procs', 1 << 20)
            for pid in (int(x) for x in (raw or '').split()):
                _signal_member(pid, path, ident, sig, out)
    finally:  # PK1-N1: the walk's own descriptors; a close that fails never replaces the fault the walk left with
        released(walk.close, 'subtree walk close')
    return out


def caught_cgroup_signal(path: str, ident: tuple[int, int], sig) -> Observation:
    """cgroup_signal for cleanup and reap: never raises. A non-GONE OSError is the outcome 'error' with the fault its
    step named; a member list read beneath the matched inode (a dict) is confirmed, and so is a `removed` after the
    match (R-505). A member that failed and a release that failed are faults of the call, in order (E3, E4)."""
    with recording() as record:
        try:
            outcome = cgroup_signal(path, ident, sig)
        except OSError as exc:
            return record.observation(exc, 'error', 'cgroup.procs unreadable')
        return record.observation(None, outcome, 'cgroup.procs unreadable', isinstance(outcome, dict))


WORK_END_ENV = 'HOH_M4_WORK_SCOPE_END'


class BoundError(ValueError):
    pass


def bounded(runtime_max_s: float, env=None) -> int:
    """A RuntimeMaxSec for a scope the workload starts: at most `runtime_max_s`, and no later than the work scope's
    own end (HOH_M4_WORK_SCOPE_END, epoch seconds), so after a double death every registered scope is bounded by it.
    An end that is not a finite number, or less than one whole second left, is a BoundError: such a scope is not
    started (it could only outlive the work scope)."""
    env = os.environ if env is None else env
    if WORK_END_ENV not in env:
        return int(runtime_max_s)
    try:
        end = float(env[WORK_END_ENV])
    except ValueError:
        end = math.nan
    if not math.isfinite(end):
        raise BoundError(f'{WORK_END_ENV}={env[WORK_END_ENV]!r} is not the work scope\'s end: no scope is started')
    left = int(min(runtime_max_s, end - time.time()))
    if left < 1:
        raise BoundError(f'{WORK_END_ENV}: the work scope ends in less than a second: no scope is started')
    return left


_SYSTEMD_RUN_VERSION: list[int] = []


def systemd_run_version() -> int:
    if not _SYSTEMD_RUN_VERSION:
        r = owned.run(['systemd-run', '--version'], capture_output=True, text=True, timeout=VERSION_S)
        words = (r.stdout.splitlines() or [''])[0].split()
        _SYSTEMD_RUN_VERSION.append(int(words[1]) if len(words) > 1 and words[1].isdigit() else 0)
    return _SYSTEMD_RUN_VERSION[0]


def scope_argv(unit: str, runtime_max_s: int, properties: list[str] | tuple = ()) -> list[str]:
    """systemd-run of a transient scope of the calling user's manager, bounded by RuntimeMaxSec and stopped with SIGKILL
    after TimeoutStopSec (plus `properties`); systemd-run is the parent of the command and both run in the scope
    (systemd-run(1)). systemd 254 and later expand `$` in the command unless told not to; older ones never expand
    a scope's command."""
    no_expansion = ['--expand-environment=no'] if systemd_run_version() >= 254 else []
    extra = [x for prop in properties for x in ('-p', prop)]
    return ['systemd-run', '--user', '--scope', '--quiet', '--collect', *no_expansion, f'--unit={unit}',
            '-p', f'RuntimeMaxSec={int(runtime_max_s)}', '-p', f'TimeoutStopSec={SCOPE_STOP_S}', *extra, '--']


class Scoped(Gated):
    """A command started behind the gate inside a fresh transient scope: `cgroup` is the scope's cgroup once the child
    is in it (None if it never got there within `limit`). Register the scope (name, cgroup) before `release()`: from
    then on every descendant is in that cgroup, however its parent ends."""
    def __init__(self, argv: list[str], unit: str, runtime_max_s: int, limit: float = SCOPED_S, **popen):
        super().__init__(argv, prefix=scope_argv(unit, runtime_max_s), **popen)
        self.unit = unit
        self.cgroup = None
        def placed():
            if self.child.poll() is not None:
                return None
            cg = cgroup_of(self.child.pid)
            return cg if cg.endswith('/' + unit) else None
        # M4T03R23-100 pattern a: reached only after `limit` is not reached (the caller aborts the gate).
        got = Deadline.after(limit).wait(placed, 0.01, until=lambda: self.child.poll() is not None)
        self.cgroup = got.value if got.ok else None

    def abort(self, wait: float = ABORT_S) -> int | None:
        """The gate exits 125 unrun; a systemd-run that has not launched it yet is ended through a pidfd (our child)."""
        super().abort()
        ended = Deadline.after(wait).exit(self.child)
        if ended.value is not None:
            return ended.value
        send_child(self.child, signal.SIGKILL)
        return self.child.wait()


def send_child(child: subprocess.Popen, sig) -> str:
    """Signal our own unreaped child (its pid cannot be reused before we wait for it) through a pidfd `verify` held
    for it (DC-PK1-LIFE N1, lead ruling Q-N1): its claim is its pid, the start time read first, and any cgroup (`/`: an
    unreaped child is ours wherever it runs). Gone at a read or at the open: 'ended'. A read that failed is raised
    with its step, as the open's OSError was."""
    if child.poll() is not None:
        return 'ended'
    try:
        start = start_time(child.pid)
    except (IndexError, ValueError) as exc:
        raise stat_unparsed(child.pid, exc) from exc
    except OSError as exc:
        if proc_gone(exc):
            return 'ended'
        raise at_step(exc, 'process stat')
    seen = verify(Claim(child.pid, start, '/'), f'our child {child.pid} not signalled')
    if isinstance(seen, Refused):
        if seen.outcome == 'gone' and not seen.faults:
            return 'ended'
        first = seen.fault or seen.faults[0]
        raise at_step(OSError(first.errno, named(seen.faults)), first.step)
    # DC-PK1-LIFE P5 (PK1-R-310): the signal's fault and then its pidfd's release fault, both named in that order in
    # what is raised (a close never raises over the signal's error).
    result = None
    with recording() as record:
        try:
            result = send(seen, sig)
        except OSError as exc:
            at = getattr(exc, 'cgroup_at', None)
            record.enter(Fault(f'our child {child.pid} not signalled', at.step if at is not None else 'signal',
                               exc.errno, str(exc)), exc)
        finally:
            release(seen, 'pidfd close', f'pidfd of our child {child.pid} not released')
    faults = record.ordered()
    if faults:
        raise at_step(OSError(faults[0].errno, named(faults)), faults[0].step)
    return result


class Manifest:
    def __init__(self, real_env: dict, protected: list[str] | tuple = (), protected_paths: dict | None = None):
        self.real_env = real_env
        # The cgroups of the guardian and the runner: no registered cgroup may contain them.
        self.protected = [cgroup_path(c) for c in protected if c]
        # M4T03R1-006: the paths no registered root may be or hold (the wrapper's hello): the checkout, the wrapper's
        # --out, the evidence directory and the fixture root; nor may a root lie inside one of them but the checkout.
        self.protected_paths = {k: str(v) for k, v in (protected_paths or {}).items() if v}
        # A restored describe() that has no protected_paths key is a legacy manifest: fail closed (DC-LOW18-ROOTS).
        # An absent attribute (Manifest.__new__ in older fixtures) is not legacy.
        self.legacy_manifest = False
        self.processes: list[dict] = []   # {pid, start, role, fd}
        self.cgroups: list[dict] = []     # {path, ino, role}
        self.units: list[dict] = []       # {name, runtime_dir, role}
        self.scopes: list[dict] = []      # {name, cgroup, ino, role, phase}
        self.roots: list[dict] = []       # {path}

    def check_containment(self, path: str) -> str:
        """The normalised `path` unless it is, or is above, a protected cgroup: compared as normalised paths and by
        device and inode against each protected cgroup and every cgroup above it (M4T03A-500)."""
        norm = cgroup_path(path)
        inner = norm.rstrip('/') + '/'
        ident = cgroup_id(norm)
        for c in self.protected:
            above = [c] + [str(p) for p in Path(c).parents]
            if c == norm or c.startswith(inner) or (ident is not None and ident in (cgroup_id(a) for a in above)):
                raise ValueError(f'cgroup {path} contains {c} (the guardian or the runner): it is never registered')
        return norm

    def root_refusal(self, path: str) -> str | None:
        """Why the registered root `path` must never be removed (DC-LOW18-ROOTS), or None.

        Deny by default. A removable root is a direct child of the project-disk parent, named with a product call-site
        prefix (`m4-release-<exec>-` from release.root, `m4spec-` from Private, both under disk.DISK_PARENT), or the
        same kind of child of the integration fixture's `m4t03-r1-integ-*` directory (that copy's own disk parent).
        A root that is, holds, or lies inside any protected path is refused too; the checkout is not an exception.
        Comparison is on resolved paths, so a sibling prefix, a symlink and `..` do not sneak in."""
        root = Path(path).resolve()
        # Protected paths first: a root that is, holds, or lies inside one is refused even when it also misses the
        # allow-list, and the reason names that path (M4T03R1-006). is_relative_to is true of a path and itself, and
        # false of a sibling whose name only shares a prefix.
        for name, value in sorted(self.protected_paths.items()):
            guarded = Path(value).resolve()
            if root == guarded or (guarded != root and guarded.is_relative_to(root)):
                return f'root {path} is or holds the protected {name} {value}'
            if root.is_relative_to(guarded):
                return f'root {path} lies inside the protected {name} {value}'
        parent = disk.DISK_PARENT.resolve()
        prefixes = ('m4-release-', 'm4spec-')
        # Direct child of the project-disk parent: release.root and Private in this checkout.
        direct = root.parent == parent and root.name.startswith(prefixes)
        # IntegrationDispatch copies this package into <DISK_PARENT>/m4t03-r1-integ-*/repo, so that copy's
        # disk.DISK_PARENT is the integ directory and release.root is created as its direct child. No other
        # grandchild is an allowed parent (a sibling worktree is not).
        integ = (root.parent.parent == parent and root.parent.name.startswith('m4t03-r1-integ-')
                 and root.name.startswith(prefixes))
        if not (direct or integ):
            return f'root {path} is not inside an allowed scratch parent'
        return None

    def register(self, item: dict) -> dict:
        """Record one object (process, cgroup, unit, scope, root) or refuse it with a ValueError. A read made for the
        registration that fails (an identity stat, the group unit's main process stat, a manager call) refuses it by
        name, the step and errno its primitive named (else `unhandled <type> in register`): never an OSError that
        leaves Guardian.handle without a reply (FIX5C-N1; DC-LOW24-CLEANUP-3 E3, as a process that could not be
        checked, fix 5c (b)). DC-PK1-LIFE P4: ONE Exit (its caller, Guardian.handle, answers the refusal)."""
        with Exit('Manifest.register', reraise=True) as ex:
            ex.rc = 0
            return self._register_entry(item)

    def _register_entry(self, item: dict) -> dict:
        with recording() as record:  # DC-PK1-LIFE M3: every fault of the registration, the first first
            try:
                rec = self._register(item)
            except OSError as exc:
                what = getattr(exc, 'cgroup_what', None) or f'{item.get("kind")} registration not made'
                record.enter(unhandled(exc, 'register', what), exc)
                raise ValueError(f'{named(record.ordered())}: not registered') from exc
            except ValueError as exc:  # refused by a field: with every release that failed after it
                later = record.ordered()
                if not later:
                    raise
                raise ValueError(f'{exc}; then {named(later)}') from exc
            later = record.ordered()
        if later:  # registered, and a descriptor released on the way failed its close: recorded with the row
            rec = {**rec, 'not_released': [f'{fault.what}: {fault.render()}' for fault in later]}
        return rec

    def _register(self, item: dict) -> dict:
        kind = item.get('kind')
        if kind == 'process':
            pid, start = int(item['pid']), str(item['start'])
            # DC-PK1-LIFE N1, lead ruling Q-N1b: held only as Verified, its claim pid and start in any cgroup (`/`), and
            # the cgroup read after its pidfd is recorded: every later hold of the row (Manifest.restore) verifies pid,
            # start AND that cgroup. E3 (fix 5c): a process that could not be checked is refused, never held as gone.
            seen = verify(Claim(pid, start, '/'), f'process {pid} (start {start}) not checked')
            if isinstance(seen, Refused) and seen.outcome != 'gone':
                raise ValueError(f'{named(seen.faults)}: not registered')
            record = _recorder()
            for fault in seen.faults if isinstance(seen, Refused) else ():  # a release that failed after its end
                record.enter(fault)
            held = seen if isinstance(seen, Verified) else None
            rec = {'pid': pid, 'start': start, 'role': item.get('role', ''), 'fd': held,
                   **({'cgroup': held.cgroup} if held is not None else {}), 'alive_at_registration': held is not None}
            self.processes.append(rec)
        elif kind == 'cgroup':
            path = self.check_containment(item['path'])
            ident = cgroup_id(path)
            if ident is None:
                raise ValueError(f'cgroup {item["path"]} does not exist: there is no object to record')
            rec = {'path': path, 'dev': ident[0], 'ino': ident[1], 'role': item.get('role', '')}
            self.cgroups.append(rec)
        elif kind == 'unit':
            rec = {'name': item['name'], 'runtime_dir': item['runtime_dir'], 'role': item.get('role', '')}
            if item.get('group'):
                # UNIT-SHAPE-01: the need is the unit type's (GROUP_UNIT_NEED); a type with no rule is refused by name
                # before its manager is asked.
                need = group_unit_need(rec['name'])
                if need is None:
                    suffix = unit_type(rec['name'])
                    shown = repr(suffix) if suffix else 'no suffix'
                    raise ValueError(f'group unit {rec["name"]}: its unit type ({shown}) is not .service, .slice or '
                                     f'.scope: not registered')
                raw, fault = caught_manager('unit show', lambda: self.scope_state(rec['name'], rec['runtime_dir']))
                # DC-PK1-LIFE M2, P1 (PK1-R-112, PK1-R-314): checked before use; a ControlGroup, an InvocationID or a
                # service's MainPID (an int, 0 for a service without a main process) missing, empty or malformed, or a
                # MainPID a slice or a scope printed, refuses it by name.
                state = answer('show', raw, fault, need)
                if isinstance(state, Fault):
                    raise ValueError(f'group unit {rec["name"]}: {state.what}: {state.render()}: not registered')
                cg = state.control_group
                ident = cgroup_id(cg)
                if not ident:
                    raise ValueError(f'group unit {rec["name"]}: identity not readable')
                rec.update(cgroup=self.check_containment(cg), dev=ident[0], ino=ident[1], invocation_id=state.invocation_id)
                pid = state.main_pid if 'main_pid0' in need else 0  # a slice or a scope has no main process
                if pid > 0:
                    try:
                        start = start_time(pid)
                    except (IndexError, ValueError, OSError) as exc:  # FIX5C-N1: refused by name, never raised raw
                        failed = at_step(exc, 'process stat') if isinstance(exc, OSError) else stat_unparsed(pid, exc)
                        failed.cgroup_what = f'main process {pid} of {rec["name"]} not checked'
                        raise failed from exc
                    # DC-PK1-LIFE N1 (PK1-R-200): held only as Verified (pid, start and the unit's cgroup read after the
                    # open, then the manager asked again); gone, a mismatch or a read that failed refuses it.
                    seen = verify(Claim(pid, start, rec['cgroup']), f'main process {pid} of {rec["name"]} not checked',
                                  recheck=lambda: self._main_again(rec, pid))
                    if isinstance(seen, Refused):
                        why = named(seen.faults) if seen.faults else 'gone before it was verified'
                        raise ValueError(f'group unit {rec["name"]}: main process {pid} not verified: {why}: not '
                                         f'registered')
                    self.processes.append({'pid': pid, 'start': start, 'role': rec['role'], 'fd': seen,
                                           'cgroup': rec['cgroup'], 'alive_at_registration': True,
                                           'group': item['group']})
            self.units.append(rec)
        elif kind == 'scope':
            rec = {'name': item['name'], 'cgroup': item.get('cgroup'), 'dev': None, 'ino': None,
                   'role': item.get('role', ''), 'phase': item.get('phase')}
            if rec['cgroup']:
                rec['cgroup'] = self.check_containment(rec['cgroup'])
                ident = cgroup_id(rec['cgroup'])
                if ident is None:
                    raise ValueError(f'scope {rec["name"]}: cgroup {rec["cgroup"]} does not exist')
                if item.get('expect') is not None and list(ident) != list(item['expect']):
                    # C5F-2: a scope registered for what its first sight saw, never for a cgroup made at its path since.
                    raise ValueError(f'scope {rec["name"]}: cgroup {rec["cgroup"]} is not the one seen ({ident} != '
                                     f'{tuple(item["expect"])})')
                rec['dev'], rec['ino'] = ident
            for k in ('invocation_id', 'mark'):  # a service the guardian proved by its mark (C5FIX-356)
                if item.get(k) is not None:
                    rec[k] = item[k]
            existing = next((s for s in self.scopes if s['name'] == rec['name']), None)
            if existing and item.get('expect') is not None and existing.get('ino') is not None \
                    and (existing['dev'], existing['ino']) != (rec['dev'], rec['ino']):
                # C5FIX-200: a new cgroup object at a registered unit's path, proven at its own first sight. The old
                # one is gone (a cgroup is removed only when empty): both rows stay, each proven by its own inode.
                existing = None
            if existing:  # the intent registered before the scope existed, now with its cgroup
                if existing['cgroup'] and existing['cgroup'] != rec['cgroup']:
                    raise ValueError(f'scope {rec["name"]} already registered with cgroup {existing["cgroup"]}')
                if existing.get('group') != item.get('group'):
                    # M4T03R1-004: a row keeps the group of its first registration, none included, so no re-registration
                    # moves the work scope into the release group past group_snapshot's alias check (or out of it).
                    raise ValueError(f'scope {rec["name"]}: an object cannot change its registered group '
                                     f'({existing.get("group")!r} -> {item.get("group")!r})')
                existing.update({k: v for k, v in rec.items() if v is not None})
                rec = existing
            else:
                self.scopes.append(rec)
        elif kind == 'root':
            rec = {'path': str(Path(item['path']).resolve())}
            refusal = self.root_refusal(rec['path'])
            if refusal:
                raise ValueError(f'{refusal}: never registered')
            # DC-LOW18-ROOTS: bind (st_dev, st_ino) through O_DIRECTORY|O_NOFOLLOW. The client payload stays
            # {kind, path, group}; the identity lives only on this row.
            try:
                fd = os.open(rec['path'], os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
            except OSError as exc:
                raise ValueError(f'root {item["path"]} is not a directory that can be recorded: {exc}') from exc
            try:  # DC-PK1-LIFE N3 (PK1-R-250): the identity read named first, the release entered after it
                try:
                    st = os.fstat(fd)
                except OSError as exc:
                    exc.cgroup_what = f'root {item["path"]} not registered'
                    raise at_step(exc, 'root identity check')
            finally:
                release(fd, 'root close', f'root {item["path"]} descriptor not released')
            rec['dev'], rec['ino'] = st.st_dev, st.st_ino
            self.roots.append(rec)
        else:
            raise ValueError(f'unknown registration kind {kind!r}')
        if 'group' in item:
            if rec.get('group') not in (None, item['group']):
                raise ValueError('an object cannot change its registered group')
            rec['group'] = item['group']
        return {k: v for k, v in rec.items() if k != 'fd'}

    def _main_again(self, rec: dict, pid: int) -> 'Fault | None':
        """DC-PK1-LIFE M1, N1 (PK1-R-100, PK1-R-200): the manager asked again, after the main process `pid` was held and
        its cgroup read: why it is not the unit's main process (the answer refused or without its fields, another
        MainPID, InvocationID or ControlGroup), or None."""
        what = f'main process {pid} of {rec["name"]} not verified'
        raw, fault = caught_manager('unit show', lambda: self.scope_state(rec['name'], rec['runtime_dir']))
        again = answer('show', raw, fault, ('main_pid', 'invocation_id', 'control_group'))
        if isinstance(again, Fault):
            return again._replace(what=what)
        for field, want in (('main_pid', pid), ('invocation_id', rec['invocation_id']), ('control_group', rec['cgroup'])):
            if again.field(field) != want:
                return Fault(what, 'identity check', None, f'field {Answer.PROPERTY[field]}: the manager now names '
                                                           f'{again.field(field)!r}, not {want!r}')
        return None

    def group_snapshot(self, group: str) -> 'Manifest':
        """A frozen subset, with independent pidfds. Cleanup never visits objects outside this group."""
        # A mistakenly grouped alias must not let this subset stop the work scope or its process/root.
        def overlaps(a, b):
            return a == b or Path(a) in Path(b).parents or Path(b) in Path(a).parents
        for kind, key in (('processes', 'pid'), ('units', 'name'), ('scopes', 'name'), ('roots', 'path')):
            inside = [r for r in getattr(self, kind) if r.get('group') == group]
            outside = [r for r in getattr(self, kind) if r.get('group') != group]
            if any((overlaps(a[key], b[key]) if kind == 'roots' else a[key] == b[key]) for a in inside for b in outside):
                raise ValueError(f'{kind}: object also registered outside the group')
        cgs = self.cgroups + [dict(s, path=s['cgroup']) for s in self.scopes + self.units if s.get('cgroup')]
        if any(overlaps(a['path'], b['path']) for a in cgs if a.get('group') == group
               for b in cgs if b.get('group') != group):
            raise ValueError('cgroup overlaps an object outside the group')
        m = Manifest(self.real_env, self.protected, self.protected_paths)
        # A legacy manifest stays fail-closed in the group subset (DC-LOW18-ROOTS): the snapshot is that manifest.
        m.legacy_manifest = getattr(self, 'legacy_manifest', False)
        for kind in ('processes', 'cgroups', 'units', 'scopes', 'roots'):
            setattr(m, kind, [dict(r) for r in getattr(self, kind) if r.get('group') == group])
        made: list = []
        for n, r in enumerate(m.processes):
            try:
                r['fd'] = held_again(r['fd']) if r.get('fd') is not None else None
            except OSError as exc:  # DC-PK1-LIFE M3 (PK1-R-113): what was duplicated is released; no row holds the original
                for later in m.processes[n:]:
                    later['fd'] = None
                faults = [Fault(f'pidfd of {r["pid"]} not duplicated', 'pidfd dup', exc.errno, str(exc)),
                          *release_rows(made)]
                raise ValueError(f'group snapshot not made: {named(faults)}') from exc
            made.append(r)
        return m

    def forget_group(self, group: str) -> list[Fault]:
        """Only after proof: the later whole cleanup owns facilities, not the already released group. Each pidfd of the
        group is released in its own boundary and the group's rows are forgotten whatever a close returned (FIX6-N1):
        never raises; the faults (`pidfd close`) are returned for the caller's record (as `close`). DC-PK1-LIFE P2: the
        product calls it only through `forget_proven` (a guard rule refuses any other call site)."""
        faults = release_rows([p for p in self.processes if p.get('group') == group])
        for kind in ('processes', 'cgroups', 'units', 'scopes', 'roots'):
            setattr(self, kind, [r for r in getattr(self, kind) if r.get('group') != group])
        return faults

    def forget_proven(self, group: str, proven: 'Proven') -> list[Fault]:
        """DC-PK1-LIFE P2 (PK1-R-301): forgetting a group takes the group's Proven (`proven_all` over the teardown's
        stop_proven verdicts); anything else is a TypeError and nothing is forgotten."""
        if not isinstance(proven, Proven):
            raise TypeError(f'forget_proven takes a Proven, not {type(proven).__name__} (DC-PK1-LIFE P2)')
        return self.forget_group(group)

    def describe(self) -> dict:
        strip = lambda rows: [{k: v for k, v in r.items() if k != 'fd'} for r in rows]  # noqa: E731
        return {'processes': strip(self.processes), 'cgroups': strip(self.cgroups), 'units': self.units,
                'scopes': self.scopes, 'roots': self.roots, 'protected': self.protected,
                'protected_paths': self.protected_paths}

    @staticmethod
    def restore(real_env: dict, described: dict) -> 'Manifest':
        """A manifest rebuilt from a persisted describe() (the wrapper's own cleanup after its guardian died): every
        process is reopened by pid and start time, so one that ended in between gets no pidfd, and one whose identity
        read failed stays registered UNCHECKED (`reheld`): one unreadable process never costs the others their restore
        or their cleanup."""
        # A key that is absent (a manifest persisted before protected_paths) is legacy and fail-closed. A present
        # empty mapping means the paths are known. Manifest.__init__ cannot tell those apart from a missing argument.
        rows = Manifest.restorable(described)
        m = Manifest(real_env, described.get('protected', []), described.get('protected_paths'))
        m.legacy_manifest = 'protected_paths' not in described
        m.cgroups = [dict(c) for c in described.get('cgroups', [])]
        m.units = [dict(u) for u in described.get('units', [])]
        m.scopes = [dict(s) for s in described.get('scopes', [])]
        m.roots = [dict(r) for r in described.get('roots', [])]
        try:  # P6: the first hold comes after every row was validated; a hold that raises releases what was held
            for p in rows:
                m.processes.append(reheld(p, 'restore'))
        except BaseException as exc:
            faults = release_rows(m.processes)
            if faults:
                exc.add_note(f'then {named(faults)}')
            raise
        return m

    @staticmethod
    def restorable(described) -> list:
        """DC-PK1-LIFE N1, M5, P6 (PK1-R-205, PK1-R-308): a persisted describe() validated WHOLE before any row is held:
        an object whose rows of each kind are a list of objects; each process row a claim (a pid in [1, PID_BOUND], a
        non-empty start, a cgroup path when it records one); each scope a non-empty name and a cgroup that is null or a
        path. A ValueError naming the kind, the row and the field otherwise. The process rows."""
        if not isinstance(described, dict):
            raise ValueError(f'manifest: {type(described).__name__} is not an object: the manifest is not restored')
        for kind in ('processes', 'cgroups', 'units', 'scopes', 'roots'):
            rows = described.get(kind, [])
            if not isinstance(rows, list):
                raise ValueError(f'manifest {kind}: {type(rows).__name__} is not a list of rows')
            for n, row in enumerate(rows, 1):
                if not isinstance(row, dict):
                    raise ValueError(f'manifest {kind} row {n}: {type(row).__name__} is not a row: the manifest is not '
                                     f'restored')
        for n, p in enumerate(described.get('processes', []), 1):
            why = claim_refusal(Claim(p.get('pid'), p.get('start'), p.get('cgroup') or '/'))
            if why is not None:
                raise ValueError(f'manifest process row {n}: {why}: the manifest is not restored')
        for n, s in enumerate(described.get('scopes', []), 1):
            name, cgroup = s.get('name'), s.get('cgroup')
            if not isinstance(name, str) or not name:
                raise ValueError(f'manifest scopes row {n}: field name: {name!r} is not a unit: the manifest is not '
                                 f'restored')
            if cgroup is not None and (not isinstance(cgroup, str) or not cgroup.startswith('/')):
                raise ValueError(f'manifest scopes row {n}: field cgroup: {cgroup!r} is not a cgroup path: the manifest '
                                 f'is not restored')
        return described.get('processes', [])

    def command_bound(self) -> Deadline:
        """One systemctl call of a cleanup: SYSTEMCTL_S, clamped to the cleanup's deadline when one runs."""
        bound = Deadline.after(SYSTEMCTL_S)
        end = getattr(self, '_cleanup_deadline', None)
        return bound if end is None else bound.earliest(Deadline(end))

    def systemctl(self, args: list[str], runtime_dir: str) -> dict:
        env = {k: v for k, v in self.real_env.items() if k != 'DBUS_SESSION_BUS_ADDRESS'}
        env['XDG_RUNTIME_DIR'] = runtime_dir
        try:
            r = owned.run(['systemctl', '--user', *args], env=env, capture_output=True, text=True,
                          timeout=self.command_bound().remaining(floor=0.01))
            return {'argv': args, 'exit': r.returncode, 'stderr': r.stderr.strip()[-2000:]}
        except subprocess.TimeoutExpired:
            return {'argv': args, 'exit': None, 'stderr': 'timeout'}

    def scope_state(self, name: str, runtime_dir=None, props: str = PROPS, bound_s: float | None = None) -> dict:
        """What the real manager says about a unit: LoadState, ActiveState, ControlGroup, InvocationID (or why not)."""
        env = {k: v for k, v in self.real_env.items() if k != 'DBUS_SESSION_BUS_ADDRESS'}
        if runtime_dir is not None:
            env['XDG_RUNTIME_DIR'] = runtime_dir
        try:
            r = owned.run(['systemctl', '--user', 'show', name, '-p', props],
                          env=env, capture_output=True, text=True, timeout=self.query_bound(bound_s).remaining(floor=0.01))
        except subprocess.TimeoutExpired:
            return {'exit': None, 'error': 'timeout'}
        props = dict(line.split('=', 1) for line in r.stdout.splitlines() if '=' in line)
        return {'exit': r.returncode, **props, **({'error': r.stderr.strip()[-500:]} if r.returncode else {})}

    def query_bound(self, bound_s: float | None) -> Deadline:
        """command_bound, and no later than `bound_s` from now when given (the guardian's serve loop, C5FIX-203)."""
        bound = self.command_bound()
        return bound if bound_s is None else bound.earliest(Deadline.after(bound_s))

    def scope_states(self, names: list[str], bound_s: float | None = None) -> dict[str, dict]:
        """scope_state, with the unit's Environment, of each of `names` from one `systemctl --user show` of them all (one
        block per unit, in the order asked, separated by an empty line), each call within `bound_s` when given; a reply
        that does not split into one block per unit is asked unit by unit."""
        env = {k: v for k, v in self.real_env.items() if k != 'DBUS_SESSION_BUS_ADDRESS'}
        props = PROPS + ',Environment'
        try:
            r = owned.run(['systemctl', '--user', 'show', *names, '-p', props],
                          env=env, capture_output=True, text=True, timeout=self.query_bound(bound_s).remaining(floor=0.01))
        except subprocess.TimeoutExpired:
            return {n: {'exit': None, 'error': 'timeout'} for n in names}
        blocks = r.stdout.rstrip('\n').split('\n\n')
        if r.returncode != 0 or len(blocks) != len(names):
            return {n: self.scope_state(n, props=props, bound_s=bound_s) for n in names}
        return {n: {'exit': 0, **dict(line.split('=', 1) for line in b.splitlines() if '=' in line)}
                for n, b in zip(names, blocks)}

    def services(self) -> list[dict]:
        """The registered services (C5FIX-356): `descendant` rows of a .service, each to be stopped through its manager."""
        return [s for s in self.scopes if s.get('role') == 'descendant' and s['name'].endswith('.service')]

    @staticmethod
    def service_view(state: dict, mark: str | None) -> dict:
        """What a record keeps of the manager's answer about a service: never its environment, only whether it holds
        the mark."""
        return {**Answer.view(state, SERVICE_ROW), 'marked': marked(Answer.printed(state, 'environment'), mark)}

    @staticmethod
    def service_ours(s: dict, state: dict) -> bool:
        """Whether the loaded unit at the registered service's name is that service: the InvocationID of its first
        sight, or (an invocation the sight did not see: it restarted) the measurement's mark in its environment. This
        is `ours_to_stop` (DC-LOW24-CLEANUP-3 E1)."""
        return isinstance(state, Answer) and ours_to_stop(s, state)

    def service_instance_gone(self, record: dict, state: dict) -> tuple[bool, 'Observation | None']:
        """Whether a not-loaded service's recorded instance has no process left (FLAKE-48/54).

        The show must be the collected-unit shape `not_loaded` already decides (exit 0, LoadState not-found, no
        ControlGroup, no InvocationID) and must report MainPID 0. The record, written at the guardian's first sight,
        holds that instance's cgroup path and (dev, ino); the object must be empty or absent (`empty`, `removed`, or
        `replaced`, the registered inode gone). A main pid, a control group, an invocation, a populated or unreadable
        cgroup, or a record with no cgroup identity is not proof. The cgroup observation is returned so the caller
        enters its faults in that object's stop stage: nothing is dropped because a later step may read the cgroup
        again (DC-LOW24-CLEANUP-2 D1). Returns (gone, observation) or (False, None) when no read was made."""
        shape = answer('show', state, None, ('load_state', 'main_pid0', 'control_group?', 'invocation_id?'))
        if not self.not_loaded(state) or not isinstance(shape, Answer) or shape.main_pid != 0:
            return False, None
        if record.get('cgroup') is None or record.get('dev') is None or record.get('ino') is None:
            return False, None
        seen = caught_cgroup_state(record['cgroup'], (record['dev'], record['ino']))
        gone = seen.fault is None and seen.outcome in ('empty', 'removed', 'replaced')
        return gone, seen

    def stop_service(self, s: dict, ledger: 'Ledger | None' = None) -> dict:
        """Cleanup step 0 for one registered service: `systemctl --user stop --no-block` while the manager's unit at its
        name is that service (`ours_to_stop`); the stop job ends a pending Restart= and runs beside the signals of the
        later steps. A unit that is not loaded at this read is not stopped by name. It is recorded stopped
        (`gone_before_stop`) only when `service_instance_gone` holds; otherwise the row stays `not_loaded` and not
        stopped. A `systemctl stop` that exits non-zero is shown once more and decided the same way: a gone instance
        is `gone_before_stop`, and a live instance stays a stop failure (`stop_failed`). The later readback returns on
        the manager's first answer that the unit is stopped with no pending restart. A cgroup read made for that
        decision enters its faults in this object's stop stage (D1): nothing is dropped because a later step may read
        the cgroup again. A manager call that did not complete is the service's fault in `ledger` (E2), and so is a
        record with neither an InvocationID nor a mark while a unit is loaded at its name (`identity_unrecorded`, E1)."""
        ledger = Ledger() if ledger is None else ledger
        raw, fault = caught_manager('unit show', lambda: self.scope_state(s['name'], props=SERVICE_PROPS))
        # N2, P1 (PK1-R-206, PK1-R-300): a non-zero answer, or one without a field the decision reads (LoadState; a
        # loaded unit's ActiveState, SubState and InvocationID), is the service's fault at once; it is then not stopped
        # by name and its proof fails.
        state = unit_answer(raw, fault, s)
        ledger.add('stop', state if isinstance(state, Fault) else None)
        row = {'name': s['name'], 'invocation_id': s.get('invocation_id'), 'seen': self.service_view(raw, s.get('mark')),
               'stopped': False}

        def remember(decided: dict, seen: 'Observation | None') -> None:
            """The ControlGroup, MainPID and cgroup read this decision used (FL48-R-104)."""
            row['seen'].update(Answer.view(decided, ('control_group', 'main_pid')))
            row['cgroup_read'] = None if seen is None else seen.outcome

        def enter(seen: 'Observation | None') -> None:
            """FL48-R-101: this read's faults are the stop stage's. A later read does not stand in for them."""
            ledger.note('stop', seen)

        unrecorded = identity_unrecorded(s, loaded_answer(raw, fault))
        if isinstance(state, Fault):
            ledger.add('stop', unrecorded)
            row['result'] = 'unreadable'
        elif state.load_state != 'loaded':
            gone, seen = self.service_instance_gone(s, raw)
            enter(seen)
            remember(raw, seen)
            if gone:
                row['stopped'] = True
                row['result'] = 'gone_before_stop'
            else:
                row['result'] = 'not_loaded'
        elif not ours_to_stop(s, state):
            ledger.add('stop', unrecorded)
            row['result'] = 'another_unit' if unrecorded is None else 'not stopped: not proven ours'
        else:
            row['stop'], fault = caught_manager('unit stop', lambda: self.systemctl(
                ['stop', '--no-block', s['name']], self.real_env.get('XDG_RUNTIME_DIR', '')))
            ledger.add('stop', fault)
            exited = row['stop'].get('exit')
            row['stopped'] = exited == 0
            row['result'] = 'stop_queued' if row['stopped'] else 'stop_failed'
            # FL48-R-100: the unit can be collected between the show above and this stop (exit 5, not loaded).
            # Show once more. A gone instance is stopped; a live instance stays a stop failure.
            if fault is None and type(exited) is int and exited != 0:
                again, again_fault = caught_manager('unit show', lambda: self.scope_state(
                    s['name'], props=SERVICE_PROPS))
                ledger.add('stop', manager_fault('show', again, again_fault))
                if again_fault is None and again.get('exit') == 0:
                    gone, seen = self.service_instance_gone(s, again)
                    enter(seen)
                    remember(again, seen)
                    if gone:
                        row['stopped'] = True
                        row['result'] = 'gone_before_stop'
        return row

    def service_stopped(self, s: dict, ledger: 'Ledger | None' = None) -> tuple[bool, dict]:
        """Whether the manager answers the registered service stopped for good: not loaded, inactive or failed with no
        restart pending, or the unit at its name of another origin; and what it answered. A show that did not complete
        is the service's fault in `ledger` (E2)."""
        raw, fault = caught_manager('unit show', lambda: self.scope_state(s['name'], props=SERVICE_PROPS))
        # DC-PK1-LIFE M2 (PK1-R-111): the readback re-checks E1 before anything reads back stopped. A loaded unit at
        # the name of a record with neither an InvocationID nor a mark is not proven ours whatever its ActiveState: a
        # fault of this readback, and the view says so (`proven_ours`), so the row never says the object stopped.
        unrecorded = identity_unrecorded(s, loaded_answer(raw, fault))
        # DC-PK1-LIFE N2, P2 (PK1-R-203, PK1-R-206): the queued stop is decided by stop_proven on the answer after it
        # (a queued stop proves nothing by itself). An answer refused or without a field it reads is a fault the moment
        # it is read, which a later answer never removes; a recorded invocation still running is not yet stopped (the
        # wait goes on).
        verdict = stop_proven(s, NOT_ASKED, {'exit': 'queued'}, lambda: (raw, fault), blocking=False)
        if ledger is not None:
            ledger.add('readback', verdict if isinstance(verdict, Fault) and verdict.what != 'stop not proven' else None)
            ledger.add('readback', unrecorded)
        done = isinstance(verdict, Proven) or unrecorded is not None  # FIX6-N3: no proven origin is not waited for
        view = self.service_view(raw, s.get('mark'))
        if unrecorded is not None:
            view['proven_ours'] = False
        return done, view

    def held_cgroups(self) -> list[dict]:
        """Every registered cgroup with an identity: the cgroup rows and the scopes that have their cgroup."""
        rows = [{'kind': 'cgroup', 'path': c['path'], 'id': (c['dev'], c['ino']), 'role': c['role'], 'name': None}
                for c in self.cgroups]
        rows += [{'kind': 'scope', 'path': s['cgroup'], 'id': (s['dev'], s['ino']), 'role': s['role'], 'name': s['name']}
                 for s in self.scopes if s.get('cgroup') and s.get('ino') is not None]
        return rows

    def cleanup(self, deadline: float, cancel=None) -> dict:
        """Run the cleanup in the order above; the proof says ok only if every registered object is accounted for.

        DC-LOW24-CLEANUP-3 E2: each registered object's work in each phase runs inside its own fault boundary
        (`guarded`): an OSError or SubprocessError no caught primitive caught is that object's fault (`unhandled <type>
        in cleanup`), and the cleanup goes on with the next object. An object whose phase hit the boundary is never
        counted ended, removed or stopped: its ledger fails the proof. E1: a group unit is stopped by name only when
        `ours_to_stop` holds for its record and the manager's answer, and its own read did not refuse it (DC-2: an
        unreadable state without the dev/inode match, a removed or a replaced cgroup is never stopped by name); a
        unit without a recorded identity, of the measurement's private manager, and a scope registered by name only
        are stopped by name as before.

        DC-PK1-LIFE P4, P5: ONE Exit; its problem list is the one sequence of its ledgers (Ledger.in_sequence)."""
        with Exit('Manifest.cleanup', reraise=True) as ex:
            ex.rc = 0
            return self._cleanup(deadline, cancel)

    def _cleanup(self, deadline: float, cancel=None) -> dict:
        t0 = time.monotonic()
        self._cleanup_deadline = deadline
        bound = Deadline(deadline)
        def interrupted():
            return cancel is not None and (bound.expired() or cancel.is_set())
        def aborted():
            return {'ok': False, 'problems': ['cleanup interrupted or deadline reached'], 'steps': steps,
                    'elapsed_s': time.monotonic()-t0}
        steps: dict = {'cgroups': [], 'units': [], 'scopes': [], 'processes': [], 'roots': []}
        problems: list[str] = []

        def guarded(ledger: Ledger, phase: str, work, what: str = 'step did not complete'):
            """E2: one object's phase; an exception that left it is that object's fault, never the cleanup's end (the
            one boundary, Ledger.guarded: every fault of the phase in order, DC-PK1-LIFE M3)."""
            return ledger.guarded(phase, work, 'cleanup', what)

        def managed(ledger: Ledger, phase: str, step: str, call) -> dict:
            """A manager call as a caught primitive (E2): its fault to `ledger`, its answer to the caller."""
            answer, fault = caught_manager(step, call)
            ledger.add(phase, fault)
            return answer

        # DC-LOW24-CLEANUP-2 D1: one append-only fault ledger per registered object, written where each caught
        # primitive failed. It fails the proof; it never decides an action (D2).
        cgs = self.held_cgroups()
        for c in cgs:
            c['ledger'] = Ledger()
            first_step = 'cgroup.kill' if c['kind'] == 'cgroup' else 'SIGTERM'
            c['actions'] = [{first_step: 'error: the step did not complete'}]
        named: dict[str, Ledger] = {}  # the objects without a registered cgroup row: name-only scopes and services

        def ledger_of(s: dict) -> Ledger:
            row = next((c for c in cgs if c['kind'] == 'scope' and (c['name'], *c['id']) == (s['name'], s.get('dev'),
                                                                                         s.get('ino'))), None)
            return row['ledger'] if row is not None else named.setdefault(s['name'], Ledger())

        # Step 0 (C5FIX-356): the registered services are stopped through their manager before any signal reaches them.
        # A unit already not loaded is recorded from the show and the cgroup this record holds, never from which pass
        # happens to read it (FLAKE-48/54).
        services = {}
        for s in self.services():
            ledger = ledger_of(s)
            services[(s['name'], s.get('dev'), s.get('ino'))] = guarded(
                ledger, 'stop', lambda s=s, ledger=ledger: self.stop_service(s, ledger)) or \
                {'name': s['name'], 'invocation_id': s.get('invocation_id'), 'stopped': False, 'result': 'unreadable'}
        procs = [{'row': p, 'signals': [], 'ledger': Ledger()} for p in self.processes]
        for t in procs:
            # E3 (fix 5c): a process the restore could not check (`reheld`) has no pidfd, so it is never signalled, and
            # it is never counted ended: its fault fails the proof.
            if t['row'].get('unchecked'):
                t['ledger'].add(t['row'].get('unchecked_by', 'restore'), Fault(**t['row']['unchecked']))
            for fault in t['row'].get('faults', ()):  # M3: a release that failed when the row was held again
                t['ledger'].add(t['row'].get('unchecked_by', 'restore'), Fault(**fault))

        def proc_what(t, done: str) -> str:
            return f'process {t["row"]["pid"]} not {done}'

        for t in procs:
            if interrupted():
                return aborted()

            def term(t=t):
                seen = t['ledger'].note('SIGTERM', caught_send(t['row'].get('fd'), signal.SIGTERM,
                                                               proc_what(t, 'signalled')))
                if seen.outcome == 'signalled':
                    t['signals'].append('SIGTERM')
            guarded(t['ledger'], 'SIGTERM', term)
        for c in cgs:
            if interrupted():
                return aborted()
            # A registered cgroup is killed at once; a scope's processes get SIGTERM first (the work scope holds the
            # workload, which ends its own children), cgroup.kill after the grace. A failed step is recorded and the
            # proof fails; cleanup still walks the other cgroups.

            def first(c=c):
                if c['kind'] == 'cgroup':
                    seen = c['ledger'].note('kill', caught_cgroup_kill(c['path'], c['id']))
                    c['actions'][0] = {'cgroup.kill': seen.recorded()}
                else:
                    seen = c['ledger'].note('SIGTERM', caught_cgroup_signal(c['path'], c['id'], signal.SIGTERM))
                    c['actions'][0] = {'SIGTERM': seen.recorded()}
            guarded(c['ledger'], 'kill' if c['kind'] == 'cgroup' else 'SIGTERM', first)
        unit_ledgers = [Ledger() for _u in self.units]
        for u, ledger in zip(self.units, unit_ledgers):
            if interrupted():
                return aborted()
            row = {'name': u['name'], 'role': u['role'], 'stopped_mono': time.monotonic(), 'exit': None,
                   'result': 'error: the stop step did not complete'}
            steps['units'].append(row)

            def stop_unit(u=u, ledger=ledger, row=row):
                state = NOT_ASKED
                if u.get('cgroup'):
                    seen = ledger.note('stop', caught_cgroup_state(u['cgroup'], (u['dev'], u['ino'])))
                    row['cgroup_before'] = seen.recorded()
                    raw, fault = caught_manager('unit show', lambda: self.scope_state(
                        u['name'], u['runtime_dir'], props=PROPS + ',SubState'))
                    row['show'] = Answer.view(raw, SHOW_ROW)
                    # N2, P1 (PK1-R-204, PK1-R-300, PK1-R-314): a call that did not complete, a non-zero answer and an
                    # answer without a field the decision reads are each a fault at once; the unit is then not
                    # stopped by name and the proof fails.
                    state = unit_answer(raw, fault, u)
                    ledger.add('stop', fault or (state if isinstance(state, Fault) else None))
                    ledger.add('stop', identity_unrecorded(u, loaded_answer(raw, fault)))
                    # E1 is required; the DC-2 descriptor condition stays beside it. Unreadable without a match of
                    # the registered dev/inode under this read's own descriptor: not ours to stop.
                    if seen.fault is not None and not seen.confirmed:
                        row.update(stopped_mono=time.monotonic(), exit=None,
                                   result=f'unreadable: {seen.fault.render()}')
                        return
                    if seen.outcome in ('removed', 'replaced'):  # never stop a new unit at the old name
                        row.update(stopped_mono=time.monotonic(), exit=0, result=seen.outcome)
                        return
                    if not isinstance(state, Answer) or not ours_to_stop(u, state):
                        row.update(stopped_mono=time.monotonic(), exit=None, result='not stopped: not proven ours')
                        return
                # A unit without a recorded identity belongs to the measurement's own private manager: by name.
                stopped = managed(ledger, 'stop', 'unit stop',
                                  lambda: self.systemctl(['stop', u['name']], u['runtime_dir']))
                # DC-PK1-LIFE M2 (PK1-N2): the row's result is the manager's answer, never the sentinel it replaces.
                row.update(stopped_mono=time.monotonic(), **stopped,
                           result='stopped' if stopped.get('exit') == 0 else 'stop_failed')
                if u.get('cgroup'):
                    # N2, P2 (PK1-R-204): stop_proven decides, Amendment 1 as in the teardown; never the empty cgroup.
                    again = {}
                    verdict = stop_proven(u, state, stopped, lambda: again.setdefault('raw', caught_manager(
                        'unit show', lambda: self.scope_state(u['name'], u['runtime_dir'], props=SERVICE_PROPS))))
                    if 'raw' in again:
                        row['show_after_stop'] = Answer.view(again['raw'][0], AFTER_ROW)
                    if isinstance(verdict, Fault):
                        ledger.add('stop', verdict)
                        row['result'] = 'stop_unproven'
            guarded(ledger, 'stop', stop_unit)

        # A scope registered before it had a cgroup has only its name: the manager is asked to stop it by that name.
        rt = self.real_env.get('XDG_RUNTIME_DIR', '')
        stops = {}
        for s in self.scopes:
            if s.get('cgroup') and s.get('ino') is not None:
                continue
            ledger = ledger_of(s)
            stops[s['name']] = guarded(ledger, 'stop', lambda s=s, ledger=ledger: managed(
                ledger, 'stop', 'unit stop', lambda: self.systemctl(['stop', '--no-block', s['name']], rt)))

        forced: set[int] = set()

        def read(c, phase: str) -> Observation:
            """One state read of `c` for `phase`: its faults go to c's ledger, its observation to the caller."""
            return c['ledger'].note(phase, caught_cgroup_state(c['path'], c['id']))

        def proc_ended(t, phase: str) -> bool:
            """E3: True only when the pidfd reports the end; a poll that fails is a fault and not an end. A process
            without a pidfd is not waited for: gone, or unchecked (its ledger fails the proof; its readback says so)."""
            fd = t['row'].get('fd')
            if fd is None:
                return True
            return t['ledger'].note(phase, caught_ended(fd, proc_what(t, 'checked'))).outcome is True

        def settled(phase: str) -> bool:
            for t in procs:
                if not guarded(t['ledger'], phase, lambda t=t: proc_ended(t, phase)):
                    return False
            for c in cgs:
                seen = guarded(c['ledger'], phase, lambda c=c: read(c, phase))
                state = seen.outcome if seen is not None else 'unreadable'
                if state == 'populated':
                    return False
                # A hard unread is not empty, but once the forced phase has decided on it, it must not spin the
                # deadline.
                if state == 'unreadable' and id(c) not in forced:
                    return False
            return True
        grace = Deadline.after(KILL_GRACE).earliest(bound)
        while not settled('grace') and not grace.expired() and not interrupted():
            grace.sleep(0.05)
        if interrupted():
            return aborted()
        for t in procs:
            if t['row'].get('fd') is None:
                continue

            def kill(t=t):
                fd = t['row']['fd']
                if t['ledger'].note('SIGKILL', caught_ended(fd, proc_what(t, 'checked'))).outcome is False:
                    sent = t['ledger'].note('SIGKILL', caught_send(fd, signal.SIGKILL, proc_what(t, 'signalled')))
                    if sent.outcome == 'signalled':
                        t['signals'].append('SIGKILL')
            guarded(t['ledger'], 'SIGKILL', kill)
        for c in cgs:
            # D2: the read made for this decision decides, never an earlier fault. Populated, or unreadable after the
            # registered dev/inode matched under this read's own descriptor: cgroup.kill (which checks the identity
            # again before its write). Unreadable without that match: not ours to kill, unproven.

            def force(c=c):
                decision = read(c, 'forced')
                if decision.outcome == 'populated' or (decision.outcome == 'unreadable' and decision.confirmed):
                    seen = c['ledger'].note('forced kill', caught_cgroup_kill(c['path'], c['id']))
                    c['actions'].append({'cgroup.kill': seen.recorded()})
                    if seen.fault is not None:
                        forced.add(id(c))
                if decision.outcome == 'unreadable':
                    forced.add(id(c))
                return True
            if guarded(c['ledger'], 'forced', force) is None:
                forced.add(id(c))  # its state is unknown to this pass: the drain does not wait for it
        while not settled('drain') and not bound.expired() and not interrupted():
            bound.sleep(0.05)
        def readbacks() -> list:
            """Every registered object read back after the stops; the problems found."""
            for t in procs:
                r = t['row']
                status = True if r.get('fd') is None else guarded(t['ledger'], 'readback', lambda t=t: t['ledger'].note(
                    'readback', caught_ended(t['row']['fd'], proc_what(t, 'checked'))).outcome)
                result = ('unchecked' if r.get('unchecked') else 'not_held' if r.get('fd') is None
                          else 'ended' if status is True
                          else 'alive' if status is False else 'unreadable')
                row = {'pid': r['pid'], 'start': r['start'], 'role': r.get('role', ''), 'signals': t['signals'],
                       'result': result}
                steps['processes'].append(row)
                if result == 'alive':
                    problems.append(f'process {row["pid"]} ({row["role"]}) did not end')
            # D1: each process's ledger entries (an unreadable pidfd is never an ended process). P5 (PK1-R-312): every
            # ledger's lines after every sentence, all in the one sequence they happened in (Ledger.in_sequence).
            labelled: list = [(f'process {t["row"]["pid"]} ({t["row"].get("role", "")})', t['ledger']) for t in procs]
            for c in cgs:
                manager = services.get((c['name'], *c['id'])) if c['kind'] == 'scope' else None
                if manager is not None:
                    # A registered service: the manager must answer it stopped with no restart pending (C5FIX-356).
                    s = next(x for x in self.services() if (x['name'], x.get('dev'), x.get('ino')) == (c['name'], *c['id']))
                    last: dict = {}

                    def stopped(s=s, last=last, ledger=c['ledger']):
                        answer = guarded(ledger, 'readback', lambda: self.service_stopped(s, ledger))
                        if answer is None:
                            return False
                        done, last['view'] = answer
                        return done
                    got = Deadline.after(SCOPE_STOP_S).earliest(bound).wait(stopped, 0.1)
                    manager['readback'] = last.get('view')
                    manager['readback_result'] = 'stopped' if got.ok else ('late' if got.value else 'unconfirmed')
                    if got.ok and (manager.get('result') == 'not stopped: not proven ours'
                                   or (last.get('view') or {}).get('proven_ours') is False):
                        # FIX6-N3: a loaded unit of no proven origin ends the wait at once, but its stop stage's fault
                        # (`identity_unrecorded`) fails the proof: the row never says the object stopped.
                        manager['readback_result'] = 'not proven ours'
                    if not got.ok:
                        problems.append(f'service {c["name"]}: the manager does not answer it stopped with no restart '
                                        f'pending within the cleanup ({manager["readback_result"]}): {last.get("view")}')
                seen = guarded(c['ledger'], 'readback', lambda c=c: read(c, 'readback'))
                state = seen.outcome if seen is not None else 'unreadable'
                row = {'path': c['path'], 'role': c['role'], 'registered_id': list(c['id']), 'actions': c['actions'],
                       'result': state}
                if manager is not None:
                    row['manager'] = manager
                if c['kind'] == 'scope':
                    row['name'] = c['name']
                    steps['scopes'].append(row)
                else:
                    steps['cgroups'].append(row)
                label = f'{c["kind"]} {c["name"] or c["path"]}'
                if state == 'populated':
                    problems.append(f'{label} cgroup {c["path"]} is still populated')
                # D1: then every ledger entry, in order; after every still-populated sentence (M4T03A-201).
                labelled.append((label, c['ledger']))
            for s in self.scopes:
                if s.get('cgroup') and s.get('ino') is not None:
                    continue
                # Registered before systemd-run made it: no cgroup of ours to look at. Only the manager answering that no
                # such unit is loaded (it never started, or it stopped and its cgroup went with it) proves it empty.
                last: dict = {}
                ledger = ledger_of(s)

                def unloaded(name=s['name'], ledger=ledger):
                    raw, fault = caught_manager('unit show', lambda: self.scope_state(name))
                    last['state'] = raw
                    # P1 (PK1-R-314): every answer checked when it is read; a Fault stays, a later answer never removes it
                    checked = answer('show', raw, fault, ('load_state', 'control_group?', 'invocation_id?'))
                    ledger.add('readback', fault or (checked if isinstance(checked, Fault) else None))
                    return self.not_loaded(raw)
                # DC-R23c item 3 (M4T03R23-403): a readback that completed after the bound is not proven unloaded.
                got = Deadline.after(SCOPE_STOP_S).earliest(bound).wait(unloaded, 0.1)
                state = last['state']
                row = {'name': s['name'], 'role': s['role'], 'cgroup': None, 'stop': stops.get(s['name']), 'show': state}
                if got.ok:
                    row['result'] = 'not_loaded'
                elif got.value:
                    row['result'] = 'late'
                    problems.append(f'scope {s["name"]} was read back unloaded only {round(got.late, 3)} s after the '
                                    'cleanup deadline: not proven within it')
                else:
                    row['result'] = 'unconfirmed'
                    problems.append(f'scope {s["name"]} was registered without its cgroup and the manager does not '
                                    f'confirm that no such unit is loaded: {state}')
                steps['scopes'].append(row)
            labelled.extend((f'scope {name}', ledger) for name, ledger in named.items())
            for u, step, ledger in zip(self.units, steps['units'], unit_ledgers):
                if u.get('group'):
                    cg = u.get('cgroup')
                    if cg:
                        seen = guarded(ledger, 'readback', lambda cg=cg, u=u, ledger=ledger: ledger.note(
                            'readback', caught_cgroup_state(cg, (u['dev'], u['ino']))))
                        state = ('unreadable: the read did not complete' if seen is None
                                 else seen.outcome if seen.fault is None else f'unreadable: {seen.fault.render()}')
                    else:
                        state = 'unknown'
                    step['cgroup_result'] = state
                    # A dead private manager cannot answer stop. The recorded cgroup's empty/removal proof still can.
                    if state not in ('empty', 'removed', 'replaced'):
                        problems.append(f'unit {u["name"]}: stop unproven ({state}, {step.get("stderr")})')
                labelled.append((f'unit {u["name"]}', ledger))
            problems.extend(Ledger.in_sequence(labelled))
            return problems
        # DC-R23c item 3 (M4T03R23-403): the readbacks count only if they completed by the deadline; a pass whose
        # readbacks came late is unproven, also without a cancel event, and the caller's retry runs another pass.
        verified = bound.call(readbacks, success=lambda found: not found)
        if not verified.ok and not problems:
            problems.append(f'the cleanup readbacks completed {round(verified.late or 0, 3)} s after its deadline')
        if interrupted():
            return aborted()
        if not problems:
            for r in self.roots:
                if interrupted():
                    return aborted()
                ledger = Ledger()
                # The boundary records every fault of the removal in order: a close that failed is entered as it
                # happened, after the fault it interrupted (Ledger.guarded, DC-PK1-LIFE M3).
                removed = guarded(ledger, 'remove', lambda r=r: self.remove_registered_root(r), 'root not removed')
                steps['roots'].append({'path': r['path'],
                                       'result': removed or 'error: the step did not complete'})
                if removed is not None and removed not in ('removed', 'absent'):
                    problems.append(f'root {r["path"]}: {removed}')
                problems.extend(ledger.lines(f'root {r["path"]}'))
        else:
            steps['roots'] = [{'path': r['path'], 'result': 'kept_for_diagnosis'} for r in self.roots]
        return {'ok': not problems, 'problems': problems, 'steps': steps,
                'elapsed_s': round(time.monotonic() - t0, 3)}

    def group_teardown(self, deadline: float, cancel=None) -> dict:
        """ADR-042 decision 4 step 2, for the release group only. The full cleanup above is unchanged.

        Order: product cancel (attempt cgroups) -> stop host/client/driver units -> stop the outer
        scope through the real manager and verify -> remove drop-ins, the slice and roots.
        cgroup.kill is the product-cancel action and the fallback after the outer scope's manager
        stop. It is not applied to a unit whose stop left the cgroup populated: that stop is
        unproven, the group stays registered, and the later full cleanup finishes it. A unit with
        a recorded identity is stopped by name only while `ours_to_stop` holds (DC-LOW24-CLEANUP-3
        E1, fix 5c); a show that did not complete or a record without its InvocationID fails the proof.

        DC-LOW24-CLEANUP-3 E2 (FIX5C-N3, FIX6-N2): each object's step (an attempt cgroup's cancel, a unit's or a
        scope's stop, a process's SIGKILL, a root's removal) runs inside its own fault boundary (`guarded`). An
        OSError or SubprocessError that left it is that object's fault, named with the step its primitive named (else
        `unhandled <type> in group_teardown`) in the problems, and the teardown goes on with the next object; the proof
        is then not ok. A process is polled and signalled through the caught forms (E3): a poll or a signal that
        failed is its fault, never an end, and it is not waited for.
        """
        t0 = time.monotonic()
        self._cleanup_deadline = deadline
        bound = Deadline(deadline)
        steps: dict = {'order': [], 'cgroups': [], 'units': [], 'scopes': [], 'processes': [], 'roots': []}
        problems: list[str] = []
        verdicts: list = []  # P2: every stop_proven verdict of the group; forget_proven takes their Proven
        self.group_proven = None

        def interrupted():
            return bound.expired() or (cancel is not None and cancel.is_set())

        def aborted():
            return {'ok': False, 'problems': problems + ['cleanup interrupted or deadline reached'], 'steps': steps,
                    'elapsed_s': time.monotonic() - t0}

        def guarded(ledger: Ledger, phase: str, work, what: str = 'step did not complete'):
            """E2: one object's step; an exception that left it is that object's fault, never the teardown's end (the
            one boundary, Ledger.guarded: every fault of the step in order, DC-PK1-LIFE M3)."""
            return ledger.guarded(phase, work, 'group_teardown', what)

        def read(ledger: Ledger, phase: str, path: str, ident) -> Observation:
            """M3 (PK1-R-105): one state read through its caught form; every fault of it to `ledger`, in order."""
            return ledger.note(phase, caught_cgroup_state(path, ident))

        def stopped_by(ledger: Ledger, call) -> dict:
            """A stop through the manager (`call`, a `self.systemctl` of a literal stop list) as a caught call: a stop
            that did not complete (a timeout, an exec failure) is a fault in the ledger, named `unit stop`."""
            answer, fault = caught_manager('unit stop', call)
            ledger.add('stop', fault)
            return answer

        def stop_unit(u, ledger):
            ident = (u['dev'], u['ino']) if u.get('cgroup') and u.get('ino') is not None else None
            seen = read(ledger, 'stop', u['cgroup'], ident) if ident else None
            state = seen.outcome if seen is not None else None
            shown = shown_after = None
            if seen is not None and seen.fault is not None and not seen.confirmed:
                # DC-2 D2 beside E1: unreadable without a match of the registered dev/inode: not ours to stop.
                stopped = {'exit': None, 'result': f'unreadable: {seen.fault.render()}'}
            elif state in ('removed', 'replaced'):
                stopped = {'exit': 0, 'result': state}
            elif u.get('cgroup'):
                # DC-LOW24-CLEANUP-3 E1 (fix 5c): a unit with a recorded identity is stopped by name only while
                # `ours_to_stop` holds for its record and the manager's answer. A refusal is named in its step; a show
                # that did not complete or a record without an InvocationID fails the proof.
                raw, fault = caught_manager('unit show', lambda: self.scope_state(u['name'], u['runtime_dir'],
                                                                                  props=PROPS + ',SubState'))
                shown = Answer.view(raw, SHOW_ROW)
                # P1 (PK1-R-300, PK1-R-314): the first answer checked for every field the decision reads; a Fault is
                # the unit's fault at once, and the unit is then not stopped by name (its proof fails).
                first = unit_answer(raw, fault, u)
                if isinstance(first, Answer) and ours_to_stop(u, first):
                    stopped = stopped_by(ledger, lambda: self.systemctl(['stop', u['name']], u['runtime_dir']))
                    # DC-PK1-LIFE M2, N2, P2 (PK1-R-101, PK1-R-203): stop_proven decides; a stop the manager refused, or
                    # of an invocation it showed unsettled, is proven only by its checked answer after the stop.
                    again = {}
                    verdict = stop_proven(u, first, stopped, lambda: again.setdefault('raw', caught_manager(
                        'unit show', lambda: self.scope_state(u['name'], u['runtime_dir'], props=SERVICE_PROPS))))
                    if 'raw' in again:
                        shown_after = Answer.view(again['raw'][0], AFTER_ROW)
                    verdicts.append(verdict)
                    ledger.add('stop', verdict if isinstance(verdict, Fault) else None)
                else:
                    stopped = {'exit': None, 'result': 'not stopped: not proven ours'}
                    # N2, P1 (PK1-R-203, PK1-R-300): an answer that did not complete, exited non-zero or lacks a field
                    # the decision reads is a fault of its own.
                    for why in (first if isinstance(first, Fault) else None,
                                identity_unrecorded(u, loaded_answer(raw, fault))):
                        if why is not None:
                            problems.append(f'unit {u["name"]}: {why.what}: {why.render()}')
            else:  # a unit registered without an identity, of the measurement's private manager: by name, unchanged
                stopped = stopped_by(ledger, lambda: self.systemctl(['stop', u['name']], u['runtime_dir']))
            step = {'name': u['name'], 'role': u.get('role', ''), 'stopped_mono': time.monotonic(), **stopped}
            if shown is not None:
                step['show'] = shown
            if shown_after is not None:
                step['show_after_stop'] = shown_after
            if ident:
                after = read(ledger, 'stop', u['cgroup'], ident)
                step['cgroup_result'] = after.recorded()
                if after.outcome not in ('empty', 'removed', 'replaced'):
                    problems.append(f'unit {u["name"]}: stop unproven ({after.recorded()}, {step.get("stderr")})')
            elif stopped.get('exit') != 0:
                problems.append(f'unit {u["name"]}: stop unproven ({step.get("stderr")})')
            steps['units'].append(step)

        def stop_scope(s, fallback, ledger):
            rt = self.real_env.get('XDG_RUNTIME_DIR', '')
            if s.get('cgroup') and s.get('ino') is not None:
                ident = (s['dev'], s['ino'])
                seen = read(ledger, 'stop', s['cgroup'], ident)
                if seen.fault is not None and not seen.confirmed:  # DC-2 D2: not ours to stop by name
                    stopped = {'exit': None, 'result': f'unreadable: {seen.fault.render()}'}
                elif seen.outcome in ('removed', 'replaced'):
                    stopped = {'exit': 0, 'result': seen.outcome}
                else:
                    stopped = stopped_by(ledger, lambda: self.systemctl(['stop', s['name']], rt))
                    # DC-PK1-LIFE N2, P2 (PK1-R-204, PK1-R-301): a scope has no answer before its stop, so its stop is
                    # proven only by ONE checked answer after it that the recorded invocation is gone (a merged start
                    # that left it active/running is a Fault); never by the stop's exit 0 alone.
                    again = {}
                    verdict = stop_proven(s, NOT_ASKED, stopped, lambda: again.setdefault('raw', caught_manager(
                        'unit show', lambda: self.scope_state(s['name'], props=SERVICE_PROPS))))
                    verdicts.append(verdict)
                    ledger.add('stop', verdict if isinstance(verdict, Fault) else None)
                    if 'raw' in again:
                        stopped = {**stopped, 'show_after_stop': Answer.view(again['raw'][0], AFTER_ROW)}
                after = read(ledger, 'stop', s['cgroup'], ident)
                row = {'name': s['name'], 'role': s.get('role', ''), 'path': s['cgroup'], 'stop': stopped,
                       'stopped_mono': time.monotonic(), 'result': after.recorded(),
                       'registered_id': [s['dev'], s['ino']]}
                if fallback and (after.outcome == 'populated' or (after.outcome == 'unreadable' and after.confirmed)):
                    killed = ledger.note('kill', caught_cgroup_kill(s['cgroup'], ident))
                    row['fallback_cgroup_kill'] = killed.recorded()
                    end = Deadline.after(KILL_GRACE).earliest(bound)
                    while read(ledger, 'drain', s['cgroup'], ident).outcome == 'populated' and not end.expired() \
                            and not interrupted():
                        end.sleep(0.05)
                    after = read(ledger, 'stop', s['cgroup'], ident)
                    row['result'] = after.recorded()
                if after.outcome == 'populated':
                    problems.append(f'scope {s["name"]} cgroup {s["cgroup"]} is still populated')
            else:
                stopped = stopped_by(ledger, lambda: self.systemctl(['stop', s['name']], rt))
                last: dict = {}

                def unloaded():
                    raw, fault = caught_manager('unit show', lambda: self.scope_state(s['name']))
                    last['state'] = raw
                    # P1 (PK1-R-314): every answer checked when it is read; a Fault stays, a later answer never removes it
                    checked = answer('show', raw, fault, ('load_state', 'control_group?', 'invocation_id?'))
                    ledger.add('readback', fault or (checked if isinstance(checked, Fault) else None))
                    return self.not_loaded(raw)
                # DC-R23c item 3 (M4T03R23-403): a readback that completed after the bound is not proven unloaded.
                got = Deadline.after(SCOPE_STOP_S).earliest(bound).wait(unloaded, 0.1, until=interrupted)
                state = last['state']
                row = {'name': s['name'], 'role': s.get('role', ''), 'cgroup': None, 'stop': stopped,
                       'show': state, 'stopped_mono': time.monotonic()}
                if got.ok:
                    row['result'] = 'not_loaded'
                elif got.value:
                    row['result'] = 'late'
                    problems.append(f'scope {s["name"]} was read back unloaded only {round(got.late, 3)} s after the '
                                    'teardown deadline: not proven within it')
                else:
                    row['result'] = 'unconfirmed'
                    problems.append(f'scope {s["name"]} was registered without its cgroup and the manager does not '
                                    f'confirm that no such unit is loaded: {state}')
            steps['scopes'].append(row)

        def unit_step(u):
            ledger = Ledger()
            if guarded(ledger, 'stop', lambda: stop_unit(u, ledger) or True) is None:
                steps['units'].append({'name': u['name'], 'role': u.get('role', ''), 'stopped_mono': time.monotonic(),
                                       'exit': None, 'result': 'error: the stop step did not complete'})
            problems.extend(ledger.lines(f'unit {u["name"]}'))

        def scope_step(s, fallback):
            ledger = Ledger()
            if guarded(ledger, 'stop', lambda: stop_scope(s, fallback, ledger) or True) is None:
                steps['scopes'].append({'name': s['name'], 'role': s.get('role', ''), 'path': s.get('cgroup'),
                                        'stopped_mono': time.monotonic(),
                                        'result': 'error: the stop step did not complete'})
            problems.extend(ledger.lines(f'scope {s["name"]}'))

        steps['order'].append('product_cancel')
        attempt = [c for c in self.cgroups if c.get('role') in ('attempt', 'attempt-cgroup')]
        attempt += [{'path': s['cgroup'], 'dev': s['dev'], 'ino': s['ino'], 'role': s.get('role'), 'name': s.get('name')}
                    for s in (*self.units, *self.scopes)
                    if s.get('role') in ('attempt', 'attempt-cgroup') and s.get('cgroup') and s.get('ino') is not None]
        if not attempt:
            steps['product_cancel'] = {'result': 'none'}
        else:
            actions = []

            def cancel_one(c, action, ledger):
                ident = (c['dev'], c['ino'])
                seen = read(ledger, 'cancel', c['path'], ident)
                action['before'] = seen.recorded()
                # D2: populated, or unreadable after the dev/inode matched under that read's own descriptor.
                if seen.outcome == 'populated' or (seen.outcome == 'unreadable' and seen.confirmed):
                    action['cgroup.kill'] = ledger.note('cancel', caught_cgroup_kill(c['path'], ident)).recorded()
                    end = Deadline.after(KILL_GRACE).earliest(bound)
                    while read(ledger, 'cancel', c['path'], ident).outcome == 'populated' and not end.expired() \
                            and not interrupted():
                        end.sleep(0.05)
                    after = read(ledger, 'cancel', c['path'], ident)
                    action['after'] = after.recorded()
                    if after.outcome == 'populated':
                        problems.append(f'attempt cgroup {c["path"]} still populated after product cancel')
                else:
                    action['after'] = seen.recorded()
            for c in attempt:
                if interrupted():
                    return aborted()
                ledger = Ledger()
                action = {'path': c['path'], 'role': c.get('role'), 'before': 'error: the step did not complete'}
                guarded(ledger, 'cancel', lambda c=c, action=action, ledger=ledger: cancel_one(c, action, ledger))
                action.setdefault('after', 'error: the step did not complete')
                action['ended_mono'] = time.monotonic()  # M4T03R1-008: when `after` was read
                actions.append(action)
                problems.extend(ledger.lines(f'attempt cgroup {c["path"]}'))
            steps['product_cancel'] = {'result': 'done', 'cgroups': actions}

        late = ('slice', 'drop-in', 'dropin')
        host_scope_roles = {'host', 'client', 'driver', 'tui'}
        early_units = [u for u in self.units if (u.get('role') or '') not in late]
        late_units = [u for u in self.units if u not in early_units]
        host_scopes = [s for s in self.scopes if s.get('role') in host_scope_roles]
        late_scopes = [s for s in self.scopes if s.get('role') in late]
        outer_scopes = [s for s in self.scopes if s not in host_scopes and s not in late_scopes]

        steps['order'].append('stop_units')
        for u in early_units:
            if interrupted():
                return aborted()
            unit_step(u)
        for s in host_scopes:
            if interrupted():
                return aborted()
            scope_step(s, True)

        steps['order'].append('stop_outer')
        for s in outer_scopes:
            if interrupted():
                return aborted()
            scope_step(s, True)

        def kill(p, row, ledger):
            """SIGKILL through the pidfd, then the wait for its end (E3): True ended, False running, None unknown."""
            fd = p.get('fd')
            if fd is None:
                return True

            def polled():
                return ledger.note('SIGKILL', caught_ended(fd, f'process {p["pid"]} not checked')).outcome
            done = polled()
            if done is False:
                sent = ledger.note('SIGKILL', caught_send(fd, signal.SIGKILL, f'process {p["pid"]} not signalled'))
                if sent.outcome == 'signalled':
                    row['signals'].append('SIGKILL')
                end = Deadline.after(KILL_GRACE).earliest(bound)
                while done is False and sent.fault is None and not end.expired() and not interrupted():
                    end.sleep(0.05)
                    done = polled()
            return done
        for p in self.processes:
            if interrupted():
                return aborted()
            ledger = Ledger()
            row = {'pid': p['pid'], 'start': p['start'], 'role': p.get('role', ''), 'signals': []}
            done = guarded(ledger, 'SIGKILL', lambda p=p, row=row, ledger=ledger: kill(p, row, ledger))
            row.update(result='not_held' if p.get('fd') is None else 'ended' if done is True
                       else 'alive' if done is False else 'unreadable',
                       ended_mono=time.monotonic())  # M4T03R1-008: when `result` was read
            steps['processes'].append(row)
            if done is False:
                problems.append(f'process {row["pid"]} ({row["role"]}) did not end')
            problems.extend(ledger.lines(f'process {row["pid"]} ({row["role"]})'))

        if interrupted():
            return aborted()
        # DC-PK1-LIFE M4 (PK1-R-102): the late units and scopes (drop-ins, the slice) are registered objects of their
        # own: an earlier object's fault never removes their stop. Only keeping the roots for diagnosis depends on it.
        steps['order'].append('remove')
        for u in late_units:
            if interrupted():
                return aborted()
            unit_step(u)
        for s in late_scopes:
            if interrupted():
                return aborted()
            scope_step(s, True)
        if problems:
            steps['roots'] = [{'path': r['path'], 'result': 'kept_for_diagnosis'} for r in self.roots]
        else:
            for r in self.roots:
                if interrupted():
                    return aborted()
                ledger = Ledger()
                removed = guarded(ledger, 'remove', lambda r=r: self.remove_registered_root(r), 'root not removed')
                steps['roots'].append({'path': r['path'], 'result': removed or 'error: the step did not complete'})
                if removed is not None and removed not in ('removed', 'absent'):
                    problems.append(f'root {r["path"]}: {removed}')
                problems.extend(ledger.lines(f'root {r["path"]}'))
        # DC-R23c item 3: the last readbacks after the last interrupted() check count only if they completed by the
        # deadline (as in cleanup); a late one leaves the group unproven for the full cleanup.
        verified = bound.call(lambda: list(problems), success=lambda found: not found)
        if not verified.ok and not problems:
            problems.append(f'the group teardown completed {round(verified.late or 0, 3)} s after its deadline')
        self.group_proven = proven_all(verdicts, problems)  # P2: what forget_proven takes
        return {'ok': not problems, 'problems': problems, 'steps': steps,
                'elapsed_s': round(time.monotonic() - t0, 3)}

    def remove_registered_root(self, row) -> str:
        """remove_root for one manifest row (DC-LOW18-ROOTS). A legacy manifest, a missing identity, a protected path
        or a path outside the scratch allow-list keeps the directory and is not a successful removal. An OSError of
        the resolves (`root resolve`) or of a root's or its parent's close is raised (cleanup bounds it, R-601)."""
        path = row['path'] if isinstance(row, dict) else str(row)
        if getattr(self, 'legacy_manifest', False):
            return 'not_proven: legacy manifest has no protected_paths'
        try:
            refusal = self.root_refusal(path)
        except OSError as exc:
            raise at_step(exc, 'root resolve')
        if refusal:
            return f'refused: {refusal}'
        if not isinstance(row, dict) or row.get('dev') is None or row.get('ino') is None:
            return 'not_proven: root has no identity'
        return remove_root(Path(path), (row['dev'], row['ino']))

    @staticmethod
    def not_loaded(state: dict) -> bool:
        """P1: the manager's checked answer that no unit is loaded at the name: exit 0, LoadState not-found, no
        ControlGroup and no InvocationID."""
        shown = answer('show', state, None, ('load_state', 'control_group?', 'invocation_id?'))
        return isinstance(shown, Answer) and shown.load_state == 'not-found' and not shown.control_group \
            and not shown.invocation_id

    def close(self) -> list[Fault]:
        """Release every registered pidfd, each close in its own boundary (LOW24-R-650, `release_rows`): never
        raises; the faults (`pidfd close`) are returned in order, for the caller's record."""
        return release_rows(self.processes)


def release_rows(rows) -> list[Fault]:
    """os.close of each row's pidfd (`fd`), each in its own boundary (LOW24-R-650, FIX6-N1). Linux releases a descriptor
    whatever its close returns, so a failed one is not retried, its row holds nothing any more and the later rows are
    still released. Never raises; the faults (`pidfd close`) are returned in order, for the caller's record."""
    faults = []
    for row in rows:
        fd, row['fd'] = row.get('fd'), None
        if fd is None:
            continue
        try:
            os.close(fd)
        except OSError as exc:
            faults.append(Fault(f'pidfd of {row["pid"]} not released', 'pidfd close', exc.errno, str(exc)))
    return faults


class _Refused(str):
    """send's 'denied', carrying the PermissionError of pidfd_send_signal (caught_send names its errno)."""
    exc: OSError | None = None


def send(held, sig) -> str:
    """Signal one process through a pidfd `verify` held for it (DC-PK1-LIFE N1, lead ruling Q-N1): the identity it
    verified, or nobody. Anything else (None, a raw pidfd or any other int, a Refused) is refused at run time,
    'not_held', before any poll or signal. A failed readiness poll is raised at the step `pidfd poll`, any other failed
    signal at `signal` (type and errno unchanged).

    DC-PK1-LIFE P7 (PK1-R-317): before it signals, the descriptor must still name the process verify held: its
    /proc/self/fdinfo `Pid:` is the claim's pid (`held_pid`), else 'not_held' (a number closed and reused for another
    process is never signalled); a failed fdinfo read is raised at the step `pidfd fdinfo`."""
    if type(held) is not Verified:
        return 'not_held'
    fd = held
    try:
        done = ended(fd)
    except OSError as exc:
        raise at_step(exc, 'pidfd poll')
    if done:
        return 'ended'
    if held_pid(fd) != held.claim.pid:  # P7 (PK1-R-317): the descriptor no longer names the verified process
        return 'not_held'
    try:
        signal.pidfd_send_signal(fd, sig)
        return 'signalled'
    except ProcessLookupError:
        return 'ended'
    except PermissionError as exc:
        refused = _Refused('denied')
        refused.exc = exc
        return refused
    except OSError as exc:
        raise at_step(exc, 'signal')


def caught_send(fd, sig, what: str = 'process not signalled') -> Observation:
    """send for cleanup and reap (DC-LOW24-CLEANUP-3 E3): never raises. 'ended' only when the pidfd reports the end
    or the signal finds no process (ESRCH); a failed poll is the fault `pidfd poll`, a refused or failed signal the
    fault `signal`: the process is then neither signalled nor counted ended."""
    try:
        result = send(fd, sig)
    except OSError as exc:
        at = getattr(exc, 'cgroup_at', None)
        fault = Fault(what, at.step if at is not None else '', exc.errno, str(exc))
        return Observation('error', fault, False, (fault,))
    if result == 'denied':
        exc = getattr(result, 'exc', None)
        fault = Fault(what, 'signal', getattr(exc, 'errno', None), str(exc) if exc is not None else 'denied')
        return Observation('denied', fault, False, (fault,))
    return Observation(result, None, False)


def _list_dirfd(fd: int) -> list[str]:
    """Names in a directory we already hold. os.listdir has no dir_fd; the /proc link is that descriptor. A listing that
    fails is raised with its step, `root entry list` (DC-PK1-LIFE N3, PK1-R-207)."""
    try:
        return [n for n in os.listdir(f'/proc/self/fd/{fd}') if n not in ('.', '..')]
    except OSError as exc:
        raise at_step(exc, 'root entry list')


class _Unproven(Exception):
    """fchmod of a directory we hold failed. remove_root keeps the root and does not raise."""


def _open_dir(fd: int, name: str) -> tuple[int, bool]:
    """Open one directory entry. A 0o000 directory is chmod'd through the parent first (the owner can).

    The entry is a directory, never a symlink: chmod with dir_fd and follow_symlinks=False raises ValueError on a
    symlink (Python 3.14, LOW18-R-200). The bool is true when this call changed the mode."""
    flags = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW
    try:
        return os.open(name, flags, dir_fd=fd), False
    except PermissionError:
        pass
    except OSError as exc:  # DC-PK1-LIFE N5: each failure by its step
        raise at_step(exc, 'root entry open')
    try:
        os.chmod(name, 0o700, dir_fd=fd, follow_symlinks=False)
    except OSError as exc:
        raise at_step(exc, 'root entry chmod')
    try:
        return os.open(name, flags, dir_fd=fd), True
    except OSError as exc:
        raise at_step(exc, 'root entry open')


def _one_mount(fd: int, dev: int) -> bool:
    """False when any directory entry is on another device. Nothing is deleted while this is still running.

    A directory that cannot be opened (mode 0o000) is not a second device. It is opened after a temporary chmod and
    the mode is put back, so a scan that then finds a real mount boundary has not left the tree writable."""
    for name in _list_dirfd(fd):
        try:
            st = os.stat(name, dir_fd=fd, follow_symlinks=False)
        except OSError as exc:  # DC-PK1-LIFE N5 (the matrix's root cells): named, never a mount boundary
            raise _Unproven(f'an entry was not checked: {_rendered(at_step(exc, "root entry stat"))}') from exc
        if st.st_dev != dev:
            return False
        if stat.S_ISDIR(st.st_mode):
            old = stat.S_IMODE(st.st_mode)
            try:
                child, changed = _open_dir(fd, name)
            except OSError as exc:  # N5: its open or the chmod that lets it open, named, never a mount boundary
                raise _Unproven(f'an entry was not opened: {_rendered(exc)}') from exc
            failed, restored = False, None
            try:
                if not _one_mount(child, dev):
                    failed = True
            finally:
                kept = release(child, 'root entry close')
                if changed:  # N5: a mode not put back is entered when it happens, after the close before it
                    restored = released(lambda: os.chmod(name, old, dir_fd=fd, follow_symlinks=False),
                                        'root entry chmod', f'the mode of entry {name} not restored')
            if kept is not None:  # entered in the caller's ledger (N3); the root is kept for this pass
                raise _Unproven(f'an entry was not released: {kept.render()}')
            if restored is not None:
                raise _Unproven(f'the mode of an entry was not restored: {restored.render()}')
            if failed:
                return False
    return True


def _rm_fd(fd: int) -> None:
    """Delete the contents of `fd`. The directory itself is left to the caller, which re-checks it through its parent.

    A non-directory is unlinked and never chmod'd (LOW18-R-200): unlink needs only the parent's permissions, and
    chmod(dir_fd=, follow_symlinks=False) raises ValueError on a symlink. A subdirectory is fchmod'd to 0o700 on the
    opened descriptor before the recursion (LOW18-R-201). An fchmod failure raises _Unproven; remove_root reports
    not proven and does not let it escape."""
    for name in _list_dirfd(fd):
        st = os.stat(name, dir_fd=fd, follow_symlinks=False)
        if not stat.S_ISDIR(st.st_mode):
            os.unlink(name, dir_fd=fd)
            continue
        child, _changed = _open_dir(fd, name)
        try:
            try:
                os.fchmod(child, 0o700)
            except OSError as exc:
                at_step(exc, 'root entry fchmod')
                raise _Unproven(f'could not restore write permission: {_rendered(exc)}') from exc
            _rm_fd(child)
        finally:
            kept = release(child, 'root entry close')  # N3 (PK1-R-251): after the fchmod or the listing it ends
        if kept is not None:  # entered in the caller's ledger; the root is kept for this pass
            raise _Unproven(f'an entry was not released: {kept.render()}')
        os.rmdir(name, dir_fd=fd)


def _rendered(exc: OSError) -> str:
    """`step=<step>; errno=<NAME>: <message>` of an OSError, the parts that are known (Fault.render)."""
    return observed(exc, None, '').fault.render()


def remove_root(path: Path, identity=None) -> str:
    """Remove one registered test root by the inode bound at registration (DC-LOW18-ROOTS).

    The root is opened O_DIRECTORY|O_NOFOLLOW and fstat'd. Contents are removed through that descriptor, never by
    walking the path again. The directory itself is removed only after its parent's descriptor still names the same
    inode. A missing identity, a mismatch, or another mount inside the tree keeps the root. A failed close of an
    entry is an `error:` result; one of the root's or its parent's descriptor is raised. In a caught call each names
    its step (`root entry close`, `root close`, `root parent close`; `release`)."""
    if identity is None:
        return 'not_proven: root has no identity'
    try:
        want = (int(identity[0]), int(identity[1]))
    except (TypeError, ValueError, IndexError):
        return 'not_proven: root has no identity'
    path = Path(path)
    # DC-PK1-LIFE M3 (PK1-R-105): each descriptor is closed in its own boundary; in a caught call a close that fails
    # is entered as it happened and never replaces the result or the fault before it. A failed close of the root's or
    # its parent's descriptor keeps the root unproven for this pass.
    try:
        fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    except FileNotFoundError:
        return 'absent'
    except OSError as exc:
        return f'not_proven: {exc}'
    try:
        result = _emptied(fd, want)
    finally:
        failed = release(fd, 'root close')
    if result is not None:
        return result
    if failed is not None:
        return f'error: {failed.render()}'
    try:
        pfd = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
    except OSError as exc:
        return f'not_proven: {exc}'
    try:
        result = _removed_beneath(pfd, path.name, want)
    finally:
        failed = release(pfd, 'root parent close')
    if failed is not None and result in ('removed', 'absent'):
        return f'error: {failed.render()}'
    return result


def _emptied(fd: int, want) -> str | None:
    """remove_root beneath the root's own descriptor: its identity checked, the mount boundary scanned, its contents
    removed, its identity checked again. None when the root is emptied (the caller removes it through its parent),
    else why not; never raises an OSError of its own (`root identity check` names an fstat that failed)."""
    try:
        st = _root_identity(fd)
        if (st.st_dev, st.st_ino) != want:
            return 'not_proven: root identity changed'
        if not _one_mount(fd, st.st_dev):
            return 'not_proven: mount boundary inside the root'
        try:
            os.fchmod(fd, 0o700)  # the inode we hold, not whatever the path names now
        except OSError as exc:  # N3 (PK1-R-207): named, never swallowed; the root stays for the next pass
            at_step(exc, 'root fchmod')
            return f'not_proven: could not restore write permission: {_rendered(exc)}'
        _rm_fd(fd)
        st = _root_identity(fd)
        if (st.st_dev, st.st_ino) != want:
            return 'not_proven: root identity changed'
    except _Unproven as exc:
        return f'not_proven: {exc}'
    except OSError as exc:
        return f'error: {_rendered(exc)}'
    return None


def _root_identity(fd: int):
    try:
        return os.fstat(fd)
    except OSError as exc:
        raise at_step(exc, 'root identity check')


def _removed_beneath(pfd: int, name: str, want) -> str:
    """The emptied root removed through its parent's descriptor, after that entry is still the root's inode."""
    try:
        try:
            st = os.stat(name, dir_fd=pfd, follow_symlinks=False)
        except FileNotFoundError:
            return 'absent'
        if (st.st_dev, st.st_ino) != want or not stat.S_ISDIR(st.st_mode):
            return 'not_proven: root identity changed'
        os.rmdir(name, dir_fd=pfd)
        return 'removed'
    except OSError as exc:
        return f'error: {exc}'


"""ADR-042 decision 3 `backfill`: the orchestrator's own observation of one upgraded clone (CR:317, M4T03R-203/-306/-502).

One subcase per clone of fixture_verify step 6, both on the service path (the installed release hoh, its hoh-host@ unit,
systemd's Restart=on-failure after a crash):

- t0 is CLOCK_MONOTONIC before the first client call (`hoh attach <ended run> --output json`); the client's exit and
  stderr are facility observations only (its 10 s wait is not the 30 s bound; not ended within 120 s is a facility FAIL);
- first ready: this orchestrator polls `<p>/.hoh/host.json` (a live process: pid and start time) and `GET /healthz`
  every 50 ms; the first 200 is ready;
- host.log is held as segment inodes (backfill_log.HostLog); the normal clone records when the `index_ready=true` line
  was read; the kill clone SIGKILLs the identity-checked host through a pidfd at the first progress line with
  0 < indexed_through < target_watermark, then waits for the restarted host's identity, `reconcile.completed` on SSE
  (kill->reconcile, an upper bound), `/healthz` (kill->ready) and its first `ui.backfill.begin`, rereads the whole
  stream and applies the resume criteria;
- after the host stopped, candidate_readback's invariants and index digest at the fixture's largest seq.

The release entry first makes each clone the fixture's own project (`rebind`, lead decision D-R3-1, clone_project.py):
before the clone's host first starts, its one projects row is moved to the clone's path in one recorded UPDATE
(`project_row` in the record); after each host start the store still holds only that project and host.json names it.
Then, still before the first client call, the clone's outbox and receipts are read row by row (`outbox_before`, lead
decision D-R23-1; its summary in the record): the invariants compare the stopped host's rows against it, and a
snapshot whose counts are not the manifest's fails the clone without starting a host.

The release dispatcher supplies the private manager's client service and unit readback (decision 1, private.Backfill);
tests supply their own through `Launch`. Hooks exist only for tests (the delayed signal, the delayed reread, the rotation
prefill, the first-attach barrier); the release entry passes none.
"""
from __future__ import annotations
from dataclasses import dataclass, field
import http.client
import json
import os
from pathlib import Path
import signal
import time
from typing import Callable, Optional

import backfill_log
import candidate_readback
import clone_project
import deadline
import enospc
from deadline import Deadline, within
from owned import Owned, all_ended
from proc import write_json
import scale_judge

POLL_S = 0.05
FIRST_READY_S = 30.0
RECONCILE_S = 30.0
READY_S = 30.0
CLIENT_FACILITY_S = 120.0
BACKFILL_S = 600.0
HEALTHZ_S = 1.0          # one /healthz request, clamped to what is left of its bound
KILL_END_S = 30.0        # SIGKILL to the host's end (a facility wait: the bounds are judged from kill_mono)
ROUND_RESERVE_S = 20.0   # the phase's own end (its records) after the ENOSPC round, which never gets this time
CLIENT_STOP_S = 60.0     # an early exit's stop of the client, and the wait for its end
DEFAULT_SEGMENT_BYTES, DEFAULT_SEGMENTS = 8388608, 5


def mono():
    """deadline.now(), kept for the component tests (crates/hoh-app/tests/m4_backfill/service.py)."""
    return deadline.now()


def start_time(pid):
    """Field 22 of /proc/<pid>/stat (clock ticks since boot) as text; None when there is no such process."""
    try:
        stat = Path(f'/proc/{pid}/stat').read_bytes()
    except (FileNotFoundError, ProcessLookupError):
        return None
    return stat[stat.rindex(b')') + 1:].split()[19].decode()


def boot_id():
    return Path('/proc/sys/kernel/random/boot_id').read_text().strip()


def host_json(project):
    try:
        return json.loads((Path(project) / '.hoh/host.json').read_text())
    except (OSError, ValueError):
        return None


def healthz(port, dl):
    """One GET /healthz within `dl` (a Deadline): True on a 200."""
    try:
        c = http.client.HTTPConnection('127.0.0.1', port, timeout=dl.remaining())
        try:
            c.request('GET', '/healthz', headers={'Host': f'127.0.0.1:{port}'})
            return c.getresponse().status == 200
        finally:
            c.close()
    except OSError:
        return False


def observability(project):
    """The two host.log settings the host uses: the project's `[observability]`, else the defaults (CR-028)."""
    import tomllib
    try:
        config = tomllib.loads((Path(project) / '.hoh/config.toml').read_text())
    except FileNotFoundError:
        config = {}
    o = config.get('observability', {})
    return int(o.get('log_segment_bytes', DEFAULT_SEGMENT_BYTES)), int(o.get('log_segments', DEFAULT_SEGMENTS))


def wait_ready(project, since, limit, not_pid=None, poll=None):
    """Poll host.json for a live host other than `not_pid` and /healthz; {'identity', 'host', 'ready_mono',
    'late_mono'}. Ready is the completion of a 200 by `since + limit` (M4T03R23-100): each /healthz timeout is clamped to
    what is left, and an answer completed after the bound is only recorded (`late_mono`), never ready."""
    bound = Deadline(since + limit)
    identity = late = None
    while not bound.expired():
        if poll:
            poll()
        info = host_json(project)
        if info and isinstance(info.get('pid'), int) and info['pid'] != not_pid:
            start = start_time(info['pid'])
            if start is not None and not bound.expired():
                identity = (info['pid'], start, boot_id())
                got = bound.call(lambda: healthz(info['port'], Deadline(bound.end).earliest(Deadline.after(HEALTHZ_S))))
                if got.ok:
                    return {'identity': identity, 'host': info, 'ready_mono': got.at, 'late_mono': None}
                if got.value:
                    late = got.at
                    break
        bound.sleep(POLL_S)
    return {'identity': identity, 'host': None, 'ready_mono': None, 'late_mono': late}


def kill(identity):
    """SIGKILL the host named by (pid, start time) through a pidfd opened before its start time is read again; wait
    for its end (KILL_END_S, a facility wait). (kill_mono, ended_mono); never a signal to another process."""
    pid, start, _boot = identity
    fd = os.pidfd_open(pid)
    try:
        if start_time(pid) != start:
            raise ProcessLookupError(f'{pid} is no longer the host started at {start}')
        signal.pidfd_send_signal(fd, signal.SIGKILL)
        killed = deadline.now()
        # DC-R23c item 3 (M4T03R23-403): the end counts only if it was observed by KILL_END_S after the signal.
        ended = Deadline.after(KILL_END_S, killed).readable(fd)
        if not ended.ok:
            raise TimeoutError(f'host {pid} did not end within {KILL_END_S} s of SIGKILL'
                               + (f' (its end was observed {ended.late:.3f} s late)' if ended.late else ''))
        return killed, ended.at
    finally:
        os.close(fd)


def sse_reconcile(host, after, bound):
    """The receipt time of the first `reconcile.completed` after seq `after` on the host's SSE stream, received
    within `bound` (a Deadline), else None (M4T03R23-100): every socket wait is clamped to what is left of the bound and
    a line received after it does not count."""
    port, token = host['port'], host['token']
    if bound.expired():
        return None
    c = http.client.HTTPConnection('127.0.0.1', port, timeout=bound.remaining())
    try:
        c.request('GET', f'/v1/events?after={int(after)}&kinds=reconcile.completed',
                  headers={'Host': f'127.0.0.1:{port}', 'X-HoH-Token': token, 'Accept': 'text/event-stream'})
        sock = c.sock   # kept: a response that will close takes the connection over and c.sock becomes None
        if bound.expired():
            return None
        sock.settimeout(bound.remaining())
        r = c.getresponse()
        if r.status != 200:
            return None
        def received():
            seen = b''
            while not bound.expired():
                sock.settimeout(bound.remaining())
                try:
                    chunk = r.read1(65536)
                except TimeoutError:
                    return False
                if not chunk:
                    return False
                seen += chunk
                if b'reconcile.completed' in seen:
                    return True
            return False
        got = bound.call(received)
        return got.at if got.ok else None
    except (OSError, ValueError):
        return None
    finally:
        c.close()


class LaunchError(ValueError):
    """The service path could not start a client, read a unit back or stop a host: the subcase FAILS with `code`."""

    def __init__(self, code, detail):
        super().__init__(f'{code}: {detail}')
        self.code, self.detail = code, detail


@dataclass
class Launch:
    """How the subcase starts its client and reads its unit: the release dispatcher's private manager (R2) or a test's
    own manager. `client(ledger)` starts `hoh attach <run> --output json` and returns an object with `poll()` (exit
    code or None) and `result()` (exit, stderr), or None when it started nothing (component tests); `ledger` is the
    clone ledger's child for what the client start registers (DC-R23c item 1: the private manager's client unit);
    `unit(pid)` reads back the unit of a host (MainPID must be pid); `stop()` stops the host through its unit.

    The client's duties (DC-R23b item 2, M4T03R23-300): `client_stop(client)` stops it by `client_identity`, which is
    known before the start (the private manager's client unit name), also when `client()` raised partway (client None);
    `client_ended(client)` reads back True, False or None (unknown). Without them the object's own `stop()` is used and
    it has ended when `poll()` is not None; a client the subcase cannot stop and that has not ended blocks the next
    clone."""
    client: Callable[[Owned], object]
    unit: Callable[[int], dict]
    stop: Callable[[], dict]
    client_identity: object = None
    client_stop: Optional[Callable[[object], dict]] = None
    client_ended: Optional[Callable[[object], Optional[bool]]] = None


@dataclass
class Hooks:
    """Test-only timing hooks; the release entry passes none."""
    signal_delay_s: float = 0.0                       # after reading the trigger line, before the signal
    reread_after_restart_progress: bool = False       # reread only once the restarted host wrote begin and a progress
    before_restart: Optional[Callable[[], None]] = None   # once the killed host ended (the rotation prefill)
    attach_when: Optional[Callable[[], bool]] = None      # the first attach waits until this holds
    reread_now: list = field(default_factory=list)    # filled with the immediate reread's P_last, for the variant


def unit_mismatch(identity, unit, restarts=None):
    """Decision 1's identity readback: the unit's MainPID is the pid host.json announced, else BACKFILL_IDENTITY; where
    the launch reads them, the unit restarted exactly `restarts` times (0 at the first ready, 1 after the kill: a host
    that crashed and was restarted before it was ready is no clean first ready), the host in the unit's cgroup inside
    the slice (BACKFILL_IDENTITY) and its affinity within the envelope (REFERENCE_ENV_MISMATCH, category envelope)."""
    if unit.get('MainPID') != str(identity[0]):
        return [{'code': 'BACKFILL_IDENTITY', 'detail': f'unit MainPID {unit.get("MainPID")!r} is not host {identity[0]}',
                 'unit': unit}]
    bad = []
    if restarts is not None and 'NRestarts' in unit and unit['NRestarts'] != str(restarts):
        bad.append({'code': 'BACKFILL_IDENTITY', 'detail': f'the unit restarted {unit["NRestarts"]} times, not {restarts}: '
                    'an unplanned restart before this host was ready', 'unit': unit})
    if unit.get('in_slice') is False:
        bad.append({'code': 'BACKFILL_IDENTITY', 'detail': 'the host is not in its unit\'s cgroup inside the slice',
                    'unit': unit})
    if unit.get('affinity_ok') is False:
        bad.append({'code': 'REFERENCE_ENV_MISMATCH', 'category': 'envelope', 'detail': 'host affinity wider than 0-3',
                    'unit': unit})
    return bad


def records_of(log):
    found, torn = backfill_log.records(log.lines(), log.locate)
    return found, torn


def log_fields(log, found, torn, hosts, kills):
    """The record's host.log fields after the final reread: the held segments, each identity's begin and last record
    offsets, the torn fragments and the kill boundaries `attribute` accepts a torn fragment in."""
    return {'log': log.summary(),
            'offsets': {f'{i[0]}/{i[1]}': {
                'begin': next((r.offset for r in found if r.identity == i and r.kind == 'begin'), None),
                'last': max((r.offset for r in found if r.identity == i), default=None)} for i in hosts},
            'torn': torn,
            'kill_boundaries': backfill_log.kill_boundaries(found, hosts, kills)}


def subcase(name, project, launch, *, deadline=None, **kw):
    """Run one clone (`_subcase`), every helper read in it clamped to the clone's deadline (pattern a, M4T03R23-100)."""
    end = deadline or (deadline_now() + BACKFILL_S)
    with candidate_readback.budget(Deadline(end)):
        return _subcase(name, project, launch, deadline=end, **kw)


def deadline_now():
    return deadline.now()


class ClientWatch:
    """The client's end, observed and cached while the backfill runs (M4T03R23-302): `observe()` is called from every
    poll of the subcase, and the client's 120 s bound is judged by the cached time its end was first seen."""

    def __init__(self):
        self.watched = None      # the client object, once its start returned
        self.ended_at = None

    def observe(self):
        if self.watched is not None and self.ended_at is None and self.watched.poll() is not None:
            self.ended_at = deadline.now()


class Steps:
    """The serial step times of a clone (D8): one list of marks, each ending the span that began at the mark before it,
    so the spans never overlap and add up to the time since the first mark; what no step covers is `other`."""

    def __init__(self):
        self.started = self.last = deadline_now()
        self.spans = {'other': 0.0}

    def mark(self, name, at=None):
        """`name` ends now, or at the moment `at` recorded since the last mark."""
        ended = deadline_now()
        ended = sorted((self.last, ended if at is None else at, ended))[1]
        self.spans[name] = self.spans.get(name, 0.0) + ended - self.last
        self.last = ended

    def drop(self, name):
        """The step did not complete: its time is no step's."""
        self.spans['other'] += self.spans.pop(name, 0.0)


def _subcase(name, project, launch, *, kill_it, out, helper=None, fixture_readback=None, ranges=None,
             deadline=None, hooks=None, rebind=False, fixture_root=None, probe=None):
    """Run one clone. Returns its record (also written to `out`, the m4/backfill/<clone>.json path). With `rebind`
    (the release entry; needs `helper`), the clone step of D-R3-1 runs before the first client call and its checks
    after each host start; `fixture_root` is the prepared fixture's root, which the step refuses to write under.

    Everything the clone starts or holds is a duty of the clone's ledger, the one top-level `Owned` of the clone
    (DC-R23c item 1), registered before its start (DC-R23b item 2): host.log's descriptors, the host (by its unit, before
    the client that starts it), the client, and the client's own child ledger (its unit). The client creates the host
    and its child's unit (DC-R23c item 2): it is stopped first and read back ended before them. Leaving the clone,
    normally or early, stops each and then reads every one back afresh; `resources_ended` is True only when every one
    ended, and the phase starts the next clone only then (M4T03R23-300, -400).

    `probe` (M4-T10 S1, scale_probe.Probe; the release entry's normal clone only) is called at four points: during the
    rebuild right after the first ready (with the host unit's ControlGroup, whose processes its poller watches, and
    this clone's ledger, which owns that poller), after index_ready and the client's end (before the host's stop), once
    the host's stop was proven (the poller ended; DC-T10S1-CHILDREN), and after the stopped clone's readback. It records
    facts and never raises; its control Run's exact ids are counted apart by the invariants and the index digest.
    Without it every step is the one before S1 (the record also keeps `index_ready_mono`, the read time of
    index_ready=true)."""
    hooks = hooks or Hooks()
    project = Path(project)
    segment_bytes, segments = observability(project)
    rec = {'clone': name, 'project': str(project), 'kill': kill_it, 'status': 'FAIL', 'failures': [],
           'log_segment_bytes': segment_bytes, 'log_segments': segments, 'bounds_s': {
               'first_ready': FIRST_READY_S, 'kill_reconcile': RECONCILE_S, 'kill_ready': READY_S,
               'client_facility': CLIENT_FACILITY_S}}
    bad = rec['failures']
    budget = Deadline(deadline or (deadline_now() + BACKFILL_S))
    owner = Owned(f'backfill-{name}')
    log = backfill_log.HostLog(project / '.hoh', segment_bytes, segments)
    owner.register('descriptors', str(project / '.hoh/host.log*'), stop=log.close, ended=lambda: log.open_count() == 0)
    attached = [False]
    watch = ClientWatch()

    def poll_log():
        watch.observe()
        if not attached[0]:
            if hooks.attach_when is not None and not hooks.attach_when():
                return
            attached[0] = True
        log.poll()

    hosts = []
    seen = []                 # every host identity observed, ready or not: each must have ended after the stop (c)
    stopped = [False]

    def stop_host():
        try:
            rec['stop'] = launch.stop()
        except (OSError, ValueError) as exc:
            bad.append({'code': getattr(exc, 'code', 'BACKFILL_STOP'), 'detail': f'stop: {exc}'})
            raise
        stopped[0] = True
        return rec['stop']

    def host_ended():
        # Fresh: every host identity seen is read back (a pid with its start time); the stop must have been proven.
        alive = [list(i) for i in dict.fromkeys(i for i in seen if i) if start_time(i[0]) == i[1]]
        rec['hosts_alive_after_stop'] = alive
        return stopped[0] and not alive

    def stop_client(client):
        if launch.client_stop is not None:
            return launch.client_stop(client)
        if client is not None and client.poll() is None and callable(getattr(client, 'stop', None)):
            return client.stop()
        return None

    def client_ended(client):
        if launch.client_ended is not None:
            return launch.client_ended(client)
        return True if client is None else client.poll() is not None

    box = {}                  # the client, once its start returned

    def client_duty_stop():
        return stop_client(box.get('client'))

    def client_duty_ended():
        if 'client' not in box:   # the start raised partway: only the launch's readback by identity can tell
            return launch.client_ended(None) if launch.client_ended is not None else None
        return client_ended(box['client'])

    t0 = None
    steps = Steps()           # S2D-R9: a step this clone did not run, or did not complete, is None in the record
    try:
        if rebind:
            rec['project_row'] = clone_project.rebind(helper, project, fixture_root)
            steps.mark('rebind', deadline_now() - (rec['project_row'].get('integrity_s') or 0.0))
            steps.mark('integrity')   # rebind's last part, which it timed itself
        before = None
        if helper is not None and fixture_readback is not None:
            before, mismatched = candidate_readback.outbox_before(helper, project / '.hoh/state.db', fixture_readback)
            rec['outbox_before'] = candidate_readback.snapshot_summary(before)
            steps.mark('outbox')
            if mismatched:
                bad += mismatched
                return rec
        t0 = deadline_now()
        rec['t0_mono'] = t0
        # (b) Registered before the client call: a client call that fails may still have started the host and the
        # client; each is stopped by an identity known before the start (the host's unit, the client's unit).
        host_duty = owner.register('host', name, stop=stop_host, ended=host_ended)
        client_ledger = owner.child(f'client-{name}')
        box['client'] = owner.own('client', launch.client_identity, start=lambda: launch.client(client_ledger),
                                  stop=client_duty_stop, ended=client_duty_ended,
                                  creates=[host_duty, client_ledger.place])
        client_duty = owner.duties[-1]
        watch.watched = box['client']
        first = wait_ready(project, t0, min(FIRST_READY_S, budget.end - t0), poll=poll_log)
        seen.append(first['identity'])
        if first.get('late_mono') is not None:
            rec['first_ready_late_s'] = first['late_mono'] - t0
        if not within(t0, first['ready_mono'], FIRST_READY_S):
            bad.append({'code': 'BACKFILL_FIRST_READY_BOUND', 'detail': f'no ready host within {FIRST_READY_S} s',
                        'identity': first['identity']})
            return rec
        steps.mark('first_ready', first['ready_mono'])
        ident = first['identity']
        hosts.append(ident)
        rec['first_ready_s'] = first['ready_mono'] - t0
        rec['first_ready_gap_to_client_wait_s'] = rec['first_ready_s'] - 10.0
        rec['identities'] = [{'pid': ident[0], 'start_time': ident[1], 'boot_id': ident[2],
                              'unit': launch.unit(ident[0])}]
        bad += unit_mismatch(ident, rec['identities'][-1]['unit'], restarts=0)
        if rebind:
            bad += clone_project.after_start(helper, project, rec['project_row'], host=first['host'])
        poll_log()
        if probe is not None:
            unit = rec['identities'][-1]['unit']
            probe.rebuild(first['host'], ident, unit.get('ControlGroup') if isinstance(unit, dict) else None, owner)

        def scan():
            poll_log()
            found, _ = records_of(log)
            mine = [r for r in found if r.identity == ident and r.kind == 'progress']
            if kill_it:
                hit = next((r for r in mine if 0 < r.indexed_through < r.target_watermark), None)
                return ('trigger', hit) if hit is not None else ('ready', None) if any(r.index_ready for r in mine) \
                    else None
            hit = next((r for r in mine if r.index_ready), None)
            return ('ready', hit) if hit is not None else None
        # DC-R23c item 3: a line counts only if it was read by the deadline.
        scanned = budget.wait(scan, POLL_S)
        trigger = scanned.value[1] if scanned.ok and scanned.value[0] == 'trigger' else None
        if scanned.ok and not kill_it:
            rec['index_ready_s'] = scanned.at - t0
        if kill_it:
            if trigger is None:
                bad.append({'code': 'BACKFILL_KILL_MISSED', 'detail': 'no progress line with 0 < indexed_through < '
                            'target_watermark before index_ready or the deadline'})
                return rec
            rec['P_seen'] = trigger.indexed_through
            rec['trigger'] = {'offset': trigger.offset, 'generation': trigger.generation,
                              'indexed_through': trigger.indexed_through, 'target_watermark': trigger.target_watermark}
            if hooks.signal_delay_s:
                time.sleep(hooks.signal_delay_s)
            log.poll()
            rec['bytes_at_kill'] = len(log.stream())
            kill_mono, ended_mono = kill(ident)
            rec['kill_mono'], rec['killed_ended_mono'] = kill_mono, ended_mono
            steps.mark('index', kill_mono)
            # Immediately after the end is confirmed: the whole stream again (M4T03R-306 step 1).
            stream = log.reread()
            found, _ = records_of(log)
            last = [r for r in found if r.identity == ident and r.kind == 'progress']
            rec['P_last_immediate'] = last[-1].indexed_through if last else None
            hooks.reread_now.append(rec['P_last_immediate'])
            rec['bytes_at_immediate_reread'] = len(stream)
            if hooks.before_restart:
                hooks.before_restart()
            second = wait_ready(project, kill_mono, min(READY_S, budget.end - kill_mono), not_pid=ident[0],
                                poll=poll_log)
            seen.append(second['identity'])
            if second.get('late_mono') is not None:
                rec['kill_ready_late_s'] = second['late_mono'] - kill_mono
            if not within(kill_mono, second['ready_mono'], READY_S):
                bad.append({'code': 'BACKFILL_READY_BOUND', 'detail': f'no restarted ready host within {READY_S} s'})
                return rec
            steps.mark('kill_restart', second['ready_mono'])
            restarted = second['identity']
            hosts.append(restarted)
            rec['identities'].append({'pid': restarted[0], 'start_time': restarted[1], 'boot_id': restarted[2],
                                      'unit': launch.unit(restarted[0])})
            bad += unit_mismatch(restarted, rec['identities'][-1]['unit'], restarts=1)
            if rebind:
                bad += clone_project.after_start(helper, project, rec['project_row'], host=second['host'])
            rec['kill_ready_s'] = second['ready_mono'] - kill_mono
            got = sse_reconcile(second['host'], trigger.target_watermark,
                                Deadline.after(RECONCILE_S, kill_mono).earliest(budget))
            rec['kill_reconcile_s'] = None if got is None else got - kill_mono
            if not within(kill_mono, got, RECONCILE_S):
                bad.append({'code': 'BACKFILL_RECONCILE_BOUND', 'detail': f'no reconcile.completed within {RECONCILE_S} s'})
            # The restarted host's first begin (and, for the delayed reread, a progress after it).
            def restarted_wrote():
                f, _ = records_of(log)
                kinds = [r.kind for r in f if r.identity == restarted]
                return 'begin' in kinds and (not hooks.reread_after_restart_progress or 'progress' in kinds)
            while not budget.expired() and not restarted_wrote():
                poll_log()
                budget.sleep(POLL_S)
            stream = log.reread() if hooks.reread_after_restart_progress else stream
            rec['bytes_at_reread'] = len(stream)
            found, _ = records_of(log)
            codes, values = backfill_log.checkpoint(found, ident, restarted, rec['P_seen'])
            rec['checkpoint'] = values
            bad += [{'code': c, 'detail': d} for c, d in codes]
            if hooks.reread_after_restart_progress:
                rec['last_progress_is_restarted'] = bool(found) and [r for r in found if r.kind == 'progress'][-1].identity == restarted
            ident = restarted
        def ready_read():
            poll_log()
            found, _ = records_of(log)
            return any(r.identity == ident and r.index_ready for r in found)
        ready = budget.wait(ready_read, POLL_S)
        if ready.ok:
            rec['index_ready_s'] = ready.at - t0
            steps.mark('index', ready.at)
            rec['index_ready_mono'] = ready.at   # M4-T10 S1: the read time itself (clause (2)'s resume clock)
        else:   # (a) judged by when the line was read, never by a read that started before the deadline
            rec['index_ready_late_s'] = None if not ready.value else ready.at - t0
            bad.append({'code': 'BACKFILL_NOT_READY', 'detail': 'index_ready=true not read before the deadline'})
        rec['client'] = client_result(watch, t0)
        steps.mark('client')
        if rec['client'].get('facility_fail'):
            bad.append({'code': 'BACKFILL_CLIENT_FACILITY', 'detail': rec['client']})
        if probe is not None:
            probe.ready(first['host'], ready.ok)
            steps.mark('probe_ready')
        # The client's and the host's ends, proven (c) before the stopped host's log and store are read.
        owner.end(client_duty)
        steps.mark('other')
        owner.end(host_duty)
        steps.mark('stop')
        if probe is not None:
            probe.host_ended()
        if not stopped[0]:
            return rec
        log.reread()
        found, torn = records_of(log)
        kills = [(hosts[0], hosts[1])] if kill_it and len(hosts) == 2 else []
        bad += [{'code': c, 'detail': d} for c, d in backfill_log.attribute(found, torn, hosts, kills)]
        rec.update(log_fields(log, found, torn, hosts, kills))
        if helper is not None and fixture_readback is not None:
            steps.mark('other')
            db = project / '.hoh/state.db'
            control = probe.control_runs() if probe is not None else frozenset()
            inv, facts = candidate_readback.invariants(helper, db, project / '.hoh/objects', fixture_readback, ranges,
                                                       mode='--readonly', before=before, control_runs=control)
            rec['invariants'] = facts
            bad += inv
            rec['index'] = candidate_readback.index_digest(helper, db, fixture_readback['max_seq'], mode='--readonly',
                                                           control_runs=control)
            if not rec['index']['complete']:
                bad.append({'code': 'BACKFILL_INVARIANT', 'detail': 'the index at the fixture watermark is incomplete'})
            if probe is not None:
                probe.stopped(helper, db)
            steps.mark('readback')
        return rec
    except (OSError, ValueError, backfill_log.LogError, candidate_readback.ReadbackError,
            clone_project.ProjectError) as exc:
        if getattr(exc, 'record', None) is not None:
            # The clone step failed after its UPDATE (for example integrity_check not ok): its record is kept.
            rec['project_row'] = exc.record
        bad.append({'code': getattr(exc, 'code', 'BACKFILL_FACILITY'), 'detail': str(exc)})
        return rec
    finally:
        # (b)(c) Every duty ended newest first (an early end stops the client, then the host, then the descriptors),
        # each read back; the phase starts no further clone unless all are True (M4T03R23-101/-102/-300).
        try:
            rows = owner.close()
        finally:
            rows = owner.rows()
            rec['resources'] = rows
            rec['resources_ended'] = all_ended(rows)
            rec['host_down'] = next((r.get('ended') for r in rows if r['kind'] == 'host'), True) is True
            if not rec['resources_ended']:
                bad.append({'code': 'BACKFILL_STOP', 'detail': {
                    'not_proven_ended': [{k: r.get(k) for k in ('kind', 'identity', 'ended', 'stop_error',
                                                                 'ended_error')} for r in rows if r.get('ended') is not True]}})
            if 'client' not in rec and box.get('client') is not None:
                rec['client'] = client_observation(watch)
            rec['status'] = 'FAIL' if bad else 'PASS'
            rec['reason'] = bad[0]['code'] if bad else None
            steps.mark('other')
            if 'index_ready_mono' not in rec:   # what the index took before the kill, or before an early end
                steps.drop('index')
            rec['steps_s'] = {step: steps.spans.get(step) for step in (*enospc.CLONE_STEPS, 'other')}
            rec['steps_wall_s'] = steps.last - steps.started
            # Not a serial step: the client ran beside the first ready and the index.
            client = rec.get('client')
            rec['concurrent_s'] = {'client_end': client.get('ended_s') if isinstance(client, dict) else None}
            if out is not None:
                Path(out).parent.mkdir(parents=True, exist_ok=True)
                Path(out).write_text(json.dumps(rec, indent=1, sort_keys=True, default=str) + '\n')


def client_observation(watch):
    """An early end's record of the client: its exit if it ended by itself before the stop, else none."""
    if watch.watched is None:
        return {'exit': None, 'started': False}
    watch.observe()
    if watch.ended_at is None:
        return {'exit': None, 'ended_by_itself': False}
    return {'exit': watch.watched.poll(), 'ended_by_itself': True}


def client_result(watch, t0):
    """The client's exit and stderr (facility observation): not ended within 120 s of t0 is a facility FAIL, judged by
    the cached time its end was first seen while the backfill ran (M4T03R23-100, -302); a client still running when
    the index is ready is watched on to the end of its own bound, never to the backfill's."""
    def ended():
        watch.observe()
        return watch.ended_at is not None
    if watch.watched is not None:
        Deadline(t0 + CLIENT_FACILITY_S).wait(ended, POLL_S)
    if watch.watched is None:
        return {'exit': None, 'facility_fail': False, 'started': False}
    if not within(t0, watch.ended_at, CLIENT_FACILITY_S):   # the cached moment its end was first seen
        return {'exit': watch.watched.poll(), 'facility_fail': True, 'ended_after_s': None if watch.ended_at is None
                else watch.ended_at - t0, 'detail': f'client not ended within {CLIENT_FACILITY_S} s'}
    exit_code, stderr = watch.watched.result()
    # No exit code: the client's unit failed (its barrier's own record says why), a facility failure too.
    return {'exit': exit_code, 'stderr_tail': stderr[-2000:], 'facility_fail': exit_code is None,
            'within_client_wait': exit_code == 0, 'ended_s': watch.ended_at - t0}


def release_phase(evidence, limit_s, say):
    """The release `backfill` phase: both clones of fixture_verify step 6, in series, sharing one budget of `limit_s`
    (<= 600 s); each record bound into m4/backfill/<clone>.json. The service path is one round of the private manager
    (decision 1; `private.Backfill`): its records go to m4/backfill/private.json.

    m4/backfill/phase.json is always written: status, reason (the first failing clone's, or the error that ended the
    phase before or between its clones) and each clone's record by path and sha256. The phase runner takes the
    phase record's reason from it, and with it the TEST-064-01 row's cause."""
    import collect
    evidence = Path(evidence)
    summary = {'status': 'FAIL', 'reason': 'BACKFILL_FACILITY', 'detail': None, 'clones': []}
    probe = None
    install_s = None
    results = []
    end = min(deadline_now() + min(limit_s, BACKFILL_S), float(os.environ.get('HOH_M4_PHASE_END_MONO', 'inf')))
    try:
        fixture = collect.read_bound(evidence, evidence / 'm4/fixture.json')['fixture']
        record = json.loads(collect.checked_file(evidence, fixture['record']).read_text())['record']
        if record.get('status') != 'PASS':
            raise ValueError('fixture_verify did not pass: no clone may be used')
        manifest = json.loads(collect.checked_file(evidence, fixture['manifest']).read_text())
        builds = collect.read_bound(evidence, evidence / 'm4/builds.json')['builds']
        helper, built = builds['helper']['binary'], builds['candidate']['binaries']
        hoh = built['hoh']['path']
        ranges = candidate_readback.ranges_of(evidence / 'm4/fixture/ranges.txt')
        import private
        from fixture import disk
        run_id = manifest['readback']['iterations'][0][0]
        clones = [(c['name'], Path(c['root']) / 'project') for c in record['clones']]
        import scale_probe
        probe = scale_probe.Probe(end, manifest['readback'],
                                  stats=[built['m4_measure']['path'], 'stats', '--hoh', hoh])
        # DC-T10S1-CHILDREN rule 1a: git's trace2 target for the normal clone's instance only (a declared observation
        # aid in the group's private runtime directory); the poller's files beside it.
        normal = dict(clones).get('backfill-normal')
        service = private.Backfill(disk.DISK_PARENT, collect.begin(evidence)['exec_id'], hoh, [p for _n, p in clones],
                                   trace2_for=normal)
        probe.observe(service.p.root / 'scale', service.trace2)
        results = []
        try:
            install_started = time.monotonic()
            try:
                service.start()
            finally:
                install_s = time.monotonic() - install_started
            for name, project in clones:
                rec = subcase(name, project, service.launch(name, project, run_id), kill_it=name == 'backfill-kill',
                              out=None, helper=helper, fixture_readback=manifest['readback'], ranges=ranges,
                              deadline=end, rebind=True, fixture_root=fixture['root'],
                              probe=probe if name == 'backfill-normal' else None)
                compared = rec.get('invariants', {}).pop('compared', None)
                if compared is not None:   # what its invariants decided from (S4 R1): a file its record names
                    path = evidence / 'm4/backfill' / f'{name}-inputs.json'
                    write_json(path, compared)
                    rec['inputs'] = {'path': collect.relative(evidence, path), 'sha256': collect.sha256_file(path)}
                collect.bound_json(evidence, evidence / 'm4/backfill' / f'{name}.json', {'backfill': rec})
                results.append(rec)
                if rec.get('resources_ended') is not True:
                    # (c) A clone with any resource not proven ended (False or unknown) blocks the next one
                    # (M4T03R23-102, -300).
                    summary['not_started'] = [n for n, _p in clones[len(results):]]
                    break
        finally:
            collect.bound_json(evidence, evidence / 'm4/backfill/private.json', {'private': service.records})
        index = [r.get('index', {}).get('digest') for r in results]
        if len(index) == 2 and index[0] != index[1]:
            results[-1]['failures'].append({'code': 'BACKFILL_INVARIANT', 'detail': f'index digests differ: {index}'})
            results[-1]['status'], results[-1]['reason'] = 'FAIL', results[-1]['reason'] or 'BACKFILL_INVARIANT'
            collect.bound_json(evidence, evidence / 'm4/backfill' / f'{results[-1]["clone"]}.json',
                               {'backfill': results[-1]})
        for r in results:
            path = evidence / 'm4/backfill' / f'{r["clone"]}.json'
            summary['clones'].append({'clone': r['clone'], 'status': r['status'], 'reason': r['reason'],
                                      'record': {'path': collect.relative(evidence, path),
                                                 'sha256': collect.sha256_file(path)}})
        failed = [r for r in results if r['status'] != 'PASS']
        if not failed and len(results) != len(clones):
            raise ValueError(f'{len(results)} of {len(clones)} clones ran')
        expected = ['backfill-normal', 'backfill-kill']
        if ([name for name, _ in clones] == expected == [r['clone'] for r in results]
                and not failed and all(r.get('resources_ended') is True for r in results)):
            # DC-S2D-ROUND D2: once, inside this phase's cgroup and time, before its summary is published. Only an
            # interrupt comes out of it; what it says is a clause of the phase (S2D-R8).
            import enospc_round
            field = summary['enospc_round'] = {}
            enospc_round.run(evidence, {'exec_id': collect.begin(evidence)['exec_id'], 'helper': helper, 'hoh': hoh,
                                        'run_id': run_id, 'fixture_root': fixture['root'], 'source': normal},
                             Deadline(end - ROUND_RESERVE_S), field, say)
        # S2D-R8: the records first, then what they say: a clause that is not PASS fails the phase.
        ended, probe = probe, None
        try:
            clauses = collect.read_bound(evidence, scale_probe.finish(evidence, ended))['record']['clauses']
        except Exception as exc:
            scale_probe.failed(evidence, exc)
            clauses = {'record': scale_judge.result('FAIL', f'{type(exc).__name__}: {exc}'[:500])}
        unpassed = scale_judge.unpassed(clauses, summary.get('enospc_round') or {})
        if failed:
            summary.update(status='FAIL', reason=failed[0]['reason'])
        elif unpassed:
            summary.update(status='FAIL', reason='RELEASE_CLAUSE', detail='; '.join(unpassed)[-2000:])
        else:
            summary.update(status='PASS', reason=None)
        say(json.dumps({'status': summary['status'],
                        'clones': {r['clone']: {'status': r['status'], 'reason': r['reason']} for r in results},
                        'not_started': summary.get('not_started', [])}))
        return 0 if summary['status'] == 'PASS' else 1
    except BaseException as exc:
        summary['reason'] = ('RELEASE_INTERRUPTED' if getattr(exc, 'sig', None) else
                             getattr(exc, 'reason', None) or getattr(exc, 'code', None) or 'BACKFILL_FACILITY')
        summary['detail'] = f'{type(exc).__name__}: {exc}'[-2000:]
        raise
    finally:
        # R-109: phase.json is written whatever the scale record's two writes do.
        # S2D-R9: install is this phase's service.start; integrity and readback are sums over the clones that have every
        # step (D8), which are named: a sum over a clone that ended early would look like a fast one.
        whole = []
        for result in results:
            spans = dict.fromkeys((*enospc.CLONE_STEPS, 'other'), float)
            spans['probe_ready' if result['clone'] == 'backfill-kill' else 'kill_restart'] = {float, None}
            if enospc.judge_step_times({'steps_s': result.get('steps_s')}, spans)['status'] == 'PASS':
                whole.append(result)
        summary['steps_s'] = {'install': install_s, **{
            key: sum(r['steps_s'][key] for r in whole) if whole else None for key in ('integrity', 'readback')}}
        summary['steps_clones'] = [r['clone'] for r in whole]
        try:
            if probe is not None:
                try:
                    scale_probe.finish(evidence, probe)
                except Exception as exc:   # the phase ended early and failed: this is its record only
                    scale_probe.failed(evidence, exc)
        finally:
            collect.bound_json(evidence, evidence / 'm4/backfill/phase.json', {'backfill_phase': summary})

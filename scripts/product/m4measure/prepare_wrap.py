"""The wrapper of the fixture preparation command (docs/adr/ADR-042.md decision 3 "两层入口" and "锁、信号与回收";
CR-042 decision 1 "锁" and "写出与中断", CR042-404).

    python3 scripts/product/m4measure fixture-prepare --out <W> --root <R>
    python3 scripts/product/m4measure fixture-prepare --reap <W>

The CLI runs only the fixed preparation command (`fixture/prepare.py --root <R> --work <W>/build`); `wrap` is the core
function, which takes any argv (the lifecycle tests run a stub through `component`, on a fixture lock pair).

1. **Lock.** The host must register the D4 measurement lock (`locks.check_facility`; unregistered is a FAIL). Never
   inside an HOH_M4_LOCKS context, and never the development test slot. The lock file is opened O_RDONLY|O_NOFOLLOW|
   O_CLOEXEC, its dev/ino checked against the registration, then `flock(LOCK_SH)`, waiting while an exclusive
   measurement holds it (the wait is recorded). The descriptor is never inheritable, and the command starts with
   close_fds and only the start gate's pipe passed: no descendant holds it. So while the command runs, no exclusive
   measurement can start.
2. **Scope.** With any `hoh-m4-prepare-*.scope` loaded in the real user manager (another preparation, or one's residue)
   the wrapper refuses. The command runs in the transient scope `hoh-m4-prepare-<exec>.scope` (no RuntimeMaxSec: the
   preparation has no time limit) behind a start gate: `Popen` is systemd-run, a session leader (start_new_session);
   once its pid is in the scope's cgroup and `systemctl --user show` agrees on the cgroup, the identity record
   `<W>/wrapper.json` is written (exec id, this wrapper, the lock, the scope's name, InvocationID, cgroup and inode, and
   the scope's first process), and only then the gate opens. Every second the scope's cgroup is read again: each new
   process gets a pidfd (its start time checked after the open) and a line in `<W>/descendants.jsonl` (pid, start time,
   and the observed ppid, pgid and sid, recorded only).
3. **Signals.** SIGTERM, SIGINT or SIGHUP is forwarded as `systemctl --user kill --kill-whom=all --signal=<sig>
   <unit>`. `all` is accepted by systemd 252 and later and, for a scope, reaches every process in its control group.
   systemd 255 (GitHub ubuntu-24.04, run 46713695514) rejects `--kill-whom=cgroup` with `Invalid who argument: cgroup`
   (exit 1); it accepts `main`, `control` and `all`. systemd 259 on this VM lists `main`, `control`, `cgroup` and
   `all`, and the default is `all`. The forward runs once the unit's ControlGroup and InvocationID still equal the
   record; otherwise, or should systemctl fail, nothing is sent, the reason goes to `<W>/unproven.jsonl` and the scope
   is reaped at once. After a forward the command has FORWARD_GRACE to end.
4. **Reaping.** Once the command ended (however: SIGKILL included) or the grace ran out: SIGTERM through each pidfd, then
   after KILL_GRACE `cgroup.kill` on the cgroup whose inode was checked, then a stop of the scope through the real
   manager (the three steps and their times recorded in order: `reap.steps.order`). The stop requires
   `lifecycle.ours_to_stop`: the `show` exited 0, the unit is loaded, and its InvocationID is the recorded, non-empty
   one (DC-LOW24-CLEANUP-3 E1); a record without an InvocationID never stops the unit by name. The DC-2 D2 condition
   stays beside it: the pass saw the scope's dev/inode under its own descriptor, or its kill-decision read had no
   fault. The proof:
   every registered pidfd reports its end, the cgroup is empty or gone, and `systemctl --user show` answers that the
   unit is no longer loaded (or is loaded as another invocation); a failed or timed-out read proves nothing. Only after
   the proof is the lock descriptor closed and `wrapper.json` rewritten (atomically) with `proof_ok=true` and the
   release time; without it the lock stays, each failed pass is appended to `<W>/unproven.jsonl` and the reaping is
   repeated.
   Wrap.reap's pass loop is unbounded by design: a pass that does not prove the scope empty does not release the lock
   (fail-closed). It is self-healing when the scope's cgroup is removed: the next scan sees the cgroup id no longer
   matches, clears unreadable, and can prove the scope removed.
5. **This wrapper SIGKILLed.** The lock goes with its descriptor; the scope and its processes stay. `--reap <W>` reads
   `wrapper.json` and `descendants.jsonl` and runs one reap_pass (SIGTERM, then `cgroup.kill`, then one stop). It does
   not loop. It writes `<W>/reap.json` and releases the pidfds before it returns (a release that failed is named in
   it and fails it). It returns 1 when the scope is unproven. Every record is validated as a whole before any row
   is used (DC-PK1-LIFE M5): a process record (the wrapper, the leader unless it is null, each line of
   `descendants.jsonl`) is an object whose pid is an int in [1, pid_max], whose start is a non-empty string and whose
   role, if present, is a string, and `descendants.jsonl` is absent only when its read says FileNotFoundError. A
   missing or incomplete scope record, one invalid row, a `descendants.jsonl` that cannot be read or does not parse,
   or a wrapper that is still running writes that failure record (`ok` false, naming the file, the row and the
   field) and returns 1, with no pass (LOW24-R-453). Re-invoke `--reap` for another pass. A later pass is
   self-healing when the scope's cgroup is removed.
   `exclusive` refuses at once (MEASUREMENT_BUSY,
   prepare_residue) while the scope is loaded, before any lock or registry wait, and asks again once it holds both
   locks (a preparation that started while it waited).
6. **Exit.** The command's exit (systemd-run's, which in scope mode runs it with the same pid and passes it back; the
   lifecycle tests check this); 128+N for a signal N. Exit 0 with no `<R>/manifest.json` is 1: its presence is
   decided by its stat, FileNotFoundError only (M5); any other error of that stat is 1 too, named.

A fixture lock pair (`component`, tests only) names its scopes `hoh-m4-prepare-fx<tag>-<exec>.scope`, the tag from the
fixture lock directory, so `exclusive` on that pair sees exactly its own preparations; on the machine locks every
`hoh-m4-prepare-*.scope` counts.
"""
from __future__ import annotations
import argparse, errno, fcntl, hashlib, json, os, signal, stat, subprocess, sys, time
from pathlib import Path
import lifecycle, locks
from proc import Gated, append_jsonl, cgroup_of, now, process_cgroup, start_time, stat_fields, write_json, \
    write_json_new
import owned
from deadline import Deadline, now as clock_now

PKG = Path(__file__).resolve().parent
sys.path.append(str(PKG / 'fixture'))
import disk  # noqa: E402

COMMAND = PKG / 'fixture' / 'prepare.py'
UNIT_PREFIX = 'hoh-m4-prepare-'
EXEC_ENV = 'HOH_M4_PREPARE_EXEC_ID'
OUT_ENV = 'HOH_M4_PREPARE_OUT'
SCAN_EVERY = 1.0
FORWARD_GRACE = 120.0
KILL_GRACE = 10.0
DRAIN_S = 5.0
SETTLE_S = 30.0
SHOW_S = 15           # one systemctl readback of the real manager
SYSTEMCTL_S = 30      # one systemctl action (a stop: its result is read back after it)
SCOPE_REACH_S = 10.0  # the gated command reaching its transient scope's cgroup
WAIT_STEP_S = 0.2     # one wait for the command's end between the forwarded signals and the scans
SIGNALS = (signal.SIGTERM, signal.SIGINT, signal.SIGHUP)


class PrepareError(Exception):
    pass


def real_env() -> dict:
    """The caller's environment as it reaches the real user manager (no HOH_M4_* of a measurement)."""
    env = dict(os.environ)
    env.setdefault('XDG_RUNTIME_DIR', f'/run/user/{os.getuid()}')
    for k in [k for k in env if k.startswith('HOH_M4_')]:
        del env[k]
    return env


def tag(ls: locks.LockSet) -> str:
    """The exec id prefix of a lock pair's preparations: none on the machine locks, `fx<12 hex>-` on a fixture pair."""
    if ls.gate:
        return ''
    return 'fx' + hashlib.sha256(str(Path(ls.measure).parent.resolve()).encode()).hexdigest()[:12] + '-'


def unit_name(exec_id: str) -> str:
    return f'{UNIT_PREFIX}{exec_id}.scope'


def loaded_scopes(ls: locks.LockSet, env: dict | None = None) -> list[str]:
    """Every `hoh-m4-prepare-<tag>*.scope` the real user manager has loaded (any state); PrepareError when it cannot
    be asked (fail closed)."""
    pattern = f'{UNIT_PREFIX}{tag(ls)}*.scope'
    try:
        r = owned.run(['systemctl', '--user', 'list-units', '--all', '--plain', '--no-legend', '--no-pager',
                       '--type=scope', pattern], env=env or real_env(), capture_output=True, text=True,
                      timeout=SHOW_S)
    except (OSError, subprocess.TimeoutExpired) as exc:
        raise PrepareError(f'systemctl list-units {pattern}: {exc}') from None
    if r.returncode != 0:
        raise PrepareError(f'systemctl list-units {pattern}: exit {r.returncode}: {r.stderr.strip()[-500:]}')
    prefix = f'{UNIT_PREFIX}{tag(ls)}'
    names = [line.split()[0] for line in r.stdout.splitlines() if line.split()]
    return sorted(n for n in names if n.startswith(prefix) and n.endswith('.scope'))


def show(unit: str, env: dict) -> dict:
    """Id, LoadState, ActiveState, ControlGroup and InvocationID of a unit of the real user manager."""
    try:
        r = owned.run(['systemctl', '--user', 'show', unit, '-p', 'Id,LoadState,ActiveState,ControlGroup,'
                       'InvocationID'], env=env, capture_output=True, text=True, timeout=SHOW_S)
    except (OSError, subprocess.TimeoutExpired) as exc:
        # The errno of an exec failure stays with the answer: reap_pass names it (DC-LOW24-CLEANUP-3 E2).
        return {'exit': None, 'error': str(exc), **({'errno': exc.errno} if isinstance(exc, OSError) else {})}
    props = dict(line.split('=', 1) for line in r.stdout.splitlines() if '=' in line)
    return {'exit': r.returncode, **props, **({'error': r.stderr.strip()[-500:]} if r.returncode else {})}


def systemctl(args: list[str], env: dict) -> dict:
    try:
        r = owned.run(['systemctl', '--user', *args], env=env, capture_output=True, text=True, timeout=SYSTEMCTL_S)
        return {'argv': ['systemctl', '--user', *args], 'exit': r.returncode, 'stderr': r.stderr.strip()[-500:]}
    except (OSError, subprocess.TimeoutExpired) as exc:
        return {'argv': ['systemctl', '--user', *args], 'exit': None, 'stderr': str(exc),
                **({'errno': exc.errno} if isinstance(exc, OSError) else {})}


def not_loaded(state: dict) -> bool:
    return lifecycle.Manifest.not_loaded(state)


def readable(state: dict) -> bool:
    """Whether `systemctl --user show` answered: exit 0 with the unit's LoadState (not a failure or a timeout); the
    checked Answer (DC-PK1-LIFE P1)."""
    return isinstance(lifecycle.answer('show', state, None, ('load_state',)), lifecycle.Answer)


def not_ours(state: dict, invocation: str) -> bool:
    """What a successful read proves (M4T03F1-003): the unit is not loaded, or is loaded as another invocation of the
    name, which is not ours to stop. A failed or timed-out read, our invocation, or a loaded unit without one proves
    neither."""
    shown = lifecycle.answer('show', state, None, ('load_state', 'invocation_id?'))
    if not isinstance(shown, lifecycle.Answer):
        return False
    return not_loaded(state) or (bool(shown.invocation_id) and shown.invocation_id != invocation)


def ids(pid: int) -> dict:
    """The observed ppid, pgid and sid of a process (recorded only; None when it is gone or its stat is malformed).
    Any other OSError is raised with the step `process stat` (DC-LOW24-CLEANUP-3 E3): a read that failed is not a
    gone process, and the caller records it."""
    try:
        f = stat_fields(pid)
        return {'ppid': int(f[1]), 'pgid': int(f[2]), 'sid': int(f[3])}
    except OSError as exc:
        if not lifecycle.proc_gone(exc):
            raise lifecycle.at_step(exc, 'process stat')
    except (IndexError, ValueError):
        pass
    return {'ppid': None, 'pgid': None, 'sid': None}


class Tracked:
    """The processes of one scope's cgroup, each held by a pidfd from the first time it is seen."""

    def __init__(self, cgroup: str, ident: tuple[int, int], out: Path | None):
        self.cgroup, self.ident, self.out = lifecycle.cgroup_path(cgroup), tuple(ident), out
        self.rows: dict[int, dict] = {}
        self.unreadable: str | None = None

    def add(self, pid: int, start: str | None = None, role: str = 'descendant', record: bool = True) -> list:
        """Hold `pid` by a pidfd. Never raises (DC-LOW24-CLEANUP-3 E2): the faults of this registration are returned in
        the order they happened and kept on `unreadable`, so a process that could not be held is never a gone one. A
        process that is gone first is skipped (E3): ESRCH at pidfd_open, ENOENT or ESRCH at a /proc read, another start
        time at the pid. Any other failure is a fault with its step (`process stat`, `pidfd open`, `process cgroup`,
        `descendants record`, `pidfd close`), else `unhandled <type> in add`."""
        if pid in self.rows:
            return []
        what = f'member {pid} not held'

        def hold(faults):
            nonlocal start
            if not start:
                try:
                    start = start_time(pid)
                except (IndexError, ValueError) as exc:  # read but not parsed: unchecked, not gone (R-654)
                    raise lifecycle.stat_unparsed(pid, exc) from exc
                except OSError as exc:
                    if lifecycle.proc_gone(exc):
                        return
                    raise lifecycle.at_step(exc, 'process stat')
            # DC-PK1-LIFE N1 (PK1-R-201): held only as Verified, pid, start and this scope's cgroup, whether the row is a
            # scan's member or a recorded one (`record=False` never turns the cgroup check off). A scan's member gone
            # or in another cgroup since the walk is skipped; a recorded row elsewhere, or any read that failed, is a
            # fault (never gone, never signalled).
            seen = lifecycle.verify(lifecycle.Claim(pid, start, self.cgroup), what, read_cgroup=process_cgroup)
            if isinstance(seen, lifecycle.Refused):
                for fault in seen.faults:
                    if not (record and seen.outcome == 'mismatch' and fault is seen.fault):
                        faults.enter(fault)
                return
            fd = seen  # the Verified itself: `send` signals nothing else (lead ruling Q-N1)
            try:
                seen = ids(pid)
            except OSError as exc:  # held by its pidfd; its record fields were not read: a fault, not a skip
                faults.enter(lifecycle.Fault(f'member {pid} not recorded', 'process stat', exc.errno, str(exc)), exc)
                seen = {'ppid': None, 'pgid': None, 'sid': None}
            row = {'pid': pid, 'start': start, 'role': role, 'fd': fd, 'seen_mono': time.monotonic(),
                   'ended_mono': None, 'signals': [], **seen}
            self.rows[pid] = row
            if record and self.out is not None:
                try:
                    append_jsonl(self.out / 'descendants.jsonl', {k: v for k, v in row.items()
                                                                  if k not in ('fd', 'signals', 'ended_mono')})
                except OSError as exc:  # P5 (PK1-R-311): the write's fault, then its file's close fault, in order
                    for fault in lifecycle.chain_faults(exc, what, 'descendants record'):
                        faults.enter(fault)

        with lifecycle.recording() as faults:
            try:
                hold(faults)
            except lifecycle.BOUNDARY as exc:
                faults.enter(lifecycle.unhandled(exc, 'add', what), exc)
            found = list(faults.ordered())
        if found:
            self.unreadable = '; '.join([*([self.unreadable] if self.unreadable else []),
                                         *(f'{fault.what}: {fault.render()}' for fault in found)])
        return found

    def scan(self) -> list:
        """Every process of the cgroup's subtree; the faults of this scan, in the order they happened. It never raises
        (D3, R-456; DC-LOW24-CLEANUP-3 E2: each member inside its own boundary).

        A removed cgroup (ENOENT, ENODEV) or another inode at the path was empty for us. A path identity stat that
        fails (`identity stat`) is a fault and the subtree is not walked; a walk or read error is entered when the walk
        returns it, before the members it produced are held (E4, R-507); a member that could not be held (its /proc
        read, its pidfd) is a fault too, and so is a readiness poll that fails (`update`, each member inside its own
        boundary). The faults are stored on `unreadable`, anew by every scan, which is not an empty subtree: `all_ended`
        is then false, so a reap cannot prove the scope empty."""
        faults: list = []
        try:
            seen = lifecycle.caught_cgroup_id(self.cgroup)
            if seen.fault is not None:
                faults.append(seen.fault)
            elif seen.outcome == self.ident:
                walked = lifecycle.caught_walk_cgroup_procs(lifecycle.cgroup_dir(self.cgroup))
                if walked.fault is not None:
                    faults.append(walked.fault)
                for pid in walked.outcome:
                    try:
                        faults += self.add(pid)
                    except lifecycle.BOUNDARY as exc:
                        faults.append(lifecycle.unhandled(exc, 'scan', f'member {pid} not held'))
        except lifecycle.BOUNDARY as exc:
            faults.append(lifecycle.unhandled(exc, 'scan', 'cgroup not scanned'))
        faults += self.update()
        self.unreadable = '; '.join(f'{fault.what}: {fault.render()}' for fault in faults) or None
        return faults

    def update(self) -> list:
        """Each held process's end from its pidfd (E3): the faults of the polls that failed (that process not ended).
        Never raises for a member: each is inside its own boundary (E2, R-602), and the others are still checked."""
        faults = []
        for row in self.rows.values():
            if row['ended_mono'] is None:
                what = f'member {row["pid"]} not checked'
                try:
                    seen = lifecycle.caught_ended(row['fd'], what)
                except lifecycle.BOUNDARY as exc:
                    faults.append(lifecycle.unhandled(exc, 'update', what))
                    continue
                if seen.fault is not None:
                    faults.append(seen.fault)
                elif seen.outcome:
                    row['ended_mono'] = time.monotonic()
        return faults

    def all_ended(self, note=None) -> bool:
        """Whether every held process ended and the last scan had no fault. Each poll that failed is handed to `note`
        (D1: the caller's ledger, R-600); it is never an end."""
        failed = self.update()
        for fault in failed if note is not None else ():
            note(fault)
        return not failed and self.unreadable is None and all(r['ended_mono'] is not None for r in self.rows.values())

    def signal(self, sig) -> list:
        """`sig` through each held pidfd (E3): the faults of the members that were neither signalled nor ended. Each
        member is inside its own boundary (E2, R-602): the others still get the signal."""
        faults = []
        for row in self.rows.values():
            what = f'member {row["pid"]} not signalled'
            try:
                seen = lifecycle.caught_send(row['fd'], sig, what)
            except lifecycle.BOUNDARY as exc:
                faults.append(lifecycle.unhandled(exc, 'signal', what))
                continue
            if seen.outcome == 'signalled':
                row['signals'].append(signal.Signals(sig).name)
            faults += seen.faults
        return faults

    def describe(self) -> list[dict]:
        return [{k: v for k, v in r.items() if k != 'fd'} for r in self.rows.values()]

    def close(self) -> list:
        """Release every held pidfd, each close in its own boundary (FIX6-N1, lifecycle.release_rows): never raises;
        the faults (`pidfd close`) are returned for the caller's record."""
        return lifecycle.release_rows(self.rows.values())


def reap_pass(t: Tracked, unit: str, invocation: str, env: dict, kill_grace: float) -> dict:
    """One reaping pass of a scope: SIGTERM through every pidfd (and to every process of the checked cgroup), after
    `kill_grace` cgroup.kill (beneath the inode-checked cgroup) and up to DRAIN_S for the cgroup to empty, then the
    scope stopped through the real manager when it is still our invocation; `steps.order` records the three steps in
    their order with their times (M4T03F1-004). The proof says ok only when every pidfd ended, the cgroup is empty or
    gone, and a successful read of the unit shows it not loaded or loaded as another invocation of that name, which is
    not ours to stop (`not_ours`, M4T03F1-003): an unreadable unit leaves the pass unproven.

    DC-LOW24-CLEANUP-2: every caught failure of the pass goes to one fault ledger, which fails the proof (D1). The
    kill follows the current observation (D2): cgroup.kill when the read made for it is populated, or unreadable
    after the dev/inode matched under that read's descriptor. The stop by name requires `lifecycle.ours_to_stop` for
    the recorded InvocationID and the manager's answer (DC-LOW24-CLEANUP-3 E1; a record without one is unproven,
    never stopped), beside D2's condition: some observation of this pass matched the dev/inode (a monotone flag), or
    the read made for the kill decision had no fault. Each phase runs inside the pass's fault boundary and the manager
    calls are caught primitives (`unit show`, `unit stop`), so nothing leaves the pass (E2). DC-PK1-LIFE P4: ONE Exit."""
    with lifecycle.Exit('reap_pass', reraise=True) as ex:
        ex.rc = 0
        return _reap_pass(t, unit, invocation, env, kill_grace)


def _reap_pass(t: Tracked, unit: str, invocation: str, env: dict, kill_grace: float) -> dict:
    t0 = time.monotonic()
    order: list = []
    steps: dict = {'started_mono': t0, 'order': order}
    ledger = lifecycle.Ledger()
    record = {'invocation_id': invocation or None}
    confirmed = False

    def guarded(phase: str, work):
        """E2: one phase of the pass; an exception that left it is a fault of the pass, never the pass's end (the one
        boundary, Ledger.guarded: every fault of the phase in order, DC-PK1-LIFE M3)."""
        return ledger.guarded(phase, work, 'reap_pass', 'pass step did not complete')

    def note(phase: str, seen):
        nonlocal confirmed
        ledger.note(phase, seen)
        confirmed = confirmed or seen.confirmed
        return seen

    def scan(phase: str) -> None:
        for fault in t.scan():
            ledger.add(phase, fault)

    def ended(phase: str) -> bool:
        """Whether every held process ended; a poll that failed is a fault of `phase` (D1, R-600), never an end."""
        return t.all_ended(lambda fault: ledger.add(phase, fault))

    def read(phase: str):
        return note(phase, lifecycle.caught_cgroup_state(t.cgroup, t.ident))

    def shown(phase: str) -> dict:
        state, fault = lifecycle.caught_manager('unit show', lambda: show(unit, env))
        # DC-PK1-LIFE N2, P1 (PK1-R-206): a non-zero answer, or one without its LoadState (or a loaded unit's
        # InvocationID), is the pass's fault the moment it is read; a later answer never removes it.
        checked = lifecycle.unit_answer(state, fault, record, states=False)
        ledger.add(phase, checked if isinstance(checked, lifecycle.Fault) else None)
        return state

    def unsettled(seen) -> bool:
        return seen is None or seen.outcome in ('populated', 'unreadable')
    guarded('scan', lambda: scan('scan'))
    sigterm = {'step': 'sigterm', 'mono': time.monotonic(), 'cgroup': 'error: the step did not complete'}

    def term():
        for fault in t.signal(signal.SIGTERM):
            ledger.add('SIGTERM', fault)
        signalled = note('SIGTERM', lifecycle.caught_cgroup_signal(t.cgroup, t.ident, signal.SIGTERM))
        sigterm['cgroup'] = steps['sigterm_cgroup'] = signalled.recorded()
        if signalled.fault is not None:
            # --reap stores this pass. An unreadable member list fails the proof; it does not crash the pass.
            steps['sigterm_unreadable'] = signalled.fault.render()
    guarded('SIGTERM', term)
    order.append(sigterm)
    end = Deadline.after(kill_grace)
    while not end.reached() and not guarded('grace', lambda: ended('grace') and not unsettled(read('grace'))):
        guarded('grace', lambda: scan('grace'))
        end.sleep(0.02)
    decision = guarded('forced', lambda: read('forced'))
    if unsettled(decision):
        kill = {'step': 'cgroup.kill', 'mono': time.monotonic(), 'cgroup': t.cgroup, 'ino': t.ident[1]}
        if decision is not None and (decision.outcome == 'populated' or decision.confirmed):

            def force():
                killed = note('kill', lifecycle.caught_cgroup_kill(t.cgroup, t.ident))
                kill['result'] = steps['cgroup.kill'] = killed.recorded()
                if decision.fault is None:
                    end = Deadline.after(DRAIN_S)
                    drained = read('drain')
                    while not end.reached() and unsettled(drained):
                        end.sleep(0.02)
                        drained = read('drain')
                    kill['drained'] = drained.outcome
                else:
                    kill['drained'] = f'skipped: {decision.fault.render()}'
            kill['result'] = steps['cgroup.kill'] = 'error: the step did not complete'
            guarded('kill', force)
        else:
            # This read did not match the registered dev/inode under its own descriptor (or did not complete): not
            # ours to kill.
            why = decision.fault.render() if decision is not None and decision.fault is not None else \
                'the read did not complete'
            kill['result'] = steps['cgroup.kill'] = 'not issued'
            kill['drained'] = f'skipped: {why}'
        order.append(kill)
    state = guarded('stop', lambda: shown('stop')) or {'exit': None, 'error': 'the show did not complete'}
    stop = {'step': 'stop', 'mono': time.monotonic(), 'unit': state, 'issued': False}
    # E1: ours_to_stop is required; no descriptor confirmation, no absent fault and no empty id permits a stop. The
    # DC-2 D2 condition stays beside it: some observation of this pass matched the registered dev/inode under its own
    # descriptor (a monotone flag), or the read made for the kill decision completed without a fault.
    described = confirmed or (decision is not None and decision.fault is None)
    checked = lifecycle.unit_answer(state, None, record, states=False)
    if isinstance(checked, lifecycle.Answer) and lifecycle.ours_to_stop(record, checked) and described:
        def stop_unit():
            answer, fault = lifecycle.caught_manager('unit stop', lambda: systemctl(['stop', unit], env))
            ledger.add('stop', fault)
            steps['stop'] = answer
            stop.update(issued=True, systemctl=answer)
        guarded('stop', stop_unit)
    else:
        ledger.add('stop', lifecycle.identity_unrecorded(record, lifecycle.loaded_answer(state, None)))
    order.append(stop)
    last: dict = {}

    def settled() -> bool:
        ended('settle')
        last['state'] = shown('settle')
        return ended('settle') and not unsettled(read('settle')) and not_ours(last['state'], invocation)
    # DC-R23d item 6 (M4T03R23-704): judged by the wait primitive, so a state read settled only after SETTLE_S is no
    # settled state; what is still running is listed from the last read below. M4T03R23-800: every settle that is not
    # ok is a problem (a late success and an expired wait alike); the readback below adds diagnostics, never clears it.
    # A recorded fault already fails the proof: the wait does not run, so it is not a timeout (C3). The unit state is
    # then the one read before the stop; after a stop it is not the unit's state now (R-509).
    problems = []
    before_stop = False
    if ledger:
        last['state'] = state
        before_stop = stop['issued']
        problems.append(f'{unit}: settle skipped: the pass recorded a fault' + (
            f'; the unit state was read before the stop and the post-stop state was not read: {state}'
            if before_stop else ''))
    else:
        settle = Deadline.after(SETTLE_S).wait(lambda: bool(guarded('settle', settled)), 0.05)
        if not settle.ok:
            if settle.value:
                late = 'an unknown time' if settle.late is None else f'{settle.late:.3f} s'
                problems.append(f'{unit}: settled only {late} after its {SETTLE_S} s bound: unproven within it')
            else:
                problems.append(f'{unit}: not settled within its {SETTLE_S} s bound: unproven')
    state = last.get('state', state)
    if not guarded('readback', lambda: ended('readback')):
        problems += [f'process {r["pid"]} did not end' for r in t.rows.values() if r['ended_mono'] is None]
    final = guarded('readback', lambda: read('readback'))
    outcome = final.outcome if final is not None else 'unreadable'
    if outcome == 'populated':
        problems.append(f'cgroup {t.cgroup} is still populated')
    # D1: every ledger entry, in order, after the still-populated sentence.
    problems += ledger.lines(f'cgroup {t.cgroup}')
    if before_stop:
        pass  # the settle-skipped line says what is known of the unit
    elif not readable(state):
        problems.append(f'{unit}: its state is unproven, systemctl show did not answer: {state}')
    elif not not_ours(state, invocation):
        problems.append(f'{unit} is still loaded: {state}' if lifecycle.Answer.printed(state, 'invocation_id') == invocation else
                        f'{unit} is loaded without an invocation of its own: unproven: {state}')
    steps.update(cgroup=outcome, unit=state, elapsed_s=round(time.monotonic() - t0, 3))
    return {'ok': not problems, 'problems': problems, 'steps': steps, 'processes': t.describe()}


_RIGHT = object()  # module-private: only grant_forward makes a ForwardRight (DC-PK1-LIFE P3)


class ForwardRight:
    """DC-PK1-LIFE P3 (PK1-R-302): the right to forward a signal to the preparation's scope, ONE object holding the
    leader `verify` held (a Verified: pid, start and the scope's cgroup read after its pidfd) and the scope identity
    read and matched (its unit, cgroup, dev/inode and InvocationID from a checked Answer naming that unit and cgroup).
    Only `grant_forward` makes one, after both. Wrap.run forwards a pending signal only while it holds one (`forward`
    is called under `self.right`, a guard rule) and clears it as the FIRST action of any fault of the gate or the run,
    so a signal pending after such a fault is never forwarded."""

    __slots__ = ('leader', 'unit', 'cgroup', 'ident', 'invocation_id')

    def __init__(self, token, leader, unit: str, cgroup: str, ident, invocation_id: str):
        if token is not _RIGHT:
            raise TypeError('a ForwardRight is made only by prepare_wrap.grant_forward')
        self.leader, self.unit, self.cgroup, self.ident, self.invocation_id = leader, unit, cgroup, ident, invocation_id

    def __copy__(self):
        raise TypeError('a ForwardRight is not copied')

    def __deepcopy__(self, memo):
        raise TypeError('a ForwardRight is not copied')

    def __reduce_ex__(self, protocol):
        raise TypeError('a ForwardRight is not pickled')


def grant_forward(leader, scope: dict, ident, shown) -> 'ForwardRight | None':
    """P3: the forward right, made only when `leader` is a Verified held in the scope's cgroup (or beneath it), the
    scope's identity `ident` was read, and `shown` is the checked Answer that names the unit, loaded, and that cgroup
    with an InvocationID: else None (no right, nothing is ever forwarded)."""
    if type(leader) is not lifecycle.Verified or not ident or not isinstance(shown, lifecycle.Answer):
        return None
    shown = shown.needing(('load_state',))
    if not isinstance(shown, lifecycle.Answer) or shown.load_state != 'loaded':
        return None
    cgroup = scope.get('cgroup')
    if not cgroup or not lifecycle.beneath(leader.cgroup, cgroup) or shown.control_group != cgroup \
            or shown.id != scope.get('name') or shown.invocation_id != scope.get('invocation_id'):
        return None
    return ForwardRight(_RIGHT, leader, scope['name'], cgroup, tuple(ident), shown.invocation_id)


class Wrap:
    durable = 0  # DC-PK1-LIFE P13: how many of rec['signals'] the last landed write of wrapper.json carried

    def __init__(self, out: Path, ls: locks.LockSet, argv: list[str], root: Path | None, say,
                 forward_grace: float = FORWARD_GRACE, kill_grace: float = KILL_GRACE):
        self.out, self.ls, self.argv, self.root, self.say = out, ls, argv, root, say
        self.forward_grace, self.kill_grace = forward_grace, kill_grace
        self.env = real_env()
        self.exec_id = tag(ls) + time.strftime('%Y%m%dT%H%M%S', time.gmtime()) + '-' + os.urandom(3).hex()
        self.unit = unit_name(self.exec_id)
        self.pending: list[tuple[int, float]] = []
        self.right: ForwardRight | None = None  # DC-PK1-LIFE P3: the forward right, cleared first by any fault
        self.rec: dict = {'exec_id': self.exec_id, 'argv': sys.argv, 'command': argv, 'out': str(out),
                          'root': str(root) if root else None, 'locks': ls.describe(), 'gate': ls.gate,
                          'started': now(), 'wrapper': {'pid': os.getpid(), 'start': start_time(os.getpid())},
                          'signals': []}
        self.lock_fd = -1

    def write(self) -> None:
        write_json(self.out / 'wrapper.json', self.rec)
        self.durable = len(self.rec.get('signals') or ())  # P13: landed, its signal rows are durable

    def unlanded_rows(self) -> list:
        """DC-PK1-LIFE P13 (PK1-F6-BODY): the signals of the rows of rec['signals'] after the last landed write
        (`durable`): what a write of wrapper.json has to make durable."""
        return [signal.Signals[row['signal']] for row in (self.rec.get('signals') or [])[self.durable:]]

    def unrecorded(self) -> list:
        """DC-PK1-LIFE P13 (PK1-F6-BODY): the handler state no landed wrapper.json carries yet: the signals on_signal
        took that are still on the pending list (no forward loop took them) and the rows no landed write carried
        (`unlanded_rows`). It is what this preparation's terminal record has to record."""
        return [sig for sig, _at in self.pending] + self.unlanded_rows()

    def finish(self, code: int, **data) -> int:
        """The terminal record (DC-PK1-LIFE M6): written in its own boundary. A record that cannot be written is said,
        with the reason, and the preparation returns 1 (its own code when it already failed), never a traceback.
        DC-PK1-LIFE N4 (PK1-R-214): it carries its reap field, `not run: <reason>` when no reap pass ran.
        DC-PK1-LIFE P12 (PK1-R-600): that rc is a lifecycle.NotWritten, so the Exit whose terminal record this is knows
        the record was not written (never a signal it let in discharged by it). P13: it names what it had to record,
        the signals of the rows no landed write carried (`unlanded_rows`; the terminal record, _fallback, puts the
        pending list's late rows in before it calls this)."""
        self.rec.update(data, exit=code, ended=now())
        self.rec.setdefault('reap', f'not run: {data.get("reason") or data.get("result") or "the preparation ended"}')
        try:
            self.write()
        except OSError as exc:
            why = lifecycle.observed(lifecycle.at_step(exc, 'record write'), None, '').fault.render()
            self.say(f'FAIL: {self.out / "wrapper.json"} not written: {why} (the preparation ended with exit {code})')
            return lifecycle.NotWritten(code or 1, signals=self.unlanded_rows())  # P13: what it had to record
        return code

    def release_lock(self, quiet: bool = False) -> list[str]:
        """The measurement lock released in its own boundary, its holder cleared first (DC-PK1-LIFE M3, M6): a close
        that failed is recorded (`lock_not_released`), said and returned, never raised; Linux released the descriptor
        whatever its close returned, so it is never retried."""
        fd, self.lock_fd = self.lock_fd, -1
        if fd < 0:
            return []
        faults = [f'{f.what}: {f.render()}' for f in lifecycle.release_fds([fd], 'lock close',
                                                                          'measurement lock not released')]
        if faults:
            self.rec['lock_not_released'] = faults
            if not quiet:  # take_lock's caller says it after the error that made take_lock release it (N5)
                self.say(f'FAIL: the measurement lock was not released cleanly: {faults}')
        return faults

    def failed_run(self, exc: Exception, held: dict) -> int:
        """DC-PK1-LIFE M6: Wrap.run after the lock was taken left by `exc`. Each finalizer in its own boundary: the
        gate aborted unless its command was released, the tracked pidfds and the lock released, then the terminal
        record naming every fault in order. The scope is left to `fixture-prepare --reap`."""
        # P5 (PK1-R-310): the exception's whole chain, the first first (a gate write's EIO before its close's EINTR)
        problems = [f'{f.what}: {f.render()}' for f in lifecycle.chain_faults(
            exc, 'the preparation did not complete', f'unhandled {type(exc).__name__} in Wrap.run')]
        if held['gate'] is not None and not held['released']:
            try:
                held['gate'].abort()
            except Exception as again:  # noqa: BLE001 -- recorded after the first fault, never raised over it
                problems.append(f'gate not aborted: {type(again).__name__}: {again}')
        if held['tracked'] is not None:
            problems += [f'{fault.what}: {fault.render()}' for fault in held['tracked'].close()]
        problems += self.release_lock()
        self.say(f'FAIL: {problems} (records: {self.out}; `fixture-prepare --reap {self.out}` ends the scope)')
        return self.finish(1, result='FAIL', reason='WRAPPER_ERROR', problems=problems)

    def on_signal(self, sig, _frame) -> None:
        self.pending.append((sig, time.monotonic()))

    def take_lock(self) -> None:
        fac = locks.check_facility(self.ls)
        self.rec['facility'] = fac
        if not fac['registered']:
            raise PrepareError(f'{fac["note"]}: the preparation runs only on a measurement host')
        # DC-PK1-LIFE N3 (PK1-R-212, PK1-R-252): held (`lock_fd`) from the moment its open succeeds; whatever fails
        # after it (the fstat, the identity, the flock, get_inheritable) releases it through release_lock, the failure
        # raised as it came and the release's fault recorded after it (`lock_not_released`).
        self.lock_fd = fd = os.open(self.ls.measure, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
        try:
            st = os.fstat(fd)
            if (st.st_dev, st.st_ino) != (fac['lock']['dev'], fac['lock']['ino']):
                raise PrepareError('the measurement lock changed between its registration check and its open')
            t0 = time.monotonic()
            try:
                fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
            except BlockingIOError:
                self.say(f'waiting for the shared measurement lock {self.ls.measure} (an exclusive measurement holds '
                         f'it)')
                fcntl.flock(fd, fcntl.LOCK_SH)
            self.rec['lock'] = {'path': str(self.ls.measure), 'dev': st.st_dev, 'ino': st.st_ino, 'mode': 'LOCK_SH',
                                'inheritable': os.get_inheritable(fd), 'requested_mono': t0,
                                'acquired_mono': time.monotonic(), 'acquired_wall': time.time(),
                                'waited_s': round(time.monotonic() - t0, 3)}
        except BaseException:
            self.release_lock(quiet=True)
            raise

    def scope_argv(self) -> list[str]:
        no_expansion = ['--expand-environment=no'] if lifecycle.systemd_run_version() >= 254 else []
        return ['systemd-run', '--user', '--scope', '--quiet', '--collect', *no_expansion, f'--unit={self.unit}',
                '-p', f'TimeoutStopSec={lifecycle.SCOPE_STOP_S}', '--']

    def run(self) -> int:
        """DC-PK1-LIFE P4 (PK1-R-310, PK1-R-311): ONE Exit. Its terminal record is wrapper.json (`finish`): every exit
        after the --out check writes it (`failed_run` for a body that raised: each finalizer in its own boundary, every
        fault of the chain in order); should anything leave that boundary, the Exit's terminal writes it. The signal
        handlers are its holds, restored after the record."""
        with lifecycle.Exit('Wrap.run', self.say) as ex:
            ex.terminal(self._fallback)
            ex.rc = self._run(ex)
        return ex.rc

    def _fallback(self, ex) -> int | None:
        # DC-PK1-LIFE P11 (PK1-R-500): a signal the forward loop never took (it came after the loop ended, or during
        # this record's write: the Exit writes it again) is recorded and fails the preparation, never rc 0 without it.
        # P12 (PK1-R-600): its rows join the record, and it leaves the pending list, only once the record carrying it
        # was replaced; a write that failed leaves both as they were and is reported to the Exit (NotWritten).
        # P13 (PK1-F6-BODY): a signal row no landed write carries (the body's write of it failed, and the failure
        # record's too) is written again here, its code and result as the body left them.
        if self.rec.get('out_checked') is not True:
            return None
        late = list(self.pending)
        if ex.entries and 'exit' not in self.rec:
            code, data = 1, {'result': 'FAIL', 'reason': 'WRAPPER_ERROR', 'problems': ex.problems()}
        elif late:
            code, data = self.rec.get('exit') or 1, {'result': 'FAIL'}
        elif (self.rec.get('signals') or [])[self.durable:]:
            code, data = self.rec.get('exit', 1), {}
        else:
            return None
        recorded = self.rec['signals']
        self.rec['signals'] = recorded + self.late_signals(late)
        got = self.finish(code, **data)
        if isinstance(got, lifecycle.NotWritten):
            self.rec['signals'] = recorded  # not durable: still pending, the rows of the next write
        else:
            del self.pending[:len(late)]  # durable now: the replace that carries them succeeded
        return got

    @staticmethod
    def late_signals(late) -> list:
        """P11: a signal row for each pending signal no forward loop took, never forwarded (the loop that holds the
        forward right has ended)."""
        return [{'signal': signal.Signals(sig).name, 'received_mono': at, 'forwarded': False,
                 'why': 'received after the forward loop ended: recorded, not forwarded'} for sig, at in late]

    def _run(self, ex) -> int:
        out = self.out
        self.right = None  # DC-PK1-LIFE P3: no forward before grant_forward
        try:
            if out.is_symlink() or not out.is_dir() or any(out.iterdir()):
                self.say(f'--out {out}: an existing empty directory is required (every preparation writes a fresh one)')
                return 64
        except OSError as exc:  # no usable output directory: nothing can hold a record, so it is said and rc 1
            self.say(f'FAIL: --out {out}: {exc}')
            return 1
        self.rec['out_checked'] = True
        try:  # DC-PK1-LIFE N4 (PK1-R-214): an existing empty --out holds the terminal record of every later exit
            self.rec['disk'] = disk.on_disk(out)
        except (OSError, disk.DiskError) as exc:
            why = lifecycle.observed(lifecycle.at_step(exc, 'disk check'), None, '').fault.render() \
                if isinstance(exc, OSError) else str(exc)
            self.say(f'FAIL: --out {out}: {why}')
            return self.finish(1, result='FAIL', reason='OUT', detail=why)
        if 'HOH_M4_LOCKS' in os.environ:
            self.say('FAIL: the preparation never runs inside a measurement (HOH_M4_LOCKS is set)')
            return self.finish(1, result='FAIL', reason='NESTED_WRAPPER')
        try:
            residue = loaded_scopes(self.ls, self.env)
            if residue:
                self.say(f'FAIL: a preparation scope is loaded already: {residue} (a running preparation or a '
                         f'residue: `fixture-prepare --reap <W>`)')
                return self.finish(1, result='FAIL', reason='PREPARE_SCOPE_LOADED', scopes=residue)
            self.take_lock()
        except (PrepareError, locks.FacilityError, OSError) as exc:
            # DC-PK1-LIFE N3, N5 (the matrix's take_lock pair): the lock's own error first, then the release of its
            # descriptor that failed after it, in the record and in what is said
            later = self.rec.pop('lock_not_released', None)
            self.say(f'FAIL: {exc}' + (f'; then the measurement lock was not released cleanly: {later}' if later else ''))
            return self.finish(1, result='FAIL', reason='LOCK', detail=str(exc),
                               **({'lock_not_released': later} if later else {}))
        # DC-PK1-LIFE M6: from here every exit has its terminal record (or says why not). `held` is what the failure
        # boundary (`failed_run`) must resolve should the body raise: the gate, whether it was released, the tracked
        # pidfds.
        held: dict = {'gate': None, 'released': False, 'tracked': None}
        try:
            self.write()  # the lock is held: recorded now, should this wrapper be SIGKILLed
            for s in SIGNALS:
                ex.handler(s, self.on_signal, taken=self.unrecorded)  # P4: restored after the terminal record
            env = dict(self.env, **{EXEC_ENV: self.exec_id, OUT_ENV: str(out)})
            gate = held['gate'] = Gated(self.argv, prefix=self.scope_argv(), env=env, start_new_session=True)
            child = gate.child
            placement: list = []

            def placed():
                if child.poll() is not None:
                    return None
                # DC-PK1-LIFE N5 (the matrix's wrap cells): a cgroup read that failed is named in the record, never
                # an absent cgroup (cgroup_of answered '' on any error); each distinct fault once, in order
                try:
                    cg = process_cgroup(child.pid)
                except OSError as exc:
                    why = lifecycle.observed(lifecycle.at_step(exc, 'process cgroup'), None, '').fault.render()
                    if why not in placement:
                        placement.append(why)
                    return None
                return cg if cg and cg.endswith('/' + self.unit) else None
            reached = Deadline.after(SCOPE_REACH_S).wait(placed, 0.01, until=lambda: child.poll() is not None)
            if placement:  # fails the preparation by name, as a scan's fault does
                self.rec['placement_faults'] = placement
                self.say(f'FAIL: the command {child.pid} was not read in its placement: {placement}')
            cgroup = reached.value if reached.ok else None   # M4T03R23-100 pattern a: late is not reached
            state = show(self.unit, self.env) if cgroup else {}
            try:
                ident = lifecycle.cgroup_id(cgroup) if cgroup else None
            except OSError as exc:  # DC-PK1-LIFE M6 (PK1-R-109): an identity that could not be read is never the scope's
                ident = None
                self.rec['scope_identity_error'] = lifecycle.observed(lifecycle.at_step(exc, 'identity stat'), None,
                                                                      '').fault.render()
            leader = {'pid': child.pid}
            try:
                leader.update(start=start_time(child.pid), pgid=os.getpgid(child.pid))
            except (OSError, IndexError, ValueError) as exc:  # N3 (PK1-R-211): named; the scope is then not ours
                failed = lifecycle.at_step(exc, 'process stat') if isinstance(exc, OSError) else \
                    lifecycle.stat_unparsed(child.pid, exc)
                leader['error'] = lifecycle.observed(failed, None, '').fault.render()
                self.say(f'FAIL: the command {child.pid} was not read: {leader["error"]}')
            # DC-PK1-LIFE M2, N1, N2, P1 (PK1-R-202): the manager's answer is checked (exit 0, Id, ControlGroup and
            # InvocationID present) before any of its properties is used; an identity it did not verify is never
            # recorded, so no signal is ever forwarded on it.
            shown = lifecycle.answer('show', state, None, ('id', 'control_group', 'invocation_id')) if cgroup else None
            trusted = isinstance(shown, lifecycle.Answer) and shown.id == self.unit and shown.control_group == cgroup
            self.rec['scope'] = {'name': self.unit, 'cgroup': cgroup, 'dev': ident and ident[0], 'ino': ident and ident[1],
                                 'invocation_id': shown.invocation_id if trusted else None, 'show': state}
            if isinstance(shown, lifecycle.Fault):
                self.rec['scope']['show_refused'] = f'{shown.what}: {shown.render()}'
            self.rec['leader'] = leader
            ok = bool(trusted and ident and leader.get('start'))
            tracked = held['tracked'] = Tracked(cgroup or '/', ident or (0, 0), out)
            not_held = []
            if ok:
                self.write()  # the identity record, before the command runs
                gate.release()
                held['released'] = True
                self.rec['released_gate'] = now()
                not_held = tracked.add(child.pid, leader['start'], role='leader')  # the command itself, once released
                if not_held:  # DC-PK1-LIFE M3: recorded here, as a later scan replaces `unreadable` and never sees it again
                    self.rec['leader_not_held'] = [f'{fault.what}: {fault.render()}' for fault in not_held]
                    self.say(f'FAIL: the command {child.pid} was not held at its release: {self.rec["leader_not_held"]}')
                else:  # P3 (PK1-R-302): the forward right holds the Verified leader and the matched scope identity
                    held_leader = (tracked.rows.get(child.pid) or {}).get('fd')
                    self.right = grant_forward(held_leader, self.rec['scope'], ident, shown)
            else:
                why = self.rec.get('scope_identity_error')
                self.say(f'FAIL: the command did not reach its scope {self.unit} ({state})'
                         + (f'; its cgroup identity was not read: {why}' if why else ''))
                gate.abort()
                self.rec['scope_failed'] = True
            rc, forwarded_at, next_scan = None, None, 0.0
            while True:
                while self.pending:
                    sig, at = self.pending.pop(0)
                    # P3 (PK1-R-302): forwarded only while the forward right is held
                    forwarded = self.forward(sig, at) if self.right is not None else self.unforwarded(sig, at)
                    forwarded_at = forwarded_at or time.monotonic()
                    if not forwarded:
                        break
                if self.rec['signals'] and not self.rec['signals'][-1]['forwarded']:
                    break
                try:
                    rc = child.wait(timeout=WAIT_STEP_S)
                    break
                except subprocess.TimeoutExpired:
                    pass
                if ok and Deadline(next_scan).reached():
                    # N3 (PK1-R-211): every scan's faults kept, in order; any of them fails the preparation by name.
                    scanned = [f'{fault.what}: {fault.render()}' for fault in tracked.scan()]
                    if scanned:
                        self.rec.setdefault('scan_faults', []).extend(scanned)
                        self.say(f'FAIL: a scan of the scope failed: {scanned}')
                    next_scan = time.monotonic() + SCAN_EVERY
                if forwarded_at is not None and Deadline(forwarded_at + self.forward_grace).expired():
                    self.rec['forward_grace_expired'] = now()
                    break
            self.rec['command'] = {'exit': rc, 'ended': now() if rc is not None else None}
            self.write()
            proof = self.reap(tracked, self.rec['scope']['invocation_id'] or '')
            if rc is None:
                rc = child.wait()
                self.rec['command'].update(exit=rc, ended=now())
            # DC-PK1-LIFE M6 (PK1-R-109): the lock, then the tracked pidfds, each released in its own boundary; a release
            # that failed after the proof fails the preparation by name (Q1) and never skips the next one or the record.
            lock_faults = self.release_lock()
            self.rec['released'] = {'closed_mono': time.monotonic(), 'closed_wall': time.time(), 'pid': os.getpid()}
            self.rec['proof_ok'] = proof['ok']
            released = self.release_tracked(tracked)
            code = rc if rc >= 0 else 128 - rc
            if not ok or not released or lock_faults or not_held or self.rec.get('scan_faults') \
                    or self.rec.get('placement_faults'):
                code = code or 1
            if code == 0 and self.root is not None:
                manifest = self.root / 'manifest.json'
                try:  # DC-PK1-LIFE M5: presence by the stat itself, FileNotFoundError only (never Path.is_file)
                    regular = stat.S_ISREG(os.stat(manifest).st_mode)
                except FileNotFoundError:
                    regular = False
                except OSError as exc:
                    why = lifecycle.observed(lifecycle.at_step(exc, 'manifest stat'), None, '').fault.render()
                    self.say(f'FAIL: {manifest} not checked: {why}')
                    return self.finish(1, result='FAIL', reason='NO_MANIFEST', detail=f'not checked: {why}')
                if not regular:
                    self.say(f'FAIL: the command exited 0 without {manifest}')
                    return self.finish(1, result='FAIL', reason='NO_MANIFEST')
            return self.finish(code, result='DONE' if code == 0 else 'FAIL')
        except Exception as exc:  # noqa: BLE001 -- DC-PK1-LIFE M6: the terminal record on every exit
            self.right = None  # P3: the forward right revoked as the fault's first action
            return self.failed_run(exc, held)

    def release_tracked(self, tracked: Tracked) -> bool:
        """The scope's pidfds released (FIX6-N1: every one, each close in its own boundary); a release that failed is
        recorded (`not_released`) and said, and fails the preparation as the close's raise did before. True when every
        pidfd was released."""
        failed = tracked.close()
        if failed:
            self.rec['not_released'] = [f'{fault.what}: {fault.render()}' for fault in failed]
            self.say(f'FAIL: pidfds of the scope not all released: {self.rec["not_released"]}')
        return not failed

    def forward(self, sig: int, at: float) -> bool:
        """`sig` to every process of the scope via `--kill-whom=all`, once the unit is still the recorded one.

        False otherwise. For a scope, `all` reaches every process in its control group (systemd 252 and later).
        Wrap.run calls it only while it holds the forward right (P3); `unforwarded` records a signal without it.
        """
        name = signal.Signals(sig).name
        row = {'signal': name, 'received_mono': at, 'forwarded': False}
        scope = self.rec.get('scope') or {}
        state = show(self.unit, self.env)
        # M2, N1, N2, P1 (PK1-R-202, PK1-R-302): forwarded only for a scope identity Wrap.run verified (its cgroup and
        # a non-empty InvocationID) and a checked answer, loaded, that names that same identity.
        shown = lifecycle.answer('show', state, None, ('load_state', 'control_group', 'invocation_id'))
        if scope.get('cgroup') and scope.get('invocation_id') and isinstance(shown, lifecycle.Answer) \
                and shown.load_state == 'loaded' and shown.control_group == scope['cgroup'] \
                and shown.invocation_id == scope['invocation_id']:
            r = systemctl(['kill', '--kill-whom=all', f'--signal={name}', self.unit], self.env)
            row.update(systemctl=r, forwarded=r['exit'] == 0, sent_mono=time.monotonic())
        else:
            row['why'] = (f'the scope identity was never verified: {scope.get("show_refused") or scope}'
                          if not (scope.get('cgroup') and scope.get('invocation_id')) else
                          f'{shown.what}: {shown.render()}' if isinstance(shown, lifecycle.Fault) else
                          f'the unit is not the recorded one: {state}')
        return self.signal_row(row)

    def unforwarded(self, sig: int, at: float) -> bool:
        """DC-PK1-LIFE P3 (PK1-R-302): a pending signal while no forward right is held: recorded, never forwarded."""
        scope = self.rec.get('scope') or {}
        return self.signal_row({'signal': signal.Signals(sig).name, 'received_mono': at, 'forwarded': False,
                                'why': 'no forward right: the scope identity or its leader was never verified: '
                                       f'{scope.get("show_refused") or self.rec.get("leader_not_held") or scope}'})

    def signal_row(self, row: dict) -> bool:
        if not row['forwarded']:
            append_jsonl(self.out / 'unproven.jsonl', {'step': 'forward', **row, **now()})
        self.rec['signals'].append(row)
        self.write()
        return row['forwarded']

    def reap(self, tracked: Tracked, invocation: str) -> dict:
        """Reaping passes until one proves the scope empty; the lock stays held until then.

        The pass loop is unbounded by design and fail-closed: a pass that does not prove the scope empty does not
        release the lock. It is self-healing when the scope's cgroup is removed: the next scan sees the cgroup id no
        longer matches, clears unreadable, and can prove the scope removed."""
        passes = 0
        while True:
            passes += 1
            try:
                proof = reap_pass(tracked, self.unit, invocation, self.env, self.kill_grace)
            except Exception as exc:  # noqa: BLE001 -- a pass that raises is a failed pass; the lock stays
                proof = {'ok': False, 'problems': [f'{type(exc).__name__}: {exc}'], 'processes': tracked.describe()}
            if proof['ok']:
                proof['passes'] = passes
                self.rec['reap'] = proof
                return proof
            append_jsonl(self.out / 'unproven.jsonl', {'step': 'reap', 'pass': passes, 'problems': proof['problems'],
                                                       **now()})
            if passes == 1 or passes % 10 == 0:
                self.say(f'the scope {self.unit} is not proven empty after {passes} pass(es): the lock stays held; '
                         f'{proof["problems"][:3]} (records: {self.out})')
            time.sleep(1.0)


def wrap(out: Path, ls: locks.LockSet, argv: list[str], root: Path | None, say, **graces) -> int:
    """The preparation's entry. DC-PK1-LIFE P4 (PK1-R-313): ONE Exit around the path resolution, the --out directory's
    checks and the Wrap's construction: a fault there is rc 1 (never an escape, never the usage error 64) with its
    terminal record, wrapper.json, created exclusively in the --out directory (never replacing a file there, so a
    check that failed is no reason to skip it), or said with the reason it was not written. A usage refusal (64: not
    an empty directory, not ours) writes nothing. From Wrap.run on, wrapper.json is Wrap.run's own terminal record."""
    with lifecycle.Exit('prepare_wrap.wrap', say) as ex:
        ex.rc = _wrap(ex, out, ls, argv, root, say, graces)
    return ex.rc


def _wrap(ex, out, ls, argv, root, say, graces) -> int:
    stage: dict = {'out': Path(out), 'run': False}

    def terminal(ex) -> int | None:
        if stage['run'] or not ex.entries:
            return None  # Wrap.run wrote its own terminal record, or a usage refusal (64) was said
        problems, where = ex.problems(), stage['out']
        try:  # exclusive create: an existing file is never replaced, whether or not the directory was checked
            write_json_new(where / 'wrapper.json', {'result': 'FAIL', 'reason': 'WRAPPER_ERROR', 'exit': 1,
                                                    'problems': problems, 'command': argv, 'out': str(where),
                                                    'reap': 'not run: the preparation never started', 'ended': now()})
        except OSError as exc:
            why = lifecycle.named(lifecycle.chain_faults(exc, f'{where / "wrapper.json"} not written', 'record write'))
            say(f'FAIL: {problems}; then {why}')
            # DC-PK1-LIFE P12: reported to the Exit, not only rc 1; P13: this Exit holds no handler, no signal to name
            return lifecycle.NotWritten(1, signals=())
        say(f'FAIL: {problems} (records: {where})')
        return 1
    ex.terminal(terminal)  # P4: registered first, written last
    where = stage['out'] = stage['out'].resolve()
    base = Path(root).resolve() if root else None
    if not out_empty(where, say):
        return 64
    w = Wrap(where, ls, argv, base, say, **graces)
    stage['run'] = True
    return w.run()


def out_empty(out: Path, say) -> bool:
    """The --out directory is an existing empty directory, not a symbolic link (False: said, the usage error). Its
    stat or listing that failed otherwise is raised: a fault, never read as the usage error (PK1-R-313)."""
    try:
        st = None if out.is_symlink() else os.stat(out)
    except (FileNotFoundError, NotADirectoryError):
        st = None
    if st is None or not stat.S_ISDIR(st.st_mode):
        say(f'--out {out}: an existing empty directory is required (every preparation writes a fresh one)')
        return False
    with os.scandir(out) as entries:
        if any(True for _ in entries):
            say(f'--out {out}: an existing empty directory is required (every preparation writes a fresh one)')
            return False
    return True


def _reap_refused(out: Path, say, reason: str) -> int:
    """An early --reap refusal still writes reap.json (ok false, recorded_gone false) and returns 1."""
    record = {'ok': False, 'problems': [reason], 'recorded_gone': False, 'processes': []}
    try:
        write_json(out / 'reap.json', record)
    except OSError as exc:
        say(f'FAIL: {reason} ({exc})')
        # DC-PK1-LIFE P12: --reap's terminal record reports it to its Exit; P13: that Exit holds no handler (no signal)
        return lifecycle.NotWritten(1, signals=())
    say(f'FAIL: {reason}')
    return 1


class _RegistrationFailed(Exception):
    """A recorded process that could not be held (Tracked.add returned its faults): the reap stops before the pass."""

    def __init__(self, faults: list):
        super().__init__('; '.join(fault.render() for fault in faults))
        self.faults = faults


def recorded_alive(pid: int, start: str) -> bool:
    """Whether the recorded process `pid` started at `start` is still running. Gone (PROC_GONE, or another start at
    that pid) is False; any other error of the /proc read is raised, so the caller names that pid unchecked (R-450)."""
    try:
        return start_time(pid) == start
    except OSError as exc:
        if lifecycle.proc_gone(exc):
            return False
        raise


PID_MAX = '/proc/sys/kernel/pid_max'


def pid_max() -> int:
    """The kernel's pid_max, the bound of a recorded pid (DC-PK1-LIFE M5). A read that fails is raised at the step
    `pid_max read`, a text that is not a number as its ValueError: the reap is then refused by it."""
    try:
        return int(Path(PID_MAX).read_text())
    except OSError as exc:
        raise lifecycle.at_step(exc, 'pid_max read')


class _Invalid(Exception):
    """A record --reap reads that is not one (DC-PK1-LIFE M5): the text names the file, the row and the field."""


def _process_row(row, where: str, limit: int) -> dict:
    """`row` when it is a process record (M5): an object whose `pid` is an int in [1, `limit`], whose `start` is a
    non-empty string and whose `role`, if present, is a string; _Invalid naming `where` and the field otherwise. Only a
    row that passed is used: nothing of it is read before."""
    if not isinstance(row, dict):
        raise _Invalid(f'{where} not checked: not an object ({type(row).__name__})')
    pid = row.get('pid')
    if type(pid) is not int or not 1 <= pid <= limit:
        raise _Invalid(f'{where} (pid {pid!r}) not checked: field pid: not an int in [1, {limit}]')
    start = row.get('start')
    if not isinstance(start, str) or not start:
        raise _Invalid(f'{where} (pid {pid}) not checked: field start: not a non-empty string ({start!r})')
    if 'role' in row and not isinstance(row['role'], str):
        raise _Invalid(f'{where} (pid {pid}) not checked: field role: not a string ({row["role"]!r})')
    return row


def _scope_row(scope, where: str) -> dict:
    """The scope record of wrapper.json (M5): an object with a `hoh-m4-prepare-` unit name, a non-empty cgroup path,
    an int dev and ino, and a string or null InvocationID; _Invalid naming the field otherwise."""
    if not isinstance(scope, dict):
        raise _Invalid(f'{where}: the scope record is incomplete: not an object ({type(scope).__name__})')
    name, cgroup = scope.get('name'), scope.get('cgroup')
    if not isinstance(name, str) or not name.startswith(UNIT_PREFIX):
        raise _Invalid(f'{where}: the scope record is incomplete: field name ({name!r})')
    if not isinstance(cgroup, str) or not cgroup:
        raise _Invalid(f'{where}: the scope record is incomplete: field cgroup ({cgroup!r})')
    for field in ('dev', 'ino'):
        if type(scope.get(field)) is not int:
            raise _Invalid(f'{where}: the scope record is incomplete: field {field} ({scope.get(field)!r})')
    if scope.get('invocation_id') is not None and not isinstance(scope['invocation_id'], str):
        raise _Invalid(f'{where}: the scope record is incomplete: field invocation_id ({scope["invocation_id"]!r})')
    return scope


def _records(out: Path) -> tuple[dict, list]:
    """wrapper.json and descendants.jsonl read and validated as a whole before any row is used (DC-PK1-LIFE M5):
    (the wrapper record, the recorded process rows: the leader, when it is not null, then each descendant). Whether
    descendants.jsonl is present is decided by reading it: FileNotFoundError only is an absent file; every other
    error, a line that does not parse and a row that is not a process record raise _Invalid naming the file, the row
    and the field. One invalid row refuses the whole reap."""
    try:
        limit = pid_max()
    except (OSError, ValueError) as exc:
        raise _Invalid(f'{PID_MAX}: not read ({lifecycle.observed(exc, None, "").fault.render()})'
                       if isinstance(exc, OSError) else f'{PID_MAX}: not a number ({exc})') from exc
    path = out / 'wrapper.json'
    try:
        rec = json.loads(path.read_text())
    except (OSError, ValueError) as exc:
        raise _Invalid(f'{path}: no scope or wrapper record ({type(exc).__name__}: {exc})') from exc
    if not isinstance(rec, dict):
        raise _Invalid(f'{path}: no scope or wrapper record (not an object: {type(rec).__name__})')
    _scope_row(rec.get('scope'), str(path))
    _process_row(rec.get('wrapper'), f'{path}: field wrapper', limit)
    leader = rec.get('leader')
    recorded = [] if leader is None else [_process_row(leader, f'{path}: field leader', limit)]
    path = out / 'descendants.jsonl'
    try:
        text = path.read_text()
    except FileNotFoundError:
        text = ''
    except OSError as exc:
        raise _Invalid(f'{path}: not read ({type(exc).__name__}: {exc})') from exc
    for n, line in enumerate(text.splitlines(), 1):
        if not line.strip():
            continue
        try:
            row = json.loads(line)
        except ValueError as exc:
            raise _Invalid(f'{path}: row {n} not read ({type(exc).__name__}: {exc})') from exc
        recorded.append(_process_row(row, f'{path}: row {n}', limit))
    return rec, recorded


def reap(out: Path, say, kill_grace: float = KILL_GRACE) -> int:
    """`fixture-prepare --reap <W>`: the scope of a preparation whose wrapper died, ended by its records.

    One reap_pass, then this function returns 1 when the scope is unproven. It does not loop. The failure record
    is `<W>/reap.json`, and the pidfds are released before the return (each close in its own boundary; a release that
    failed is named in the record and fails it, FIX6-N1). A missing scope record, an incomplete scope record, a wrapper
    record that is not one, a descendants record that cannot be read or does not parse (LOW24-R-453), or a wrapper
    that is still running writes that same failure record and returns 1. Re-invoke `--reap` for another pass. A later
    pass is self-healing when the scope's cgroup is removed.

    DC-PK1-LIFE M6: every exit writes reap.json, or says why it could not and returns 1; an exception that left the
    reap is its own failure record, never a traceback."""
    with lifecycle.Exit('reap', say) as ex:  # DC-PK1-LIFE P4: ONE exit; reap.json is its terminal record
        ex.terminal(lambda ex: _reap_refused(Path(out), say, '; '.join(ex.problems())) if ex.entries else None)
        ex.rc = _reap_entry(Path(out), say, kill_grace)
    return ex.rc


def _reap_entry(out: Path, say, kill_grace: float) -> int:
    try:  # DC-PK1-LIFE N4 (PK1-R-213): the path resolved inside the boundary; its record is written where it was given
        out = out.resolve()
        return _reap(out, say, kill_grace)
    except Exception as exc:  # noqa: BLE001 -- DC-PK1-LIFE M6: the terminal record on every exit
        if isinstance(exc, OSError) and getattr(exc, 'cgroup_at', None) is None and not out.is_absolute():
            lifecycle.at_step(exc, 'path resolve')
        fault = lifecycle.unhandled(exc, 'reap', 'the reap did not complete')
        return _reap_refused(out, say, f'{fault.what}: {fault.render()}')


def _reap(out: Path, say, kill_grace: float) -> int:
    try:  # DC-PK1-LIFE M5 (LOW24-R-453): every record validated as a whole before any row is used
        rec, recorded = _records(out)
    except _Invalid as exc:
        return _reap_refused(out, say, str(exc))
    scope, wrapper = rec['scope'], rec['wrapper']
    unit, cgroup, ident = scope['name'], scope['cgroup'], (scope['dev'], scope['ino'])
    wrapper_pid, wrapper_start = wrapper['pid'], wrapper['start']
    # pidfd_for is three-valued (DC-LOW24-CLEANUP-3 E3): unchecked is not gone. Under its own recording (DC-PK1-LIFE
    # M3): a release that failed after the identity read is named after it, never instead of it (PK1-R-108).
    checked = lifecycle.reheld({'pid': wrapper_pid, 'start': wrapper_start}, 'reap')
    later = [lifecycle.Fault(**fault) for fault in checked.get('faults', [])]
    if checked.get('unchecked') is not None:
        first = lifecycle.Fault(**checked['unchecked'])
        return _reap_refused(out, say, f'the wrapper {wrapper_pid} could not be checked: {first.render()}'
                                       + (f'; then {lifecycle.named(later)}' if later else ''))
    if checked['fd'] is not None:
        later += lifecycle.release_fds([checked['fd']], 'pidfd close', f'pidfd of the wrapper {wrapper_pid} not released')
        return _reap_refused(out, say, f'the wrapper {wrapper_pid} is still running: it reaps its scope itself'
                                       + (f'; then {lifecycle.named(later)}' if later else ''))
    env = real_env()
    tracked = Tracked(cgroup, ident, None)
    t0 = now()
    proof: dict = {'ok': False, 'problems': [], 'processes': []}
    left: list = []
    unchecked: list = []
    recorded_gone = False
    registering: dict | None = None
    try:
        # Registration sits inside the same try/finally as the pass (C4): a partial add still releases pidfds
        # and still writes reap.json, and the failure names the registration that failed (R-454).
        for row in recorded:  # each a validated process record (M5)
            registering = row
            failed = tracked.add(row['pid'], row['start'], role=row.get('role', 'descendant'), record=False)
            if failed:
                raise _RegistrationFailed(failed)
        registering = None
        try:
            proof = reap_pass(tracked, unit, scope.get('invocation_id') or '', env, kill_grace)
        except Exception as exc:  # noqa: BLE001 -- a failed pass still checks recorded pids and writes reap.json
            proof = {'ok': False, 'problems': [f'{type(exc).__name__}: {exc}'], 'processes': tracked.describe()}
        proof.setdefault('problems', [])
        for row in recorded:  # R-452: a row without a start time never got here (M5 refused it)
            try:
                still = recorded_alive(row['pid'], row['start'])
            except Exception as exc:  # noqa: BLE001 -- a check that did not finish is not a gone claim (R-450)
                unchecked.append(row['pid'])
                code = errno.errorcode.get(getattr(exc, 'errno', None), type(exc).__name__)
                proof['problems'].append(f'pid {row["pid"]} not checked: {code}: {exc}')
                proof['ok'] = False
                continue
            if still:
                left.append(row)
        if unchecked:
            proof['ok'] = False
            proof['problems'].append(f'pids not checked: {unchecked}')
        if left:
            proof['ok'] = False
            proof['problems'].append(f'recorded processes still alive: {[row["pid"] for row in left]}')
        # True only when every recorded pid was checked and every one was gone (C3, R-451).
        recorded_gone = not left and not unchecked
    except Exception as exc:  # noqa: BLE001 -- registration failed: release, record, return 1
        if registering is not None and isinstance(exc, (OSError, _RegistrationFailed)):
            fault = ('; '.join(f.render() for f in exc.faults) if isinstance(exc, _RegistrationFailed)
                     else lifecycle.observed(exc, None, 'registration failed').fault.render())
            role = registering.get('role', 'descendant')
            what = f'registration of pid {registering["pid"]} ({role}) failed: {fault}'
        else:
            code = errno.errorcode.get(getattr(exc, 'errno', None), type(exc).__name__)
            what = f'registration failed: {code}: {exc}'
        names = [row['pid'] for row in recorded]
        proof = {'ok': False, 'problems': [what, f'pids not checked: {names}'], 'processes': tracked.describe()}
        recorded_gone = False
    finally:
        released = tracked.close()  # FIX6-N1: every pidfd, never a raise that skips reap.json
    if later or released:  # a release that failed fails the reap by name, as the close's raise did before
        # DC-PK1-LIFE N3 (PK1-R-210): in the order they happened: the wrapper check's releases came before the
        # registration and the pass, the scope's releases after them.
        proof = {**proof, 'ok': False,
                 'problems': [*(f'{fault.what}: {fault.render()}' for fault in later), *proof.get('problems', []),
                              *(f'{fault.what}: {fault.render()}' for fault in released)]}
    result = {**proof, 'exec_id': rec.get('exec_id'), 'unit': unit, 'started': t0, 'ended': now(),
              'recorded': recorded, 'recorded_gone': recorded_gone}
    try:
        write_json(out / 'reap.json', result)
    except OSError as exc:  # DC-PK1-LIFE M6 (PK1-R-108): the terminal record could not be written: said, rc 1
        # P5 (PK1-R-311): in the order they happened: the reap's own faults, then the write's (an fsync's EIO before
        # its file's close EINTR), never only the last
        why = lifecycle.named(lifecycle.chain_faults(exc, f'{out / "reap.json"} not written', 'record write'))
        say(f'FAIL: the reap was {"proven" if proof["ok"] else "not proven"}: {proof["problems"]}; then {why}')
        return 1
    if not proof['ok']:
        say(f'FAIL: {unit} not proven empty: {proof["problems"]}')
        return 1
    say(f'{unit}: reaped; every recorded process is gone')
    return 0


def component(args: list[str]) -> int:
    """The lifecycle tests' seam (never the CLI): `--out W --fixture-locks DIR [--root R] [--forward-grace S]
    [--kill-grace S] -- ARGV...` on a fixture lock pair (initialized here, as test-infra does for the machine's)."""
    head, tail = (args[:args.index('--')], args[args.index('--') + 1:]) if '--' in args else (args, [])
    p = argparse.ArgumentParser(prog='prepare_wrap.component')
    p.add_argument('--out', required=True)
    p.add_argument('--fixture-locks', required=True)
    p.add_argument('--root')
    p.add_argument('--forward-grace', type=float, default=FORWARD_GRACE)
    p.add_argument('--kill-grace', type=float, default=KILL_GRACE)
    a = p.parse_args(head)
    if not tail:
        p.error('a command after --')
    ls = locks.LockSet.fixture(Path(a.fixture_locks))
    locks.fixture_init(ls)
    return wrap(Path(a.out), ls, tail, Path(a.root) if a.root else None,
                lambda text: print(f'prepare_wrap: {text}', file=sys.stderr, flush=True),
                forward_grace=a.forward_grace, kill_grace=a.kill_grace)

"""The independent guardian of one measurement execution (CR-028 §5.1 检查进程生命周期, C1; CTO decision Q2).

It runs as the transient service hoh-m4-guardian-<exec>.service of the REAL user manager (RuntimeMaxSec=3600), outside
the private manager's outer scope and outside the runner's process group. The wrapper hands it both lock descriptors
over a Unix socket (SCM_RIGHTS): the same open file descriptions, so it holds the very flocks the wrapper took and they
stay held when the runner is SIGKILLed. It keeps the ownership manifest (lifecycle.Manifest), watches the runner by
pidfd, enforces the phase limits and the work (3000 s) and cleanup (3300 s) deadlines, samples noise once a second,
and on the runner's death, a cleanup request or a deadline performs the one cleanup. It closes the lock descriptors
only after a successful cleanup proof, never otherwise (DC-M4T03A): a failed pass is recorded and the cleanup repeated,
each pass ending what is still registered and alive by pidfd. Asked by the wrapper, it closes them (and writes
released.json) before it answers with the proof, so the wrapper's own close is the last one (FLK-18). The wrapper holds
the same descriptors and, should this guardian die or overrun the cleanup deadline, performs the same cleanup itself
before it closes its copies.

Protocol: one JSON object per connection and one reply. The first connection is `hello` with the two descriptors.
"""
from __future__ import annotations
import json, os, select, signal, socket, sys, time, threading
from pathlib import Path
import admission, envelope, lifecycle, scopes
from lifecycle import marked
from locks import holds_lock
from proc import append_jsonl, cgroup_of, identity, now, process_cgroup, start_time, write_json
from deadline import Deadline, ordered

PHASE_GRACE = 5.0
SAMPLE_EVERY = 1.0
HELLO_WAIT_S = 60.0     # a wrapper that never says hello
SERVE_POLL_S = 0.2      # the serve loop's select: one pacing step between its deadline checks and samples
SIGHT_POLL_S = 0.01     # the same step while a new transient scope waits for its first process (C5F-2)
REQUEST_S = 10.0        # one client connection's request and reply
SIGHT_SHOW_S = 5.0      # the manager's answer about the units first seen together, in the serve loop (C5FIX-203)


class Guardian:
    def __init__(self, state: Path, sock_path: Path):
        self.state = state
        self.sock_path = sock_path
        self.events = state / 'guardian.jsonl'
        self.hello: dict | None = None
        self.lock_fds: list[int] = []
        self.runner_fd: int | None = None
        self.runner_cgroup: str | None = None
        self.manifest: lifecycle.Manifest | None = None
        self.phases: dict[str, dict] = {}
        self.timeouts: list[dict] = []
        self.windows: list[dict] = []
        self.sample_start = None
        self.trigger: dict | None = None
        self.proof: dict | None = None
        self.next_sample = 0.0
        self.final_verdict = None
        self.declared_changes: list[str] = []  # the declared user managers' changes by verdict --final (rebind)
        self.cleanup_rebind: dict | None = None  # the cleanup's re-read: recorded, judged only without a final verdict
        self.window_end = None
        self.retired_tree_cgroups = []
        self.teardown_ack = None
        self.teardown_proof = None
        self.teardown_thread = None
        self.teardown_cancel = threading.Event()
        self.cleanup_gate = threading.Lock()  # one cleanup pass at a time (group teardown or the full cleanup)
        self.state_lock = threading.RLock()
        self.term = False
        # The locks go only when the execution is over: the wrapper asked for the cleanup, the runner died, or the
        # service is being stopped. A cleanup a phase timeout or the work deadline started keeps them until then.
        self.over = False
        self.released: dict | None = None
        # ADR-042 R2: the registered slices' envelope sampling and what it found.
        self.envelopes: list[dict] = []
        self.envelope_violations: list[dict] = []
        # C5F-2: the real manager's new transient scopes, each looked at once (scopes.Watch), and the first sights made
        # since the last noise window, which that window carries for admission.evaluate.
        self.watch: scopes.Watch | None = None
        self.sights: list[dict] = []
        # C5FIX-357: a manifest change not yet on disk (its persist failed): retried by the serve loop and each cleanup
        # pass. C5FIX-402: the first-sight lines of registrations not yet on disk, and whether noise-verdict.json waits
        # for them, written once the persist succeeds.
        self.unpersisted = False
        self.persist_failing = False
        self.unlogged: list[dict] = []
        self.verdict_pending = False

    def log(self, event: str, **data) -> None:
        """One line of guardian.jsonl. A line that cannot be written (ENOSPC, EIO) is said on stderr, never raised: no
        write in the state directory ends this guardian (C5FIX-357)."""
        self.record(lambda: append_jsonl(self.events, {'event': event, **now(), **data}))

    # -- protocol ---------------------------------------------------------------------------------------------------
    def receive(self, conn: socket.socket) -> tuple[dict, list[int]]:
        data, fds = b'', []
        while not data.endswith(b'\n'):
            chunk, got, _flags, _addr = socket.recv_fds(conn, 1 << 16, 4)
            fds.extend(got)
            if not chunk:
                break
            data += chunk
        return json.loads(data or b'{}'), fds

    def handle(self, msg: dict, fds: list[int]) -> dict:
        op = msg.get('op')
        if op == 'hello':
            return self.on_hello(msg, fds)
        # Descriptors only a hello carries: each released in its own boundary, a release that failed logged (M3).
        for fault in lifecycle.release_fds(fds, 'descriptor close', 'descriptor not released'):
            self.log('descriptor_not_released', op=op, error=f'{fault.what}: {fault.render()}')
        if self.hello is None:
            return {'ok': False, 'error': 'no hello yet'}
        if op == 'register':
            if self.teardown_ack:
                return {'ok': False, 'error': 'teardown_started'}
            if self.trigger:
                return {'ok': False, 'error': 'cleanup started: nothing more is registered'}
            if (msg.get('item') or {}).get('kind') == 'slice':
                return self.register_envelope(msg['item'])
            # M4T03R1-009: a group unit's registration asks its manager here, in the serve loop (up to SYSTEMCTL_S); the
            # loop's span in it is recorded, so a sampling gap it caused (observation_gap) is matched to it.
            began = time.monotonic()
            try:
                rec = self.manifest.register(msg['item'])
            except (ValueError, KeyError) as exc:
                # M4T03R1-009 / LOW18-R-160: the span is recorded on the failure path too, so a gap still matches a line.
                self.log('register', ok=False, error=str(exc), serve_loop_mono=[began, time.monotonic()])
                return {'ok': False, 'error': str(exc)}
            self.log('register', item=rec, serve_loop_mono=[began, time.monotonic()])
            if not self.persist_soon():  # C5FIX-357: kept and cleaned up here, but acknowledged only once durable
                return {'ok': False, 'error': 'registered here, but the manifest could not be persisted (retried; this '
                                              'guardian ends it at its cleanup)'}
            return {'ok': True, 'item': rec}
        if op == 'phase_start':
            return self.on_phase_start(msg)
        if op == 'phase_end':
            ph = self.phases.get(msg.get('phase'))
            if ph:
                ph.update(ended=now(), status=msg.get('status'), elapsed_s=msg.get('elapsed_s'))
            self.log('phase_end', phase=msg.get('phase'), status=msg.get('status'), elapsed_s=msg.get('elapsed_s'))
            self.persist_soon()
            return {'ok': True}
        if op == 'phase_timeout':
            self.record_timeout(msg['phase'], msg['limit_seconds'], msg['elapsed_seconds'], by='phase_runner')
            if msg['phase'] in self.phases:  # the phase runner stops its own scope; no second stop by the timer
                self.phases[msg['phase']]['ended'] = now()
            return {'ok': True}
        if op == 'teardown':
            return self.on_teardown(msg)
        if op == 'teardown_status':
            with self.state_lock:
                return {'ok': self.teardown_ack is not None, 'done': self.teardown_proof is not None,
                        'proof': self.teardown_proof, 'ack': self.teardown_ack}
        if op == 'verdict':
            if msg.get('final') and self.window_end is None:
                if self.teardown_proof is None:
                    return {'ok': False, 'error': 'teardown_not_finished'}
                self.window_end = time.monotonic()
                self.declared_changes = self.rebind()
                self.final_verdict = self.verdict(self.window_end)
                self.write_verdict()
            return {'ok': True, 'verdict': self.verdict(time.monotonic()), 'timeouts': self.timeouts,
                    'window_end_mono': self.window_end}
        if op == 'cleanup':
            self.over = True
            self.start_cleanup(msg.get('reason', 'requested'))
            if self.proof is not None and self.proof['ok']:
                # Before the proof is answered (FLK-18): the wrapper's close is then the last one, so both locks are
                # free and this release record exists when it returns (ADR-042 decision 4: `released` is the release).
                self.release()
            return {'ok': True, 'proof': self.proof, 'timeouts': self.timeouts, 'verdict': self.final_verdict}
        return {'ok': False, 'error': f'unknown op {op!r}'}

    def refuse_hello(self, error: str, fds: list[int], faults=()) -> dict:
        """A refused hello (DC-PK1-LIFE M3, PK1-R-103): the runner's pidfd (its holder cleared first) and every lock
        descriptor released, each in its own boundary; the reply names the first error first, then every fault after
        it (`faults`, already in order) and every release that failed."""
        held, self.runner_fd = ([] if self.runner_fd is None else [self.runner_fd]), None
        later = [*faults, *lifecycle.release_fds(held, 'pidfd close', 'runner pidfd not released'),
                 *lifecycle.release_fds(fds, 'lock close', 'lock descriptor not released')]
        return {'ok': False, 'error': error + (f'; then {lifecycle.named(later)}' if later else '')}

    def on_hello(self, msg: dict, fds: list[int]) -> dict:
        if self.hello is not None or len(fds) != 2:
            return self.refuse_hello('hello needs exactly two lock descriptors, once', fds)
        for fd, name in zip(fds, ('slot', 'measure')):
            want = msg['locks'][name]
            try:
                st = os.fstat(fd)
                held = holds_lock(os.getpid(), want['path'], True, (st.st_dev, st.st_ino))
            except OSError as exc:  # M3: a partial check releases every descriptor the hello carried
                why = lifecycle.observed(lifecycle.at_step(exc, 'lock check'), None, '').fault.render()
                return self.refuse_hello(f'the {name} descriptor could not be checked: {why}', fds)
            if (st.st_dev, st.st_ino) != (want['dev'], want['ino']) or not held:
                return self.refuse_hello(f'the {name} descriptor is not the held lock {want}', fds)
        runner = msg['runner']
        with lifecycle.recording() as record:  # M3: a release that fails after the identity read is kept, after it
            try:
                self.runner_fd = lifecycle.pidfd_for(int(runner['pid']), str(runner['start']))
            except OSError as exc:  # DC-LOW24-CLEANUP-3 E3 (fix 5c): a runner that could not be checked is not a gone one
                record.enter(lifecycle.identity_fault(exc, runner['pid'], runner['start'], 'hello'), exc)
                first, *later = record.ordered()
                return self.refuse_hello(f'the runner could not be checked: {first.what}: {first.render()}', fds,
                                         later)
            later = record.ordered()
        if self.runner_fd is None:
            return self.refuse_hello('the runner is gone', fds, later)
        # FIX5C-N2: the protected cgroups are read with their error (process_cgroup, E3). cgroup_of answers '' on any
        # error, and the Manifest drops an empty one: the runner's cgroup would go unprotected in check_containment. A
        # cgroup that cannot be read, or has no cgroup v2 line, refuses the hello by name.
        protected = {}
        for whose, pid in (('guardian', os.getpid()), ('runner', int(runner['pid']))):
            try:
                cg = process_cgroup(pid)
                why = None if cg else f'{"the process is gone" if cg is None else "no cgroup v2 line"} (pid {pid})'
            except OSError as exc:
                cg, why = None, lifecycle.unhandled(lifecycle.at_step(exc, 'process cgroup'), 'hello', '').render()
            if why is not None:  # M3 (PK1-R-103): the read's error first, then each release that failed
                return self.refuse_hello(f'the {whose} cgroup could not be read: {why}', fds)
            protected[whose] = cg
        self.lock_fds = fds
        self.hello = msg
        self.runner_cgroup = protected['runner']
        self.manifest = lifecycle.Manifest(msg['real_env'], [protected['guardian'], self.runner_cgroup],
                                           msg.get('protected_paths'))
        self.sample_start = time.monotonic()
        me = identity(os.getpid())
        root = scopes.manager_root(me['cgroup'])
        if root is not None:
            self.watch = scopes.Watch(root)
        self.log('hello', exec_id=msg['exec_id'], runner=runner, locks=msg['locks'], deadlines=msg['deadlines'],
                 guardian=me, fixture=msg.get('fixture'),
                 scope_watch={'root': root, 'mode': self.watch.mode if self.watch else 'none: not a service of a user manager',
                              'baseline': self.watch.baseline if self.watch else []})
        self.persist_soon()
        return {'ok': True, 'guardian': me}

    def on_phase_start(self, msg: dict) -> dict:
        if self.teardown_ack:
            return {'ok': False, 'error': 'teardown_started'}
        name = msg['phase']
        refuse = None
        if self.trigger:
            refuse = 'cleanup started'
        elif self.timeouts:
            refuse = f'an earlier PHASE_TIMEOUT ({self.timeouts[0]["phase"]}): later phases do not run'
        elif name in ('backfill', 'measure') and not msg.get('dry_run') \
                and self.phases.get('fixture_verify', {}).get('status') != 'PASS':
            # Fail closed: a fixture_verify that never ran, or whose runner died before phase_end, is not a PASS.
            verified = self.phases.get('fixture_verify', {}).get('status') or 'not ended with PASS'
            refuse = f'PHASE_FAILED_EARLIER (fixture_verify {verified}): work goes directly to teardown'
        elif Deadline(self.hello['deadlines']['work_mono']).reached():
            refuse = 'the work deadline has passed'
        elif name in self.phases:
            refuse = f'phase {name} already ran'
        if refuse:
            self.log('phase_refused', phase=name, why=refuse)
            return {'ok': False, 'error': refuse}
        self.phases[name] = {'phase': name, 'limit_seconds': msg['limit_seconds'], 'started_mono': msg['started_mono'],
                             'deadline_mono': msg['started_mono'] + msg['limit_seconds'] + PHASE_GRACE,
                             'started': now(), 'ended': None, 'dry_run': bool(msg.get('dry_run'))}
        self.log('phase_start', phase=name, limit_seconds=msg['limit_seconds'])
        self.persist_soon()
        return {'ok': True}

    def on_teardown(self, msg):
        """DC-PK1-LIFE P4 (PK1-R-309): ONE Exit. The snapshot's pidfd dups are its holds from the snapshot on; the
        teardown thread's start is inside it, and the dups are the thread's (transferred) only once that start
        returned. A start that failed releases them (each in its own boundary), writes a failed teardown.json naming
        every fault in order, and answers that failure, now and on a retry."""
        with lifecycle.Exit('Guardian.on_teardown', self.log_say) as ex:
            reply: dict = {}
            ex.terminal(lambda ex: self._teardown_not_started(ex, reply))
            reply.update(self._on_teardown(ex, msg))
        return reply

    def log_say(self, text: str) -> None:
        self.log('teardown_exit', error=text)

    def _teardown_not_started(self, ex, reply: dict) -> None:
        if not ex.entries or reply:
            return
        problems = ex.problems()
        reply.update(ok=False, error=f'teardown not started: {problems}')
        if self.teardown_ack is None:
            return
        # acknowledged and durable, its thread never started: a failed teardown recorded now (never a teardown the
        # CLI waits for until the segment deadline), and a retry answered with it
        proof = {'steps': {}, 'problems': problems, 'ok': False, 'reason': 'TEARDOWN_NOT_STARTED', **self.teardown_ack,
                 'finished': now()}
        with self.state_lock:
            if self.teardown_proof is None:
                self.teardown_proof = proof
                self.record(lambda: write_json(self.state / 'teardown.json', proof))

    def _on_teardown(self, ex, msg) -> dict:
        if self.teardown_ack:
            if self.teardown_thread is None and self.teardown_proof is not None:
                return {'ok': False, 'error': 'teardown_started', 'not_started': self.teardown_proof.get('problems')}
            return {'ok': False, 'error': 'teardown_started'}
        if self.trigger:
            return {'ok': False, 'error': 'cleanup_started'}
        started = time.monotonic()
        if Deadline(self.hello['deadlines']['work_mono']).reached(started):
            return {'ok': False, 'error': 'teardown_after_work_deadline'}
        group = msg.get('group')
        if group != 'release':
            return {'ok': False, 'error': 'unknown_teardown_group'}
        if any(p['ended'] is None for p in self.phases.values()):
            return {'ok': False, 'error': 'phase_still_running'}
        deadline = self.hello['deadlines']['segment_deadline_mono']
        try:
            snapshot = self.manifest.group_snapshot(group)
        except ValueError as exc:
            return {'ok': False, 'error': str(exc)}
        ex.hold(snapshot, lambda held: held.close(), 'the teardown snapshot not released', 'pidfd close')
        ack = None
        try:  # DC-PK1-LIFE M6, N3 (PK1-R-208): the acknowledgement built and written inside one boundary
            ack = {'teardown_started_mono': started, 'segment_deadline_mono': deadline,
                   'guardian': identity(os.getpid()), 'group': group, 'exec_id': self.hello['exec_id']}
            write_json(self.state / 'teardown-ack.json', ack)  # durable before the acknowledgement
        except Exception as exc:  # noqa: BLE001 -- no acknowledgement, no teardown; the snapshot is given back
            what, step = (('teardown acknowledgement not built', 'guardian identity') if ack is None else
                          ('teardown-ack.json not written', 'record write'))
            faults = [*ex.enter_all('ack', lifecycle.chain_faults(exc, what, step)), *ex.let_go(snapshot)]
            return {'ok': False, 'error': f'teardown not started: {lifecycle.named(faults)}'}
        self.teardown_ack = ack
        thread = threading.Thread(target=self.teardown_worker, args=(snapshot, group, deadline),
                                  name='m4-release-teardown')
        ex.transfer(thread.start, snapshot)  # P4: the dups are the thread's only once its start returned
        self.teardown_thread = thread
        return {'ok': True, **self.teardown_ack}

    def teardown_worker(self, snapshot, group, deadline):
        """The group stop and its record. Whatever ends it, teardown_proof is set (M4T03R1-005): an exception after the
        stop is a failed teardown recorded now, not a teardown the CLI waits for until the segment deadline."""
        self.teardown_partial = None
        try:
            self.teardown_pass(snapshot, group, deadline)
        except Exception as exc:  # noqa: BLE001 -- failure evidence, never a successful teardown claim
            with self.state_lock:
                if self.teardown_proof is None:
                    # DC-PK1-LIFE N3 (PK1-R-209): a proof already built is appended to, never rebuilt or replaced.
                    proof = self.teardown_partial if self.teardown_partial is not None else {'steps': {}, 'problems': []}
                    proof.setdefault('problems', []).append(f'{type(exc).__name__}: {exc}')
                    proof.update(ok=False, reason=proof.get('reason') or 'TEARDOWN_WORKER_ERROR')
                    proof.update({k: v for k, v in self.teardown_ack.items() if k not in proof}, finished=now())
                    self.record(lambda: write_json(self.state / 'teardown.json', proof))
                    self.teardown_proof = proof

    def teardown_pass(self, snapshot, group, deadline):
        held = self.cleanup_gate.acquire(blocking=False)
        released = []
        try:
            if not held:
                proof = {'ok': False, 'problems': ['concurrent cleanup'], 'steps': {}}
            else:
                try:
                    proof = snapshot.group_teardown(min(deadline, time.monotonic()+30), cancel=self.teardown_cancel)
                except Exception as exc:  # failure evidence, never a successful cleanup claim
                    proof = {'ok': False, 'problems': [f'{type(exc).__name__}: {exc}'], 'steps': {}}
            self.teardown_partial = proof  # N3 (PK1-R-209): built once; every later phase only appends
        finally:
            try:
                released = snapshot.close()
            finally:  # the full cleanup waits for this gate: it is given back whatever close() does (M4T03R1-005)
                if held:
                    self.cleanup_gate.release()
        if released:  # R-650: a pidfd whose close failed fails the teardown, as when close() raised, now by name
            proof.update(ok=False, problems=[*proof.get('problems', []),
                                             *(f'{fault.what}: {fault.render()}' for fault in released)])
        with self.state_lock:
            if self.teardown_cancel.is_set():
                proof.update(ok=False, reason=(self.trigger or {}).get('reason', 'cleanup_triggered'))
            elif proof.get('ok') is not True and Deadline(deadline - 1.0).reached():
                # A stop given this deadline can return a little early. That failed stop is the segment deadline.
                proof.update(ok=False, reason='CLEANUP_UNPROVEN')
            elif Deadline(deadline).expired():
                # M4T03R23-100 pattern a: a proof that completed only after the segment deadline is not within it.
                proof.update(ok=False, reason='CLEANUP_UNPROVEN', completed_after_deadline=True)
            populated = []
            for s in self.manifest.scopes:  # N3 (PK1-R-209): each phase read caught, its faults appended in order
                if s.get('role') == 'phase' and s.get('cgroup') and s.get('ino') is not None:
                    seen = lifecycle.caught_cgroup_state(s['cgroup'], (s['dev'], s['ino']))
                    for fault in seen.faults or ((seen.fault,) if seen.fault is not None else ()):
                        proof['ok'] = False
                        proof.setdefault('problems', []).append(f'phase scope {s["name"]}: {fault.what}: '
                                                                f'{fault.render()}')
                    if seen.outcome == 'populated':
                        populated.append(s['name'])
            if populated:
                # Decision 4 step 5: phase scopes are empty at seal. A trigger reason already set wins.
                proof['ok'] = False
                proof.setdefault('problems', []).append('phase scope still populated: ' + ', '.join(populated))
                proof['populated_phase_scopes'] = populated
                proof.setdefault('reason', 'PHASE_SCOPE_POPULATED')
            proven = getattr(snapshot, 'group_proven', None)  # DC-PK1-LIFE P2: only stop_proven's verdicts make it
            if proof['ok'] and not isinstance(proven, lifecycle.Proven):
                proof.update(ok=False, reason=proof.get('reason') or 'CLEANUP_UNPROVEN')
                proof.setdefault('problems', []).append('the group teardown holds no Proven of its stops: the group '
                                                        'stays registered (DC-PK1-LIFE P2)')
            described = snapshot.describe()
            # Decision 1: envelope sampling of a slice ends at the step that removed it.
            ends = [u.get('stopped_mono') for u in (proof.get('steps') or {}).get('units', []) if u.get('role') == 'slice']
            proof['envelope'] = {'end_mono': ends[-1] if ends else None,
                                 'slices': [{'cgroup': e['cgroup'], 'ended': e['ended']} for e in self.envelopes]}
            objects = [dict(r, kind=k) for k, rows in described.items() if k not in ('protected', 'protected_paths')
                       for r in rows]
            proof.update(self.teardown_ack, finished=now(), objects=objects, manifest=described,
                         elapsed_s=time.monotonic()-self.teardown_ack['teardown_started_mono'])
            try:
                write_json(self.state / 'teardown.json', proof)
            except OSError as exc:  # N3: every error of the write, the first first (an fsync before its close)
                proof.update(ok=False, reason='TEARDOWN_RECORD_FAILED', error=lifecycle.named(lifecycle.chain_faults(
                    exc, 'teardown.json not written', 'record write')))
            if proof['ok']:
                self.retired_tree_cgroups.extend(c['path'] for c in snapshot.cgroups)
                self.retired_tree_cgroups.extend(s['cgroup'] for s in snapshot.scopes + snapshot.units if s.get('cgroup'))
                # after the proof: recorded (FIX6-N1, as R-650)
                for fault in self.manifest.forget_proven(group, proven):
                    self.log('pidfd_not_released', error=f'{fault.what}: {fault.render()}')
                self.persist_soon()
            self.teardown_proof = proof

    def register_envelope(self, item: dict) -> dict:
        """A slice to sample (decision 1): its cgroup and the envelope, beside its unit registration."""
        try:
            rec = envelope.validate(item)
        except (ValueError, TypeError) as exc:
            return {'ok': False, 'error': str(exc)}
        rec.update(group=item.get('group'), registered=now(), ended=None, state={'seen': {}, 'pending': {}})
        with self.state_lock:
            self.envelopes.append(rec)
        self.log('register', item={k: v for k, v in rec.items() if k != 'state'})
        return {'ok': True, 'item': {k: v for k, v in rec.items() if k != 'state'}}

    def envelope_registered(self) -> set:
        cgs = {u['cgroup'] for u in self.manifest.units + self.manifest.scopes if u.get('cgroup')}
        return cgs | {c['path'] for c in self.manifest.cgroups}

    def take_envelope_sample(self) -> None:
        for rec in self.envelopes:
            if rec['ended'] is not None:
                continue
            found = envelope.scan(rec['cgroup'])
            if found is None:  # the group teardown removed it: sampling ends there (decision 1)
                rec['ended'] = now()
                self.log('envelope_ended', cgroup=rec['cgroup'], at=rec['ended'])
                continue
            with self.state_lock:
                registered = self.envelope_registered()
            found_violations = envelope.judge(rec['envelope'], rec['cgroup'], found, registered, rec['state'])
            mono = time.monotonic()
            for v in found_violations:
                v.update(mono=mono, slice=rec['cgroup'], post_window=self.window_end is not None)
            self.envelope_violations.extend(found_violations)
            sample = {'mono': mono, 'slice': rec['cgroup'], 'pids': len(found['pids']), 'cgroups': len(found['cgroups']),
                      'violations': found_violations}
            self.record(lambda sample=sample: append_jsonl(self.state / 'envelope-samples.jsonl', sample))

    def record_timeout(self, phase: str, limit: float, elapsed: float, by: str) -> None:
        if any(t['phase'] == phase for t in self.timeouts):
            return
        rec = {'reason': 'PHASE_TIMEOUT', 'phase': phase, 'limit_seconds': limit, 'elapsed_seconds': round(elapsed, 3),
               'by': by, **now()}
        self.timeouts.append(rec)
        self.log('phase_timeout', **rec)
        self.record(lambda: write_json(self.state / f'phase-timeout-{phase}.json', rec))
        self.persist_soon()

    # -- noise ------------------------------------------------------------------------------------------------------
    def tree(self) -> dict:
        with self.state_lock:
            return self._tree()

    def _tree(self):
        # A scope registered at its first sight (role `descendant`) joins the tree through that sight, which the windows
        # carry (admission.evaluate), never through this list (C5F-2).
        cgroups = [s['cgroup'] for s in self.manifest.scopes + self.manifest.units
                   if s.get('cgroup') and s.get('role') != 'descendant']
        cgroups += [c['path'] for c in self.manifest.cgroups] + self.retired_tree_cgroups
        return {'tree_cgroups': cgroups, 'declared_cgroups': self.hello.get('declared_cgroups', []),
                'declared_bindings': self.hello.get('declared_bindings') or {},
                'declared_changes': self.declared_changes,
                'guardian_cgroup': cgroup_of(os.getpid()), 'runner_cgroup': self.runner_cgroup,
                'runner': self.hello.get('runner')}

    def rebind(self) -> list[str]:
        """The declared user managers' bindings read again (admission.reread; lead decision 2026-12-05): why they no
        longer hold, a failure to read them included (fail closed)."""
        return admission.reread(self.hello.get('declared_bindings') or {})

    def note_faults(self) -> None:
        """Each path the watch could not read, once, in the journal (R-350)."""
        noted = getattr(self, "_noted_faults", None)
        if noted is None:
            noted = set()
            self._noted_faults = noted
        for fault in self.watch.faults:
            path = fault.split(": ", 1)[0]
            if path in noted:
                continue
            noted.add(path)
            self.log("watch_fault", path=path, error=fault)

    def first_sights(self, rescan: bool = False, final: bool = False) -> None:
        """Look once at each new transient unit cgroup of the real manager (decisions 4a and 4b): register it when its
        first sight proves it the measurement's (admission.scope_proof), record every decision. A cgroup of a unit the
        wrapper registered by name, or inside the registered tree, needs no sight; one still empty or unreadable is
        looked at again while it is young (unless `final`: the last look at the cleanup trigger), at a sample afterwards,
        and decided as it is then. Every pending one is looked at before the manager is asked, in one `systemctl show`
        bounded by SIGHT_SHOW_S, about the scopes whose processes all descend from the runner and the services (their
        mark is in the manager) only (C5FIX-203); the cgroup must still be the object looked at after that answer. A
        proven registration is persisted at once, before its log or any other sight (C5FIX-201), and its first-sight line
        is written only once the manifest holding it is on disk (C5FIX-402): while that persist fails, the line waits
        (persist_pending writes it), so no record lets the wrapper's own verdict adopt a scope its cleanup cannot reach."""
        if self.watch is None or self.manifest is None:
            return
        self.watch.drain()
        if rescan:
            self.watch.rescan()
        self.note_faults()
        if not self.watch.pending:
            return
        runner = self.hello['runner']
        with self.state_lock:
            tree = self._tree()['tree_cgroups']
            named = {s['name'] for s in self.manifest.scopes if s.get('role') != 'descendant'}
        decided = []
        for (path, ident), first in list(self.watch.pending.items()):
            name = path.rsplit('/', 1)[1]
            if name in named or admission.within(path, tree):
                del self.watch.pending[(path, ident)]
                continue
            service = name.endswith('.service')
            seen = scopes.look_unit(path, ident) if service else scopes.look(path, int(runner['pid']), ident)
            if seen['state'] == 'gone':
                del self.watch.pending[(path, ident)]
                self.log('scope_gone_unseen', cgroup=path, dev=ident[0], ino=ident[1])  # never raises (C5FIX-357)
                continue
            if seen['state'] != 'observed' and not final and not Deadline.after(scopes.YOUNG_S, first).reached():
                continue
            del self.watch.pending[(path, ident)]
            seen.update(cgroup=path, scope=name, kind='service' if service else 'scope', first_listed_mono=first,
                        registered=False, **now())
            decided.append(seen)
        ask = [s['scope'] for s in decided if s['state'] == 'observed'
               and (s['kind'] == 'service' or admission.descent(s, runner) is None)]
        units = self.manifest.scope_states(ask, bound_s=SIGHT_SHOW_S) if ask else {}
        for seen in decided:
            if seen['scope'] in ask:
                unit = units.get(seen['scope']) or {}
                # DC-PK1-LIFE P1: the first sight's record of the raw answer (admission.scope_proof decides on it,
                # fail-closed: a field absent reads None, never loaded nor transient)
                seen['unit'] = lifecycle.Answer.view(unit, ('load_state', 'active_state', 'control_group', 'transient',
                                                            'invocation_id'))
                if seen['kind'] == 'service':  # the mark only, never the environment itself, goes into the records
                    seen['unit']['marked'] = marked(lifecycle.Answer.printed(unit, 'environment'),
                                                    self.hello.get('exec_id'))
                try:
                    current = lifecycle.cgroup_id(seen['cgroup'])
                except OSError:
                    current = None
                if current != (seen['dev'], seen['ino']):
                    seen.update(state='incomplete', replaced_after_answer=True)
            if admission.scope_proof({**seen, 'registered': True}, runner)['proven']:
                # A service is stopped by the cleanup through its manager, guarded by this sight's InvocationID, or
                # by the mark for an invocation of it this sight did not see (C5FIX-356).
                service = {'invocation_id': lifecycle.Answer.printed(seen['unit'], 'invocation_id'),
                           'mark': self.hello.get('exec_id')} \
                    if seen['kind'] == 'service' else {}
                with self.state_lock:
                    try:
                        self.manifest.register({'kind': 'scope', 'name': seen['scope'], 'cgroup': seen['cgroup'],
                                                'role': 'descendant', 'expect': [seen['dev'], seen['ino']], **service})
                    except ValueError as exc:
                        seen['registration_error'] = str(exc)
                    else:
                        seen['registered'] = True
                        self.unpersisted = True
                        self.persist_pending()
            proof = admission.scope_proof(seen, runner)
            self.sights.append(seen)
            line = dict(cgroup=seen['cgroup'], scope=seen['scope'], kind=seen['kind'], dev=seen.get('dev'),
                        ino=seen.get('ino'), proof=proof, registered=seen['registered'], members=seen.get('members'),
                        unit=seen.get('unit'), state=seen['state'])
            if seen['registered'] and self.unpersisted:
                self.unlogged.append(line)  # C5FIX-402: written by persist_pending once the manifest holds it
                continue
            # C5FIX-357: a log that cannot be written (ENOSPC, EIO) is said on stderr, never the end of this guardian.
            self.record(lambda line=line: self.log('scope_first_sight', **line))

    def persist_soon(self) -> bool:
        """Persist the manifest now; a failure is retried by persist_pending (C5FIX-357). True when it is on disk."""
        self.unpersisted = True
        self.persist_pending()
        return not self.unpersisted

    def persist_pending(self) -> None:
        """Persist the manifest while a change of it is not yet on disk (C5FIX-201, C5FIX-357): right after the change,
        and again on every turn of the serve loop and after each cleanup pass until it succeeds. A failure (ENOSPC, EIO)
        never ends this guardian, which holds the registration and cleans it up itself; it is said on stderr once per
        failing stretch, and the wrapper's own cleanup reads the manifest once it is written. Once it succeeds, the
        first-sight lines that waited for it and a noise-verdict.json held back are written (C5FIX-402)."""
        if not self.unpersisted:
            return
        try:
            self.persist()
        except Exception as exc:  # noqa: BLE001 -- kept in memory and retried; the guardian goes on serving
            if not self.persist_failing:
                self.persist_failing = True
                self.say(f'the manifest with a new registration could not be persisted ({type(exc).__name__}: {exc}); '
                         f'retrying')
            return
        self.unpersisted = False
        lines, self.unlogged = self.unlogged, []
        for line in lines:
            self.record(lambda line=line: self.log('scope_first_sight', **line))
        if self.verdict_pending:
            self.write_verdict()
        if self.persist_failing:
            self.persist_failing = False
            self.record(lambda: self.log('manifest_persisted_after_retry'))

    @staticmethod
    def say(text: str) -> None:
        try:
            print(f'guardian: {text}', file=sys.stderr, flush=True)
        except Exception:  # noqa: BLE001 -- stderr itself may fail on a full disk
            pass

    def take_sample(self) -> None:
        cover = all(holds_lock(os.getpid(), self.hello['locks'][n]['path'], True,
                               (self.hello['locks'][n]['dev'], self.hello['locks'][n]['ino'])) for n in ('slot', 'measure'))
        r = self.hello['runner']
        w = admission.sample(set(self.hello.get('cpus', [0, 1, 2, 3])), (int(r['pid']), str(r['start'])), cover)
        # After the task read: a scope that held one of these tasks is looked at now if no event announced it (C5F-2).
        # Each task carries the identities of the unit cgroups on its path (admission.observe), so a sight made now
        # decides for this window's tasks too.
        self.first_sights(rescan=True)
        w['scopes'], self.sights = self.sights, []
        w['post_window'] = self.window_end is not None
        self.windows.append(w)
        # C5FIX-357: a sample that cannot be written (ENOSPC, EIO) stays in memory for the verdict; said on stderr.
        self.record(lambda: append_jsonl(self.state / 'noise-samples.jsonl', w))

    def write_verdict(self) -> None:
        """noise-verdict.json, the verdict the wrapper's own cleanup takes first (wrapper.fallback_verdict): written only
        while the manifest on disk holds every registration, else once persist_pending succeeds (C5FIX-402), since it may
        adopt a first-sight scope; one that cannot be written is said on stderr (C5FIX-357)."""
        if self.final_verdict is None:
            return
        if self.unpersisted:
            self.verdict_pending = True
            return
        self.verdict_pending = False
        self.record(lambda: write_json(self.state / 'noise-verdict.json', self.final_verdict))

    def verdict(self, end: float) -> dict:
        if self.final_verdict is not None:
            return self.final_verdict
        # Recorded observations up to the cut (an ordering of two recorded moments: deadline.ordered).
        verdict = admission.evaluate([w for w in self.windows if not w.get('post_window') and ordered(w['mono'], end)],
                                     self.sample_start, end, self.tree(), sights=self.sights)
        found = [v for v in self.envelope_violations if not v.get('post_window') and ordered(v['mono'], end)]
        if found:  # decision 1: REFERENCE_ENV_MISMATCH, category envelope; the noise verdict is kept beside it
            verdict = {'status': 'MISMATCH', 'reason': 'REFERENCE_ENV_MISMATCH', 'category': 'envelope',
                       'mismatches': [dict(v, key='envelope') for v in found[:20]], 'violations': len(found),
                       'noise': verdict}
        return admission.exclude_dry_runs(verdict, self.phases.values())

    # -- cleanup ----------------------------------------------------------------------------------------------------
    def start_cleanup(self, reason: str) -> None:
        if self.proof is not None:
            return
        self.trigger = {'reason': reason, **now()}
        self.log('cleanup_triggered', **self.trigger)
        if self.teardown_thread is not None and self.teardown_thread.is_alive():
            self.teardown_cancel.set()
            # Each step is bounded by the segment deadline. Never run two cleanup passes concurrently.
            if not Deadline(self.hello['deadlines']['cleanup_mono']).join(self.teardown_thread):
                self.log('teardown_join_overdue')
                self.teardown_thread.join()
            if self.teardown_proof is not None:
                self.teardown_proof.update(ok=False, reason=reason)
                self.record(lambda: write_json(self.state / 'teardown.json', self.teardown_proof))
        elif reason == 'guardian_sigterm' and self.teardown_proof is not None \
                and self.teardown_proof.get('ok') is not True and not self.teardown_proof.get('reason'):
            # SIGTERM to this service also kills the systemctl stop it is waiting on, so the worker can publish
            # the failed stop and exit before this loop runs. The stop still belongs to that signal.
            self.teardown_proof.update(ok=False, reason=reason)
            self.record(lambda: write_json(self.state / 'teardown.json', self.teardown_proof))
        self.last_look()
        # The declared user managers' bindings, read again at cleanup (lead decision 2026-12-05 13:30): the measured
        # window ends at verdict --final, whose verdict is frozen once written, so after it a change is recorded only
        # (cleanup.json, the reply, wrapper.json); without a final verdict this read is the window's end and judges.
        changes = self.rebind()
        self.cleanup_rebind = {'changes': changes, 'verdict': 'frozen' if self.final_verdict is not None else 'judged'}
        self.log('declared_rebind', **self.cleanup_rebind)
        if self.final_verdict is None:
            self.declared_changes = changes
        self.final_verdict = self.verdict(time.monotonic())
        self.write_verdict()
        barrier = self.hello.get('barrier')
        if barrier:  # fixture seam only (the wrapper refuses it on the machine locks)
            cleanup_end = Deadline(self.hello['deadlines']['cleanup_mono'])
            while not Path(barrier).exists() and not cleanup_end.reached():
                cleanup_end.sleep(0.05)
            self.log('barrier_released', path=barrier)
        # The proof is retried until it holds: the locks are never released on a failed one (DC-M4T03A 1). Each pass
        # signals what is still registered and alive (TERM, then KILL after the grace), so a pass that failed because
        # a process had not yet ended is followed by one after its SIGKILL; past the cleanup deadline that is logged.
        failed, passes = None, 0
        while True:
            passes += 1
            deadline = time.monotonic() + self.hello['deadlines'].get('proof_s', 30)
            held = self.cleanup_gate.acquire(blocking=False)
            try:
                if not held:  # the group-stop worker is still in its pass: do not run a second one beside it
                    result = {'ok': False, 'problems': ['concurrent cleanup'], 'steps': {}}
                else:
                    try:
                        result = self.manifest.cleanup(deadline)
                    except Exception as exc:  # noqa: BLE001 -- a pass that raises is a failed pass: recorded, retried
                        result = {'ok': False, 'problems': [f'the cleanup pass raised {type(exc).__name__}: {exc}'], 'steps': {}}
            finally:
                if held:
                    self.cleanup_gate.release()
            self.listed_after_trigger()
            self.persist_pending()
            if result['ok']:
                break
            # Every failed pass is logged (M4T03A-400); a record that cannot be written is reported, never raised (401).
            if failed is None:
                failed = dict(result, trigger=self.trigger, at=now(), manifest=self.manifest.describe())
                self.record(lambda: write_json(self.state / 'cleanup-failed.json', failed))
            self.record(lambda: self.log('cleanup_unproven', **{'pass': passes, 'problems': result['problems']}))
            if Deadline(self.hello['deadlines']['cleanup_mono']).reached():
                self.record(lambda: self.log('cleanup_overdue', **{'pass': passes, 'problems': result['problems']}))
            time.sleep(0.5)
        result.update(trigger=self.trigger, finished=now(), passes_failed=failed is not None,
                      proof_s=round(time.monotonic() - self.trigger['mono'], 3), manifest=self.manifest.describe(),
                      declared_rebind=self.cleanup_rebind)
        if failed is not None:  # FL48-R-105: a retry names the first pass in the test output. Output only.
            print(f'passes_failed={result["passes_failed"]} first_pass_problems={failed.get("problems")}', flush=True)
        self.proof = result
        self.record(lambda: write_json(self.state / 'cleanup.json', result))  # the proof itself is the reply's
        self.log('cleanup_done', ok=result['ok'], problems=result['problems'], proof_s=result['proof_s'])

    def last_look(self) -> None:
        """At the cleanup trigger (C5FIX-202): while the runner lives, one last look decides every pending unit cgroup,
        young ones included, so a proven one is registered before the cleanup pass; what stays pending is recorded."""
        if self.watch is None:
            return
        if self.runner_fd is not None and not lifecycle.ended(self.runner_fd):
            try:
                self.first_sights(rescan=True, final=True)
            except Exception as exc:  # noqa: BLE001 -- the cleanup runs whatever this look met
                self.record(lambda: self.log('last_look_failed', error=f'{type(exc).__name__}: {exc}'))
        for (path, ident), first in list(self.watch.pending.items()):
            del self.watch.pending[(path, ident)]
            self.record(lambda path=path, ident=ident, first=first: self.log(
                'scope_unseen_at_cleanup', cgroup=path, dev=ident[0], ino=ident[1], first_listed_mono=first))

    def listed_after_trigger(self) -> None:
        """After the trigger nothing more is registered, yet the watch goes on listing until the cleanup's kill step
        (C5FIX-360): after each cleanup pass, every unit cgroup made since (by a registered process before the pass ended
        it) is recorded as `unit_listed_after_trigger`, never left unseen."""
        if self.watch is None:
            return
        try:
            self.watch.drain()
            self.watch.rescan()
        except Exception as exc:  # noqa: BLE001 -- the cleanup runs whatever the listing met
            self.record(lambda: self.log('watch_failed_after_trigger', error=f'{type(exc).__name__}: {exc}'))
            return
        self.note_faults()
        for (path, ident), first in list(self.watch.pending.items()):
            del self.watch.pending[(path, ident)]
            self.record(lambda path=path, ident=ident, first=first: self.log(
                'unit_listed_after_trigger', cgroup=path, dev=ident[0], ino=ident[1], first_listed_mono=first))

    @staticmethod
    def record(write) -> None:
        """A record that cannot be written (ENOSPC, EIO) is said on stderr, never raised: neither the cleanup (a failed
        pass, M4T03A-401) nor the serve loop (a sample, a log line, a first sight: C5FIX-357) ends on it."""
        try:
            write()
        except Exception as exc:  # noqa: BLE001
            try:
                print(f'guardian: could not write a record: {type(exc).__name__}: {exc}; going on', file=sys.stderr,
                      flush=True)
            except Exception:  # noqa: BLE001
                pass

    def release(self) -> None:
        """Close this guardian's lock descriptors once, after a successful proof: before the reply to the wrapper's
        cleanup request, or at the end of the loop when no wrapper asked (it died, or the service is being stopped)."""
        if self.released is not None:
            return
        # DC-PK1-LIFE M3: the holder is cleared before the closes, each close in its own boundary (Linux releases a
        # descriptor whatever its close returns: never retried); a release that failed is recorded, never raised.
        fds, self.lock_fds = self.lock_fds, []
        faults = lifecycle.release_fds(fds, 'lock close', 'lock descriptor not released')
        self.released = {'released': now(), 'pid': os.getpid(),
                         **({'not_released': [f'{f.what}: {f.render()}' for f in faults]} if faults else {})}
        self.record(lambda: write_json(self.state / 'released.json', self.released))  # the locks are closed either way
        self.log('locks_released', **self.released)

    def persist(self) -> None:
        with self.state_lock:  # the serve loop and the teardown worker both persist (C5FIX-206)
            write_json(self.state / 'manifest.json', {'hello': self.hello, 'manifest': self.manifest.describe() if self.manifest else None,
                                                      'phases': self.phases, 'timeouts': self.timeouts, 'retired_tree_cgroups': self.retired_tree_cgroups})

    # -- loop -------------------------------------------------------------------------------------------------------
    def check_deadlines(self) -> None:
        t = time.monotonic()
        for name, ph in self.phases.items():
            if ph['ended'] is None and Deadline(ph['deadline_mono']).reached(t):
                self.record_timeout(name, ph['limit_seconds'], t - ph['started_mono'], by='guardian')
                ph['ended'] = now()
                self.start_cleanup('phase_timeout')  # its scope's cgroup ends with every other registered object
        if self.hello and not self.trigger:
            deadline = self.teardown_ack['segment_deadline_mono'] if self.teardown_ack else self.hello['deadlines']['work_mono']
            if Deadline(deadline).reached(t):
                reason = 'CLEANUP_UNPROVEN' if self.teardown_ack else 'work_deadline'
                self.log(reason)
                self.start_cleanup(reason)

    def serve(self) -> int:
        srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        srv.bind(str(self.sock_path))
        os.chmod(self.sock_path, 0o600)
        srv.listen(16)
        self.log('listening', socket=str(self.sock_path), pid=os.getpid(), start=start_time(os.getpid()))
        signal.signal(signal.SIGTERM, lambda *_: setattr(self, 'term', True))
        idle = Deadline.after(HELLO_WAIT_S)  # a wrapper that never says hello
        while True:
            fds = [srv] + ([self.runner_fd] if self.runner_fd is not None else [])
            watching = self.watch is not None and self.watch.fileno() is not None and not self.trigger
            if watching:
                fds.append(self.watch.fileno())
            # A new scope still waiting for its first process is looked at again soon (C5F-2).
            pace = SIGHT_POLL_S if watching and self.watch.young() else SERVE_POLL_S
            ready, _, _ = select.select(fds, [], [], pace)
            if self.hello is None and (self.term or idle.expired()):
                self.log('no_hello')
                srv.close()
                self.sock_path.unlink(missing_ok=True)
                return 1
            if self.term and not self.over:
                self.over = True
                self.start_cleanup('guardian_sigterm')
            if self.runner_fd is not None and self.runner_fd in ready and not self.over:
                self.log('runner_ended')
                self.over = True
                self.runner_fd = None
                self.start_cleanup('runner_died')
            if srv in ready:
                conn, _ = srv.accept()
                conn.settimeout(REQUEST_S)
                try:
                    msg, got = self.receive(conn)
                    reply = self.handle(msg, got)
                    conn.sendall((json.dumps(reply) + '\n').encode())
                except (OSError, ValueError) as exc:
                    self.log('bad_request', error=str(exc))
                finally:
                    conn.close()
            self.persist_pending()
            if self.hello and not self.trigger:
                self.first_sights()
                if Deadline(self.next_sample).reached():
                    self.next_sample = time.monotonic() + SAMPLE_EVERY
                    self.take_sample()
                    self.take_envelope_sample()
                self.check_deadlines()
            if self.proof is not None and self.proof['ok'] and self.over:
                self.release()
                srv.close()
                try:
                    self.sock_path.unlink()
                except FileNotFoundError:
                    pass
                for fault in self.manifest.close():  # after the proof: recorded, nothing depends on it (R-650)
                    self.log('pidfd_not_released', error=f'{fault.what}: {fault.render()}')
                if self.watch is not None:
                    self.watch.close()
                return 0


def main(state: Path, sock: Path) -> int:
    state.mkdir(parents=True, exist_ok=True)
    return Guardian(state, sock).serve()

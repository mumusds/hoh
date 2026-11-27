"""The independent guardian of one measurement execution (CR-028 §5.1 检查进程生命周期, C1; CTO decision Q2).

It runs as the transient service hoh-m4-guardian-<exec>.service of the REAL user manager (RuntimeMaxSec=3600), outside
the private manager's outer scope and outside the runner's process group. The wrapper hands it both lock descriptors
over a Unix socket (SCM_RIGHTS): the same open file descriptions, so it holds the very flocks the wrapper took and they
stay held when the runner is SIGKILLed. It keeps the ownership manifest (lifecycle.Manifest), watches the runner by
pidfd, enforces the phase limits and the work (3000 s) and cleanup (3300 s) deadlines, samples noise once a second,
and on the runner's death, a cleanup request or a deadline performs the one cleanup. It closes the lock descriptors
only after a successful cleanup proof, never otherwise (DC-M4T03A): a failed pass is recorded and the cleanup repeated,
each pass ending what is still registered and alive by pidfd. The wrapper holds the same descriptors and, should this
guardian die or overrun the cleanup deadline, performs the same cleanup itself before it closes its copies.

Protocol: one JSON object per connection and one reply. The first connection is `hello` with the two descriptors.
"""
from __future__ import annotations
import json, os, select, signal, socket, sys, time
from pathlib import Path
import admission, lifecycle
from locks import holds_lock
from proc import append_jsonl, cgroup_of, identity, now, start_time, write_json

PHASE_GRACE = 5.0
SAMPLE_EVERY = 1.0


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
        self.term = False
        # The locks go only when the execution is over: the wrapper asked for the cleanup, the runner died, or the
        # service is being stopped. A cleanup a phase timeout or the work deadline started keeps them until then.
        self.over = False

    def log(self, event: str, **data) -> None:
        append_jsonl(self.events, {'event': event, **now(), **data})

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
        for fd in fds:
            os.close(fd)
        if self.hello is None:
            return {'ok': False, 'error': 'no hello yet'}
        if op == 'register':
            if self.trigger:
                return {'ok': False, 'error': 'cleanup started: nothing more is registered'}
            try:
                rec = self.manifest.register(msg['item'])
            except (ValueError, KeyError) as exc:
                return {'ok': False, 'error': str(exc)}
            self.log('register', item=rec)
            self.persist()
            return {'ok': True, 'item': rec}
        if op == 'phase_start':
            return self.on_phase_start(msg)
        if op == 'phase_end':
            ph = self.phases.get(msg.get('phase'))
            if ph:
                ph.update(ended=now(), status=msg.get('status'), elapsed_s=msg.get('elapsed_s'))
            self.log('phase_end', phase=msg.get('phase'), status=msg.get('status'), elapsed_s=msg.get('elapsed_s'))
            self.persist()
            return {'ok': True}
        if op == 'phase_timeout':
            self.record_timeout(msg['phase'], msg['limit_seconds'], msg['elapsed_seconds'], by='phase_runner')
            if msg['phase'] in self.phases:  # the phase runner stops its own scope; no second stop by the timer
                self.phases[msg['phase']]['ended'] = now()
            return {'ok': True}
        if op == 'verdict':
            return {'ok': True, 'verdict': self.verdict(time.monotonic()), 'timeouts': self.timeouts}
        if op == 'cleanup':
            self.over = True
            self.start_cleanup(msg.get('reason', 'requested'))
            return {'ok': True, 'proof': self.proof, 'timeouts': self.timeouts, 'verdict': self.final_verdict}
        return {'ok': False, 'error': f'unknown op {op!r}'}

    def on_hello(self, msg: dict, fds: list[int]) -> dict:
        if self.hello is not None or len(fds) != 2:
            for fd in fds:
                os.close(fd)
            return {'ok': False, 'error': 'hello needs exactly two lock descriptors, once'}
        for fd, name in zip(fds, ('slot', 'measure')):
            st, want = os.fstat(fd), msg['locks'][name]
            if (st.st_dev, st.st_ino) != (want['dev'], want['ino']) or not holds_lock(os.getpid(), want['path'], True, (st.st_dev, st.st_ino)):
                for f in fds:
                    os.close(f)
                return {'ok': False, 'error': f'the {name} descriptor is not the held lock {want}'}
        runner = msg['runner']
        self.runner_fd = lifecycle.pidfd_for(int(runner['pid']), str(runner['start']))
        if self.runner_fd is None:
            for f in fds:
                os.close(f)
            return {'ok': False, 'error': 'the runner is gone'}
        self.lock_fds = fds
        self.hello = msg
        self.runner_cgroup = cgroup_of(int(runner['pid']))
        self.manifest = lifecycle.Manifest(msg['real_env'], [cgroup_of(os.getpid()), self.runner_cgroup])
        self.sample_start = time.monotonic()
        me = identity(os.getpid())
        self.log('hello', exec_id=msg['exec_id'], runner=runner, locks=msg['locks'], deadlines=msg['deadlines'],
                 guardian=me, fixture=msg.get('fixture'))
        self.persist()
        return {'ok': True, 'guardian': me}

    def on_phase_start(self, msg: dict) -> dict:
        name = msg['phase']
        refuse = None
        if self.trigger:
            refuse = 'cleanup started'
        elif self.timeouts:
            refuse = f'an earlier PHASE_TIMEOUT ({self.timeouts[0]["phase"]}): later phases do not run'
        elif time.monotonic() >= self.hello['deadlines']['work_mono']:
            refuse = 'the work deadline has passed'
        elif name in self.phases:
            refuse = f'phase {name} already ran'
        if refuse:
            self.log('phase_refused', phase=name, why=refuse)
            return {'ok': False, 'error': refuse}
        self.phases[name] = {'phase': name, 'limit_seconds': msg['limit_seconds'], 'started_mono': msg['started_mono'],
                             'deadline_mono': msg['started_mono'] + msg['limit_seconds'] + PHASE_GRACE,
                             'started': now(), 'ended': None}
        self.log('phase_start', phase=name, limit_seconds=msg['limit_seconds'])
        self.persist()
        return {'ok': True}

    def record_timeout(self, phase: str, limit: float, elapsed: float, by: str) -> None:
        if any(t['phase'] == phase for t in self.timeouts):
            return
        rec = {'reason': 'PHASE_TIMEOUT', 'phase': phase, 'limit_seconds': limit, 'elapsed_seconds': round(elapsed, 3),
               'by': by, **now()}
        self.timeouts.append(rec)
        self.log('phase_timeout', **rec)
        write_json(self.state / f'phase-timeout-{phase}.json', rec)
        self.persist()

    # -- noise ------------------------------------------------------------------------------------------------------
    def tree(self) -> dict:
        cgroups = [s['cgroup'] for s in self.manifest.scopes if s.get('cgroup')]
        cgroups += [c['path'] for c in self.manifest.cgroups]
        return {'tree_cgroups': cgroups, 'declared_cgroups': self.hello.get('declared_cgroups', []),
                'guardian_cgroup': cgroup_of(os.getpid()), 'runner_cgroup': self.runner_cgroup}

    def take_sample(self) -> None:
        cover = all(holds_lock(os.getpid(), self.hello['locks'][n]['path'], True,
                               (self.hello['locks'][n]['dev'], self.hello['locks'][n]['ino'])) for n in ('slot', 'measure'))
        r = self.hello['runner']
        w = admission.sample(set(self.hello.get('cpus', [0, 1, 2, 3])), (int(r['pid']), str(r['start'])), cover)
        self.windows.append(w)
        append_jsonl(self.state / 'noise-samples.jsonl', w)

    def verdict(self, end: float) -> dict:
        return admission.evaluate(self.windows, self.sample_start, end, self.tree())

    # -- cleanup ----------------------------------------------------------------------------------------------------
    def start_cleanup(self, reason: str) -> None:
        if self.proof is not None:
            return
        self.trigger = {'reason': reason, **now()}
        self.log('cleanup_triggered', **self.trigger)
        self.final_verdict = self.verdict(time.monotonic())
        write_json(self.state / 'noise-verdict.json', self.final_verdict)
        barrier = self.hello.get('barrier')
        if barrier:  # fixture seam only (the wrapper refuses it on the machine locks)
            while not Path(barrier).exists() and time.monotonic() < self.hello['deadlines']['cleanup_mono']:
                time.sleep(0.05)
            self.log('barrier_released', path=barrier)
        # The proof is retried until it holds: the locks are never released on a failed one (DC-M4T03A 1). Each pass
        # signals what is still registered and alive (TERM, then KILL after the grace), so a pass that failed because
        # a process had not yet ended is followed by one after its SIGKILL; past the cleanup deadline that is logged.
        failed, passes = None, 0
        while True:
            passes += 1
            deadline = time.monotonic() + self.hello['deadlines'].get('proof_s', 30)
            try:
                result = self.manifest.cleanup(deadline)
            except Exception as exc:  # noqa: BLE001 -- a pass that raises is a failed pass: recorded, retried
                result = {'ok': False, 'problems': [f'the cleanup pass raised {type(exc).__name__}: {exc}'], 'steps': {}}
            if result['ok']:
                break
            # Every failed pass is logged (M4T03A-400); a record that cannot be written is reported, never raised (401).
            if failed is None:
                failed = dict(result, trigger=self.trigger, at=now(), manifest=self.manifest.describe())
                self.record(lambda: write_json(self.state / 'cleanup-failed.json', failed))
            self.record(lambda: self.log('cleanup_unproven', **{'pass': passes, 'problems': result['problems']}))
            if time.monotonic() >= self.hello['deadlines']['cleanup_mono']:
                self.record(lambda: self.log('cleanup_overdue', **{'pass': passes, 'problems': result['problems']}))
            time.sleep(0.5)
        result.update(trigger=self.trigger, finished=now(), passes_failed=failed is not None,
                      proof_s=round(time.monotonic() - self.trigger['mono'], 3), manifest=self.manifest.describe())
        self.proof = result
        write_json(self.state / 'cleanup.json', result)
        self.log('cleanup_done', ok=result['ok'], problems=result['problems'], proof_s=result['proof_s'])

    @staticmethod
    def record(write) -> None:
        try:
            write()
        except Exception as exc:  # noqa: BLE001 -- a failed-pass record never ends the cleanup (M4T03A-401)
            try:
                print(f'guardian: could not record a failed cleanup pass: {type(exc).__name__}: {exc}; retrying',
                      file=sys.stderr, flush=True)
            except Exception:  # noqa: BLE001
                pass

    def release(self) -> None:
        for fd in self.lock_fds:
            os.close(fd)
        self.lock_fds = []
        rec = {'released': now(), 'pid': os.getpid()}
        write_json(self.state / 'released.json', rec)
        self.log('locks_released', **rec)

    def persist(self) -> None:
        write_json(self.state / 'manifest.json', {'hello': self.hello, 'manifest': self.manifest.describe() if self.manifest else None,
                                                  'phases': self.phases, 'timeouts': self.timeouts})

    # -- loop -------------------------------------------------------------------------------------------------------
    def check_deadlines(self) -> None:
        t = time.monotonic()
        for name, ph in self.phases.items():
            if ph['ended'] is None and t >= ph['deadline_mono']:
                self.record_timeout(name, ph['limit_seconds'], t - ph['started_mono'], by='guardian')
                ph['ended'] = now()
                self.start_cleanup('phase_timeout')  # its scope's cgroup ends with every other registered object
        if self.hello and t >= self.hello['deadlines']['work_mono'] and not self.trigger:
            self.log('work_deadline')
            self.start_cleanup('work_deadline')

    def serve(self) -> int:
        srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        srv.bind(str(self.sock_path))
        os.chmod(self.sock_path, 0o600)
        srv.listen(16)
        self.log('listening', socket=str(self.sock_path), pid=os.getpid(), start=start_time(os.getpid()))
        signal.signal(signal.SIGTERM, lambda *_: setattr(self, 'term', True))
        idle_until = time.monotonic() + 60  # a wrapper that never says hello
        while True:
            fds = [srv] + ([self.runner_fd] if self.runner_fd is not None else [])
            timeout = 0.2
            ready, _, _ = select.select(fds, [], [], timeout)
            if self.hello is None and (self.term or time.monotonic() > idle_until):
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
                conn.settimeout(10)
                try:
                    msg, got = self.receive(conn)
                    reply = self.handle(msg, got)
                    conn.sendall((json.dumps(reply) + '\n').encode())
                except (OSError, ValueError) as exc:
                    self.log('bad_request', error=str(exc))
                finally:
                    conn.close()
            if self.hello and not self.trigger:
                if time.monotonic() >= self.next_sample:
                    self.next_sample = time.monotonic() + SAMPLE_EVERY
                    self.take_sample()
                self.check_deadlines()
            if self.proof is not None and self.proof['ok'] and self.over:
                self.release()
                srv.close()
                try:
                    self.sock_path.unlink()
                except FileNotFoundError:
                    pass
                self.manifest.close()
                return 0


def main(state: Path, sock: Path) -> int:
    state.mkdir(parents=True, exist_ok=True)
    return Guardian(state, sock).serve()

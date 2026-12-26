"""The eight detaches inside the large Tool block (M4-T10 S3-A R4; done_when `writer忙时脱离≤1s`): how the round makes them.
tui/detach.rs is the driver's part, lock_poll.py the lock's, tui_judge.detach_clause the judge's.

The round (tui_round._session) calls, in this order:
- `hold`, before Run L starts: the block's author waits in its first exchange with the host (below).
- `attach`, once Run L runs: eight TUIs behind one proxy, each settled and registered; then the poller; then the author goes on.
- `leave`, while the block is committed: one TUI after the other. The Run's watermark is read before each turn and after each
  end: a part at or below the one was committed before the Enter, a part above the other after the end.
- `close`, on every path: the poller, the driver, the TUIs, the socket's names, the author.
- `bind`, after the main attach: each TUI's run bound as every other one's (tui_bind).
- `files`, then `verdict`: what was seen beside the runs, as the bytes the round publishes, and the decision on those bytes.

The author's wait is in its launcher (bin/codex, tui_setup's own), nowhere in its fixture: only its `app-server` waits, and at
most HOLD_S, less than the product's own bound of 60 s on that first exchange (crates/hoh-app/src/host/agents.rs).

What fails here fails the detach alone: `failure` says it, everything of it is ended and read back, and the round goes on. Two
things are not its own to swallow: a signal or the round's bound (deadline.Late), and a socket or a process that did not come
back (`left`), which the main attach after it would meet.
"""
import hashlib
import json
import os
import shutil
import subprocess
import sys
import time

import deadline
import owned
import private
import proc
import setup
import tui_bind
import tui_chain
import tui_event
import tui_path
import tui_setup
from deadline import Deadline
from judge import result

SAMPLES = 8
FIRST_UNIT = 3                       # the t05 round has the execution's first TUI unit, the main attach the second
SCENARIO = 't10-detach'
HOLD_S, SETTLED_S, END_S, EXIT_S = 45, 30, 25, 60
PARTS_BEFORE = 2                     # the first turn comes once so many parts are committed
BOUND = 'tui-detach-{}'
ROUND = tui_setup.ROUND + '-detach'
LOCKS, POLLER, SAID = 'detach-locks.jsonl', 'detach-poller.json', 'detach.json'   # beside record.json, hashed in it
PART = 'public.tool_completed'       # the kind of a part's event


class Eight:
    def __init__(self, chain, ledger):
        self.chain, self.ledger = chain, ledger.child(ROUND)
        self.d = chain.base / 'detach'
        self.held, self.done = chain.base / 'block.hold', self.d / 'driver.exit'
        self.turns, self.processes, self.seconds = [], [], {}
        self.failure = self.original = self.poller = self.scripts = None
        self.left, self.runs = [], []

    # -- each step, contained -----------------------------------------------------------------------------------------------
    def step(self, name, fn):
        """`fn` unless an earlier step failed; what it raises is this detach's own failure, but for the round's."""
        if self.failure is not None:
            return
        began = time.monotonic()
        try:
            fn()
        except deadline.Late:
            raise
        except (setup.StepFailed, private.SetupError, OSError, ValueError, KeyError, TypeError) as exc:
            self.failure = f'{name}: {getattr(exc, "step", None) or getattr(exc, "reason", None) or type(exc).__name__}'
            self.close()
        self.seconds[name] = round(time.monotonic() - began, 3)

    def hold(self):
        self.step('hold', self._hold)

    def attach(self):
        self.step('attach', self._attach)

    def leave(self):
        self.step('leave', self._leave)

    # -- the author ------------------------------------------------------------------------------------------------------------
    def _hold(self):
        codex = self.chain.bin / 'codex'
        own = codex.with_name('codex.author')
        codex.rename(own)
        quoted = setup.shell_quote
        codex.write_text(
            '#!/bin/sh\n'
            'if [ "$1" = app-server ] && [ "$2" != --help ] && [ "$2" != generate-json-schema ]; then\n'
            f'  n=0; while [ -e {quoted(str(self.held))} ] && [ $n -lt {HOLD_S * 100} ]; do /bin/sleep 0.01; n=$((n+1)); done\n'
            f'fi\nexec {quoted(str(own))} "$@"\n')
        codex.chmod(0o755)
        self.held.write_text('')

    # -- the attaches ------------------------------------------------------------------------------------------------------------
    def _attach(self):
        chain, p, d = self.chain, self.chain.p, self.d
        d.mkdir()
        fifos = [d / name for name in ('arm.fifo', 'edge.fifo')]
        for fifo in fifos:
            os.mkfifo(fifo)
        plan = d / 'expectations.json'
        proc.write_json(plan, dict(scenario=SCENARIO, exec_id=p.exec_id, project=str(chain.project), run_id=chain.run_id))
        units = [private.tui_unit(p.exec_id, FIRST_UNIT + k) for k in range(SAMPLES)]
        argv = [str(chain.m4_measure), 'detach', '--dir', str(d), '--project', str(chain.project), '--run', chain.run_id,
                '--hoh', str(chain.hoh), '--tui-units', ','.join(units), '--slice', p.slice,
                *(['--no-expansion'] if p.no_expansion() else []), '--plan', str(plan), '--arm', str(fifos[0]), '--edge',
                str(fifos[1])]
        self.original = tui_setup.socket_names(chain.project)
        tui_setup.check('socket', type(self.original['host.sock']) is list, 'the host has no socket')
        end = Deadline.after(SETTLED_S).earliest(chain.end)

        def over():
            return end.expired() or self.done.exists()
        scopes = [tui_path.scope_duty(p, self.ledger, unit) for unit in units]
        driver = self.ledger.child(f'{ROUND}-driver')
        for scope in scopes:
            owned.link(driver.place, scope)
        launch = p.launcher(ROUND, argv, chain.project, d, owner=driver)
        ready = tui_path.ready_readback(p, launch, d / '1', until=over)
        self._confirm(ready['ready']['driver'], ready['proxy'])
        each = [d / str(k) for k in range(1, SAMPLES + 1)]
        for one in each:
            tui_path.wait_json(one / 'ready.json', tui_path.READY_S, over)
        for one in each:
            proc.write_json(one / 'release', {'released_mono_ns': time.monotonic_ns()})
        for one in each:
            tui = tui_path.tui_readback(p, one, chain.hoh, until=over)['tui']
            self.turns.append(dict(tui=self._confirm(tui)[0], before=None, after=None))
        tui_setup.check('detach', not end.expired(), 'the eight attaches did not settle in time')
        self._poll(fifos)
        self.held.unlink()

    def _confirm(self, *rows):
        got = [tui_setup.confirmed(dict(pid=int(r['pid']), start_time=int(r['start_time']))) for r in rows]
        self.processes += got
        return got

    def _poll(self, fifos):
        self.scripts = [self.d / name for name in ('lock-polls.jsonl', 'lock-facts.json', 'lock-ready.json')]
        argv = [sys.executable, '-I', '-B', setup.PKG / 'lock_poll.py', self.chain.host['pid'],
                self.chain.project / '.hoh/state.db-shm', *fifos, *self.scripts, os.getpid()]
        quiet = dict.fromkeys(('stdin', 'stdout', 'stderr'), subprocess.DEVNULL)
        self.poller = self.ledger.child(f'{ROUND}-locks')
        deadline.held(lambda: self.poller.popen([*map(str, argv)], kind='lock-poller', **quiet))
        self.chain.look()
        tui_setup.check('locks', Deadline.after(tui_setup.READY_S).earliest(self.chain.end).wait(
            self.scripts[2].exists, 0.01).ok, 'the lock poller took no poll')

    # -- the detaches ----------------------------------------------------------------------------------------------------------------
    def watermark(self):
        start = time.monotonic_ns()
        seq = self.chain.snapshot(self.chain.run_id)['watermark']
        return dict(start_mono_ns=start, end_mono_ns=time.monotonic_ns(), watermark=seq)

    def _leave(self):
        chain = self.chain
        begun = Deadline.after(tui_setup.BLOCK_S).earliest(chain.end).wait(lambda: len(chain.matching(
            PART, chain.run_id)) >= PARTS_BEFORE, 0.005)
        tui_setup.check('block', begun.ok, 'the first parts of the block')
        read = self.watermark()
        for k, turn in enumerate(self.turns, 1):
            turn['before'] = read
            proc.write_json(self.d / str(k) / 'turn.json', {'turn': k})
            tui_setup.check('detach', Deadline.after(END_S).earliest(chain.end).wait(
                lambda turn=turn: tui_setup.gone(turn['tui']) is True, 0.002, until=self.done.exists).ok,
                'a TUI did not end in its turn')
            turn['after'] = read = self.watermark()
        self.poller.close()
        tui_setup.check('detach', Deadline.after(EXIT_S).earliest(chain.end).wait(self.done.exists, 0.01).ok,
                        'the driver did not end')
        self.driver_exit = int(self.done.read_text())
        self.close()

    driver_exit = None

    # -- the end -----------------------------------------------------------------------------------------------------------------------
    def close(self):
        """Everything of the detach ended, and read back: `left` names what is not as it was before it."""
        try:
            self.ledger.close()
            self.left = [str(r['identity'])[:120] for r in self.ledger.rows() if r.get('ended') is not True]
            self.left += [f'process {r["pid"]}' for r in self.processes if tui_setup.gone(r) is not True]
            if self.original is not None and tui_setup.socket_names(self.chain.project) != dict(self.original, **{
                    'm4px.sock': None}):
                self.left.append('the socket names')
        finally:
            self.held.unlink(missing_ok=True)

    # -- its evidence ------------------------------------------------------------------------------------------------------------------
    def bind(self, evidence, say):
        """Each TUI's run bound under its own name, with the shared proxy's files in it."""
        self.step('bind', lambda: self._bind(evidence, say))

    def _bind(self, evidence, say):
        for k in range(1, SAMPLES + 1):
            one = self.d / str(k)
            for file in tui_chain.SEALED['proxy']:
                shutil.copyfile(self.d / file, one / file)
            tui_bind.bind_run(evidence, one, BOUND.format(k), self.chain.end, say)
            self.runs.append(BOUND.format(k))

    def files(self) -> dict:
        """{name: bytes}: the lock poller's journal and facts as it wrote them, and what this process saw. One that is not there
        is left out, and `verdict` says so."""
        held = {}
        for name, path in zip((LOCKS, POLLER), self.scripts or ()):
            try:
                held[name] = path.read_bytes()
            except OSError:
                continue
        host = {k: int(self.chain.host[k]) for k in ('pid', 'start_time')}
        held[SAID] = json.dumps(dict(
            failure=self.failure, host=host, run=self.chain.run_id, runs=self.runs, turns=self.turns, driver_exit=self.driver_exit,
            parts=[e['seq'] for e in self.chain.parts],
            attempt=self.chain.parts[0]['payload']['attempt_id'] if self.chain.parts else None, seconds=self.seconds)).encode()
        return held


def verdict(evidence, files) -> dict:
    """The round's decision (tui_path.detach_verdict) on its eight bound runs and the published bytes: SAID, the poller's journal
    and facts, and the round's own stream of the Run's events (tui_event.COMMITTED), whose parts of the block (its
    author's Attempt commits no other Tool result) SAID's must be.
    A step that failed is DETACH_NOT_MADE; evidence that is not there, not whole or not of this round's host is
    OBSERVATION_INVALID."""
    try:
        said = json.loads(files[SAID])
        if said['failure'] is not None:
            return result('FAIL', 'DETACH_NOT_MADE', step=said['failure'])
        raw, facts = files[LOCKS], json.loads(files[POLLER])
        rows = [json.loads(line) for line in raw.splitlines()]
        parts = [r['seq'] for r in map(json.loads, files[tui_event.COMMITTED].splitlines())
                 if (r['run'], r['attempt'], r['event']) == (said['run'], said['attempt'], PART)]
        for ok, what in ((facts['errors'] == [] and facts['ended_by'] == 'stop', 'the lock poller did not end well'),
                         (facts['bytes'] == len(raw) and facts['sha256'] == hashlib.sha256(raw).hexdigest(),
                          'the lock journal is not the poller\'s'),
                         (facts['polls'] == sum(type(r) is list for r in rows), 'the lock journal has not every poll'),
                         (facts['host'] == said['host']['pid'], 'the lock poller looked for another host'),
                         (said['parts'] == parts, 'the block\'s parts are not those of the round\'s stream'),
                         (said['driver_exit'] == 0, 'the driver did not exit 0')):
            if not ok:
                return result('FAIL', 'OBSERVATION_INVALID', error=[f'detach.evidence: {what}'])
        block = dict(locks=dict(host=facts['host'], file=facts['file'], rows=rows), clock=facts['clock'], turns=said['turns'],
                     parts=parts)
        runs = tuple(tui_path.read_run(evidence, name) for name in said['runs'])
    except (KeyError, TypeError, ValueError, OSError) as exc:
        return result('FAIL', 'OBSERVATION_INVALID', error=[f'detach.evidence: {type(exc).__name__}'])
    return tui_path.detach_verdict(runs, block)


def clock(files):
    """The lock poller's own clock identity, or None."""
    try:
        return json.loads(files[POLLER])['clock']
    except (KeyError, TypeError, ValueError):
        return None

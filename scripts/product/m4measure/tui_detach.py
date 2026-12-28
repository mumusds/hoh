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

The author's wait is in its launcher (bin/codex, tui_setup's own), nowhere in its fixture: only its `app-server` waits, and to
one instant of its own clock, HOLD_S after its start, less than the product's own bound of 60 s on that first exchange
(crates/hoh-app/src/host/agents.rs). It writes that instant down as it begins (WAITED), and as it ends how: the file was gone
('released') or it came to its own end. What is waited for on this side ends MARGIN_S before the author's instant, so the author
goes on because this side is ready. The proof is taken from instants alone, by `verdict` alone (T10S3P3-R-111, R-200, R-300,
R-301): this side writes down when it lets the author go, just before it takes the file away, and the last row of every wait says
that it was released, not before that and before its own instant, which was MARGIN_S away or more. A wait that went on early, let
itself go, was killed or could not write is no busy proof; the author itself goes on in every case.

Every wait here has one end more than its bound (`over`): the driver, its launcher, the lock poller, the host or its event stream
has ended, and brings nothing any more (T10S3P3-R-112, R-205).

What fails here fails the detach alone, whatever it raises: `failure` says it, everything of it is ended and read back, and the
round goes on. Two things are not its own to swallow: a signal or the round's bound (deadline.Late), and a socket or a process
that did not come back (`left`), which the main attach after it would meet.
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
import rss_poll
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
HOLD_S, MARGIN_S, SETTLED_S, END_S, EXIT_S = 45, 5, 30, 25, 60
PARTS_BEFORE = 2                     # the first turn comes once so many parts are committed
BOUND = 'tui-detach-{}'
ROUND = tui_setup.ROUND + '-detach'
LOCKS, POLLER, SAID = 'detach-locks.jsonl', 'detach-poller.json', 'detach.json'   # beside record.json, hashed in it
PART = 'public.tool_completed'       # the kind of a part's event
WAITED = ('pid', 'end_mono_ns', 'let_go_mono_ns', 'how')  # a row of the author's wait: the last two null as it begins, its end's after
RELEASED = 'released'
# The author's wait (argv: the file it waits on, the file of its rows, its seconds), a process of its launcher before the author.
WAIT = '''import json, os, sys, time
held, rows, seconds = sys.argv[1:]
end = time.monotonic_ns() + int(seconds) * 10**9
def gone():
    try:
        os.stat(held)
    except FileNotFoundError:
        return True
    except OSError:
        pass                    # no answer is not "gone"
    return False
def say(let_go, how):
    fd = os.open(rows, os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o600)
    os.write(fd, json.dumps(dict(pid=os.getpid(), end_mono_ns=end, let_go_mono_ns=let_go, how=how)).encode() + b"\\n")
    os.close(fd)
say(None, None)
while True:
    went, now = gone(), time.monotonic_ns()
    if went or now >= end:
        say(now, "released" if went else "own end")
        break
    time.sleep(0.01)
'''


class Eight:
    def __init__(self, chain, ledger):
        self.chain, self.ledger = chain, ledger.child(ROUND)
        self.d = chain.base / 'detach'
        self.held, self.waited, self.done = chain.base / 'block.hold', chain.base / 'block.waits', self.d / 'driver.exit'
        self.turns, self.processes, self.seconds = [], [], {}
        self.failure = self.detail = self.original = self.poller = self.watch = self.scripts = None
        self.clock = self.poller_ended = self.shell = self.let_go_ns = None
        self.left, self.runs, self.author = [], [], []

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
        except Exception as exc:  # noqa: BLE001 -- whatever it is, it is this decision's (T10S3P3-R-103); a signal is none
            self.failure = f'{name}: {getattr(exc, "step", None) or getattr(exc, "reason", None) or type(exc).__name__}'
            self.detail = getattr(exc, 'public_detail', None)
            self.close()
        self.seconds[name] = round(time.monotonic() - began, 3)

    def hold(self):
        self.step('hold', self._hold)

    def attach(self):
        self.step('attach', self._attach)

    def leave(self):
        self.step('leave', self._leave)

    # -- what is waited for ----------------------------------------------------------------------------------------------------
    def over(self):
        """Why nothing more comes of what is waited for, or None."""
        for ended, what in ((self.done.exists(), 'the driver ended'),        # its launcher writes this file, then ends
                            (self.shell is not None and tui_setup.gone(self.shell) is True, 'the driver\'s launcher ended'),
                            (self.watch is not None and self.watch.poll() is not None, 'the lock poller ended'),
                            (tui_setup.gone(self.chain.host) is True, 'the host ended'),
                            (self.chain.event_error, 'the event stream ended'),
                            (any(self._short(w) for w in self.waits()), 'the author goes on by itself')):
            if ended:
                return what
        return None

    def _short(self, wait):
        """Whether this wait of the author, not let go yet, ends within MARGIN_S."""
        return self.let_go_ns is None and not Deadline(wait['end_mono_ns'] / 1e9 - MARGIN_S).remaining()

    def until(self, step, probe, seconds, what, pace=0.002, end=None):
        """What `probe` says once it is true, within `seconds` and by `end`; else this step's failure, with its reason. What
        ended is looked at first, so that what it still brought is seen."""
        def seen():
            over = self.over()
            value = probe()
            return (value, over) if value or over else None
        got = Deadline.after(seconds).earliest(self.chain.end).earliest(end).wait(seen, pace)
        value, over = got.value or (None, None)
        tui_setup.check(step, got.ok and value, f'{what}: {over or "not in time"}')
        return value

    # -- the author ------------------------------------------------------------------------------------------------------------
    def _hold(self):
        codex = self.chain.bin / 'codex'
        own, made = codex.with_name('codex.author'), codex.with_name('codex.made')
        self.ledger.register('hold', str(self.held), stop=lambda: self.held.unlink(missing_ok=True),
                             ended=lambda: not self.held.exists())
        q = setup.shell_quote
        wait = ' '.join(q(str(a)) for a in (sys.executable, '-I', '-S', '-c', WAIT, self.held, self.waited, HOLD_S))
        try:
            made.write_text(
                '#!/bin/sh\n'
                f'if [ "$1" = app-server ] && [ "$2" != --help ] && [ "$2" != generate-json-schema ] && [ -e {q(str(self.held))} ]\n'
                f'then {wait} </dev/null\nfi\nexec {q(str(own))} "$@"\n')
            made.chmod(0o755)
            self.held.write_text('')
            os.link(codex, own)
            os.replace(made, codex)             # the entry is the old one or the new one, never none (T10S3P3-R-104)
        finally:
            made.unlink(missing_ok=True)

    def waits(self) -> list:
        """The author's waits: the last row of each; `author` keeps them as last read whole. None is there before the file is;
        any other failure to read them is the step's (T10S3P3-R-301)."""
        try:
            raw = self.waited.read_bytes()
        except FileNotFoundError:
            return []
        rows = _rows(raw[:raw.rfind(b'\n') + 1])
        self.author = list({(r['pid'], r['end_mono_ns']): r for r in rows}.values())
        return self.author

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
            return end.expired() or self.over()
        scopes = [tui_path.scope_duty(p, self.ledger, unit) for unit in units]
        driver = self.ledger.child(f'{ROUND}-driver')
        for scope in scopes:
            owned.link(driver.place, scope)
        launch = p.launcher(ROUND, argv, chain.project, d, owner=driver)
        ready = tui_path.ready_readback(p, launch, d / '1', until=over)
        self.shell = self._confirm(ready['driver']['launcher_shell'], ready['ready']['driver'], ready['proxy'])[0]
        each = [d / str(k) for k in range(1, SAMPLES + 1)]
        for one in each:
            tui_path.wait_json(one / 'ready.json', tui_path.READY_S, over)
        for one in each:
            proc.write_json(one / 'release', {'released_mono_ns': time.monotonic_ns()})
        for one in each:
            tui = tui_path.tui_readback(p, one, chain.hoh, until=over)['tui']
            self.turns.append(dict(tui=self._confirm(tui)[0], before=None, after=None))
        tui_setup.check('detach', not end.expired(), 'the eight attaches did not settle in time')
        self._poll(fifos, end)
        self.until('author', self.waits, SETTLED_S, 'the author\'s wait', 0.01, end)
        late = self.over()                      # once more: what was waited for may be there and this side late all the same
        tui_setup.check('author', late is None, f'the author\'s wait: {late}')
        self._let_go()

    def _let_go(self):
        """The author goes on: the instant is taken before the file goes, so no wait that saw it gone ended before it."""
        self.let_go_ns = time.monotonic_ns()
        self.held.unlink()

    def _confirm(self, *rows):
        got = [tui_setup.confirmed(dict(pid=int(r['pid']), start_time=int(r['start_time']))) for r in rows]
        self.processes += got
        return got

    def _poll(self, fifos, end):
        self.scripts = [self.d / name for name in ('lock-polls.jsonl', 'lock-facts.json', 'lock-ready.json')]
        argv = [sys.executable, '-I', '-B', setup.PKG / 'lock_poll.py', self.chain.host['pid'],
                self.chain.project / '.hoh/state.db-shm', *fifos, *self.scripts,
                ','.join(map(str, sorted(private.CPU_SET))), os.getpid()]
        quiet = dict.fromkeys(('stdin', 'stdout', 'stderr'), subprocess.DEVNULL)
        self.poller = self.ledger.child(f'{ROUND}-locks')
        self.watch = deadline.held(lambda: self.poller.popen([*map(str, argv)], kind='lock-poller', **quiet))
        self.chain.look()
        self.until('locks', self.scripts[2].exists, SETTLED_S, 'the lock poller\'s first poll', 0.01, end)

    # -- the detaches ----------------------------------------------------------------------------------------------------------------
    def watermark(self):
        start = time.monotonic_ns()
        seq = self.chain.snapshot(self.chain.run_id)['watermark']
        return dict(start_mono_ns=start, end_mono_ns=time.monotonic_ns(), watermark=seq)

    def _leave(self):
        chain = self.chain
        self.clock = rss_poll.clock_identity()
        self.until('block', lambda: len(chain.matching(PART, chain.run_id)) >= PARTS_BEFORE, tui_setup.BLOCK_S,
                   'the first parts of the block', 0.005)
        read = self.watermark()
        for k, turn in enumerate(self.turns, 1):
            turn['before'] = read
            proc.write_json(self.d / str(k) / 'turn.json', {'turn': k})
            self.until('detach', lambda turn=turn: tui_setup.gone(turn['tui']) is True, END_S,
                       'the end of a TUI in its turn')
            turn['after'] = read = self.watermark()
        self.watch = None                       # from here on its end is what is asked of it
        self.poller.close()
        self.poller_ended = time.monotonic_ns() if self.poller.ended() else None
        self.until('detach', self.done.exists, EXIT_S, 'the driver\'s end', 0.01)
        self.driver_exit = int(self.done.read_text())
        self.waits()                            # how each ended
        self.close()

    driver_exit = None

    # -- the end -----------------------------------------------------------------------------------------------------------------------
    def close(self):
        """Everything of the detach ended, and read back: `left` names what is not as it was before it. A stop that raised is this
        detach's failure, also when its resource ended (T10S3P3-R-201); a readback that failed and then came is none."""
        self.watch = None
        rows = self.ledger.close()
        raised = [r[k].partition(':')[0] for r in rows for k in ('stop_error', 'restop_error') if k in r]
        if raised and self.failure is None:
            self.failure = f'close: {raised[0]}'
        self.left = [str(r['identity'])[:120] for r in rows if r.get('ended') is not True]
        self.left += [f'process {r["pid"]}' for r in self.processes if tui_setup.gone(r) is not True]
        if self.original is not None and tui_setup.socket_names(self.chain.project) != dict(self.original, **{'m4px.sock': None}):
            self.left.append('the socket names')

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
            failure=self.failure, detail=self.detail, author=self.author, let_go_mono_ns=self.let_go_ns, clock=self.clock,
            poller_ended_mono_ns=self.poller_ended, host=host, run=self.chain.run_id, runs=self.runs, turns=self.turns,
            driver_exit=self.driver_exit,
            parts=[e['seq'] for e in self.chain.parts],
            attempt=self.chain.parts[0]['payload']['attempt_id'] if self.chain.parts else None, seconds=self.seconds)).encode()
        return held


def _rows(raw) -> list:
    """The rows of a journal, read in one way on the running side and in the verdict: a repeated key is refused."""
    return [tui_event._json(line) for line in raw.splitlines()]


def _released(waits, let_go) -> bool:
    """Whether each of the author's waits says that it ended because this side let it go at `let_go`, MARGIN_S or more before
    the end it would have come to by itself."""
    return bool(waits) and len({w['pid'] for w in waits}) == len(waits) and all(
        set(w) == set(WAITED) and w['how'] == RELEASED
        and all(type(ns) is int and ns > 0 for ns in (let_go, w['pid'], w['let_go_mono_ns'], w['end_mono_ns']))
        and deadline.ordered(let_go, w['let_go_mono_ns']) and deadline.before(w['let_go_mono_ns'], w['end_mono_ns'])
        and deadline.ordered(let_go + MARGIN_S * 10**9, w['end_mono_ns']) for w in waits)


def verdict(evidence, files, witness) -> dict:
    """The round's decision (tui_path.detach_verdict) on its eight bound runs and the published bytes: SAID, the poller's journal
    and facts, and the round's own stream of the Run's events as it is bound (`witness`: tui_event.read), whose parts of the
    block (its author's Attempt commits no other Tool result) SAID's must be.
    A step that failed is DETACH_NOT_MADE; evidence that is not there, not whole or not of this round's host is
    OBSERVATION_INVALID."""
    try:
        said = tui_event._json(files[SAID])
        if said['failure'] is not None:
            return result('FAIL', 'DETACH_NOT_MADE', step=said['failure'])
        raw, facts = files[LOCKS], tui_event._json(files[POLLER])
        rows = _rows(raw)
        parts = [r['seq'] for r in witness['rows']                  # a witness that was refused has none
                 if (r['run'], r['attempt'], r['event']) == (said['run'], said['attempt'], PART)]
        for ok, what in ((facts['errors'] == [] and facts['ended_by'] == 'stop', 'the lock poller did not end well'),
                         (facts['bytes'] == len(raw) and facts['sha256'] == hashlib.sha256(raw).hexdigest(),
                          'the lock journal is not the poller\'s'),
                         (facts['polls'] == sum(type(r) is list for r in rows), 'the lock journal has not every poll'),
                         (facts['host'] == said['host']['pid'], 'the lock poller looked for another host'),
                         (said['parts'] == parts, 'the block\'s parts are not those of the round\'s stream'),
                         (_released(said['author'], said['let_go_mono_ns']),
                          'the block\'s author did not wait for the round to let it go'),
                         (said['driver_exit'] == 0, 'the driver did not exit 0')):
            if not ok:
                return result('FAIL', 'OBSERVATION_INVALID', error=[f'detach.evidence: {what}'])
        block = dict(locks=dict(host=facts['host'], file=facts['file'], rows=rows), clock=facts['clock'], reader=said['clock'],
                     turns=said['turns'], parts=parts)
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

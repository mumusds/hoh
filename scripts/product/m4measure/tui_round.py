"""The measured TUI round on the million-event clone (M4-T10 S2-C; plan section 3; AC-064-02, AC-015-05).

measure.run calls it once, after the t05 round, in the measure phase's own process: a record that is published starts
nothing. `Round` holds what was seen and writes m4/tui-block/record.json on every path, once, with measure.run's gate stamp,
each clause a decision, NOT_RUN with its reason when nothing was seen for it.

- `clear`: nothing starts unless every earlier phase and round of this execution passed, the clone is the one whose
  backfill passed, the phase has the time and its slice, which holds every unit of it, is empty. A refusal leaves this round NOT_RUN and fails the phase.
- the session: the clone's project (tui_setup.py), the block, the driver with its bursts and its idle window, the bound
  replay, the judges. It ends PHASE_RESERVE_S + CLEANUP_S before the phase does, the end CLEANUP_S later; a signal
  ends it and waits for the end and the record (deadline.Guard: only what an attempt runs is ever cut, never what is around it).
- the end: from the session's start on the record has the failure END_NOT_PROVEN, and `prove` alone takes it away.
- a failure of a started round makes the phase fail (`blocked`), and no clause of a record with `failures` is worth a row.
  Publish before failing measure on a non-PASS clause or detach.
"""
import hashlib
import json
import os
import signal
import subprocess
import sys
import time
from pathlib import Path

import collect
import deadline
import judge
import lifecycle
import owned
import phases
import private
import proc
import release
import rss_poll
import setup
import slow_judge
import slow_round
import tui_bind
import tui_detach
import tui_event
import tui_judge
import tui_path
import tui_setup
import tui_windows
from deadline import Deadline
from judge import result

ROUND = tui_setup.ROUND
TUI_N = 2                            # the t05 round's TUI has the execution's first unit name
BOUND_RUN = 'tui-block-1'
EVENTS = 'tui-block-events'          # where the raw side files of the event clause are bound (tui_event.bind)
CLONE = 'backfill-normal'            # never the kill clone: its host was killed on purpose
INPUTS = 1000                        # the paced inputs of a size
ON_EVENT = 3                         # `.on` once so many events of a burst were seen (S2C1-R4)
IDLE_S = 10.5
# The phase's own end; this round's cleanup (a cancellation waits up to 60 s). 90 s is the alarm, not the end: from then on each call that
# is left has 1 s (deadline.Guard), and the phase's own scope ends what is left. The round has failed by then.
PHASE_RESERVE_S, CLEANUP_S = 20, 90
INTERRUPTED_S = 3                    # a stopped phase gives its leader 5 s (phases.STOP_GRACE)
SLOW_S = 110                         # the slow client's pair: 107.3 and 107.0 s on the small project
LEAST_S = 120 + SLOW_S               # plan section 7's lower estimate and the pair: with less left nothing starts
JUDGED = ('input', 'event', 'keys', 'windows', 'start_identity', 'rss', 'markers', 'anchors', 'cache', 'slow')

STANDING = ('host', 'events', 'run', 'fixture-git', 'review-hold')     # the ledger's duties that outlive the main attach


class Refused(Exception):
    """(reason, what): why the round does not start."""


class Round:
    """What the round saw, and its one record."""

    def __init__(self, evidence, say):
        self.evidence, self.log, self.guard = Path(evidence), say, deadline.Guard()
        self.clauses = {c: result('NOT_RUN', 'NOT_REACHED') for c in tui_judge.TUI_CLAUSES}
        self.detach = result('NOT_RUN', 'NOT_REACHED')
        self.failures, self.standing, self.seconds, self.marked = [], [], {}, None
        self.identities = dict.fromkeys(tui_judge.RECORD_IDENTITIES)
        self.clocks = {'driver': None, 'proxy': None, 'lock_poller': None}
        self.seen, self.files = {}, {}
        self.gate = self.blocked = self.started = self.published = False
        self.end = self.over = self.slice = self.project = self.fixture_run = None

    # -- before anything starts ---------------------------------------------------------------------------------------
    def clear(self, failed, priv) -> bool:
        """Whether the round may start; if not, the record says why."""
        try:
            self.project, self.fixture_run = _given(self.evidence, failed)
            self.over = Deadline(float(os.environ['HOH_M4_PHASE_END_MONO']) - PHASE_RESERVE_S)     # phases._run_phase
            self.end = Deadline(self.over.end - CLEANUP_S)
            cgroup = priv.records['slice']['ControlGroup']
            self.slice = cgroup, lifecycle.cgroup_id(cgroup)
            self.seen['children'] = dict(before=proc.all_children(), cut=0, after=None)     # the private manager is one
            if not Deadline(self.end.end - LEAST_S).remaining():
                raise Refused('ROUND_BUDGET', f'{self.end.remaining():.0f} s left of the {LEAST_S} s it needs at least')
            # The last look before the first start: the end of every service, scope and T05 unit, whatever their rows say.
            before = tui_setup.slice_state(*self.slice)
            self.seen['slice'] = dict(before=before, after=None)
            if before == 'empty':
                return True
            why = 'EARLIER_NOT_ENDED', f'the slice of the phase is {before}'
        except Refused as exc:
            why = exc.args
        except (OSError, ValueError, KeyError) as exc:
            why = 'ROUND_INPUT', type(exc).__name__
        self.fail(*why)
        self.blocked = True
        return False

    # -- what happened ----------------------------------------------------------------------------------------------------
    def mark(self, step):
        """The time since the last mark is `step`'s: serial spans."""
        at = deadline.now()
        self.seconds[step] = round(at - self.marked, 3)
        self.marked = at

    def say(self, text):
        """The phase's log. One that cannot be written is a fact of session.json: it stops nothing and changes no verdict."""
        try:
            self.log(text)
        except Exception as exc:  # noqa: BLE001 -- above
            self.seen['log'] = type(exc).__name__

    def fail(self, reason, step=None, detail=None):
        """The round proves nothing. The phase's log has it from `publish`: no word comes before a stop."""
        self.blocked = True
        self.failures.append(': '.join(str(x) for x in (reason, step, detail) if x is not None)[:500])

    def settled(self, failures):
        """The clauses as the round's failures leave them: what was not seen is NOT_RUN for the first one's reason, and none
        passes. Under a signal alone a clause that was judged stays as it was (`failures` makes it worthless)."""
        reasons = [f.partition(':')[0] for f in failures]
        against = [r for r in reasons if r != 'INTERRUPTED']
        out = dict(self.clauses, detach=self.detach)
        for c in (*JUDGED, 'detach'):
            if out[c].get('reason') == 'NOT_REACHED' and reasons:
                out[c] = result('NOT_RUN', reasons[0])
            elif out[c]['status'] == 'PASS' and against:
                out[c] = dict(out[c], status='FAIL', reason=against[0])
        return out

    def judge(self, model, nonce, witness=None):
        """The clauses on the bound run, the round's identities and clocks as the run's logs give them."""
        sampled = None if model.invalid else _sampled(self.files, self.seen.get('host'), _process(*model.tui))
        self.clauses.update(judged(model, self.seen, sampled, nonce, witness, INPUTS))
        if not model.invalid:
            clock = dict(zip(('boot_id', 'time_ns'), model.boot))
            self.clocks.update(driver=clock, proxy=clock, sampler=sampled and sampled[1]['clock'])
            self.identities.update(timer=_process(*model.driver), renderer=_process(*model.tui))

    # -- its life -------------------------------------------------------------------------------------------------------------
    def run(self, failed, priv, hoh, exe, helper, ledger):
        """The round on the clone, if it may start: session, end, record. `ledger` is its own, still empty."""
        if not self.clear(failed, priv):
            return
        chain = tui_setup.CloneChain(priv, hoh, exe, helper, ledger=ledger, project=self.project,
                                     fixture_run=self.fixture_run, end=self.end)
        chain.look = self.guard.look
        self.started, self.standing, self.marked = True, ['END_NOT_PROVEN'], deadline.now()
        _, ended = self.guard.attempt(lambda: _session(self, chain, ledger), self.end, signals='first')
        ended = deadline.Late() if ended is None and self.end.expired() else ended      # whatever the timer did
        self.finish(chain, ledger, ended)               # what ended it is said once the ledger is closed
        self.publish()

    def finish(self, chain, ledger, ended):
        """The end, step by step, each an attempt: what one raises is a failure, and the next one runs. After the bound a step
        has its turn of a second, no more. Only the last one can take END_NOT_PROVEN away."""
        struck = self.guard.heard.first is not None       # a signal that came by now, wherever it came
        chain.end = bound = self.over.earliest(Deadline.after(INTERRUPTED_S)) if struck else self.over
        ledger.insists = True       # its one close: what refuses to end there is stopped once more, then named
        self.mark('other')          # of a step that did not end; next to nothing after the last one
        ran, slices = self.seen.setdefault('end_steps', []), self.seen['slice']
        steps = dict(children=lambda: self.children(ledger, bound), ledger=ledger.close,
                     session=lambda: self.ended_by(ended, struck), files=lambda: _take(self.files, self.seen),
                     slice=lambda: Deadline(bound.end).wait(lambda: slices.update(
                         after=tui_setup.slice_state(*self.slice)) or slices['after'] != 'populated'),
                     diagnostics=lambda: self.diagnose(chain),
                     proofs=lambda: self.prove(ledger, bound, ran == [*steps][:-1]))
        for name, step in steps.items():
            proven, bad = self.guard.attempt(step, bound, turn=1.0)
            if bad is None:
                ran.append(name)
            else:                   # its type alone: a stop's error may carry the host's token
                self.fail('CLEANUP_ERROR', name, type(bad).__name__)
        if proven is True:          # the last step's answer, taken where nothing can cut it
            self.standing = []
        self.mark('cleanup')

    def children(self, ledger, bound):
        """A child that is neither from before the round nor the ledger's is a start that was cut before its handle came: ours
        and not waited for, so its pid is no other process. It ends before the ledger stops by name what it can ask for. A look
        that is not whole is repeated once those it knows ended, for half of what is left at most: the stops need the rest."""
        kin, rows = self.seen['children'], [r['identity'] for r in ledger.rows()]
        handles = [row.get('pid') for row in rows if isinstance(row, dict)]

        def none_left():
            known, whole = proc.children()
            left = [pid for pid, start in known if (pid, start) not in kin['before'] and pid not in handles]
            for pid in left:
                os.kill(pid, signal.SIGKILL)
                kin['cut'] += Deadline(bound.end).wait(lambda pid=pid: os.waitpid(pid, os.WNOHANG)[0], 0.01).value == pid
            return whole and not left
        tui_setup.check('children', Deadline.after(bound.remaining(floor=1.0) / 2).wait(none_left).ok, 'not read whole')

    def ended_by(self, exc, struck):
        """The session's end as a failure: a signal that came in it, whatever was raised on the way out."""
        if struck:
            self.fail('INTERRUPTED')
        elif isinstance(exc, deadline.Late):
            self.fail('ROUND_LATE')
        elif isinstance(exc, setup.StepFailed):
            self.fail('TUI_STEP_FAILED', exc.step, getattr(exc, 'public_detail', 'not observed in time'))
        elif isinstance(exc, private.SetupError):
            self.fail(exc.reason, 'setup')      # its detail may have the host's token: nowhere (R-114)
        elif exc is not None:
            self.say(f'{ROUND}: {type(exc).__name__}: {exc}'[:2000])
            self.fail('TUI_ROUND_ERROR', None, type(exc).__name__)
        if self.seen['children']['cut']:
            self.fail('START_CUT', self.seen['children']['cut'])

    def diagnose(self, chain):
        for name in self.seen.get('unread', ()):
            self.fail('SAMPLE_UNREAD', name)
        self.seen.update(project=str(self.project), fixture_run=self.fixture_run, chain=chain.facts)
        self.seen['socket_left'] = tui_setup.socket_names(self.project)
        self.seen['load_runs'] = chain.load_runs()

    def prove(self, ledger, bound, ran):
        """The one place that decides whether the end was clean (`ran`: every step before this one came to its end). The rows
        do not stand in for the slice nor the slice for them, and a clean end does not hide a cancellation that went wrong."""
        rows = self.seen['resources'] = [       # of an error its type alone, as above
            {k: v.partition(':')[0] if k.endswith('_error') else v for k, v in r.items()} for r in ledger.rows()]
        after, failures, kin = self.seen['slice']['after'], len(self.failures), self.seen['children']
        left = [str(r['identity'])[:120] for r in rows if r.get('ended') is not True]
        if not rows or left or after != 'empty':
            self.fail('RESOURCES_NOT_ENDED', f'the slice is {after}', left)
        # Every answer of its stops, and there was one: no later good reading takes a bad one back.
        for kind, reason in (('run', 'CANCEL_ERRORS'), ('host', 'HOST_STOP')):
            if any('stop' not in r or {'stop_error', 'restop_error'} & r.keys() or not all(
                    (r[k] or {}).get('ok') is True for k in ('stop', 'restop') if k in r) for r in rows if r['kind'] == kind):
                self.fail(reason)
        # The first whole look, once the rest is said: those before it alone, no command that was cut in the end itself either.
        whole = Deadline(bound.end).wait(lambda: [known for known, whole in [proc.children()] if whole]).value
        kin['after'] = whole[0] if whole else None
        if bound.expired():
            self.fail('CLEANUP_LATE')
        return ran and len(self.failures) == failures and kin['after'] == kin['before']

    def publish(self):
        """The one record, on every path. What cannot be written is said in the phase's log and fails the phase."""
        if self.published:
            return
        self.published = True
        try:
            if not self.started and not self.failures:
                self.failures.append('NOT_REACHED: the phase ended before the round')
            failures = self.failures + self.standing
            self.blocked = self.blocked or self.standing != []
            clauses = self.settled(failures)
            record = dict(gate=self.gate, mode='gate' if self.gate else 'component', detach=clauses.pop('detach'), clauses=clauses,
                          identities=self.identities, clocks=self.clocks, seconds=self.seconds, failures=failures)
            problems = tui_judge.record_problems(record)
            if problems:
                self.blocked, none = True, Round(self.evidence, None)
                record.update(clauses={c: result('NOT_RUN', 'RECORD_INVALID') for c in tui_judge.TUI_CLAUSES},
                              detach=result('NOT_RUN', 'RECORD_INVALID'),
                              identities=none.identities, clocks=none.clocks, seconds={}, failures=failures + problems)
            for failure in record['failures']:
                self.say(f'{ROUND}: {failure}')
            out = self.evidence / 'm4' / ROUND
            files = {name: held for name, held in self.files.items() if isinstance(held, bytes)}
            session = ['session.json'] * (self.started or 'log' in self.seen)
            if session:
                self.seen['rss_files'] = {name: hashlib.sha256(held).hexdigest() for name, held in files.items()}
                proc.write_json(out / 'session.json', json.loads(json.dumps(self.seen, default=str)))
            for name, held in files.items():
                (out / name).write_bytes(held)
            collect.subrecord(self.evidence, ROUND, record, [out / n for n in (*session, *files)])
            # S4 R2. Publish every decision before failing measure, including the done_when-only detaches.
            if any(c['status'] != 'PASS' for c in (*record['clauses'].values(), record['detach'])):
                self.blocked = True
        except Exception as exc:  # noqa: BLE001 -- no second file, no other writer: the phase says it and fails
            self.blocked = True
            self.say(f'{ROUND}: RECORD_NOT_WRITTEN: {type(exc).__name__}: {exc}'[:2000])


def _process(pid, start_time):
    """An identity as the judges and the sampler have it: two integers (/proc's text, a log's numbers)."""
    return dict(pid=int(pid), start_time=int(start_time))


def _given(evidence, failed):
    """(the normal clone's project, a Run of the fixture), or Refused. The rounds before this one are what this process knows
    of them (`failed`); the earlier phases and the clone are what this execution's bound records say of themselves."""
    if failed:
        raise Refused('EARLIER_FAILED', f'{", ".join(failed)} of this phase')
    m4, what, said = evidence / 'm4', None, {}

    def proven(whether):
        if not whether:
            raise Refused('EARLIER_NOT_PROVEN', what)
    try:
        for name in phases.PHASES[:phases.PHASES.index('measure')]:
            what = f'phase {name}'
            said[name] = phase = collect.read_bound(evidence, m4 / 'phases' / f'{name}.json')
            proven(phase['phase'] == name)
            if phase['status'] == 'FAIL':
                raise Refused('EARLIER_FAILED', what)
            proven(phase['status'] == 'PASS')
        what = 'the clones of the fixture'
        fixture = collect.read_bound(evidence, m4 / 'fixture.json')['fixture']
        record = collect.read_bound(evidence, collect.checked_file(evidence, fixture['record']))['record']
        roots = [(c['name'], c['root']) for c in record['clones']]
        collect.relative(evidence, m4 / 'release-root.json')        # release.root makes one that is not there
        clone = release.root(evidence) / CLONE
        proven(said['fixture_verify']['fixture_record'] == fixture['record']
               and record['status'] == 'PASS' and sorted(n for n, _ in roots) == ['backfill-kill', CLONE]
               and dict(roots)[CLONE] == str(clone) and clone.is_dir() and not clone.is_symlink())
        what = f'the backfill of {CLONE}'
        path = m4 / 'backfill/phase.json'
        phase = collect.read_bound(evidence, path)['backfill_phase']
        proven(said['backfill']['backfill_record'] == dict(path='m4/backfill/phase.json', clones=phase['clones'],
                                                           sha256=collect.sha256_file(path)))
        [(ref, status)] = [(c['record'], c['status']) for c in phase['clones'] if c['clone'] == CLONE]
        done = collect.read_bound(evidence, collect.checked_file(evidence, ref))['backfill']
        proven(ref['path'] == f'm4/backfill/{CLONE}.json' and phase['status'] == status == done['status'] == 'PASS'
               and done['clone'] == CLONE and done['project'] == str(clone / 'project') and done['kill'] is False
               and done['resources_ended'] is True)
        manifest = json.loads(collect.checked_file(evidence, fixture['manifest']).read_text())
        return clone / 'project', manifest['readback']['iterations'][0][0]
    except (OSError, ValueError, KeyError, TypeError, AttributeError, IndexError, collect.CollectError) as exc:
        raise Refused('EARLIER_NOT_PROVEN', f'{what}: {type(exc).__name__}') from None


# -- the session --------------------------------------------------------------------------------------------------------------
def _session(this, chain, ledger):
    seen = this.seen
    chain.enable_keys()
    chain.prepare(windows=True)
    this.mark('prepare')
    chain.produce()
    seen['producer'] = chain.producer
    this.mark('producer')
    chain.start_host()
    this.identities['host'] = _process(chain.host['pid'], chain.host['start_time'])
    this.mark('host')
    chain.configure()
    this.mark('team')
    eight = tui_detach.Eight(chain, ledger)     # inside the block (S3-A R4); what fails of it fails its decision alone
    eight.hold()
    chain.start_run()
    this.mark('run')
    eight.attach()
    this.mark('detach_attach')
    eight.leave()
    this.mark('detach')
    tui_setup.check('detach', not eight.left, 'something of the eight detaches did not end')
    block = chain.block()
    this.mark('block')
    chain.identity()
    plan = tui_path.block_expectations(
        exec_id=chain.p.exec_id, project=chain.project, run=chain.run_id, reader_role=tui_setup.READER,
        block_id=block['block_id'], size=block['bytes'], nonce=chain.nonce, inputs=INPUTS, served=chain.served)
    this.mark('plan')
    d = chain.base / 'driver'
    drive(chain, d, plan, ledger, seen, this.files)
    this.mark('driver')
    seen['events_sha256'] = chain.witness(this.evidence, EVENTS)
    bound = tui_bind.bind_run(this.evidence, d, BOUND_RUN, chain.end, this.say)
    seen['binding'] = {k: bound.get(k) for k in ('valid', 'reasons', 'replay_sha256')}
    this.mark('bind')
    model = tui_path.read_run(this.evidence, BOUND_RUN)
    witness = tui_event.read(this.evidence, EVENTS, seen['events_sha256'])
    this.judge(model, chain.nonce, witness)
    this.clauses['windows'] = tui_windows.measure(this, chain, model)
    this.mark('judge')
    eight.bind(this.evidence, this.say)
    this.files.update(eight.files())
    this.detach = tui_detach.verdict(this.evidence, this.files, witness)
    this.clocks['lock_poller'] = tui_detach.clock(this.files)
    this.clauses['start_identity'] = start_identity(model, witness, this.clocks)
    this.mark('detach_judge')
    if seen['driver_exit'] != 0 or bound.get('valid') is not True:
        this.fail('DRIVER_EXIT' if seen['driver_exit'] != 0 else 'RUN_NOT_BOUND')
    elif not this.failures and chain.keys:
        pair(this, chain, ledger)
        this.mark('slow')


def pair(this, chain, ledger):
    """The slow client's pair (slow_round.measure) on the round's own host, Run, clone and slice, once all of the TUI, its proxy, its
    driver and the sampler is proven over: a load of its own, no stream of the round's beside the two, the same host and Run after
    it. The clause is read back from its bound files for what the round knows, not for what its record says."""
    if not Deadline(chain.end.end - SLOW_S).remaining():
        this.clauses['slow'] = result('NOT_RUN', 'ROUND_BUDGET')
        return
    for duty in ledger.stop_order():
        if duty.kind not in STANDING:
            ledger.end(duty)
            tui_setup.check('over', duty.row is None and duty.child.ended() if duty.child is not None else duty.row['ended'] is True,
                            'something of the measured part has not ended')
    tui_setup.check('over', all(tui_setup.gone(r) is True for r in this.seen['processes']), 'a process of the driver is there')
    p, host, steer = chain.p, chain.host_identity(), chain.steer_id(tui_setup.SLOW)
    tui_setup.check('execution', collect.begin(this.evidence)['exec_id'] == p.exec_id, 'the evidence is another execution\'s')
    chain.facts['standing'] = standing = chain.standing()
    chain.cut_events()
    slow_round.measure(p, ledger, this.evidence, chain.end, host=dict(host, project=chain.project, exe=chain.m4_measure),
                       run=chain.run_id, start=lambda: chain.slow_load(dict(slow_judge.DESIGN)), steer=steer, look=chain.look,
                       say=this.say)
    tui_setup.check('standing', chain.standing() == standing, 'the host, the Run, the clone or the slice was replaced')
    chain.open_events()          # the cancellation's
    said = dict(execution=p.exec_id, run=chain.run_id, host=dict(host, start_time=str(host['start_time'])), steer=steer)
    # 'acceptance' among the key events is not asked for in this pair: AC-064-05's own path has it.
    this.clauses['slow'] = dict(slow_judge.read(this.evidence, said), not_asked=dict(acceptance='AC-064-05'))


def drive(chain, d, plan, ledger, seen, files, idle_s=IDLE_S, **kw):
    """The scenario t10-block on one attach: its bursts, then its idle window, served as the driver asks for them."""
    chain.verify_block()
    done = d / 'driver.exit'
    todo = [(f'burst-{size}.json', lambda n=n, size=size: burst(chain, d, size, n, done, seen))
            for n, size in enumerate(judge.TERMINAL_SIZES, 1)]
    todo.insert(1, ('hold-80x24-1.json', lambda: resize(chain, d, done)))
    todo.append((f'hold-{judge.TERMINAL_SIZES[-1]}-1.json', lambda: idle(chain, d, done, seen, idle_s)))
    attach(chain, d, todo, ledger, seen, files, scenario='t10-block', expectations=plan, **kw)


def attach(chain, d, todo, ledger, seen, files, n=TUI_N, watch=None, **options):
    """One attach of the TUI under the driver with these `options` (tui_path.driver_argv); `n` names its units. The host and
    the TUI are sampled from the TUI's registration on. `todo`: (the file the driver asks by, what answers it), in order.
    `watch` sees the driver's readback before its release. `seen` gets each fact when it is seen. Returns once the driver
    and the sampler ended."""
    p = chain.p
    d.mkdir(exist_ok=True)
    unit = private.tui_unit(p.exec_id, n)
    argv = tui_path.driver_argv(exe=chain.m4_measure, d=d, project=chain.project, run=chain.run_id, hoh=chain.hoh,
                                unit=unit, slice_name=p.slice, no_expansion=bool(p.no_expansion()), **options)
    original = tui_setup.socket_names(chain.project)
    tui_setup.check('socket', type(original['host.sock']) is list, 'the host has no socket')
    seen.update(driver_exit=None, bursts=[], idle=None)
    # The launcher makes the driver, the driver the TUI's scope: ended in that order, each read back.
    scope = tui_path.scope_duty(p, ledger, unit)
    driver = ledger.child(f'{ROUND}-driver-{n}')
    owned.link(driver.place, scope)
    launch = p.launcher(f'{ROUND}-{n}', argv, chain.project, d, owner=driver)
    done = Path(launch['exit_file'])
    ready = tui_path.ready_readback(p, launch, d, until=done.exists)
    seen['processes'] = [tui_setup.confirmed(_process(r['pid'], r['start_time'])) for r in (
        ready['ready']['driver'], ready['proxy'])]
    tui_setup.check('proxy', tui_setup.socket_names(chain.project)['host.sock'] != original['host.sock'],
                    'the socket was not replaced')
    if watch is not None:
        watch(ready)
    proc.write_json(d / 'release', {'released_mono_ns': time.monotonic_ns()})
    tui = tui_path.tui_readback(p, d, chain.hoh, until=done.exists)['tui']
    seen['processes'].append(tui_setup.confirmed(_process(tui['pid'], tui['start_time'])))
    sampler = _sample(chain, tui, ledger, seen, files, d)
    todo = list(todo)

    def served():
        if done.exists():
            return True
        if todo and (d / todo[0][0]).exists():
            todo.pop(0)[1]()
        return False
    tui_setup.check('driver', Deadline(chain.end.end).wait(served, tui_setup.STEP_S).ok, 'the driver did not end in time')
    seen['driver_exit'] = int(done.read_text())
    sampler.close()
    _take(files, seen)
    tui_setup.check('exit', all([tui_setup.gone(r) for r in seen['processes']]), 'a process of the driver outlived its exit')
    seen['socket'] = tui_setup.socket_names(chain.project)
    tui_setup.check('socket', seen['socket'] == {**original, 'm4px.sock': None}, 'the socket was not restored')


def _sample(chain, tui, ledger, seen, files, d):
    """The VmRSS sampler of the host and the TUI, a process of its own outside the measured slice, in its own ledger."""
    at = d.with_name(d.name + '-rss')
    at.mkdir()
    ticks, facts, ready = (at / n for n in ('rss-ticks.jsonl', 'rss-facts.json', 'rss-ready.json'))
    files.update({ticks.name: ticks, facts.name: facts})
    seen['host'] = _process(chain.host['pid'], chain.host['start_time'])
    sampler = ledger.child(f'{ROUND}-rss')
    argv = [sys.executable, '-I', setup.PKG / 'rss_poll.py', chain.host['pid'], tui['pid'], ticks, facts, ready, os.getpid()]
    quiet = dict.fromkeys(('stdin', 'stdout', 'stderr'), subprocess.DEVNULL)
    # No slice proves its end, its wait does: nothing raises until the ledger has its handle.
    deadline.held(lambda: sampler.popen([*map(str, argv)], kind='rss-sampler', **quiet))
    chain.look()
    tui_setup.check('rss', Deadline.after(tui_setup.READY_S).earliest(chain.end).wait(ready.exists, 0.01).ok,
                    'the RSS sampler took no tick')
    return sampler


def _take(files, seen):
    """The sampler's two files, read once, after its end: these bytes are judged, digested and published. Null for none, and for
    one that is there and was not read, which is named."""
    for name, held in files.items():
        if isinstance(held, Path):
            try:
                files[name] = held.read_bytes()
            except OSError as exc:
                files[name] = None
                if not isinstance(exc, FileNotFoundError):
                    seen.setdefault('unread', []).append(name)


def burst(chain, d, size, n, done, seen):
    """The driver's `n`th burst: the appender's load, its first events and its end as this process's event stream shows them.
    The two answers order the run, no more: what covered the inputs is the proxy's event lines' to say (pace_clause)."""
    load = json.loads((d / f'burst-{size}.json').read_bytes())
    row = dict(size=size, asked=load, events=0, first_mono_ns=None, last_mono_ns=None)
    seen['bursts'].append(row)
    tui_setup.check('burst', load.get('size') == size and type(load.get('events')) is int and load['events'] > ON_EVENT
                    and load.get('rate') == 40, 'not the burst the plan has')
    before = chain.loaded()
    chain.ask_burst(n, load)
    limit = Deadline.after(30 + load['events'] / load['rate']).earliest(chain.end)

    def reached(count, key):
        def look():
            row['events'] = chain.loaded() - before
            if getattr(chain, 'keys', False):
                if n == 1 and row['events'] >= 10 and 'release_ns' not in row:
                    row['release_ns'] = chain.release_review()
                if row['events'] >= 100 and 'steer_ns' not in row:
                    row['steer_ns'] = chain.steer(n)
            return row['events'] >= count
        if limit.wait(look, 0.005, until=done.exists).ok:
            row[key] = time.monotonic_ns()
        return row[key] is not None
    # From the third event on: the first one alone may come before a pause of the agent's start.
    for count, key, answer in ((ON_EVENT, 'first_mono_ns', 'on'), (load['events'], 'last_mono_ns', 'off')):
        if not reached(count, key):
            tui_setup.check('burst', done.exists(), 'the burst did not come whole')
            return      # the driver ended first: its own exit says why
        proc.write_json(d / f'burst-{size}.{answer}', {'size': size})


def resize(chain, d, done):
    """After the narrow settle, before any wide search. The proxy alone proves coverage."""
    answer = {'id': 't10-resize'}
    before = chain.loaded()
    limit = Deadline.after(30).earliest(chain.end)
    for n, count in enumerate((ON_EVENT, 40), 1):
        hold = d / f'hold-80x24-{n}.json'
        tui_setup.check('resize', limit.wait(hold.exists, 0.005, until=done.exists).ok
                        and json.loads(hold.read_bytes()) == answer, 'wrong or missing resize hold')
        if n == 1:
            proc.write_json_new(chain.agent / 't10-resize', answer)
        tui_setup.check('resize', limit.wait(lambda goal=count: chain.loaded() - before >= goal, 0.005, until=done.exists).ok,
                        'the transition messages did not come whole')
        proc.write_json(hold.with_suffix('.on'), answer)


def idle(chain, d, done, seen, seconds):
    """The idle window: the load's Attempt ended, then `seconds` without input between two reads of the index. What does not
    come is left out: the window then proves nothing (rss_windows), and the driver goes on."""
    hold = d / f'hold-{judge.TERMINAL_SIZES[-1]}-1.json'
    tui_setup.check('idle', json.loads(hold.read_bytes()) == {'id': 't10-idle', 'hold_ms': 0}, 'not the idle hold')
    row = seen['idle'] = dict(bursts_ended_mono_ns=seen['bursts'][-1]['last_mono_ns'], load=chain.end_load(), before=None,
                              start_mono_ns=None, end_mono_ns=None, after=None)

    def ready():
        row['before'] = read = chain.index()
        return read['state'] == 'ready' and None not in (read['indexed_through'], read['watermark']) \
            and read['indexed_through'] >= read['watermark']
    if Deadline.after(tui_setup.INDEX_S).earliest(chain.end).wait(ready, 0.2, until=done.exists).ok:
        row['start_mono_ns'] = time.monotonic_ns()
        Deadline.after(seconds).wait(done.exists, 0.1)
        row['end_mono_ns'] = time.monotonic_ns()
    row['after'] = chain.index()
    proc.write_json(hold.with_suffix('.on'), {'id': 't10-idle'})


# -- the RSS windows (plan 3.6) -------------------------------------------------------------------------------------------
def _whole(value):
    return type(value) is int and value >= 0


def _named(value):
    return isinstance(value, str) and value != ''


_INDEX_READ = {'start_mono_ns': _whole, 'end_mono_ns': _whole, 'state': _named, 'watermark': _whole}
_READY = {'generation': _whole, 'indexed_through': _whole}      # null while the index is rebuilding (ui_projection.rs)


def rss_windows(m, idle) -> dict:
    """The active and the idle window on the sealed model `m`, or why there is none. PASS carries `windows`, as
    tui_judge.rss_phase_ticks takes them, and `events_in_idle`: how many events were forwarded to the TUI surely and
    possibly inside the idle one, by when each can have been written (E7). Reported, never judged.

    Active: from the first key of the large block's reaches after the stable attach to the last paced input at the last
    size, both from the driver's log. Idle: `idle`, the round's own facts (`idle()` makes them). It counts only when the
    load's Attempt ended after the last burst and before the first read of the index, no input started at or after its
    start, and the two reads bracket it, both ready, of one generation, each indexed up to its own answer's watermark,
    neither number lower in the second. Whole facts that do not prove that are NOT_RUN with the reason; a missing or
    mistyped one is FAIL OBSERVATION_INVALID and names the field."""
    def refused(field):
        return result('FAIL', 'OBSERVATION_INVALID', error=field)

    def unproven(reason, **more):
        return result('NOT_RUN', reason, **more)
    why = tui_path._why(m)
    if why:
        return refused(why)
    paced = dict(m.paced).get(judge.TERMINAL_SIZES[-1])
    sights = [s.action for s in m.sights if s.action >= m.attach.stable]
    if not sights or not paced:
        return unproven('ACTIVE_UNOBSERVED', sights=len(sights), paced=len(paced or ()))
    if not isinstance(idle, dict):
        return refused('idle')
    load = idle.get('load')
    if not isinstance(load, dict) or not _named(load.get('attempt_id')):
        return refused('idle.load.attempt_id')
    if 'state' not in load or not (load['state'] is None or _named(load['state'])):
        return refused('idle.load.state')
    if load['state'] != 'SETTLED':
        return unproven('LOAD_ALIVE', state=load['state'])
    reads = {name: idle.get(name) for name in ('before', 'after')}
    for name, read in reads.items():
        if not isinstance(read, dict):
            return refused(f'idle.{name}')
        for key, holds in {**_INDEX_READ, **(_READY if read.get('state') == 'ready' else {})}.items():
            if not holds(read.get(key)):
                return refused(f'idle.{name}.{key}')
    for name, read in reads.items():
        if read['state'] != 'ready' or read['indexed_through'] < read['watermark']:
            return unproven('INDEX_NOT_READY', read=name, **{k: read.get(k) for k in ('state', 'indexed_through',
                                                                                      'watermark')})
    before, after = reads.values()
    if before['generation'] != after['generation']:
        return unproven('INDEX_REBUILT', generations=[before['generation'], after['generation']])
    if any(after[k] < before[k] for k in ('watermark', 'indexed_through')):
        return unproven('INDEX_REGRESSED', before=before, after=after)
    if 'start_mono_ns' in idle and idle['start_mono_ns'] is None:
        return unproven('IDLE_NOT_OPENED')      # the first ready read came after its bound
    order = [idle.get('bursts_ended_mono_ns'), load.get('ended_mono_ns'), before['start_mono_ns'], before['end_mono_ns'],
             idle.get('start_mono_ns'), idle.get('end_mono_ns'), after['start_mono_ns'], after['end_mono_ns']]
    for field, at in zip(('bursts_ended_mono_ns', 'load.ended_mono_ns', '', '', 'start_mono_ns', 'end_mono_ns'), order):
        if not _whole(at):
            return refused(f'idle.{field}')
    if order != sorted(order):
        return unproven('IDLE_NOT_BRACKETED', order_mono_ns=order)
    start, end = idle['start_mono_ns'], idle['end_mono_ns']
    last = max([s.action for s in m.sights] + [s.visible for _, mine in m.samples for s in mine]
               + [t for _, mine in m.paced for _, sent, answer in mine for t in (sent, answer) if t is not None])
    if deadline.ordered(start, last):
        return unproven('INPUT_IN_IDLE', last_input_mono_ns=last, start_mono_ns=start)
    windows = [{'phase': 'active', 'start_mono_ns': min(sights), 'end_mono_ns': paced[-1][1]},
               {'phase': 'idle', 'start_mono_ns': start, 'end_mono_ns': end}]
    return result('PASS', windows=windows, events_in_idle=dict(
        surely=sum(deadline.ordered(start, e.since) and deadline.ordered(e.by, end) for e in m.events),
        possibly=sum(deadline.ordered(start, e.by) and deadline.before(e.since, end) for e in m.events)))


# -- the judges ----------------------------------------------------------------------------------------------------------------
def _sampled(files, host, tui):
    """(the sampler's ticks, its facts) from its files' bytes; None unless every line is as the sampler writes one, of these
    two processes, in slots from 0 on, and its facts are, byte for byte, what its own accounting makes of these very bytes
    (their length and digest among them) and of these two processes: ended by its stop, without an error."""
    try:
        ticks, said = files['rss-ticks.jsonl'], files['rss-facts.json']
        rows, facts = [json.loads(line) for line in ticks.splitlines()], json.loads(said)
        slots, pids = [row['slot'] for row in rows], dict(host=host['pid'], tui=tui['pid'])
        again = rss_poll.Sampler(*(pids[role] for role in rss_poll.ROLES))
        again.t0, again.ended_by = facts['t0_mono_ns'], 'stop'
        for row in rows:
            again.take(row)
        again.wrote(ticks)
        whole = ticks == b''.join(map(rss_poll.line, rows)) and slots[:1] == [0] and all(type(k) is int for k in slots) \
            and all(a < b for a, b in zip(slots, slots[1:])) and not again.errors \
            and all(row[role]['pid'] == pid for row in rows for role, pid in pids.items()) \
            and said == rss_poll.line(again.facts(facts['clock']))
    except (ValueError, KeyError, TypeError, AttributeError):
        return None
    return (rows, facts) if whole else None


def search_facts(cache) -> dict:
    """Report searches separately and together with pages, with the cache judge's tie rule."""
    if cache['invalid']:
        return dict(requests=None, in_flight_peak=None, with_pages_in_flight_peak=None, invalid=cache['invalid'])
    search = tui_judge.searches(cache['requests'])
    pages = [r for r in cache['requests'] if r['kind'] in tui_judge.PAGE_KINDS]
    return dict(requests=len(search), in_flight_peak=tui_judge.in_flight(search)[0],
                with_pages_in_flight_peak=tui_judge.in_flight(search + pages)[0], invalid=[])


def judged(model, seen, sampled, nonce, witness, inputs=INPUTS) -> dict:
    """The clauses of this round on the sealed model; `witness`: tui_event.read of the round's side files; `inputs`: the
    plan's, which say how large its loads are. A run the driver did not end well passes none."""
    pace = tui_judge.pace_clause(tui_path.pace_facts(model))
    given = tui_path.input_verdict(model)
    if given['status'] == 'PASS' and pace['status'] != 'PASS':
        given = dict(given, status='FAIL', reason=pace['reason'])
    out = dict(
        input=dict(given, pace=pace, paced=tui_judge.paced_figures(model.paced if not model.invalid else ())),
        **tui_event.clauses(tui_path.event_facts(model), witness, tui_event.load_of(inputs)),
        rss=rss_clause(model, seen, sampled),
        markers=tui_judge.marker_clause(dict(tui_path.marker_facts(model), nonce=nonce)),
        anchors=tui_judge.anchor_clause(tui_path.anchor_facts(model)),
        cache=dict(tui_path.cache_verdict(model), search=search_facts(tui_path.cache_facts(model))))
    if not model.invalid:
        commands = tui_path.command_facts(model)['attempts']
        out['input']['commands'] = len(commands)
        if commands and out['input']['status'] == 'PASS':
            out['input'].update(status='FAIL', reason='TUI_COMMAND')
        if 'measured' in out['event']:
            transition = tui_path.resize_load(model.events, model.samples, witness)
            out['event']['resize'] = transition
            if transition['status'] != 'PASS' and out['event']['status'] == 'PASS':
                out['event'].update(status='FAIL', reason=transition['reason'])
        if inputs == INPUTS:
            scroll = [s.start for _, group in model.samples for s in group if s.input == 'paced_page']
            span = scroll[-1] - scroll[0] if scroll else 0
            out['anchors']['scroll_ns'] = span
            if span < 60_000_000_000 and out['anchors']['status'] == 'PASS':
                out['anchors'].update(status='FAIL', reason='SCROLL_SPAN')
    if seen.get('driver_exit') != 0:
        out = {c: dict(v, status='FAIL', reason='DRIVER_EXIT') if v['status'] == 'PASS' else v for c, v in out.items()}
    return out


def start_identity(model, witness, clocks, inputs=INPUTS) -> dict:
    """tui_judge.start_identity on what is bound, for each size and kind: PASS when every one is, else the first that is not,
    with its size and kind. The event samples of a size are its own load's: its record names the process and that process's
    own clock. The record's identity `agent` stays null (two loads ran: record_problems). `clocks`: the round's others."""
    given = tui_path.input_samples(model)
    held = tui_event._held(tui_path.event_facts(model), witness, tui_event.load_of(inputs))
    if 'broken' in held:
        return held['broken']
    counts = {}
    for size, load in zip(judge.TERMINAL_SIZES, witness['loads']):
        record = load['record']
        readers = dict(timer=given['timer'], renderer=given['renderer'], agent=_process(**record['process']))
        for kind, samples in (('input', given['samples']), ('event', held['samples'])):
            got = tui_judge.start_identity(kind, [s for s in samples if s['size'] == size], readers,
                                           dict(clocks, agent=record['clock']))
            if got['status'] != 'PASS':
                return dict(got, size=size, kind=kind)
            counts.setdefault(size, {})[kind] = got['samples']
    return result('PASS', samples=counts)


def rss_clause(model, seen, sampled) -> dict:
    """AC-064-02's RSS over the windows the run and the two index reads prove (rss_windows)."""
    found = rss_windows(model, seen.get('idle'))
    if found['status'] != 'PASS':
        return found
    windows = found['windows']
    if sampled is None:
        return result('FAIL', 'OBSERVATION_INVALID', error="the sampler: its ticks are not whole or not what its facts say",
                      windows=windows)
    ticks, facts = sampled
    clock = dict(zip(('boot_id', 'time_ns'), model.boot))
    labelled = tui_judge.rss_phase_ticks(ticks, windows, {'sampler': facts['clock'], 'driver': clock},
                                         {'host': seen.get('host'), 'tui': _process(*model.tui)})
    if labelled['status'] != 'PASS':
        return dict(labelled, windows=windows)
    return dict(judge.rss_bounds(labelled['ticks']), windows=windows, counted=labelled['counted'],
                events_in_idle=found['events_in_idle'])

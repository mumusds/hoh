"""M4-T10 S2-C C2, DC-T10S2C Amendment 7 P1, Amendments 8 and 9: an interruption lands inside the work or nowhere, and the first
signal of the process is the one it ends for. The real release.entry, release.run, measure.run, Round and guard (deadline.py)
with harmless stand-ins for all they start; SIGTERM, SIGHUP or the alarm is delivered at EVERY bytecode they execute, alone and
in pairs, the second also in the handler of the first. What it delivers is no signal: the handler that is installed is called
with the frame it would interrupt, as the interpreter does, and what it raises is raised there. No measurement evidence, and
no TEST id."""
import atexit, collections, contextlib, itertools, json, os, runpy, signal, subprocess, sys, tempfile, threading, time
import types, unittest
from pathlib import Path
from unittest import mock
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
sys.path[:0] = [str(PKG), str(PKG / 'fixtures')]
import collect, deadline, measure, owned, proc, release, setup, tui_round, tui_setup  # noqa: E402

TERM, HUP, ALRM = KINDS = signal.SIGTERM, signal.SIGHUP, signal.SIGALRM
ASKED = TERM, signal.SIGINT, HUP
STEPS = ['children', 'ledger', 'session', 'files', 'slice', 'diagnostics', 'proofs']
PAIRS = (TERM, HUP), (HUP, TERM), (TERM, ALRM), (ALRM, TERM)
FAR = (1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 233)        # how many bytecodes later the second one comes; a third of them each
SHARES = 6                                                  # processes that share the table
# The ways through a handler that the table must have been in, by a trace of its own, and the least it runs there: which signal,
# whose it is, what it does. An alarm in no work is over at once. A guard's have each kind as the second one, entry's the pairs.
WAYS = {f'{sig}, {by}: {does}': 60 for sig in ('SIGTERM', 'SIGHUP') for by in ('entry', 'guard') for does in ('raised', 'noted')}
WAYS.update({'SIGALRM, guard: raised': 60, 'SIGALRM, guard: noted': 0})
# Five places in the work for the first one, with a second one at every bytecode of its handler: which function, which signal, and
# what was so when it came: the parts before the session, the session's work, the children forked and handed over, the step.
PATHS, MORE = ['path', 'path', 't05'], ['begun', 'sampled']
PLACES = {'early': ('t05.<locals>.noted', TERM, [PATHS, [], [0, 0], None]),
          'session': ('session.<locals>.more', TERM, [PATHS, MORE, [1, 1], None]),
          'handover': ('popen.<locals>.over', TERM, [PATHS, MORE[:1], [1, 0], None]),
          'end': ('session.<locals>.stop', TERM, [PATHS, [*MORE, 'over'], [1, 1], 'ledger']),
          'its bound': ('session.<locals>.more', ALRM, [PATHS, MORE, [1, 1], None])}


class Place:
    """A path of the sampler's: it can be made and is there; nothing is touched."""
    name = 'driver'
    with_name = __truediv__ = lambda self, _name: self
    mkdir = lambda self: None  # noqa: E731
    exists = lambda self: True  # noqa: E731


def say(_text):
    pass


def early(site):
    world.early.append(site)
    return dict(status='PASS', gate=False, mode='component')


def t05(*_a):
    def noted(answer):
        return answer
    return noted(early('t05'))


def session(this, chain, ledger):
    """The work: a child handed over to the ledger by the round's own code, then some more, then its end."""
    def stop():
        return dict(ok=True)

    def more():
        world.work.append('over')
    world.work.append('begun')
    ledger.register('host', 'h', stop=stop, ended=lambda: True)
    tui_round._sample(chain, dict(pid=2), ledger, this.seen, this.files, Place())
    world.work.append('sampled')
    this.clauses = {k: dict(status='PASS') for k in this.clauses}
    this.detach = dict(status='PASS')
    more()
    if world.fails:
        raise setup.StepFailed('driver', 'x')


def popen(ledger, _argv, *, kind, **_kw):
    def over():
        ledger.register(kind, 'a child', stop=lambda: None, ended=lambda: True)
        world.handed += 1
    world.forked += 1
    over()


class Ended(BaseException):
    """The process is no more."""


def before(_sig, _frame):
    """What the process had before `entry`: the default, which ends it there and then."""
    raise Ended


def before_alarm(_sig, _frame):
    pass


class Chain:
    def __init__(self, *_a, **kw):
        self.end, self.host, self.facts, self.look = kw.get('end'), dict(pid=1, start_time=1), {}, None
    run_load = lambda self: early('path')  # noqa: E731
    stop_host = lambda self: dict(ok=True)  # noqa: E731
    host_ended = lambda self: True  # noqa: E731
    load_runs = lambda self: []  # noqa: E731


def codes(*things):
    """Every code object of these functions and classes, nested ones too."""
    out, todo = set(), list(things)
    while todo:
        thing = todo.pop()
        if isinstance(thing, type):
            todo += [v for v in vars(thing).values() if isinstance(v, (types.FunctionType, classmethod, property))]
        elif isinstance(thing, property):
            todo += [f for f in (thing.fget, thing.fset) if f]
        elif not hasattr(thing, 'co_code'):
            thing = getattr(thing, '__func__', thing)
            todo.append(getattr(thing, '__wrapped__', thing).__code__)
        elif thing not in out:
            out.add(thing)
            todo += [c for c in thing.co_consts if hasattr(c, 'co_code')]
    return out


class Kept(tui_round.Round):
    """The round, kept for the oracle."""
    def __init__(self, *args):
        super().__init__(*args)
        world.rounds.append(self)


# A guard made of a generator would be left through contextlib's own frames.
HERE = codes(*[v for v in vars(deadline).values() if getattr(v, '__module__', None) == 'deadline'], release.entry, release.run,
             release.Interrupted, measure.run, tui_round.Round, tui_round._take, tui_round._sample, early, t05, session, popen,
             say, contextlib._GeneratorContextManager.__enter__, contextlib._GeneratorContextManager.__exit__)
world, MEASURE = types.SimpleNamespace(on=False, within=0), measure.run.__code__


def whose(handler):
    """Who hears a signal now: 'guard' or 'entry'; 'default', which ends the process, or 'nobody', which does nothing."""
    if handler in (before, before_alarm):
        return 'default' if handler is before else 'nobody'
    return 'guard' if isinstance(getattr(handler, 'owner', getattr(handler, '__self__', None)), deadline.Guard) else 'entry'


def changed(what, taken):
    """`what` (a signal's handler, or the phase's one handler) has a new owner from this bytecode on, or its old one again."""
    if world.on and taken:
        world.spans.setdefault(what, [world.n, None])
    elif world.on and what in world.spans:
        world.spans[what][1] = world.n


def hearer(life, sig, at):
    """Who hears a signal at this bytecode of a life, by the life's own account of its handlers; None once it is over."""
    def has(what):
        since, until = life['spans'].get(what, (at + 1, None))
        return since <= at and (until is None or at < until)
    if at >= life['long']:
        return None
    if not has(str(int(sig))):
        return 'nobody' if sig == ALRM else 'default'
    return 'guard' if sig == ALRM or has('owner') else 'entry'


def come(frame):
    """One bytecode is about to run: what the plan has for it comes here. Those of the handler of the first one are counted by
    themselves: ('in', 0), ('in', 1) ..."""
    if not world.on:
        return
    if world.inside is None:
        at, world.n = world.n, world.n + 1
        if world.starts is not None:
            world.starts.setdefault(frame.f_code, at)
    else:
        at, world.inside = ('in', world.inside), world.inside + 1
    sig = world.plan.get(at)
    if sig is None:
        return
    handler, up, step, measuring = signal.getsignal(sig), frame, None, False
    while up is not None:
        if up.f_code is tui_round.Round.finish.__code__:
            step = up.f_locals.get('name', '')
        measuring, up = measuring or up.f_code is MEASURE, up.f_back
    came = types.SimpleNamespace(
        sig=sig, by=whose(handler), step=step, measuring=measuring, work=list(world.work), early=list(world.early), late=False,
        ending=step is not None or any('end_steps' in this.seen for this in world.rounds), records=list(world.records),
        where=f'{frame.f_code.co_name}:{frame.f_lineno}', place=frame.f_code.co_qualname,
        state=[list(world.early), list(world.work), [world.forked, world.handed], step])
    world.came.append(came)
    if handler is before:
        world.on, world.ended = False, True
        raise Ended
    outer, world.inside = world.inside, world.inside or 0
    try:
        sys.call_tracing(handler, (sig, frame))             # its own bytecodes are seen too
    except release.Interrupted as exc:
        world.raised.append(exc.sig)
        raise
    except deadline.Late:
        came.late = True
        raise
    finally:
        if outer is None:
            world.inside = None


def within(frame):
    """The trace of its own, which looks at the stack alone: a bytecode that is about to run in a handler which `come` called."""
    up = frame
    while up is not None and (up.f_back is None or up.f_back.f_code is not come.__code__):
        up = up.f_back
    world.within += up is not None
    come(frame)


def traced(frame, event, _arg):
    """3.11 has no sys.monitoring: the same by sys.settrace, which ends at the first thing that is raised (single cells)."""
    if frame.f_code not in HERE:
        return None
    frame.f_trace_opcodes = True
    if event == 'opcode':
        come(frame)
    return traced


def monitored(seen):
    m = sys.monitoring
    m.use_tool_id(3, 'the guard')
    for code in HERE:
        m.set_local_events(3, code, m.events.INSTRUCTION)
    m.register_callback(3, m.events.INSTRUCTION, lambda _code, _offset: seen(sys._getframe(1)))


@contextlib.contextmanager
def stand_ins():
    """All that the phase starts, asks or writes. `world.spans` has the bytecodes between which a signal's handler is not the one
    from before, and those between which a guard is the owner of the phase's."""
    put, measured = signal.signal, measure.run

    def puts(sig, handler):
        changed(str(int(sig)), handler not in (before, before_alarm))
        return put(sig, handler)

    def owns(handler, owner):
        vars(handler)['owner'] = owner
        changed('owner', owner is not handler)

    def run(*args, **kw):
        try:
            return measured(*args, **kw)
        except BaseException as exc:
            world.left = exc
            raise

    def subrecord(_ev, name, record, _files):
        world.records.append(name)
        world.failures += record.get('failures', ())
    private = types.SimpleNamespace(start=lambda: None, start_slice=lambda: None,
                                    records=dict(slice=dict(ControlGroup='/s')), exec_id='x' * 16)
    over = time.monotonic() + 100_000
    with contextlib.ExitStack() as stack:
        for owned_by, name, value in (
                (release.locks, 'verify_inherited', lambda _env: {}), (release.phases, 'reference', lambda _env: {}),
                (release.reference, 'fixture_missing', lambda _ref: []), (release, 'root', lambda ev: ev),
                (measure, 'run', run), (signal, 'signal', puts),
                (deadline.Handler, 'owner', property(lambda handler: vars(handler)['owner'], owns)),
                (collect, 'read_bound', lambda *_a: dict(builds=dict(candidate=dict(binaries=dict(
                    hoh=dict(path='/h'), m4_measure=dict(path='/m'))), helper=dict(binary='/b')))),
                (collect, 'begin', lambda _ev: dict(exec_id='x' * 16)), (collect, 't05_record', lambda *_a: None),
                (collect, 'paste_record', lambda *_a: None), (measure.paste_round, 'run', lambda *_a: dict(status='PASS')),
                (collect, 'bound_json', lambda _ev, path, _data: world.records.append(path.name)),
                (collect, 'subrecord', subrecord), (proc, 'write_json', lambda *_a: None),
                (proc, 'children', lambda: ([(1, 1)], True)), (measure.private, 'Private', lambda *_a: private),
                (measure.disk, 'on_disk', lambda *_a: None), (measure, 'real_state', lambda _id: dict(units={}, hosts=[])),
                (setup, 'Chain', Chain), (tui_setup, 'CloneChain', Chain), (measure.t05_round, 'run', t05),
                (tui_round, 'Round', Kept), (tui_round, '_session', session), (tui_round, '_given', lambda *_a: ('/p', 'R')),
                (tui_round.lifecycle, 'cgroup_id', lambda _c: (1, 1)), (tui_setup, 'slice_state', lambda *_a: 'empty'),
                (tui_setup, 'socket_names', lambda _p: {}), (owned.Owned, 'popen', popen)):
            stack.enter_context(mock.patch.object(owned_by, name, value, create=name == 'owner'))
        stack.enter_context(mock.patch.dict(os.environ, HOH_M4_PHASE_END_MONO=repr(over)))
        yield


def go(plan, fails=False, starts=None):
    """One life of the phase with this plan, {which bytecode: signal}; `world` is what was seen of it."""
    vars(world).update(on=False, plan=plan, fails=fails, starts=starts, n=0, inside=None, within=0, spans={}, came=[], raised=[],
                       left=None, early=[], work=[], forked=0, handed=0, records=[], failures=[], rounds=[], ended=False,
                       code=None)
    for sig in ASKED:
        signal.signal(sig, before)
    signal.signal(ALRM, before_alarm)
    world.on = True
    if by_trace:
        sys.settrace(traced)
    try:
        world.code = release.entry('measure', Path('/none'), Path('/nowhere'), say)
    except BaseException as exc:  # noqa: BLE001 -- the cell's answer
        world.code = repr(exc)
    finally:
        world.on = False
        sys.settrace(None)
    world.timer = signal.getitimer(signal.ITIMER_REAL)[0]
    signal.setitimer(signal.ITIMER_REAL, 0)


def judged(clean):
    """What does not hold in this cell. `clean`: the exit code and the round's failures without any signal."""
    bad, records, failures, ended = [], world.records, world.failures, world.ended
    asked, alarms = ([c for c in world.came if c.by in by and (c.sig == ALRM) is alarm]
                     for by, alarm in ((('entry', 'guard'), False), (('guard',), True)))
    first, left = asked[0] if asked else None, getattr(world.left, 'sig', world.left)
    # The default ends the process before `entry` had its handler, or once it gave it back to this caller, whose code it is then.
    if not ended and world.code != (128 + first.sig if first else clean[0]) and (first or not alarms or world.code != 1):
        bad.append(f'the exit code: {world.code} for {[signal.Signals(c.sig).name for c in world.came]}')
    if {*world.raised} - {first and first.sig}:
        bad.append(f'raised: {world.raised}')
    if left != (first.sig if first and first.measuring else None) or left and type(world.left) is not release.Interrupted:
        bad.append(f'measure.run raised {world.left!r}')
    # Only of a signal that came before the guard had it there is no record: nothing of the round exists yet.
    wanted = int(first.by == 'guard' or 'tui-block' in first.records if first else not ended or world.rounds != [])
    if records.count('tui-block') != wanted or not wanted and (world.early or records) or (
            first and first.where.startswith('own:') and records != ['tui-block'] * wanted):
        bad.append(f'the record of the round: {records} after {world.early}')
    if world.early and (records.count('private.json'), records.count('units')) != (1, 1):
        bad.append(f'the records of the phase: {records}')
    if world.forked != world.handed:
        bad.append('a child without its handle')
    reasons, started = [f.partition(':')[0] for f in failures], any(this.started for this in world.rounds)
    if started:         # each step ran or was cut, in order, by an alarm of its own, and an alarm is `Late`
        ran, cut = world.rounds[0].seen.get('end_steps') or [], [f for f in failures if f.startswith('CLEANUP_ERROR')]
        struck = {c.step for c in alarms if c.late} - ({*ran} & {'ledger'})       # which goes on after what cuts one of its stops
        if ran != [s for s in STEPS if s not in struck] or cut != [f'CLEANUP_ERROR: {s}: Late' for s in STEPS if s in struck]:
            bad.append(f'the steps that ran: {ran}, cut: {cut}, by the alarms in {struck}')
        if cut and 'END_NOT_PROVEN' not in failures:
            bad.append('an end that was not proven')
    if first and not first.ending:
        if wanted and ('INTERRUPTED' if started else 'NOT_REACHED') not in reasons:
            bad.append(f'no interruption: {failures}')
        # Only the handover comes to its end after a signal; nothing begins after one.
        if (world.work, world.early) != (first.work, first.early):
            bad.append(f'the work went on: after {first.early}, {first.work}: {world.early}, {world.work}')
    if not first and not alarms and failures != clean[1] * wanted:
        bad.append(f'failures: {failures}')
    if world.timer or signal.getsignal(ALRM) is not before_alarm:
        bad.append(f'the alarm: {world.timer} s, its handler {signal.getsignal(ALRM)}')
    if not ended and any(signal.getsignal(sig) is not before for sig in ASKED):
        bad.append('the handlers are not back')
    return bad


def plans(job):
    """The cells of one part of the table, in order."""
    if job['part'] in ('single', 'base'):
        return ({i: sig} for i in (range(job['total']) if job['part'] == 'single' else job['starts']) for sig in KINDS)
    if job['part'] == 'pairs':
        return ({i: a, i + k: b} for i in range(job['total']) for k in FAR[i % 4::4] for a, b in PAIRS)
    return ({i: a, ('in', m): b} for i, a, long, seconds in job['sites'] for b in seconds for m in range(long))


def cells(argument):
    """The body of a child of the table: what a life is without any signal, or its share of the cells of one part."""
    global by_trace
    job = json.loads(argument)
    by_trace = job['trace']
    if not by_trace:
        monitored(within if job['part'] == 'base' else come)
    heard, kinds, shown, bad, lives, sites = collections.Counter(), collections.Counter(), set(), [], [], []
    inside = collections.Counter()
    with stand_ins():
        go({})          # 3.12 sees the bytecodes of a function by sys.settrace from its second life on
        starts = {}
        go({}, job['fails'], starts)
        clean, base = (world.code, world.failures), dict(long=world.n, spans=world.spans)
        why = judged(clean)
        due = (1, ['TUI_STEP_FAILED: driver: not observed in time']) if job['fails'] else (0, [])
        assert not why and clean == due, (why, clean)
        if job['part'] == 'base':
            stands_in = {at for code, at in starts.items() if code.co_filename == __file__}
            job.update(total=world.n, starts=[] if by_trace or job['fails'] else [*starts.values()])
        assert world.n == job['total'], (world.n, job['total'])
        for plan in itertools.islice(plans(job), job['share'], None, job['shares']):
            go(plan, job['fails'])
            why = judged(clean)
            heard.update([' '.join(c.by for c in world.came)])
            what = tuple(w.partition(':')[0] for w in why)
            kinds.update(what)
            where = [c.where for c in world.came]
            if why and (what, *(w.partition(':')[0] for w in where)) not in shown and len(bad) < 40:       # one of each kind
                shown.add((what, *(w.partition(':')[0] for w in where)))
                bad.append(dict(plan=[[k, signal.Signals(s).name] for k, s in plan.items()], where=where, why=why))
            kinds.update(bad=bool(why))
            [*_, (at, sig)] = plan.items()
            if job['part'] == 'single':
                lives.append([at, sig, dict(long=world.n, spans=world.spans)])
                if world.came and (world.came[0].place, world.came[0].by) == ('Guard.own', 'guard'):
                    world.records.append('private.json')            # S2C2-R-700: the judge knows this function in a real cell
                    kinds[f'one record too many in Guard.own: {"" if judged(clean) else "not "}seen'] += 1
            elif job['part'] == 'in the handler' and len(world.came) == 2:
                first, second = world.came
                inside[next(iter(plan)), first.place, first.sig, json.dumps(first.state), second.sig] += 1
            elif job['part'] == 'base' and world.came[0].by in ('entry', 'guard'):
                # A place for a second one in the first one's handler: how many bytecodes that runs, by the trace of its own; what
                # comes there (each kind in what stands in for the work, elsewhere as in the pairs); which way it goes.
                does = 'raised' if world.raised or world.came[0].late else 'noted'
                sites.append([at, sig, world.within, KINDS if at in stands_in else [b for a, b in PAIRS if a == sig],
                              f'{signal.Signals(sig).name}, {world.came[0].by}: {does}'])
    lives = lives or [[*k, n] for k, n in inside.items()]
    print(json.dumps(dict(base, heard=heard, kinds=kinds, examples=bad, lives=lives, sites=sites)))


by_trace = False


def at_once(argvs, timeout=300):
    """What each of these commands said, run at once. When one fails the others are ended, and all are waited for."""
    running = []
    try:
        for argv in argvs:
            running.append(subprocess.Popen(argv, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True))
        said = []
        for child in running:
            out, err = child.communicate(timeout=timeout)
            if child.returncode:
                raise AssertionError(f'exit {child.returncode}: {err[-2000:]}')
            said.append(out)
        return said
    finally:
        for child in running:
            if child.returncode is None:
                child.kill()
                child.communicate()


def short(got, due):
    """What is missing of a part's size, share by share. `due`: who hears the signals of each cell, computed before the run."""
    asked = [collections.Counter(due[share::SHARES]) for share in range(SHARES)]
    ran = [collections.Counter(g['heard']) for g in got]
    return [] if ran == asked else [f'{asked} due, {ran} ran']


def deliveries(heard):
    return sum(len(by.split()) * many for by, many in heard.items())


def functions():
    """What is looked at: its functions and their bytecodes as they stand in the file."""
    import dis
    return dict(functions=len(HERE), bytecodes=sum(len(list(dis.get_instructions(c))) for c in HERE))


class T10S2CEveryBytecode(unittest.TestCase):
    """Whatever comes, wherever it comes: the exit code is the first signal's, each step of the end runs, one record is written."""

    def said(self, shares=1, **job):
        got = at_once([[sys.executable, '-B', '-c', 'import sys; sys.path.insert(0, sys.argv[1]); '
                        'import test_m4measure_tui_guard as t; t.cells(sys.argv[2])', str(Path(__file__).parent),
                        json.dumps(dict(job, share=share, shares=shares))] for share in range(shares)])
        return [json.loads(out) for out in got]

    def part(self, due, **job):
        """One part, held to the size that was computed before it: `due` says who hears the signals of each cell."""
        began, name = time.monotonic(), f'{job["part"]}, a session that {"fails" if job["fails"] else "ends well"}'
        got = self.said(SHARES, **job)
        kinds, ran = (sum((collections.Counter(g[what]) for g in got), collections.Counter()) for what in ('kinds', 'heard'))
        print(f'{name}: cells: {len(due)} due, {ran.total()} ran; deliveries: {deliveries(collections.Counter(due))} due, '
              f'{deliveries(ran)} ran, by {dict(ran)}; bad: {dict(kinds)}, {time.monotonic() - began:.1f} s', flush=True)
        with self.subTest(name, what='its size'):
            self.assertEqual(short(got, due), [])
        with self.subTest(name, what='one record too many'):
            told = [kinds[f'one record too many in Guard.own: {how}seen'] for how in ('', 'not ')]
            self.assertEqual([told[0] > 0, told[1]], [job['part'] == 'single', 0])
        with self.subTest(name):
            self.assertEqual(kinds['bad'], 0, json.dumps([e for g in got for e in g['examples']][:40], indent=1))
        return [life for g in got for life in g['lives']]

    def holds(self, trace):
        began = time.monotonic()
        print(f'\n{json.dumps(functions())}, {"sys.settrace" if trace else "sys.monitoring"}')
        for fails in (False, True):
            [base] = self.said(trace=trace, part='base', fails=fails)
            total, sites = base['long'], base['sites']
            job = dict(trace=trace, fails=fails, total=total)
            self.assertGreater(total, 4000)
            due = [hearer(base, sig, at) for at in range(total) for sig in KINDS]
            self.assertGreater(min(collections.Counter(due).values()), 60)
            alone = {(at, sig): life for at, sig, life in self.part(due, part='single', **job)}
            if trace:
                continue
            # Who hears the second one, if it comes at all, is known from the life of the cell with the first one alone.
            due = [f'{hearer(base, a, i)} {hearer(alone[i, a], b, i + k) or ""}'.strip()
                   for i in range(total) for k in FAR[i % 4::4] for a, b in PAIRS]
            self.assertGreater(sum(' ' in by for by in due), 0.95 * len(due))
            self.part(due, part='pairs', **job)
            if fails:           # the handler is the same one
                continue
            least = {}
            for *_, long, seconds, way in sites:
                least.update({(way, b): min(long, least.get((way, b), long)) for b in seconds})
            print(f'the least bytecodes of each way through a handler and what came in it, at {len(sites)} places: ' + '; '.join(
                f'{way}, {signal.Signals(b).name}: {long}' for (way, b), long in least.items()))
            wanted = {(way, b) for way in WAYS for b in KINDS
                      if 'guard' in way or (signal.Signals[way.partition(',')[0]], b) in PAIRS}
            self.assertEqual(wanted - {(way, b) for (way, b), long in least.items() if long > WAYS[way]}, set())
            due = [f'{hearer(base, a, i)} {hearer(base, b, i)}'
                   for i, a, long, seconds, _ in sites for b in seconds for _ in range(long)]
            ran, places = collections.Counter(), set()          # by what the cells saw themselves
            for at, where, a, state, b, many in self.part(due, part='in the handler', sites=[site[:4] for site in sites], **job):
                places.add((at, a))
                ran[where, a, state, b] += many
            self.assertGreater(len(places), 60)
            for name, (where, a, state) in PLACES.items():
                with self.subTest(name):
                    self.assertGreater(min(ran[where, a, json.dumps(state), b] for b in KINDS), 60)
        print(f'{time.monotonic() - began:.1f} s', flush=True)

    def test_s2c_a_signal_or_the_alarm_at_any_bytecode_cuts_the_work_or_nothing(self):
        # By sys.monitoring, which goes on after a raise (3.12): the pairs need that.
        self.holds(not hasattr(sys, 'monitoring'))

    def test_s2c_the_single_cells_hold_by_a_trace_too(self):
        # By sys.settrace: all that Python 3.11 has.
        self.holds(True)

    def test_s2c_a_part_that_did_not_run_whole_is_seen(self):
        # S2C2-R-502, S2C2-R-604: one cell of each share, a signal nobody heard or another did, a share or an incomplete pair less.
        due = ['guard guard'] * 50 + ['guard'] * 10
        whole = [dict(heard={'guard guard': 9 if share < 2 else 8, 'guard': 1 if share < 2 else 2}) for share in range(SHARES)]
        self.assertEqual(short(whole, due), [])
        for why, got in (('one cell each', [dict(heard={'guard guard': 1})] * SHARES), ('a share less', whole[1:]),
                         ('one cell less', [dict(heard={'guard guard': 9}), *whole[1:]]),
                         ('a signal not heard', [dict(heard={'guard guard': 8, 'guard': 2}), *whole[1:]]),
                         ('an incomplete pair that never came', [dict(heard={'guard guard': 9, '': 1}), *whole[1:]]),
                         ('heard by nobody', [dict(heard={'guard guard': 9, 'nobody': 1}), *whole[1:]])):
            with self.subTest(why):
                self.assertNotEqual(short(got, due), [])

    def test_s2c_an_end_that_is_not_as_it_must_be_is_seen(self):
        # S2C2-R-503, S2C2-R-602, S2C2-R-603: each differs from a cell that holds in one thing.
        def came(sig=TERM, **kw):
            return types.SimpleNamespace(**dict(dict(sig=sig, by='guard', step=None, measuring=True, ending=False, late=False,
                                                     work=[], early=['t05'], records=[], where='attempt:1'), **kw))
        cut, less = came(ALRM, step='files', ending=True, late=True), [s for s in STEPS if s != 'files']
        first, late, unproven = release.Interrupted(TERM), 'CLEANUP_ERROR: files: Late', 'END_NOT_PROVEN'
        for why, holds, signals, more in (
                ('interrupted', True, [came()], {}),
                ('not started', True, [came()], dict(started=False, failures=['NOT_REACHED'])),
                ('started', False, [came()], dict(failures=['NOT_REACHED'])),
                ('never started', False, [came()], dict(started=False)),
                ('out of order', False, [came()], dict(steps=[STEPS[1], STEPS[0], *STEPS[2:]])),
                ('nothing raised', False, [came()], dict(left=None)),
                ('another one raised', False, [came()], dict(left=release.Interrupted(HUP))),
                ('another error raised', False, [came()], dict(left=ValueError())),
                ('cut', True, [cut], dict(steps=less, failures=[late, unproven])),
                ('cut by another error', False, [cut], dict(steps=less, failures=['CLEANUP_ERROR: files: ValueError', unproven])),
                ('cut in another step', False, [came(ALRM, step='slice', ending=True, late=True)],
                 dict(steps=less, failures=[late, unproven])),
                ('cut by an alarm that was not raised', False, [came(ALRM, step='files', ending=True)],
                 dict(steps=less, failures=[late, unproven])),
                ('raised with no signal', False, [cut], dict(steps=less, failures=[late, unproven], left=ValueError()))):
            asked = signals[0].sig == TERM
            seen = dict(dict(started=True, steps=STEPS, failures=['INTERRUPTED'], left=first if asked else None), **more)
            with self.subTest(why), mock.patch.object(signal, 'getsignal', lambda sig: before_alarm if sig == ALRM else before):
                vars(world).update(ended=False, came=signals, code=128 + TERM if asked else 1, raised=[TERM] * asked, timer=0,
                                   early=['t05'], work=[], forked=0, handed=0, records=['private.json', 'units', 'tui-block'],
                                   failures=seen['failures'], left=seen['left'],
                                   rounds=[types.SimpleNamespace(started=seen['started'], seen=dict(end_steps=seen['steps']))])
                self.assertEqual(judged((0, [])) == [], holds)

    def test_s2c_the_shares_end_together(self):
        # S2C2-R-552.
        made, original = [], subprocess.Popen
        with mock.patch.object(subprocess, 'Popen', lambda *a, **kw: made.append(original(*a, **kw)) or made[-1]):
            with self.assertRaisesRegex(AssertionError, 'exit 3'):
                at_once([[sys.executable, '-c', f'import time; time.sleep({long}); raise SystemExit(3)'] for long in (0, 600)])
        self.assertEqual([child.returncode for child in made], [3, -signal.SIGKILL])


def command(argument):
    """The body of a child of the test below: the real command line, `release <phase>`, on its real streams, and real signals the
    child sends to itself. The first comes at the first thing that the real `release.run` asks, or in the flush of a stream; the
    second as late as this process lets it: once TERM and INT have their old handlers again, or when the process ends itself.
    With a `code`, `run` is a small one that leaves a word in both streams and returns the code, or raises when it is null."""
    job, put, gone, registered = json.loads(argument), signal.signal, os._exit, atexit._ncallbacks()
    todo, asks = [signal.Signals[name] for name in job['signals']], release.locks.verify_inherited

    def tell(**what):
        with open(job['told'], 'a') as told:
            told.write(json.dumps(what) + '\n')

    def send(where):
        sig = todo.pop(0)
        tell(sent=sig.name, where=where)
        signal.raise_signal(sig)

    def verify(env):
        if todo and job['at'] == 'run':
            send('run')
        return asks(env)

    def puts(sig, handler):
        before = put(sig, handler)
        if len(todo) == 1 < len(job['signals']) and signal.getsignal(signal.SIGINT) is signal.default_int_handler:
            send('the handlers go back')
        return before

    def ends(code):
        if todo:
            send('the end')
        tell(code=code, handler=type(signal.getsignal(TERM)).__name__, atexit=atexit._ncallbacks() - registered,
             children=proc.children()[0],
             threads=[t.name for t in threading.enumerate() if not t.daemon and t is not threading.main_thread()])
        gone(code)

    def run(*_a):
        for stream in (sys.stdout, sys.stderr):
            print('a word', end='', file=stream)
        if job['code'] is None:
            raise RuntimeError('of the work')
        return job['code']
    import backfill, fixture_verify  # noqa: F401 -- with measure, all that a phase has loaded when it ends
    release.locks.verify_inherited, signal.signal, os._exit = verify, puts, ends
    if 'code' in job:
        release.run = run
    if job['at'] in ('stdout', 'stderr'):
        stream = getattr(sys, job['at'])
        setattr(sys, job['at'], types.SimpleNamespace(
            write=stream.write, flush=lambda: todo and send(job['at']) or stream.flush()))
    if job['at'] == 'no stderr':            # what Python makes of a descriptor that was closed when it began
        sys.stderr = None
    sys.argv = [str(PKG), 'release', job['phase'], '--environment', '/none', '--evidence', '/nowhere']
    runpy.run_path(str(PKG), run_name='__main__')


class T10S2CCommandLine(unittest.TestCase):
    """DC-T10S2C Amendment 9 V1, V2: on the command line the handler is there until the process is gone, and no write that fails
    changes how it ends."""

    def ended(self, out=None, err=None, **job):
        """(the exit code, what the child told, its stderr). `out`, `err`: where the stream goes, if not to a pipe that is read."""
        env = {k: v for k, v in os.environ.items() if not k.startswith('HOH_M4_')}
        with contextlib.ExitStack() as stack:
            told = Path(stack.enter_context(tempfile.TemporaryDirectory()), 'told')
            def stream(where):
                if where == 'closed':
                    ends = os.pipe()
                    os.close(ends[0])
                    stack.callback(os.close, ends[1])
                    return ends[1]
                return stack.enter_context(open(where, 'wb')) if where else subprocess.PIPE
            got = subprocess.run([sys.executable, '-B', '-c', 'import sys; sys.path.insert(0, sys.argv[1]); '
                                  'import test_m4measure_tui_guard as t; t.command(sys.argv[2])', str(Path(__file__).parent),
                                  json.dumps(dict(dict(signals=[], at='run', phase='measure'), told=str(told), **job))],
                                 stdout=stream(out), stderr=stream(err), text=True, timeout=60, env=env)
            return got.returncode, [json.loads(line) for line in told.read_text().splitlines()] if told.exists() else [], got

    def test_s2c_the_command_line_ends_for_its_first_signal_however_late_the_next_one_comes(self):
        # S2C2-R-600: HUP is noted, then TERM or INT found its old handler while the three went back one by one (143, 130).
        for phase in release.phases.PHASES[1:]:
            for second in (None, 'SIGHUP', 'SIGINT', 'SIGTERM'):
                signals = ['SIGHUP', *[second] * (second is not None)]
                with self.subTest(phase=phase, second=second):
                    code, told, got = self.ended(phase=phase, signals=signals)
                    self.assertEqual([t['sent'] for t in told if 'sent' in t], signals)
                    self.assertEqual(code, 128 + HUP, (told, got.stderr[-600:]))
                    self.assertIn('RELEASE_INTERRUPTED: SIGHUP', got.stderr)
                    self.assertEqual(told[-1], dict(code=128 + HUP, handler='Handler', atexit=0, children=[], threads=[]))
        # `os._exit` leaves nothing out: no thread, child or callback of the run is there, nor one of the modules a phase has.
        loads = ('import atexit, sys; sys.path.insert(0, sys.argv[1]); import release, measure, backfill, fixture_verify; '
                 'print(atexit._ncallbacks())')
        self.assertEqual(at_once([[sys.executable, '-c', loads, str(PKG)]]), ['0\n'])
        for at in ('stdout', 'stderr'):     # the first one comes when all is said, and is still the reason of the end
            for run in (0, 3, None):
                with self.subTest(at=at, run=run):
                    self.assertEqual(self.ended(at=at, signals=['SIGHUP', 'SIGTERM'], code=run)[0], 128 + HUP)

    def test_s2c_a_write_that_fails_changes_no_code_and_is_no_success(self):
        # S2C2-R-605: the interpreter's own flush, or the message of `entry`, made 120 or a traceback of it.
        for streams in ({}, dict(err='closed'), dict(err='/dev/full'), dict(out='/dev/full', err='/dev/full'), dict(out='closed')):
            for job, code in ((dict(signals=['SIGHUP']), 128 + HUP), (dict(signals=['SIGHUP', 'SIGTERM']), 128 + HUP), ({}, 1),
                              (dict(code=0), int(streams != {})), (dict(code=3), 3), (dict(code=None), 1)):
                with self.subTest(**streams, **job):
                    got, told, said = self.ended(**streams, **job)
                    self.assertEqual(got, code, (told, (said.stderr or '')[-600:]))
                    if 'code' in job:                       # what could be written was, and an error of the work with its place
                        self.assertEqual([said.stdout or '', (said.stderr or '')[:6]],
                                         ['' if at in streams else 'a word' for at in ('out', 'err')])
                        self.assertEqual('RuntimeError: of the work' in (said.stderr or '') and 'in run' in said.stderr,
                                         job['code'] is None and 'err' not in streams)
        with self.subTest('no stderr from the beginning'):
            self.assertEqual([self.ended(at='no stderr', code=code)[0] for code in (0, 3)], [1, 3])


if __name__ == '__main__':
    unittest.main()

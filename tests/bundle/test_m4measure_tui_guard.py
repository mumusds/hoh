"""M4-T10 S2-C C2, DC-T10S2C Amendment 7 P1: an interruption lands inside the work or nowhere. The real measure.run, Round and
guard (deadline.py) with harmless stand-ins for all they start; SIGTERM, SIGHUP or the alarm is delivered at EVERY bytecode
they execute, alone and in pairs. What it delivers is no signal: the handler that is installed is called with the frame it
would interrupt, as the interpreter does, and what it raises is raised there. No measurement evidence, and no TEST id."""
import collections, contextlib, json, os, signal, subprocess, sys, time, types, unittest
from pathlib import Path
from unittest import mock
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
sys.path[:0] = [str(PKG), str(PKG / 'fixtures')]
import collect, deadline, measure, owned, proc, release, setup, tui_round, tui_setup  # noqa: E402

TERM, HUP, ALRM = signal.SIGTERM, signal.SIGHUP, signal.SIGALRM
STEPS = ['children', 'ledger', 'session', 'files', 'slice', 'diagnostics', 'proofs']
PAIRS = (TERM, HUP), (TERM, ALRM), (ALRM, TERM)
FAR = (1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 233)        # how many bytecodes later the second one comes
SHARES = 6                                                  # processes that share the table
SITES = 'early', 'session', 'handover', 'end', 'its bound'  # where the first one comes when the second hits its handler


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
    site == 't05' and at_site('early')
    return dict(status='PASS', gate=False, mode='component')


def session(this, chain, ledger):
    """The work: a child handed over to the ledger by the round's own code, then some more, then its end."""
    world.work.append('begun')
    ledger.register('host', 'h', stop=lambda: at_site('end') or dict(ok=True), ended=lambda: True)
    tui_round._sample(chain, dict(pid=2), ledger, this.seen, this.files, Place())
    world.work.append('sampled')
    at_site('session')
    at_site('its bound', ALRM)
    world.work.append('over')
    if world.fails:
        raise setup.StepFailed('driver', 'x')


def popen(ledger, _argv, *, kind, **_kw):
    world.forked += 1
    at_site('handover')
    ledger.register(kind, 'a child', stop=lambda: None, ended=lambda: True)
    world.handed += 1


def found(sig, _frame):
    """The handler that was there: release.entry's."""
    world.given.append(sig)
    raise release.Interrupted(sig)


def found_alarm(_sig, _frame):
    pass


def at_site(site, sig=TERM):
    """The first signal of a cell of the third table, by the kernel: only so are its handler's own bytecodes seen."""
    if world.site == site:
        world.site, world.within = None, True
        came(sig, sys._getframe())
        try:
            signal.raise_signal(sig)
        finally:
            world.within = False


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


GUARD = codes(*[v for v in vars(deadline).values() if getattr(v, '__module__', None) == 'deadline'])
# A guard made of a generator would be left through contextlib's own frames.
HERE = GUARD | codes(measure.run, tui_round.Round, tui_round._take, tui_round._sample, early, session, popen, say, found,
                     contextlib._GeneratorContextManager.__enter__, contextlib._GeneratorContextManager.__exit__)
HANDLERS = GUARD | codes(found)
world = types.SimpleNamespace(on=False)


def came(sig, frame):
    """A signal, whether the end had begun when it came, and how far the session was."""
    ending = any('end_steps' in this.seen for this in world.rounds)
    while frame is not None:
        ending, frame = ending or frame.f_code is tui_round.Round.finish.__code__, frame.f_back
    world.came.append((sig, ending, list(world.work)))


def come(frame):
    """One bytecode is about to run: what the plan has for it comes here."""
    if not world.on:
        return
    if world.sites:
        if not world.within or frame.f_code not in HANDLERS:
            return
    at, world.n = world.n, world.n + 1
    if at in world.plan:
        sig, handler = world.plan[at], signal.getsignal(world.plan[at])
        came(sig, frame)
        world.where.append(f'{frame.f_code.co_name}:{frame.f_lineno}')
        handler(sig, frame)


def traced(frame, event, _arg):
    """3.11 has no sys.monitoring: the same by sys.settrace, which ends at the first thing that is raised (single cells)."""
    if frame.f_code not in HERE:
        return None
    frame.f_trace_opcodes = True
    if event == 'opcode':
        come(frame)
    return traced


def monitored():
    m = sys.monitoring
    m.use_tool_id(3, 'the guard')
    for code in HERE:
        m.set_local_events(3, code, m.events.INSTRUCTION)
    m.register_callback(3, m.events.INSTRUCTION, lambda _code, _offset: come(sys._getframe(1)))


@contextlib.contextmanager
def stand_ins():
    """All that measure.run and the round start, ask or write. The handlers are seen from their installation on."""
    owner = next(v for v in vars(deadline).values() if hasattr(v, 'own'))
    own = owner.own

    def owns(self):
        world.on = world.installing
        own(self)
        world.on, world.owned = not world.installing, world.n

    def subrecord(_ev, name, record, _files):
        world.records.append((name, record))
    private = types.SimpleNamespace(start=lambda: None, start_slice=lambda: None,
                                    records=dict(slice=dict(ControlGroup='/s')), exec_id='x' * 16)
    over = time.monotonic() + 100_000
    with contextlib.ExitStack() as stack:
        for owned_by, name, value in (
                (collect, 'read_bound', lambda *_a: dict(builds=dict(candidate=dict(binaries=dict(
                    hoh=dict(path='/h'), m4_measure=dict(path='/m'))), helper=dict(binary='/b')))),
                (collect, 'begin', lambda _ev: dict(exec_id='x' * 16)), (collect, 't05_record', lambda *_a: None),
                (collect, 'bound_json', lambda _ev, path, _data: world.records.append((path.name, None))),
                (collect, 'subrecord', subrecord), (proc, 'write_json', lambda *_a: None),
                (proc, 'children', lambda: ([(1, 1)], True)), (measure.private, 'Private', lambda *_a: private),
                (measure.disk, 'on_disk', lambda *_a: None), (measure, 'real_state', lambda _id: dict(units={}, hosts=[])),
                (setup, 'Chain', Chain), (tui_setup, 'CloneChain', Chain), (measure.t05_round, 'run', lambda *_a: early('t05')),
                (tui_round, 'Round', Kept), (tui_round, '_session', session), (tui_round, '_given', lambda *_a: ('/p', 'R')),
                (tui_round.lifecycle, 'cgroup_id', lambda _c: (1, 1)), (tui_setup, 'slice_state', lambda *_a: 'empty'),
                (tui_setup, 'socket_names', lambda _p: {}), (owned.Owned, 'popen', popen), (owner, 'own', owns)):
            stack.enter_context(mock.patch.object(owned_by, name, value))
        stack.enter_context(mock.patch.dict(os.environ, HOH_M4_PHASE_END_MONO=repr(over)))
        yield


def go(plan, fails=False, site=None, installing=False):
    """One life of the phase with this plan, {which bytecode: signal}; `world` is what was seen of it."""
    vars(world).update(on=False, installing=installing, owned=0, n=0, plan=plan, site=site, sites=site is not None, within=False, fails=fails, came=[],
                       where=[], early=[], work=[], forked=0, handed=0, given=[], records=[], rounds=[], raised=None, code=None)
    for sig in (TERM, signal.SIGINT, HUP):
        signal.signal(sig, found)
    signal.signal(ALRM, found_alarm)
    if not hasattr(sys, 'monitoring') or by_trace:
        sys.settrace(traced)
    try:
        world.code = measure.run(Path('/nowhere'), say, False)
    except BaseException as exc:  # noqa: BLE001 -- the cell's answer
        world.raised = exc
    finally:
        world.on = False
        sys.settrace(None)
    world.timer = signal.getitimer(signal.ITIMER_REAL)[0]
    signal.setitimer(signal.ITIMER_REAL, 0)


def judged(clean):
    """What does not hold in this cell. `clean` is the round's failures without any signal."""
    bad, this = [], world.rounds[0]
    names = [name for name, _ in world.records]
    failures = next((r['failures'] for name, r in world.records if name == 'tui-block'), [])
    asked, alarms = [c for c in world.came if c[0] != ALRM], [c for c in world.came if c[0] == ALRM]
    if names.count('tui-block') != 1:
        bad.append(f'{names.count("tui-block")} records')
    if 't05' in world.early and (names.count('private.json'), names.count('units')) != (1, 1):
        bad.append(f'the records of the phase: {names}')
    if world.forked != world.handed:
        bad.append('a child without its handle')
    if this.started:
        ran = this.seen.get('end_steps') or []
        cut = [s for s in STEPS if f'CLEANUP_ERROR: {s}: Late' in failures]
        if sorted([*ran, *cut], key=STEPS.index) != STEPS or len(cut) > len(alarms):
            bad.append(f'the steps that ran: {ran}, cut: {cut}')
        if ran != STEPS and 'END_NOT_PROVEN' not in failures:
            bad.append('an end that was not proven')
    if asked:
        _, over, work = asked[0]
        if not over and not {'INTERRUPTED', 'NOT_REACHED'} & {f.partition(':')[0] for f in failures}:
            bad.append(f'no interruption: {failures}')
        # Only the handover comes to its end after a signal; nothing begins after one.
        if not over and world.work != work:
            bad.append(f'the session went on after {work}: {world.work}')
        if not isinstance(world.raised, release.Interrupted) or world.raised.sig != asked[0][0]:
            bad.append(f'raised {world.raised!r} for {[signal.Signals(c[0]).name for c in asked]}')
    elif world.raised is not None or (not alarms and failures != clean):
        bad.append(f'raised {world.raised!r}, failures {failures}')
    if world.timer:
        bad.append('the timer is armed')
    return bad + swallowed()


def swallowed():
    with contextlib.suppress(release.Interrupted):              # one that comes later is not kept from the phase
        signal.getsignal(HUP)(HUP, sys._getframe())
        return ['a later signal is swallowed']
    return []


def installed(_clean):
    """The oracle while the handlers are being installed: nothing begins, the signal is raised, and one the guard has noted
    leaves the records of the phase, as everywhere else."""
    asked = [c for c in world.came if c[0] != ALRM]
    raised = isinstance(world.raised, release.Interrupted) and world.raised.sig == asked[0][0] if asked else world.raised is None
    noted, names = world.rounds[0].guard.first, [name for name, _ in world.records]
    return ['not raised'] * (not raised) + ['the work began'] * bool(asked and world.early) + [
        f'noted, and the records: {names}'] * (noted is not None and names != ['tui-block']) + swallowed()


def table(share, shares, trace=False):
    """This share of the cells, one line of JSON a part: singles and pairs with a session that ends well and one that fails,
    and a second signal at every bytecode of the first one's handler."""
    global by_trace
    by_trace = trace
    if not trace and hasattr(sys, 'monitoring'):
        monitored()

    def part(name, plans, fails=False, site=None, clean=(), oracle=judged, **kw):
        began, count = time.monotonic(), collections.Counter()
        bad = []
        for plan in plans[share::shares]:
            go(plan, fails, site, **kw)
            count.update(cells=1, delivered=len(world.came), whole=len(world.came) == len(plan) + (site is not None))
            why = oracle(list(clean))
            if why:
                count['bad'] += 1
                bad += [dict(plan={k: signal.Signals(s).name for k, s in plan.items()}, where=world.where, why=why)][:20 - len(bad)]
        print(json.dumps(dict(count, part=name, bad=count['bad'], examples=bad, opcodes=total, seconds=round(
            time.monotonic() - began, 1))), flush=True)
    with stand_ins():
        go({})          # 3.12 sees the bytecodes of a function by sys.settrace from its second life on
        for fails in (False, True):
            go({}, fails)
            total, clean = world.n, next(r['failures'] for name, r in world.records if name == 'tui-block')
            why = judged(clean)
            assert not why and clean == ['TUI_STEP_FAILED: driver: not observed in time'] * fails, (why, clean)
            how = 'a session that fails' if fails else 'a session that ends well'
            part(f'single, {how}', [{i: s} for i in range(total) for s in (TERM, ALRM)], fails, clean=clean)
            if not trace and hasattr(sys, 'monitoring'):
                part(f'pairs, {how}', [{i: a, i + k: b} for i in range(total) for k in FAR[i % 4::4] for a, b in PAIRS], fails,
                     clean=clean)
        go({}, installing=True)
        total = world.owned
        part('while it is installed', [{i: s} for i in range(total) for s in (TERM, HUP, ALRM)], oracle=installed, installing=True)
        for site in SITES if not trace and hasattr(sys, 'monitoring') else ():
            go({}, site=site)
            total = world.n
            assert total and not judged([]), (site, total, judged([]))
            part(f'in the handler, {site}', [{i: s} for i in range(total) for s in (TERM, HUP, ALRM)], site=site)


by_trace = False


def functions():
    """What is looked at: its functions and their bytecodes as they stand in the file."""
    import dis
    return dict(functions=len(HERE), bytecodes=sum(len(list(dis.get_instructions(c))) for c in HERE))


class T10S2CEveryBytecode(unittest.TestCase):
    """P1: whatever comes, wherever it comes, every step of the end runs, one record is written, and the first signal is raised."""

    def shared(self, shares, *more):
        began = time.monotonic()
        running = [subprocess.Popen([sys.executable, '-B', '-c', 'import sys; sys.path.insert(0, sys.argv[1]); '
                                     'import test_m4measure_tui_guard as t; t.table(*map(int, sys.argv[2:]))',
                                     str(Path(__file__).parent), str(share), str(shares), *more],
                                    stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) for share in range(shares)]
        parts = {}
        for child in running:
            out, err = child.communicate(timeout=600)
            self.assertEqual(child.returncode, 0, err[-2000:])
            for line in out.splitlines():
                said = json.loads(line)
                got = parts.setdefault(said['part'], dict(cells=0, delivered=0, whole=0, bad=0, examples=[], opcodes=said['opcodes']))
                for key in ('cells', 'delivered', 'whole', 'bad', 'examples'):
                    got[key] += said.get(key, 0)
        print(f'\n{json.dumps(functions())}, {time.monotonic() - began:.1f} s')
        for name, got in parts.items():
            print(f'{name}: {got["opcodes"]} bytecodes, {got["cells"]} cells, {got["delivered"]} delivered, {got["whole"]} '
                  f'with every signal, {got["bad"]} bad')
        return parts

    def holds(self, *trace):
        parts = self.shared(SHARES, *trace)
        self.assertEqual(len(parts), 3 if trace else 5 + len(SITES))
        for name, got in parts.items():
            with self.subTest(name):
                self.assertEqual(got['bad'], 0, json.dumps(got['examples'][:12], indent=1))
                # The table saw what it is for: every bytecode, and in a cell the signals that it is made of.
                least = 4000 if name.startswith(('single', 'pairs')) else 60
                self.assertGreater(got['opcodes'], least)
                self.assertGreaterEqual(got['whole'], got['cells'] * (0.95 if name.startswith('pairs') else 1))

    def test_s2c_a_signal_or_the_alarm_at_any_bytecode_cuts_the_work_or_nothing(self):
        # By sys.monitoring, which goes on after a raise (3.12): the pairs and the handlers' own bytecodes need that.
        self.holds(*[] if hasattr(sys, 'monitoring') else ['1'])

    def test_s2c_the_single_cells_hold_by_a_trace_too(self):
        # By sys.settrace: all that Python 3.11 has.
        self.holds('1')


if __name__ == '__main__':
    unittest.main()

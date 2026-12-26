# After m4measure_bound::BOUND. The loaded perturbation A/B (B7; plan section 6; tui_perturb.loaded_facts): argv after the
# repository: root hoh exe pairs inputs design. Each arm has a private manager, a small prepared project and its own host.
# Run t10-block first (it finds its block among the newest entries), then run unpaced pairs on the same host and
# appender. Each half has a fresh attach and a burst per size. A numeric design collects facts only, "judge" requires B5.
import shutil
import time
import uuid

import judge
import owned
import private
import setup
import t10_chain
import tui_event
import tui_judge
import tui_perturb
import tui_round
from deadline import Deadline

LOAD_EVENTS, RATE = 320, 40      # 8 s a size: the driver waits at most 10 s for a hold's answer
WITNESS = 'session-events'
REFUSALS = tui_perturb.Unusable, setup.StepFailed, private.SetupError, OSError     # any other exception is a mistake of ours


def plan_of(inputs):
    """The default plan's edit units, `inputs` a size at least, its first and its last input of each size held."""
    phases, unit = [], 0
    for k, size in enumerate(judge.TERMINAL_SIZES):
        steps = []
        while k + len(steps) < inputs:           # the resize is the second size's first input
            unit += 1
            word = f'm4in:{unit}'
            steps += [dict(key='char', text=c) for c in word] + [dict(key='ctrl_j'), dict(key='backspace')]
            steps += [dict(key='backspace') for _ in word]
        steps[-1]['hold_ms'] = 0
        phase = dict(size=size, steps=steps)
        if k:
            phase['resize_hold_ms'] = 0
        else:
            steps[0]['hold_ms'] = 0
        phases.append(phase)
    return phases


def unpaced(chain, d, plan, first):
    """What answers the holds: a size's burst runs from its first input's hold to after its last input's. `first`: the first
    size's burst number."""
    todo, asked = [], []

    def begin(hold, n):
        asked.append(chain.loaded())
        chain.ask_burst(n, dict(size=hold.name, events=LOAD_EVENTS, rate=RATE))
        seen(tui_round.ON_EVENT)
        for ext in ('.on', '.off'):
            tui_round.proc.write_json(hold.with_suffix(ext), {})

    def finish(hold):
        tui_round.proc.write_json(hold.with_suffix('.on'), {})
        seen(LOAD_EVENTS)
        tui_round.proc.write_json(hold.with_suffix('.off'), {})

    def seen(count):
        setup.check('load', Deadline.after(60).wait(lambda: chain.loaded() - asked[-1] >= count, 0.005).ok, 'the burst')
    for n, phase in enumerate(plan, 1):
        size, last = phase['size'], len(phase['steps']) + (n > 1)
        hold = d / f'hold-{size}-1.json'
        end = d / f'hold-{size}-{last}.json'
        todo += [(hold.name, lambda f=hold, n=first + n - 1: begin(f, n)), (end.name, lambda e=end: finish(e))]
    return todo


def arm(root, hoh, exe, settings, inputs, unpaced_plan):
    """The session followed by the unpaced attaches in execution order: directories, watches, durations and the evidence
    directory in which the raw files that witness the session's events are bound."""
    ev = evidence(root / 'events', exe)
    p = private.Private(root, uuid.uuid4().hex[:16], register=[].append)
    dirs, watches, seconds = {}, {}, {}
    try:
        p.start()
        p.start_slice()
        project, run = t10_chain.seeded(p, hoh, exe, root)
        with owned.Owned('t10-loaded') as ledger:
            chain = t10_chain.SmallChain(p, hoh, exe, root / 'no-helper', ledger=ledger, project=project, fixture_run=run,
                                         end=Deadline.after(900), requirement='REQ-901')

            def watched(name):
                def start(ready):
                    watches[name] = tui_perturb.Watch(
                        Path('/sys/fs/cgroup' + p.records['slice']['ControlGroup']),
                        {k: (r['pid'], r['start_time']) for k, r in (('driver', ready['ready']['driver']),
                                                                     ('proxy', ready['proxy']))})
                    watches[name].start()
                dirs[name] = chain.base / name
                return dict(ledger=ledger, seen=seen, files={}, watch=start)
            try:
                chain.prepare()
                chain.produce()
                block = chain.build()
                chain.end_load = lambda: dict(state=None)       # keep the appender for all unpaced groups
                for n, capture in enumerate(settings, 1):
                    extra = ('--no-capture',) if capture == 'off' else ()
                    name = 'session' if n == 1 else f'unpaced-{n - 1}'
                    started = time.monotonic()
                    seen = {}
                    if name == 'session':
                        plan = tui_path.block_expectations(
                            exec_id=p.exec_id, project=project, run=chain.run_id, reader_role='t10reader',
                            block_id=block['block_id'], size=block['bytes'], nonce=chain.nonce, inputs=inputs,
                            served=chain.served)
                        tui_round.drive(chain, chain.base / name, plan, idle_s=0.1, n=n, extra=extra, **watched(name))
                        chain.witness(ev, WITNESS)
                    else:
                        d = chain.base / name
                        d.mkdir()
                        (d / 'plan.json').write_text(json.dumps(unpaced_plan))
                        tui_round.attach(chain, d, unpaced(chain, d, unpaced_plan, first=2 * n - 1), n=n,
                                         extra=('--plan', d / 'plan.json', *extra), **watched(name))
                    setup.check(name, seen['driver_exit'] == 0, (seen['driver_exit'], (
                        dirs[name] / 'driver.stderr').read_text(errors='replace')[-1500:]))
                    # Both producers' pidfds must be ready before the next attach, including after capture write-out.
                    watches[name] = watches[name].result()
                    seconds[name] = time.monotonic() - started
                    # The manager's end takes its directory: the run's files are read from a copy.
                    dirs[name] = shutil.copytree(dirs[name], root / name, ignore=lambda at, names: [
                        n for n in names if not ((Path(at) / n).is_file() or (Path(at) / n).is_dir())])
            finally:
                chain.end = Deadline.after(90)
        setup.check('ended', owned.all_ended(ledger.rows()), 'a resource of the arm is not proven ended')
    finally:
        problems = p.close()['problems']
    setup.check('close', not problems, problems)
    return dirs, watches, seconds, ev


def refused(k, name, d, exe, capture, facts, witness, load):
    """What is wrong between an arm's facts and its run's Model: the on arm's are the converters' own, the off arm has none."""
    model, said = bound(d, str(exe))
    if capture == 'off':
        return [] if model.invalid else [f'arm {k}: {name}: capture=off was taken as an observation']
    if model.invalid:
        return [f'arm {k}: {name}: {list(model.invalid)} {said}']
    if name == 'session':
        mine = tui_judge.paced_figures(model.paced)
        said = [] if mine == facts['paced'] else [f'arm {k}: {name}: the converter gives {mine}']
        events = tui_event.p95s(tui_path.event_facts(model), witness, load)
        return said + ([] if events == facts['event_p95'] else [f'arm {k}: {name}: the events of the model give {events}'])
    samples = tui_path.input_samples(model)['samples']
    sizes = facts['unpaced'][int(name.removeprefix('unpaced-')) - 1]['sizes']
    p95 = {size: judge.p95([s['latency_ns'] for s in samples if s['size'] == size] or [0]) for size in sizes}
    return [] if p95 == {size: f['p95_ns'] for size, f in sizes.items()} else [f'arm {k}: {name}: {p95}']


def reason(error):
    """What the record says of a refusal: the readers' own words. What a step saw may hold what the host answered: it goes to
    the test's output, and the record has the step's name."""
    if isinstance(error, tui_perturb.Unusable):
        return str(error)
    print(f'{type(error).__name__}: {error}'[:4000], file=sys.stderr)
    said = type(error).__name__, getattr(error, 'step', getattr(error, 'reason', None)), getattr(error, 'public_detail', None)
    return ': '.join(str(word) for word in said if word)


def loaded(root, hoh, exe, pairs, inputs, design):
    arms, wrong, failed = [], [], None
    repeats = tui_perturb.loaded_repeats() if design == 'judge' else int(design)
    design = 'judge' if design == 'judge' else 'study'
    count = tui_perturb.unpaced_inputs(repeats, inputs)
    unpaced_plan = plan_of(count)
    for index, capture in enumerate(tui_perturb.order(pairs), 1):
        at = root / f'arm{index}'
        at.mkdir()
        settings = [capture, *tui_perturb.unpaced_order(index, repeats)]
        try:
            dirs, watches, seconds, ev = arm(at, hoh, exe, settings, inputs, unpaced_plan)
            groups = [dirs[f'unpaced-{i}'] for i in range(1, 2 * repeats + 1)]
            witness = tui_event.read(ev, WITNESS)
            facts = tui_perturb.loaded_facts(groups, dirs['session'], capture, watches, inputs, witness, arm=index, design=design)
            arms.append(dict(facts, seconds=seconds))
            for (name, d), setting in zip(dirs.items(), settings, strict=True):
                wrong += refused(index, name, d, exe, setting, facts, witness, tui_event.load_of(inputs))
        except REFUSALS as error:
            wrong.append(f'arm {index}: {reason(error)}')
        finally:
            try:
                shutil.rmtree(at)                # the arm's own directory, made above
            except OSError as error:
                wrong.append(f'arm {index}: its directory stays: {reason(error)}')
        if wrong:                                # No later arm mends the row: its record is the arms so far and the reason.
            failed = index
            break
    study = verdict = None
    if not wrong and design == 'judge':
        try:
            verdict = tui_perturb.loaded_verdict(arms, pairs)
        except tui_perturb.Unusable as error:
            wrong.append(str(error))  # Preserve the arms and the reason for refusal.
    elif not wrong and pairs == tui_perturb.PAIRS:
        study = tui_perturb.loaded_study(arms, repeats)
    print(json.dumps(dict(design=design, pairs=pairs, inputs=inputs, unpaced_inputs=count, repeats=repeats,
                          arms=arms, wrong=wrong, failed_arm=failed, study=study, verdict=verdict)))


try:
    loaded(*map(Path, sys.argv[2:5]), *map(int, sys.argv[5:7]), sys.argv[7])
except (setup.StepFailed, private.SetupError) as error:
    raise AssertionError(f'{getattr(error, "step", "")}: {error}'[:2000]) from None

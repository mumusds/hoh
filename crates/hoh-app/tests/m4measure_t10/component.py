# After m4measure_bound::BOUND. The t10-block scenario on a real PTY against the debug product, through the round's own code
# (tui_setup.CloneChain, tui_round.drive and its judges; argv after the executable: the inputs of a size, the bytes of the
# block, the idle seconds): its host in the installed service, its TUI, the driver, the RSS
# sampler and the replay; the native roles are scripted. Component evidence, never a gate's.
import shutil
import time
import uuid

import judge
import lifecycle
import owned
import private
import proc
import setup
import t10_chain
import tui_event
import tui_judge
import tui_round
import tui_rules
import tui_setup
from deadline import Deadline


WITNESS = 'events'


def swept(d):
    """The generated corruptions of the run's sight lines, each derived with the other log unchanged."""
    proxy, driver = tui_path.read_proxy(d)[0], tui_path.read_driver(d)[0]
    kept = {}
    for i, line in enumerate(driver):
        if line['kind'] == 'sight':
            kept.setdefault((line['via'], line['view']), i)
    total, survived = 0, []
    for label, _, bad in corruptions_at(driver, sorted(kept.values())):
        total += 1
        if set(tui_path.derive(proxy, bad)) != {'invalid'}:
            survived.append(label)
    return dict(total=total, survived=survived)


def corruptions_at(log, at):
    wanted = tuple(f'driver line {i} (sight): ' for i in at)
    return (c for c in tui_path.corruptions(log, 'driver') if c[0].startswith(wanted))


def states(facts, count):
    """What must have been shown of each size's load, whatever the machine's own (FLAKE-123): for its first line, the one at each
    quarter and its last [k, its emit, when the size's first frame that names it or a later one was read, null for none]."""
    out = {}
    for n, size in enumerate(judge.TERMINAL_SIZES, 1):
        lines = {e['marker'][0]: (e['marker'][1], e['seq']) for e in facts['events']
                 if e['marker'] and (e['native'] or '').startswith(f'00000000-{n:04}-')}
        frames = [f for f in facts['frames'] if f['size'] == size and f['event_seq'] is not None]
        out[size] = [[k, lines[k][0], next((f['read_mono_ns'] for f in frames if f['event_seq'] >= lines[k][1]), None)]
                     for k in (1, *(count * i // 4 for i in (1, 2, 3, 4))) if k in lines]
    return out


def view(d, exe, seen, files, nonce, out, sweep, ev, inputs):
    """What the assertions read: the bound model's converters and the clauses on them."""
    model, said = bound(d, str(exe))
    rows, errors = tui_path.read_driver(d)
    out.update(said=said, errors=errors[:5], invalid=str(model.invalid)[:600], lines=len(rows),
               stops=[r['why'] for r in rows if r['kind'] == 'stop'])
    if model.invalid or out['stops']:
        return
    markers, anchors = dict(tui_path.marker_facts(model), nonce=nonce), tui_path.anchor_facts(model)
    pace = tui_path.pace_facts(model)
    facts = tui_path.input_samples(model)
    sampled = tui_round._sampled(files, seen['host'], tui_round._process(*model.tui))
    ticks, facts_of = sampled
    began = time.monotonic()
    witness = tui_event.read(ev, WITNESS)
    out['events']['read_s'] = round(time.monotonic() - began, 3)
    out['event_states'] = states(tui_path.event_facts(model), tui_event.load_of(inputs)['events'])
    windows = tui_round.rss_windows(model, seen['idle'])
    keys = {r['key'] for r in rows if r['kind'] == 'input'}
    reaches = {k for k in keys if tui_rules.T10_KEYS.get(k) == 'reach'}
    out.update(
        markers=markers, anchors=anchors, pace=pace, pace_clause=tui_judge.pace_clause(pace),
        marker_clause=tui_judge.marker_clause(markers), anchor_clause=tui_judge.anchor_clause(anchors),
        sent={size: len(ids) for size, ids in facts['sent'].items()},
        sampled=sorted({s['input'] for s in facts['samples']}), reached=sorted(reaches),
        slowest_ms=sorted(round(s['latency_ns'] / 1e6, 1) for s in facts['samples'])[-5:],
        corruptions=swept(d) if sweep else None, windows=windows, ticks=len(ticks), sampled_by=facts_of,
        judged=tui_round.judged(model, seen, sampled, nonce, witness, inputs))


def component(root, hoh, exe, inputs, size, idle_s):
    out, ev = {}, evidence(root / 'events', exe)
    p = private.Private(root, uuid.uuid4().hex[:16], register=[].append)
    try:
        p.start()
        p.start_slice()
        began = time.monotonic()
        project, run = t10_chain.seeded(p, hoh, exe, root)
        out['seed_s'] = round(time.monotonic() - began, 1)
        cgroup = p.records['slice']['ControlGroup']
        measured = cgroup, lifecycle.cgroup_id(cgroup)
        out['slice'] = [tui_setup.slice_state(*measured)]
        out['children'] = [proc.all_children()]
        seen, files = {}, {}
        with owned.Owned('t10') as ledger:
            chain = t10_chain.SmallChain(p, hoh, exe, root / 'no-helper', ledger=ledger, project=project, fixture_run=run,
                                         end=Deadline.after(600), requirement='REQ-901', size=size)
            try:
                began = time.monotonic()
                chain.prepare()
                chain.produce()
                block = chain.build()
                out['build_s'] = round(time.monotonic() - began, 1)
                plan = tui_path.block_expectations(
                    exec_id=p.exec_id, project=project, run=chain.run_id, reader_role='t10reader',
                    block_id=block['block_id'], size=block['bytes'], nonce=chain.nonce, inputs=inputs, served=chain.served)
                began = time.monotonic()
                d = chain.base / 'driver'
                tui_round.drive(chain, d, plan, ledger, seen, files, idle_s=idle_s)
                out['drive_s'] = round(time.monotonic() - began, 1)
                began = time.monotonic()
                chain.witness(ev, WITNESS)
                out['events'] = dict(bind_s=round(time.monotonic() - began, 3), bytes={
                    f.name: f.stat().st_size for f in sorted((ev / 'm4' / WITNESS).iterdir())})
            finally:
                out.update(exit=seen.get('driver_exit'), bursts=seen.get('bursts'), idle=seen.get('idle'),
                           facts=chain.facts, load_runs=chain.load_runs())
                chain.end = Deadline.after(90)
        Deadline.after(30).wait(lambda: tui_setup.slice_state(*measured) != 'populated')
        out['slice'].append(tui_setup.slice_state(*measured))
        out['children'].append(proc.all_children())
        out['resources'] = [dict(kind=r['kind'], ended=r['ended']) for r in ledger.rows()]
        out['host_stops'] = [{k: r[k]['ok'] for k in ('stop', 'restop') if k in r} for r in ledger.rows() if r['kind'] == 'host']
        out.update(cancel=[{k: v for k, v in r.items() if 'stop' in k} for r in ledger.rows() if r['kind'] == 'run'], socket=seen['socket'])
        out['states'] = chain.run_state
        record = os.environ.get('HOH_M4T10_RECORD')
        if record:
            shutil.copytree(d, Path(record) / 't10-block', dirs_exist_ok=True,
                            ignore=lambda _, names: [n for n in names if not n.endswith(
                                ('.jsonl', '.bin', '.json', '.stderr', '.out'))])
            shutil.copytree(ev, Path(record) / WITNESS, dirs_exist_ok=True)
        began = time.monotonic()
        view(d, exe, seen, files, chain.nonce, out, sweep=size == t10_chain.BYTES, ev=ev, inputs=inputs)
        out['view_s'] = round(time.monotonic() - began, 1)
    finally:
        out['problems'] = p.close()['problems']
        print(json.dumps(out, default=str))


try:
    component(*map(Path, sys.argv[2:5]), *map(int, sys.argv[5:7]), float(sys.argv[7]))
except (setup.StepFailed, private.SetupError) as error:
    raise AssertionError(f'{getattr(error, "step", "")}: {error}'[:2000]) from None

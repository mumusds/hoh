# After m4measure_bound::BOUND. The t10-block scenario on a real PTY against the debug product: its host, its TUI, the
# driver and the replay; the native roles are scripted. Component evidence, never a gate's.
import shutil
import time
import uuid

import owned
import private
import proc
import setup
import t10_chain
import tui_judge
import tui_rules


def burst(chain, d, size, n, seen):
    """Serve one burst of the driver: the appender's load, signalled when this reader's event stream shows its third event
    and its last one. The first is too early: the proxy has a stream of its own and may forward that event only after the
    driver's first input, which then has no load before it (FLAKE-118). The signals say nothing of time: whether the load
    covered the inputs is the proxy's event lines' to say (tui_judge.pace_clause)."""
    load = json.loads((d / f'burst-{size}.json').read_bytes())
    assert load['size'] == size and load['rate'] == 40, load
    before = len(loaded(chain))
    proc.write_json(chain.agent / f't10-burst-{n}', load)
    limit = time.monotonic() + 30 + load['events'] / load['rate']
    first, count = None, 0
    while time.monotonic() < limit:
        at, count = time.monotonic_ns(), len(loaded(chain)) - before
        if count >= 3 and first is None:
            first = time.monotonic_ns()
            proc.write_json(d / f'burst-{size}.on', {'size': size})
        if count >= load['events']:
            proc.write_json(d / f'burst-{size}.off', {'size': size})
            seen.append(dict(size=size, events=count, span_ns=at - first))
            return
        time.sleep(0.005)
    raise AssertionError(f'the burst of {size} did not end: {count} of {load["events"]} events')


def loaded(chain):
    """The appender's public events: one a line of its load."""
    [ident] = chain.fixture_rows('t10-append.jsonl')
    return [e for e in list(chain.events) if e['kind'].startswith('public.') and e['attempt_id'] == ident['attempt_id']]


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


def drive(chain, p, root, hoh, exe, facts, inputs):
    d = root / 'd'
    d.mkdir()
    plan = tui_path.block_expectations(
        exec_id=p.exec_id, project=chain.project, run=facts['run_id'], reader_role='t05reader',
        block_id=facts['block_id'], size=facts['bytes'], nonce=chain.nonce, inputs=inputs, served=chain.served)
    unit = private.tui_unit(p.exec_id, 1)
    argv = tui_path.driver_argv(exe=exe, d=d, project=chain.project, run=facts['run_id'], hoh=hoh, unit=unit,
                                slice_name=p.slice, no_expansion=bool(p.no_expansion()), scenario='t10-block',
                                expectations=plan)
    seen = []
    with owned.Owned('t10-driver') as ledger:
        tui_path.scope_duty(p, ledger, unit)
        launch = p.launcher('t10-driver', argv, chain.project, d, owner=ledger)
        done = Path(launch['exit_file'])
        ready = tui_path.ready_readback(p, launch, d, until=done.exists)
        proc.write_json(d / 'release', {'released_mono_ns': time.monotonic_ns()})
        read = tui_path.tui_readback(p, d, hoh, until=done.exists)
        assert all(read['checks'].values()), read['checks']
        processes = [ready['ready']['driver'], ready['proxy'], read['tui']]
        waiting = ['80x24', '180x40']
        limit = time.monotonic() + 400
        while not done.exists() and time.monotonic() < limit:
            if waiting and (d / f'burst-{waiting[0]}.json').exists():
                size = waiting.pop(0)
                burst(chain, d, size, 2 - len(waiting), seen)
            time.sleep(0.02)
        assert done.exists(), 'driver deadline'
        for process in processes:
            assert not proc.alive_as(int(process['pid']), str(process['start_time'])), 'a process survived'
    assert owned.all_ended(ledger.rows())
    return d, dict(exit=int(done.read_text()), bursts=seen)


def view(d, exe, out):
    """What the assertions read: the bound model's converters and the clauses on them."""
    model, said = bound(d, str(exe))
    rows, errors = tui_path.read_driver(d)
    out.update(said=said, errors=errors[:5], invalid=str(model.invalid)[:600], lines=len(rows),
               stops=[r['why'] for r in rows if r['kind'] == 'stop'])
    if model.invalid or out['stops']:
        return
    markers, anchors = dict(tui_path.marker_facts(model), nonce='0123456789abcdef'), tui_path.anchor_facts(model)
    pace = tui_path.pace_facts(model)
    facts = tui_path.input_samples(model)
    keys = {r['key'] for r in rows if r['kind'] == 'input'}
    reaches = {k for k in keys if tui_rules.T10_KEYS.get(k) == 'reach'}
    out.update(
        markers=markers, anchors=anchors, pace=pace, pace_clause=tui_judge.pace_clause(pace),
        marker_clause=tui_judge.marker_clause(markers), anchor_clause=tui_judge.anchor_clause(anchors),
        sent={size: len(ids) for size, ids in facts['sent'].items()},
        sampled=sorted({s['input'] for s in facts['samples']}), reached=sorted(reaches),
        slowest_ms=sorted(round(s['latency_ns'] / 1e6, 1) for s in facts['samples'])[-5:],
        corruptions=swept(d))


def component(root, hoh, exe):
    out = {}
    p = private.Private(root, uuid.uuid4().hex[:16], register=[].append)
    try:
        p.start()
        p.start_slice()
        with owned.Owned('t10') as ledger:
            chain = t10_chain.BlockChain(p, hoh, exe, helper=root / 'no-helper', ledger=ledger)
            chain.host_duty = ledger.register('host', 't10', stop=chain.stop_host, ended=chain.host_ended)
            try:
                began = time.monotonic()
                facts = chain.build()
                out['build_s'] = round(time.monotonic() - began, 1)
                began = time.monotonic()
                d, out['driver'] = drive(chain, p, root, hoh, exe, facts, 40)
                out['drive_s'] = round(time.monotonic() - began, 1)
                record = os.environ.get('HOH_M4T10_RECORD')
                if record:
                    shutil.copytree(d, Path(record) / 't10-block', dirs_exist_ok=True,
                                    ignore=lambda _, names: [n for n in names if not n.endswith(
                                        ('.jsonl', '.bin', '.json', '.stderr', '.out'))])
                began = time.monotonic()
                view(d, exe, out)
                out['view_s'] = round(time.monotonic() - began, 1)
            finally:
                out['cancel'] = chain.cancel_runs()
                chain.close()
        out['ended'] = owned.all_ended(ledger.rows())
    finally:
        out['problems'] = p.close()['problems']
        print(json.dumps(out, default=str))


try:
    component(*map(Path, sys.argv[2:5]))
except (setup.StepFailed, private.SetupError) as error:
    raise AssertionError(str(error)[:2000]) from None

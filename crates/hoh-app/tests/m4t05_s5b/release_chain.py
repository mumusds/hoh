"""AC-012-01 release self-test only. Launches scripted product fixtures, never a live agent."""
import json
import os
from pathlib import Path
import sys
import shutil
import time
import uuid

sys.path.insert(0, '../../scripts/product/m4measure')
import collect
import owned
import private
import proc
import t05_round
import tui_chain
import tui_perturb

root, hoh, exe = map(Path, sys.argv[1:4])
mode = sys.argv[4]
# One experiment, hence the same marker and Tool seed. Every arm starts
# afresh, in its own manager, project and evidence directory with a new nonce.
os.environ['HOH_M4_EXEC_ID'] = uuid.uuid4().hex[:16]
os.environ.pop('HOH_M4_LOCKS', None)
os.environ.pop('HOH_M4_STARTED_MONO', None)
output = Path(os.environ.get('HOH_T05_RECORD', root))
programs = {name: dict(path=str(path), sha256=proc.sha256_file(path))
            for name, path in [('m4_measure', exe), ('hoh', hoh)]}


def measure(index, capture):
    ev = output / f'{mode}-{index}'
    ev.mkdir()
    run = collect.begin(ev)
    collect.bound_json(ev, ev / 'm4/builds.json', {'builds': {'candidate': {'binaries': programs}}})
    registered = []
    start = time.monotonic()
    p = private.Private(root, run['exec_id'], register=registered.append)
    try:
        p.start()
        p.start_slice()
        with owned.Owned('release-t05') as ledger:
            rec = t05_round.run(ev, p, hoh, exe, root / 'unused', ledger, print, arm=capture)
        if capture != 'off':
            collect.t05_record(ev, rec, ledger.rows())
        else:
            # Never make an off-arm component or pass it to a converter.
            proc.write_json(ev / 'off.json', dict(rec, resources=ledger.rows()))
        seconds = time.monotonic() - start
        if capture:
            # Preserve the same two live journals in both arms, including
            # incomplete runs. No bytes from the private command output.
            d = p.root / t05_round.ROUND / 'driver'
            assert not tui_chain.markers(d), 'producer refused capture, stop experiment'
            for name in tui_perturb.LOGS.values():
                shutil.copyfile(d / name, ev / name)
    finally:
        assert p.close()['ok'], 'private manager cleanup'
    brief = {k: rec.get(k) for k in ('status', 'reason', 'step', 'detail', 'timeout', 'k4_tool_ns',
                                     'barrier', 'driver_exit', 'replay_ns', 'copies', 'proxy', 'arm')}
    brief.update(index=index, measure_seconds=seconds, capture=capture or 'on')
    print(json.dumps(brief), flush=True)
    assert owned.all_ended(ledger.rows())
    if capture and rec['status'] != 'PASS':
        # No retries. A missed K4 deadline invalidates the experiment. Keep
        # its sample and run the remaining scheduled arms only if both
        # producers and the manager ended cleanly and capture was intact.
        assert (rec['reason'] == 'DRIVER_EXIT' and rec['driver_exit'] == 1
                and rec.get('step') == 'driver' and not rec['cancel_errors'])
        assert capture == 'off' or rec['replay_reasons'] == []
        rows = [json.loads(line) for line in (ev / 'driver.jsonl').read_bytes().splitlines()]
        # A driver refusal is terminal, not a missed input. Retain its exact
        # public reason even though there is no timeout sample to extract.
        timeouts = [row for row in rows if row['kind'] == 'timeout']
        if not timeouts:
            stops = [row['why'] for row in rows if row['kind'] == 'stop']
            why = stops[0] if len(stops) == 1 and stops[0].startswith('observation_invalid:') else 'no input timeout'
            brief.update(stop=why, usability='UNUSABLE', watch=rec['watch'])
            return brief
        [timeout] = timeouts
        source = rows[timeout['of']]
        assert source['expected'] == 'K4 n tool'
        brief.update(timeout=dict(action=source['expected'], elapsed_ns=timeout['mono_ns'] - source['mono_ns']),
                     watch=rec['watch'])
        try:
            tui_perturb.facts(ev, capture, rec['watch'], 100, blocks=rec['expectations'])
        except tui_perturb.Unusable:
            return brief
        raise AssertionError('a failed arm yielded usable facts')
    assert rec['status'] == 'PASS'
    assert len(rec['events']) == 8
    if capture != 'off':
        item = collect.read_subcases(ev)['t05']['record']
        assert item['gate'] is False and item['mode'] == 'component'
        assert len(item['groups']) == 8 and all(len(g['samples']) == 100 for g in item['groups'])
        assert item['k4_tool_ns'] <= 2_000_000_000
        print('per-kind p95 ns', {g['kind']: g['p95_ns'] for g in item['groups']}, flush=True)
    return brief


if mode == 'ababab':
    arms = []
    try:
        for n, capture in enumerate(tui_perturb.ARMS * tui_perturb.PAIRS, 1):
            arm = measure(n, capture)
            arms.append(arm)
            if 'stop' in arm:
                raise tui_perturb.Unusable(arm['stop'])
        if any(a['status'] != 'PASS' for a in arms):
            raise tui_perturb.Unusable('incomplete scenario')
        verdict = tui_perturb.verdict([a['arm'] for a in arms])
    except tui_perturb.Unusable as exc:
        verdict = dict(status='UNUSABLE', reason=str(exc))
    print(json.dumps(verdict), flush=True)
    proc.write_json(output / 'perturbation.json', dict(arms=arms, verdict=verdict))
    assert verdict['status'] == 'WITHIN', 'perturbation bounds not established'
else:
    measure(1, None)

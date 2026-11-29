"""The `measure` phase's dispatcher, inside the phase runner's registered scope (ADR-042 decisions 1-3; R2).

One private manager in its outer scope and one common slice for the execution; then the service path and the scope
path in turn, each from an empty project through the product preparation chain (setup.py, steps 1-13). Every object is
registered with the guardian in the release group, so decision 4's group teardown ends and proves them; this
dispatcher never stops them itself. Records: m4/private.json (the manager, its affinity reads, the slice and the
installation), m4/setup/<path>.json (each step's facts, the clients, the approval) and m4/identity/<path>-<k>.json.

`--setup-only` (the release form test m4_setup_release_paths) stops after step 13 and the runs' cancellation: no load,
no driver and no m4/sse record, so a measurement run that used it can only derive SUBSCENARIO_MISSING (fail closed).
"""
from __future__ import annotations
from pathlib import Path

import collect
import private
import setup
from fixture import disk

PATHS = ('service', 'scope')


def run(evidence: Path, say, setup_only: bool) -> int:
    evidence = Path(evidence)
    if not setup_only:
        say('MEASURE_NOT_DELIVERED: the load, the driver and the SSE subscenarios are not in this candidate')
        return 1
    builds = collect.read_bound(evidence, evidence / 'm4/builds.json')['builds']
    candidate = builds['candidate']['binaries']
    hoh, m4, helper = candidate['hoh']['path'], candidate['m4_measure']['path'], builds['helper']['binary']
    exec_id = collect.begin(evidence)['exec_id']
    disk.on_disk(disk.DISK_PARENT)
    priv = private.Private(disk.DISK_PARENT, exec_id)
    failed = []
    try:
        try:
            priv.start()
            priv.start_slice()
        except private.SetupError as exc:
            priv.records['error'] = exc.record()
            say(f'{exc.reason}: {exc.detail}')
            return 1
        for path in PATHS:
            chain = setup.Chain(priv, path, hoh, m4, helper)
            rec = chain.run_setup()
            identity = rec.pop('identity', None)
            collect.bound_json(evidence, evidence / 'm4/setup' / f'{path}.json', rec)
            if identity is not None:
                collect.bound_json(evidence, evidence / 'm4/identity' / f'{path}-1.json', identity)
            if rec['status'] != 'PASS':
                failed.append(path)
                say(f'{path}: {rec.get("reason")} step={rec.get("step")}: {str(rec.get("detail"))[:2000]}')
    finally:
        collect.bound_json(evidence, evidence / 'm4/private.json', priv.records)
    return 1 if failed else 0

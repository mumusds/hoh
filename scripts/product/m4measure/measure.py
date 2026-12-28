"""The `measure` phase's dispatcher, inside the phase runner's registered scope (ADR-042 decisions 1-3; R2).

One private manager in its outer scope and one common slice for the execution; then the service path and the scope
path in turn, each from an empty project through the product preparation chain (setup.py, steps 1-13). Every object is
registered with the guardian in the release group, so decision 4's group teardown ends and proves them; this
dispatcher never stops them itself. Records: m4/private.json (the manager, its affinity reads, the slice and the
installation), m4/setup/<path>.json (each step's facts, the clients, the approval) and m4/identity/<path>-<k>.json.

`--setup-only` (the release form test m4_setup_release_paths) stops after step 13 and the runs' cancellation: no load,
no driver and no m4/sse record, so a measurement run that used it can only derive SUBSCENARIO_MISSING (fail closed).

Without it (decision 2): steps 1-9, the host identity before any sample, the driver in its launcher service and
literal scope, steps 10-13 after its streams are open, the load and its four subscenarios; the driver's rows go to
m4/sse/<path>.json and its sample files to samples/<subscenario>-<path>.jsonl. The service path's host is stopped
before the scope path's load (D-R2-4); a stop that is not proven (stop exit, unit state, host process) fails the
service path with HOST_STOP and the scope path is not started (M4T03R23-102). m4/units/record.json holds the real manager's units and `__host` processes
before and after (decision 10's check, an observation off the reference machine: D-R2-3).

Each path has one ledger (DC-R23c item 1, owned.Owned), made here before the path's first start and passed down: every
client and the driver are its children, the service path's host one of its duties. The path's record carries every
row (`resources`); the next path starts only when every one reads back ended (M4T03R23-400: a client of the first path
that was not proven stopped blocks the second as a driver or a host does).

After the T05 round comes the TUI round on the million-event clone (tui_round.py, m4/tui-block/record.json).
"""
from __future__ import annotations
import json, os, shutil
from pathlib import Path

import collect
import owned
import paste_round
import private
from owned import Owned, all_ended
import setup
import t05_round
import tui_round
from fixture import disk
from proc import now, sha256_file, stat_fields

PATHS = ('service', 'scope')
LIST_UNITS_S = 30     # one `systemctl --user list-units` of the real manager (decision 10's record)


def real_state(exec_id: str) -> dict:
    """The real manager's units (this execution's apart) and every process whose argv has `__host`."""
    r = owned.run(['systemctl', '--user', 'list-units', '--all', '--plain', '--no-legend'], capture_output=True,
                  text=True, timeout=LIST_UNITS_S)
    units = {}
    for line in r.stdout.splitlines():
        f = line.split()
        if len(f) >= 4:
            units[f[0]] = f[2] + '/' + f[3]
    hosts = []
    for d in Path('/proc').iterdir():
        if d.name.isdigit():
            try:
                if b'__host' in (d / 'cmdline').read_bytes().split(b'\0'):
                    hosts.append([int(d.name), stat_fields(int(d.name))[19]])
            except (OSError, IndexError):
                pass
    return {'units': {u: v for u, v in units.items() if exec_id not in u},
            'own_units': sorted(u for u in units if exec_id in u), 'hosts': sorted(hosts), **now()}


def units_record(before: dict, after: dict) -> dict:
    """Decision 10's before/after check: hoh-host@ units, units not of this execution that changed, `__host`
    processes. Recorded only: other sessions share this machine (D-R2-3; C5 asserts on the reference machine)."""
    changed = {u: [v, after['units'].get(u)] for u, v in before['units'].items() if after['units'].get(u) != v}
    return {'gate': False, 'mode': 'component', 'observation': 'D-R2-3: recorded, asserted only by C5',
            'before': before, 'after': after, 'changed_other_units': changed,
            'old_hosts_before': before['hosts'],
            'hoh_host_units_before': sorted(u for u in before['units'] if u.startswith('hoh-host@'))}


def sse_record(evidence: Path, path: str, rec: dict) -> dict:
    """m4/sse/<path>.json from the driver's result: its rows (facts as observed), each sample file copied into the
    evidence directory as samples/<subscenario>-<path>.jsonl and bound by its sha256."""
    driver = rec.get('driver') or {}
    result = json.loads(Path(driver['result']).read_text()) if driver.get('result') else {}
    rows = []
    for row in result.get('rows', []):
        out = {'subscenario': row['subscenario'], 'path': path, 'facts': row['facts']}
        if row.get('samples_file'):
            target = evidence / 'samples' / f'{row["subscenario"]}-{path}.jsonl'
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(row['samples_file'], target)
            out['samples'] = {'path': collect.relative(evidence, target), 'sha256': sha256_file(target)}
        rows.append(out)
    if not rows and result.get('auth') is not None:
        # The auth assertion failed: no stream was opened and no load started (AUTH_SHAPE for every subscenario).
        rows = [{'subscenario': sub, 'path': path, 'facts': {'auth': result['auth'], 'status': 'FAIL'}}
                for sub in ('sse_fast', 'sse_slow', 'sse_reconnect', 'sse_conflict')]
    keep = {k: v for k, v in result.items() if k != 'rows'}
    return {'rows': rows, 'auth': result.get('auth'), 'driver': keep, 'driver_exit': driver.get('exit'),
            'label': 'product+synthetic'}


def run(evidence: Path, say, setup_only: bool, *, lock_context: dict | None = None) -> int:
    evidence = Path(evidence)
    before = priv = hoh = m4 = helper = exec_id = None
    failed = []
    gate = (lock_context or {}).get('gate') is True and os.environ.get('HOH_M4_FEASIBILITY') != '1'

    def earlier():
        """The two paths and the T05 round; True once the TUI round may ask whether it can start."""
        nonlocal before, priv, hoh, m4, helper, exec_id
        builds = collect.read_bound(evidence, evidence / 'm4/builds.json')['builds']
        candidate = builds['candidate']['binaries']
        hoh, m4, helper = candidate['hoh']['path'], candidate['m4_measure']['path'], builds['helper']['binary']
        exec_id = collect.begin(evidence)['exec_id']
        disk.on_disk(disk.DISK_PARENT)
        before = None if setup_only else real_state(exec_id)
        priv = private.Private(disk.DISK_PARENT, exec_id)
        try:
            priv.start()
            priv.start_slice()
        except private.SetupError as exc:
            priv.records['error'] = exc.record()
            say(f'{exc.reason}: {exc.detail}')
            return False
        for path in PATHS:
            # A successful scope path now has a successor too. Its host and T05's
            # must never share the scope forwarder's first host unit.
            has_next = not setup_only and (path != PATHS[-1] or not failed)
            host_stop: dict = {}
            with Owned(f'measure-{path}') as ledger:
                chain = setup.Chain(priv, path, hoh, m4, helper, developer='hold' if setup_only else 'load',
                                    ledger=ledger)
                if has_next:
                    # D-R2-4 (M4T03R23-102, M4T03R23-902): this path's host stops before the next path's load;
                    # registered before the first client, which links creates=(host_duty,) so clients are awaited
                    # before the host's stop and a host re-created by a late-ending client is re-stopped.
                    def stop_host(c=chain, box=host_stop):
                        box['stop'] = c.stop_host()
                        return box['stop']
                    chain.host_duty = ledger.register('host', path, stop=stop_host,
                                                      ended=lambda c=chain: c.host_ended())
                rec = chain.run_setup() if setup_only else chain.run_load()
            rows = ledger.rows()
            rec['resources'] = rows
            identity = rec.pop('identity', None)
            blocked = False
            if not setup_only:
                collect.bound_json(evidence, evidence / 'm4/sse' / f'{path}.json', sse_record(evidence, path, rec))
                if rec.get('driver') is not None and rec['driver'].get('stop_ok') is not True:
                    # A driver not proven ended (False or unknown: DC-R23b item 2, M4T03R23-301) blocks the next path
                    # as a host does.
                    blocked = True
                    rec.update(status='FAIL', reason='DRIVER_STOP', step='stop',
                               detail=rec['driver'].get('resources') or rec['driver'].get('stopped'))
                stop = host_stop.get('stop')
                if has_next and (stop or {}).get('ok') is not True:
                    # D-R2-4, checked (M4T03R23-102): a host not proven stopped fails the path and starts no next load.
                    blocked = True
                    rec.update(status='FAIL', reason='HOST_STOP', step='stop', detail=stop)
            if not all_ended(rows):
                # DC-R23c item 1 (M4T03R23-400): any resource of the path not read back ended blocks the next path.
                blocked = True
                if rec.get('reason') not in ('DRIVER_STOP', 'HOST_STOP'):
                    rec.update(status='FAIL', reason='PATH_STOP', step='stop', cause=rec.get('reason'),
                               detail=[r for r in rows if r.get('ended') is not True])
            collect.bound_json(evidence, evidence / 'm4/setup' / f'{path}.json', rec)
            if identity is not None:
                collect.bound_json(evidence, evidence / 'm4/identity' / f'{path}-1.json', identity)
            if rec['status'] != 'PASS':
                failed.append(path)
                say(f'{path}: {rec.get("reason")} step={rec.get("step")}: {str(rec.get("detail"))[:2000]}')
            if blocked:
                say(f'{path}: not every resource of it was proven stopped; the paths after it are not started: '
                    f'{list(PATHS[PATHS.index(path) + 1:])}')
                break
        if not setup_only and not failed:
            with Owned('measure-t05') as ledger:
                rec = t05_round.run(evidence, priv, hoh, m4, helper, ledger, say)
            # Keep the round's component identity unless the dispatcher has a verified
            # machine lock pair for a run that compares the reference (DC-S5B4-GATE).
            if gate:
                rec.update(mode='gate', gate=True, measure_exec_id=exec_id)
            collect.t05_record(evidence, rec, ledger.rows())
            if rec['status'] != 'PASS':
                failed.append('t05')
                say(f"t05: {rec['reason']} step={rec.get('step')}")
        if not setup_only and not failed:
            # TEST-015-03's paste RSS (M4-T07 S5b): a round of its own, after T05's host was proven stopped.
            with Owned('measure-paste') as ledger:
                rec = paste_round.run(evidence, priv, hoh, m4, helper, ledger, say)
            if gate:
                rec.update(mode='gate', gate=True, measure_exec_id=exec_id)
            collect.paste_record(evidence, rec, ledger.rows())
            if rec['status'] != 'PASS':
                failed.append('paste')
                say(f"paste: {rec['reason']} step={rec.get('step')}")
        return True

    def own_records():
        if priv is not None:
            collect.bound_json(evidence, evidence / 'm4/private.json', priv.records)
        if before is not None:
            collect.subrecord(evidence, 'units', units_record(before, real_state(exec_id)), [])
    if setup_only:
        try:
            whole = earlier()
        finally:
            own_records()
        return 0 if whole and not failed else 1
    # The guard owns the signals from here to its release: one is raised inside the earlier work or the round's session, and
    # else waits for every record of this phase (deadline.Guard; DC-T10S2C Amendment 7).
    block = tui_round.Round(evidence, say)
    block.gate = gate
    block.guard.own()
    try:
        whole, raised = block.guard.attempt(earlier, signals='each')
        if whole:
            block.run(failed, priv, hoh, m4, helper, Owned('measure-tui-block'))
    finally:
        try:
            own_records()
        finally:
            try:
                block.publish()         # the record of a phase that did not come to the round
            finally:
                block.guard.release()
    if raised is not None:
        raise raised
    return 0 if whole and not failed and not block.blocked else 1

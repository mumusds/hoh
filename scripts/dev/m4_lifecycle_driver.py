#!/usr/bin/env python3
"""The lifecycle experiment's phase command (ADR-042 decision 10; M4A-1502: delivery evidence, never gate evidence).

Started by scripts/dev/m4_lifecycle_experiment.py as `m4measure phase measure -- <this>` under the measurement wrapper
on a fixture lock pair. With the measure phase's own facilities (scripts/product/m4measure private.py and setup.py) it
starts the private manager in its outer scope and the common slice, and takes one path (service or scope) through the
product preparation chain with the release hoh (steps 1-13, no SQL seed): the load Run's Developer Attempt RUNNING,
its fixture agent holding a setsid descendant in the Attempt cgroup. Every object is registered with the guardian
(group release) before it can outlive this process. It writes `identities.json` and `ready`, then ends as told:
normal and forkexit exit 0, fail exits 1, every other mode waits to be ended. forkexit and setsid first leave one
unregistered child (setsid: in a session of its own) that only its cgroup contains.

Environment: M4_DRIVER_PATH, M4_DRIVER_MODE, M4_DRIVER_OUT, M4_ROOT_PARENT, M4_HOH, M4_MEASURE, M4_HELPER and the
wrapper's HOH_M4_EXEC_ID / HOH_M4_GUARDIAN.
"""
from __future__ import annotations
import json, os, signal, subprocess, sys, time
from pathlib import Path

PKG = Path(__file__).resolve().parents[2] / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
import private, setup  # noqa: E402
import owned  # noqa: E402
from deadline import Deadline  # noqa: E402
from proc import cgroup_of, identity, start_time  # noqa: E402

SHELL_S = 10      # the shell that starts the unregistered child and prints its pid
SETSID_S = 5      # the child leading its own session after setsid(2)


def unregistered_child(mode: str) -> dict | None:
    if mode not in ('forkexit', 'setsid'):
        return None
    line = ('setsid sleep 600 </dev/null >/dev/null 2>&1 & echo $!' if mode == 'setsid'
            else 'sleep 600 </dev/null >/dev/null 2>&1 & echo $!')
    pid = int(owned.run(['sh', '-c', line], capture_output=True, text=True, check=True, timeout=SHELL_S).stdout.strip())
    end = Deadline.after(SETSID_S)
    while True:  # `$!` is known before setsid(2) ran in the child: record it once it leads its own session
        rec = dict(identity(pid), pgid=os.getpgid(pid))
        if mode != 'setsid' or rec['pgid'] == pid or end.expired():
            return rec
        end.sleep(0.02)


def main() -> int:
    path, mode = os.environ['M4_DRIVER_PATH'], os.environ['M4_DRIVER_MODE']
    out = Path(os.environ['M4_DRIVER_OUT'])
    out.mkdir(parents=True, exist_ok=True)
    exec_id = os.environ['HOH_M4_EXEC_ID']
    priv = private.Private(Path(os.environ['M4_ROOT_PARENT']), exec_id)
    priv.start()
    priv.start_slice()
    # DC-R23c item 1: the path's one ledger; it holds the synchronous clients (each a child closed by its own call).
    # The host, the agent and the rest are the guardian's (decision 4), which this experiment proves.
    with owned.Owned(f'lifecycle-{path}') as ledger:
        chain = setup.Chain(priv, path, Path(os.environ['M4_HOH']), Path(os.environ['M4_MEASURE']),
                            Path(os.environ['M4_HELPER']), ledger=ledger)
        try:
            chain.prepare()
            approved = chain.prove()['approved']
            chain.load(approved)
            ident = chain.identity(1)
        except (setup.StepFailed, private.SetupError) as exc:
            (out / 'setup-failed.json').write_text(json.dumps({'error': str(exc), 'record': chain.record}, default=str))
            raise
    if not ledger.ended():
        (out / 'setup-failed.json').write_text(json.dumps({'error': 'CLIENT_STOP', 'rows': ledger.rows()}, default=str))
        raise private.SetupError('CLIENT_STOP', ledger.rows())
    developer = [s for s in chain.steps if s['step'] == 13][0]['facts']['developer']
    agent, descendant = developer['process'], developer['descendant']
    identities = {
        'path': path, 'mode': mode, 'exec_id': exec_id, 'unregistered_child': unregistered_child(mode),
        'outer_scope': {'name': priv.scope, 'cgroup': priv.cgroup},
        'private_manager': {'pid': priv.manager_pid, 'start': start_time(priv.manager_pid), 'root': str(priv.root)},
        'driver': {'pid': os.getpid(), 'start': start_time(os.getpid()), 'cgroup': cgroup_of(os.getpid())},
        'host_json': chain.info, 'host_unit': chain.host_unit(), 'host': ident['host'],
        'agent': {'pid': agent['pid'], 'start': agent['start_time'], 'cgroup': cgroup_of(agent['pid'])},
        'setsid_descendant': {'pid': descendant['pid'], 'start': descendant['start_time'],
                              'cgroup': cgroup_of(descendant['pid'])},
        'attempt_tracking_events': ident['attempts'], 'envelope': ident['envelope'], 'slice': priv.records['slice'],
        'affinity_reads': priv.records['affinity_reads']}
    (out / 'identities.json').write_text(json.dumps(identities, indent=2, default=str))
    (out / 'setup.json').write_text(json.dumps(chain.record, indent=1, default=str))
    (out / 'ready').write_text('')
    if mode in ('normal', 'forkexit'):
        return 0
    if mode == 'fail':
        print('the driver fails on purpose (lifecycle experiment)', file=sys.stderr)
        return 1

    def received(sig, _frame):
        # When the stop reached this process (rc_timeout's ending: run_check's SIGTERM to its command's group), then
        # the default action, so the driver ends as it did without the record.
        with open(out / 'signals.jsonl', 'a') as f:
            f.write(json.dumps({'signal': signal.Signals(sig).name, 'mono': time.monotonic()}) + '\n')
        signal.signal(sig, signal.SIG_DFL)
        os.kill(os.getpid(), sig)
    for s in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(s, received)
    while True:
        time.sleep(1)


if __name__ == '__main__':
    sys.exit(main())

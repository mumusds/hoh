"""The slow-client pair on a live host (M4-T10 S3-A R6; plan section 5; AC-064-01's nonblocking clause): record only.

`measure` is the one entry: a round of (host facts, Run, a callable that starts the load and names its Attempt). The host and
the Run are the caller's and stay as they are; it opens no Run, stops no host and closes no stream but its own. The client is
`m4_measure slow` (E/slow.rs) in the private manager's launcher, a child of the caller's ledger. The order of things:

1. the client reads A, opens the fast and the slow subscription and says so (streams.json);
2. `start()` starts the load and returns (its Attempt's id, `finish`);
3. the client pauses the slow stream, samples the kernel and says when every line came on the fast one (loaded.json);
4. `finish()` waits until the Attempt is settled and every command of the load has its outcome, and returns the load's own
   facts: {asked, seen, record, ledger}, tui_setup.CloneChain.ask_burst's and agent_of's;
5. the client reads H and E, drains both, replays, closes the three and ends;
6. its units are stopped and read back; that, who it was and its exit status are bound too (driver.json).

What it left is bound under m4/t10-slow/ before slow_judge judges it, and `record.json` has that decision. Every path that began
leaves a record; a pair that did not come to its end is NOT_RUN with its reason, never a decision on part of the files.
"""
from __future__ import annotations

import gzip
import hashlib
import json
import time
from pathlib import Path

import collect
import private
import proc
import setup
import slow_judge
from deadline import Deadline
from judge import result
from slow_judge import DESIGN, ROUND

STEP_S = 0.02
READY_S, STREAMS_S, LOADED_S, EXIT_S = 60, 60, 360, 240


def measure(p, ledger, evidence, end, *, host, run, start, steer=None, look=lambda: None, say=lambda _text: None) -> dict:
    """The pair's clause, recorded as m4/t10-slow/record.json. `p`: the execution's private manager; `end`: the caller's bound;
    `host`: {project, pid, start_time, exe: the measured m4_measure}; `start`: see above; `steer`: the command by which it asks for
    the load, if it does; `look`: what each wait takes a look at (deadline.Guard.look). What `start` or `finish` raises is
    raised again, once the client ended and the record says so."""
    said = dict(execution=p.exec_id, run=run, host=dict(pid=int(host['pid']), start_time=str(host['start_time'])),
                **({} if steer is None else dict(steer=steer)))
    d = p.root / ROUND
    d.mkdir()
    owner = ledger.child(ROUND)
    try:
        load, exited, client = _session(p, owner, end, d, host, said, start, look)
    except BaseException as exc:  # noqa: BLE001 -- raised again: the client ends and the record is written first
        owner.close()
        why = exc.reason if isinstance(exc, private.SetupError) else type(exc).__name__
        step = getattr(exc, 'step', None)
        say(f'{ROUND}: {why}: {step}')
        _record(evidence, said, {}, result('NOT_RUN', 'SLOW_ROUND', cause=why, step=step), [])
        raise
    over = [dict(kind=r['kind'], identity=str(r['identity']), ended=r['ended']) for r in owner.close()]
    files = {name: (d / name).read_bytes() for name in slow_judge.FILES if (d / name).exists()}
    made = {'load.json': load, 'driver.json': dict(exit=exited, client=client, resources=over)}
    return publish(evidence, {**files, **{name: json.dumps(value).encode() for name, value in made.items()}}, said)


def _session(p, owner, end, d, host, said, start, look) -> tuple:
    """The client's life around the load: (the load's facts, the client's exit status, who it was)."""
    argv = [host['exe'], 'slow', '--dir', d, '--project', host['project'], '--run', said['run'], '--host-pid', said['host']['pid'],
            '--host-start', said['host']['start_time'], '--exec', said['execution'], '--count', DESIGN['events'],
            '--rate', DESIGN['rate']]
    launch = p.launcher(ROUND, argv, cwd=host['project'], files=d, owner=owner)
    look()
    done = Path(launch['exit_file'])

    def told(name, seconds):
        """The client's file, or StepFailed: it ended without it, or not in time."""
        got = Deadline.after(seconds).earliest(end).wait(lambda: look() or (d / name).exists() or done.exists(), STEP_S)
        if not got.ok or not (d / name).exists():
            raise setup.StepFailed(name, _words(d))
        return json.loads((d / name).read_text())
    client = told('ready.json', READY_S)
    read = p.driver_readback(launch, int(client['pid']))['driver']
    if client != dict(pid=read['pid'], start_time=str(read['start_time'])):      # its number may be another process's by now
        raise private.SetupError('DRIVER_IDENTITY_UNREAD', dict(said=client, read=read))
    proc.write_json(d / 'release', {})
    told('streams.json', STREAMS_S)
    asked = time.monotonic_ns()
    attempt, finish = start()
    told('loaded.json', LOADED_S)
    facts = finish()
    proc.write_json(d / 'settled', {})
    exited = told('driver.exit', EXIT_S)
    return dict(facts, run=said['run'], attempt=attempt, asked_mono_ns=asked), exited, client


def _words(d) -> str:
    """Why the client did not go on, in its own words."""
    try:
        return str(json.loads((d / 'result.json').read_text())['error'])[:500]
    except (OSError, ValueError, KeyError):
        words = d / 'driver.stderr'
        return (words.read_text(errors='replace')[-500:] if words.exists() else '') or 'not seen in time'


def publish(evidence, files: dict, said: dict, design: dict = DESIGN) -> dict:
    """The files bound, then read back and judged: their digests are in the record before anything is made of them."""
    at = Path(evidence) / 'm4' / ROUND
    at.mkdir(parents=True, exist_ok=True)
    paths = []
    for name, raw in files.items():
        # A stream is some 90 MB of the load's filler: it is kept packed, and named by the digest of what was read.
        packed = name.endswith('.bin')
        paths.append(at / (f'{name}.gz' if packed else name))
        paths[-1].write_bytes(gzip.compress(raw, 1, mtime=0) if packed else raw)
    clause = slow_judge.clause(files, said, design)
    _record(evidence, said, files, clause, paths)
    return clause


def _record(evidence, said, files, clause, paths):
    raw = {name: dict(bytes=len(held), sha256=hashlib.sha256(held).hexdigest()) for name, held in files.items()}
    collect.subrecord(evidence, ROUND, dict(gate=False, mode='component', said=said, raw=raw, clause=clause), paths)

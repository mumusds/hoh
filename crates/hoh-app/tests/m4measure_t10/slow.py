# After m4measure_bound::BOUND. The slow-client pair (slow_round.measure) on a small prepared project: the real host, the round's
# own chain with a 5 MiB block before it, and the appender's one load of 10,000 lines of 8 KiB at 100 a second. The native roles are
# scripted. Component evidence, never a gate's.
import shutil
import time
import uuid

import owned
import private
import setup
import slow_judge
import slow_round
import t10_chain
import tui_event
import tui_setup
from deadline import Deadline

CLAUDE = Path(t10_chain.__file__).with_name('slow_claude.py')


class LoadChain(t10_chain.SmallChain):
    def _launcher(self, name, *args):
        super()._launcher(name, *([CLAUDE] if name == 'claude' else []), *args)


def load_of(chain):
    """`start` of slow_round.measure: the appender's one load."""
    def finish():
        ledger = chain.agent / 't10-load-1.json'
        chain.wait('ledger', "the load's ledger", ledger.exists)
        tui_setup.check('settled', chain.end_load()['state'] == 'SETTLED', 'the Attempt of the load did not settle')
        [asked] = [json.loads(line) for line in (chain.base / tui_event.PROCS).read_text().splitlines()]
        return dict(asked=asked['asked'], seen=asked['seen'], record=chain.record_of(1), ledger=json.loads(ledger.read_text()))

    def start():
        chain.ask_burst(1, dict(slow_judge.DESIGN))
        return chain.appender, finish
    return start


def component(root, hoh, exe):
    out, said = {}, []
    ev = evidence(root / 'events', exe)
    p = private.Private(root, uuid.uuid4().hex[:16], register=[].append)
    try:
        p.start()
        p.start_slice()
        project, run = t10_chain.seeded(p, hoh, exe, root)
        with owned.Owned('t10-slow-row') as ledger:
            chain = LoadChain(p, hoh, exe, root / 'no-helper', ledger=ledger, project=project, fixture_run=run,
                              end=Deadline.after(600), requirement='REQ-901')
            try:
                chain.prepare()
                chain.produce()
                chain.build()
                began, host = time.monotonic(), chain.host_identity()
                said_of = dict(execution=p.exec_id, run=chain.run_id,
                               host=dict(pid=int(host['pid']), start_time=str(host['start_time'])))
                out['clause'] = slow_round.measure(
                    p, ledger, ev, chain.end, host=dict(host, project=chain.project, exe=chain.m4_measure),
                    run=chain.run_id, start=load_of(chain), say=said.append)
                out['pair_s'] = round(time.monotonic() - began, 1)
            finally:
                chain.end = Deadline.after(90)
        began = time.monotonic()
        out['reread'] = slow_judge.read(ev, said_of) == out['clause']
        out['reread_s'] = round(time.monotonic() - began, 1)
        out['resources'] = [dict(kind=r['kind'], ended=r['ended']) for r in ledger.rows()]
    finally:
        at = ev / 'm4' / slow_judge.ROUND
        out['files'] = {f.name: f.stat().st_size for f in sorted(at.iterdir())} if at.exists() else {}
        if os.environ.get('HOH_M4T10_RECORD') and at.exists():
            shutil.copytree(at, Path(os.environ['HOH_M4T10_RECORD']) / slow_judge.ROUND, dirs_exist_ok=True)
        out['problems'], out['said'] = p.close()['problems'], said[:20]
        print(json.dumps(out, default=str))


try:
    component(*map(Path, sys.argv[2:5]))
except (setup.StepFailed, private.SetupError) as error:
    raise AssertionError(f'{getattr(error, "step", "")}: {error}'[:2000]) from None

# After m4measure_bound::BOUND. The eight detaches (S3-A R4) on a small prepared project, by the round's own code
# (tui_setup.CloneChain, tui_detach.Eight); argv after the executable: the bytes of the block, where to
# keep the runs. The native roles are scripted.
# Component evidence, never a gate's.
import shutil
import time
import uuid

import owned
import private
import setup
import t10_chain
import tui_detach
import tui_event
import tui_round
import tui_setup
from deadline import Deadline


def component(root, hoh, exe, size, keep):
    out, said = {}, []
    p = private.Private(root, uuid.uuid4().hex[:16], register=[].append)
    try:
        p.start()
        p.start_slice()
        project, run = t10_chain.seeded(p, hoh, exe, root)
        with owned.Owned('t10') as ledger:
            chain = t10_chain.SmallChain(p, hoh, exe, root / 'no-helper', ledger=ledger, project=project, fixture_run=run,
                                         end=Deadline.after(400), requirement='REQ-901', size=size)
            eight = tui_detach.Eight(chain, ledger)
            at = [time.monotonic()]

            def mark(step):
                at.append(time.monotonic())
                out.setdefault('seconds', {})[step] = round(at[-1] - at[-2], 3)
            try:
                chain.prepare()
                chain.produce()
                chain.start_host()
                chain.configure()
                mark('before')
                eight.hold()
                chain.start_run()
                mark('run')
                eight.attach()
                mark('attach')
                eight.leave()
                mark('leave')
                chain.block()
                mark('block')
                ev = evidence(root, exe)
                eight.bind(ev, said.append)
                chain.witness(ev, tui_round.EVENTS)
                mark('bind')
                out['verdict'] = tui_detach.verdict(ev, eight.files(), tui_event.read(ev, tui_round.EVENTS))
                mark('judge')
            finally:
                eight.close()
                chain.end = Deadline.after(90)
                out.update(failure=eight.failure, left=eight.left, turns=eight.turns, steps=eight.seconds, said=said[:20],
                           host=chain.host, driver_exit=eight.driver_exit, facts=chain.facts,
                           parts=[e['seq'] for e in chain.parts])
                if eight.d.exists():
                    shutil.copytree(eight.d, Path(keep) / 'detach', dirs_exist_ok=True, ignore=lambda _, names: [
                        n for n in names if n.endswith('.fifo')])
        out['resources'] = [dict(kind=r['kind'], ended=r['ended']) for r in ledger.rows()]
    finally:
        out['problems'] = p.close()['problems']
        print(json.dumps(out, default=str))


try:
    component(*map(Path, sys.argv[2:5]), int(sys.argv[5]), sys.argv[6])
except (setup.StepFailed, private.SetupError) as error:
    raise AssertionError(f'{getattr(error, "step", "")}: {error}'[:2000]) from None

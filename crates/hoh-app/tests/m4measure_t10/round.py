# After m4measure_bound::BOUND. The round's own session (tui_round._session) and its own record on a small prepared project: the
# eight detaches inside the block, then the main attach (argv after the executable: the bytes of the block, the inputs of a size,
# "fifth" to have the scope of the fifth of the eight in use already, so that this attach fails, "without" to make none of the
# eight, "keys" to have the slow client's pair after it all, which no other one has, else "all"). The native roles are scripted. Component evidence, never a gate's.
import hashlib
import shutil
import collect
from unittest import mock

import deadline
import lifecycle
import slow_judge
import owned
import private
import proc
import setup
import t10_chain
import tui_detach
import tui_path
import tui_round
import tui_setup
from deadline import Deadline


def alive(rows):
    return [r['pid'] for r in rows if tui_setup.gone(r) is not True]


def rss(pid):
    [line] = [x for x in Path(f'/proc/{pid}/status').read_bytes().splitlines() if x.startswith(b'VmRSS:')]
    return int(line.split()[1])


def component(root, hoh, exe, size, inputs, fault):
    out, said = {}, []
    tui_round.INPUTS = inputs
    ev = evidence(root, exe)
    p = private.Private(root, collect.begin(ev)['exec_id'], register=[].append)
    try:
        p.start()
        p.start_slice()
        project, run = t10_chain.seeded(p, hoh, exe, root)
        cgroup = p.records['slice']['ControlGroup']
        measured = cgroup, lifecycle.cgroup_id(cgroup)
        this = tui_round.Round(ev, said.append)
        this.started, this.marked = True, deadline.now()
        this.seen['children'] = dict(before=proc.all_children())
        kept, drive = [], tui_round.drive
        with owned.Owned('t10') as ledger:
            chain = t10_chain.SmallChain(p, hoh, exe, root / 'no-helper', ledger=ledger, project=project, fixture_run=run,
                                         end=Deadline.after(600), requirement='REQ-901', size=size)

            class Kept(tui_detach.Eight):
                def __init__(self, *a):
                    super().__init__(*a)
                    kept.append(self)

                def step(self, name, fn):
                    if fault != 'without':
                        super().step(name, fn)

            def main(*a, **kw):
                """The main attach, what there is of the eight just before it, and the names of the socket."""
                units = [private.tui_unit(p.exec_id, tui_detach.FIRST_UNIT + k) for k in range(tui_detach.SAMPLES)]
                out['before_main'] = dict(
                    alive=alive(kept[0].processes), units=[u for u in units if not p.unit_ended(u + '.scope')],
                    poller=[r['ended'] for r in kept[0].poller.rows()] if kept[0].poller else [],
                    socket=tui_setup.socket_names(project), of_host=kept[0].original, left=kept[0].left,
                    children=len(proc.all_children()), host_kib=rss(chain.host['pid']))
                return drive(*a, **kw)
            try:
                with mock.patch.object(tui_detach, 'Eight', Kept), mock.patch.object(tui_round, 'drive', main), \
                        mock.patch.object(tui_round, 'pair', tui_round.pair if fault == 'keys' else lambda *_a: None):
                    if fault == 'control':
                        chain.enable_keys = lambda: None
                    if fault == 'fifth':
                        unit = private.tui_unit(p.exec_id, tui_detach.FIRST_UNIT + 4)
                        ledger.popen(['systemd-run', '--user', '--scope', '--quiet', f'--unit={unit}', 'sleep', '300'], env=p.env())
                        Deadline.after(10).wait(lambda: not p.unit_ended(f'{unit}.scope'))
                    tui_round._session(this, chain, ledger)
            finally:
                chain.end = Deadline.after(90)
        Deadline.after(30).wait(lambda: tui_setup.slice_state(*measured) != 'populated')
        out['slice'] = tui_setup.slice_state(*measured)
        out['resources'] = [dict(kind=r['kind'], ended=r['ended']) for r in ledger.rows()]
        this.publish()
        at = ev / 'm4/tui-block'
        sub = json.loads((at / 'record.json').read_text())
        out.update(record=sub['record'], files={f['path'].rpartition('/')[2]: f['sha256'] for f in sub['files']}, said=said[:20])
        for name in (tui_detach.LOCKS, tui_detach.POLLER, tui_detach.SAID):
            path = at / name
            out.setdefault('published', {})[name] = hashlib.sha256(path.read_bytes()).hexdigest() if path.exists() else None
        out['detach'] = json.loads((at / tui_detach.SAID).read_text())
        model = tui_path.read_run(ev, tui_round.BOUND_RUN)
        out['main_attach_mono_ns'] = tui_path.attach_window(model).get('start_mono_ns')
        out['focus'] = [(s.via, s.name) for s in model.sights if s.view == 'focus']
        out['held'] = (chain.agent / 'review.hold').exists()
        out['setup_s'], out['cut'] = chain.facts.get('setup_s'), chain.facts.get('cut')
        out['bursts'] = this.seen['bursts']
        ticks = [json.loads(x) for x in this.files['rss-ticks.jsonl'].splitlines()]
        out['rss'] = dict(ticks=len(ticks), first=ticks[0], peak_kib=max(t['host']['vm_rss_kib'] for t in ticks))
        if os.environ.get('HOH_M4T10_RECORD'):
            keep = Path(os.environ['HOH_M4T10_RECORD'])
            shutil.copytree(at, keep / f'round-{fault}', dirs_exist_ok=True)
            if fault in ('keys', 'control'):
                shutil.copytree(ev / 'm4' / tui_round.EVENTS, keep / 'events')
            for path in (ev / 'm4' / slow_judge.ROUND).glob('*.json'):       # not the streams, some 90 MB each
                shutil.copy(path, keep / f'slow-{path.name}')
    finally:
        out['problems'] = p.close()['problems']
        print(json.dumps(out, default=str))
    if fault == 'keys':
        clauses, resources = out['record']['clauses'], [r['kind'] for r in out['resources']]
        assert clauses['start_identity']['status'] == 'PASS', clauses['start_identity']
        assert clauses['slow']['status'] == 'PASS' and clauses['slow']['fast']['count'] == 10_000, clauses['slow']
        assert resources.count('events') == 1 and out['cut']['seq'] < clauses['slow']['steer']['accepted'], out['cut']


try:
    component(*map(Path, sys.argv[2:5]), int(sys.argv[5]), int(sys.argv[6]), sys.argv[7])
except (setup.StepFailed, private.SetupError) as error:
    raise AssertionError(f'{getattr(error, "step", "")}: {error}'[:2000]) from None

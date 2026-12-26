"""TEST-015-03's release sub-case: the RSS of the measured TUI while an unfinished 64 MiB paste streams in (M4-T07 S5b;
AC-015-03 "release 未完成 paste RSS 增量合格"; ADR-042's budget row `粘贴 RSS 增量`).

One round after T05's, in a project of its own: the measured release `hoh` from the scope path's launcher, one draft Run
that waits for an answer (nothing of the Team runs meanwhile), `m4_measure paste` as the outer terminal in its literal
scope, `hoh attach` in its own (tui_path's readback), and rss_poll.py beside them. The driver's windows and screens and
the sampler's raw ticks go into the evidence; judge.paste_rss decides from them, here and again in the collector, which
takes no verdict of this record but a FAIL.

The order of the files: ready.json (driver) -> release -> tui.json (driver) -> tui-registered.json (the readback) ->
sampling.json (the sampler's first tick) -> paste.json (driver: everything observed) -> sampled.json (the sampler ended,
so every tick is of the live TUI) -> the driver hangs up and exits.
"""
from __future__ import annotations

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

import collect
from deadline import Deadline
import judge
import owned
import private
import proc
import setup
import tui_path

ROUND = 'paste-rss'
SUB, PATH = 'paste_rss', 'direct'
FILES = ('observed.json', 'sampler.json', 'ticks.jsonl')
SAMPLER = setup.PKG / 'rss_poll.py'
TUI_NUMBER = 15        # the TUI's scope name in this execution: T05's is 1
CLIENTS = 300          # client unit numbers: the service path 0+, the scope path 100+, T05 200+
PREPARED_S = 60.0      # the compatibility suite and the draft Run's question
SAMPLER_S = 5.0        # the sampler's first tick, and its end after SIGTERM
PASTE_S = 60.0         # sampling.json to paste.json (5 s in the component rounds): a hung paste ends its own round, not the phase
EXIT_S = 30.0          # the driver's exit after sampled.json: the hang-up and the TUI's end


class Project(setup.Chain):
    """The scope path's preparation in a directory of its own, as far as one Run that waits for the user."""

    def __init__(self, priv, hoh: Path, m4_measure: Path, *, helper: Path, ledger):
        super().__init__(priv, 'scope', hoh, m4_measure, helper, ledger=ledger)
        self.base = priv.root / ROUND
        self.project, self.agent = self.base / 'p', self.base / 'agent'
        self.bin, self.fwd = self.base / 'bin', self.base / 'fwd'
        self.record.update(path=ROUND, mode='component', gate=False)

    def p_client_number(self):
        return CLIENTS + self.clients

    def draft(self) -> str:
        self.prepare()
        (self.project / '.hoh/config.toml').write_text(
            'config_version="1.0"\n[project]\ndefault_mode="BUILD"\n'
            + ''.join(f'[team.{role}]\nagent="claude"\n' for role in setup.ROLES))
        run = self.cli('draft', 'm4 paste')['run_id']
        ready = Deadline.after(PREPARED_S).wait(lambda: self.matching('compat.suite_completed')
                                                and self.matching('question.asked', run)
                                                and self.snapshot(run)['state'] == 'BLOCKED')
        setup.check('draft', ready.ok, 'the draft Run does not wait for an answer')
        return run


def tick_times(path: Path) -> list[int]:
    """The times of the whole lines of the sampler's file, which it still writes."""
    return [json.loads(line)['t_mono_ns'] for line in path.read_bytes().split(b'\n')[:-1]]


def _drive(chain, d: Path, run: str, rec: dict, ledger) -> None:
    p = chain.p
    at = rec['stages']
    d.mkdir()
    unit = private.tui_unit(p.exec_id, TUI_NUMBER)
    argv = [chain.m4_measure, 'paste', '--dir', d, '--project', chain.project, '--run', run, '--hoh', chain.hoh,
            '--tui-unit', unit, '--slice', p.slice, *(['--no-expansion'] if p.no_expansion() else [])]
    scope = tui_path.scope_duty(p, ledger, unit)
    driver = ledger.child('paste-driver')
    owned.link(driver.place, scope)
    launch = p.launcher(ROUND, argv, chain.project, d, owner=driver)
    done = Path(launch['exit_file'])
    ready = tui_path.wait_json(d / 'ready.json', tui_path.READY_S, until=done.exists)
    read = p.driver_readback(launch, int(ready['driver']['pid']))
    setup.check('driver', read['driver']['start_time'] == str(ready['driver']['start_time']), 'driver identity')
    at['released'] = time.monotonic_ns()
    proc.write_json(d / 'release', {'released_mono_ns': time.monotonic_ns()})
    tui = tui_path.tui_readback(p, d, chain.hoh, until=done.exists)
    rec.update(tui={k: int(tui['tui'][k]) for k in ('pid', 'start_time')}, ctty=tui['checks'])
    at['tui_read'] = time.monotonic_ns()
    ticks, sampling = d / 'ticks.jsonl', d / 'sampling.json'
    with ledger.child('paste-sampler') as sampler:
        with open(d / 'sampler.stderr', 'wb') as stderr:
            sampler.popen([sys.executable, '-I', str(SAMPLER), str(chain.host['pid']), str(rec['tui']['pid']), str(ticks),
                           str(d / 'sampler.json'), str(sampling), str(os.getpid())], kind='sampler', stop_s=SAMPLER_S,
                          stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=stderr)
        setup.check('sampler', Deadline.after(SAMPLER_S).wait(sampling.exists, tui_path.STEP_S).ok, 'no first tick')
        observed = tui_path.wait_json(d / 'paste.json', PASTE_S, until=done.exists)
        # A tick after the settle window, before the sampler ends: the window's last interval is observed whole.
        past = Deadline.after(SAMPLER_S).wait(lambda: judge.after_settle(tick_times(ticks), observed), tui_path.STEP_S)
        setup.check('sampler', past.ok, 'no tick after the settle window')
    at['sampled'] = time.monotonic_ns()
    proc.write_json(d / 'sampled.json', {'rows': sampler.rows()})
    setup.check('driver', Deadline.after(EXIT_S).wait(done.exists, tui_path.STEP_S).ok, 'exit deadline')
    at['driver_ended'] = time.monotonic_ns()
    rec['driver_exit'] = int(done.read_text())
    rec['tui_exit'] = tui_path.read_json(d / 'ended.json')


def decide(directory: Path) -> dict:
    """The judgement from the evidence files alone (this round's and the collector's one evaluation)."""
    observed = json.loads((directory / 'observed.json').read_bytes())
    ticks = [json.loads(line) for line in (directory / 'ticks.jsonl').read_bytes().splitlines()]
    return judge.paste_rss(ticks, observed)


def run(evidence: Path, priv, hoh, exe, helper, ledger, say) -> dict:
    """The caller owns the ledger and publishes its final readback after close (collect.paste_record)."""
    stages = {'began': time.monotonic_ns()}
    chain = Project(priv, hoh, exe, helper=helper, ledger=ledger)
    chain.host_duty = ledger.register('host', ROUND, stop=chain.stop_host, ended=chain.host_ended)
    rec = dict(mode='component', gate=False, status='FAIL', reason=None, driver_exit=None, stages=stages)
    d = chain.base / 'driver'
    out = evidence / 'm4' / ROUND
    try:
        try:
            draft = chain.draft()
            stages['prepared'] = time.monotonic_ns()
            rec['host'] = {k: int(chain.host[k]) for k in ('pid', 'start_time')}
            with ledger.child('paste-pty') as active:
                _drive(chain, d, draft, rec, active)
            setup.check('stop', active.ended(), 'unproven driver, TUI or sampler end')
            setup.check('driver', rec['driver_exit'] == 0, 'nonzero driver exit')
        finally:
            # The Run is not cancelled first: nothing of it executes (it waits for the user), and the caller's ledger stops
            # the host's scope with everything in it. Its cancellation took 15 s here, the measured part 7 s.
            chain.close()
            out.mkdir(parents=True, exist_ok=True)
            for source, name in (('paste.json', 'observed.json'), ('sampler.json', 'sampler.json'),
                                 ('ticks.jsonl', 'ticks.jsonl')):
                if (d / source).exists():
                    shutil.copyfile(d / source, out / name)
        decision = decide(out)
        rec.update(status=decision['status'], reason=decision.get('reason'), decision=decision)
    except setup.StepFailed as exc:
        rec.update(reason='DRIVER_EXIT' if rec['driver_exit'] not in (None, 0) else 'PASTE_STEP_FAILED', step=exc.step)
    except private.SetupError as exc:
        rec.update(reason=exc.reason, step='setup')
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError, collect.CollectError) as exc:
        rec.update(reason='PASTE_INVALID', detail=type(exc).__name__)
    if rec['status'] != 'PASS' and rec.get('decision') is None:
        failed = tui_path.read_json(d / 'failed.json')
        say(f"paste: {rec['reason']}: driver: {(failed or {}).get('why')}")
    stages['judged'] = time.monotonic_ns()
    return rec


def validate(evidence: Path, subcase: dict, *, require_gate: bool = True) -> dict:
    """The record against this execution, then the raw files judged afresh. A FAIL stays the FAIL it is; a PASS is what
    judge.paste_rss says of the files now, never what the record says."""
    try:
        record, directory = subcase['record'], evidence / 'm4' / ROUND
        if record['gate'] is True:
            if record.get('measure_exec_id') != subcase['run']['exec_id']:
                raise collect.CollectError('paste measure identity')
        elif require_gate or 'measure_exec_id' in record:
            raise collect.CollectError('a paste component is not a gate observation')
        if record['status'] == 'FAIL' and record['reason']:
            return dict(status='FAIL', reason=record['reason'])
        if sorted(ref['path'] for ref in subcase['files']) != sorted(f'm4/{ROUND}/{name}' for name in FILES):
            raise collect.CollectError('incomplete paste artifacts')
        resources = record['resources']
        if (record['status'] != 'PASS' or record['reason'] is not None or type(record['driver_exit']) is not int
                or record['driver_exit'] != 0
                or not {'host', 'scope', 'unit', 'sampler'} <= {r['kind'] for r in resources}
                or not owned.all_ended(resources)
                or any(r['stop']['ok'] is not True for r in resources if r['kind'] == 'host')
                or record['ctty']['ctty_is_slave'] is not True or record['ctty']['exe'] is not True
                or any(ok is not True for ok in record['ctty'].values())):
            raise collect.CollectError('paste execution, exit or resources')
        sampler = json.loads((directory / 'sampler.json').read_bytes())
        observed = json.loads((directory / 'observed.json').read_bytes())
        if (sampler['ended_by'] != 'stop' or sampler['error_count'] != 0 or sampler['clock'] != observed['clock']
                or sampler['pids'] != {role: record[role]['pid'] for role in ('host', 'tui')}
                or observed['tui'] != record['tui']):
            raise collect.CollectError('paste sampler or TUI identity')
        return decide(directory)
    except (ValueError, OSError, KeyError, TypeError, AttributeError, IndexError) as exc:
        raise collect.CollectError('malformed paste record') from exc

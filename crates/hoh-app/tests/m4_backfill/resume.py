"""ADR-042 decision 3 `m4_backfill_resume_checkpoint` and its variants: backfill.subcase on a small fixture of the test's
own, under the test's private user manager (its environment is this process's), the installed hoh and its hoh-host@
unit restarting the host after the orchestrator's SIGKILL. Component; never a release measurement.

    resume.py <variant> <project> <unit> <record.json>

Variants: delayed_signal (the signal waits after the trigger line: the window between reading and signalling),
delayed_reread, rotation, first_attach_after_rotation.
"""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

REPO = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(REPO / 'scripts/product/m4measure'))
import backfill  # noqa: E402
import backfill_log  # noqa: E402
import owned  # noqa: E402

LIMIT = 1048576
SYSTEMCTL_S = 30   # one systemctl call to the test's user manager (a stop or a show); its result is checked after


class Client:
    def __init__(self, project, ledger):
        self.err = open(Path(project).parent / 'client.stderr', 'w+b')
        hoh = Path(os.environ['HOME']) / '.local/bin/hoh'
        # DC-R23c item 1: a duty of the clone ledger's child, so the clone stops it on every exit.
        self.p = ledger.popen([str(hoh), 'attach', 'r3-no-such-run', '--output', 'json'], cwd=project,
                              stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=self.err)

    def poll(self):
        return self.p.poll()

    def result(self):
        self.err.seek(0)
        return self.p.wait(), self.err.read().decode(errors='replace')


def systemctl(*args):
    r = owned.run(['systemctl', '--user', *args], capture_output=True, text=True, timeout=SYSTEMCTL_S)
    return {'exit': r.returncode, 'stdout': r.stdout, 'stderr': r.stderr}


def show(unit):
    out = systemctl('show', '-p', 'Id,MainPID,ControlGroup,InvocationID,ActiveState', unit)['stdout']
    return dict(line.split('=', 1) for line in out.splitlines() if '=' in line)


def prefill(log):
    """Fill host.log with '#' lines to less than one backfill line short of LIMIT (the rotation variants' own fixture;
    the release measurement never prefills). Returns its length: where the line that crosses the rotation starts."""
    size = log.stat().st_size if log.exists() else 0
    left = LIMIT - size - 40
    assert left > 0, (size, LIMIT)
    with log.open('ab') as f:
        while left > 0:
            n = min(left, 4096)
            f.write(b'#' * (n - 1) + b'\n')
            left -= n
    assert LIMIT - 64 < log.stat().st_size < LIMIT, log.stat().st_size
    return log.stat().st_size


def rotation_checks(variant, rec, forced, limit=LIMIT):
    """The rotation variants' checks of a subcase record (pure data). `forced`: (segment order, offset in it) where
    each prefill ended."""
    checks = {}
    segs = rec['log']['segments']
    begins = [o['begin'] for o in rec['offsets'].values()]
    checks['every_identity_one_begin'] = len(begins) == 2 and all(b is not None for b in begins)
    checks['rotated_segments_full'] = all(s['bytes'] == limit for s in segs[:-1])
    checks['no_torn_lines'] = rec['torn'] == []
    bounds, base = [], 0
    for s in segs:
        bounds.append((base, base + s['bytes']))
        base += s['bytes']
    crossing = [b for b in begins if b is not None and any(lo < b < hi and b + 100 > hi for lo, hi in bounds)]
    if variant == 'rotation':
        checks['two_begins_cross_segments'] = len(crossing) == 2
        checks['held_segment_deleted_and_read'] = any(s['deleted_while_held'] for s in segs)
    else:
        checks['first_attach_two_segments'] = [a['name'] for a in rec['log']['attach']] == ['host.log.1', 'host.log']
        checks['killed_begin_crosses'] = len(crossing) >= 1
    return checks


def main(variant, project, unit, out):
    project = Path(project)
    hoh = project / '.hoh'
    launch = backfill.Launch(client=lambda ledger: Client(project, ledger), unit=lambda pid: show(unit),
                             stop=lambda: systemctl('stop', unit))
    hooks = backfill.Hooks()
    forced = []   # (segment order, offset in it) where each prefill ended: the next host's begin crosses there
    if variant == 'delayed_signal':
        hooks.signal_delay_s = 0.5
    elif variant == 'delayed_reread':
        hooks.reread_after_restart_progress = True
    elif variant in ('rotation', 'first_attach_after_rotation'):
        forced.append((0, prefill(hoh / 'host.log')))
        if variant == 'rotation':
            def before_restart():
                # The drop-in's RestartSec leaves the time; no host may run while the test writes.
                assert show(unit).get('MainPID') == '0', show(unit)
                forced.append((1, prefill(hoh / 'host.log')))
            hooks.before_restart = before_restart
        else:
            seen = {}
            def crossed():
                one, now = hoh / 'host.log.1', hoh / 'host.log'
                if not one.exists() or one.stat().st_size != LIMIT or not now.exists():
                    return False
                head, tail = one.read_bytes(), now.read_bytes()
                cut = head.rfind(b'\n') + 1
                end = tail.find(b'\n')
                if cut == len(head) or end < 0:
                    return False
                line = head[cut:] + tail[:end]
                if backfill_log.GRAMMAR.fullmatch(line) and line.startswith(b'ui.backfill.begin '):
                    seen['line'] = line.decode()
                    return True
                return False
            hooks.attach_when = crossed
    else:
        raise SystemExit(f'unknown variant {variant}')
    rec = backfill.subcase('backfill-kill', project, launch, kill_it=True, out=out, hooks=hooks)
    checks = {'status_pass': rec['status'] == 'PASS'}
    cp = rec.get('checkpoint', {})
    checks['resumed_from_the_checkpoint'] = cp.get('g_r') == cp.get('g_kill') and cp.get('T_r', -1) >= cp.get('P_last', 0) > 0
    if variant == 'delayed_signal':
        checks['committed_between_read_and_signal'] = cp.get('T_r', -1) > rec.get('P_seen', 1 << 62)
    if variant == 'delayed_reread':
        checks['the_race_happened'] = rec.get('last_progress_is_restarted') is True
        checks['P_last_equals_the_immediate_reread'] = cp.get('P_last') == rec.get('P_last_immediate')
    if variant in ('rotation', 'first_attach_after_rotation'):
        checks.update(rotation_checks(variant, rec, forced))
    print(json.dumps({'variant': variant, 'checks': checks, 'checkpoint': cp, 'P_seen': rec.get('P_seen'),
                      'first_ready_s': rec.get('first_ready_s'), 'kill_ready_s': rec.get('kill_ready_s'),
                      'kill_reconcile_s': rec.get('kill_reconcile_s'), 'failures': rec['failures']}, default=str))
    assert all(checks.values()), checks


if __name__ == '__main__':
    main(*sys.argv[1:5])

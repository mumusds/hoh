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


# The shortest line the grammar accepts as a begin: a begin record that starts less than this before a segment's end
# crosses it.
MIN_BEGIN = len('ui.backfill.begin host_pid=0 host_start_time=0 boot_id=0 generation=0 indexed_through=0 '
                'target_watermark=0 index_ready=true')


def rotation_checks(variant, rec, forced, limit=LIMIT):
    """The rotation variants' checks of a subcase record (pure data). `forced`: (segment order, offset in it) where
    each prefill ended: the next host's begin starts there and crosses that segment's end.

    Torn lines (FLAKE-22): a SIGKILL may leave the killed host's last line unterminated -- a diagnostic whose text and
    newline are two write(2) calls (`writeln!(stderr(), ..)`, the case observed in first_attach_after_rotation), or a
    write cut at a page of host.log; ADR-042 accepts that one torn fragment at the kill boundary, and so do these
    variants, by attribute()'s own kill boundary. What they prove beyond attribute() is that no rotation tears a line:
    no torn fragment reaches a segment boundary (their kill boundary is never at one: each forced rotation falls in a
    host's begin, and the killed host writes far less than a segment between its begin and the kill), and each begin
    that crosses a forced rotation is a record."""
    checks = {}
    segs = rec['log']['segments']
    # Identity start order: a saved record.json has its `offsets` keys sorted (FLAKE22-R-101).
    if 'identities' in rec:
        begins = [rec['offsets'].get(f"{i['pid']}/{i['start_time']}", {}).get('begin') for i in rec['identities']]
    else:
        begins = [o['begin'] for o in rec['offsets'].values()]
    checks['every_identity_one_begin'] = len(begins) == 2 and all(b is not None for b in begins)
    checks['rotated_segments_full'] = all(s['bytes'] == limit for s in segs[:-1])
    bounds, base = [], 0
    for s in segs:
        bounds.append((base, base + s['bytes']))
        base += s['bytes']
    torn = rec['torn']
    checks['no_torn_at_a_segment_boundary'] = not any(t['offset'] <= hi <= t['offset'] + t['bytes']
                                                      for t in torn for _, hi in bounds[:-1])
    checks['torn_only_at_the_kill_boundary'] = len(torn) <= 1 and \
        None not in backfill_log.place_torn(torn, rec['kill_boundaries'])
    checks['crossing_begins_are_records'] = len(forced) == (2 if variant == 'rotation' else 1) <= len(begins) and all(
        0 <= k < len(bounds) - 1 and begins[j] is not None
        and bounds[k][0] + at <= begins[j] < bounds[k][1] < begins[j] + MIN_BEGIN
        for j, (k, at) in enumerate(forced))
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

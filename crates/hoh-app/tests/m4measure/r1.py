"""ADR-042 R1 executable component fixtures. Rust tests run these against the production Python components.

Only fixture locks and owned transient units; no real measurement, no agent or large database. All subprocesses and
units are waited/stopped on failure too. The work directory belongs to the invoking Rust TempDir.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import time

PKG = Path(__file__).resolve().parents[4] / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
import admission, collect, derive, locks, proc, reference  # noqa: E402
CLI = [sys.executable, str(PKG)]


def run(*args, **kwargs):
    p = subprocess.run([*CLI, *args], capture_output=True, text=True, timeout=45, **kwargs)
    print(json.dumps({'argv': args, 'exit': p.returncode, 'stdout': p.stdout, 'stderr': p.stderr}))
    return p


def collector(root):
    env = dict(os.environ, HOH_M4_EXEC_ID='r1-early')
    ev = root / 'evidence'
    ev.mkdir()
    p = run('collect', '--evidence', str(ev), env=env)
    assert p.returncode == 0, p.stderr
    assert (ev / 'm4-samples.jsonl').is_file(), 'early failure must create empty samples'
    assert (ev / 'm4-samples.jsonl').read_bytes() == b''
    assert json.loads((ev / 'm4-environment.json').read_text())['match'] == 'not_compared'
    assert all(s['reason'] == 'not_executed' for s in json.loads((ev / 'm4-measurements.json').read_text())['samples'])


def mismatch(root):
    hard = {k: 1 for k in reference.HARD_KEYS}
    ref = {'hard_match': dict(hard, cpu_model=None), 'old_schema_producer': reference.pin_values(),
           'fixture': 'a'*64, 'fixture_root': str(root/'fixture'), 'phase_limits': {'fixture_verify': 600}}
    assert reference.compare(ref, hard)['reason'] == 'REFERENCE_INCOMPLETE'
    ref['hard_match']['cpu_model'] = 2
    compared = reference.compare(ref, hard)
    assert compared['match'] == 'mismatch' and compared['exit'] == 78
    ev = root / 'evidence'
    ev.mkdir()
    os.environ['HOH_M4_EXEC_ID'] = 'r1-mismatch'
    collect.begin(ev)
    for name, record in [('reference', compared), ('teardown', {'ok': True, 'objects': []}),
                         ('admission', {'ok': True, 'verdict': {'status': 'OK'}})]:
        collect.subrecord(ev, name, dict(record, gate=False, mode='component'), [])
    debug = [dict(schema_version='1.0', test_id=t, name=n, status='PASS')
             for t, q in derive.REQUIRED.items() for n in q['debug']]
    path = ev / 'test-results.jsonl'
    path.write_text(''.join(json.dumps(r)+'\n' for r in debug))
    p = run('derive', '--evidence', str(ev), env=dict(os.environ, HOH_M4_LOCKS='component-presence-only'))
    assert p.returncode == 78 and 'REFERENCE_ENV_MISMATCH' in p.stderr, p.stderr
    rows = [json.loads(l) for l in path.read_text().splitlines()]
    assert set(r['test_id'] for r in rows) == set(derive.REQUIRED)
    assert all(r['status'] == 'SKIPPED' for r in rows)
    failed = dict(debug[0], status='FAIL')
    merged, code = admission.merge([failed], list(derive.REQUIRED), verdict={'status': 'MISMATCH'})
    assert code == 1 and merged[0] == failed
    return rows


def mismatch_t05(root):
    """AC-012-01: another environment is no result of the eight kinds. Each row of TEST-012-01, the debug tests that
    passed and the eight release rows, is SKIPPED with the reason and what differs, never PASS and never left out."""
    rows = [r for r in mismatch(root) if r['test_id'] == 'TEST-012-01']
    kinds = ('message', 'task', 'tool', 'diff', 'test', 'evidence', 'decision', 'handoff')
    names = [r['name'] for r in rows]
    release = [f'm4_measure::test_012_01_blocks_{kind}[t05-blocks]' for kind in kinds]
    assert sorted(n for n in names if n.startswith('m4_measure::')) == sorted(release), names
    debug = [r for r in rows if not r['name'].startswith('m4_measure::')]
    assert 'test_012_01_env_mismatch_skipped_78' in names and len(debug) == 5, names
    for row in rows:
        detail = json.loads(row['detail'])
        assert row['status'] == 'SKIPPED', row
        assert detail['reason'] == 'REFERENCE_ENV_MISMATCH' and detail['mismatch_count'] == 1, row
        assert detail['keys'] == ['cpu_model'], row
    assert all(json.loads(r['detail'])['was'] == 'PASS' for r in debug), debug


def phase_inner(root):
    limits = json.dumps({p: 1 for p in ('debug_integration','release_build','fixture_verify','backfill','measure')})
    first = run('phase', 'release_build', '--dry-run-limits', limits, '--', 'sleep', '20')
    assert first.returncode == 1 and 'PHASE_TIMEOUT' in first.stderr
    second = run('phase', 'fixture_verify', '--dry-run-limits', limits, '--', 'touch', str(root/'wrong-start'))
    assert second.returncode == 1
    assert not (root/'wrong-start').exists()
    # Dispatchers record why later work was not started; this tests that record separately from refusal.
    p = run('phase', 'measure', '--not-executed', 'PHASE_TIMEOUT_EARLIER', '--cause-phase', 'release_build')
    assert p.returncode == 0, p.stderr
    rec = json.loads((Path(os.environ['HOH_M4_OUT'])/'m4/phases/measure.json').read_text())
    assert rec['reason'] == 'PHASE_TIMEOUT_EARLIER' and rec['status'] == 'not_executed'


def teardown_inner(root):
    unit = 'hoh-m4-r1-' + os.environ['HOH_M4_EXEC_ID'] + '.service'
    env = dict(os.environ)
    def ctl(*args):
        return subprocess.run(['systemctl','--user',*args],capture_output=True,text=True,timeout=15)
    # ADR-042 decision 4b: the enclosing measurements' mark (not this nested one's: the test registers the unit in its
    # release group itself), so an outer guardian registers the service and its cleanup ends it.
    outer = [x for x in os.environ.get('HOH_M4_ORIGIN', '').split() if x != os.environ['HOH_M4_EXEC_ID']]
    mark = ['--setenv=HOH_M4_ORIGIN=' + ' '.join(outer)] if outer else []
    started = subprocess.run(['systemd-run','--user','--quiet','--collect','--unit='+unit,*mark,
        '-p','TimeoutStopSec=8','-p','ExecStop=/bin/sleep 3','--','sleep','60'],capture_output=True,text=True,timeout=15)
    assert started.returncode == 0, started.stderr
    try:
        p = run('register',json.dumps({'kind':'unit','name':unit,'runtime_dir':env['XDG_RUNTIME_DIR'],'group':'release'}))
        assert p.returncode == 0, p.stderr
        pid = int(ctl('show',unit,'-p','MainPID','--value').stdout.strip())
        start = proc.start_time(pid)
        # No phase is active; an empty group is also legal. The work scope must survive group teardown.
        p = run('teardown','--group','release')
        assert p.returncode == 0, p.stderr
        proof = json.loads(p.stdout)
        assert proof['ok'] and proof['elapsed_s'] >= 3
        assert not proc.alive_as(pid,start), 'registered release unit still alive'
        assert Path('/proc/self/stat').exists()
        p = run('verdict','--final')
        assert p.returncode in (0,78), p.stderr
        verdict = json.loads(p.stdout)
        assert 'observation_gap' not in verdict['verdict']['classes'], verdict
        end = verdict['window_end_mono']
        state = Path(os.environ['HOH_M4_OUT'])/'guardian'
        windows = [json.loads(l) for l in (state/'noise-samples.jsonl').read_text().splitlines()]
        inside = [w['mono'] for w in windows if proof['teardown_started_mono'] <= w['mono'] <= end]
        assert len(inside) >= 2, inside
        marks = [w['mono'] for w in windows if w['mono'] <= end] + [end]
        assert all(b-a <= admission.MAX_GAP for a,b in zip(marks,marks[1:])), marks
        # Window freeze means post-window activity cannot change the verdict.
        time.sleep(3)
        again = run('verdict')
        assert json.loads(again.stdout)['verdict'] == verdict['verdict']
        (root/'work-survived').write_text(str(os.getpid()))
    finally:
        ctl('stop',unit)


def wrapped(root, mode):
    lockdir = root/'locks'
    locks.fixture_init(locks.LockSet.fixture(lockdir))
    out = root/'wrapper'
    argv = ['exclusive','--fixture-locks',str(lockdir),'--out',str(out),'--wait-cap','2',
            '--work-s','6','--cleanup-s','24','--scope-max-s','35','--',sys.executable,str(Path(__file__).resolve()),mode,str(root)]
    # The teardown test deliberately continues past work_mono under its acknowledged segment deadline.
    p = run(*argv)
    assert p.returncode == 1 if mode == 'phase-inner' else p.returncode in (0,78), p.stderr + p.stdout
    rec = json.loads((out/'wrapper.json').read_text())
    assert rec['proof_ok'] and rec['released'], rec
    if mode == 'teardown-inner':
        assert (root/'work-survived').exists()
        assert rec.get('teardown_ack'), rec
    ls = locks.LockSet.fixture(lockdir)
    hold = locks.acquire_exclusive(ls,cap=1)
    hold.close()


if __name__ == '__main__':
    mode, root = sys.argv[1], Path(sys.argv[2])
    {'collector':collector,'mismatch':mismatch,'mismatch-t05':mismatch_t05,'phase-inner':phase_inner,'teardown-inner':teardown_inner,
     'phase':lambda r:wrapped(r,'phase-inner'),'teardown':lambda r:wrapped(r,'teardown-inner')}[mode](root)

"""ADR-042 R2 executable component fixtures: the production private manager, slice and barrier client (private.py).

Only units of a private manager the fixture starts in its own outer scope of the real user manager, under the invoking
Rust TempDir; no guardian, no lock, no agent. Registrations go to a list (the guardian is not part of these cases).
Every unit, scope and root is stopped and removed on failure too (Private.close). Labelled component.
"""
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import time

PKG = Path(__file__).resolve().parents[4] / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
import locks, owned, private, reference  # noqa: E402
from proc import alive_as, start_time  # noqa: E402


def say(record):
    print(json.dumps(record, ensure_ascii=False, default=str), flush=True)


def client_identity(root):
    """m4_client_identity_read_before_release: the client is `true`, which exits at once once released; the observer
    reads the unit only 2 s after the release and still reads the identity the barrier recorded, ExecMainStatus=0."""
    registered = []
    p = private.Private(root, 'r2c' + secrets.token_hex(3), register=registered.append)
    try:
        p.start()
        envelope = p.start_slice()
        say({'envelope': envelope})
        assert p.manager_affinity() == '0-3', p.manager_affinity()
        rec = p.client(1, ['true'], cwd=root, ledger=owned.Owned('r2-client'), observe_delay=2.0)
        say({'client': rec})
        barrier, after = rec['barrier'], rec['after']
        assert barrier['MainPID'] > 0 and barrier['start_time'], barrier
        assert after['ExecMainPID'] == barrier['MainPID'], (after, barrier)
        assert after['ExecMainStatus'] == 0 and rec['exit_code'] == 0, rec
        assert after['observed_after_release_s'] >= 2.0, after
        assert barrier['cgroup'] == barrier['ControlGroup'], barrier
        assert barrier['ControlGroup'].startswith(envelope['ControlGroup'].rstrip('/') + '/'), (barrier, envelope)
        assert private.cpu_list(barrier['Cpus_allowed_list']) <= private.CPU_SET, barrier
        assert rec['stopped']['LoadState'] == 'not-found', rec['stopped']
        assert not Path(rec['gate']).exists(), 'the FIFO outlived its unit'
        assert not alive_as(barrier['MainPID'], barrier['start_time']), 'the client outlived its unit'
        # The unit was registered for the release group while it was loaded, before the release.
        units = [r for r in registered if r.get('kind') == 'unit' and r['name'] == rec['unit']]
        assert units and units[0]['group'] == 'release' and units[0]['role'] == 'client', registered
        assert rec['registered_mono'] < rec['released_mono'], rec
    finally:
        closed = p.close()
        say({'closed': closed})
    assert closed['ok'], closed
    assert not p.root.exists()


def m4(*args, env=None, timeout=3000):
    p = subprocess.run([sys.executable, str(PKG), *args], capture_output=True, text=True, timeout=timeout, env=env)
    say({'argv': args, 'exit': p.returncode, 'stdout': p.stdout[-20000:], 'stderr': p.stderr[-20000:]})
    return p


SETUP_LIMITS = {'debug_integration': 1, 'release_build': 1500, 'fixture_verify': 1, 'backfill': 1, 'measure': 900}


def setup_inner(root):
    """Inside the fixture-lock wrapper: the production release_build (candidate and helper), then the measure phase's
    preparation chain of both paths (steps 1-13, no load), then decision 4: group teardown and the final verdict."""
    ev = root / 'evidence'
    env = dict(os.environ, HOH_EVIDENCE_DIR=str(ev))
    environment = root / 'environment.json'
    limits = json.dumps(SETUP_LIMITS)
    build = m4('phase', 'release_build', '--environment', str(environment), '--dry-run-limits', limits, '--',
               sys.executable, str(PKG), 'release', 'release_build', '--environment', str(environment), env=env)
    assert build.returncode == 0, build.stderr[-4000:]
    measure = m4('phase', 'measure', '--environment', str(environment), '--dry-run-limits', limits, '--',
                 sys.executable, str(PKG), 'release', 'measure', '--setup-only', '--environment', str(environment), env=env)
    teardown = m4('teardown', '--group', 'release', env=env)
    verdict = m4('verdict', '--final', env=env)
    records = {}
    for path in ('service', 'scope'):
        rec = json.loads((ev / f'm4/setup/{path}.json').read_text())
        records[path] = rec
        say({'path': path, 'status': rec['status'], 'reason': rec.get('reason'), 'step': rec.get('step'),
             'steps': [s['step'] for s in rec['steps']], 'detail': str(rec.get('detail'))[:3000]})
    (root / 'records.json').write_text(json.dumps({'measure_exit': measure.returncode, 'teardown_exit': teardown.returncode,
                                                  'verdict_exit': verdict.returncode, 'setup': records}, default=str))
    assert measure.returncode == 0, measure.stderr[-6000:]
    for path, rec in records.items():
        assert rec['status'] == 'PASS', (path, rec.get('reason'), rec.get('step'), rec.get('detail'))
        # Decision 1 table: 12 before 11 is the causal order (the review completes before RUNNING).
        assert [s['step'] for s in rec['steps']] == [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 11, 13], rec['steps']
        identity = json.loads((ev / f'm4/identity/{path}-1.json').read_text())
        assert not identity['problems'] and identity['unit_main_pid_is_host'], identity['problems']
        assert identity['attempts'] and all(a['under_host'] for a in identity['attempts']), identity['attempts']
        assert all(private.cpu_list(r['Cpus_allowed_list']) <= private.CPU_SET for r in identity['envelope']['pids'])
        assert rec['approval']['host_before'] == rec['approval']['host_after'], rec['approval']
        assert all(c['stopped']['LoadState'] == 'not-found' for c in rec['clients']), rec['clients']
    service, scope = records['service'], records['scope']
    assert service['host']['unit'].startswith('hoh-host@') and service['host']['host_json'].get('process_tracking') != 'proc'
    assert scope['host']['unit'].startswith('hoh-m4-host-') and scope['host']['unit'].endswith('.scope'), scope['host']
    forwarded = [json.loads(l) for l in (Path(scope['forwarder']['log'])).read_text().splitlines()] \
        if Path(scope['forwarder']['log']).exists() else []
    priv = json.loads((ev / 'm4/private.json').read_text())
    reads = priv['affinity_reads']
    assert reads and all(r['Cpus_allowed_list'] == '0-3' for r in reads), reads
    assert any(r['when'].startswith('daemon-reload') for r in reads), reads
    assert teardown.returncode == 0, teardown.stderr[-4000:]
    proof = json.loads(teardown.stdout)
    assert proof['ok'], proof.get('problems')
    assert verdict.returncode in (0, 78), verdict.stderr
    say({'forwarded_host_starts': [f for f in forwarded if f['host_start']], 'affinity_reads': reads})


def release_reference(root):
    """The m4_reference of the release-form cases: release.run refuses any phase whose reference lacks a field a phase
    reads (CR-042, C5-FIX3 C5-REF-OSP: reference.fixture_missing); these cases verify no fixture."""
    return {'fixture': '0' * 64, 'fixture_root': str(root / 'no-fixture'), 'phase_limits': {'fixture_verify': 600},
            'old_schema_producer': reference.pin_values()}


def setup_release_paths(root):
    """m4_setup_release_paths: under the measurement wrapper on a fixture lock pair (never the machine locks)."""
    lockdir = root / 'locks'
    locks.fixture_init(locks.LockSet.fixture(lockdir))
    environment = root / 'environment.json'
    environment.write_text(json.dumps({'m4_reference': release_reference(root)}))
    out = root / 'wrapper'
    p = m4('exclusive', '--fixture-locks', str(lockdir), '--out', str(out), '--wait-cap', '5', '--',
           sys.executable, str(Path(__file__).resolve()), 'setup-inner', str(root), timeout=3300)
    rec = json.loads((out / 'wrapper.json').read_text())
    say({'wrapper': {k: rec.get(k) for k in ('exit', 'proof_ok', 'released', 'reason')}})
    assert p.returncode in (0, 78), p.stderr[-6000:]
    assert rec['proof_ok'] and rec['released'], rec


MEASURE_LIMITS = dict(SETUP_LIMITS, release_build=1000, measure=1900)  # sum <= the 3000 s work budget


def measure_inner(root):
    """Inside the fixture-lock wrapper: the production release_build, then the measure phase with the load on both
    paths (decision 2), group teardown, the final verdict, derive and collect. The rows' statuses are the
    measurement's outcome on this machine and are recorded, not asserted (component evidence, never a measurement:
    the dry-run limits make the admission NON_MEASUREMENT)."""
    ev = root / 'evidence'
    env = dict(os.environ, HOH_EVIDENCE_DIR=str(ev))
    environment = root / 'environment.json'
    limits = json.dumps(MEASURE_LIMITS)
    build = m4('phase', 'release_build', '--environment', str(environment), '--dry-run-limits', limits, '--',
               sys.executable, str(PKG), 'release', 'release_build', '--environment', str(environment), env=env)
    assert build.returncode == 0, build.stderr[-4000:]
    measure = m4('phase', 'measure', '--environment', str(environment), '--dry-run-limits', limits, '--',
                 sys.executable, str(PKG), 'release', 'measure', '--environment', str(environment), env=env)
    teardown = m4('teardown', '--group', 'release', env=env)
    verdict = m4('verdict', '--final', env=env)
    derived = m4('derive', '--evidence', str(ev), env=env)
    collected = m4('collect', '--evidence', str(ev), env=env)
    rows = [json.loads(l) for l in (ev / 'test-results.jsonl').read_text().splitlines()]
    release = {r['name']: [r['status'], r.get('detail')] for r in rows if '_sse_' in r['name']}
    setup = {path: json.loads((ev / f'm4/setup/{path}.json').read_text()) for path in ('service', 'scope')}
    sse = {path: json.loads((ev / f'm4/sse/{path}.json').read_text()) for path in ('service', 'scope')}
    builds = json.loads((ev / 'm4/builds.json').read_text())['builds']['candidate']
    say({'exits': {'measure': measure.returncode, 'teardown': teardown.returncode, 'verdict': verdict.returncode,
                   'derive': derived.returncode, 'collect': collected.returncode},
         'release_rows': release, 'evidence': str(ev),
         'setup': {p: [r['status'], r.get('reason'), r.get('step'), [s['step'] for s in r['steps']]] for p, r in setup.items()},
         'drivers': {p: r['driver_exit'] for p, r in sse.items()}})
    (root / 'records.json').write_text(json.dumps({'release_rows': release, 'measure_exit': measure.returncode},
                                                  default=str))
    # D-R2-1: the measured hoh is the delivered-binary build (release-exe.sh's cargo arguments), unchanged by the example's.
    assert builds['binaries']['hoh']['plain_build_sha256'] == builds['binaries']['hoh']['sha256'], builds
    for path, rec in setup.items():
        assert rec['status'] == 'PASS', (path, rec.get('reason'), rec.get('step'), str(rec.get('detail'))[:3000])
        assert [s['step'] for s in rec['steps']] == [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 11, 13], rec['steps']
        assert rec['driver']['result'], rec['driver']
    assert setup['service']['host_stopped']['host_ended'], setup['service'].get('host_stopped')
    for path, rec in sse.items():
        assert rec['auth'] == {'valid': 200, 'missing': 403, 'wrong': 403, 'host': 403}, rec['auth']
        assert sorted(r['subscenario'] for r in rec['rows']) == ['sse_conflict', 'sse_fast', 'sse_reconnect', 'sse_slow']
    # One derived row per required subscenario and path, whatever its status on this machine.
    assert sorted(release) == sorted(f'm4_measure::test_064_05_{s}[{p}]' for s in
                                     ('sse_fast', 'sse_slow', 'sse_reconnect', 'sse_conflict')
                                     for p in ('service', 'scope')), release
    assert json.loads(teardown.stdout)['ok'], teardown.stdout[-2000:]
    assert collected.returncode == 0, collected.stderr[-4000:]
    assert (ev / 'm4/units/record.json').is_file()


def measure_release_paths(root):
    """m4_measure_release_paths: under the measurement wrapper on a fixture lock pair (never the machine locks)."""
    lockdir = root / 'locks'
    locks.fixture_init(locks.LockSet.fixture(lockdir))
    environment = root / 'environment.json'
    environment.write_text(json.dumps({'m4_reference': release_reference(root)}))
    out = root / 'wrapper'
    p = m4('exclusive', '--fixture-locks', str(lockdir), '--out', str(out), '--wait-cap', '5', '--',
           sys.executable, str(Path(__file__).resolve()), 'measure-inner', str(root), timeout=3500)
    rec = json.loads((out / 'wrapper.json').read_text())
    say({'wrapper': {k: rec.get(k) for k in ('exit', 'proof_ok', 'released', 'reason')}})
    assert p.returncode in (0, 78), p.stderr[-6000:]
    assert rec['proof_ok'] and rec['released'], rec
    keep = os.environ.get('HOH_M4_R2_KEEP')
    if keep:  # the developer's self-test record of the evidence directory (never under the repository's tracked tree)
        import shutil
        shutil.copytree(root / 'evidence', Path(keep) / 'evidence')


if __name__ == '__main__':
    mode, where = sys.argv[1], Path(sys.argv[2])
    {'client-identity': client_identity, 'setup-release-paths': setup_release_paths,
     'setup-inner': setup_inner, 'measure-release-paths': measure_release_paths,
     'measure-inner': measure_inner}[mode](where)

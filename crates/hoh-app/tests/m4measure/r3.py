"""ADR-042 slice R3 component tests on F2's small prepared fixture (never the million-event fixture, never acceptance).

Operations, each `r3.py <operation> <base>` where <base> is f2.py's prepared directory (root/ and helper.json):

- m4_candidate_readback_matches_fixture_readback: candidate_readback.py's fields of an un-upgraded copy of the fixture
  equal the manifest's readback (the helper's own), field by field.
- m4_backfill_upgraded_clone_does_not_dispatch: production fixture_verify makes the two clones; the candidate host
  (`HOH_R3_HOH`, the test target's hoh) upgrades one, backfills it to index_ready=true and stops; candidate_readback's
  invariants hold (authoritative rows unchanged, no Attempt dispatched from the Commander's PENDING runtime notices:
  no FIXTURE_NOT_QUIESCENT) and its index digest at the fixture's largest seq is complete.
"""
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import urllib.request

REPO = Path(__file__).resolve().parents[4]
PKG = REPO / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
import candidate_readback  # noqa: E402

DB = Path('project/.hoh/state.db')


def base_parts(base):
    built = json.loads((base / 'helper.json').read_text())
    manifest = json.loads((base / 'root/manifest.json').read_text())
    return built['binary'], manifest


def private_copy(base, t):
    """The fixture's project files copied into `t/project` (read-only source, never opened as a database)."""
    shutil.copytree(base / 'root/project', t / 'project')
    for path in (t / 'project').rglob('*'):
        if path.is_file():
            path.chmod(0o600)
    return t / 'project'


def readback_matches(base):
    helper, manifest = base_parts(base)
    with tempfile.TemporaryDirectory(prefix='m4t03-r3-readback-', dir=REPO.parent) as temp:
        t = Path(temp)
        project = private_copy(base, t)
        ranges = candidate_readback.ranges_of(base / 'root/report/ranges.txt')
        rb = manifest['readback']
        mine = candidate_readback.fixture_fields(helper, project / '.hoh/state.db', project / '.hoh/objects',
                                                 rb['max_seq'], ranges)
        fields = [k for k in rb if k not in candidate_readback.NOT_JUDGED]
        missing = sorted(set(fields) - set(mine))
        diffs = candidate_readback.compare(rb, mine, fields)
        assert not missing, missing
        assert not diffs, diffs[:5]
        # The comparison is closed: one changed field of either side is a difference.
        forged = json.loads(json.dumps(mine))
        forged['outbox_by_kind_recipient_state'] = dict(forged['outbox_by_kind_recipient_state'], extra=1)
        assert candidate_readback.compare(rb, forged, fields), 'a forged field compared equal'
        print(json.dumps({'case': 'readback', 'fields': len(fields), 'equal': True, 'mode': 'component'}))


def wait(what, limit, done):
    end = time.monotonic() + limit
    while not done():
        if time.monotonic() > end:
            raise AssertionError(f'{what}: not within {limit} s')
        time.sleep(0.05)


def healthz(port):
    try:
        with urllib.request.urlopen(f'http://127.0.0.1:{port}/healthz', timeout=2) as r:
            return r.status == 200
    except OSError:
        return False


def upgraded_clone(base):
    import fixture_verify
    import reference
    helper, manifest = base_parts(base)
    hoh = os.environ['HOH_R3_HOH']
    built = json.loads((base / 'helper.json').read_text())
    with tempfile.TemporaryDirectory(prefix='m4t03-r3-upgrade-', dir=REPO.parent) as temp:
        t = Path(temp)
        ev, work, home = t / 'evidence', t / 'work', t / 'home'
        for d in (ev, work, home):
            d.mkdir()
        digest = subprocess.check_output(['sha256sum', str(base / 'root/manifest.json')], text=True).split()[0]
        ref = {'fixture': digest, 'fixture_root': str(base / 'root'), 'old_schema_producer': reference.pin_values(),
               'phase_limits': {'fixture_verify': 600}}
        small = {**manifest['params'], 'batch_rows': 500, 'batch_bytes': 1048576}
        result = fixture_verify.verify(ref, work, built, ev, expected=small)
        assert result['status'] == 'PASS', result
        digests = {}
        for c in result['clones']:
            digests[c['name']] = upgrade(hoh, Path(c['root']) / 'project', t, home, helper, manifest, base)
        # The two clones upgraded independently index the same rows at the fixture's largest seq: the release
        # backfill's comparison of the two clones' digests is deterministic.
        assert digests['backfill-normal'] == digests['backfill-kill'], digests
        print(json.dumps({'case': 'upgraded_clone', 'mismatches': [], 'index_complete': True,
                          'digests_equal': True, 'mode': 'component'}))


def upgrade(hoh, clone, t, home, helper, manifest, base):
    child = subprocess.Popen([hoh, '__host', str(clone)], cwd=clone, stdin=subprocess.DEVNULL,
                             stdout=subprocess.DEVNULL, stderr=open(t / 'host.stderr', 'wb'),
                             env={'HOME': str(home), 'PATH': '/usr/bin:/bin', 'LANG': 'C.UTF-8'})
    try:
        info = {}
        def ready():
            assert child.poll() is None, (child.returncode, (t / 'host.stderr').read_text())
            try:
                info.update(json.loads((clone / '.hoh/host.json').read_text()))
            except (OSError, ValueError):
                return False
            return info.get('pid') == child.pid and healthz(info['port'])
        wait('the upgraded host ready', 60, ready)
        log = clone / '.hoh/host.log'
        wait('index_ready=true', 120, lambda: log.exists() and any(
            l.startswith('ui.backfill.progress ') and l.endswith(' index_ready=true')
            for l in log.read_text(errors='replace').splitlines()))
        # R3-003: the backfill client, `hoh attach <ended run> --output json`, against the upgraded host: a read-only
        # snapshot of the fixture's ended Run, then exit 0 (crates/hoh-client/src/session.rs, decision 12).
        run_id = manifest['readback']['iterations'][0][0]
        started = time.monotonic()
        attach = subprocess.run([hoh, 'attach', run_id, '--output', 'json', '--project', str(clone)], cwd=clone,
                                stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=120,
                                env={'HOME': str(home), 'PATH': '/usr/bin:/bin', 'LANG': 'C.UTF-8'})
        seen = {'run_id': run_id, 'exit': attach.returncode, 'elapsed_s': round(time.monotonic() - started, 3),
                'stdout': attach.stdout[-1000:], 'stderr': attach.stderr[-1000:]}
        print(json.dumps({'attach_ended_run': seen}))
        assert attach.returncode == 0 and isinstance(json.loads(attach.stdout), dict), seen
        # The candidate's runner and Commander loops ran after the reconcile; give them a moment to (not) act.
        time.sleep(2)
    finally:
        child.send_signal(signal.SIGTERM)
        code = child.wait(timeout=60)
    assert code == 0, (code, (t / 'host.stderr').read_text())
    db = clone / '.hoh/state.db'
    ranges = candidate_readback.ranges_of(base / 'root/report/ranges.txt')
    bad, facts = candidate_readback.invariants(helper, db, clone / '.hoh/objects', manifest['readback'], ranges,
                                               mode='--readonly')
    index = candidate_readback.index_digest(helper, db, manifest['readback']['max_seq'], mode='--readonly')
    # Observation for the lead (recorded, not judged): begin_host keys projects by repo_path, so a clone at another
    # path than the fixture's project may hold a second project row after the upgrade.
    projects = candidate_readback.select(helper, db, 'SELECT project_id, repo_path, host_epoch FROM projects ORDER BY rowid',
                                         '--readonly')
    print(json.dumps({'facts': facts, 'projects': projects, 'clone': str(clone),
                      'index': {k: v for k, v in index.items() if k != 'tables'}}, default=str))
    assert not bad, bad
    assert index['complete'], index
    return index['digest']


if __name__ == '__main__':
    operation, base = sys.argv[1], Path(sys.argv[2])
    {'m4_candidate_readback_matches_fixture_readback': readback_matches,
     'm4_backfill_upgraded_clone_does_not_dispatch': upgraded_clone}[operation](base)

"""ADR-042 F2 component/fault injection, never release measurement or acceptance.

Prepare a small fixture through F1's shared-lock wrapper, then mutate a private copy for each case. SQL here is
deliberately destructive test input, never a production fixture writer. Production verification owns every verdict.
"""
import copy
from contextlib import nullcontext
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
from unittest.mock import patch

REPO = Path(__file__).resolve().parents[4]
PKG = REPO / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
from fixture import build, pin  # noqa: E402
import locks, prepare_wrap, reference  # noqa: E402

SMALL = {'runs': 1, 'iterations': 2, 'events': 1000, 'objects': 10, 'object_bytes': 16384,
         'batch_rows': 500, 'batch_bytes': 1048576}
DB = Path('project/.hoh/state.db')
# M4T03F2-001: every negative names the mismatch its fault targets, by code and field, so that removing that one
# check turns the case red even when a neighbouring check still fails. A pattern matches a field that names an id.
SCALE = ('runs', 'iterations', 'events', 'max_seq', 'registered_object_scale', 'referenced_fixture_objects')
FIELDS = {
    'missing_manifest': [('FIXTURE_MISSING', 'manifest')],
    'digest_mismatch': [('FIXTURE_DIGEST_MISMATCH', 'manifest.sha256')],
    'wal_only_rewrite': [('FIXTURE_UNLISTED', f'{DB}-wal')],
    'empty_shm': [('FIXTURE_UNLISTED', f'{DB}-shm')],
    'empty_journal': [('FIXTURE_UNLISTED', f'{DB}-journal')],
    'listed_sidecar': [('FIXTURE_UNLISTED', f'{DB}-shm')],
    'test_disk': [('FIXTURE_COPY_FAILED', 'snapshot')],
    'unlisted_file': [('FIXTURE_UNLISTED', 'unlisted')],
    'symlink': [('FIXTURE_NOT_REGULAR', 'link')],
    'source_rewritten_during_copy': [('FIXTURE_COPY_MISMATCH', str(DB))],
    'copy_rewritten_before_clone': [('FIXTURE_COPY_CHANGED', str(DB))],
    'root_changed_during_verify': [('FIXTURE_ROOT_CHANGED', 'listing')],
    'small_self_consistent': [('FIXTURE_SCALE', f) for f in ('params', *SCALE)],
    'params_claim_full': [('FIXTURE_SCALE', f) for f in SCALE],
    'object_missing': [('FIXTURE_SHAPE', 'object_files_missing')],
    'object_extra': [('FIXTURE_SHAPE', 'resource_bundle_files')],
    'object_size': [('FIXTURE_SCALE', 'registered_object_scale')],
    'object_hash': [('FIXTURE_SHAPE', 'object_files_mismatched')],
    'dangling_reference': [('FIXTURE_SHAPE', 'dangling_references')],
    'reference_attempt_missing': [('FIXTURE_SHAPE', 'object-registration')],
    'iteration_open': [('FIXTURE_SHAPE', 'iteration_rows_unclosed')],
    'attempt_unended': [('FIXTURE_SHAPE', 'attempts_by_state'), ('FIXTURE_SHAPE', re.compile(r'.+/attempt-[0-9]+\.end'))],
    'run_not_terminal': [('FIXTURE_SHAPE', 'runs_by_state')],
    'schedulable_task': [('FIXTURE_SHAPE', 'schedulable_tasks')],
    'user_version': [('FIXTURE_SHAPE', 'user_version')],
    'migration_003_object': [('FIXTURE_SHAPE', 'migration_003_objects')],
    'batch_rows': [('FIXTURE_SHAPE', 'batch[0].row_bound')],
    'batch_bytes': [('FIXTURE_SHAPE', re.compile(r'batch\[[0-9]+\]\.byte_bound'))],
    'pragma': [('FIXTURE_SHAPE', 'writer_pragmas.synchronous')],
    'batch_ranges_gap': [('FIXTURE_SHAPE', 'batch.coverage')],
    'raw_log_missing': [('FIXTURE_MISSING_FILE', 'logs/fixture.stdout')],
    'raw_log_hash': [('FIXTURE_HASH_MISMATCH', 'logs/fixture.stdout')],
    'prepare_source_changed': [('FIXTURE_PROVENANCE', 'scripts/product/m4measure/fixture/prepare.py')],
    'driver_source_changed': [('FIXTURE_PROVENANCE', 'scripts/product/m4measure/fixture/m4_fixture.rs')],
    'helper_hash': [('FIXTURE_PROVENANCE', 'manifest.helper.sha256'), ('FIXTURE_PROVENANCE', 'build_record.helper.sha256')],
    'cc_version': [('FIXTURE_PROVENANCE', 'cc')],
    'toolchain_version': [('FIXTURE_PROVENANCE', 'pin_rustc')],
    'root_symlink': [('FIXTURE_NOT_REGULAR', 'root')],
    'manifest_symlink': [('FIXTURE_NOT_REGULAR', 'manifest')],
    'manifest_not_json': [('FIXTURE_PROVENANCE', 'manifest')],
    'manifest_not_object': [('FIXTURE_PROVENANCE', 'manifest')],
    'hard_link': [('FIXTURE_NOT_REGULAR', str(DB))],
    'rewritten_after_copy': [('FIXTURE_ROOT_CHANGED', 'listing')],
    'build_record_pin': [('FIXTURE_PROVENANCE', 'build_record.pin')],
    # R3 (CR042-401): a dispatch notice left to deliver.
    'dispatch_notice': [('FIXTURE_NOT_QUIESCENT', 'dispatch_notices')],
}
# Cases whose whole mismatch list is the targeted one: the fault breaks nothing else (a real contiguous batch), or
# verification stops at the step that found it (M4T03F2-103: no cascaded inventory or copy errors after step 1).
EXACT = {'batch_rows', 'root_symlink', 'manifest_symlink', 'manifest_not_json', 'manifest_not_object', 'hard_link',
         'rewritten_after_copy', 'dispatch_notice'}
# The step at which verification ends early; every other case runs through closing.
STOP = {'missing_manifest': 'manifest', 'digest_mismatch': 'manifest', 'root_symlink': 'manifest',
        'manifest_symlink': 'manifest', 'manifest_not_json': 'manifest', 'manifest_not_object': 'manifest',
        'test_disk': 'snapshot'}


def matches(field, want):
    return bool(want.fullmatch(field)) if isinstance(want, re.Pattern) else field == want


def prepare(base):
    w = base / 'w'
    w.mkdir()
    root = base / 'root'
    argv = [sys.executable, str(PKG / 'fixture/prepare.py'), '--root', str(root), '--work', str(w / 'build'),
            '--params', json.dumps({k: v for k, v in SMALL.items() if not k.startswith('batch_')})]
    code = prepare_wrap.wrap(w, locks.LockSet.machine(), argv, root, lambda s: print(s, file=sys.stderr, flush=True))
    assert code == 0, f'preparation exit {code}; {w}'
    # This second build uses the same helper function as release_build, under the shared machine lock too.
    subprocess.run([sys.executable, str(PKG), 'shared', '--', sys.executable, str(Path(__file__).resolve()),
                    'helper', str(base)], check=True)


def helper(base):
    work, logs = base / 'current-helper', base / 'current-helper-logs'
    work.mkdir(); logs.mkdir()
    head = subprocess.check_output(['git', '-C', str(REPO), 'rev-parse', 'HEAD'], text=True).strip()
    pin_lock = subprocess.check_output(['git', '-C', str(REPO), 'cat-file', 'blob', pin.COMMIT + ':Cargo.lock'], text=True)
    result = build.build_helper(REPO, head, work, logs, pin_lock, build.Children())
    (base / 'helper.json').write_text(json.dumps(result, indent=2) + '\n')


def rb(binary, root):
    return json.loads(subprocess.check_output([binary, 'readback', '--fixture', '--immutable', str(root / DB),
        '--ranges', str(root / 'report/ranges.txt'), '--objects', str(root / 'project/.hoh/objects')], text=True))


def mutate_db(root, sql, parameters=()):
    with sqlite3.connect(root / DB) as conn:
        # Append-only triggers are removed only in this private fault-injection copy, never in production.
        for (name,) in conn.execute("SELECT name FROM sqlite_master WHERE type='trigger'").fetchall():
            conn.execute('DROP TRIGGER "' + name.replace('"', '""') + '"')
        conn.execute(sql, parameters)
    conn.close()
    assert not Path(str(root / DB) + '-wal').exists(), 'fault database did not close cleanly'


def seal(root, manifest, binary, refresh=True):
    # Use the production inventory functions. F1 writes its manifest inline; serialization is the same canonical
    # JSON spelling. These are synthetic frozen digests of fault inputs, never a claim of a successful prepare.
    sys.path.insert(0, str(PKG / 'fixture'))
    import prepare as writer
    sys.path.remove(str(PKG / 'fixture'))
    if refresh:
        calls = [json.loads(l) for l in (root / 'report/batches.jsonl').read_text().splitlines()]
        (root / 'report/ranges.txt').write_text(''.join(f'{c["before"]} {c["after"]}\n' for c in calls if 'before' in c))
        manifest['readback'] = rb(binary, root)
        objects = writer.object_list(root)
        unregistered = {r[0] for r in manifest['readback']['objects']['unregistered']}
        (root / 'objects.jsonl').write_text(''.join(json.dumps(dict(o, registered=o['path'] not in unregistered))+'\n'
                                                  for o in objects))
        manifest['batches'] = {'max_rows': max(r[2] for r in manifest['readback']['ranges']),
                              'max_bytes': max(r[3] for r in manifest['readback']['ranges']),
                              'calls': len(calls)-1, 'pragmas': calls[-1]['pragmas']}
    for log in manifest['build_record']['logs']:
        path = root / log['path']
        if path.exists():
            log['sha256'] = build.sha256_file(path)
    (root / 'build/record.json').write_text(json.dumps(manifest['build_record'], indent=1) + '\n')
    manifest['files'] = writer.file_list(root)
    (root / 'manifest.json').write_text(json.dumps(manifest, indent=1, sort_keys=True) + '\n')


def fault(name, base):
    assert (PKG / 'fixture_verify.py').is_file(), 'the production fixture verifier is missing'
    import fixture_verify
    name = name.removeprefix('m4_fixture_verify_').removesuffix('_fails')
    built = json.loads((base / 'helper.json').read_text())
    binary = built['binary']
    # On the project disk (the repository's parent), as F1's place(): never TMPDIR, which may be a tmpfs or /tmp.
    with tempfile.TemporaryDirectory(prefix='m4t03-f2-' + name + '-', dir=REPO.parent) as temp:
        t = Path(temp)
        root = t / 'fixture-source'
        shutil.copytree(base / 'root', root)
        for path in root.rglob('*'):
            if path.is_file():
                path.chmod(0o600)
        manifest = json.loads((root / 'manifest.json').read_text())
        expected, callback, wal, fixture_root = dict(SMALL), None, None, root
        code, reseal = 'FIXTURE_SHAPE', False
        obj = next(root / 'project' / json.loads(l)['path'] for l in (root / 'objects.jsonl').read_text().splitlines()
                   if json.loads(l)['bytes'] == SMALL['object_bytes'])
        if name == 'small_control_passes':
            code = None
        elif name == 'missing_manifest':
            (root / 'manifest.json').unlink(); code = 'FIXTURE_MISSING'
        elif name == 'digest_mismatch':
            code = 'FIXTURE_DIGEST_MISMATCH'
        elif name == 'root_symlink':
            fixture_root = t / 'fixture-link'
            fixture_root.symlink_to(root); code = 'FIXTURE_NOT_REGULAR'
        elif name == 'manifest_symlink':
            outside = t / 'manifest-outside.json'
            (root / 'manifest.json').rename(outside)
            (root / 'manifest.json').symlink_to(outside); code = 'FIXTURE_NOT_REGULAR'
        elif name in ('manifest_not_json', 'manifest_not_object'):
            (root / 'manifest.json').write_bytes(b'{"files": [\n' if name == 'manifest_not_json' else b'[]\n')
            code = 'FIXTURE_PROVENANCE'
        elif name in ('empty_shm', 'empty_journal', 'unlisted_file'):
            path = Path(str(root / DB) + ('-shm' if name == 'empty_shm' else '-journal')) if name != 'unlisted_file' else root / 'unlisted'
            path.write_bytes(b''); code = 'FIXTURE_UNLISTED'
        elif name == 'listed_sidecar':
            Path(str(root / DB) + '-shm').write_bytes(b'')
            code, reseal = 'FIXTURE_UNLISTED', True
        elif name == 'test_disk':
            code = 'FIXTURE_COPY_FAILED'
        elif name == 'symlink':
            (root / 'link').symlink_to('manifest.json'); code = 'FIXTURE_NOT_REGULAR'
        elif name == 'hard_link':
            # M4T03F2-002: a second name outside the root could change the database behind the listings.
            os.link(root / DB, t / 'outside-link'); code = 'FIXTURE_NOT_REGULAR'
        elif name == 'rewritten_after_copy':
            # Same size, mtime restored: only the inode change time tells listing-2 from listing-1.
            code = 'FIXTURE_ROOT_CHANGED'
            def callback(step, context):
                if step == 'after_copy':
                    p = root / DB
                    before = p.stat()
                    with p.open('r+b') as f:
                        f.seek(before.st_size // 2)
                        byte = f.read(1)
                        f.seek(before.st_size // 2)
                        f.write(bytes([byte[0] ^ 1]))
                    os.utime(p, ns=(before.st_atime_ns, before.st_mtime_ns))
                    after = p.stat()
                    assert (after.st_size, after.st_mtime_ns) == (before.st_size, before.st_mtime_ns)
        elif name == 'wal_only_rewrite':
            original = build.sha256_file(root / DB)
            wal = sqlite3.connect(root / DB)
            wal.execute('PRAGMA wal_autocheckpoint=0')
            for (trigger,) in wal.execute("SELECT name FROM sqlite_master WHERE type='trigger'").fetchall():
                wal.execute('DROP TRIGGER "' + trigger.replace('"', '""') + '"')
            counts = wal.execute('SELECT count(*),max(seq) FROM events').fetchone()
            wal.execute("UPDATE events SET payload_json=json_set(payload_json,'$.wal_only','changed') WHERE seq=(SELECT min(seq) FROM events)")
            wal.commit()
            assert counts == wal.execute('SELECT count(*),max(seq) FROM events').fetchone()
            assert original == build.sha256_file(root / DB)
            assert Path(str(root / DB) + '-wal').stat().st_size > 0
            code = 'FIXTURE_UNLISTED'
        elif name in ('source_rewritten_during_copy', 'copy_rewritten_before_clone', 'root_changed_during_verify'):
            point = {'source_rewritten_during_copy': 'before_copy', 'copy_rewritten_before_clone': 'before_clone',
                     'root_changed_during_verify': 'before_closing'}[name]
            code = {'source_rewritten_during_copy': 'FIXTURE_COPY_MISMATCH',
                    'copy_rewritten_before_clone': 'FIXTURE_COPY_CHANGED', 'root_changed_during_verify': 'FIXTURE_ROOT_CHANGED'}[name]
            def callback(step, context):
                if step == point:
                    p = context['snapshot'] / DB if name == 'copy_rewritten_before_clone' else root / DB if name == 'source_rewritten_during_copy' else root / 'logs/fixture.stdout'
                    p.chmod(0o600)
                    with p.open('ab') as f:
                        f.write(b'changed')
        elif name in ('small_self_consistent', 'params_claim_full'):
            expected = dict(fixture_verify.EXPECT_FULL); code = 'FIXTURE_SCALE'
            if name == 'params_claim_full':
                manifest['params'] = expected; reseal = True
        elif name.startswith('object_'):
            reseal = True
            if name == 'object_missing':
                obj.unlink()
            elif name == 'object_extra':
                (root / 'project/.hoh/objects/extra').write_bytes(b'extra')
            elif name == 'object_size':
                obj.write_bytes(obj.read_bytes()[:-1]); code = 'FIXTURE_SCALE'
                mutate_db(root, 'UPDATE artifacts SET bytes=bytes-1 WHERE path=?', (str(obj.relative_to(root / 'project')),))
            elif name == 'object_hash':
                obj.write_bytes(b'x' * SMALL['object_bytes'])
            else:
                raise AssertionError(name)
        elif name == 'dangling_reference':
            mutate_db(root, "UPDATE events SET payload_json=json_set(payload_json,'$.items[0].artifact_id','missing') WHERE seq=(SELECT min(seq) FROM events WHERE kind='attempt.artifacts')")
            reseal = True
        elif name == 'reference_attempt_missing':
            mutate_db(root, "UPDATE events SET payload_json=json_set(payload_json,'$.attempt_id','missing-attempt') WHERE kind='attempt.artifacts'")
            reseal = True
        elif name == 'iteration_open':
            mutate_db(root, "UPDATE events SET kind='fixture.open' WHERE seq=(SELECT min(seq) FROM events WHERE kind='iteration.completed')"); reseal = True
        elif name == 'attempt_unended':
            mutate_db(root, "UPDATE attempts SET state='RUNNING',ended_at=NULL WHERE attempt_id=(SELECT attempt_id FROM attempts LIMIT 1)"); reseal = True
        elif name == 'run_not_terminal':
            mutate_db(root, "UPDATE runs SET state='PAUSED'"); reseal = True
        elif name == 'schedulable_task':
            mutate_db(root, "UPDATE runs SET state='RUNNING'")
            mutate_db(root, "UPDATE tasks SET state='READY'"); reseal = True
        elif name == 'dispatch_notice':
            # R3 (CR042-401): one acknowledged dispatch notice back to PENDING, the manifest resealed over it.
            mutate_db(root, "UPDATE outbox SET state='PENDING' WHERE message_id=(SELECT o.message_id FROM outbox o "
                            "JOIN events e ON e.seq=o.event_seq WHERE e.kind='schedule.round' AND o.state='ACKED' "
                            "ORDER BY o.event_seq LIMIT 1)")
            code, reseal = 'FIXTURE_NOT_QUIESCENT', True
        elif name == 'user_version':
            mutate_db(root, 'PRAGMA user_version=3'); reseal = True
        elif name == 'migration_003_object':
            forbidden = re.search(r'CREATE TABLE (?:IF NOT EXISTS )?(\w+)', (REPO / 'contracts/sql/003_ui_observability.sql').read_text(), re.I)[1]
            mutate_db(root, f'CREATE TABLE {forbidden}(fault INTEGER)'); reseal = True
        elif name in ('batch_rows', 'batch_bytes', 'pragma', 'batch_ranges_gap'):
            lines = [json.loads(l) for l in (root / 'report/batches.jsonl').read_text().splitlines()]
            if name == 'batch_rows':
                # One real call over 500 rows: merge consecutive calls from the first, so coverage stays exact.
                k = next(i for i, c in enumerate(lines) if c['after'] - lines[0]['before'] > SMALL['batch_rows'])
                assert all('pragmas' not in c for c in lines[:k + 1])
                lines[:k + 1] = [dict(lines[0], after=lines[k]['after'], call='merged',
                                      fixture_rows=sum(c['fixture_rows'] for c in lines[:k + 1]),
                                      fixture_bytes=sum(c['fixture_bytes'] for c in lines[:k + 1]))]
            elif name == 'batch_bytes':
                mutate_db(root, "UPDATE events SET payload_json=json_set(payload_json,'$.oversized',?) WHERE seq=1", ('x' * 1048576,))
            elif name == 'pragma':
                lines[-1]['pragmas']['synchronous'] = 1
            else:
                # The first call can be 0..0 (begin_host wrote no event); removing it is not a gap.
                index = next(i for i, line in enumerate(lines) if line.get('after', 0) > line.get('before', 0))
                lines.pop(index)
            (root / 'report/batches.jsonl').write_text(''.join(json.dumps(l)+'\n' for l in lines)); reseal = True
        elif name in ('raw_log_missing', 'raw_log_hash'):
            p = root / 'logs/fixture.stdout'
            if name == 'raw_log_missing':
                p.unlink(); code = 'FIXTURE_MISSING_FILE'
            else:
                data = p.read_bytes(); p.write_bytes(bytes([data[0] ^ 1]) + data[1:]); code = 'FIXTURE_HASH_MISMATCH'
        elif name in ('prepare_source_changed', 'driver_source_changed', 'helper_hash', 'cc_version', 'toolchain_version',
                      'build_record_pin'):
            code, reseal = 'FIXTURE_PROVENANCE', True
            if name.endswith('source_changed'):
                suffix = 'prepare.py' if name.startswith('prepare') else 'm4_fixture.rs'
                next(f for f in manifest['build_record']['self']['files'] if f['path'].endswith('/'+suffix))['sha256'] = 'a'*64
            elif name == 'helper_hash':
                manifest['binaries']['m4-sqlite']['sha256'] = 'a'*64
                manifest['build_record']['builds']['helper']['sha256'] = 'a'*64
            elif name == 'cc_version':
                manifest['build_record']['toolchain']['cc']['version'] = 'another cc\n'
            elif name == 'build_record_pin':
                # M4T03F2-003: the build record's own pin (tree and pinned file hashes) forged, manifest.pin intact.
                recorded = manifest['build_record']['pin']
                recorded['tree'] = '0' * 40
                recorded['files'] = {path: 'b' * 64 for path in recorded['files']}
            else:
                manifest['build_record']['toolchain']['pin_rustc'] = 'another rustc\n'
        else:
            raise AssertionError('unknown fault: ' + name)
        if reseal:
            seal(root, manifest, binary)
        digest = build.sha256_file(root / 'manifest.json') if (root / 'manifest.json').exists() else 'a'*64
        if name == 'digest_mismatch':
            digest = 'f'*64
        ref = {'fixture': digest, 'fixture_root': str(fixture_root), 'old_schema_producer': reference.pin_values(),
               'phase_limits': {'fixture_verify': 600}}
        ev, work = t / 'evidence', t / 'work'
        ev.mkdir(); work.mkdir()
        try:
            disk_failure = patch.object(fixture_verify.disk, 'on_disk', side_effect=fixture_verify.disk.DiskError('fault: wrong test disk')) \
                if name == 'test_disk' else nullcontext()
            with disk_failure:
                result = fixture_verify.verify(ref, work, built, ev, expected=expected, step_callback=callback)
            record = json.loads((ev / 'm4/fixture/record.json').read_text())['record']
            codes = [m['code'] for m in record['mismatches']]
            fields = [(m['code'], m['field']) for m in record['mismatches']]
            assert result['status'] == ('PASS' if code is None else 'FAIL'), result
            if code:
                assert code in codes and code in result['detail'], (code, result, codes)
                assert code in {c for c, _ in FIELDS[name]}, (name, code, FIELDS[name])
                for want_code, want in FIELDS[name]:
                    assert any(c == want_code and matches(f, want) for c, f in fields), (name, want_code, want, fields)
                if name in EXACT:
                    assert fields == FIELDS[name], (name, fields)
            else:
                assert not codes, codes
                assert len(record['clones']) == 2
                assert all(c['integrity']['ok'] for c in record['clones'])
                assert len(record['steps']) == 7
                assert not list(root.rglob('*-wal')) and not list(root.rglob('*-shm'))
                full_ev, full_work = t / 'full-evidence', t / 'full-work'
                full_ev.mkdir(); full_work.mkdir()
                full = fixture_verify.verify(ref, full_work, built, full_ev)
                assert full['status'] == 'FAIL'
                full_record = json.loads((full_ev / 'm4/fixture/record.json').read_text())['record']
                assert {m['code'] for m in full_record['mismatches']} == {'FIXTURE_SCALE'}, full_record['mismatches']
            if name == 'wal_only_rewrite':
                assert json.loads((ev / 'm4/fixture/readback.stdout').read_text()) == manifest['readback']
            assert record['steps'][-1]['step'] == STOP.get(name, 'closing'), record['steps']
            if STOP.get(name) == 'manifest':
                assert [(s['step'], s['status']) for s in record['steps']] == [('manifest', 'FAIL')], record['steps']
            saved = os.environ.get('HOH_M4_F2_SELFTEST_OUT')
            if saved:
                shutil.copytree(ev, Path(saved) / name)
            print(json.dumps({'case': name, 'status': result['status'], 'codes': codes, 'asserted': True,
                              'mode': 'component/fault injection'}))
        finally:
            if wal is not None:
                wal.close()


if __name__ == '__main__':
    operation, base = sys.argv[1], Path(sys.argv[2])
    if operation == 'prepare':
        prepare(base)
    elif operation == 'helper':
        helper(base)
    else:
        fault(operation, base)

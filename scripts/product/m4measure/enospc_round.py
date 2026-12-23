"""S2D-R4: the ENOSPC round, record-only (gate false).

`execute` runs the round with injected copy, launch, fill and HTTP so a test drives it without a host.
`finish` writes m4/enospc/record.json on every path, including FACILITY_MISSING, and never changes a phase status.
The production wiring runs only when test-infra.json records m4.enospc_clone; the 64 MiB mount is not used.
"""
from __future__ import annotations
import json
import os
from pathlib import Path

import enospc


def _exchange(spec, kind, host) -> dict:
    n = spec.setdefault('_n', 0)
    spec['_n'] = n + 1
    if kind == 'SendInput':
        payload = {'text': 'x' * (32 << 10), 'target_role': None, 'input_kind': 'REPLY'}
    else:
        payload = {'reason': kind}
    body = {'schema_version': '1.0', 'command_id': f'cmd-{kind}-{n}', 'idempotency_key': f'key-{kind}-{n}',
            'run_id': spec.get('run_id'), 'expected_revision': spec.get('revision'), 'kind': kind,
            'payload': payload}
    return spec['exchange'](host, 'POST', '/v1/commands', body)


def _fail(rec, code, detail) -> None:
    rec['failures'].append({'code': code, 'detail': detail})


def execute(spec) -> dict:
    """S0–S3 and S5–S7 (S4 is the real host's own rotation, judged from the segments).

    Duties are registered before the resource they clean up is started. A failed step still closes the ledger.
    """
    from owned import Owned
    ledger = spec.get('ledger')
    if ledger is None:
        ledger = Owned('enospc-round')
    rec = {'status': 'FAIL', 'reason': None, 'gate': False, 'host_started': False, 'failures': [], 'steps': []}
    host: dict = {}
    fillers: list = []

    def duty(kind, stop):
        ledger.register(kind, kind, stop=stop, ended=lambda: True)

    def delete_filler():
        if spec.get('delete_filler'):
            spec['delete_filler']()
        for path in fillers:
            if path and os.path.lexists(path):
                os.remove(path)

    try:
        duty('clone', lambda: spec['delete_clone']() if spec.get('delete_clone') else None)
        rec['steps'].append('copy')
        try:
            spec['copy'](spec.get('source'), spec.get('dest'), spec.get('mount'))
        except Exception as exc:
            _fail(rec, 'ENOSPC_STEP', f'copy: {exc}')
            return rec
        rec['steps'].append('rebind')
        try:
            spec['rebind'](spec.get('dest'))
        except Exception as exc:
            _fail(rec, 'ENOSPC_STEP', f'rebind: {exc}')
            return rec
        rec['steps'].append('seed')
        try:
            spec['seed'](spec.get('dest'))
        except Exception as exc:
            _fail(rec, 'ENOSPC_STEP', f'seed: {exc}')
            return rec
        host_duty = duty('host', lambda: spec['stop'](host.get('value')) if spec.get('stop') else None)
        if spec.get('use_ledger'):
            spec['use_ledger'](ledger, host_duty)
        rec['steps'].append('start')
        try:
            host['value'] = spec['launch'](spec.get('dest'))
            rec['host_started'] = True
        except Exception as exc:
            _fail(rec, 'ENOSPC_STEP', f'start: {exc}')
            return rec
        if spec.get('read_hashes'):
            rec['steps'].append('read_hashes')
            try:
                rec['hashes'] = spec['read_hashes'](host['value'], spec.get('dest'))
            except Exception as exc:
                _fail(rec, 'ENOSPC_STEP', f'read_hashes: {exc}')
                return rec
        duty('filler', delete_filler)
        rec['steps'].append('low_space')
        try:
            left = spec['fill_leaving'](spec.get('mount'), int(spec.get('min_free', enospc.MIN_FREE)) - 1)
            if isinstance(left, dict) and left.get('path'):
                fillers.append(left['path'])
            send = _exchange(spec, 'SendInput', host.get('value'))
            pause = _exchange(spec, 'PauseRun', host.get('value'))
            cancel = _exchange(spec, 'CancelRun', host.get('value'))
            judged = enospc.judge_low_space({
                'send': send, 'pause': pause, 'cancel': cancel, 'command_row': False, 'input_row': False,
                'input_accepted': False, 'public_message': False})
            # The four row flags above are the judge's inputs. This part does not read inputs or SSE,
            # so the record says they were not observed. A later part must not treat this as that proof.
            rec['low_space'] = dict(judged, rows_observed=False)
            if judged['status'] != 'PASS':
                _fail(rec, judged['reason'], judged['failures'])
                return rec
        except Exception as exc:
            _fail(rec, 'ENOSPC_STEP', f'low_space: {exc}')
            return rec
        rec['steps'].append('enospc')
        try:
            filled = spec['fill_to_enospc'](spec.get('mount'))
            if isinstance(filled, dict) and filled.get('path'):
                fillers.append(filled['path'])
            full = _exchange(spec, 'SendInput', host.get('value'))
            if full.get('status') == 202:
                _fail(rec, 'LOW_SPACE_ACCEPTED', 'SendInput returned 202 on a full disk')
                return rec
            if full.get('status') != 503:
                _fail(rec, 'FULL_DISK_STATUS', full.get('status'))
                return rec
            health = spec['healthz'](host.get('value'))
            segments = dict(spec['segments'](spec.get('dest')), disk_full=True, healthz=health)
            judged = enospc.judge_log_rotation(segments)
            rec['rotation'] = judged
            if judged['status'] != 'PASS':
                _fail(rec, judged['reason'], judged['failures'])
                return rec
        except Exception as exc:
            _fail(rec, 'ENOSPC_STEP', f'enospc: {exc}')
            return rec
        rec['steps'].append('recover')
        try:
            delete_filler()
            fillers.clear()
            recovered = _exchange(spec, 'SendInput', host.get('value'))
            if recovered.get('status') != 202:
                _fail(rec, 'RECOVER_SEND', recovered.get('status'))
                return rec
            cancelled = _exchange(spec, 'CancelRun', host.get('value'))
            if cancelled.get('status') != 202:
                _fail(rec, 'RECOVER_CANCEL', cancelled.get('status'))
                return rec
        except Exception as exc:
            _fail(rec, 'ENOSPC_STEP', f'recover: {exc}')
            return rec
        rec['steps'].append('stop')
        try:
            if spec.get('stop'):
                spec['stop'](host.get('value'))
        except Exception as exc:
            _fail(rec, 'ENOSPC_STEP', f'stop: {exc}')
            return rec
        rec['steps'].append('readback')
        try:
            judged = enospc.judge_reference(spec['readback'](spec.get('dest')))
            rec['reference'] = judged
            if judged['status'] != 'PASS':
                _fail(rec, judged['reason'], judged['failures'])
                return rec
        except Exception as exc:
            _fail(rec, 'ENOSPC_STEP', f'readback: {exc}')
            return rec
        rec['steps'].append('cleanup')
        try:
            if spec.get('delete_clone'):
                spec['delete_clone']()
            if spec.get('prove_empty'):
                emptiness = enospc.judge_emptiness(spec['prove_empty']())
                rec['emptiness'] = emptiness
                if emptiness['status'] != 'PASS':
                    _fail(rec, emptiness['reason'], emptiness['failures'])
                    return rec
        except Exception as exc:
            _fail(rec, 'ENOSPC_STEP', f'cleanup: {exc}')
            return rec
        rec['status'] = 'PASS'
        rec['reason'] = None
        return rec
    finally:
        rec['gate'] = False
        if rec['failures']:
            rec['status'] = 'FAIL'
            rec['reason'] = rec['failures'][0]['code']
        try:
            ledger.close()
        except Exception as exc:
            _fail(rec, 'CLEANUP', f'{type(exc).__name__}: {exc}')
            rec['status'] = 'FAIL'
            rec['reason'] = rec['reason'] or 'CLEANUP'


def _write(evidence, rec) -> dict:
    """A top-level status the round tests read, and the subcase shape the collector accepts.

    `m4/*/record.json` is a subcase. A file that is not one makes the measurement seal raise.
    `gate` stays false on both the top level and the nested record (mode component).
    """
    rec = dict(rec)
    rec['gate'] = False
    rec['subcase'] = 'enospc'
    rec['record'] = {'gate': False, 'mode': 'component', 'status': rec.get('status'),
                     'reason': rec.get('reason'), 'host_started': bool(rec.get('host_started'))}
    rec['files'] = []
    path = Path(evidence) / 'm4' / 'enospc' / 'record.json'
    path.parent.mkdir(parents=True, exist_ok=True)
    try:
        import collect
        collect.bound_json(Path(evidence), path, rec)
    except Exception:
        path.write_text(json.dumps(rec, indent=2, sort_keys=True, default=str) + '\n')
    return rec


def finish(evidence, gate=False) -> dict:
    """Write the round record. `gate` is ignored: the record is always gate false and this never raises."""
    del gate
    evidence = Path(evidence)
    rec = {'status': 'FAIL', 'reason': 'FACILITY_MISSING', 'gate': False, 'host_started': False,
           'failures': [], 'steps': []}
    try:
        from fixture.disk import REPO
        infra = REPO / '.hoh-dev' / 'test-infra.json'
        try:
            validated = enospc.validate(enospc.load_record(infra, key='enospc_clone'))
        except enospc.FacilityMissing as exc:
            rec['detail'] = str(exc)
            return _write(evidence, rec)
        try:
            rec = execute(_production_spec(evidence, validated))
        except Exception as exc:
            rec = {'status': 'FAIL', 'reason': 'ENOSPC_ROUND', 'gate': False, 'host_started': False,
                   'failures': [{'code': 'ENOSPC_ROUND', 'detail': f'{type(exc).__name__}: {exc}'}], 'steps': []}
        rec['gate'] = False
        return _write(evidence, rec)
    except Exception as exc:
        rec['detail'] = f'{type(exc).__name__}: {exc}'
        rec['gate'] = False
        rec['host_started'] = False
        try:
            return _write(evidence, rec)
        except Exception:
            return rec


def _tree_shas(root: Path) -> dict:
    out = {}
    if not root.is_dir():
        return out
    for dirpath, _dirs, names in os.walk(root):
        for name in names:
            path = Path(dirpath) / name
            if path.is_file() and not path.is_symlink():
                out[str(path.relative_to(root))] = enospc._sha256(path)
    return out


def _production_spec(evidence, validated) -> dict:
    """The real round: copy the prepared fixture onto the recorded clone mount and drive the candidate through HTTP.

    The host is the private manager's (decision 1: no direct __host). Callers reach this only after enospc_clone
    validated, so a missing facility never gets here and the 64 MiB mount is never filled.
    """
    import collect
    import clone_project
    evidence = Path(evidence)
    mount, cap = validated['mount'], enospc.fill_cap(validated)
    fixture = collect.read_bound(evidence, evidence / 'm4/fixture.json')['fixture']
    manifest_path = collect.checked_file(evidence, fixture['manifest'])
    manifest = json.loads(Path(manifest_path).read_text())
    builds = collect.read_bound(evidence, evidence / 'm4/builds.json')['builds']
    helper = builds['helper']['binary']
    hoh = builds['candidate']['binaries']['hoh']['path']
    run_id = manifest['readback']['iterations'][0][0]
    # One project, not the fixture root: the image bound is one state.db plus its objects.
    # fixture_verify already materialized that project at each clone's root/project.
    stored = json.loads(Path(collect.checked_file(evidence, fixture['record'])).read_text())['record']
    clones = {c['name']: Path(c['root']) / 'project' for c in stored['clones']}
    source = str(clones['backfill-normal'])
    dest = str(Path(mount) / 'enospc-clone')
    state: dict = {'service': None, 'handle': None, 'seeded': None, 'objects': None, 'attempts': None,
                   'ledger': None, 'host_duty': None}

    def use_ledger(ledger, host_duty):
        state['ledger'] = ledger
        state['host_duty'] = host_duty

    def copy(src, dst, recorded):
        return enospc.copy_under(src, dst, recorded)

    def rebind(project):
        return clone_project.rebind(helper, project, fixture['root'])

    def seed(project):
        state['seeded'] = enospc.seed_logs(Path(project) / '.hoh')
        return state['seeded']

    def launch(project):
        import private
        import backfill
        from fixture import disk
        ledger = state.get('ledger')
        if ledger is None:
            raise RuntimeError('the round ledger is not bound')
        state['objects'] = _tree_shas(Path(project) / '.hoh' / 'objects')
        state['attempts'] = _tree_shas(Path(project) / '.hoh' / 'attempts')
        run = collect.begin(evidence)
        svc = private.Backfill(disk.DISK_PARENT, f"{run['exec_id']}-enospc", hoh, [Path(project)])
        state['service'] = svc
        svc.start()
        handle = svc.launch('enospc', Path(project), run_id)
        state['handle'] = handle
        client_ledger = ledger.child('enospc-client')
        box: dict = {}

        def client_stop():
            client = box.get('client')
            if handle.client_stop is not None:
                return handle.client_stop(client)
            return None

        def client_ended():
            if 'client' not in box:
                return handle.client_ended(None) if handle.client_ended is not None else None
            if handle.client_ended is not None:
                return handle.client_ended(box['client'])
            return None

        creates = [client_ledger.place]
        if state.get('host_duty') is not None:
            creates.insert(0, state['host_duty'])
        box['client'] = ledger.own(
            'client', handle.client_identity, start=lambda: handle.client(client_ledger),
            stop=client_stop, ended=client_ended, creates=creates)
        first = backfill.wait_ready(project, backfill.deadline_now(), backfill.FIRST_READY_S)
        info = first.get('host') if first.get('ready_mono') else None
        if not info or 'port' not in info or 'token' not in info:
            raise RuntimeError('the candidate host did not become ready with port and token')
        return {'port': info['port'], 'token': info['token'], 'pid': info.get('pid')}

    def stop(host):
        del host
        handle, svc = state.get('handle'), state.get('service')
        state['handle'] = None
        state['service'] = None
        errors = []
        if handle is not None:
            try:
                handle.stop()
            except Exception as exc:
                errors.append(exc)
        if svc is not None:
            try:
                svc.p.close()
            except Exception as exc:
                errors.append(exc)
        if errors:
            raise errors[0]

    def exchange(host, method, path, body):
        import scale_probe
        from deadline import Deadline
        return scale_probe.exchange(host, method, path, Deadline.after(30), body)

    def healthz(host):
        import backfill
        from deadline import Deadline
        return 200 if backfill.healthz(host['port'], Deadline.after(backfill.HEALTHZ_S)) else 0

    def segments(project):
        seeded_files = (state.get('seeded') or {}).get('files') or {}
        seeded = {name: meta['sha256'] for name, meta in seeded_files.items()}
        log_dir = Path(project) / '.hoh'
        after = {}
        if log_dir.is_dir():
            for path in log_dir.iterdir():
                if path.is_file() and (path.name == 'host.log' or path.name.startswith('host.log.')):
                    after[path.name] = {'sha256': enospc._sha256(path), 'bytes': path.stat().st_size}
        return {'seeded': seeded, 'after': after,
                'attempts_same': _tree_shas(Path(project) / '.hoh' / 'attempts') == (state.get('attempts') or {}),
                'objects_same': _tree_shas(Path(project) / '.hoh' / 'objects') == (state.get('objects') or {})}

    def readback(project):
        before = state.get('objects') or {}
        after = _tree_shas(Path(project) / '.hoh' / 'objects')
        objects = []
        for path, sha in sorted(before.items()):
            objects.append({'path': path, 'expected': sha, 'actual': after.get(path), 'missing': path not in after})
        for path, sha in sorted(after.items()):
            if path not in before:
                objects.append({'path': path, 'expected': None, 'actual': sha, 'missing': False})
        missing = sum(1 for item in objects if item['missing'])
        return {'objects': objects, 'digest_same': before == after, 'deletions': missing}

    def delete_clone():
        import shutil
        if os.path.isdir(dest):
            shutil.rmtree(dest)

    return {'mount': mount, 'source': source, 'dest': dest, 'copy': copy, 'rebind': rebind, 'seed': seed,
            'launch': launch, 'use_ledger': use_ledger, 'stop': stop, 'exchange': exchange,
            'healthz': healthz, 'segments': segments,
            'readback': readback,
            'fill_leaving': lambda path, leave: enospc.fill_leaving(path, leave, recorded_mount=mount, cap=cap),
            'fill_to_enospc': lambda path: enospc.fill_to_enospc(path, recorded_mount=mount, cap=cap),
            'delete_filler': lambda: None, 'delete_clone': delete_clone,
            'prove_empty': lambda: enospc.prove_empty(mount), 'min_free': enospc.MIN_FREE,
            'run_id': run_id, 'revision': 0}
